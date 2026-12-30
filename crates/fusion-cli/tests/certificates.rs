//! Certificates that end: a Worker renews its own before that, end to end
//! with real processes.

mod common;

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use common::{
    BINARY, ChildGuard, fusion, read_until, restart_worker_on, start_master, start_worker, submit,
    wait_for_state,
};
use rcgen::{CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair};

const NAME: &str = "e2e-worker";
const UNLIMITED: [&str; 2] = ["--allow-unlimited", "--no-systemd-scope"];

/// Puts in the Worker's place a certificate of the same Master, given a year
/// ago, that ends in `left`.
fn age(master: &Path, worker: &Path, node_id: &str, left: time::Duration) -> PathBuf {
    let read = |path: PathBuf| fs::read_to_string(path).expect("read PEM");
    let ca_key = KeyPair::from_pem(&read(master.join("ca-key.pem"))).expect("CA key");
    let ca = CertificateParams::from_ca_cert_pem(&read(master.join("ca.pem")))
        .expect("CA")
        .self_signed(&ca_key)
        .expect("CA");
    let key = KeyPair::generate().expect("key");
    let mut params = CertificateParams::default();
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(365);
    params.not_after = now + left;
    params.is_ca = IsCa::NoCa;
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    params.distinguished_name.push(DnType::CommonName, node_id);
    let certificate = params.signed_by(&key, &ca, &ca_key).expect("sign");
    let dir = worker.join(format!("worker-{node_id}"));
    fs::write(dir.join("worker-cert.pem"), certificate.pem()).expect("certificate");
    fs::write(dir.join("worker-key.pem"), key.serialize_pem()).expect("key");
    dir
}

#[test]
fn a_certificate_about_to_end_is_renewed_without_stopping_anything() {
    let master = tempfile::tempdir().expect("tempdir");
    let worker = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let machine = format!("e2e-{NAME}-{}", ports[1]);
    let (_master, mut master_out, fingerprint) = start_master(master.path(), ports);
    let (first, _, node_id, _) = start_worker(
        master.path(),
        worker.path(),
        ports,
        &fingerprint,
        &UNLIMITED,
    );
    drop(first);
    let dir = age(
        master.path(),
        worker.path(),
        &node_id,
        time::Duration::hours(1),
    );
    let files = || {
        (
            fs::read_to_string(dir.join("worker-cert.pem")).expect("certificate"),
            fs::read_to_string(dir.join("worker-key.pem")).expect("key"),
        )
    };
    let old = files();
    let restart = || {
        restart_worker_on(
            master.path(),
            worker.path(),
            ports,
            &fingerprint,
            NAME,
            &UNLIMITED,
            &machine,
        )
    };

    let (second, mut out, ..) = restart();
    let job = submit(master.path(), &["sleep", "12"]);
    wait_for_state(master.path(), &job, "running");
    read_until(&mut out, "certificate was renewed");
    read_until(&mut master_out, "Renewed the certificate of e2e-worker");
    let new = files();
    assert!(new.0 != old.0 && new.1 != old.1, "another key too");
    let days = (fusion_network::certificate_validity(&new.0)
        .expect("validity")
        .ends_ms
        - time::OffsetDateTime::now_utc().unix_timestamp() * 1000)
        / 86_400_000;
    assert!((363..=365).contains(&days), "{days}");
    // The job it had goes on, over the same connection.
    let show = wait_for_state(master.path(), &job, "completed");
    assert!(show.contains("Attempts: 1/"), "{show}");
    drop(second);

    // From the disk, it is still the same Worker; a revoked one is not saved
    // by its new certificate.
    let (mut third, ..) = restart();
    let job = submit(master.path(), &["echo", "x"]);
    wait_for_state(master.path(), &job, "completed");
    let nodes = fusion(master.path(), &["nodes", "list"]);
    assert_eq!(nodes.matches(NAME).count(), 1, "{nodes}");
    fusion(master.path(), &["master", "revoke", NAME]);
    let deadline = Instant::now() + Duration::from_secs(15);
    while third.0.try_wait().expect("Worker").is_none() {
        assert!(Instant::now() < deadline, "the revoked Worker kept running");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn an_ended_certificate_says_what_to_do() {
    let master = tempfile::tempdir().expect("tempdir");
    let worker = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _out, fingerprint) = start_master(master.path(), ports);
    let (first, _, node_id, _) = start_worker(
        master.path(),
        worker.path(),
        ports,
        &fingerprint,
        &UNLIMITED,
    );
    drop(first);
    age(
        master.path(),
        worker.path(),
        &node_id,
        -time::Duration::hours(1),
    );
    let mut again = ChildGuard(
        Command::new(BINARY)
            .args(["worker", "join", "--no-mdns", "127.0.0.1", "--node-port"])
            .arg(ports[1].to_string())
            .args(UNLIMITED)
            .arg("--data-dir")
            .arg(worker.path())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start Worker"),
    );
    std::thread::sleep(Duration::from_secs(5));
    again.0.kill().expect("stop Worker");
    let mut said = String::new();
    let mut stderr = again.0.stderr.take().expect("stderr");
    stderr.read_to_string(&mut said).expect("read stderr");
    assert!(said.contains("certificate ended on"), "{said}");
    assert!(said.contains("Pair it again as a new Worker"), "{said}");
}
