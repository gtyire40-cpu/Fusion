//! Runs authorised jobs as child processes and reports their lifecycle.
//!
//! Each job runs in its own process group and, when cgroups v2 is available,
//! in its own cgroup with CPU, memory and process limits. Cancellation,
//! timeouts and losing the Master terminate the whole process tree; the
//! cgroup also catches processes that left the process group.

use std::{
    collections::{HashMap, VecDeque},
    ffi::OsString,
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use fusion_discovery::HostFacts;
use fusion_i18n::t;
use fusion_proto::v1::{
    ArtifactEntry, CompileUnit, JobAccept, JobCancel, JobComplete, JobFailed, JobFailureKind,
    JobLimits, JobProgress, JobRequirements, JobResume, JobStart, JobSubmit, MasterJobCommand,
    OutputStream, WorkerJobEvent, master_job_command::Command, worker_job_event::Event,
};
use fusion_resources::{Budget, CgroupManager, Controllers, JobCgroup, Limits, format_bytes};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};

use crate::{
    JOB_EXEC_SHIM_ARG,
    artifacts::{self, Transfer},
    compile::{self, CompileContext},
    finished::{self, Finished, final_job},
    isolation::{Enforceable, Finding},
    job_types::{JobRegistry, ResolvedJob},
};

/// Time a job gets to exit after SIGTERM before the group is killed.
const TERMINATE_GRACE: Duration = Duration::from_secs(5);
// The most the Master takes in one event: fewer events for a chatty job (E1).
const OUTPUT_CHUNK_BYTES: usize = 64 * 1024;
const MAX_CONCURRENT_JOBS: usize = 64;
/// Longest a compilation unit may take.
const MAX_UNIT_TIMEOUT_SECS: u64 = 3600;
/// Longest the preparation of a unit may take (mostly downloading its
/// compiler package the first time; the Master allows 120 s for it).
const STAGE_TIMEOUT: Duration = Duration::from_secs(110);
/// Most time to download a job's input files (Alfa 1a).
const FILES_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Output of each stream of a job kept to send again after a reconnection.
// shortcut: output past this is not kept, so a cut then can still lose
// some of it; keep more (or spill to disk) if long outputs need it.
const KEEP_OUTPUT_BYTES: usize = 1 << 20;
/// Largest output chunk the Master accepts.
const MAX_PROGRESS_CHUNK: usize = 64 * 1024;

/// What a job printed, kept for the Master (R6).
#[derive(Default)]
struct JobOutput {
    /// Stdout, stderr (at most [`KEEP_OUTPUT_BYTES`] each).
    kept: [Vec<u8>; 2],
    /// All bytes sent of each, kept or not.
    sent: [u64; 2],
}

impl JobOutput {
    /// What it kept, as it is sent again.
    fn events(&self, job_id: &str, attempt_id: &str) -> Vec<WorkerJobEvent> {
        let mut events = Vec::new();
        for (stream, kept) in [OutputStream::Stdout, OutputStream::Stderr]
            .into_iter()
            .zip(&self.kept)
        {
            for (index, chunk) in kept.chunks(MAX_PROGRESS_CHUNK).enumerate() {
                events.push(WorkerJobEvent {
                    event: Some(Event::Progress(JobProgress {
                        job_id: job_id.to_owned(),
                        stream: stream as i32,
                        data: chunk.to_vec(),
                        offset: Some((index * MAX_PROGRESS_CHUNK) as u64),
                    })),
                    attempt_id: attempt_id.to_owned(),
                    ..WorkerJobEvent::default()
                });
            }
        }
        events
    }

    /// Whether it kept all it sent.
    fn whole(&self) -> bool {
        (0..2).all(|stream| self.kept[stream].len() as u64 == self.sent[stream])
    }
}

type SharedOutput = Arc<Mutex<JobOutput>>;

/// Jobs the Worker's panel lists (`fusion worker join --dashboard`).
const JOURNAL_KEPT: usize = 20;
/// The end of each stream the panel shows.
const TAIL_BYTES: usize = 8 * 1024;

/// A job this Worker ran lately, for its panel (not units).
pub struct JournalEntry {
    pub id: String,
    pub job_type: String,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    /// "ok", "failed" or "rejected"; `None` while it runs.
    pub outcome: Option<&'static str>,
    pub message: String,
    /// While it runs; then only its tail is kept.
    output: Option<SharedOutput>,
    tail: [String; 2],
}

impl JournalEntry {
    /// The end of its stdout and stderr.
    pub fn tail(&self) -> [String; 2] {
        match &self.output {
            Some(output) => tails(&output.lock().expect("output lock")),
            None => self.tail.clone(),
        }
    }
}

fn tails(output: &JobOutput) -> [String; 2] {
    output.kept.each_ref().map(|kept| {
        String::from_utf8_lossy(&kept[kept.len().saturating_sub(TAIL_BYTES)..]).into_owned()
    })
}

pub type Journal = Arc<Mutex<VecDeque<JournalEntry>>>;

fn note(journal: &Journal, entry: JournalEntry) {
    let mut journal = journal.lock().expect("journal lock");
    journal.push_front(entry);
    journal.truncate(JOURNAL_KEPT);
}

/// How the Worker contains the jobs it runs.
#[derive(Clone, Debug)]
pub struct ExecutionPolicy {
    /// Prepared cgroup tree, or `None` when cgroups v2 is not usable.
    pub cgroups: Option<CgroupManager>,
    /// Why cgroups are not usable, shown when a job is refused.
    pub cgroups_unavailable_reason: Option<String>,
    pub budget: Budget,
    /// Run jobs without limits when cgroups are not usable.
    pub allow_unlimited: bool,
}

impl ExecutionPolicy {
    /// Policy without cgroups that still runs jobs (tests, --allow-unlimited).
    pub fn unlimited(budget: Budget) -> Self {
        Self {
            cgroups: None,
            cgroups_unavailable_reason: Some("cgroups disabled".to_owned()),
            budget,
            allow_unlimited: true,
        }
    }
}

pub struct Executor {
    registry: Arc<JobRegistry>,
    events: mpsc::Sender<WorkerJobEvent>,
    work_root: PathBuf,
    pub(crate) policy: Arc<ExecutionPolicy>,
    running: HashMap<String, RunningJob>,
    /// Set when this Worker accepts compilation units.
    compile: Option<Arc<CompileContext>>,
    /// Job files (Alfa 1a): set when connected to a Master that speaks them.
    files: Option<Arc<Transfer>>,
    /// Private networks (Alfa 1b): set when connected to a Master that
    /// speaks them.
    net: Option<Arc<crate::net::Net>>,
    /// Final events of recent jobs (not units), by job ID.
    finished: Arc<Mutex<Finished>>,
    /// Held: paused by its owner (Phase 5c) or yielding to the owner's
    /// programs (`owner.rs`): jobs frozen, their timeouts stopped, nothing
    /// new from the Master.
    paused: watch::Sender<bool>,
    /// Paused by its owner (`fusion worker pause`).
    by_owner: bool,
    /// The owner's programs use the CPU (`owner.rs`).
    busy: bool,
    /// Output of running and recently finished jobs (R6).
    /// With the attempt it is of.
    outputs: HashMap<String, (String, SharedOutput)>,
    /// Its budget for jobs now (`fusion worker budget` changes it).
    budget: watch::Sender<Budget>,
    /// Recent jobs, for the Worker's panel.
    journal: Journal,
}

struct RunningJob {
    cancel: Option<oneshot::Sender<String>>,
    handle: JoinHandle<()>,
    attempt_id: String,
    /// A compilation unit: its result is only useful to whoever waits for
    /// it now, so it is never kept through a disconnection.
    unit: bool,
    /// Frozen by the Master for a higher-priority job (Phase 5d).
    frozen: bool,
    /// Paused or frozen: its timeout does not count.
    held: watch::Sender<bool>,
}

/// A job's private network (Alfa 1b).
struct Network {
    net: Arc<crate::net::Net>,
    run: String,
    /// With its prefix: 10.77.0.2/24.
    address: String,
    /// Its name there, in a service (head-0); empty otherwise.
    name: String,
    /// "address name" of each member of its service.
    hosts: Vec<String>,
    /// "name:port" that must answer before its program starts.
    wait_for: Vec<String>,
}

struct PreparedJob {
    /// Told how its sandbox was (Phase 7.0).
    registry: Arc<JobRegistry>,
    job_type: String,
    program: PathBuf,
    args: Vec<OsString>,
    /// A compilation unit: the command is built once its package is there.
    compile: Option<(Arc<CompileContext>, CompileUnit)>,
    /// Its job type takes files: its inputs, staged before it runs.
    files: Option<(Arc<Transfer>, Vec<ArtifactEntry>)>,
    /// Run inside this bubblewrap (`"sandbox": true` or an adapter).
    sandbox: Option<PathBuf>,
    /// The files it must leave (a sheet's type).
    outputs: Option<u64>,
    /// Folders shown read-only in the sandbox.
    read_only: Vec<PathBuf>,
    /// The environment the Master keeps its result for (FCC).
    environment: String,
    /// Alfa 1b: its private network.
    network: Option<Network>,
    timeout: Duration,
    limits: Limits,
    cgroup: Option<JobCgroup>,
    /// Controllers actually enforcing `limits` (all false without cgroups).
    controllers: Controllers,
    /// The job type's declared version (D2).
    version: Option<String>,
    /// Whether the Worker is paused or the job frozen: the timeout only
    /// counts while not.
    paused: watch::Receiver<bool>,
    /// Where its output is kept (not for units).
    output: Option<SharedOutput>,
    /// The threads it may really use (A1): this Worker's CPUs (its
    /// affinity) within its CPU limit (X8: more only slow it down).
    threads: String,
    /// What its libraries are told: the type's inner_threads, at most
    /// `threads`, or `threads`.
    library_threads: String,
}

impl Executor {
    pub fn new(
        registry: Arc<JobRegistry>,
        events: mpsc::Sender<WorkerJobEvent>,
        work_root: PathBuf,
        policy: Arc<ExecutionPolicy>,
    ) -> Self {
        Self {
            budget: watch::channel(policy.budget).0,
            registry,
            events,
            work_root,
            policy,
            running: HashMap::new(),
            compile: None,
            files: None,
            net: None,
            finished: Arc::default(),
            paused: watch::channel(false).0,
            by_owner: false,
            busy: false,
            outputs: HashMap::new(),
            journal: Journal::default(),
        }
    }

    /// Its recent jobs, for the Worker's panel.
    pub fn journal(&self) -> Journal {
        Arc::clone(&self.journal)
    }

    /// Its budget for jobs, now and as it changes.
    pub fn budget(&self) -> watch::Receiver<Budget> {
        self.budget.subscribe()
    }

    /// Changes the budget for jobs without a restart. Running jobs keep
    /// their own limits; together they may not use more than the new
    /// budget, so it is refused if they already use more memory than it
    /// (lowering it would make the kernel kill them). Returns what
    /// happened, to tell the owner (empty: nothing changed).
    pub fn set_budget(&mut self, budget: Budget) -> String {
        if *self.budget.borrow() == budget {
            return String::new();
        }
        if let Some(cgroups) = &self.policy.cgroups {
            if let Some(used) = cgroups
                .memory_current()
                .filter(|used| *used > budget.memory_max_bytes)
            {
                let (used, new) = (format_bytes(used), format_bytes(budget.memory_max_bytes));
                return t!(
                    "Budget not changed: the running jobs use {used} of memory, more than the new {new} (they would be killed). Try again when they end.",
                    "Presupuesto sin cambiar: los trabajos en marcha usan {used} de memoria, más que los nuevos {new} (los mataría). Prueba otra vez cuando terminen."
                );
            }
            if let Err(error) = cgroups.apply_budget(&budget) {
                return t!(
                    "Budget not changed: {error:#}",
                    "Presupuesto sin cambiar: {error:#}"
                );
            }
        }
        self.budget.send_replace(budget);
        let memory = format_bytes(budget.memory_max_bytes);
        let cpus = fusion_resources::format_cpus(budget.cpu_millicores);
        let pids = budget.pids_max;
        let note = if self.policy.cgroups.is_some() {
            String::new()
        } else {
            t!(
                " (not enforced: no cgroups; only for choosing jobs)",
                " (sin aplicar: no hay cgroups; solo para elegir trabajos)"
            )
        };
        t!(
            "Budget for jobs now: memory {memory}, CPU {cpus}, processes {pids}{note}.",
            "Presupuesto de trabajos ahora: memoria {memory}, CPU {cpus}, procesos {pids}{note}."
        )
    }

    /// Whether its owner paused it, now and as it changes.
    pub fn paused(&self) -> watch::Receiver<bool> {
        self.paused.subscribe()
    }

    /// Phase 5c: pauses or resumes the Worker. Paused, its running units
    /// stop (the Master places them elsewhere), its jobs are frozen without
    /// losing their state and their timeouts stop counting. Returns what
    /// happened, to tell the owner.
    pub async fn set_paused(&mut self, paused: bool) -> String {
        if self.by_owner == paused {
            return String::new();
        }
        self.by_owner = paused;
        let frozen = self
            .hold(&fusion_i18n::t!(
                "the Worker was paused by its owner",
                "su dueño ha pausado el Worker"
            ))
            .await;
        let jobs = self.running_jobs();
        if !paused && self.busy {
            return fusion_i18n::t!(
                "Resumed: its {jobs} job(s) stay frozen while the owner's programs use the CPU.",
                "Reanudado: sus {jobs} trabajo(s) siguen congelados mientras los programas del dueño usan la CPU."
            );
        }
        match (paused, frozen) {
            (true, Ok(())) => fusion_i18n::t!(
                "Paused by its owner: {jobs} job(s) frozen; the Master sends nothing new. \
                 `fusion worker resume` to go on.",
                "Pausado por su dueño: {jobs} trabajo(s) congelados; el Master no manda nada nuevo. \
                 `fusion worker resume` para seguir."
            ),
            (true, Err(why)) => fusion_i18n::t!(
                "Paused by its owner: the Master sends nothing new, but the {jobs} running \
                 job(s) cannot be frozen ({why}) and go on.",
                "Pausado por su dueño: el Master no manda nada nuevo, pero los {jobs} trabajo(s) \
                 en marcha no se pueden congelar ({why}) y siguen."
            ),
            (false, Ok(())) => fusion_i18n::t!(
                "Resumed: {jobs} job(s) go on.",
                "Reanudado: {jobs} trabajo(s) siguen."
            ),
            (false, Err(_)) => fusion_i18n::t!("Resumed.", "Reanudado."),
        }
    }

    /// Yields to the owner's programs (`owner.rs`): while they use the CPU
    /// it is held as if paused, without a word (it changes every few seconds).
    pub async fn set_busy(&mut self, busy: bool) {
        if self.busy != busy {
            self.busy = busy;
            let _ = self
                .hold(&fusion_i18n::t!(
                    "its owner's programs use the CPU",
                    "los programas de su dueño usan la CPU"
                ))
                .await;
        }
    }

    /// Holds or lets go of every job as the pause and the owner's use say:
    /// running units stop (the Master places them elsewhere), jobs freeze
    /// without losing their state and their timeouts stop counting.
    async fn hold(&mut self, reason: &str) -> Result<(), String> {
        let held = self.by_owner || self.busy;
        if *self.paused.borrow() != held {
            if held {
                self.stop_units(reason).await;
            }
            self.paused.send_replace(held);
            for job in self.running.values() {
                job.held.send_replace(held || job.frozen);
            }
        }
        match &self.policy.cgroups {
            Some(cgroups) => cgroups
                .set_frozen(held)
                .map_err(|error| format!("{error:#}")),
            None => Err(fusion_i18n::t!(
                "this Worker runs jobs without cgroups",
                "este Worker ejecuta los trabajos sin cgroups"
            )),
        }
    }

    /// Deletes the job directories a Worker that stopped abruptly left
    /// behind (R3): no job of this process runs yet, and a retry must
    /// never see the files of an earlier attempt. Returns how many.
    pub fn clear_leftovers(&self) -> usize {
        let Ok(entries) = std::fs::read_dir(&self.work_root) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|entry| std::fs::remove_dir_all(entry.path()).is_ok())
            .count()
    }

    /// S3-0: keep how the jobs ended in this folder too, starting with
    /// those of an earlier run that the Master may not have.
    pub fn with_finished(mut self, dir: PathBuf) -> Self {
        let (finished, outputs) = Finished::open(dir);
        for event in outputs {
            let Some(Event::Progress(progress)) = event.event else {
                continue;
            };
            let (_, output) = self
                .outputs
                .entry(progress.job_id)
                .or_insert_with(|| (event.attempt_id, SharedOutput::default()));
            let mut output = output.lock().expect("output lock");
            let stream = usize::from(progress.stream == OutputStream::Stderr as i32);
            output.kept[stream].extend_from_slice(&progress.data);
            output.sent[stream] += progress.data.len() as u64;
        }
        self.finished = Arc::new(Mutex::new(finished));
        self
    }

    /// Accept compilation units, run with this context.
    pub fn with_compile(mut self, context: Option<Arc<CompileContext>>) -> Self {
        self.compile = context;
        self
    }

    /// Accept compilation units from now on with this context (or none).
    pub fn set_compile(&mut self, context: Option<Arc<CompileContext>>) {
        self.compile = context;
    }

    /// Accept jobs with files from now on (or not).
    pub fn set_files(&mut self, transfer: Option<Arc<Transfer>>) {
        self.files = transfer;
    }

    /// Accept jobs in private networks from now on (or not).
    pub fn set_net(&mut self, net: Option<Arc<crate::net::Net>>) {
        self.net = net;
    }

    /// The jobs a reconnecting Worker tells the Master it still has: the
    /// running ones and those that finished recently (see
    /// [`Self::finished_events`]). Units are not included.
    pub fn resumable(&mut self) -> JobResume {
        self.running.retain(|_, job| !job.handle.is_finished());
        let (mut job_ids, mut attempt_ids): (Vec<_>, Vec<_>) = self
            .running
            .iter()
            .filter(|(_, job)| !job.unit)
            .map(|(id, job)| (id.clone(), job.attempt_id.clone()))
            .unzip();
        for event in self.finished_events() {
            let Some(id) = final_job(&event) else {
                continue;
            };
            if !job_ids.iter().any(|known| known == id) {
                job_ids.push(id.to_owned());
                attempt_ids.push(event.attempt_id);
            }
        }
        JobResume {
            job_ids,
            attempt_ids,
        }
    }

    /// Final events of jobs that finished recently, to send again after a
    /// reconnection (the Master ignores those it already has).
    /// R6: the output kept of `job_ids`, to send again after a reconnection
    /// (before their final events), with its offsets.
    pub fn kept_output(&mut self, job_ids: &[String]) -> Vec<WorkerJobEvent> {
        self.forget_old_output();
        let mut events = Vec::new();
        for job_id in job_ids {
            let Some((attempt_id, output)) = self.outputs.get(job_id) else {
                continue;
            };
            let output = output.lock().expect("output lock");
            events.extend(output.events(job_id, attempt_id));
        }
        events
    }

    /// Keeps the output of running jobs and of those whose final event is
    /// still kept.
    fn forget_old_output(&mut self) {
        let finished = self.finished_events();
        let kept = |job_id: &String| {
            finished.iter().any(|event| match &event.event {
                Some(Event::Complete(done)) => &done.job_id == job_id,
                Some(Event::Failed(failed)) => &failed.job_id == job_id,
                _ => false,
            })
        };
        let running = &self.running;
        self.outputs.retain(|job_id, _| {
            running
                .get(job_id)
                .is_some_and(|job| !job.handle.is_finished())
                || kept(job_id)
        });
    }

    pub fn finished_events(&self) -> Vec<WorkerJobEvent> {
        self.finished.lock().expect("finished lock").events()
    }

    /// Stops the running compilation units (the connection they came over
    /// is gone, and whoever waited for them compiles them elsewhere).
    pub async fn stop_units(&mut self, reason: &str) {
        let units: Vec<String> = self
            .running
            .iter()
            .filter(|(_, job)| job.unit)
            .map(|(id, _)| id.clone())
            .collect();
        self.stop(&units, reason).await;
    }

    /// Stops every job because the Master did not come back in time: their
    /// final events are not kept (the Master interrupts them itself and may
    /// retry them).
    pub async fn abandon(&mut self, reason: &str) {
        // Not those that already finished: their final event is still kept
        // to send (they stay in `running` until the next reconnection).
        self.running.retain(|_, job| !job.handle.is_finished());
        let ids: Vec<String> = self.running.keys().cloned().collect();
        self.stop(&ids, reason).await;
    }

    /// Restarts the time the final events are kept: it counts only while
    /// connected (after a long outage they had expired before they could be
    /// sent again, and the Master lost finished jobs).
    pub fn touch_finished(&self) {
        self.finished.lock().expect("finished lock").touch();
    }

    /// Forgets the final events kept (a Master that cannot take them).
    pub fn forget_finished(&self) {
        self.finished.lock().expect("finished lock").clear();
    }

    async fn stop(&mut self, ids: &[String], reason: &str) {
        for id in ids {
            // Out of `running` only once stopped: if this wait is cut (the
            // Worker is told to stop), whoever stops the rest stops it too.
            let Some(job) = self.running.get_mut(id) else {
                continue;
            };
            if let Some(sender) = job.cancel.take() {
                let _ = sender.send(reason.to_owned());
            }
            let abort = job.handle.abort_handle();
            if tokio::time::timeout(TERMINATE_GRACE * 2, &mut job.handle)
                .await
                .is_err()
            {
                abort.abort();
            }
            self.running.remove(id);
            // Stopped here, it did not fail: the Master interrupts it itself
            // and may retry it. One that ended by itself meanwhile counts.
            self.finished
                .lock()
                .expect("finished lock")
                .forget_cancelled(id);
        }
    }

    pub fn running_jobs(&self) -> usize {
        self.running
            .values()
            .filter(|job| !job.handle.is_finished())
            .count()
    }

    pub async fn handle(&mut self, command: MasterJobCommand) {
        self.running.retain(|_, job| !job.handle.is_finished());
        match command.command {
            Some(Command::Submit(submit)) => {
                self.forget_old_output();
                self.submit(submit).await;
            }
            Some(Command::Cancel(cancel)) => self.cancel(cancel),
            Some(Command::Freeze(freeze)) => self.freeze(&freeze.job_id, freeze.frozen),
            Some(Command::Stored(stored)) => self
                .finished
                .lock()
                .expect("finished lock")
                .stored(&stored.job_id, &stored.attempt_id),
            // The Session writes it to the budget file (it needs the data directory).
            // The Session handles these (they need the data directory).
            Some(
                Command::Budget(_)
                | Command::KeepBackup(_)
                | Command::SelfUpdate(_)
                | Command::Observe(_)
                | Command::SetApp(_),
            )
            | None => {}
        }
    }

    /// Phase 5: the memory a new job may count on: what is free now, less
    /// the owner's reserve and what running jobs may still grow by up to
    /// their limits. `None` where it does not apply (no cgroups, a unit).
    fn memory_room(&self, submit: &JobSubmit) -> Option<u64> {
        let manager = self
            .policy
            .cgroups
            .as_ref()
            .filter(|_| submit.compile.is_none())?;
        let host = HostFacts::read().ok()?;
        let (total, _) = fusion_resources::machine_size().ok()?;
        Some(
            fusion_resources::room_for_jobs(host.available_memory_bytes, total)
                .saturating_sub(manager.memory_headroom()),
        )
    }

    fn prepare(&self, submit: &JobSubmit, room: Option<u64>) -> Result<PreparedJob, String> {
        if uuid::Uuid::parse_str(&submit.job_id).is_err() {
            return Err(fusion_i18n::t!(
                "job_id must be a UUID",
                "job_id tiene que ser un UUID"
            ));
        }
        if self.running.contains_key(&submit.job_id) {
            return Err(fusion_i18n::t!(
                "job is already running on this Worker",
                "el trabajo ya está en marcha en este Worker"
            ));
        }
        // Units are only useful now: a paused Worker sends them back to be
        // placed elsewhere (a job waits, frozen, until it resumes).
        if submit.compile.is_some() && *self.paused.borrow() {
            return Err(fusion_i18n::t!(
                "the Worker is paused by its owner or while its programs use the CPU",
                "el Worker está pausado por su dueño o mientras sus programas usan la CPU"
            ));
        }
        if self.running.len() >= MAX_CONCURRENT_JOBS {
            return Err(fusion_i18n::t!(
                "Worker is already running {MAX_CONCURRENT_JOBS} jobs",
                "el Worker ya tiene {MAX_CONCURRENT_JOBS} trabajos en marcha"
            ));
        }
        let compile = match &submit.compile {
            Some(unit) => {
                let context = self.compile.as_ref().ok_or_else(|| {
                    fusion_i18n::t!(
                        "this Worker does not accept compilation units (tick «Help compiling» in \
                         its panel, or start it with fusion worker join --compile-units)",
                        "este Worker no acepta unidades de compilación (marca «Ayudar a compilar» en \
                         su panel, o arráncalo con fusion worker join --compile-units)"
                    )
                })?;
                compile::validate(unit)?;
                Some((Arc::clone(context), unit.clone()))
            }
            None => None,
        };
        let resolved = match &compile {
            Some(_) => ResolvedJob {
                program: PathBuf::new(),
                args: Vec::new(),
                timeout_secs: submit.timeout_secs.clamp(1, MAX_UNIT_TIMEOUT_SECS),
                version: None,
                files: false,
                sandbox: None,
                required_inputs: Vec::new(),
                outputs: None,
                read_only: Vec::new(),
                threads_arg: None,
                inner_threads: None,
            },
            None => self
                .registry
                .resolve(
                    &submit.job_type,
                    &submit.args,
                    submit.timeout_secs,
                    submit.timeout_default,
                )
                .map_err(|error| format!("{error:#}"))?,
        };
        // Alfa 1a: files only for a job type that takes them, and only if
        // they are safe to place.
        let files = if resolved.files {
            let transfer = self.files.as_ref().ok_or_else(|| {
                fusion_i18n::t!(
                    "this Worker cannot receive files from this Master (it needs protocol 7)",
                    "este Worker no puede recibir archivos de este Master (necesita el protocolo 7)"
                )
            })?;
            artifacts::check_inputs(&submit.inputs)?;
            // The inputs it cannot run without (the Blender adapter's scene).
            for required in &resolved.required_inputs {
                if !submit.inputs.iter().any(|entry| &entry.path == required) {
                    let code = if resolved.outputs.is_some() {
                        "F11: "
                    } else {
                        ""
                    };
                    return Err(fusion_i18n::t!(
                        "{code}{required:?} is not among the job's files",
                        "{code}{required:?} no está entre los archivos del trabajo"
                    ));
                }
            }
            Some((Arc::clone(transfer), submit.inputs.clone()))
        } else if !submit.inputs.is_empty() {
            return Err(fusion_i18n::t!(
                "job type {:?} does not take files (\"files\": true in its job-types.json)",
                "el tipo de trabajo {:?} no recibe archivos (\"files\": true en su job-types.json)",
                submit.job_type
            ));
        } else {
            None
        };
        let network = if submit.run_id.is_empty() {
            None
        } else if resolved.outputs.is_some() {
            // Its owner authorised it without any network.
            return Err(fusion_i18n::t!(
                "F12: job type {:?} comes from a sheet, which runs without a network: it cannot join a private one",
                "F12: el tipo de trabajo {:?} viene de una ficha, que corre sin red: no puede entrar en una red privada",
                submit.job_type
            ));
        } else {
            let net = self.net.as_ref().ok_or_else(|| {
                fusion_i18n::t!(
                    "this Worker cannot run private networks (fusion doctor says why), \
                     or its Master connection does not carry them",
                    "este Worker no puede usar redes privadas (fusion doctor dice por qué), \
                     o su conexión con el Master no las lleva"
                )
            })?;
            if resolved.sandbox.is_none() {
                return Err(fusion_i18n::t!(
                    "job type {:?} cannot join a private network: it needs \"sandbox\": true in its job-types.json",
                    "el tipo de trabajo {:?} no puede entrar en una red privada: necesita \"sandbox\": true en su job-types.json",
                    submit.job_type
                ));
            }
            if crate::net::parse_address(&submit.net_address).is_none() {
                return Err(fusion_i18n::t!(
                    "invalid network address {:?}",
                    "dirección de red no válida {:?}",
                    submit.net_address
                ));
            }
            Some(Network {
                net: Arc::clone(net),
                run: submit.run_id.clone(),
                address: submit.net_address.clone(),
                name: submit.member_name.clone(),
                hosts: submit.hosts.clone(),
                wait_for: submit.wait_for.clone(),
            })
        };
        // The mpi adapter runs Fusion's own binary, there only in a network.
        if resolved.program == Path::new(crate::net::SHIM) && network.is_none() {
            return Err(fusion_i18n::t!(
                "job type {:?} runs only as a member of a group (fusion mpi run)",
                "el tipo de trabajo {:?} solo se ejecuta como miembro de un grupo (fusion mpi run)",
                submit.job_type
            ));
        }
        // Requirements are checked before anything is created or run, with
        // values read now (not the capabilities the Master last saw).
        if let Some(requirements) = submit.requirements.as_ref().filter(|r| has_requirements(r)) {
            let host = HostFacts::read()
                .map_err(|error| format!("cannot check the job's requirements: {error:#}"))?;
            check_requirements(requirements, &host)?;
        }
        let requested = requested_limits(submit);
        let mut limits = self
            .budget
            .borrow()
            .effective(requested)
            .map_err(|error| format!("{error:#}"))?;
        // Without --memory its limit is the whole budget, a share of the RAM
        // whatever the owner uses: no more than the room (see `memory_room`),
        // so that it is the job that runs out, not them.
        if let Some(room) = room.filter(|_| requested.memory_max_bytes.is_none()) {
            limits.memory_max_bytes = limits.memory_max_bytes.map(|memory| memory.min(room));
        }
        // One that failed its test is not told as applied either.
        let applied = self.registry.enforceable();
        let controllers = Controllers {
            cpu: applied.cpu,
            memory: applied.memory,
            pids: applied.pids,
        };
        let cgroup = match &self.policy.cgroups {
            Some(manager) => {
                let cgroup = manager
                    .create_job(&submit.job_id, &limits)
                    .map_err(|error| format!("creating the job cgroup: {error:#}"))?;
                if requested.memory_max_bytes.is_some() {
                    manager.reserve(&submit.job_id);
                }
                Some(cgroup)
            }
            None if self.policy.allow_unlimited => None,
            None => {
                return Err(fusion_i18n::t!(
                    "this Worker cannot enforce resource limits ({}); \
                     it was started without --allow-unlimited",
                    "este Worker no puede aplicar límites de recursos ({}); \
                     se arrancó sin --allow-unlimited",
                    self.policy
                        .cgroups_unavailable_reason
                        .as_deref()
                        .unwrap_or("cgroups v2 unavailable")
                ));
            }
        };
        let threads = crate::slots_within(
            std::thread::available_parallelism().map_or(1, usize::from),
            enforced_limits(&limits, controllers).cpu_millicores,
        );
        let library_threads = resolved
            .inner_threads
            .map_or(threads, |inner| inner.min(threads))
            .to_string();
        let threads = threads.to_string();
        let mut args: Vec<OsString> = resolved
            .args
            .into_iter()
            .map(|arg| arg.replace(crate::job_types::THREADS_MARK, &threads).into())
            .collect();
        if let Some(flag) = resolved.threads_arg {
            args.splice(0..0, [flag.into(), OsString::from(&threads)]);
        }
        Ok(PreparedJob {
            registry: Arc::clone(&self.registry),
            job_type: submit.job_type.clone(),
            program: resolved.program,
            args,
            compile,
            files,
            sandbox: resolved.sandbox,
            outputs: resolved.outputs,
            read_only: resolved.read_only,
            environment: submit.environment.clone(),
            network,
            timeout: Duration::from_secs(resolved.timeout_secs),
            limits,
            cgroup,
            controllers,
            version: resolved.version,
            paused: self.paused.subscribe(),
            output: None,
            threads,
            library_threads,
        })
    }

    /// Why a job that asks for a limit goes elsewhere, with
    /// `--allow-unlimited` too. One over the budget fits in no way:
    /// `prepare` says so.
    fn refused_limit(&self, submit: &JobSubmit) -> Option<String> {
        let requested = requested_limits(submit);
        self.budget.borrow().effective(requested).ok()?;
        refused_limit(
            &requested,
            self.registry.enforceable(),
            self.policy.cgroups_unavailable_reason.as_deref(),
        )
    }

    async fn submit(&mut self, submit: JobSubmit) {
        let job_id = submit.job_id.clone();
        let events = Events {
            queue: self.events.clone(),
            attempt_id: submit.attempt_id.clone(),
        };
        // Sent again: the Master settled its earlier attempt here, whose
        // final event must not be taken for this one's after a reconnection.
        self.finished.lock().expect("finished lock").remove(&job_id);
        // Phase 5: checked here for every job, --node ones too; one that does
        // not fit now goes back to wait, it has not failed.
        let room = self.memory_room(&submit);
        let need = submit
            .limits
            .and_then(|limits| limits.memory_max_bytes)
            .unwrap_or(fusion_resources::MIN_JOB_MEMORY_BYTES);
        // So is one sent while it runs all it can (a --node batch bigger
        // than that); a unit is placed elsewhere instead (see prepare).
        let full = submit.compile.is_none() && self.running.len() >= MAX_CONCURRENT_JOBS;
        let wait = if full {
            Some(fusion_i18n::t!(
                "the Worker is already running {MAX_CONCURRENT_JOBS} jobs",
                "el Worker ya tiene {MAX_CONCURRENT_JOBS} trabajos en marcha"
            ))
        } else if self
            .running
            .get(&job_id)
            .is_some_and(|job| job.attempt_id != submit.attempt_id)
        {
            Some(fusion_i18n::t!(
                "an earlier attempt of it is still stopping here",
                "un intento anterior suyo todavía se está parando aquí"
            ))
        } else if let Some(why) = self.registry.off_now(&submit.job_type) {
            // Sent before the Master knew: not the job's failure.
            Some(why)
        } else if let Some(why) = self.refused_limit(&submit) {
            Some(why)
        } else if let Some(why) = self.registry.missing_limit(&submit.job_type) {
            Some(why)
        } else if let Some(why) = self.registry.other_sheet(&submit) {
            Some(why)
        } else {
            // Asked for more than its budget: never fits, however long it
            // waits; prepare says so.
            let asked = submit.limits.and_then(|limits| limits.memory_max_bytes);
            let budget = self.budget.borrow().memory_max_bytes;
            let fits = asked.is_none_or(|asked| asked <= budget);
            room.filter(|room| fits && need > *room).map(|room| {
                fusion_i18n::t!(
                    "only {} of memory is free on this machine now for jobs (its owner's programs \
                     and the jobs already running keep the rest)",
                    "en este equipo solo quedan libres {} de memoria para trabajos (el resto lo usan \
                     los programas de su dueño y los trabajos en marcha)",
                    format_bytes(room)
                )
            })
        };
        if let Some(reason) = wait {
            say!(
                "{}",
                fusion_i18n::t!(
                    "Job {job_id} sent back to wait: {reason}",
                    "Trabajo {job_id} devuelto a la espera: {reason}"
                )
            );
            let event = Event::Accept(JobAccept {
                job_id,
                accepted: false,
                reason,
                retry_later: true,
            });
            events.send(event).await;
            return;
        }
        let mut prepared = match self.prepare(&submit, room) {
            Ok(prepared) => prepared,
            Err(reason) => {
                say!(
                    "{}",
                    fusion_i18n::t!(
                        "Rejected job {job_id}: {reason}",
                        "Trabajo {job_id} rechazado: {reason}"
                    )
                );
                let rejected = Event::Accept(JobAccept {
                    job_id: job_id.clone(),
                    accepted: false,
                    reason: reason.clone(),
                    retry_later: false,
                });
                // R6: kept like a final event, in case the Master misses it.
                if submit.compile.is_none() {
                    let now = now_unix_ms();
                    note(
                        &self.journal,
                        JournalEntry {
                            id: job_id.clone(),
                            job_type: submit.job_type.clone(),
                            started_ms: now,
                            ended_ms: Some(now),
                            outcome: Some("rejected"),
                            message: reason.clone(),
                            output: None,
                            tail: Default::default(),
                        },
                    );
                    let event = events.message(rejected.clone());
                    finished::keep(&self.finished, event, Some(Vec::new())).await;
                }
                events.send(rejected).await;
                return;
            }
        };
        events
            .send(Event::Accept(JobAccept {
                job_id: job_id.clone(),
                accepted: true,
                reason: String::new(),
                retry_later: false,
            }))
            .await;
        match &prepared.compile {
            Some((_, unit)) => say!(
                "{}",
                fusion_i18n::t!(
                    "Compiling unit {job_id} (compiler package {}) [{}]",
                    "Compilando la unidad {job_id} (paquete del compilador {}) [{}]",
                    unit.toolchain_id.get(..12).unwrap_or_default(),
                    describe_limits(&prepared.limits, prepared.controllers),
                )
            ),
            None => say!(
                "{}",
                fusion_i18n::t!(
                    "Running job {job_id} ({}): {} {:?} [{}]",
                    "Ejecutando el trabajo {job_id} ({}): {} {:?} [{}]",
                    submit.job_type,
                    prepared.program.display(),
                    prepared.args,
                    describe_limits(&prepared.limits, prepared.controllers),
                )
            ),
        }
        let (held, receiver) = watch::channel(*self.paused.borrow());
        prepared.paused = receiver;
        if prepared.compile.is_none() {
            let output = SharedOutput::default();
            self.outputs.insert(
                job_id.clone(),
                (submit.attempt_id.clone(), Arc::clone(&output)),
            );
            note(
                &self.journal,
                JournalEntry {
                    id: job_id.clone(),
                    job_type: submit.job_type.clone(),
                    started_ms: now_unix_ms(),
                    ended_ms: None,
                    outcome: None,
                    message: String::new(),
                    output: Some(Arc::clone(&output)),
                    tail: Default::default(),
                },
            );
            prepared.output = Some(output);
        }
        let output = prepared.output.clone();
        let journal = Arc::clone(&self.journal);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let work_dir = self.work_root.join(&job_id);
        let task_job_id = job_id.clone();
        let unit = prepared.compile.is_some();
        let finished = Arc::clone(&self.finished);
        let handle = tokio::spawn(async move {
            let event = run_job(&task_job_id, prepared, &work_dir, cancel_rx, &events).await;
            let _ = tokio::fs::remove_dir_all(&work_dir).await;
            match &event {
                Event::Complete(_) => say!(
                    "{}",
                    fusion_i18n::t!(
                        "Job {task_job_id} completed.",
                        "Trabajo {task_job_id} terminado."
                    )
                ),
                Event::Failed(failed) => {
                    say!(
                        "{}",
                        fusion_i18n::t!(
                            "Job {task_job_id} ended: {}",
                            "Trabajo {task_job_id} terminado: {}",
                            failed.message
                        )
                    );
                }
                Event::Accept(refused) => say_err!(
                    "{}",
                    fusion_i18n::t!(
                        "WARNING: job {task_job_id} not run, sent back to wait: {}",
                        "AVISO: trabajo {task_job_id} sin ejecutar, devuelto a la espera: {}",
                        refused.reason
                    )
                ),
                _ => {}
            }
            if let Some(entry) = journal
                .lock()
                .expect("journal lock")
                .iter_mut()
                .find(|entry| entry.id == task_job_id)
            {
                entry.ended_ms = Some(now_unix_ms());
                (entry.outcome, entry.message) = match &event {
                    Event::Failed(failed) => (Some("failed"), failed.message.clone()),
                    Event::Accept(refused) => (Some("rejected"), refused.reason.clone()),
                    _ => (Some("ok"), String::new()),
                };
                if let Some(output) = entry.output.take() {
                    entry.tail = tails(&output.lock().expect("output lock"));
                }
            }
            let mut event = events.message(event);
            if !unit {
                let output = output.and_then(|output| {
                    let output = output.lock().expect("output lock");
                    event.output_bytes = Some(output.sent.iter().sum());
                    output
                        .whole()
                        .then(|| output.events(&task_job_id, &event.attempt_id))
                });
                // Kept before sending: the connection may be gone already.
                finished::keep(&finished, event.clone(), output).await;
            }
            let _ = events.queue.send(event).await;
        });
        self.running.insert(
            job_id,
            RunningJob {
                cancel: Some(cancel_tx),
                handle,
                attempt_id: submit.attempt_id,
                unit,
                frozen: false,
                held,
            },
        );
    }

    /// Phase 5d: freezes or thaws one job for the Master. Units are never
    /// frozen (the Master does not ask).
    fn freeze(&mut self, job_id: &str, frozen: bool) {
        let Some(job) = self.running.get_mut(job_id).filter(|job| !job.unit) else {
            return;
        };
        let result = match &self.policy.cgroups {
            Some(cgroups) => cgroups
                .set_job_frozen(job_id, frozen)
                .map_err(|error| format!("{error:#}")),
            None => Err("this Worker runs jobs without cgroups".to_owned()),
        };
        match result {
            Ok(()) => {
                job.frozen = frozen;
                job.held.send_replace(*self.paused.borrow() || frozen);
                if frozen {
                    say!(
                        "{}",
                        fusion_i18n::t!(
                            "Froze job {job_id} for a higher-priority job.",
                            "Trabajo {job_id} congelado para dejar sitio a uno más prioritario."
                        )
                    );
                } else {
                    say!(
                        "{}",
                        fusion_i18n::t!("Thawed job {job_id}.", "Trabajo {job_id} descongelado.")
                    );
                }
            }
            Err(why) => say_err!(
                "{}",
                fusion_i18n::t!(
                    "Could not freeze or thaw job {job_id}: {why}",
                    "No se pudo congelar o descongelar el trabajo {job_id}: {why}"
                )
            ),
        }
    }

    fn cancel(&mut self, cancel: JobCancel) {
        // Meant for an earlier attempt, which this Worker told it still had.
        if self
            .running
            .get(&cancel.job_id)
            .is_some_and(|job| !cancel.attempt_id.is_empty() && cancel.attempt_id != job.attempt_id)
        {
            return;
        }
        if self
            .running
            .get(&cancel.job_id)
            .is_some_and(|job| job.frozen)
        {
            // A frozen job cannot react to SIGTERM.
            self.freeze(&cancel.job_id, false);
        }
        if let Some(job) = self.running.get_mut(&cancel.job_id) {
            if let Some(sender) = job.cancel.take() {
                say!(
                    "{}",
                    fusion_i18n::t!(
                        "Cancelling job {}.",
                        "Cancelando el trabajo {}.",
                        cancel.job_id
                    )
                );
                let reason = if cancel.reason.is_empty() {
                    fusion_i18n::t!("cancelled by the Master", "cancelado por el Master")
                } else {
                    cancel.reason
                };
                let _ = sender.send(reason);
            }
        }
    }

    /// Cancels every running job and waits for them to stop. Used when the
    /// Worker shuts down or loses the Master, so no process is orphaned.
    /// `told`: when it was told to stop.
    pub async fn shutdown(&mut self, reason: &str, told: Instant) {
        let ids: Vec<String> = self.running.keys().cloned().collect();
        self.stop(&ids, reason).await;
        self.finished
            .lock()
            .expect("finished lock")
            .forget_just_ended(told);
    }
}

impl Drop for Executor {
    fn drop(&mut self) {
        // Aborting drops the task's ProcessGroupGuard, which kills the group.
        for job in self.running.values() {
            job.handle.abort();
        }
    }
}

/// Kills the whole process group when dropped, including on task abort.
struct ProcessGroupGuard(Option<Pid>);

impl ProcessGroupGuard {
    fn signal(&self, signal: Signal) {
        if let Some(pgid) = self.0 {
            let _ = killpg(pgid, signal);
        }
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        self.signal(Signal::SIGKILL);
    }
}

/// Kills everything in the job cgroup and removes it when dropped, including
/// on task abort. Runs after the process group guard.
pub(crate) struct CgroupGuard(pub(crate) Option<JobCgroup>);

impl CgroupGuard {
    fn kill_all(&self) {
        if let Some(cgroup) = &self.0 {
            cgroup.kill_all();
        }
    }
}

impl Drop for CgroupGuard {
    fn drop(&mut self) {
        if let Some(cgroup) = self.0.take() {
            cgroup.kill_all();
            if let Err(error) = cgroup.remove(Duration::from_secs(2)) {
                say_err!(
                    "{}",
                    fusion_i18n::t!(
                        "Could not remove job cgroup: {error:#}",
                        "No se pudo borrar el cgroup del trabajo: {error:#}"
                    )
                );
            }
        }
    }
}

/// Only limits a controller is actually enforcing are reported.
fn has_requirements(requirements: &JobRequirements) -> bool {
    requirements.min_logical_cpus.is_some()
        || requirements.min_available_memory_bytes.is_some()
        || !requirements.architectures.is_empty()
}

/// Refuses the job, naming the first requirement this host does not meet.
fn check_requirements(requirements: &JobRequirements, host: &HostFacts) -> Result<(), String> {
    if !requirements.architectures.is_empty()
        && !requirements
            .architectures
            .iter()
            .any(|architecture| *architecture == host.architecture)
    {
        return Err(fusion_i18n::t!(
            "requirement not met: architecture must be {}; this Worker is {}",
            "requisito no cumplido: la arquitectura tiene que ser {}; este Worker es {}",
            requirements
                .architectures
                .join(&fusion_i18n::t!(" or ", " o ")),
            host.architecture
        ));
    }
    if let Some(cpus) = requirements.min_logical_cpus {
        if host.logical_threads < cpus {
            return Err(fusion_i18n::t!(
                "requirement not met: at least {cpus} logical CPUs; this Worker has {}",
                "requisito no cumplido: al menos {cpus} CPU lógicas; este Worker tiene {}",
                host.logical_threads
            ));
        }
    }
    if let Some(memory) = requirements.min_available_memory_bytes {
        if host.available_memory_bytes < memory {
            return Err(fusion_i18n::t!(
                "requirement not met: at least {} of available memory; this Worker has {} \
                 available now",
                "requisito no cumplido: al menos {} de memoria disponible; este Worker tiene {} \
                 disponibles ahora",
                format_bytes(memory),
                format_bytes(host.available_memory_bytes)
            ));
        }
    }
    Ok(())
}

fn requested_limits(submit: &JobSubmit) -> Limits {
    submit.limits.map_or_else(Limits::default, |limits| Limits {
        memory_max_bytes: limits.memory_max_bytes,
        cpu_millicores: limits.cpu_millicores,
        pids_max: limits.pids_max,
    })
}

/// The first limit asked for that this Worker does not apply, and why.
fn refused_limit(
    requested: &Limits,
    applied: Enforceable,
    why_none: Option<&str>,
) -> Option<String> {
    let what = if requested.memory_max_bytes.is_some() && !applied.memory {
        fusion_i18n::t!("memory", "memoria")
    } else if requested.cpu_millicores.is_some() && !applied.cpu {
        "CPU".to_owned()
    } else if requested.pids_max.is_some() && !applied.pids {
        fusion_i18n::t!("process", "procesos")
    } else {
        return None;
    };
    let why = why_none.map_or_else(
        || {
            fusion_i18n::t!(
                "its controller is not delegated, or its test did not pass (see fusion doctor)",
                "su controlador no está delegado o su prueba no pasó (mira fusion doctor)"
            )
        },
        str::to_owned,
    );
    Some(fusion_i18n::t!(
        "the job asks for a {what} limit and this Worker cannot apply it: {why}",
        "el trabajo pide límite de {what} y este Worker no puede aplicarlo: {why}"
    ))
}

fn enforced_limits(limits: &Limits, controllers: Controllers) -> Limits {
    Limits {
        memory_max_bytes: limits.memory_max_bytes.filter(|_| controllers.memory),
        cpu_millicores: limits.cpu_millicores.filter(|_| controllers.cpu),
        pids_max: limits.pids_max.filter(|_| controllers.pids),
    }
}

fn describe_limits(limits: &Limits, controllers: Controllers) -> String {
    if controllers == Controllers::default() {
        return fusion_i18n::t!(
            "no limits: cgroups unavailable",
            "sin límites: no hay cgroups"
        );
    }
    let limits = enforced_limits(limits, controllers);
    let free = || fusion_i18n::t!("not limited", "sin límite");
    fusion_i18n::t!(
        "memory {}, CPU {}, processes {}",
        "memoria {}, CPU {}, procesos {}",
        limits.memory_max_bytes.map_or_else(free, format_bytes),
        limits
            .cpu_millicores
            .map_or_else(free, fusion_resources::format_cpus),
        limits.pids_max.map_or_else(free, |pids| pids.to_string()),
    )
}

/// SHA-256 of a file, in hex.
async fn sha256_file(path: &Path) -> Option<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use sha2::Digest;
        use std::io::Read;
        let mut file = std::fs::File::open(path).ok()?;
        let mut hash = sha2::Sha256::new();
        let mut buffer = vec![0; 1 << 16];
        loop {
            let read = file.read(&mut buffer).ok()?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
        }
        Some(fusion_build::compiler::hex(&hash.finalize()))
    })
    .await
    .ok()
    .flatten()
}

/// Adds to the sandbox arguments what the job's private network needs:
/// its own root with the right to set up its interface (only inside its
/// namespaces), /dev/net/tun, this binary as [`crate::net::NET_SHIM_ARG`]
/// and the socket it hands the interface over. Returns its membership.
fn join_network(
    network: &Network,
    work_dir: &Path,
    wrapped: &mut Vec<OsString>,
) -> anyhow::Result<crate::net::Member> {
    use crate::net::{NET_SHIM_ARG, SHIM, SOCKET};
    use anyhow::Context as _;
    let address = network.address.as_str();
    let (ip, _) = crate::net::parse_address(address).context("invalid address")?;
    let (hosts, names) = crate::net::hosts_file(&network.hosts);
    let hosts_path = work_dir.join("hosts");
    std::fs::write(&hosts_path, hosts).context("writing its hosts file")?;
    let socket = work_dir.join("net.sock");
    let listener = tokio::net::UnixListener::bind(&socket).context("opening its socket")?;
    let data_dir = work_dir
        .parent()
        .and_then(Path::parent)
        .context("the job folder is not in a data folder")?;
    let binary = crate::net::shim_binary(data_dir).context("copying the Fusion binary")?;
    let end = wrapped.pop();
    wrapped.extend(
        [
            "--uid",
            "0",
            "--gid",
            "0",
            "--cap-add",
            "CAP_NET_ADMIN",
            "--dev-bind",
            "/dev/net/tun",
            "/dev/net/tun",
            "--setenv",
            "FUSION_NET_ADDRESS",
            address,
            "--setenv",
            "FUSION_NAME",
            &network.name,
            "--setenv",
            "FUSION_PEERS",
            &names.join(" "),
            "--setenv",
            crate::net::WAIT_FOR,
            &network.wait_for.join(" "),
        ]
        .map(OsString::from),
    );
    // Its name as the machine's (MPI tells nodes apart by it).
    if names.contains(&network.name) {
        wrapped.extend(["--hostname", network.name.as_str()].map(OsString::from));
    }
    for (from, to) in [
        (binary, PathBuf::from(SHIM)),
        (hosts_path, PathBuf::from("/etc/hosts")),
    ] {
        wrapped.extend(["--ro-bind".into(), from.into(), to.into()]);
    }
    wrapped.extend(["--bind".into(), socket.into(), OsString::from(SOCKET)]);
    wrapped.extend(end);
    wrapped.extend([SHIM, NET_SHIM_ARG, SOCKET, address].map(OsString::from));
    Ok(network.net.attach(network.run.clone(), ip, listener))
}

async fn run_job(
    job_id: &str,
    prepared: PreparedJob,
    work_dir: &Path,
    mut cancel: oneshot::Receiver<String>,
    events: &Events,
) -> Event {
    let PreparedJob {
        registry,
        job_type,
        program,
        args,
        compile,
        files,
        sandbox,
        read_only,
        environment,
        network,
        timeout,
        limits,
        cgroup,
        controllers,
        version,
        paused,
        output,
        threads,
        library_threads,
        outputs,
    } = prepared;
    // Alfa 1b: its place in its private network, while it runs.
    let mut _member = None;
    let enforced = cgroup.is_some();
    let reported = enforced_limits(&limits, controllers);
    let cgroup = CgroupGuard(cgroup);
    // Empty: nothing from an earlier attempt of this job (R3).
    let _ = tokio::fs::remove_dir_all(work_dir).await;
    if let Err(error) = tokio::fs::create_dir_all(work_dir).await {
        return failed(
            job_id,
            JobFailureKind::Error,
            format!("creating job directory: {error}"),
            None,
        );
    }
    // Alfa 1a: its input files first. Downloading can be cancelled and is
    // bounded, and does not count against the job's own timeout.
    if let Some((transfer, inputs)) = &files {
        tokio::select! {
            staged = artifacts::stage(transfer, inputs, work_dir, sandbox.is_some()) => if let Err(error) = staged {
                return failed(
                    job_id,
                    JobFailureKind::Error,
                    format!("preparing the job's files: {error:#}"),
                    None,
                );
            },
            reason = &mut cancel => return failed(
                job_id,
                JobFailureKind::Cancelled,
                reason.unwrap_or_else(|_| fusion_i18n::t!("Worker is shutting down", "el Worker se está apagando")),
                None,
            ),
            () = tokio::time::sleep(FILES_TIMEOUT) => return failed(
                job_id,
                JobFailureKind::Timeout,
                fusion_i18n::t!(
                    "downloading the job's files took more than {} min",
                    "descargar los archivos del trabajo tardó más de {} min",
                    FILES_TIMEOUT.as_secs() / 60
                ),
                None,
            ),
        }
    }
    // A compilation unit: its package and input, then the sandbox command.
    // Downloading the package the first time can be cancelled and is
    // bounded too, not only the compiler run.
    let (program, args, tree_millis) = match &compile {
        Some((context, unit)) => tokio::select! {
            staged = compile::stage(context, unit, work_dir) => match staged {
                Ok(compile::Staged::Run(program, args, tree_millis)) => (program, args, tree_millis),
                // Not a failure of this Worker: the client preprocesses it.
                Ok(compile::Staged::Unusable(reason)) => {
                    return Event::Complete(JobComplete {
                        job_id: job_id.to_owned(),
                        exit_code: 0,
                        finished_unix_ms: now_unix_ms(),
                        tree: Some(fusion_proto::v1::TreeResult {
                            unusable: reason,
                            ..Default::default()
                        }),
                        ..JobComplete::default()
                    });
                }
                Err(message) => return failed(job_id, JobFailureKind::Error, message, None),
            },
            reason = &mut cancel => return failed(
                job_id,
                JobFailureKind::Cancelled,
                reason.unwrap_or_else(|_| fusion_i18n::t!("Worker is shutting down", "el Worker se está apagando")),
                None,
            ),
            () = tokio::time::sleep(STAGE_TIMEOUT) => return failed(
                job_id,
                JobFailureKind::Timeout,
                fusion_i18n::t!(
                    "preparing the unit (downloading its compiler) took more than {} s",
                    "preparar la unidad (descargar su compilador) tardó más de {} s",
                    STAGE_TIMEOUT.as_secs()
                ),
                None,
            ),
        },
        None => (program, args, 0),
    };
    // In a sandbox: the same program, inside bubblewrap. Its real path, so
    // that a link into a hidden folder still works there; in/ and out/
    // exist even for a job without files (they are mounted).
    let (program, args, launched) = match &sandbox {
        Some(bwrap) => {
            for dir in ["in", "out"] {
                if let Err(error) = tokio::fs::create_dir_all(work_dir.join(dir)).await {
                    return failed(
                        job_id,
                        JobFailureKind::Error,
                        format!("creating the job's {dir}/ folder: {error}"),
                        None,
                    );
                }
            }
            // FCC: what it runs with is what the Master counts on.
            let (types, kind) = (Arc::clone(&registry), job_type.clone());
            let counted_on = environment.clone();
            let changed =
                tokio::task::spawn_blocking(move || types.other_environment(&kind, &counted_on))
                    .await
                    .unwrap_or_else(|error| Some(error.to_string()));
            if let Some(reason) = changed {
                return Event::Accept(JobAccept {
                    job_id: job_id.to_owned(),
                    accepted: false,
                    reason,
                    retry_later: true,
                });
            }
            let closed_root = registry.closed_root(&job_type);
            if closed_root.is_some() && network.is_some() {
                return failed(
                    job_id,
                    JobFailureKind::Error,
                    fusion_i18n::t!(
                        "{job_type:?} has a closed root, which has nothing for a private network",
                        "{job_type:?} tiene la raíz cerrada, que no lleva nada para una red privada"
                    ),
                    None,
                );
            }
            let (mut wrapped, called) = crate::sandbox::wrap(
                &program,
                work_dir,
                job_id,
                &threads,
                &library_threads,
                &read_only,
                closed_root.as_deref(),
            );
            if let Some(network) = &network {
                match join_network(network, work_dir, &mut wrapped) {
                    Ok(member) => _member = Some(member),
                    Err(error) => {
                        return failed(
                            job_id,
                            JobFailureKind::Error,
                            format!("setting up its private network: {error:#}"),
                            None,
                        );
                    }
                }
            }
            // Phase 7.0: this job's own sandbox, looked at before it runs.
            let (checked, with) = (wrapped.clone(), bwrap.clone());
            let data_dir = work_dir.parent().and_then(Path::parent).map(Path::to_owned);
            let verdict = tokio::task::spawn_blocking(move || {
                let data_dir = data_dir.ok_or("the job folder is not in a data folder")?;
                let binary =
                    crate::net::shim_binary(&data_dir).map_err(|error| error.to_string())?;
                crate::isolation::inspect(&binary, &with, &checked)
            })
            .await
            .unwrap_or_else(|error| Err(error.to_string()));
            // Not looked at (a busy machine) is not the same as open.
            let looked = verdict.is_ok();
            let verdict = crate::isolation::verdict(verdict).map(drop);
            registry.checked(
                network.is_none().then_some(job_type.as_str()),
                looked,
                &verdict,
            );
            // This Worker's problem, not the job's: it waits for another one
            // without using an attempt.
            if let Err(why) = verdict {
                return Event::Accept(JobAccept {
                    job_id: job_id.to_owned(),
                    accepted: false,
                    reason: registry.coded(&job_type, why),
                    retry_later: true,
                });
            }
            wrapped.push(called.into_os_string());
            wrapped.extend(args);
            (program, wrapped, bwrap.clone())
        }
        None => (program.clone(), args, program),
    };
    // With a cgroup, start through the Worker binary itself: the shim joins
    // the job cgroup and then execs the program, so not even the first
    // instruction of the job runs outside its limits.
    let mut command = match &cgroup.0 {
        Some(job_cgroup) => {
            let mut command = tokio::process::Command::new("/proc/self/exe");
            command
                .arg(JOB_EXEC_SHIM_ARG)
                .arg(job_cgroup.procs_file())
                .arg(&launched);
            command
        }
        None => tokio::process::Command::new(&launched),
    };
    command
        .args(&args)
        .current_dir(work_dir)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .env("FUSION_JOB_ID", job_id)
        .envs(crate::sandbox::THREAD_VARS.iter().map(|var| {
            (
                var,
                crate::sandbox::thread_value(var, &threads, &library_threads),
            )
        }))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    if sandbox.is_some() || compile.is_some() {
        crate::isolation::own_keyring(command.as_std_mut());
    }
    // What processes the job, recorded with it (D2). Not for units: they
    // are not kept in the Master's job history.
    let program_sha256 = if compile.is_none() {
        sha256_file(&program).await.unwrap_or_default()
    } else {
        String::new()
    };
    let started = std::time::Instant::now();
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return failed(
                job_id,
                JobFailureKind::Error,
                format!("starting {}: {error}", program.display()),
                None,
            );
        }
    };
    let group = ProcessGroupGuard(
        child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .map(Pid::from_raw),
    );
    events
        .send(Event::Start(JobStart {
            job_id: job_id.to_owned(),
            started_unix_ms: now_unix_ms(),
            effective_limits: Some(JobLimits {
                cpu_millicores: reported.cpu_millicores,
                memory_max_bytes: reported.memory_max_bytes,
                pids_max: reported.pids_max,
            }),
            limits_enforced: enforced,
            worker_version: fusion_network::protocol::SOFTWARE_VERSION.to_owned(),
            job_type_version: version.unwrap_or_default(),
            program_sha256,
        }))
        .await;

    // Jobs stream their output; a compiler's messages come with the result.
    let mut readers = Vec::new();
    let mut captured = Vec::new();
    let (ended_tx, ended) = tokio::sync::watch::channel(false);
    for (stream, reader) in [
        (
            OutputStream::Stdout,
            child
                .stdout
                .take()
                .map(|out| Box::new(out) as Box<dyn AsyncRead + Unpin + Send>),
        ),
        (
            OutputStream::Stderr,
            child
                .stderr
                .take()
                .map(|err| Box::new(err) as Box<dyn AsyncRead + Unpin + Send>),
        ),
    ] {
        let Some(reader) = reader else { continue };
        if compile.is_some() {
            captured.push(tokio::spawn(read_bounded(reader, compile::MAX_DIAGNOSTICS)));
        } else {
            readers.push(tokio::spawn(forward_output(
                job_id.to_owned(),
                stream,
                reader,
                events.clone(),
                output.clone(),
                ended.clone(),
            )));
        }
    }

    enum Ending {
        Outside,
        Exited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled(String),
    }
    // Alfa 1a: results go to the Master as they appear, not all at the end.
    let sent = artifacts::Sent::default();
    let early = files.as_ref().map(|(transfer, _)| {
        tokio::spawn(artifacts::send_early(
            transfer.clone(),
            job_id.to_owned(),
            work_dir.to_owned(),
            sent.clone(),
        ))
    });
    // FCM A1: how many of its threads want a CPU at once, every 2 s. Only
    // where the Master uses it: not for units, nor without a CPU limit.
    let busy = cgroup
        .0
        .as_ref()
        .filter(|_| compile.is_none() && reported.cpu_millicores.is_some())
        .map(|job_cgroup| tokio::spawn(busy_threads(job_cgroup.path().to_owned(), ended.clone())));
    let ending = tokio::select! {
        status = child.wait() => Ending::Exited(status),
        () = outside(group.0, cgroup.0.as_ref()) => Ending::Outside,
        () = active_sleep(timeout, paused) => Ending::TimedOut,
        reason = &mut cancel => Ending::Cancelled(
            reason.unwrap_or_else(|_| fusion_i18n::t!("Worker is shutting down", "el Worker se está apagando"))
        ),
    };
    let ending = match ending {
        Ending::Exited(status) => Ending::Exited(status),
        other => {
            group.signal(Signal::SIGTERM);
            if tokio::time::timeout(TERMINATE_GRACE, child.wait())
                .await
                .is_err()
            {
                group.signal(Signal::SIGKILL);
                cgroup.kill_all();
                let _ = child.wait().await;
            }
            other
        }
    };
    if let Some(early) = early {
        early.abort();
        let _ = early.await;
    }
    // Remove any processes the job left behind, in its group and cgroup.
    drop(group);
    cgroup.kill_all();
    // Readers stop reading 2 s after the end, but never drop a chunk they
    // already read: sending waits for the Master, like the final event does.
    let _ = ended_tx.send(true);
    let busy = match busy {
        Some(sampler) => sampler.await.unwrap_or(0),
        None => 0,
    };
    for reader in readers {
        let _ = reader.await;
    }
    let run_millis = u64::try_from(started.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .saturating_add(tree_millis);
    let mut diagnostics = Vec::new();
    for reader in captured {
        if let Ok(Ok(text)) = tokio::time::timeout(Duration::from_secs(2), reader).await {
            diagnostics.extend_from_slice(&text);
        }
    }
    let oom_killed = cgroup.0.as_ref().is_some_and(JobCgroup::oom_killed);
    let peak = cgroup.0.as_ref().and_then(JobCgroup::memory_peak);
    let cpu_usec = cgroup.0.as_ref().and_then(JobCgroup::cpu_usec);
    if let Some(peak) = peak {
        say!(
            "{}",
            fusion_i18n::t!(
                "Job {job_id} memory peak: {}",
                "Trabajo {job_id}: pico de memoria {}",
                format_bytes(peak)
            )
        );
    }
    // Remove the empty cgroup off the async threads.
    let _ = tokio::task::spawn_blocking(move || drop(cgroup)).await;

    let event = match ending {
        Ending::Outside => {
            let why = Finding::new("L4", "").explain();
            if compile.is_none() {
                registry.checked(Some(&job_type), true, &Err(why.clone()));
            }
            failed(job_id, JobFailureKind::Error, why, None)
        }
        Ending::TimedOut => failed(
            job_id,
            JobFailureKind::Timeout,
            format!("timed out after {} s", timeout.as_secs()),
            None,
        ),
        Ending::Cancelled(reason) => failed(job_id, JobFailureKind::Cancelled, reason, None),
        Ending::Exited(_) if oom_killed => failed(
            job_id,
            JobFailureKind::MemoryLimit,
            fusion_i18n::t!(
                "stopped by the kernel: exceeded its memory limit of {}",
                "parado por el núcleo: pasó su límite de memoria de {}",
                limits
                    .memory_max_bytes
                    .map_or_else(|| fusion_i18n::t!("unknown", "desconocido"), format_bytes)
            ),
            None,
        ),
        Ending::Exited(Err(error)) => failed(
            job_id,
            JobFailureKind::Error,
            format!("waiting for the job: {error}"),
            None,
        ),
        Ending::Exited(Ok(status)) => match (status.code(), status.signal()) {
            (Some(0), _) if compile.is_some() => match compile::collect(work_dir).await {
                Ok((object_zstd, tree)) => Event::Complete(JobComplete {
                    job_id: job_id.to_owned(),
                    exit_code: 0,
                    finished_unix_ms: now_unix_ms(),
                    object_zstd,
                    diagnostics: std::mem::take(&mut diagnostics),
                    run_millis,
                    tree,
                    ..JobComplete::default()
                }),
                Err(message) => failed(job_id, JobFailureKind::Error, message, None),
            },
            (Some(0), _) => match &files {
                // Its results count only once they are all on the Master.
                Some((transfer, _)) => {
                    let environment_changed = !environment.is_empty() && {
                        let (types, kind) = (Arc::clone(&registry), job_type.clone());
                        tokio::task::spawn_blocking(move || {
                            types.other_environment(&kind, &environment).is_some()
                        })
                        .await
                        .unwrap_or(true)
                    };
                    match artifacts::collect(transfer, job_id, work_dir, &sent, outputs).await {
                        Ok(outputs) => Event::Complete(JobComplete {
                            job_id: job_id.to_owned(),
                            exit_code: 0,
                            finished_unix_ms: now_unix_ms(),
                            outputs,
                            environment_changed,
                            ..JobComplete::default()
                        }),
                        Err(error) => failed(
                            job_id,
                            JobFailureKind::Error,
                            match error.downcast_ref::<fusion_build::sheet::Refused>() {
                                Some(refused) => refused.to_string(),
                                None => format!("sending the job's results: {error:#}"),
                            },
                            None,
                        ),
                    }
                }
                None => Event::Complete(JobComplete {
                    job_id: job_id.to_owned(),
                    exit_code: 0,
                    finished_unix_ms: now_unix_ms(),
                    ..JobComplete::default()
                }),
            },
            (Some(code), _) => failed(
                job_id,
                JobFailureKind::NonzeroExit,
                format!("exited with code {code}"),
                Some(code),
            ),
            (None, Some(signal)) => failed(
                job_id,
                JobFailureKind::Killed,
                format!("killed by signal {signal}"),
                None,
            ),
            (None, None) => failed(
                job_id,
                JobFailureKind::Error,
                fusion_i18n::t!(
                    "ended without an exit status",
                    "terminó sin código de salida"
                ),
                None,
            ),
        },
    };
    // The compiler's messages explain a failed unit.
    let mut event = match event {
        Event::Failed(mut failure) if compile.is_some() => {
            failure.diagnostics = diagnostics;
            Event::Failed(failure)
        }
        other => other,
    };
    // E2: what it really used.
    match &mut event {
        Event::Complete(done) => {
            done.cpu_usec = cpu_usec.unwrap_or(0);
            done.memory_peak_bytes = peak.unwrap_or(0);
            done.busy_threads = busy;
        }
        Event::Failed(failure) => {
            failure.cpu_usec = cpu_usec.unwrap_or(0);
            failure.memory_peak_bytes = peak.unwrap_or(0);
            failure.busy_threads = busy;
        }
        _ => {}
    }
    event
}

/// Ends only if the job was never inside its cgroup after 5 s, seen from
/// outside: its launcher goes in before starting it, but a busy machine may
/// take a while to run the launcher. Not being able to look is not that.
async fn outside(pid: Option<Pid>, cgroup: Option<&JobCgroup>) {
    if let (Some(pid), Some(cgroup)) = (pid, cgroup) {
        let pid = pid.as_raw().unsigned_abs();
        let started = Instant::now();
        // CPU time used there: it was inside, and moved itself elsewhere, as
        // Flatpak and Snap programs do.
        while fusion_resources::in_cgroup(pid, cgroup.path()) == Some(false)
            && cgroup.cpu_usec() == Some(0)
        {
            if started.elapsed() >= Duration::from_secs(5) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    std::future::pending().await
}

/// FCM A1: the median of how many threads of the cgroup at `dir` wanted a
/// CPU at once, sampled every 2 s until `ended`; samples with none (paused,
/// or waiting for input) do not count. 0: unknown (it ended before one).
async fn busy_threads(dir: std::path::PathBuf, mut ended: watch::Receiver<bool>) -> u32 {
    const EVERY: Duration = Duration::from_secs(2);
    let dir = Arc::new(dir);
    // The job has just started: its threads count from 0.
    let mut before = (Instant::now(), HashMap::new());
    let mut samples = Vec::new();
    loop {
        // One read of /proc per thread: off the async threads, and the end
        // of the job does not wait for it.
        let read = async {
            tokio::time::sleep(EVERY).await;
            let dir = Arc::clone(&dir);
            tokio::task::spawn_blocking(move || {
                (Instant::now(), fusion_resources::thread_cpu_ns(&dir))
            })
            .await
        };
        let now = tokio::select! {
            Ok(now) = read => now,
            _ = ended.wait_for(|ended| *ended) => break,
        };
        // The real time between reads: a busy machine wakes up late.
        let busy = fusion_resources::busy_threads(&before.1, &now.1, now.0 - before.0);
        if busy > 0 {
            samples.push(busy);
        }
        before = now;
    }
    samples.sort_unstable();
    samples.get(samples.len() / 2).copied().unwrap_or(0)
}

/// Sleeps for `total`, not counting the time spent paused.
async fn active_sleep(total: Duration, mut paused: watch::Receiver<bool>) {
    let mut left = total;
    loop {
        if *paused.borrow_and_update() {
            if paused.changed().await.is_err() {
                // The Executor is gone: nobody resumes it.
                std::future::pending::<()>().await;
            }
            continue;
        }
        let started = Instant::now();
        tokio::select! {
            () = tokio::time::sleep(left) => return,
            changed = paused.changed() => {
                left = left.saturating_sub(started.elapsed());
                if changed.is_err() {
                    tokio::time::sleep(left).await;
                    return;
                }
            }
        }
    }
}

async fn read_bounded(mut reader: impl AsyncRead + Unpin, limit: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buffer = vec![0_u8; OUTPUT_CHUNK_BYTES];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let room = limit.saturating_sub(out.len());
                out.extend_from_slice(&buffer[..read.min(room)]);
            }
        }
    }
    out
}

async fn forward_output(
    job_id: String,
    stream: OutputStream,
    mut reader: impl AsyncRead + Unpin,
    events: Events,
    output: Option<SharedOutput>,
    mut ended: tokio::sync::watch::Receiver<bool>,
) {
    let index = usize::from(stream == OutputStream::Stderr);
    let mut buffer = vec![0_u8; OUTPUT_CHUNK_BYTES];
    // Processes that escaped the job may keep the pipe open forever.
    let deadline = async {
        let _ = ended.wait_for(|ended| *ended).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    };
    tokio::pin!(deadline);
    loop {
        let read = tokio::select! {
            read = reader.read(&mut buffer) => read,
            () = &mut deadline => break,
        };
        match read {
            Ok(0) | Err(_) => break,
            Ok(mut read) => {
                // What is already in the pipe goes in the same event (a
                // program writing 4 KiB at a time made 2048 events for
                // 8 MiB); nothing waits for more.
                while read < buffer.len() {
                    match tokio::time::timeout(Duration::ZERO, reader.read(&mut buffer[read..]))
                        .await
                    {
                        Ok(Ok(more)) if more > 0 => read += more,
                        _ => break,
                    }
                }
                events
                    .send(Event::Progress(JobProgress {
                        job_id: job_id.clone(),
                        stream: stream as i32,
                        data: buffer[..read].to_vec(),
                        offset: output.as_ref().map(|output| {
                            let mut output = output.lock().expect("output lock");
                            let offset = output.sent[index];
                            output.sent[index] += read as u64;
                            let kept = &mut output.kept[index];
                            let room = KEEP_OUTPUT_BYTES.saturating_sub(kept.len());
                            kept.extend_from_slice(&buffer[..read.min(room)]);
                            offset
                        }),
                    }))
                    .await;
            }
        }
    }
}

fn failed(job_id: &str, kind: JobFailureKind, message: String, exit_code: Option<i32>) -> Event {
    Event::Failed(JobFailed {
        job_id: job_id.to_owned(),
        kind: kind as i32,
        message,
        exit_code,
        finished_unix_ms: now_unix_ms(),
        ..JobFailed::default()
    })
}

/// Where the events of one sending of a job go.
#[derive(Clone)]
struct Events {
    queue: mpsc::Sender<WorkerJobEvent>,
    attempt_id: String,
}

impl Events {
    fn message(&self, event: Event) -> WorkerJobEvent {
        WorkerJobEvent {
            event: Some(event),
            attempt_id: self.attempt_id.clone(),
            ..WorkerJobEvent::default()
        }
    }

    async fn send(&self, event: Event) {
        // While the Master is unreachable this waits (the channel is full),
        // and the job's output waits with it.
        let _ = self.queue.send(self.message(event)).await;
    }
}

pub(crate) fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn collect_until_terminal(
        events: &mut mpsc::Receiver<WorkerJobEvent>,
    ) -> (Vec<Event>, Event) {
        let mut seen = Vec::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .expect("job should report within 20 s")
                .expect("event channel open")
                .event
                .expect("event set");
            match event {
                Event::Complete(_) | Event::Failed(_) => return (seen, event),
                other => seen.push(other),
            }
        }
    }

    fn submit(job_id: &str, job_type: &str, args: &[&str], timeout_secs: u64) -> MasterJobCommand {
        MasterJobCommand {
            command: Some(Command::Submit(JobSubmit {
                job_id: job_id.to_owned(),
                job_type: job_type.to_owned(),
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                timeout_secs,
                limits: None,
                requirements: None,
                compile: None,
                timeout_default: false,
                inputs: Vec::new(),
                run_id: String::new(),
                net_address: String::new(),
                member_name: String::new(),
                hosts: Vec::new(),
                wait_for: Vec::new(),
                attempt_id: String::new(),
                sheet: String::new(),
                environment: String::new(),
            })),
        }
    }

    fn test_budget() -> Budget {
        Budget {
            memory_max_bytes: 1 << 30,
            cpu_millicores: 2000,
            pids_max: 128,
        }
    }

    fn executor(dir: &Path, registry: JobRegistry) -> (Executor, mpsc::Receiver<WorkerJobEvent>) {
        executor_with_policy(dir, registry, ExecutionPolicy::unlimited(test_budget()))
    }

    fn executor_with_policy(
        dir: &Path,
        registry: JobRegistry,
        policy: ExecutionPolicy,
    ) -> (Executor, mpsc::Receiver<WorkerJobEvent>) {
        let (tx, rx) = mpsc::channel(64);
        (
            Executor::new(Arc::new(registry), tx, dir.to_path_buf(), Arc::new(policy)),
            rx,
        )
    }

    async fn first_event(events: &mut mpsc::Receiver<WorkerJobEvent>) -> Event {
        events.recv().await.expect("event").event.expect("set")
    }

    /// R3: an attempt never sees the files of an earlier one, and what a
    /// Worker that stopped abruptly left behind is deleted at start. The
    /// start also says what processed the job (D2).
    #[tokio::test]
    async fn the_timeout_does_not_count_while_paused() {
        let (paused, receiver) = watch::channel(false);
        let started = Instant::now();
        let sleeping = tokio::spawn(active_sleep(Duration::from_millis(400), receiver));
        tokio::time::sleep(Duration::from_millis(100)).await;
        paused.send_replace(true);
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(!sleeping.is_finished(), "the timeout ran out while paused");
        paused.send_replace(false);
        sleeping.await.expect("sleep");
        let elapsed = started.elapsed();
        // 100 ms before the pause, 600 paused, 300 after it.
        assert!(elapsed >= Duration::from_millis(1000), "{elapsed:?}");
        assert!(elapsed < Duration::from_millis(1600), "{elapsed:?}");
    }

    /// The pause and the owner's use of the CPU hold the Worker each on
    /// its own: it goes on only when neither does.
    #[tokio::test]
    async fn the_owner_s_pause_and_busy_cpu_hold_it_until_both_end() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = JobRegistry::from_json("{}").expect("registry");
        let (mut executor, _events) = executor(dir.path(), registry);
        let held = executor.paused();
        executor.set_busy(true).await;
        assert!(*held.borrow());
        assert!(executor.set_paused(true).await.starts_with("Paused"));
        executor.set_busy(false).await;
        assert!(*held.borrow(), "still paused");
        let told = executor.set_paused(false).await;
        assert!(!*held.borrow(), "{told}");
        executor.set_busy(true).await;
        executor.set_paused(true).await;
        let told = executor.set_paused(false).await;
        assert!(told.contains("stay frozen"), "{told}");
        assert!(*held.borrow());
        executor.set_busy(false).await;
        assert!(!*held.borrow());
    }

    #[tokio::test]
    async fn every_attempt_starts_in_an_empty_directory() {
        let Ok(ls) = fusion_build::compiler::resolve(std::ffi::OsStr::new("ls")) else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = JobRegistry::from_json(&format!(
            r#"{{ "list": {{ "program": "{}", "version": "3" }} }}"#,
            ls.display()
        ))
        .expect("registry");
        let (mut executor, mut events) = executor(dir.path(), registry);
        let job_id = uuid::Uuid::new_v4().to_string();
        let stale = dir.path().join(&job_id);
        std::fs::create_dir_all(&stale).expect("stale dir");
        std::fs::write(stale.join("half-written.out"), b"x").expect("stale file");
        executor.handle(submit(&job_id, "list", &[], 10)).await;
        let (seen, last) = collect_until_terminal(&mut events).await;
        assert!(matches!(last, Event::Complete(_)), "{last:?}");
        let output: Vec<u8> = seen
            .iter()
            .filter_map(|event| match event {
                Event::Progress(progress) => Some(progress.data.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert!(
            !String::from_utf8_lossy(&output).contains("half-written"),
            "{}",
            String::from_utf8_lossy(&output)
        );
        let start = seen
            .iter()
            .find_map(|event| match event {
                Event::Start(start) => Some(start.clone()),
                _ => None,
            })
            .expect("start");
        assert_eq!(start.worker_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(start.job_type_version, "3");
        assert_eq!(start.program_sha256.len(), 64);

        std::fs::create_dir_all(dir.path().join("crashed-job")).expect("leftover");
        assert_eq!(executor.clear_leftovers(), 1);
        assert!(!dir.path().join("crashed-job").exists());
    }

    /// Giving up on the Master stops what still runs, not the final event
    /// of a job that already finished (it was dropped after 120 s).
    #[tokio::test]
    async fn giving_up_keeps_the_result_of_a_finished_job() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        let job_id = uuid::Uuid::new_v4().to_string();
        executor.handle(submit(&job_id, "echo", &["x"], 10)).await;
        let (_, last) = collect_until_terminal(&mut events).await;
        assert!(matches!(last, Event::Complete(_)), "{last:?}");
        // Its task ends just after sending the event.
        while executor.running_jobs() > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        executor
            .abandon("the Worker lost the Master for too long")
            .await;
        assert_eq!(executor.resumable().job_ids, vec![job_id]);
    }

    /// S3-0: a job that ended by itself, but whose event does not fit in the
    /// queue (the Master is away), is still kept when it gives up on it.
    #[tokio::test]
    async fn stopping_keeps_a_job_that_ended_and_waits_to_tell_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, _events) = executor(dir.path(), JobRegistry::defaults());
        let job_id = uuid::Uuid::new_v4().to_string();
        executor.handle(submit(&job_id, "sleep", &["1"], 10)).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        while executor.events.try_send(WorkerJobEvent::default()).is_ok() {}
        while executor.finished_events().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(executor.running_jobs(), 1, "waiting to send it");
        executor.abandon("test").await;
        assert_eq!(executor.finished_events().len(), 1);
    }

    /// One that ends as the Worker is told to stop: the same signal may have
    /// reached it, so it does not count as ended.
    #[tokio::test]
    async fn a_job_that_ends_as_the_worker_stops_is_not_kept() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        let job_id = uuid::Uuid::new_v4().to_string();
        executor.handle(submit(&job_id, "echo", &["x"], 10)).await;
        collect_until_terminal(&mut events).await;
        assert_eq!(executor.finished_events().len(), 1);
        executor.shutdown("test", Instant::now()).await;
        assert!(executor.finished_events().is_empty());
    }

    /// S3-0: every event says which sending of the job it is about, and the
    /// next one waits until the earlier one has stopped here.
    #[tokio::test]
    async fn events_say_their_attempt_and_two_never_run_at_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        let job_id = uuid::Uuid::new_v4().to_string();
        let sent = |attempt_id: &str| {
            let mut command = submit(&job_id, "sleep", &["30"], 60);
            if let Some(Command::Submit(submit)) = &mut command.command {
                submit.attempt_id = attempt_id.to_owned();
            }
            command
        };
        executor.handle(sent("one")).await;
        for _ in 0..2 {
            assert_eq!(events.recv().await.expect("event").attempt_id, "one");
        }
        executor.handle(sent("two")).await;
        let refused = events.recv().await.expect("event");
        assert_eq!(refused.attempt_id, "two");
        assert!(matches!(
            refused.event,
            Some(Event::Accept(accept)) if !accept.accepted && accept.retry_later
        ));
        let resume = executor.resumable();
        assert_eq!(
            (resume.job_ids, resume.attempt_ids),
            (vec![job_id.clone()], vec!["one".to_owned()])
        );
        // Told to stop an attempt that is not the one running.
        let cancel = |attempt_id: &str| MasterJobCommand {
            command: Some(Command::Cancel(JobCancel {
                job_id: job_id.clone(),
                attempt_id: attempt_id.to_owned(),
                ..JobCancel::default()
            })),
        };
        executor.handle(cancel("zero")).await;
        assert!(executor.running[&job_id].cancel.is_some());
        executor.handle(cancel("one")).await;
        assert!(executor.running[&job_id].cancel.is_none());
        executor.shutdown("test", Instant::now()).await;
        assert_eq!(events.recv().await.expect("event").attempt_id, "one");
    }

    /// A1: the job is told how many threads it may use (no CPU limit here:
    /// all of this process's CPUs).
    #[tokio::test]
    async fn the_job_is_told_its_threads() {
        let Ok(env) = fusion_build::compiler::resolve(std::ffi::OsStr::new("env")) else {
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = JobRegistry::from_json(&format!(
            r#"{{ "env": {{ "program": "{}", "fixed_args": ["FIXED={{threads}}"], "allow_args": true }} }}"#,
            env.display()
        ))
        .expect("registry");
        let (mut executor, mut events) = executor(dir.path(), registry);
        executor
            .handle(submit(
                &uuid::Uuid::new_v4().to_string(),
                "env",
                &["SENT=-T{threads}"],
                10,
            ))
            .await;
        let (seen, last) = collect_until_terminal(&mut events).await;
        assert!(matches!(last, Event::Complete(_)), "{last:?}");
        let output: Vec<u8> = seen
            .iter()
            .filter_map(|event| match event {
                Event::Progress(progress) => Some(progress.data.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        let output = String::from_utf8_lossy(&output);
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        for var in crate::sandbox::THREAD_VARS {
            assert!(output.contains(&format!("{var}={threads}\n")), "{output}");
        }
        // {threads} in its arguments, fixed or sent, becomes the same count
        assert!(output.contains(&format!("FIXED={threads}\n")), "{output}");
        assert!(output.contains(&format!("SENT=-T{threads}\n")), "{output}");
    }

    /// FCM A1: `inner_threads` goes to the libraries only, never above the
    /// job's threads; the job itself still learns all of them.
    #[tokio::test]
    async fn inner_threads_go_to_the_libraries_only() {
        let Ok(env) = fusion_build::compiler::resolve(std::ffi::OsStr::new("env")) else {
            return;
        };
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        for (inner, libraries) in [(1, 1), (100_000, threads)] {
            let dir = tempfile::tempdir().expect("tempdir");
            let registry = JobRegistry::from_json(&format!(
                r#"{{ "env": {{ "program": "{}", "fixed_args": ["FIXED={{threads}}"], "inner_threads": {inner} }} }}"#,
                env.display()
            ))
            .expect("registry");
            let (mut executor, mut events) = executor(dir.path(), registry);
            executor
                .handle(submit(&uuid::Uuid::new_v4().to_string(), "env", &[], 10))
                .await;
            let (seen, last) = collect_until_terminal(&mut events).await;
            assert!(matches!(last, Event::Complete(_)), "{last:?}");
            let output: Vec<u8> = seen
                .iter()
                .filter_map(|event| match event {
                    Event::Progress(progress) => Some(progress.data.clone()),
                    _ => None,
                })
                .flatten()
                .collect();
            let output = String::from_utf8_lossy(&output);
            for var in ["OMP_NUM_THREADS", "OPENBLAS_NUM_THREADS", "MKL_NUM_THREADS"] {
                assert!(output.contains(&format!("{var}={libraries}\n")), "{output}");
            }
            assert!(
                output.contains(&format!("FUSION_THREADS={threads}\n")),
                "{output}"
            );
            assert!(output.contains(&format!("FIXED={threads}\n")), "{output}");
        }
    }

    #[tokio::test]
    async fn a_job_sent_to_a_full_worker_waits_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        for _ in 0..MAX_CONCURRENT_JOBS {
            executor.running.insert(
                uuid::Uuid::new_v4().to_string(),
                RunningJob {
                    cancel: None,
                    handle: tokio::spawn(async {}),
                    attempt_id: String::new(),
                    unit: false,
                    frozen: false,
                    held: watch::channel(false).0,
                },
            );
        }
        executor
            .handle(submit(&uuid::Uuid::new_v4().to_string(), "echo", &[], 10))
            .await;
        let event = events.recv().await.expect("event");
        assert!(
            matches!(&event.event, Some(Event::Accept(accept)) if !accept.accepted && accept.retry_later),
            "{event:?}"
        );
    }

    #[tokio::test]
    async fn jobs_are_refused_when_limits_cannot_be_enforced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let policy = ExecutionPolicy {
            cgroups: None,
            cgroups_unavailable_reason: Some("memory controller not delegated".to_owned()),
            budget: test_budget(),
            allow_unlimited: false,
        };
        let (mut executor, mut events) =
            executor_with_policy(dir.path(), JobRegistry::defaults(), policy);
        executor
            .handle(submit(
                &uuid::Uuid::new_v4().to_string(),
                "echo",
                &["x"],
                10,
            ))
            .await;
        match first_event(&mut events).await {
            Event::Accept(accept) => {
                assert!(!accept.accepted);
                assert!(accept.reason.contains("memory controller not delegated"));
            }
            other => panic!("unexpected event {other:?}"),
        }
    }

    /// T8 and T11: each value is checked here whatever the Master checked,
    /// before a folder or a process exists.
    #[tokio::test]
    async fn a_lying_master_starts_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        crate::types_d::tests::put(dir.path(), "copy", "");
        crate::types_d::tests::put(dir.path(), "strict", r#""requires_limits": ["cpu"],"#);
        let alone = r#"{ "format": 1, "name": "none", "idempotent": true,
            "version": { "args": [], "line_starts": "x" },
            "params": [{ "name": "n", "kind": "integer", "min": 0, "max": 9 }],
            "command": ["{n}"], "outputs": { "files": 1 },
            "split": { "by": "none" }, "collect": { "as": "folder" } }"#;
        crate::types_d::tests::put_text(dir.path(), "none", alone);
        let registry = JobRegistry::with_sheets(dir.path());
        let (mut executor, mut events) = executor(dir.path(), registry);
        let cache = dir.path().join("cache");
        executor.files = Some(Arc::new(artifacts::Transfer::new(cache, None)));
        let before = std::fs::read_dir(dir.path()).expect("dir").count();
        for (job_type, args, code, later) in [
            ("copy", &["a", "1", "x"][..], "F11", false),
            ("copy", &["a"], "F11", false),
            ("copy", &["a", "10"], "F11", false),
            ("copy", &["../a", "1"], "F11", false),
            // Right, but the file did not come with the job.
            ("copy", &["a", "1"], "F11", false),
            // This Worker's problem, not the job's: it waits for another.
            ("strict", &["a", "1"], "F15", true),
        ] {
            let job_id = uuid::Uuid::new_v4().to_string();
            executor.handle(submit(&job_id, job_type, args, 10)).await;
            match first_event(&mut events).await {
                Event::Accept(accept) => {
                    assert!(!accept.accepted && accept.retry_later == later, "{args:?}");
                    assert!(accept.reason.starts_with(code), "{}", accept.reason);
                }
                other => panic!("unexpected event {other:?}"),
            }
        }
        // For another sheet, or for a sheet where the type has none.
        for job_type in ["copy", "echo"] {
            let mut command = submit(&uuid::Uuid::new_v4().to_string(), job_type, &["a"], 10);
            if let Some(Command::Submit(submit)) = command.command.as_mut() {
                submit.sheet = "0".repeat(64);
            }
            executor.handle(command).await;
            match first_event(&mut events).await {
                Event::Accept(accept) => assert!(
                    !accept.accepted && accept.retry_later && accept.reason.starts_with("F08: "),
                    "{accept:?}"
                ),
                other => panic!("unexpected event {other:?}"),
            }
        }
        // For its own, its values are looked at.
        let own = executor.registry.announced();
        let own = own.iter().find(|info| info.name == "copy").expect("copy");
        let mut command = submit(&uuid::Uuid::new_v4().to_string(), "copy", &["a"], 10);
        if let Some(Command::Submit(submit)) = command.command.as_mut() {
            submit.sheet = own.sheet.clone();
        }
        executor.handle(command).await;
        match first_event(&mut events).await {
            Event::Accept(accept) => assert!(accept.reason.starts_with("F11"), "{accept:?}"),
            other => panic!("unexpected event {other:?}"),
        }
        // Nor does it get a network: its owner was told it has none.
        let mut command = submit(&uuid::Uuid::new_v4().to_string(), "none", &["1"], 10);
        if let Some(Command::Submit(submit)) = command.command.as_mut() {
            submit.run_id = "run".to_owned();
        }
        executor.handle(command).await;
        match first_event(&mut events).await {
            Event::Accept(accept) => {
                assert!(
                    !accept.accepted && accept.reason.starts_with("F12"),
                    "{accept:?}"
                );
            }
            other => panic!("unexpected event {other:?}"),
        }
        assert!(executor.running.is_empty());
        assert!(
            !dir.path().join("jobs").exists()
                || std::fs::read_dir(dir.path().join("jobs"))
                    .expect("jobs")
                    .count()
                    == 0
        );
        assert_eq!(std::fs::read_dir(dir.path()).expect("dir").count(), before);
    }

    #[tokio::test]
    async fn cpu_requests_are_refused_without_the_cpu_controller() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Fake cgroup tree delegating memory and pids but not cpu.
        let root = dir.path().join("cgroupfs");
        let own = root.join("scope");
        std::fs::create_dir_all(&own).expect("mkdir");
        std::fs::write(root.join("cgroup.controllers"), "cpu memory pids").expect("write");
        std::fs::write(own.join("cgroup.controllers"), "memory pids").expect("write");
        std::fs::write(own.join("cgroup.procs"), "7").expect("write");
        let manager = CgroupManager::prepare(&root, "0::/scope", 7).expect("prepare");
        let policy = ExecutionPolicy {
            cgroups: Some(manager),
            cgroups_unavailable_reason: None,
            budget: test_budget(),
            allow_unlimited: false,
        };
        let (mut executor, mut events) =
            executor_with_policy(dir.path(), JobRegistry::defaults(), policy);
        let mut command = submit(&uuid::Uuid::new_v4().to_string(), "echo", &["x"], 10);
        if let Some(Command::Submit(submit)) = command.command.as_mut() {
            submit.limits = Some(JobLimits {
                cpu_millicores: Some(500),
                ..JobLimits::default()
            });
        }
        executor.handle(command).await;
        match first_event(&mut events).await {
            Event::Accept(accept) => {
                assert!(!accept.accepted && accept.retry_later);
                assert!(accept.reason.contains("CPU limit"), "{}", accept.reason);
            }
            other => panic!("unexpected event {other:?}"),
        }
    }

    #[test]
    fn a_limit_the_worker_cannot_apply_is_refused_even_with_allow_unlimited() {
        let all = Enforceable {
            memory: true,
            cpu: true,
            pids: true,
        };
        let memory = Limits {
            memory_max_bytes: Some(1 << 30),
            ..Limits::default()
        };
        let cpu = Limits {
            cpu_millicores: Some(500),
            ..Limits::default()
        };
        let pids = Limits {
            pids_max: Some(50),
            ..Limits::default()
        };
        for (asked, applied, says) in [
            (
                memory,
                Enforceable {
                    memory: false,
                    ..all
                },
                "memory",
            ),
            (cpu, Enforceable { cpu: false, ..all }, "CPU"),
            (pids, Enforceable { pids: false, ..all }, "process"),
        ] {
            let why = refused_limit(&asked, applied, None).expect("refused");
            assert!(why.contains(&format!("a {says} limit")), "{why}");
            let none = Enforceable::default();
            let why = refused_limit(&asked, none, Some("cgroups v2 unavailable"));
            assert!(why.expect("refused").contains("cgroups v2 unavailable"));
            assert_eq!(refused_limit(&asked, all, None), None);
            assert_eq!(refused_limit(&Limits::default(), applied, None), None);
        }
        assert_eq!(
            refused_limit(&Limits::default(), Enforceable::default(), None),
            None
        );
    }

    /// Sends echo with --memory, or without, to `executor`.
    async fn echo_with_memory(executor: &mut Executor, memory: Option<u64>) {
        let mut command = submit(&uuid::Uuid::new_v4().to_string(), "echo", &["x"], 10);
        if let Some(Command::Submit(submit)) = command.command.as_mut() {
            submit.limits = memory.map(|memory| JobLimits {
                memory_max_bytes: Some(memory),
                ..JobLimits::default()
            });
        }
        executor.handle(command).await;
    }

    #[tokio::test]
    async fn a_job_with_a_limit_goes_elsewhere_when_unlimited_is_allowed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        echo_with_memory(&mut executor, Some(1 << 20)).await;
        let event = first_event(&mut events).await;
        assert!(
            matches!(&event, Event::Accept(accept) if !accept.accepted && accept.retry_later
                && accept.reason.contains("cgroups disabled")),
            "{event:?}"
        );
        echo_with_memory(&mut executor, None).await;
        let (_, terminal) = collect_until_terminal(&mut events).await;
        assert!(matches!(terminal, Event::Complete(_)), "{terminal:?}");
    }

    #[tokio::test]
    async fn a_lost_limit_is_refused_from_then_on() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        let all = Enforceable {
            memory: true,
            cpu: true,
            pids: true,
        };
        let registry = Arc::clone(&executor.registry);
        registry.limits_checked(Ok((all, Vec::new())), 0);
        echo_with_memory(&mut executor, Some(1 << 20)).await;
        let (seen, _) = collect_until_terminal(&mut events).await;
        assert!(matches!(&seen[0], Event::Accept(accept) if accept.accepted));
        let less = Enforceable {
            memory: false,
            ..all
        };
        registry.limits_checked(Ok((less, vec![Finding::new("L1", "")])), 0);
        echo_with_memory(&mut executor, Some(1 << 20)).await;
        let event = first_event(&mut events).await;
        assert!(
            matches!(&event, Event::Accept(accept) if !accept.accepted && accept.retry_later),
            "{event:?}"
        );
    }

    #[test]
    fn only_enforced_limits_are_reported() {
        let limits = Limits {
            memory_max_bytes: Some(1 << 20),
            cpu_millicores: Some(500),
            pids_max: Some(10),
        };
        let without_cpu = Controllers {
            cpu: false,
            memory: true,
            pids: true,
        };
        let reported = enforced_limits(&limits, without_cpu);
        assert_eq!(reported.cpu_millicores, None);
        assert_eq!(reported.memory_max_bytes, Some(1 << 20));
        assert!(describe_limits(&limits, without_cpu).contains("CPU not limited"));
        assert!(describe_limits(&limits, Controllers::default()).contains("cgroups unavailable"));
    }

    #[tokio::test]
    async fn requests_over_the_worker_budget_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        let mut command = submit(&uuid::Uuid::new_v4().to_string(), "echo", &["x"], 10);
        if let Some(Command::Submit(submit)) = command.command.as_mut() {
            submit.limits = Some(JobLimits {
                memory_max_bytes: Some(8 << 30),
                ..JobLimits::default()
            });
        }
        executor.handle(command).await;
        match first_event(&mut events).await {
            Event::Accept(accept) => {
                assert!(!accept.accepted);
                assert!(accept.reason.contains("at most"), "{}", accept.reason);
            }
            other => panic!("unexpected event {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_lower_budget_applies_to_the_next_jobs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        let budget = executor.budget();
        let lower = Budget {
            memory_max_bytes: 1 << 20,
            ..test_budget()
        };
        let told = executor.set_budget(lower);
        assert!(told.contains("memory 1.0 MiB"), "{told}");
        assert_eq!(*budget.borrow(), lower);
        assert_eq!(executor.set_budget(lower), "", "nothing changed");
        let mut command = submit(&uuid::Uuid::new_v4().to_string(), "echo", &["x"], 10);
        if let Some(Command::Submit(submit)) = command.command.as_mut() {
            submit.limits = Some(JobLimits {
                memory_max_bytes: Some(2 << 20),
                ..JobLimits::default()
            });
        }
        executor.handle(command).await;
        match first_event(&mut events).await {
            Event::Accept(accept) => assert!(!accept.accepted, "a job over the new budget ran"),
            other => panic!("unexpected event {other:?}"),
        }
    }

    #[tokio::test]
    async fn start_reports_that_limits_are_not_enforced_without_cgroups() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        executor
            .handle(submit(
                &uuid::Uuid::new_v4().to_string(),
                "echo",
                &["x"],
                10,
            ))
            .await;
        let (seen, _) = collect_until_terminal(&mut events).await;
        let start = seen
            .iter()
            .find_map(|event| match event {
                Event::Start(start) => Some(start.clone()),
                _ => None,
            })
            .expect("start event");
        assert!(!start.limits_enforced);
    }

    #[tokio::test]
    async fn echo_job_streams_output_and_completes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        let job_id = uuid::Uuid::new_v4().to_string();
        executor
            .handle(submit(&job_id, "echo", &["hola", "fusion"], 10))
            .await;

        let (seen, terminal) = collect_until_terminal(&mut events).await;
        assert!(matches!(&seen[0], Event::Accept(accept) if accept.accepted));
        assert!(seen.iter().any(|event| matches!(event, Event::Start(_))));
        let output: Vec<u8> = seen
            .iter()
            .filter_map(|event| match event {
                Event::Progress(progress) => Some(progress.data.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(output, b"hola fusion\n");
        assert!(matches!(terminal, Event::Complete(complete) if complete.exit_code == 0));
        // R6: its output is kept to send again after a reconnection.
        let kept = executor.kept_output(std::slice::from_ref(&job_id));
        assert!(matches!(
            &kept[..],
            [WorkerJobEvent { event: Some(Event::Progress(progress)), .. }]
                if progress.data == b"hola fusion\n" && progress.offset == Some(0)
        ));
    }

    #[tokio::test]
    async fn unregistered_job_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        let job_id = uuid::Uuid::new_v4().to_string();
        executor
            .handle(submit(&job_id, "sh", &["-c", "id"], 10))
            .await;
        let event = events.recv().await.expect("event").event.expect("set");
        assert!(matches!(event, Event::Accept(accept) if !accept.accepted));
        // R6: kept, so a Master that missed it hears it after reconnecting.
        assert_eq!(executor.resumable().job_ids, vec![job_id]);
        assert!(executor.finished_events().iter().any(|kept| matches!(
            &kept.event,
            Some(Event::Accept(accept)) if !accept.accepted
        )));
    }

    #[tokio::test]
    async fn timeout_kills_the_job() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        executor
            .handle(submit(
                &uuid::Uuid::new_v4().to_string(),
                "sleep",
                &["30"],
                1,
            ))
            .await;
        let (_, terminal) = collect_until_terminal(&mut events).await;
        assert!(
            matches!(terminal, Event::Failed(failed) if failed.kind == JobFailureKind::Timeout as i32)
        );
    }

    #[tokio::test]
    async fn cancel_terminates_the_whole_process_group() {
        let dir = tempfile::tempdir().expect("tempdir");
        // A shell that starts a grandchild: both must die on cancel.
        let marker = dir.path().join("grandchild-alive");
        let registry = JobRegistry::from_json(&format!(
            r#"{{ "tree": {{ "program": "/bin/sh", "fixed_args": ["-c", "(sleep 3; touch {}) & sleep 30"] }} }}"#,
            marker.display()
        ))
        .expect("registry");
        let (mut executor, mut events) = executor(dir.path(), registry);
        let job_id = uuid::Uuid::new_v4().to_string();
        executor.handle(submit(&job_id, "tree", &[], 60)).await;
        loop {
            let event = events.recv().await.expect("event").event.expect("set");
            if matches!(event, Event::Start(_)) {
                break;
            }
        }
        executor
            .handle(MasterJobCommand {
                command: Some(Command::Cancel(JobCancel {
                    job_id: job_id.clone(),
                    ..JobCancel::default()
                })),
            })
            .await;
        let (_, terminal) = collect_until_terminal(&mut events).await;
        assert!(
            matches!(terminal, Event::Failed(failed) if failed.kind == JobFailureKind::Cancelled as i32)
        );
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!marker.exists(), "grandchild survived cancellation");
    }

    #[tokio::test]
    async fn nonzero_exit_is_reported_as_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry =
            JobRegistry::from_json(r#"{ "fail": { "program": "/bin/false" } }"#).expect("registry");
        let (mut executor, mut events) = executor(dir.path(), registry);
        executor
            .handle(submit(&uuid::Uuid::new_v4().to_string(), "fail", &[], 10))
            .await;
        let (_, terminal) = collect_until_terminal(&mut events).await;
        assert!(matches!(terminal, Event::Failed(failed) if failed.exit_code == Some(1)));
    }

    fn host() -> HostFacts {
        HostFacts {
            architecture: "x86_64".to_owned(),
            logical_threads: 4,
            available_memory_bytes: 2 << 30,
        }
    }

    #[test]
    fn requirements_are_checked_against_the_host() {
        let none = JobRequirements::default();
        assert!(!has_requirements(&none));
        assert_eq!(check_requirements(&none, &host()), Ok(()));

        let cpus = |n| JobRequirements {
            min_logical_cpus: Some(n),
            ..JobRequirements::default()
        };
        assert_eq!(check_requirements(&cpus(4), &host()), Ok(()));
        let error = check_requirements(&cpus(8), &host()).expect_err("too few CPUs");
        assert!(
            error.contains("at least 8 logical CPUs") && error.contains("has 4"),
            "{error}"
        );

        let memory = |bytes| JobRequirements {
            min_available_memory_bytes: Some(bytes),
            ..JobRequirements::default()
        };
        assert_eq!(check_requirements(&memory(1 << 30), &host()), Ok(()));
        let error = check_requirements(&memory(4 << 30), &host()).expect_err("too little memory");
        assert!(error.contains("4.0 GiB of available memory"), "{error}");

        let arch = |names: &[&str]| JobRequirements {
            architectures: names.iter().map(|name| (*name).to_owned()).collect(),
            ..JobRequirements::default()
        };
        assert_eq!(
            check_requirements(&arch(&["aarch64", "x86_64"]), &host()),
            Ok(())
        );
        let error = check_requirements(&arch(&["aarch64"]), &host()).expect_err("wrong arch");
        assert!(
            error.contains("must be aarch64; this Worker is x86_64"),
            "{error}"
        );
    }

    fn submit_with_requirements(job_type: &str, requirements: JobRequirements) -> MasterJobCommand {
        let mut command = submit(&uuid::Uuid::new_v4().to_string(), job_type, &[], 10);
        if let Some(Command::Submit(submit)) = command.command.as_mut() {
            submit.requirements = Some(requirements);
        }
        command
    }

    #[tokio::test]
    async fn jobs_that_fail_requirements_never_run() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("ran");
        let registry = JobRegistry::from_json(&format!(
            r#"{{"touch": {{"program": "/bin/touch", "fixed_args": ["{}"]}}}}"#,
            marker.display()
        ))
        .expect("registry");
        let (mut executor, mut events) = executor(dir.path(), registry);
        executor
            .handle(submit_with_requirements(
                "touch",
                JobRequirements {
                    min_logical_cpus: Some(u32::MAX),
                    ..JobRequirements::default()
                },
            ))
            .await;
        match first_event(&mut events).await {
            Event::Accept(accept) => {
                assert!(!accept.accepted);
                assert!(
                    accept.reason.contains("requirement not met"),
                    "{}",
                    accept.reason
                );
            }
            other => panic!("unexpected event {other:?}"),
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            !marker.exists(),
            "the program ran despite failing requirements"
        );
        assert_eq!(executor.running_jobs(), 0);
    }

    #[tokio::test]
    async fn jobs_that_meet_requirements_run() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        let mut command = submit_with_requirements(
            "echo",
            JobRequirements {
                min_logical_cpus: Some(1),
                min_available_memory_bytes: Some(1),
                architectures: vec![std::env::consts::ARCH.to_owned()],
            },
        );
        if let Some(Command::Submit(submit)) = command.command.as_mut() {
            submit.args = vec!["ok".to_owned()];
        }
        executor.handle(command).await;
        match first_event(&mut events).await {
            Event::Accept(accept) => assert!(accept.accepted, "{}", accept.reason),
            other => panic!("unexpected event {other:?}"),
        }
        let (_, terminal) = collect_until_terminal(&mut events).await;
        assert!(matches!(terminal, Event::Complete(_)), "{terminal:?}");
    }

    /// FCM A1: a thread that wants a CPU all the time is counted, also in
    /// the first sample (nothing is read when the job starts).
    #[tokio::test]
    async fn a_busy_thread_is_counted() {
        if !Path::new("/proc/self/schedstat").exists() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tid_tx, tid) = tokio::sync::oneshot::channel();
        let spinner = std::thread::spawn({
            let stop = Arc::clone(&stop);
            move || {
                tid_tx.send(nix::unistd::gettid()).expect("tid");
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            }
        });
        let tid = tid.await.expect("tid");
        std::fs::write(dir.path().join("cgroup.threads"), format!("{tid}\n")).expect("threads");
        let (ended_tx, ended) = watch::channel(false);
        let sampler = tokio::spawn(busy_threads(dir.path().to_owned(), ended));
        tokio::time::sleep(Duration::from_millis(3000)).await;
        ended_tx.send(true).expect("sampler alive");
        let busy = sampler.await.expect("sampler");
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        spinner.join().expect("spinner");
        assert_eq!(busy, 1);
    }

    /// FCM A1: a read that hangs (here, a FIFO nobody writes to) holds back
    /// neither the async threads (this test has only one) nor the job's end.
    #[tokio::test]
    async fn a_slow_thread_sample_holds_nothing_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fifo = dir.path().join("cgroup.threads");
        nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRWXU).expect("mkfifo");
        let (reading_tx, reading) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let writer = std::thread::spawn(move || {
            // Opens once the sampler reads; that read ends when it closes.
            let open = std::fs::OpenOptions::new().write(true).open(fifo);
            let _ = reading_tx.send(Instant::now());
            let _ = released.recv_timeout(Duration::from_secs(10));
            drop(open);
        });
        let (ended_tx, ended) = watch::channel(false);
        let sampler = tokio::spawn(busy_threads(dir.path().to_owned(), ended));
        let reading = reading.await.expect("the sampler reads");
        ended_tx.send(true).expect("sampler alive");
        assert_eq!(sampler.await.expect("sampler"), 0);
        let held = reading.elapsed();
        let _ = release.send(());
        writer.join().expect("writer");
        assert!(held < Duration::from_secs(5), "held back for {held:?}");
    }
}
