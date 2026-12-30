//! Resource management and cgroups v2 integration.
//!
//! Layout created inside the Worker's own (delegated) cgroup:
//!
//! ```text
//! <worker cgroup>/            no processes; enables cpu, memory, pids below
//! ├── supervisor/             the Worker process itself
//! └── jobs/                   Worker budget: total limits for all jobs
//!     └── <job-id>/           per-job limits; the job's whole process tree
//! ```
//!
//! cgroups v2 forbids processes in a cgroup that distributes controllers to
//! its children ("no internal processes"), which is why the Worker moves
//! itself into `supervisor/` first. That move is only safe when the Worker is
//! alone in its cgroup, as it is under `systemd-run --user --scope` or a
//! systemd service with `Delegate=yes`.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};

pub const DEFAULT_CGROUP_ROOT: &str = "/sys/fs/cgroup";
const CPU_PERIOD_US: u64 = 100_000;
pub const DEFAULT_PIDS_MAX: u64 = 1024;
/// The least memory a job is started with when it did not ask for any.
pub const MIN_JOB_MEMORY_BYTES: u64 = 64 << 20;

/// Memory kept free for the owner's programs on a Worker: 5 % of the RAM,
/// at least 512 MiB.
pub fn owner_reserve_bytes(total: u64) -> u64 {
    (total / 20).max(512 << 20)
}

/// What a job may use of the memory free on the machine now (`available`
/// of `total`), leaving the owner's reserve.
pub fn room_for_jobs(available: u64, total: u64) -> u64 {
    available.saturating_sub(owner_reserve_bytes(total))
}

/// Limits applied to one job (or to the whole Worker budget).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    pub memory_max_bytes: Option<u64>,
    /// Thousandths of a CPU core (1500 = 1.5 cores).
    pub cpu_millicores: Option<u32>,
    pub pids_max: Option<u64>,
}

/// What the owner of a Worker allows jobs to use in total.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub memory_max_bytes: u64,
    pub cpu_millicores: u32,
    pub pids_max: u64,
}

impl Budget {
    /// Default budget: half of the RAM and all logical CPUs but one.
    pub fn detect_default() -> Result<Self> {
        let (total, cpus) = machine_size()?;
        Ok(Self {
            memory_max_bytes: total / 2,
            cpu_millicores: cpus.saturating_sub(1).max(1) * 1000,
            pids_max: DEFAULT_PIDS_MAX,
        })
    }

    /// Combines a job's requested limits with the budget. A request above the
    /// budget is refused rather than silently reduced.
    pub fn effective(&self, requested: Limits) -> Result<Limits> {
        if let Some(memory) = requested.memory_max_bytes {
            if memory == 0 {
                bail!(fusion_i18n::t!(
                    "memory limit must be greater than zero",
                    "el límite de memoria tiene que ser mayor que cero"
                ));
            }
            if memory > self.memory_max_bytes {
                bail!(fusion_i18n::t!(
                    "job asks for {} of memory; this Worker allows at most {}",
                    "el trabajo pide {} de memoria; este Worker permite como mucho {}",
                    format_bytes(memory),
                    format_bytes(self.memory_max_bytes)
                ));
            }
        }
        if let Some(cpu) = requested.cpu_millicores {
            if cpu == 0 {
                bail!(fusion_i18n::t!(
                    "CPU limit must be greater than zero",
                    "el límite de CPU tiene que ser mayor que cero"
                ));
            }
            if cpu > self.cpu_millicores {
                bail!(fusion_i18n::t!(
                    "job asks for {} CPUs; this Worker allows at most {}",
                    "el trabajo pide {} CPU; este Worker permite como mucho {}",
                    format_cpus(cpu),
                    format_cpus(self.cpu_millicores)
                ));
            }
        }
        if let Some(pids) = requested.pids_max {
            if pids == 0 {
                bail!(fusion_i18n::t!(
                    "process limit must be greater than zero",
                    "el límite de procesos tiene que ser mayor que cero"
                ));
            }
            if pids > self.pids_max {
                bail!(fusion_i18n::t!(
                    "job asks for {pids} processes; this Worker allows at most {}",
                    "el trabajo pide {pids} procesos; este Worker permite como mucho {}",
                    self.pids_max
                ));
            }
        }
        Ok(Limits {
            memory_max_bytes: Some(requested.memory_max_bytes.unwrap_or(self.memory_max_bytes)),
            cpu_millicores: Some(requested.cpu_millicores.unwrap_or(self.cpu_millicores)),
            pids_max: Some(requested.pids_max.unwrap_or(self.pids_max)),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Controllers {
    pub cpu: bool,
    pub memory: bool,
    pub pids: bool,
}

impl Controllers {
    /// Human-readable list, e.g. "memory, pids, cpu".
    pub fn describe(&self) -> String {
        let names: Vec<&str> = [
            ("memory", self.memory),
            ("pids", self.pids),
            ("cpu", self.cpu),
        ]
        .into_iter()
        .filter_map(|(name, on)| on.then_some(name))
        .collect();
        if names.is_empty() {
            "none".to_owned()
        } else {
            names.join(", ")
        }
    }
}

/// A prepared, delegated cgroup tree where jobs can be placed.
#[derive(Clone, Debug)]
pub struct CgroupManager {
    jobs_dir: PathBuf,
    controllers: Controllers,
    /// Jobs that asked for their memory (--memory): only they keep room to
    /// grow into. One without it got what was free as a mere cap.
    reserved: Arc<Mutex<HashSet<String>>>,
}

impl CgroupManager {
    /// Prepares the layout described in the module documentation.
    ///
    /// `cgroup_root` is the cgroup2 mount (normally `/sys/fs/cgroup`),
    /// `proc_self_cgroup` the contents of `/proc/self/cgroup`.
    pub fn prepare(cgroup_root: &Path, proc_self_cgroup: &str, self_pid: u32) -> Result<Self> {
        if !cgroup_root.join("cgroup.controllers").is_file() {
            bail!(fusion_i18n::t!(
                "cgroups v2 is not mounted in unified mode at {}",
                "cgroups v2 no está montado en modo unificado en {}",
                cgroup_root.display()
            ));
        }
        let relative = cgroup_of(proc_self_cgroup)
            .context("this process has no cgroups v2 membership")?
            .trim_start_matches('/');
        let own = cgroup_root.join(relative);
        if relative.is_empty() {
            bail!(
                "{}",
                fusion_i18n::t!(
                    "the Worker runs in the root cgroup; start it inside a delegated scope",
                    "el Worker corre en el cgroup raíz; arráncalo dentro de un scope delegado"
                )
            );
        }

        let others: Vec<u32> = read_pids(&own.join("cgroup.procs"))?
            .into_iter()
            .filter(|pid| *pid != self_pid)
            .collect();
        if !others.is_empty() {
            bail!(
                "{}",
                fusion_i18n::t!(
                    "the Worker's cgroup {} also contains other processes ({} more); start the Worker in its own scope, e.g. `systemd-run --user --scope -p Delegate=yes fusion worker join ...`",
                    "el cgroup del Worker {} tiene también otros procesos ({} más); arráncalo en su propio scope, por ejemplo `systemd-run --user --scope -p Delegate=yes fusion worker join ...`",
                    own.display(),
                    others.len()
                )
            );
        }

        let available = read_controllers(&own.join("cgroup.controllers"))?;
        // memory and pids are required: without them a job could exhaust the
        // machine's RAM or fork without bound. cpu is optional; jobs that
        // explicitly ask for a CPU limit are refused when it is missing.
        if !available.memory || !available.pids {
            bail!(fusion_i18n::t!(
                "the memory and pids controllers must be delegated to {} (available: {:?})",
                "los controladores memory y pids tienen que estar delegados en {} (disponibles: {:?})",
                own.display(),
                fs::read_to_string(own.join("cgroup.controllers"))
                    .unwrap_or_default()
                    .trim()
            ));
        }

        let supervisor = own.join("supervisor");
        create_dir(&supervisor)?;
        write(&supervisor.join("cgroup.procs"), &self_pid.to_string()).with_context(|| {
            fusion_i18n::t!(
                "moving the Worker into its supervisor cgroup (is the cgroup delegated?)",
                "metiendo el Worker en su cgroup supervisor (¿está delegado el cgroup?)"
            )
        })?;

        let enabled = enable_controllers(&own, available)?;
        let jobs_dir = own.join("jobs");
        create_dir(&jobs_dir)?;
        let enabled = enable_controllers(&jobs_dir, enabled)?;
        Ok(Self {
            jobs_dir,
            controllers: enabled,
            reserved: Arc::default(),
        })
    }

    pub fn controllers(&self) -> Controllers {
        self.controllers
    }

    pub fn jobs_dir(&self) -> &Path {
        &self.jobs_dir
    }

    /// Applies the Worker budget to the parent of all job cgroups, so that
    /// concurrent jobs together can never exceed it.
    pub fn apply_budget(&self, budget: &Budget) -> Result<()> {
        apply_limits(
            &self.jobs_dir,
            self.controllers,
            &Limits {
                memory_max_bytes: Some(budget.memory_max_bytes),
                cpu_millicores: Some(budget.cpu_millicores),
                pids_max: Some(budget.pids_max),
            },
        )
    }

    /// Freezes (or thaws) every job at once, without losing their state
    /// (`cgroup.freeze` on the parent of all job cgroups): a job created
    /// while frozen starts frozen.
    pub fn set_frozen(&self, frozen: bool) -> Result<()> {
        write(
            &self.jobs_dir.join("cgroup.freeze"),
            if frozen { "1" } else { "0" },
        )
    }

    /// The Worker's own cgroup: the Worker, its jobs and everything they
    /// start, i.e. all of Fusion on this machine.
    pub fn own_dir(&self) -> &Path {
        self.jobs_dir.parent().unwrap_or(&self.jobs_dir)
    }

    /// Memory all jobs use now (`memory.current` of their parent).
    pub fn memory_current(&self) -> Option<u64> {
        fs::read_to_string(self.jobs_dir.join("memory.current"))
            .ok()
            .and_then(|value| value.trim().parse().ok())
    }

    /// How much more memory the jobs can still take: see [`headroom`].
    pub fn memory_headroom(&self) -> u64 {
        let mut reserved = self.reserved.lock().unwrap_or_else(PoisonError::into_inner);
        reserved.retain(|job_id| self.jobs_dir.join(job_id).is_dir());
        headroom(&self.jobs_dir, |job_id| reserved.contains(job_id))
    }

    /// Counts this job's memory limit as kept for it (it asked for it).
    pub fn reserve(&self, job_id: &str) {
        self.reserved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(job_id.to_owned());
    }

    /// Freezes (or thaws) one job (Phase 5d). A job frozen here stays
    /// frozen when the whole Worker resumes from a pause.
    pub fn set_job_frozen(&self, job_id: &str, frozen: bool) -> Result<()> {
        if job_id.is_empty() || job_id.contains('/') || job_id.starts_with('.') {
            bail!(fusion_i18n::t!(
                "invalid job cgroup name",
                "nombre de cgroup de trabajo no válido"
            ));
        }
        write(
            &self.jobs_dir.join(job_id).join("cgroup.freeze"),
            if frozen { "1" } else { "0" },
        )
    }

    pub fn create_job(&self, job_id: &str, limits: &Limits) -> Result<JobCgroup> {
        if job_id.is_empty() || job_id.contains('/') || job_id.starts_with('.') {
            bail!(fusion_i18n::t!(
                "invalid job cgroup name",
                "nombre de cgroup de trabajo no válido"
            ));
        }
        self.create(self.jobs_dir.join(job_id), limits)
    }

    /// A cgroup like a job's, but beside theirs, to try the limits in: a
    /// pause does not freeze it, and what it uses is not taken from the
    /// jobs' budget (at its limit, the kernel would kill one of them).
    pub fn create_trial(&self, limits: &Limits) -> Result<JobCgroup> {
        let name = format!("limits-check-{}", std::process::id());
        self.create(self.own_dir().join(name), limits)
    }

    fn create(&self, path: PathBuf, limits: &Limits) -> Result<JobCgroup> {
        create_dir(&path)?;
        let cgroup = JobCgroup { path };
        apply_limits(&cgroup.path, self.controllers, limits)?;
        // An out-of-memory kill takes the whole job down, not a random child.
        let _ = write(&cgroup.path.join("memory.oom.group"), "1");
        Ok(cgroup)
    }

    /// Kills and removes job cgroups left behind by an earlier Worker run in
    /// another cgroup (for example after the Worker was killed with SIGKILL).
    pub fn cleanup_stale_jobs_dir(previous_jobs_dir: &Path, current: Option<&Path>) -> usize {
        if current == Some(previous_jobs_dir) || !previous_jobs_dir.is_dir() {
            return 0;
        }
        let mut cleaned = 0;
        if let Ok(entries) = fs::read_dir(previous_jobs_dir) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    let job = JobCgroup { path: entry.path() };
                    job.kill_all();
                    if job.remove(Duration::from_secs(2)).is_ok() {
                        cleaned += 1;
                    }
                }
            }
        }
        cleaned
    }
}

/// How much more memory the job cgroups under `jobs_dir` that `counts` can
/// still take: each one's `memory.max` less what it uses now (see
/// [`usage`]). What is free on the machine already leaves out what they
/// use; this is what they may still grow by, which a new job must not count
/// on.
pub fn headroom(jobs_dir: &Path, counts: impl Fn(&str) -> bool) -> u64 {
    let Ok(entries) = fs::read_dir(jobs_dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| entry.file_name().to_str().is_some_and(&counts))
        .filter_map(|entry| {
            let dir = entry.path();
            let max: u64 = fs::read_to_string(dir.join("memory.max"))
                .ok()?
                .trim()
                .parse()
                .ok()?;
            Some(max.saturating_sub(usage(&dir).0.unwrap_or(0)))
        })
        .sum()
}

/// What a cgroup uses now: memory without the file cache the kernel can
/// drop at once (`memory.current` less `inactive_file`, as `docker stats`),
/// and the CPU time used so far (`usage_usec`). `None` where unreadable.
pub fn usage(dir: &Path) -> (Option<u64>, Option<u64>) {
    let current: Option<u64> = fs::read_to_string(dir.join("memory.current"))
        .ok()
        .and_then(|value| value.trim().parse().ok());
    let inactive: u64 = fs::read_to_string(dir.join("memory.stat"))
        .ok()
        .and_then(|stat| {
            stat.lines()
                .find_map(|line| line.strip_prefix("inactive_file "))
                .and_then(|value| value.trim().parse().ok())
        })
        .unwrap_or(0);
    let cpu = fs::read_to_string(dir.join("cpu.stat"))
        .ok()
        .and_then(|stat| {
            stat.lines()
                .find_map(|line| line.strip_prefix("usage_usec "))
                .and_then(|value| value.trim().parse().ok())
        });
    (current.map(|bytes| bytes.saturating_sub(inactive)), cpu)
}

#[derive(Debug)]
pub struct JobCgroup {
    path: PathBuf,
}

impl JobCgroup {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// File a process writes `0` to in order to join this cgroup.
    pub fn procs_file(&self) -> PathBuf {
        self.path.join("cgroup.procs")
    }

    /// Kills every process in the cgroup, including ones that left the
    /// job's process group (setsid, double fork).
    pub fn kill_all(&self) {
        if write(&self.path.join("cgroup.kill"), "1").is_ok() {
            return;
        }
        // Kernels before 5.14 have no cgroup.kill.
        for _ in 0..10 {
            let pids = read_pids(&self.procs_file()).unwrap_or_default();
            if pids.is_empty() {
                return;
            }
            for pid in pids {
                if let Ok(pid) = i32::try_from(pid) {
                    let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether the kernel killed a process of this job for exceeding
    /// `memory.max`.
    pub fn oom_killed(&self) -> bool {
        self.count("memory.events", "oom_kill") > 0
    }

    /// A counter of one of its files, such as `nr_throttled` of `cpu.stat`
    /// (0 where it is not there).
    pub fn count(&self, file: &str, name: &str) -> u64 {
        fs::read_to_string(self.path.join(file))
            .ok()
            .and_then(|text| {
                text.lines().find_map(|line| {
                    let (key, value) = line.split_once(' ')?;
                    (key == name).then(|| value.trim().parse().ok())?
                })
            })
            .unwrap_or(0)
    }

    /// CPU time its processes used (`usage_usec` of `cpu.stat`).
    pub fn cpu_usec(&self) -> Option<u64> {
        fs::read_to_string(self.path.join("cpu.stat"))
            .ok()?
            .lines()
            .find_map(|line| line.strip_prefix("usage_usec "))
            .and_then(|value| value.trim().parse().ok())
    }

    /// Peak memory use, when the kernel reports it (Linux 5.19+).
    pub fn memory_peak(&self) -> Option<u64> {
        fs::read_to_string(self.path.join("memory.peak"))
            .ok()
            .and_then(|value| value.trim().parse().ok())
    }

    /// Waits for the cgroup to become empty and removes it.
    pub fn remove(&self, wait: Duration) -> Result<()> {
        let deadline = Instant::now() + wait;
        loop {
            match fs::remove_dir(&self.path) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
                Err(error) if Instant::now() >= deadline => {
                    return Err(error)
                        .with_context(|| format!("removing cgroup {}", self.path.display()));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}

/// FCM A1: the time so far, in ns, that each thread in the cgroup at `dir`
/// ran or waited to run (`/proc/<thread>/schedstat`: waiting includes the
/// time its CPU limit held it back); threads that ended are missing.
pub fn thread_cpu_ns(dir: &Path) -> HashMap<u64, u64> {
    let Ok(threads) = fs::read_to_string(dir.join("cgroup.threads")) else {
        return HashMap::new();
    };
    threads
        .split_whitespace()
        .filter_map(|thread| {
            let stat = fs::read_to_string(format!("/proc/{thread}/schedstat")).ok()?;
            let mut fields = stat.split_whitespace().map(str::parse::<u64>);
            let (ran, waited) = (fields.next()?.ok()?, fields.next()?.ok()?);
            Some((thread.parse().ok()?, ran.saturating_add(waited)))
        })
        .collect()
}

/// FCM A1: how many threads wanted a CPU (ran or waited) at least half of
/// `interval` between two samples of [`thread_cpu_ns`] (a thread new in
/// `now` counts from 0). Not the time they ran: within a CPU limit, the
/// more threads, the less each one runs (30 busy threads on 2 CPUs: each
/// ran under 10 %, and each wanted a CPU all the time; measured).
pub fn busy_threads(
    before: &HashMap<u64, u64>,
    now: &HashMap<u64, u64>,
    interval: Duration,
) -> u32 {
    let enough = u64::try_from(interval.as_nanos() / 2).unwrap_or(u64::MAX);
    let busy = now
        .iter()
        .filter(|(thread, ns)| **ns - before.get(thread).copied().unwrap_or(0).min(**ns) >= enough)
        .count();
    u32::try_from(busy).unwrap_or(u32::MAX)
}

/// The path of the `0::` line of a `/proc/<pid>/cgroup`.
pub fn cgroup_of(proc_cgroup: &str) -> Option<&str> {
    proc_cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(str::trim)
}

/// Whether process `pid` is in the cgroup at `cgroup`. None: it could not
/// be looked at (it has ended).
pub fn in_cgroup(pid: u32, cgroup: &Path) -> Option<bool> {
    let text = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let path = cgroup_of(&text)?.trim_start_matches('/');
    Some(!path.is_empty() && cgroup.ends_with(path))
}

fn apply_limits(path: &Path, controllers: Controllers, limits: &Limits) -> Result<()> {
    if let Some(memory) = limits.memory_max_bytes {
        write(&path.join("memory.max"), &memory.to_string())?;
        // Without this, a job over its limit is swapped out instead of
        // stopped, and still degrades the machine.
        let swap = path.join("memory.swap.max");
        let _ = write(&swap, "0");
        // Not there without swap accounting.
        if swap.exists() {
            applied(&swap, |now| now == "0")?;
        }
        // The kernel rounds it down to a whole page.
        applied(&path.join("memory.max"), |now| {
            now.parse()
                .is_ok_and(|now: u64| now <= memory && memory - now < 1 << 16)
        })?;
    }
    if controllers.cpu {
        if let Some(cpu) = limits.cpu_millicores {
            let quota = u64::from(cpu) * CPU_PERIOD_US / 1000;
            let wanted = format!("{quota} {CPU_PERIOD_US}");
            write(&path.join("cpu.max"), &wanted)?;
            applied(&path.join("cpu.max"), |now| now == wanted)?;
        }
    }
    if controllers.pids {
        if let Some(pids) = limits.pids_max {
            write(&path.join("pids.max"), &pids.to_string())?;
            applied(&path.join("pids.max"), |now| now == pids.to_string())?;
        }
    }
    Ok(())
}

/// Reads a limit back: one that is not there is never taken as applied.
fn applied(path: &Path, right: impl Fn(&str) -> bool) -> Result<()> {
    let now = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let now = now.trim();
    if !right(now) {
        bail!(fusion_i18n::t!(
            "the limit was not applied: {} is {now:?}",
            "el límite no se ha aplicado: {} vale {now:?}",
            path.display()
        ));
    }
    Ok(())
}

/// Enables the wanted controllers for the children of `path`. Failing to
/// enable memory or pids is an error; failing to enable cpu is reported and
/// leaves `cpu` disabled.
fn enable_controllers(path: &Path, wanted: Controllers) -> Result<Controllers> {
    let subtree = path.join("cgroup.subtree_control");
    let mut enabled = Controllers::default();
    for (name, want, flag, required) in [
        ("memory", wanted.memory, &mut enabled.memory, true),
        ("pids", wanted.pids, &mut enabled.pids, true),
        ("cpu", wanted.cpu, &mut enabled.cpu, false),
    ] {
        if !want {
            continue;
        }
        match write(&subtree, &format!("+{name}")) {
            Ok(()) => *flag = true,
            Err(error) if required => {
                return Err(error.context(format!(
                    "enabling the {name} controller in {}",
                    path.display()
                )));
            }
            Err(error) => {
                use std::io::Write as _;
                let _ = writeln!(
                    std::io::stderr(),
                    "{}",
                    fusion_i18n::t!(
                        "WARNING: cpu controller not enabled: {error:#}",
                        "AVISO: el controlador cpu no está activo: {error:#}"
                    )
                );
            }
        }
    }
    Ok(enabled)
}

fn read_controllers(path: &Path) -> Result<Controllers> {
    let contents =
        fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let has = |name: &str| contents.split_whitespace().any(|item| item == name);
    Ok(Controllers {
        cpu: has("cpu"),
        memory: has("memory"),
        pids: has("pids"),
    })
}

fn read_pids(path: &Path) -> Result<Vec<u32>> {
    match fs::read_to_string(path) {
        Ok(contents) => Ok(contents
            .lines()
            .filter_map(|line| line.trim().parse().ok())
            .collect()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

fn create_dir(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error).with_context(|| format!("creating cgroup {}", path.display())),
    }
}

fn write(path: &Path, value: &str) -> Result<()> {
    fs::write(path, value).with_context(|| format!("writing {value:?} to {}", path.display()))
}

/// This machine's memory in bytes and its logical CPUs.
pub fn machine_size() -> Result<(u64, u32)> {
    let meminfo = fs::read_to_string("/proc/meminfo").context("reading /proc/meminfo")?;
    let total = parse_meminfo_total(&meminfo).with_context(|| {
        fusion_i18n::t!(
            "MemTotal missing in /proc/meminfo",
            "falta MemTotal en /proc/meminfo"
        )
    })?;
    let cpus = std::thread::available_parallelism()
        .map(|count| count.get() as u32)
        .unwrap_or(1);
    Ok((total, cpus))
}

fn parse_meminfo_total(meminfo: &str) -> Option<u64> {
    meminfo.lines().find_map(|line| {
        let rest = line.strip_prefix("MemTotal:")?;
        let kib: u64 = rest.trim().trim_end_matches("kB").trim().parse().ok()?;
        Some(kib * 1024)
    })
}

/// Parses sizes like `512M`, `1.5G`, `2GiB` or a plain number of bytes.
pub fn parse_size(input: &str) -> Result<u64> {
    let text = input.trim();
    let split = text
        .find(|character: char| character.is_ascii_alphabetic())
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number
        .trim()
        .parse()
        .with_context(|| format!("invalid size {input:?}"))?;
    let multiplier: f64 = match unit.trim().to_ascii_uppercase().as_str() {
        "" | "B" => 1.0,
        "K" | "KB" | "KIB" => 1024.0,
        "M" | "MB" | "MIB" => 1024.0 * 1024.0,
        "G" | "GB" | "GIB" => 1024.0 * 1024.0 * 1024.0,
        "T" | "TB" | "TIB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        other => bail!(
            "{}",
            fusion_i18n::t!(
                "unknown size unit {other:?} in {input:?} (use K, M, G or T)",
                "unidad de tamaño desconocida {other:?} en {input:?} (usa K, M, G o T)"
            )
        ),
    };
    let bytes = number * multiplier;
    if !bytes.is_finite() || bytes < 1.0 || bytes > u64::MAX as f64 {
        bail!(
            "{}",
            fusion_i18n::t!(
                "size {input:?} is out of range",
                "el tamaño {input:?} está fuera de rango"
            )
        );
    }
    Ok(bytes as u64)
}

/// Parses a CPU amount like `1.5` into millicores.
pub fn parse_cpus(input: &str) -> Result<u32> {
    let cpus: f64 = input
        .trim()
        .parse()
        .with_context(|| format!("invalid CPU amount {input:?}"))?;
    if !cpus.is_finite() || !(0.01..=4096.0).contains(&cpus) {
        bail!(
            "{}",
            fusion_i18n::t!(
                "CPU amount must be between 0.01 and 4096",
                "la cantidad de CPU debe estar entre 0.01 y 4096"
            )
        );
    }
    Ok((cpus * 1000.0).round() as u32)
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        return format!("{bytes} B");
    }
    format!("{value:.1} {}", UNITS[unit])
}

pub fn format_cpus(millicores: u32) -> String {
    format!("{:.2}", f64::from(millicores) / 1000.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn busy_threads_count_who_worked_between_two_samples() {
        use super::{HashMap, busy_threads, thread_cpu_ns};
        use std::time::Duration;
        let second = Duration::from_secs(1);
        let before = HashMap::from([(1, 0), (2, 0), (3, 500_000_000)]);
        // 1 wanted a CPU 0.5 s, 2 only 0.05 s, 3 none, 4 is new with 0.6 s.
        let now = HashMap::from([
            (1, 500_000_000),
            (2, 50_000_000),
            (3, 500_000_000),
            (4, 600_000_000),
        ]);
        assert_eq!(busy_threads(&before, &now, second), 2);
        assert_eq!(busy_threads(&now, &now, second), 0);
        // This process's own thread, read as a cgroup would list it.
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(
            dir.path().join("cgroup.threads"),
            format!("{}\n", std::process::id()),
        )
        .expect("threads");
        let own = thread_cpu_ns(dir.path());
        if std::path::Path::new("/proc/self/schedstat").exists() {
            assert_eq!(own.len(), 1, "{own:?}");
        }
        assert!(thread_cpu_ns(&dir.path().join("gone")).is_empty());
    }

    #[test]
    fn headroom_is_what_running_jobs_may_still_grow_by() {
        const GIB: u64 = 1 << 30;
        let dir = tempfile::tempdir().expect("tempdir");
        let job = |name: &str, max: &str, current: u64, inactive: u64| {
            let path = dir.path().join(name);
            fs::create_dir(&path).expect("job dir");
            fs::write(path.join("memory.max"), max).expect("max");
            fs::write(path.join("memory.current"), current.to_string()).expect("current");
            fs::write(
                path.join("memory.stat"),
                format!("anon 1\ninactive_file {inactive}\n"),
            )
            .expect("stat");
        };
        job("a", "2147483648\n", GIB, 0);
        // The cache the kernel can drop counts as room still to grow.
        job("b", "1073741824\n", GIB / 2, GIB / 4);
        // No limit: not counted (a Worker without the memory controller).
        job("c", "max\n", GIB, 0);
        fs::write(dir.path().join("memory.current"), "7").expect("parent file");
        assert_eq!(super::headroom(dir.path(), |_| true), GIB + (GIB - GIB / 4));
        assert_eq!(super::headroom(&dir.path().join("none"), |_| true), 0);
        // A job that did not ask for its memory keeps none (its limit is a cap).
        assert_eq!(super::headroom(dir.path(), |job| job == "a"), GIB);
    }

    #[test]
    fn jobs_leave_the_owner_a_reserve() {
        const GIB: u64 = 1 << 30;
        assert_eq!(
            super::room_for_jobs(3 * GIB, 6 * GIB),
            3 * GIB - (512 << 20)
        );
        assert_eq!(
            super::room_for_jobs(10 * GIB, 64 * GIB),
            10 * GIB - 64 * GIB / 20
        );
        assert_eq!(super::room_for_jobs(GIB / 4, 6 * GIB), 0);
    }

    use super::*;

    /// Builds a fake cgroup2 tree: regular files stand in for kernel files.
    fn fake_tree(controllers: &str, procs: &str) -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().expect("tempdir");
        fs::write(root.path().join("cgroup.controllers"), "cpu memory pids io").expect("write");
        let own = root.path().join("user.slice/run-u7.scope");
        fs::create_dir_all(&own).expect("mkdir");
        fs::write(own.join("cgroup.controllers"), controllers).expect("write");
        fs::write(own.join("cgroup.procs"), procs).expect("write");
        (root, own)
    }

    const SELF_CGROUP: &str = "0::/user.slice/run-u7.scope\n";

    #[test]
    fn prepares_supervisor_and_jobs_and_applies_limits() -> Result<()> {
        let (root, own) = fake_tree("cpu memory pids\n", "42\n");
        let manager = CgroupManager::prepare(root.path(), SELF_CGROUP, 42)?;
        assert_eq!(
            fs::read_to_string(own.join("supervisor/cgroup.procs"))?,
            "42"
        );
        assert_eq!(
            manager.controllers(),
            Controllers {
                cpu: true,
                memory: true,
                pids: true
            }
        );
        manager.apply_budget(&Budget {
            memory_max_bytes: 4 << 30,
            cpu_millicores: 3000,
            pids_max: 512,
        })?;
        assert_eq!(
            fs::read_to_string(own.join("jobs/memory.max"))?,
            (4u64 << 30).to_string()
        );
        assert_eq!(
            fs::read_to_string(own.join("jobs/cpu.max"))?,
            "300000 100000"
        );
        assert_eq!(fs::read_to_string(own.join("jobs/memory.swap.max"))?, "0");

        let job = manager.create_job(
            "job-1",
            &Limits {
                memory_max_bytes: Some(1 << 20),
                cpu_millicores: Some(500),
                pids_max: Some(64),
            },
        )?;
        assert_eq!(
            fs::read_to_string(job.path().join("cpu.max"))?,
            "50000 100000"
        );
        assert_eq!(fs::read_to_string(job.path().join("pids.max"))?, "64");
        assert_eq!(
            fs::read_to_string(job.path().join("memory.oom.group"))?,
            "1"
        );
        assert!(manager.create_job("../escape", &Limits::default()).is_err());
        Ok(())
    }

    #[test]
    fn refuses_to_share_a_cgroup_with_other_processes() {
        let (root, own) = fake_tree("cpu memory pids", "42\n1000\n");
        let error = CgroupManager::prepare(root.path(), SELF_CGROUP, 42)
            .expect_err("a shared cgroup must be refused")
            .to_string();
        assert!(error.contains("systemd-run"), "{error}");
        assert!(!own.join("supervisor").exists(), "nothing may be moved");
    }

    #[test]
    fn memory_and_pids_are_required_and_cpu_is_optional() -> Result<()> {
        let (root, _) = fake_tree("pids", "42");
        assert!(CgroupManager::prepare(root.path(), SELF_CGROUP, 42).is_err());
        let (root, _) = fake_tree("cpu memory", "42");
        let error = CgroupManager::prepare(root.path(), SELF_CGROUP, 42)
            .expect_err("pids is required")
            .to_string();
        assert!(error.contains("pids"), "{error}");
        let (root, own) = fake_tree("memory pids", "42");
        let manager = CgroupManager::prepare(root.path(), SELF_CGROUP, 42)?;
        assert!(!manager.controllers().cpu);
        manager.create_job(
            "j",
            &Limits {
                cpu_millicores: Some(500),
                ..Limits::default()
            },
        )?;
        assert!(!own.join("jobs/j/cpu.max").exists());
        assert_eq!(manager.controllers().describe(), "memory, pids");
        Ok(())
    }

    #[test]
    fn non_unified_hierarchy_is_reported() {
        let root = tempfile::tempdir().expect("tempdir");
        assert!(CgroupManager::prepare(root.path(), SELF_CGROUP, 1).is_err());
    }

    #[test]
    fn oom_kill_is_detected_from_memory_events() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let job = JobCgroup {
            path: dir.path().to_path_buf(),
        };
        fs::write(
            dir.path().join("memory.events"),
            "low 0\nhigh 0\nmax 3\noom 1\noom_kill 0\n",
        )?;
        assert!(!job.oom_killed());
        fs::write(
            dir.path().join("memory.events"),
            "max 9\noom 1\noom_kill 1\n",
        )?;
        assert!(job.oom_killed());
        Ok(())
    }

    #[test]
    fn swap_limit_is_set_and_read_back_when_the_kernel_has_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let limits = Limits {
            memory_max_bytes: Some(1 << 20),
            ..Limits::default()
        };
        let swap = dir.path().join("memory.swap.max");
        fs::write(&swap, "")?;
        apply_limits(dir.path(), Controllers::default(), &limits)?;
        assert_eq!(fs::read_to_string(&swap)?, "0");
        // One that does not keep what is written to it is not applied.
        fs::remove_file(&swap)?;
        std::os::unix::fs::symlink("/dev/null", &swap)?;
        assert!(apply_limits(dir.path(), Controllers::default(), &limits).is_err());
        // The kernel lets nobody make it where there is no swap accounting.
        fs::remove_file(&swap)?;
        std::os::unix::fs::symlink("/no/such/file", &swap)?;
        apply_limits(dir.path(), Controllers::default(), &limits)
    }

    #[test]
    fn a_process_is_found_in_its_own_cgroup() -> Result<()> {
        assert_eq!(
            cgroup_of("0::/user.slice/a/jobs/x\n"),
            Some("/user.slice/a/jobs/x")
        );
        assert_eq!(cgroup_of("1:name=systemd:/x\n"), None);
        let own = fs::read_to_string("/proc/self/cgroup")?;
        if let Some(own) = cgroup_of(&own).filter(|own| own.len() > 1) {
            let here = Path::new(DEFAULT_CGROUP_ROOT).join(own.trim_start_matches('/'));
            assert_eq!(in_cgroup(std::process::id(), &here), Some(true));
            let other = here.join("jobs/other");
            assert_eq!(in_cgroup(std::process::id(), &other), Some(false));
        }
        assert_eq!(in_cgroup(u32::MAX, Path::new("/x")), None);
        Ok(())
    }

    #[test]
    fn budget_defaults_fill_in_and_excess_is_refused() -> Result<()> {
        let budget = Budget {
            memory_max_bytes: 2 << 30,
            cpu_millicores: 2000,
            pids_max: 100,
        };
        let effective = budget.effective(Limits::default())?;
        assert_eq!(effective.memory_max_bytes, Some(2 << 30));
        assert_eq!(effective.cpu_millicores, Some(2000));
        assert_eq!(effective.pids_max, Some(100));
        let error = budget
            .effective(Limits {
                memory_max_bytes: Some(3 << 30),
                ..Limits::default()
            })
            .expect_err("over budget")
            .to_string();
        assert!(error.contains("at most 2.0 GiB"), "{error}");
        assert!(
            budget
                .effective(Limits {
                    cpu_millicores: Some(2500),
                    ..Limits::default()
                })
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn process_requests_are_kept_or_refused_never_reduced() -> Result<()> {
        let budget = Budget {
            memory_max_bytes: 2 << 30,
            cpu_millicores: 2000,
            pids_max: 100,
        };
        let pids = |value| Limits {
            pids_max: Some(value),
            ..Limits::default()
        };
        assert_eq!(budget.effective(pids(50))?.pids_max, Some(50));
        assert_eq!(budget.effective(pids(100))?.pids_max, Some(100));
        let error = budget
            .effective(pids(101))
            .expect_err("over budget")
            .to_string();
        assert!(error.contains("at most 100"), "{error}");
        let error = budget.effective(pids(0)).expect_err("zero").to_string();
        assert!(error.contains("greater than zero"), "{error}");
        Ok(())
    }

    #[test]
    fn sizes_and_cpus_parse() -> Result<()> {
        assert_eq!(parse_size("512M")?, 512 << 20);
        assert_eq!(parse_size("1.5G")?, 3 << 29);
        assert_eq!(parse_size("2GiB")?, 2 << 30);
        assert_eq!(parse_size("4096")?, 4096);
        assert!(parse_size("12X").is_err());
        assert!(parse_size("0").is_err());
        assert_eq!(parse_cpus("1.5")?, 1500);
        assert!(parse_cpus("0").is_err());
        assert_eq!(
            parse_meminfo_total("MemTotal:       16314828 kB\n"),
            Some(16314828 * 1024)
        );
        Ok(())
    }
    #[test]
    fn usage_leaves_out_the_cache_the_kernel_can_drop() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("memory.current"), "1000\n").expect("current");
        fs::write(
            dir.path().join("memory.stat"),
            "anon 600\ninactive_file 300\nactive_file 100\n",
        )
        .expect("stat");
        fs::write(
            dir.path().join("cpu.stat"),
            "usage_usec 5000\nuser_usec 4000\n",
        )
        .expect("cpu");
        assert_eq!(usage(dir.path()), (Some(700), Some(5000)));
        let empty = tempfile::tempdir().expect("tempdir");
        assert_eq!(usage(empty.path()), (None, None));
    }
}
