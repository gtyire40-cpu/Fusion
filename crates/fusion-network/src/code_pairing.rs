//! Pairing with a short one-time code, authenticated with SPAKE2.
//!
//! A 6-digit code is far too weak to use as a key directly: anyone who saw
//! one exchange could try all million codes offline. SPAKE2 (a PAKE, as in
//! Magic Wormhole) gives both sides the same key only if they used the same
//! code, and an attacker learns nothing that lets them test codes offline:
//! each connection is a single guess. The Master limits those guesses.
//!
//! Flow (the Worker is SPAKE2 side A, the Master side B):
//! 1. Worker → Master: `msg_w`.
//! 2. Master → Worker: `msg_m`, its CA certificate and
//!    `MAC(k, "ca" ‖ transcript ‖ ca_pem)`. A Worker with the wrong code (or
//!    talking to a fake Master) sees a wrong MAC and stops.
//! 3. Worker → Master: node ID, name, CSR and
//!    `MAC(k, "request" ‖ transcript ‖ node_id ‖ name ‖ csr)`.
//! 4. Master → Worker: approval state, certificate and
//!    `MAC(k, "result" ‖ transcript ‖ state ‖ certificate)`.
//!
//! Every MAC covers both SPAKE2 messages (the transcript) and uses its own
//! label, so no message can be replayed in another role or session.

use anyhow::{Context, Result, bail, ensure};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};

/// Digits in a pairing code.
pub const CODE_DIGITS: usize = 6;

const PROTOCOL: &[u8] = b"fusion-code-pairing-v1";
const WORKER_IDENTITY: &[u8] = b"fusion-worker";
const MASTER_IDENTITY: &[u8] = b"fusion-master";

type HmacSha256 = Hmac<Sha256>;

/// A uniformly random code from the operating system's CSPRNG.
pub fn generate_code() -> Result<String> {
    // Rejection sampling keeps every code equally likely.
    const RANGE: u32 = 1_000_000;
    const LIMIT: u32 = u32::MAX - (u32::MAX % RANGE);
    loop {
        let mut bytes = [0_u8; 4];
        getrandom::getrandom(&mut bytes).with_context(|| {
            fusion_i18n::t!(
                "reading the system random generator",
                "leyendo el generador aleatorio del sistema"
            )
        })?;
        let value = u32::from_le_bytes(bytes);
        if value < LIMIT {
            return Ok(format!("{:06}", value % RANGE));
        }
    }
}

/// Accepts `482913`, `482-913` or `482 913`, with any surrounding
/// whitespace (a typed line ends with a newline).
pub fn normalize_code(input: &str) -> Result<String> {
    let digits: String = input
        .chars()
        .filter(|character| !character.is_whitespace() && *character != '-')
        .collect();
    ensure!(
        digits.len() == CODE_DIGITS && digits.bytes().all(|byte| byte.is_ascii_digit()),
        "the pairing code has {CODE_DIGITS} digits, for example 482-913"
    );
    Ok(digits)
}

/// `482913` → `482-913`, easier to read aloud.
pub fn format_code(code: &str) -> String {
    if code.len() == CODE_DIGITS {
        format!("{}-{}", &code[..3], &code[3..])
    } else {
        code.to_owned()
    }
}

fn password(code: &str) -> Result<Password> {
    Ok(Password::new(normalize_code(code)?.as_bytes()))
}

/// The Worker's half of the exchange before the Master answers.
pub struct WorkerHandshake {
    spake: Spake2<Ed25519Group>,
    message: Vec<u8>,
}

impl WorkerHandshake {
    /// Starts the exchange; send [`Self::message`] to the Master.
    pub fn start(code: &str) -> Result<Self> {
        let (spake, message) = Spake2::<Ed25519Group>::start_a(
            &password(code)?,
            &Identity::new(WORKER_IDENTITY),
            &Identity::new(MASTER_IDENTITY),
        );
        Ok(Self { spake, message })
    }

    pub fn message(&self) -> &[u8] {
        &self.message
    }

    /// Completes the key exchange with the Master's message. The key is only
    /// shared if both used the same code; check [`SessionKey::verify_ca`].
    pub fn finish(self, master_message: &[u8]) -> Result<SessionKey> {
        let key = self.spake.finish(master_message).map_err(|error| {
            anyhow::anyhow!(
                "{}",
                fusion_i18n::t!(
                    "invalid pairing message from the Master: {error}",
                    "mensaje de emparejamiento del Master no válido: {error}"
                )
            )
        })?;
        Ok(SessionKey::new(key, &self.message, master_message))
    }
}

/// The Master's side: answers a Worker's message in one step.
pub fn master_respond(code: &str, worker_message: &[u8]) -> Result<(SessionKey, Vec<u8>)> {
    let (spake, message) = Spake2::<Ed25519Group>::start_b(
        &password(code)?,
        &Identity::new(WORKER_IDENTITY),
        &Identity::new(MASTER_IDENTITY),
    );
    let key = spake.finish(worker_message).map_err(|error| {
        anyhow::anyhow!(
            "{}",
            fusion_i18n::t!(
                "invalid pairing message from the Worker: {error}",
                "mensaje de emparejamiento del Worker no válido: {error}"
            )
        )
    })?;
    let session = SessionKey::new(key, worker_message, &message);
    Ok((session, message))
}

/// Key both sides derived, bound to this exchange's transcript.
pub struct SessionKey {
    key: Vec<u8>,
    transcript: Vec<u8>,
}

impl SessionKey {
    fn new(key: Vec<u8>, worker_message: &[u8], master_message: &[u8]) -> Self {
        let mut transcript = Vec::new();
        push_field(&mut transcript, worker_message);
        push_field(&mut transcript, master_message);
        Self { key, transcript }
    }

    fn mac(&self, label: &[u8], fields: &[&[u8]]) -> HmacSha256 {
        let mut mac = HmacSha256::new_from_slice(&self.key).expect("HMAC accepts any key size");
        let mut data = Vec::new();
        push_field(&mut data, PROTOCOL);
        push_field(&mut data, label);
        data.extend_from_slice(&self.transcript);
        for field in fields {
            push_field(&mut data, field);
        }
        mac.update(&data);
        mac
    }

    fn sign(&self, label: &[u8], fields: &[&[u8]]) -> Vec<u8> {
        self.mac(label, fields).finalize().into_bytes().to_vec()
    }

    fn verify(&self, label: &[u8], fields: &[&[u8]], tag: &[u8]) -> bool {
        // Constant-time comparison.
        self.mac(label, fields).verify_slice(tag).is_ok()
    }

    /// Master: proves it knows the code and binds the CA to this exchange.
    pub fn sign_ca(&self, ca_pem: &str) -> Vec<u8> {
        self.sign(b"ca", &[ca_pem.as_bytes()])
    }

    /// Worker: a wrong tag means a wrong code or a Master that is not the
    /// one showing the code.
    pub fn verify_ca(&self, ca_pem: &str, tag: &[u8]) -> Result<()> {
        if !self.verify(b"ca", &[ca_pem.as_bytes()], tag) {
            bail!(
                "{}",
                fusion_i18n::t!(
                    "the pairing code is wrong, or this is not the Master that showed it (each wrong try uses up one of the code's attempts)",
                    "el código de emparejamiento está mal, o este no es el Master que lo mostró (cada intento fallido gasta uno de los intentos del código)"
                )
            );
        }
        Ok(())
    }

    /// Worker: binds its identity and CSR to this exchange.
    pub fn sign_request(&self, node_id: &str, node_name: &str, csr_pem: &str) -> Vec<u8> {
        self.sign(
            b"request",
            &[node_id.as_bytes(), node_name.as_bytes(), csr_pem.as_bytes()],
        )
    }

    pub fn verify_request(
        &self,
        node_id: &str,
        node_name: &str,
        csr_pem: &str,
        tag: &[u8],
    ) -> bool {
        self.verify(
            b"request",
            &[node_id.as_bytes(), node_name.as_bytes(), csr_pem.as_bytes()],
            tag,
        )
    }

    /// Master: authenticates the outcome (approved or waiting for approval)
    /// and the certificate, if any.
    pub fn sign_result(&self, approved: bool, certificate_pem: &str) -> Vec<u8> {
        self.sign(
            b"result",
            &[&[u8::from(approved)], certificate_pem.as_bytes()],
        )
    }

    pub fn verify_result(&self, approved: bool, certificate_pem: &str, tag: &[u8]) -> Result<()> {
        if !self.verify(
            b"result",
            &[&[u8::from(approved)], certificate_pem.as_bytes()],
            tag,
        ) {
            bail!(
                "{}",
                fusion_i18n::t!(
                    "the Master's pairing answer failed authentication",
                    "la respuesta de emparejamiento del Master no pasó la autenticación"
                )
            );
        }
        Ok(())
    }
}

/// Length-prefixed, so field boundaries cannot be shifted.
fn push_field(buffer: &mut Vec<u8>, field: &[u8]) {
    buffer.extend_from_slice(&(field.len() as u64).to_be_bytes());
    buffer.extend_from_slice(field);
}

#[cfg(test)]
mod tests {
    use super::*;

    const CA: &str = "-----BEGIN CERTIFICATE-----\nCA\n-----END CERTIFICATE-----\n";

    fn exchange(worker_code: &str, master_code: &str) -> Result<(SessionKey, SessionKey)> {
        let worker = WorkerHandshake::start(worker_code)?;
        let (master_key, master_message) = master_respond(master_code, worker.message())?;
        let worker_key = worker.finish(&master_message)?;
        Ok((worker_key, master_key))
    }

    #[test]
    fn the_same_code_authenticates_both_sides() -> Result<()> {
        let (worker, master) = exchange("482-913", "482913")?;
        worker.verify_ca(CA, &master.sign_ca(CA))?;
        let tag = worker.sign_request("id", "t410", "csr");
        assert!(master.verify_request("id", "t410", "csr", &tag));
        worker.verify_result(true, "cert", &master.sign_result(true, "cert"))?;
        Ok(())
    }

    #[test]
    fn a_wrong_code_fails_on_both_sides() -> Result<()> {
        let (worker, master) = exchange("111111", "482913")?;
        let error = worker
            .verify_ca(CA, &master.sign_ca(CA))
            .expect_err("wrong code accepted");
        assert!(
            error.to_string().contains("pairing code is wrong"),
            "{error}"
        );
        let tag = worker.sign_request("id", "t410", "csr");
        assert!(!master.verify_request("id", "t410", "csr", &tag));
        Ok(())
    }

    #[test]
    fn tampered_messages_are_detected() -> Result<()> {
        let (worker, master) = exchange("482913", "482913")?;
        let ca_tag = master.sign_ca(CA);
        assert!(worker.verify_ca("another CA", &ca_tag).is_err());
        let tag = worker.sign_request("id", "t410", "csr");
        assert!(!master.verify_request("id", "t410", "other csr", &tag));
        assert!(!master.verify_request("other-id", "t410", "csr", &tag));
        assert!(!master.verify_request("id", "other", "csr", &tag));
        // A tag from one role is useless in another.
        assert!(!master.verify_request("id", "t410", "csr", &ca_tag));
        let result = master.sign_result(false, "");
        assert!(worker.verify_result(true, "", &result).is_err());
        assert!(
            worker
                .verify_result(true, "cert", &master.sign_result(true, "x"))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn tags_are_bound_to_one_exchange() -> Result<()> {
        let (worker_one, _) = exchange("482913", "482913")?;
        let (_, master_two) = exchange("482913", "482913")?;
        assert!(worker_one.verify_ca(CA, &master_two.sign_ca(CA)).is_err());
        Ok(())
    }

    #[test]
    fn codes_are_six_random_digits() -> Result<()> {
        let codes: Vec<String> = (0..50).map(|_| generate_code()).collect::<Result<_>>()?;
        assert!(
            codes
                .iter()
                .all(|code| normalize_code(code).ok().as_ref() == Some(code))
        );
        assert!(codes.iter().any(|code| code != &codes[0]));
        assert_eq!(normalize_code(" 482-913 ")?, "482913");
        // What `read_line` returns when the code is typed.
        assert_eq!(normalize_code("118-612\n")?, "118612");
        assert_eq!(normalize_code("118612\r\n")?, "118612");
        assert_eq!(normalize_code("\t118 612\n")?, "118612");
        assert_eq!(format_code("482913"), "482-913");
        for bad in ["48291", "4829134", "48a913", ""] {
            assert!(normalize_code(bad).is_err(), "{bad:?}");
        }
        Ok(())
    }
}
