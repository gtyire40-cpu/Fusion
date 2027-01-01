//! Which Worker gets each waiting job, and when it is sent.

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use super::*;

/// Free places a Worker's command channel needs to be sent more: one
/// round collects up to 16 jobs, plus cancels and freezes.
const ROOM_TO_SEND: usize = 32;

/// How often the dispatcher looks for a job added by another process
/// (`fusion render` writes its batch straight into the database).
const NEW_JOB_CHECK: Duration = Duration::from_millis(50);

/// Sends queued jobs and pending cancellations to connected Workers, after
/// choosing one for the jobs sent without `--node`.
pub async fn run_dispatcher(
    data_dir: PathBuf,
    workers: ConnectedWorkers,
    hub: Arc<crate::build::UnitHub>,
) -> Result<()> {
    let connection = open_database(&data_dir)?;
    let mut interval = tokio::time::interval(DISPATCH_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut watch = tokio::time::interval(NEW_JOB_CHECK);
    watch.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let newest_job = |connection: &Connection| {
        connection
            .query_row("SELECT MAX(rowid) FROM jobs", [], |row| {
                row.get::<_, Option<i64>>(0)
            })
            .ok()
            .flatten()
    };
    let mut newest = newest_job(&connection);
    // Collected, not sent and not taken back either (the database failed).
    let mut owed: Vec<MasterJobCommand> = Vec::new();
    let mut stuck = false;
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            () = JOB_ENDED.notified() => {}
            _ = watch.tick() => {
                if newest_job(&connection) == newest {
                    continue;
                }
            }
        }
        crate::blocking(|| {
            // Before collecting anything: it could be one of these, sent later.
            if let Err(error) = unsend(&connection, &owed) {
                if !std::mem::replace(&mut stuck, true) {
                    eprintln!(
                        "{}",
                        fusion_i18n::t!(
                            "Sending jobs waits until the database works again: {error:#}",
                            "El envío de trabajos espera a que la base de datos funcione: {error:#}"
                        )
                    );
                }
                return;
            }
            stuck = false;
            owed.clear();
            newest = newest_job(&connection);
            let connected: Vec<String> = workers
                .snapshot()
                .into_iter()
                .map(|(node_id, _, _)| node_id)
                .collect();
            // Busy nodes (Aplicaciones C) take nothing new, but what they run
            // stays: only drained and paused ones lose their service members.
            match held_nodes(&connection, false) {
                Ok(held) => {
                    if let Err(error) = crate::service::move_off_held(&connection, &held) {
                        eprintln!(
                            "{}",
                            fusion_i18n::t!(
                                "Moving service members off held nodes failed: {error:#}",
                                "Falló el traslado de miembros de servicios desde nodos retenidos: {error:#}"
                            )
                        );
                    }
                }
                Err(error) => eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Reading drained and paused nodes failed: {error:#}",
                        "Falló la lectura de los nodos drenados y en pausa: {error:#}"
                    )
                ),
            }
            match held_nodes(&connection, true)
                .and_then(|held| Ok(hub.refresh_wrong(&connection).map(|()| held)?))
            {
                Ok(held) => hub.set_held(held),
                Err(error) => eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Reading drained and paused nodes failed: {error:#}",
                        "Falló la lectura de los nodos drenados y en pausa: {error:#}"
                    )
                ),
            }
            let support = |node_id: &str| hub.features(node_id).and_then(|features| features.jobs);
            if let Err(error) = thaw_frozen(&connection, &connected, support) {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Thawing frozen jobs failed: {error:#}",
                        "Falló el descongelado de los trabajos: {error:#}"
                    )
                );
            }
            if let Err(error) = crate::service::stop_after_critical(&connection) {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Stopping services that lost a critical member failed: {error:#}",
                        "Falló la parada de servicios que perdieron un miembro crítico: {error:#}"
                    )
                );
            }
            if let Err(error) = crate::service::release(&connection) {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Starting waiting service members failed: {error:#}",
                        "Falló el arranque de miembros de servicios en espera: {error:#}"
                    )
                );
            }
            if let Err(error) = copy_slow_pieces(&connection, &connected) {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Copying slow batch pieces failed: {error:#}",
                        "Falló la copia de trozos lentos de los lotes: {error:#}"
                    )
                );
            }
            if let Err(error) = place_groups(&connection, &connected, support) {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Choosing Workers for groups failed: {error:#}",
                        "Falló la elección de Workers para los grupos: {error:#}"
                    )
                );
            }
            if let Err(error) = assign_waiting(&connection, &connected, support) {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Choosing Workers for jobs failed: {error:#}",
                        "Falló la elección de Workers para los trabajos: {error:#}"
                    )
                );
            }
            for (node_id, session, sender) in workers.snapshot() {
                if is_revoked(&connection, &node_id).unwrap_or(false) {
                    // Revoked while connected: tell the Worker why (it stops
                    // instead of reconnecting) and close its channel. The
                    // session end handler then cancels its running jobs.
                    let _ =
                        sender.try_send(Err(Status::permission_denied(crate::revoked_message())));
                    workers.remove_session(&node_id, &session);
                    println!(
                        "{}",
                        t!(
                            "Closed the job channel of revoked node {node_id}.",
                            "Cerrado el canal de trabajos del nodo revocado {node_id}."
                        )
                    );
                    continue;
                }
                // A Worker that stopped reading fills its channel: it gets
                // nothing new, and the others still get theirs (sending never
                // waits below).
                if sender.capacity() < ROOM_TO_SEND {
                    continue;
                }
                let protocol = hub
                    .features(&node_id)
                    .map_or(protocol::LEGACY_PROTOCOL, |features| features.protocol);
                // A paused node still gets its jobs here, so stored results can
                // be served (that does not use the Worker); the rest go back.
                let mut commands =
                    match collect_commands_for(&connection, &node_id, &session, protocol, true) {
                        Ok(commands) => commands,
                        Err(error) => {
                            eprintln!(
                                "{}",
                                fusion_i18n::t!(
                                    "Job dispatch failed for {node_id}: {error:#}",
                                    "Falló el envío de trabajos a {node_id}: {error:#}"
                                )
                            );
                            continue;
                        }
                    };
                let types = hub
                    .features(&node_id)
                    .and_then(|features| features.jobs)
                    .map(|jobs| jobs.types)
                    .unwrap_or_default();
                if let Err(error) = keep_to_sheet(&connection, &mut commands, &types)
                    .and_then(|()| mark_not_idempotent(&connection, &mut commands, &types))
                    .and_then(|()| use_results(&connection, &mut commands, &types))
                    // A round takes 16 jobs: with these done from the store
                    // the rest of a batch goes now, not at the next tick
                    // (24 pieces took 0.09-0.45 s, measured 31-12-2026).
                    .map(|reused| {
                        if reused {
                            JOB_ENDED.notify_one();
                        }
                    })
                    .and_then(|()| requeue_if_paused(&connection, &node_id, &mut commands))
                {
                    // Not sent without those checks: tried again the next time.
                    owed.append(&mut commands);
                    eprintln!(
                        "{}",
                        fusion_i18n::t!(
                            "Job dispatch failed for {node_id}: {error:#}",
                            "Falló el envío de trabajos a {node_id}: {error:#}"
                        )
                    );
                }
                if let Some(budget) = hub.take_budget_request(&node_id) {
                    commands.push(MasterJobCommand {
                        command: Some(Command::Budget(budget)),
                    });
                }
                for asked in hub.take_app_requests(&node_id) {
                    commands.push(MasterJobCommand {
                        command: Some(Command::SetApp(asked)),
                    });
                }
                if let Some(asked) = hub.take_observe_request(&node_id) {
                    commands.push(MasterJobCommand {
                        command: Some(Command::Observe(asked)),
                    });
                }
                let mut commands = commands.into_iter();
                while let Some(command) = commands.next() {
                    match sender.try_send(Ok(command)) {
                        Ok(()) => {}
                        // Full: what did not fit is taken back, to be sent again.
                        Err(mpsc::error::TrySendError::Full(Ok(command))) => {
                            owed.extend(std::iter::once(command).chain(commands));
                            break;
                        }
                        // Closed: the session is ending; its end handler will
                        // interrupt or requeue the jobs.
                        Err(_) => break,
                    }
                }
            }
        });
    }
}

/// The columns [`waiting_job`] reads, for a SELECT of jobs.
const WAITING: &str = "job_id, job_type, timeout_secs, COALESCE(timeout_default, 0), cpu_millicores,
                    memory_max_bytes, req_min_cpus, req_min_memory_bytes, req_architectures,
                    placement, COALESCE(priority, 0), inputs_json,
                    req_type_version, batch_id, copy_of IS NOT NULL,
                    (SELECT original.node_id FROM jobs AS original
                     WHERE original.job_id = jobs.copy_of AND original.state IN ('dispatched', 'running')),
                    run_id IS NOT NULL, pids_max, req_sheet, COALESCE(auto_limits, 0)";

type WaitingJob = (
    String,
    crate::assign::Wanted,
    Option<String>,
    i64,
    Option<String>,
    bool,
    i64,
);

/// A job waiting for a Worker: its ID, what it asks for, its placement,
/// priority, batch, whether it is a copy of a slow piece, and the limits it
/// left to Fusion.
fn waiting_job(row: &rusqlite::Row) -> rusqlite::Result<WaitingJob> {
    use crate::assign::Wanted;
    let inputs = row.get::<_, Option<String>>(11)?;
    let input_files: Vec<(String, u64)> = inputs
        .as_deref()
        .and_then(|json| serde_json::from_str::<Vec<artifact::Entry>>(json).ok())
        .map_or_else(Vec::new, |entries| {
            entries
                .into_iter()
                .map(|entry| (entry.sha256, entry.size))
                .collect()
        });
    let wanted = Wanted {
        network: row.get(16)?,
        files: inputs.is_some(),
        input_bytes: input_files.iter().map(|(_, size)| size).sum(),
        input_files,
        held_bytes: Vec::new(),
        type_version: row.get(12)?,
        sheet: row.get(18)?,
        job_type: row.get(1)?,
        timeout_secs: (!row.get::<_, bool>(3)?)
            .then(|| row.get::<_, i64>(2))
            .transpose()?
            .and_then(|value| u64::try_from(value).ok()),
        cpu_millicores: row.get(4)?,
        memory_max_bytes: row
            .get::<_, Option<i64>>(5)?
            .and_then(|value| u64::try_from(value).ok()),
        pids_max: row
            .get::<_, Option<i64>>(17)?
            .and_then(|value| u64::try_from(value).ok()),
        min_cpus: row.get(6)?,
        min_memory_bytes: row
            .get::<_, Option<i64>>(7)?
            .and_then(|value| u64::try_from(value).ok()),
        architectures: row
            .get::<_, Option<String>>(8)?
            .map(|value| {
                value
                    .split(',')
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        avoid: row
            .get::<_, Option<String>>(15)?
            .map(|node| {
                (
                    node,
                    fusion_i18n::t!(
                        "it already runs this piece (this is its copy)",
                        "ya ejecuta este trozo (esta es su copia)"
                    ),
                )
            })
            .into_iter()
            .collect(),
        tail_pieces: None,
    };
    Ok((
        row.get::<_, String>(0)?,
        wanted,
        row.get::<_, Option<String>>(9)?,
        row.get::<_, i64>(10)?,
        row.get::<_, Option<String>>(13)?,
        row.get::<_, bool>(14)?,
        row.get::<_, i64>(19)?,
    ))
}

/// When the dispatcher last looked for results to compute again.
static LAST_AGAIN: AtomicI64 = AtomicI64::new(0);
/// What the Workers last said of the types computed ahead (a hash of their
/// environments): a change is looked at at once, not up to a minute later.
static LAST_SEEN: AtomicU64 = AtomicU64::new(0);

/// Phase 5a: gives the jobs sent without `--node` a Worker among the
/// `connected` ones, by priority and then oldest first, and records why
/// (or why they wait).
// shortcut: a waiting high-priority job does not reserve a busy Worker, so
// smaller jobs that fit (with --cpus/--memory) can keep it busy; add a
// reservation if that starves anyone.
pub(super) fn assign_waiting(
    connection: &Connection,
    connected: &[String],
    support: impl Fn(&str) -> Option<fusion_proto::v1::JobSupport>,
) -> Result<()> {
    use crate::assign::{Choice, choose, preempt};
    expire_speculative(connection)?;
    let on = |key| super::choices::on(connection, key);
    let types = if on(super::choices::RESULTS)? {
        let chosen = (
            on(super::choices::AHEAD)?,
            on(super::choices::FRAMES_AHEAD)?,
        );
        foreseen_types(connected, &support, chosen)
    } else {
        Foreseen::new()
    };
    let now = now_unix_ms()?;
    let mut guessed = foresee(connection, &types, now);
    // Once a minute is enough to notice that a program was updated, unless
    // a Worker already said so.
    let seen = {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        for (name, infos) in &types {
            name.hash(&mut hash);
            infos
                .iter()
                .for_each(|info| info.environment.hash(&mut hash));
        }
        hash.finish()
    };
    if LAST_SEEN.swap(seen, Ordering::Relaxed) != seen
        || now - LAST_AGAIN.load(Ordering::Relaxed) > 60_000
    {
        LAST_AGAIN.store(now, Ordering::Relaxed);
        guessed = guessed.and_then(|()| again(connection, &types, now));
    }
    // A guess never holds back what was asked for.
    if let Err(error) = guessed {
        eprintln!(
            "{}",
            t!(
                "WARNING: could not compute ahead: {error:#}",
                "AVISO: no se pudo calcular por adelantado: {error:#}"
            )
        );
    }
    // Chosen, and its Worker went or stopped taking jobs before it was sent:
    // nobody else would take it back. A member of a group waits for its whole
    // group again.
    connection.execute(
        &format!(
            "UPDATE jobs SET node_id = '', placement = '{CHOOSING}', {GROUP_HOLD}
             WHERE state = 'queued' AND placement IS NOT NULL AND node_id != ''
               AND (node_id NOT IN (SELECT value FROM json_each(?1))
                    OR node_id IN (SELECT node_id FROM nodes
                                   WHERE drained = 1 OR paused = 1 OR busy = 1))"
        ),
        [serde_json::to_string(connected)?],
    )?;
    let waiting = connection
        .prepare_cached(&format!(
            "SELECT {WAITING} FROM jobs WHERE node_id = '' AND state = 'queued' AND cancel_requested = 0
                  AND COALESCE(not_before_ms, 0) <= ?1 AND wait_members IS NULL
                  AND group_hold IS NULL
             ORDER BY COALESCE(priority, 0) DESC, created_ms LIMIT 64"
        ))?
        .query_map([now_unix_ms()?], waiting_job)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if waiting.is_empty() {
        return Ok(());
    }
    let mut candidates = load_candidates(connection, connected, support)?;
    // None on battery either.
    // shortcut: at most one speculative job per Worker; a budget S in CPU and memory if one is not enough.
    let mut speculating: HashSet<String> = connection
        .prepare_cached(
            "SELECT DISTINCT node_id FROM jobs WHERE priority = ?1 AND node_id != ''
             AND state IN ('queued', 'dispatched', 'running')
             UNION SELECT node_id FROM nodes WHERE on_battery = 1",
        )?
        .query_map([SPECULATIVE], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    // Per batch: each Worker's seconds per piece, and the pieces not given yet.
    let mut paces: HashMap<String, BatchPace> = HashMap::new();
    // Per batch without a sheet yet: the one its first piece here chose, and
    // the batches tied to it.
    let mut sheets: HashMap<String, (Option<String>, bool)> = HashMap::new();
    let mut tied: HashSet<String> = HashSet::new();
    // Per type and rule: whether its hints are braked (see hint_brake).
    type Brake = Option<(i64, i64)>;
    let mut brakes: HashMap<(String, Option<String>), Brake> = HashMap::new();
    // Per type and batch: the limits that fit it (see fit).
    let mut fits: HashMap<(String, Option<String>), Fit> = HashMap::new();
    // The files each Worker had in its last jobs (so has in its cache).
    let mut has: HashMap<String, HashSet<String>> = HashMap::new();
    for (job_id, mut wanted, placement, priority, batch_id, copy, auto) in waiting {
        if auto != 0 {
            let of = (wanted.job_type.clone(), batch_id.clone());
            let fit = match fits.get(&of) {
                Some(fit) => *fit,
                None => {
                    let found = fit(connection, &of.0, of.1.as_deref(), now)?;
                    fits.insert(of, found);
                    found
                }
            };
            put_fit(&mut wanted, auto, fit);
        }
        for candidate in &candidates {
            let mut bytes = 0;
            if !wanted.input_files.is_empty() && !has.contains_key(&candidate.node_id) {
                let files = recent_files(connection, &candidate.node_id)?;
                has.insert(candidate.node_id.clone(), files);
            }
            for (sha256, size) in &wanted.input_files {
                if has[&candidate.node_id].contains(sha256) {
                    bytes += size;
                }
            }
            if bytes > 0 {
                wanted.held_bytes.push((candidate.node_id.clone(), bytes));
            }
        }
        let untied = batch_id.as_ref().filter(|_| wanted.sheet.is_none());
        if let Some(batch_id) = untied {
            let (sheet, clear) = sheets
                .entry(batch_id.clone())
                .or_insert_with(|| crate::assign::batch_sheet(&wanted, &candidates))
                .clone();
            if !clear && batch_age_ms(connection, batch_id, now)? < TIE_WAIT_MS {
                let why = t!(
                    "waiting: as many Workers have one sheet called {:?} as another; it waits a few seconds for more Workers before it chooses",
                    "esperando: tantos Workers tienen una ficha llamada {:?} como otra; espera unos segundos por si llegan más antes de elegir",
                    wanted.job_type
                );
                if placement.as_deref() != Some(why.as_str()) {
                    connection.execute(
                        "UPDATE jobs SET placement = ?2
                         WHERE job_id = ?1 AND node_id = '' AND state = 'queued'",
                        params![job_id, why],
                    )?;
                }
                continue;
            }
            wanted.sheet = sheet;
        }
        if let Some(batch_id) = &batch_id {
            if !paces.contains_key(batch_id) {
                let pace = batch_pace(connection, batch_id, &candidates, &wanted)?;
                paces.insert(batch_id.clone(), pace);
            }
            let (seconds, left, fetching) = &paces[batch_id];
            // A copy is only a spare run: only room that is really free.
            wanted.tail_pieces = (!copy).then_some(*left);
            for (node, secs) in fetching {
                wanted.avoid.push((
                    node.clone(),
                    fusion_i18n::t!("its files take about {secs:.0} s to arrive there; it waits until a piece of this batch completes, to tell whether that pays", "sus archivos tardan unos {secs:.0} s en llegar allí; espera a que termine un trozo de este lote para saber si compensa"
                    ),
                ));
            }
            for (node, mine, others) in crate::assign::too_slow(seconds, *left) {
                wanted.avoid.push((
                    node,
                    fusion_i18n::t!("a piece of this batch takes it about {:.1} times as long as the faster Workers need to end the {left} piece(s) left", "un trozo de este lote le lleva unas {:.1} veces lo que necesitan los Workers más rápidos para acabar los {left} trozo(s) que quedan", mine / others
                    ),
                ));
            }
        }
        let mut holder = result_holder(connection, &job_id, &wanted, &candidates)?;
        // The CPUs are part of what tells a result, and it left them to
        // Fusion: the one of a run with the whole Worker is as good.
        if holder.is_none() && auto & AUTO_CPU != 0 && wanted.cpu_millicores.is_some() {
            let mut whole = wanted.clone();
            whole.cpu_millicores = None;
            holder = result_holder(connection, &job_id, &whole, &candidates)?;
            if holder.is_some() {
                wanted = whole;
            }
        }
        if let Some((node_id, name)) = holder {
            if let (Some(batch_id), Some(sheet)) = (untied, &wanted.sheet) {
                if tied.insert(batch_id.clone()) {
                    tie_to_sheet(connection, batch_id, sheet)?;
                }
            }
            connection.execute(
                "UPDATE jobs SET node_id = ?2, placement = ?3, memory_max_bytes = ?4,
                        cpu_millicores = ?5
                 WHERE job_id = ?1 AND node_id = '' AND state = 'queued'",
                params![
                    job_id,
                    node_id,
                    fusion_i18n::t!("chosen by the Master: {name}, which has or is computing the same result", "elegido por el Master: {name}, que tiene o está calculando el mismo resultado"
                    ),
                    wanted.memory_max_bytes.map(i64::try_from).transpose()?,
                    wanted.cpu_millicores
                ],
            )?;
            continue;
        }
        let speculative = priority == SPECULATIVE;
        if speculative {
            let rule: Option<String> = connection
                .prepare_cached("SELECT hint_rule FROM jobs WHERE job_id = ?1")?
                .query_row([&job_id], |row| row.get(0))?;
            let of = (wanted.job_type.clone(), rule);
            let braked = match brakes.get(&of) {
                Some(braked) => *braked,
                None => {
                    let braked = hint_brake(connection, &of.0, of.1.as_deref(), now)?;
                    brakes.insert(of, braked);
                    braked
                }
            };
            if let Some((hits, scored)) = braked {
                let job_type = &wanted.job_type;
                let message = t!(
                    "speculative: not run: hints of type {job_type} were used {hits} of the last {scored} times in time, under {HINT_HIT_PERCENT} %; this one still counts, so hints run again once requests match them",
                    "especulativo: no se ejecuta: las pistas del tipo {job_type} se usaron a tiempo {hits} de las últimas {scored} veces, menos del {HINT_HIT_PERCENT} %; esta también cuenta, así que vuelven a ejecutarse cuando las peticiones coincidan con ellas"
                );
                connection.execute(
                    "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, finished_ms = ?2,
                            message = ?3 WHERE job_id = ?1 AND state = 'queued'",
                    params![job_id, now_unix_ms()?, message],
                )?;
                append_system_log(connection, &job_id, &message)?;
                continue;
            }
        }
        let cacheable: Vec<crate::assign::Candidate> = if speculative {
            candidates
                .iter()
                .filter(|candidate| {
                    !speculating.contains(&candidate.node_id)
                        && candidate.jobs.as_ref().is_some_and(|support| {
                            support
                                .types
                                .iter()
                                .any(|info| info.name == wanted.job_type && reusable(info))
                        })
                })
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let among = if speculative { &cacheable } else { &candidates };
        let mut choice = choose(&wanted, among);
        // The limits Fusion chose do not fit, but the job without them does.
        if matches!(choice, Choice::Wait(_)) {
            if let Some(whole) = without_chosen(&wanted, auto) {
                let chosen = choose(&whole, among);
                if matches!(chosen, Choice::Chosen(..)) {
                    (choice, wanted) = (chosen, whole);
                }
            }
        }
        let choice = match choice {
            // A copy is only a spare run, and a speculative job uses only
            // free room: they never freeze or stop others.
            Choice::Wait(_) if speculative && cacheable.is_empty() => {
                Choice::Wait(fusion_i18n::t!(
                    "speculative: waiting for a Worker, not on battery, where its type is cacheable and no other speculative job runs",
                    "especulativo: esperando un Worker, sin gastar batería, donde su tipo sea cacheable y no haya otro especulativo en marcha"
                ))
            }
            Choice::Wait(why) if copy || speculative => Choice::Wait(why),
            Choice::Wait(why) => match preempt(&wanted, priority, &candidates) {
                Some(room) if room.stop => {
                    stop_for(connection, &job_id, &room.victims, &mut candidates)?;
                    let name = candidates
                        .iter()
                        .find(|c| c.node_id == room.node_id)
                        .map_or("", |c| c.name.as_str());
                    Choice::Wait(fusion_i18n::t!(
                        "waiting for a Worker: {name} is stopping lower-priority job(s) to make room (they are queued again)",
                        "esperando un Worker: {name} está parando trabajo(s) menos prioritarios para hacer sitio (vuelven a la cola)"
                    ))
                }
                Some(crate::assign::Preemption {
                    node_id, victims, ..
                }) => {
                    freeze_for(connection, &job_id, &victims, &mut candidates)?;
                    let name = candidates
                        .iter()
                        .find(|c| c.node_id == node_id)
                        .map_or("", |c| c.name.as_str());
                    Choice::Chosen(
                        node_id.clone(),
                        if victims.is_empty() {
                            fusion_i18n::t!(
                                "chosen by the Master: {name}, in the room of lower-priority jobs it froze before",
                                "elegido por el Master: {name}, en el sitio de los trabajos menos prioritarios que congeló antes"
                            )
                        } else {
                            fusion_i18n::t!(
                                "chosen by the Master: {name}, after freezing {} lower-priority job(s) there ({})",
                                "elegido por el Master: {name}, tras congelar allí {} trabajo(s) menos prioritarios ({})",
                                victims.len(),
                                victims
                                    .iter()
                                    .map(|id| id.get(..8).unwrap_or(id))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        },
                    )
                }
                None => Choice::Wait(why),
            },
            chosen => chosen,
        };
        match choice {
            Choice::Chosen(node_id, why) => {
                if let (Some(batch_id), Some(sheet)) = (untied, &wanted.sheet) {
                    if tied.insert(batch_id.clone()) {
                        tie_to_sheet(connection, batch_id, sheet)?;
                    }
                }
                connection.execute(
                    "UPDATE jobs SET node_id = ?2, placement = ?3, memory_max_bytes = ?4,
                            cpu_millicores = ?5
                     WHERE job_id = ?1 AND node_id = '' AND state = 'queued'",
                    params![
                        job_id,
                        node_id,
                        why,
                        wanted.memory_max_bytes.map(i64::try_from).transpose()?,
                        wanted.cpu_millicores
                    ],
                )?;
                if let Some((_, left, _)) = batch_id.as_ref().and_then(|id| paces.get_mut(id)) {
                    *left = left.saturating_sub(1);
                }
                if speculative {
                    speculating.insert(node_id.clone());
                }
                reserve(&mut candidates, &node_id, &wanted);
            }
            Choice::Wait(why) if placement.as_deref() != Some(why.as_str()) => {
                connection.execute(
                    "UPDATE jobs SET placement = ?2
                     WHERE job_id = ?1 AND node_id = '' AND state = 'queued'",
                    params![job_id, why],
                )?;
            }
            Choice::Wait(_) => {}
        }
    }
    Ok(())
}

/// How long ago the batch was queued (its first piece).
fn batch_age_ms(connection: &Connection, batch_id: &str, now: i64) -> Result<i64> {
    let first: Option<i64> = connection
        .prepare_cached("SELECT MIN(created_ms) FROM jobs WHERE batch_id = ?1")?
        .query_row([batch_id], |row| row.get(0))?;
    Ok(first.map_or(i64::MAX, |created| now - created))
}

/// Phase 7b: from now on every piece of the batch, its retries and its
/// copies need the same data sheet.
fn tie_to_sheet(connection: &Connection, batch_id: &str, sheet: &str) -> Result<()> {
    connection.execute(
        "UPDATE jobs SET req_sheet = ?2 WHERE batch_id = ?1 AND req_sheet IS NULL",
        params![batch_id, sheet],
    )?;
    Ok(())
}

/// Takes from `node_id` in `candidates` what `wanted` asks for, for the
/// jobs chosen after it.
fn reserve(
    candidates: &mut [crate::assign::Candidate],
    node_id: &str,
    wanted: &crate::assign::Wanted,
) {
    use crate::assign::taken;
    if let Some(worker) = candidates.iter_mut().find(|c| c.node_id == node_id) {
        if let Some(budget) = &worker.jobs {
            worker.used_millicores += taken(
                wanted.cpu_millicores.map(u64::from),
                u64::from(budget.cpu_millicores),
            );
            let memory = taken(wanted.memory_max_bytes, budget.memory_max_bytes);
            worker.used_memory_bytes += memory;
            worker.pending_memory_bytes += memory;
        }
    }
}

/// Alfa 1c: a group whose members all wait held (none still running or
/// waiting out a restart's pause) gets a Worker for each of them, all at
/// once, or none: each waits with the reason, and after its
/// `group_wait_secs` they all fail with it. A member sent with a Worker
/// (`nodes`) fits only there.
// shortcut: a group never freezes or stops lower-priority jobs to make
// room; add that if groups wait behind long low-priority jobs.
// shortcut: group_wait_secs counts from when the group was queued, so a
// group that starts again later may fail at once; count from its restart
// if that bites.
pub(super) fn place_groups(
    connection: &Connection,
    connected: &[String],
    support: impl Fn(&str) -> Option<fusion_proto::v1::JobSupport>,
) -> Result<()> {
    use crate::assign::{Choice, choose};
    let now = now_unix_ms()?;
    let runs = connection
        .prepare_cached(
            "SELECT run_id FROM (SELECT DISTINCT run_id FROM jobs
                                 WHERE group_hold = 1 AND state = 'queued') AS held
             WHERE NOT EXISTS (
                 SELECT 1 FROM jobs WHERE jobs.run_id = held.run_id
                 AND (state IN ('dispatched', 'running')
                      OR (state = 'queued' AND (cancel_requested = 1 OR group_hold != 1
                                                OR COALESCE(not_before_ms, 0) > ?1))))",
        )?
        .query_map([now], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if runs.is_empty() {
        return Ok(());
    }
    let candidates = load_candidates(connection, connected, support)?;
    for run in runs {
        let members = connection
            .prepare_cached(&format!(
                "SELECT {WAITING}, member_name, node_id, placement IS NULL,
                        created_ms + 1000 * group_wait_secs
                 FROM jobs WHERE run_id = ?1 AND state = 'queued' ORDER BY member_name"
            ))?
            .query_map([&run], |row| {
                Ok((
                    waiting_job(row)?,
                    row.get::<_, String>(20)?,
                    row.get::<_, String>(21)?,
                    row.get::<_, bool>(22)?,
                    row.get::<_, Option<i64>>(23)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut trial = candidates.clone();
        let mut chosen = Vec::new();
        let mut short = None;
        for ((job_id, wanted, ..), name, node, pinned, _) in &members {
            let pool = if *pinned {
                trial
                    .iter()
                    .position(|c| &c.node_id == node)
                    .map_or(&[][..], |at| std::slice::from_ref(&trial[at]))
            } else {
                &trial[..]
            };
            match choose(wanted, pool) {
                Choice::Chosen(node_id, why) => {
                    reserve(&mut trial, &node_id, wanted);
                    chosen.push((job_id, node_id, why));
                }
                Choice::Wait(why) => {
                    short = Some(t!(
                        "the group waits until all its {} members fit at once; {name}: {why}",
                        "el grupo espera hasta que quepan a la vez sus {} miembros; {name}: {why}",
                        members.len()
                    ));
                    break;
                }
            }
        }
        let Some(why) = short else {
            let placed = connection.unchecked_transaction()?;
            for (job_id, node_id, why) in chosen {
                placed.execute(
                    "UPDATE jobs SET node_id = ?2, group_hold = 0,
                            placement = CASE WHEN placement IS NULL THEN NULL ELSE ?3 END,
                            message = CASE WHEN message LIKE 'the group waits%'
                                                OR message LIKE 'el grupo espera%' THEN NULL
                                           ELSE message END
                     WHERE job_id = ?1 AND state = 'queued' AND group_hold = 1",
                    params![job_id, node_id, why],
                )?;
            }
            placed.commit()?;
            continue;
        };
        let deadline = members.iter().filter_map(|member| member.4).min();
        if deadline.is_some_and(|deadline| now >= deadline) {
            connection.execute(
                "UPDATE jobs SET state = 'failed', finished_ms = ?2, message = ?3
                 WHERE run_id = ?1 AND state = 'queued'",
                params![
                    run,
                    now,
                    t!("no room in time: {why}", "sin sitio a tiempo: {why}")
                ],
            )?;
            continue;
        }
        // The reason goes where `service run` reads it; a member sent with
        // a Worker keeps no placement (that marks it pinned).
        connection.execute(
            "UPDATE jobs SET
                 placement = CASE WHEN placement IS NULL THEN NULL ELSE ?2 END,
                 message = CASE WHEN placement IS NULL
                                 AND (message IS NULL OR message LIKE 'the group waits%'
                                      OR message LIKE 'el grupo espera%')
                                THEN ?2 ELSE message END
             WHERE run_id = ?1 AND state = 'queued' AND group_hold = 1
               AND COALESCE(placement, message, '') != ?2",
            params![run, why],
        )?;
    }
    Ok(())
}

/// A batch's pace: each usable Worker's seconds per piece in it (the mean
/// of its completed pieces, or at least how long its piece has run, or ran
/// before it was cancelled) and the seconds its running piece still needs,
/// and its pieces not given to a Worker yet. A
/// piece that failed says nothing: a Worker whose program breaks at once
/// must not look like the fastest. A Worker with no piece measured yet is
/// guessed against one that has, or against all when none has (the scale
/// does not matter to [`crate::assign::too_slow`]), so a slow one gets no
/// piece of the first round either: from the type's last batches (see
/// [`type_factors`]), else from its benchmark (`single_mops`), which can
/// be far off (2.7 times slower where xz took 1.6).
pub(super) fn batch_pace(
    connection: &Connection,
    batch_id: &str,
    candidates: &[crate::assign::Candidate],
    wanted: &crate::assign::Wanted,
) -> Result<BatchPace> {
    let able: Vec<_> = candidates
        .iter()
        .filter(|c| crate::assign::able(wanted, c))
        .collect();
    let slots = |node: &str| {
        able.iter()
            .find(|c| c.node_id == node)
            .map_or(1.0, |c| crate::assign::slots(wanted, c))
    };
    let now = now_unix_ms()?;
    let rows = connection
        .prepare_cached(
            "SELECT node_id,
                    AVG(CASE WHEN state = 'completed' THEN finished_ms - started_ms END),
                    MAX(CASE WHEN state = 'running' THEN ?2 - started_ms
                             WHEN state = 'cancelled' THEN finished_ms - started_ms END),
                    MAX(CASE WHEN state = 'running' THEN ?2 - started_ms END)
             FROM jobs WHERE batch_id = ?1 AND node_id != '' AND started_ms IS NOT NULL
             GROUP BY node_id",
        )?
        .query_map(params![batch_id, now], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<f64>>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let ran = |node: &str| rows.iter().find(|row| row.0 == node);
    let mut factors = HashMap::new();
    if able
        .iter()
        .any(|c| ran(&c.node_id).is_none_or(|row| row.1.is_none()))
    {
        let nodes: Vec<&str> = able.iter().map(|c| c.node_id.as_str()).collect();
        factors = type_factors(connection, &wanted.job_type, batch_id, &nodes)?;
        if factors.len() < 2 {
            factors = crate::dashboard::benchmark_speeds(connection, "single_mops")?
                .into_iter()
                .map(|(node, speed)| (node, 1.0 / speed))
                .collect();
        }
    }
    // Seconds of a piece per unit of factor, from a Worker that completed
    // one. Before any has, only the estimates count, at any scale
    // (too_slow does not mind): how long a piece has run says little then,
    // and made the last Worker to start look the fastest.
    let scale = rows
        .iter()
        .find_map(|(node, mean, _, _)| Some(mean.as_ref()? / 1000.0 / factors.get(node)?));
    let real = rows.iter().any(|row| row.1.is_some());
    let mut seconds = Vec::new();
    for c in &able {
        let node = c.node_id.as_str();
        let (mean, ran_ms, now_running) =
            ran(node).map_or((None, 0, None), |row| (row.1, row.2.unwrap_or(0), row.3));
        let ran_secs = ran_ms as f64 / 1000.0;
        let guess = factors.get(node).and_then(|factor| match (scale, real) {
            (Some(scale), _) => Some(scale * factor),
            (None, false) => Some(*factor),
            (None, true) => None,
        });
        // One that ran nothing of the batch must first get its files. Only
        // in seconds: before a piece completes, the scale is unknown.
        // shortcut: the first round ignores it (the Workers where files
        // arrive first are preferred); count it if that misleads.
        let fetch = if ran(node).is_none() && real {
            crate::assign::arrival(wanted, c).unwrap_or(0.0)
        } else {
            0.0
        };
        let secs = match (mean, guess) {
            (Some(mean), _) => (mean / 1000.0).max(ran_secs),
            (None, Some(guess)) if real => guess.max(ran_secs) + fetch,
            (None, Some(guess)) => guess,
            (None, None) if real && ran_ms > 0 => ran_secs,
            _ => continue,
        };
        let left = match now_running {
            Some(run) if real => (secs - run as f64 / 1000.0).max(0.0),
            _ => 0.0,
        };
        seconds.push((node.to_owned(), secs, left, slots(node)));
    }
    let left: i64 = connection.query_row(
        "SELECT COUNT(*) FROM jobs WHERE batch_id = ?1 AND state = 'queued' AND node_id = ''
              AND cancel_requested = 0",
        [batch_id],
        |row| row.get(0),
    )?;
    // Before a piece completes, how long one takes is unknown, so a long
    // transfer cannot be weighed: a Worker whose files take over a second
    // longer to arrive than on the soonest one (X9: below about 1 s a piece
    // does not pay on another Worker) waits for that first measure.
    let mut fetching = Vec::new();
    if !real {
        let arrivals: Vec<(&str, f64)> = able
            .iter()
            .filter_map(|c| Some((c.node_id.as_str(), crate::assign::arrival(wanted, c)?)))
            .collect();
        if let Some(soonest) = arrivals.iter().map(|(_, secs)| *secs).reduce(f64::min) {
            for (node, secs) in arrivals {
                if ran(node).is_none() && secs > soonest + 1.0 {
                    fetching.push((node.to_owned(), secs));
                }
            }
        }
    }
    Ok((seconds, u64::try_from(left).unwrap_or(0), fetching))
}

/// A batch's pace (see [`batch_pace`]), its pieces not given yet, and the
/// Workers that wait for its first measure because their files would take
/// long to arrive (with those seconds).
type BatchPace = (Vec<crate::assign::Pace>, u64, Vec<(String, f64)>);

/// The input files of the last 200 jobs `node` completed: it likely still
/// has them in its cache (which keeps the most recent 5 GiB at most); if
/// not, it fetches them again, only slower. One question per Worker: one
/// per file made a small job wait 25 s behind one with 2000 files.
pub(super) fn recent_files(connection: &Connection, node: &str) -> Result<HashSet<String>> {
    let lists = connection
        .prepare_cached(
            "SELECT DISTINCT inputs_json FROM (
                 SELECT inputs_json FROM jobs WHERE node_id = ?1 AND state = 'completed'
                 ORDER BY rowid DESC LIMIT 200)
             WHERE inputs_json IS NOT NULL",
        )?
        .query_map([node], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut files = HashSet::new();
    for list in lists {
        // Only a preference: a list that cannot be read counts as none.
        let entries: Vec<artifact::Entry> = serde_json::from_str(&list).unwrap_or_default();
        files.extend(entries.into_iter().map(|entry| entry.sha256));
    }
    Ok(files)
}

/// How long each of `nodes` takes on a piece of `job_type`, relative to
/// the one in the most of its type's last batches (1.0): the mean ratio of
/// their seconds per piece in the batches both ran. Pieces of one type
/// differ from batch to batch, so only Workers in one batch are compared.
/// Empty or with one Worker when there is too little history.
pub(super) fn type_factors(
    connection: &Connection,
    job_type: &str,
    batch_id: &str,
    nodes: &[&str],
) -> Result<HashMap<String, f64>> {
    let mut batches: HashMap<String, HashMap<String, f64>> = HashMap::new();
    let rows = connection
        .prepare_cached(
            "SELECT batch_id, node_id, finished_ms - started_ms FROM jobs
             WHERE job_type = ?1 AND batch_id IS NOT NULL AND state = 'completed'
                   AND batch_id != ?2 AND copy_of IS NULL AND started_ms IS NOT NULL
             ORDER BY finished_ms DESC LIMIT 500",
        )?
        .query_map(params![job_type, batch_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, f64>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut sums: HashMap<(String, String), (f64, f64)> = HashMap::new();
    for (batch, node, ms) in rows {
        if nodes.contains(&node.as_str()) && ms > 0.0 {
            let sum = sums.entry((batch, node)).or_default();
            *sum = (sum.0 + ms, sum.1 + 1.0);
        }
    }
    for ((batch, node), (ms, count)) in sums {
        batches.entry(batch).or_default().insert(node, ms / count);
    }
    let Some(pivot) = nodes
        .iter()
        .max_by_key(|node| batches.values().filter(|b| b.contains_key(**node)).count())
    else {
        return Ok(HashMap::new());
    };
    let mut factors = HashMap::new();
    for node in nodes {
        let ratios: Vec<f64> = batches
            .values()
            .filter_map(|b| Some(b.get(*node)? / b.get(*pivot)?))
            .collect();
        if !ratios.is_empty() {
            factors.insert(
                (*node).to_owned(),
                ratios.iter().sum::<f64>() / ratios.len() as f64,
            );
        }
    }
    Ok(factors)
}

/// How long a Worker may be gone before a piece it was sent, and never said
/// it started, is copied: a network that blinks brings it back sooner.
const VANISHED_MS: i64 = 15_000;

/// A batch piece that runs much longer than the batch's others (twice
/// the mean of those with as many CPUs) once nothing of its batch waits: a copy is queued, for
/// another Worker, and the first of the two to complete counts. So one
/// slow or vanished Worker does not hold the whole batch back. Never for a
/// piece sent with --node (placement NULL): it stays where it was sent.
///
/// One sent to a Worker that vanished before telling that it started has no
/// time of its own: what counts is how long that Worker has been silent.
pub(super) fn copy_slow_pieces(connection: &Connection, connected: &[String]) -> Result<()> {
    let now = now_unix_ms()?;
    let held_back = "piece.batch_id IS NOT NULL AND piece.copy_of IS NULL
               AND piece.cancel_requested = 0
               AND piece.placement IS NOT NULL
               AND COALESCE(piece.not_idempotent, 0) = 0
               AND NOT EXISTS (SELECT 1 FROM jobs AS twin WHERE twin.copy_of = piece.job_id)
               AND NOT EXISTS (SELECT 1 FROM jobs AS other
                               WHERE other.batch_id = piece.batch_id AND other.state = 'queued')";
    let slow = connection
        .prepare_cached(&format!(
            "SELECT piece.job_id, ?1 - piece.started_ms,
                    (SELECT AVG(done.finished_ms - done.started_ms) FROM jobs AS done
                     WHERE done.batch_id = piece.batch_id AND done.state = 'completed'
                       AND done.cpu_millicores IS piece.cpu_millicores),
                    (SELECT AVG(done.finished_ms - done.started_ms) FROM jobs AS done
                     WHERE done.batch_id = piece.batch_id AND done.state = 'completed')
             FROM jobs AS piece WHERE piece.state = 'running' AND {held_back}"
        ))?
        .query_map([now], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<f64>>(2)?,
                row.get::<_, Option<f64>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let vanished = connection
        .prepare_cached(&format!(
            "SELECT piece.job_id, ?1 - nodes.last_seen_ms
             FROM jobs AS piece JOIN nodes ON nodes.node_id = piece.node_id
             WHERE piece.state = 'dispatched' AND {held_back}
               AND nodes.last_seen_ms < ?1 - ?2
               AND piece.node_id NOT IN (SELECT value FROM json_each(?3))"
        ))?
        .query_map(
            params![now, VANISHED_MS, serde_json::to_string(connected)?],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let slow = slow.into_iter().filter_map(|(job_id, running_ms, alike_ms, any_ms)| {
        // The first piece with `auto` has the whole Worker and the others
        // share it: more than twice that one is still normal.
        let (mean_ms, times) = match alike_ms {
            Some(alike_ms) => (alike_ms, 2.0),
            None => (any_ms?, 5.0),
        };
        ((running_ms as f64) > times * mean_ms.max(500.0)).then(|| {
            let why = t!(
                "running for {:.0} s, more than {times:.0} times the {:.1} s of this batch's other pieces",
                "lleva {:.0} s, más de {times:.0} veces los {:.1} s de las otras piezas del lote",
                running_ms as f64 / 1000.0,
                mean_ms / 1000.0
            );
            (job_id, why)
        })
    });
    let vanished = vanished.into_iter().map(|(job_id, silent_ms)| {
        let why = t!(
            "sent to a Worker that never said it started and has been gone for {:.0} s",
            "enviado a un Worker que no llegó a decir que empezara y que lleva {:.0} s sin conexión",
            silent_ms as f64 / 1000.0
        );
        (job_id, why)
    });
    for (job_id, why) in slow.chain(vanished) {
        let copy_id = uuid::Uuid::new_v4().to_string();
        // It may have ended since it was looked at: nothing would stop its
        // copy then.
        let copied = connection.execute(
            &format!(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   max_attempts, created_ms, memory_max_bytes, cpu_millicores,
                                   pids_max, req_min_cpus, req_min_memory_bytes,
                                   req_architectures, timeout_default, placement, priority,
                                   retry_on, inputs_json, batch_id, batch_first, batch_last,
                                   req_type_version, req_sheet, batch_pieces, auto_limits,
                                   copy_of)
                 SELECT ?2, '', job_type, args_json, timeout_secs, 'queued', 1, ?3,
                        memory_max_bytes, cpu_millicores, pids_max, req_min_cpus,
                        req_min_memory_bytes, req_architectures, timeout_default, '{CHOOSING}',
                        priority, retry_on, inputs_json, batch_id, batch_first, batch_last,
                        req_type_version, req_sheet, batch_pieces, auto_limits & 3, job_id
                 FROM jobs WHERE job_id = ?1 AND state IN {ACTIVE_STATES}"
            ),
            params![job_id, copy_id, now],
        )?;
        if copied == 0 {
            continue;
        }
        append_system_log(
            connection,
            &job_id,
            &t!(
                "{why}: copy {} queued for another Worker; the first of the two to complete counts",
                "{why}: copia {} en cola para otro Worker; cuenta la primera de las dos que termine",
                copy_id.get(..8).unwrap_or(&copy_id)
            ),
        )?;
    }
    Ok(())
}

/// A batch piece completed: its other run (the copy, or the job it
/// copies) is no longer needed.
pub(super) fn cancel_twins(connection: &Connection, job_id: &str) -> Result<()> {
    let now = now_unix_ms()?;
    let short = job_id.get(..8).unwrap_or(job_id);
    let twins = connection
        .prepare_cached(&format!(
            "SELECT twin.job_id FROM jobs AS done JOIN jobs AS twin
                   ON twin.batch_id = done.batch_id AND twin.batch_first = done.batch_first
                  AND twin.job_id != done.job_id
                 WHERE done.job_id = ?1 AND twin.cancel_requested = 0
                   AND (twin.state = 'queued' OR twin.state IN {ACTIVE_STATES})"
        ))?
        .query_map([job_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for twin in twins {
        let message = t!(
            "not needed: {short} completed this piece first",
            "no hace falta: {short} terminó antes esta pieza"
        );
        connection.execute(
            "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, finished_ms = ?2,
                    message = ?3
             WHERE job_id = ?1 AND state = 'queued'",
            params![twin, now, message],
        )?;
        connection.execute(
            &format!(
                "UPDATE jobs SET cancel_requested = 1, preempted = 0
                 WHERE job_id = ?1 AND state IN {ACTIVE_STATES}"
            ),
            [&twin],
        )?;
        append_system_log(connection, &twin, &message)?;
    }
    Ok(())
}

/// The connected Workers as [`crate::assign`] sees them: their budget,
/// what their jobs take and their running jobs.
pub(super) fn load_candidates(
    connection: &Connection,
    connected: &[String],
    support: impl Fn(&str) -> Option<fusion_proto::v1::JobSupport>,
) -> Result<Vec<crate::assign::Candidate>> {
    use crate::assign::{Candidate, Running, taken};
    let mut candidates = Vec::new();
    for node_id in connected {
        if is_revoked(connection, node_id)? {
            continue;
        }
        let (name, hardware, drained, paused, download, busy): (
            String,
            Option<String>,
            bool,
            bool,
            Option<f64>,
            bool,
        ) = connection.query_row(
            "SELECT node_name, capabilities_json, drained, paused, download_bps, busy FROM nodes
             WHERE node_id = ?1",
            [node_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )?;
        let jobs = support(node_id);
        // What its jobs in flight (or already given to it) take. One that is
        // not to start yet takes nothing until its time.
        let (mut used_millicores, mut used_memory_bytes, mut pending_memory_bytes) = (0, 0, 0);
        if let Some(budget) = &jobs {
            let mut taking = connection.prepare_cached(
                "SELECT cpu_millicores, memory_max_bytes, state != 'running' FROM jobs
                 WHERE node_id = ?1 AND state IN ('queued', 'dispatched', 'running')
                   AND COALESCE(group_hold, 0) = 0
                   AND NOT (state = 'queued' AND COALESCE(not_before_ms, 0) > ?2)",
            )?;
            let rows = taking.query_map(params![node_id, now_unix_ms()?], |row| {
                Ok((
                    row.get::<_, Option<u32>>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            })?;
            for row in rows {
                let (cpu, memory, pending) = row?;
                used_millicores += taken(cpu.map(u64::from), u64::from(budget.cpu_millicores));
                let memory = taken(
                    memory.and_then(|value| u64::try_from(value).ok()),
                    budget.memory_max_bytes,
                );
                used_memory_bytes += memory;
                if pending {
                    pending_memory_bytes += memory;
                }
            }
        }
        let running = connection
            .prepare_cached(
                "SELECT job_id, COALESCE(priority, 0), cpu_millicores, COALESCE(freeze_wanted, 0),
                        memory_max_bytes, COALESCE(not_idempotent, 0) = 0 AND placement IS NOT NULL,
                        COALESCE(preempted, 0)
                 FROM jobs WHERE node_id = ?1 AND state = 'running'
                      AND (cancel_requested = 0 OR COALESCE(preempted, 0) = 1)
                 ORDER BY started_ms DESC",
            )?
            .query_map([node_id], |row| {
                Ok(Running {
                    job_id: row.get(0)?,
                    priority: row.get(1)?,
                    millicores: taken(
                        row.get::<_, Option<u32>>(2)?.map(u64::from),
                        jobs.as_ref()
                            .map_or(0, |budget| u64::from(budget.cpu_millicores)),
                    ),
                    frozen: row.get(3)?,
                    memory: taken(
                        row.get::<_, Option<i64>>(4)?
                            .and_then(|value| u64::try_from(value).ok()),
                        jobs.as_ref().map_or(0, |budget| budget.memory_max_bytes),
                    ),
                    stoppable: row.get(5)?,
                    stopping: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        candidates.push(Candidate {
            running,
            node_id: node_id.clone(),
            name,
            jobs,
            hardware: hardware.and_then(|json| serde_json::from_str(&json).ok()),
            used_millicores,
            used_memory_bytes,
            pending_memory_bytes,
            held: crate::hold_reason(drained, paused, busy),
            download_bytes_per_sec: download,
        });
    }
    Ok(candidates)
}

/// Phase 5d (P2): marks `victims` to be frozen for `job_id` (the next
/// dispatch sends it), here and in `candidates`.
pub(super) fn freeze_for(
    connection: &Connection,
    job_id: &str,
    victims: &[String],
    candidates: &mut [crate::assign::Candidate],
) -> Result<()> {
    for victim in victims {
        // A speculative job is cancelled instead: that frees its memory too.
        let cancelled = connection.execute(
            &format!(
                "UPDATE jobs SET cancel_requested = 1, preempted = 0
                 WHERE job_id = ?1 AND priority = {SPECULATIVE} AND cancel_requested = 0"
            ),
            [victim],
        )? == 1;
        if !cancelled {
            connection.execute(
                "UPDATE jobs SET freeze_wanted = 1 WHERE job_id = ?1",
                [victim],
            )?;
        }
        append_system_log(
            connection,
            victim,
            &if cancelled {
                t!(
                    "speculative: cancelled to make room for job {job_id}",
                    "especulativo: cancelado para dejar sitio al trabajo {job_id}"
                )
            } else {
                t!(
                    "frozen to make room for higher-priority job {job_id}",
                    "congelado para dejar sitio al trabajo {job_id}, de más prioridad"
                )
            },
        )?;
        for worker in candidates.iter_mut() {
            if let Some(running) = worker.running.iter_mut().find(|r| &r.job_id == victim) {
                // Still counted as taken, as on the next load: only jobs
                // above its priority may use its room.
                running.frozen = true;
            }
        }
    }
    Ok(())
}

/// Phase 5d (P2) on a Worker that cannot freeze: asks it to stop `victims`
/// for `job_id`; each is queued again when it has stopped (see [`requeue`]).
fn stop_for(
    connection: &Connection,
    job_id: &str,
    victims: &[String],
    candidates: &mut [crate::assign::Candidate],
) -> Result<()> {
    for victim in victims {
        let changed = connection.execute(
            &format!(
                "UPDATE jobs SET cancel_requested = 1,
                        preempted = CASE WHEN priority = {SPECULATIVE} THEN 0 ELSE 1 END
                 WHERE job_id = ?1 AND cancel_requested = 0 AND state IN {ACTIVE_STATES}"
            ),
            [victim],
        )?;
        if changed == 1 {
            append_system_log(
                connection,
                victim,
                &t!(
                    "stopped to make room for higher-priority job {job_id}; it will be queued again",
                    "parado para dejar sitio al trabajo {job_id}, de más prioridad; volverá a la cola"
                ),
            )?;
        }
        for worker in candidates.iter_mut() {
            if let Some(running) = worker.running.iter_mut().find(|r| &r.job_id == victim) {
                running.stopping = true;
            }
        }
    }
    Ok(())
}

/// Phase 5d (P2): thaws the frozen jobs that fit again in their Worker's
/// budget. Runs before placing waiting jobs, which count frozen jobs as
/// taken, so only a higher-priority job can take their room meanwhile.
pub(super) fn thaw_frozen(
    connection: &Connection,
    connected: &[String],
    support: impl Fn(&str) -> Option<fusion_proto::v1::JobSupport>,
) -> Result<()> {
    let any: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE freeze_wanted = 1 AND state = 'running')",
        [],
        |row| row.get(0),
    )?;
    if !any {
        return Ok(());
    }
    for worker in load_candidates(connection, connected, support)? {
        for job_id in crate::assign::thaw(&worker) {
            connection.execute(
                "UPDATE jobs SET freeze_wanted = 0 WHERE job_id = ?1",
                [&job_id],
            )?;
            append_system_log(
                connection,
                &job_id,
                &t!(
                    "thawed: there is room for it again",
                    "descongelado: vuelve a haber sitio para él"
                ),
            )?;
        }
    }
    Ok(())
}

/// Phase 5c: the nodes that take no new work, and why. `busy_too`: also
/// those busy for their owner (Aplicaciones C), which take nothing new but
/// keep everything they run, service members too.
pub(super) fn held_nodes(
    connection: &Connection,
    busy_too: bool,
) -> Result<HashMap<String, String>> {
    Ok(connection
        .prepare_cached(
            "SELECT node_id, drained, paused, busy AND ?1 FROM nodes
             WHERE drained = 1 OR paused = 1 OR (busy = 1 AND ?1)",
        )?
        .query_map([busy_too], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, bool>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, bool>(3)?,
            ))
        })?
        .filter_map(|row| match row {
            Ok((node_id, drained, paused, busy)) => {
                crate::hold_reason(drained, paused, busy).map(|why| Ok((node_id, why)))
            }
            Err(error) => Some(Err(error)),
        })
        .collect::<rusqlite::Result<_>>()?)
}

/// A `--node` piece whose Worker has another sheet now is looked at again
/// after this long.
const OTHER_SHEET_WAIT_MS: i64 = 30_000;

/// Phase 7b: each job goes with the data sheet its Worker must have (it
/// refuses it if that changed meanwhile). A batch sent with `--node`, whose
/// Worker the Master does not choose, is tied here to the one it has; a
/// piece whose batch uses another goes back to the queue as if never sent.
pub(super) fn keep_to_sheet(
    connection: &Connection,
    commands: &mut Vec<MasterJobCommand>,
    types: &[fusion_proto::v1::JobTypeInfo],
) -> Result<()> {
    let mut held = Vec::new();
    for command in commands.iter_mut() {
        let Some(Command::Submit(submit)) = &mut command.command else {
            continue;
        };
        let Some(kind) = types.iter().find(|kind| kind.name == submit.job_type) else {
            continue;
        };
        submit.sheet.clone_from(&kind.sheet);
        let (batch_id, sheet): (Option<String>, Option<String>) = connection.query_row(
            "SELECT batch_id, req_sheet FROM jobs WHERE job_id = ?1",
            [&submit.job_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let Some(batch_id) = batch_id else { continue };
        let Some(sheet) = sheet else {
            // The Blender adapter does not tie a render (see batch_sheet).
            if !kind.sheet.is_empty() || kind.name != fusion_build::blender::RENDER_TYPE {
                tie_to_sheet(connection, &batch_id, &kind.sheet)?;
            }
            continue;
        };
        let Some(why) = crate::assign::other_sheet(&sheet, kind) else {
            continue;
        };
        let job_id = submit.job_id.clone();
        unsend(connection, std::slice::from_ref(command))?;
        connection.execute(
            "UPDATE jobs SET message = ?2, not_before_ms = ?3
             WHERE job_id = ?1 AND state = 'queued' AND placement IS NULL",
            params![job_id, why, now_unix_ms()? + OTHER_SHEET_WAIT_MS],
        )?;
        connection.execute(
            "UPDATE jobs SET node_id = '', placement = ?2
             WHERE job_id = ?1 AND state = 'queued' AND placement IS NOT NULL",
            params![job_id, CHOOSING],
        )?;
        held.push(job_id);
    }
    commands.retain(|command| {
        !matches!(&command.command, Some(Command::Submit(submit)) if held.contains(&submit.job_id))
    });
    Ok(())
}

/// As for a Worker from before the attempt ids: the tests that need them
/// ask for that protocol.
#[cfg(test)]
pub(super) fn collect_commands(
    connection: &Connection,
    node_id: &str,
    session: &str,
) -> Result<Vec<MasterJobCommand>> {
    collect_commands_for(connection, node_id, session, protocol::NETWORKS, false)
}

/// After [`use_results`] on a paused node: the jobs it did not serve go
/// back to the queue as if never sent.
pub(super) fn requeue_if_paused(
    connection: &Connection,
    node_id: &str,
    commands: &mut Vec<MasterJobCommand>,
) -> Result<()> {
    let paused: bool = connection
        .query_row(
            "SELECT paused OR busy FROM nodes WHERE node_id = ?1",
            [node_id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(false);
    if !paused {
        return Ok(());
    }
    let (submits, kept): (Vec<_>, Vec<_>) = commands
        .drain(..)
        .partition(|command| matches!(command.command, Some(Command::Submit(_))));
    unsend(connection, &submits)?;
    *commands = kept;
    Ok(())
}

/// Takes back collected commands that were not sent: jobs go back to the
/// queue as if never sent, cancels and freezes are collected again.
pub(super) fn unsend(connection: &Connection, commands: &[MasterJobCommand]) -> Result<()> {
    for command in commands {
        match &command.command {
            // Cancelled meanwhile: nobody would take it from the queue.
            Some(Command::Submit(submit)) => connection.execute(
                "UPDATE jobs SET dispatch_session = NULL, attempts = attempts - 1,
                        state = iif(cancel_requested = 1, 'cancelled', 'queued'),
                        finished_ms = iif(cancel_requested = 1, ?2, finished_ms),
                        message = iif(cancel_requested = 1, 'cancelled before it started', message)
                 WHERE job_id = ?1 AND state = 'dispatched'",
                params![submit.job_id, now_unix_ms()?],
            )?,
            Some(Command::Cancel(cancel)) => connection.execute(
                "UPDATE jobs SET cancel_sent = 0 WHERE job_id = ?1",
                [&cancel.job_id],
            )?,
            Some(Command::Freeze(freeze)) => connection.execute(
                "UPDATE jobs SET freeze_sent = ?2 WHERE job_id = ?1",
                params![freeze.job_id, !freeze.frozen],
            )?,
            _ => 0,
        };
    }
    Ok(())
}

/// `protocol`: what the node negotiated; jobs with files wait for one
/// that speaks [`protocol::ARTIFACTS`]. `paused_too`: also take jobs of
/// a paused node (see [`requeue_if_paused`]).
pub(super) fn collect_commands_for(
    connection: &Connection,
    node_id: &str,
    session: &str,
    protocol: u32,
    paused_too: bool,
) -> Result<Vec<MasterJobCommand>> {
    let mut commands = Vec::new();
    let files = protocol >= protocol::ARTIFACTS;
    if !files {
        // Sent with --node to a Worker too old for files: say why it waits.
        connection.execute(
            "UPDATE jobs SET message = ?2 WHERE node_id = ?1 AND state = 'queued'
             AND inputs_json IS NOT NULL AND message IS NULL",
            params![
                node_id,
                "waiting: this Worker's Fusion is too old for job files (it needs protocol 7)"
            ],
        )?;
    }
    let networks = protocol >= protocol::NETWORKS;
    if !networks {
        connection.execute(
            "UPDATE jobs SET message = ?2 WHERE node_id = ?1 AND state = 'queued'
             AND run_id IS NOT NULL AND message IS NULL",
            params![
                node_id,
                "waiting: this Worker's Fusion is too old for private networks (it needs protocol 8)"
            ],
        )?;
    }
    let mut queued = connection.prepare_cached(
        "SELECT job_id, job_type, args_json, timeout_secs, memory_max_bytes, cpu_millicores,
                pids_max, req_min_cpus, req_min_memory_bytes, req_architectures,
                COALESCE(timeout_default, 0), inputs_json, run_id, net_address,
                member_name, wait_ports
         FROM jobs WHERE node_id = ?1 AND state = 'queued' AND cancel_requested = 0
              AND COALESCE(not_before_ms, 0) <= ?2 AND (?3 OR inputs_json IS NULL)
              AND (?4 OR run_id IS NULL) AND wait_members IS NULL
              AND COALESCE(group_hold, 0) = 0
              AND NOT EXISTS (SELECT 1 FROM nodes WHERE nodes.node_id = ?1
                              AND (drained = 1 OR ((paused = 1 OR busy = 1) AND NOT ?5)))
         ORDER BY COALESCE(priority, 0) DESC, created_ms LIMIT 16",
    )?;
    let jobs = queued
        .query_map(
            params![node_id, now_unix_ms()?, files, networks, paused_too],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<u32>>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                    JobRequirements {
                        min_logical_cpus: row.get(7)?,
                        min_available_memory_bytes: row
                            .get::<_, Option<i64>>(8)?
                            .and_then(|value| u64::try_from(value).ok()),
                        architectures: row
                            .get::<_, Option<String>>(9)?
                            .map(|value| {
                                value
                                    .split(',')
                                    .filter(|name| !name.is_empty())
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default(),
                    },
                    row.get::<_, bool>(10)?,
                    row.get::<_, Option<String>>(11)?,
                    row.get::<_, Option<String>>(12)?.unwrap_or_default(),
                    row.get::<_, Option<String>>(13)?.unwrap_or_default(),
                    row.get::<_, Option<String>>(14)?.unwrap_or_default(),
                    row.get::<_, Option<String>>(15)?.unwrap_or_default(),
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (
        job_id,
        job_type,
        args_json,
        timeout_secs,
        memory,
        cpu,
        pids,
        requirements,
        timeout_default,
        inputs_json,
        run_id,
        net_address,
        member_name,
        wait_ports,
    ) in jobs
    {
        let inputs: Vec<artifact::Entry> = match &inputs_json {
            Some(json) => serde_json::from_str(json).context("stored job files")?,
            None => Vec::new(),
        };
        let attempt_id = (protocol >= protocol::ATTEMPTS).then(|| uuid::Uuid::new_v4().to_string());
        // An earlier run's result key says nothing of this one: another
        // node may have another program. `use_results` sets it again.
        let changed = connection.execute(
            "UPDATE jobs SET state = 'dispatched', dispatch_session = ?2, attempts = attempts + 1,
                    attempt_id = ?3,
                    result_key = NULL, result_program = NULL, result_comparator = NULL,
                    cancel_sent = 0, freeze_wanted = 0, freeze_sent = 0,
                    message = CASE WHEN message LIKE 'waiting: %' OR message LIKE 'esperando: %'
                                        OR message LIKE 'F14: %'
                                   THEN NULL ELSE message END
             WHERE job_id = ?1 AND state = 'queued' AND cancel_requested = 0",
            params![job_id, session, attempt_id],
        )?;
        if changed != 1 {
            continue;
        }
        let hosts = if run_id.is_empty() {
            Vec::new()
        } else {
            run_hosts(connection, &run_id)?
        };
        commands.push(MasterJobCommand {
            command: Some(Command::Submit(JobSubmit {
                job_id,
                job_type,
                args: serde_json::from_str(&args_json).context("stored job arguments")?,
                timeout_secs: u64::try_from(timeout_secs).unwrap_or(DEFAULT_TIMEOUT_SECS),
                limits: Some(JobLimits {
                    cpu_millicores: cpu,
                    memory_max_bytes: memory.and_then(|value| u64::try_from(value).ok()),
                    pids_max: pids.and_then(|value| u64::try_from(value).ok()),
                }),
                requirements: Some(requirements),
                compile: None,
                timeout_default,
                inputs: inputs.into_iter().map(to_proto).collect(),
                run_id,
                net_address,
                member_name,
                hosts,
                wait_for: wait_ports.split_whitespace().map(str::to_owned).collect(),
                attempt_id: attempt_id.unwrap_or_default(),
                sheet: String::new(),
                environment: String::new(),
            })),
        });
    }

    let mut cancels = connection.prepare_cached(&format!(
        "SELECT job_id, COALESCE(preempted, 0),
                EXISTS (SELECT 1 FROM jobs AS twin WHERE twin.batch_id = jobs.batch_id
                        AND twin.batch_first = jobs.batch_first AND twin.job_id != jobs.job_id
                        AND twin.state = 'completed'),
                member_name IS NOT NULL, COALESCE(priority, 0) = {SPECULATIVE}
         FROM jobs WHERE dispatch_session = ?1
         AND cancel_requested = 1 AND cancel_sent = 0 AND state IN {ACTIVE_STATES}"
    ))?;
    let job_ids = cancels
        .query_map([session], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, bool>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, bool>(3)?,
                row.get::<_, bool>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (job_id, preempted, twin_done, member, speculative) in job_ids {
        connection.execute(
            "UPDATE jobs SET cancel_sent = 1 WHERE job_id = ?1",
            [&job_id],
        )?;
        commands.push(MasterJobCommand {
            command: Some(Command::Cancel(JobCancel {
                job_id,
                attempt_id: String::new(),
                reason: if preempted && member {
                    // Moved off a held Worker, or stopped with its group.
                    fusion_i18n::t!("stopped to be queued again", "parado para volver a la cola")
                } else if preempted {
                    fusion_i18n::t!(
                        "stopped for a higher-priority job",
                        "parado para dejar sitio a un trabajo más prioritario"
                    )
                } else if twin_done {
                    fusion_i18n::t!(
                        "not needed: another run of this piece completed first",
                        "no hace falta: otra ejecución de este trozo terminó antes"
                    )
                } else if speculative {
                    fusion_i18n::t!(
                        "speculative: no longer useful, or its room is needed",
                        "especulativo: ya no sirve, o hace falta su sitio"
                    )
                } else {
                    fusion_i18n::t!("cancelled by the user", "cancelado por el usuario")
                },
            })),
        });
    }

    let mut freezes = connection.prepare_cached(
        "SELECT job_id, COALESCE(freeze_wanted, 0) FROM jobs
         WHERE dispatch_session = ?1 AND state = 'running' AND cancel_requested = 0
           AND COALESCE(freeze_wanted, 0) != COALESCE(freeze_sent, 0)",
    )?;
    let changes = freezes
        .query_map([session], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (job_id, frozen) in changes {
        connection.execute(
            "UPDATE jobs SET freeze_sent = ?2 WHERE job_id = ?1",
            params![job_id, frozen],
        )?;
        commands.push(MasterJobCommand {
            command: Some(Command::Freeze(JobFreeze { job_id, frozen })),
        });
    }
    Ok(commands)
}
