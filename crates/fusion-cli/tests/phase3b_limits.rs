//! Phase 3b: resource limits with real cgroups v2.
//!
//! Needs a Linux host with systemd and cgroups v2 delegation, so it is
//! ignored by default (it cannot run inside sandboxes such as Flatpak).
//! Run it from a normal terminal with:
//!
//! ```text
//! cargo test -p fusion-cli --test phase3b_limits -- --ignored --nocapture
//! ```

mod common;

use std::{path::Path, time::Duration};

use common::{fusion, start_master, start_worker, submit, wait_for_state};

const JOB_TYPES: &str = r#"{
  "limits": {
    "program": "/bin/sh",
    "fixed_args": ["-c", "d=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); echo \"cpu=$(cat $d/cpu.max 2>/dev/null || echo none)\"; echo \"memory=$(cat $d/memory.max)\"; echo \"pids=$(cat $d/pids.max 2>/dev/null || echo none)\"; echo \"cgroup=$d\""]
  },
  "memhog": { "program": "/bin/sh", "fixed_args": ["-c", "tail /dev/zero"] },
  "escape": { "program": "/bin/sh", "fixed_args": ["-c", "setsid sleep 300 > /dev/null 2>&1 & echo $!"] },
  "forkbomb": {
    "program": "/bin/sh",
    "fixed_args": ["-c", "i=0; while [ $i -lt 200 ]; do sleep 30 & i=$((i+1)); done; wait"]
  }
}"#;

fn logs(data_dir: &Path, job_id: &str) -> String {
    fusion(data_dir, &["job", "logs", job_id])
}

#[test]
#[ignore = "needs real cgroups v2 delegation (run from a normal terminal)"]
fn jobs_are_contained_by_cgroups() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(worker_dir.path().join("job-types.json"), JOB_TYPES).expect("job types");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    // No --no-systemd-scope: the Worker restarts itself in a delegated scope.
    let (_worker, _worker_lines, _, startup) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &[
            "--max-job-memory",
            "512M",
            "--max-job-cpus",
            "1",
            "--max-job-pids",
            "100",
        ],
    );
    // The Worker reports at startup whether cgroups are usable. Fail early
    // with that output instead of later with a less obvious assertion.
    println!("Worker startup output:\n{startup}");
    assert!(
        startup.contains("Resource limits: cgroups v2 at"),
        "the Worker could not enable cgroups v2 limits; see its WARNING lines on stderr above \
         and the cgroup delegation section of the README.\nWorker output:\n{startup}"
    );

    // 1. Limits are applied to the job's own cgroup.
    let job = submit(
        data_dir.path(),
        &["--memory", "128M", "--cpus", "0.25", "limits"],
    );
    let show = wait_for_state(data_dir.path(), &job, "completed");
    let output = logs(data_dir.path(), &job);
    println!("{show}\n{output}");
    assert!(
        show.contains("Applied limits: memory 128.0 MiB"),
        "limits were not enforced; check the Worker output for the cgroup warning:\n{show}"
    );
    assert!(output.contains("memory=134217728"), "{output}");
    assert!(
        output.contains(&format!("/jobs/{job}")),
        "job ran outside its cgroup:\n{output}"
    );
    if !output.contains("cpu=none") {
        assert!(output.contains("cpu=25000 100000"), "{output}");
    }

    // 2. A job that tries to take all memory is stopped by the kernel.
    let hog = submit(
        data_dir.path(),
        &["--memory", "64M", "--timeout", "60", "memhog"],
    );
    let show = wait_for_state(data_dir.path(), &hog, "oom_killed");
    assert!(show.contains("memory limit"), "{show}");

    // 3. Processes that escape the process group (setsid) are still killed.
    let escape = submit(data_dir.path(), &["escape"]);
    wait_for_state(data_dir.path(), &escape, "completed");
    let pid = logs(data_dir.path(), &escape).trim().to_owned();
    assert!(!pid.is_empty());
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists(),
        "setsid child {pid} survived the end of its job"
    );

    // 4. The process limit stops fork bombs.
    let bomb = submit(data_dir.path(), &["--timeout", "20", "forkbomb"]);
    let show = wait_for_state(data_dir.path(), &bomb, "running");
    std::thread::sleep(Duration::from_secs(2));
    fusion(data_dir.path(), &["job", "cancel", &bomb]);
    wait_for_state(data_dir.path(), &bomb, "cancelled");
    let output = fusion(data_dir.path(), &["job", "logs", &bomb]);
    println!("{show}\n{output}");
    assert!(
        output.to_lowercase().contains("fork"),
        "the shell should report failed forks once pids.max is reached:\n{output}"
    );

    // 5. Requests above the Worker budget are refused.
    let greedy = submit(data_dir.path(), &["--memory", "4G", "limits"]);
    let show = wait_for_state(data_dir.path(), &greedy, "rejected");
    assert!(show.contains("at most"), "{show}");
}
