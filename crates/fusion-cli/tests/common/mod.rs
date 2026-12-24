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

/// The machine identity (`FUSION_MACHINE_ID`) of the Master of a test: each
/// process of a test is its own machine, as on separate computers, unless
/// a test places a Worker on the Master's machine on purpose.
pub fn master_machine(ports: [u16; 4]) -> String {
    format!("e2e-master-{}", ports[1])
}

/// Returns the Master, its stdout (kept open so the Master can keep printing)
/// and the CA fingerprint.
pub fn start_master(
    data_dir: &Path,
    ports: [u16; 4],
) -> (ChildGuard, BufReader<std::process::ChildStdout>, String) {
    start_master_with(Command::new(BINARY), data_dir, ports)
}

/// [`start_master`] through `command` (the Fusion binary, or a launcher
/// of it, with its arguments so far).
pub fn start_master_with(
    mut command: Command,
    data_dir: &Path,
    ports: [u16; 4],
) -> (ChildGuard, BufReader<std::process::ChildStdout>, String) {
    let mut master = ChildGuard(
        command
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
            .env("FUSION_MACHINE_ID", master_machine(ports))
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
    // The fingerprint comes before the build socket is in place; a build
    // started in between would find no Master (slow CI machines).
    let socket = data_dir.join("build.sock");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !socket.exists() {
        assert!(
            Instant::now() < deadline,
            "the Master never opened {}",
            socket.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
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
    start_named_worker(
        data_dir,
        worker_dir,
        ports,
        fingerprint,
        "e2e-worker",
        extra_args,
    )
}

/// [`start_worker`] with another name (to run several Workers).
pub fn start_named_worker(
    data_dir: &Path,
    worker_dir: &Path,
    ports: [u16; 4],
    fingerprint: &str,
    name: &str,
    extra_args: &[&str],
) -> (
    ChildGuard,
    BufReader<std::process::ChildStdout>,
    String,
    String,
) {
    let machine = format!("e2e-{name}-{}", ports[1]);
    start_worker_on(
        data_dir,
        worker_dir,
        ports,
        fingerprint,
        name,
        extra_args,
        &machine,
    )
}

/// [`start_named_worker`] on the given machine (`FUSION_MACHINE_ID`).
pub fn start_worker_on(
    data_dir: &Path,
    worker_dir: &Path,
    ports: [u16; 4],
    fingerprint: &str,
    name: &str,
    extra_args: &[&str],
    machine: &str,
) -> (
    ChildGuard,
    BufReader<std::process::ChildStdout>,
    String,
    String,
) {
    start_worker_in(
        Command::new(BINARY),
        data_dir,
        worker_dir,
        ports,
        fingerprint,
        name,
        extra_args,
        machine,
        true,
    )
}

/// Starts again a Worker paired before (same data dir and machine): no
/// approval this time.
pub fn restart_worker_on(
    data_dir: &Path,
    worker_dir: &Path,
    ports: [u16; 4],
    fingerprint: &str,
    name: &str,
    extra_args: &[&str],
    machine: &str,
) -> (
    ChildGuard,
    BufReader<std::process::ChildStdout>,
    String,
    String,
) {
    start_worker_in(
        Command::new(BINARY),
        data_dir,
        worker_dir,
        ports,
        fingerprint,
        name,
        extra_args,
        machine,
        false,
    )
}

/// [`start_named_worker`] on one processor (`taskset -c 0`, if there is
/// one): a node with one slot of its own, as a small laptop, whose builds
/// the Master sends to the Workers even on a busy test machine.
pub fn start_small_worker(
    data_dir: &Path,
    worker_dir: &Path,
    ports: [u16; 4],
    fingerprint: &str,
    name: &str,
    extra_args: &[&str],
) -> (
    ChildGuard,
    BufReader<std::process::ChildStdout>,
    String,
    String,
) {
    let taskset = Command::new("taskset")
        .args(["-c", "0", "true"])
        .status()
        .is_ok_and(|status| status.success());
    let command = if taskset {
        let mut command = Command::new("taskset");
        command.args(["-c", "0", BINARY]);
        command
    } else {
        Command::new(BINARY)
    };
    let machine = format!("e2e-{name}-{}", ports[1]);
    start_worker_in(
        command,
        data_dir,
        worker_dir,
        ports,
        fingerprint,
        name,
        extra_args,
        &machine,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn start_worker_in(
    mut command: Command,
    data_dir: &Path,
    worker_dir: &Path,
    ports: [u16; 4],
    fingerprint: &str,
    name: &str,
    extra_args: &[&str],
    machine: &str,
    approve: bool,
) -> (
    ChildGuard,
    BufReader<std::process::ChildStdout>,
    String,
    String,
) {
    let mut worker = ChildGuard(
        command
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
                name,
                "--approval-timeout-secs",
                "30",
                "--data-dir",
                worker_dir.to_str().expect("UTF-8 path"),
            ])
            .args(extra_args)
            .env("FUSION_MACHINE_ID", machine)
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
    if approve {
        fusion(data_dir, &["master", "approve", &node_id]);
    }
    startup.push_str(&read_until_collect(&mut lines, "Job channel open."));
    (worker, lines, node_id, startup)
}

/// A TCP proxy in front of the Master's node port that can cut the link
/// the way a Wi-Fi drop does: nothing passes and nobody is told, until the
/// cut ends; then the connections of before are closed (both sides gave up
/// on them) and new ones pass again.
pub struct Proxy {
    pub port: u16,
    cut: std::sync::Arc<std::sync::atomic::AtomicBool>,
    epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl Proxy {
    pub fn start(target: u16) -> Self {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
        };
        let listener = TcpListener::bind("127.0.0.1:0").expect("proxy port");
        let port = listener.local_addr().expect("proxy address").port();
        let cut = Arc::new(AtomicBool::new(false));
        let epoch = Arc::new(AtomicU64::new(0));
        let (accept_cut, accept_epoch) = (Arc::clone(&cut), Arc::clone(&epoch));
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { continue };
                if accept_cut.load(Ordering::SeqCst) {
                    // No route: the connection attempt fails.
                    drop(client);
                    continue;
                }
                let Ok(server) = std::net::TcpStream::connect(("127.0.0.1", target)) else {
                    continue;
                };
                let born = accept_epoch.load(Ordering::SeqCst);
                for (from, to) in [
                    (
                        client.try_clone().expect("clone"),
                        server.try_clone().expect("clone"),
                    ),
                    (server, client),
                ] {
                    let (cut, epoch) = (Arc::clone(&accept_cut), Arc::clone(&accept_epoch));
                    std::thread::spawn(move || pump(from, to, &cut, &epoch, born));
                }
            }
        });
        Self { port, cut, epoch }
    }

    /// Starts a silent cut.
    pub fn cut(&self) {
        use std::sync::atomic::Ordering;
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.cut.store(true, Ordering::SeqCst);
    }

    /// Ends the cut.
    pub fn restore(&self) {
        self.cut.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

fn pump(
    mut from: std::net::TcpStream,
    mut to: std::net::TcpStream,
    cut: &std::sync::atomic::AtomicBool,
    epoch: &std::sync::atomic::AtomicU64,
    born: u64,
) {
    use std::{
        io::{Read, Write},
        sync::atomic::Ordering,
    };
    let _ = from.set_read_timeout(Some(Duration::from_millis(50)));
    let mut buffer = [0u8; 16 * 1024];
    loop {
        if cut.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if epoch.load(Ordering::SeqCst) != born {
            break;
        }
        match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if to.write_all(&buffer[..read]).is_err() {
                    break;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    let _ = from.shutdown(std::net::Shutdown::Both);
    let _ = to.shutdown(std::net::Shutdown::Both);
}

/// Why jobs here cannot get a private network (python3 and bubblewrap able
/// to make a tun device), or None when they can.
pub fn no_private_network() -> Option<String> {
    let python = Command::new("python3").arg("--version").output();
    if !python.is_ok_and(|output| output.status.success()) {
        return Some("python3 is not installed".into());
    }
    let sandbox = Command::new("bwrap")
        .args(["--unshare-all", "--uid", "0", "--gid", "0"])
        .args(["--cap-add", "CAP_NET_ADMIN", "--ro-bind", "/", "/"])
        .args([
            "--dev",
            "/dev",
            "--dev-bind",
            "/dev/net/tun",
            "/dev/net/tun",
        ])
        .args(["ip", "tuntap", "add", "t0", "mode", "tun"])
        .output();
    match sandbox {
        Ok(output) if output.status.success() => None,
        Ok(output) => Some(format!(
            "no private networks in a sandbox here: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
        Err(error) => Some(format!("bubblewrap: {error}")),
    }
}
