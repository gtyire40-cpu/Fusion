//! Phase 5a: the Worker for a job sent without `--node`. A pure decision
//! (Workers in, choice and its reasons out), so it is tested with simulated
//! nodes; [`crate::jobs`] feeds it from the connected Workers and the
//! database. See docs/planificador.md.

use fusion_discovery::HardwareSnapshot;
use fusion_proto::v1::{JobSupport, JobTypeInfo};
use fusion_resources::format_bytes;

/// What a waiting job asks for.
#[derive(Clone, Debug, Default)]
pub(crate) struct Wanted {
    pub job_type: String,
    /// Given with `--timeout` (`None`: the default, which fits any type).
    pub timeout_secs: Option<u64>,
    pub cpu_millicores: Option<u32>,
    pub memory_max_bytes: Option<u64>,
    pub pids_max: Option<u64>,
    pub min_cpus: Option<u32>,
    pub min_memory_bytes: Option<u64>,
    /// Normalized names; empty accepts any.
    pub architectures: Vec<String>,
    /// It has input files (Alfa 1a): only for a type that takes them,
    /// which Workers from before never announce.
    pub files: bool,
    /// The version its type must declare (Alfa 1a), e.g. one Blender for
    /// all the pieces of a render.
    pub type_version: Option<String>,
    /// The data sheet its batch uses (Phase 7b; empty: none, its type is set
    /// by hand). `None`: not a piece, or its batch has not chosen yet.
    pub sheet: Option<String>,
    /// The size of its input files, to send to its Worker.
    pub input_bytes: u64,
    /// Its input files: SHA-256 and size.
    pub input_files: Vec<(String, u64)>,
    /// The bytes of them each Worker likely has in its cache already (it
    /// completed a job with them), which need not be sent again.
    pub held_bytes: Vec<(String, u64)>,
    /// It runs in a private network (Alfa 1b): only on a Worker that can.
    pub network: bool,
    /// Workers it must not go to, and why: the one already running the
    /// piece it copies, and those too slow for its batch (see [`too_slow`]).
    pub avoid: Vec<(String, String)>,
    /// A batch piece: its batch's pieces not given to a Worker yet. When
    /// they would not fill a Worker's CPU budget, a round of their own
    /// would leave CPUs idle, so they may run beside its jobs over that
    /// budget (its `jobs` cgroup still caps them all at the budget).
    pub tail_pieces: Option<u64>,
}

/// A connected Worker as the Master sees it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Candidate {
    pub node_id: String,
    pub name: String,
    /// What it said when it registered (`None`: an older Worker).
    pub jobs: Option<JobSupport>,
    /// Its last telemetry.
    pub hardware: Option<HardwareSnapshot>,
    /// Taken by its jobs in flight: what each asked for, or its whole
    /// budget (see [`taken`]).
    pub used_millicores: u64,
    pub used_memory_bytes: u64,
    /// The memory of its jobs that have not started yet, which its last
    /// telemetry cannot show as used.
    pub pending_memory_bytes: u64,
    /// Why it takes no new work now (drained or paused, Phase 5c).
    pub held: Option<String>,
    /// Its running jobs, newest first (Phase 5d).
    pub running: Vec<Running>,
    /// How fast the Master's files reached it (measured; `None`: no big
    /// file sent to it yet).
    pub download_bytes_per_sec: Option<f64>,
}

/// A running job, as preemption sees it (Phase 5d).
#[derive(Clone, Debug, Default)]
pub(crate) struct Running {
    pub job_id: String,
    pub priority: i64,
    /// What it takes of the budget (see [`taken`]).
    pub millicores: u64,
    /// The Master froze it for a higher-priority job. It still counts as
    /// taken in `used_millicores`: it holds its memory, and keeps its room
    /// against jobs that are not above it.
    pub frozen: bool,
    /// What it takes of the memory budget (see [`taken`]).
    pub memory: u64,
    /// On a Worker that cannot freeze: it may be stopped and queued again
    /// (its type is idempotent and the Master chose its Worker, so it is
    /// not sent straight back).
    pub stoppable: bool,
    /// Asked to stop for a higher-priority job: its room is about to free.
    pub stopping: bool,
}

/// Room made for a waiting job (Phase 5d, P2).
#[derive(Debug, PartialEq)]
pub(crate) struct Preemption {
    pub node_id: String,
    /// The jobs to freeze or to stop.
    pub victims: Vec<String>,
    /// The Worker cannot freeze: the victims are stopped and queued again,
    /// and the job waits until they are gone.
    pub stop: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Choice {
    /// Its node id, and why (for `fusion job show`).
    Chosen(String, String),
    /// Why no Worker takes it now.
    Wait(String),
}

/// What a job takes of a Worker's budget: what it asked for, or the whole
/// budget, which is then its limit there.
pub(crate) fn taken(asked: Option<u64>, budget: u64) -> u64 {
    asked.map_or(budget, |asked| asked.min(budget))
}

pub(crate) fn choose(job: &Wanted, workers: &[Candidate]) -> Choice {
    if workers.is_empty() {
        return Choice::Wait(fusion_i18n::t!(
            "waiting for a Worker: none is connected",
            "esperando un Worker: no hay ninguno conectado"
        ));
    }
    let mut fits = Vec::new();
    let mut busy = Vec::new();
    let mut unable = Vec::new();
    for worker in workers {
        match check(job, worker) {
            Ok(Some(free)) => fits.push((worker, free)),
            Ok(None) => busy.push(worker),
            Err(why) => unable.push(format!("{}: {why}", worker.name)),
        }
    }
    // A job with files goes where they arrive sooner (whole seconds), if
    // that is known for every Worker that could take it.
    // shortcut: a Worker never measured makes the network count for none;
    // estimate it from its link (Wi-Fi or cable) if that matters.
    let network = job.input_bytes > 0 && fits.iter().all(|(w, _)| arrival(job, w).is_some());
    let seconds = |worker: &Candidate| {
        if network {
            arrival(job, worker).map_or(0, |secs| secs as u64)
        } else {
            0
        }
    };
    // Then most free CPU for its budget, then most available memory, then
    // by name: the same state always gives the same choice.
    fits.sort_by(|(a, a_free), (b, b_free)| {
        seconds(a)
            .cmp(&seconds(b))
            .then_with(|| b_free.total_cmp(a_free))
            .then_with(|| available(b).cmp(&available(a)))
            .then_with(|| a.name.cmp(&b.name))
    });
    let busy_text = busy.iter().map(|worker| room(worker)).collect::<Vec<_>>();
    let Some(((chosen, _), others)) = fits.split_first() else {
        let mut parts = busy_text
            .iter()
            .map(|text| {
                fusion_i18n::t!(
                    "{text}, not enough for this job",
                    "{text}, no basta para este trabajo"
                )
            })
            .collect::<Vec<_>>();
        parts.extend(unable);
        return Choice::Wait(fusion_i18n::t!(
            "waiting for a Worker: {}",
            "esperando un Worker: {}",
            parts.join("; ")
        ));
    };
    let mut why = fusion_i18n::t!(
        "chosen by the Master: {}",
        "elegido por el Master: {}",
        room(chosen)
    );
    if network {
        if let Some(secs) = arrival(job, chosen) {
            why.push_str(&fusion_i18n::t!(
                ", its files arrive there in about {secs:.0} s",
                ", sus archivos llegan allí en unos {secs:.0} s"
            ));
        }
    }
    let also = others
        .iter()
        .map(|(worker, _)| worker.name.as_str())
        .collect::<Vec<_>>();
    if !also.is_empty() {
        why.push_str(&fusion_i18n::t!(
            "; also possible: {}",
            "; también posible: {}",
            also.join(", ")
        ));
    }
    let not = busy_text
        .into_iter()
        .map(|text| fusion_i18n::t!("{text}, not enough", "{text}, no basta"))
        .chain(unable)
        .collect::<Vec<_>>();
    if !not.is_empty() {
        why.push_str(&fusion_i18n::t!(
            "; not chosen: {}",
            "; no elegidos: {}",
            not.join("; ")
        ));
    }
    Choice::Chosen(chosen.node_id.clone(), why)
}

/// Phase 5d (P2): for a job of `priority` that waits because the budgets
/// are taken, the Worker that takes it after freezing the fewest running
/// jobs of lower priority (lowest first, then newest), and those jobs.
/// Only CPU is freed: a frozen job keeps its memory. Jobs already frozen
/// below `priority` lend their room too (no victims then). A Worker that
/// cannot freeze stops jobs instead, only stoppable ones, which frees their
/// memory too; jobs already stopping lend their room the same way.
pub(crate) fn preempt(job: &Wanted, priority: i64, workers: &[Candidate]) -> Option<Preemption> {
    let mut best: Option<(&Candidate, Vec<String>, bool)> = None;
    for worker in workers {
        let Some(support) = &worker.jobs else {
            continue;
        };
        let stop = !support.can_freeze;
        let below = |running: &&Running| running.priority < priority;
        let mut trial = worker.clone();
        let free = |trial: &mut Candidate, running: &Running| {
            trial.used_millicores = trial.used_millicores.saturating_sub(running.millicores);
            // A speculative job is cancelled, not frozen: its memory frees too.
            if stop || running.priority == crate::jobs::SPECULATIVE {
                trial.used_memory_bytes = trial.used_memory_bytes.saturating_sub(running.memory);
            }
        };
        for running in worker
            .running
            .iter()
            .filter(below)
            .filter(|r| if stop { r.stopping } else { r.frozen })
        {
            free(&mut trial, running);
        }
        let mut victims = worker
            .running
            .iter()
            .filter(below)
            .filter(|running| !running.frozen && !running.stopping)
            .filter(|running| !stop || running.stoppable)
            .collect::<Vec<_>>();
        // Stable: newest first within a priority, as `running` comes.
        victims.sort_by_key(|running| running.priority);
        let mut victims = victims.into_iter();
        let mut frozen = Vec::new();
        let found = loop {
            match check(job, &trial) {
                Ok(Some(_)) => break true,
                Err(_) => break false,
                Ok(None) => match victims.next() {
                    Some(running) => {
                        free(&mut trial, running);
                        frozen.push(running.job_id.clone());
                    }
                    None => break false,
                },
            }
        };
        // Fewest victims; freezing (nothing lost) before stopping.
        let better = best
            .as_ref()
            .is_none_or(|(other, other_frozen, other_stop)| {
                (frozen.len(), stop, &worker.name) < (other_frozen.len(), *other_stop, &other.name)
            });
        if found && better {
            best = Some((worker, frozen, stop));
        }
    }
    best.map(|(worker, victims, stop)| Preemption {
        node_id: worker.node_id.clone(),
        victims,
        stop,
    })
}

/// Phase 5d (P2): the frozen jobs of a Worker that fit again in its budget,
/// highest priority first; one that does not fit stops the rest, so it is
/// not overtaken.
pub(crate) fn thaw(worker: &Candidate) -> Vec<String> {
    let Some(support) = &worker.jobs else {
        return Vec::new();
    };
    let mut frozen = worker
        .running
        .iter()
        .filter(|running| running.frozen)
        .collect::<Vec<_>>();
    let frozen_cpu: u64 = frozen.iter().map(|running| running.millicores).sum();
    let mut free = u64::from(support.cpu_millicores)
        .saturating_sub(worker.used_millicores.saturating_sub(frozen_cpu));
    frozen.sort_by_key(|running| std::cmp::Reverse(running.priority));
    let mut thawed = Vec::new();
    for running in frozen {
        if running.millicores > free {
            break;
        }
        free -= running.millicores;
        thawed.push(running.job_id.clone());
    }
    thawed
}

/// A Worker, its seconds per piece of a batch, the seconds left of the
/// piece it runs now, and how many pieces of it it runs at once.
pub(crate) type Pace = (String, f64, f64, f64);

/// A batch's pieces on Workers of very different speed: the Workers that
/// would end a piece after the faster ones end all `pieces_left` (this one
/// included), from each Worker's seconds per piece in this batch and the
/// seconds left of the piece it runs now. A Worker with no measure yet
/// takes pieces: that is how it is measured. Returns each such Worker with
/// its seconds and those of the faster ones.
// shortcut: the faster Workers are counted as free of other batches' and
// jobs' work; count that too if it misleads.
pub(crate) fn too_slow(pace: &[Pace], pieces_left: u64) -> Vec<(String, f64, f64)> {
    pace.iter()
        .filter_map(|(node, mine, _, _)| {
            let faster = || {
                pace.iter()
                    .filter(|(_, other, _, _)| other < mine && *other > 0.0)
            };
            let rate: f64 = faster().map(|(_, other, _, slots)| slots / other).sum();
            // What they still run counts as part of a piece more each.
            let busy: f64 = faster().map(|(_, other, left, _)| left / other).sum();
            let others = (pieces_left as f64 + busy) / rate;
            (rate > 0.0 && others < *mine).then(|| (node.clone(), *mine, others))
        })
        .collect()
}

/// Seconds for the job's files to reach `worker`: its round trip to the
/// Master plus the size of those it lacks at its measured speed.
pub(crate) fn arrival(job: &Wanted, worker: &Candidate) -> Option<f64> {
    let speed = worker.download_bytes_per_sec.filter(|speed| *speed > 0.0)?;
    let latency_ms = worker
        .hardware
        .as_ref()
        .and_then(|hardware| hardware.master_latency_ms)
        .unwrap_or(0.0);
    let held = job
        .held_bytes
        .iter()
        .find(|(node, _)| *node == worker.node_id)
        .map_or(0, |(_, bytes)| *bytes);
    Some(latency_ms / 1000.0 + job.input_bytes.saturating_sub(held) as f64 / speed)
}

/// Whether it could take the job (now or once its budget frees).
pub(crate) fn able(job: &Wanted, worker: &Candidate) -> bool {
    check(job, worker).is_ok()
}

/// How many jobs like `job` its budget runs at once (at least 1).
pub(crate) fn slots(job: &Wanted, worker: &Candidate) -> f64 {
    worker.jobs.as_ref().map_or(1.0, |budget| {
        let fits = |budget: u64, asked: Option<u64>| budget / taken(asked, budget).max(1);
        let cpu = fits(
            u64::from(budget.cpu_millicores),
            job.cpu_millicores.map(u64::from),
        );
        let memory = fits(budget.memory_max_bytes, job.memory_max_bytes);
        cpu.min(memory).max(1) as f64
    })
}

/// Why pieces of a batch that uses `sheet` must not go to a Worker with
/// `kind`: its type is not the same one, though its name is. The Blender
/// adapter and a sheet of it do the same render (H2).
pub(crate) fn other_sheet(sheet: &str, kind: &JobTypeInfo) -> Option<String> {
    let adapter = kind.name == fusion_build::blender::RENDER_TYPE
        && (sheet.is_empty() || kind.sheet.is_empty());
    if kind.sheet == sheet || adapter {
        return None;
    }
    let named = |sheet: &str| {
        if sheet.is_empty() {
            return fusion_i18n::t!("none (set by hand)", "ninguna (puesto a mano)");
        }
        sheet_name(sheet)
    };
    Some(format!(
        "F14: {}",
        fusion_i18n::t!(
            "the sheet of its {:?} is {}, and this batch uses {}",
            "la ficha de su {:?} es {}, y este lote usa {}",
            kind.name,
            named(&kind.sheet),
            named(sheet)
        )
    ))
}

/// The start of a sheet's fingerprint, enough to tell it from another.
pub(crate) fn sheet_name(sheet: &str) -> String {
    sheet.chars().take(12).collect()
}

/// The sheet a batch uses from its first piece on: the one most Workers
/// that can take it have (empty: their type is set by hand), so that one
/// odd Worker does not get it all. A sheet wins a tie with a type set by
/// hand. `None`: no Worker can take it, or only the Blender adapter, which
/// does not tie a render. With it, whether the choice is clear: `false`
/// when two sheets have the same number of Workers, and then the one that
/// sorts last (see [`crate::jobs::TIE_WAIT_MS`]: the Master waits a moment
/// for more Workers before it ties the batch).
pub(crate) fn batch_sheet(job: &Wanted, workers: &[Candidate]) -> (Option<String>, bool) {
    let mut count = std::collections::BTreeMap::new();
    for worker in workers.iter().filter(|worker| able(job, worker)) {
        let types = worker.jobs.iter().flat_map(|jobs| &jobs.types);
        for kind in types.filter(|kind| kind.name == job.job_type) {
            *count.entry(kind.sheet.as_str()).or_insert(0) += 1;
        }
    }
    if job.job_type == fusion_build::blender::RENDER_TYPE {
        count.remove("");
    }
    let Some(most) = count.values().max().copied() else {
        return (None, true);
    };
    let mut first: Vec<&str> = count
        .into_iter()
        .filter(|(_, workers)| *workers == most)
        .map(|(sheet, _)| sheet)
        .collect();
    if first.len() > 1 {
        first.retain(|sheet| !sheet.is_empty());
    }
    let clear = first.len() == 1;
    (first.last().map(|sheet| (*sheet).to_owned()), clear)
}

/// `Err`: it can never take the job as things are. `Ok(None)`: not now,
/// its budget is taken. `Ok(Some(free))`: its free share of CPU.
pub(crate) fn check(job: &Wanted, worker: &Candidate) -> Result<Option<f64>, String> {
    if let Some(why) = &worker.held {
        return Err(why.clone());
    }
    if let Some((_, why)) = job.avoid.iter().find(|(node, _)| *node == worker.node_id) {
        return Err(why.clone());
    }
    let support = worker.jobs.as_ref().ok_or_else(|| {
        fusion_i18n::t!(
            "an older Fusion that does not list its job types (use --node)",
            "un Fusion antiguo que no dice sus tipos de trabajo (usa --node)"
        )
    })?;
    let kind = support
        .types
        .iter()
        .find(|kind| kind.name == job.job_type)
        .ok_or_else(|| {
            // Empty: that batch uses a type set by hand.
            if job.sheet.as_deref().unwrap_or_default().is_empty() {
                fusion_i18n::t!("does not run {:?}", "no ejecuta {:?}", job.job_type)
            } else {
                fusion_i18n::t!(
                    "does not offer the sheet {:?} (its owner adds it with fusion worker types add; if it is there, fusion worker types says why not)",
                    "no ofrece la ficha {:?} (su dueño la añade con fusion worker types add; si ya está, fusion worker types dice por qué no)",
                    job.job_type
                )
            }
        })?;
    if job.files && !kind.files {
        return Err(fusion_i18n::t!(
            "its {:?} does not take files",
            "su {:?} no admite archivos",
            job.job_type
        ));
    }
    if job.network && !support.networks {
        let why = &support.networks_blocked;
        return Err(if why.is_empty() {
            fusion_i18n::t!(
                "an older Fusion without private networks",
                "un Fusion antiguo sin redes privadas"
            )
        } else {
            fusion_i18n::t!("no private networks: {why}", "sin redes privadas: {why}")
        });
    }
    if let Some(wanted) = &job.type_version {
        if &kind.version != wanted {
            let has = if kind.version.is_empty() {
                fusion_i18n::t!("no declared version", "ninguna versión declarada")
            } else {
                fusion_i18n::t!("version {}", "la versión {}", kind.version)
            };
            return Err(fusion_i18n::t!(
                "its {:?} has {has}; the job needs {wanted}",
                "su {:?} tiene {has}; el trabajo necesita {wanted}",
                job.job_type
            ));
        }
    }
    if let Some(why) = job
        .sheet
        .as_ref()
        .and_then(|sheet| other_sheet(sheet, kind))
    {
        return Err(why);
    }
    if let Some(timeout) = job.timeout_secs {
        if kind.max_timeout_secs > 0 && timeout > kind.max_timeout_secs {
            return Err(fusion_i18n::t!(
                "allows at most {} s for {:?}",
                "permite como mucho {} s para {:?}",
                kind.max_timeout_secs,
                job.job_type
            ));
        }
    }
    let budget_cpu = u64::from(support.cpu_millicores);
    let budget_memory = support.memory_max_bytes;
    if job
        .cpu_millicores
        .is_some_and(|asked| u64::from(asked) > budget_cpu)
    {
        return Err(fusion_i18n::t!(
            "its budget is {} CPUs",
            "su presupuesto es de {} CPU",
            cores(budget_cpu)
        ));
    }
    if job
        .memory_max_bytes
        .is_some_and(|asked| asked > budget_memory)
    {
        return Err(fusion_i18n::t!(
            "its budget is {} of memory",
            "su presupuesto es de {} de memoria",
            format_bytes(budget_memory)
        ));
    }
    // Phase 7.0: it would send it back.
    let cannot = [
        (
            job.memory_max_bytes.is_some() && !support.limit_memory,
            fusion_i18n::t!("cannot limit memory", "no puede limitar la memoria"),
        ),
        (
            job.cpu_millicores.is_some() && !support.limit_cpu,
            fusion_i18n::t!("cannot limit the CPU", "no puede limitar la CPU"),
        ),
        (
            job.pids_max.is_some() && !support.limit_pids,
            fusion_i18n::t!("cannot limit processes", "no puede limitar los procesos"),
        ),
    ];
    if let Some((_, why)) = cannot
        .into_iter()
        .find(|(cannot, _)| support.limits_known && *cannot)
    {
        return Err(fusion_i18n::t!(
            "{why} (fusion doctor there says why)",
            "{why} (fusion doctor dice allí por qué)"
        ));
    }
    let wants_hardware =
        job.min_cpus.is_some() || job.min_memory_bytes.is_some() || !job.architectures.is_empty();
    if wants_hardware {
        let hardware = worker.hardware.as_ref().ok_or_else(|| {
            fusion_i18n::t!(
                "has not reported its hardware yet",
                "aún no ha enviado su hardware"
            )
        })?;
        if !job.architectures.is_empty() {
            let arch = fusion_discovery::normalize_architecture(&hardware.cpu.architecture)
                .unwrap_or_else(|_| hardware.cpu.architecture.clone());
            if !job.architectures.contains(&arch) {
                return Err(fusion_i18n::t!(
                    "its architecture is {arch}",
                    "su arquitectura es {arch}"
                ));
            }
        }
        if job
            .min_cpus
            .is_some_and(|cpus| cpus > hardware.cpu.logical_threads)
        {
            return Err(fusion_i18n::t!(
                "has {} logical CPUs",
                "tiene {} CPU lógicas",
                hardware.cpu.logical_threads
            ));
        }
        if job
            .min_memory_bytes
            .is_some_and(|memory| memory > hardware.memory.available_bytes)
        {
            return Err(fusion_i18n::t!(
                "has {} available memory",
                "tiene {} de memoria disponible",
                format_bytes(hardware.memory.available_bytes)
            ));
        }
    }
    let need_cpu = taken(job.cpu_millicores.map(u64::from), budget_cpu);
    let tail = job
        .tail_pieces
        .is_some_and(|left| left.saturating_mul(need_cpu) < budget_cpu);
    let free_cpu = (budget_cpu * if tail { 2 } else { 1 }).saturating_sub(worker.used_millicores);
    let free_memory = budget_memory.saturating_sub(worker.used_memory_bytes);
    let need_memory = taken(job.memory_max_bytes, budget_memory);
    // The budget is a share of the RAM, whatever the owner uses: a job's
    // --memory must also fit in what is free on the machine now, less a
    // reserve for the owner and the jobs given to it not yet started. One
    // without --memory is started with what is free (the Worker lowers its
    // limit), so it only needs some. Its running jobs may still grow up to
    // their limits: that is kept out too. The Worker checks it again for
    // every job (--node ones too) and sends back one that does not fit.
    if let Some(hardware) = &worker.hardware {
        let headroom = worker
            .jobs
            .as_ref()
            .map_or(0, |jobs| jobs.jobs_memory_headroom_bytes);
        let room = fusion_resources::room_for_jobs(
            hardware.memory.available_bytes,
            hardware.memory.total_bytes,
        )
        .saturating_sub(worker.pending_memory_bytes)
        .saturating_sub(headroom);
        let need = job
            .memory_max_bytes
            .map_or(fusion_resources::MIN_JOB_MEMORY_BYTES, |_| need_memory);
        if need > room {
            // Kept for jobs given to it and not started yet: also a group's
            // other members, while the Master tries to place them all.
            let rest = if worker.pending_memory_bytes > 0 || headroom > 0 {
                fusion_i18n::t!(
                    "the rest is used by its owner's programs or kept for jobs just given to it or still growing",
                    "el resto lo usan los programas de su dueño o está guardado para trabajos recién dados o que aún crecen"
                )
            } else {
                fusion_i18n::t!(
                    "its owner's programs use the rest",
                    "el resto lo usan los programas de su dueño"
                )
            };
            return Err(fusion_i18n::t!(
                "only {} of memory is free there now for jobs ({rest}); a smaller --memory may fit",
                "allí solo quedan libres {} de memoria para trabajos ({rest}); puede caber con un --memory menor",
                format_bytes(room)
            ));
        }
    }
    if free_cpu < need_cpu || free_memory < need_memory || budget_cpu == 0 {
        return Ok(None);
    }
    // Ranked by its real free share: a Worker with idle CPUs comes first.
    let free = budget_cpu.saturating_sub(worker.used_millicores);
    Ok(Some(free as f64 / budget_cpu as f64))
}

fn available(worker: &Candidate) -> u64 {
    worker
        .hardware
        .as_ref()
        .map_or(0, |hardware| hardware.memory.available_bytes)
}

/// Its free budget, as `fusion job show` tells it.
fn room(worker: &Candidate) -> String {
    let Some(support) = &worker.jobs else {
        return worker.name.clone();
    };
    let budget_cpu = u64::from(support.cpu_millicores);
    fusion_i18n::t!(
        "{} with {} of {} CPUs and {} of {} memory free",
        "{} con {} de {} CPU y {} de {} de memoria libres",
        worker.name,
        cores(budget_cpu.saturating_sub(worker.used_millicores)),
        cores(budget_cpu),
        format_bytes(
            support
                .memory_max_bytes
                .saturating_sub(worker.used_memory_bytes)
        ),
        format_bytes(support.memory_max_bytes),
    )
}

fn cores(millicores: u64) -> String {
    let text = format!("{:.2}", millicores as f64 / 1000.0);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    /// A simulated Worker: its types, budget (CPUs, GiB) and what is taken.
    fn worker(
        name: &str,
        types: &[(&str, u64)],
        cpus: u32,
        gib: u64,
        used: (u64, u64),
    ) -> Candidate {
        Candidate {
            node_id: format!("id-{name}"),
            name: name.to_owned(),
            jobs: Some(JobSupport {
                types: types
                    .iter()
                    .map(|(name, max)| JobTypeInfo {
                        files: false,
                        version: String::new(),
                        name: (*name).to_owned(),
                        max_timeout_secs: *max,
                        not_idempotent: false,
                        ..Default::default()
                    })
                    .collect(),
                cpu_millicores: cpus * 1000,
                memory_max_bytes: gib * GIB,
                can_freeze: true,
                master_budget: false,
                ..Default::default()
            }),
            hardware: Some(HardwareSnapshot {
                cpu: fusion_discovery::CpuCapabilities {
                    architecture: "x86_64".to_owned(),
                    logical_threads: cpus + 1,
                    ..Default::default()
                },
                memory: fusion_discovery::MemoryCapabilities {
                    available_bytes: 2 * gib * GIB,
                    ..Default::default()
                },
                ..Default::default()
            }),
            used_millicores: used.0 * 1000,
            used_memory_bytes: used.1 * GIB,
            held: None,
            running: Vec::new(),
            download_bytes_per_sec: None,
            pending_memory_bytes: 0,
        }
    }

    /// A running job of `priority` taking `cpus`, newest last in the list.
    fn running(id: &str, priority: i64, cpus: u64, frozen: bool) -> Running {
        Running {
            job_id: id.to_owned(),
            priority,
            millicores: cpus * 1000,
            frozen,
            ..Default::default()
        }
    }

    /// A preemption by freezing, as (node, frozen jobs).
    fn frozen_for(
        job: &Wanted,
        priority: i64,
        workers: &[Candidate],
    ) -> Option<(String, Vec<String>)> {
        preempt(job, priority, workers).map(|room| {
            assert!(!room.stop, "stopped instead of frozen");
            (room.node_id, room.victims)
        })
    }

    #[test]
    fn a_worker_that_cannot_freeze_stops_only_stoppable_jobs_and_waits_for_them() {
        let urgent = Wanted {
            cpu_millicores: Some(2000),
            memory_max_bytes: Some(2 * GIB),
            ..job("echo")
        };
        // 4 CPUs and 4 GiB, all taken by a low job that may stop (2 CPUs,
        // 2 GiB), a low one that may not (1 CPU) and a high one (1 CPU).
        let mut plain = worker("plain", &[("echo", 0)], 4, 4, (4, 4));
        plain.jobs.as_mut().unwrap().can_freeze = false;
        let stoppable = |id: &str, cpus: u64| Running {
            memory: 2 * GIB,
            stoppable: true,
            ..running(id, -1, cpus, false)
        };
        plain.running = vec![
            stoppable("low", 2),
            running("pinned", -1, 1, false),
            running("high", 1, 1, false),
        ];
        // Stopping frees memory too (freezing would not).
        let room = preempt(&urgent, 1, &[plain.clone()]).expect("no room made");
        assert_eq!(
            room,
            Preemption {
                node_id: "id-plain".to_owned(),
                victims: vec!["low".to_owned()],
                stop: true,
            }
        );
        // While it stops, its room counts: nothing more is stopped.
        plain.running[0].stopping = true;
        let again = preempt(&urgent, 1, &[plain.clone()]).expect("no room");
        assert!(again.stop && again.victims.is_empty());
        // Only stoppable jobs: without "low", nothing to do.
        plain.running.remove(0);
        assert_eq!(preempt(&urgent, 1, &[plain.clone()]), None);
        // A Worker that can freeze wins over one that must stop.
        let mut frozen = worker("zz-freezer", &[("echo", 0)], 4, 8, (4, 3));
        frozen.running = vec![running("other-low", -1, 2, false)];
        let mut plain = worker("plain", &[("echo", 0)], 4, 4, (4, 4));
        plain.jobs.as_mut().unwrap().can_freeze = false;
        plain.running = vec![stoppable("low", 2)];
        let room = preempt(&urgent, 1, &[plain, frozen]).expect("no room");
        assert_eq!((room.node_id.as_str(), room.stop), ("id-zz-freezer", false));
    }

    #[test]
    fn a_speculative_job_makes_room_in_memory_too_as_it_is_cancelled() {
        let urgent = Wanted {
            cpu_millicores: Some(1000),
            memory_max_bytes: Some(GIB),
            ..job("echo")
        };
        // Its memory is all taken by one job: freezing would not free it.
        let mut full = worker("full", &[("echo", 0)], 4, 2, (1, 2));
        full.running = vec![Running {
            memory: 2 * GIB,
            ..running("low", -1, 1, false)
        }];
        assert_eq!(frozen_for(&urgent, 1, &[full.clone()]), None);
        full.running[0].priority = crate::jobs::SPECULATIVE;
        let (node, victims) = frozen_for(&urgent, 1, &[full]).expect("no room made");
        assert_eq!(
            (node.as_str(), victims),
            ("id-full", vec!["low".to_owned()])
        );
    }

    #[test]
    fn an_urgent_job_freezes_the_fewest_lower_priority_jobs_and_they_thaw_later() {
        let urgent = Wanted {
            cpu_millicores: Some(2000),
            memory_max_bytes: Some(GIB),
            ..job("echo")
        };
        // 4 CPUs, all taken: a low (1 CPU), a normal (2) and a high (1) job.
        let mut full = worker("full", &[("echo", 0)], 4, 8, (4, 3));
        full.running = vec![
            running("low", -1, 1, false),
            running("normal", 0, 2, false),
            running("high", 1, 1, false),
        ];
        assert!(matches!(choose(&urgent, &[full.clone()]), Choice::Wait(_)));
        // High priority: freezing the low job is not enough, so the normal
        // one too (lowest first); never the high one.
        let (node, frozen) = frozen_for(&urgent, 1, &[full.clone()]).expect("no preemption");
        assert_eq!(
            (node.as_str(), frozen),
            ("id-full", vec!["low".to_owned(), "normal".to_owned()])
        );
        // Normal priority may only freeze the low job: not enough room.
        assert_eq!(frozen_for(&urgent, 0, &[full.clone()]), None);
        // The Worker that needs fewer frozen jobs wins.
        let mut lighter = worker("lighter", &[("echo", 0)], 4, 8, (4, 3));
        lighter.running = vec![running("big-low", -1, 3, false), running("x", 1, 1, false)];
        let (node, frozen) = frozen_for(&urgent, 1, &[full.clone(), lighter]).expect("none");
        assert_eq!(
            (node.as_str(), frozen),
            ("id-lighter", vec!["big-low".to_owned()])
        );
        // Memory is not freed by freezing; a Worker that cannot freeze stops
        // only stoppable jobs (none here).
        let mut no_memory = full.clone();
        no_memory.used_memory_bytes = 8 * GIB;
        assert_eq!(frozen_for(&urgent, 1, &[no_memory]), None);
        let mut old = full.clone();
        old.jobs.as_mut().unwrap().can_freeze = false;
        assert_eq!(frozen_for(&urgent, 1, &[old]), None);

        // After the freeze, the urgent job runs: the frozen ones stay frozen.
        let mut after = full.clone();
        after.running[0].frozen = true;
        after.running[1].frozen = true;
        after.running.push(running("urgent", 1, 2, false));
        after.used_millicores = 6000;
        assert!(thaw(&after).is_empty());
        // Nothing waiting may use their room unless above them...
        assert!(matches!(
            choose(&job_cpus(1), &[after.clone()]),
            Choice::Wait(_)
        ));
        assert_eq!(
            frozen_for(&job_cpus(1), 1, &[after.clone()]),
            Some(("id-full".to_owned(), Vec::new())),
            "a high job uses the room of frozen lower ones"
        );
        assert_eq!(frozen_for(&job_cpus(1), -1, &[after.clone()]), None);
        // ...and when the urgent job ends, both thaw, normal first.
        after.running.pop();
        after.used_millicores = 4000;
        assert_eq!(thaw(&after), vec!["normal".to_owned(), "low".to_owned()]);
        // Room for the low one only (another 2-CPU job came): the normal
        // one is not overtaken.
        after.used_millicores = 6000;
        assert!(thaw(&after).is_empty());
    }

    #[test]
    fn the_last_pieces_of_a_batch_run_beside_a_full_worker_s_jobs() {
        // 16 one-CPU pieces fill the ASUS; 4 pieces left would be a round of
        // their own with 12 CPUs idle (the 20 video segments of 19-12-2026).
        let asus = worker("asus", &[("echo", 0)], 16, 32, (16, 16));
        let mut piece = job_cpus(1);
        assert!(matches!(choose(&piece, &[asus.clone()]), Choice::Wait(_)));
        piece.tail_pieces = Some(4);
        assert!(matches!(
            choose(&piece, &[asus.clone()]),
            Choice::Chosen(..)
        ));
        // 16 left fill a round of their own: they wait.
        piece.tail_pieces = Some(16);
        assert!(matches!(choose(&piece, &[asus.clone()]), Choice::Wait(_)));
        // A Worker with idle CPUs comes first.
        piece.tail_pieces = Some(4);
        let idle = worker("t410", &[("echo", 0)], 4, 8, (0, 0));
        match choose(&piece, &[asus, idle]) {
            Choice::Chosen(node, _) => assert_eq!(node, "id-t410"),
            Choice::Wait(why) => panic!("{why}"),
        }
    }

    fn job_cpus(cpus: u32) -> Wanted {
        Wanted {
            cpu_millicores: Some(cpus * 1000),
            memory_max_bytes: Some(GIB),
            ..job("echo")
        }
    }

    fn job(kind: &str) -> Wanted {
        Wanted {
            job_type: kind.to_owned(),
            ..Wanted::default()
        }
    }

    #[test]
    fn network_jobs_only_go_where_networks_work() {
        let mut able = worker("able", &[("py", 0)], 4, 8, (0, 0));
        able.jobs.as_mut().unwrap().networks = true;
        let mut blocked = worker("blocked", &[("py", 0)], 16, 32, (0, 0));
        blocked.jobs.as_mut().unwrap().networks_blocked = "AppArmor".into();
        let networked = Wanted {
            network: true,
            ..job("py")
        };
        // The bigger Worker would win, but it cannot.
        assert_eq!(
            chosen(&choose(&networked, &[blocked.clone(), able])),
            "id-able"
        );
        assert_eq!(
            chosen(&choose(&job("py"), &[blocked.clone()])),
            "id-blocked"
        );
        match choose(&networked, &[blocked]) {
            Choice::Wait(why) => assert!(why.contains("no private networks: AppArmor"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_job_with_a_limit_goes_only_where_the_worker_applies_it() {
        type Set = fn(&mut JobSupport);
        for (limited, set, says) in [
            (
                Wanted {
                    memory_max_bytes: Some(GIB),
                    ..job("echo")
                },
                (|support| support.limit_memory = true) as Set,
                "memory",
            ),
            (
                Wanted {
                    cpu_millicores: Some(1000),
                    ..job("echo")
                },
                |support| support.limit_cpu = true,
                "CPU",
            ),
            (
                Wanted {
                    pids_max: Some(50),
                    ..job("echo")
                },
                |support| support.limit_pids = true,
                "processes",
            ),
        ] {
            let mut one = worker("one", &[("echo", 0)], 4, 8, (0, 0));
            // From before: it says nothing of its limits.
            assert!(check(&limited, &one).is_ok(), "{says}");
            one.jobs.as_mut().unwrap().limits_known = true;
            let why = check(&limited, &one).unwrap_err();
            assert!(why.contains(says), "{why}");
            assert!(check(&job("echo"), &one).is_ok(), "{says}");
            set(one.jobs.as_mut().unwrap());
            assert!(check(&limited, &one).is_ok(), "{says}");
        }
    }

    fn chosen(choice: &Choice) -> &str {
        match choice {
            Choice::Chosen(node, _) => node,
            Choice::Wait(why) => panic!("expected a Worker, it waits: {why}"),
        }
    }

    #[test]
    fn a_job_waits_when_the_owner_uses_the_memory_its_budget_promised() {
        // 8 GiB budget, but the machine has only 3 GiB available now.
        let mut busy = worker("busy", &[("echo", 0)], 4, 8, (0, 0));
        busy.hardware.as_mut().unwrap().memory.available_bytes = 3 * GIB;
        let big = Wanted {
            memory_max_bytes: Some(4 * GIB),
            ..job_cpus(1)
        };
        let Choice::Wait(why) = choose(&big, &[busy.clone()]) else {
            panic!("placed where the owner needs the memory")
        };
        // 3 GiB less the 512 MiB reserve.
        assert!(
            why.contains("busy: only 2.5 GiB of memory is free there now"),
            "{why}"
        );
        // Without --memory it may go: the Worker starts it with what is free.
        let no_limit = Wanted {
            cpu_millicores: Some(1000),
            ..job("echo")
        };
        assert!(matches!(
            choose(&no_limit, &[busy.clone()]),
            Choice::Chosen(..)
        ));
        let mut full = busy.clone();
        full.hardware.as_mut().unwrap().memory.available_bytes = GIB / 2;
        assert!(matches!(choose(&no_limit, &[full]), Choice::Wait(_)));
        assert!(matches!(
            choose(
                &Wanted {
                    memory_max_bytes: Some(GIB),
                    ..job_cpus(1)
                },
                &[busy.clone()]
            ),
            Choice::Chosen(..)
        ));
        // Jobs given to it that have not started yet count as used, and
        // the reason does not blame the owner alone.
        busy.pending_memory_bytes = 2 * GIB;
        match choose(
            &Wanted {
                memory_max_bytes: Some(GIB),
                ..job_cpus(1)
            },
            &[busy.clone()],
        ) {
            Choice::Wait(why) => assert!(why.contains("kept for jobs just given to it"), "{why}"),
            Choice::Chosen(..) => panic!("chosen with its memory kept for other jobs"),
        }
        // Its running jobs may still grow up to their limits: kept too.
        busy.pending_memory_bytes = 0;
        busy.jobs.as_mut().unwrap().jobs_memory_headroom_bytes = 2 * GIB;
        match choose(
            &Wanted {
                memory_max_bytes: Some(GIB),
                ..job_cpus(1)
            },
            &[busy.clone()],
        ) {
            Choice::Wait(why) => assert!(why.contains("still growing"), "{why}"),
            Choice::Chosen(..) => panic!("chosen with its memory kept for running jobs"),
        }
        busy.jobs.as_mut().unwrap().jobs_memory_headroom_bytes = 0;
        // The reserve is 5 % of a big machine.
        let hardware = busy.hardware.as_mut().unwrap();
        hardware.memory.total_bytes = 64 * GIB;
        hardware.memory.available_bytes = 4 * GIB;
        assert!(matches!(
            choose(
                &Wanted {
                    memory_max_bytes: Some(GIB),
                    ..job_cpus(1)
                },
                &[busy]
            ),
            Choice::Wait(_)
        ));
    }

    #[test]
    fn a_slow_worker_gets_no_piece_it_would_end_after_the_fast_ones_end_all() {
        let pace = |pairs: &[(&str, f64)]| {
            pairs
                .iter()
                .map(|(node, secs)| ((*node).to_owned(), *secs, 0.0, 1.0))
                .collect::<Vec<_>>()
        };
        // The ASUS and the T410 of the 11-12-2026 render: 4.3 s and 74 s.
        let both = pace(&[("asus", 4.3), ("t410", 74.0)]);
        let slow = too_slow(&both, 11);
        assert_eq!(slow.len(), 1);
        assert_eq!(slow[0].0, "t410");
        assert!((slow[0].2 - 47.3).abs() < 0.01, "{slow:?}");
        // Many pieces left: the slow one helps.
        assert!(too_slow(&both, 30).is_empty());
        // Two fast Workers clear it twice as fast.
        let three = pace(&[("a", 4.0), ("b", 4.0), ("slow", 30.0)]);
        assert_eq!(too_slow(&three, 14).len(), 1);
        assert!(too_slow(&three, 16).is_empty());
        // The X280 and the T410 of the 18-12-2026 render: the X280 still
        // had 130 s of its piece, so the T410 (173 s) ends the last one first.
        let busy = vec![
            ("x280".to_owned(), 151.0, 130.0, 1.0),
            ("t410".to_owned(), 173.0, 0.0, 1.0),
        ];
        assert!(too_slow(&busy, 1).is_empty());
        // A Worker that runs 16 pieces at once clears them 16 times as
        // fast: the 20 segments of the 19-12-2026 video take the ASUS two
        // rounds, and the T410 (2.7 times slower) would end after them.
        let many = vec![
            ("asus".to_owned(), 1.0, 0.0, 16.0),
            ("t410".to_owned(), 2.7, 0.0, 3.0),
        ];
        assert_eq!(too_slow(&many, 20).len(), 1);
        assert!(too_slow(&many, 128).is_empty());
        // Equal Workers never rule each other out.
        assert!(too_slow(&pace(&[("a", 4.0), ("b", 4.0)]), 1).is_empty());
        // The job then avoids it, and says why.
        let job = Wanted {
            avoid: vec![("id-b".to_owned(), "too slow here".to_owned())],
            ..job("echo")
        };
        let only_b = [worker("b", &[("echo", 0)], 4, 4, (0, 0))];
        assert_eq!(
            choose(&job, &only_b),
            Choice::Wait("waiting for a Worker: b: too slow here".to_owned())
        );
        let with_a = [worker("a", &[("echo", 0)], 4, 4, (0, 0)), only_b[0].clone()];
        assert_eq!(chosen(&choose(&job, &with_a)), "id-a");
    }

    #[test]
    fn a_job_with_files_goes_where_they_arrive_sooner_if_that_is_known() {
        // "wifi" has more free CPU; "cable" gets files 20 times faster.
        let mut wifi = worker("wifi", &[("echo", 0)], 8, 8, (0, 0));
        wifi.download_bytes_per_sec = Some(5e6);
        let mut cable = worker("cable", &[("echo", 0)], 4, 8, (2, 0));
        cable.download_bytes_per_sec = Some(100e6);
        let big = Wanted {
            input_bytes: 500_000_000,
            ..job_cpus(1)
        };
        let workers = [wifi.clone(), cable.clone()];
        let Choice::Chosen(node, why) = choose(&big, &workers) else {
            panic!("waits")
        };
        assert_eq!(node, "id-cable");
        assert!(why.contains("its files arrive there in about 5 s"), "{why}");
        // Without files, or with a small difference, free CPU decides.
        assert_eq!(chosen(&choose(&job_cpus(1), &workers)), "id-wifi");
        let small = Wanted {
            input_bytes: 1_000_000,
            ..job_cpus(1)
        };
        assert_eq!(chosen(&choose(&small, &workers)), "id-wifi");
        // "wifi" already has the files: nothing to send, free CPU decides.
        let held = Wanted {
            held_bytes: vec![("id-wifi".to_owned(), 500_000_000)],
            ..big.clone()
        };
        assert_eq!(chosen(&choose(&held, &workers)), "id-wifi");
        // A Worker never measured: the network does not count.
        cable.download_bytes_per_sec = None;
        assert_eq!(chosen(&choose(&big, &[wifi, cable])), "id-wifi");
    }

    #[test]
    fn a_job_with_files_goes_only_where_its_type_takes_them() {
        let plain = worker("plain", &[("render", 0)], 8, 8, (0, 0));
        let mut takes = worker("takes", &[("render", 0)], 2, 2, (0, 0));
        takes.jobs.as_mut().unwrap().types[0].files = true;
        let with_files = Wanted {
            files: true,
            ..job("render")
        };
        let choice = choose(&with_files, &[plain.clone(), takes]);
        assert_eq!(chosen(&choice), "id-takes");
        let Choice::Wait(why) = choose(&with_files, &[plain.clone()]) else {
            panic!("sent to a type without files")
        };
        assert!(why.contains("does not take files"), "{why}");
        // Without files, any Worker of the type.
        assert_eq!(chosen(&choose(&job("render"), &[plain])), "id-plain");
    }

    #[test]
    fn a_batch_uses_the_sheet_most_workers_have() {
        let with = |name: &str, kind: &str, sheet: &str| {
            let mut one = worker(name, &[(kind, 0)], 4, 8, (0, 0));
            one.jobs.as_mut().unwrap().types[0].sheet = sheet.to_owned();
            one
        };
        let chosen = |workers: &[Candidate]| batch_sheet(&job("x"), workers);
        let clear = |sheet: &str| (Some(sheet.to_owned()), true);
        assert_eq!(chosen(&[]), (None, true));
        assert_eq!(chosen(&[with("a", "other", "s1")]), (None, true));
        assert_eq!(chosen(&[with("a", "x", "")]), clear(""));
        // The odd one does not decide, whatever its name.
        let mut most = vec![
            with("a", "x", "s9"),
            with("b", "x", "s1"),
            with("c", "x", "s1"),
        ];
        assert_eq!(chosen(&most), clear("s1"));
        // One that takes no work does not count. Then two sheets tie: not a
        // clear choice (the Master waits a moment before tying the batch).
        most[2].held = Some("paused".to_owned());
        assert_eq!(chosen(&most), (Some("s9".to_owned()), false));
        // A sheet wins a tie with a type set by hand, with no wait.
        let tie = [with("a", "x", ""), with("b", "x", "s1")];
        assert_eq!(chosen(&tie), clear("s1"));
        let three = [
            with("a", "x", ""),
            with("b", "x", "s1"),
            with("c", "x", "s2"),
        ];
        assert_eq!(chosen(&three), (Some("s2".to_owned()), false));
        // The Blender adapter ties nothing, however many there are.
        let kind = fusion_build::blender::RENDER_TYPE;
        let render = |workers: &[Candidate]| batch_sheet(&job(kind), workers);
        let adapters = [with("a", kind, ""), with("b", kind, "")];
        assert_eq!(render(&adapters), (None, true));
        let [a, b] = adapters;
        assert_eq!(render(&[a, b, with("c", kind, "s1")]), clear("s1"));
    }

    #[test]
    fn a_job_that_needs_a_version_goes_only_where_the_type_has_it() {
        let mut new = worker("new", &[("blender-render", 0)], 2, 2, (0, 0));
        new.jobs.as_mut().unwrap().types[0].version = "4.2.3 LTS".to_owned();
        let mut old = worker("old", &[("blender-render", 0)], 8, 8, (0, 0));
        old.jobs.as_mut().unwrap().types[0].version = "3.6.0".to_owned();
        let pinned = Wanted {
            type_version: Some("4.2.3 LTS".to_owned()),
            ..job("blender-render")
        };
        assert_eq!(chosen(&choose(&pinned, &[old.clone(), new])), "id-new");
        let Choice::Wait(why) = choose(&pinned, &[old]) else {
            panic!("sent to another version")
        };
        assert!(
            why.contains("version 3.6.0; the job needs 4.2.3 LTS"),
            "{why}"
        );
    }

    #[test]
    fn only_workers_that_run_the_type_and_fit_its_limits_are_chosen() {
        let workers = [
            worker("old", &[], 8, 8, (0, 0)),
            worker("echoes", &[("echo", 0)], 8, 8, (0, 0)),
            worker("primes", &[("primes", 60)], 2, 2, (0, 0)),
        ];
        let choice = choose(&job("primes"), &workers);
        assert_eq!(chosen(&choice), "id-primes");
        let Choice::Chosen(_, why) = choice else {
            unreachable!()
        };
        assert!(why.contains("primes with 2 of 2 CPUs"), "{why}");
        assert!(why.contains("echoes: does not run \"primes\""), "{why}");
        // A sheet nobody has: how to add it.
        let split = Wanted {
            sheet: Some("abc".to_owned()),
            ..job("videos")
        };
        let Choice::Wait(why) = choose(&split, &workers) else {
            panic!("a Worker without the sheet was chosen")
        };
        assert!(why.contains("fusion worker types add"), "{why}");
        // The old Worker said nothing: never chosen, and told why.
        let mut older = workers[0].clone();
        older.jobs = None;
        let Choice::Wait(why) = choose(&job("echo"), &[older]) else {
            panic!("an older Worker was chosen")
        };
        assert!(why.contains("older Fusion"), "{why}");
        // Its longest timeout and its budget are limits.
        let long = Wanted {
            timeout_secs: Some(600),
            ..job("primes")
        };
        assert!(
            matches!(choose(&long, &workers), Choice::Wait(why) if why.contains("at most 60 s"))
        );
        let big = Wanted {
            cpu_millicores: Some(4000),
            ..job("primes")
        };
        assert!(
            matches!(choose(&big, &workers), Choice::Wait(why) if why.contains("budget is 2 CPUs"))
        );
    }

    #[test]
    fn a_drained_or_paused_worker_is_never_chosen_and_says_why() {
        let mut held = worker("held", &[("echo", 0)], 8, 8, (0, 0));
        held.held = Some("paused by its owner".to_owned());
        let busy = worker("busy", &[("echo", 0)], 2, 2, (2, 2));
        let Choice::Wait(why) = choose(&job("echo"), &[held.clone(), busy.clone()]) else {
            panic!("a held Worker was chosen")
        };
        assert!(why.contains("held: paused by its owner"), "{why}");
        let free = worker("free", &[("echo", 0)], 1, 1, (0, 0));
        assert_eq!(chosen(&choose(&job("echo"), &[held, free])), "id-free");
    }

    #[test]
    fn requirements_rule_out_workers_by_architecture_cpus_and_memory() {
        let mut arm = worker("arm", &[("echo", 0)], 4, 4, (0, 0));
        arm.hardware.as_mut().unwrap().cpu.architecture = "arm64".to_owned();
        let small = worker("small", &[("echo", 0)], 1, 1, (0, 0));
        let workers = [arm, small];
        let on_arm = Wanted {
            architectures: vec!["aarch64".to_owned()],
            ..job("echo")
        };
        assert_eq!(chosen(&choose(&on_arm, &workers)), "id-arm");
        let many = Wanted {
            min_cpus: Some(4),
            ..job("echo")
        };
        assert_eq!(chosen(&choose(&many, &workers)), "id-arm");
        let memory = Wanted {
            min_memory_bytes: Some(9 * GIB),
            ..job("echo")
        };
        assert!(
            matches!(choose(&memory, &workers), Choice::Wait(why) if why.contains("available memory"))
        );
        // Without a hardware report, requirements cannot be checked.
        let mut silent = worker("silent", &[("echo", 0)], 8, 8, (0, 0));
        silent.hardware = None;
        assert!(
            matches!(choose(&many, &[silent.clone()]), Choice::Wait(why) if why.contains("not reported"))
        );
        assert_eq!(chosen(&choose(&job("echo"), &[silent])), "id-silent");
    }

    #[test]
    fn the_freest_worker_wins_and_a_full_one_makes_the_job_wait() {
        let small = Wanted {
            cpu_millicores: Some(1000),
            memory_max_bytes: Some(GIB),
            ..job("echo")
        };
        let workers = [
            worker("half", &[("echo", 0)], 8, 8, (4, 1)),
            worker("quarter", &[("echo", 0)], 4, 8, (3, 1)),
        ];
        let choice = choose(&small, &workers);
        assert_eq!(chosen(&choice), "id-half");
        let Choice::Chosen(_, why) = choice else {
            unreachable!()
        };
        assert!(why.contains("also possible: quarter"), "{why}");
        // A job that asks for nothing takes a whole budget: only an idle
        // Worker takes it, so no Worker goes over its budget.
        assert!(
            matches!(choose(&job("echo"), &workers), Choice::Wait(why) if why.contains("not enough"))
        );
        let idle = worker("idle", &[("echo", 0)], 2, 2, (0, 0));
        assert_eq!(
            chosen(&choose(&job("echo"), &[workers[0].clone(), idle])),
            "id-idle"
        );
        // Equal room: by available memory, then by name.
        let a = worker("a", &[("echo", 0)], 4, 4, (0, 0));
        let b = worker("b", &[("echo", 0)], 4, 4, (0, 0));
        assert_eq!(chosen(&choose(&small, &[b.clone(), a.clone()])), "id-a");
        let mut roomy = b;
        roomy.hardware.as_mut().unwrap().memory.available_bytes = 64 * GIB;
        assert_eq!(chosen(&choose(&small, &[a, roomy])), "id-b");
        assert_eq!(
            choose(&small, &[]),
            Choice::Wait("waiting for a Worker: none is connected".to_owned())
        );
    }

    #[test]
    fn a_job_takes_what_it_asked_for_or_the_whole_budget() {
        assert_eq!(taken(Some(500), 4000), 500);
        assert_eq!(taken(Some(9000), 4000), 4000);
        assert_eq!(taken(None, 4000), 4000);
    }
}
