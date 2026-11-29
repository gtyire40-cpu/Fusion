//! End-to-end Phase 3 test: a real Master and Worker run, cancel, reject and
//! recover jobs after the Master dies mid-run.

mod common;

use std::process::Command;

use common::{BINARY, fusion, read_until, start_master, start_worker, submit, wait_for_state};

#[test]
fn jobs_run_cancel_and_recover_after_master_restart() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    // The test process shares its cgroup with cargo, so limits cannot be
    // enforced here; Phase 3b limits are covered by phase3b_limits.rs.
    let (_worker, mut worker_lines, _, _) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope"],
    );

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

#[test]
fn job_launcher_shim_joins_the_cgroup_then_execs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let procs = dir.path().join("cgroup.procs");
    let output = Command::new(BINARY)
        .args([
            "__fusion-job-exec",
            procs.to_str().expect("UTF-8"),
            "/bin/echo",
            "dentro",
        ])
        .output()
        .expect("run shim");
    assert!(output.status.success());
    assert_eq!(output.stdout, b"dentro\n");
    assert_eq!(std::fs::read_to_string(&procs).expect("procs written"), "0");

    // If the job cannot join its cgroup, it must not run at all.
    let output = Command::new(BINARY)
        .args([
            "__fusion-job-exec",
            "/nonexistent/cgroup.procs",
            "/bin/echo",
            "fuera",
        ])
        .output()
        .expect("run shim");
    assert_eq!(output.status.code(), Some(126));
    assert!(output.stdout.is_empty());
}
