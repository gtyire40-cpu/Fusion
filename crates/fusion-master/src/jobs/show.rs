//! What the CLI tells of the jobs.

use super::*;

const TERMINAL_STATES: [&str; 7] = [
    "completed",
    "oom_killed",
    "failed",
    "cancelled",
    "timed_out",
    "rejected",
    "interrupted",
];

pub fn list_jobs(data_dir: &Path, limit: u32) -> Result<()> {
    let connection = open_database(data_dir)?;
    let mut statement = connection.prepare(
        "SELECT jobs.job_id,
                CASE WHEN jobs.node_id = '' THEN '(choosing)'
                     ELSE COALESCE(nodes.node_name, jobs.node_id) END,
                jobs.job_type, jobs.state,
                jobs.exit_code, jobs.attempts, jobs.created_ms
         FROM jobs LEFT JOIN nodes ON nodes.node_id = jobs.node_id
         ORDER BY jobs.created_ms DESC LIMIT ?1",
    )?;
    let rows = statement.query_map([limit], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<i32>>(4)?,
            row.get::<_, i64>(5)?,
        ))
    })?;
    println!(
        "{:<36}  {:<16}  {:<12}  {:<11}  {:>4}  {}",
        t!("JOB ID", "TRABAJO"),
        t!("NODE", "NODO"),
        t!("TYPE", "TIPO"),
        t!("STATE", "ESTADO"),
        t!("EXIT", "SAL."),
        t!("ATTEMPTS", "INTENTOS")
    );
    for row in rows {
        let (job_id, node, job_type, state, exit_code, attempts) = row?;
        let state = state_name(&state);
        let node = if node == "(choosing)" {
            t!("(choosing)", "(eligiendo)")
        } else {
            node
        };
        println!(
            "{job_id:<36}  {:<16}  {:<12}  {state:<11}  {:>4}  {attempts}",
            truncate(&node, 16),
            truncate(&job_type, 12),
            exit_code.map_or_else(|| "-".to_owned(), |code| code.to_string()),
        );
    }
    Ok(())
}

/// E2: how jobs did in the last `minutes`: how many ended and how, jobs
/// per minute, time in the queue, and per Worker what they really used
/// against what was reserved for them.
pub fn job_stats(data_dir: &Path, minutes: u32) -> Result<()> {
    let connection = open_database(data_dir)?;
    let since = now_unix_ms()? - i64::from(minutes) * 60_000;
    println!(
        "{}",
        t!(
            "Jobs in the last {minutes} min:",
            "Trabajos de los últimos {minutes} min:"
        )
    );
    let ended = connection
        .prepare(
            "SELECT state, COUNT(*) FROM jobs WHERE finished_ms >= ?1
             GROUP BY state ORDER BY COUNT(*) DESC, state",
        )?
        .query_map([since], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let total: i64 = ended.iter().map(|(_, count)| count).sum();
    let how = ended
        .iter()
        .map(|(state, count)| state_count(state, *count))
        .collect::<Vec<_>>()
        .join(", ");
    let how = if how.is_empty() {
        String::new()
    } else {
        format!(" ({how})")
    };
    let per_minute = total as f64 / f64::from(minutes.max(1));
    println!(
        "{}",
        t!(
            "  Ended: {total}{how}; {per_minute:.2} per minute",
            "  Terminados: {total}{how}; {per_minute:.2} por minuto"
        )
    );
    let (queued, active): (i64, i64) = connection.query_row(
        &format!(
            "SELECT COUNT(*) FILTER (WHERE state = 'queued'),
                    COUNT(*) FILTER (WHERE state IN {ACTIVE_STATES}) FROM jobs"
        ),
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    println!(
        "{}",
        t!(
            "  Now: {active} running, {queued} queued",
            "  Ahora: {active} en marcha, {queued} en cola"
        )
    );
    let mut waits = connection
        .prepare(WAITS)?
        .query_map([since], |row| row.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if waits.is_empty() {
        println!(
            "{}",
            t!(
                "  Time in the queue: no job started",
                "  Tiempo en cola: no empezó ningún trabajo"
            )
        );
    } else {
        waits.sort_unstable();
        let seconds = |ms: i64| format!("{:.1} s", ms.max(0) as f64 / 1000.0);
        let (median, p95, longest, started) = (
            seconds(percentile(&waits, 50)),
            seconds(percentile(&waits, 95)),
            seconds(*waits.last().unwrap_or(&0)),
            waits.len(),
        );
        println!(
            "{}",
            t!(
                "  Time in the queue: median {median}, 95th percentile {p95}, longest {longest} ({started} started)",
                "  Tiempo en cola: mediana {median}, percentil 95 {p95}, máximo {longest} ({started} empezados)"
            )
        );
    }
    let workers = connection
        .prepare(
            "SELECT COALESCE(nodes.node_name, jobs.node_id), COUNT(*),
                    SUM(finished_ms - started_ms),
                    SUM(CASE WHEN used_cpu_usec IS NOT NULL THEN finished_ms - started_ms END),
                    SUM(used_cpu_usec),
                    SUM(CASE WHEN used_cpu_usec IS NOT NULL
                             THEN eff_cpu_millicores * (finished_ms - started_ms) END),
                    MAX(used_memory_peak_bytes)
             FROM jobs LEFT JOIN nodes ON nodes.node_id = jobs.node_id
             WHERE finished_ms >= ?1 AND started_ms IS NOT NULL AND finished_ms > started_ms
             GROUP BY jobs.node_id ORDER BY 1",
        )?
        .query_map([since], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Option<i64>>(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !workers.is_empty() {
        println!(
            "{}",
            t!(
                "By Worker (jobs that ran and ended):",
                "Por Worker (trabajos que corrieron y terminaron):"
            )
        );
    }
    for (name, jobs, run_ms, measured_ms, cpu_usec, reserved, peak) in workers {
        let seconds = run_ms as f64 / 1000.0;
        let mut line = t!(
            "  {name}: {jobs} job(s), {seconds:.1} s running",
            "  {name}: {jobs} trabajo(s), {seconds:.1} s en marcha"
        );
        match (measured_ms, cpu_usec, reserved) {
            (Some(ms), Some(usec), Some(reserved)) if ms > 0 && reserved > 0 => {
                let used = usec as f64 / 1000.0 / ms as f64;
                let reserved = reserved as f64 / 1000.0 / ms as f64;
                let percent = 100.0 * used / reserved;
                line.push_str(&t!(
                    "; used {used:.2} of the {reserved:.2} CPUs reserved ({percent:.0} %)",
                    "; usó {used:.2} de las {reserved:.2} CPUs reservadas ({percent:.0} %)"
                ));
            }
            _ => line.push_str(&t!(
                "; real use unknown (no cgroups, or an older Worker)",
                "; uso real desconocido (sin cgroups, o un Worker anterior)"
            )),
        }
        if let Some(peak) = peak {
            let peak = format_bytes(peak.max(0) as u64);
            line.push_str(&t!(
                "; largest memory peak {peak}",
                "; mayor pico de memoria {peak}"
            ));
        }
        println!("{line}");
    }
    Ok(())
}

/// How long each job started since `?1` waited: from its submission, or
/// from the time it was not to start before (`--at`, or a retry's wait).
pub(crate) const WAITS: &str = "SELECT started_ms - MAX(created_ms, COALESCE(not_before_ms, 0))
     FROM jobs WHERE started_ms >= ?1";

/// The `p`-th percentile of sorted `values` (nearest rank).
pub(super) fn percentile(values: &[i64], p: usize) -> i64 {
    let rank = (values.len() * p).div_ceil(100).max(1);
    values[rank.min(values.len()) - 1]
}

pub fn show_job(data_dir: &Path, job: &str) -> Result<()> {
    let connection = open_database(data_dir)?;
    let job_id = resolve_job_id(&connection, job)?;
    let row = connection.query_row(
        "SELECT jobs.node_id, COALESCE(nodes.node_name, ''), job_type, args_json, timeout_secs,
                state, attempts, max_attempts, cancel_requested, exit_code, message,
                created_ms, started_ms, finished_ms, log_bytes, COALESCE(timeout_default, 0),
                placement, COALESCE(priority, 0), COALESCE(retry_on, 'disconnect'),
                not_before_ms, COALESCE(not_idempotent, 0)
         FROM jobs LEFT JOIN nodes ON nodes.node_id = jobs.node_id WHERE job_id = ?1",
        [&job_id],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, bool>(8)?,
                row.get::<_, Option<i32>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, i64>(11)?,
                row.get::<_, Option<i64>>(12)?,
                row.get::<_, Option<i64>>(13)?,
                row.get::<_, i64>(14)?,
                row.get::<_, bool>(15)?,
                row.get::<_, Option<String>>(16)?,
                row.get::<_, i64>(17)?,
                row.get::<_, String>(18)?,
                row.get::<_, Option<i64>>(19)?,
                row.get::<_, bool>(20)?,
            ))
        },
    )?;
    let args: Vec<String> = serde_json::from_str(&row.3).unwrap_or_default();
    println!("{}", t!("Job: {job_id}", "Trabajo: {job_id}"));
    if row.0 == UNCHOSEN {
        println!("{}", t!("Node: not chosen yet", "Nodo: aún sin elegir"));
    } else {
        let (name, id) = (&row.1, &row.0);
        println!("{}", t!("Node: {name} ({id})", "Nodo: {name} ({id})"));
    }
    if let Some(placement) = &row.16 {
        let placement = if placement == CHOOSING {
            t!(
                "waiting for the Master to choose a Worker",
                "esperando a que el Master elija un Worker"
            )
        } else {
            placement.clone()
        };
        println!("{}", t!("Placement: {placement}", "Elección: {placement}"));
    }
    let batch: Option<(String, i64, i64)> = connection.query_row(
        "SELECT batch_id, batch_first, batch_last FROM jobs WHERE job_id = ?1",
        [&job_id],
        |row| {
            Ok(row
                .get::<_, Option<String>>(0)?
                .zip(row.get::<_, Option<i64>>(1)?)
                .zip(row.get::<_, Option<i64>>(2)?)
                .map(|((id, first), last)| (id, first, last)))
        },
    )?;
    if let Some((batch_id, first, last)) = batch {
        println!(
            "{}",
            t!(
                "Batch: {batch_id} (piece {first}-{last})",
                "Lote: {batch_id} (trozo {first}-{last})"
            )
        );
    }
    for (column, english, spanish) in [
        ("inputs_json", "Input files", "Archivos de entrada"),
        ("outputs_json", "Result files", "Archivos de resultado"),
    ] {
        let files = manifest(&connection, &job_id, column)?;
        if !files.is_empty() {
            let size = format_bytes(files.iter().map(|entry| entry.size).sum());
            let names: Vec<&str> = files
                .iter()
                .take(5)
                .map(|entry| entry.path.as_str())
                .collect();
            let more = if files.len() > 5 { ", …" } else { "" };
            let label = if fusion_i18n::is_es() {
                spanish
            } else {
                english
            };
            println!(
                "{label}: {} ({size}): {}{more}",
                files.len(),
                names.join(", ")
            );
        }
    }
    if row.5 == "queued" && row.0 != UNCHOSEN {
        let held = connection
            .query_row(
                "SELECT drained, paused, busy FROM nodes WHERE node_id = ?1",
                [&row.0],
                |held| Ok(crate::hold_reason(held.get(0)?, held.get(1)?, held.get(2)?)),
            )
            .optional()?
            .flatten();
        if let Some(why) = held {
            let name = &row.1;
            println!(
                "{}",
                t!("Waiting: {name} is {why}", "Esperando: {name} está {why}")
            );
        }
    }
    let job_type = &row.2;
    println!(
        "{}",
        t!(
            "Type: {job_type}  Args: {args:?}",
            "Tipo: {job_type}  Argumentos: {args:?}"
        )
    );
    let frozen: bool = connection.query_row(
        "SELECT COALESCE(freeze_wanted, 0) FROM jobs WHERE job_id = ?1",
        [&job_id],
        |frozen| frozen.get(0),
    )?;
    let name = state_name(&row.5);
    let state = &row.5;
    let frozen = if frozen && row.5 == "running" {
        t!(
            " (frozen for a higher-priority job)",
            " (congelado por un trabajo de más prioridad)"
        )
    } else {
        String::new()
    };
    let cancel = if row.8 {
        t!(" (cancel requested)", " (cancelación pedida)")
    } else {
        String::new()
    };
    println!(
        "{}",
        t!(
            "State: {state}{frozen}{cancel}",
            "Estado: {name} ({state}){frozen}{cancel}"
        )
    );
    let priority = match row.17 {
        SPECULATIVE => t!("speculative", "especulativa"),
        ..0 => t!("low", "baja"),
        0 => t!("normal", "normal"),
        _ => t!("high", "alta"),
    };
    if let Some(origin) = result_origin(&connection, &job_id)? {
        println!("{}", t!("Result: {origin}", "Resultado: {origin}"));
    }
    println!("{}", t!("Priority: {priority}", "Prioridad: {priority}"));
    let (attempts, max_attempts, retry_on) = (row.6, row.7, &row.18);
    println!(
        "{}",
        t!(
            "Attempts: {attempts}/{max_attempts}  Retry on: {retry_on}",
            "Intentos: {attempts}/{max_attempts}  Reintentar si: {retry_on}"
        )
    );
    if row.20 {
        println!(
            "{}",
            t!(
                "Not idempotent: never retried by itself (fusion job retry)",
                "No idempotente: nunca se reintenta solo (fusion job retry)"
            )
        );
    }
    if let Some(wait) = row.19.map(|at| at - now_unix_ms().unwrap_or(at)) {
        if row.5 == "queued" && wait > 60_000 {
            let time = local_time(row.19.unwrap_or_default())?;
            println!("{}", t!("Not before: {time}", "No antes de: {time}"));
        } else if row.5 == "queued" && wait > 0 {
            let wait = wait as f64 / 1000.0;
            println!(
                "{}",
                t!(
                    "Next attempt: in {wait:.1} s",
                    "Siguiente intento: en {wait:.1} s"
                )
            );
        }
    }
    let timeout = row.4;
    if row.15 {
        println!(
            "{}",
            t!(
                "Timeout: {timeout} s (default: less if the job type allows less)",
                "Tiempo máximo: {timeout} s (por defecto: menos si el tipo de trabajo permite menos)"
            )
        );
    } else {
        println!(
            "{}",
            t!("Timeout: {timeout} s", "Tiempo máximo: {timeout} s")
        );
    }
    if let Some(code) = row.9 {
        println!("{}", t!("Exit code: {code}", "Código de salida: {code}"));
    }
    if let Some(message) = row.10.filter(|message| !message.is_empty()) {
        println!("{}", t!("Message: {message}", "Mensaje: {message}"));
    }
    let created = row.11;
    println!(
        "{}",
        t!(
            "Created: {created} ms (Unix)",
            "Creado: {created} ms (Unix)"
        )
    );
    if let Some(started) = row.12 {
        println!(
            "{}",
            t!(
                "Started: {started} ms (Unix)",
                "Empezó: {started} ms (Unix)"
            )
        );
    }
    if let (Some(started), Some(finished)) = (row.12, row.13) {
        let seconds = (finished - started) as f64 / 1000.0;
        println!(
            "{}",
            t!("Duration: {seconds:.2} s", "Duración: {seconds:.2} s")
        );
    }
    let (cpu_usec, peak): (Option<i64>, Option<i64>) = connection.query_row(
        "SELECT used_cpu_usec, used_memory_peak_bytes FROM jobs WHERE job_id = ?1",
        [&job_id],
        |used| Ok((used.get(0)?, used.get(1)?)),
    )?;
    if cpu_usec.is_some() || peak.is_some() {
        let cpu = cpu_usec.map_or_else(
            || t!("CPU unknown", "CPU desconocida"),
            |usec| match (row.12, row.13) {
                (Some(started), Some(finished)) if finished > started => {
                    let seconds = usec as f64 / 1e6;
                    let average = usec as f64 / 1000.0 / (finished - started) as f64;
                    t!(
                        "CPU {seconds:.3} s ({average:.2} CPUs on average)",
                        "CPU {seconds:.3} s ({average:.2} CPUs de media)"
                    )
                }
                _ => format!("CPU {:.3} s", usec as f64 / 1e6),
            },
        );
        let memory = peak.map_or_else(
            || t!("memory peak unknown", "pico de memoria desconocido"),
            |peak| {
                let peak = format_bytes(peak.max(0) as u64);
                t!("memory peak {peak}", "pico de memoria {peak}")
            },
        );
        println!("{}", t!("Used: {cpu}, {memory}", "Usado: {cpu}, {memory}"));
    }
    let stored = row.14;
    println!(
        "{}",
        t!(
            "Output stored: {stored} bytes",
            "Salida guardada: {stored} bytes"
        )
    );
    print_job_requirements(&connection, &job_id)?;
    print_job_limits(&connection, &job_id)?;
    print_job_versions(&connection, &job_id)?;
    Ok(())
}

fn print_job_requirements(connection: &Connection, job_id: &str) -> Result<()> {
    type Row = (
        Option<u32>,
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let (cpus, memory, architectures, version, sheet): Row = connection.query_row(
        "SELECT req_min_cpus, req_min_memory_bytes, req_architectures, req_type_version, req_sheet
             FROM jobs WHERE job_id = ?1",
        [job_id],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        },
    )?;
    let mut parts = Vec::new();
    if let Some(version) = version {
        parts.push(t!("type version {version}", "versión del tipo {version}"));
    }
    if let Some(sheet) = sheet.filter(|sheet| !sheet.is_empty()) {
        let sheet = crate::assign::sheet_name(&sheet);
        parts.push(t!("sheet {sheet}", "ficha {sheet}"));
    }
    if let Some(cpus) = cpus {
        parts.push(t!(
            "at least {cpus} logical CPUs",
            "al menos {cpus} CPUs lógicas"
        ));
    }
    if let Some(memory) = memory.and_then(|value| u64::try_from(value).ok()) {
        let memory = format_bytes(memory);
        parts.push(t!(
            "at least {memory} available memory",
            "al menos {memory} de memoria disponible"
        ));
    }
    if let Some(architectures) = architectures.filter(|value| !value.is_empty()) {
        let architectures = architectures.replace(',', &t!(" or ", " o "));
        parts.push(t!(
            "architecture {architectures}",
            "arquitectura {architectures}"
        ));
    }
    if parts.is_empty() {
        println!("{}", t!("Requirements: none", "Requisitos: ninguno"));
    } else {
        let parts = parts.join(", ");
        println!("{}", t!("Requirements: {parts}", "Requisitos: {parts}"));
    }
    Ok(())
}

fn print_job_limits(connection: &Connection, job_id: &str) -> Result<()> {
    type LimitRow = (
        Option<i64>,
        Option<u32>,
        Option<i64>,
        Option<i64>,
        Option<u32>,
        Option<i64>,
        Option<bool>,
        bool,
    );
    let (memory, cpu, pids, eff_memory, eff_cpu, eff_pids, enforced, auto): LimitRow = connection
        .query_row(
        "SELECT memory_max_bytes, cpu_millicores, pids_max, eff_memory_max_bytes, eff_cpu_millicores,
                eff_pids_max, limits_enforced, auto_limits IS NOT NULL
         FROM jobs WHERE job_id = ?1",
        [job_id],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        },
    )?;
    let bytes = |value: Option<i64>, none: &str| {
        value
            .and_then(|value| u64::try_from(value).ok())
            .map_or_else(|| none.to_owned(), format_bytes)
    };
    let cpus = |value: Option<u32>, none: &str| value.map_or_else(|| none.to_owned(), format_cpus);
    let pids_text = |value: Option<i64>, none: &str| {
        value.map_or_else(|| none.to_owned(), |pids| pids.to_string())
    };
    let default = t!("Worker default", "por defecto del Worker");
    let (m, c, p) = (
        bytes(memory, &default),
        cpus(cpu, &default),
        pids_text(pids, &default),
    );
    println!(
        "{}",
        t!(
            "Requested limits: memory {m}, CPU {c}, processes {p}",
            "Límites pedidos: memoria {m}, CPU {c}, procesos {p}"
        )
    );
    if auto {
        println!(
            "{}",
            t!(
                "  (auto: chosen by Fusion from what jobs like this one used)",
                "  (auto: los elige Fusion según lo que usaron trabajos como este)"
            )
        );
    }
    let unlimited = t!("not limited", "sin límite");
    let (m, c, p) = (
        bytes(eff_memory, &unlimited),
        cpus(eff_cpu, &unlimited),
        pids_text(eff_pids, &unlimited),
    );
    let applied = match enforced {
        None => t!(
            "Applied limits: (job has not started)",
            "Límites aplicados: (el trabajo no ha empezado)"
        ),
        Some(false) => t!(
            "Applied limits: NONE (Worker runs without cgroups v2)",
            "Límites aplicados: NINGUNO (el Worker funciona sin cgroups v2)"
        ),
        Some(true) => t!(
            "Applied limits: memory {m}, CPU {c}, processes {p}",
            "Límites aplicados: memoria {m}, CPU {c}, procesos {p}"
        ),
    };
    println!("{applied}");
    Ok(())
}

/// What processed the job (D2), once it started.
fn print_job_versions(connection: &Connection, job_id: &str) -> Result<()> {
    let (started, worker, job_type, program): (
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = connection.query_row(
        "SELECT started_ms, worker_version, job_type_version, program_sha256
         FROM jobs WHERE job_id = ?1",
        [job_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    if started.is_none() {
        return Ok(());
    }
    let unknown = || {
        t!(
            "unknown (Worker from before Fusion recorded it)",
            "desconocido (Worker de antes de que Fusion lo guardara)"
        )
    };
    let worker = worker.unwrap_or_else(unknown);
    println!(
        "{}",
        t!(
            "Processed by: Fusion {worker}",
            "Procesado por: Fusion {worker}"
        )
    );
    let job_type = job_type.unwrap_or_else(|| {
        t!(
            "not declared in the Worker's job-types.json",
            "no declarada en el job-types.json del Worker"
        )
    });
    println!(
        "{}",
        t!(
            "Job type version: {job_type}",
            "Versión del tipo de trabajo: {job_type}"
        )
    );
    let program = program.unwrap_or_else(unknown);
    println!(
        "{}",
        t!(
            "Program SHA-256: {program}",
            "SHA-256 del programa: {program}"
        )
    );
    Ok(())
}

/// Prints a job's output: of its last attempt only, unless `all_attempts`
/// (an attempt that was cut left part of its output). Lines of Fusion
/// itself (`[fusion] …`) are all printed.
pub async fn job_logs(data_dir: &Path, job: &str, follow: bool, all_attempts: bool) -> Result<()> {
    let connection = open_database(data_dir)?;
    let job_id = resolve_job_id(&connection, job)?;
    let mut last_seq = 0_i64;
    let earlier: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM job_logs WHERE job_id = ?1 AND stream != 'system'
             AND attempt < (SELECT attempts FROM jobs WHERE job_id = ?1))",
        [&job_id],
        |row| row.get(0),
    )?;
    if earlier && !all_attempts {
        eprintln!(
            "{}",
            t!(
                "[fusion] output of earlier attempts not shown (--all-attempts shows it)",
                "[fusion] no se muestra la salida de intentos anteriores (--all-attempts la muestra)"
            )
        );
    }
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    loop {
        // Read the state first: logs written before a terminal state are then
        // guaranteed to be printed by the read below.
        let (state, message): (String, Option<String>) = connection.query_row(
            "SELECT state, message FROM jobs WHERE job_id = ?1",
            [&job_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        {
            let mut statement = connection.prepare_cached(
                "SELECT seq, stream, data FROM job_logs WHERE job_id = ?1 AND seq > ?2
                   AND (?3 OR stream = 'system' OR attempt IS NULL
                        OR attempt >= (SELECT attempts FROM jobs WHERE job_id = ?1))
                 ORDER BY seq",
            )?;
            let mut rows = statement.query(params![job_id, last_seq, all_attempts])?;
            while let Some(row) = rows.next()? {
                last_seq = row.get(0)?;
                let stream: String = row.get(1)?;
                let data: Vec<u8> = row.get(2)?;
                match stream.as_str() {
                    "stdout" => stdout.lock().write_all(&data)?,
                    "stderr" => stderr.lock().write_all(&data)?,
                    _ => {
                        let mut err = stderr.lock();
                        err.write_all(b"[fusion] ")?;
                        err.write_all(&data)?;
                        err.write_all(b"\n")?;
                    }
                }
            }
            stdout.lock().flush()?;
        }
        let terminal = TERMINAL_STATES.contains(&state.as_str());
        if !follow || terminal {
            if follow || terminal {
                let message = message
                    .filter(|message| !message.is_empty())
                    .map(|message| format!(": {message}"))
                    .unwrap_or_default();
                let state = state_name(&state);
                eprintln!(
                    "{}",
                    t!(
                        "[fusion] job {state}{message}",
                        "[fusion] trabajo {state}{message}"
                    )
                );
            }
            return Ok(());
        }
        tokio::select! {
            () = tokio::time::sleep(DISPATCH_INTERVAL) => {}
            result = tokio::signal::ctrl_c() => {
                result?;
                return Ok(());
            }
        }
    }
}
