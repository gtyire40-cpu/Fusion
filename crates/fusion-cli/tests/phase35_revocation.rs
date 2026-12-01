//! Phase 3.5: revoking a paired Worker, end to end with real processes.

mod common;

use std::{
    io::Read,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use common::{BINARY, ChildGuard, fusion, start_master, start_worker, submit, wait_for_state};

#[test]
fn revoked_workers_are_disconnected_and_refused() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (mut worker, _worker_lines, node_id, _) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope"],
    );

    // A running job with retries left must be cancelled, not retried.
    let job = submit(data_dir.path(), &["--retries", "3", "sleep", "60"]);
    wait_for_state(data_dir.path(), &job, "running");

    let output = fusion(data_dir.path(), &["master", "revoke", "e2e-worker"]);
    assert!(
        output.contains(&format!("Revoked e2e-worker ({node_id})")),
        "{output}"
    );

    // The running Master closes the channel; the Worker stops instead of
    // reconnecting.
    let status = wait_for_exit(&mut worker, Duration::from_secs(15))
        .expect("the revoked Worker kept running");
    assert!(!status.success(), "revoked Worker exited successfully");
    let show = wait_for_state(data_dir.path(), &job, "cancelled");
    assert!(
        show.contains("Attempts: 1/4"),
        "the job was retried:\n{show}"
    );

    let nodes = fusion(data_dir.path(), &["nodes", "list"]);
    assert!(
        nodes
            .lines()
            .any(|line| line.contains(&node_id) && line.ends_with("revoked")),
        "{nodes}"
    );

    // Its saved identity is refused on the next start.
    let stderr = rejoin_stderr(worker_dir.path(), &fingerprint, ports);
    assert!(stderr.contains("revoked"), "{stderr}");

    // And no job can be sent to it.
    let refused = Command::new(BINARY)
        .args(["job", "submit", "--data-dir"])
        .arg(data_dir.path())
        .args(["--node", "e2e-worker", "echo", "x"])
        .output()
        .expect("run fusion");
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("revoked"));

    // Forgetting removes it from the list, but its identity stays refused.
    let output = fusion(data_dir.path(), &["master", "forget", "e2e-worker"]);
    assert!(
        output.contains(&format!("Forgot e2e-worker ({node_id})")),
        "{output}"
    );
    assert!(output.contains("1 job(s)"), "{output}");
    let nodes = fusion(data_dir.path(), &["nodes", "list"]);
    assert!(!nodes.contains(&node_id), "{nodes}");
    let stderr = rejoin_stderr(worker_dir.path(), &fingerprint, ports);
    assert!(stderr.contains("revoked"), "{stderr}");
}

/// Starts the Worker with its saved identity and returns its error output
/// once it stops (it must stop: the identity is refused).
fn rejoin_stderr(worker_dir: &std::path::Path, fingerprint: &str, ports: [u16; 4]) -> String {
    let worker_dir = worker_dir.to_path_buf();
    let fingerprint = fingerprint.to_owned();
    let mut rejoin = ChildGuard(
        Command::new(BINARY)
            .args([
                "worker",
                "join",
                "--no-mdns",
                "127.0.0.1",
                "--fingerprint",
                &fingerprint,
                "--pairing-port",
                &ports[0].to_string(),
                "--node-port",
                &ports[1].to_string(),
                "--ca-port",
                &ports[2].to_string(),
                "--allow-unlimited",
                "--no-systemd-scope",
                "--data-dir",
                worker_dir.as_path().to_str().expect("UTF-8 path"),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start Worker"),
    );
    let status = wait_for_exit(&mut rejoin, Duration::from_secs(15))
        .expect("the revoked identity was not refused");
    assert!(!status.success());
    let mut stderr = String::new();
    rejoin
        .0
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .expect("read stderr");
    assert!(stderr.contains("revoked"), "{stderr}");
    stderr
}

fn wait_for_exit(child: &mut ChildGuard, timeout: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(status) = child.0.try_wait().expect("check child") {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}
