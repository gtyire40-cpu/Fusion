//! Results that are not computed twice (Predictive Compute) and what is known of them.

use super::*;

const HINT_WINDOW: i64 = 40;

/// ...once at least this many are scored.
const HINT_SCORED_MIN: i64 = 20;
/// The same for hints the Master makes by itself (see jobs/foresee.rs).
const FORESEEN_SCORED_MIN: i64 = 5;

/// R2: remembers which jobs just sent run a type that their Worker says is
/// not idempotent, so a failure never sends them again by itself.
/// Predictive Compute 1b: a Worker that could run the waiting `job_id`
/// and already has its confirmed result, or is computing it: the job goes
/// there, to be served or to wait for that run (rule 2: only a Worker with
/// the same environment, that meets its requirements).
pub(super) fn result_holder(
    connection: &Connection,
    job_id: &str,
    wanted: &crate::assign::Wanted,
    candidates: &[crate::assign::Candidate],
) -> Result<Option<(String, String)>> {
    let able: Vec<_> = candidates
        .iter()
        .filter_map(|candidate| {
            let info = candidate
                .jobs
                .as_ref()?
                .types
                .iter()
                .find(|info| info.name == wanted.job_type && reusable(info))?;
            // Held (paused) is checked below: its stored results are
            // still served (requeue_if_paused).
            let free = crate::assign::Candidate {
                held: None,
                ..candidate.clone()
            };
            crate::assign::check(wanted, &free)
                .is_ok()
                .then_some((candidate, info))
        })
        .collect();
    if able.is_empty() || wanted.network {
        return Ok(None);
    }
    let (args, inputs): (String, Option<String>) = connection.query_row(
        "SELECT args_json, inputs_json FROM jobs WHERE job_id = ?1",
        [job_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let args: Vec<String> = serde_json::from_str(&args).with_context(|| {
        fusion_i18n::t!("stored job arguments", "argumentos guardados del trabajo")
    })?;
    let inputs: Vec<ArtifactEntry> = match inputs {
        Some(json) => serde_json::from_str::<Vec<artifact::Entry>>(&json)
            .with_context(|| fusion_i18n::t!("stored job files", "archivos guardados del trabajo"))?
            .into_iter()
            .map(to_proto)
            .collect(),
        None => Vec::new(),
    };
    for (candidate, info) in able {
        let key = result_key(
            &wanted.job_type,
            &args,
            &inputs,
            wanted.cpu_millicores,
            info,
        );
        // A held node only for a result it can be served now: confirmed,
        // of a qualified type that is not in quarantine (as use_results).
        let found: bool = connection.query_row(
            &format!(
                "SELECT CASE WHEN ?2 THEN
                     EXISTS (SELECT 1 FROM results WHERE key = ?1 AND state = 'confirmed')
                     AND NOT EXISTS (SELECT 1 FROM results WHERE job_type = ?3
                                     AND type_version = ?4 AND state = 'disputed')
                     AND (SELECT COUNT(*) FROM results WHERE job_type = ?3
                          AND type_version = ?4 AND state = 'confirmed') >= ?5
                 ELSE
                     EXISTS (SELECT 1 FROM results WHERE key = ?1 AND state = 'confirmed')
                     OR EXISTS (SELECT 1 FROM jobs WHERE result_key = ?1 AND cancel_requested = 0
                                AND state IN {ACTIVE_STATES})
                 END"
            ),
            params![
                &key,
                candidate.held.is_some(),
                wanted.job_type,
                info.version,
                QUALIFIED
            ],
            |row| row.get(0),
        )?;
        if found {
            return Ok(Some((candidate.node_id.clone(), candidate.name.clone())));
        }
    }
    Ok(None)
}

/// Predictive Compute 1b: speculative jobs whose `--useful-for` ended,
/// and that no real request took over, are cancelled; and those on a Worker
/// that now runs on battery.
pub(super) fn expire_speculative(connection: &Connection) -> Result<()> {
    let now = now_unix_ms()?;
    connection.execute(
        &format!(
            "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, finished_ms = ?1,
                    message = 'speculative: not needed any more (its --useful-for ended)'
             WHERE priority = {SPECULATIVE} AND useful_until_ms < ?1 AND state = 'queued'"
        ),
        [now],
    )?;
    connection.execute(
        &format!(
            "UPDATE jobs SET cancel_requested = 1, preempted = 0,
                    message = 'speculative: not needed any more (its --useful-for ended)'
             WHERE priority = {SPECULATIVE} AND useful_until_ms < ?1 AND cancel_requested = 0
               AND state IN {ACTIVE_STATES}"
        ),
        [now],
    )?;
    connection.execute(
        &format!(
            "UPDATE jobs SET cancel_requested = 1, preempted = 0,
                    message = 'speculative: its Worker runs on battery now',
                    finished_ms = CASE WHEN state = 'queued' THEN ?1 END,
                    state = CASE WHEN state = 'queued' THEN 'cancelled' ELSE state END
             WHERE priority = {SPECULATIVE} AND cancel_requested = 0 AND node_id != ''
               AND state IN ('queued', 'dispatched', 'running')
               AND node_id IN (SELECT node_id FROM nodes WHERE on_battery = 1)"
        ),
        [now],
    )?;
    Ok(())
}

/// Its results may be reused: cacheable on that Worker, with its
/// environment, and compared in a way this Master knows (a newer Worker
/// may declare a comparator it does not).
pub(super) fn reusable(info: &fusion_proto::v1::JobTypeInfo) -> bool {
    info.cacheable
        && info.environment.len() == 64
        && (info.comparator.is_empty() || crate::png_pixels::known(&info.comparator).is_some())
}

/// Predictive Compute, hint brake: `(hits, scored)` when the type's hints
/// of a rule (`None`: those somebody sent) should not run.
pub(super) fn hint_brake(
    connection: &Connection,
    job_type: &str,
    rule: Option<&str>,
    now: i64,
) -> Result<Option<(i64, i64)>> {
    Ok(Some(hint_score(connection, job_type, rule, now)?).filter(|score| braked(rule, *score)))
}

/// A rule of the Master's own is stopped sooner than what somebody asked for.
pub(super) fn braked(rule: Option<&str>, (hits, scored): (i64, i64)) -> bool {
    let min = if rule.is_some() {
        FORESEEN_SCORED_MIN
    } else {
        HINT_SCORED_MIN
    };
    scored >= min && hits * 100 < scored * HINT_HIT_PERCENT
}

/// `(hits, scored)` of a type's last hints of one rule. A hint is used (a
/// hit) when a request with its recipe (type, arguments, input files, CPU
/// limit unless both left it to Fusion, asked version) came within its
/// --useful-for; later is the cache's luck, not a prediction. Scored: hit,
/// or past its time. Hints the brake stopped are scored too, so it lets go
/// by itself once requests match them again: no CPU spent on probes.
pub(super) fn hint_score(
    connection: &Connection,
    job_type: &str,
    rule: Option<&str>,
    now: i64,
) -> Result<(i64, i64)> {
    Ok(connection.query_row(
        &format!(
            "SELECT COALESCE(SUM(hit), 0), COUNT(*) FROM (
             SELECT hit FROM (
                 SELECT hint.created_ms, hint.hint_until_ms,
                        EXISTS (SELECT 1 FROM jobs AS request
                                WHERE request.job_type = hint.job_type
                                  AND request.created_ms BETWEEN hint.created_ms
                                                             AND hint.hint_until_ms
                                  AND request.hint_until_ms IS NULL
                                  AND request.args_json = hint.args_json
                                  AND request.inputs_json IS hint.inputs_json
                                  AND (request.cpu_millicores IS hint.cpu_millicores
                                       OR request.auto_limits & hint.auto_limits & {AUTO_CPU})
                                  AND request.req_type_version IS hint.req_type_version) AS hit
                 FROM jobs AS hint
                 WHERE hint.job_type = ?1 AND hint.hint_until_ms > 0
                   AND hint.hint_rule IS ?4
                 ORDER BY hint.created_ms DESC LIMIT 200)
             WHERE hit OR hint_until_ms < ?2
             ORDER BY created_ms DESC LIMIT ?3)"
        ),
        params![job_type, now, HINT_WINDOW, rule],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

/// FCM, for the dashboard: what each job type really used in the last 30
/// days, and the limits that would let several run at once. A job sent
/// without `--memory` holds a whole Worker, however little it uses. Only
/// advice, and only from [`ADVISED`] measured jobs on. Only reads.
pub(crate) fn usage_by_type(connection: &Connection, now: i64) -> Result<Vec<serde_json::Value>> {
    let mut statement = connection.prepare(&format!(
        "SELECT job_type, COUNT(*), AVG(ran), MAX(cpu / ran), SUM(cpu) / SUM(ran), MAX(peak),
                SUM(cpu) / SUM(ran * cpus), SUM(unasked)
         FROM (SELECT job_type, 1.0 * finished_ms - started_ms AS ran,
                      used_cpu_usec / 1000.0 AS cpu, used_memory_peak_bytes AS peak,
                      eff_cpu_millicores / 1000.0 AS cpus, memory_max_bytes IS NULL AS unasked
               FROM jobs
               WHERE state = 'completed' AND created_ms > ?1 AND finished_ms - started_ms >= 200
                 AND used_cpu_usec > 0 AND used_memory_peak_bytes > 0
                 AND job_type NOT IN ('benchmark', 'echo', 'sleep') AND {RAN})
         GROUP BY job_type ORDER BY job_type"
    ))?;
    let rows = statement.query_map([now - 30 * 24 * 3_600_000], |row| {
        let (jobs, most): (i64, f64) = (row.get(1)?, row.get(3)?);
        let (peak, unasked): (i64, i64) = (row.get(5)?, row.get(7)?);
        // Unknown without a CPU limit: then it says nothing of the machine.
        let share: Option<f64> = row.get(6)?;
        let whole = share.is_some_and(|share| share > 0.5);
        let advice = (jobs >= ADVISED && unasked > 0 && share.is_some() && !whole).then(
            || serde_json::json!({ "cpus": cpus_for(most), "memory_bytes": memory_for(peak) }),
        );
        Ok(serde_json::json!({
            "type": row.get::<_, String>(0)?, "jobs": jobs, "needed": ADVISED,
            "mean_ms": row.get::<_, f64>(2)?.round(), "cores": row.get::<_, f64>(4)?,
            "peak_bytes": peak, "whole": whole, "unasked": unasked, "advice": advice,
        }))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// For the dashboard: per job type, the results kept of its newest version
/// (FCC; `needed`: how many confirmed ones it takes to reuse any), the jobs that
/// got one without running and the time that saved (the mean of the runs
/// that made it; unknown once those are gone), and its hints. Only reads.
pub(crate) fn reuse_overview(connection: &Connection, now: i64) -> Result<Vec<serde_json::Value>> {
    let mut types: std::collections::BTreeMap<String, serde_json::Value> = Default::default();
    let blank = || {
        serde_json::json!({ "confirmed": 0, "unconfirmed": 0, "disputed": 0,
                            "needed": QUALIFIED, "reused": 0, "saved_ms": 0,
                            "hints": 0, "hits": 0, "braked": false })
    };
    let mut rows = connection.prepare(
        "SELECT job_type, state, COUNT(*) FROM results
             WHERE type_version = (SELECT newest.type_version FROM results AS newest
                 WHERE newest.job_type = results.job_type ORDER BY newest.created_ms DESC LIMIT 1)
             GROUP BY 1, 2",
    )?;
    let mut rows = rows.query([])?;
    while let Some(row) = rows.next()? {
        let state: String = row.get(1)?;
        types.entry(row.get(0)?).or_insert_with(blank)[state] = row.get::<_, i64>(2)?.into();
    }
    let mut rows = connection.prepare(&format!(
        "SELECT job_type, COUNT(*), COALESCE(SUM((
                SELECT AVG(run.finished_ms - run.started_ms) FROM executions
                JOIN jobs AS run ON run.job_id = executions.job_id
                WHERE executions.key = jobs.result_key)), 0.0)
         FROM jobs WHERE result_key IS NOT NULL AND state = 'completed' AND NOT {RAN} GROUP BY 1"
    ))?;
    let mut rows = rows.query([])?;
    while let Some(row) = rows.next()? {
        let entry = types.entry(row.get(0)?).or_insert_with(blank);
        entry["reused"] = row.get::<_, i64>(1)?.into();
        entry["saved_ms"] = (row.get::<_, f64>(2)?.round() as i64).into();
    }
    let hinted = connection
        .prepare("SELECT DISTINCT job_type, hint_rule FROM jobs WHERE hint_until_ms > 0")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (job_type, rule) in hinted {
        let rule = rule.as_deref();
        let (hits, scored) = hint_score(connection, &job_type, rule, now)?;
        let entry = types.entry(job_type).or_insert_with(blank);
        entry["hits"] = (entry["hits"].as_i64().unwrap_or(0) + hits).into();
        entry["hints"] = (entry["hints"].as_i64().unwrap_or(0) + scored).into();
        entry["braked"] = (entry["braked"] == true || braked(rule, (hits, scored))).into();
    }
    Ok(types
        .into_iter()
        .map(|(name, mut entry)| {
            entry["type"] = name.into();
            entry
        })
        .collect())
}

/// Predictive Compute 1a: K = H(R, E) of a job sent to a Worker whose
/// type is cacheable there. R is the request (type, declared version,
/// arguments in order, input manifest by path, CPU limit) and E the
/// Worker's environment for that type. Computed here, never by a client.
pub(super) fn result_key(
    job_type: &str,
    args: &[String],
    inputs: &[ArtifactEntry],
    cpu: Option<u32>,
    info: &fusion_proto::v1::JobTypeInfo,
) -> String {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    let mut field = |name: &str, value: &str| {
        for part in [name, value] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
    };
    // The version also stands for the fixed environment (PATH, LANG).
    field("key", "fusion-result-1");
    field("type", job_type);
    field("type_version", &info.version);
    for argument in args {
        field("arg", argument);
    }
    let mut inputs: Vec<&ArtifactEntry> = inputs.iter().collect();
    inputs.sort_by(|a, b| a.path.cmp(&b.path));
    for input in inputs {
        field("input", &input.path);
        field("input_sha256", &input.sha256);
        field("input_size", &input.size.to_string());
        field("input_executable", if input.executable { "1" } else { "0" });
    }
    field(
        "cpu_millicores",
        &cpu.map(|cpu| cpu.to_string()).unwrap_or_default(),
    );
    field("environment", &info.environment);
    // Only when declared: keys of types without one stay as they were.
    if !info.comparator.is_empty() {
        field("comparator", &info.comparator);
    }
    hex::encode(hash.finalize())
}

/// Predictive Compute 1a: for each job about to go to a Worker whose type
/// is cacheable there, its key. A confirmed result of that key, with its
/// files still stored, completes the job at once and its command is not
/// sent (rule 2: this Worker, connected and chosen for it, has that E).
/// Otherwise the key goes with the job, for [`record_result`]. `true`:
/// some were completed so; more of them may wait for the next round.
pub(super) fn use_results(
    connection: &Connection,
    commands: &mut Vec<MasterJobCommand>,
    types: &[fusion_proto::v1::JobTypeInfo],
) -> Result<bool> {
    // FCC off in «Choose»: every job runs, as if no type kept results.
    if !super::choices::on(connection, super::choices::RESULTS)? {
        return Ok(false);
    }
    let store = connection
        .path()
        .and_then(|path| Path::new(path).parent())
        .map(artifact_store);
    let now = now_unix_ms()?;
    let mut served = Vec::new();
    let mut reused = false;
    for command in commands.iter_mut() {
        let Some(Command::Submit(submit)) = &mut command.command else {
            continue;
        };
        let Some(info) = types
            .iter()
            .find(|info| info.name == submit.job_type && reusable(info))
        else {
            continue;
        };
        if !submit.run_id.is_empty() || submit.compile.is_some() {
            continue;
        }
        // Results of this type and version once disagreed: none is reused
        // or recorded again until a new version (quarantine). Until it has
        // QUALIFIED confirmed results it is still being qualified: results
        // are recorded and confirmed, but not reused yet (1c).
        let (quarantined, confirmed): (bool, i64) = connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM results WHERE job_type = ?1 AND type_version = ?2
                     AND state = 'disputed'),
                    (SELECT COUNT(*) FROM results WHERE job_type = ?1 AND type_version = ?2
                     AND state = 'confirmed')",
            params![submit.job_type, info.version],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if quarantined {
            continue;
        }
        let key = result_key(
            &submit.job_type,
            &submit.args,
            &submit.inputs,
            submit
                .limits
                .as_ref()
                .and_then(|limits| limits.cpu_millicores),
            info,
        );
        // 1b: the same key already runs elsewhere. A real request waits for
        // it (then reuses or confirms its result) and lends it its priority,
        // which takes over a speculative run; a speculative one is dropped.
        let running: Option<String> = connection
            .query_row(
                &format!(
                    "SELECT job_id FROM jobs WHERE result_key = ?1 AND job_id != ?2
                     AND state IN {ACTIVE_STATES} AND cancel_requested = 0 LIMIT 1"
                ),
                params![key, submit.job_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(running) = running {
            let (priority, message): (i64, Option<String>) = connection.query_row(
                "SELECT COALESCE(priority, 0), message FROM jobs WHERE job_id = ?1",
                [&submit.job_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if priority == SPECULATIVE {
                connection.execute(
                    "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, finished_ms = ?2,
                            message = ?3 WHERE job_id = ?1 AND state = 'dispatched'",
                    params![
                        submit.job_id,
                        now,
                        format!("speculative: not needed, the same request already runs as job {running}")
                    ],
                )?;
                served.push(submit.job_id.clone());
                continue;
            }
            let waiting = t!(
                "waiting for job {running}, the same request: its result is reused or confirmed",
                "esperando al trabajo {running}, la misma petición: su resultado se reutiliza o se confirma"
            );
            if connection.execute(
                &format!(
                    "UPDATE jobs SET state = 'queued', dispatch_session = NULL,
                            attempts = attempts - 1, not_before_ms = ?2, message = ?3,
                            waits_for = ?4,
                            node_id = CASE WHEN placement IS NULL THEN node_id ELSE '' END,
                            placement = CASE WHEN placement IS NULL THEN NULL ELSE '{CHOOSING}' END
                     WHERE job_id = ?1 AND state = 'dispatched' AND group_hold IS NULL"
                ),
                params![submit.job_id, now + 2000, waiting, running],
            )? == 1
            {
                connection.execute(
                    "UPDATE jobs SET priority = MAX(COALESCE(priority, 0), ?2),
                            useful_until_ms = NULL WHERE job_id = ?1",
                    params![running, priority],
                )?;
                if message.as_deref() != Some(waiting.as_str()) {
                    append_system_log(connection, &submit.job_id, &waiting)?;
                }
                served.push(submit.job_id.clone());
                continue;
            }
        }
        let found: Option<String> = connection
            .query_row(
                "SELECT outputs_json FROM results WHERE key = ?1 AND state = 'confirmed'",
                [&key],
                |row| row.get(0),
            )
            .optional()?
            .filter(|_| confirmed >= QUALIFIED);
        if let Some(json) = found {
            let outputs: Vec<artifact::Entry> =
                serde_json::from_str(&json).context("stored results")?;
            let whole = outputs.iter().all(|entry| {
                store
                    .as_ref()
                    .is_some_and(|store| store.path(&entry.sha256).is_some())
            });
            if !whole {
                // P14: its files are gone; it is computed again.
                connection.execute("DELETE FROM results WHERE key = ?1", [&key])?;
            } else if connection.execute(
                "UPDATE jobs SET state = 'completed', outputs_json = ?2, result_key = ?3,
                        result_comparator = ?5,
                        exit_code = (SELECT exit_code FROM results WHERE key = ?3),
                        started_ms = ?4, finished_ms = ?4, message = '',
                        (worker_version, job_type_version, program_sha256) = (
                            SELECT done.worker_version, done.job_type_version, done.program_sha256
                            FROM executions JOIN jobs AS done ON done.job_id = executions.job_id
                            WHERE executions.key = ?3 ORDER BY executions.finished_ms DESC LIMIT 1)
                 WHERE job_id = ?1 AND state = 'dispatched'
                   AND EXISTS (SELECT 1 FROM results WHERE key = ?3 AND state = 'confirmed')",
                params![submit.job_id, json, key, now, info.comparator],
            )? == 1
            {
                connection.execute(
                    "UPDATE results SET used_ms = ?2 WHERE key = ?1",
                    params![key, now],
                )?;
                append_system_log(
                    connection,
                    &submit.job_id,
                    &t!(
                        "result reused: the same request already ran twice with the same output (key {})",
                        "resultado reutilizado: la misma petición ya se ejecutó dos veces con la misma salida (clave {})",
                        &key[..16]
                    ),
                )?;
                cancel_twins(connection, &submit.job_id)?;
                served.push(submit.job_id.clone());
                reused = true;
                continue;
            }
        }
        connection.execute(
            "UPDATE jobs SET result_key = ?2, result_program = ?3, result_comparator = ?4
             WHERE job_id = ?1",
            params![submit.job_id, key, info.program_sha256, info.comparator],
        )?;
        submit.environment.clone_from(&info.environment);
    }
    commands.retain(|command| {
        !matches!(&command.command, Some(Command::Submit(submit)) if served.contains(&submit.job_id))
    });
    Ok(reused)
}

/// Predictive Compute 1a: a job with a result key that completed, run by
/// the program its key expects, is an execution of that key. The first
/// gives an unconfirmed result; a second with the same output confirms it;
/// one with another output puts it in dispute, which quarantines its type.
pub(super) fn record_result(
    connection: &Connection,
    job_id: &str,
    node_id: &str,
    outputs: &[artifact::Entry],
    exit_code: i32,
    now: i64,
) -> Result<()> {
    let found: Option<(String, String, String, bool, String)> = connection
        .query_row(
            &format!(
                "SELECT result_key, job_type, COALESCE(job_type_version, ''),
                        COALESCE(priority, 0) = {SPECULATIVE} AND useful_until_ms > ?2,
                        COALESCE(result_comparator, '')
                 FROM jobs
                 WHERE job_id = ?1 AND result_key IS NOT NULL AND program_sha256 = result_program"
            ),
            params![job_id, now],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let Some((key, job_type, version, speculative, comparator)) = found else {
        return Ok(());
    };
    let mut sorted: Vec<&artifact::Entry> = outputs.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let form = |entries: &[&artifact::Entry], exit_code: i32| -> Result<String> {
        use sha2::Digest;
        let mut hash = sha2::Sha256::new();
        hash.update(serde_json::to_vec(&compared_outputs(entries, &comparator))?);
        hash.update(exit_code.to_le_bytes());
        Ok(hex::encode(hash.finalize()))
    };
    let mut output = form(&sorted, exit_code)?;
    // FCC: the stored result is compared again with what is known now. A
    // file decoded since it was stored (another job's budget left it by its
    // bytes then) must not make the same files differ.
    if !comparator.is_empty() {
        let stored: Option<(String, String, i32)> = connection
            .query_row(
                "SELECT output_sha256, outputs_json, exit_code FROM results WHERE key = ?1",
                [&key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((stored, json, stored_exit)) = stored {
            let first: Vec<artifact::Entry> =
                serde_json::from_str(&json).context("stored results")?;
            if form(&first.iter().collect::<Vec<_>>(), stored_exit)? == output {
                output = stored;
            }
        }
    }
    if connection.execute(
        "INSERT OR IGNORE INTO executions (job_id, key, node_id, output_sha256, finished_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![job_id, key, node_id, output, now],
    )? == 0
    {
        return Ok(());
    }
    connection.execute(
        "INSERT INTO results (key, job_type, type_version, state, output_sha256, outputs_json,
                              exit_code, created_ms, used_ms)
         VALUES (?1, ?2, ?3, 'unconfirmed', ?4, ?5, ?6, ?7, ?7)
         ON CONFLICT (key) DO UPDATE SET state = CASE
             WHEN results.state = 'disputed' OR results.output_sha256 != excluded.output_sha256
             THEN 'disputed' ELSE 'confirmed' END",
        params![
            key,
            job_type,
            version,
            output,
            serde_json::to_string(&sorted)?,
            exit_code,
            now
        ],
    )?;
    let state: String =
        connection.query_row("SELECT state FROM results WHERE key = ?1", [&key], |row| {
            row.get(0)
        })?;
    if state == "confirmed" && !comparator.is_empty() {
        let first: String = connection.query_row(
            "SELECT outputs_json FROM results WHERE key = ?1",
            [&key],
            |row| row.get(0),
        )?;
        if first != serde_json::to_string(&sorted)? {
            let note = if comparator == crate::png_pixels::NAME_2 {
                t!(
                    "result confirmed by {comparator}: the same pixels, other bytes (image compression, or dates and render times, ignored)",
                    "resultado confirmado por {comparator}: los mismos píxeles, otros bytes (compresión de la imagen, o fechas y tiempos de render, ignorados)"
                )
            } else {
                t!(
                    "result confirmed by {comparator}: the same pixels, other bytes (metadata or compression ignored)",
                    "resultado confirmado por {comparator}: los mismos píxeles, otros bytes (metadatos o compresión ignorados)"
                )
            };
            append_system_log(connection, job_id, &note)?;
        }
    }
    if state == "unconfirmed" && speculative {
        // 1b: nobody asked for it yet; a second speculative run confirms it,
        // so that the request, when it comes, gets it at once. On the same
        // Worker: only the same environment can confirm it (rule 4).
        // shortcut: another connected Worker with the same E would make a more independent confirmation; choose it once Workers share an E.
        let copy = uuid::Uuid::new_v4().to_string();
        connection.execute(
            "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   max_attempts, created_ms, memory_max_bytes, cpu_millicores,
                                   pids_max, req_min_cpus, req_min_memory_bytes,
                                   req_architectures, timeout_default, placement, priority,
                                   retry_on, inputs_json, req_type_version, useful_until_ms,
                                   hint_until_ms)
                 SELECT ?2, node_id, job_type, args_json, timeout_secs, 'queued', 1, ?3,
                        memory_max_bytes, cpu_millicores, pids_max, req_min_cpus,
                        req_min_memory_bytes, req_architectures, timeout_default, NULL,
                        priority, retry_on, inputs_json, req_type_version, useful_until_ms, 0
                 FROM jobs WHERE job_id = ?1",
            params![job_id, copy, now],
        )?;
        append_system_log(
            connection,
            job_id,
            &t!(
                "speculative: confirmation run queued as job {copy}",
                "especulativo: ejecución de confirmación en cola como trabajo {copy}"
            ),
        )?;
    }
    if state == "disputed" {
        let named = if version.is_empty() {
            job_type
        } else {
            format!("{job_type} {version}")
        };
        let message = t!(
            "two runs of the same request gave different results: results of job type {named} are no longer reused (quarantine until a new version)",
            "dos ejecuciones de la misma petición dieron resultados distintos: los resultados del tipo {named} ya no se reutilizan (cuarentena hasta una versión nueva)"
        );
        append_system_log(connection, job_id, &message)?;
        eprintln!("WARNING: {message}");
    }
    Ok(())
}

/// Whether a completed job really ran on its node: a reused result is
/// completed there too, with the version and hash of the run that made it.
pub(crate) const RAN: &str = "(jobs.result_key IS NULL OR jobs.started_ms IS NULL
    OR jobs.started_ms IS NOT jobs.finished_ms
    OR EXISTS (SELECT 1 FROM executions WHERE executions.job_id = jobs.job_id))";

/// FCC: where a completed job's result comes from, for `fusion job show`
/// and the dashboard. `None` for a job without a result key (its type is
/// not cacheable) or not completed. Only reads.
pub(crate) fn result_origin(connection: &Connection, job_id: &str) -> Result<Option<String>> {
    type Row = (Option<String>, String, Option<String>, bool);
    let found: Option<(Row, String, Option<String>)> = connection
        .query_row(
            &format!(
                "SELECT result_key, state, waits_for, {RAN},
                        COALESCE(result_comparator, ''), outputs_json
                 FROM jobs WHERE job_id = ?1"
            ),
            [job_id],
            |row| {
                Ok((
                    (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?),
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?;
    let Some(((Some(key), state, waits_for, ran), comparator, outputs)) = found else {
        return Ok(None);
    };
    if state != "completed" {
        return Ok(None);
    }
    let short = key.get(..16).unwrap_or(&key);
    let (stored, kept): (Option<String>, Option<String>) = connection
        .query_row(
            "SELECT state, outputs_json FROM results WHERE key = ?1",
            [&key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .map_or((None, None), |(state, kept)| (Some(state), Some(kept)));
    let ran_here: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM executions WHERE job_id = ?1)",
        [job_id],
        |row| row.get(0),
    )?;
    let origin = if ran_here {
        match stored.as_deref() {
            Some("confirmed") => {
                let (runs, machines): (i64, i64) = connection.query_row(
                    "SELECT COUNT(*), COUNT(DISTINCT node_id) FROM executions WHERE key = ?1
                       AND output_sha256 = (SELECT output_sha256 FROM results WHERE key = ?1)",
                    [&key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                // One that always fails the same way agrees with itself.
                let on = if machines > 1 {
                    t!("on {machines} machines", "en {machines} equipos")
                } else {
                    t!("all on the same machine", "todas en el mismo equipo")
                };
                let how = if comparator.is_empty() {
                    String::new()
                } else if comparator == crate::png_pixels::NAME_2 {
                    t!(
                        " (compared with {comparator}; dates and render times not confirmed)",
                        " (comparado con {comparator}; fechas y tiempos de render sin confirmar)"
                    )
                } else {
                    t!(
                        " (compared with {comparator})",
                        " (comparado con {comparator})"
                    )
                };
                t!(
                    "computed here; confirmed: {runs} runs of the same request, {on}, gave the same output{how} (key {short})",
                    "calculado aquí; confirmado: {runs} ejecuciones de la misma petición, {on}, dieron la misma salida{how} (clave {short})"
                )
            }
            Some("unconfirmed") => t!(
                "computed here and kept; confirmed when another run of the same request gives the same output (key {short})",
                "calculado aquí y guardado; se confirma cuando otra ejecución de la misma petición dé la misma salida (clave {short})"
            ),
            Some(_) => t!(
                "computed here; runs of the same request gave different outputs: not reused (key {short})",
                "calculado aquí; ejecuciones de la misma petición dieron salidas distintas: no se reutiliza (clave {short})"
            ),
            None => t!(
                "computed here; its stored result was removed later (key {short})",
                "calculado aquí; su resultado guardado se borró después (clave {short})"
            ),
        }
    } else if !ran {
        // waits_for is never cleared: it counts only if that job gave
        // this one its result (same key, same files).
        let waited = match &waits_for {
            Some(source) => connection.query_row(
                "SELECT EXISTS (SELECT 1 FROM jobs WHERE job_id = ?1 AND state = 'completed'
                                AND result_key = ?2 AND outputs_json IS ?3)",
                params![source, key, outputs],
                |row| row.get::<_, bool>(0),
            )?,
            None => false,
        };
        if let Some(source) = waits_for.filter(|_| waited) {
            t!(
                "result of job {source}, the same request, which it waited for (key {short})",
                "resultado del trabajo {source}, la misma petición, al que esperó (clave {short})"
            )
        } else {
            // The run that made the stored result: the oldest with its output.
            let source: Option<(String, String)> = connection
                .query_row(
                    "SELECT executions.job_id, COALESCE(nodes.node_name, executions.node_id)
                     FROM executions LEFT JOIN nodes ON nodes.node_id = executions.node_id
                     WHERE executions.key = ?1 AND executions.output_sha256 =
                           (SELECT output_sha256 FROM results WHERE key = ?1)
                     ORDER BY executions.finished_ms, executions.rowid LIMIT 1",
                    [&key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .filter(|_| kept == outputs);
            // png-pixels-2 delivers that run's file: its dates are its own.
            let dates = if comparator == crate::png_pixels::NAME_2 {
                t!(
                    "; its dates and render times are that run's, not confirmed",
                    "; sus fechas y tiempos de render son los de esa ejecución, sin confirmar"
                )
            } else {
                String::new()
            };
            match source {
                Some((source, node)) => t!(
                    "reused from the cache: computed by job {source} on {node}; nothing ran for this job{dates} (key {short})",
                    "reutilizado de la caché: lo calculó el trabajo {source} en {node}; para este trabajo no se ejecutó nada{dates} (clave {short})"
                ),
                None => t!(
                    "reused from the cache; that stored result was removed later (key {short})",
                    "reutilizado de la caché; ese resultado guardado se borró después (clave {short})"
                ),
            }
        }
    } else {
        t!(
            "computed here; not kept for reuse (the Worker did not run the program its key expects) (key {short})",
            "calculado aquí; no se guardó para reutilizar (el Worker no ejecutó el programa que espera su clave) (clave {short})"
        )
    };
    Ok(Some(origin))
}

/// FCC: PNG digests of stored files, by comparator and SHA-256
/// (`<comparator>:<sha256>`; L9: the 4096 used last). A stored file never
/// changes, so an entry never goes stale.
pub(super) static PNG_DIGESTS: std::sync::LazyLock<std::sync::Mutex<Recent>> =
    std::sync::LazyLock::new(Default::default);

/// L9: a small table that forgets the entry used longest ago, except the
/// pinned ones: a job's digests from `prepare_png_digests` until its event
/// is recorded (others' inserts in between would make one file go by its
/// bytes). Pinned entries can take it past SIZE for that long.
#[derive(Default)]
pub(super) struct Recent {
    pub(super) entries: HashMap<String, (Option<String>, u64)>,
    clock: u64,
    pub(super) pinned: HashMap<String, usize>,
}

impl Recent {
    pub(super) const SIZE: usize = 4096;

    pub(super) fn get(&mut self, sha256: &str) -> Option<Option<String>> {
        self.clock += 1;
        let entry = self.entries.get_mut(sha256)?;
        entry.1 = self.clock;
        Some(entry.0.clone())
    }

    pub(super) fn insert(&mut self, sha256: &str, digest: Option<String>) {
        self.clock += 1;
        if self.entries.len() >= Self::SIZE && !self.entries.contains_key(sha256) {
            let oldest = self
                .entries
                .iter()
                .filter(|(key, _)| !self.pinned.contains_key(*key))
                .min_by_key(|(_, (_, used))| *used)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(sha256.to_owned(), (digest, self.clock));
    }
}

/// A job's entries in PNG_DIGESTS, kept until this is dropped (after its
/// event is recorded).
#[must_use]
pub(crate) struct PinnedDigests(Vec<String>);

impl PinnedDigests {
    pub(super) fn pin(known: &mut Recent, entry: &str, pins: &mut Vec<String>) {
        *known.pinned.entry(entry.to_owned()).or_default() += 1;
        pins.push(entry.to_owned());
    }
}

impl Drop for PinnedDigests {
    fn drop(&mut self) {
        if let Ok(mut known) = PNG_DIGESTS.lock() {
            for entry in &self.0 {
                if let Some(count) = known.pinned.get_mut(entry) {
                    *count -= 1;
                    if *count == 0 {
                        known.pinned.remove(entry);
                    }
                }
            }
        }
    }
}

/// The digest of a stored file if it was already worked out: inside a
/// write transaction nothing is decoded.
fn known_png_digest(rules: &str, sha256: &str) -> Option<String> {
    PNG_DIGESTS
        .lock()
        .ok()?
        .get(&format!("{rules}:{sha256}"))
        .flatten()
}

/// L2: what one job's results may make the Master decode (files already
/// decoded do not count).
pub(super) const PNG_JOB_FILES: usize = 256;

const PNG_JOB_BYTES: u64 = 4 << 30;

/// Hashing 2^31 pixels takes about 14 s on the ASUS (6.7 ns each,
/// measured); 256 frames of 4K fit.
const PNG_JOB_PIXELS: u64 = 1 << 31;

/// L8: decoding time one Worker may use per minute, and for how long it
/// goes by bytes once it used more.
pub(super) const PNG_NODE_TIME: Duration = Duration::from_secs(30);

const PNG_NODE_PAUSE: Duration = Duration::from_secs(300);

/// L8: each Worker's decoding time in the current minute.
struct NodeDecoding {
    since: std::time::Instant,
    used: Duration,
    paused_until: Option<std::time::Instant>,
}

static PNG_NODES: std::sync::LazyLock<std::sync::Mutex<HashMap<String, NodeDecoding>>> =
    std::sync::LazyLock::new(Default::default);

/// L8: whether `node_id` may make the Master decode now.
pub(super) fn node_may_decode(node_id: &str) -> bool {
    let Ok(mut nodes) = PNG_NODES.lock() else {
        return false;
    };
    let node = nodes.entry(node_id.to_owned()).or_insert(NodeDecoding {
        since: std::time::Instant::now(),
        used: Duration::ZERO,
        paused_until: None,
    });
    match node.paused_until {
        Some(until) if std::time::Instant::now() < until => false,
        _ => {
            node.paused_until = None;
            true
        }
    }
}

/// L8: counts `spent` for `node_id`; past the limit, it goes by bytes.
pub(super) fn node_decoded(node_id: &str, node_name: &str, spent: Duration) {
    let Ok(mut nodes) = PNG_NODES.lock() else {
        return;
    };
    let Some(node) = nodes.get_mut(node_id) else {
        return;
    };
    if node.since.elapsed() > Duration::from_secs(60) {
        node.since = std::time::Instant::now();
        node.used = Duration::ZERO;
    }
    node.used += spent;
    if node.used > PNG_NODE_TIME && node.paused_until.is_none() {
        node.paused_until = Some(std::time::Instant::now() + PNG_NODE_PAUSE);
        eprintln!(
            "{}",
            t!(
                "WARNING: the PNG results of Worker {node_name} took more than {}s of decoding in a minute; for {} min they are compared by their bytes.",
                "AVISO: los resultados PNG del Worker {node_name} pasaron de {}s de decodificación en un minuto; durante {} min se comparan por sus bytes.",
                PNG_NODE_TIME.as_secs(),
                PNG_NODE_PAUSE.as_secs() / 60
            )
        );
    }
}

/// FCC: decodes a completed job's PNG results before its event is
/// recorded, so the write transaction (which every other writer waits
/// for) does not wait for the decoding: an 8K frame takes about 270 ms.
/// Run it off the async threads; `record_result` then finds the digests.
/// Within L2 (per job), L8 (per Worker) and the decoder's limits; a file
/// left out is compared by its bytes. Keep what it returns until the
/// event is recorded.
pub(crate) fn prepare_png_digests(
    data_dir: &Path,
    (node_id, node_name): (&str, &str),
    rules: &'static str,
    outputs: &[String],
    cancel: &std::sync::atomic::AtomicBool,
) -> PinnedDigests {
    let store = artifact_store(data_dir);
    let (mut data_left, mut pixels_left) = (PNG_JOB_BYTES, PNG_JOB_PIXELS);
    let mut pins = Vec::new();
    let mut decoded = 0;
    for sha256 in outputs {
        let entry = format!("{rules}:{sha256}");
        if let Ok(mut known) = PNG_DIGESTS.lock() {
            if known.get(&entry).is_some() {
                PinnedDigests::pin(&mut known, &entry, &mut pins);
                continue;
            }
        }
        if decoded >= PNG_JOB_FILES || !node_may_decode(node_id) {
            break;
        }
        decoded += 1;
        let Some(file) = store
            .path(sha256)
            .and_then(|path| fs::File::open(path).ok())
        else {
            continue;
        };
        let Ok(reader) = zstd::stream::read::Decoder::new(file) else {
            continue;
        };
        let limits = crate::png_pixels::Limits {
            max_data: data_left.min(1 << 30),
            max_pixels: pixels_left,
            time: crate::png_pixels::FILE_TIME,
            cancel,
        };
        let (outcome, spent) = crate::png_pixels::digest_limited(reader, rules, &limits);
        node_decoded(node_id, node_name, spent);
        let digest = match outcome {
            crate::png_pixels::Outcome::Pixels(digest, data, pixels) => {
                data_left = data_left.saturating_sub(data);
                pixels_left = pixels_left.saturating_sub(pixels);
                Some(digest)
            }
            crate::png_pixels::Outcome::NotPng => None,
            crate::png_pixels::Outcome::Stopped => continue,
        };
        if let Ok(mut known) = PNG_DIGESTS.lock() {
            known.insert(&entry, digest);
            PinnedDigests::pin(&mut known, &entry, &mut pins);
        }
    }
    PinnedDigests(pins)
}

/// L1: the PNG comparator of `complete`'s job and the results it will
/// compare, only if the job runs on this Worker's session and uses one
/// (read outside a transaction), in the order of their paths. Each path's
/// stored result for the same key comes right before it, so both usually
/// fall on the same side of the budgets. A limit can still stop one side
/// only: two files with the same pixels and other bytes are then disputed,
/// as the design accepts; identical files are one entry and never are.
pub(crate) fn png_outputs(
    connection: &Connection,
    node_id: &str,
    session: &str,
    complete: &fusion_proto::v1::JobComplete,
) -> Option<(&'static str, Vec<String>)> {
    let (comparator, stored): (Option<String>, Option<String>) = connection
        .query_row(
            &format!(
                "SELECT result_comparator,
                        (SELECT outputs_json FROM results WHERE key = jobs.result_key)
                 FROM jobs WHERE job_id = ?1 AND node_id = ?2
                 AND dispatch_session = ?3 AND state IN {ACTIVE_STATES}"
            ),
            params![complete.job_id, node_id, session],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .ok()
        .flatten()?;
    let rules = crate::png_pixels::known(comparator.as_deref()?)?;
    let stored: HashMap<String, String> = stored
        .and_then(|json| serde_json::from_str::<Vec<artifact::Entry>>(&json).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|entry| (entry.path, entry.sha256))
        .collect();
    let mut outputs: Vec<_> = complete.outputs.iter().collect();
    outputs.sort_by(|a, b| a.path.cmp(&b.path));
    let mut files = Vec::new();
    for entry in outputs {
        if let Some(first) = stored
            .get(&entry.path)
            .filter(|first| **first != entry.sha256)
        {
            files.push(first.clone());
        }
        files.push(entry.sha256.clone());
    }
    Some((rules, files))
}

/// FCC: the outputs as `comparator` compares them. With png-pixels-1 or -2
/// a stored file that is a PNG it reads whole counts by its decoded pixels
/// (`<comparator>:<digest>`, size 0); any other file, by its bytes. The
/// stored files are only read; most were decoded before the transaction
/// (see `prepare_png_digests`).
pub(super) fn compared_outputs(
    sorted: &[&artifact::Entry],
    comparator: &str,
) -> Vec<artifact::Entry> {
    let rules = crate::png_pixels::known(comparator);
    sorted
        .iter()
        .map(|entry| {
            let pixels = rules.and_then(|rules| known_png_digest(rules, &entry.sha256));
            match (rules, pixels) {
                (Some(rules), Some(digest)) => artifact::Entry {
                    sha256: format!("{rules}:{digest}"),
                    size: 0,
                    ..(*entry).clone()
                },
                _ => (*entry).clone(),
            }
        })
        .collect()
}

/// Predictive Compute 1b: the jobs that waited for `job_id`, the same
/// request, take its result: one run serves every request for it.
pub(super) fn take_over(connection: &Connection, job_id: &str, now: i64) -> Result<()> {
    let waiting = connection
        .prepare_cached("SELECT job_id FROM jobs WHERE waits_for = ?1 AND state = 'queued'")?
        .query_map([job_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for waiter in waiting {
        connection.execute(
            "UPDATE jobs SET state = 'completed', message = '', started_ms = ?3, finished_ms = ?3,
                    (node_id, outputs_json, exit_code, result_key, worker_version,
                     job_type_version, program_sha256) = (
                        SELECT node_id, outputs_json, exit_code, result_key, worker_version,
                               job_type_version, program_sha256 FROM jobs WHERE job_id = ?2)
             WHERE job_id = ?1 AND state = 'queued'",
            params![waiter, job_id, now],
        )?;
        append_system_log(
            connection,
            &waiter,
            &t!(
                "result of job {job_id}, the same request, which it waited for",
                "resultado del trabajo {job_id}, la misma petición, al que esperó"
            ),
        )?;
        cancel_twins(connection, &waiter)?;
    }
    Ok(())
}

/// Notes which of the collected jobs are not safe to run twice. Those that
/// may have run before the database was restored (S3-0) are not sent: they
/// end as interrupted, for a person to decide (`fusion job retry`).
pub(super) fn mark_not_idempotent(
    connection: &Connection,
    commands: &mut Vec<MasterJobCommand>,
    types: &[fusion_proto::v1::JobTypeInfo],
) -> Result<()> {
    let mut held = Vec::new();
    for command in commands.iter() {
        let Some(Command::Submit(submit)) = &command.command else {
            continue;
        };
        let job_id = &submit.job_id;
        if !types
            .iter()
            .any(|info| info.name == submit.job_type && info.not_idempotent)
        {
            continue;
        }
        connection.execute(
            "UPDATE jobs SET not_idempotent = 1 WHERE job_id = ?1",
            [job_id],
        )?;
        let why = if submit.member_name.is_empty() {
            t!(
                "not sent: the database was restored from a copy and this job may have run after it \
                 was made; if it did not, or if it can run twice: fusion job retry {job_id}",
                "no se envía: la base de datos se restauró de una copia y este trabajo pudo \
                 ejecutarse después de hacerla; si no fue así, o si puede repetirse: fusion job retry {job_id}"
            )
        } else {
            t!(
                "not sent: the database was restored from a copy and this service may have run after \
                 it was made; if it did not, or if it can run twice, start it again",
                "no se envía: la base de datos se restauró de una copia y este servicio pudo \
                 ejecutarse después de hacerla; si no fue así, o si puede repetirse, arráncalo de nuevo"
            )
        };
        let changed = connection.execute(
            "UPDATE jobs SET state = 'interrupted', dispatch_session = NULL,
                    attempts = attempts - 1, finished_ms = ?2, message = ?3
             WHERE job_id = ?1 AND state = 'dispatched' AND maybe_sent = 1",
            params![job_id, now_unix_ms()?, why],
        )?;
        if changed > 0 {
            append_system_log(connection, job_id, &why)?;
            held.push(job_id.clone());
        }
    }
    commands.retain(|command| {
        !matches!(&command.command, Some(Command::Submit(submit)) if held.contains(&submit.job_id))
    });
    Ok(())
}
