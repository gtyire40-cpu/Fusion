//! Phase 4e: jobs survive a short disconnection between Worker and Master
//! (protocol 4), as on a Wi-Fi network that drops for a few seconds.
//!
//! A proxy between them cuts the link silently for longer than both sides
//! need to notice. One job finishes during the cut and one goes on after
//! it: both must end `completed` in their first attempt, with no retry.

mod common;

use std::time::Duration;

use common::{
    Proxy, fusion, read_until, restart_worker_on, start_master, start_worker, submit,
    wait_for_state,
};

#[test]
fn jobs_survive_a_silent_cut_of_the_link() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let proxy = Proxy::start(ports[1]);
    let (_worker, mut worker_lines, _, _) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        [ports[0], proxy.port, ports[2], ports[3]],
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope"],
    );

    let short = submit(data_dir.path(), &["sleep", "10"]);
    let long = submit(data_dir.path(), &["sleep", "40"]);
    wait_for_state(data_dir.path(), &short, "running");
    wait_for_state(data_dir.path(), &long, "running");

    // Until the Worker notices (HTTP/2 keepalive: 5 + 10 s). The short job
    // may have finished by then; the long one is still running.
    proxy.cut();
    read_until(
        &mut worker_lines,
        "running job(s) for up to 120 s while reconnecting",
    );
    std::thread::sleep(Duration::from_secs(4));
    // The Master has not given up on them.
    for job in [&short, &long] {
        let show = fusion(data_dir.path(), &["job", "show", job]);
        assert!(!show.contains("State: interrupted"), "{show}");
        assert!(!show.contains("State: queued"), "{show}");
    }
    proxy.restore();
    read_until(&mut worker_lines, "Told the Master about 2 recent job(s)");

    // The short one finished during the cut; its result was kept.
    let show = wait_for_state(data_dir.path(), &short, "completed");
    assert!(show.contains("Attempts: 1/1"), "{show}");
    assert!(show.contains("Exit code: 0"), "{show}");
    // The long one went on running and finishes over the new connection.
    let show = wait_for_state(data_dir.path(), &long, "completed");
    assert!(show.contains("Attempts: 1/1"), "{show}");

    // And the Worker takes new jobs as before.
    let echo = submit(data_dir.path(), &["echo", "after the cut"]);
    wait_for_state(data_dir.path(), &echo, "completed");
    assert_eq!(
        fusion(data_dir.path(), &["job", "logs", &echo]),
        "after the cut\n"
    );
}

/// S3-0: a job that finishes while the Master is away, on a Worker that then
/// dies too: its result and its output reach the Master when the Worker is started again,
/// and only then is it forgotten there.
#[test]
fn a_finished_job_survives_the_death_of_its_worker() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let proxy = Proxy::start(ports[1]);
    let ports = [ports[0], proxy.port, ports[2], ports[3]];
    let limits = ["--allow-unlimited", "--no-systemd-scope"];
    std::fs::write(
        worker_dir.path().join("job-types.json"),
        r#"{ "slow": { "program": "/bin/sh", "fixed_args": ["-c", "echo before; sleep 3; echo after"] } }"#,
    )
    .expect("job types");
    let (worker, _worker_lines, _, _) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &limits,
    );
    // Only the kept ones: a `.part` being written is not kept yet, and a
    // Worker killed then has nothing to send again.
    let kept = || {
        std::fs::read_dir(worker_dir.path().join("finished")).map_or(0, |files| {
            files
                .flatten()
                .filter(|file| !file.file_name().to_string_lossy().ends_with(".part"))
                .count()
        })
    };
    let until_kept = |wanted: usize| {
        let started = std::time::Instant::now();
        while kept() != wanted {
            assert!(started.elapsed() < Duration::from_secs(30), "{}", kept());
            std::thread::sleep(Duration::from_millis(50));
        }
    };

    let job = submit(data_dir.path(), &["slow"]);
    wait_for_state(data_dir.path(), &job, "running");
    proxy.cut();
    until_kept(1);
    drop(worker);
    let show = fusion(data_dir.path(), &["job", "show", &job]);
    assert!(!show.contains("State: completed"), "{show}");

    proxy.restore();
    let (_worker, _worker_lines, _, _) = restart_worker_on(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        "e2e-worker",
        &limits,
        &format!("e2e-e2e-worker-{}", ports[1]),
    );
    let show = wait_for_state(data_dir.path(), &job, "completed");
    assert!(show.contains("Attempts: 1/1"), "{show}");
    assert_eq!(
        fusion(data_dir.path(), &["job", "logs", &job]),
        "before\nafter\n"
    );
    until_kept(0);
}

/// What a job prints while the Master is away, more than the Worker keeps to
/// send again, still arrives whole (its end was sent before it).
#[test]
fn a_long_output_printed_during_a_cut_arrives_whole() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let proxy = Proxy::start(ports[1]);
    let go = worker_dir.path().join("go");
    std::fs::write(
        worker_dir.path().join("job-types.json"),
        format!(
            r#"{{ "long": {{ "program": "/bin/sh", "fixed_args": ["-c",
                "until [ -e {} ]; do sleep 0.1; done; head -c 3000000 /dev/zero | tr '\\0' x"] }} }}"#,
            go.display()
        ),
    )
    .expect("job types");
    let (_worker, mut worker_lines, _, _) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        [ports[0], proxy.port, ports[2], ports[3]],
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope"],
    );
    let job = submit(data_dir.path(), &["long"]);
    wait_for_state(data_dir.path(), &job, "running");
    proxy.cut();
    read_until(&mut worker_lines, "while reconnecting");
    std::fs::write(&go, "").expect("go");
    read_until(&mut worker_lines, "completed.");
    proxy.restore();
    let show = wait_for_state(data_dir.path(), &job, "completed");
    assert!(show.contains("Attempts: 1/1"), "{show}");
    let output = fusion(data_dir.path(), &["job", "logs", &job]);
    assert_eq!(output.len(), 3_000_000);
}

/// Whoever reads the Worker's output may go away (a `tee` that dies, a
/// closed terminal): the Worker keeps working, it only stops printing.
#[test]
fn a_worker_whose_output_is_closed_keeps_working() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (mut worker, worker_lines, _, _) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope"],
    );
    drop(worker_lines);

    // Each job makes the Worker print several lines.
    for _ in 0..3 {
        let job = submit(data_dir.path(), &["echo", "still here"]);
        wait_for_state(data_dir.path(), &job, "completed");
        assert_eq!(
            fusion(data_dir.path(), &["job", "logs", &job]),
            "still here\n"
        );
    }
    assert!(
        worker.0.try_wait().expect("check Worker").is_none(),
        "the Worker stopped"
    );
}

/// A Master that stops answering without closing: told to stop, the Worker
/// does not wait for the answer to its heartbeat (it took 11 s).
#[test]
fn a_worker_stops_at_once_while_its_master_is_silent() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let proxy = Proxy::start(ports[1]);
    let (mut worker, _worker_lines, _, _) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        [ports[0], proxy.port, ports[2], ports[3]],
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope"],
    );
    let job = submit(data_dir.path(), &["sleep", "60"]);
    wait_for_state(data_dir.path(), &job, "running");
    proxy.cut();
    // Past the next heartbeat (every 5 s), before the cut is noticed.
    std::thread::sleep(Duration::from_secs(6));
    let sent = std::process::Command::new("sh")
        .args(["-c", &format!("kill -INT {}", worker.0.id())])
        .status();
    assert!(sent.expect("kill").success());
    let told = std::time::Instant::now();
    while worker.0.try_wait().expect("check Worker").is_none() {
        assert!(told.elapsed() < Duration::from_secs(3), "still there");
        std::thread::sleep(Duration::from_millis(50));
    }
}
