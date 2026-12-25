//! Phase 5d (R6): chaos. Jobs keep flowing while Workers and the Master
//! are killed with SIGKILL and the link is cut, and the Master's disk
//! fills up. In the end no job is lost, none ran more times than allowed,
//! the output of each completed job is exactly one whole run, no job
//! process is left behind and the database is intact.

mod common;

use std::{path::Path, time::Duration};

use common::{
    Proxy, fusion, fusion_output, read_until, restart_worker_on, start_master, start_named_worker,
    start_worker_on,
};

const LINES: usize = 40;

/// `count` prints LINES numbered lines in about 2 s. `marker` is in its
/// command line, to find processes left behind.
fn job_types(marker: &str) -> String {
    format!(
        r#"{{ "count": {{ "program": "/bin/sh", "fixed_args": ["-c",
            "i=0; while [ $i -lt {LINES} ]; do echo line-$i; i=$((i+1)); sleep 0.05; done; : {marker}"] }} }}"#
    )
}

fn expected_output() -> String {
    (0..LINES)
        .map(|i| format!("line-{i}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// One of every two for a Worker by name: those run beside its other jobs.
/// (Without cgroups, one sent anywhere takes a whole Worker.)
fn submit_some(data_dir: &Path, number: usize) -> String {
    let mut args = vec!["job", "submit", "--retries", "6"];
    match number % 4 {
        0 => args.extend(["--node", "chaos-one"]),
        2 => args.extend(["--node", "chaos-two"]),
        _ => {}
    }
    args.push("count");
    let output = fusion(data_dir, &args);
    output
        .split_whitespace()
        .nth(1)
        .expect("job ID in submit output")
        .to_owned()
}

fn state(data_dir: &Path, job: &str) -> String {
    fusion(data_dir, &["job", "show", job])
        .lines()
        .find_map(|line| line.strip_prefix("State: "))
        .unwrap_or_default()
        .to_owned()
}

/// Waits until every job is in a final state; returns `job show` of each.
fn wait_all_final(data_dir: &Path, jobs: &[String], timeout: Duration) -> Vec<String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let states: Vec<String> = jobs.iter().map(|job| state(data_dir, job)).collect();
        let pending = states
            .iter()
            .filter(|state| {
                ["queued", "dispatched", "running"]
                    .iter()
                    .any(|s| state.starts_with(s))
            })
            .count();
        if pending == 0 {
            return jobs
                .iter()
                .map(|job| fusion(data_dir, &["job", "show", job]))
                .collect();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{pending} job(s) never ended: {states:?}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Processes whose command line has `marker` (jobs left behind).
fn leftovers(marker: &str) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        if let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) {
            let cmdline = String::from_utf8_lossy(&cmdline).replace('\0', " ");
            if cmdline.contains(marker) {
                found.push(format!(
                    "{}: {cmdline}",
                    entry.file_name().to_string_lossy()
                ));
            }
        }
    }
    found
}

/// `PRAGMA integrity_check` of the Master's database, and its job count.
fn integrity(data_dir: &Path) -> (String, i64) {
    let path = data_dir.join("fusion.sqlite3");
    assert!(path.exists(), "no database at {}", path.display());
    let connection = rusqlite::Connection::open(path).expect("open the database");
    let check = connection
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("integrity check");
    let jobs = connection
        .query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
        .expect("count jobs");
    (check, jobs)
}

/// Every job completed, in at most its attempts, with exactly one whole
/// run as its output.
fn check_jobs(data_dir: &Path, jobs: &[String], shows: &[String]) {
    for (job, show) in jobs.iter().zip(shows) {
        assert!(show.contains("State: completed"), "{show}");
        let (output, system) = fusion_output(data_dir, &["job", "logs", job]);
        assert_eq!(output, expected_output(), "job {job}\n{system}\n{show}");
    }
}

#[test]
fn kills_and_cuts_lose_no_job() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let dirs = [
        tempfile::tempdir().expect("tempdir"),
        tempfile::tempdir().expect("tempdir"),
    ];
    let marker = format!("fusion-chaos-{}", std::process::id());
    for dir in &dirs {
        std::fs::write(dir.path().join("job-types.json"), job_types(&marker)).expect("job types");
    }
    let ports = common::free_ports();
    let (master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let proxy = Proxy::start(ports[1]);
    let flags = ["--allow-unlimited", "--no-systemd-scope"];
    let (one, _one_lines, _, _) = start_named_worker(
        data_dir.path(),
        dirs[0].path(),
        ports,
        &fingerprint,
        "chaos-one",
        &flags,
    );
    let two_ports = [ports[0], proxy.port, ports[2], ports[3]];
    let two_machine = format!("e2e-chaos-two-{}", ports[1]);
    let (two, mut two_lines, _, _) = start_worker_on(
        data_dir.path(),
        dirs[1].path(),
        two_ports,
        &fingerprint,
        "chaos-two",
        &flags,
        &two_machine,
    );
    let one_machine = format!("e2e-chaos-one-{}", ports[1]);

    let mut jobs: Vec<String> = (0..12).map(|n| submit_some(data_dir.path(), n)).collect();

    // 1. A Worker dies with its jobs running and comes back.
    std::thread::sleep(Duration::from_secs(1));
    drop(one);
    std::thread::sleep(Duration::from_secs(1));
    let (_one, _one_lines, _, _) = restart_worker_on(
        data_dir.path(),
        dirs[0].path(),
        ports,
        &fingerprint,
        "chaos-one",
        &flags,
        &one_machine,
    );
    jobs.extend((0..6).map(|n| submit_some(data_dir.path(), n)));

    // 2. The Master dies and comes back: the Workers keep their jobs.
    std::thread::sleep(Duration::from_secs(1));
    drop(master);
    std::thread::sleep(Duration::from_secs(1));
    let (master, _master_out, _) = start_master(data_dir.path(), ports);
    jobs.extend((0..6).map(|n| submit_some(data_dir.path(), n)));

    // 3. The link of the second Worker is cut; while cut, it dies, and it
    //    comes back: the jobs it had are lost and run again elsewhere.
    proxy.cut();
    read_until(&mut two_lines, "while reconnecting");
    drop(two);
    proxy.restore();
    let (_two, _two_lines, _, _) = restart_worker_on(
        data_dir.path(),
        dirs[1].path(),
        two_ports,
        &fingerprint,
        "chaos-two",
        &flags,
        &two_machine,
    );
    // A Worker that dies for good keeps its jobs for 150 s (it may come
    // back, R5): not here, it would only make the test slow.

    let shows = wait_all_final(data_dir.path(), &jobs, Duration::from_secs(150));
    check_jobs(data_dir.path(), &jobs, &shows);
    let retried = shows
        .iter()
        .filter(|show| !show.contains("Attempts: 1/"))
        .count();
    println!("{} jobs, {retried} retried", jobs.len());
    assert!(retried > 0, "no fault hit a running job");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(leftovers(&marker), Vec::<String>::new());
    drop(master);
    assert_eq!(
        integrity(data_dir.path()),
        ("ok".to_owned(), jobs.len() as i64)
    );
}

/// The Master's disk fills up with jobs running (a file size limit on the
/// Master process: its writes fail as on a full disk). Nothing is
/// corrupted, and once there is room again (the limit lifted, the Master
/// still running) every job completes with its whole output: the Worker
/// sends again what the Master could not store.
#[test]
fn a_full_disk_on_the_master_corrupts_and_loses_nothing() {
    if std::process::Command::new("prlimit")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipped: needs prlimit (util-linux)");
        return;
    }
    const BIG_LINES: usize = 2000;
    let line = |i: usize| format!("line-{i}-{}", "x".repeat(100));
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let marker = format!("fusion-full-{}", std::process::id());
    std::fs::write(
        worker_dir.path().join("job-types.json"),
        format!(
            r#"{{ "big": {{ "program": "/bin/sh", "fixed_args": ["-c",
                "i=0; while [ $i -lt {BIG_LINES} ]; do echo line-$i-{}; i=$((i+1)); done; : {marker}"] }} }}"#,
            "x".repeat(100)
        ),
    )
    .expect("job types");
    let ports = common::free_ports();
    let (master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let flags = ["--allow-unlimited", "--no-systemd-scope"];
    let machine = format!("e2e-full-{}", ports[1]);
    let (_worker, mut worker_lines, _, _) = start_worker_on(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        "full",
        &flags,
        &machine,
    );
    drop(master);
    // Room for a little more than what there is now.
    let largest = std::fs::read_dir(data_dir.path())
        .expect("data dir")
        .flatten()
        .filter_map(|entry| entry.metadata().ok())
        .map(|metadata| metadata.len())
        .max()
        .unwrap_or(0);
    let limit = largest + 256 * 1024;
    let errors = data_dir.path().join("master-errors.log");
    let mut limited = std::process::Command::new("sh");
    limited
        .args(["-c", "trap '' XFSZ; exec prlimit --fsize=\"$0\" -- \"$@\""])
        .arg(format!("{limit}:unlimited"))
        .arg(common::BINARY)
        .stderr(std::fs::File::create(&errors).expect("errors file"));
    let (full_master, _full_out, _) = common::start_master_with(limited, data_dir.path(), ports);
    read_until(&mut worker_lines, "Job channel open.");
    // About 1.4 MB of output in all: far more than there is room for.
    let jobs: Vec<String> = (0..6)
        .map(|_| {
            fusion(data_dir.path(), &["job", "submit", "--node", "full", "big"])
                .split_whitespace()
                .nth(1)
                .expect("job ID")
                .to_owned()
        })
        .collect();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let text = std::fs::read_to_string(&errors).unwrap_or_default();
        if text.contains("disk I/O error") || text.contains("disk is full") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the disk never filled: {text}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(integrity(data_dir.path()).0, "ok");

    // Room again, without restarting anything.
    let lifted = std::process::Command::new("prlimit")
        .args([
            "--pid",
            &full_master.0.id().to_string(),
            "--fsize=unlimited",
        ])
        .status()
        .expect("run prlimit");
    assert!(lifted.success());
    let shows = wait_all_final(data_dir.path(), &jobs, Duration::from_secs(90));
    let expected: String = (0..BIG_LINES).map(|i| line(i) + "\n").collect();
    for (job, show) in jobs.iter().zip(&shows) {
        assert!(show.contains("State: completed"), "{show}");
        let (output, system) = fusion_output(data_dir.path(), &["job", "logs", job]);
        assert!(
            output == expected,
            "job {job}: {} bytes of {}\n{system}\nMaster errors:\n{}",
            output.len(),
            expected.len(),
            std::fs::read_to_string(&errors).unwrap_or_default()
        );
        assert!(!system.contains("were lost"), "{system}");
    }
    drop(full_master);
    assert_eq!(
        integrity(data_dir.path()),
        ("ok".to_owned(), jobs.len() as i64)
    );
    assert_eq!(leftovers(&marker), Vec::<String>::new());
}
