//! End-to-end Phase 5a test: jobs sent without `--node` go to a Worker the
//! Master chooses (one that runs the type, with room in its budget), wait
//! while none can take them, and say why. Phase 5b: failures are retried
//! only for the causes asked, and never a type that is not idempotent.
//! Phase 5c: a drained or paused Worker gets nothing new until it is back.

mod common;

use std::path::Path;

use common::{fusion, fusion_output, start_master, start_named_worker, wait_for_state};

/// `fusion job submit` without `--node`: the job ID.
fn submit_anywhere(data_dir: &Path, args: &[&str]) -> String {
    let mut full = vec!["job", "submit"];
    full.extend_from_slice(args);
    let output = fusion(data_dir, &full);
    assert!(output.contains("the Master chooses its Worker"), "{output}");
    output
        .split_whitespace()
        .nth(1)
        .expect("job ID in submit output")
        .to_owned()
}

#[test]
fn the_master_chooses_a_worker_that_runs_the_job_and_has_room() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let dir_a = tempfile::tempdir().expect("tempdir");
    let dir_b = tempfile::tempdir().expect("tempdir");
    // Only e2e-a runs `only-a`; only e2e-b runs `sleep`.
    std::fs::write(
        dir_a.path().join("job-types.json"),
        r#"{
            "echo": { "program": "/bin/echo", "allow_args": true },
            "only-a": { "program": "/bin/echo", "fixed_args": ["from-a"] },
            "flaky": { "program": "/bin/false" },
            "once": { "program": "/bin/false", "idempotent": false }
        }"#,
    )
    .expect("job types");
    std::fs::write(
        dir_b.path().join("job-types.json"),
        r#"{
            "echo": { "program": "/bin/echo", "allow_args": true },
            "sleep": { "program": "/bin/sleep", "allow_args": true },
            "flaky": { "program": "/bin/false" }
        }"#,
    )
    .expect("job types");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let flags = ["--allow-unlimited", "--no-systemd-scope"];
    let (_a, _a_lines, _, _) = start_named_worker(
        data_dir.path(),
        dir_a.path(),
        ports,
        &fingerprint,
        "e2e-a",
        &flags,
    );
    let (_b, _b_lines, _, _) = start_named_worker(
        data_dir.path(),
        dir_b.path(),
        ports,
        &fingerprint,
        "e2e-b",
        &flags,
    );

    // Both known to the Master, types and all: each ran a job. "Job channel
    // open" alone left the second one out of a placement now and then.
    for node in ["e2e-a", "e2e-b"] {
        let out = fusion(
            data_dir.path(),
            &["job", "submit", "--node", node, "echo", "ready"],
        );
        let job = out.split_whitespace().nth(1).expect("job ID").to_owned();
        wait_for_state(data_dir.path(), &job, "completed");
    }

    // The only Worker that runs the type.
    let only_a = submit_anywhere(data_dir.path(), &["only-a"]);
    let show = wait_for_state(data_dir.path(), &only_a, "completed");
    assert!(show.contains("Node: e2e-a ("), "{show}");
    assert!(
        show.contains("Placement: chosen by the Master: e2e-a"),
        "{show}"
    );
    assert!(show.contains("e2e-b: does not run \"only-a\""), "{show}");
    assert_eq!(
        fusion(data_dir.path(), &["job", "logs", &only_a]),
        "from-a\n"
    );

    // A job that asks for no limits takes e2e-b's whole budget: the next
    // one waits, says why, and runs when the first ends.
    let long = submit_anywhere(data_dir.path(), &["sleep", "4"]);
    let show = wait_for_state(data_dir.path(), &long, "running");
    assert!(show.contains("Node: e2e-b ("), "{show}");
    let next = submit_anywhere(data_dir.path(), &["sleep", "1"]);
    std::thread::sleep(std::time::Duration::from_secs(2));
    let show = fusion(data_dir.path(), &["job", "show", &next]);
    assert!(show.contains("State: queued"), "{show}");
    assert!(show.contains("Node: not chosen yet"), "{show}");
    assert!(
        show.contains("Placement: waiting for a Worker: e2e-b with 0 of"),
        "{show}"
    );
    let list = fusion(data_dir.path(), &["job", "list"]);
    assert!(list.contains("(choosing)"), "{list}");
    wait_for_state(data_dir.path(), &long, "completed");
    let show = wait_for_state(data_dir.path(), &next, "completed");
    assert!(show.contains("Node: e2e-b ("), "{show}");

    // No Worker runs it: it waits (and can be cancelled).
    let missing = submit_anywhere(data_dir.path(), &["missing"]);
    // Until the dispatcher has been round once: slow on a busy CI runner.
    let mut show = String::new();
    for _ in 0..100 {
        show = fusion(data_dir.path(), &["job", "show", &missing]);
        if !show.contains("waiting for the Master to choose") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(show.contains("e2e-a: does not run \"missing\""), "{show}");
    assert!(show.contains("e2e-b: does not run \"missing\""), "{show}");
    fusion(data_dir.path(), &["job", "cancel", &missing]);
    wait_for_state(data_dir.path(), &missing, "cancelled");

    // 5b: a non-zero exit is retried when asked, after a wait, and the
    // logs tell each retry and why it stopped.
    let flaky = submit_anywhere(
        data_dir.path(),
        &["--retries", "1", "--retry-on", "exit", "flaky"],
    );
    let show = wait_for_state(data_dir.path(), &flaky, "failed");
    assert!(show.contains("Attempts: 2/2  Retry on: exit"), "{show}");
    let (_, log) = fusion_output(data_dir.path(), &["job", "logs", &flaky]);
    assert!(log.contains("retrying in 1 s (attempt 2 of 2)"), "{log}");
    assert!(log.contains("no attempts left (2 of 2)"), "{log}");

    // A type that is not idempotent on its Worker is not retried by
    // itself; the user decides with `fusion job retry`.
    let once = submit_anywhere(
        data_dir.path(),
        &[
            "--retries",
            "2",
            "--retry-on",
            "exit",
            "--priority",
            "high",
            "once",
        ],
    );
    let show = wait_for_state(data_dir.path(), &once, "failed");
    assert!(show.contains("Priority: high"), "{show}");
    assert!(show.contains("Attempts: 1/3"), "{show}");
    assert!(show.contains("Not idempotent"), "{show}");
    let (_, log) = fusion_output(data_dir.path(), &["job", "logs", &once]);
    assert!(log.contains("not idempotent"), "{log}");
    let retried = fusion(data_dir.path(), &["job", "retry", &once]);
    assert!(retried.contains("queued again"), "{retried}");
    let show = wait_for_state(data_dir.path(), &once, "failed");
    assert!(show.contains("Attempts: 2/2"), "{show}");

    // 5c: drained, e2e-b (the only one that runs `sleep`) takes nothing
    // new, and says so; undrained, it runs the job.
    fusion(data_dir.path(), &["nodes", "drain", "e2e-b"]);
    let list = fusion(data_dir.path(), &["nodes", "list"]);
    assert!(list.contains("drained (no jobs left)"), "{list}");
    let drained = submit_anywhere(data_dir.path(), &["sleep", "1"]);
    std::thread::sleep(std::time::Duration::from_secs(2));
    let show = fusion(data_dir.path(), &["job", "show", &drained]);
    assert!(show.contains("State: queued"), "{show}");
    assert!(show.contains("e2e-b: drained"), "{show}");
    fusion(data_dir.path(), &["nodes", "undrain", "e2e-b"]);
    wait_for_state(data_dir.path(), &drained, "completed");

    // Paused by its owner, on its own machine: the Master knows within a
    // heartbeat and sends it nothing new until it resumes.
    let paused = fusion(dir_a.path(), &["worker", "pause"]);
    assert!(paused.contains("pauses within a second"), "{paused}");
    wait_until(|| {
        fusion(data_dir.path(), &["nodes", "list"])
            .lines()
            .any(|line| line.contains("e2e-a") && line.contains("paused by its owner"))
    });
    let waiting = submit_anywhere(data_dir.path(), &["only-a"]);
    std::thread::sleep(std::time::Duration::from_secs(2));
    let show = fusion(data_dir.path(), &["job", "show", &waiting]);
    assert!(show.contains("State: queued"), "{show}");
    assert!(show.contains("e2e-a: paused by its owner"), "{show}");
    // Also a job sent to it by name (--node) waits, and says why.
    let named = fusion(
        data_dir.path(),
        &["job", "submit", "--node", "e2e-a", "only-a"],
    );
    let named = named.split_whitespace().nth(1).expect("job ID").to_owned();
    std::thread::sleep(std::time::Duration::from_secs(2));
    let show = fusion(data_dir.path(), &["job", "show", &named]);
    assert!(show.contains("State: queued"), "{show}");
    assert!(
        show.contains("Waiting: e2e-a is paused by its owner"),
        "{show}"
    );
    fusion(dir_a.path(), &["worker", "resume"]);
    wait_for_state(data_dir.path(), &waiting, "completed");
    wait_for_state(data_dir.path(), &named, "completed");

    // Its budget changes without a restart: the Master places within the
    // new one (it learns it in the next heartbeat), and back.
    let set = fusion(
        dir_b.path(),
        &["worker", "budget", "--cpus", "0.5", "--memory", "64M"],
    );
    assert!(set.contains("within a second"), "{set}");
    let shown = fusion(dir_b.path(), &["worker", "budget"]);
    assert!(
        shown.contains("cpus = 0.5") && shown.contains("memory = 64M"),
        "{shown}"
    );
    // The Worker reads it within a second and tells the Master at once.
    std::thread::sleep(std::time::Duration::from_secs(2));
    let too_big = submit_anywhere(data_dir.path(), &["--cpus", "1", "sleep", "1"]);
    let mut last = String::new();
    for _ in 0..40 {
        last = fusion(data_dir.path(), &["job", "show", &too_big]);
        if last.contains("its budget is 0.5 CPUs") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    assert!(last.contains("its budget is 0.5 CPUs"), "{last}");
    fusion(dir_b.path(), &["worker", "budget", "--reset"]);
    // Within its budget again, but here nothing limits the CPU: it is not
    // run without the limit it asks for, although --allow-unlimited.
    wait_until(|| {
        fusion(data_dir.path(), &["job", "show", &too_big]).contains("e2e-b: cannot limit the CPU")
    });
    let show = fusion(data_dir.path(), &["job", "show", &too_big]);
    assert!(show.contains("State: queued"), "{show}");
    fusion(data_dir.path(), &["job", "cancel", &too_big]);
    let many = submit_anywhere(data_dir.path(), &["--pids", "9", "sleep", "1"]);
    wait_until(|| {
        fusion(data_dir.path(), &["job", "show", &many]).contains("e2e-b: cannot limit processes")
    });
    fusion(data_dir.path(), &["job", "cancel", &many]);

    // 5d (E2): the jobs that ended, the queue and the Workers. Without
    // cgroups, their real use is unknown.
    let stats = fusion(data_dir.path(), &["job", "stats"]);
    assert!(stats.contains("Now: 0 running, 0 queued"), "{stats}");
    assert!(
        stats.contains("completed") && stats.contains("per minute"),
        "{stats}"
    );
    assert!(stats.contains("Time in the queue: median"), "{stats}");
    assert!(
        stats.contains("e2e-b: ") && stats.contains("real use unknown"),
        "{stats}"
    );
}

/// Polls `done` for up to 20 s.
fn wait_until(mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out");
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}
