//! Sets up resource limits (cgroups v2) when the Worker starts.

use std::{
    ffi::OsStr,
    fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result};
use fusion_resources::{
    Budget, CgroupManager, DEFAULT_CGROUP_ROOT, format_bytes, format_cpus, parse_cpus, parse_size,
};

use crate::executor::ExecutionPolicy;

/// Set inside the systemd scope so the Worker never re-executes twice.
const IN_SCOPE_ENV: &str = "FUSION_WORKER_IN_SCOPE";
/// Remembers the previous run's job cgroups to clean them up.
const CGROUP_STATE_FILE: &str = "worker-cgroup";

#[derive(Clone, Debug, Default, clap::Args)]
pub struct LimitOptions {
    /// Total memory all jobs may use together (e.g. 4G). Default: half the RAM.
    #[arg(long, value_name = "SIZE")]
    pub max_job_memory: Option<String>,
    /// Total CPUs all jobs may use together (e.g. 2.5). Default: all but one.
    #[arg(long, value_name = "CPUS")]
    pub max_job_cpus: Option<String>,
    /// Maximum number of processes across all jobs.
    #[arg(long, value_name = "N")]
    pub max_job_pids: Option<u64>,
    /// Run jobs without limits if cgroups v2 cannot be used (not recommended).
    #[arg(long)]
    pub allow_unlimited: bool,
    /// Do not restart the Worker inside its own systemd scope automatically.
    #[arg(long)]
    pub no_systemd_scope: bool,
    /// CPU weight of the Worker's systemd scope against the rest of the
    /// machine (1-10000; desktop programs have 100): with the CPU busy, the
    /// owner's programs get 100 parts for every one of these of the Worker.
    #[arg(long, value_name = "WEIGHT", default_value_t = 20,
          value_parser = clap::value_parser!(u16).range(1..=10000))]
    pub cpu_weight: u16,
}

/// Prepares cgroups for jobs. If the current cgroup cannot be used and the
/// Worker is not yet in its own scope, it re-executes itself through
/// `systemd-run --user --scope -p Delegate=yes`; this call then never returns.
pub fn prepare(options: &LimitOptions, data_dir: &Path) -> Result<ExecutionPolicy> {
    let budget = budget(options)?;
    let attempt = fs::read_to_string("/proc/self/cgroup")
        .context("reading /proc/self/cgroup")
        .and_then(|self_cgroup| {
            CgroupManager::prepare(
                Path::new(DEFAULT_CGROUP_ROOT),
                &self_cgroup,
                std::process::id(),
            )
        });
    let manager = match attempt {
        Ok(manager) => manager,
        Err(error) => {
            if !options.no_systemd_scope && std::env::var_os(IN_SCOPE_ENV).is_none() {
                reexec_in_systemd_scope(options.cpu_weight);
            }
            let reason = format!("{error:#}");
            if options.allow_unlimited {
                say_err!("WARNING: resource limits are disabled: {reason}");
                say_err!("WARNING: jobs will run without CPU, memory or process limits.");
            } else {
                say_err!("WARNING: resource limits are unavailable: {reason}");
                say_err!(
                    "WARNING: this Worker will refuse jobs. Fix the cgroup delegation \
                     (see README) or pass --allow-unlimited."
                );
            }
            return Ok(ExecutionPolicy {
                cgroups: None,
                cgroups_unavailable_reason: Some(reason),
                budget,
                allow_unlimited: options.allow_unlimited,
            });
        }
    };
    manager
        .apply_budget(&budget)
        .context("applying the Worker budget to the jobs cgroup")?;
    cleanup_previous_run(data_dir, manager.jobs_dir());
    let controllers = manager.controllers();
    say!(
        "Resource limits: cgroups v2 at {} (controllers: {}; budget: memory {}, CPU {}, processes {}).",
        manager.jobs_dir().display(),
        controllers.describe(),
        format_bytes(budget.memory_max_bytes),
        if controllers.cpu {
            format_cpus(budget.cpu_millicores)
        } else {
            "not limited".to_owned()
        },
        budget.pids_max,
    );
    if !controllers.cpu {
        say_err!(
            "WARNING: the cpu controller is not delegated to this user; CPU use is not limited \
             and jobs that request --cpus will be refused. See the README for the systemd \
             Delegate= setting."
        );
    }
    Ok(ExecutionPolicy {
        cgroups: Some(manager),
        cgroups_unavailable_reason: None,
        budget,
        allow_unlimited: options.allow_unlimited,
    })
}

fn budget(options: &LimitOptions) -> Result<Budget> {
    let mut budget = Budget::detect_default()?;
    if let Some(memory) = &options.max_job_memory {
        budget.memory_max_bytes = parse_size(memory).context("--max-job-memory")?;
    }
    if let Some(cpus) = &options.max_job_cpus {
        budget.cpu_millicores = parse_cpus(cpus).context("--max-job-cpus")?;
    }
    if let Some(pids) = options.max_job_pids {
        anyhow::ensure!(pids > 0, "--max-job-pids must be greater than zero");
        budget.pids_max = pids;
    }
    Ok(budget)
}

/// Replaces this process with the same command inside a new delegated
/// systemd user scope, with a low CPU weight so the owner's programs come
/// first (Phase 5c). Returns only if that is not possible.
fn reexec_in_systemd_scope(cpu_weight: u16) {
    let Some(systemd_run) = find_in_path("systemd-run") else {
        return;
    };
    let base = [
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        "-p",
        "Delegate=yes",
    ];
    let weight = format!("CPUWeight={cpu_weight}");
    // Probe first: if the user manager is unreachable, exec would replace the
    // Worker with a failing systemd-run. A systemd that refuses the weight
    // still gives the scope, without it.
    let probe = |extra: &[&str]| {
        Command::new(&systemd_run)
            .args(base)
            .args(extra)
            .args(["--", "/bin/true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    let mut scope_args: Vec<&str> = base.to_vec();
    if probe(&["-p", &weight]) {
        scope_args.extend(["-p", &weight]);
    } else if probe(&[]) {
        say_err!("WARNING: systemd refused {weight}; the Worker gets the usual CPU share.");
    } else {
        return;
    }
    scope_args.push("--");
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };
    say!("Restarting the Worker in its own systemd scope to enable resource limits.");
    let error = Command::new(&systemd_run)
        .args(scope_args)
        .arg(current_exe)
        .args(std::env::args_os().skip(1))
        .env(IN_SCOPE_ENV, "1")
        .exec();
    say_err!("Could not restart the Worker inside a systemd scope: {error}");
}

fn find_in_path(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")
        .as_deref()
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .chain(["/usr/bin".into(), "/bin".into()])
        .map(|directory| directory.join(program))
        .find(|candidate| candidate.is_file())
}

/// Kills jobs left by a previous Worker run (e.g. after SIGKILL or a crash)
/// and records the current jobs cgroup for the next run.
fn cleanup_previous_run(data_dir: &Path, current_jobs_dir: &Path) {
    let state = data_dir.join(CGROUP_STATE_FILE);
    if let Ok(previous) = fs::read_to_string(&state) {
        let previous = PathBuf::from(previous.trim());
        if is_safe_cgroup_path(&previous) {
            let cleaned = CgroupManager::cleanup_stale_jobs_dir(&previous, Some(current_jobs_dir));
            if cleaned > 0 {
                say!("Stopped {cleaned} job(s) left behind by a previous Worker run.");
            }
        }
    }
    let _ = fs::create_dir_all(data_dir);
    if let Err(error) = fs::write(&state, current_jobs_dir.as_os_str().as_encoded_bytes()) {
        say_err!("Could not record the jobs cgroup: {error}");
    }
}

/// Only paths inside the cgroup filesystem, without `..`, are ever cleaned.
fn is_safe_cgroup_path(path: &Path) -> bool {
    path.starts_with(DEFAULT_CGROUP_ROOT)
        && path.components().all(|component| {
            !matches!(
                component,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
        && path.file_name() == Some(OsStr::new("jobs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_jobs_dirs_inside_the_cgroup_fs_are_cleaned() {
        assert!(is_safe_cgroup_path(Path::new(
            "/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/run-u5.scope/jobs"
        )));
        assert!(!is_safe_cgroup_path(Path::new("/home/user/jobs")));
        assert!(!is_safe_cgroup_path(Path::new(
            "/sys/fs/cgroup/../../home/jobs"
        )));
        assert!(!is_safe_cgroup_path(Path::new("/sys/fs/cgroup/user.slice")));
    }
}
