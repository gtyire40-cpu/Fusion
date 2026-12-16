//! Measures the private network between two Workers (through the Master's
//! relay): throughput of one TCP stream and round trips. Runs only with
//! FUSION_SPEED=1; it prints, and fails only if nothing gets across.

mod common;

use common::{BINARY, start_master, start_named_worker};

const SERVER: &str = r#"
import socket
s = socket.create_server(("0.0.0.0", 9000))
while True:
    c, _ = s.accept()
    first = c.recv(1)
    if not first:
        continue  # Fusion's readiness check
    if first == b"p":  # ping-pong
        c.sendall(b"p")
        while (b := c.recv(1)):
            c.sendall(b)
        continue
    total = 1
    while (b := c.recv(1 << 20)):
        total += len(b)
    c.sendall(str(total).encode())
    c.close()
"#;

const CLIENT: &str = r#"
import socket, sys, time
size = int(sys.argv[1]) << 20
c = socket.create_connection(("head-0", 9000))
c.sendall(b"p"); c.recv(1)
start = time.time()
for _ in range(200):
    c.sendall(b"p"); c.recv(1)
print("round trip ms %.2f" % ((time.time() - start) / 200 * 1000), flush=True)
c.close()
c = socket.create_connection(("head-0", 9000))
chunk = b"x" * (1 << 20)
start = time.time()
for _ in range(size >> 20):
    c.sendall(chunk)
c.shutdown(socket.SHUT_WR)
got = int(c.recv(100))
took = time.time() - start
print("sent MiB", size >> 20, "got", got >> 20, "MiB/s %.1f" % (got / took / (1 << 20)), flush=True)
"#;

#[test]
fn private_network_speed() {
    if std::env::var_os("FUSION_SPEED").is_none() {
        eprintln!("skipped: set FUSION_SPEED=1 to measure");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let types =
        r#"{ "py": { "program": "/usr/bin/python3", "allow_args": true, "sandbox": true } }"#;
    let mut workers = Vec::new();
    for name in ["speed-a", "speed-b"] {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("job-types.json"), types).expect("types");
        let worker = start_named_worker(
            data_dir.path(),
            dir.path(),
            ports,
            &fingerprint,
            name,
            &["--allow-unlimited", "--no-systemd-scope"],
        );
        workers.push((dir, worker));
    }
    let size = std::env::var("FUSION_SPEED_MIB").unwrap_or_else(|_| "200".into());
    let template = data_dir.path().join("speed.json");
    let json = serde_json::json!({
        "name": "speed",
        "roles": { "head": { "type": "py", "args": ["-c", SERVER], "nodes": ["speed-a"],
                             "ready": { "port": 9000 } } },
        "main": { "type": "py", "args": ["-c", CLIENT, size], "nodes": ["speed-b"],
                  "after": "head" }
    });
    std::fs::write(&template, json.to_string()).expect("template");
    let output = std::process::Command::new(BINARY)
        .current_dir(data_dir.path())
        .args(["service", "run", "--data-dir"])
        .arg(data_dir.path())
        .arg(&template)
        .output()
        .expect("service run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    eprintln!("{stdout}");
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("MiB/s"), "{stdout}");
}
