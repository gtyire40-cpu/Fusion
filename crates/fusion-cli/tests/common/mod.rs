//! Helpers shared by the end-to-end tests.
#![allow(dead_code)]

use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader},
    net::TcpListener,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

pub struct ChildGuard(pub Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub const BINARY: &str = env!("CARGO_BIN_EXE_fusion");

/// Pairing (TLS), node (mTLS), CA download and code pairing ports.
///
/// Not from the kernel's ephemeral range (what `bind(0)` gives): outgoing
/// connections take their local port from there, so a Worker of a test
/// running in parallel could take the port between its reservation here
/// and the Master binding it ("Address already in use", seen in CI). And
/// never the same port twice in one test process.
pub fn free_ports() -> [u16; 4] {
    static GIVEN: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());
    let mut given = GIVEN.lock().unwrap_or_else(PoisonError::into_inner);
    let (low, high) = ephemeral_range();
    let candidates: Vec<u16> = if low > 11_024 {
        (10_000..low).collect()
    } else if high < 64_511 {
        (high + 1..=65_535).collect()
    } else {
        Vec::new()
    };
    let mut ports = Vec::with_capacity(4);
    if !candidates.is_empty() {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.subsec_nanos() as usize)
            ^ std::process::id() as usize;
        let start = seed % candidates.len();
        for offset in 0..candidates.len() {
            let port = candidates[(start + offset) % candidates.len()];
            if !given.contains(&port) && TcpListener::bind(("127.0.0.1", port)).is_ok() {
                ports.push(port);
                if ports.len() == 4 {
                    break;
                }
            }
        }
    }
    // No room outside the ephemeral range: let the kernel choose.
    while ports.len() < 4 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("reserve a local port");
        let port = listener.local_addr().expect("local port").port();
        if !given.contains(&port) && !ports.contains(&port) {
            ports.push(port);
        }
    }
    given.extend(&ports);
    [ports[0], ports[1], ports[2], ports[3]]
}

/// The kernel's range for the local port of outgoing connections.
fn ephemeral_range() -> (u16, u16) {
    std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
        .ok()
        .and_then(|text| {
            let mut numbers = text.split_whitespace().map(str::parse::<u16>);
            Some((numbers.next()?.ok()?, numbers.next()?.ok()?))
        })
        .unwrap_or((32_768, 60_999))
}

pub fn read_until<R: BufRead>(reader: &mut R, needle: &str) -> String {
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("read child output");
        assert_ne!(read, 0, "process exited before output matching {needle:?}");
        if line.contains(needle) {
            return line;
        }
    }
}

/// Like `read_until`, but returns every line read, including the match.
pub fn read_until_collect<R: BufRead>(reader: &mut R, needle: &str) -> String {
    let mut collected = String::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("read child output");
        assert_ne!(
            read, 0,
            "process exited before output matching {needle:?}. Output so far:\n{collected}"
        );
        collected.push_str(&line);
        if line.contains(needle) {
            return collected;
        }
    }
}

pub fn fusion(data_dir: &Path, args: &[&str]) -> String {
    fusion_output(data_dir, args).0
}

/// Runs `fusion` and returns `(stdout, stderr)`. Needed for `job logs`,
/// which writes the job's stderr to its own stderr.
pub fn fusion_output(data_dir: &Path, args: &[&str]) -> (String, String) {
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
    (
        String::from_utf8(output.stdout).expect("UTF-8 output"),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

pub fn submit(data_dir: &Path, args: &[&str]) -> String {
    let mut full = vec!["job", "submit", "--node", "e2e-worker"];
    full.extend_from_slice(args);
    let output = fusion(data_dir, &full);
    output
        .split_whitespace()
        .nth(1)
        .expect("job ID in submit output")
        .to_owned()
}

pub fn wait_for_state(data_dir: &Path, job_id: &str, state: &str) -> String {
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
pub fn start_master(
    data_dir: &Path,
    ports: [u16; 4],
) -> (ChildGuard, BufReader<std::process::ChildStdout>, String) {
    let mut master = ChildGuard(
        Command::new(BINARY)
            .args([
                // No --advertise-host: the certificate's stable name and
                // local addresses must be enough for Workers.
                "master",
                "start",
                "--no-mdns",
                "--pairing-bind",
                &format!("127.0.0.1:{}", ports[0]),
                "--node-bind",
                &format!("127.0.0.1:{}", ports[1]),
                "--ca-bind",
                &format!("127.0.0.1:{}", ports[2]),
                "--pairing-code-bind",
                &format!("127.0.0.1:{}", ports[3]),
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

/// Starts a Worker, approves it on the Master and waits for its job channel.
/// Returns the Worker, its stdout (positioned after "Job channel open."),
/// its node ID and everything it printed up to that point.
pub fn start_worker(
    data_dir: &Path,
    worker_dir: &Path,
    ports: [u16; 4],
    fingerprint: &str,
    extra_args: &[&str],
) -> (
    ChildGuard,
    BufReader<std::process::ChildStdout>,
    String,
    String,
) {
    let mut worker = ChildGuard(
        Command::new(BINARY)
            .args([
                "worker",
                "join",
                "--no-mdns",
                "127.0.0.1",
                "--fingerprint",
                fingerprint,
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
                worker_dir.to_str().expect("UTF-8 path"),
            ])
            .args(extra_args)
            .stdout(Stdio::piped())
            .spawn()
            .expect("start Worker"),
    );
    let mut lines = BufReader::new(worker.0.stdout.take().expect("Worker stdout"));
    let mut startup = read_until_collect(&mut lines, "Worker ID:");
    let line = startup.lines().last().unwrap_or_default().to_owned();
    let node_id = line
        .split_once("Worker ID: ")
        .expect("id")
        .1
        .trim()
        .to_owned();
    fusion(data_dir, &["master", "approve", &node_id]);
    startup.push_str(&read_until_collect(&mut lines, "Job channel open."));
    (worker, lines, node_id, startup)
}
