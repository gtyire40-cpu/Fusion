pub mod code_pairing;
pub mod protocol;
pub mod seal;

use std::{
    fs::{self, OpenOptions},
    io::Write,
    net::IpAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use rcgen::{
    CertificateParams, CertificateSigningRequestParams, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose, SanType,
};
use sha2::{Digest, Sha256};
use tonic::transport::{Certificate as TonicCertificate, Identity};
use x509_parser::prelude::{FromDer, X509CertificationRequest};

/// Name every Master certificate carries and new Workers verify. The name
/// is not what makes the Master trusted: only a certificate signed by the
/// CA the Worker saved when pairing is accepted, so any number of clusters
/// may use the same name. It lets Workers find the Master at any address.
pub const MASTER_SERVER_NAME: &str = "fusion-master";

pub struct MasterIdentity {
    pub ca_pem: String,
    pub server_cert_pem: String,
    pub server_key_pem: String,
    /// Names and addresses the TLS certificate is valid for, for display.
    pub certificate_names: Vec<String>,
}

pub fn default_data_dir() -> Result<PathBuf> {
    let base = if let Some(path) = std::env::var_os("XDG_DATA_HOME") {
        PathBuf::from(path)
    } else {
        let home = std::env::var_os("HOME")
            .with_context(|| fusion_i18n::t!("HOME is not set", "HOME no está definida"))?;
        PathBuf::from(home).join(".local/share")
    };
    Ok(base.join("fusion"))
}

/// Loads (or creates on first use) the Master's CA and issues a fresh TLS
/// certificate valid for [`MASTER_SERVER_NAME`], `advertise_host` if given
/// and `local_ips` (Workers paired before the stable name existed verify the
/// Master by the IP address they were given).
pub fn master_identity(
    data_dir: &Path,
    advertise_host: Option<&str>,
    local_ips: &[IpAddr],
) -> Result<MasterIdentity> {
    // Validate before touching the data directory.
    let mut names = vec![SanType::DnsName(
        MASTER_SERVER_NAME.try_into().with_context(|| {
            fusion_i18n::t!(
                "invalid built-in Master name",
                "nombre interno del Master no válido"
            )
        })?,
    )];
    if let Some(host) = advertise_host {
        names.push(advertised_host_san(host)?);
    }
    for ip in local_ips {
        let san = SanType::IpAddress(*ip);
        if !names.contains(&san) {
            names.push(san);
        }
    }
    let certificate_names = names
        .iter()
        .map(|name| match name {
            SanType::DnsName(name) => name.as_str().to_owned(),
            SanType::IpAddress(ip) => ip.to_string(),
            other => format!("{other:?}"),
        })
        .collect();
    fs::create_dir_all(data_dir)
        .with_context(|| format!("creating data directory {}", data_dir.display()))?;
    let ca_path = data_dir.join("ca.pem");
    let ca_key_path = data_dir.join("ca-key.pem");

    let (ca, ca_key) = match (ca_path.exists(), ca_key_path.exists()) {
        (true, true) => {
            let ca_pem = fs::read_to_string(&ca_path)?;
            let key_pem = fs::read_to_string(&ca_key_path)?;
            let key = KeyPair::from_pem(&key_pem).with_context(|| {
                fusion_i18n::t!(
                    "loading the CA private key",
                    "cargando la clave privada de la CA"
                )
            })?;
            validate_ca_key(&ca_pem, &key)?;
            let cert = CertificateParams::from_ca_cert_pem(&ca_pem)
                .with_context(|| {
                    fusion_i18n::t!(
                        "loading the Fusion certificate authority",
                        "cargando la autoridad de certificación de Fusion"
                    )
                })?
                .self_signed(&key)
                .with_context(|| {
                    fusion_i18n::t!(
                        "reconstructing the Fusion certificate authority",
                        "reconstruyendo la autoridad de certificación de Fusion"
                    )
                })?;
            (cert, key)
        }
        (false, false) => {
            let mut params = CertificateParams::default();
            set_validity(&mut params, 365 * 10);
            params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
            params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
            let key = KeyPair::generate().with_context(|| {
                fusion_i18n::t!(
                    "generating the CA private key",
                    "generando la clave privada de la CA"
                )
            })?;
            let cert = params.self_signed(&key).with_context(|| {
                fusion_i18n::t!(
                    "creating the local certificate authority",
                    "creando la autoridad de certificación local"
                )
            })?;
            write_private_file(&ca_key_path, key.serialize_pem().as_bytes())?;
            fs::write(&ca_path, cert.pem())?;
            (cert, key)
        }
        _ => bail!(
            "{}",
            fusion_i18n::t!(
                "incomplete certificate authority files in {}; restore both ca.pem and ca-key.pem",
                "faltan archivos de la autoridad de certificación en {}; recupera ca.pem y ca-key.pem",
                data_dir.display()
            )
        ),
    };

    let server_key = KeyPair::generate().with_context(|| {
        fusion_i18n::t!(
            "generating the Master TLS key",
            "generando la clave TLS del Master"
        )
    })?;
    let mut server_params = CertificateParams::default();
    server_params.subject_alt_names = names;
    // Made again, with a new key that is never stored, at every start: as long
    // as the CA, so a Master that is never restarted does not lose its Workers.
    set_validity(&mut server_params, 365 * 10);
    server_params.is_ca = IsCa::NoCa;
    server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let server_cert = server_params
        .signed_by(&server_key, &ca, &ca_key)
        .with_context(|| {
            fusion_i18n::t!(
                "signing the Master TLS certificate",
                "firmando el certificado TLS del Master"
            )
        })?;

    Ok(MasterIdentity {
        ca_pem: fs::read_to_string(ca_path)?,
        server_cert_pem: server_cert.pem(),
        server_key_pem: server_key.serialize_pem(),
        certificate_names,
    })
}

/// The certificate name for `--advertise-host`: an IP address (what Workers
/// connect to and verify) or a DNS hostname. Anything else is refused, so a
/// typo such as `192.168.1.13~` fails at startup instead of producing a
/// certificate no Worker can verify.
pub fn advertised_host_san(advertise_host: &str) -> Result<SanType> {
    let host = advertise_host.trim();
    // Accept the bracketed IPv6 form used in URLs ([fe80::1]).
    let unbracketed = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        return Ok(SanType::IpAddress(ip));
    }
    if unbracketed.contains('%') {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--advertise-host {advertise_host:?}: an IPv6 zone (%interface) cannot go in a certificate; use the address without it",
                "--advertise-host {advertise_host:?}: una zona IPv6 (%interfaz) no puede ir en un certificado; usa la dirección sin ella"
            )
        );
    }
    if !is_valid_hostname(host) {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--advertise-host {advertise_host:?} is neither an IP address nor a valid hostname; pass the IP address Workers use to reach this Master (for example 192.168.1.13)",
                "--advertise-host {advertise_host:?} no es una dirección IP ni un nombre de equipo válido; da la dirección IP con la que los Workers llegan a este Master (por ejemplo 192.168.1.13)"
            )
        );
    }
    Ok(SanType::DnsName(
        host.to_ascii_lowercase().try_into().with_context(|| {
            fusion_i18n::t!(
                "invalid hostname for the TLS certificate",
                "nombre de equipo no válido para el certificado TLS"
            )
        })?,
    ))
}

/// RFC 1123 hostname: dot-separated labels of letters, digits and inner
/// hyphens. A name that only has digits and dots is a mistyped IP address.
fn is_valid_hostname(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && !host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

pub fn create_worker_csr(node_id: &str, node_name: &str) -> Result<(String, String)> {
    let key = KeyPair::generate().with_context(|| {
        fusion_i18n::t!(
            "generating the Worker private key",
            "generando la clave privada del Worker"
        )
    })?;
    let mut subject = DistinguishedName::new();
    subject.push(DnType::CommonName, node_id);
    subject.push(DnType::OrganizationName, node_name);
    let mut params = CertificateParams::default();
    set_validity(&mut params, 365);
    params.distinguished_name = subject;
    let csr = params
        .serialize_request(&key)
        .with_context(|| {
            fusion_i18n::t!(
                "creating the Worker certificate request",
                "creando la solicitud de certificado del Worker"
            )
        })?
        .pem()
        .with_context(|| {
            fusion_i18n::t!(
                "encoding the Worker certificate request",
                "codificando la solicitud de certificado del Worker"
            )
        })?;
    Ok((csr, key.serialize_pem()))
}

pub fn sign_worker_csr(data_dir: &Path, node_id: &str, csr_pem: &str) -> Result<String> {
    let ca_pem = fs::read_to_string(data_dir.join("ca.pem")).with_context(|| {
        fusion_i18n::t!(
            "reading the Fusion CA certificate",
            "leyendo el certificado de la CA de Fusion"
        )
    })?;
    let ca_key_pem = fs::read_to_string(data_dir.join("ca-key.pem")).with_context(|| {
        fusion_i18n::t!(
            "reading the Fusion CA private key",
            "leyendo la clave privada de la CA de Fusion"
        )
    })?;
    let ca_params = CertificateParams::from_ca_cert_pem(&ca_pem).with_context(|| {
        fusion_i18n::t!(
            "parsing the Fusion CA certificate",
            "interpretando el certificado de la CA de Fusion"
        )
    })?;
    let ca_key = KeyPair::from_pem(&ca_key_pem).with_context(|| {
        fusion_i18n::t!(
            "parsing the Fusion CA private key",
            "interpretando la clave privada de la CA de Fusion"
        )
    })?;
    validate_ca_key(&ca_pem, &ca_key)?;
    let ca = ca_params
        .self_signed(&ca_key)
        .with_context(|| fusion_i18n::t!("loading the Fusion CA", "cargando la CA de Fusion"))?;
    let mut request = CertificateSigningRequestParams::from_pem(csr_pem).with_context(|| {
        fusion_i18n::t!(
            "parsing the Worker certificate request",
            "interpretando la solicitud de certificado del Worker"
        )
    })?;
    validate_worker_csr(csr_pem)?;

    let mut subject = DistinguishedName::new();
    subject.push(DnType::CommonName, node_id);
    request.params.distinguished_name = subject;
    set_validity(&mut request.params, 365);
    request.params.is_ca = IsCa::NoCa;
    request.params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    request.params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];

    Ok(request
        .signed_by(&ca, &ca_key)
        .with_context(|| {
            fusion_i18n::t!(
                "signing the Worker certificate",
                "firmando el certificado del Worker"
            )
        })?
        .pem())
}

pub fn validate_worker_csr(csr_pem: &str) -> Result<()> {
    let (_, pem) = x509_parser::pem::parse_x509_pem(csr_pem.as_bytes()).map_err(|error| {
        anyhow::anyhow!(
            "{}",
            fusion_i18n::t!(
                "parsing Worker CSR PEM: {error}",
                "interpretando el PEM de la solicitud del Worker: {error}"
            )
        )
    })?;
    if pem.label != "CERTIFICATE REQUEST" {
        bail!(
            "{}",
            fusion_i18n::t!(
                "Worker CSR must use the CERTIFICATE REQUEST PEM label",
                "la solicitud del Worker debe usar la etiqueta PEM CERTIFICATE REQUEST"
            )
        );
    }
    let (_, csr) = X509CertificationRequest::from_der(&pem.contents).map_err(|error| {
        anyhow::anyhow!(
            "{}",
            fusion_i18n::t!(
                "parsing Worker CSR: {error}",
                "interpretando la solicitud del Worker: {error}"
            )
        )
    })?;
    csr.verify_signature().with_context(|| {
        fusion_i18n::t!(
            "verifying Worker CSR proof of private-key possession",
            "comprobando que el Worker tiene la clave privada de su solicitud"
        )
    })
}

fn validate_ca_key(ca_pem: &str, ca_key: &KeyPair) -> Result<()> {
    let (_, pem) = x509_parser::pem::parse_x509_pem(ca_pem.as_bytes()).map_err(|error| {
        anyhow::anyhow!(
            "{}",
            fusion_i18n::t!(
                "parsing Fusion CA PEM: {error}",
                "interpretando el PEM de la CA de Fusion: {error}"
            )
        )
    })?;
    let (_, certificate) = x509_parser::parse_x509_certificate(&pem.contents).map_err(|error| {
        anyhow::anyhow!(
            "{}",
            fusion_i18n::t!(
                "parsing Fusion CA certificate: {error}",
                "interpretando el certificado de la CA de Fusion: {error}"
            )
        )
    })?;
    if !certificate.is_ca() || certificate.public_key().raw != ca_key.public_key_der() {
        bail!(
            "{}",
            fusion_i18n::t!(
                "Fusion CA certificate and private key do not match",
                "el certificado y la clave privada de la CA de Fusion no coinciden"
            )
        );
    }
    Ok(())
}

fn set_validity(params: &mut CertificateParams, days: i64) {
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::minutes(5);
    params.not_after = now + time::Duration::days(days);
}

/// Until when a certificate is valid, and since when to ask for another.
#[derive(Debug, Clone)]
pub struct Validity {
    /// With a third of its life left (four months of a year), so a machine
    /// that is off for weeks still has time.
    pub renew_from_ms: i64,
    pub ends_ms: i64,
    /// The day it ends, to show it.
    pub ends: String,
}

pub fn certificate_validity(certificate_pem: &str) -> Result<Validity> {
    let (_, pem) = x509_parser::pem::parse_x509_pem(certificate_pem.as_bytes())
        .context("parsing the certificate PEM")?;
    let certificate = pem.parse_x509().context("parsing the certificate")?;
    let validity = certificate.validity();
    let ends = validity.not_after.timestamp();
    let life = ends - validity.not_before.timestamp();
    Ok(Validity {
        renew_from_ms: (ends - life / 3) * 1000,
        ends_ms: ends * 1000,
        ends: validity.not_after.to_datetime().date().to_string(),
    })
}

pub fn ca_fingerprint(ca_pem: &str) -> Result<String> {
    let (_, parsed) = x509_parser::pem::parse_x509_pem(ca_pem.as_bytes()).map_err(|error| {
        anyhow::anyhow!(
            "{}",
            fusion_i18n::t!(
                "parsing the Fusion CA PEM: {error}",
                "interpretando el PEM de la CA de Fusion: {error}"
            )
        )
    })?;
    Ok(hex::encode_upper(Sha256::digest(parsed.contents)))
}

pub fn verify_fingerprint(ca_pem: &str, expected: &str) -> Result<()> {
    let actual = ca_fingerprint(ca_pem)?;
    let expected = expected
        .chars()
        .filter(|character| *character != ':')
        .collect::<String>()
        .to_ascii_uppercase();
    if actual != expected {
        bail!(
            "{}",
            fusion_i18n::t!(
                "Master CA fingerprint mismatch (received {actual})",
                "la huella de la CA del Master no coincide (recibida {actual})"
            )
        );
    }
    Ok(())
}

pub fn tonic_ca_certificate(ca_pem: &str) -> TonicCertificate {
    TonicCertificate::from_pem(ca_pem.as_bytes())
}

pub fn tonic_identity(cert_pem: &str, key_pem: &str) -> Identity {
    Identity::from_pem(cert_pem.as_bytes(), key_pem.as_bytes())
}

pub fn write_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("creating private key file {}", path.display()))?;
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_worker_certificate_is_limited_to_client_auth() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let identity = master_identity(directory.path(), Some("127.0.0.1"), &[])?;
        let node_id = "1a9e3fd7-39cf-4fc6-93c0-862326fa1a6c";
        let (csr, _) = create_worker_csr(node_id, "test-worker")?;
        let certificate_pem = sign_worker_csr(directory.path(), node_id, &csr)?;
        let (_, pem) =
            x509_parser::pem::parse_x509_pem(certificate_pem.as_bytes()).map_err(|error| {
                anyhow::anyhow!(
                    "{}",
                    fusion_i18n::t!(
                        "parsing signed certificate: {error}",
                        "interpretando el certificado firmado: {error}"
                    )
                )
            })?;
        let (_, certificate) =
            x509_parser::parse_x509_certificate(&pem.contents).map_err(|error| {
                anyhow::anyhow!(
                    "{}",
                    fusion_i18n::t!(
                        "parsing signed certificate DER: {error}",
                        "interpretando el DER del certificado firmado: {error}"
                    )
                )
            })?;

        assert!(!certificate.is_ca());
        assert!(
            certificate
                .extended_key_usage()?
                .expect("client certificate has an EKU")
                .value
                .client_auth
        );
        let validity = certificate_validity(&certificate_pem)?;
        let now = time::OffsetDateTime::now_utc().unix_timestamp() * 1000;
        let days = |ms: i64| (ms - now) as f64 / 86_400_000.0;
        assert_eq!(days(validity.ends_ms).round(), 365.0);
        assert_eq!(days(validity.renew_from_ms).round(), 243.0);
        verify_fingerprint(&identity.ca_pem, &ca_fingerprint(&identity.ca_pem)?)?;
        assert!(verify_fingerprint(&identity.ca_pem, "00").is_err());
        Ok(())
    }

    #[test]
    fn master_reuses_the_local_ca_between_restarts() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let first = master_identity(directory.path(), Some("localhost"), &[])?;
        let second = master_identity(directory.path(), Some("localhost"), &[])?;

        assert_eq!(
            ca_fingerprint(&first.ca_pem)?,
            ca_fingerprint(&second.ca_pem)?
        );
        assert_ne!(first.server_cert_pem, second.server_cert_pem);
        Ok(())
    }

    fn server_sans(identity: &MasterIdentity) -> Vec<String> {
        let (_, pem) = x509_parser::pem::parse_x509_pem(identity.server_cert_pem.as_bytes())
            .expect("server certificate PEM");
        let (_, certificate) =
            x509_parser::parse_x509_certificate(&pem.contents).expect("server certificate DER");
        certificate
            .subject_alternative_name()
            .expect("valid SAN extension")
            .expect("SAN extension present")
            .value
            .general_names
            .iter()
            .map(|name| match name {
                x509_parser::extensions::GeneralName::IPAddress(bytes) => {
                    let ip: IpAddr = match bytes.len() {
                        4 => <[u8; 4]>::try_from(*bytes).expect("v4").into(),
                        16 => <[u8; 16]>::try_from(*bytes).expect("v6").into(),
                        _ => panic!("bad IP SAN"),
                    };
                    format!("ip:{ip}")
                }
                x509_parser::extensions::GeneralName::DNSName(name) => format!("dns:{name}"),
                other => format!("other:{other:?}"),
            })
            .collect()
    }

    /// Verifies the Master certificate exactly as a Worker does: rustls with
    /// only the Fusion CA as trust root and the given server name.
    fn worker_accepts(identity: &MasterIdentity, server_name: &str) -> bool {
        use rustls::{
            client::{WebPkiServerVerifier, danger::ServerCertVerifier},
            pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
        };
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_slice(identity.ca_pem.as_bytes()).expect("CA PEM"))
            .expect("CA accepted as root");
        let verifier = WebPkiServerVerifier::builder_with_provider(
            std::sync::Arc::new(roots),
            std::sync::Arc::new(rustls::crypto::ring::default_provider()),
        )
        .build()
        .expect("verifier");
        let server =
            CertificateDer::from_pem_slice(identity.server_cert_pem.as_bytes()).expect("cert");
        let name = ServerName::try_from(server_name.to_owned()).expect("server name");
        verifier
            .verify_server_cert(&server, &[], &name, &[], UnixTime::now())
            .is_ok()
    }

    #[test]
    fn ipv4_hosts_get_an_ip_san_that_workers_accept() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let identity = master_identity(directory.path(), Some("192.168.1.13"), &[])?;
        assert_eq!(
            server_sans(&identity),
            ["dns:fusion-master", "ip:192.168.1.13"]
        );
        assert!(worker_accepts(&identity, "192.168.1.13"));
        assert!(!worker_accepts(&identity, "192.168.1.14"));
        assert!(!worker_accepts(&identity, "10.10.10.1"));
        Ok(())
    }

    #[test]
    fn ipv6_hosts_get_an_ip_san_that_workers_accept() -> Result<()> {
        let directory = tempfile::tempdir()?;
        for host in ["fe80::1", "[fe80::1]", " FE80::1 "] {
            let identity = master_identity(directory.path(), Some(host), &[])?;
            assert_eq!(
                server_sans(&identity),
                ["dns:fusion-master", "ip:fe80::1"],
                "{host}"
            );
            assert!(worker_accepts(&identity, "fe80::1"), "{host}");
            assert!(!worker_accepts(&identity, "fe80::2"), "{host}");
        }
        assert!(master_identity(directory.path(), Some("fe80::1%eth0"), &[]).is_err());
        Ok(())
    }

    #[test]
    fn hostnames_get_a_dns_san_that_workers_accept() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let identity = master_identity(directory.path(), Some("Fusion-Master.local"), &[])?;
        assert_eq!(
            server_sans(&identity),
            ["dns:fusion-master", "dns:fusion-master.local"]
        );
        assert!(worker_accepts(&identity, "fusion-master.local"));
        assert!(!worker_accepts(&identity, "other.local"));
        // An IP-named Worker connection does not match a hostname certificate.
        assert!(!worker_accepts(&identity, "192.168.1.13"));
        Ok(())
    }

    #[test]
    fn mistyped_hosts_are_refused_without_touching_the_ca() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let original = master_identity(directory.path(), Some("192.168.1.13"), &[])?;
        for host in [
            "192.168.1.13~",
            "192.168.1.300",
            "192.168.1",
            "",
            "bad host",
            "-x.local",
        ] {
            let error = master_identity(directory.path(), Some(host), &[])
                .err()
                .unwrap_or_else(|| panic!("{host:?} accepted"));
            assert!(
                format!("{error:#}").contains("--advertise-host"),
                "{error:#}"
            );
        }
        let after = master_identity(directory.path(), Some("192.168.1.13"), &[])?;
        assert_eq!(after.ca_pem, original.ca_pem);
        Ok(())
    }

    #[test]
    fn the_ca_survives_restarts_with_a_different_advertised_host() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let first = master_identity(directory.path(), Some("10.10.10.1"), &[])?;
        let key_before = fs::read(directory.path().join("ca-key.pem"))?;
        let second = master_identity(directory.path(), Some("192.168.1.13"), &[])?;
        assert_eq!(first.ca_pem, second.ca_pem);
        assert_eq!(fs::read(directory.path().join("ca-key.pem"))?, key_before);
        // The new server certificate is signed by the same CA, so Workers that
        // paired before keep trusting it, now under the new address.
        assert!(worker_accepts(&second, "192.168.1.13"));
        assert!(!worker_accepts(&second, "10.10.10.1"));
        Ok(())
    }

    #[test]
    fn the_master_is_verifiable_by_its_stable_name_at_any_address() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let local_ips: Vec<IpAddr> = vec![
            "127.0.0.1".parse()?,
            "192.168.1.13".parse()?,
            "fe80::1".parse()?,
            "192.168.1.13".parse()?,
        ];
        let identity = master_identity(directory.path(), None, &local_ips)?;
        assert_eq!(
            server_sans(&identity),
            [
                "dns:fusion-master",
                "ip:127.0.0.1",
                "ip:192.168.1.13",
                "ip:fe80::1"
            ]
        );
        assert_eq!(
            identity.certificate_names,
            ["fusion-master", "127.0.0.1", "192.168.1.13", "fe80::1"]
        );
        // New Workers: stable name. Workers paired earlier: by IP address.
        assert!(worker_accepts(&identity, MASTER_SERVER_NAME));
        assert!(worker_accepts(&identity, "192.168.1.13"));
        assert!(worker_accepts(&identity, "fe80::1"));
        assert!(!worker_accepts(&identity, "10.10.10.1"));
        assert!(!worker_accepts(&identity, "other-master"));
        Ok(())
    }

    #[test]
    fn another_clusters_master_is_rejected_despite_the_shared_name() -> Result<()> {
        let ours = tempfile::tempdir()?;
        let theirs = tempfile::tempdir()?;
        let our_master = master_identity(ours.path(), None, &[])?;
        let their_master = master_identity(theirs.path(), None, &[])?;
        let impostor = MasterIdentity {
            ca_pem: our_master.ca_pem.clone(),
            ..their_master
        };
        assert!(worker_accepts(&our_master, MASTER_SERVER_NAME));
        assert!(!worker_accepts(&impostor, MASTER_SERVER_NAME));
        Ok(())
    }
}
