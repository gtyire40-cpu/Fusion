//! End-to-end Alfa 1b test: two jobs on two Workers, submitted with the
//! same `--network`, talk over their private network through the Master's
//! relay, and reach nothing outside it; then a service whose members find
//! each other by name, start in order and stop together.

mod common;

use std::process::Command;

use common::{BINARY, fusion, start_master, start_named_worker, wait_for_state};

/// Why this machine cannot run the test, if it cannot.
const SERVER: &str = r#"
import os, socket, sys, time
time.sleep(float(sys.argv[1]) if len(sys.argv) > 1 else 0)
print("I am", os.environ["FUSION_NAME"], "with", os.environ["FUSION_PEERS"], flush=True)
me = os.environ["FUSION_NET_ADDRESS"].split("/")[0]
server = socket.create_server((me, 9000))
server.settimeout(30)
while True:  # Fusion's readiness check connects and sends nothing.
    client, peer = server.accept()
    data = client.recv(100).decode()
    if data:
        print("got", data, "from", peer[0], flush=True)
        break
"#;

const CLIENT: &str = r#"
import os, socket, sys, time
print("me", os.environ["FUSION_NET_ADDRESS"], flush=True)
for attempt in range(1, 101):
    try:
        socket.create_connection((sys.argv[1], 9000), 2).sendall(b"hola")
        print("sent on try", attempt, flush=True)
        break
    except OSError:
        time.sleep(0.2)
try:
    socket.create_connection(("1.1.1.1", 53), 2)
    print("outside reachable", flush=True)
except OSError:
    print("outside unreachable", flush=True)
"#;

#[test]
fn jobs_of_a_network_talk_across_workers_and_nothing_else() {
    if let Some(reason) = common::no_private_network() {
        assert!(
            // Not FUSION_REQUIRE_SANDBOX: CI containers have a sandbox but no tun.
            std::env::var_os("FUSION_REQUIRE_NETWORK").is_none(),
            "FUSION_REQUIRE_NETWORK is set but: {reason}"
        );
        eprintln!("skipped: {reason}");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let types = r#"{ "py": { "program": "/usr/bin/python3", "allow_args": true, "sandbox": true },
             "pyf": { "program": "/usr/bin/python3", "allow_args": true, "sandbox": true,
                      "files": true } }"#;
    let mut workers = Vec::new();
    for name in ["net-a", "net-b"] {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("job-types.json"), types).expect("job types");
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
    let submit_args = |node: &str, args: &[&str]| {
        let mut full = vec!["job", "submit", "--node", node, "--network", "t1", "py"];
        full.extend_from_slice(args);
        let output = fusion(data_dir.path(), &full);
        output.split_whitespace().nth(1).expect("job ID").to_owned()
    };
    let submit = |node: &str, code: &str| {
        let output = fusion(
            data_dir.path(),
            &[
                "job",
                "submit",
                "--node",
                node,
                "--network",
                "t1",
                "py",
                "-c",
                code,
            ],
        );
        output.split_whitespace().nth(1).expect("job ID").to_owned()
    };
    let server = submit("net-a", SERVER);
    let client = submit_args("net-b", &["-c", CLIENT, "10.77.0.1"]);
    wait_for_state(data_dir.path(), &client, "completed");
    wait_for_state(data_dir.path(), &server, "completed");

    let client_log = fusion(data_dir.path(), &["job", "logs", &client]);
    let server_log = fusion(data_dir.path(), &["job", "logs", &server]);
    assert!(client_log.contains("me 10.77.0.2/24"), "{client_log}");
    assert!(client_log.contains("sent"), "{client_log}");
    assert!(client_log.contains("outside unreachable"), "{client_log}");
    assert!(
        server_log.contains("got hola from 10.77.0.2"),
        "{server_log}"
    );

    // A service: worker-0 waits until head-0 listens, which takes it 8 s,
    // and finds it by its name at the first try; idle-0 runs until the
    // service is stopped.
    let template = data_dir.path().join("service.json");
    let role = |code: &str, extra: &[&str], node: &str| {
        let mut args = vec!["-c", code];
        args.extend_from_slice(extra);
        serde_json::json!({ "type": "py", "args": args, "nodes": [node] })
    };
    let mut head = role(SERVER, &["8"], "net-a");
    head["ready"] = serde_json::json!({ "port": 9000 });
    let mut worker = role(CLIENT, &["head-0"], "net-b");
    worker["after"] = "head".into();
    let roles = serde_json::json!({
        "head": head,
        "worker": worker,
        "idle": role("import time; time.sleep(600)", &[], "net-b"),
    });
    std::fs::write(
        &template,
        serde_json::json!({ "name": "demo", "roles": roles }).to_string(),
    )
    .expect("template");
    let started = fusion(
        data_dir.path(),
        &["service", "start", template.to_str().expect("path")],
    );
    let id = started
        .split_whitespace()
        .nth(1)
        .expect("service ID")
        .to_owned();
    assert!(id.starts_with("demo-"), "{started}");
    let early = fusion(data_dir.path(), &["service", "show", &id]);
    assert!(
        early
            .lines()
            .any(|line| line.contains("worker-0") && line.contains("waiting")),
        "{early}"
    );
    let members = |state: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(40);
        loop {
            let show = fusion(data_dir.path(), &["service", "show", &id]);
            let count = show.lines().filter(|line| line.contains(state)).count();
            if count >= 1 || std::time::Instant::now() > deadline {
                return show;
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    };
    let show = members("completed");
    let job = |name: &str| {
        show.lines()
            .find(|line| line.trim_start().starts_with(name))
            .and_then(|line| line.split_whitespace().last())
            .unwrap_or_else(|| panic!("no {name} in:\n{show}"))
            .to_owned()
    };
    let (head, worker, idle) = (job("head-0"), job("worker-0"), job("idle-0"));
    wait_for_state(data_dir.path(), &worker, "completed");
    wait_for_state(data_dir.path(), &head, "completed");
    wait_for_state(data_dir.path(), &idle, "running");
    let head_log = fusion(data_dir.path(), &["job", "logs", &head]);
    assert!(
        head_log.contains("I am head-0 with head-0 idle-0 worker-0"),
        "{head_log}"
    );
    assert!(head_log.contains("got hola from 10.77.0.3"), "{head_log}");
    let worker_log = fusion(data_dir.path(), &["job", "logs", &worker]);
    assert!(worker_log.contains("sent on try 1\n"), "{worker_log}");

    let stopped = fusion(data_dir.path(), &["service", "stop", &id[..8]]);
    assert!(stopped.contains("1 running"), "{stopped}");
    wait_for_state(data_dir.path(), &idle, "cancelled");
    let list = fusion(data_dir.path(), &["service", "list"]);
    assert!(list.contains(&format!("{id}  0/3")), "{list}");

    // A role whose `after` ends before it is ready never starts.
    let mut waiter = role("print('never')", &[], "net-b");
    waiter["after"] = "head".into();
    let broken = serde_json::json!({ "name": "broken", "roles": {
        "head": role("import sys; sys.exit(3)", &[], "net-a"),
        "worker": waiter,
    }});
    std::fs::write(&template, broken.to_string()).expect("template");
    let started = fusion(
        data_dir.path(),
        &["service", "start", template.to_str().expect("path")],
    );
    let id = started.split_whitespace().nth(1).expect("ID").to_owned();
    let show = fusion(data_dir.path(), &["service", "show", &id]);
    let waiter = show
        .lines()
        .find(|line| line.contains("worker-0"))
        .and_then(|line| line.split_whitespace().last())
        .expect("worker-0")
        .to_owned();
    let shown = wait_for_state(data_dir.path(), &waiter, "cancelled");
    assert!(
        shown.contains("head-0 ended before it was ready"),
        "{shown}"
    );

    // flaky-0 fails every time: started 3 times in all, then given up,
    // while the service goes on; boss-0 is critical: when it ends, idle-0
    // is stopped.
    let mut flaky = role("import sys; sys.exit(1)", &[], "net-a");
    flaky["restart"] = 2.into();
    let mut boss = role("import time; time.sleep(10)", &[], "net-a");
    boss["critical"] = true.into();
    let roles = serde_json::json!({
        "flaky": flaky,
        "boss": boss,
        "idle": role("import time; time.sleep(600)", &[], "net-b"),
    });
    std::fs::write(
        &template,
        serde_json::json!({ "name": "crit", "roles": roles }).to_string(),
    )
    .expect("template");
    let started = fusion(
        data_dir.path(),
        &["service", "start", template.to_str().expect("path")],
    );
    let id = started.split_whitespace().nth(1).expect("ID").to_owned();
    let show = fusion(data_dir.path(), &["service", "show", &id]);
    let member = |name: &str| {
        show.lines()
            .find(|line| line.contains(name))
            .and_then(|line| line.split_whitespace().last())
            .unwrap_or_else(|| panic!("no {name} in:\n{show}"))
            .to_owned()
    };
    let (flaky, boss, idle) = (member("flaky-0"), member("boss-0"), member("idle-0"));
    let flaky_show = wait_for_state(data_dir.path(), &flaky, "failed");
    assert!(flaky_show.contains("Attempts: 3/3"), "{flaky_show}");
    // Not critical: the others go on.
    assert!(fusion(data_dir.path(), &["job", "show", &idle]).contains("State: running"));
    wait_for_state(data_dir.path(), &boss, "completed");
    wait_for_state(data_dir.path(), &idle, "cancelled");
    let show = fusion(data_dir.path(), &["service", "show", &id]);
    assert!(
        show.contains("boss-0 is critical and ended (completed)"),
        "{show}"
    );

    // service run: main starts after head is ready, reads its input file
    // and argument, talks to head-0, leaves a result; its output shows,
    // the result is copied, everything stops, and its exit code is ours.
    let mut head = role(SERVER, &[], "net-a");
    head["ready"] = serde_json::json!({ "port": 9000 });
    let main_code = r#"
import socket, sys
word = open("in/word.txt").read().strip()
socket.create_connection(("head-0", 9000), 5).sendall(word.encode())
open("out/result.txt", "w").write(word + " " + sys.argv[1])
print("main says", word, sys.argv[1], flush=True)
sys.exit(int(sys.argv[2]))
"#;
    let template_json = serde_json::json!({
        "name": "app",
        "roles": { "head": head },
        "main": { "type": "pyf", "args": ["-c", main_code], "after": "head", "nodes": ["net-b"] },
    });
    std::fs::write(&template, template_json.to_string()).expect("template");
    let work = tempfile::tempdir().expect("tempdir");
    std::fs::write(work.path().join("word.txt"), "adios\n").expect("input");
    let run = |code: &str| {
        let output = Command::new(BINARY)
            .current_dir(work.path())
            .args(["service", "run", "--data-dir"])
            .arg(data_dir.path())
            .arg(&template)
            .args(["--file", "word.txt", "--", "mundo", code])
            .output()
            .expect("service run");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let id = stdout
            .split_whitespace()
            .nth(1)
            .expect("service ID")
            .to_owned();
        (output.status.code(), stdout, id)
    };
    let (code, stdout, id) = run("0");
    assert_eq!(code, Some(0), "{stdout}");
    assert!(stdout.contains("main says adios mundo"), "{stdout}");
    let result = std::fs::read_to_string(work.path().join(&id).join("result.txt"));
    assert_eq!(result.ok().as_deref(), Some("adios mundo"), "{stdout}");
    let show = fusion(data_dir.path(), &["service", "show", &id]);
    assert!(
        show.contains("main-0 is critical and ended (completed)"),
        "{show}"
    );
    let head = show
        .lines()
        .find(|line| line.contains("head-0"))
        .and_then(|line| line.split_whitespace().last())
        .expect("head-0")
        .to_owned();
    wait_for_state(data_dir.path(), &head, "completed");
    let head_log = fusion(data_dir.path(), &["job", "logs", &head]);
    assert!(head_log.contains("got adios from"), "{head_log}");

    let (code, stdout, id) = run("7");
    assert_eq!(code, Some(7), "{stdout}");
    assert!(
        !work.path().join(&id).exists(),
        "a failed main has no results"
    );

    // A member that fails while main runs: service run says so, as main's
    // output would not.
    let template_json = serde_json::json!({
        "name": "told",
        "roles": { "broken": role("import sys; sys.exit(3)", &[], "net-a") },
        "main": { "type": "py", "args": ["-c", "import time; time.sleep(9)"], "nodes": ["net-b"] },
    });
    std::fs::write(&template, template_json.to_string()).expect("template");
    let output = Command::new(BINARY)
        .current_dir(work.path())
        .args(["service", "run", "--data-dir"])
        .arg(data_dir.path())
        .arg(&template)
        .output()
        .expect("service run");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("broken-0 ended failed"), "{stderr}");

    // Ctrl+C while main runs stops the whole service.
    let template_json = serde_json::json!({
        "name": "stopped",
        "roles": { "idle": role("import time; time.sleep(600)", &[], "net-a") },
        "main": { "type": "py", "args": ["-c", "import time; print('up', flush=True); time.sleep(600)"],
                  "nodes": ["net-b"] },
    });
    std::fs::write(&template, template_json.to_string()).expect("template");
    let mut child = Command::new(BINARY)
        .current_dir(work.path())
        .args(["service", "run", "--data-dir"])
        .arg(data_dir.path())
        .arg(&template)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("service run");
    let mut lines = std::io::BufReader::new(child.stdout.take().expect("stdout"));
    let id = common::read_until(&mut lines, "queued")
        .split_whitespace()
        .nth(1)
        .expect("service ID")
        .to_owned();
    common::read_until(&mut lines, "up");
    let sent = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(sent.success());
    assert_eq!(child.wait().expect("wait").code(), Some(130));
    let show = fusion(data_dir.path(), &["service", "show", &id]);
    for name in ["main-0", "idle-0"] {
        let job = show
            .lines()
            .find(|line| line.contains(name))
            .and_then(|line| line.split_whitespace().last())
            .unwrap_or_else(|| panic!("no {name} in:\n{show}"))
            .to_owned();
        wait_for_state(data_dir.path(), &job, "cancelled");
    }

    // A member that sends and ends at once: its last bytes and its close
    // still reach the other member, which neither loses them nor waits
    // forever (the sandbox outlives the program while it delivers them).
    let mut head = role(
        "import socket\ns = socket.create_server(('0.0.0.0', 9000))\n\
         while True:\n    c, _ = s.accept()\n    if c.recv(1):\n        c.sendall(b'x' * (8 << 20))\n        break",
        &[],
        "net-a",
    );
    head["ready"] = serde_json::json!({ "port": 9000 });
    let template_json = serde_json::json!({
        "name": "tail",
        "roles": { "head": head },
        "main": { "type": "py", "after": "head", "nodes": ["net-b"], "args": ["-c",
            "import socket\nc = socket.create_connection(('head-0', 9000))\nc.sendall(b'g')\n\
             got = 0\nwhile (b := c.recv(1 << 16)):\n    got += len(b)\nprint('got', got, flush=True)"] },
    });
    std::fs::write(&template, template_json.to_string()).expect("template");
    let mut child = Command::new(BINARY)
        .current_dir(work.path())
        .args(["service", "run", "--data-dir"])
        .arg(data_dir.path())
        .arg(&template)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("service run");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while child.try_wait().expect("service run").is_none() {
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            panic!("main never saw the end of head's data");
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let mut stdout = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take().expect("stdout"), &mut stdout)
        .expect("stdout");
    assert!(stdout.contains(&format!("got {}", 8 << 20)), "{stdout}");

    // A member on a drained Worker moves to another one; when the owner of
    // that one pauses it, it moves again. No restart is used: it has none.
    let template_json = serde_json::json!({
        "name": "mover",
        "roles": { "m": role("import time; time.sleep(600)", &[], "net-a") },
    });
    std::fs::write(&template, template_json.to_string()).expect("template");
    let started = fusion(
        data_dir.path(),
        &["service", "start", template.to_str().expect("path")],
    );
    let id = started.split_whitespace().nth(1).expect("ID").to_owned();
    let on = |node: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(40);
        loop {
            let show = fusion(data_dir.path(), &["service", "show", &id]);
            if show
                .lines()
                .any(|line| line.contains("m-0") && line.contains(node) && line.contains("running"))
            {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "m-0 never ran on {node}:\n{show}"
            );
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    };
    on("net-a");
    fusion(data_dir.path(), &["nodes", "drain", "net-a"]);
    on("net-b");
    fusion(data_dir.path(), &["nodes", "undrain", "net-a"]);
    fusion(workers[1].0.path(), &["worker", "pause"]);
    on("net-a");
    fusion(workers[1].0.path(), &["worker", "resume"]);
    fusion(data_dir.path(), &["service", "stop", &id]);
}
