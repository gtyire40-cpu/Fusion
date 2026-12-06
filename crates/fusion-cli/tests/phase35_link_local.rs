//! Phase 3.5: connecting to the Master through an IPv6 link-local address
//! (`fe80::`), the only kind a direct cable without DHCP may have.
//!
//! A `fe80::` address only means something together with its interface (the
//! scope ID): the same address can exist on every link. This test uses a
//! real `fe80::` address of this machine and proves the scope is what makes
//! the connection work: without it the address is refused, with the wrong
//! interface the connection fails, and with the right one the Worker pairs,
//! runs a job and reconnects. No multicast is needed, so it is not ignored;
//! it is skipped only on machines without any usable `fe80::` address.

mod common;

use std::{
    io::{BufReader, Read},
    path::Path,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

use common::{BINARY, ChildGuard, fusion, read_until, read_until_collect, wait_for_state};

/// IFA_F_TENTATIVE and IFA_F_DADFAILED: addresses not usable yet (or ever).
const UNUSABLE_FLAGS: u32 = 0x40 | 0x08;

/// A usable `fe80::` address of this machine and its interface name, read
/// from `/proc/net/if_inet6`. Ports of a bridge (a container's `veth` in
/// `docker0`, for example) are skipped: the bridge answers for them, so
/// their own `fe80::` address cannot be reached.
fn local_link_local_address() -> Option<(String, String)> {
    let table = std::fs::read_to_string("/proc/net/if_inet6").ok()?;
    table.lines().find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [hex, _index, _prefix, _scope, flags, interface] = fields[..] else {
            return None;
        };
        let flags = u32::from_str_radix(flags, 16).ok()?;
        if !hex.starts_with("fe80") || interface == "lo" || flags & UNUSABLE_FLAGS != 0 {
            return None;
        }
        if std::path::Path::new("/sys/class/net")
            .join(interface)
            .join("master")
            .exists()
        {
            return None;
        }
        let groups: Vec<&str> = (0..8).map(|i| &hex[i * 4..i * 4 + 4]).collect();
        let ip: std::net::Ipv6Addr = groups.join(":").parse().ok()?;
        Some((ip.to_string(), interface.to_owned()))
    })
}

fn worker(address: &str, ports: &[String; 4], worker_dir: &Path, extra: &[&str]) -> ChildGuard {
    ChildGuard(
        Command::new(BINARY)
            .args(["worker", "join", address, "--no-mdns"])
            .args(["--pairing-port", &ports[0], "--node-port", &ports[1]])
            .args(["--ca-port", &ports[2], "--code-port", &ports[3]])
            .args(["--name", "link-local-worker"])
            .args(["--allow-unlimited", "--no-systemd-scope", "--data-dir"])
            .arg(worker_dir)
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start Worker"),
    )
}

/// Waits for a Worker that is expected to fail by itself.
fn finish(mut child: ChildGuard) -> Output {
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.0.try_wait().expect("check child").is_none() {
        assert!(Instant::now() < deadline, "the Worker did not stop");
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
fn a_worker_connects_through_a_link_local_address_with_its_interface() {
    let Some((ip, interface)) = local_link_local_address() else {
        eprintln!("skipped: this machine has no usable fe80:: address");
        return;
    };
    println!("Using {ip}%{interface}");
    let scoped = format!("{ip}%{interface}");
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let identity_path = worker_dir.path().join("worker-identity.json");
    let ports = common::free_ports().map(|port| port.to_string());

    let mut master = ChildGuard(
        Command::new(BINARY)
            .args(["master", "start", "--no-mdns"])
            .args(["--pairing-bind", &format!("[::]:{}", ports[0])])
            .args(["--node-bind", &format!("[::]:{}", ports[1])])
            .args(["--ca-bind", &format!("[::]:{}", ports[2])])
            .args(["--pairing-code-bind", &format!("[::]:{}", ports[3])])
            .arg("--data-dir")
            .arg(data_dir.path())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start Master"),
    );
    let mut master_out = BufReader::new(master.0.stdout.take().expect("stdout"));
    let fingerprint = read_until(&mut master_out, "Master CA SHA-256 fingerprint:")
        .split_once(": ")
        .expect("fingerprint")
        .1
        .trim()
        .to_owned();
    read_until(&mut master_out, "Data directory:");

    let mut pair = ChildGuard(
        Command::new(BINARY)
            .args(["master", "pair", "--data-dir"])
            .arg(data_dir.path())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start pair"),
    );
    let mut pair_out = BufReader::new(pair.0.stdout.take().expect("stdout"));
    let code = read_until(&mut pair_out, "Pairing code: ")
        .trim()
        .strip_prefix("Pairing code: ")
        .expect("code")
        .to_owned();

    // 1. Without its interface the address is refused before connecting,
    //    with a message that says what to add.
    let output = finish(worker(&ip, &ports, worker_dir.path(), &["--code", &code]));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("needs its interface"), "{stderr}");
    assert!(!identity_path.exists());

    // 2. The same address on the wrong interface (loopback) does not reach
    //    the Master: the kernel routes by the scope, so a pass below is not
    //    an accident of the address alone. No connection, so no attempt of
    //    the code is used up.
    let output = finish(worker(
        &format!("{ip}%lo"),
        &ports,
        worker_dir.path(),
        &["--code", &code],
    ));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("could not reach the Master's code pairing service"),
        "{stderr}"
    );
    assert!(stderr.contains(&format!("{ip}%lo")), "{stderr}");
    assert!(!identity_path.exists());

    // 3. With its interface: pairs with the code and opens the job channel
    //    through the link-local address.
    let mut joined = worker(&scoped, &ports, worker_dir.path(), &["--code", &code]);
    let mut joined_out = BufReader::new(joined.0.stdout.take().expect("stdout"));
    let startup = read_until_collect(&mut joined_out, "Job channel open.");
    println!("Worker (pairing):\n{startup}");
    assert!(startup.contains("Code accepted."), "{startup}");
    assert!(
        startup.contains(&format!("Master address: {scoped}")),
        "{startup}"
    );
    read_until(&mut pair_out, "has joined.");

    let submitted = fusion(
        data_dir.path(),
        &[
            "job",
            "submit",
            "--node",
            "link-local-worker",
            "echo",
            "Fusion por fe80",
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
        "Fusion por fe80\n"
    );
    drop(joined_out);
    drop(joined);

    // A link-local address is not remembered: its interface can change, so
    // it is found again (mDNS) or typed again.
    let identity = std::fs::read_to_string(&identity_path).expect("identity");
    assert!(!identity.contains("fe80"), "{identity}");

    // 4. Reconnects with the saved identity through the scoped address.
    let mut again = worker(&scoped, &ports, worker_dir.path(), &[]);
    let mut again_out = BufReader::new(again.0.stdout.take().expect("stdout"));
    let startup = read_until_collect(&mut again_out, "Job channel open.");
    assert!(startup.contains("Reusing Worker ID: "), "{startup}");
    assert!(
        startup.contains(&format!("Master address: {scoped}")),
        "{startup}"
    );
    drop(again_out);
    drop(again);

    // 5. The original flow too: the CA download and the TLS connection with
    //    --fingerprint go through the scoped address.
    let mut legacy = worker(
        &scoped,
        &ports,
        worker_dir.path(),
        &["--fingerprint", &fingerprint],
    );
    let mut legacy_out = BufReader::new(legacy.0.stdout.take().expect("stdout"));
    let startup = read_until_collect(&mut legacy_out, "Job channel open.");
    assert!(startup.contains("Reusing Worker ID: "), "{startup}");
    assert!(
        startup.contains(&format!("Master address: {scoped}")),
        "{startup}"
    );
}
