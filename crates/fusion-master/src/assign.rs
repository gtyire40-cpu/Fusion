//! Phase 5a: the Worker for a job sent without `--node`. A pure decision
//! (Workers in, choice and its reasons out), so it is tested with simulated
//! nodes; [`crate::jobs`] feeds it from the connected Workers and the
//! database. See docs/planificador.md.

use fusion_discovery::HardwareSnapshot;
use fusion_proto::v1::JobSupport;
use fusion_resources::format_bytes;

/// What a waiting job asks for.
#[derive(Clone, Debug, Default)]
pub(crate) struct Wanted {
    pub job_type: String,
    /// Given with `--timeout` (`None`: the default, which fits any type).
    pub timeout_secs: Option<u64>,
    pub cpu_millicores: Option<u32>,
    pub memory_max_bytes: Option<u64>,
    pub min_cpus: Option<u32>,
    pub min_memory_bytes: Option<u64>,
    /// Normalized names; empty accepts any.
    pub architectures: Vec<String>,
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
    /// Why it takes no new work now (drained or paused, Phase 5c).
    pub held: Option<String>,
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
        return Choice::Wait("waiting for a Worker: none is connected".to_owned());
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
    // Most free CPU for its budget, then most available memory, then by
    // name: the same state always gives the same choice.
    fits.sort_by(|(a, a_free), (b, b_free)| {
        b_free
            .total_cmp(a_free)
            .then_with(|| available(b).cmp(&available(a)))
            .then_with(|| a.name.cmp(&b.name))
    });
    let busy_text = busy.iter().map(|worker| room(worker)).collect::<Vec<_>>();
    let Some(((chosen, _), others)) = fits.split_first() else {
        let mut parts = busy_text
            .iter()
            .map(|text| format!("{text}, not enough for this job"))
            .collect::<Vec<_>>();
        parts.extend(unable);
        return Choice::Wait(format!("waiting for a Worker: {}", parts.join("; ")));
    };
    let mut why = format!("chosen by the Master: {}", room(chosen));
    let also = others
        .iter()
        .map(|(worker, _)| worker.name.as_str())
        .collect::<Vec<_>>();
    if !also.is_empty() {
        why.push_str(&format!("; also possible: {}", also.join(", ")));
    }
    let not = busy_text
        .into_iter()
        .map(|text| format!("{text}, not enough"))
        .chain(unable)
        .collect::<Vec<_>>();
    if !not.is_empty() {
        why.push_str(&format!("; not chosen: {}", not.join("; ")));
    }
    Choice::Chosen(chosen.node_id.clone(), why)
}

/// `Err`: it can never take the job as things are. `Ok(None)`: not now,
/// its budget is taken. `Ok(Some(free))`: its free share of CPU.
fn check(job: &Wanted, worker: &Candidate) -> Result<Option<f64>, String> {
    if let Some(why) = &worker.held {
        return Err(why.clone());
    }
    let support = worker
        .jobs
        .as_ref()
        .ok_or("an older Fusion that does not list its job types (use --node)")?;
    let kind = support
        .types
        .iter()
        .find(|kind| kind.name == job.job_type)
        .ok_or_else(|| format!("does not run {:?}", job.job_type))?;
    if let Some(timeout) = job.timeout_secs {
        if kind.max_timeout_secs > 0 && timeout > kind.max_timeout_secs {
            return Err(format!(
                "allows at most {} s for {:?}",
                kind.max_timeout_secs, job.job_type
            ));
        }
    }
    let budget_cpu = u64::from(support.cpu_millicores);
    let budget_memory = support.memory_max_bytes;
    if job
        .cpu_millicores
        .is_some_and(|asked| u64::from(asked) > budget_cpu)
    {
        return Err(format!("its budget is {} CPUs", cores(budget_cpu)));
    }
    if job
        .memory_max_bytes
        .is_some_and(|asked| asked > budget_memory)
    {
        return Err(format!(
            "its budget is {} of memory",
            format_bytes(budget_memory)
        ));
    }
    let wants_hardware =
        job.min_cpus.is_some() || job.min_memory_bytes.is_some() || !job.architectures.is_empty();
    if wants_hardware {
        let hardware = worker
            .hardware
            .as_ref()
            .ok_or("has not reported its hardware yet")?;
        if !job.architectures.is_empty() {
            let arch = fusion_discovery::normalize_architecture(&hardware.cpu.architecture)
                .unwrap_or_else(|_| hardware.cpu.architecture.clone());
            if !job.architectures.contains(&arch) {
                return Err(format!("its architecture is {arch}"));
            }
        }
        if job
            .min_cpus
            .is_some_and(|cpus| cpus > hardware.cpu.logical_threads)
        {
            return Err(format!("has {} logical CPUs", hardware.cpu.logical_threads));
        }
        if job
            .min_memory_bytes
            .is_some_and(|memory| memory > hardware.memory.available_bytes)
        {
            return Err(format!(
                "has {} available memory",
                format_bytes(hardware.memory.available_bytes)
            ));
        }
    }
    let free_cpu = budget_cpu.saturating_sub(worker.used_millicores);
    let free_memory = budget_memory.saturating_sub(worker.used_memory_bytes);
    let need_cpu = taken(job.cpu_millicores.map(u64::from), budget_cpu);
    let need_memory = taken(job.memory_max_bytes, budget_memory);
    if free_cpu < need_cpu || free_memory < need_memory || budget_cpu == 0 {
        return Ok(None);
    }
    Ok(Some(free_cpu as f64 / budget_cpu as f64))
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
    format!(
        "{} with {} of {} CPUs and {} of {} memory free",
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
    use fusion_proto::v1::JobTypeInfo;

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
                        name: (*name).to_owned(),
                        max_timeout_secs: *max,
                        not_idempotent: false,
                    })
                    .collect(),
                cpu_millicores: cpus * 1000,
                memory_max_bytes: gib * GIB,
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
        }
    }

    fn job(kind: &str) -> Wanted {
        Wanted {
            job_type: kind.to_owned(),
            ..Wanted::default()
        }
    }

    fn chosen(choice: &Choice) -> &str {
        match choice {
            Choice::Chosen(node, _) => node,
            Choice::Wait(why) => panic!("expected a Worker, it waits: {why}"),
        }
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
