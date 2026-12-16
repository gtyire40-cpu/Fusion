//! Lab test for Alfa 1b's first real program: `fusion ray run` starts a
//! Ray cluster as a service on two Workers and runs a plain Ray script on
//! it; then again while the Worker of its other node goes down, and nothing
//! of Ray is left running after. Runs only with FUSION_RAY=<a Python venv
//! with Ray>, as Ray is a big install.

mod common;

use std::io::BufRead;

use common::{BINARY, fusion, start_master, start_named_worker};

const SCRIPT: &str = r#"
import sys, time, ray
TASKS, PAUSE = int(sys.argv[1]), float(sys.argv[2])  # a task's sys.argv is Ray's
ray.init()
for _ in range(60):
    if len([n for n in ray.nodes() if n["Alive"]]) == 2: break
    time.sleep(1)
print("go", flush=True)
@ray.remote(num_cpus=1, scheduling_strategy="SPREAD")
def where(x):
    time.sleep(PAUSE)
    return x * x, ray.util.get_node_ip_address()
refs = [where.remote(i) for i in range(TASKS)]
pending, start = refs, time.time()
while pending:
    _, pending = ray.wait(pending, num_returns=len(pending), timeout=5)
    alive = sorted(n["NodeManagerAddress"] for n in ray.nodes() if n["Alive"])
    print("at %.0f s: %d left, alive %s, free %s" % (time.time() - start, len(pending), alive, ray.available_resources().get("CPU")), flush=True)
answers = ray.get(refs)
print("sum", sum(a for a, _ in answers))
print("nodes", len({ip for _, ip in answers}))
open("out/sum.txt", "w").write(str(sum(a for a, _ in answers)))
"#;

#[test]
fn a_ray_script_runs_on_a_cluster_of_workers() {
    let Some(ray) = std::env::var_os("FUSION_RAY") else {
        eprintln!("skipped: set FUSION_RAY to a Python venv with Ray");
        return;
    };
    let ray = std::path::PathBuf::from(ray);
    let data_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let types = serde_json::json!({ "ray": {
        "program": ray.join("bin/python"), "allow_args": true, "sandbox": true,
        "files": true, "read_only": [ray]
    }});
    let mut workers = Vec::new();
    for name in ["ray-a", "ray-b"] {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("job-types.json"), types.to_string()).expect("types");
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
    let work = tempfile::tempdir().expect("tempdir");
    std::fs::write(work.path().join("squares.py"), SCRIPT).expect("script");
    let output = std::process::Command::new(BINARY)
        .current_dir(work.path())
        .args(["ray", "run", "--data-dir"])
        .arg(data_dir.path())
        .args(["squares.py", "--workers", "1", "--", "64", "1"])
        .output()
        .expect("ray run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let id = stdout.split_whitespace().nth(1).expect("service ID");
    let show = fusion(data_dir.path(), &["service", "show", id]);
    let logs: Vec<String> = show
        .lines()
        .filter_map(|line| line.split_whitespace().nth(4))
        .filter(|job| job.len() == 36)
        .map(|job| fusion(data_dir.path(), &["job", "show", job]))
        .collect();
    assert!(
        output.status.success(),
        "{stdout}\n{stderr}\n{show}\n{}",
        logs.join("\n")
    );
    assert!(stdout.contains("sum 85344"), "{stdout}");
    assert!(stdout.contains("nodes 2"), "{stdout}");
    let saved = std::fs::read_to_string(work.path().join(id).join("sum.txt"));
    assert_eq!(saved.ok().as_deref(), Some("85344"), "{stdout}");

    // The Worker of the other node goes down mid-script: Ray runs its
    // tasks again on the head, and the script ends well.
    let mut run = std::process::Command::new(BINARY)
        .current_dir(work.path())
        .args(["ray", "run", "--data-dir"])
        .arg(data_dir.path())
        .args(["squares.py", "--workers", "1", "--", "48", "3"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("ray run");
    let mut out = std::io::BufReader::new(run.stdout.take().expect("stdout"));
    let mut seen = String::new();
    while !seen.lines().any(|line| line == "go") {
        assert!(out.read_line(&mut seen).expect("read") > 0, "{seen}");
    }
    std::thread::sleep(std::time::Duration::from_secs(2));
    let id = seen
        .split_whitespace()
        .nth(1)
        .expect("service ID")
        .to_owned();
    let show = fusion(data_dir.path(), &["service", "show", &id]);
    let node = show
        .lines()
        .find(|line| line.trim_start().starts_with("worker-0"))
        .and_then(|line| line.split_whitespace().nth(2))
        .expect("worker-0's Worker")
        .to_owned();
    let (_, worker) = workers
        .iter_mut()
        .zip(["ray-a", "ray-b"])
        .find(|(_, name)| *name == node)
        .map(|((dir, worker), _)| (dir, worker))
        .unwrap_or_else(|| panic!("no Worker {node}: {show}"));
    worker.0.0.kill().expect("kill the Worker");
    std::io::Read::read_to_string(&mut out, &mut seen).expect("read");
    let status = run.wait().expect("ray run");
    assert!(status.success(), "{seen}");
    assert!(seen.contains("sum 35720"), "{seen}");

    // Nothing of Ray is left running.
    let left = || {
        let ps = std::process::Command::new("ps")
            .args(["-eo", "args"])
            .output()
            .expect("ps");
        String::from_utf8_lossy(&ps.stdout)
            .lines()
            .filter(|line| line.starts_with(ray.to_str().expect("path")))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !left().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    assert_eq!(left(), Vec::<String>::new());
}
