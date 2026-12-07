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
    // The built-in types, and one that allows at most 5 s.
    std::fs::write(
        worker_dir.path().join("job-types.json"),
        r#"{
            "echo": { "program": "/bin/echo", "allow_args": true },
            "sleep": { "program": "/bin/sleep", "allow_args": true },
            "capped": { "program": "/bin/echo", "max_timeout_secs": 5 }
        }"#,
    )
    .expect("job types");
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
    // D2: what processed it is recorded with it.
    let show = fusion(data_dir.path(), &["job", "show", &echo]);
    assert!(
        show.contains(&format!(
            "Processed by: Fusion {}",
            env!("CARGO_PKG_VERSION")
        )),
        "{show}"
    );
    assert!(
        show.contains("Job type version: not declared in the Worker's job-types.json"),
        "{show}"
    );
    let program = show
        .lines()
        .find_map(|line| line.strip_prefix("Program SHA-256: "))
        .unwrap_or_default();
    assert!(
        program.len() == 64 && program.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "{show}"
    );

    // Without --timeout, a type that allows less than the default runs
    // with its maximum; an explicit --timeout above it is still refused.
    let capped = submit(data_dir.path(), &["capped"]);
    let show = wait_for_state(data_dir.path(), &capped, "completed");
    assert!(show.contains("Timeout: 3600 s (default"), "{show}");
    let over = submit(data_dir.path(), &["--timeout", "3600", "capped"]);
    let show = wait_for_state(data_dir.path(), &over, "rejected");
    assert!(show.contains("--timeout 5 or less"), "{show}");

    // Unregistered job types are refused by the Worker.
    let shell = submit(data_dir.path(), &["sh", "-c", "id"]);
    let show = wait_for_state(data_dir.path(), &shell, "rejected");
    assert!(show.contains("not allowed"), "{show}");

    // Hardware requirements: met ones run, unmet ones are refused by the
    // Worker before the program starts. Shown apart from the limits.
    let other_arch = if std::env::consts::ARCH == "x86_64" {
        "aarch64"
    } else {
        "x86_64"
    };
    let fits = submit(
        data_dir.path(),
        &[
            "--min-cpus",
            "1",
            "--min-memory",
            "1M",
            "--architectures",
            &format!("{other_arch},{}", std::env::consts::ARCH),
            "echo",
            "fits",
        ],
    );
    let show = wait_for_state(data_dir.path(), &fits, "completed");
    assert!(
        show.contains(&format!(
            "Requirements: at least 1 logical CPUs, at least 1.0 MiB available memory, \
             architecture {other_arch} or {}",
            std::env::consts::ARCH
        )),
        "{show}"
    );
    assert!(show.contains("Requested limits:"), "{show}");
    let misfit = submit(
        data_dir.path(),
        &["--architectures", other_arch, "echo", "never"],
    );
    let show = wait_for_state(data_dir.path(), &misfit, "rejected");
    assert!(show.contains("requirement not met: architecture"), "{show}");
    assert_eq!(fusion(data_dir.path(), &["job", "logs", &misfit]), "");
    let plain = fusion(data_dir.path(), &["job", "show", &shell]);
    assert!(plain.contains("Requirements: none"), "{plain}");

    // Running jobs can be cancelled.
    let long = submit(data_dir.path(), &["sleep", "60"]);
    wait_for_state(data_dir.path(), &long, "running");
    fusion(data_dir.path(), &["job", "cancel", &long]);
    wait_for_state(data_dir.path(), &long, "cancelled");

    // Worker-side timeout.
    let slow = submit(data_dir.path(), &["--timeout", "1", "sleep", "30"]);
    wait_for_state(data_dir.path(), &slow, "timed_out");

    // The Master dies mid-run: the Worker keeps the job (protocol 4), and
    // when the Master returns it hands the job back, finished meanwhile. It
    // completes in its first attempt, with its output.
    let kept = submit(data_dir.path(), &["--retries", "1", "sleep", "4"]);
    wait_for_state(data_dir.path(), &kept, "running");
    drop(master);
    read_until(&mut worker_lines, "Keeping 1 running job(s)");
    let (_master, _master_out2, _) = start_master(data_dir.path(), ports);
    read_until(&mut worker_lines, "Told the Master about");
    let show = wait_for_state(data_dir.path(), &kept, "completed");
    assert!(show.contains("Attempts: 1/2"), "{show}");
}

/// Workers without protocol 4 keep the old behaviour: they stop their jobs
/// when the Master goes away, and the Master retries them.
#[test]
fn older_workers_stop_their_jobs_and_the_master_retries_them() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (_worker, mut worker_lines, _, startup) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &[
            "--allow-unlimited",
            "--no-systemd-scope",
            "--simulate-protocol",
            "2-3",
        ],
    );
    assert!(startup.contains("Protocol version: 3"), "{startup}");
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
