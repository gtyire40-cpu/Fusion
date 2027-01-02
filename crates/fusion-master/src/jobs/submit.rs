//! Sending jobs: what is asked, checked and queued, cancelled or done again.

use super::*;

#[derive(Clone)]
pub struct SubmitOptions {
    /// `None`: the Master chooses (Phase 5a).
    pub node: Option<String>,
    pub job_type: String,
    pub args: Vec<String>,
    /// `None`: [`DEFAULT_TIMEOUT_SECS`], or less if the job type allows less.
    pub timeout_secs: Option<u64>,
    pub retries: u32,
    /// Failure causes that use those retries ([`RETRY_CAUSES`]); empty:
    /// only `disconnect`.
    pub retry_on: Vec<String>,
    /// -1 low, 0 normal, 1 high: higher goes first, then older.
    pub priority: i64,
    pub memory_max_bytes: Option<u64>,
    pub cpu_millicores: Option<u32>,
    /// FCM: `--memory auto`, `--cpus auto`: the Master chooses the limit
    /// from what jobs like it used (see jobs/fit.rs).
    pub auto_memory: bool,
    pub auto_cpu: bool,
    pub pids_max: Option<u64>,
    /// Minimum logical CPUs the Worker must have.
    pub min_cpus: Option<u32>,
    /// Minimum memory the Worker must have available when the job arrives.
    pub min_memory_bytes: Option<u64>,
    /// Accepted CPU architectures; empty accepts any.
    pub architectures: Vec<String>,
    /// Alfa 1a: input files on this machine, and the path each gets in the
    /// job's in/ folder.
    pub files: Vec<(PathBuf, String)>,
    /// Alfa 1a: only Workers whose job type declares this version.
    pub type_version: Option<String>,
    /// Alfa 1b: the private network it joins, shared with the other jobs
    /// submitted with the same name while they run.
    pub network: Option<String>,
    /// Predictive Compute 1b: a speculative job, useful for this many
    /// seconds (then cancelled if nobody asked for it).
    pub useful_for_secs: Option<u64>,
    /// `--at`: it does not start before this instant ([`parse_at`]).
    pub not_before_ms: Option<i64>,
}

/// `--at`: `HH:MM`, the next time this machine's clock shows it, or
/// `YYYY-MM-DD HH:MM`. As an instant, so changing the time zone later does
/// not move it. Of an hour that the clock change repeats, the second one.
pub fn parse_at(text: &str) -> Result<i64> {
    at_instant(text, now_unix_ms()?)
}

pub(super) fn at_instant(text: &str, now_ms: i64) -> Result<i64> {
    let sql = Connection::open_in_memory()?;
    let shape = |pattern: &str| {
        text.len() == pattern.len()
            && text.bytes().zip(pattern.bytes()).all(|(byte, like)| {
                if like == b'0' {
                    byte.is_ascii_digit()
                } else {
                    byte == like
                }
            })
    };
    // SQLite moves an hour that does not exist (and 30 February) without a
    // word: only a time that reads the same on the way back is right.
    let instant = |local: &str| -> Result<i64> {
        let secs: Option<i64> = sql.query_row(
            "SELECT secs FROM (SELECT CAST(strftime('%s', ?1, 'utc') AS INTEGER) AS secs)
             WHERE strftime('%Y-%m-%d %H:%M', secs, 'unixepoch', 'localtime') = ?1
             UNION ALL SELECT NULL LIMIT 1",
            [local],
            |row| row.get(0),
        )?;
        let secs = secs.with_context(|| {
            fusion_i18n::t!(
                "--at: {local} does not exist on this machine's clock",
                "--at: {local} no existe en el reloj de este equipo"
            )
        })?;
        Ok(secs * 1000)
    };
    if shape("00:00") {
        let day = |change: &str| -> Result<String> {
            Ok(sql.query_row(
                "SELECT strftime('%Y-%m-%d', ?1, 'unixepoch', 'localtime', ?2)",
                params![now_ms / 1000, change],
                |row| row.get(0),
            )?)
        };
        let today = instant(&format!("{} {text}", day("+0 days")?));
        match today {
            Ok(at) if at <= now_ms => {}
            other => return other,
        }
        return instant(&format!("{} {text}", day("+1 day")?));
    }
    if !shape("0000-00-00 00:00") {
        bail!(fusion_i18n::t!(
            "--at {text:?}: use HH:MM or \"YYYY-MM-DD HH:MM\"",
            "--at {text:?}: usa HH:MM o \"AAAA-MM-DD HH:MM\""
        ));
    }
    let at = instant(text)?;
    if at <= now_ms {
        bail!(fusion_i18n::t!(
            "--at {text}: that time has already passed",
            "--at {text}: esa hora ya ha pasado"
        ));
    }
    Ok(at)
}

/// An instant as this machine's clock shows it, with its distance to UTC:
/// `2026-12-24 23:00 (UTC+01:00)`.
pub(super) fn local_time(at_ms: i64) -> Result<String> {
    Ok(Connection::open_in_memory()?.query_row(
        "SELECT strftime('%Y-%m-%d %H:%M', ?1, 'unixepoch', 'localtime') || ' (UTC' ||
                CASE WHEN away < 0 THEN '-' ELSE '+' END || strftime('%H:%M', abs(away), 'unixepoch') || ')'
         FROM (SELECT CAST(strftime('%s', ?1, 'unixepoch', 'localtime') AS INTEGER) - ?1 AS away)",
        [at_ms / 1000],
        |row| row.get(0),
    )?)
}

/// What `--at` means, said when the job or batch is queued.
pub(crate) fn say_at(not_before_ms: Option<i64>, files: bool) -> Result<()> {
    let Some(at) = not_before_ms else {
        return Ok(());
    };
    let time = local_time(at)?;
    println!(
        "{}",
        t!(
            "It starts at {time}, or as soon after that as the Master and a Worker are ready.",
            "Empieza el {time}, o en cuanto el Master y un Worker estén listos después."
        )
    );
    if files {
        println!(
            "{}",
            t!(
                "Its files were copied now: what you change in them later does not go in.",
                "Sus archivos se han copiado ahora: lo que cambies después en ellos no entra."
            )
        );
    }
    Ok(())
}

pub fn submit_job(data_dir: &Path, options: SubmitOptions) -> Result<String> {
    say_fit(data_dir, &options)?;
    let chosen = options.node.is_some();
    let (at, files) = (options.not_before_ms, !options.files.is_empty());
    let (job_id, node_name) = queue_job(data_dir, options)?;
    if chosen {
        println!(
            "{}",
            t!(
                "Job {job_id} queued on {node_name}.",
                "Trabajo {job_id} en cola en {node_name}."
            )
        );
    } else {
        println!(
            "{}",
            t!(
                "Job {job_id} queued; the Master chooses its Worker.",
                "Trabajo {job_id} en cola; el Master elige su Worker."
            )
        );
        println!(
            "{}",
            t!(
                "See where and why with: fusion job show {job_id}",
                "Dónde y por qué: fusion job show {job_id}"
            )
        );
    }
    say_at(at, files)?;
    println!(
        "{}",
        t!(
            "Follow it with: fusion job logs {job_id} --follow",
            "Para seguirlo: fusion job logs {job_id} --follow"
        )
    );
    Ok(job_id)
}

/// Checks and queues a job: its ID and the name of its Worker (empty
/// when the Master chooses).
pub(crate) fn queue_job(data_dir: &Path, options: SubmitOptions) -> Result<(String, String)> {
    use rusqlite::TransactionBehavior::Immediate;
    let mut connection = open_database(data_dir)?;
    // Copied before the queue is locked: gigabytes take seconds, and nobody
    // else, the Master included, could write meanwhile. Tried first without
    // them, and undone: nothing is copied for a job that is refused anyway.
    let inputs = if options.files.is_empty() {
        Vec::new()
    } else {
        let trial = connection.transaction_with_behavior(Immediate)?;
        queue_piece(&trial, options.clone(), &[], None)?;
        trial.rollback()?;
        store_inputs(data_dir, &options.files)?
    };
    // Immediate: two jobs sent at once to one --network never take the
    // same free address.
    let transaction = connection.transaction_with_behavior(Immediate)?;
    let queued = queue_piece(&transaction, options, &inputs, None)?;
    transaction.commit()?;
    Ok(queued)
}

/// One piece of a batch (Alfa 1a): its batch, its range and how many pieces
/// the batch has.
pub(crate) struct Piece<'a> {
    pub batch_id: &'a str,
    pub first: u64,
    pub last: u64,
    pub pieces: u64,
}

/// `inputs`: its files, already in the store (see [`store_inputs`]).
pub(crate) fn queue_piece(
    connection: &Connection,
    mut options: SubmitOptions,
    inputs: &[artifact::Entry],
    piece: Option<Piece<'_>>,
) -> Result<(String, String)> {
    // FCM off in «Choose»: no limits chosen by Fusion, as before `auto`.
    if !super::choices::on(connection, super::choices::LIMITS)? {
        (options.auto_memory, options.auto_cpu) = (false, false);
    }
    if options.job_type.is_empty() || options.job_type.len() > 64 {
        bail!(
            "{}",
            fusion_i18n::t!(
                "job type must contain 1 to 64 characters",
                "el tipo de trabajo debe tener de 1 a 64 caracteres"
            )
        );
    }
    if options.timeout_secs == Some(0) {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--timeout must be greater than zero",
                "--timeout debe ser mayor que cero"
            )
        );
    }
    if options.retries > 10 {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--retries must be 10 or less",
                "--retries debe ser 10 o menos"
            )
        );
    }
    if options.pids_max == Some(0) {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--pids must be greater than zero",
                "--pids debe ser mayor que cero"
            )
        );
    }
    if options.min_cpus == Some(0) {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--min-cpus must be greater than zero",
                "--min-cpus debe ser mayor que cero"
            )
        );
    }
    if options.min_memory_bytes == Some(0) {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--min-memory must be greater than zero",
                "--min-memory debe ser mayor que cero"
            )
        );
    }
    // Sent with --node: the Master is not choosing its Worker, so what
    // `auto` means goes in now (dispatch fills it in for the ones it
    // places). A piece of a batch too: with --node they all get what was
    // known when the batch was queued.
    // shortcut: fit per piece (0.13 ms each); group them if a pinned batch
    // of thousands of pieces ever takes too long to queue.
    if options.node.is_some() && (options.auto_memory || options.auto_cpu) {
        let fit = super::fit::fit(connection, &options.job_type, None, now_unix_ms()?)?;
        if options.auto_memory {
            options.memory_max_bytes = fit.memory_bytes;
        }
        if options.auto_cpu {
            options.cpu_millicores = fit.cpu_millicores;
        }
    }
    let mut retry_on: Vec<&str> = Vec::new();
    for cause in &options.retry_on {
        let Some(known) = RETRY_CAUSES.iter().find(|known| **known == cause.as_str()) else {
            bail!(fusion_i18n::t!(
                "--retry-on: unknown cause {cause:?} (use {})",
                "--retry-on: causa desconocida {cause:?} (usa {})",
                RETRY_CAUSES.join(", ")
            ));
        };
        if !retry_on.contains(known) {
            retry_on.push(known);
        }
    }
    if retry_on.is_empty() {
        retry_on.push("disconnect");
    }
    if !(-1..=1).contains(&options.priority) {
        bail!(
            "{}",
            fusion_i18n::t!(
                "priority must be -1, 0 or 1",
                "la prioridad debe ser -1, 0 o 1"
            )
        );
    }
    let priority = match options.useful_for_secs {
        None => options.priority,
        Some(secs) if !(1..=7 * 86_400).contains(&secs) => {
            bail!(fusion_i18n::t!(
                "--useful-for: from 1 second to 7 days",
                "--useful-for: de 1 segundo a 7 días"
            ))
        }
        Some(_) if options.node.is_some() || options.network.is_some() => bail!(
            "{}",
            fusion_i18n::t!(
                "--speculative: the Master chooses its Worker (one where its type is cacheable), without --node or --network",
                "--speculative: el Master elige su Worker (uno donde su tipo sea cacheable), sin --node ni --network"
            )
        ),
        Some(_) => SPECULATIVE,
    };
    let mut architectures = Vec::new();
    for name in &options.architectures {
        let architecture =
            fusion_discovery::normalize_architecture(name).context("--architectures")?;
        if !architectures.contains(&architecture) {
            architectures.push(architecture);
        }
    }
    let (node_id, node_name) = match &options.node {
        Some(node) => resolve_node(connection, node)?,
        None => (UNCHOSEN.to_owned(), String::new()),
    };
    if options.node.is_some() && is_revoked(connection, &node_id)? {
        bail!(
            "{}",
            fusion_i18n::t!(
                "{node_name} ({node_id}) has been revoked; it cannot receive jobs",
                "{node_name} ({node_id}) está revocado; no puede recibir trabajos"
            )
        );
    }
    // More than the machine has at all never fits: said now, instead of a
    // job that waits until cancelled.
    if let (Some(_), Some(asked)) = (&options.node, options.memory_max_bytes) {
        let total: Option<i64> = connection
            .query_row(
                "SELECT json_extract(capabilities_json, '$.memory.total_bytes') FROM nodes
                 WHERE node_id = ?1",
                [&node_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        if let Some(total) = total.and_then(|total| u64::try_from(total).ok()) {
            if asked > total {
                let (asked, total) = (format_bytes(asked), format_bytes(total));
                bail!(
                    "{}",
                    fusion_i18n::t!(
                        "--memory {asked}: {node_name} has {total} in all, so it would never fit there",
                        "--memory {asked}: {node_name} tiene {total} en total, así que nunca cabría allí"
                    )
                );
            }
        }
    }
    let net_address = match &options.network {
        Some(run) => Some(network_address(connection, run)?),
        None => None,
    };
    let job_id = uuid::Uuid::new_v4().to_string();
    connection.execute(
        "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state, max_attempts,
                           created_ms, memory_max_bytes, cpu_millicores, pids_max,
                           req_min_cpus, req_min_memory_bytes, req_architectures,
                           timeout_default, placement, priority, retry_on, inputs_json,
                           batch_id, batch_first, batch_last, req_type_version,
                           run_id, net_address, useful_until_ms, hint_until_ms, batch_pieces,
                           not_before_ms, auto_limits, foresee)
         VALUES (?1, ?2, ?3, ?4, ?5, 'queued', ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                 ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?25, ?26, ?27, ?28, ?29)",
        params![
            job_id,
            node_id,
            options.job_type,
            serde_json::to_string(&options.args)?,
            i64::try_from(options.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS)).with_context(
                || fusion_i18n::t!("--timeout is too large", "--timeout es demasiado grande")
            )?,
            i64::from(options.retries) + 1,
            now_unix_ms()?,
            options
                .memory_max_bytes
                .map(i64::try_from)
                .transpose()
                .with_context(|| fusion_i18n::t!(
                    "--memory is too large",
                    "--memory es demasiado grande"
                ))?,
            options.cpu_millicores,
            options
                .pids_max
                .map(i64::try_from)
                .transpose()
                .with_context(|| fusion_i18n::t!(
                    "--pids is too large",
                    "--pids es demasiado grande"
                ))?,
            options.min_cpus,
            options
                .min_memory_bytes
                .map(i64::try_from)
                .transpose()
                .with_context(|| fusion_i18n::t!(
                    "--min-memory is too large",
                    "--min-memory es demasiado grande"
                ))?,
            (!architectures.is_empty()).then(|| architectures.join(",")),
            options.timeout_secs.is_none(),
            options.node.is_none().then_some(CHOOSING),
            priority,
            retry_on.join(","),
            (!inputs.is_empty())
                .then(|| serde_json::to_string(&inputs))
                .transpose()?,
            piece.as_ref().map(|piece| piece.batch_id),
            piece
                .as_ref()
                .map(|piece| i64::try_from(piece.first))
                .transpose()?,
            piece
                .as_ref()
                .map(|piece| i64::try_from(piece.last))
                .transpose()?,
            options.type_version,
            options.network,
            net_address,
            options
                .useful_for_secs
                .map(|secs| -> Result<i64> { Ok(now_unix_ms()? + i64::try_from(secs)? * 1000) })
                .transpose()?,
            piece
                .as_ref()
                .map(|piece| i64::try_from(piece.pieces))
                .transpose()?,
            options.not_before_ms,
            auto_bits(options.auto_memory, options.auto_cpu),
            (piece.is_none() && options.network.is_none() && options.useful_for_secs.is_none())
                .then_some(CAME),
        ],
    )?;
    Ok((job_id, node_name))
}

/// "address name" for each named member of `run` that waits or runs.
pub(super) fn run_hosts(connection: &Connection, run: &str) -> Result<Vec<String>> {
    Ok(connection
        .prepare_cached(
            "SELECT net_address, member_name FROM jobs WHERE run_id = ?1
             AND member_name IS NOT NULL AND state IN ('queued', 'dispatched', 'running')
             ORDER BY member_name",
        )?
        .query_map([run], |row| {
            let address: String = row.get(0)?;
            let name: String = row.get(1)?;
            let address = address.split('/').next().unwrap_or_default().to_owned();
            Ok(format!("{address} {name}"))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// The first free address of the private network `run`: one not taken by
/// a job of it that waits or runs.
fn network_address(connection: &Connection, run: &str) -> Result<String> {
    if run.is_empty()
        || run.len() > 64
        || !run
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--network: use 1 to 64 letters, digits, - or _",
                "--network: usa de 1 a 64 letras, cifras, - o _"
            )
        );
    }
    let taken = connection
        .prepare_cached(
            "SELECT net_address FROM jobs WHERE run_id = ?1
             AND state IN ('queued', 'dispatched', 'running')",
        )?
        .query_map([run], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    (1..=254)
        .map(|host| format!("10.77.0.{host}/24"))
        .find(|address| !taken.contains(address))
        .with_context(|| {
            fusion_i18n::t!(
                "network {run} already has 254 jobs",
                "la red {run} ya tiene 254 trabajos"
            )
        })
}

pub fn cancel_job(data_dir: &Path, job: &str) -> Result<()> {
    let (job_id, before_start) = cancel(data_dir, job)?;
    if before_start {
        println!(
            "{}",
            t!(
                "Job {job_id} cancelled before it started.",
                "Trabajo {job_id} cancelado antes de empezar."
            )
        );
    } else {
        println!(
            "{}",
            t!(
                "Cancellation requested for job {job_id}. The Master will stop it on the Worker.",
                "Cancelación pedida para el trabajo {job_id}. El Master lo parará en el Worker."
            )
        );
    }
    Ok(())
}

/// Cancels a job: its ID, and whether it had not started yet (otherwise
/// the Master stops it on its Worker).
pub(crate) fn cancel(data_dir: &Path, job: &str) -> Result<(String, bool)> {
    let mut connection = open_database(data_dir)?;
    let job_id = resolve_job_id(&connection, job)?;
    let now = now_unix_ms()?;
    // Both at once: it may go back to the queue in between.
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let queued = transaction.execute(
        "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, finished_ms = ?2,
                message = 'cancelled before it started'
         WHERE job_id = ?1 AND state = 'queued'",
        params![job_id, now],
    )?;
    if queued == 1 {
        transaction.commit()?;
        return Ok((job_id, true));
    }
    let active = transaction.execute(
        &format!(
            "UPDATE jobs SET cancel_requested = 1, preempted = 0
             WHERE job_id = ?1 AND state IN {ACTIVE_STATES}"
        ),
        [&job_id],
    )?;
    transaction.commit()?;
    if active == 1 {
        return Ok((job_id, false));
    }
    let state: String = connection.query_row(
        "SELECT state FROM jobs WHERE job_id = ?1",
        [&job_id],
        |row| row.get(0),
    )?;
    let state = state_name(&state);
    bail!(t!(
        "job {job_id} already finished ({state})",
        "el trabajo {job_id} ya terminó ({state})"
    ))
}

/// R2: the user queues again a job that ended without completing (one
/// more attempt, chosen again if the Master chose its Worker).
pub fn retry_job(data_dir: &Path, job: &str) -> Result<()> {
    let job_id = retry(data_dir, job)?;
    println!(
        "{}",
        t!(
            "Job {job_id} queued again.",
            "Trabajo {job_id} otra vez en cola."
        )
    );
    println!(
        "{}",
        t!(
            "Follow it with: fusion job logs {job_id} --follow",
            "Para seguirlo: fusion job logs {job_id} --follow"
        )
    );
    Ok(())
}

/// Queues again a job that ended without completing; its ID.
pub(crate) fn retry(data_dir: &Path, job: &str) -> Result<String> {
    let connection = open_database(data_dir)?;
    let job_id = resolve_job_id(&connection, job)?;
    let grouped: bool = connection.query_row(
        "SELECT group_hold IS NOT NULL FROM jobs WHERE job_id = ?1",
        [&job_id],
        |row| row.get(0),
    )?;
    if grouped {
        bail!(t!(
            "job {job_id} is a member of a group, which starts only whole: start the service again",
            "el trabajo {job_id} es miembro de un grupo, que solo arranca entero: arranca el servicio de nuevo"
        ));
    }
    let why = t!(
        "queued again by the user (fusion job retry)",
        "puesto otra vez en cola por el usuario (fusion job retry)"
    );
    if !queue_again(&connection, &job_id, false, &why)? {
        let state: String = connection.query_row(
            "SELECT state FROM jobs WHERE job_id = ?1",
            [&job_id],
            |row| row.get(0),
        )?;
        let state = state_name(&state);
        bail!(t!(
            "job {job_id} is {state}; only a job that ended without completing can be retried",
            "el trabajo {job_id} está {state}; solo se puede reintentar uno que terminó sin completarse"
        ));
    }
    Ok(job_id)
}

/// Queues again a job that ended (one that completed only with
/// `completed_too`), forgetting what it left; `false` if it is not one.
pub(crate) fn queue_again(
    connection: &Connection,
    job_id: &str,
    completed_too: bool,
    why: &str,
) -> Result<bool> {
    let changed = connection.execute(
        &format!(
            "UPDATE jobs SET state = 'queued', max_attempts = attempts + 1, dispatch_session = NULL,
                    cancel_requested = 0, cancel_sent = 0, preempted = 0, exit_code = NULL,
                    message = NULL, finished_ms = NULL, not_before_ms = NULL, outputs_json = NULL,
                    maybe_sent = NULL,
                    node_id = CASE WHEN placement IS NULL THEN node_id ELSE '' END,
                    placement = CASE WHEN placement IS NULL THEN NULL ELSE '{CHOOSING}' END
             WHERE job_id = ?1 AND state NOT IN {ACTIVE_STATES} AND state != 'queued'
               AND (?2 OR state != 'completed')"
        ),
        params![job_id, completed_too],
    )?;
    if changed == 0 {
        return Ok(false);
    }
    // In a private network its address may have gone to another job.
    let network: Option<(String, String)> = connection
        .query_row(
            "SELECT run_id, net_address FROM jobs WHERE job_id = ?1 AND run_id IS NOT NULL",
            [job_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((run, address)) = network {
        let taken: bool = connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE run_id = ?1 AND net_address = ?2
                 AND job_id != ?3 AND state IN ('queued', 'dispatched', 'running'))",
            params![run, address, job_id],
            |row| row.get(0),
        )?;
        if taken {
            let free = network_address(connection, &run)?;
            connection.execute(
                "UPDATE jobs SET net_address = ?2 WHERE job_id = ?1",
                params![job_id, free],
            )?;
        }
    }
    append_system_log(connection, job_id, why)?;
    Ok(true)
}
