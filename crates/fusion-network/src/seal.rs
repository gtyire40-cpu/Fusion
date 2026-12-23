//! Encrypting the Master's copies kept on a Worker (S2) and signing the
//! programs the Master sends Workers (D4), with what Fusion already has.

use anyhow::{Context, Result, ensure};
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::signature::{
    ECDSA_P256_SHA256_ASN1, ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, UnparsedPublicKey,
};

const MAGIC: &[u8] = b"FUSIONS2";

/// A new random key for [`seal`].
pub fn new_key() -> Result<[u8; 32]> {
    let mut key = [0u8; 32];
    getrandom::getrandom(&mut key)
        .with_context(|| fusion_i18n::t!("generating a key", "generando una clave"))?;
    Ok(key)
}

/// The key as the owner writes it down: 64 hex digits in groups of 8.
pub fn key_text(key: &[u8; 32]) -> String {
    hex::encode(key)
        .as_bytes()
        .chunks(8)
        .map(|group| String::from_utf8_lossy(group).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}

/// Reads a key written by [`key_text`] (dashes and spaces ignored).
pub fn parse_key(text: &str) -> Result<[u8; 32]> {
    let digits: String = text.chars().filter(|c| !matches!(c, '-' | ' ')).collect();
    let bytes = hex::decode(digits.trim()).context(fusion_i18n::t!(
        "the key must be 64 hexadecimal digits",
        "la clave deben ser 64 dígitos hexadecimales"
    ))?;
    bytes.try_into().map_err(|_| {
        anyhow::anyhow!(fusion_i18n::t!(
            "the key must be 64 hexadecimal digits",
            "la clave deben ser 64 dígitos hexadecimales"
        ))
    })
}

fn aead(key: &[u8; 32]) -> Result<LessSafeKey> {
    let key = UnboundKey::new(&CHACHA20_POLY1305, key)
        .map_err(|_| anyhow::anyhow!("{}", fusion_i18n::t!("bad key", "clave no válida")))?;
    Ok(LessSafeKey::new(key))
}

/// Encrypts and authenticates `plain`: magic, random nonce, ciphertext.
pub fn seal(key: &[u8; 32], plain: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::getrandom(&mut nonce)
        .with_context(|| fusion_i18n::t!("generating a nonce", "generando un nonce"))?;
    let mut data = plain.to_vec();
    aead(key)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(MAGIC),
            &mut data,
        )
        .map_err(|_| anyhow::anyhow!("{}", fusion_i18n::t!("encrypting", "cifrando")))?;
    Ok([MAGIC, &nonce, &data].concat())
}

/// Undoes [`seal`]; fails with a wrong key or a changed file.
pub fn open(key: &[u8; 32], sealed: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        sealed.len() > MAGIC.len() + NONCE_LEN && sealed.starts_with(MAGIC),
        "not a Fusion copy"
    );
    let (nonce, data) = sealed[MAGIC.len()..].split_at(NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(nonce)
        .map_err(|_| anyhow::anyhow!("{}", fusion_i18n::t!("bad nonce", "nonce no válido")))?;
    let mut data = data.to_vec();
    let plain = aead(key)?
        .open_in_place(nonce, Aad::from(MAGIC), &mut data)
        .map_err(|_| {
            anyhow::anyhow!(fusion_i18n::t!(
                "wrong key, or the copy was changed",
                "clave equivocada, o la copia ha cambiado"
            ))
        })?;
    Ok(plain.to_vec())
}

/// What the Master signs for an update: its hash, so nothing else can
/// pass for one.
fn update_message(sha256: &str) -> Vec<u8> {
    format!("fusion-update:{sha256}").into_bytes()
}

/// Signs the program with SHA-256 `sha256` with the CA key (PEM).
pub fn sign_update(ca_key_pem: &str, sha256: &str) -> Result<Vec<u8>> {
    let der = rcgen::KeyPair::from_pem(ca_key_pem)
        .with_context(|| fusion_i18n::t!("reading the CA key", "leyendo la clave de la CA"))?
        .serialize_der();
    let rng = ring::rand::SystemRandom::new();
    let pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &der, &rng).map_err(|_| {
            anyhow::anyhow!(
                "{}",
                fusion_i18n::t!(
                    "the CA key is not an ECDSA P-256 key",
                    "la clave de la CA no es una clave ECDSA P-256"
                )
            )
        })?;
    Ok(pair
        .sign(&rng, &update_message(sha256))
        .map_err(|_| anyhow::anyhow!("{}", fusion_i18n::t!("signing", "firmando")))?
        .as_ref()
        .to_vec())
}

/// Checks that the CA of `ca_pem` signed the program with `sha256`.
pub fn verify_update(ca_pem: &str, sha256: &str, signature: &[u8]) -> Result<()> {
    let (_, pem) = x509_parser::pem::parse_x509_pem(ca_pem.as_bytes())
        .with_context(|| fusion_i18n::t!("reading the Master's CA", "leyendo la CA del Master"))?;
    let certificate = pem
        .parse_x509()
        .with_context(|| fusion_i18n::t!("reading the Master's CA", "leyendo la CA del Master"))?;
    let key = certificate.public_key().subject_public_key.data.to_vec();
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, key)
        .verify(&update_message(sha256), signature)
        .map_err(|_| {
            anyhow::anyhow!(
                "{}",
                fusion_i18n::t!(
                    "the signature is not from this Worker's Master",
                    "la firma no es del Master de este Worker"
                )
            )
        })
}

/// The public half of the key that signs Fusion's releases on GitHub (its
/// private half is the repository secret FUSION_RELEASE_KEY).
pub const RELEASE_KEY: &str = "5cf4004452d6e8a4da3f6552238a8aa04c12098b2e796589b1bb1011de30addc";

/// Checks a release's SHA256SUMS against its signature (Ed25519).
pub fn verify_release(sums: &[u8], signature: &[u8]) -> Result<()> {
    verify_ed25519(&hex::decode(RELEASE_KEY)?, sums, signature)
}

fn verify_ed25519(public: &[u8], message: &[u8], signature: &[u8]) -> Result<()> {
    UnparsedPublicKey::new(&ring::signature::ED25519, public)
        .verify(message, signature)
        .map_err(|_| {
            anyhow::anyhow!(fusion_i18n::t!(
                "the release is not signed by Fusion's release key",
                "la versión no está firmada con la clave de las versiones de Fusion"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_signature_is_checked_against_its_key() {
        use ring::signature::{Ed25519KeyPair, KeyPair};
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).expect("key");
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("key");
        let signature = pair.sign(b"sums");
        let public = pair.public_key().as_ref();
        assert!(verify_ed25519(public, b"sums", signature.as_ref()).is_ok());
        assert!(verify_ed25519(public, b"other", signature.as_ref()).is_err());
        assert!(verify_release(b"sums", signature.as_ref()).is_err());
        assert_eq!(hex::decode(RELEASE_KEY).expect("hex").len(), 32);
    }

    #[test]
    fn a_sealed_copy_opens_only_with_its_key_and_unchanged() {
        let key = new_key().expect("key");
        let sealed = seal(&key, b"database").expect("seal");
        assert_eq!(open(&key, &sealed).expect("open"), b"database");
        assert!(open(&new_key().expect("key"), &sealed).is_err());
        let mut changed = sealed.clone();
        *changed.last_mut().expect("byte") ^= 1;
        assert!(open(&key, &changed).is_err());
        assert_eq!(parse_key(&key_text(&key)).expect("parse"), key);
        assert!(parse_key("1234").is_err());
    }

    #[test]
    fn an_update_verifies_only_with_its_own_ca_and_hash() {
        let dir = tempfile::tempdir().expect("tempdir");
        let other = tempfile::tempdir().expect("tempdir");
        crate::master_identity(dir.path(), None, &[]).expect("identity");
        crate::master_identity(other.path(), None, &[]).expect("identity");
        let read = |d: &std::path::Path, f: &str| std::fs::read_to_string(d.join(f)).expect("pem");
        let signature = sign_update(&read(dir.path(), "ca-key.pem"), "abc").expect("sign");
        verify_update(&read(dir.path(), "ca.pem"), "abc", &signature).expect("verify");
        assert!(verify_update(&read(dir.path(), "ca.pem"), "abd", &signature).is_err());
        assert!(verify_update(&read(other.path(), "ca.pem"), "abc", &signature).is_err());
    }
}
