//! End-to-end Alfa 1a test: a batch is split into pieces that two Workers
//! take as they become free, and its results are collected in one folder.

mod common;

use std::{
    process::Command,
    time::{Duration, Instant},
};

use common::{BINARY, fusion, restart_worker_on, start_master, start_named_worker};

const TYPES: &str = r#"{
    "piece": {
        "program": "/bin/sh",
        "fixed_args": ["-c", "for i in $(seq \"$1\" \"$2\"); do echo frame $i > out/frame_$i.txt; done; sleep 0.3", "piece"],
        "allow_args": true,
        "files": true
    },
    "slow": {
        "program": "/bin/sh",
        "fixed_args": ["-c", "sleep 2; echo frame $1 > out/frame_$1.txt", "slow"],
        "allow_args": true,
        "files": true
    },
    "clash": {
        "program": "/bin/sh",
        "fixed_args": ["-c", "echo \"$0\" > out/result.txt"],
        "allow_args": true,
        "files": true
    }
}"#;

fn submit_batch(data_dir: &std::path::Path, args: &[&str]) -> String {
    let mut full = vec!["job", "submit"];
    full.extend_from_slice(args);
    let output = fusion(data_dir, &full);
    output
        .split_whitespace()
        .nth(1)
        .expect("batch ID in submit output")
        .to_owned()
}

fn wait_for_batch(data_dir: &std::path::Path, batch: &str, done: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let show = fusion(data_dir, &["batch", "show", batch]);
        if show.contains(&format!("Done: {done} ")) {
            return show;
        }
        assert!(Instant::now() < deadline, "batch never finished:\n{show}");
        std::thread::sleep(Duration::from_millis(300));
    }
}

#[test]
fn a_batch_is_shared_by_free_workers_and_collected_whole() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let one = tempfile::tempdir().expect("tempdir");
    let two = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    for dir in [one.path(), two.path()] {
        std::fs::write(dir.join("job-types.json"), TYPES).expect("job types");
    }
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let flags = ["--allow-unlimited", "--no-systemd-scope"];
    let _first = start_named_worker(
        data_dir.path(),
        one.path(),
        ports,
        &fingerprint,
        "w-one",
        &flags,
    );
    let _second = start_named_worker(
        data_dir.path(),
        two.path(),
        ports,
        &fingerprint,
        "w-two",
        &flags,
    );

    // 20 frames, 3 per piece: 7 pieces, no --node: the Master hands each
    // piece to whichever Worker is free.
    let batch = submit_batch(
        data_dir.path(),
        &[
            "--range", "1-20", "--per", "3", "piece", "{first}", "{last}",
        ],
    );
    let show = wait_for_batch(data_dir.path(), &batch, "7/7");
    assert!(show.contains("Range: 1-20 in 7 piece(s)"), "{show}");
    assert!(show.contains("19-20"), "{show}");
    // Each piece says which batch it is part of.
    let piece_id = show
        .lines()
        .find(|line| line.contains("19-20"))
        .and_then(|line| line.split_whitespace().last())
        .expect("piece 19-20");
    let piece = fusion(data_dir.path(), &["job", "show", piece_id]);
    assert!(
        piece.contains(&format!("Batch: {batch} (piece 19-20)")),
        "{piece}"
    );
    // Both Workers took pieces.
    assert!(show.contains("w-one") && show.contains("w-two"), "{show}");

    let folder = data_dir.path().join("frames");
    let message = fusion(
        data_dir.path(),
        &["batch", "fetch", &batch, folder.to_str().expect("UTF-8")],
    );
    assert!(message.contains("20 result file(s)"), "{message}");
    for frame in 1..=20 {
        let text = std::fs::read_to_string(folder.join(format!("frame_{frame}.txt")))
            .expect("every frame, once");
        assert_eq!(text, format!("frame {frame}\n"));
    }

    // Two pieces writing one name with different contents: refused, never
    // one silently replacing the other.
    let clash = submit_batch(data_dir.path(), &["--range", "1-2", "clash", "{first}"]);
    wait_for_batch(data_dir.path(), &clash, "2/2");
    let output = Command::new(BINARY)
        .args(["batch", "fetch", "--data-dir"])
        .arg(data_dir.path())
        .arg(&clash)
        .arg(data_dir.path().join("clash"))
        .output()
        .expect("run fusion");
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("different contents"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Cancelling a batch stops all its unfinished pieces at once.
    let long = submit_batch(
        data_dir.path(),
        &["--range", "1-200", "piece", "{first}", "{first}"],
    );
    let message = fusion(data_dir.path(), &["batch", "cancel", &long]);
    assert!(message.contains("waiting piece(s) cancelled"), "{message}");
    let deadline = Instant::now() + Duration::from_secs(30);
    let show = loop {
        let show = fusion(data_dir.path(), &["batch", "show", &long]);
        if !["queued", "dispatched", "running"]
            .iter()
            .any(|state| show.contains(&format!(" {state}")))
        {
            break show;
        }
        assert!(Instant::now() < deadline, "pieces kept going:\n{show}");
        std::thread::sleep(Duration::from_millis(300));
    };
    assert!(show.contains("cancelled"), "{show}");

    // A batch whose pieces would all be the same is refused.
    let output = Command::new(BINARY)
        .args(["job", "submit", "--data-dir"])
        .arg(data_dir.path())
        .args(["--range", "1-4", "piece", "1", "2"])
        .output()
        .expect("run fusion");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("{first}"));
}

#[test]
fn a_worker_that_goes_away_mid_batch_leaves_no_hole() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let one = tempfile::tempdir().expect("tempdir");
    let two = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    for dir in [one.path(), two.path()] {
        std::fs::write(dir.join("job-types.json"), TYPES).expect("job types");
    }
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let flags = ["--allow-unlimited", "--no-systemd-scope"];
    let first = start_named_worker(
        data_dir.path(),
        one.path(),
        ports,
        &fingerprint,
        "w-one",
        &flags,
    );
    let _second = start_named_worker(
        data_dir.path(),
        two.path(),
        ports,
        &fingerprint,
        "w-two",
        &flags,
    );
    let batch = submit_batch(data_dir.path(), &["--range", "1-6", "slow", "{first}"]);
    // As soon as w-one runs a piece, it is killed.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let show = fusion(data_dir.path(), &["batch", "show", &batch]);
        if show
            .lines()
            .any(|line| line.contains("running") && line.contains("w-one"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "w-one never ran a piece:\n{show}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(first);
    // It comes back without the piece: the piece is retried (on either
    // Worker) and the batch ends whole. One that never comes back gives its
    // pieces up after the grace period (RESUME_GRACE, 150 s, tested in R6).
    let _back = restart_worker_on(
        data_dir.path(),
        one.path(),
        ports,
        &fingerprint,
        "w-one",
        &flags,
        &format!("e2e-w-one-{}", ports[1]),
    );
    let show = wait_for_batch(data_dir.path(), &batch, "6/6");
    assert!(show.contains("2x"), "no piece was retried:\n{show}");
    let folder = data_dir.path().join("frames");
    let message = fusion(
        data_dir.path(),
        &["batch", "fetch", &batch, folder.to_str().expect("UTF-8")],
    );
    assert!(message.contains("6 result file(s)"), "{message}");
}

#[test]
fn a_batch_with_a_time_starts_then_and_not_before() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let one = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    std::fs::write(one.path().join("job-types.json"), TYPES).expect("job types");
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let _worker = start_named_worker(
        data_dir.path(),
        one.path(),
        ports,
        &fingerprint,
        "w-one",
        &["--allow-unlimited", "--no-systemd-scope"],
    );
    // The next minute this machine's clock shows, at least 3 s away.
    let clock = |format: &str, date: &str| {
        let output = Command::new("date")
            .args(["-d", date, format])
            .output()
            .expect("date");
        String::from_utf8(output.stdout)
            .expect("UTF-8")
            .trim()
            .to_owned()
    };
    let at = clock("+%Y-%m-%d %H:%M", "63 seconds");
    let start: u64 = clock("+%s", &at).parse().expect("seconds");
    let batch = submit_batch(
        data_dir.path(),
        &["--range", "1-2", "--at", &at, "piece", "{first}", "{last}"],
    );
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs()
    };
    while now() < start {
        let show = fusion(data_dir.path(), &["batch", "show", &batch]);
        assert!(
            now() >= start || (show.contains("Done: 0/2") && show.contains("queued")),
            "{show}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    wait_for_batch(data_dir.path(), &batch, "2/2");
    assert!(now() <= start + 8, "it started late");
    // The wait for its time is not time in the queue.
    let stats = fusion(data_dir.path(), &["job", "stats"]);
    let longest = stats
        .split("longest ")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .and_then(|seconds| seconds.parse::<f64>().ok())
        .expect("longest wait");
    assert!(longest < 8.0, "{stats}");
}
