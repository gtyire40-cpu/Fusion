//! Phase 3.5: finding the Master with mDNS.
//!
//! The real discovery test needs multicast, which sandboxes such as VS Code
//! in Flatpak do not have, so it is ignored by default. Run it from a normal
//! terminal on a machine with a network interface up:
//!
//! ```text
//! cargo test -p fusion-cli --test phase35_mdns -- --ignored --nocapture
//! ```

mod common;

use std::{
    io::BufReader,
    process::{Command, Stdio},
};

use common::{BINARY, ChildGuard, fusion, read_until_collect};

/// Without an IP and with mDNS disabled, a new Worker explains what to do
/// instead of waiting.
#[test]
fn a_new_worker_without_ip_or_mdns_says_what_is_missing() {
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let output = Command::new(BINARY)
        .args(["worker", "join", "--no-mdns", "--code", "123-456"])
        .args(["--allow-unlimited", "--no-systemd-scope", "--data-dir"])
        .arg(worker_dir.path())
        .stdin(Stdio::null())
        .output()
        .expect("run Worker");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("pass the Master IP address") && stderr.contains("--no-mdns"),
        "{stderr}"
    );
}

/// A Worker refuses a Master's data folder: it would trim the Master's files.
#[test]
fn a_worker_refuses_the_masters_data_folder() {
    let shared = tempfile::tempdir().expect("tempdir");
    std::fs::write(shared.path().join("fusion.sqlite3"), b"").expect("database");
    let output = Command::new(BINARY)
        .args(["worker", "join", "127.0.0.1", "--code", "123-456"])
        .args(["--allow-unlimited", "--no-systemd-scope", "--data-dir"])
        .arg(shared.path())
        .stdin(Stdio::null())
        .output()
        .expect("run Worker");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("is a Master's data folder"), "{stderr}");
}

/// A new Worker finds the Master with mDNS, pairs with the code (no IP, no
/// fingerprint) and, with its remembered addresses removed, finds it again.
#[test]
#[ignore = "needs multicast on a real network interface (run from a normal terminal)"]
fn a_worker_finds_its_master_with_mdns() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let mut master = ChildGuard(
        Command::new(BINARY)
            .args(["master", "start"])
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
    let startup = read_until_collect(&mut master_out, "mDNS: ");
    println!("Master:\n{startup}");
    let announced = startup
        .lines()
        .find_map(|line| line.strip_prefix("mDNS: announcing "))
        .unwrap_or_else(|| panic!("the Master did not announce itself:\n{startup}"));
    let instance = announced
        .split_whitespace()
        .next()
        .expect("instance")
        .to_owned();

    // The test Master may share the network with a real one: pick ours.
    let discover = fusion_plain(&[
        "worker",
        "discover",
        "--data-dir",
        worker_dir.path().to_str().expect("UTF-8 path"),
    ]);
    println!("{discover}");
    assert!(discover.contains(&instance), "{discover}");

    let mut pair = ChildGuard(
        Command::new(BINARY)
            .args(["master", "pair", "--data-dir"])
            .arg(data_dir.path())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start pair"),
    );
    let mut pair_out = BufReader::new(pair.0.stdout.take().expect("stdout"));
    let code = read_until_collect(&mut pair_out, "Pairing code: ")
        .lines()
        .find_map(|line| line.strip_prefix("Pairing code: "))
        .expect("code")
        .trim()
        .to_owned();

    let worker_args = |extra: &[&str]| {
        let mut command = Command::new(BINARY);
        command
            .args([
                "worker",
                "join",
                "--master",
                &instance,
                "--name",
                "mdns-worker",
            ])
            .args(["--allow-unlimited", "--no-systemd-scope", "--data-dir"])
            .arg(worker_dir.path())
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        command
    };
    let mut worker = ChildGuard(worker_args(&["--code", &code]).spawn().expect("Worker"));
    let mut worker_out = BufReader::new(worker.0.stdout.take().expect("stdout"));
    let startup = read_until_collect(&mut worker_out, "Job channel open.");
    println!("Worker (pairing):\n{startup}");
    assert!(
        startup.contains(&format!("Found Master {instance}")),
        "{startup}"
    );
    assert!(startup.contains("Code accepted."), "{startup}");
    drop(worker_out);
    drop(worker);

    // Forget the remembered addresses: only mDNS can find the Master now.
    let identity_path = worker_dir.path().join("worker-identity.json");
    let mut identity: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&identity_path).expect("identity"))
            .expect("JSON");
    identity
        .as_object_mut()
        .expect("object")
        .remove("last_master_addresses");
    std::fs::write(&identity_path, identity.to_string()).expect("write identity");
    let mut again = ChildGuard(worker_args(&[]).spawn().expect("Worker"));
    let mut again_out = BufReader::new(again.0.stdout.take().expect("stdout"));
    let startup = read_until_collect(&mut again_out, "Job channel open.");
    println!("Worker (reconnect by mDNS):\n{startup}");
    assert!(startup.contains("Reusing Worker ID: "), "{startup}");
    let nodes = fusion(data_dir.path(), &["nodes", "list"]);
    assert!(nodes.contains("mdns-worker"), "{nodes}");
}

/// The Master listens on `[::]` by default, so a Worker can pair and
/// connect over IPv6 only: what a direct cable without DHCP offers
/// (`fe80::` addresses). Uses `::1`, the IPv6 address every host has.
#[test]
fn a_worker_pairs_and_connects_over_ipv6_only() {
    if std::net::TcpListener::bind("[::1]:0").is_err() {
        eprintln!("skipped: this machine has no IPv6 loopback");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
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
    read_until_collect(&mut master_out, "Data directory:");
    let mut pair = ChildGuard(
        Command::new(BINARY)
            .args(["master", "pair", "--data-dir"])
            .arg(data_dir.path())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start pair"),
    );
    let mut pair_out = BufReader::new(pair.0.stdout.take().expect("stdout"));
    let code = read_until_collect(&mut pair_out, "Pairing code: ")
        .lines()
        .find_map(|line| line.strip_prefix("Pairing code: "))
        .expect("code")
        .trim()
        .to_owned();
    let mut worker = ChildGuard(
        Command::new(BINARY)
            .args(["worker", "join", "::1", "--no-mdns", "--code", &code])
            .args(["--node-port", &ports[1], "--code-port", &ports[3]])
            .args(["--pairing-port", &ports[0], "--name", "ipv6-worker"])
            .args(["--allow-unlimited", "--no-systemd-scope", "--data-dir"])
            .arg(worker_dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start Worker"),
    );
    let mut worker_out = BufReader::new(worker.0.stdout.take().expect("stdout"));
    let startup = read_until_collect(&mut worker_out, "Job channel open.");
    assert!(startup.contains("Code accepted."), "{startup}");
    assert!(startup.contains("Master address: ::1"), "{startup}");
}

fn fusion_plain(args: &[&str]) -> String {
    let output = Command::new(BINARY)
        .args(args)
        .output()
        .expect("run fusion");
    assert!(
        output.status.success(),
        "fusion {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}
