//! End-to-end Phase 3 test: a real Master and Worker run, cancel, reject and
//! recover jobs after the Master dies mid-run.

use std::{
    io::{BufRead, BufReader},
    net::TcpListener,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const BINARY: &str = env!("CARGO_BIN_EXE_fusion");

fn free_ports() -> [u16; 3] {
    let listeners = (0..3)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("reserve a local port"))
        .collect::<Vec<_>>();
    [0, 1, 2].map(|index| listeners[index].local_addr().expect("local port").port())
}

fn read_until<R: BufRead>(reader: &mut R, needle: &str) -> String {
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("read child output");
        assert_ne!(read, 0, "process exited before output matching {needle:?}");
        if line.contains(needle) {
            return line;
        }
    }
}

fn fusion(data_dir: &Path, args: &[&str]) -> String {
    // Options go before positional arguments: `job submit` treats everything
    // after the job type as job arguments.
    let output = Command::new(BINARY)
        .args(&args[..2])
        .args(["--data-dir", data_dir.to_str().expect("UTF-8 path")])
        .args(&args[2..])
        .output()
        .expect("run fusion");
    assert!(
        output.status.success(),
        "fusion {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 output")
}

fn submit(data_dir: &Path, args: &[&str]) -> String {
    let mut full = vec!["job", "submit", "--node", "e2e-worker"];
    full.extend_from_slice(args);
    let output = fusion(data_dir, &full);
    output
        .split_whitespace()
        .nth(1)
        .expect("job ID in submit output")
        .to_owned()
}

fn wait_for_state(data_dir: &Path, job_id: &str, state: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let show = fusion(data_dir, &["job", "show", job_id]);
        if show.contains(&format!("State: {state}")) {
            return show;
        }
        assert!(
            Instant::now() < deadline,
            "job never reached {state}:\n{show}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Returns the Master, its stdout (kept open so the Master can keep printing)
/// and the CA fingerprint.
fn start_master(
    data_dir: &Path,
    ports: [u16; 3],
) -> (ChildGuard, BufReader<std::process::ChildStdout>, String) {
    let mut master = ChildGuard(
        Command::new(BINARY)
            .args([
                "master",
                "start",
                "--advertise-host",
                "127.0.0.1",
                "--pairing-bind",
                &format!("127.0.0.1:{}", ports[0]),
                "--node-bind",
                &format!("127.0.0.1:{}", ports[1]),
                "--ca-bind",
                &format!("127.0.0.1:{}", ports[2]),
                "--data-dir",
                data_dir.to_str().expect("UTF-8 path"),
            ])
            .stdout(Stdio::piped())
            .spawn()
            .expect("start Master"),
    );
    let mut stdout = BufReader::new(master.0.stdout.take().expect("Master stdout"));
    let line = read_until(&mut stdout, "Master CA SHA-256 fingerprint:");
    let fingerprint = line
        .split_once(": ")
        .expect("fingerprint")
        .1
        .trim()
        .to_owned();
    (master, stdout, fingerprint)
}

#[test]
fn jobs_run_cancel_and_recover_after_master_restart() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = free_ports();
    let (master, _master_out, fingerprint) = start_master(data_dir.path(), ports);

    let mut worker = ChildGuard(
        Command::new(BINARY)
            .args([
                "worker",
                "join",
                "127.0.0.1",
                "--fingerprint",
                &fingerprint,
                "--pairing-port",
                &ports[0].to_string(),
                "--node-port",
                &ports[1].to_string(),
                "--ca-port",
                &ports[2].to_string(),
                "--name",
                "e2e-worker",
                "--approval-timeout-secs",
                "30",
                "--data-dir",
                worker_dir.path().to_str().expect("UTF-8 path"),
            ])
            .stdout(Stdio::piped())
            .spawn()
            .expect("start Worker"),
    );
    let mut worker_lines = BufReader::new(worker.0.stdout.take().expect("Worker stdout"));
    let line = read_until(&mut worker_lines, "Worker ID:");
    let node_id = line
        .split_once("Worker ID: ")
        .expect("id")
        .1
        .trim()
        .to_owned();
    fusion(data_dir.path(), &["master", "approve", &node_id]);
    read_until(&mut worker_lines, "Job channel open.");

    // A registered job runs and its output is stored.
    let echo = submit(data_dir.path(), &["echo", "hola", "desde", "fusion"]);
    wait_for_state(data_dir.path(), &echo, "completed");
    let logs = fusion(data_dir.path(), &["job", "logs", &echo]);
    assert_eq!(logs, "hola desde fusion\n");

    // Unregistered job types are refused by the Worker.
    let shell = submit(data_dir.path(), &["sh", "-c", "id"]);
    let show = wait_for_state(data_dir.path(), &shell, "rejected");
    assert!(show.contains("not allowed"), "{show}");

    // Running jobs can be cancelled.
    let long = submit(data_dir.path(), &["sleep", "60"]);
    wait_for_state(data_dir.path(), &long, "running");
    fusion(data_dir.path(), &["job", "cancel", &long]);
    wait_for_state(data_dir.path(), &long, "cancelled");

    // Worker-side timeout.
    let slow = submit(data_dir.path(), &["--timeout", "1", "sleep", "30"]);
    wait_for_state(data_dir.path(), &slow, "timed_out");

    // The Master dies mid-run: the Worker stops the job, reconnects when the
    // Master returns and the job is retried to completion.
    let retried = submit(data_dir.path(), &["--retries", "1", "sleep", "3"]);
    wait_for_state(data_dir.path(), &retried, "running");
    drop(master);
    read_until(&mut worker_lines, "Stopping 1 running job(s).");
    let (_master, _master_out2, _) = start_master(data_dir.path(), ports);
    read_until(&mut worker_lines, "Job channel open.");
    let show = wait_for_state(data_dir.path(), &retried, "completed");
    assert!(show.contains("Attempts: 2/2"), "{show}");
}
