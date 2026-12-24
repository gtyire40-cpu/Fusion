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

use common::{
    fusion, fusion_output, read_until, start_master, start_worker, submit, wait_for_state,
};

// forkbomb: the forks run in a background subshell while the main shell
// waits on a long `sleep`. dash (/bin/sh on Debian, Ubuntu and Pop!_OS)
// exits as soon as a fork fails, and bash only gives up after retrying; in
// both cases the job must stay alive, holding its processes, so the test can
// read the kernel counters and then cancel it.
const JOB_TYPES: &str = r#"{
  "limits": {
    "program": "/bin/sh",
    "fixed_args": ["-c", "d=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); echo \"cpu=$(cat $d/cpu.max 2>/dev/null || echo none)\"; echo \"memory=$(cat $d/memory.max)\"; echo \"pids=$(cat $d/pids.max 2>/dev/null || echo none)\"; echo \"cgroup=$d\""]
  },
  "memhog": { "program": "/bin/sh", "fixed_args": ["-c", "tail /dev/zero"] },
  "escape": { "program": "/bin/sh", "fixed_args": ["-c", "setsid sleep 300 > /dev/null 2>&1 & echo $!"] },
  "forkbomb": {
    "program": "/bin/sh",
    "fixed_args": ["-c", "echo \"cgroup=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)\"; sleep 300 & keeper=$!; (i=0; while [ $i -lt 200 ]; do sleep 30 & i=$((i+1)); done; wait) & wait $keeper"]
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
        &[
            "--memory", "128M", "--cpus", "0.25", "--pids", "50", "limits",
        ],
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
        output.contains("pids=50"),
        "the job's --pids was not applied to pids.max:\n{output}"
    );
    assert!(
        show.contains("processes 50"),
        "requested/applied process limit missing from job show:\n{show}"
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
    //    The job asks for 50 processes, below the Worker budget of 100, so the
    //    refusals must be recorded on the job's own cgroup.
    let bomb = submit(
        data_dir.path(),
        &["--timeout", "60", "--pids", "50", "forkbomb"],
    );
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
    // pids.events "max N" counts forks the kernel refused because this
    // cgroup reached its pids.max.
    let refused = wait_for(Duration::from_secs(10), || {
        let refused = pids_events_max(&read("pids.events"));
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
    assert_eq!(max, 50);
    assert!(
        current <= max,
        "pids.current {current} exceeds pids.max {max}"
    );

    // Reaching "cancelled" (not "failed") proves the job was still alive
    // while the counters above were read.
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

    // 5. Requests above the Worker budget are refused, never reduced.
    let greedy = submit(data_dir.path(), &["--memory", "4G", "limits"]);
    let show = wait_for_state(data_dir.path(), &greedy, "rejected");
    assert!(show.contains("at most"), "{show}");
    let greedy = submit(data_dir.path(), &["--pids", "1000", "limits"]);
    let show = wait_for_state(data_dir.path(), &greedy, "rejected");
    assert!(show.contains("at most 100"), "{show}");
}

/// Phase 5c: paused by its owner, the Worker freezes its jobs (they make no
/// progress and their timeout waits) and goes on when resumed; its scope
/// has a low CPU weight against the owner's programs.
#[test]
#[ignore = "needs real cgroups v2 delegation (run from a normal terminal)"]
fn a_paused_worker_freezes_its_jobs() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    // About 3 s of work, one line every 0.1 s.
    std::fs::write(
        worker_dir.path().join("job-types.json"),
        r#"{ "ticker": { "program": "/bin/sh", "fixed_args": ["-c",
            "echo \"cgroup=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)\"; i=0; while [ $i -lt 30 ]; do echo tick; i=$((i+1)); sleep 0.1; done"] } }"#,
    )
    .expect("job types");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (_worker, _worker_lines, _, startup) =
        start_worker(data_dir.path(), worker_dir.path(), ports, &fingerprint, &[]);
    assert!(
        startup.contains("Resource limits: cgroups v2 at"),
        "{startup}"
    );

    let job = submit(data_dir.path(), &["--timeout", "5", "ticker"]);
    let cgroup = wait_for(Duration::from_secs(20), || {
        logs(data_dir.path(), &job)
            .lines()
            .find_map(|line| line.strip_prefix("cgroup="))
            .map(|path| std::path::PathBuf::from(path.trim()))
    })
    .expect("the job reports its cgroup");
    // The scope the Worker restarted in: its CPU weight.
    let scope = cgroup
        .ancestors()
        .find(|dir| dir.extension().is_some_and(|ext| ext == "scope"))
        .expect("the Worker runs in its own scope");
    let weight = std::fs::read_to_string(scope.join("cpu.weight")).unwrap_or_default();
    println!("scope {} cpu.weight={}", scope.display(), weight.trim());
    assert_eq!(weight.trim(), "20");

    fusion(worker_dir.path(), &["worker", "pause"]);
    wait_for(Duration::from_secs(5), || {
        std::fs::read_to_string(cgroup.join("cgroup.events"))
            .ok()
            .filter(|events| events.contains("frozen 1"))
    })
    .expect("the job cgroup was not frozen");
    let ticks = |data_dir: &Path| logs(data_dir, &job).matches("tick").count();
    let before = ticks(data_dir.path());
    // Longer than its 5 s timeout: frozen, it neither runs nor times out.
    std::thread::sleep(Duration::from_secs(6));
    let show = fusion(data_dir.path(), &["job", "show", &job]);
    assert!(show.contains("State: running"), "{show}");
    assert_eq!(ticks(data_dir.path()), before, "the job ran while paused");
    println!("frozen at {before} of 30 ticks for 6 s");

    fusion(worker_dir.path(), &["worker", "resume"]);
    let show = wait_for_state(data_dir.path(), &job, "completed");
    println!("{show}");
    assert_eq!(ticks(data_dir.path()), 30);
}

/// Phase 5d (P2): a high-priority job that does not fit freezes a running
/// low-priority one, which goes on (its timeout waiting) once it ends.
#[test]
#[ignore = "needs real cgroups v2 delegation (run from a normal terminal)"]
fn an_urgent_job_freezes_a_lower_priority_one() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    // About 3 s of work, one line every 0.1 s.
    std::fs::write(
        worker_dir.path().join("job-types.json"),
        r#"{ "ticker": { "program": "/bin/sh", "fixed_args": ["-c",
            "echo \"cgroup=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)\"; i=0; while [ $i -lt 30 ]; do echo tick; i=$((i+1)); sleep 0.1; done"] } }"#,
    )
    .expect("job types");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (_worker, _worker_lines, _, startup) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &["--max-job-cpus", "2", "--max-job-memory", "1G"],
    );
    assert!(
        startup.contains("Resource limits: cgroups v2 at"),
        "{startup}"
    );

    // No --cpus: it takes the whole CPU budget.
    let low = submit(
        data_dir.path(),
        &[
            "--priority",
            "low",
            "--memory",
            "256M",
            "--timeout",
            "5",
            "ticker",
        ],
    );
    let cgroup = wait_for(Duration::from_secs(20), || {
        logs(data_dir.path(), &low)
            .lines()
            .find_map(|line| line.strip_prefix("cgroup="))
            .map(|path| std::path::PathBuf::from(path.trim()))
    })
    .expect("the job reports its cgroup");
    let output = fusion(
        data_dir.path(),
        &[
            "job",
            "submit",
            "--priority",
            "high",
            "--cpus",
            "1",
            "--memory",
            "256M",
            "ticker",
        ],
    );
    let high = output.split_whitespace().nth(1).expect("job ID").to_owned();
    wait_for(Duration::from_secs(5), || {
        std::fs::read_to_string(cgroup.join("cgroup.events"))
            .ok()
            .filter(|events| events.contains("frozen 1"))
    })
    .expect("the low job was not frozen");
    let show = fusion(data_dir.path(), &["job", "show", &low]);
    assert!(show.contains("frozen for a higher-priority job"), "{show}");
    let show = wait_for_state(data_dir.path(), &high, "completed");
    assert!(
        show.contains("after freezing 1 lower-priority job(s)"),
        "{show}"
    );
    // Thawed: it ends well although it took longer than its 5 s timeout.
    let show = wait_for_state(data_dir.path(), &low, "completed");
    println!("{show}");
    // E2: what it really used, from its cgroup.
    assert!(show.contains("Used: CPU "), "{show}");
    assert!(show.contains("memory peak "), "{show}");
    let stats = fusion(data_dir.path(), &["job", "stats"]);
    println!("{stats}");
    assert!(stats.contains("2 completed"), "{stats}");
    assert!(stats.contains("CPUs reserved"), "{stats}");
    let (logs, system) = common::fusion_output(data_dir.path(), &["job", "logs", &low]);
    assert_eq!(logs.matches("tick").count(), 30, "{logs}");
    assert!(
        system.contains("frozen to make room") && system.contains("thawed"),
        "{system}"
    );
}

/// Phase 5: `fusion worker budget` changes the jobs cgroup of a running
/// Worker, but never below the memory its jobs already use.
#[test]
#[ignore = "needs real cgroups v2 delegation (run from a normal terminal)"]
fn the_budget_changes_without_a_restart() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    // Holds about 100 MB until cancelled (bash as /bin/sh becomes its last
    // command, and would let them go).
    std::fs::write(
        worker_dir.path().join("job-types.json"),
        r#"{ "hold": { "program": "/bin/sh", "fixed_args": ["-c",
            "echo \"cgroup=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)\"; x=$(head -c 100000000 /dev/zero | tr '\\0' a); echo held; sleep 60; true"] } }"#,
    )
    .expect("job types");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (_worker, mut worker_lines, _, startup) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &["--max-job-memory", "512M", "--max-job-cpus", "2"],
    );
    assert!(
        startup.contains("Resource limits: cgroups v2 at"),
        "{startup}"
    );
    let job = submit(data_dir.path(), &["hold"]);
    let cgroup = wait_for(Duration::from_secs(20), || {
        let logs = logs(data_dir.path(), &job);
        logs.contains("held")
            .then(|| {
                logs.lines()
                    .find_map(|line| line.strip_prefix("cgroup="))
                    .map(|path| std::path::PathBuf::from(path.trim()))
            })
            .flatten()
    })
    .expect("the job holds its memory");
    let jobs_dir = cgroup.parent().expect("jobs cgroup").to_path_buf();
    let read = |file: &str| {
        std::fs::read_to_string(jobs_dir.join(file))
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    assert_eq!(read("memory.max"), (512u64 << 20).to_string());

    // Below what the job uses: refused, nothing killed.
    fusion(worker_dir.path(), &["worker", "budget", "--memory", "50M"]);
    let line = read_until(&mut worker_lines, "Budget not changed");
    println!("{line}");
    assert!(line.contains("the running jobs use"), "{line}");
    assert_eq!(read("memory.max"), (512u64 << 20).to_string());
    // Above it: applied to the cgroup at once.
    fusion(
        worker_dir.path(),
        &["worker", "budget", "--memory", "400M", "--cpus", "1"],
    );
    let line = read_until(&mut worker_lines, "Budget for jobs now");
    println!("{line}");
    assert_eq!(read("memory.max"), (400u64 << 20).to_string());
    assert_eq!(read("cpu.max"), "100000 100000");
    let show = fusion(data_dir.path(), &["job", "show", &job]);
    assert!(show.contains("State: running"), "{show}");
    fusion(data_dir.path(), &["job", "cancel", &job]);
    wait_for_state(data_dir.path(), &job, "cancelled");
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
