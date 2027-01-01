//! What the Workers tell of their jobs, and what happens when they go.

use super::*;

const MAX_LOG_BYTES_PER_JOB: i64 = 8 * 1024 * 1024;

const MAX_PROGRESS_CHUNK: usize = 64 * 1024;

/// How long the jobs of a Worker that disconnected stay theirs (protocol 4):
/// it keeps running them for 120 s and tells which it still has when it
/// reconnects. A little longer here, so a Worker that comes back at the
/// last moment still finds them.
const RESUME_GRACE: Duration = Duration::from_secs(150);

/// Alfa 1c: how long a group member waits for its Worker to come back. Its
/// group cannot go on without it (an MPI program would hang), so it is
/// given up sooner, which stops or starts again the whole group.
const GROUP_GRACE: Duration = Duration::from_secs(15);

/// The jobs [`GROUP_GRACE`] is for (SQL).
pub(super) const GROUP_MEMBERS: &str = "group_hold IS NOT NULL";

/// Most job IDs taken from one `JobResume`.
const MAX_RESUMED_JOBS: usize = 1024;

/// Longest wait before retrying a job that failed.
const MAX_RETRY_WAIT_MS: i64 = 60_000;

#[derive(Clone)]
pub struct JobApi {
    pub data_dir: PathBuf,
    pub workers: ConnectedWorkers,
    /// Compilation units in flight (not stored in the database).
    pub hub: std::sync::Arc<crate::build::UnitHub>,
    /// One task per open channel, for the Master to end them when it stops:
    /// from then on, `None`.
    pub channels: Arc<Mutex<Option<tokio::task::JoinSet<()>>>>,
}

#[tonic::async_trait]
impl JobService for JobApi {
    type JobChannelStream = ReceiverStream<Result<MasterJobCommand, Status>>;

    async fn job_channel(
        &self,
        request: Request<Streaming<WorkerJobEvent>>,
    ) -> Result<Response<Self::JobChannelStream>, Status> {
        let node_id = peer_node_id(&request)?;
        let connection = open_database(&self.data_dir)
            .map_err(|error| Status::internal(format!("opening job database: {error}")))?;
        crate::blocking(|| reject_revoked(&connection, &node_id))?;
        let node_name: String = crate::blocking(|| {
            connection
                .query_row(
                    "SELECT node_name FROM nodes WHERE node_id = ?1",
                    [&node_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| Status::internal(format!("checking registered worker: {error}")))?
                .ok_or_else(|| {
                    Status::permission_denied(fusion_i18n::t!(
                        "worker is not registered",
                        "el Worker no está registrado"
                    ))
                })
        })?;

        let session = uuid::Uuid::new_v4().to_string();
        // A Worker that negotiated protocol 4 keeps its jobs through a short
        // disconnection and says which it still has (`JobResume`); an older
        // one stopped them when its earlier connection died.
        let resumable = self
            .hub
            .features(&node_id)
            .is_some_and(|features| features.protocol >= protocol::RESUMABLE_JOBS);
        let mut confirms = self
            .hub
            .features(&node_id)
            .is_some_and(|features| features.protocol >= protocol::ATTEMPTS);
        if !resumable {
            crate::blocking(|| {
                interrupt_jobs(&connection, &node_id, Some(&session), "Worker reconnected")
            })
            .map_err(|error| Status::internal(format!("recovering jobs: {error}")))?;
        }

        let (commands, receiver) = mpsc::channel(64);
        let own_commands = commands.clone();
        // Replacing an old link drops its sender, which closes that stream.
        self.workers.0.lock().expect("worker map lock").insert(
            node_id.clone(),
            WorkerLink {
                session: session.clone(),
                commands,
            },
        );
        println!(
            "{}",
            t!(
                "Job channel open for {node_name} ({node_id}).",
                "Canal de trabajos abierto para {node_name} ({node_id})."
            )
        );

        let mut events = request.into_inner();
        let workers = self.workers.clone();
        let hub = std::sync::Arc::clone(&self.hub);
        let data_dir = self.data_dir.clone();
        let mut channels = self.channels.lock().expect("channels lock");
        let Some(channels) = channels.as_mut() else {
            return Err(Status::unavailable("the Master is stopping"));
        };
        while channels.try_join_next().is_some() {}
        channels.spawn(async move {
            loop {
                match events.message().await {
                    Ok(Some(WorkerJobEvent {
                        event: Some(Event::Resume(resume)),
                        ..
                    })) => {
                        match crate::blocking(|| {
                            resume_jobs(&connection, &node_id, &session, &resume)
                        }) {
                            Ok(Resumed {
                                taken,
                                not_expected,
                            }) => {
                                if taken > 0 {
                                    println!(
                                        "{}",
                                        t!(
                                            "{node_name} reconnected and kept {taken} job(s).",
                                            "{node_name} se reconectó y conservó {taken} trabajo(s)."
                                        )
                                    );
                                }
                                // Jobs the Master no longer waits for (they
                                // were interrupted or finished): stop them.
                                for (job_id, attempt_id) in not_expected {
                                    let _ = own_commands
                                        .send(Ok(MasterJobCommand {
                                            command: Some(Command::Cancel(JobCancel {
                                                job_id,
                                                reason: "the Master no longer expects this job"
                                                    .to_owned(),
                                                attempt_id,
                                            })),
                                        }))
                                        .await;
                                }
                            }
                            Err(error) if storage_failed(&error) => {
                                // R6: as with an event below: it tries again.
                                eprintln!(
                                    "{}",
                                    t!(
                                        "Could not take back the jobs of {node_name} ({error:#}); \
                                         closing its job channel: it tries again when it reconnects.",
                                        "No se pudieron recuperar los trabajos de {node_name} ({error:#}); \
                                         se cierra su canal de trabajos: lo intenta otra vez al reconectarse."
                                    )
                                );
                                let _ = own_commands
                                    .send(Err(Status::unavailable(
                                        fusion_i18n::t!("the Master could not take back the jobs; reconnect", "el Master no pudo recuperar los trabajos; vuelve a conectar"),
                                    )))
                                    .await;
                                break;
                            }
                            Err(error) => {
                                // Their final events are refused below, for
                                // no fault of theirs: the Worker keeps them.
                                confirms = false;
                                eprintln!(
                                    "{}",
                                    fusion_i18n::t!(
                                        "Could not take back the jobs of {node_name}: {error:#}",
                                        "No se pudieron recuperar los trabajos de {node_name}: {error:#}"
                                    )
                                );
                            }
                        }
                    }
                    Ok(Some(event)) => {
                        if event
                            .event
                            .as_ref()
                            .is_some_and(|inner| hub.take_event(&node_id, inner))
                        {
                            continue;
                        }
                        let ended =
                            matches!(event.event, Some(Event::Complete(_) | Event::Failed(_)));
                        // FCC: PNG results decoded here, not inside the
                        // write transaction that every other writer waits for.
                        let mut pins = None;
                        if let Some(Event::Complete(complete)) = &event.event {
                            if let Some((rules, outputs)) = crate::blocking(|| {
                                png_outputs(&connection, &node_id, &session, complete)
                            }) {
                                let data_dir = data_dir.clone();
                                let node = (node_id.clone(), node_name.clone());
                                let cancel =
                                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                                let stop = std::sync::Arc::clone(&cancel);
                                let mut decoding = tokio::task::spawn_blocking(move || {
                                    prepare_png_digests(
                                        &data_dir,
                                        (&node.0, &node.1),
                                        rules,
                                        &outputs,
                                        &stop,
                                    )
                                });
                                // L7: a Worker that went away stops its decoding.
                                tokio::select! {
                                    done = &mut decoding => pins = done.ok(),
                                    () = own_commands.closed() => {
                                        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                                        pins = decoding.await.ok();
                                    }
                                }
                            }
                        }
                        let stored = final_attempt(&event).filter(|_| confirms);
                        let recorded = crate::blocking(|| {
                            record_event(&connection, &node_id, &session, event)
                        });
                        drop(pins);
                        // Also when it was refused: it would be again.
                        if let Some(stored) = stored.filter(|_| settled(&recorded)) {
                            // Not waited for here: the Worker may be waiting
                            // for its events to be read.
                            let commands = own_commands.clone();
                            tokio::spawn(async move {
                                let command = Some(Command::Stored(stored));
                                let _ = commands.send(Ok(MasterJobCommand { command })).await;
                            });
                        }
                        if ended {
                            JOB_ENDED.notify_one();
                        }
                        if let Err(error) = recorded {
                            // R6: the disk is full (or failing). A Worker that
                            // keeps its jobs sends what it kept again when it
                            // reconnects, so close its channel instead of
                            // losing the event.
                            if resumable && storage_failed(&error) {
                                eprintln!(
                                    "{}",
                                    t!(
                                        "Could not store a job event from {node_name} ({error:#}); \
                                         closing its job channel: it sends it again when it reconnects.",
                                        "No se pudo guardar un evento de trabajo de {node_name} ({error:#}); \
                                         se cierra su canal de trabajos: lo manda otra vez al reconectarse."
                                    )
                                );
                                let _ = own_commands
                                    .send(Err(Status::unavailable(
                                        fusion_i18n::t!("the Master could not store a job event; reconnect", "el Master no pudo guardar un evento de trabajo; vuelve a conectar"),
                                    )))
                                    .await;
                                break;
                            }
                            eprintln!(
                                "{}",
                                fusion_i18n::t!(
                                    "Ignoring job event from {node_name}: {error:#}",
                                    "Se ignora un evento de trabajo de {node_name}: {error:#}"
                                )
                            );
                        }
                    }
                    Ok(None) => break,
                    Err(status) => {
                        eprintln!(
                            "{}",
                            fusion_i18n::t!(
                                "Job channel error for {node_name}: {}",
                                "Error en el canal de trabajos de {node_name}: {}",
                                status.message()
                            )
                        );
                        break;
                    }
                }
            }
            // The Worker's channel ends with this side's senders.
            drop(own_commands);
            drop(events);
            workers.remove_session(&node_id, &session);
            hub.session_closed(&node_id, &session);
            println!(
                "{}",
                t!(
                    "Job channel closed for {node_name} ({node_id}).",
                    "Canal de trabajos cerrado para {node_name} ({node_id})."
                )
            );
            let revoked = crate::blocking(|| is_revoked(&connection, &node_id)).unwrap_or(true);
            if !resumable || revoked {
                if let Err(error) =
                    crate::blocking(|| interrupt_session(&connection, &session, false))
                {
                    eprintln!(
                        "{}",
                        fusion_i18n::t!(
                            "Failed to recover jobs of {node_name}: {error:#}",
                            "Falló la recuperación de los trabajos de {node_name}: {error:#}"
                        )
                    );
                }
                return;
            }
            // Cancelled jobs end now; the others wait for the Worker to come
            // back and take them over in its new channel.
            if let Err(error) = crate::blocking(|| interrupt_session(&connection, &session, true)) {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Failed to recover jobs of {node_name}: {error:#}",
                        "Falló la recuperación de los trabajos de {node_name}: {error:#}"
                    )
                );
            }
            drop(connection);
            tokio::time::sleep(GROUP_GRACE).await;
            let result = crate::blocking(|| {
                open_database(&data_dir)
                    .and_then(|connection| interrupt_where(&connection, &session, GROUP_MEMBERS))
            });
            if let Err(error) = result {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Failed to recover jobs of {node_name}: {error:#}",
                        "Falló la recuperación de los trabajos de {node_name}: {error:#}"
                    )
                );
            }
            tokio::time::sleep(RESUME_GRACE - GROUP_GRACE).await;
            let result = crate::blocking(|| {
                open_database(&data_dir)
                    .and_then(|connection| interrupt_session(&connection, &session, false))
            });
            if let Err(error) = result {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Failed to recover jobs of {node_name}: {error:#}",
                        "Falló la recuperación de los trabajos de {node_name}: {error:#}"
                    )
                );
            }
        });
        Ok(Response::new(ReceiverStream::new(receiver)))
    }
}

/// Applies an event reported by a Worker. Events are only accepted for jobs
/// that were dispatched to that Worker over the same session.
/// One event, stored all or nothing in one commit: a job's output arrives
/// in many small events, and a commit per statement made 8 MiB of output
/// take 3 s (E1).
pub(super) fn record_event(
    connection: &Connection,
    node_id: &str,
    session: &str,
    event: WorkerJobEvent,
) -> Result<()> {
    // IMMEDIATE: it writes, so it waits its turn (busy_timeout) at the
    // start; a read transaction that then writes fails at once if another
    // connection wrote meanwhile.
    connection.execute_batch("BEGIN IMMEDIATE")?;
    let result = record_event_in(connection, node_id, session, event)
        .and_then(|()| Ok(connection.execute_batch("COMMIT")?));
    if result.is_err() && !connection.is_autocommit() {
        let _ = connection.execute_batch("ROLLBACK");
    }
    result
}

fn record_event_in(
    connection: &Connection,
    node_id: &str,
    session: &str,
    event: WorkerJobEvent,
) -> Result<()> {
    let now = now_unix_ms()?;
    let (attempt_id, output_bytes) = (event.attempt_id, event.output_bytes);
    let event = event.event.context("empty job event")?;
    let job_id = match &event {
        Event::Accept(e) => &e.job_id,
        Event::Start(e) => &e.job_id,
        Event::Progress(e) => &e.job_id,
        Event::Complete(e) => &e.job_id,
        Event::Failed(e) => &e.job_id,
        Event::Resume(_) => bail!("JobResume only opens a job channel"),
        Event::BackupKept(_) | Event::UpdateFailed(_) | Event::Observed(_) => {
            bail!("not a job event")
        }
    }
    .clone();
    let owned: Option<(i64, bool)> = connection
        .query_row(
            &format!(
                "SELECT log_bytes, COALESCE(attempt_id, ?4) = ?4 FROM jobs
                 WHERE job_id = ?1 AND node_id = ?2
                 AND dispatch_session = ?3 AND state IN {ACTIVE_STATES}"
            ),
            params![job_id, node_id, session, attempt_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if matches!(owned, Some((_, false))) {
        // Kept by the Worker from an earlier sending of the same job.
        bail!("job {job_id}: this is of an earlier attempt, not of the one running now");
    }
    let Some((log_bytes, _)) = owned else {
        // S3-0: the proof that a job waiting in the restored copy had run.
        let ended = match &event {
            Event::Complete(complete) => Some(t!(
                "exit code {}",
                "código de salida {}",
                complete.exit_code
            )),
            Event::Failed(failed) => Some(truncate(&failed.message, 256)),
            _ => None,
        };
        if let Some(how) = ended {
            let short = node_id.get(..8).unwrap_or(node_id);
            let told = t!(
                "Worker {short} says it already ran this job ({how})",
                "el Worker {short} dice que ya ejecutó este trabajo ({how})"
            );
            // Once, though it may be sent again.
            let (restored, known): (bool, bool) = connection.query_row(
                "SELECT EXISTS (SELECT 1 FROM jobs WHERE job_id = ?1 AND maybe_sent = 1
                     AND state IN ('queued', 'interrupted')),
                        EXISTS (SELECT 1 FROM job_logs WHERE job_id = ?1 AND stream = 'system'
                     AND instr(CAST(data AS TEXT), ?2) > 0)",
                params![job_id, told],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if restored {
                return if known {
                    Ok(())
                } else {
                    append_system_log(connection, &job_id, &told)
                };
            }
        }
        // A final event sent again after a reconnection, for a job whose
        // result the Master already has: nothing to do.
        let finished: bool = connection.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM jobs WHERE job_id = ?1 AND node_id = ?2
                     AND state NOT IN {ACTIVE_STATES} AND state != 'queued')"
            ),
            params![job_id, node_id],
            |row| row.get(0),
        )?;
        if finished {
            return Ok(());
        }
        // Not a job at all: a compilation unit (units are not stored) that
        // the Master already settled, such as the copy that lost or one
        // from before a reconnection. Its late events change nothing.
        let known: bool = connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE job_id = ?1)",
            [&job_id],
            |row| row.get(0),
        )?;
        if !known {
            return Ok(());
        }
        bail!("job {job_id} is not active on this Worker session");
    };
    let finish = |state: &str, exit_code: Option<i32>, message: &str| -> Result<()> {
        connection.execute(
            "UPDATE jobs SET state = ?2, exit_code = ?3, message = ?4, finished_ms = ?5
             WHERE job_id = ?1",
            params![job_id, state, exit_code, message, now],
        )?;
        Ok(())
    };
    // Past the most a job may store, the rest was cut on purpose.
    if let Some(printed) = output_bytes.filter(|_| log_bytes < MAX_LOG_BYTES_PER_JOB) {
        let have: i64 = connection.query_row(
            "SELECT COALESCE(SUM(length(data)), 0) FROM job_logs
             WHERE job_id = ?1 AND stream != 'system'
               AND attempt = (SELECT attempts FROM jobs WHERE job_id = ?1)",
            [&job_id],
            |row| row.get(0),
        )?;
        let lost = printed.saturating_sub(u64::try_from(have).unwrap_or(0));
        if lost > 0 {
            append_system_log(
                connection,
                &job_id,
                &t!(
                    "WARNING: this output is not whole: {lost} of its {printed} bytes did not arrive",
                    "AVISO: esta salida no está entera: no llegaron {lost} de sus {printed} bytes"
                ),
            )?;
        }
    }
    let leaves_room = matches!(event, Event::Complete(_) | Event::Failed(_));
    match event {
        Event::Accept(accept) if accept.accepted => {}
        // Phase 5: no memory there now; it waits again without using an
        // attempt (a --node job for the same Worker, the others for any).
        // The limits Fusion chose go too (`auto`): a Worker that cannot
        // apply them would send a --node job back for ever; the others get
        // them chosen again when placed.
        Event::Accept(accept) if accept.retry_later => {
            let reason = truncate(&accept.reason, 1024);
            let attempts: i64 = connection.query_row(
                "SELECT attempts FROM jobs WHERE job_id = ?1",
                [&job_id],
                |row| row.get(0),
            )?;
            let wait_ms = (1000_i64 << (attempts - 1).clamp(0, 6)).min(MAX_RETRY_WAIT_MS);
            let queued = connection.execute(
                &format!(
                    "UPDATE jobs SET state = 'queued', dispatch_session = NULL, cancel_sent = 0,
                            not_before_ms = ?2, max_attempts = max_attempts + 1, message = ?3,
                            node_id = CASE WHEN placement IS NULL THEN node_id ELSE '' END,
                            placement = CASE WHEN placement IS NULL THEN NULL ELSE '{CHOOSING}' END,
                            memory_max_bytes = iif(COALESCE(auto_limits, 0) & {AUTO_MEMORY}, NULL, memory_max_bytes),
                            cpu_millicores = iif(COALESCE(auto_limits, 0) & {AUTO_CPU}, NULL, cpu_millicores),
                            {GROUP_HOLD}
                     WHERE job_id = ?1 AND state IN {ACTIVE_STATES} AND cancel_requested = 0"
                ),
                params![
                    job_id,
                    now + wait_ms,
                    t!("waiting: {reason}", "esperando: {reason}")
                ],
            )?;
            if queued == 0 {
                finish("rejected", None, &reason)?;
            } else {
                append_system_log(
                    connection,
                    &job_id,
                    &t!(
                        "not started: {reason}; waits again {} s (this does not use one of its attempts)",
                        "no empezó: {reason}; espera otra vez {} s (no gasta ninguno de sus intentos)",
                        wait_ms / 1000
                    ),
                )?;
            }
        }
        Event::Accept(accept) => {
            let reason = truncate(&accept.reason, 1024);
            if !requeue(
                connection,
                &job_id,
                "rejected",
                &t!("rejected: {reason}", "rechazado: {reason}"),
            )? {
                finish("rejected", None, &reason)?;
            }
        }
        Event::Start(start) => {
            let limits = start.effective_limits.unwrap_or_default();
            // Workers from before D2 send nothing: left NULL ("unknown").
            let known = |text: &str| (!text.is_empty()).then(|| truncate(text, 128));
            connection.execute(
                "UPDATE jobs SET state = 'running', started_ms = ?2, limits_enforced = ?3,
                        eff_memory_max_bytes = ?4, eff_cpu_millicores = ?5, eff_pids_max = ?6,
                        worker_version = ?7, job_type_version = ?8, program_sha256 = ?9
                 WHERE job_id = ?1",
                params![
                    job_id,
                    now,
                    start.limits_enforced,
                    limits
                        .memory_max_bytes
                        .and_then(|value| i64::try_from(value).ok()),
                    limits.cpu_millicores,
                    limits.pids_max.and_then(|value| i64::try_from(value).ok()),
                    known(&start.worker_version),
                    known(&start.job_type_version),
                    known(&start.program_sha256),
                ],
            )?;
        }
        Event::Progress(progress) => {
            if progress.data.len() > MAX_PROGRESS_CHUNK {
                bail!("output chunk exceeds {MAX_PROGRESS_CHUNK} bytes");
            }
            let stream = match OutputStream::try_from(progress.stream) {
                Ok(OutputStream::Stdout) => "stdout",
                Ok(OutputStream::Stderr) => "stderr",
                _ => bail!("unknown output stream"),
            };
            if log_bytes >= MAX_LOG_BYTES_PER_JOB {
                return Ok(());
            }
            let mut data = progress.data;
            // R6: output sent again after a reconnection: only what is
            // missing from this attempt is stored.
            if let Some(offset) = progress.offset {
                let have: i64 = connection.query_row(
                    "SELECT COALESCE(SUM(length(data)), 0) FROM job_logs
                     WHERE job_id = ?1 AND stream = ?2
                       AND attempt = (SELECT attempts FROM jobs WHERE job_id = ?1)",
                    params![job_id, stream],
                    |row| row.get(0),
                )?;
                let have = u64::try_from(have).unwrap_or(0);
                let end = offset.saturating_add(data.len() as u64);
                if end <= have {
                    return Ok(());
                }
                match offset.cmp(&have) {
                    std::cmp::Ordering::Less => {
                        data.drain(..usize::try_from(have - offset).unwrap_or(data.len()));
                    }
                    std::cmp::Ordering::Greater => append_system_log(
                        connection,
                        &job_id,
                        &t!(
                            "{} bytes of {stream} were lost",
                            "se perdieron {} bytes de {stream}",
                            offset - have
                        ),
                    )?,
                    std::cmp::Ordering::Equal => {}
                }
            }
            let size = data.len() as i64;
            if log_bytes + size > MAX_LOG_BYTES_PER_JOB {
                append_system_log(
                    connection,
                    &job_id,
                    &t!(
                        "output truncated at {MAX_LOG_BYTES_PER_JOB} bytes",
                        "salida cortada en {MAX_LOG_BYTES_PER_JOB} bytes"
                    ),
                )?;
                connection.execute(
                    "UPDATE jobs SET log_bytes = ?2 WHERE job_id = ?1",
                    params![job_id, MAX_LOG_BYTES_PER_JOB],
                )?;
                return Ok(());
            }
            connection.execute(
                "INSERT INTO job_logs (job_id, stream, data, received_ms, attempt)
                 VALUES (?1, ?2, ?3, ?4, (SELECT attempts FROM jobs WHERE job_id = ?1))",
                params![job_id, stream, data, now],
            )?;
            connection.execute(
                "UPDATE jobs SET log_bytes = log_bytes + ?2 WHERE job_id = ?1",
                params![job_id, size],
            )?;
        }
        Event::Complete(complete) => {
            record_usage(
                connection,
                &job_id,
                complete.cpu_usec,
                complete.memory_peak_bytes,
                complete.busy_threads,
            )?;
            // Results count only if every file arrived whole (PutArtifact
            // checked each one); otherwise the job failed.
            let outputs: Vec<artifact::Entry> = complete.outputs.iter().map(from_proto).collect();
            // The store lives next to the database, in the data directory.
            let store = connection
                .path()
                .and_then(|path| Path::new(path).parent())
                .map(artifact_store);
            let missing = artifact::check_manifest(&outputs)
                .err()
                .map(|error| format!("{error:#}"))
                .or_else(|| {
                    outputs
                        .iter()
                        .find(|entry| {
                            store
                                .as_ref()
                                .and_then(|store| store.path(&entry.sha256))
                                .is_none()
                        })
                        .map(|entry| {
                            t!(
                                "result {} did not arrive",
                                "el resultado {} no llegó",
                                entry.path
                            )
                        })
                });
            if let Some(problem) = missing {
                let message = t!("failed: {problem}", "falló: {problem}");
                if !requeue(connection, &job_id, "error", &message)? {
                    finish("failed", None, &problem)?;
                }
            } else {
                if !outputs.is_empty() {
                    connection.execute(
                        "UPDATE jobs SET outputs_json = ?2 WHERE job_id = ?1",
                        params![job_id, serde_json::to_string(&outputs)?],
                    )?;
                }
                if !complete.environment_changed {
                    record_result(
                        connection,
                        &job_id,
                        node_id,
                        &outputs,
                        complete.exit_code,
                        now,
                    )?;
                }
                finish("completed", Some(complete.exit_code), "")?;
                crate::dashboard::note_app_check(connection, &job_id, now)?;
                cancel_twins(connection, &job_id)?;
                take_over(connection, &job_id, now)?;
            }
        }
        Event::Failed(failed) => {
            record_usage(
                connection,
                &job_id,
                failed.cpu_usec,
                failed.memory_peak_bytes,
                failed.busy_threads,
            )?;
            let (state, cause) = match JobFailureKind::try_from(failed.kind) {
                Ok(JobFailureKind::Timeout) => ("timed_out", Some("timeout")),
                // Stopped for a higher-priority job: queued again.
                Ok(JobFailureKind::Cancelled) => (
                    "cancelled",
                    connection
                        .query_row(
                            "SELECT COALESCE(preempted, 0) FROM jobs WHERE job_id = ?1",
                            [&job_id],
                            |row| row.get::<_, bool>(0),
                        )?
                        .then_some("preempted"),
                ),
                Ok(JobFailureKind::MemoryLimit) => ("oom_killed", Some("oom")),
                Ok(JobFailureKind::NonzeroExit | JobFailureKind::Killed) => {
                    ("failed", Some("exit"))
                }
                _ => ("failed", Some("error")),
            };
            let message = truncate(&failed.message, 1024);
            let retried = match cause {
                Some("oom") if memory_was_short(connection, &job_id)? => true,
                Some(cause) => requeue(connection, &job_id, cause, &format!("{state}: {message}"))?,
                None => false,
            };
            if !retried {
                finish(state, failed.exit_code, &message)?;
                crate::dashboard::note_app_check(connection, &job_id, now)?;
            }
        }
        // Rejected above.
        Event::Resume(_) | Event::BackupKept(_) | Event::UpdateFailed(_) | Event::Observed(_) => {}
    }
    if leaves_room {
        // A --node job this Worker had no room for: the first of them tries
        // now, instead of sleeping up to a minute beside a free machine.
        connection.execute(
            "UPDATE jobs SET not_before_ms = ?2 WHERE job_id = (
                 SELECT job_id FROM jobs
                 WHERE node_id = ?1 AND state = 'queued' AND placement IS NULL
                   AND not_before_ms > ?2
                   AND (message LIKE 'waiting: %' OR message LIKE 'esperando: %')
                 ORDER BY COALESCE(priority, 0) DESC, created_ms, rowid LIMIT 1)",
            params![node_id, now],
        )?;
    }
    Ok(())
}

/// S3-0: the attempt whose end `event` tells; `None` for any other event.
pub(super) fn final_attempt(event: &WorkerJobEvent) -> Option<JobStored> {
    let job_id = match event.event.as_ref()? {
        Event::Complete(complete) => &complete.job_id,
        Event::Failed(failed) => &failed.job_id,
        Event::Accept(accept) if !accept.accepted => &accept.job_id,
        _ => return None,
    };
    Some(JobStored {
        job_id: job_id.clone(),
        attempt_id: event.attempt_id.clone(),
    })
}

/// Whether the Worker may forget the event: stored, or refused for what it
/// says. Not if the database failed.
pub(super) fn settled(recorded: &Result<()>) -> bool {
    recorded
        .as_ref()
        .err()
        .is_none_or(|error| !error.chain().any(|cause| cause.is::<rusqlite::Error>()))
}

/// R6: the database could not be written (full or failing disk), as
/// opposed to an event that is wrong.
fn storage_failed(error: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode;
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(failure, _)) if matches!(
                failure.code,
                ErrorCode::DiskFull
                    | ErrorCode::SystemIoFailure
                    | ErrorCode::DatabaseBusy
                    | ErrorCode::DatabaseLocked
                    | ErrorCode::ReadOnly
                    | ErrorCode::CannotOpen
            )
        )
    })
}

/// E2: what a job really used (0 from the Worker: unknown, kept NULL).
/// FCM A1: more than twice as many threads wanting a CPU at once as it has
/// CPUs (`busy`) gets a line in its log that suggests `inner_threads`.
fn record_usage(
    connection: &Connection,
    job_id: &str,
    cpu_usec: u64,
    peak: u64,
    busy: u32,
) -> Result<()> {
    let known = |value: u64| (value > 0).then(|| i64::try_from(value).unwrap_or(i64::MAX));
    connection.execute(
        "UPDATE jobs SET used_cpu_usec = ?2, used_memory_peak_bytes = ?3, busy_threads = ?4
         WHERE job_id = ?1",
        params![job_id, known(cpu_usec), known(peak), known(busy.into())],
    )?;
    let millicores: Option<i64> = connection
        .query_row(
            "SELECT eff_cpu_millicores FROM jobs WHERE job_id = ?1",
            [job_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    if let Some(cpus) = millicores.filter(|m| *m > 0).map(|m| (m + 999) / 1000) {
        if i64::from(busy) > 2 * cpus {
            append_system_log(
                connection,
                job_id,
                &t!(
                    "WARNING: {busy} threads of this job wanted a CPU at once, with {cpus} CPUs; they slow each other down. If its program already starts one process per CPU, try \"inner_threads\": 1 in its job type.",
                    "AVISO: {busy} hilos de este trabajo querían CPU a la vez, con {cpus} CPU; se frenan unos a otros. Si su programa ya abre un proceso por CPU, prueba \"inner_threads\": 1 en su tipo de trabajo."
                ),
            )?;
        }
    }
    Ok(())
}

/// Active jobs found when the Master starts, with their session: their
/// Worker may come back and take them (protocol 4), or never.
pub(crate) fn active_jobs_at_start(
    connection: &Connection,
) -> Result<Vec<(String, Option<String>)>> {
    Ok(connection
        .prepare(&format!(
            "SELECT job_id, dispatch_session FROM jobs WHERE state IN {ACTIVE_STATES}"
        ))?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Interrupts those of `earlier` that no Worker took back (same session,
/// still active), as when a Worker's grace period ends: otherwise a job
/// whose Worker never returns after a Master restart stays running forever.
pub(super) fn expire_jobs_from_before(
    connection: &Connection,
    earlier: &[(String, Option<String>)],
) -> Result<usize> {
    let mut expired = 0;
    for (job_id, session) in earlier {
        let unchanged: bool = connection.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM jobs WHERE job_id = ?1
                 AND dispatch_session IS ?2 AND state IN {ACTIVE_STATES})"
            ),
            params![job_id, session],
            |row| row.get(0),
        )?;
        if unchanged {
            interrupt_job(
                connection,
                job_id,
                "its Worker did not come back after the Master restarted",
            )?;
            expired += 1;
        }
    }
    Ok(expired)
}

/// After a Master restart: waits as long as for a disconnected Worker,
/// then interrupts the jobs of before that nobody took back.
pub async fn expire_after_restart(data_dir: PathBuf, earlier: Vec<(String, Option<String>)>) {
    if earlier.is_empty() {
        return;
    }
    tokio::time::sleep(RESUME_GRACE).await;
    let result = open_database(&data_dir)
        .and_then(|connection| expire_jobs_from_before(&connection, &earlier));
    match result {
        Ok(0) => {}
        Ok(count) => println!(
            "{}",
            t!(
                "{count} job(s) from before the restart ended interrupted: their Worker did not come back.",
                "{count} trabajo(s) de antes del reinicio terminaron interrumpidos: su Worker no volvió."
            )
        ),
        Err(error) => eprintln!(
            "{}",
            fusion_i18n::t!(
                "Failed to recover jobs from before the restart: {error:#}",
                "Falló la recuperación de los trabajos de antes del reinicio: {error:#}"
            )
        ),
    }
}

/// Called when a Worker session ends (or its grace period does): its jobs
/// are gone on the Worker. With `cancelled_only`, only the jobs the user
/// cancelled (the others may still come back).
pub(super) fn interrupt_session(
    connection: &Connection,
    session: &str,
    cancelled_only: bool,
) -> Result<()> {
    let which = if cancelled_only {
        "cancel_requested = 1"
    } else {
        "1"
    };
    interrupt_where(connection, session, which)
}

/// The active jobs of `session` that match `which` (SQL) are gone.
pub(super) fn interrupt_where(connection: &Connection, session: &str, which: &str) -> Result<()> {
    let jobs = connection
        .prepare(&format!(
            "SELECT job_id FROM jobs WHERE dispatch_session = ?1 AND state IN {ACTIVE_STATES}
             AND ({which})"
        ))?
        .query_map([session], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for job_id in jobs {
        interrupt_job(connection, &job_id, "Worker disconnected")?;
    }
    Ok(())
}

/// What a `JobResume` changed.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Resumed {
    /// Jobs of an earlier channel now in this one.
    pub(super) taken: usize,
    /// Jobs the Worker has that the Master no longer waits for, with the
    /// attempt it told (S3-0: another one may already be running there).
    pub(super) not_expected: Vec<(String, String)>,
}

/// A Worker reconnected (protocol 4) and still has `job_ids`: the active
/// ones move to `session` (their events count again; a cancellation not
/// yet delivered is sent again) and every other active job of the node is
/// interrupted, because the Worker no longer has it.
pub(super) fn resume_jobs(
    connection: &Connection,
    node_id: &str,
    session: &str,
    resume: &JobResume,
) -> Result<Resumed> {
    let mut taken = 0;
    let mut not_expected = Vec::new();
    for (index, job_id) in resume.job_ids.iter().enumerate().take(MAX_RESUMED_JOBS) {
        // One of an earlier attempt is stopped, like any not expected.
        let attempt_id = resume.attempt_ids.get(index).map_or("", String::as_str);
        let changed = connection.execute(
            &format!(
                "UPDATE jobs SET dispatch_session = ?3, cancel_sent = 0
                 WHERE job_id = ?1 AND node_id = ?2 AND state IN {ACTIVE_STATES}
                   AND COALESCE(attempt_id, ?4) = ?4"
            ),
            params![job_id, node_id, session, attempt_id],
        )?;
        if changed == 0 {
            // Finished jobs are kept to send their final event again.
            let finished: bool = connection.query_row(
                &format!(
                    "SELECT EXISTS (SELECT 1 FROM jobs WHERE job_id = ?1 AND node_id = ?2
                     AND state NOT IN {ACTIVE_STATES} AND state != 'queued')"
                ),
                params![job_id, node_id],
                |row| row.get(0),
            )?;
            if !finished {
                not_expected.push((job_id.clone(), attempt_id.to_owned()));
            }
        } else {
            taken += 1;
        }
    }
    // Sent but never started, and the Worker does not have it: it did not
    // arrive before the connection closed (e.g. a Master with a full disk
    // closing the channel). It waits again without using an attempt.
    let unreceived = connection
        .prepare(
            "SELECT job_id FROM jobs WHERE node_id = ?1 AND state = 'dispatched'
             AND dispatch_session IS NOT ?2 AND cancel_requested = 0 AND COALESCE(not_idempotent, 0) = 0",
        )?
        .query_map(params![node_id, session], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for job_id in unreceived {
        connection.execute(
            &format!(
                "UPDATE jobs SET state = 'queued', dispatch_session = NULL, cancel_sent = 0,
                        max_attempts = max_attempts + 1,
                        node_id = CASE WHEN placement IS NULL THEN node_id ELSE '' END,
                        placement = CASE WHEN placement IS NULL THEN NULL ELSE '{CHOOSING}' END,
                        {GROUP_HOLD}
                 WHERE job_id = ?1 AND state = 'dispatched'"
            ),
            [&job_id],
        )?;
        append_system_log(
            connection,
            &job_id,
            &t!(
                "the Worker never received it before the connection closed; waits again (this does not use one of its attempts)",
                "el Worker no lo recibió antes de cerrarse la conexión; espera otra vez (no gasta ninguno de sus intentos)"
            ),
        )?;
    }
    interrupt_jobs(
        connection,
        node_id,
        Some(session),
        "Worker reconnected without it",
    )?;
    Ok(Resumed {
        taken,
        not_expected,
    })
}

/// Interrupts active jobs of a node, except those of `keep_session`.
pub(super) fn interrupt_jobs(
    connection: &Connection,
    node_id: &str,
    keep_session: Option<&str>,
    reason: &str,
) -> Result<()> {
    let jobs = connection
        .prepare(&format!(
            "SELECT job_id FROM jobs WHERE node_id = ?1 AND state IN {ACTIVE_STATES}
             AND (?2 IS NULL OR dispatch_session IS NOT ?2)"
        ))?
        .query_map(params![node_id, keep_session], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for job_id in jobs {
        interrupt_job(connection, &job_id, reason)?;
    }
    Ok(())
}

fn interrupt_job(connection: &Connection, job_id: &str, reason: &str) -> Result<()> {
    let now = now_unix_ms()?;
    let cancel_requested: bool = connection.query_row(
        "SELECT cancel_requested FROM jobs WHERE job_id = ?1",
        [job_id],
        |row| row.get(0),
    )?;
    if cancel_requested {
        connection.execute(
            &format!(
                "UPDATE jobs SET state = 'cancelled', finished_ms = ?2, message = ?3
                 WHERE job_id = ?1 AND state IN {ACTIVE_STATES}"
            ),
            params![job_id, now, format!("cancelled ({reason})")],
        )?;
    } else if requeue(connection, job_id, "disconnect", reason)? {
    } else {
        connection.execute(
            &format!(
                "UPDATE jobs SET state = 'interrupted', finished_ms = ?2, message = ?3
                 WHERE job_id = ?1 AND state IN {ACTIVE_STATES}"
            ),
            params![job_id, now, reason],
        )?;
    }
    Ok(())
}

/// R1/R2: queues an active job that failed for `cause` again when its
/// `--retry-on` includes it, it has attempts left and its type is
/// idempotent; after a failure of the job itself (not `disconnect`), not
/// before 1, 2, 4… s (at most 60). Logs each retry, and why not when the
/// job had retries. Returns whether it was queued again.
pub(super) fn requeue(
    connection: &Connection,
    job_id: &str,
    cause: &str,
    reason: &str,
) -> Result<bool> {
    let (
        attempts,
        max_attempts,
        cancel_requested,
        retry_on,
        not_idempotent,
        preempted,
        group_restarts,
    ): (i64, i64, bool, Option<String>, bool, bool, i64) = connection.query_row(
        "SELECT attempts, max_attempts, cancel_requested, retry_on,
                COALESCE(not_idempotent, 0), COALESCE(preempted, 0), COALESCE(group_restarts, 0)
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
            ))
        },
    )?;
    // Phase 5d (P2): stopped (or cut while stopping) for a higher-priority
    // job: queued again, chosen again, without using one of its attempts.
    if preempted {
        connection.execute(
            &format!(
                "UPDATE jobs SET state = 'queued', dispatch_session = NULL, cancel_requested = 0,
                        cancel_sent = 0, preempted = 0,
                        max_attempts = max_attempts + 1, node_id = '', placement = '{CHOOSING}',
                        {GROUP_HOLD}
                 WHERE job_id = ?1 AND state IN {ACTIVE_STATES}"
            ),
            [job_id],
        )?;
        append_system_log(
            connection,
            job_id,
            &t!(
                "{reason}; queued again (this stop does not use one of its attempts)",
                "{reason}; otra vez en cola (esta parada no gasta ninguno de sus intentos)"
            ),
        )?;
        return Ok(true);
    }
    let listed = retry_on
        .as_deref()
        .unwrap_or("disconnect")
        .split(',')
        .any(|listed| listed == cause);
    if cancel_requested {
        return Ok(false);
    }
    if listed && group_restarts > 0 {
        // Alfa 1c: in a group the whole group starts again. This member
        // waits held; service::hold_groups then stops the others, which
        // are queued again held too, without using attempts.
        let wait_ms = (1000_i64 << (attempts - 1).clamp(0, 6)).min(MAX_RETRY_WAIT_MS);
        connection.execute(
            "UPDATE jobs SET group_restarts = group_restarts - 1
             WHERE run_id = (SELECT run_id FROM jobs WHERE job_id = ?1)",
            [job_id],
        )?;
        connection.execute(
            &format!(
                "UPDATE jobs SET state = 'queued', dispatch_session = NULL, cancel_sent = 0,
                        not_before_ms = ?2, max_attempts = max_attempts + 1,
                        node_id = CASE WHEN placement IS NULL THEN node_id ELSE '' END,
                        placement = CASE WHEN placement IS NULL THEN NULL ELSE '{CHOOSING}' END,
                        {GROUP_HOLD}
                 WHERE job_id = ?1 AND state IN {ACTIVE_STATES}"
            ),
            params![job_id, now_unix_ms()? + wait_ms],
        )?;
        append_system_log(
            connection,
            job_id,
            &t!(
                "{reason}; its whole group starts again in {} s ({} restart(s) of the group left)",
                "{reason}; todo su grupo vuelve a empezar en {} s (le quedan {} reinicios al grupo)",
                wait_ms / 1000,
                group_restarts - 1
            ),
        )?;
        return Ok(true);
    }
    let why_not = if !listed {
        format!("not retried: --retry-on does not include {cause}")
    } else if attempts >= max_attempts {
        format!("not retried: no attempts left ({attempts} of {max_attempts})")
    } else if not_idempotent {
        t!(
            "not retried by itself: its job type is not idempotent on that Worker; to run it again: fusion job retry {job_id}",
            "no se reintenta solo: su tipo de trabajo no es idempotente en ese Worker; para ejecutarlo otra vez: fusion job retry {job_id}"
        )
    } else {
        let wait_ms = if cause == "disconnect" {
            0
        } else {
            (1000_i64 << (attempts - 1).clamp(0, 6)).min(MAX_RETRY_WAIT_MS)
        };
        connection.execute(
            &format!(
                "UPDATE jobs SET state = 'queued', dispatch_session = NULL, cancel_sent = 0,
                        not_before_ms = COALESCE(?2, not_before_ms),
                        node_id = CASE WHEN placement IS NULL THEN node_id ELSE '' END,
                        placement = CASE WHEN placement IS NULL THEN NULL ELSE '{CHOOSING}' END
                 WHERE job_id = ?1 AND state IN {ACTIVE_STATES}"
            ),
            params![
                job_id,
                (wait_ms > 0)
                    .then(|| now_unix_ms().map(|now| now + wait_ms))
                    .transpose()?
            ],
        )?;
        let after = if wait_ms > 0 {
            t!(" in {} s", " en {} s", wait_ms / 1000)
        } else {
            String::new()
        };
        append_system_log(
            connection,
            job_id,
            &t!(
                "{reason}; retrying{after} (attempt {} of {max_attempts})",
                "{reason}; se reintenta{after} (intento {} de {max_attempts})",
                attempts + 1
            ),
        )?;
        return Ok(true);
    };
    if max_attempts > 1 {
        append_system_log(connection, job_id, &format!("{reason}; {why_not}"))?;
    }
    Ok(false)
}
