//! Phase 4e: jobs survive a short disconnection between Worker and Master
//! (protocol 4), as on a Wi-Fi network that drops for a few seconds.
//!
//! A proxy between them cuts the link silently for longer than both sides
//! need to notice. One job finishes during the cut and one goes on after
//! it: both must end `completed` in their first attempt, with no retry.

mod common;

use std::time::Duration;

use common::{Proxy, fusion, read_until, start_master, start_worker, submit, wait_for_state};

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
