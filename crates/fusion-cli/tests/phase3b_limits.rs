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

use common::{fusion, fusion_output, start_master, start_worker, submit, wait_for_state};

const JOB_TYPES: &str = r#"{
  "limits": {
    "program": "/bin/sh",
    "fixed_args": ["-c", "d=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); echo \"cpu=$(cat $d/cpu.max 2>/dev/null || echo none)\"; echo \"memory=$(cat $d/memory.max)\"; echo \"pids=$(cat $d/pids.max 2>/dev/null || echo none)\"; echo \"cgroup=$d\""]
  },
  "memhog": { "program": "/bin/sh", "fixed_args": ["-c", "tail /dev/zero"] },
  "escape": { "program": "/bin/sh", "fixed_args": ["-c", "setsid sleep 300 > /dev/null 2>&1 & echo $!"] },
  "forkbomb": {
    "program": "/bin/sh",
    "fixed_args": ["-c", "echo \"cgroup=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)\"; i=0; while [ $i -lt 200 ]; do sleep 30 & i=$((i+1)); done; wait"]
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
        output.contains("pids=100"),
        "pids.max not applied:\n{output}"
    );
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

    // 4. The process limit stops fork bombs. Verified with the kernel's own
    //    counters while the job is still running, not with shell messages.
    let bomb = submit(data_dir.path(), &["--timeout", "60", "forkbomb"]);
    wait_for_state(data_dir.path(), &bomb, "running");
    let cgroup = wait_for(Duration::from_secs(10), || {
        logs(data_dir.path(), &bomb)
            .lines()
            .find_map(|line| line.strip_prefix("cgroup="))
            .map(str::to_owned)
    })
    .expect("forkbomb never printed its cgroup");
    let cgroup = Path::new(&cgroup);
    let read = |file: &str| {
        std::fs::read_to_string(cgroup.join(file))
            .unwrap_or_else(|error| panic!("reading {file} of {}: {error}", cgroup.display()))
    };
    // pids.events "max N" counts forks the kernel refused because of pids.max.
    // The job limit and the Worker budget are both 100 here, so the refusal
    // may be recorded on the job cgroup or on its parent (jobs/).
    let parent_events = cgroup.parent().expect("jobs dir").join("pids.events");
    let refused = wait_for(Duration::from_secs(10), || {
        let refused = pids_events_max(&read("pids.events"))
            + pids_events_max(&std::fs::read_to_string(&parent_events).unwrap_or_default());
        (refused > 0).then_some(refused)
    })
    .unwrap_or_else(|| {
        panic!(
            "the kernel never refused a fork: pids.max={} pids.current={} pids.events={}",
            read("pids.max").trim(),
            read("pids.current").trim(),
            read("pids.events").trim()
        )
    });
    let max: u64 = read("pids.max").trim().parse().expect("numeric pids.max");
    let current: u64 = read("pids.current")
        .trim()
        .parse()
        .expect("numeric pids.current");
    println!("forkbomb: pids.max={max} pids.current={current} refused forks={refused}");
    assert_eq!(max, 100);
    assert!(
        current <= max,
        "pids.current {current} exceeds pids.max {max}"
    );

    fusion(data_dir.path(), &["job", "cancel", &bomb]);
    wait_for_state(data_dir.path(), &bomb, "cancelled");
    // The job's stderr (the shell reporting the failed forks) is kept too.
    let (_, stderr) = fusion_output(data_dir.path(), &["job", "logs", &bomb]);
    println!("forkbomb stderr:\n{stderr}");
    assert!(
        stderr.lines().any(|line| !line.starts_with("[fusion]")),
        "the shell's errors were not captured:\n{stderr}"
    );
    // Cancelling removed every process and the cgroup itself.
    assert!(
        wait_for(Duration::from_secs(5), || (!cgroup.exists()).then_some(())).is_some(),
        "job cgroup {} was not removed",
        cgroup.display()
    );

    // 5. Requests above the Worker budget are refused.
    let greedy = submit(data_dir.path(), &["--memory", "4G", "limits"]);
    let show = wait_for_state(data_dir.path(), &greedy, "rejected");
    assert!(show.contains("at most"), "{show}");
}

/// Polls `check` until it returns `Some` or `timeout` passes.
fn wait_for<T>(timeout: Duration, mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(value) = check() {
            return Some(value);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn pids_events_max(events: &str) -> u64 {
    events
        .lines()
        .find_map(|line| line.strip_prefix("max "))
        .and_then(|count| count.trim().parse().ok())
        .unwrap_or(0)
}
