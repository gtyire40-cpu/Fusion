//! FCM: `--cpus auto` and `--memory auto`. A job without limits holds a
//! whole Worker, however little it uses. With `auto`, the Master looks at
//! what the jobs of its type (or its own batch) really used, and gives the
//! ones still waiting only that, so several run at once. It never costs a
//! job its result: without enough measured jobs, or where the limits do not
//! fit but the whole Worker does, it runs without them, and one that runs
//! out of the memory chosen for it runs again without that limit.

use super::*;

/// What a job left to Fusion, and what happened (the bits of `auto_limits`).
pub(super) const AUTO_MEMORY: i64 = 1;
pub(super) const AUTO_CPU: i64 = 2;
/// The memory chosen for it was too little: it runs again without a limit.
const MEMORY_SHORT: i64 = 4;

/// The measured jobs it takes to choose limits for a type.
pub(super) const ADVISED: i64 = 3;

/// CPUs to ask for, from the most cores used: a single thread with a helper
/// (a pipe) measures 1.01-1.1 and needs one.
pub(super) fn cpus_for(cores: f64) -> f64 {
    (cores - 0.25).ceil().max(1.0)
}

/// Memory to ask for: half more than the most seen, up to the next power of two.
pub(super) fn memory_for(peak: i64) -> u64 {
    (peak.max(1) as u64 / 2 * 3)
        .next_power_of_two()
        .max(64 << 20)
}

pub(super) fn auto_bits(memory: bool, cpu: bool) -> Option<i64> {
    let bits = i64::from(memory) * AUTO_MEMORY + i64::from(cpu) * AUTO_CPU;
    (bits > 0).then_some(bits)
}

/// The limits that fit a type (`None`: none, the whole Worker), and the
/// measured jobs they come from.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Fit {
    pub cpu_millicores: Option<u32>,
    pub memory_bytes: Option<u64>,
    pub measured: i64,
}

/// [`Fit`] from the jobs of the last 30 days; from those of the same batch
/// alone once there are [`ADVISED`]: other batches may do other things. A
/// batch of a type nobody measured starts from its first piece, with twice
/// the room in memory: two more of them alone would take longer than running
/// again the odd one that does not fit.
// shortcut: single jobs share one answer per type, whatever their arguments; group them by argument if a type does very different things.
pub(crate) fn fit(
    connection: &Connection,
    job_type: &str,
    batch_id: Option<&str>,
    now: i64,
) -> Result<Fit> {
    let since = now - 30 * 24 * 3_600_000;
    let measured = format!(
        "job_type = ?1 AND finished_ms > ?2 AND state = 'completed' AND used_cpu_usec > 0
         AND used_memory_peak_bytes > 0 AND finished_ms - started_ms >= 200 AND {RAN}"
    );
    // CPU: only what a job used with the whole Worker tells what it wants;
    // or one held back, with more threads wanting a CPU than it had.
    // Two queries, each with its own index: together they would read the
    // whole history.
    type Cores = (f64, Option<f64>, bool);
    let mut cores: Vec<Cores> = Vec::new();
    for (used, budget, which) in [
        (
            "used_cpu_usec / 1000.0 / (finished_ms - started_ms)",
            "eff_cpu_millicores / 1000.0",
            "cpu_millicores IS NULL",
        ),
        (
            "busy_threads",
            "NULL",
            "busy_threads >= 2 AND busy_threads * 1000 > cpu_millicores",
        ),
    ] {
        let mut rows = connection.prepare_cached(&format!(
            "SELECT {used}, {budget}, batch_id IS NOT NULL AND batch_id IS ?3
             FROM jobs WHERE {measured} AND {which} ORDER BY finished_ms DESC LIMIT 200"
        ))?;
        let rows = rows.query_map(params![job_type, since, batch_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        for row in rows {
            cores.push(row?);
        }
    }
    let memory: Vec<(i64, bool, bool)> = connection
        .prepare_cached(&format!(
            "SELECT used_memory_peak_bytes, batch_id IS NOT NULL AND batch_id IS ?3,
                    COALESCE(not_idempotent, 0)
             FROM jobs WHERE {measured} ORDER BY finished_ms DESC LIMIT 200"
        ))?
        .query_map(params![job_type, since, batch_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    // One of them ran out of it and has not finished again yet: how much it
    // takes is not known.
    let short: bool = connection
        .prepare_cached(&format!(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE job_type = ?1 AND auto_limits >= {MEMORY_SHORT}
                            AND state IN ('queued', 'dispatched', 'running'))"
        ))?
        .query_row([job_type], |row| row.get(0))?;

    // CPUs are known only of jobs that had the whole Worker.
    let whole = |rows: &[Cores]| rows.iter().filter(|row| row.1.is_some()).count() as i64;
    let own: Vec<Cores> = cores.iter().filter(|row| row.2).copied().collect();
    let (cores, known) = if whole(&own) >= ADVISED || whole(&cores) < ADVISED {
        let known = whole(&own) > 0;
        (own, known)
    } else {
        (cores, true)
    };
    let budget = cores.iter().filter_map(|row| row.1).fold(0.0, f64::max);
    let need = cpus_for(cores.iter().map(|row| row.0).fold(0.0, f64::max));
    // More than half of the biggest Worker seen: two would not fit anyway.
    let cpu_millicores = (known && need * 2.0 <= budget).then_some(need as u32 * 1000);

    let own: Vec<_> = memory.iter().filter(|row| row.1).copied().collect();
    let few = |rows: &[_]| (rows.len() as i64) < ADVISED;
    let seen = memory.len() as i64;
    let (memory, room) = match (few(&own), few(&memory)) {
        (false, _) => (own, 1),
        (true, false) => (memory, 1),
        (true, true) => (own, 2),
    };
    let measured = seen.min(ADVISED).max(memory.len() as i64);
    // A job that is not safe to run twice never gets a limit that may stop it.
    let safe = !short && !memory.iter().any(|row| row.2);
    let memory_bytes = memory
        .iter()
        .map(|row| row.0)
        .max()
        .filter(|_| safe)
        .map(|peak| memory_for(peak) * room);
    Ok(Fit {
        cpu_millicores,
        memory_bytes,
        measured,
    })
}

/// Puts in `wanted` the limits it left to Fusion. Asked again each time it
/// waits for a Worker: the first pieces of a batch measure it for the rest.
pub(super) fn put_fit(wanted: &mut crate::assign::Wanted, auto: i64, fit: Fit) {
    if auto & AUTO_MEMORY != 0 {
        wanted.memory_max_bytes = fit.memory_bytes;
    }
    if auto & AUTO_CPU != 0 {
        wanted.cpu_millicores = fit.cpu_millicores;
    }
}

/// The same job without the limits Fusion chose, if it chose any: where they
/// do not fit (a small Worker, one that cannot limit, little memory free
/// now) it may still run as it would have without `auto`.
pub(super) fn without_chosen(
    wanted: &crate::assign::Wanted,
    auto: i64,
) -> Option<crate::assign::Wanted> {
    let mut whole = wanted.clone();
    put_fit(&mut whole, auto, Fit::default());
    ((whole.memory_max_bytes, whole.cpu_millicores)
        != (wanted.memory_max_bytes, wanted.cpu_millicores))
        .then_some(whole)
}

/// A job ran out of the memory Fusion chose for it: not its fault, so it is
/// queued again without that limit and without using an attempt. `false`:
/// the limit was not Fusion's, or it may not run twice. One sent to a
/// machine of its own (`placement IS NULL`) goes back to that machine:
/// nobody asked the Master to choose for it.
pub(super) fn memory_was_short(connection: &Connection, job_id: &str) -> Result<bool> {
    let changed = connection.execute(
        &format!(
            "UPDATE jobs SET state = 'queued', dispatch_session = NULL, cancel_sent = 0,
                    max_attempts = max_attempts + 1,
                    node_id = iif(placement IS NULL, node_id, ''),
                    placement = iif(placement IS NULL, NULL, '{CHOOSING}'),
                    memory_max_bytes = NULL,
                    auto_limits = (auto_limits & ~{AUTO_MEMORY}) | {MEMORY_SHORT}
             WHERE job_id = ?1 AND state IN {ACTIVE_STATES} AND auto_limits & {AUTO_MEMORY}
               AND memory_max_bytes IS NOT NULL AND cancel_requested = 0
               AND COALESCE(not_idempotent, 0) = 0 AND COALESCE(preempted, 0) = 0"
        ),
        [job_id],
    )?;
    if changed == 1 {
        append_system_log(
            connection,
            job_id,
            &t!(
                "it needed more memory than the limit Fusion chose for it (--memory auto); queued again without that limit (this does not use one of its attempts)",
                "necesitaba más memoria que el límite que le puso Fusion (--memory auto); otra vez en cola sin ese límite (esto no gasta ninguno de sus intentos)"
            ),
        )?;
    }
    Ok(changed == 1)
}

/// What `auto` means right now, said when the job or batch is queued.
pub(crate) fn say_fit(data_dir: &Path, options: &SubmitOptions) -> Result<()> {
    if !options.auto_memory && !options.auto_cpu {
        return Ok(());
    }
    let connection = open_database(data_dir)?;
    if !super::choices::on(&connection, super::choices::LIMITS)? {
        return Ok(());
    }
    let fit = fit(&connection, &options.job_type, None, now_unix_ms()?)?;
    let measured = fit.measured;
    let line = if measured < ADVISED {
        t!(
            "auto limits: {measured} measured job(s) of this type so far; the first ones run with a whole Worker each, and the rest get only what those use (in a batch, from its first piece on; else from {ADVISED} jobs on)",
            "límites auto: {measured} trabajo(s) medidos de este tipo por ahora; los primeros corren con un Worker entero cada uno y el resto recibe solo lo que usan esos (en un lote, desde su primer trozo; si no, desde {ADVISED} trabajos)"
        )
    } else {
        let whole = t!("no limit", "sin límite");
        let mut parts = Vec::new();
        if options.auto_cpu {
            let cpus = fit
                .cpu_millicores
                .map_or_else(|| whole.clone(), format_cpus);
            parts.push(format!("CPU {cpus}"));
        }
        if options.auto_memory {
            let memory = fit.memory_bytes.map_or_else(|| whole.clone(), format_bytes);
            parts.push(t!("memory {memory}", "memoria {memory}"));
        }
        t!(
            "auto limits: {} (from the last {measured} jobs of this type; they follow what new ones use)",
            "límites auto: {} (según los últimos {measured} trabajos de este tipo; siguen lo que usen los nuevos)",
            parts.join(", ")
        )
    };
    // stderr: scripts read the job ID from the first line of stdout.
    eprintln!("{line}");
    Ok(())
}
