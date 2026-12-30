//! Sets up resource limits (cgroups v2) when the Worker starts.

use std::{
    ffi::OsStr,
    fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result};
use fusion_i18n::t;
use fusion_resources::{
    Budget, CgroupManager, DEFAULT_CGROUP_ROOT, format_bytes, format_cpus, parse_cpus, parse_size,
};

use crate::{
    executor::ExecutionPolicy,
    isolation::{self, Enforceable, Finding},
};

/// Set inside the systemd scope so the Worker never re-executes twice.
const IN_SCOPE_ENV: &str = "FUSION_WORKER_IN_SCOPE";
/// Remembers the previous run's job cgroups to clean them up.
const CGROUP_STATE_FILE: &str = "worker-cgroup";
/// The budget its owner set with `fusion worker budget`, over the options
/// the Worker started with: `cpus=2.5`, `memory=4G`, `pids=100` lines.
pub const BUDGET_FILE: &str = "budget";

#[derive(Clone, Debug, Default, clap::Args)]
pub struct LimitOptions {
    /// Total memory all jobs may use together (e.g. 4G). Default: half the RAM.
    #[arg(long, value_name = "SIZE")]
    pub max_job_memory: Option<String>,
    /// Total CPUs all jobs may use together (e.g. 2.5). Default: all but one.
    #[arg(long, value_name = "CPUS")]
    pub max_job_cpus: Option<String>,
    /// Maximum number of processes across all jobs. Default: 1024.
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
    /// Run jobs and compilation units only on these CPUs (e.g. 2-3 or
    /// 0,2,4), leaving the others to the owner. The budget then defaults to
    /// these CPUs. Default: any CPU.
    #[arg(long, value_name = "LIST")]
    pub cpu_affinity: Option<String>,
    /// Let jobs run while the owner's programs use the CPU. By default the
    /// Worker freezes its jobs while programs outside Fusion use the CPU
    /// and lets them go on a second after (beside a job, those programs
    /// ran up to twice as slow); time frozen does not count. Already the
    /// default when the Master runs on this machine: its owner sent the jobs.
    #[arg(long)]
    pub share_cpu: bool,
    /// Part 5e.7: the Master runs on this machine (from its address, not
    /// an option). Every job then comes from this machine's owner (jobs
    /// are only submitted on the Master), so the budget defaults to every
    /// CPU, as the owner's program alone would use: keeping one back made
    /// a render 6 % slower than Blender alone. Units of other nodes'
    /// builds stay within the unit slots.
    #[arg(skip)]
    pub master_here: bool,
}

/// Whether `ip` is one of this machine's addresses (binding to it works).
pub fn is_this_machine(ip: std::net::IpAddr) -> bool {
    ip.is_loopback() || std::net::UdpSocket::bind((ip, 0)).is_ok()
}

/// The CPUs of a list such as `0-3,6`, in order and without repeats.
fn parse_cpu_list(list: &str) -> Result<Vec<usize>> {
    let mut cpus = Vec::new();
    for part in list.split(',').map(str::trim) {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let number = |text: &str| -> Result<usize> {
            text.trim()
                .parse()
                .with_context(|| format!("--cpu-affinity {list:?}: {text:?} is not a CPU number"))
        };
        let (first, last) = (number(first)?, number(last)?);
        anyhow::ensure!(
            first <= last && last < nix::sched::CpuSet::count(),
            "{}",
            fusion_i18n::t!(
                "--cpu-affinity {list:?}: {part:?} is not a valid range",
                "--cpu-affinity {list:?}: {part:?} no es un rango válido"
            )
        );
        cpus.extend(first..=last);
    }
    cpus.sort_unstable();
    cpus.dedup();
    Ok(cpus)
}

/// Pins this process to `--cpu-affinity`: every thread it has now (the
/// call changes one thread only, and the runtime's are already running);
/// new threads, jobs and units inherit it, also across the re-execution
/// in its systemd scope.
fn pin(options: &LimitOptions) -> Result<()> {
    let Some(list) = &options.cpu_affinity else {
        return Ok(());
    };
    let mut set = nix::sched::CpuSet::new();
    for cpu in parse_cpu_list(list)? {
        set.set(cpu)?;
    }
    for task in fs::read_dir("/proc/self/task").with_context(|| {
        fusion_i18n::t!(
            "listing this process's threads",
            "listando los hilos de este proceso"
        )
    })? {
        let Some(thread) = task?.file_name().to_str().and_then(|tid| tid.parse().ok()) else {
            continue;
        };
        match nix::sched::sched_setaffinity(nix::unistd::Pid::from_raw(thread), &set) {
            // A thread that ended meanwhile.
            Err(nix::errno::Errno::ESRCH) => {}
            other => other.with_context(|| {
                format!("--cpu-affinity {list:?}: this machine cannot use those CPUs")
            })?,
        }
    }
    Ok(())
}

/// Prepares cgroups for jobs. If the current cgroup cannot be used and the
/// Worker is not yet in its own scope, it re-executes itself through
/// `systemd-run --user --scope -p Delegate=yes`; this call then never returns.
pub fn prepare(options: &LimitOptions, data_dir: &Path) -> Result<ExecutionPolicy> {
    pin(options)?;
    let budget = set_budget(budget(options)?, &read_budget_file(data_dir))?;
    if data_dir.join(BUDGET_FILE).exists() {
        say!(
            "{}",
            t!(
                "Budget set with `fusion worker budget` (`fusion worker budget --reset` goes back to the options).",
                "Presupuesto fijado con `fusion worker budget` (`fusion worker budget --reset` vuelve a las opciones)."
            )
        );
    }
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
                say_err!(
                    "{}",
                    t!(
                        "WARNING: resource limits are disabled: {reason}",
                        "AVISO: los límites de recursos están desactivados: {reason}"
                    )
                );
                say_err!(
                    "{}",
                    t!(
                        "WARNING: jobs will run without CPU, memory or process limits.",
                        "AVISO: los trabajos correrán sin límites de CPU, memoria ni procesos."
                    )
                );
            } else {
                say_err!(
                    "{}",
                    t!(
                        "WARNING: resource limits are unavailable: {reason}",
                        "AVISO: los límites de recursos no están disponibles: {reason}"
                    )
                );
                say_err!(
                    "{}",
                    t!(
                        "WARNING: this Worker will refuse jobs. Fix the cgroup delegation (see README) or pass --allow-unlimited.",
                        "AVISO: este Worker rechazará los trabajos. Arregla la delegación de cgroups (ver README) o usa --allow-unlimited."
                    )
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
    manager.apply_budget(&budget).with_context(|| {
        fusion_i18n::t!(
            "applying the Worker budget to the jobs cgroup",
            "aplicando el presupuesto del Worker al cgroup de los trabajos"
        )
    })?;
    cleanup_previous_run(data_dir, manager.jobs_dir());
    let controllers = manager.controllers();
    let dir = manager.jobs_dir().display();
    let described = controllers.describe();
    let memory = format_bytes(budget.memory_max_bytes);
    let cpus = if controllers.cpu {
        format_cpus(budget.cpu_millicores)
    } else {
        t!("not limited", "sin límite")
    };
    let pids = budget.pids_max;
    say!(
        "{}",
        t!(
            "Resource limits: cgroups v2 at {dir} (controllers: {described}; budget: memory {memory}, CPU {cpus}, processes {pids}).",
            "Límites de recursos: cgroups v2 en {dir} (controladores: {described}; presupuesto: memoria {memory}, CPU {cpus}, procesos {pids})."
        )
    );
    if !controllers.cpu {
        say_err!(
            "{}",
            t!(
                "WARNING: the cpu controller is not delegated to this user; CPU use is not limited and jobs that request --cpus will be refused. See the README for the systemd Delegate= setting.",
                "AVISO: el controlador cpu no está delegado a este usuario; el uso de CPU no se limita y se rechazarán los trabajos que pidan --cpus. Mira en el README el ajuste Delegate= de systemd."
            )
        );
    }
    Ok(ExecutionPolicy {
        cgroups: Some(manager),
        cgroups_unavailable_reason: None,
        budget,
        allow_unlimited: options.allow_unlimited,
    })
}

/// The owner's budget file, empty if there is none.
pub fn read_budget_file(data_dir: &Path) -> String {
    fs::read_to_string(data_dir.join(BUDGET_FILE)).unwrap_or_default()
}

/// `base` with what the budget file says over it.
pub fn set_budget(mut base: Budget, file: &str) -> Result<Budget> {
    for line in file.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (key, value) = line
            .split_once('=')
            .with_context(|| format!("budget file: {line:?} is not key=value"))?;
        match key.trim() {
            "cpus" => base.cpu_millicores = parse_cpus(value.trim()).context("budget cpus")?,
            "memory" => {
                base.memory_max_bytes = parse_size(value.trim()).context("budget memory")?
            }
            "pids" => {
                base.pids_max = value.trim().parse().context("budget pids")?;
                anyhow::ensure!(
                    base.pids_max > 0,
                    "{}",
                    fusion_i18n::t!(
                        "budget pids must be greater than zero",
                        "los procesos del presupuesto tienen que ser más de cero"
                    )
                );
            }
            other => anyhow::bail!(
                "{}",
                fusion_i18n::t!(
                    "budget file: unknown key {other:?}",
                    "archivo de presupuesto: clave desconocida {other:?}"
                )
            ),
        }
    }
    Ok(base)
}

/// The budget from the options alone (or the defaults).
pub fn budget(options: &LimitOptions) -> Result<Budget> {
    let mut budget = Budget::detect_default()?;
    if let Some(memory) = &options.max_job_memory {
        budget.memory_max_bytes = parse_size(memory).context("--max-job-memory")?;
    }
    if let Some(cpus) = &options.max_job_cpus {
        budget.cpu_millicores = parse_cpus(cpus).context("--max-job-cpus")?;
    } else if let Some(list) = &options.cpu_affinity {
        // The owner keeps the other CPUs: these are all for Fusion. Only
        // those this machine has online count (2-7 on 4 CPUs is 2 of them).
        let mut cpus = parse_cpu_list(list)?;
        if let Some(online) = fs::read_to_string("/sys/devices/system/cpu/online")
            .ok()
            .and_then(|text| parse_cpu_list(text.trim()).ok())
        {
            cpus.retain(|cpu| online.contains(cpu));
        }
        anyhow::ensure!(
            !cpus.is_empty(),
            "{}",
            fusion_i18n::t!(
                "--cpu-affinity {list:?}: none of those CPUs is online on this machine",
                "--cpu-affinity {list:?}: ninguna de esas CPU está activa en este equipo"
            )
        );
        let count = u32::try_from(cpus.len()).unwrap_or(u32::MAX);
        budget.cpu_millicores = count.saturating_mul(1000);
    } else if options.master_here {
        budget.cpu_millicores = fusion_resources::machine_size()?.1.saturating_mul(1000);
    }
    if let Some(pids) = options.max_job_pids {
        anyhow::ensure!(
            pids > 0,
            "{}",
            fusion_i18n::t!(
                "--max-job-pids must be greater than zero",
                "--max-job-pids tiene que ser mayor que cero"
            )
        );
        budget.pids_max = pids;
    }
    Ok(budget)
}

/// How systemd-run gives a scope whose cgroup can be divided.
const SCOPE: [&str; 6] = [
    "--user",
    "--scope",
    "--quiet",
    "--collect",
    "-p",
    "Delegate=yes",
];

type Look = Result<(Enforceable, Vec<Finding>), String>;

/// Tries the limits as a Worker started here now would, in a scope of its
/// own (`fusion doctor`), with `binary` (this Fusion). `broken`: with no
/// limit set, to see that the test notices. An error is why it could not.
pub fn look(binary: &Path, broken: bool) -> Look {
    let systemd_run = find_in_path("systemd-run").ok_or("systemd-run is not installed")?;
    let output = Command::new(systemd_run)
        .args(SCOPE)
        .arg("--")
        .arg(binary)
        .args([isolation::LIMITS_ARG, "look"])
        .args(broken.then_some("broken"))
        .stdin(Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        // systemd-run can fail without a word.
        Err(match String::from_utf8_lossy(&output.stderr).trim() {
            "" => format!("systemd-run: {}", output.status),
            said => said.to_owned(),
        })
    })
}

/// The other side of [`look`], inside the scope: prints its answer.
pub(crate) fn answer_look(broken: bool) -> i32 {
    let answer: Look = fs::read_to_string("/proc/self/cgroup")
        .map_err(anyhow::Error::from)
        .and_then(|own| {
            CgroupManager::prepare(Path::new(DEFAULT_CGROUP_ROOT), &own, std::process::id())
        })
        .map_err(|error| format!("{error:#}"))
        .and_then(|manager| {
            let binary = std::env::current_exe().map_err(|error| error.to_string())?;
            isolation::force_limits(&manager, &binary, broken)
        });
    println!("{}", serde_json::to_string(&answer).expect("plain data"));
    0
}

/// Replaces this process with the same command inside a new delegated
/// systemd user scope, with a low CPU weight so the owner's programs come
/// first (Phase 5c). Returns only if that is not possible.
fn reexec_in_systemd_scope(cpu_weight: u16) {
    let Some(systemd_run) = find_in_path("systemd-run") else {
        return;
    };
    let base = SCOPE;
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
        say_err!(
            "{}",
            t!(
                "WARNING: systemd refused {weight}; the Worker gets the usual CPU share.",
                "AVISO: systemd no aceptó {weight}; el Worker recibe la parte de CPU habitual."
            )
        );
    } else {
        return;
    }
    scope_args.push("--");
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };
    say!(
        "{}",
        t!(
            "Restarting the Worker in its own systemd scope to enable resource limits.",
            "Reiniciando el Worker en su propio scope de systemd para activar los límites de recursos."
        )
    );
    let error = Command::new(&systemd_run)
        .args(scope_args)
        .arg(current_exe)
        .args(std::env::args_os().skip(1))
        .env(IN_SCOPE_ENV, "1")
        .exec();
    say_err!(
        "{}",
        fusion_i18n::t!(
            "Could not restart the Worker inside a systemd scope: {error}",
            "No se pudo relanzar el Worker dentro de un scope de systemd: {error}"
        )
    );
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
                say!(
                    "{}",
                    t!(
                        "Stopped {cleaned} job(s) left behind by a previous Worker run.",
                        "Parados {cleaned} trabajo(s) que dejó una ejecución anterior del Worker."
                    )
                );
            }
        }
    }
    let _ = fs::create_dir_all(data_dir);
    if let Err(error) = fs::write(&state, current_jobs_dir.as_os_str().as_encoded_bytes()) {
        say_err!(
            "{}",
            fusion_i18n::t!(
                "Could not record the jobs cgroup: {error}",
                "No se pudo guardar el cgroup de los trabajos: {error}"
            )
        );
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
    fn the_budget_file_overrides_only_what_it_says() {
        let base = Budget {
            memory_max_bytes: 8 << 30,
            cpu_millicores: 4000,
            pids_max: 1024,
        };
        assert_eq!(set_budget(base, "").unwrap(), base);
        let set = set_budget(base, "cpus=1.5\n\nmemory=2G\n").unwrap();
        assert_eq!(
            (set.cpu_millicores, set.memory_max_bytes, set.pids_max),
            (1500, 2 << 30, 1024)
        );
        assert!(set_budget(base, "cpus=lots").is_err());
        assert!(set_budget(base, "pids=0").is_err());
        assert!(set_budget(base, "disk=1G").is_err());
    }

    #[test]
    fn a_cpu_list_gives_its_cpus_and_sets_the_budget() {
        assert_eq!(parse_cpu_list("2-3").unwrap(), vec![2, 3]);
        assert_eq!(parse_cpu_list("4, 0-1,1").unwrap(), vec![0, 1, 4]);
        for bad in ["", "3-1", "a", "1-", "99999"] {
            assert!(parse_cpu_list(bad).is_err(), "{bad:?}");
        }
        let options = LimitOptions {
            cpu_affinity: Some("0,2".to_owned()),
            ..Default::default()
        };
        assert_eq!(budget(&options).unwrap().cpu_millicores, 2000);
        // A CPU this machine does not have does not count.
        let missing = |list: &str| LimitOptions {
            cpu_affinity: Some(list.to_owned()),
            ..Default::default()
        };
        assert_eq!(budget(&missing("0,1000")).unwrap().cpu_millicores, 1000);
        assert!(budget(&missing("1000-1001")).is_err());
        let options = LimitOptions {
            max_job_cpus: Some("1.5".to_owned()),
            ..options
        };
        assert_eq!(budget(&options).unwrap().cpu_millicores, 1500);
        // Beside its Master the default is every CPU; an option still wins.
        let here = LimitOptions {
            master_here: true,
            ..LimitOptions::default()
        };
        let all = fusion_resources::machine_size().unwrap().1 * 1000;
        assert_eq!(budget(&here).unwrap().cpu_millicores, all);
        let chosen = LimitOptions {
            max_job_cpus: Some("1.5".to_owned()),
            master_here: true,
            ..LimitOptions::default()
        };
        assert_eq!(budget(&chosen).unwrap().cpu_millicores, 1500);
        assert!(is_this_machine("127.0.0.1".parse().unwrap()));
        assert!(!is_this_machine("192.0.2.1".parse().unwrap()));
    }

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
