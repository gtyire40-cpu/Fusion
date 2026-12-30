//! Pairing with a one-time code: the `pairing_codes` table, the
//! `fusion master pair` command and the `CodePairingService` the running
//! Master serves. The cryptography lives in `fusion_network::code_pairing`.
//!
//! Rules: one active code at a time (a new one replaces the previous), valid
//! for a limited time, used once, and at most [`MAX_ATTEMPTS`] key exchanges
//! per code. An attempt is spent when an exchange starts, before the Master
//! answers, so every connection is exactly one guess.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use fusion_i18n::t;
use fusion_network::{
    code_pairing::{self, SessionKey},
    sign_worker_csr, validate_worker_csr,
};
use fusion_proto::v1::{
    CodePairingChallenge, CodePairingFinish, CodePairingResult, CodePairingStart, PairingState,
    code_pairing_service_server::CodePairingService,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use tonic::{Request, Response, Status};

use crate::{RateLimiter, now_unix_ms, open_database};

/// Key exchanges allowed per code.
pub const MAX_ATTEMPTS: i64 = 3;
/// Time a Worker has between starting and finishing an exchange.
pub const SESSION_TIMEOUT: Duration = Duration::from_secs(10);
/// Exchanges started at most this often across the whole Master.
pub const SESSION_INTERVAL: Duration = Duration::from_secs(1);
pub const DEFAULT_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_TTL: Duration = Duration::from_secs(60 * 60);

pub fn ensure_schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS pairing_codes (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             code TEXT NOT NULL,
             created_ms INTEGER NOT NULL,
             expires_ms INTEGER NOT NULL,
             attempts_left INTEGER NOT NULL,
             last_session_ms INTEGER,
             require_approval INTEGER NOT NULL,
             -- active, used, expired, exhausted, replaced or cancelled
             state TEXT NOT NULL,
             node_id TEXT,
             node_name TEXT
         );",
    )?;
    Ok(())
}

/// Parses `--ttl`: a number of seconds, or with an `s`, `m` or `h` suffix.
pub fn parse_ttl(value: &str) -> Result<Duration, String> {
    let value = value.trim();
    let (number, unit) = match value.char_indices().last() {
        Some((index, unit @ ('s' | 'm' | 'h'))) => (&value[..index], unit),
        _ => (value, 's'),
    };
    let number: u64 = number
        .parse()
        .map_err(|_| format!("{value:?} is not a duration such as 10m, 90s or 1h"))?;
    let seconds = match unit {
        'h' => number.saturating_mul(3600),
        'm' => number.saturating_mul(60),
        _ => number,
    };
    let ttl = Duration::from_secs(seconds);
    if ttl < Duration::from_secs(30) || ttl > MAX_TTL {
        return Err(fusion_i18n::t!(
            "the code must be valid for between 30 seconds and 1 hour",
            "el código tiene que valer entre 30 segundos y 1 hora"
        ));
    }
    Ok(ttl)
}

/// Creates the active code, replacing any previous one. Returns its row ID
/// and the code.
pub fn create_code(
    connection: &Connection,
    ttl: Duration,
    require_approval: bool,
    now_ms: i64,
) -> Result<(i64, String)> {
    let code = code_pairing::generate_code()?;
    let ttl_ms = i64::try_from(ttl.as_millis()).context("TTL too long")?;
    let transaction = connection.unchecked_transaction()?;
    transaction.execute(
        "UPDATE pairing_codes SET state = 'replaced' WHERE state = 'active'",
        [],
    )?;
    transaction.execute(
        "INSERT INTO pairing_codes (code, created_ms, expires_ms, attempts_left,
                                    require_approval, state)
         VALUES (?1, ?2, ?3, ?4, ?5, 'active')",
        params![
            code,
            now_ms,
            now_ms + ttl_ms,
            MAX_ATTEMPTS,
            require_approval
        ],
    )?;
    let id = transaction.last_insert_rowid();
    transaction.commit()?;
    Ok((id, code))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeState {
    Active { attempts_left: i64 },
    Used { node_id: String, node_name: String },
    Expired,
    Exhausted,
    Replaced,
    Cancelled,
}

/// Current state of a code, recording expiry and exhaustion when they are
/// first noticed.
pub fn code_state(connection: &Connection, id: i64, now_ms: i64) -> Result<CodeState> {
    let (state, expires_ms, attempts_left, last_session_ms, node_id, node_name): (
        String,
        i64,
        i64,
        Option<i64>,
        Option<String>,
        Option<String>,
    ) = connection.query_row(
        "SELECT state, expires_ms, attempts_left, last_session_ms, node_id, node_name
         FROM pairing_codes WHERE id = ?1",
        [id],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        },
    )?;
    Ok(match state.as_str() {
        "active" => {
            if let Some(final_state) =
                finished_state(now_ms, expires_ms, attempts_left, last_session_ms)
            {
                connection.execute(
                    "UPDATE pairing_codes SET state = ?2 WHERE id = ?1 AND state = 'active'",
                    params![id, final_state],
                )?;
                return code_state(connection, id, now_ms);
            }
            CodeState::Active { attempts_left }
        }
        "used" => CodeState::Used {
            node_id: node_id.unwrap_or_default(),
            node_name: node_name.unwrap_or_default(),
        },
        "expired" => CodeState::Expired,
        "exhausted" => CodeState::Exhausted,
        "replaced" => CodeState::Replaced,
        _ => CodeState::Cancelled,
    })
}

/// When an active code can no longer be used: expired, or every attempt
/// spent and the last exchange's time window over.
fn finished_state(
    now_ms: i64,
    expires_ms: i64,
    attempts_left: i64,
    last_session_ms: Option<i64>,
) -> Option<&'static str> {
    let window_ms = i64::try_from(SESSION_TIMEOUT.as_millis()).unwrap_or(i64::MAX);
    // An exchange started in time may still finish and use the code.
    let in_flight = last_session_ms.is_some_and(|last| now_ms <= last + window_ms);
    if in_flight {
        None
    } else if attempts_left <= 0 {
        Some("exhausted")
    } else if now_ms > expires_ms {
        Some("expired")
    } else {
        None
    }
}

/// `fusion master pair`: shows a new code and waits until a Worker uses it
/// or it stops being valid.
pub async fn pair_command(data_dir: &Path, ttl: Duration, require_approval: bool) -> Result<()> {
    let connection = open_database(data_dir)?;
    let (id, code) = create_code(&connection, ttl, require_approval, now_unix_ms()?)?;
    let shown = code_pairing::format_code(&code);
    println!(
        "{}",
        t!("Pairing code: {shown}", "Código de emparejamiento: {shown}")
    );
    let minutes = ttl.as_secs().div_ceil(60);
    println!(
        "{}",
        t!(
            "Valid for {minutes} min, for one Worker, with {MAX_ATTEMPTS} attempts. On the new Worker run: fusion worker join <Master IP>",
            "Vale {minutes} min, para un Worker, con {MAX_ATTEMPTS} intentos. En el Worker nuevo ejecuta: fusion worker join <IP del Master>"
        )
    );
    if require_approval {
        println!(
            "{}",
            t!(
                "The Worker will still need: fusion master approve <node-id>",
                "Después el Worker necesitará: fusion master approve <id-del-nodo>"
            )
        );
    }
    println!(
        "{}",
        t!(
            "The Master (fusion master start) must be running. Waiting... (Ctrl+C cancels the code)",
            "El Master (fusion master start) tiene que estar en marcha. Esperando... (Ctrl+C cancela el código)"
        )
    );
    let mut interval = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            result = tokio::signal::ctrl_c() => {
                result.with_context(|| fusion_i18n::t!("waiting for Ctrl+C", "esperando Ctrl+C"))?;
                connection.execute(
                    "UPDATE pairing_codes SET state = 'cancelled' WHERE id = ?1 AND state = 'active'",
                    [id],
                )?;
                println!("{}", t!("Code cancelled.", "Código cancelado."));
                return Ok(());
            }
        }
        match code_state(&connection, id, now_unix_ms()?)? {
            CodeState::Active { .. } => {}
            CodeState::Used { node_id, node_name } => {
                if require_approval {
                    println!(
                        "{}",
                        t!(
                            "{node_name} ({node_id}) used the code and is waiting for approval: fusion master approve {node_id}",
                            "{node_name} ({node_id}) usó el código y espera aprobación: fusion master approve {node_id}"
                        )
                    );
                } else {
                    println!(
                        "{}",
                        t!(
                            "{node_name} ({node_id}) has joined.",
                            "{node_name} ({node_id}) se ha unido."
                        )
                    );
                }
                return Ok(());
            }
            CodeState::Expired => bail!(t!(
                "the code expired before a Worker used it",
                "el código caducó antes de que lo usara un Worker"
            )),
            CodeState::Exhausted => bail!(
                "{}",
                fusion_i18n::t!(
                    "the code was invalidated after {MAX_ATTEMPTS} attempts with a wrong code; run `fusion master pair` again",
                    "el código se ha anulado tras {MAX_ATTEMPTS} intentos con un código equivocado; ejecuta otra vez `fusion master pair`"
                )
            ),
            CodeState::Replaced => bail!(
                "{}",
                fusion_i18n::t!(
                    "a newer code replaced this one",
                    "un código más nuevo ha sustituido a este"
                )
            ),
            CodeState::Cancelled => bail!(
                "{}",
                fusion_i18n::t!("the code was cancelled", "el código se canceló")
            ),
        }
    }
}

struct ActiveCode {
    id: i64,
    code: String,
    require_approval: bool,
}

/// Spends one attempt of the active code, or explains why there is none.
fn take_attempt(connection: &mut Connection, now_ms: i64) -> Result<ActiveCode, Status> {
    let internal = |error: rusqlite::Error| Status::internal(format!("pairing codes: {error}"));
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(internal)?;
    let row: Option<(i64, String, i64, i64, Option<i64>, bool)> = transaction
        .query_row(
            "SELECT id, code, expires_ms, attempts_left, last_session_ms, require_approval
             FROM pairing_codes WHERE state = 'active' ORDER BY id DESC LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()
        .map_err(internal)?;
    let Some((id, code, expires_ms, attempts_left, last_session_ms, require_approval)) = row else {
        return Err(Status::failed_precondition(
            "no pairing code is active; run `fusion master pair` on the Master",
        ));
    };
    if now_ms > expires_ms || attempts_left <= 0 {
        if let Some(final_state) =
            finished_state(now_ms, expires_ms, attempts_left, last_session_ms)
        {
            transaction
                .execute(
                    "UPDATE pairing_codes SET state = ?2 WHERE id = ?1",
                    params![id, final_state],
                )
                .map_err(internal)?;
            transaction.commit().map_err(internal)?;
        }
        return Err(Status::failed_precondition(if now_ms > expires_ms {
            fusion_i18n::t!(
                "the pairing code has expired; run `fusion master pair` again",
                "el código de emparejamiento ha caducado; ejecuta otra vez `fusion master pair`"
            )
        } else {
            fusion_i18n::t!(
                "the pairing code has no attempts left; run `fusion master pair` again",
                "al código de emparejamiento no le quedan intentos; ejecuta otra vez `fusion master pair`"
            )
        }));
    }
    transaction
        .execute(
            "UPDATE pairing_codes SET attempts_left = attempts_left - 1, last_session_ms = ?2
             WHERE id = ?1",
            params![id, now_ms],
        )
        .map_err(internal)?;
    transaction.commit().map_err(internal)?;
    Ok(ActiveCode {
        id,
        code,
        require_approval,
    })
}

struct PendingSession {
    code_id: i64,
    require_approval: bool,
    key: SessionKey,
    started: Instant,
}

#[derive(Clone)]
pub struct CodePairingApi {
    data_dir: PathBuf,
    ca_pem: Arc<String>,
    sessions: Arc<Mutex<HashMap<String, PendingSession>>>,
    limiter: Arc<RateLimiter>,
}

impl CodePairingApi {
    pub fn new(data_dir: PathBuf, ca_pem: String) -> Self {
        Self {
            data_dir,
            ca_pem: Arc::new(ca_pem),
            sessions: Arc::default(),
            limiter: Arc::new(RateLimiter::new(SESSION_INTERVAL)),
        }
    }

    #[cfg(test)]
    fn without_rate_limit(data_dir: PathBuf, ca_pem: String) -> Self {
        Self {
            limiter: Arc::new(RateLimiter::new(Duration::ZERO)),
            ..Self::new(data_dir, ca_pem)
        }
    }

    fn database(&self) -> Result<Connection, Status> {
        open_database(&self.data_dir)
            .map_err(|error| Status::internal(format!("opening pairing database: {error}")))
    }
}

fn clock() -> Result<i64, Status> {
    now_unix_ms().map_err(|error| Status::internal(format!("reading system clock: {error}")))
}

#[tonic::async_trait]
impl CodePairingService for CodePairingApi {
    async fn start_code_pairing(
        &self,
        request: Request<CodePairingStart>,
    ) -> Result<Response<CodePairingChallenge>, Status> {
        let worker_message = request.into_inner().spake_message;
        if worker_message.is_empty() || worker_message.len() > 256 {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "invalid pairing message",
                "mensaje de emparejamiento no válido"
            )));
        }
        if !self.limiter.try_acquire_at(Instant::now()) {
            return Err(Status::resource_exhausted(
                "too many pairing attempts; try again in a few seconds",
            ));
        }
        let mut connection = self.database()?;
        let code = take_attempt(&mut connection, clock()?)?;
        // The attempt is already spent: a malformed message also counts.
        let (key, master_message) = code_pairing::master_respond(&code.code, &worker_message)
            .map_err(|error| Status::invalid_argument(format!("{error:#}")))?;
        let ca_mac = key.sign_ca(&self.ca_pem);
        let session_id = uuid::Uuid::new_v4().to_string();
        let mut sessions = self.sessions.lock().expect("pairing sessions lock");
        sessions.retain(|_, session| session.started.elapsed() <= SESSION_TIMEOUT);
        sessions.insert(
            session_id.clone(),
            PendingSession {
                code_id: code.id,
                require_approval: code.require_approval,
                key,
                started: Instant::now(),
            },
        );
        Ok(Response::new(CodePairingChallenge {
            session_id,
            spake_message: master_message,
            ca_pem: self.ca_pem.to_string(),
            ca_mac,
        }))
    }

    async fn finish_code_pairing(
        &self,
        request: Request<CodePairingFinish>,
    ) -> Result<Response<CodePairingResult>, Status> {
        let finish = request.into_inner();
        // A session serves one finish attempt, right or wrong.
        let session = self
            .sessions
            .lock()
            .expect("pairing sessions lock")
            .remove(&finish.session_id)
            .filter(|session| session.started.elapsed() <= SESSION_TIMEOUT)
            .ok_or_else(|| {
                Status::failed_precondition(fusion_i18n::t!(
                    "unknown or expired pairing session",
                    "sesión de emparejamiento desconocida o caducada"
                ))
            })?;
        let node_id = uuid::Uuid::parse_str(&finish.node_id)
            .map_err(|_| {
                Status::invalid_argument(fusion_i18n::t!(
                    "node_id must be a UUID",
                    "node_id tiene que ser un UUID"
                ))
            })?
            .to_string();
        if finish.node_name.trim().is_empty()
            || finish.node_name.len() > 128
            || finish.certificate_signing_request_pem.len() > 16_384
        {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "invalid pairing request fields",
                "campos de la petición de emparejamiento no válidos"
            )));
        }
        if !session.key.verify_request(
            &finish.node_id,
            &finish.node_name,
            &finish.certificate_signing_request_pem,
            &finish.request_mac,
        ) {
            return Err(Status::permission_denied(fusion_i18n::t!(
                "the pairing exchange failed authentication",
                "el intercambio del emparejamiento no pasó la autenticación"
            )));
        }
        validate_worker_csr(&finish.certificate_signing_request_pem).map_err(|_| {
            Status::invalid_argument(fusion_i18n::t!(
                "invalid Worker certificate signing request",
                "petición de firma de certificado del Worker no válida"
            ))
        })?;

        let mut connection = self.database()?;
        let internal = |error: rusqlite::Error| Status::internal(format!("pairing: {error}"));
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(internal)?;
        let still_active: bool = transaction
            .query_row(
                "SELECT state = 'active' FROM pairing_codes WHERE id = ?1",
                [session.code_id],
                |row| row.get(0),
            )
            .map_err(internal)?;
        if !still_active {
            return Err(Status::failed_precondition(fusion_i18n::t!(
                "the pairing code was already used, replaced or cancelled",
                "el código de emparejamiento ya se usó, se sustituyó o se canceló"
            )));
        }
        let certificate_pem = if session.require_approval {
            String::new()
        } else {
            sign_worker_csr(
                &self.data_dir,
                &node_id,
                &finish.certificate_signing_request_pem,
            )
            .map_err(|error| Status::internal(format!("signing the certificate: {error:#}")))?
        };
        let state = if session.require_approval { 1 } else { 2 };
        transaction
            .execute(
                "INSERT INTO pairing_requests (node_id, node_name, csr_pem, state, certificate_pem)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    node_id,
                    finish.node_name,
                    finish.certificate_signing_request_pem,
                    state,
                    certificate_pem
                ],
            )
            .map_err(|error| match error {
                rusqlite::Error::SqliteFailure(code, _)
                    if code.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    Status::already_exists(fusion_i18n::t!(
                        "a Worker with this ID already exists",
                        "ya existe un Worker con este ID"
                    ))
                }
                other => internal(other),
            })?;
        transaction
            .execute(
                "UPDATE pairing_codes SET state = 'used', node_id = ?2, node_name = ?3
                 WHERE id = ?1",
                params![session.code_id, node_id, finish.node_name],
            )
            .map_err(internal)?;
        transaction.commit().map_err(internal)?;

        let approved = !session.require_approval;
        let name = &finish.node_name;
        let waiting = if approved {
            String::new()
        } else {
            t!(
                "; waiting for `fusion master approve`",
                "; espera `fusion master approve`"
            )
        };
        println!(
            "{}",
            t!(
                "{name} ({node_id}) paired with a code{waiting}.",
                "{name} ({node_id}) emparejado con código{waiting}."
            )
        );
        Ok(Response::new(CodePairingResult {
            state: if approved {
                PairingState::Approved
            } else {
                PairingState::Pending
            } as i32,
            result_mac: session.key.sign_result(approved, &certificate_pem),
            certificate_pem,
        }))
    }
}

#[cfg(test)]
mod tests {
    use fusion_network::code_pairing::WorkerHandshake;

    use super::*;

    struct Fixture {
        _directory: tempfile::TempDir,
        connection: Connection,
        api: CodePairingApi,
        ca_pem: String,
    }

    fn fixture() -> Result<Fixture> {
        let directory = tempfile::tempdir()?;
        let identity = fusion_network::master_identity(directory.path(), None, &[])?;
        crate::initialize_database(directory.path())?;
        let connection = open_database(directory.path())?;
        let api = CodePairingApi::without_rate_limit(
            directory.path().to_path_buf(),
            identity.ca_pem.clone(),
        );
        Ok(Fixture {
            _directory: directory,
            connection,
            api,
            ca_pem: identity.ca_pem,
        })
    }

    struct Started {
        key: Result<SessionKey>,
        session_id: String,
        ca_pem: String,
        ca_mac: Vec<u8>,
    }

    async fn start(api: &CodePairingApi, code: &str) -> Result<Started, Status> {
        let handshake = WorkerHandshake::start(code).expect("handshake");
        let challenge = api
            .start_code_pairing(Request::new(CodePairingStart {
                spake_message: handshake.message().to_vec(),
            }))
            .await?
            .into_inner();
        Ok(Started {
            key: handshake.finish(&challenge.spake_message),
            session_id: challenge.session_id,
            ca_pem: challenge.ca_pem,
            ca_mac: challenge.ca_mac,
        })
    }

    async fn finish(
        api: &CodePairingApi,
        started: &Started,
        node_id: &str,
    ) -> Result<CodePairingResult, Status> {
        let key = started.key.as_ref().expect("key");
        let (csr, _) = fusion_network::create_worker_csr(node_id, "t410").expect("csr");
        Ok(api
            .finish_code_pairing(Request::new(CodePairingFinish {
                session_id: started.session_id.clone(),
                node_id: node_id.to_owned(),
                node_name: "t410".to_owned(),
                request_mac: key.sign_request(node_id, "t410", &csr),
                certificate_signing_request_pem: csr,
            }))
            .await?
            .into_inner())
    }

    fn new_node_id() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    fn request_state(connection: &Connection, node_id: &str) -> Result<(i32, String)> {
        Ok(connection.query_row(
            "SELECT state, certificate_pem FROM pairing_requests WHERE node_id = ?1",
            [node_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    #[tokio::test]
    async fn the_right_code_pairs_once() -> Result<()> {
        let f = fixture()?;
        let (id, code) = create_code(&f.connection, DEFAULT_TTL, false, now_unix_ms()?)?;
        let started = start(&f.api, &code).await?;
        assert_eq!(started.ca_pem, f.ca_pem);
        let key = started.key.as_ref().expect("key");
        key.verify_ca(&started.ca_pem, &started.ca_mac)?;

        let node_id = new_node_id();
        let result = finish(&f.api, &started, &node_id).await?;
        assert_eq!(result.state, PairingState::Approved as i32);
        key.verify_result(true, &result.certificate_pem, &result.result_mac)?;
        let (state, certificate) = request_state(&f.connection, &node_id)?;
        assert_eq!((state, certificate), (2, result.certificate_pem));
        assert_eq!(
            code_state(&f.connection, id, now_unix_ms()?)?,
            CodeState::Used {
                node_id,
                node_name: "t410".to_owned()
            }
        );
        // Single use: the code no longer starts exchanges.
        let status = start(&f.api, &code).await.err().expect("used code");
        assert_eq!(status.code(), tonic::Code::FailedPrecondition);
        Ok(())
    }

    #[tokio::test]
    async fn three_wrong_codes_invalidate_the_code() -> Result<()> {
        let f = fixture()?;
        let (id, code) = create_code(&f.connection, DEFAULT_TTL, false, now_unix_ms()?)?;
        let wrong = if code == "000000" { "111111" } else { "000000" };
        for attempts_left in [2, 1, 0] {
            let started = start(&f.api, wrong).await?;
            let key = started.key.as_ref().expect("key");
            assert!(key.verify_ca(&started.ca_pem, &started.ca_mac).is_err());
            // A Worker that ignored the bad MAC is refused too.
            let status = finish(&f.api, &started, &new_node_id())
                .await
                .expect_err("wrong");
            assert_eq!(status.code(), tonic::Code::PermissionDenied);
            let left: i64 = f.connection.query_row(
                "SELECT attempts_left FROM pairing_codes WHERE id = ?1",
                [id],
                |row| row.get(0),
            )?;
            assert_eq!(left, attempts_left);
        }
        // Even the right code is refused now.
        let status = start(&f.api, &code).await.err().expect("no attempts left");
        assert!(status.message().contains("no attempts left"), "{status}");
        let later = now_unix_ms()? + 11_000;
        assert_eq!(code_state(&f.connection, id, later)?, CodeState::Exhausted);
        let pairings: i64 =
            f.connection
                .query_row("SELECT COUNT(*) FROM pairing_requests", [], |row| {
                    row.get(0)
                })?;
        assert_eq!(pairings, 0);
        Ok(())
    }

    #[tokio::test]
    async fn tampered_requests_and_reused_sessions_are_refused() -> Result<()> {
        let f = fixture()?;
        let (_, code) = create_code(&f.connection, DEFAULT_TTL, false, now_unix_ms()?)?;
        let started = start(&f.api, &code).await?;
        let key = started.key.as_ref().expect("key");
        let node_id = new_node_id();
        let (csr, _) = fusion_network::create_worker_csr(&node_id, "t410")?;
        let status = f
            .api
            .finish_code_pairing(Request::new(CodePairingFinish {
                session_id: started.session_id.clone(),
                node_id: node_id.clone(),
                node_name: "impostor".to_owned(),
                request_mac: key.sign_request(&node_id, "t410", &csr),
                certificate_signing_request_pem: csr,
            }))
            .await
            .expect_err("tampered name");
        assert_eq!(status.code(), tonic::Code::PermissionDenied);
        // The session is gone after one finish attempt.
        let status = finish(&f.api, &started, &node_id)
            .await
            .expect_err("reused");
        assert_eq!(status.code(), tonic::Code::FailedPrecondition);
        Ok(())
    }

    #[tokio::test]
    async fn approval_can_still_be_required() -> Result<()> {
        let f = fixture()?;
        let (_, code) = create_code(&f.connection, DEFAULT_TTL, true, now_unix_ms()?)?;
        let started = start(&f.api, &code).await?;
        let node_id = new_node_id();
        let result = finish(&f.api, &started, &node_id).await?;
        assert_eq!(result.state, PairingState::Pending as i32);
        assert!(result.certificate_pem.is_empty());
        let key = started.key.as_ref().expect("key");
        key.verify_result(false, "", &result.result_mac)?;
        assert_eq!(request_state(&f.connection, &node_id)?, (1, String::new()));
        Ok(())
    }

    #[tokio::test]
    async fn an_expired_code_cannot_pair() -> Result<()> {
        let f = fixture()?;
        // Created 11 minutes ago with the default 10-minute lifetime.
        let created = now_unix_ms()? - 11 * 60 * 1000;
        let (id, code) = create_code(&f.connection, DEFAULT_TTL, false, created)?;
        let status = start(&f.api, &code).await.err().expect("expired code");
        assert_eq!(status.code(), tonic::Code::FailedPrecondition);
        assert!(
            status.message().contains("expired") && status.message().contains("fusion master pair"),
            "{status}"
        );
        assert_eq!(
            code_state(&f.connection, id, now_unix_ms()?)?,
            CodeState::Expired
        );
        // It stays unusable and no attempt was spent on it.
        let status = start(&f.api, &code).await.err().expect("still expired");
        assert_eq!(status.code(), tonic::Code::FailedPrecondition);
        let pairings: i64 =
            f.connection
                .query_row("SELECT COUNT(*) FROM pairing_requests", [], |row| {
                    row.get(0)
                })?;
        assert_eq!(pairings, 0);
        Ok(())
    }

    #[tokio::test]
    async fn an_exchange_started_in_time_may_finish_after_expiry() -> Result<()> {
        let f = fixture()?;
        let (id, code) = create_code(
            &f.connection,
            Duration::from_secs(60),
            false,
            now_unix_ms()?,
        )?;
        let started = start(&f.api, &code).await?;
        // The code expires while the Worker is finishing (within 10 s).
        f.connection.execute(
            "UPDATE pairing_codes SET expires_ms = ?2 WHERE id = ?1",
            params![id, now_unix_ms()? - 1],
        )?;
        let result = finish(&f.api, &started, &new_node_id()).await?;
        assert_eq!(result.state, PairingState::Approved as i32);
        Ok(())
    }

    #[test]
    fn codes_expire_and_are_replaced() -> Result<()> {
        let directory = tempfile::tempdir()?;
        crate::initialize_database(directory.path())?;
        let mut connection = open_database(directory.path())?;
        let now = now_unix_ms()?;
        let (first, _) = create_code(&connection, Duration::from_secs(60), false, now)?;
        let (second, _) = create_code(&connection, Duration::from_secs(60), false, now)?;
        assert_eq!(code_state(&connection, first, now)?, CodeState::Replaced);
        assert_eq!(
            code_state(&connection, second, now)?,
            CodeState::Active { attempts_left: 3 }
        );
        let status = take_attempt(&mut connection, now + 61_000)
            .err()
            .expect("expired");
        assert!(status.message().contains("expired"), "{status}");
        assert_eq!(
            code_state(&connection, second, now + 61_000)?,
            CodeState::Expired
        );
        Ok(())
    }

    #[test]
    fn ttl_accepts_units_within_limits() {
        assert_eq!(parse_ttl("10m"), Ok(Duration::from_secs(600)));
        assert_eq!(parse_ttl("90s"), Ok(Duration::from_secs(90)));
        assert_eq!(parse_ttl("1h"), Ok(Duration::from_secs(3600)));
        assert_eq!(parse_ttl("120"), Ok(Duration::from_secs(120)));
        for bad in ["10x", "", "5s", "2h", "-1m"] {
            assert!(parse_ttl(bad).is_err(), "{bad:?}");
        }
    }
}
