//! D1: protocol version negotiation when a Worker registers.
//!
//! `--simulate-protocol` (hidden, testing only) makes the Worker announce
//! other versions, or register exactly like a binary from before the
//! negotiation (`legacy`: only the old `protocol_version = "2"` field).

mod common;

use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use common::{BINARY, ChildGuard, fusion, start_master, start_worker, submit, wait_for_state};

fn run_worker_until_exit(
    worker_dir: &Path,
    ports: [u16; 4],
    fingerprint: &str,
    protocol: &str,
) -> (std::process::ExitStatus, String, String) {
    let mut worker = ChildGuard(
        Command::new(BINARY)
            .args(["worker", "join", "--no-mdns", "127.0.0.1"])
            .args(["--fingerprint", fingerprint])
            .args(["--pairing-port", &ports[0].to_string()])
            .args(["--node-port", &ports[1].to_string()])
            .args(["--ca-port", &ports[2].to_string()])
            .args(["--simulate-protocol", protocol])
            .args(["--allow-unlimited", "--no-systemd-scope", "--data-dir"])
            .arg(worker_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start Worker"),
    );
    // A paired Worker retries connection errors every 5 s; a version
    // mismatch must stop it at once instead.
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = worker.0.try_wait().expect("check Worker") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "the Worker kept running after a version mismatch"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    worker
        .0
        .stdout
        .take()
        .expect("stdout")
        .read_to_string(&mut stdout)
        .expect("read stdout");
    worker
        .0
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .expect("read stderr");
    (status, stdout, stderr)
}

#[test]
fn current_workers_negotiate_the_protocol_version() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (_worker, _lines, _node_id, startup) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope"],
    );
    assert!(
        startup.contains(&format!(
            "Protocol version: {} (Master: Fusion {})",
            fusion_network::protocol::MAX_PROTOCOL,
            env!("CARGO_PKG_VERSION")
        )),
        "{startup}"
    );
}

/// A Worker built before the negotiation sends only `protocol_version =
/// "2"`: the new Master still accepts it and sends it jobs.
#[test]
fn workers_from_before_the_negotiation_still_work() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (_worker, _lines, _node_id, startup) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &[
            "--allow-unlimited",
            "--no-systemd-scope",
            "--simulate-protocol",
            "legacy",
        ],
    );
    assert!(startup.contains("Protocol version: 2"), "{startup}");
    let job = submit(data_dir.path(), &["echo", "old Worker"]);
    wait_for_state(data_dir.path(), &job, "completed");
    assert_eq!(
        fusion(data_dir.path(), &["job", "logs", &job]),
        "old Worker\n"
    );
}

/// Without a common version the Worker is refused with a message that says
/// which machine to update, and it stops instead of retrying forever.
#[test]
fn incompatible_workers_are_told_what_to_update() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    // Pair first: a paired Worker is the one that would retry forever.
    let (worker, lines, node_id, _) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope"],
    );
    drop(lines);
    drop(worker);

    // A newer Worker than the Master: versions this build does not speak.
    let max = fusion_network::protocol::MAX_PROTOCOL;
    let newer = format!("{}-{}", max + 1, max + 2);
    let (status, stdout, stderr) =
        run_worker_until_exit(worker_dir.path(), ports, &fingerprint, &newer);
    assert!(!status.success());
    assert!(stderr.contains("incompatible Fusion versions"), "{stderr}");
    assert!(
        stderr.contains(&format!("speaks protocols {newer}")),
        "{stderr}"
    );
    assert!(stderr.contains("update the Master"), "{stderr}");
    assert!(!stdout.contains("Job channel open."), "{stdout}");
    assert!(!stderr.contains("Reconnecting"), "{stderr}");

    // An older Worker than the Master.
    let (status, stdout, stderr) =
        run_worker_until_exit(worker_dir.path(), ports, &fingerprint, "1-1");
    assert!(!status.success());
    assert!(stderr.contains("speaks protocol 1"), "{stderr}");
    assert!(stderr.contains("update the Worker"), "{stderr}");
    assert!(!stdout.contains("Job channel open."), "{stdout}");

    // Refused registrations neither revoke nor change the paired Worker.
    let nodes = fusion(data_dir.path(), &["nodes", "list"]);
    assert!(
        nodes
            .lines()
            .any(|line| line.contains(&node_id) && !line.ends_with("revoked")),
        "{nodes}"
    );
    let (status, stdout) = run_worker_until_ready(worker_dir.path(), ports, &fingerprint);
    assert!(status.is_none(), "the compatible Worker stopped");
    assert!(
        stdout.contains(&format!(
            "Protocol version: {}",
            fusion_network::protocol::MAX_PROTOCOL
        )),
        "{stdout}"
    );

    // Authorization comes before the version: a revoked Worker is told it
    // is revoked, even with versions the Master does not speak.
    fusion(data_dir.path(), &["master", "revoke", &node_id]);
    let (status, _, stderr) = run_worker_until_exit(worker_dir.path(), ports, &fingerprint, &newer);
    assert!(!status.success());
    assert!(stderr.contains("revoked"), "{stderr}");
    assert!(!stderr.contains("incompatible"), "{stderr}");
}

/// Starts the Worker with this build's own versions and returns, once it is
/// ready, whether it has stopped since and what it printed.
fn run_worker_until_ready(
    worker_dir: &Path,
    ports: [u16; 4],
    fingerprint: &str,
) -> (Option<std::process::ExitStatus>, String) {
    let mut worker = ChildGuard(
        Command::new(BINARY)
            .args(["worker", "join", "--no-mdns", "127.0.0.1"])
            .args(["--fingerprint", fingerprint])
            .args(["--pairing-port", &ports[0].to_string()])
            .args(["--node-port", &ports[1].to_string()])
            .args(["--ca-port", &ports[2].to_string()])
            .args(["--allow-unlimited", "--no-systemd-scope", "--data-dir"])
            .arg(worker_dir)
            .stdout(Stdio::piped())
            .spawn()
            .expect("start Worker"),
    );
    let mut lines = std::io::BufReader::new(worker.0.stdout.take().expect("stdout"));
    let startup = common::read_until_collect(&mut lines, "Job channel open.");
    let status = worker.0.try_wait().expect("check Worker");
    (status, startup)
}
