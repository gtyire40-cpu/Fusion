//! Phase 3.5: pairing with a one-time code (SPAKE2), end to end with real
//! processes. No fingerprint is typed anywhere.

mod common;

use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

use common::{BINARY, ChildGuard, fusion, read_until_collect, start_master, wait_for_state};

/// Starts `fusion master pair` and returns it with the code it shows.
fn start_pair(data_dir: &Path) -> (ChildGuard, BufReader<std::process::ChildStdout>, String) {
    let mut pair = ChildGuard(
        Command::new(BINARY)
            .args(["master", "pair", "--data-dir"])
            .arg(data_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start fusion master pair"),
    );
    let mut lines = BufReader::new(pair.0.stdout.take().expect("pair stdout"));
    let mut line = String::new();
    lines.read_line(&mut line).expect("read the code");
    let code = line
        .trim()
        .strip_prefix("Pairing code: ")
        .unwrap_or_else(|| panic!("unexpected first line: {line:?}"))
        .to_owned();
    assert_eq!(code.len(), 7, "{code}");
    (pair, lines, code)
}

fn worker_args<'a>(ports: &'a [String; 4], worker_dir: &'a Path) -> Vec<&'a str> {
    vec![
        "worker",
        "join",
        "--no-mdns",
        "127.0.0.1",
        "--pairing-port",
        &ports[0],
        "--node-port",
        &ports[1],
        "--ca-port",
        &ports[2],
        "--code-port",
        &ports[3],
        "--name",
        "code-worker",
        "--allow-unlimited",
        "--no-systemd-scope",
        "--data-dir",
        worker_dir.to_str().expect("UTF-8 path"),
    ]
}

fn spawn_worker(args: &[&str], extra: &[&str]) -> ChildGuard {
    ChildGuard(
        Command::new(BINARY)
            .args(args)
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start Worker"),
    )
}

/// Waits for a process that is expected to stop by itself.
fn finish(mut child: ChildGuard, timeout: Duration) -> Output {
    let deadline = Instant::now() + timeout;
    while child.0.try_wait().expect("check child").is_none() {
        assert!(
            Instant::now() < deadline,
            "process did not stop in {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut out) = child.0.stdout.take() {
        out.read_to_string(&mut stdout).expect("stdout");
    }
    if let Some(mut err) = child.0.stderr.take() {
        err.read_to_string(&mut stderr).expect("stderr");
    }
    Output {
        status: child.0.wait().expect("exit status"),
        stdout: stdout.into_bytes(),
        stderr: stderr.into_bytes(),
    }
}

#[test]
fn a_worker_pairs_with_only_the_code_and_then_reconnects_alone() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let port_strings = ports.map(|port| port.to_string());
    let (master, master_out, _) = start_master(data_dir.path(), ports);
    let (pair, mut pair_lines, code) = start_pair(data_dir.path());

    let args = worker_args(&port_strings, worker_dir.path());
    let mut worker = spawn_worker(&args, &["--code", &code]);
    let mut worker_out = BufReader::new(worker.0.stdout.take().expect("stdout"));
    let startup = read_until_collect(&mut worker_out, "Job channel open.");
    assert!(startup.contains("Code accepted."), "{startup}");
    assert!(
        startup.contains("Paired with a code. Worker ID: "),
        "{startup}"
    );

    // `fusion master pair` reports the new Worker and exits successfully.
    let joined = read_until_collect(&mut pair_lines, "has joined.");
    assert!(joined.contains("code-worker ("), "{joined}");
    let pair = finish(pair, Duration::from_secs(10));
    assert!(
        pair.status.success(),
        "{}",
        String::from_utf8_lossy(&pair.stderr)
    );

    // The new Worker runs jobs like any other.
    let submitted = fusion(
        data_dir.path(),
        &[
            "job",
            "submit",
            "--node",
            "code-worker",
            "echo",
            "paired by code",
        ],
    );
    let job = submitted
        .split_whitespace()
        .nth(1)
        .expect("job id")
        .to_owned();
    wait_for_state(data_dir.path(), &job, "completed");
    assert_eq!(
        fusion(data_dir.path(), &["job", "logs", &job]),
        "paired by code\n"
    );

    // Next start: no code, no fingerprint and not even the IP. The saved CA
    // and the remembered address are enough.
    drop(worker_out);
    drop(worker);
    let without_ip: Vec<&str> = args
        .iter()
        .copied()
        .filter(|arg| *arg != "127.0.0.1")
        .collect();
    let mut again = spawn_worker(&without_ip, &[]);
    let mut again_out = BufReader::new(again.0.stdout.take().expect("stdout"));
    let startup = read_until_collect(&mut again_out, "Job channel open.");
    assert!(startup.contains("Reusing Worker ID: "), "{startup}");
    assert!(startup.contains("Master address: 127.0.0.1"), "{startup}");
    drop(again_out);
    drop(again);

    // A stale address on the command line (nothing listens on 127.0.0.2):
    // the Worker falls back to the address that worked last time.
    let stale: Vec<&str> = without_ip
        .iter()
        .copied()
        .flat_map(|arg| {
            if arg == "join" {
                vec!["join", "127.0.0.2"]
            } else {
                vec![arg]
            }
        })
        .collect();
    let mut fallback = spawn_worker(&stale, &[]);
    let mut fallback_out = BufReader::new(fallback.0.stdout.take().expect("stdout"));
    let startup = read_until_collect(&mut fallback_out, "Job channel open.");
    assert!(startup.contains("Master address: 127.0.0.1"), "{startup}");
    drop(fallback_out);
    drop(fallback);

    // A paired Worker that starts while its Master is down keeps trying and
    // connects as soon as the Master is back (both machines restarting).
    drop(master_out);
    drop(master);
    let mut early = spawn_worker(&without_ip, &[]);
    let mut early_out = BufReader::new(early.0.stdout.take().expect("stdout"));
    std::thread::sleep(Duration::from_secs(2));
    assert!(
        early.0.try_wait().expect("check Worker").is_none(),
        "the Worker gave up while the Master was down"
    );
    let (_master, _master_out, _) = start_master(data_dir.path(), ports);
    let startup = read_until_collect(&mut early_out, "Job channel open.");
    assert!(startup.contains("Master address: 127.0.0.1"), "{startup}");
    drop(early_out);
    drop(early);

    // The code was single use.
    let other_dir = tempfile::tempdir().expect("tempdir");
    let reuse = finish(
        spawn_worker(
            &worker_args(&port_strings, other_dir.path()),
            &["--code", &code],
        ),
        Duration::from_secs(20),
    );
    assert!(!reuse.status.success());
    let stderr = String::from_utf8_lossy(&reuse.stderr);
    assert!(stderr.contains("no pairing code is active"), "{stderr}");
}

#[test]
fn three_wrong_codes_invalidate_the_code() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let port_strings = ports.map(|port| port.to_string());
    let (_master, _master_out, _) = start_master(data_dir.path(), ports);
    let (pair, _pair_lines, code) = start_pair(data_dir.path());
    let wrong = if code == "000-000" {
        "111-111"
    } else {
        "000-000"
    };

    for _ in 0..3 {
        let worker_dir = tempfile::tempdir().expect("tempdir");
        let output = finish(
            spawn_worker(
                &worker_args(&port_strings, worker_dir.path()),
                &["--code", wrong],
            ),
            Duration::from_secs(20),
        );
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("pairing code is wrong"), "{stderr}");
        assert!(!worker_dir.path().join("worker-identity.json").exists());
        // The Master accepts one exchange per second.
        std::thread::sleep(Duration::from_millis(1100));
    }

    let worker_dir = tempfile::tempdir().expect("tempdir");
    let output = finish(
        spawn_worker(
            &worker_args(&port_strings, worker_dir.path()),
            &["--code", &code],
        ),
        Duration::from_secs(20),
    );
    assert!(
        !output.status.success(),
        "the right code worked after 3 wrong ones"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no attempts left"), "{stderr}");

    let pair = finish(pair, Duration::from_secs(20));
    assert!(!pair.status.success());
    let stderr = String::from_utf8_lossy(&pair.stderr);
    assert!(stderr.contains("invalidated after 3 attempts"), "{stderr}");
    let pending = fusion(data_dir.path(), &["master", "pending"]);
    assert!(
        pending.contains("No pending pairing requests."),
        "{pending}"
    );
}

/// The code typed at the prompt, as a person does: digits with a dash,
/// then Enter. Regression test: the newline used to make it invalid.
#[test]
fn the_code_can_be_typed_at_the_prompt() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let port_strings = ports.map(|port| port.to_string());
    let (_master, _master_out, _) = start_master(data_dir.path(), ports);
    let (_pair, _pair_lines, code) = start_pair(data_dir.path());

    let mut worker = ChildGuard(
        Command::new(BINARY)
            .args(worker_args(&port_strings, worker_dir.path()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start Worker"),
    );
    let mut stdin = worker.0.stdin.take().expect("stdin");
    writeln!(stdin, "{code}").expect("type the code");
    drop(stdin);
    let mut out = BufReader::new(worker.0.stdout.take().expect("stdout"));
    let startup = read_until_collect(&mut out, "Job channel open.");
    assert!(
        startup.contains("Pairing code shown by `fusion master pair`"),
        "{startup}"
    );
    assert!(startup.contains("Code accepted."), "{startup}");
}
