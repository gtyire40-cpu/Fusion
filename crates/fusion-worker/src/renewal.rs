//! A Worker's certificate lasts a year. Before it ends the Worker asks its
//! Master for another, with a new key, over the connection it already has.
//! The new one is stored only after it has worked once.

use std::{fs, path::Path, time::Duration};

use anyhow::{Context, Result};
use fusion_network::write_private_file;

/// Between two attempts: months are left when the first one fails.
pub(crate) const RETRY: Duration = Duration::from_secs(6 * 3600);
/// The whole exchange: heartbeats wait for it.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(10);

const CERTIFICATE: &str = "worker-cert.pem";
const KEY: &str = "worker-key.pem";
/// The new certificate and its key in one file. Two files cannot be replaced
/// at once: with this one written, a renewal cut halfway is finished later.
const RENEWED: &str = "worker-renewed.pem";

/// The saved certificate and private key.
pub(crate) fn load(worker_dir: &Path) -> Result<(String, String)> {
    finish(worker_dir)?;
    let certificate = fs::read_to_string(worker_dir.join(CERTIFICATE)).with_context(|| {
        fusion_i18n::t!(
            "reading saved Worker certificate",
            "leyendo el certificado guardado del Worker"
        )
    })?;
    let key = fs::read_to_string(worker_dir.join(KEY)).with_context(|| {
        fusion_i18n::t!(
            "reading saved Worker private key",
            "leyendo la clave privada guardada del Worker"
        )
    })?;
    Ok((certificate, key))
}

pub(crate) fn store(worker_dir: &Path, certificate: &str, key: &str) -> Result<()> {
    replace(worker_dir, RENEWED, &format!("{certificate}\n{key}"))?;
    finish(worker_dir)
}

fn finish(worker_dir: &Path) -> Result<()> {
    let renewed = worker_dir.join(RENEWED);
    let both = match fs::read_to_string(&renewed) {
        Ok(both) => both,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("reading {}", renewed.display()));
        }
    };
    let key_at = both
        .find("-----BEGIN PRIVATE KEY")
        .with_context(|| format!("{}: no private key", renewed.display()))?;
    let (certificate, key) = both.split_at(key_at);
    replace(worker_dir, KEY, key)?;
    replace(worker_dir, CERTIFICATE, certificate)?;
    fs::remove_file(&renewed).with_context(|| format!("removing {}", renewed.display()))
}

/// On the disk before it takes the old one's place, even after a power cut.
fn replace(worker_dir: &Path, name: &str, contents: &str) -> Result<()> {
    let temporary = worker_dir.join(format!("{name}.tmp"));
    match fs::remove_file(&temporary) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(error).with_context(|| format!("removing {}", temporary.display()));
        }
        _ => {}
    }
    write_private_file(&temporary, contents.as_bytes())?;
    fs::File::open(&temporary)?.sync_all()?;
    let path = worker_dir.join(name);
    fs::rename(&temporary, &path).with_context(|| format!("replacing {}", path.display()))?;
    fs::File::open(worker_dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: (&str, &str) = ("old certificate\n", "old key\n");
    const NEW: (&str, &str) = (
        "-----BEGIN CERTIFICATE-----\nnew\n",
        "-----BEGIN PRIVATE KEY-----\nnew\n",
    );

    fn old() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join(CERTIFICATE), OLD.0).expect("certificate");
        fs::write(dir.path().join(KEY), OLD.1).expect("key");
        dir
    }

    fn is_new(dir: &Path) {
        let (certificate, key) = load(dir).expect("load");
        assert_eq!(
            (certificate.trim(), key.trim()),
            (NEW.0.trim(), NEW.1.trim())
        );
        let left = fs::read_dir(dir).expect("dir").count();
        assert_eq!(left, 2, "only the certificate and the key stay");
    }

    #[test]
    fn a_renewal_cut_anywhere_keeps_a_matching_certificate_and_key() {
        let dir = old();
        store(dir.path(), NEW.0, NEW.1).expect("store");
        is_new(dir.path());

        // Cut before the new one was whole: the old one goes on.
        let dir = old();
        fs::write(dir.path().join("worker-renewed.pem.tmp"), "-----BEG").expect("tmp");
        let (certificate, key) = load(dir.path()).expect("load");
        assert_eq!((certificate.as_str(), key.as_str()), OLD);
        // And it does not stop the next renewal.
        store(dir.path(), NEW.0, NEW.1).expect("store");
        is_new(dir.path());

        // Cut with the key replaced and the certificate not.
        let dir = old();
        fs::write(dir.path().join(RENEWED), format!("{}\n{}", NEW.0, NEW.1)).expect("renewed");
        fs::write(dir.path().join(KEY), NEW.1).expect("key");
        is_new(dir.path());
    }

    #[cfg(unix)]
    #[test]
    fn the_new_key_is_only_for_its_user() {
        use std::os::unix::fs::PermissionsExt;
        let dir = old();
        store(dir.path(), NEW.0, NEW.1).expect("store");
        let mode = fs::metadata(dir.path().join(KEY))
            .expect("key")
            .permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
    }
}
