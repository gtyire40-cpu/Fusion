//! Phase 3: remote jobs.
//!
//! The CLI writes jobs and cancellation requests to SQLite. The running Master
//! dispatches them over the long-lived `JobChannel` stream each Worker opens,
//! and records every lifecycle event and output chunk the Worker reports.
//!
//! Every dispatch is tagged with the Worker session that received it. When a
//! session ends, only its own jobs are interrupted, so a fast reconnect never
//! interrupts jobs already sent over the new connection.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use fusion_build::artifact;
use fusion_i18n::t;
use fusion_network::protocol;
use fusion_proto::v1::{
    ArtifactEntry, JobCancel, JobFailureKind, JobFreeze, JobLimits, JobRequirements, JobResume,
    JobStored, JobSubmit, MasterJobCommand, OutputStream, WorkerJobEvent,
    job_service_server::JobService, master_job_command::Command, worker_job_event::Event,
};
use fusion_resources::{format_bytes, format_cpus};
use rusqlite::{Connection, OptionalExtension, params};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming};

use crate::{is_revoked, now_unix_ms, open_database, peer_node_id, reject_revoked};

/// Free places a Worker's command channel needs to be sent more: one
/// round collects up to 16 jobs, plus cancels and freezes.
const ROOM_TO_SEND: usize = 32;
const DISPATCH_INTERVAL: Duration = Duration::from_millis(500);

/// A job ended: the dispatcher runs now instead of at its next tick, so a
/// batch's next piece does not wait up to DISPATCH_INTERVAL.
static JOB_ENDED: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// How often the dispatcher looks for a job added by another process
/// (`fusion render` writes its batch straight into the database).
const NEW_JOB_CHECK: Duration = Duration::from_millis(50);
const MAX_LOG_BYTES_PER_JOB: i64 = 8 * 1024 * 1024;
const MAX_PROGRESS_CHUNK: usize = 64 * 1024;
pub const DEFAULT_TIMEOUT_SECS: u64 = 3600;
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
const GROUP_MEMBERS: &str = "group_hold IS NOT NULL";
/// Most job IDs taken from one `JobResume`.
const MAX_RESUMED_JOBS: usize = 1024;

pub(crate) const ACTIVE_STATES: &str = "('dispatched', 'running')";
/// `node_id` of a job sent without `--node` until the Master chooses one
/// (Phase 5a).
const UNCHOSEN: &str = "";
/// `placement` of such a job while it waits for that choice.
// Kept in English: SQL and the dashboard compare it; `fusion job show`
// translates it. The other reasons are stored in the Master's language.
// shortcut: a dashboard set to another language than the Master's shows
// them as stored; translate them on display if that is ever wanted.
pub(crate) const CHOOSING: &str = "waiting for the Master to choose a Worker";
/// Predictive Compute 1b: the priority of a speculative job, below `low`:
/// it only takes free room on a Worker where its type is cacheable, never
/// freezes or stops others, and is cancelled when its room is needed.
pub const SPECULATIVE: i64 = -2;
/// Predictive Compute 1c: confirmed results (distinct keys, no dispute) a
/// cacheable type and version needs before any of them is reused. A
/// program that is not deterministic falls in dispute first.
pub const QUALIFIED: i64 = 3;
/// FCM: measured jobs of a type before the dashboard advises limits for it.
const ADVISED: i64 = 3;
/// Hint brake: a type's hints stop running while fewer than this percent
/// of its last [`HINT_WINDOW`] scored hints were used in time (E5: at
/// most 40 % of the speculative energy wasted)...
const HINT_HIT_PERCENT: i64 = 60;
const HINT_WINDOW: i64 = 40;
/// ...once at least this many are scored.
const HINT_SCORED_MIN: i64 = 20;
/// Alfa 1c: a group member queued again waits held for its whole group,
/// with its `after` waits back (SQL for an UPDATE of jobs).
pub(crate) const GROUP_HOLD: &str =
    "group_hold = CASE WHEN group_hold IS NULL THEN NULL ELSE 1 END,
     wait_members = CASE WHEN group_hold IS NULL THEN wait_members ELSE group_waits END";
/// Failure causes `--retry-on` accepts.
pub const RETRY_CAUSES: [&str; 6] = ["disconnect", "error", "exit", "timeout", "oom", "rejected"];
/// Longest wait before retrying a job that failed.
const MAX_RETRY_WAIT_MS: i64 = 60_000;
const TERMINAL_STATES: [&str; 7] = [
    "completed",
    "oom_killed",
    "failed",
    "cancelled",
    "timed_out",
    "rejected",
    "interrupted",
];

/// A job state as people read it; the database, scripts and the Master's
/// own comparisons keep the English name.
pub(crate) fn state_name(state: &str) -> String {
    match state {
        "queued" => t!("queued", "en cola"),
        "dispatched" => t!("dispatched", "enviado"),
        "running" => t!("running", "en marcha"),
        "completed" => t!("completed", "completado"),
        "failed" => t!("failed", "fallido"),
        "rejected" => t!("rejected", "rechazado"),
        "timed_out" => t!("timed_out", "sin tiempo"),
        "cancelled" => t!("cancelled", "cancelado"),
        "interrupted" => t!("interrupted", "interrumpido"),
        "oom_killed" => t!("oom_killed", "sin memoria"),
        other => other.to_owned(),
    }
}

/// "3 completed" / "completado: 3": a count of jobs in one state.
pub(crate) fn state_count(state: &str, count: impl std::fmt::Display) -> String {
    let name = state_name(state);
    t!("{count} {name}", "{name}: {count}")
}

pub fn ensure_schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS jobs (
             job_id TEXT PRIMARY KEY NOT NULL,
             node_id TEXT NOT NULL,
             job_type TEXT NOT NULL,
             args_json TEXT NOT NULL,
             timeout_secs INTEGER NOT NULL,
             state TEXT NOT NULL,
             attempts INTEGER NOT NULL DEFAULT 0,
             max_attempts INTEGER NOT NULL DEFAULT 1,
             dispatch_session TEXT,
             cancel_requested INTEGER NOT NULL DEFAULT 0,
             cancel_sent INTEGER NOT NULL DEFAULT 0,
             exit_code INTEGER,
             message TEXT,
             log_bytes INTEGER NOT NULL DEFAULT 0,
             created_ms INTEGER NOT NULL,
             started_ms INTEGER,
             finished_ms INTEGER
         );
         CREATE INDEX IF NOT EXISTS jobs_by_node_state ON jobs (node_id, state);
         CREATE TABLE IF NOT EXISTS job_logs (
             seq INTEGER PRIMARY KEY AUTOINCREMENT,
             job_id TEXT NOT NULL,
             stream TEXT NOT NULL CHECK (stream IN ('stdout', 'stderr', 'system')),
             data BLOB NOT NULL,
             received_ms INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS job_logs_by_job ON job_logs (job_id, seq);
         -- Predictive Compute 1a: one row per result key K = H(R, E), and
         -- one per run of a job with that key (see `record_result`).
         CREATE TABLE IF NOT EXISTS results (
             key TEXT PRIMARY KEY NOT NULL,
             job_type TEXT NOT NULL,
             type_version TEXT NOT NULL,
             state TEXT NOT NULL CHECK (state IN ('unconfirmed', 'confirmed', 'disputed')),
             output_sha256 TEXT NOT NULL,
             outputs_json TEXT NOT NULL,
             exit_code INTEGER NOT NULL,
             created_ms INTEGER NOT NULL,
             used_ms INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS results_disputed ON results (job_type, type_version)
             WHERE state = 'disputed';
         CREATE TABLE IF NOT EXISTS executions (
             job_id TEXT PRIMARY KEY NOT NULL,
             key TEXT NOT NULL,
             node_id TEXT NOT NULL,
             output_sha256 TEXT NOT NULL,
             finished_ms INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS executions_by_key ON executions (key);",
    )?;
    // Phase 3b: requested and effective resource limits.
    let mut statement = connection.prepare("PRAGMA table_info(jobs)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    // Requirements (NULL in jobs created before they existed: no requirements).
    for (column, sql_type) in [
        ("memory_max_bytes", "INTEGER"),
        ("cpu_millicores", "INTEGER"),
        ("pids_max", "INTEGER"),
        ("eff_memory_max_bytes", "INTEGER"),
        ("eff_cpu_millicores", "INTEGER"),
        ("eff_pids_max", "INTEGER"),
        ("limits_enforced", "INTEGER"),
        ("req_min_cpus", "INTEGER"),
        ("req_min_memory_bytes", "INTEGER"),
        // Comma-separated architecture names, already normalized.
        ("req_architectures", "TEXT"),
        // D2: what processed the job (NULL: from before, or not started).
        ("worker_version", "TEXT"),
        ("job_type_version", "TEXT"),
        ("program_sha256", "TEXT"),
        // 1: submitted without --timeout (NULL in older jobs: it was given).
        ("timeout_default", "INTEGER"),
        // Phase 5a: why the Master chose its Worker, or why it waits (NULL:
        // sent with --node).
        ("placement", "TEXT"),
        // Phase 5b: -1 low, 0 normal (NULL in older jobs), 1 high.
        ("priority", "INTEGER"),
        // Comma-separated failure causes that are retried (NULL in older
        // jobs: only `disconnect`).
        ("retry_on", "TEXT"),
        // Not sent again before this time (waiting after a failure).
        ("not_before_ms", "INTEGER"),
        // 1: its job type said, on the Worker that ran it, that running it
        // twice is not safe; it is then never retried by itself.
        ("not_idempotent", "INTEGER"),
        // Phase 5d (P2): 1 while the Master wants it frozen for a
        // higher-priority job, and the last value it sent the Worker.
        ("freeze_wanted", "INTEGER"),
        ("freeze_sent", "INTEGER"),
        // Phase 5d (P2) on a Worker that cannot freeze: 1 while it is being
        // stopped for a higher-priority job, to be queued again.
        ("preempted", "INTEGER"),
        // Phase 5d (E2): what it really used, from its cgroup (NULL: unknown).
        ("used_cpu_usec", "INTEGER"),
        ("used_memory_peak_bytes", "INTEGER"),
        // Alfa 1a: manifests of its input and result files (JSON lists of
        // artifact::Entry; NULL: none).
        ("inputs_json", "TEXT"),
        ("outputs_json", "TEXT"),
        // Alfa 1a: the batch it is a piece of, and the piece's range.
        ("batch_id", "TEXT"),
        ("batch_first", "INTEGER"),
        ("batch_last", "INTEGER"),
        // How many pieces its batch has: rows that are gone leave no other
        // trace (NULL: a batch from before schema 8 that may have lost some).
        ("batch_pieces", "INTEGER"),
        // Alfa 1a: the version of its type a Worker must run (e.g. the
        // same Blender for every piece of a render).
        ("req_type_version", "TEXT"),
        // Phase 7b: the data sheet its batch uses, set when its first piece
        // gets a Worker ("": none, its type is set by hand; NULL: not yet,
        // or not a piece).
        ("req_sheet", "TEXT"),
        // A second run of a slow batch piece (the job it copies): the
        // first of the two to complete counts, the other is cancelled.
        ("copy_of", "TEXT"),
        // Alfa 1b: the private network it runs in, and its address there.
        ("run_id", "TEXT"),
        ("net_address", "TEXT"),
        // Alfa 1b: its name in a service (head-0); the members it waits
        // for to be running ("head-0,head-1", NULL once they are), and
        // "name:port" of those whose port must answer before it starts.
        ("member_name", "TEXT"),
        ("wait_members", "TEXT"),
        ("wait_ports", "TEXT"),
        // Alfa 1b: when it ends for good, its whole service stops.
        ("member_critical", "INTEGER"),
        // Alfa 1c groups (NULL outside one): 1 while the group waits to be
        // placed all at once, 0 once placed; the restarts of the whole
        // group left; its `after` waits, set again when it starts again;
        // how long it may wait for room.
        ("group_hold", "INTEGER"),
        ("group_restarts", "INTEGER"),
        ("group_waits", "TEXT"),
        ("group_wait_secs", "INTEGER"),
        // Predictive Compute 1a: its result key, and the program SHA-256
        // that key expects (its result counts only if the Worker ran that).
        ("result_key", "TEXT"),
        ("result_program", "TEXT"),
        // FCC: the comparator its key was made with ("": byte for byte).
        ("result_comparator", "TEXT"),
        // Predictive Compute 1b: a speculative job is cancelled after this
        // moment unless a real request took it over (NULL: not speculative).
        ("useful_until_ms", "INTEGER"),
        // Hint brake: a hint's own --useful-for end, kept when a request
        // takes it over (useful_until_ms is then cleared); 0 in the
        // Master's confirmation copies (neither hint nor request), NULL in
        // a request.
        ("hint_until_ms", "INTEGER"),
        // S3-0: the id of its last sending (NULL: to a Worker that does not
        // speak protocol 9).
        ("attempt_id", "TEXT"),
        // S3-0: 1: it was waiting in the copy the database was restored
        // from; the Master may have sent it after that copy was made.
        ("maybe_sent", "INTEGER"),
        // Predictive Compute 1b: the job running the same request that this
        // one waits for; when it completes, this one takes its result.
        ("waits_for", "TEXT"),
    ] {
        if !columns.iter().any(|existing| existing == column) {
            connection.execute(
                &format!("ALTER TABLE jobs ADD COLUMN {column} {sql_type}"),
                [],
            )?;
        }
    }
    // Phase 7c: the data sheets that batches were split with, as their file
    // had them: they say how to join the results.
    connection.execute(
        "CREATE TABLE IF NOT EXISTS sheets (
             sha256 TEXT PRIMARY KEY NOT NULL,
             name TEXT NOT NULL,
             content BLOB NOT NULL,
             added_ms INTEGER NOT NULL
         )",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_by_batch ON jobs (batch_id) WHERE batch_id IS NOT NULL",
        [],
    )?;
    // The dispatcher looks for slow batch pieces and their copies twice a
    // second: without these it would read every piece ever queued.
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_running_pieces ON jobs (state)
         WHERE batch_id IS NOT NULL AND state = 'running'",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_by_copy ON jobs (copy_of) WHERE copy_of IS NOT NULL",
        [],
    )?;
    // The hint brake looks for requests of a type by when they came.
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_by_type_created ON jobs (job_type, created_ms)",
        [],
    )?;
    // A new batch reads its type's last pieces (see `type_factors`).
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_pieces_by_type ON jobs (job_type, finished_ms)
         WHERE batch_id IS NOT NULL AND state = 'completed'",
        [],
    )?;
    // The relay reads the jobs in networks every second, and the
    // dispatcher the waiting and critical service members twice a second
    // (Alfa 1b).
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_by_run ON jobs (run_id, state) WHERE run_id IS NOT NULL",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_waiting_members ON jobs (state)
         WHERE wait_members IS NOT NULL",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_critical_members ON jobs (state)
         WHERE member_critical = 1",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_held_groups ON jobs (state) WHERE group_hold = 1",
        [],
    )?;
    // The dispatcher's pass (twice a second, and on every new or ended
    // job) reads the running, dispatched and queued jobs: without these it
    // read the whole table (8-10 ms each with 33 000 jobs, 12 % of a core).
    // Partial, so a query for completed jobs keeps its own index.
    connection.execute(
        &format!(
            "CREATE INDEX IF NOT EXISTS jobs_active ON jobs (state, dispatch_session)
             WHERE state IN {ACTIVE_STATES}"
        ),
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_running ON jobs (dispatch_session)
         WHERE state = 'running'",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_queued ON jobs (waits_for) WHERE state = 'queued'",
        [],
    )?;
    // R6: the attempt each output chunk belongs to (NULL: from before).
    let logs_have_attempt = connection
        .prepare("PRAGMA table_info(job_logs)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .iter()
        .any(|column| column == "attempt");
    if !logs_have_attempt {
        connection.execute("ALTER TABLE job_logs ADD COLUMN attempt INTEGER", [])?;
    }
    Ok(())
}

// ---------------------------------------------------------------- CLI side

#[derive(Clone)]
pub struct SubmitOptions {
    /// `None`: the Master chooses (Phase 5a).
    pub node: Option<String>,
    pub job_type: String,
    pub args: Vec<String>,
    /// `None`: [`DEFAULT_TIMEOUT_SECS`], or less if the job type allows less.
    pub timeout_secs: Option<u64>,
    pub retries: u32,
    /// Failure causes that use those retries ([`RETRY_CAUSES`]); empty:
    /// only `disconnect`.
    pub retry_on: Vec<String>,
    /// -1 low, 0 normal, 1 high: higher goes first, then older.
    pub priority: i64,
    pub memory_max_bytes: Option<u64>,
    pub cpu_millicores: Option<u32>,
    pub pids_max: Option<u64>,
    /// Minimum logical CPUs the Worker must have.
    pub min_cpus: Option<u32>,
    /// Minimum memory the Worker must have available when the job arrives.
    pub min_memory_bytes: Option<u64>,
    /// Accepted CPU architectures; empty accepts any.
    pub architectures: Vec<String>,
    /// Alfa 1a: input files on this machine, and the path each gets in the
    /// job's in/ folder.
    pub files: Vec<(PathBuf, String)>,
    /// Alfa 1a: only Workers whose job type declares this version.
    pub type_version: Option<String>,
    /// Alfa 1b: the private network it joins, shared with the other jobs
    /// submitted with the same name while they run.
    pub network: Option<String>,
    /// Predictive Compute 1b: a speculative job, useful for this many
    /// seconds (then cancelled if nobody asked for it).
    pub useful_for_secs: Option<u64>,
    /// `--at`: it does not start before this instant ([`parse_at`]).
    pub not_before_ms: Option<i64>,
}

/// `--at`: `HH:MM`, the next time this machine's clock shows it, or
/// `YYYY-MM-DD HH:MM`. As an instant, so changing the time zone later does
/// not move it. Of an hour that the clock change repeats, the second one.
pub fn parse_at(text: &str) -> Result<i64> {
    at_instant(text, now_unix_ms()?)
}

fn at_instant(text: &str, now_ms: i64) -> Result<i64> {
    let sql = Connection::open_in_memory()?;
    let shape = |pattern: &str| {
        text.len() == pattern.len()
            && text.bytes().zip(pattern.bytes()).all(|(byte, like)| {
                if like == b'0' {
                    byte.is_ascii_digit()
                } else {
                    byte == like
                }
            })
    };
    // SQLite moves an hour that does not exist (and 30 February) without a
    // word: only a time that reads the same on the way back is right.
    let instant = |local: &str| -> Result<i64> {
        let secs: Option<i64> = sql.query_row(
            "SELECT secs FROM (SELECT CAST(strftime('%s', ?1, 'utc') AS INTEGER) AS secs)
             WHERE strftime('%Y-%m-%d %H:%M', secs, 'unixepoch', 'localtime') = ?1
             UNION ALL SELECT NULL LIMIT 1",
            [local],
            |row| row.get(0),
        )?;
        let secs = secs.with_context(|| {
            fusion_i18n::t!(
                "--at: {local} does not exist on this machine's clock",
                "--at: {local} no existe en el reloj de este equipo"
            )
        })?;
        Ok(secs * 1000)
    };
    if shape("00:00") {
        let day = |change: &str| -> Result<String> {
            Ok(sql.query_row(
                "SELECT strftime('%Y-%m-%d', ?1, 'unixepoch', 'localtime', ?2)",
                params![now_ms / 1000, change],
                |row| row.get(0),
            )?)
        };
        let today = instant(&format!("{} {text}", day("+0 days")?));
        match today {
            Ok(at) if at <= now_ms => {}
            other => return other,
        }
        return instant(&format!("{} {text}", day("+1 day")?));
    }
    if !shape("0000-00-00 00:00") {
        bail!(fusion_i18n::t!(
            "--at {text:?}: use HH:MM or \"YYYY-MM-DD HH:MM\"",
            "--at {text:?}: usa HH:MM o \"AAAA-MM-DD HH:MM\""
        ));
    }
    let at = instant(text)?;
    if at <= now_ms {
        bail!(fusion_i18n::t!(
            "--at {text}: that time has already passed",
            "--at {text}: esa hora ya ha pasado"
        ));
    }
    Ok(at)
}

/// An instant as this machine's clock shows it, with its distance to UTC:
/// `2026-12-24 23:00 (UTC+01:00)`.
fn local_time(at_ms: i64) -> Result<String> {
    Ok(Connection::open_in_memory()?.query_row(
        "SELECT strftime('%Y-%m-%d %H:%M', ?1, 'unixepoch', 'localtime') || ' (UTC' ||
                CASE WHEN away < 0 THEN '-' ELSE '+' END || strftime('%H:%M', abs(away), 'unixepoch') || ')'
         FROM (SELECT CAST(strftime('%s', ?1, 'unixepoch', 'localtime') AS INTEGER) - ?1 AS away)",
        [at_ms / 1000],
        |row| row.get(0),
    )?)
}

/// What `--at` means, said when the job or batch is queued.
pub(crate) fn say_at(not_before_ms: Option<i64>, files: bool) -> Result<()> {
    let Some(at) = not_before_ms else {
        return Ok(());
    };
    let time = local_time(at)?;
    println!(
        "{}",
        t!(
            "It starts at {time}, or as soon after that as the Master and a Worker are ready.",
            "Empieza el {time}, o en cuanto el Master y un Worker estén listos después."
        )
    );
    if files {
        println!(
            "{}",
            t!(
                "Its files were copied now: what you change in them later does not go in.",
                "Sus archivos se han copiado ahora: lo que cambies después en ellos no entra."
            )
        );
    }
    Ok(())
}

pub fn submit_job(data_dir: &Path, options: SubmitOptions) -> Result<String> {
    let chosen = options.node.is_some();
    let (at, files) = (options.not_before_ms, !options.files.is_empty());
    let (job_id, node_name) = queue_job(data_dir, options)?;
    if chosen {
        println!(
            "{}",
            t!(
                "Job {job_id} queued on {node_name}.",
                "Trabajo {job_id} en cola en {node_name}."
            )
        );
    } else {
        println!(
            "{}",
            t!(
                "Job {job_id} queued; the Master chooses its Worker.",
                "Trabajo {job_id} en cola; el Master elige su Worker."
            )
        );
        println!(
            "{}",
            t!(
                "See where and why with: fusion job show {job_id}",
                "Dónde y por qué: fusion job show {job_id}"
            )
        );
    }
    say_at(at, files)?;
    println!(
        "{}",
        t!(
            "Follow it with: fusion job logs {job_id} --follow",
            "Para seguirlo: fusion job logs {job_id} --follow"
        )
    );
    Ok(job_id)
}

/// Checks and queues a job: its ID and the name of its Worker (empty
/// when the Master chooses).
pub(crate) fn queue_job(data_dir: &Path, options: SubmitOptions) -> Result<(String, String)> {
    use rusqlite::TransactionBehavior::Immediate;
    let mut connection = open_database(data_dir)?;
    // Copied before the queue is locked: gigabytes take seconds, and nobody
    // else, the Master included, could write meanwhile. Tried first without
    // them, and undone: nothing is copied for a job that is refused anyway.
    let inputs = if options.files.is_empty() {
        Vec::new()
    } else {
        let trial = connection.transaction_with_behavior(Immediate)?;
        queue_piece(&trial, options.clone(), &[], None)?;
        trial.rollback()?;
        store_inputs(data_dir, &options.files)?
    };
    // Immediate: two jobs sent at once to one --network never take the
    // same free address.
    let transaction = connection.transaction_with_behavior(Immediate)?;
    let queued = queue_piece(&transaction, options, &inputs, None)?;
    transaction.commit()?;
    Ok(queued)
}

/// One piece of a batch (Alfa 1a): its batch, its range and how many pieces
/// the batch has.
pub(crate) struct Piece<'a> {
    pub batch_id: &'a str,
    pub first: u64,
    pub last: u64,
    pub pieces: u64,
}

/// `inputs`: its files, already in the store (see [`store_inputs`]).
pub(crate) fn queue_piece(
    connection: &Connection,
    options: SubmitOptions,
    inputs: &[artifact::Entry],
    piece: Option<Piece<'_>>,
) -> Result<(String, String)> {
    if options.job_type.is_empty() || options.job_type.len() > 64 {
        bail!(
            "{}",
            fusion_i18n::t!(
                "job type must contain 1 to 64 characters",
                "el tipo de trabajo debe tener de 1 a 64 caracteres"
            )
        );
    }
    if options.timeout_secs == Some(0) {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--timeout must be greater than zero",
                "--timeout debe ser mayor que cero"
            )
        );
    }
    if options.retries > 10 {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--retries must be 10 or less",
                "--retries debe ser 10 o menos"
            )
        );
    }
    if options.pids_max == Some(0) {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--pids must be greater than zero",
                "--pids debe ser mayor que cero"
            )
        );
    }
    if options.min_cpus == Some(0) {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--min-cpus must be greater than zero",
                "--min-cpus debe ser mayor que cero"
            )
        );
    }
    if options.min_memory_bytes == Some(0) {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--min-memory must be greater than zero",
                "--min-memory debe ser mayor que cero"
            )
        );
    }
    let mut retry_on: Vec<&str> = Vec::new();
    for cause in &options.retry_on {
        let Some(known) = RETRY_CAUSES.iter().find(|known| **known == cause.as_str()) else {
            bail!(fusion_i18n::t!(
                "--retry-on: unknown cause {cause:?} (use {})",
                "--retry-on: causa desconocida {cause:?} (usa {})",
                RETRY_CAUSES.join(", ")
            ));
        };
        if !retry_on.contains(known) {
            retry_on.push(known);
        }
    }
    if retry_on.is_empty() {
        retry_on.push("disconnect");
    }
    if !(-1..=1).contains(&options.priority) {
        bail!(
            "{}",
            fusion_i18n::t!(
                "priority must be -1, 0 or 1",
                "la prioridad debe ser -1, 0 o 1"
            )
        );
    }
    let priority = match options.useful_for_secs {
        None => options.priority,
        Some(secs) if !(1..=7 * 86_400).contains(&secs) => {
            bail!(fusion_i18n::t!(
                "--useful-for: from 1 second to 7 days",
                "--useful-for: de 1 segundo a 7 días"
            ))
        }
        Some(_) if options.node.is_some() || options.network.is_some() => bail!(
            "{}",
            fusion_i18n::t!(
                "--speculative: the Master chooses its Worker (one where its type is cacheable), without --node or --network",
                "--speculative: el Master elige su Worker (uno donde su tipo sea cacheable), sin --node ni --network"
            )
        ),
        Some(_) => SPECULATIVE,
    };
    let mut architectures = Vec::new();
    for name in &options.architectures {
        let architecture =
            fusion_discovery::normalize_architecture(name).context("--architectures")?;
        if !architectures.contains(&architecture) {
            architectures.push(architecture);
        }
    }
    let (node_id, node_name) = match &options.node {
        Some(node) => resolve_node(connection, node)?,
        None => (UNCHOSEN.to_owned(), String::new()),
    };
    if options.node.is_some() && is_revoked(connection, &node_id)? {
        bail!(
            "{}",
            fusion_i18n::t!(
                "{node_name} ({node_id}) has been revoked; it cannot receive jobs",
                "{node_name} ({node_id}) está revocado; no puede recibir trabajos"
            )
        );
    }
    let net_address = match &options.network {
        Some(run) => Some(network_address(connection, run)?),
        None => None,
    };
    let job_id = uuid::Uuid::new_v4().to_string();
    connection.execute(
        "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state, max_attempts,
                           created_ms, memory_max_bytes, cpu_millicores, pids_max,
                           req_min_cpus, req_min_memory_bytes, req_architectures,
                           timeout_default, placement, priority, retry_on, inputs_json,
                           batch_id, batch_first, batch_last, req_type_version,
                           run_id, net_address, useful_until_ms, hint_until_ms, batch_pieces,
                           not_before_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, 'queued', ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                 ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?25, ?26, ?27)",
        params![
            job_id,
            node_id,
            options.job_type,
            serde_json::to_string(&options.args)?,
            i64::try_from(options.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS)).with_context(
                || fusion_i18n::t!("--timeout is too large", "--timeout es demasiado grande")
            )?,
            i64::from(options.retries) + 1,
            now_unix_ms()?,
            options
                .memory_max_bytes
                .map(i64::try_from)
                .transpose()
                .with_context(|| fusion_i18n::t!(
                    "--memory is too large",
                    "--memory es demasiado grande"
                ))?,
            options.cpu_millicores,
            options
                .pids_max
                .map(i64::try_from)
                .transpose()
                .with_context(|| fusion_i18n::t!(
                    "--pids is too large",
                    "--pids es demasiado grande"
                ))?,
            options.min_cpus,
            options
                .min_memory_bytes
                .map(i64::try_from)
                .transpose()
                .with_context(|| fusion_i18n::t!(
                    "--min-memory is too large",
                    "--min-memory es demasiado grande"
                ))?,
            (!architectures.is_empty()).then(|| architectures.join(",")),
            options.timeout_secs.is_none(),
            options.node.is_none().then_some(CHOOSING),
            priority,
            retry_on.join(","),
            (!inputs.is_empty())
                .then(|| serde_json::to_string(&inputs))
                .transpose()?,
            piece.as_ref().map(|piece| piece.batch_id),
            piece
                .as_ref()
                .map(|piece| i64::try_from(piece.first))
                .transpose()?,
            piece
                .as_ref()
                .map(|piece| i64::try_from(piece.last))
                .transpose()?,
            options.type_version,
            options.network,
            net_address,
            options
                .useful_for_secs
                .map(|secs| -> Result<i64> { Ok(now_unix_ms()? + i64::try_from(secs)? * 1000) })
                .transpose()?,
            piece
                .as_ref()
                .map(|piece| i64::try_from(piece.pieces))
                .transpose()?,
            options.not_before_ms,
        ],
    )?;
    Ok((job_id, node_name))
}

/// "address name" for each named member of `run` that waits or runs.
fn run_hosts(connection: &Connection, run: &str) -> Result<Vec<String>> {
    Ok(connection
        .prepare_cached(
            "SELECT net_address, member_name FROM jobs WHERE run_id = ?1
             AND member_name IS NOT NULL AND state IN ('queued', 'dispatched', 'running')
             ORDER BY member_name",
        )?
        .query_map([run], |row| {
            let address: String = row.get(0)?;
            let name: String = row.get(1)?;
            let address = address.split('/').next().unwrap_or_default().to_owned();
            Ok(format!("{address} {name}"))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// The first free address of the private network `run`: one not taken by
/// a job of it that waits or runs.
fn network_address(connection: &Connection, run: &str) -> Result<String> {
    if run.is_empty()
        || run.len() > 64
        || !run
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!(
            "{}",
            fusion_i18n::t!(
                "--network: use 1 to 64 letters, digits, - or _",
                "--network: usa de 1 a 64 letras, cifras, - o _"
            )
        );
    }
    let taken = connection
        .prepare_cached(
            "SELECT net_address FROM jobs WHERE run_id = ?1
             AND state IN ('queued', 'dispatched', 'running')",
        )?
        .query_map([run], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    (1..=254)
        .map(|host| format!("10.77.0.{host}/24"))
        .find(|address| !taken.contains(address))
        .with_context(|| {
            fusion_i18n::t!(
                "network {run} already has 254 jobs",
                "la red {run} ya tiene 254 trabajos"
            )
        })
}

/// Job files are kept this long after their job ends (Alfa 1a).
pub const KEEP_FILES: Duration = Duration::from_secs(7 * 86_400);

/// Every hour: [`clean_files`].
pub async fn clean_files_hourly(data_dir: PathBuf) {
    let mut tick = tokio::time::interval(Duration::from_secs(3600));
    loop {
        tick.tick().await;
        let dir = data_dir.clone();
        match tokio::task::spawn_blocking(move || clean_files(&dir)).await {
            Ok(Ok(0)) => {}
            Ok(Ok(count)) => println!(
                "{}",
                t!(
                    "Deleted {count} job file(s) no job needs any more.",
                    "Borrados {count} archivo(s) de trabajos que ya no necesita ningún trabajo."
                )
            ),
            Ok(Err(error)) => eprintln!(
                "{}",
                t!(
                    "WARNING: cleaning job files failed: {error:#}",
                    "AVISO: falló la limpieza de archivos de trabajos: {error:#}"
                )
            ),
            Err(_) => {}
        }
    }
}

/// Deletes from the store the files no job needs: not used by a job that
/// waits, runs or ended less than [`KEEP_FILES`] ago; a batch's pieces
/// count from the end of its last one. Also leftovers of
/// cut uploads. A file stored in the last hour stays (its job may be
/// being created). Returns how many files it deleted.
pub(crate) fn clean_files(data_dir: &Path) -> Result<usize> {
    let store = artifact_store(data_dir);
    let young = Duration::from_secs(3600);
    artifact::remove_stale(store.dir(), young, |name| {
        name.starts_with("upload-") || name.starts_with(".tmp")
    });
    if !store.dir().is_dir() {
        return Ok(0);
    }
    let connection = open_database(data_dir)?;
    let cutoff = now_unix_ms()? - i64::try_from(KEEP_FILES.as_millis()).unwrap_or(i64::MAX);
    let mut needed = std::collections::HashSet::new();
    // Predictive Compute 1a: a result nobody used for as long is dropped;
    // the others keep their files. Disputes stay, without files.
    connection.execute(
        "DELETE FROM results WHERE state != 'disputed' AND used_ms < ?1",
        [cutoff],
    )?;
    let mut kept =
        connection.prepare("SELECT outputs_json FROM results WHERE state != 'disputed'")?;
    for json in kept.query_map([], |row| row.get::<_, String>(0))? {
        let entries: Vec<artifact::Entry> =
            serde_json::from_str(&json?).context("stored results")?;
        needed.extend(entries.into_iter().map(|entry| entry.sha256));
    }
    drop(kept);
    let mut statement = connection.prepare(
        "SELECT inputs_json, outputs_json FROM jobs
         WHERE (inputs_json IS NOT NULL OR outputs_json IS NOT NULL)
           AND (finished_ms IS NULL OR finished_ms >= ?1 OR state IN ('queued', 'dispatched', 'running')
                OR batch_id IN (
                    SELECT batch_id FROM jobs WHERE batch_id IS NOT NULL
                       AND (finished_ms IS NULL OR finished_ms >= ?1
                            OR state IN ('queued', 'dispatched', 'running'))))",
    )?;
    let rows = statement.query_map([cutoff], |row| {
        Ok((
            row.get::<_, Option<String>>(0)?,
            row.get::<_, Option<String>>(1)?,
        ))
    })?;
    for row in rows {
        let (inputs, outputs) = row?;
        for json in [inputs, outputs].into_iter().flatten() {
            let entries: Vec<artifact::Entry> = serde_json::from_str(&json).with_context(|| {
                fusion_i18n::t!("stored job files", "archivos guardados del trabajo")
            })?;
            needed.extend(entries.into_iter().map(|entry| entry.sha256));
        }
    }
    store.remove_unneeded(young, |id| needed.contains(id))
}

/// Where the Master keeps job files (Alfa 1a).
pub fn artifact_store(data_dir: &Path) -> artifact::Store {
    artifact::Store::new(data_dir.join("artifacts"))
}

/// Copies a job's input files into the store; returns their manifest. Never
/// inside a transaction: it can take many seconds.
pub(crate) fn store_inputs(
    data_dir: &Path,
    files: &[(PathBuf, String)],
) -> Result<Vec<artifact::Entry>> {
    // Names, sizes and count first: nothing is copied for a job that is
    // refused anyway.
    let mut planned = Vec::new();
    for (source, path) in files {
        let metadata =
            fs::metadata(source).with_context(|| format!("--file {}", source.display()))?;
        if !metadata.is_file() {
            bail!(fusion_i18n::t!(
                "--file {}: not a regular file",
                "--file {}: no es un archivo normal",
                source.display()
            ));
        }
        planned.push(artifact::Entry {
            path: path.clone(),
            sha256: "0".repeat(64),
            size: metadata.len(),
            executable: false,
        });
    }
    artifact::check_manifest(&planned).context("--file")?;
    let store = artifact_store(data_dir);
    artifact::ensure_room(store.dir(), planned.iter().map(|entry| entry.size).sum())
        .context("--file")?;
    let mut entries = Vec::new();
    for (source, path) in files {
        let metadata =
            fs::metadata(source).with_context(|| format!("--file {}", source.display()))?;
        let (sha256, size) = store
            .add_file(source)
            .with_context(|| format!("--file {}", source.display()))?;
        entries.push(artifact::Entry {
            path: path.clone(),
            sha256,
            size,
            executable: metadata.permissions().mode() & 0o111 != 0,
        });
    }
    artifact::check_manifest(&entries).context("--file")?;
    Ok(entries)
}

/// `--file PATH` or `PATH=NAME`: the file and its path in the job's in/.
pub fn file_argument(argument: &str) -> (PathBuf, String) {
    // A file whose own name has `=` in it is taken whole.
    let whole = Path::new(argument).exists();
    match argument.rsplit_once('=').filter(|_| !whole) {
        Some((source, name)) if !source.is_empty() => (PathBuf::from(source), name.to_owned()),
        _ => {
            let source = PathBuf::from(argument);
            let name = source
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            (source, name)
        }
    }
}

pub(crate) fn manifest(
    connection: &Connection,
    job_id: &str,
    column: &str,
) -> Result<Vec<artifact::Entry>> {
    let json: Option<String> = connection.query_row(
        &format!("SELECT {column} FROM jobs WHERE job_id = ?1"),
        [job_id],
        |row| row.get(0),
    )?;
    Ok(match json {
        Some(json) => serde_json::from_str(&json).with_context(|| {
            fusion_i18n::t!("stored job files", "archivos guardados del trabajo")
        })?,
        None => Vec::new(),
    })
}

/// `fusion job fetch`: a finished job's results into `dir`.
pub fn fetch_outputs(data_dir: &Path, job: &str, dir: Option<PathBuf>) -> Result<()> {
    let connection = open_database(data_dir)?;
    let job_id = resolve_job_id(&connection, job)?;
    let state: String = connection.query_row(
        "SELECT state FROM jobs WHERE job_id = ?1",
        [&job_id],
        |row| row.get(0),
    )?;
    if state != "completed" {
        let state = state_name(&state);
        bail!(
            "{}",
            t!(
                "job {job_id} is {state}: only a completed job has results",
                "el trabajo {job_id} está {state}: solo uno terminado tiene resultados"
            )
        );
    }
    let outputs = manifest(&connection, &job_id, "outputs_json")?;
    artifact::check_manifest(&outputs)?;
    let dir = dir.unwrap_or_else(|| PathBuf::from(&job_id));
    write_outputs(data_dir, &outputs, &dir)
}

pub(crate) fn results_deleted() -> String {
    let days = KEEP_FILES.as_secs() / 86_400;
    t!(
        "the results were deleted: job files are kept {days} days after the job ends",
        "los resultados se borraron: los archivos se guardan {days} días después de terminar el trabajo"
    )
}

/// Writes result files from the store into `dir`. The limits of a job are
/// checked by the caller: a batch may leave more.
pub(crate) fn write_outputs(
    data_dir: &Path,
    outputs: &[artifact::Entry],
    dir: &Path,
) -> Result<()> {
    // Checked again here: these paths are written on this machine.
    artifact::check_paths(outputs)?;
    let store = artifact_store(data_dir);
    if outputs
        .iter()
        .any(|entry| store.path(&entry.sha256).is_none())
    {
        bail!("{}", results_deleted());
    }
    // Without the owner's reserve: the owner is who asks for them.
    let needed = outputs
        .iter()
        .fold(0u64, |total, entry| total.saturating_add(entry.size));
    if let Some((free, _)) = artifact::disk_space(artifact::nearest(dir)) {
        if free < needed {
            let (needed, free) = (format_bytes(needed), format_bytes(free));
            bail!(t!(
                "not enough disk for the results: {needed} needed, {free} free. Nothing was copied",
                "no hay sitio en el disco para los resultados: hacen falta {needed} y quedan {free}. No se ha copiado nada"
            ));
        }
    }
    // All of them before the first is written: a damaged one must not leave
    // a folder that looks like the results.
    for entry in outputs {
        store
            .check(&entry.sha256)
            .with_context(|| entry.path.clone())?;
    }
    extract_all(&store, outputs, dir)?;
    let (count, folder) = (outputs.len(), dir.display());
    println!(
        "{}",
        t!(
            "{count} result file(s) in {folder}",
            "{count} archivo(s) de resultado en {folder}"
        )
    );
    Ok(())
}

/// Writes files from the store into `dir`. Their paths must be checked
/// already (`check_manifest`).
pub(crate) fn extract_all<'a>(
    store: &artifact::Store,
    files: impl IntoIterator<Item = &'a artifact::Entry>,
    dir: &Path,
) -> Result<()> {
    for entry in files {
        let target = dir.join(&entry.path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        store
            .extract(&entry.sha256, &target)
            .with_context(|| entry.path.clone())?;
        if entry.executable {
            fs::set_permissions(&target, fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

pub(crate) fn to_proto(entry: artifact::Entry) -> ArtifactEntry {
    ArtifactEntry {
        path: entry.path,
        sha256: entry.sha256,
        size: entry.size,
        executable: entry.executable,
    }
}

fn from_proto(entry: &ArtifactEntry) -> artifact::Entry {
    artifact::Entry {
        path: entry.path.clone(),
        sha256: entry.sha256.clone(),
        size: entry.size,
        executable: entry.executable,
    }
}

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
fn percentile(values: &[i64], p: usize) -> i64 {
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
    );
    let (memory, cpu, pids, eff_memory, eff_cpu, eff_pids, enforced): LimitRow = connection
        .query_row(
        "SELECT memory_max_bytes, cpu_millicores, pids_max, eff_memory_max_bytes, eff_cpu_millicores,
                eff_pids_max, limits_enforced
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

pub fn cancel_job(data_dir: &Path, job: &str) -> Result<()> {
    let (job_id, before_start) = cancel(data_dir, job)?;
    if before_start {
        println!(
            "{}",
            t!(
                "Job {job_id} cancelled before it started.",
                "Trabajo {job_id} cancelado antes de empezar."
            )
        );
    } else {
        println!(
            "{}",
            t!(
                "Cancellation requested for job {job_id}. The Master will stop it on the Worker.",
                "Cancelación pedida para el trabajo {job_id}. El Master lo parará en el Worker."
            )
        );
    }
    Ok(())
}

/// Cancels a job: its ID, and whether it had not started yet (otherwise
/// the Master stops it on its Worker).
pub(crate) fn cancel(data_dir: &Path, job: &str) -> Result<(String, bool)> {
    let mut connection = open_database(data_dir)?;
    let job_id = resolve_job_id(&connection, job)?;
    let now = now_unix_ms()?;
    // Both at once: it may go back to the queue in between.
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let queued = transaction.execute(
        "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, finished_ms = ?2,
                message = 'cancelled before it started'
         WHERE job_id = ?1 AND state = 'queued'",
        params![job_id, now],
    )?;
    if queued == 1 {
        transaction.commit()?;
        return Ok((job_id, true));
    }
    let active = transaction.execute(
        &format!(
            "UPDATE jobs SET cancel_requested = 1, preempted = 0
             WHERE job_id = ?1 AND state IN {ACTIVE_STATES}"
        ),
        [&job_id],
    )?;
    transaction.commit()?;
    if active == 1 {
        return Ok((job_id, false));
    }
    let state: String = connection.query_row(
        "SELECT state FROM jobs WHERE job_id = ?1",
        [&job_id],
        |row| row.get(0),
    )?;
    let state = state_name(&state);
    bail!(t!(
        "job {job_id} already finished ({state})",
        "el trabajo {job_id} ya terminó ({state})"
    ))
}

/// R2: the user queues again a job that ended without completing (one
/// more attempt, chosen again if the Master chose its Worker).
pub fn retry_job(data_dir: &Path, job: &str) -> Result<()> {
    let job_id = retry(data_dir, job)?;
    println!(
        "{}",
        t!(
            "Job {job_id} queued again.",
            "Trabajo {job_id} otra vez en cola."
        )
    );
    println!(
        "{}",
        t!(
            "Follow it with: fusion job logs {job_id} --follow",
            "Para seguirlo: fusion job logs {job_id} --follow"
        )
    );
    Ok(())
}

/// Queues again a job that ended without completing; its ID.
pub(crate) fn retry(data_dir: &Path, job: &str) -> Result<String> {
    let connection = open_database(data_dir)?;
    let job_id = resolve_job_id(&connection, job)?;
    let grouped: bool = connection.query_row(
        "SELECT group_hold IS NOT NULL FROM jobs WHERE job_id = ?1",
        [&job_id],
        |row| row.get(0),
    )?;
    if grouped {
        bail!(t!(
            "job {job_id} is a member of a group, which starts only whole: start the service again",
            "el trabajo {job_id} es miembro de un grupo, que solo arranca entero: arranca el servicio de nuevo"
        ));
    }
    let why = t!(
        "queued again by the user (fusion job retry)",
        "puesto otra vez en cola por el usuario (fusion job retry)"
    );
    if !queue_again(&connection, &job_id, false, &why)? {
        let state: String = connection.query_row(
            "SELECT state FROM jobs WHERE job_id = ?1",
            [&job_id],
            |row| row.get(0),
        )?;
        let state = state_name(&state);
        bail!(t!(
            "job {job_id} is {state}; only a job that ended without completing can be retried",
            "el trabajo {job_id} está {state}; solo se puede reintentar uno que terminó sin completarse"
        ));
    }
    Ok(job_id)
}

/// Queues again a job that ended (one that completed only with
/// `completed_too`), forgetting what it left; `false` if it is not one.
pub(crate) fn queue_again(
    connection: &Connection,
    job_id: &str,
    completed_too: bool,
    why: &str,
) -> Result<bool> {
    let changed = connection.execute(
        &format!(
            "UPDATE jobs SET state = 'queued', max_attempts = attempts + 1, dispatch_session = NULL,
                    cancel_requested = 0, cancel_sent = 0, preempted = 0, exit_code = NULL,
                    message = NULL, finished_ms = NULL, not_before_ms = NULL, outputs_json = NULL,
                    maybe_sent = NULL,
                    node_id = CASE WHEN placement IS NULL THEN node_id ELSE '' END,
                    placement = CASE WHEN placement IS NULL THEN NULL ELSE '{CHOOSING}' END
             WHERE job_id = ?1 AND state NOT IN {ACTIVE_STATES} AND state != 'queued'
               AND (?2 OR state != 'completed')"
        ),
        params![job_id, completed_too],
    )?;
    if changed == 0 {
        return Ok(false);
    }
    // In a private network its address may have gone to another job.
    let network: Option<(String, String)> = connection
        .query_row(
            "SELECT run_id, net_address FROM jobs WHERE job_id = ?1 AND run_id IS NOT NULL",
            [job_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((run, address)) = network {
        let taken: bool = connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE run_id = ?1 AND net_address = ?2
                 AND job_id != ?3 AND state IN ('queued', 'dispatched', 'running'))",
            params![run, address, job_id],
            |row| row.get(0),
        )?;
        if taken {
            let free = network_address(connection, &run)?;
            connection.execute(
                "UPDATE jobs SET net_address = ?2 WHERE job_id = ?1",
                params![job_id, free],
            )?;
        }
    }
    append_system_log(connection, job_id, why)?;
    Ok(true)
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

pub(crate) fn resolve_node(connection: &Connection, node: &str) -> Result<(String, String)> {
    let mut statement = connection
        .prepare("SELECT node_id, node_name FROM nodes WHERE node_id = ?1 OR node_name = ?1")?;
    let matches = statement
        .query_map([node], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    match matches.len() {
        0 => bail!(
            "{}",
            fusion_i18n::t!(
                "unknown node {node:?}; see `fusion nodes list`",
                "nodo desconocido {node:?}; mira `fusion nodes list`"
            )
        ),
        1 => Ok(matches.into_iter().next().expect("one match")),
        _ => bail!(
            "{}",
            fusion_i18n::t!(
                "several nodes are named {node:?}; use the node ID",
                "varios nodos se llaman {node:?}; usa el ID del nodo"
            )
        ),
    }
}

/// Accepts a full job ID or a unique prefix of at least 4 characters.
pub(crate) fn resolve_job_id(connection: &Connection, job: &str) -> Result<String> {
    if job.len() < 4
        || !job
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    {
        bail!(
            "{}",
            fusion_i18n::t!(
                "give the job ID or a prefix of at least 4 characters",
                "da el ID del trabajo o un prefijo de al menos 4 caracteres"
            )
        );
    }
    let mut statement =
        connection.prepare("SELECT job_id FROM jobs WHERE job_id LIKE ?1 || '%' LIMIT 2")?;
    let matches = statement
        .query_map([job.to_ascii_lowercase()], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    match matches.len() {
        0 => bail!(
            "{}",
            fusion_i18n::t!("unknown job {job}", "trabajo desconocido {job}")
        ),
        1 => Ok(matches.into_iter().next().expect("one match")),
        _ => bail!(
            "{}",
            fusion_i18n::t!(
                "job prefix {job} is ambiguous",
                "el prefijo {job} coincide con varios trabajos"
            )
        ),
    }
}

pub(crate) fn truncate(value: &str, width: usize) -> String {
    if value.chars().count() <= width {
        value.to_owned()
    } else {
        let mut short: String = value.chars().take(width - 1).collect();
        short.push('…');
        short
    }
}

// ------------------------------------------------------------- Master side

pub(crate) type CommandSender = mpsc::Sender<Result<MasterJobCommand, Status>>;

struct WorkerLink {
    session: String,
    commands: CommandSender,
}

/// Workers that currently hold an open job channel.
#[derive(Clone, Default)]
pub struct ConnectedWorkers(Arc<Mutex<HashMap<String, WorkerLink>>>);

impl ConnectedWorkers {
    /// Drops the link only if it still belongs to `session`.
    pub(crate) fn remove_session(&self, node_id: &str, session: &str) {
        let mut map = self.0.lock().expect("worker map lock");
        if map.get(node_id).is_some_and(|link| link.session == session) {
            map.remove(node_id);
        }
    }

    /// The current session and command channel of a connected node.
    pub(crate) fn sender(&self, node_id: &str) -> Option<(String, CommandSender)> {
        self.0
            .lock()
            .expect("worker map lock")
            .get(node_id)
            .map(|link| (link.session.clone(), link.commands.clone()))
    }

    /// Tests: `node_id` holds a job channel (its commands go nowhere).
    #[cfg(test)]
    pub(crate) fn connect_for_test(&self, node_id: &str) {
        let (commands, _) = mpsc::channel(1);
        self.0.lock().expect("worker map lock").insert(
            node_id.to_owned(),
            WorkerLink {
                session: "test".to_owned(),
                commands,
            },
        );
    }

    /// The nodes with an open job channel now.
    pub(crate) fn node_ids(&self) -> Vec<String> {
        self.0
            .lock()
            .expect("worker map lock")
            .keys()
            .cloned()
            .collect()
    }

    fn snapshot(&self) -> Vec<(String, String, CommandSender)> {
        self.0
            .lock()
            .expect("worker map lock")
            .iter()
            .map(|(node_id, link)| (node_id.clone(), link.session.clone(), link.commands.clone()))
            .collect()
    }
}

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
            match held_nodes(&connection, true) {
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
            if let Err(error) = copy_slow_pieces(&connection) {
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
                    run_id IS NOT NULL, pids_max, req_sheet";

type WaitingJob = (
    String,
    crate::assign::Wanted,
    Option<String>,
    i64,
    Option<String>,
    bool,
);

/// A job waiting for a Worker: its ID, what it asks for, its placement,
/// priority, batch, and whether it is a copy of a slow piece.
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
    ))
}

/// Phase 5a: gives the jobs sent without `--node` a Worker among the
/// `connected` ones, by priority and then oldest first, and records why
/// (or why they wait).
// shortcut: a waiting high-priority job does not reserve a busy Worker, so
// smaller jobs that fit (with --cpus/--memory) can keep it busy; add a
// reservation if that starves anyone.
fn assign_waiting(
    connection: &Connection,
    connected: &[String],
    support: impl Fn(&str) -> Option<fusion_proto::v1::JobSupport>,
) -> Result<()> {
    use crate::assign::{Choice, choose, preempt};
    expire_speculative(connection)?;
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
    // shortcut: at most one speculative job per Worker; a budget S in CPU and memory if one is not enough.
    let mut speculating: HashSet<String> = connection
        .prepare_cached(
            "SELECT DISTINCT node_id FROM jobs WHERE priority = ?1 AND node_id != ''
             AND state IN ('queued', 'dispatched', 'running')",
        )?
        .query_map([SPECULATIVE], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    // Per batch: each Worker's seconds per piece, and the pieces not given yet.
    let mut paces: HashMap<String, BatchPace> = HashMap::new();
    // Per batch without a sheet yet: the one its first piece here chose, and
    // the batches tied to it.
    let mut sheets: HashMap<String, Option<String>> = HashMap::new();
    let mut tied: HashSet<String> = HashSet::new();
    // Per type: whether its hints are braked (see hint_brake).
    let mut brakes: HashMap<String, Option<(i64, i64)>> = HashMap::new();
    // The files each Worker had in its last jobs (so has in its cache).
    let mut has: HashMap<String, HashSet<String>> = HashMap::new();
    for (job_id, mut wanted, placement, priority, batch_id, copy) in waiting {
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
            wanted.sheet = sheets
                .entry(batch_id.clone())
                .or_insert_with(|| crate::assign::batch_sheet(&wanted, &candidates))
                .clone();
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
        if let Some((node_id, name)) = result_holder(connection, &job_id, &wanted, &candidates)? {
            if let (Some(batch_id), Some(sheet)) = (untied, &wanted.sheet) {
                if tied.insert(batch_id.clone()) {
                    tie_to_sheet(connection, batch_id, sheet)?;
                }
            }
            connection.execute(
                "UPDATE jobs SET node_id = ?2, placement = ?3
                 WHERE job_id = ?1 AND node_id = '' AND state = 'queued'",
                params![
                    job_id,
                    node_id,
                    fusion_i18n::t!("chosen by the Master: {name}, which has or is computing the same result", "elegido por el Master: {name}, que tiene o está calculando el mismo resultado"
                    )
                ],
            )?;
            continue;
        }
        let speculative = priority == SPECULATIVE;
        if speculative {
            let braked = match brakes.get(&wanted.job_type) {
                Some(braked) => *braked,
                None => {
                    let braked = hint_brake(connection, &wanted.job_type, now_unix_ms()?)?;
                    brakes.insert(wanted.job_type.clone(), braked);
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
        let choice = match choose(&wanted, if speculative { &cacheable } else { &candidates }) {
            // A copy is only a spare run, and a speculative job uses only
            // free room: they never freeze or stop others.
            Choice::Wait(_) if speculative && cacheable.is_empty() => {
                Choice::Wait(fusion_i18n::t!(
                    "speculative: waiting for a Worker where its type is cacheable and no other speculative job runs",
                    "especulativo: esperando un Worker donde su tipo sea cacheable y no haya otro especulativo en marcha"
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
                    "UPDATE jobs SET node_id = ?2, placement = ?3
                     WHERE job_id = ?1 AND node_id = '' AND state = 'queued'",
                    params![job_id, node_id, why],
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
fn place_groups(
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
                    row.get::<_, String>(19)?,
                    row.get::<_, String>(20)?,
                    row.get::<_, bool>(21)?,
                    row.get::<_, Option<i64>>(22)?,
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
fn batch_pace(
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
fn recent_files(connection: &Connection, node: &str) -> Result<HashSet<String>> {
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
fn type_factors(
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

/// A batch piece that runs much longer than the batch's others (twice
/// their mean) once nothing of its batch waits: a copy is queued, for
/// another Worker, and the first of the two to complete counts. So one
/// slow or vanished Worker does not hold the whole batch back. Never for a
/// piece sent with --node (placement NULL): it stays where it was sent.
fn copy_slow_pieces(connection: &Connection) -> Result<()> {
    let now = now_unix_ms()?;
    let slow = connection
        .prepare_cached(
            "SELECT piece.job_id, ?1 - piece.started_ms,
                    (SELECT AVG(done.finished_ms - done.started_ms) FROM jobs AS done
                     WHERE done.batch_id = piece.batch_id AND done.state = 'completed')
             FROM jobs AS piece
             WHERE piece.batch_id IS NOT NULL AND piece.copy_of IS NULL
               AND piece.state = 'running' AND piece.cancel_requested = 0
               AND piece.placement IS NOT NULL
               AND COALESCE(piece.not_idempotent, 0) = 0
               AND NOT EXISTS (SELECT 1 FROM jobs AS twin WHERE twin.copy_of = piece.job_id)
               AND NOT EXISTS (SELECT 1 FROM jobs AS other
                               WHERE other.batch_id = piece.batch_id AND other.state = 'queued')",
        )?
        .query_map([now], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<f64>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (job_id, running_ms, mean_ms) in slow {
        let Some(mean_ms) = mean_ms else {
            continue;
        };
        if (running_ms as f64) <= 2.0 * mean_ms.max(500.0) {
            continue;
        }
        let copy_id = uuid::Uuid::new_v4().to_string();
        connection.execute(
            &format!(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   max_attempts, created_ms, memory_max_bytes, cpu_millicores,
                                   pids_max, req_min_cpus, req_min_memory_bytes,
                                   req_architectures, timeout_default, placement, priority,
                                   retry_on, inputs_json, batch_id, batch_first, batch_last,
                                   req_type_version, req_sheet, batch_pieces, copy_of)
                 SELECT ?2, '', job_type, args_json, timeout_secs, 'queued', 1, ?3,
                        memory_max_bytes, cpu_millicores, pids_max, req_min_cpus,
                        req_min_memory_bytes, req_architectures, timeout_default, '{CHOOSING}',
                        priority, retry_on, inputs_json, batch_id, batch_first, batch_last,
                        req_type_version, req_sheet, batch_pieces, job_id
                 FROM jobs WHERE job_id = ?1"
            ),
            params![job_id, copy_id, now],
        )?;
        append_system_log(
            connection,
            &job_id,
            &t!(
                "running for {:.0} s, more than twice the {:.1} s of this batch's other pieces: copy {} queued for another Worker; the first of the two to complete counts",
                "lleva {:.0} s, más del doble de los {:.1} s de las otras piezas del lote: copia {} en cola para otro Worker; cuenta la primera de las dos que termine",
                running_ms as f64 / 1000.0,
                mean_ms / 1000.0,
                copy_id.get(..8).unwrap_or(&copy_id)
            ),
        )?;
    }
    Ok(())
}

/// A batch piece completed: its other run (the copy, or the job it
/// copies) is no longer needed.
fn cancel_twins(connection: &Connection, job_id: &str) -> Result<()> {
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
fn load_candidates(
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
fn freeze_for(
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
fn thaw_frozen(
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
fn held_nodes(connection: &Connection, busy_too: bool) -> Result<HashMap<String, String>> {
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

/// R2: remembers which jobs just sent run a type that their Worker says is
/// not idempotent, so a failure never sends them again by itself.
/// Predictive Compute 1b: a Worker that could run the waiting `job_id`
/// and already has its confirmed result, or is computing it: the job goes
/// there, to be served or to wait for that run (rule 2: only a Worker with
/// the same environment, that meets its requirements).
fn result_holder(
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
/// and that no real request took over, are cancelled.
fn expire_speculative(connection: &Connection) -> Result<()> {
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
    Ok(())
}

/// Its results may be reused: cacheable on that Worker, with its
/// environment, and compared in a way this Master knows (a newer Worker
/// may declare a comparator it does not).
fn reusable(info: &fusion_proto::v1::JobTypeInfo) -> bool {
    info.cacheable
        && info.environment.len() == 64
        && (info.comparator.is_empty() || crate::png_pixels::known(&info.comparator).is_some())
}

/// Predictive Compute, hint brake: `(hits, scored)` when the type's hints
/// should not run.
fn hint_brake(connection: &Connection, job_type: &str, now: i64) -> Result<Option<(i64, i64)>> {
    Ok(Some(hint_score(connection, job_type, now)?).filter(|score| braked(*score)))
}

fn braked((hits, scored): (i64, i64)) -> bool {
    scored >= HINT_SCORED_MIN && hits * 100 < scored * HINT_HIT_PERCENT
}

/// `(hits, scored)` of a type's last hints. A hint is used (a hit) when a request with its recipe
/// (type, arguments, input files, CPU limit, asked version) came within
/// its --useful-for; later is the cache's luck, not a prediction. Scored:
/// hit, or past its time. Hints the brake stopped are scored too, so it
/// lets go by itself once requests match them again: no CPU spent on probes.
fn hint_score(connection: &Connection, job_type: &str, now: i64) -> Result<(i64, i64)> {
    Ok(connection.query_row(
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
                                  AND request.cpu_millicores IS hint.cpu_millicores
                                  AND request.req_type_version IS hint.req_type_version) AS hit
                 FROM jobs AS hint
                 WHERE hint.job_type = ?1 AND hint.hint_until_ms > 0
                 ORDER BY hint.created_ms DESC LIMIT 200)
             WHERE hit OR hint_until_ms < ?2
             ORDER BY created_ms DESC LIMIT ?3)",
        params![job_type, now, HINT_WINDOW],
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
        // CPUs: a single thread with a helper (a pipe) measures 1.01-1.1 and
        // needs one. Memory: half more than the most seen, up to the next power of two.
        let memory = (peak.max(1) as u64 / 2 * 3)
            .next_power_of_two()
            .max(64 << 20);
        let advice = (jobs >= ADVISED && unasked > 0 && share.is_some() && !whole).then(
            || serde_json::json!({ "cpus": (most - 0.25).ceil().max(1.0), "memory_bytes": memory }),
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
        .prepare("SELECT DISTINCT job_type FROM jobs WHERE hint_until_ms > 0")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for job_type in hinted {
        let (hits, scored) = hint_score(connection, &job_type, now)?;
        let entry = types.entry(job_type).or_insert_with(blank);
        entry["hits"] = hits.into();
        entry["hints"] = scored.into();
        entry["braked"] = braked((hits, scored)).into();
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
fn result_key(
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
/// Otherwise the key goes with the job, for [`record_result`].
fn use_results(
    connection: &Connection,
    commands: &mut Vec<MasterJobCommand>,
    types: &[fusion_proto::v1::JobTypeInfo],
) -> Result<()> {
    let store = connection
        .path()
        .and_then(|path| Path::new(path).parent())
        .map(artifact_store);
    let now = now_unix_ms()?;
    let mut served = Vec::new();
    for command in commands.iter() {
        let Some(Command::Submit(submit)) = &command.command else {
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
                continue;
            }
        }
        connection.execute(
            "UPDATE jobs SET result_key = ?2, result_program = ?3, result_comparator = ?4
             WHERE job_id = ?1",
            params![submit.job_id, key, info.program_sha256, info.comparator],
        )?;
    }
    commands.retain(|command| {
        !matches!(&command.command, Some(Command::Submit(submit)) if served.contains(&submit.job_id))
    });
    Ok(())
}

/// Predictive Compute 1a: a job with a result key that completed, run by
/// the program its key expects, is an execution of that key. The first
/// gives an unconfirmed result; a second with the same output confirms it;
/// one with another output puts it in dispute, which quarantines its type.
fn record_result(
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
                let runs: i64 = connection.query_row(
                    "SELECT COUNT(*) FROM executions WHERE key = ?1
                       AND output_sha256 = (SELECT output_sha256 FROM results WHERE key = ?1)",
                    [&key],
                    |row| row.get(0),
                )?;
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
                    "computed here; confirmed: {runs} runs of the same request gave the same output{how} (key {short})",
                    "calculado aquí; confirmado: {runs} ejecuciones de la misma petición dieron la misma salida{how} (clave {short})"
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
static PNG_DIGESTS: std::sync::LazyLock<std::sync::Mutex<Recent>> =
    std::sync::LazyLock::new(Default::default);

/// L9: a small table that forgets the entry used longest ago, except the
/// pinned ones: a job's digests from `prepare_png_digests` until its event
/// is recorded (others' inserts in between would make one file go by its
/// bytes). Pinned entries can take it past SIZE for that long.
#[derive(Default)]
struct Recent {
    entries: HashMap<String, (Option<String>, u64)>,
    clock: u64,
    pinned: HashMap<String, usize>,
}

impl Recent {
    const SIZE: usize = 4096;

    fn get(&mut self, sha256: &str) -> Option<Option<String>> {
        self.clock += 1;
        let entry = self.entries.get_mut(sha256)?;
        entry.1 = self.clock;
        Some(entry.0.clone())
    }

    fn insert(&mut self, sha256: &str, digest: Option<String>) {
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
    fn pin(known: &mut Recent, entry: &str, pins: &mut Vec<String>) {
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
const PNG_JOB_FILES: usize = 256;
const PNG_JOB_BYTES: u64 = 4 << 30;
/// Hashing 2^31 pixels takes about 14 s on the ASUS (6.7 ns each,
/// measured); 256 frames of 4K fit.
const PNG_JOB_PIXELS: u64 = 1 << 31;
/// L8: decoding time one Worker may use per minute, and for how long it
/// goes by bytes once it used more.
const PNG_NODE_TIME: Duration = Duration::from_secs(30);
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
fn node_may_decode(node_id: &str) -> bool {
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
fn node_decoded(node_id: &str, node_name: &str, spent: Duration) {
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
fn compared_outputs(sorted: &[&artifact::Entry], comparator: &str) -> Vec<artifact::Entry> {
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
fn take_over(connection: &Connection, job_id: &str, now: i64) -> Result<()> {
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
fn mark_not_idempotent(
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

/// A `--node` piece whose Worker has another sheet now is looked at again
/// after this long.
const OTHER_SHEET_WAIT_MS: i64 = 30_000;

/// Phase 7b: each job goes with the data sheet its Worker must have (it
/// refuses it if that changed meanwhile). A batch sent with `--node`, whose
/// Worker the Master does not choose, is tied here to the one it has; a
/// piece whose batch uses another goes back to the queue as if never sent.
fn keep_to_sheet(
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
fn collect_commands(
    connection: &Connection,
    node_id: &str,
    session: &str,
) -> Result<Vec<MasterJobCommand>> {
    collect_commands_for(connection, node_id, session, protocol::NETWORKS, false)
}

/// After [`use_results`] on a paused node: the jobs it did not serve go
/// back to the queue as if never sent.
fn requeue_if_paused(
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
fn unsend(connection: &Connection, commands: &[MasterJobCommand]) -> Result<()> {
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
fn collect_commands_for(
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

/// Applies an event reported by a Worker. Events are only accepted for jobs
/// that were dispatched to that Worker over the same session.
/// One event, stored all or nothing in one commit: a job's output arrives
/// in many small events, and a commit per statement made 8 MiB of output
/// take 3 s (E1).
fn record_event(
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
                record_result(
                    connection,
                    &job_id,
                    node_id,
                    &outputs,
                    complete.exit_code,
                    now,
                )?;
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
fn final_attempt(event: &WorkerJobEvent) -> Option<JobStored> {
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
fn settled(recorded: &Result<()>) -> bool {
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
        "UPDATE jobs SET used_cpu_usec = ?2, used_memory_peak_bytes = ?3 WHERE job_id = ?1",
        params![job_id, known(cpu_usec), known(peak)],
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
fn expire_jobs_from_before(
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
fn interrupt_session(connection: &Connection, session: &str, cancelled_only: bool) -> Result<()> {
    let which = if cancelled_only {
        "cancel_requested = 1"
    } else {
        "1"
    };
    interrupt_where(connection, session, which)
}

/// The active jobs of `session` that match `which` (SQL) are gone.
fn interrupt_where(connection: &Connection, session: &str, which: &str) -> Result<()> {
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
struct Resumed {
    /// Jobs of an earlier channel now in this one.
    taken: usize,
    /// Jobs the Worker has that the Master no longer waits for, with the
    /// attempt it told (S3-0: another one may already be running there).
    not_expected: Vec<(String, String)>,
}

/// A Worker reconnected (protocol 4) and still has `job_ids`: the active
/// ones move to `session` (their events count again; a cancellation not
/// yet delivered is sent again) and every other active job of the node is
/// interrupted, because the Worker no longer has it.
fn resume_jobs(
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
fn interrupt_jobs(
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
fn requeue(connection: &Connection, job_id: &str, cause: &str, reason: &str) -> Result<bool> {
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

pub(crate) fn append_system_log(
    connection: &Connection,
    job_id: &str,
    message: &str,
) -> Result<()> {
    connection.execute(
        "INSERT INTO job_logs (job_id, stream, data, received_ms, attempt)
         VALUES (?1, 'system', ?2, ?3, (SELECT attempts FROM jobs WHERE job_id = ?1))",
        params![job_id, message.as_bytes(), now_unix_ms()?],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fusion_proto::v1::{JobAccept, JobComplete, JobProgress, JobStart};

    fn setup() -> Result<(tempfile::TempDir, Connection)> {
        let directory = tempfile::tempdir()?;
        crate::initialize_database(directory.path())?;
        let connection = open_database(directory.path())?;
        connection.execute(
            "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
             VALUES ('node-a', 'worker-a', '2', 0), ('node-b', 'worker-b', '2', 0)",
            [],
        )?;
        Ok((directory, connection))
    }

    #[test]
    fn the_dispatcher_pass_reads_only_active_jobs() -> Result<()> {
        let (_directory, connection) = setup()?;
        for query in [
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE freeze_wanted = 1 AND state = 'running')"
                .to_owned(),
            "SELECT job_id FROM jobs WHERE dispatch_session = 's' AND state = 'running'".to_owned(),
            format!(
                "SELECT job_id FROM jobs WHERE dispatch_session = 's' AND state IN {ACTIVE_STATES}"
            ),
            "SELECT job_id FROM jobs WHERE waits_for = 'j' AND state = 'queued'".to_owned(),
        ] {
            let plan = connection
                .prepare(&format!("EXPLAIN QUERY PLAN {query}"))?
                .query_map([], |row| row.get::<_, String>(3))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .join("; ");
            assert!(
                !plan.contains("SCAN jobs") || plan.contains("USING"),
                "{query}: {plan}"
            );
            assert!(plan.contains("INDEX"), "{query}: {plan}");
        }
        Ok(())
    }

    fn options(retries: u32) -> SubmitOptions {
        SubmitOptions {
            files: Vec::new(),
            type_version: None,
            network: None,
            useful_for_secs: None,
            not_before_ms: None,
            node: Some("worker-a".to_owned()),
            job_type: "echo".to_owned(),
            args: vec!["hi".to_owned()],
            timeout_secs: Some(60),
            retries,
            retry_on: Vec::new(),
            priority: 0,
            memory_max_bytes: None,
            cpu_millicores: None,
            pids_max: None,
            min_cpus: None,
            min_memory_bytes: None,
            architectures: Vec::new(),
        }
    }

    fn submit(dir: &Path, retries: u32) -> Result<String> {
        submit_job(dir, options(retries))
    }

    /// The time zone belongs to the whole process, so it runs in its own.
    #[test]
    fn at_reads_this_machines_clock() -> Result<()> {
        if std::env::var("FUSION_TEST_AT").is_err() {
            let status = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "jobs::tests::at_reads_this_machines_clock"])
                .env("FUSION_TEST_AT", "1")
                // Madrid, written out: a minimal system has no zone names.
                .env("TZ", "CET-1CEST,M3.5.0,M10.5.0/3")
                .stdout(std::process::Stdio::null())
                .status()?;
            assert!(status.success());
            return Ok(());
        }
        let now = 1_798_135_200_000; // 2026-12-24 19:00 in Madrid
        let hour = 3_600_000;
        assert_eq!(local_time(now)?, "2026-12-24 19:00 (UTC+01:00)");
        assert_eq!(at_instant("23:00", now)?, now + 4 * hour);
        assert_eq!(at_instant("07:30", now)?, now + 12 * hour + hour / 2);
        assert_eq!(at_instant("19:00", now)?, now + 24 * hour);
        assert_eq!(at_instant("2026-12-25 19:00", now)?, now + 24 * hour);
        for wrong in [
            "2026-12-24 18:59", // gone
            "2027-03-28 02:30", // the clock jumps from 02:00 to 03:00
            "2027-02-30 10:00",
            "24:00",
            "7:30",
            "2026-12-25T23:00",
            "mañana",
            "",
        ] {
            assert!(at_instant(wrong, now).is_err(), "{wrong}");
        }
        // 02:30 comes twice on 31 October 2027: the second, in winter time.
        assert_eq!(
            local_time(at_instant("2027-10-31 02:30", now)?)?,
            "2027-10-31 02:30 (UTC+01:00)"
        );
        // Asked the day before: the next 02:30 is the one that does not exist.
        let eve = at_instant("2027-03-27 12:00", now)?;
        assert!(at_instant("02:30", eve).is_err());
        assert_eq!(at_instant("12:00", eve)?, eve + 23 * hour);
        Ok(())
    }

    #[test]
    fn a_job_with_a_time_waits_for_it_and_that_is_not_queue_time() -> Result<()> {
        let (dir, connection) = setup()?;
        let at = now_unix_ms()? + 3_600_000;
        let later = |node: Option<&str>| SubmitOptions {
            node: node.map(str::to_owned),
            not_before_ms: Some(at),
            cpu_millicores: Some(1000),
            memory_max_bytes: Some(1 << 30),
            ..options(3)
        };
        let pinned = submit_job(dir.path(), later(Some("node-a")))?;
        let free = submit_job(dir.path(), later(None))?;
        let connected = ["node-a".to_owned()];
        let send = || -> Result<Vec<String>> {
            assign_waiting(&connection, &connected, |_| Some(budget()))?;
            let commands =
                collect_commands_for(&connection, "node-a", "s1", protocol::MAX_PROTOCOL, true)?;
            Ok(dispatched(&commands)
                .into_iter()
                .map(|job| job.job_id)
                .collect())
        };
        // Meanwhile the one with --node keeps no room there: another job gets in.
        let now = submit_job(
            dir.path(),
            SubmitOptions {
                node: None,
                cpu_millicores: Some(4000),
                ..options(0)
            },
        )?;
        assert_eq!(send()?, vec![now.clone()]);
        connection.execute("DELETE FROM jobs WHERE job_id = ?1", [now])?;
        // Its time comes: both go, and only the time since then counts as waiting.
        let past = now_unix_ms()? - 1000;
        connection.execute(
            "UPDATE jobs SET not_before_ms = ?1, created_ms = ?1 - 18000000",
            [past],
        )?;
        let mut sent = send()?;
        sent.sort();
        let mut both = vec![pinned.clone(), free];
        both.sort();
        assert_eq!(sent, both);
        connection.execute("UPDATE jobs SET started_ms = ?1 + 1500", [past])?;
        let waits = || -> Result<Vec<i64>> {
            Ok(connection
                .prepare(WAITS)?
                .query_map([0], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        assert_eq!(waits()?, [1500, 1500]);
        // Its Worker goes away: it is queued again and its time is not lost.
        assert!(requeue(&connection, &pinned, "disconnect", "gone")?);
        assert_eq!(waits()?, [1500, 1500]);
        Ok(())
    }

    #[test]
    fn the_store_keeps_only_files_some_job_still_needs() -> Result<()> {
        let (dir, connection) = setup()?;
        let old = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
        let age = |path: &Path| -> Result<()> {
            fs::File::options()
                .write(true)
                .open(path)?
                .set_modified(old)?;
            Ok(())
        };
        let input = dir.path().join("in.txt");
        fs::write(&input, "needed")?;
        let job = submit_job(
            dir.path(),
            SubmitOptions {
                files: vec![(input.clone(), "in.txt".to_owned())],
                ..options(0)
            },
        )?;
        let store = artifact_store(dir.path());
        let (needed, _) = artifact::hash_file(&input)?;
        age(&store.path(&needed).unwrap())?;
        // A file no job names, and the leftover of a cut upload.
        let orphan = dir.path().join("orphan.txt");
        fs::write(&orphan, "nobody")?;
        let (orphan_id, _) = store.add_file(&orphan)?;
        age(&store.path(&orphan_id).unwrap())?;
        let part = store.dir().join("upload-cut.part");
        fs::write(&part, "half")?;
        age(&part)?;
        assert_eq!(clean_files(dir.path())?, 1);
        assert!(store.path(&needed).is_some(), "a waiting job's file went");
        assert!(store.path(&orphan_id).is_none() && !part.exists());
        // Ended within the last week: kept; longer ago: deleted.
        let day = 86_400_000i64;
        let finished = |ms: i64| {
            connection.execute(
                "UPDATE jobs SET state = 'completed', finished_ms = ?2 WHERE job_id = ?1",
                params![job, now_unix_ms().unwrap() - ms],
            )
        };
        finished(day)?;
        assert_eq!(clean_files(dir.path())?, 0);
        finished(8 * day)?;
        assert_eq!(clean_files(dir.path())?, 1);
        let fetched = fetch_outputs(dir.path(), &job, Some(dir.path().join("out")));
        assert!(
            fetched.is_ok(),
            "a job without results has nothing to fetch"
        );
        Ok(())
    }

    #[test]
    fn jobs_sent_at_once_to_a_network_get_different_addresses() -> Result<()> {
        let (dir, connection) = setup()?;
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let options = SubmitOptions {
                        network: Some("x".to_owned()),
                        ..options(0)
                    };
                    queue_job(dir.path(), options).expect("queued");
                });
            }
        });
        let distinct: i64 = connection.query_row(
            "SELECT COUNT(DISTINCT net_address) FROM jobs WHERE run_id = 'x'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(distinct, 8);
        Ok(())
    }

    #[test]
    fn a_refused_job_copies_no_files_and_a_good_one_is_queued_once() -> Result<()> {
        let (dir, connection) = setup()?;
        let file = dir.path().join("data");
        fs::write(&file, b"data")?;
        let with_file = |network: &str| SubmitOptions {
            files: vec![(file.clone(), "data".to_owned())],
            network: Some(network.to_owned()),
            ..options(0)
        };
        assert!(queue_job(dir.path(), with_file("not a name")).is_err());
        assert!(!dir.path().join("artifacts").exists());
        queue_job(dir.path(), with_file("x"))?;
        let (jobs, address, inputs): (i64, String, String) = connection.query_row(
            "SELECT COUNT(*), net_address, inputs_json FROM jobs",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        // The trial took the first address and gave it back.
        assert_eq!((jobs, address.as_str()), (1, "10.77.0.1/24"));
        assert!(inputs.contains("\"data\""));
        Ok(())
    }

    #[test]
    fn a_retried_network_job_never_shares_an_address() -> Result<()> {
        let (dir, connection) = setup()?;
        let in_net = || SubmitOptions {
            network: Some("x".to_owned()),
            ..options(0)
        };
        let first = submit_job(dir.path(), in_net())?;
        connection.execute(
            "UPDATE jobs SET state = 'failed' WHERE job_id = ?1",
            [&first],
        )?;
        let second = submit_job(dir.path(), in_net())?;
        retry(dir.path(), &first)?;
        let address = |job: &str| -> Result<String> {
            Ok(connection.query_row(
                "SELECT net_address FROM jobs WHERE job_id = ?1",
                [job],
                |row| row.get(0),
            )?)
        };
        assert_eq!(address(&second)?, "10.77.0.1/24");
        assert_eq!(address(&first)?, "10.77.0.2/24");
        Ok(())
    }

    #[test]
    fn job_files_wait_for_a_worker_that_speaks_them() -> Result<()> {
        let (dir, connection) = setup()?;
        let input = dir.path().join("a=b.txt");
        fs::write(&input, "x")?;
        // A file with `=` in its own name is taken whole.
        let (source, name) = file_argument(input.to_str().unwrap());
        assert_eq!(
            (source.as_path(), name.as_str()),
            (input.as_path(), "a=b.txt")
        );
        let job = submit_job(
            dir.path(),
            SubmitOptions {
                files: vec![(input.clone(), "in.txt".to_owned())],
                ..options(0)
            },
        )?;
        // Not to a Worker before protocol 7, which is told why it waits.
        let old =
            collect_commands_for(&connection, "node-a", "s1", protocol::OUTPUT_OFFSETS, false)?;
        assert!(dispatched(&old).is_empty());
        let read = || {
            connection.query_row(
                "SELECT message, placement FROM jobs WHERE job_id = ?1",
                [&job],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                    ))
                },
            )
        };
        let (message, placement) = read()?;
        assert!(
            message
                .as_deref()
                .unwrap_or("")
                .contains("too old for job files"),
            "{message:?}"
        );
        // Still sent with --node: a later requeue keeps it there.
        assert_eq!(placement, None);
        let sent = dispatched(&collect_commands(&connection, "node-a", "s1")?);
        assert_eq!(read()?.0, None, "the reason it waited went once it left");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].inputs[0].path, "in.txt");
        assert_eq!(sent[0].inputs[0].size, 1);
        // Too large or unsafe: refused before anything is stored.
        let unsafe_name = SubmitOptions {
            files: vec![(input, "../x".to_owned())],
            ..options(0)
        };
        assert!(submit_job(dir.path(), unsafe_name).is_err());
        Ok(())
    }

    fn dispatched(commands: &[MasterJobCommand]) -> Vec<JobSubmit> {
        commands
            .iter()
            .filter_map(|command| match &command.command {
                Some(Command::Submit(submit)) => Some(submit.clone()),
                _ => None,
            })
            .collect()
    }

    fn dispatched_limits(commands: &[MasterJobCommand]) -> Vec<Option<JobLimits>> {
        commands
            .iter()
            .filter_map(|command| match &command.command {
                Some(Command::Submit(submit)) => Some(submit.limits),
                _ => None,
            })
            .collect()
    }

    fn state(connection: &Connection, job_id: &str) -> String {
        connection
            .query_row(
                "SELECT state FROM jobs WHERE job_id = ?1",
                [job_id],
                |row| row.get(0),
            )
            .expect("job exists")
    }

    fn event(event: Event) -> WorkerJobEvent {
        WorkerJobEvent {
            event: Some(event),
            ..WorkerJobEvent::default()
        }
    }

    /// The jobs a Worker from before the attempt ids says it has.
    fn has(job_ids: &[String]) -> JobResume {
        JobResume {
            job_ids: job_ids.to_vec(),
            ..JobResume::default()
        }
    }

    #[test]
    fn what_processed_a_job_is_recorded_and_unknown_from_older_workers() -> Result<()> {
        let (dir, connection) = setup()?;
        let versions = |job_id: &str| -> (Option<String>, Option<String>, Option<String>) {
            connection
                .query_row(
                    "SELECT worker_version, job_type_version, program_sha256 FROM jobs
                     WHERE job_id = ?1",
                    [job_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .expect("job")
        };
        let start = |job_id: &str, start: JobStart| -> Result<()> {
            collect_commands(&connection, "node-a", "s1")?;
            record_event(
                &connection,
                "node-a",
                "s1",
                event(Event::Accept(JobAccept {
                    job_id: job_id.to_owned(),
                    accepted: true,
                    reason: String::new(),
                    retry_later: false,
                })),
            )?;
            record_event(&connection, "node-a", "s1", event(Event::Start(start)))
        };
        let job_id = submit(dir.path(), 0)?;
        start(
            &job_id,
            JobStart {
                job_id: job_id.clone(),
                worker_version: "0.1.0".to_owned(),
                job_type_version: "primes-2".to_owned(),
                program_sha256: "ab".repeat(32),
                ..JobStart::default()
            },
        )?;
        assert_eq!(
            versions(&job_id),
            (
                Some("0.1.0".to_owned()),
                Some("primes-2".to_owned()),
                Some("ab".repeat(32))
            )
        );
        // A Worker from before sends nothing: unknown, not empty.
        let job_id = submit(dir.path(), 0)?;
        start(
            &job_id,
            JobStart {
                job_id: job_id.clone(),
                ..JobStart::default()
            },
        )?;
        assert_eq!(versions(&job_id), (None, None, None));
        Ok(())
    }

    #[test]
    fn a_job_without_memory_there_waits_again_without_using_an_attempt() -> Result<()> {
        let (dir, connection) = setup()?;
        let job_id = submit(dir.path(), 0)?;
        let row = |job_id: &str| -> (String, String, i64, i64, Option<i64>) {
            connection
                .query_row(
                    "SELECT state, node_id, attempts, max_attempts, not_before_ms FROM jobs
                     WHERE job_id = ?1",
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
                )
                .expect("job")
        };
        assert_eq!(collect_commands(&connection, "node-a", "s1")?.len(), 1);
        let (_, _, attempts, max_attempts, _) = row(&job_id);
        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Accept(JobAccept {
                job_id: job_id.clone(),
                accepted: false,
                reason: "only 100 MiB of memory is free".to_owned(),
                retry_later: true,
            })),
        )?;
        let (state, node, now_attempts, now_max, not_before) = row(&job_id);
        assert_eq!((state.as_str(), node.as_str()), ("queued", "node-a"));
        // Attempts count when sent: one more is given for the next sending.
        assert_eq!((now_attempts, now_max), (attempts, max_attempts + 1));
        assert!(
            not_before.is_some(),
            "it waits a little before trying again"
        );
        // Another one ends there and leaves room: it is sent at once.
        let waits = |job: &str| row(job).4.expect("wait") > now_unix_ms().expect("now");
        connection.execute(
            "UPDATE jobs SET not_before_ms = not_before_ms + 60000 WHERE job_id = ?1",
            [&job_id],
        )?;
        let other = submit(dir.path(), 0)?;
        assert_eq!(collect_commands(&connection, "node-a", "s1")?.len(), 1);
        assert!(waits(&job_id));
        let ended = Event::Complete(JobComplete {
            job_id: other,
            ..JobComplete::default()
        });
        record_event(&connection, "node-a", "s1", event(ended))?;
        assert!(!waits(&job_id));
        assert_eq!(collect_commands(&connection, "node-a", "s1")?.len(), 1);
        let message: Option<String> = connection.query_row(
            "SELECT message FROM jobs WHERE job_id = ?1",
            [&job_id],
            |row| row.get(0),
        )?;
        assert_eq!(message, None, "sent: it no longer waits");
        Ok(())
    }

    #[test]
    fn full_lifecycle_is_recorded() -> Result<()> {
        let (dir, connection) = setup()?;
        let job_id = submit(dir.path(), 0)?;
        let commands = collect_commands(&connection, "node-a", "s1")?;
        assert_eq!(commands.len(), 1);
        assert_eq!(state(&connection, &job_id), "dispatched");
        assert!(collect_commands(&connection, "node-a", "s1")?.is_empty());

        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Accept(JobAccept {
                job_id: job_id.clone(),
                accepted: true,
                reason: String::new(),
                retry_later: false,
            })),
        )?;
        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Start(JobStart {
                job_id: job_id.clone(),
                started_unix_ms: 1,
                ..JobStart::default()
            })),
        )?;
        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Progress(JobProgress {
                job_id: job_id.clone(),
                stream: OutputStream::Stdout as i32,
                data: b"hi\n".to_vec(),
                offset: None,
            })),
        )?;
        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Complete(JobComplete {
                job_id: job_id.clone(),
                exit_code: 0,
                finished_unix_ms: 2,
                ..JobComplete::default()
            })),
        )?;
        assert_eq!(state(&connection, &job_id), "completed");
        let log_bytes: i64 = connection.query_row(
            "SELECT log_bytes FROM jobs WHERE job_id = ?1",
            [&job_id],
            |row| row.get(0),
        )?;
        assert_eq!(log_bytes, 3);
        Ok(())
    }

    #[test]
    fn workers_cannot_report_on_jobs_they_do_not_own() -> Result<()> {
        let (dir, connection) = setup()?;
        let job_id = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s1")?;
        let forged = event(Event::Complete(JobComplete {
            job_id: job_id.clone(),
            exit_code: 0,
            finished_unix_ms: 0,
            ..JobComplete::default()
        }));
        assert!(record_event(&connection, "node-b", "s9", forged.clone()).is_err());
        assert!(record_event(&connection, "node-a", "old-session", forged).is_err());
        assert_eq!(state(&connection, &job_id), "dispatched");
        // A late event of a settled compilation unit (not a job) is quietly
        // ignored and changes nothing.
        let unit = event(Event::Complete(JobComplete {
            job_id: "a-unit-already-settled".to_owned(),
            exit_code: 0,
            finished_unix_ms: 0,
            ..JobComplete::default()
        }));
        record_event(&connection, "node-a", "s1", unit)?;
        assert_eq!(state(&connection, &job_id), "dispatched");
        Ok(())
    }

    /// Budget of the simulated Workers: 4 CPUs, 4 GiB, runs `echo`.
    fn budget() -> fusion_proto::v1::JobSupport {
        fusion_proto::v1::JobSupport {
            types: vec![fusion_proto::v1::JobTypeInfo {
                files: false,
                version: String::new(),
                name: "echo".to_owned(),
                max_timeout_secs: 0,
                not_idempotent: false,
                ..Default::default()
            }],
            cpu_millicores: 4000,
            memory_max_bytes: 4 << 30,
            can_freeze: true,
            master_budget: false,
            ..Default::default()
        }
    }

    fn node_of(connection: &Connection, job_id: &str) -> (String, Option<String>) {
        connection
            .query_row(
                "SELECT node_id, placement FROM jobs WHERE job_id = ?1",
                [job_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("job")
    }

    #[test]
    fn the_master_chooses_a_worker_within_its_budget_and_again_on_retry() -> Result<()> {
        let (dir, connection) = setup()?;
        let anywhere = |cpus: u32| SubmitOptions {
            node: None,
            cpu_millicores: Some(cpus * 1000),
            memory_max_bytes: Some(1 << 30),
            ..options(1)
        };
        let first = submit_job(dir.path(), anywhere(3))?;
        let second = submit_job(dir.path(), anywhere(3))?;
        let third = submit_job(dir.path(), anywhere(3))?;
        assert_eq!(
            node_of(&connection, &first),
            ("".to_owned(), Some(CHOOSING.to_owned()))
        );
        // Only node-a is connected and runs echo: one 3-CPU job fits its 4.
        let connected = ["node-a".to_owned(), "node-b".to_owned()];
        let only_a = |node: &str| (node == "node-a").then(budget);
        assign_waiting(&connection, &connected, only_a)?;
        let (node, why) = node_of(&connection, &first);
        assert_eq!(node, "node-a");
        let why = why.unwrap_or_default();
        assert!(why.contains("chosen by the Master: worker-a"), "{why}");
        assert!(why.contains("worker-b: an older Fusion"), "{why}");
        let (node, why) = node_of(&connection, &second);
        assert_eq!(node, "");
        assert!(why.unwrap_or_default().contains("not enough for this job"));
        // node-b now runs echo too: the second goes there, the third waits.
        assign_waiting(&connection, &connected, |_| Some(budget()))?;
        assert_eq!(node_of(&connection, &second).0, "node-b");
        assert_eq!(node_of(&connection, &third).0, "");
        // node-b goes before its job is sent: chosen again. Not one sent
        // with --node.
        let there = submit_job(
            dir.path(),
            SubmitOptions {
                node: Some("node-b".to_owned()),
                ..anywhere(1)
            },
        )?;
        assign_waiting(&connection, &connected[..1], |_| Some(budget()))?;
        assert_eq!(node_of(&connection, &first).0, "node-a");
        assert_eq!(node_of(&connection, &second).0, "");
        assert_eq!(node_of(&connection, &there).0, "node-b");
        assign_waiting(&connection, &connected, |_| Some(budget()))?;
        assert_eq!(node_of(&connection, &second).0, "node-b");
        // The same if node-b takes no jobs meanwhile.
        for held in ["paused", "drained", "busy"] {
            let set = |on: i32| {
                connection.execute(
                    &format!("UPDATE nodes SET {held} = ?1 WHERE node_id = 'node-b'"),
                    [on],
                )
            };
            set(1)?;
            assign_waiting(&connection, &connected, |_| Some(budget()))?;
            assert_eq!(node_of(&connection, &first).0, "node-a", "{held}");
            assert_eq!(node_of(&connection, &second).0, "", "{held}");
            assert_eq!(node_of(&connection, &there).0, "node-b", "{held}");
            set(0)?;
            assign_waiting(&connection, &connected, |_| Some(budget()))?;
            assert_eq!(node_of(&connection, &second).0, "node-b", "{held}");
        }
        // node-a's job is retried after a disconnection: it is chosen again.
        collect_commands(&connection, "node-a", "s1")?;
        interrupt_session(&connection, "s1", false)?;
        assert_eq!(
            node_of(&connection, &first),
            ("".to_owned(), Some(CHOOSING.to_owned()))
        );
        // A job sent with --node keeps it on retry.
        let pinned = submit(dir.path(), 1)?;
        collect_commands(&connection, "node-a", "s2")?;
        interrupt_session(&connection, "s2", false)?;
        assert_eq!(node_of(&connection, &pinned), ("node-a".to_owned(), None));
        Ok(())
    }

    fn freezes(commands: &[MasterJobCommand]) -> Vec<(String, bool)> {
        commands
            .iter()
            .filter_map(|command| match &command.command {
                Some(Command::Freeze(freeze)) => Some((freeze.job_id.clone(), freeze.frozen)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_urgent_job_freezes_a_lower_one_which_thaws_when_it_ends() -> Result<()> {
        let (dir, connection) = setup()?;
        let start = |job_id: &str| {
            record_event(
                &connection,
                "node-a",
                "s1",
                event(Event::Start(JobStart {
                    job_id: job_id.to_owned(),
                    ..JobStart::default()
                })),
            )
        };
        let connected = ["node-a".to_owned()];
        let support = |_: &str| Some(budget());
        let low = submit_job(
            dir.path(),
            SubmitOptions {
                node: None,
                priority: -1,
                ..options(0)
            },
        )?;
        assign_waiting(&connection, &connected, support)?;
        collect_commands(&connection, "node-a", "s1")?;
        start(&low)?;
        // A high job that fits nowhere: the low one (the whole budget) is
        // frozen and the high one goes to its Worker.
        let high = submit_job(
            dir.path(),
            SubmitOptions {
                node: None,
                priority: 1,
                cpu_millicores: Some(2000),
                memory_max_bytes: Some(1 << 30),
                ..options(0)
            },
        )?;
        // Memory is not freed by freezing: the low job holds the whole
        // budget's memory, so first give it a limit.
        connection.execute(
            "UPDATE jobs SET memory_max_bytes = ?2 WHERE job_id = ?1",
            params![low, 1i64 << 30],
        )?;
        thaw_frozen(&connection, &connected, support)?;
        assign_waiting(&connection, &connected, support)?;
        let (node, why) = node_of(&connection, &high);
        assert_eq!(node, "node-a");
        assert!(
            why.unwrap_or_default()
                .contains("after freezing 1 lower-priority job(s)"),
            "placement"
        );
        let commands = collect_commands(&connection, "node-a", "s1")?;
        assert_eq!(dispatched(&commands).len(), 1);
        assert_eq!(freezes(&commands), vec![(low.clone(), true)]);
        assert!(system_log(&connection, &low).contains("frozen to make room"));
        // Sent once; it stays frozen while the high job runs.
        start(&high)?;
        thaw_frozen(&connection, &connected, support)?;
        assert!(freezes(&collect_commands(&connection, "node-a", "s1")?).is_empty());
        // A job of its own priority may not take its room meanwhile.
        let normal = submit_job(
            dir.path(),
            SubmitOptions {
                node: None,
                priority: -1,
                cpu_millicores: Some(1000),
                memory_max_bytes: Some(1 << 30),
                ..options(0)
            },
        )?;
        assign_waiting(&connection, &connected, support)?;
        assert_eq!(node_of(&connection, &normal).0, "");
        // The high job ends: the low one thaws before the other is placed.
        record_event(&connection, "node-a", "s1", complete(&high))?;
        thaw_frozen(&connection, &connected, support)?;
        assign_waiting(&connection, &connected, support)?;
        assert_eq!(node_of(&connection, &normal).0, "");
        let commands = collect_commands(&connection, "node-a", "s1")?;
        assert_eq!(freezes(&commands), vec![(low.clone(), false)]);
        assert!(system_log(&connection, &low).contains("thawed"));
        Ok(())
    }

    #[test]
    fn without_freezing_an_urgent_job_stops_a_lower_one_which_is_queued_again() -> Result<()> {
        let (dir, connection) = setup()?;
        let start = |job_id: &str| {
            record_event(
                &connection,
                "node-a",
                "s1",
                event(Event::Start(JobStart {
                    job_id: job_id.to_owned(),
                    ..JobStart::default()
                })),
            )
        };
        let connected = ["node-a".to_owned()];
        // A Worker without cgroups: it cannot freeze.
        let support = |_: &str| {
            Some(fusion_proto::v1::JobSupport {
                can_freeze: false,
                ..budget()
            })
        };
        let cancels = |commands: &[MasterJobCommand]| {
            commands
                .iter()
                .filter_map(|command| match &command.command {
                    Some(Command::Cancel(cancel)) => {
                        Some((cancel.job_id.clone(), cancel.reason.clone()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let low = submit_job(
            dir.path(),
            SubmitOptions {
                node: None,
                priority: -1,
                ..options(0)
            },
        )?;
        assign_waiting(&connection, &connected, support)?;
        collect_commands(&connection, "node-a", "s1")?;
        start(&low)?;
        let high = submit_job(
            dir.path(),
            SubmitOptions {
                node: None,
                priority: 1,
                ..options(0)
            },
        )?;
        // The low job is stopped (it frees memory too) and the high one
        // waits for it, asking only once.
        assign_waiting(&connection, &connected, support)?;
        assert_eq!(node_of(&connection, &high).0, "");
        let commands = collect_commands(&connection, "node-a", "s1")?;
        assert_eq!(
            cancels(&commands),
            vec![(low.clone(), "stopped for a higher-priority job".to_owned())]
        );
        assert!(freezes(&commands).is_empty());
        assign_waiting(&connection, &connected, support)?;
        assert!(cancels(&collect_commands(&connection, "node-a", "s1")?).is_empty());
        assert!(
            node_of(&connection, &high)
                .1
                .unwrap_or_default()
                .contains("is stopping lower-priority job(s)")
        );
        // It stops: queued again without using an attempt, and the high job
        // goes first.
        record_event(
            &connection,
            "node-a",
            "s1",
            fail(&low, JobFailureKind::Cancelled),
        )?;
        let (state, attempts, max_attempts): (String, i64, i64) = connection.query_row(
            "SELECT state, attempts, max_attempts FROM jobs WHERE job_id = ?1",
            [&low],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!((state.as_str(), attempts, max_attempts), ("queued", 1, 2));
        assert!(system_log(&connection, &low).contains("does not use one of its attempts"));
        assign_waiting(&connection, &connected, support)?;
        assert_eq!(node_of(&connection, &high).0, "node-a");
        assert_eq!(node_of(&connection, &low).0, "");
        // A job the user cancels while it is being stopped stays cancelled.
        let other = submit_job(
            dir.path(),
            SubmitOptions {
                node: None,
                priority: -1,
                ..options(0)
            },
        )?;
        connection.execute(
            "UPDATE jobs SET node_id = 'node-a', state = 'running', dispatch_session = 's1',
                    cancel_requested = 1, preempted = 1, placement = 'x' WHERE job_id = ?1",
            [&other],
        )?;
        cancel(dir.path(), &other)?;
        record_event(
            &connection,
            "node-a",
            "s1",
            fail(&other, JobFailureKind::Cancelled),
        )?;
        let state: String = connection.query_row(
            "SELECT state FROM jobs WHERE job_id = ?1",
            [&other],
            |row| row.get(0),
        )?;
        assert_eq!(state, "cancelled");
        Ok(())
    }

    #[test]
    fn output_sent_again_is_stored_once_and_by_attempt() -> Result<()> {
        let (dir, connection) = setup()?;
        let job_id = submit(dir.path(), 1)?;
        collect_commands(&connection, "node-a", "s1")?;
        let chunk = |data: &[u8], offset: Option<u64>| {
            event(Event::Progress(JobProgress {
                job_id: job_id.clone(),
                stream: OutputStream::Stdout as i32,
                data: data.to_vec(),
                offset,
            }))
        };
        let stored = || -> Result<Vec<(Vec<u8>, Option<i64>)>> {
            Ok(connection
                .prepare("SELECT data, attempt FROM job_logs WHERE job_id = ?1 AND stream = 'stdout' ORDER BY seq")?
                .query_map([&job_id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        };
        record_event(&connection, "node-a", "s1", chunk(b"abc", Some(0)))?;
        // After a reconnection the Worker sends it all again, and more.
        record_event(&connection, "node-a", "s1", chunk(b"abcdef", Some(0)))?;
        record_event(&connection, "node-a", "s1", chunk(b"def", Some(3)))?;
        // A gap is stored, and said.
        record_event(&connection, "node-a", "s1", chunk(b"xy", Some(10)))?;
        let data: Vec<u8> = stored()?.into_iter().flat_map(|(data, _)| data).collect();
        assert_eq!(data, b"abcdefxy");
        assert!(stored()?.iter().all(|(_, attempt)| *attempt == Some(1)));
        assert!(system_log(&connection, &job_id).contains("4 bytes of stdout were lost"));
        // Without offsets (older Workers), everything is stored.
        record_event(&connection, "node-a", "s1", chunk(b"xy", None))?;
        assert_eq!(stored()?.len(), 4);
        Ok(())
    }

    #[test]
    fn percentiles_take_the_nearest_rank() {
        let values = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        assert_eq!(percentile(&values, 50), 5);
        assert_eq!(percentile(&values, 95), 10);
        assert_eq!(percentile(&[7], 95), 7);
    }

    #[test]
    fn real_use_is_stored_and_unknown_stays_empty() -> Result<()> {
        let (dir, connection) = setup()?;
        let used = |job_id: &str| -> Result<(Option<i64>, Option<i64>)> {
            Ok(connection.query_row(
                "SELECT used_cpu_usec, used_memory_peak_bytes FROM jobs WHERE job_id = ?1",
                [job_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        };
        let measured = submit(dir.path(), 0)?;
        let unknown = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s1")?;
        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Complete(JobComplete {
                job_id: measured.clone(),
                cpu_usec: 1_500_000,
                memory_peak_bytes: 4096,
                ..JobComplete::default()
            })),
        )?;
        record_event(&connection, "node-a", "s1", complete(&unknown))?;
        assert_eq!(used(&measured)?, (Some(1_500_000), Some(4096)));
        assert_eq!(used(&unknown)?, (None, None));
        Ok(())
    }

    /// FCM A1: more than twice as many busy threads as CPUs is told in the
    /// job's log; up to twice, or unknown, nothing.
    #[test]
    fn too_many_busy_threads_are_told() -> Result<()> {
        let (dir, connection) = setup()?;
        let mut jobs = Vec::new();
        for busy in [12, 6, 0] {
            let job_id = submit(dir.path(), 0)?;
            jobs.push((job_id, busy));
        }
        collect_commands(&connection, "node-a", "s1")?;
        for (job_id, busy) in &jobs {
            connection.execute(
                "UPDATE jobs SET eff_cpu_millicores = 3000 WHERE job_id = ?1",
                [job_id],
            )?;
            record_event(
                &connection,
                "node-a",
                "s1",
                event(Event::Complete(JobComplete {
                    job_id: job_id.clone(),
                    busy_threads: *busy,
                    ..JobComplete::default()
                })),
            )?;
        }
        let log = |job_id: &str| system_log(&connection, job_id);
        assert!(
            log(&jobs[0].0).contains("inner_threads"),
            "{}",
            log(&jobs[0].0)
        );
        assert!(!log(&jobs[1].0).contains("inner_threads"));
        assert!(!log(&jobs[2].0).contains("inner_threads"));
        Ok(())
    }

    #[test]
    fn disconnect_requeues_until_retries_are_exhausted() -> Result<()> {
        let (dir, connection) = setup()?;
        let job_id = submit(dir.path(), 1)?;
        collect_commands(&connection, "node-a", "s1")?;
        interrupt_session(&connection, "s1", false)?;
        assert_eq!(state(&connection, &job_id), "queued");

        collect_commands(&connection, "node-a", "s2")?;
        interrupt_session(&connection, "s2", false)?;
        assert_eq!(state(&connection, &job_id), "interrupted");
        Ok(())
    }

    /// Predictive Compute 1a: one `echo` request run on worker-a, whose
    /// `echo` is cacheable with environment `env`; it leaves `output`.
    /// Returns its job and whether a stored result completed it.
    fn run_cached(
        dir: &Path,
        connection: &Connection,
        env: char,
        output: &str,
    ) -> Result<(String, bool)> {
        run_compared(dir, connection, env, "", output.as_bytes())
    }

    /// As [`run_cached`], with `comparator` declared for `echo`.
    fn run_compared(
        dir: &Path,
        connection: &Connection,
        env: char,
        comparator: &str,
        output: &[u8],
    ) -> Result<(String, bool)> {
        let job_id = submit(dir, 0)?;
        let mut commands = collect_commands(connection, "node-a", "s1")?;
        let types = [fusion_proto::v1::JobTypeInfo {
            name: "echo".to_owned(),
            cacheable: true,
            program_sha256: "p".repeat(64),
            environment: env.to_string().repeat(64),
            comparator: comparator.to_owned(),
            ..Default::default()
        }];
        use_results(connection, &mut commands, &types)?;
        if commands.is_empty() {
            return Ok((job_id, true));
        }
        record_event(
            connection,
            "node-a",
            "s1",
            event(Event::Start(JobStart {
                job_id: job_id.clone(),
                program_sha256: "p".repeat(64),
                ..JobStart::default()
            })),
        )?;
        let file = dir.join("out.txt");
        fs::write(&file, output)?;
        let (sha256, size) = artifact_store(dir).add_file(&file)?;
        let complete = JobComplete {
            job_id: job_id.clone(),
            outputs: vec![ArtifactEntry {
                path: "out.txt".to_owned(),
                sha256: sha256.clone(),
                size,
                executable: false,
            }],
            ..JobComplete::default()
        };
        // As the job channel does: PNG digests before the transaction.
        // L1: another Worker or session gets nothing decoded.
        assert!(png_outputs(connection, "node-b", "s1", &complete).is_none());
        assert!(png_outputs(connection, "node-a", "s0", &complete).is_none());
        let prepared = png_outputs(connection, "node-a", "s1", &complete);
        let png = crate::png_pixels::known(comparator);
        // The stored result's file for the same path comes first, if other.
        let stored: Option<String> = connection
            .query_row(
                "SELECT json_extract(results.outputs_json, '$[0].sha256') FROM jobs
                 JOIN results ON results.key = jobs.result_key WHERE jobs.job_id = ?1",
                [&job_id],
                |row| row.get(0),
            )
            .optional()?;
        let mut expected: Vec<String> = stored
            .into_iter()
            .filter(|first| *first != sha256)
            .collect();
        expected.push(sha256.clone());
        assert_eq!(prepared, png.map(|rules| (rules, expected)));
        let mut _pins = None;
        if let Some((rules, outputs)) = prepared {
            _pins = Some(prepare_png_digests(
                dir,
                ("node-a", "worker-a"),
                rules,
                &outputs,
                &std::sync::atomic::AtomicBool::new(false),
            ));
            let known = PNG_DIGESTS
                .lock()
                .unwrap()
                .entries
                .contains_key(&format!("{rules}:{sha256}"));
            assert!(known, "the digest is ready before the transaction");
        }
        record_event(connection, "node-a", "s1", event(Event::Complete(complete)))?;
        assert_eq!(state(connection, &job_id), "completed");
        Ok((job_id, false))
    }

    /// Confirmed results of other requests of `echo`, as qualification
    /// leaves them (keys starting with "other").
    fn qualify(connection: &Connection, count: i64) -> Result<()> {
        for n in 0..count {
            connection.execute(
                "INSERT INTO results (key, job_type, type_version, state, output_sha256,
                                      outputs_json, exit_code, created_ms, used_ms)
                 VALUES (?1, 'echo', '', 'confirmed', 'x', '[]', 0, 0, ?2)",
                params![format!("other-{n}"), now_unix_ms()?],
            )?;
        }
        Ok(())
    }

    #[test]
    fn a_result_is_reused_only_once_confirmed_and_only_with_the_same_environment() -> Result<()> {
        let (dir, connection) = setup()?;
        let dir = dir.path();
        let result_state = || -> Result<Vec<String>> {
            let mut statement = connection
                .prepare("SELECT state FROM results WHERE key NOT LIKE 'other-%' ORDER BY state")?;
            let states = statement
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(states)
        };
        assert!(!run_cached(dir, &connection, 'a', "x")?.1);
        assert_eq!(result_state()?, ["unconfirmed"]);
        // P8: an unconfirmed result is not given; this run is the second.
        assert!(!run_cached(dir, &connection, 'a', "x")?.1);
        assert_eq!(result_state()?, ["confirmed"]);
        // 1c: its type is not qualified yet (1 confirmed result of 3): it
        // runs again; then, with 3, it is reused.
        assert!(!run_cached(dir, &connection, 'a', "x")?.1);
        assert_eq!(result_state()?, ["confirmed"]);
        qualify(&connection, QUALIFIED - 1)?;
        let (reused, served) = run_cached(dir, &connection, 'a', "x")?;
        assert!(served);
        assert_eq!(state(&connection, &reused), "completed");
        assert_eq!(manifest(&connection, &reused, "outputs_json")?.len(), 1);
        let program: Option<String> = connection.query_row(
            "SELECT program_sha256 FROM jobs WHERE job_id = ?1",
            [&reused],
            |row| row.get(0),
        )?;
        assert_eq!(program, Some("p".repeat(64)), "what made the result");
        // P21: a Worker with another environment never gets it.
        assert!(!run_cached(dir, &connection, 'b', "x")?.1);
        // P14: its files are gone, so it runs again (and starts over).
        let stored = manifest(&connection, &reused, "outputs_json")?;
        fs::remove_file(artifact_store(dir).path(&stored[0].sha256).unwrap())?;
        assert!(!run_cached(dir, &connection, 'a', "x")?.1);
        assert_eq!(result_state()?, ["unconfirmed", "unconfirmed"]);
        // Another output for the same key: dispute, and the type is no
        // longer reused nor recorded.
        assert!(!run_cached(dir, &connection, 'a', "y")?.1);
        assert_eq!(result_state()?, ["disputed", "unconfirmed"]);
        let (after, served) = run_cached(dir, &connection, 'b', "x")?;
        assert!(!served);
        let key: Option<String> = connection.query_row(
            "SELECT result_key FROM jobs WHERE job_id = ?1",
            [&after],
            |row| row.get(0),
        )?;
        assert_eq!(key, None);
        let runs: i64 =
            connection.query_row("SELECT COUNT(*) FROM executions", [], |row| row.get(0))?;
        assert_eq!(runs, 6);
        Ok(())
    }

    #[test]
    fn a_cached_job_says_where_its_result_comes_from() -> Result<()> {
        // Language-neutral checks: the texts follow the Master's language.
        let (dir, connection) = setup()?;
        let dir = dir.path();
        let origin = |job: &str| result_origin(&connection, job).unwrap();
        let (first, _) = run_cached(dir, &connection, 'a', "x")?;
        let key: String = connection.query_row(
            "SELECT result_key FROM jobs WHERE job_id = ?1",
            [&first],
            |row| row.get(0),
        )?;
        let kept = origin(&first).unwrap();
        assert!(kept.contains(&key[..16]), "{kept}");
        let (second, _) = run_cached(dir, &connection, 'a', "x")?;
        let confirmed = origin(&second).unwrap();
        assert!(confirmed.contains(": 2 "), "{confirmed}");
        qualify(&connection, QUALIFIED - 1)?;
        let (reused, served) = run_cached(dir, &connection, 'a', "x")?;
        assert!(served);
        let reused = origin(&reused).unwrap();
        assert!(
            reused.contains(&first) && reused.contains(&key[..16]),
            "{reused}"
        );
        // The first run's text follows the result: now confirmed too.
        assert_eq!(origin(&first).unwrap(), confirmed);
        // Another key (environment b) with two outputs: dispute.
        let (other, _) = run_cached(dir, &connection, 'b', "x")?;
        let (third, _) = run_cached(dir, &connection, 'b', "y")?;
        let disputed = origin(&third).unwrap();
        assert!(
            ![&kept, &confirmed, &reused].contains(&&disputed),
            "{disputed}"
        );
        assert_eq!(origin(&other).unwrap(), disputed);
        // A reused job whose stored result is gone says so.
        connection.execute("DELETE FROM results WHERE key = ?1", [&key])?;
        let reused_job: String = connection.query_row(
            "SELECT job_id FROM jobs WHERE started_ms = finished_ms AND result_key = ?1",
            [&key],
            |row| row.get(0),
        )?;
        assert!(!origin(&reused_job).unwrap().contains(&first));
        // Without a key (a comparator this Master does not know), nothing.
        let (unknown, _) = run_compared(dir, &connection, 'b', "png-pixels-9", b"x")?;
        assert_eq!(origin(&unknown), None);
        assert_eq!(origin("no-such-job"), None);
        Ok(())
    }

    #[test]
    fn png_pixels_confirms_the_same_pixels_in_other_bytes_and_nothing_else() -> Result<()> {
        use crate::png_pixels::tests::Png;
        let (dir, connection) = setup()?;
        let dir = dir.path();
        let result = || -> Result<(String, String)> {
            Ok(connection.query_row(
                "SELECT state, outputs_json FROM results WHERE key NOT LIKE 'other-%'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        };
        let mut first = Png::rgba(17, 9, 1);
        first.after = vec![(b"tEXt", b"Software\0Blender".to_vec())];
        let mut second = Png::rgba(17, 9, 1);
        (second.level, second.filter, second.interlaced) = (9, 5, true);
        second.before = vec![(b"tIME", vec![7, 234, 12, 23, 1, 2, 3])];
        let (first, second) = (first.encode(), second.encode());
        assert_ne!(first, second);
        let (job, _) = run_compared(dir, &connection, 'a', "png-pixels-1", &first)?;
        let key: String = connection.query_row(
            "SELECT result_key FROM jobs WHERE job_id = ?1",
            [&job],
            |row| row.get(0),
        )?;
        let (again, _) = run_compared(dir, &connection, 'a', "png-pixels-1", &second)?;
        let (state, kept) = result()?;
        assert_eq!(state, "confirmed");
        // The stored result is the first run's real file, not a digest.
        assert_eq!(
            kept,
            connection.query_row(
                "SELECT outputs_json FROM jobs WHERE job_id = ?1",
                [&job],
                |row| row.get::<_, String>(0)
            )?
        );
        let log: String = connection.query_row(
            "SELECT group_concat(CAST(data AS TEXT), '') FROM job_logs
             WHERE job_id = ?1 AND stream = 'system'",
            [&again],
            |row| row.get(0),
        )?;
        assert!(log.contains("png-pixels-1"), "{log}");
        // Its key is not the byte comparison's, and a comparator this Master
        // does not know is never cached.
        let (plain, _) = run_compared(dir, &connection, 'b', "", &first)?;
        let (unknown, _) = run_compared(dir, &connection, 'b', "png-pixels-9", &first)?;
        let plain_key: Option<String> = connection.query_row(
            "SELECT result_key FROM jobs WHERE job_id = ?1",
            [&plain],
            |row| row.get(0),
        )?;
        let unknown_key: Option<String> = connection.query_row(
            "SELECT result_key FROM jobs WHERE job_id = ?1",
            [&unknown],
            |row| row.get(0),
        )?;
        assert!(plain_key.is_some_and(|plain| plain != key));
        assert_eq!(unknown_key, None);
        // One pixel apart: dispute, as with bytes.
        let mut other = Png::rgba(17, 9, 1);
        other.rows[4][9] ^= 1;
        run_compared(dir, &connection, 'a', "png-pixels-1", &other.encode())?;
        assert_eq!(
            connection.query_row("SELECT state FROM results WHERE key = ?1", [&key], |row| {
                row.get::<_, String>(0)
            })?,
            "disputed"
        );
        Ok(())
    }

    /// Found on hardware (40 identical bombs, 23-12-2026): a file the first
    /// run left by its bytes (L2) and the second run decoded made the same
    /// files a dispute. The stored result is compared again with what is
    /// known now.
    #[test]
    fn identical_files_are_never_told_apart_by_what_was_decoded() -> Result<()> {
        use crate::png_pixels::tests::Png;
        let (dir, connection) = setup()?;
        let dir = dir.path();
        let frame = Png::rgba(13, 7, 9).encode();
        let (first, _) = run_compared(dir, &connection, 'a', "png-pixels-1", &frame)?;
        // As if the first run had been compared by its bytes (no digest yet).
        let (key, json): (String, String) = connection.query_row(
            "SELECT result_key, outputs_json FROM jobs WHERE job_id = ?1",
            [&first],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let bytes = {
            use sha2::Digest;
            let entries: Vec<artifact::Entry> = serde_json::from_str(&json)?;
            let mut hash = sha2::Sha256::new();
            hash.update(serde_json::to_vec(&entries)?);
            hash.update(0i32.to_le_bytes());
            hex::encode(hash.finalize())
        };
        connection.execute(
            "UPDATE results SET output_sha256 = ?2 WHERE key = ?1",
            params![key, bytes],
        )?;
        connection.execute(
            "UPDATE executions SET output_sha256 = ?2 WHERE key = ?1",
            params![key, bytes],
        )?;
        run_compared(dir, &connection, 'a', "png-pixels-1", &frame)?;
        let state: String =
            connection.query_row("SELECT state FROM results WHERE key = ?1", [&key], |row| {
                row.get(0)
            })?;
        assert_eq!(state, "confirmed");
        let runs: i64 = connection.query_row(
            "SELECT COUNT(*) FROM executions WHERE key = ?1 AND output_sha256 = ?2",
            params![key, bytes],
            |row| row.get(0),
        )?;
        assert_eq!(runs, 2, "both runs count for the stored result");
        Ok(())
    }

    /// Block 4: png-pixels-2 confirms a render whose date changed, but not
    /// one whose frame text changed, and says what it did not confirm.
    #[test]
    fn png_pixels_2_confirms_other_dates_but_not_other_text() -> Result<()> {
        use crate::png_pixels::tests::Png;
        let (dir, connection) = setup()?;
        let dir = dir.path();
        let render = |date: &str, frame: &str| {
            let mut png = Png::rgba(17, 9, 1);
            png.after = vec![
                (b"tEXt", format!("Date\0{date}").into_bytes()),
                (b"tEXt", format!("Frame\0{frame}").into_bytes()),
            ];
            png.encode()
        };
        let state = |key: &str| -> Result<String> {
            Ok(
                connection.query_row("SELECT state FROM results WHERE key = ?1", [key], |row| {
                    row.get(0)
                })?,
            )
        };
        let (job, _) = run_compared(dir, &connection, 'a', "png-pixels-2", &render("01:00", "1"))?;
        let key: String = connection.query_row(
            "SELECT result_key FROM jobs WHERE job_id = ?1",
            [&job],
            |row| row.get(0),
        )?;
        let (again, _) =
            run_compared(dir, &connection, 'a', "png-pixels-2", &render("01:05", "1"))?;
        assert_eq!(state(&key)?, "confirmed");
        let log: String = connection.query_row(
            "SELECT group_concat(CAST(data AS TEXT), '') FROM job_logs
             WHERE job_id = ?1 AND stream = 'system'",
            [&again],
            |row| row.get(0),
        )?;
        assert!(log.contains("png-pixels-2"), "{log}");
        let origin = result_origin(&connection, &again)?.unwrap();
        assert!(origin.contains("png-pixels-2"), "{origin}");
        // Reused once qualified: the file is the first run's, dates and all.
        qualify(&connection, QUALIFIED)?;
        let (reused, served) =
            run_compared(dir, &connection, 'a', "png-pixels-2", &render("01:20", "1"))?;
        assert!(served);
        let origin = result_origin(&connection, &reused)?.unwrap();
        assert!(
            origin.contains(&job) && origin.contains("not confirmed"),
            "{origin}"
        );
        // The same request with png-pixels-1 has another key.
        let (first, _) =
            run_compared(dir, &connection, 'b', "png-pixels-1", &render("01:00", "1"))?;
        let first_key: String = connection.query_row(
            "SELECT result_key FROM jobs WHERE job_id = ?1",
            [&first],
            |row| row.get(0),
        )?;
        assert_ne!(first_key, key);
        // Another frame text: another result, as with bytes (another
        // environment, so the request runs instead of being reused).
        let (job, _) = run_compared(dir, &connection, 'c', "png-pixels-2", &render("01:00", "1"))?;
        let key: String = connection.query_row(
            "SELECT result_key FROM jobs WHERE job_id = ?1",
            [&job],
            |row| row.get(0),
        )?;
        run_compared(dir, &connection, 'c', "png-pixels-2", &render("01:10", "2"))?;
        assert_eq!(state(&key)?, "disputed");
        Ok(())
    }

    #[test]
    fn commands_that_did_not_fit_are_taken_back_and_collected_again() -> Result<()> {
        let (dir, connection) = setup()?;
        let running = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s1")?;
        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Start(JobStart {
                job_id: running.clone(),
                ..JobStart::default()
            })),
        )?;
        connection.execute(
            "UPDATE jobs SET cancel_requested = 1 WHERE job_id = ?1",
            [&running],
        )?;
        let queued = submit(dir.path(), 0)?;
        let commands = collect_commands(&connection, "node-a", "s1")?;
        assert_eq!(commands.len(), 2, "the cancel and the new job");
        unsend(&connection, &commands)?;
        assert_eq!(state(&connection, &queued), "queued");
        let attempts: i64 = connection.query_row(
            "SELECT attempts FROM jobs WHERE job_id = ?1",
            [&queued],
            |row| row.get(0),
        )?;
        assert_eq!(attempts, 0);
        let commands = collect_commands(&connection, "node-a", "s1")?;
        assert_eq!(commands.len(), 2, "both again");
        // Cancelled before it could be taken back: it does not wait forever.
        cancel_job(dir.path(), &queued)?;
        unsend(&connection, &commands)?;
        assert_eq!(state(&connection, &queued), "cancelled");
        Ok(())
    }

    #[test]
    fn a_paused_node_is_still_served_stored_results_and_nothing_else() -> Result<()> {
        let (dir, connection) = setup()?;
        let dir = dir.path();
        run_cached(dir, &connection, 'a', "x")?;
        run_cached(dir, &connection, 'a', "x")?;
        qualify(&connection, QUALIFIED - 1)?;
        connection.execute("UPDATE nodes SET paused = 1 WHERE node_id = 'node-a'", [])?;
        let hit = submit(dir, 0)?;
        let other = submit_job(
            dir,
            SubmitOptions {
                args: vec!["other".to_owned()],
                ..options(0)
            },
        )?;
        let types = [fusion_proto::v1::JobTypeInfo {
            name: "echo".to_owned(),
            cacheable: true,
            program_sha256: "p".repeat(64),
            environment: "a".repeat(64),
            ..Default::default()
        }];
        let mut commands =
            collect_commands_for(&connection, "node-a", "s1", protocol::MAX_PROTOCOL, true)?;
        use_results(&connection, &mut commands, &types)?;
        requeue_if_paused(&connection, "node-a", &mut commands)?;
        assert!(commands.is_empty(), "nothing is sent to a paused Worker");
        assert_eq!(state(&connection, &hit), "completed");
        assert_eq!(state(&connection, &other), "queued");
        let attempts: i64 = connection.query_row(
            "SELECT attempts FROM jobs WHERE job_id = ?1",
            [&other],
            |row| row.get(0),
        )?;
        assert_eq!(attempts, 0);
        // Not pinned: the Master still picks the paused node for a result
        // it can serve, and nobody for one it would have to run.
        let support = |_: &str| {
            let mut jobs = budget();
            jobs.types = types.to_vec();
            Some(jobs)
        };
        let unpinned = |args: &str| {
            submit_job(
                dir,
                SubmitOptions {
                    node: None,
                    args: vec![args.to_owned()],
                    ..options(0)
                },
            )
        };
        let (served, waiting) = (unpinned("hi")?, unpinned("new")?);
        assign_waiting(&connection, &["node-a".to_owned()], support)?;
        assert_eq!(node_of(&connection, &served).0, "node-a");
        assert_eq!(node_of(&connection, &waiting).0, "", "not assigned");
        Ok(())
    }

    #[test]
    fn the_same_request_waits_for_the_one_running_and_takes_over_a_speculative_one() -> Result<()> {
        let (dir, connection) = setup()?;
        let dir = dir.path();
        qualify(&connection, QUALIFIED)?;
        let types = [fusion_proto::v1::JobTypeInfo {
            name: "echo".to_owned(),
            cacheable: true,
            program_sha256: "p".repeat(64),
            environment: "a".repeat(64),
            ..Default::default()
        }];
        let column = |job: &str, name: &str| -> Result<Option<i64>> {
            Ok(connection.query_row(
                &format!("SELECT {name} FROM jobs WHERE job_id = ?1"),
                [job],
                |row| row.get(0),
            )?)
        };
        // Refused: a speculative job goes where the Master chooses.
        let speculative = |node: Option<&str>| SubmitOptions {
            node: node.map(str::to_owned),
            useful_for_secs: Some(600),
            not_before_ms: None,
            ..options(0)
        };
        assert!(submit_job(dir, speculative(Some("worker-a"))).is_err());
        // A speculative job, placed on worker-a, runs there with its key.
        let early = submit_job(dir, speculative(None))?;
        assert_eq!(column(&early, "priority")?, Some(SPECULATIVE));
        connection.execute(
            "UPDATE jobs SET node_id = 'node-a' WHERE job_id = ?1",
            [&early],
        )?;
        let mut commands = collect_commands(&connection, "node-a", "s1")?;
        use_results(&connection, &mut commands, &types)?;
        assert_eq!(commands.len(), 1);
        // The real request waits for it and takes it over: its priority,
        // and no expiry any more.
        let real = submit(dir, 0)?;
        let mut commands = collect_commands(&connection, "node-a", "s1")?;
        use_results(&connection, &mut commands, &types)?;
        assert!(commands.is_empty());
        assert_eq!(state(&connection, &real), "queued");
        assert_eq!(column(&early, "priority")?, Some(0));
        assert_eq!(column(&early, "useful_until_ms")?, None);
        expire_speculative(&connection)?;
        assert_eq!(state(&connection, &early), "dispatched");
        // Another speculative copy of what already runs is dropped.
        let late = submit_job(dir, speculative(None))?;
        connection.execute(
            "UPDATE jobs SET node_id = 'node-a' WHERE job_id = ?1",
            [&late],
        )?;
        let mut commands = collect_commands(&connection, "node-a", "s1")?;
        use_results(&connection, &mut commands, &types)?;
        assert!(commands.is_empty());
        assert_eq!(state(&connection, &late), "cancelled");
        let start = |job: &str| {
            event(Event::Start(JobStart {
                job_id: job.to_owned(),
                program_sha256: "p".repeat(64),
                ..JobStart::default()
            }))
        };
        // When it ends, the real one takes its result without running.
        record_event(&connection, "node-a", "s1", start(&early))?;
        record_event(&connection, "node-a", "s1", complete(&early))?;
        assert_eq!(state(&connection, &real), "completed");
        assert_eq!(column(&real, "attempts")?, Some(0));
        let queued = || -> Result<Vec<String>> {
            let mut statement =
                connection.prepare("SELECT job_id FROM jobs WHERE state = 'queued'")?;
            let jobs = statement
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(jobs)
        };
        assert!(queued()?.is_empty(), "taken over: no confirmation run");
        // A speculative run nobody asked for queues its confirmation run,
        // which confirms the result; then a request gets it at once.
        let other = |speculative: bool| SubmitOptions {
            node: (!speculative).then(|| "worker-a".to_owned()),
            useful_for_secs: speculative.then_some(600),
            not_before_ms: None,
            args: vec!["other".to_owned()],
            ..options(0)
        };
        let ahead = submit_job(dir, other(true))?;
        for round in 0..2 {
            let job = queued()?.pop().expect("a speculative run waits");
            assert!(round == 1 || job == ahead);
            connection.execute(
                "UPDATE jobs SET node_id = 'node-a' WHERE job_id = ?1",
                [&job],
            )?;
            let mut commands = collect_commands(&connection, "node-a", "s1")?;
            use_results(&connection, &mut commands, &types)?;
            assert_eq!(commands.len(), 1, "round {round}");
            record_event(&connection, "node-a", "s1", start(&job))?;
            record_event(&connection, "node-a", "s1", complete(&job))?;
        }
        assert!(queued()?.is_empty(), "confirmed: no third run");
        let asked = submit_job(dir, other(false))?;
        let mut commands = collect_commands(&connection, "node-a", "s1")?;
        use_results(&connection, &mut commands, &types)?;
        assert!(commands.is_empty());
        assert_eq!(state(&connection, &asked), "completed");
        // The dashboard says so, with the time of a run as the time saved.
        connection.execute(
            "UPDATE jobs SET started_ms = finished_ms - 4000
             WHERE job_id IN (SELECT job_id FROM executions)",
            [],
        )?;
        let seen = reuse_overview(&connection, now_unix_ms()?)?;
        println!("{seen:?}");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0]["type"], "echo");
        assert_eq!(seen[0]["disputed"], 0);
        // Only its newest version counts: an older one in dispute blocks nothing.
        connection.execute(
            "INSERT INTO results VALUES ('old', 'echo', 'older', 'disputed', '', '[]', 0, 1, 1)",
            [],
        )?;
        assert_eq!(reuse_overview(&connection, now_unix_ms()?)?, seen);
        let reused = seen[0]["reused"].as_i64().unwrap();
        assert!(reused >= 1);
        assert_eq!(seen[0]["saved_ms"], reused * 4000);
        Ok(())
    }

    #[test]
    fn limits_are_advised_only_for_types_that_leave_most_of_the_machine_free() -> Result<()> {
        let (dir, connection) = setup()?;
        let now = now_unix_ms()?;
        // (type, jobs, CPU ms of a 4 s run on 8 CPUs, peak MiB, asked for memory).
        for (kind, jobs, cpu_ms, peak, asked) in [
            ("small", 3, 4400, 200, false),
            ("few", 2, 3800, 200, false),
            ("all", 5, 30_000, 200, false),
            ("asks", 5, 3800, 200, true),
        ] {
            for _ in 0..jobs {
                let job = submit(dir.path(), 0)?;
                connection.execute(
                    "UPDATE jobs SET job_type = ?2, state = 'completed', started_ms = ?3 - 4000,
                            finished_ms = ?3, used_cpu_usec = ?4, used_memory_peak_bytes = ?5,
                            eff_cpu_millicores = 8000, memory_max_bytes = ?6 WHERE job_id = ?1",
                    params![
                        job,
                        kind,
                        now,
                        cpu_ms * 1000,
                        peak << 20,
                        asked.then_some(1 << 30)
                    ],
                )?;
            }
        }
        let seen = usage_by_type(&connection, now)?;
        let of = |kind: &str| seen.iter().find(|one| one["type"] == kind).unwrap();
        assert_eq!(
            of("small")["advice"],
            serde_json::json!({ "cpus": 1.0, "memory_bytes": 512 << 20 })
        );
        assert_eq!(of("small")["cores"], 1.1);
        for kind in ["few", "all", "asks"] {
            assert!(of(kind)["advice"].is_null(), "{kind}");
        }
        assert_eq!(of("all")["whole"], true);
        // Old jobs say nothing.
        assert!(usage_by_type(&connection, now + 40 * 24 * 3_600_000)?.is_empty());
        Ok(())
    }

    #[test]
    fn hints_rarely_used_in_time_stop_running_until_requests_match_them_again() -> Result<()> {
        let (dir, connection) = setup()?;
        let dir = dir.path();
        let hint = |n: i64| SubmitOptions {
            node: None,
            useful_for_secs: Some(60),
            not_before_ms: None,
            args: vec![format!("item{n}")],
            ..options(0)
        };
        let request = |n: i64| SubmitOptions {
            args: vec![format!("item{n}")],
            ..options(0)
        };
        // A past hint n, alive from n s to n s + 0.5 s, and a request for
        // its item `after` ms from its start (`copy`: the Master's own run).
        let past_hint = |n: i64| -> Result<()> {
            let job = submit_job(dir, hint(n))?;
            connection.execute(
                "UPDATE jobs SET state = 'cancelled', created_ms = ?2, hint_until_ms = ?3
                 WHERE job_id = ?1",
                params![job, n * 1000, n * 1000 + 500],
            )?;
            Ok(())
        };
        let asked = |n: i64, after: i64, copy: bool| -> Result<()> {
            let job = submit_job(dir, request(n))?;
            connection.execute(
                "UPDATE jobs SET state = 'completed', created_ms = ?2,
                        hint_until_ms = CASE WHEN ?3 THEN 0 END WHERE job_id = ?1",
                params![job, n * 1000 + after, copy],
            )?;
            Ok(())
        };
        let brake = || hint_brake(&connection, "echo", now_unix_ms().unwrap()).unwrap();
        for n in 0..20 {
            if n == 19 {
                assert_eq!(brake(), None, "19 scored: too few to brake");
            }
            past_hint(n)?;
            match n {
                // In time: a hit.
                0..=10 => asked(n, 100, false)?,
                // Too late, or the Master's confirmation copy: no hit.
                11..=13 => asked(n, 900, false)?,
                14 => asked(n, 100, true)?,
                _ => {}
            }
        }
        assert_eq!(brake(), Some((11, 20)));
        let seen = &reuse_overview(&connection, now_unix_ms()?)?[0];
        assert_eq!(
            (&seen["hits"], &seen["hints"], &seen["braked"]),
            (&11.into(), &20.into(), &true.into())
        );
        // A new hint is not run: cancelled, with the reason.
        let connected = ["node-a".to_owned()];
        let stopped = submit_job(dir, hint(99))?;
        assign_waiting(&connection, &connected, |_| Some(budget()))?;
        assert_eq!(state(&connection, &stopped), "cancelled");
        let why: String = connection.query_row(
            "SELECT message FROM jobs WHERE job_id = ?1",
            [&stopped],
            |row| row.get(0),
        )?;
        assert!(why.contains("11") && why.contains("20"), "{why}");
        // The stopped hint still counts: a request for it in time scores
        // a hit, and with four more hits the brake lets go.
        asked(99, 0, false)?;
        connection.execute(
            "UPDATE jobs SET created_ms = ?2 WHERE job_id = ?1",
            params![stopped, 99 * 1000],
        )?;
        connection.execute(
            "UPDATE jobs SET hint_until_ms = ?2 WHERE job_id = ?1",
            params![stopped, 99 * 1000 + 500],
        )?;
        assert_eq!(brake(), Some((12, 21)));
        for n in 20..24 {
            past_hint(n)?;
            asked(n, 100, false)?;
        }
        assert_eq!(brake(), None, "16 of 25");
        let runs = submit_job(dir, hint(100))?;
        assign_waiting(&connection, &connected, |_| Some(budget()))?;
        assert_eq!(state(&connection, &runs), "queued", "not cancelled");
        Ok(())
    }

    #[test]
    fn a_speculative_job_expires_and_is_cancelled_instead_of_frozen() -> Result<()> {
        let (dir, connection) = setup()?;
        let options = || SubmitOptions {
            node: None,
            useful_for_secs: Some(600),
            not_before_ms: None,
            ..options(0)
        };
        let queued = submit_job(dir.path(), options())?;
        let running = submit_job(dir.path(), options())?;
        connection.execute(
            "UPDATE jobs SET node_id = 'node-a', state = 'running' WHERE job_id = ?1",
            [&running],
        )?;
        let normal = submit(dir.path(), 0)?;
        connection.execute(
            "UPDATE jobs SET state = 'running' WHERE job_id = ?1",
            [&normal],
        )?;
        freeze_for(
            &connection,
            "urgent",
            &[running.clone(), normal.clone()],
            &mut [],
        )?;
        let flags = |job: &str| -> Result<(bool, bool)> {
            Ok(connection.query_row(
                "SELECT cancel_requested, COALESCE(freeze_wanted, 0) FROM jobs WHERE job_id = ?1",
                [job],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        };
        assert_eq!(flags(&running)?, (true, false));
        assert_eq!(flags(&normal)?, (false, true));
        connection.execute(
            "UPDATE jobs SET useful_until_ms = 1 WHERE job_id = ?1",
            [&queued],
        )?;
        expire_speculative(&connection)?;
        assert_eq!(state(&connection, &queued), "cancelled");
        Ok(())
    }

    #[test]
    fn a_result_keeps_its_files_until_nobody_used_it_for_a_week() -> Result<()> {
        let (dir, connection) = setup()?;
        let (job, _) = run_cached(dir.path(), &connection, 'a', "x")?;
        let stored = manifest(&connection, &job, "outputs_json")?;
        let file = artifact_store(dir.path()).path(&stored[0].sha256).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
        fs::File::options()
            .write(true)
            .open(&file)?
            .set_modified(old)?;
        let day = 86_400_000i64;
        connection.execute(
            "UPDATE jobs SET finished_ms = ?1",
            [now_unix_ms()? - 8 * day],
        )?;
        assert_eq!(clean_files(dir.path())?, 0, "a result's file went");
        connection.execute(
            "UPDATE results SET used_ms = ?1",
            [now_unix_ms()? - 8 * day],
        )?;
        assert_eq!(clean_files(dir.path())?, 1);
        let left: i64 =
            connection.query_row("SELECT COUNT(*) FROM results", [], |row| row.get(0))?;
        assert_eq!(left, 0);
        Ok(())
    }

    fn complete(job_id: &str) -> WorkerJobEvent {
        event(Event::Complete(JobComplete {
            job_id: job_id.to_owned(),
            exit_code: 0,
            finished_unix_ms: 1,
            ..JobComplete::default()
        }))
    }

    /// S3-0: the same job sent twice to the same Worker over the same
    /// session; what is left of the first time does not end the second.
    #[test]
    fn what_a_worker_says_of_an_earlier_attempt_does_not_count() -> Result<()> {
        use fusion_proto::v1::JobFailed;
        let (dir, connection) = setup()?;
        let job = submit(dir.path(), 1)?;
        let send = |session: &str| -> Result<String> {
            let commands =
                collect_commands_for(&connection, "node-a", session, protocol::ATTEMPTS, false)?;
            Ok(dispatched(&commands)[0].attempt_id.clone())
        };
        let of = |attempt_id: &str, mut event: WorkerJobEvent| {
            event.attempt_id = attempt_id.to_owned();
            event
        };
        let failed = || {
            event(Event::Failed(JobFailed {
                job_id: job.clone(),
                kind: JobFailureKind::NonzeroExit as i32,
                message: "first".to_owned(),
                ..JobFailed::default()
            }))
        };
        let first = send("s1")?;
        interrupt_session(&connection, "s1", false)?;
        connection.execute("UPDATE jobs SET not_before_ms = 0", [])?;
        assert_eq!(state(&connection, &job), "queued");
        let second = send("s1")?;
        assert!(!first.is_empty() && first != second);
        for late in [failed(), complete(&job)] {
            assert!(record_event(&connection, "node-a", "s1", of(&first, late)).is_err());
            assert_eq!(state(&connection, &job), "dispatched");
        }
        // Nor one that does not say of which it is.
        assert!(record_event(&connection, "node-a", "s1", complete(&job)).is_err());
        // Reconnected: only the current one is taken back; the other stops.
        let resume = |attempt_id: &str| JobResume {
            job_ids: vec![job.clone()],
            attempt_ids: vec![attempt_id.to_owned()],
        };
        let resumed = resume_jobs(&connection, "node-a", "s1", &resume(&first))?;
        assert_eq!(resumed.taken, 0);
        // Stopping the first does not stop the second.
        assert_eq!(resumed.not_expected, [(job.clone(), first.clone())]);
        let resumed = resume_jobs(&connection, "node-a", "s2", &resume(&second))?;
        assert_eq!((resumed.taken, resumed.not_expected.len()), (1, 0));
        record_event(&connection, "node-a", "s2", of(&second, complete(&job)))?;
        assert_eq!(state(&connection, &job), "completed");
        // A second final event changes nothing.
        record_event(&connection, "node-a", "s2", of(&first, failed()))?;
        assert_eq!(state(&connection, &job), "completed");
        Ok(())
    }

    /// A job whose output did not all arrive says so.
    #[test]
    fn output_that_did_not_arrive_is_noticed() -> Result<()> {
        for (printed, whole) in [(Some(5), true), (Some(9), false), (None, true)] {
            let (dir, connection) = setup()?;
            let job = submit(dir.path(), 0)?;
            collect_commands(&connection, "node-a", "s1")?;
            let progress = event(Event::Progress(JobProgress {
                job_id: job.clone(),
                stream: OutputStream::Stdout as i32,
                data: b"hello".to_vec(),
                offset: Some(0),
            }));
            record_event(&connection, "node-a", "s1", progress)?;
            let mut done = complete(&job);
            done.output_bytes = printed;
            record_event(&connection, "node-a", "s1", done)?;
            assert_eq!(state(&connection, &job), "completed");
            let warned = system_log(&connection, &job).contains("4 of its 9 bytes");
            assert_eq!(warned, !whole);
        }
        Ok(())
    }

    /// S3-0: told to forget how a job ended once it is stored or refused,
    /// never because the database failed.
    #[test]
    fn a_worker_forgets_a_final_event_only_when_it_is_settled() -> Result<()> {
        let (dir, connection) = setup()?;
        let job = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s1")?;
        let mut done = complete(&job);
        done.attempt_id = "one".to_owned();
        let stored = final_attempt(&done).expect("final");
        assert_eq!((stored.job_id, stored.attempt_id), (job, "one".to_owned()));
        assert!(final_attempt(&event(Event::Resume(JobResume::default()))).is_none());

        assert!(settled(&Err(anyhow::anyhow!("of an earlier attempt"))));
        connection.pragma_update(None, "query_only", true)?;
        assert!(!settled(&record_event(
            &connection,
            "node-a",
            "s1",
            done.clone()
        )));
        connection.pragma_update(None, "query_only", false)?;
        assert!(settled(&record_event(&connection, "node-a", "s1", done)));
        Ok(())
    }

    #[test]
    fn a_reconnected_worker_takes_back_its_jobs_and_only_those() -> Result<()> {
        let (dir, connection) = setup()?;
        let kept = submit(dir.path(), 0)?;
        let lost = submit(dir.path(), 1)?;
        let finished = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s1")?;
        record_event(&connection, "node-a", "s1", complete(&finished))?;
        // Old-session events no longer count once the session changes…
        let resumed = resume_jobs(
            &connection,
            "node-a",
            "s2",
            &has(&[
                kept.clone(),
                finished.clone(),
                "4f6c1c84-0000-4000-8000-000000000000".to_owned(),
            ]),
        )?;
        assert_eq!(resumed.taken, 1);
        // The unknown job is not expected; the finished one is (its final
        // event comes again).
        assert_eq!(
            resumed.not_expected,
            vec![(
                "4f6c1c84-0000-4000-8000-000000000000".to_owned(),
                String::new()
            )]
        );
        assert_eq!(state(&connection, &kept), "dispatched");
        // The job the Worker no longer has is interrupted (and retried).
        assert_eq!(state(&connection, &lost), "queued");
        // …the taken job's events count in the new session.
        assert!(record_event(&connection, "node-a", "s1", complete(&kept)).is_err());
        record_event(&connection, "node-a", "s2", complete(&kept))?;
        assert_eq!(state(&connection, &kept), "completed");
        // A final event sent again is ignored without an error.
        record_event(&connection, "node-a", "s2", complete(&finished))?;
        record_event(&connection, "node-a", "s2", complete(&kept))?;
        assert_eq!(state(&connection, &finished), "completed");
        // Another node cannot take a job that is not its own.
        let other = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s2")?;
        let resumed = resume_jobs(&connection, "node-b", "s3", &has(&[other.clone()]))?;
        assert_eq!(resumed.taken, 0);
        assert_eq!(state(&connection, &other), "dispatched");
        assert!(record_event(&connection, "node-b", "s3", complete(&other)).is_err());
        Ok(())
    }

    /// A job sent just as the channel closed never reached the Worker: it
    /// waits again without using its only attempt. One that had started
    /// is still interrupted.
    #[test]
    fn a_job_the_worker_never_received_waits_again() -> Result<()> {
        let (dir, connection) = setup()?;
        let unreceived = submit(dir.path(), 0)?;
        let started = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s1")?;
        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Start(JobStart {
                job_id: started.clone(),
                started_unix_ms: 1,
                ..JobStart::default()
            })),
        )?;
        resume_jobs(&connection, "node-a", "s2", &has(&[]))?;
        assert_eq!(state(&connection, &unreceived), "queued");
        assert_eq!(state(&connection, &started), "interrupted");
        Ok(())
    }

    #[test]
    fn during_the_grace_period_only_cancelled_jobs_end() -> Result<()> {
        let (dir, connection) = setup()?;
        let running = submit(dir.path(), 0)?;
        let cancelled = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s1")?;
        cancel_job(dir.path(), &cancelled)?;
        interrupt_session(&connection, "s1", true)?;
        assert_eq!(state(&connection, &cancelled), "cancelled");
        assert_eq!(state(&connection, &running), "dispatched");
        // A cancellation pending when the Worker took the job back is sent
        // again in the new session.
        let late = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s1")?;
        connection.execute(
            "UPDATE jobs SET cancel_requested = 1, cancel_sent = 1 WHERE job_id = ?1",
            [&late],
        )?;
        resume_jobs(
            &connection,
            "node-a",
            "s2",
            &has(&[running.clone(), late.clone()]),
        )?;
        let commands = collect_commands(&connection, "node-a", "s2")?;
        assert!(commands.iter().any(|command| matches!(
            &command.command,
            Some(Command::Cancel(cancel)) if cancel.job_id == late
        )));
        // When the grace period ends without the Worker, the rest end too.
        interrupt_session(&connection, "s2", false)?;
        assert_eq!(state(&connection, &running), "interrupted");
        Ok(())
    }

    #[test]
    fn jobs_nobody_takes_back_after_a_restart_end_interrupted() -> Result<()> {
        let (dir, connection) = setup()?;
        let kept = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s1")?;
        let never = submit_job(
            dir.path(),
            SubmitOptions {
                node: Some("worker-b".to_owned()),
                ..options(0)
            },
        )?;
        collect_commands(&connection, "node-b", "s2")?;
        // The Master restarts with both active.
        let earlier = active_jobs_at_start(&connection)?;
        assert_eq!(earlier.len(), 2);
        // worker-a comes back and takes its job; worker-b never does.
        resume_jobs(
            &connection,
            "node-a",
            "s3",
            &has(std::slice::from_ref(&kept)),
        )?;
        assert_eq!(state(&connection, &never), "dispatched");
        assert_eq!(expire_jobs_from_before(&connection, &earlier)?, 1);
        assert_eq!(state(&connection, &never), "interrupted");
        assert_eq!(
            state(&connection, &kept),
            "dispatched",
            "taken back: not touched"
        );
        Ok(())
    }

    #[test]
    fn reconnect_only_interrupts_jobs_of_older_sessions() -> Result<()> {
        let (dir, connection) = setup()?;
        let old = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s1")?;
        let new = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s2")?;
        interrupt_jobs(&connection, "node-a", Some("s2"), "Worker reconnected")?;
        assert_eq!(state(&connection, &old), "interrupted");
        assert_eq!(state(&connection, &new), "dispatched");
        Ok(())
    }

    #[test]
    fn cancel_is_sent_once_and_queued_jobs_cancel_immediately() -> Result<()> {
        let (dir, connection) = setup()?;
        let queued = submit(dir.path(), 0)?;
        cancel_job(dir.path(), &queued)?;
        assert_eq!(state(&connection, &queued), "cancelled");
        assert!(collect_commands(&connection, "node-a", "s1")?.is_empty());

        let running = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s1")?;
        cancel_job(dir.path(), &running[..8])?;
        let commands = collect_commands(&connection, "node-a", "s1")?;
        assert!(matches!(
            commands.as_slice(),
            [MasterJobCommand {
                command: Some(Command::Cancel(_))
            }]
        ));
        assert!(collect_commands(&connection, "node-a", "s1")?.is_empty());
        Ok(())
    }

    #[test]
    fn process_limits_are_stored_and_dispatched() -> Result<()> {
        let (dir, connection) = setup()?;
        let limited = submit_job(
            dir.path(),
            SubmitOptions {
                pids_max: Some(50),
                ..options(0)
            },
        )?;
        let commands = collect_commands(&connection, "node-a", "s1")?;
        assert_eq!(
            dispatched_limits(&commands),
            [Some(JobLimits {
                pids_max: Some(50),
                ..JobLimits::default()
            })]
        );
        let stored: Option<i64> = connection.query_row(
            "SELECT pids_max FROM jobs WHERE job_id = ?1",
            [&limited],
            |row| row.get(0),
        )?;
        assert_eq!(stored, Some(50));

        submit(dir.path(), 0)?;
        let commands = collect_commands(&connection, "node-a", "s1")?;
        assert_eq!(dispatched_limits(&commands), [Some(JobLimits::default())]);
        Ok(())
    }

    #[test]
    fn zero_processes_is_refused() -> Result<()> {
        let (dir, connection) = setup()?;
        let error = submit_job(
            dir.path(),
            SubmitOptions {
                pids_max: Some(0),
                ..options(0)
            },
        )
        .expect_err("zero is not a limit")
        .to_string();
        assert!(error.contains("--pids"), "{error}");
        let jobs: i64 = connection.query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))?;
        assert_eq!(jobs, 0);
        Ok(())
    }

    #[test]
    fn databases_without_the_pids_column_are_migrated() -> Result<()> {
        let (dir, connection) = setup()?;
        let old_job = submit(dir.path(), 0)?;
        connection.execute("ALTER TABLE jobs DROP COLUMN pids_max", [])?;
        // A database of before that column (schema 1).
        connection.pragma_update(None, "user_version", 1)?;
        drop(connection);

        crate::initialize_database(dir.path())?;
        let connection = open_database(dir.path())?;
        let stored: Option<i64> = connection.query_row(
            "SELECT pids_max FROM jobs WHERE job_id = ?1",
            [&old_job],
            |row| row.get(0),
        )?;
        assert_eq!(stored, None);
        let commands = collect_commands(&connection, "node-a", "s1")?;
        assert_eq!(dispatched_limits(&commands), [Some(JobLimits::default())]);
        Ok(())
    }

    fn with_requirements() -> SubmitOptions {
        SubmitOptions {
            min_cpus: Some(4),
            min_memory_bytes: Some(4 << 30),
            architectures: vec![
                "amd64".to_owned(),
                "aarch64".to_owned(),
                "x86_64".to_owned(),
            ],
            cpu_millicores: Some(500),
            memory_max_bytes: Some(512 << 20),
            ..options(1)
        }
    }

    #[test]
    fn jobs_without_requirements_dispatch_empty_requirements() -> Result<()> {
        let (dir, connection) = setup()?;
        submit(dir.path(), 0)?;
        let submits = dispatched(&collect_commands(&connection, "node-a", "s1")?);
        assert_eq!(submits.len(), 1);
        assert_eq!(submits[0].requirements, Some(JobRequirements::default()));
        Ok(())
    }

    #[test]
    fn requirements_and_limits_are_stored_and_survive_retries() -> Result<()> {
        let (dir, connection) = setup()?;
        let job_id = submit_job(dir.path(), with_requirements())?;
        let expected_requirements = JobRequirements {
            min_logical_cpus: Some(4),
            min_available_memory_bytes: Some(4 << 30),
            // Aliases normalized, duplicates removed, order kept.
            architectures: vec!["x86_64".to_owned(), "aarch64".to_owned()],
        };
        let expected_limits = JobLimits {
            cpu_millicores: Some(500),
            memory_max_bytes: Some(512 << 20),
            pids_max: None,
        };
        let first = dispatched(&collect_commands(&connection, "node-a", "s1")?);
        assert_eq!(first[0].requirements.as_ref(), Some(&expected_requirements));
        assert_eq!(first[0].limits, Some(expected_limits));

        // The Worker disconnects; the retry carries the same requirements.
        interrupt_session(&connection, "s1", false)?;
        assert_eq!(state(&connection, &job_id), "queued");
        let retry = dispatched(&collect_commands(&connection, "node-a", "s2")?);
        assert_eq!(retry[0].job_id, job_id);
        assert_eq!(retry[0].requirements.as_ref(), Some(&expected_requirements));
        assert_eq!(retry[0].limits, Some(expected_limits));
        Ok(())
    }

    #[test]
    fn invalid_requirements_are_refused() -> Result<()> {
        let (dir, connection) = setup()?;
        for (options, flag) in [
            (
                SubmitOptions {
                    min_cpus: Some(0),
                    ..options(0)
                },
                "--min-cpus",
            ),
            (
                SubmitOptions {
                    min_memory_bytes: Some(0),
                    ..options(0)
                },
                "--min-memory",
            ),
            (
                SubmitOptions {
                    architectures: vec!["x86_46".to_owned()],
                    ..options(0)
                },
                "--architectures",
            ),
        ] {
            let error = format!("{:#}", submit_job(dir.path(), options).expect_err(flag));
            assert!(error.contains(flag), "{error}");
        }
        let jobs: i64 = connection.query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))?;
        assert_eq!(jobs, 0);
        Ok(())
    }

    #[test]
    fn databases_without_requirement_columns_are_migrated() -> Result<()> {
        let (dir, connection) = setup()?;
        let old_job = submit(dir.path(), 0)?;
        for column in ["req_min_cpus", "req_min_memory_bytes", "req_architectures"] {
            connection.execute(&format!("ALTER TABLE jobs DROP COLUMN {column}"), [])?;
        }
        // A database of before those columns (schema 1).
        connection.pragma_update(None, "user_version", 1)?;
        drop(connection);

        crate::initialize_database(dir.path())?;
        let connection = open_database(dir.path())?;
        let submits = dispatched(&collect_commands(&connection, "node-a", "s1")?);
        assert_eq!(submits[0].job_id, old_job);
        assert_eq!(submits[0].requirements, Some(JobRequirements::default()));
        // New jobs on the migrated database keep their requirements.
        submit_job(dir.path(), with_requirements())?;
        let submits = dispatched(&collect_commands(&connection, "node-a", "s1")?);
        assert_eq!(
            submits[0].requirements.as_ref().map(|r| r.min_logical_cpus),
            Some(Some(4))
        );
        Ok(())
    }

    fn system_log(connection: &Connection, job_id: &str) -> String {
        connection
            .prepare("SELECT data FROM job_logs WHERE job_id = ?1 AND stream = 'system'")
            .and_then(|mut statement| {
                statement
                    .query_map([job_id], |row| row.get::<_, Vec<u8>>(0))?
                    .map(|data| data.map(|data| String::from_utf8_lossy(&data).into_owned()))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .expect("logs")
            .join("\n")
    }

    fn fail(job_id: &str, kind: JobFailureKind) -> WorkerJobEvent {
        event(Event::Failed(fusion_proto::v1::JobFailed {
            job_id: job_id.to_owned(),
            kind: kind as i32,
            message: "exited with code 3".to_owned(),
            exit_code: Some(3),
            ..Default::default()
        }))
    }

    #[test]
    fn higher_priority_goes_first_then_older() -> Result<()> {
        let (dir, connection) = setup()?;
        let low = submit_job(
            dir.path(),
            SubmitOptions {
                priority: -1,
                ..options(0)
            },
        )?;
        let normal = submit(dir.path(), 0)?;
        let high = submit_job(
            dir.path(),
            SubmitOptions {
                priority: 1,
                ..options(0)
            },
        )?;
        let normal_later = submit(dir.path(), 0)?;
        let order: Vec<String> = dispatched(&collect_commands(&connection, "node-a", "s1")?)
            .into_iter()
            .map(|submit| submit.job_id)
            .collect();
        assert_eq!(order, [high, normal, normal_later, low]);
        Ok(())
    }

    #[test]
    fn failures_are_retried_only_for_the_listed_causes_after_a_wait() -> Result<()> {
        let (dir, connection) = setup()?;
        // Default policy: a non-zero exit is not retried, and it says why.
        let default = submit(dir.path(), 2)?;
        collect_commands(&connection, "node-a", "s1")?;
        record_event(
            &connection,
            "node-a",
            "s1",
            fail(&default, JobFailureKind::NonzeroExit),
        )?;
        assert_eq!(state(&connection, &default), "failed");
        assert!(system_log(&connection, &default).contains("--retry-on does not include exit"));

        let listed = submit_job(
            dir.path(),
            SubmitOptions {
                retry_on: vec!["exit".to_owned(), "oom".to_owned()],
                ..options(1)
            },
        )?;
        collect_commands(&connection, "node-a", "s1")?;
        record_event(
            &connection,
            "node-a",
            "s1",
            fail(&listed, JobFailureKind::NonzeroExit),
        )?;
        assert_eq!(state(&connection, &listed), "queued");
        assert!(system_log(&connection, &listed).contains("retrying in 1 s (attempt 2 of 2)"));
        // It waits before being sent again.
        assert!(dispatched(&collect_commands(&connection, "node-a", "s1")?).is_empty());
        connection.execute(
            "UPDATE jobs SET not_before_ms = 0 WHERE job_id = ?1",
            [&listed],
        )?;
        assert_eq!(
            dispatched(&collect_commands(&connection, "node-a", "s1")?).len(),
            1
        );
        // No attempts left: it ends, and says so.
        record_event(
            &connection,
            "node-a",
            "s1",
            fail(&listed, JobFailureKind::MemoryLimit),
        )?;
        assert_eq!(state(&connection, &listed), "oom_killed");
        assert!(system_log(&connection, &listed).contains("no attempts left (2 of 2)"));

        // A cancellation is never retried.
        let cancelled = submit_job(
            dir.path(),
            SubmitOptions {
                retry_on: RETRY_CAUSES.map(str::to_owned).to_vec(),
                ..options(3)
            },
        )?;
        collect_commands(&connection, "node-a", "s1")?;
        record_event(
            &connection,
            "node-a",
            "s1",
            fail(&cancelled, JobFailureKind::Cancelled),
        )?;
        assert_eq!(state(&connection, &cancelled), "cancelled");

        assert!(
            submit_job(
                dir.path(),
                SubmitOptions {
                    retry_on: vec!["never".to_owned()],
                    ..options(1)
                }
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn a_drained_or_paused_node_gets_no_new_jobs_and_held_nodes_say_why() -> Result<()> {
        let (dir, connection) = setup()?;
        let job_id = submit(dir.path(), 0)?;
        crate::set_drained(dir.path(), "worker-a", true)?;
        connection.execute("UPDATE nodes SET paused = 1 WHERE node_id = 'node-b'", [])?;
        assert!(dispatched(&collect_commands(&connection, "node-a", "s1")?).is_empty());
        assert_eq!(state(&connection, &job_id), "queued");
        let held = held_nodes(&connection, true)?;
        assert!(held["node-a"].starts_with("drained"), "{held:?}");
        assert_eq!(held["node-b"], "paused by its owner");
        crate::set_drained(dir.path(), "worker-a", false)?;
        assert!(!held_nodes(&connection, true)?.contains_key("node-a"));
        // A job for that node (--node) waits while its owner has it paused.
        connection.execute("UPDATE nodes SET paused = 1 WHERE node_id = 'node-a'", [])?;
        assert!(dispatched(&collect_commands(&connection, "node-a", "s1")?).is_empty());
        connection.execute("UPDATE nodes SET paused = 0 WHERE node_id = 'node-a'", [])?;
        assert_eq!(
            dispatched(&collect_commands(&connection, "node-a", "s1")?).len(),
            1
        );
        Ok(())
    }

    #[test]
    fn a_busy_node_gets_nothing_new_and_keeps_all_it_runs() -> Result<()> {
        let (dir, connection) = setup()?;
        let running = submit(dir.path(), 0)?;
        assert_eq!(
            dispatched(&collect_commands(&connection, "node-a", "s1")?).len(),
            1
        );
        // A service member runs there too.
        connection.execute(
            "UPDATE jobs SET state = 'running', member_name = 'web' WHERE job_id = ?1",
            [&running],
        )?;
        let waiting = submit(dir.path(), 0)?;
        connection.execute("UPDATE nodes SET busy = 1 WHERE node_id = 'node-a'", [])?;
        // Nothing new, also with --node: it waits, and says why without
        // saying which application.
        assert!(dispatched(&collect_commands(&connection, "node-a", "s1")?).is_empty());
        assert_eq!(state(&connection, &waiting), "queued");
        let held = held_nodes(&connection, true)?;
        assert_eq!(held["node-a"], "busy: its owner is using it");
        // What runs stays: the dispatcher moves members only off drained and
        // paused nodes.
        assert!(!held_nodes(&connection, false)?.contains_key("node-a"));
        crate::service::move_off_held(&connection, &held_nodes(&connection, false)?)?;
        let (state_now, cancel): (String, bool) = connection.query_row(
            "SELECT state, cancel_requested FROM jobs WHERE job_id = ?1",
            [&running],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!((state_now.as_str(), cancel), ("running", false));
        // Not busy again: the waiting one goes.
        connection.execute("UPDATE nodes SET busy = 0 WHERE node_id = 'node-a'", [])?;
        assert_eq!(
            dispatched(&collect_commands(&connection, "node-a", "s1")?).len(),
            1
        );
        Ok(())
    }

    #[test]
    fn closing_a_blender_job_notes_it_in_the_library() -> Result<()> {
        let (dir, connection) = setup()?;
        let check = || -> Result<(Option<i64>, Option<i64>, String)> {
            Ok(connection.query_row(
                "SELECT ok_ms, failed_ms, reason FROM app_checks
                 WHERE app = 'blender' AND node_id = 'node-a'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?)
        };
        let ends = |good: bool| -> Result<()> {
            let job_id = submit(dir.path(), 0)?;
            connection.execute(
                "UPDATE jobs SET job_type = ?2, job_type_version = '4.5.1' WHERE job_id = ?1",
                params![job_id, fusion_build::blender::RENDER_TYPE],
            )?;
            collect_commands(&connection, "node-a", "s1")?;
            let done = if good {
                Event::Complete(JobComplete {
                    job_id,
                    finished_unix_ms: 2,
                    ..JobComplete::default()
                })
            } else {
                Event::Failed(fusion_proto::v1::JobFailed {
                    job_id,
                    kind: JobFailureKind::NonzeroExit as i32,
                    message: "exit status 1".to_owned(),
                    ..fusion_proto::v1::JobFailed::default()
                })
            };
            record_event(&connection, "node-a", "s1", event(done))
        };
        ends(true)?;
        let (ok, failed, _) = check()?;
        assert!(ok.is_some() && failed.is_none());
        ends(false)?;
        let (still_ok, failed, reason) = check()?;
        assert_eq!(still_ok, ok, "a failure keeps the last good run");
        assert!(
            failed.is_some() && reason.contains("exit status 1"),
            "{reason}"
        );
        Ok(())
    }

    #[test]
    fn a_job_that_is_not_idempotent_waits_for_the_user_to_retry_it() -> Result<()> {
        let (dir, connection) = setup()?;
        let job_id = submit(dir.path(), 3)?;
        let mut commands = collect_commands(&connection, "node-a", "s1")?;
        let types = [fusion_proto::v1::JobTypeInfo {
            files: false,
            version: String::new(),
            name: "echo".to_owned(),
            max_timeout_secs: 0,
            not_idempotent: true,
            ..Default::default()
        }];
        mark_not_idempotent(&connection, &mut commands, &types)?;
        assert_eq!(dispatched(&commands).len(), 1);
        interrupt_session(&connection, "s1", false)?;
        assert_eq!(state(&connection, &job_id), "interrupted");
        assert!(system_log(&connection, &job_id).contains("fusion job retry"));

        retry_job(dir.path(), &job_id)?;
        assert_eq!(state(&connection, &job_id), "queued");
        assert_eq!(
            dispatched(&collect_commands(&connection, "node-a", "s2")?).len(),
            1
        );
        let (attempts, max_attempts): (i64, i64) = connection.query_row(
            "SELECT attempts, max_attempts FROM jobs WHERE job_id = ?1",
            [&job_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!((attempts, max_attempts), (2, 2));
        // Only jobs that ended without completing.
        assert!(retry_job(dir.path(), &job_id).is_err());
        Ok(())
    }

    /// S3-0: a job sent after the copy was made waits again once it is
    /// restored: only one that can run twice is sent by itself.
    #[test]
    fn after_a_restore_a_job_that_may_have_run_waits_for_a_person() -> Result<()> {
        for not_idempotent in [true, false] {
            let (dir, connection) = setup()?;
            let job_id = submit(dir.path(), 3)?;
            let copy = crate::backup::make(dir.path(), "manual-")?;
            collect_commands(&connection, "node-a", "s1")?;
            record_event(&connection, "node-a", "s1", complete(&job_id))?;
            drop(connection);
            crate::backup::restore(dir.path(), &copy)?;

            let types = [fusion_proto::v1::JobTypeInfo {
                name: "echo".to_owned(),
                not_idempotent,
                ..Default::default()
            }];
            let connection = open_database(dir.path())?;
            let send = || -> Result<usize> {
                let mut commands = collect_commands(&connection, "node-a", "s2")?;
                mark_not_idempotent(&connection, &mut commands, &types)?;
                Ok(dispatched(&commands).len())
            };
            if not_idempotent {
                assert_eq!(send()?, 0);
                // The Worker still had how it ended: told, for that person.
                for _ in 0..2 {
                    record_event(&connection, "node-a", "s2", complete(&job_id))?;
                }
                let log = system_log(&connection, &job_id);
                assert_eq!(log.matches("already ran this job").count(), 1, "{log}");
                assert_eq!(state(&connection, &job_id), "interrupted");
                assert!(system_log(&connection, &job_id).contains("fusion job retry"));
                retry_job(dir.path(), &job_id)?;
            }
            assert_eq!(send()?, 1);
            assert_eq!(state(&connection, &job_id), "dispatched");
        }
        Ok(())
    }

    /// The pieces of `batch_id`: (first, node, state, copy of).
    fn pieces_of(connection: &Connection, batch_id: &str) -> Vec<(i64, String, String, bool)> {
        connection
            .prepare(
                "SELECT batch_first, node_id, state, copy_of IS NOT NULL FROM jobs
                 WHERE batch_id = ?1 ORDER BY batch_first, created_ms",
            )
            .and_then(|mut statement| {
                statement
                    .query_map([batch_id], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                    })?
                    .collect()
            })
            .expect("pieces")
    }

    fn job_at(connection: &Connection, batch_id: &str, first: i64, copy: bool) -> String {
        connection
            .query_row(
                "SELECT job_id FROM jobs WHERE batch_id = ?1 AND batch_first = ?2
                      AND (copy_of IS NOT NULL) = ?3",
                params![batch_id, first, copy],
                |row| row.get(0),
            )
            .expect("piece")
    }

    /// Dispatches what `node` was given and starts it `ago_ms` back.
    fn run_on(connection: &Connection, node: &str, session: &str, ago_ms: i64) -> Result<()> {
        for submit in dispatched(&collect_commands(connection, node, session)?) {
            record_event(
                connection,
                node,
                session,
                event(Event::Start(JobStart {
                    job_id: submit.job_id.clone(),
                    ..JobStart::default()
                })),
            )?;
            connection.execute(
                "UPDATE jobs SET started_ms = started_ms - ?2 WHERE job_id = ?1",
                params![submit.job_id, ago_ms],
            )?;
        }
        Ok(())
    }

    /// A Worker of `cpus` CPUs whose `kind` comes from `sheet` ("": by hand).
    fn with_sheet(kind: &str, sheet: &str, cpus: u32) -> fusion_proto::v1::JobSupport {
        let mut support = budget();
        support.cpu_millicores = cpus * 1000;
        support.types[0].name = kind.to_owned();
        support.types[0].sheet = sheet.to_owned();
        support
    }

    /// A batch of `pieces` numbers, one CPU each.
    fn sheet_batch(dir: &Path, kind: &str, node: Option<&str>, pieces: u64) -> Result<String> {
        crate::batch::submit_batch(
            dir,
            SubmitOptions {
                node: node.map(str::to_owned),
                job_type: kind.to_owned(),
                args: vec!["{first}".to_owned()],
                cpu_millicores: Some(1000),
                memory_max_bytes: Some(1 << 20),
                ..options(1)
            },
            (1, pieces),
            Some(1),
        )
    }

    fn sheets_of(connection: &Connection, batch: &str) -> Vec<Option<String>> {
        connection
            .prepare("SELECT DISTINCT req_sheet FROM jobs WHERE batch_id = ?1")
            .and_then(|mut all| all.query_map([batch], |row| row.get(0))?.collect())
            .expect("sheets")
    }

    /// 7b: two Workers with the same type name and another sheet never share
    /// a batch, not even within one pass, nor after one of them changes it.
    #[test]
    fn a_batch_keeps_to_the_sheet_it_started_with() -> Result<()> {
        let (dir, connection) = setup()?;
        let both = ["node-a".to_owned(), "node-b".to_owned()];
        let (one, two) = ("1".repeat(64), "2".repeat(64));
        let batch = sheet_batch(dir.path(), "echo", None, 4)?;
        let at = |a: &'static str, b: &'static str| {
            move |node: &str| {
                let sheet = if node == "node-a" { a } else { b };
                Some(with_sheet("echo", &sheet.repeat(64), 2))
            }
        };
        // One each: the tie is settled the same way every time.
        assign_waiting(&connection, &both, at("2", "1"))?;
        assert_eq!(sheets_of(&connection, &batch), [Some(two.clone())]);
        let nodes = |first: i64| node_of(&connection, &job_at(&connection, &batch, first, false));
        assert_eq!(
            [nodes(1).0, nodes(2).0, nodes(3).0, nodes(4).0],
            ["node-a", "node-a", "", ""]
        );
        let why = nodes(1).1.unwrap_or_default();
        assert!(
            why.contains("not chosen: worker-b: F14: ") && why.contains("111111111111,"),
            "{why}"
        );
        // It is what the Worker is sent.
        let mut commands = collect_commands(&connection, "node-a", "s1")?;
        keep_to_sheet(
            &connection,
            &mut commands,
            &with_sheet("echo", &two, 2).types,
        )?;
        let sent = dispatched(&commands);
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|submit| submit.sheet == two));
        // Its owner changes it halfway: nobody has the batch's any more.
        interrupt_session(&connection, "s1", false)?;
        connection.execute("UPDATE jobs SET not_before_ms = NULL", [])?;
        assign_waiting(&connection, &both, at("1", "1"))?;
        for first in 1..=4 {
            let (node, why) = nodes(first);
            assert_eq!(node, "");
            assert_eq!(why.unwrap_or_default().matches("F14: ").count(), 2);
        }
        // Another one has it: the rest go there, a copy of a piece too.
        assign_waiting(&connection, &both, at("1", "2"))?;
        assert_eq!(nodes(1).0, "node-b");
        run_on(&connection, "node-b", "s2", 60_000)?;
        for first in [1, 2] {
            let job = job_at(&connection, &batch, first, false);
            if first == 1 {
                record_event(&connection, "node-b", "s2", complete(&job))?;
                connection.execute(
                    "UPDATE jobs SET finished_ms = started_ms + 100 WHERE job_id = ?1",
                    [&job],
                )?;
            }
        }
        connection.execute(
            "UPDATE jobs SET state = 'completed', started_ms = 1, finished_ms = 101, node_id = 'node-b'
             WHERE batch_id = ?1 AND state = 'queued'",
            [&batch],
        )?;
        copy_slow_pieces(&connection)?;
        let copy = job_at(&connection, &batch, 2, true);
        assign_waiting(&connection, &both, at("1", "2"))?;
        let (node, why) = node_of(&connection, &copy);
        assert_eq!(node, "");
        assert!(why.unwrap_or_default().contains("worker-a: F14: "));
        // Another batch is free to use the other sheet; a job on its own is
        // tied to none.
        let alone = submit_job(
            dir.path(),
            SubmitOptions {
                node: None,
                ..options(0)
            },
        )?;
        let next = sheet_batch(dir.path(), "echo", None, 1)?;
        assign_waiting(&connection, &both, at("1", "1"))?;
        assert_eq!(sheets_of(&connection, &next), [Some(one)]);
        let tied: Option<String> = connection.query_row(
            "SELECT req_sheet FROM jobs WHERE job_id = ?1",
            [&alone],
            |row| row.get(0),
        )?;
        assert_eq!(tied, None);
        Ok(())
    }

    /// 7b: with `--node` the Master does not choose; what it sends is looked
    /// at. The same for a piece whose Worker changed its sheet in between.
    #[test]
    fn a_piece_is_not_sent_to_a_worker_whose_sheet_changed() -> Result<()> {
        let (dir, connection) = setup()?;
        let (one, two) = ("1".repeat(64), "2".repeat(64));
        for node in [Some("worker-a"), None] {
            let batch = sheet_batch(dir.path(), "echo", node, 2)?;
            let second = job_at(&connection, &batch, 2, false);
            let send = |sheet: &str| -> Result<Vec<JobSubmit>> {
                let support = with_sheet("echo", sheet, 1);
                assign_waiting(&connection, &["node-a".to_owned()], |_| {
                    Some(with_sheet("echo", &one, 4))
                })?;
                let mut commands = collect_commands(&connection, "node-a", "s1")?;
                keep_to_sheet(&connection, &mut commands, &support.types)?;
                Ok(dispatched(&commands))
            };
            connection.execute(
                "UPDATE jobs SET not_before_ms = 1 << 60 WHERE job_id = ?1",
                [&second],
            )?;
            assert_eq!(send(&one)?.len(), 1);
            assert_eq!(sheets_of(&connection, &batch), [Some(one.clone())]);
            for sheet in [two.as_str(), ""] {
                connection.execute(
                    "UPDATE jobs SET not_before_ms = NULL WHERE job_id = ?1",
                    [&second],
                )?;
                assert!(send(sheet)?.is_empty());
                assert_eq!(state(&connection, &second), "queued");
                let (attempts, waits, why): (i64, bool, Option<String>) = connection.query_row(
                    "SELECT attempts, not_before_ms > created_ms, message FROM jobs WHERE job_id = ?1",
                    [&second],
                    |row| Ok((row.get(0)?, row.get::<_, Option<bool>>(1)?.unwrap_or(false), row.get(2)?)),
                )?;
                assert_eq!((attempts, waits), (0, node.is_some()));
                // Chosen by the Master, it is chosen again; where, says why.
                assert_eq!(
                    why.is_some_and(|why| why.starts_with("F14: ")),
                    node.is_some()
                );
                let expected = if node.is_some() { "node-a" } else { "" };
                assert_eq!(node_of(&connection, &second).0, expected);
            }
            // The sheet comes back: it goes, and no longer says it waits.
            connection.execute("UPDATE jobs SET not_before_ms = NULL", [])?;
            assert_eq!(send(&one)?.len(), 1);
            let why: Option<String> = connection.query_row(
                "SELECT message FROM jobs WHERE job_id = ?1",
                [&second],
                |row| row.get(0),
            )?;
            assert_eq!(why, None);
            connection.execute("UPDATE jobs SET state = 'completed'", [])?;
        }
        Ok(())
    }

    /// 7b (H2): the Blender adapter and one sheet of it share a render, two
    /// sheets do not.
    #[test]
    fn the_blender_adapter_shares_a_render_with_a_sheet() -> Result<()> {
        let (dir, connection) = setup()?;
        let kind = fusion_build::blender::RENDER_TYPE;
        let one = "1".repeat(64);
        let send = |node: &str, sheet: &str| -> Result<usize> {
            let mut commands = collect_commands(&connection, node, "s1")?;
            keep_to_sheet(
                &connection,
                &mut commands,
                &with_sheet(kind, sheet, 1).types,
            )?;
            Ok(dispatched(&commands).len())
        };
        let batch = sheet_batch(dir.path(), kind, None, 3)?;
        assign_waiting(&connection, &["node-a".to_owned()], |_| {
            Some(with_sheet(kind, "", 1))
        })?;
        assert_eq!(send("node-a", "")?, 1);
        assert_eq!(sheets_of(&connection, &batch), [None]);
        let both = ["node-a".to_owned(), "node-b".to_owned()];
        assign_waiting(&connection, &both, |node| {
            Some(with_sheet(
                kind,
                if node == "node-a" { "" } else { &one },
                1,
            ))
        })?;
        assert_eq!(sheets_of(&connection, &batch), [Some(one.clone())]);
        assert_eq!(send("node-b", &one)?, 1);
        connection.execute(
            "UPDATE jobs SET state = 'completed' WHERE state = 'dispatched'",
            [],
        )?;
        // The adapter may still take the last one; another sheet may not.
        let last = job_at(&connection, &batch, 3, false);
        assign_waiting(&connection, &both[1..], |_| {
            Some(with_sheet(kind, &"2".repeat(64), 1))
        })?;
        assert_eq!(node_of(&connection, &last).0, "");
        assign_waiting(&connection, &both[..1], |_| Some(with_sheet(kind, "", 1)))?;
        assert_eq!(send("node-a", "")?, 1);
        Ok(())
    }

    /// 7b: a mended sheet is chosen by `batch retry` only while no piece is
    /// done: it would mix two.
    #[test]
    fn a_batch_chooses_its_sheet_again_only_with_nothing_done() -> Result<()> {
        for done in [false, true] {
            let (dir, connection) = setup()?;
            let batch = sheet_batch(dir.path(), "echo", None, 2)?;
            let on = |sheet: &'static str| {
                assign_waiting(&connection, &["node-a".to_owned()], move |_| {
                    Some(with_sheet("echo", &sheet.repeat(64), 1))
                })
            };
            on("1")?;
            let end = if done { "completed" } else { "failed" };
            connection.execute(
                "UPDATE jobs SET state = ?2 WHERE batch_id = ?1 AND node_id != ''",
                params![batch, end],
            )?;
            crate::batch::retry_batch(dir.path(), &batch, false)?;
            on("2")?;
            let kept = if done { "1" } else { "2" };
            assert_eq!(sheets_of(&connection, &batch), [Some(kept.repeat(64))]);
        }
        Ok(())
    }

    #[test]
    fn a_slow_worker_gets_no_more_pieces_and_its_last_one_is_copied() -> Result<()> {
        let (dir, connection) = setup()?;
        let batch_id = crate::batch::submit_batch(
            dir.path(),
            SubmitOptions {
                node: None,
                args: vec!["{first}".to_owned()],
                ..options(0)
            },
            (1, 4),
            Some(1),
        )?;
        let both = ["node-a".to_owned(), "node-b".to_owned()];
        let all = |_: &str| Some(budget());
        // One piece each (a job without --cpus takes a whole budget).
        assign_waiting(&connection, &both, all)?;
        run_on(&connection, "node-a", "sa", 2_000)?;
        run_on(&connection, "node-b", "sb", 60_000)?;
        let first_a = job_at(&connection, &batch_id, 1, false);
        record_event(&connection, "node-a", "sa", complete(&first_a))?;
        // node-a: 2 s a piece; node-b: still on its first after 60 s. Two
        // pieces left take node-a 4 s, so node-b gets none of them.
        assign_waiting(&connection, &both, all)?;
        let third = job_at(&connection, &batch_id, 3, false);
        let fourth = job_at(&connection, &batch_id, 4, false);
        assert_eq!(node_of(&connection, &third).0, "node-a");
        let (node, why) = node_of(&connection, &fourth);
        assert_eq!(node, "");
        let why = why.unwrap_or_default();
        assert!(
            why.contains("worker-b: a piece of this batch takes it about "),
            "{why}"
        );
        // Nothing is copied while pieces wait.
        copy_slow_pieces(&connection)?;
        assert_eq!(pieces_of(&connection, &batch_id).len(), 4);
        run_on(&connection, "node-a", "sa", 2_000)?;
        record_event(&connection, "node-a", "sa", complete(&third))?;
        assign_waiting(&connection, &both, all)?;
        assert_eq!(node_of(&connection, &fourth).0, "node-a");
        run_on(&connection, "node-a", "sa", 2_000)?;
        record_event(&connection, "node-a", "sa", complete(&fourth))?;
        // Now node-b's piece holds the batch back: it is copied, and the
        // copy goes to node-a only, never to node-b.
        copy_slow_pieces(&connection)?;
        copy_slow_pieces(&connection)?;
        let slow = job_at(&connection, &batch_id, 2, false);
        let copy = job_at(&connection, &batch_id, 2, true);
        assert_eq!(pieces_of(&connection, &batch_id).len(), 5);
        assign_waiting(&connection, &["node-b".to_owned()], all)?;
        let (node, why) = node_of(&connection, &copy);
        assert_eq!(node, "");
        assert!(
            why.unwrap_or_default()
                .contains("it already runs this piece")
        );
        assign_waiting(&connection, &both, all)?;
        assert_eq!(node_of(&connection, &copy).0, "node-a");
        run_on(&connection, "node-a", "sa", 2_000)?;
        record_event(&connection, "node-a", "sa", complete(&copy))?;
        // The copy counts; node-b's run is stopped, not retried.
        let cancel = collect_commands(&connection, "node-b", "sb")?;
        assert!(
            matches!(cancel.as_slice(), [MasterJobCommand { command: Some(Command::Cancel(c)) }]
                if c.reason.contains("another run of this piece completed first")),
            "{cancel:?}"
        );
        record_event(
            &connection,
            "node-b",
            "sb",
            fail(&slow, JobFailureKind::Cancelled),
        )?;
        assert_eq!(state(&connection, &slow), "cancelled");
        assert!(system_log(&connection, &slow).contains("completed this piece first"));
        let pieces = crate::batch::piece_rows(&connection, &batch_id)?;
        assert_eq!(pieces.len(), 4);
        assert!(pieces.iter().all(|piece| piece.state == "completed"));
        assert_eq!(pieces[1].job_id(), copy);
        // A late result from the slow run changes nothing.
        record_event(&connection, "node-b", "sb", complete(&slow))?;
        assert_eq!(
            crate::batch::piece_rows(&connection, &batch_id)?[1].job_id(),
            copy
        );
        Ok(())
    }

    /// Completes a job with `files` (path, contents), stored as PutArtifact does.
    fn complete_with(
        dir: &Path,
        connection: &Connection,
        node: &str,
        job_id: &str,
        files: &[(&str, &str)],
    ) -> Result<()> {
        let mut outputs = Vec::new();
        for (path, contents) in files {
            let source = dir.join("result.tmp");
            fs::write(&source, contents)?;
            let (sha256, size) = artifact_store(dir).add_file(&source)?;
            outputs.push(ArtifactEntry {
                path: (*path).to_owned(),
                sha256,
                size,
                executable: false,
            });
        }
        let done = event(Event::Complete(JobComplete {
            job_id: job_id.to_owned(),
            outputs,
            ..JobComplete::default()
        }));
        record_event(connection, node, node, done)
    }

    /// A batch with one piece per owner, each run by it, all running or
    /// completed except those in `running`: piece N leaves `part_N`.
    fn batch_done_by(
        dir: &Path,
        connection: &Connection,
        owners: &[&str],
        running: &[usize],
    ) -> Result<String> {
        let batch_id = crate::batch::submit_batch(
            dir,
            SubmitOptions {
                node: None,
                args: vec!["{first}".to_owned()],
                cpu_millicores: Some(1),
                memory_max_bytes: Some(1 << 20),
                ..options(0)
            },
            (1, owners.len() as u64),
            Some(1),
        )?;
        for (index, owner) in owners.iter().enumerate() {
            let number = index + 1;
            let job = job_at(connection, &batch_id, number as i64, false);
            // Straight to its owner: who gets which piece is not tested here.
            connection.execute(
                "UPDATE jobs SET node_id = ?2, placement = 'chosen' WHERE job_id = ?1",
                params![job, owner],
            )?;
            run_on(connection, owner, owner, 1_000)?;
            if !running.contains(&number) {
                let (path, contents) = (format!("part_{number}"), format!("result {number}"));
                complete_with(dir, connection, owner, &job, &[(&path, &contents)])?;
            }
        }
        Ok(batch_id)
    }

    fn revoke_and_forget_b(dir: &Path, connection: &Connection) -> Result<()> {
        crate::revoke_node(connection, "node-b", "worker-b", now_unix_ms()?)?;
        crate::forget(dir, "worker-b")?;
        Ok(())
    }

    fn assert_parts(out: &Path, count: usize) {
        for number in 1..=count {
            let part = out.join(format!("part_{number}"));
            let text = fs::read_to_string(&part).unwrap_or_else(|_| panic!("{part:?} is missing"));
            assert_eq!(text, format!("result {number}"));
        }
        assert_eq!(fs::read_dir(out).expect("folder").count(), count);
    }

    #[test]
    fn forgetting_a_worker_keeps_the_results_of_its_pieces() -> Result<()> {
        let (a, b) = ("node-a", "node-b");
        for owners in [[b, a, a, a], [a, a, b, a], [a, a, a, b], [b, b, b, b]] {
            let (dir, connection) = setup()?;
            let batch = batch_done_by(dir.path(), &connection, &owners, &[])?;
            connection.execute(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state, created_ms)
                 VALUES ('alone', 'node-b', 'echo', '[]', 60, 'completed', 1)",
                [],
            )?;
            revoke_and_forget_b(dir.path(), &connection)?;
            let out = dir.path().join("out");
            crate::batch::fetch_batch(dir.path(), &batch, Some(out.clone()), false)?;
            assert_parts(&out, 4);
            let alone: i64 = connection.query_row(
                "SELECT COUNT(*) FROM jobs WHERE job_id = 'alone'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(alone, 0, "a job of its own goes with the Worker");
        }
        Ok(())
    }

    #[test]
    fn forgetting_a_worker_with_an_unfinished_piece_is_not_complete() -> Result<()> {
        let (dir, connection) = setup()?;
        let owners = ["node-a", "node-b", "node-a"];
        let batch = batch_done_by(dir.path(), &connection, &owners, &[2])?;
        revoke_and_forget_b(dir.path(), &connection)?;
        let out = dir.path().join("out");
        let error = crate::batch::fetch_batch(dir.path(), &batch, Some(out.clone()), false)
            .expect_err("a piece never finished");
        // Its channel never closed here: the piece is not left as running.
        assert!(error.to_string().contains("2-2 (cancelled)"), "{error}");
        assert!(!out.exists());
        Ok(())
    }

    #[test]
    fn a_batch_keeps_its_files_until_its_last_piece_is_old() -> Result<()> {
        let (dir, connection) = setup()?;
        let batch = batch_done_by(dir.path(), &connection, &["node-a", "node-b"], &[2])?;
        let store = artifact_store(dir.path());
        let first = job_at(&connection, &batch, 1, false);
        let kept = manifest(&connection, &first, "outputs_json")?[0]
            .sha256
            .clone();
        let alone = submit(dir.path(), 0)?;
        run_on(&connection, "node-a", "node-a", 1_000)?;
        complete_with(dir.path(), &connection, "node-a", &alone, &[("x", "alone")])?;
        let gone = manifest(&connection, &alone, "outputs_json")?[0]
            .sha256
            .clone();
        for id in [&kept, &gone] {
            fs::File::options()
                .write(true)
                .open(store.path(id).expect("stored"))?
                .set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 3600))?;
        }
        let old = now_unix_ms()? - 8 * 86_400_000;
        connection.execute(
            "UPDATE jobs SET finished_ms = ?1 WHERE state = 'completed'",
            [old],
        )?;
        assert_eq!(clean_files(dir.path())?, 1, "only the job of its own");
        assert!(store.path(&gone).is_none());
        assert!(
            store.path(&kept).is_some(),
            "its batch has not finished: still wanted"
        );
        connection.execute(
            "UPDATE jobs SET state = 'completed', finished_ms = ?1 WHERE state = 'running'",
            [old],
        )?;
        assert_eq!(clean_files(dir.path())?, 1);
        assert!(store.path(&kept).is_none());
        Ok(())
    }

    fn fetch(dir: &Path, batch: &str, partial: bool) -> std::result::Result<PathBuf, String> {
        let out = dir.join(uuid::Uuid::new_v4().to_string());
        match crate::batch::fetch_batch(dir, batch, Some(out.clone()), partial) {
            Ok(()) => Ok(out),
            Err(error) => {
                assert!(!out.exists(), "a refused batch wrote something");
                Err(format!("{error:#}"))
            }
        }
    }

    #[test]
    fn a_batch_may_leave_more_than_a_job() -> Result<()> {
        let (dir, connection) = setup()?;
        let batch = batch_done_by(dir.path(), &connection, &FOUR[..3], &[])?;
        // 6 GiB as far as the manifests say, without writing them.
        let large = connection.execute(
            "UPDATE jobs SET outputs_json = replace(outputs_json, '\"size\":8', '\"size\":2147483648')",
            [],
        )?;
        assert_eq!(large, 3);
        match fetch(dir.path(), &batch, false) {
            Ok(out) => assert_parts(&out, 3),
            // This disk may not have 6 GiB free; the limit is not the reason.
            Err(error) => assert!(error.contains("not enough disk"), "{error}"),
        }
        // A job on its own, and each piece, keep their limit.
        let first = job_at(&connection, &batch, 1, false);
        let mut files = manifest(&connection, &first, "outputs_json")?;
        assert_eq!(files[0].size, artifact::MAX_FILE_BYTES);
        for name in ["x", "y"] {
            files.push(artifact::Entry {
                path: name.to_owned(),
                ..files[0].clone()
            });
        }
        connection.execute(
            "UPDATE jobs SET outputs_json = ?2 WHERE job_id = ?1",
            params![first, serde_json::to_string(&files)?],
        )?;
        let error = fetch(dir.path(), &batch, false).expect_err("a piece over the limit");
        assert!(error.contains("too large"), "{error}");
        let out = dir.path().join("job");
        let error = fetch_outputs(dir.path(), &first, Some(out.clone())).expect_err("a job");
        assert!(error.to_string().contains("too large"), "{error}");
        assert!(!out.exists());
        Ok(())
    }

    #[test]
    fn results_that_do_not_fit_leave_nothing_half_copied() -> Result<()> {
        let (dir, connection) = setup()?;
        let batch = batch_done_by(dir.path(), &connection, &FOUR[..1], &[])?;
        let job = job_at(&connection, &batch, 1, false);
        let one = manifest(&connection, &job, "outputs_json")?.remove(0);
        // About 200 TB, as far as the list says.
        let many: Vec<_> = (0..100_000)
            .map(|number| artifact::Entry {
                path: format!("f{number}"),
                size: artifact::MAX_FILE_BYTES,
                ..one.clone()
            })
            .collect();
        let out = dir.path().join("out");
        let error = write_outputs(dir.path(), &many, &out).expect_err("it cannot fit");
        assert!(error.to_string().contains("not enough disk"), "{error}");
        assert!(!out.exists());
        Ok(())
    }

    /// The stored file with `part_<number>`.
    fn stored_part(dir: &Path, connection: &Connection, batch: &str, number: i64) -> PathBuf {
        let job = job_at(connection, batch, number, false);
        let entries = manifest(connection, &job, "outputs_json").expect("manifest");
        artifact_store(dir)
            .path(&entries[0].sha256)
            .expect("stored")
    }

    const FOUR: [&str; 4] = ["node-a", "node-b", "node-a", "node-b"];

    #[test]
    fn a_whole_batch_is_fetched_also_with_reused_copied_and_empty_pieces() -> Result<()> {
        let (dir, connection) = setup()?;
        let batch = batch_done_by(dir.path(), &connection, &FOUR, &[2])?;
        // Piece 1's result came from the cache: it never ran.
        connection.execute(
            "UPDATE jobs SET result_key = 'k', started_ms = finished_ms WHERE batch_first = 1",
            [],
        )?;
        // Piece 2 is finished by its copy.
        connection.execute(
            "UPDATE jobs SET started_ms = started_ms - 60000 WHERE batch_first = 2",
            [],
        )?;
        copy_slow_pieces(&connection)?;
        let copy = job_at(&connection, &batch, 2, true);
        connection.execute(
            "UPDATE jobs SET node_id = 'node-a', placement = 'chosen' WHERE job_id = ?1",
            [&copy],
        )?;
        run_on(&connection, "node-a", "node-a", 1_000)?;
        let two = [("part_2", "result 2")];
        complete_with(dir.path(), &connection, "node-a", &copy, &two)?;
        // Piece 4 only wrote text.
        connection.execute(
            "UPDATE jobs SET outputs_json = NULL WHERE batch_first = 4",
            [],
        )?;
        let sizes: (i64, i64) = connection.query_row(
            "SELECT MIN(batch_pieces), COUNT(batch_pieces) FROM jobs WHERE batch_id = ?1",
            [&batch],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(sizes, (4, 5), "the copy says its batch's size too");
        assert_parts(&fetch(dir.path(), &batch, false).expect("whole"), 3);
        Ok(())
    }

    #[test]
    fn a_batch_with_fewer_pieces_is_never_complete() -> Result<()> {
        for (gone, hole) in [(1, false), (2, true), (4, false)] {
            let (dir, connection) = setup()?;
            let batch = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
            connection.execute("DELETE FROM jobs WHERE batch_first = ?1", [gone])?;
            let error = fetch(dir.path(), &batch, false).expect_err("a piece is gone");
            assert!(error.contains("only 3 of its 4 pieces"), "{error}");
            assert_eq!(
                error.contains("nothing between 1 and 3"),
                hole,
                "{gone}: {error}"
            );
            let out = fetch(dir.path(), &batch, true).expect("what there is");
            assert_eq!(fs::read_dir(out)?.count(), 3);
            // What it was is not known: nothing to repeat.
            assert!(crate::batch::retry_batch(dir.path(), &batch, false).is_err());
        }
        Ok(())
    }

    #[test]
    fn a_missing_file_is_named_unless_the_pieces_other_run_has_it() -> Result<()> {
        let (dir, connection) = setup()?;
        let batch = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
        fs::remove_file(stored_part(dir.path(), &connection, &batch, 3))?;
        let error = fetch(dir.path(), &batch, false).expect_err("a file is gone");
        assert!(error.contains("part_3 (piece 3-3)"), "{error}");
        // Its copy completed too, with a file that is there.
        connection.execute(
            "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                               created_ms, finished_ms, batch_id, batch_first, batch_last,
                               batch_pieces, copy_of, outputs_json)
             SELECT 'twin', 'node-b', job_type, args_json, 60, 'completed', created_ms + 1,
                    finished_ms + 1, batch_id, 3, 3, batch_pieces, 'x',
                    (SELECT replace(outputs_json, 'part_4', 'part_3') FROM jobs WHERE batch_first = 4)
             FROM jobs WHERE batch_first = 3",
            [],
        )?;
        let out = fetch(dir.path(), &batch, false).expect("the copy has it");
        assert_eq!(fs::read_to_string(out.join("part_3"))?, "result 4");
        Ok(())
    }

    #[test]
    fn a_damaged_file_stops_the_copy_before_it_starts() -> Result<()> {
        let (dir, connection) = setup()?;
        let batch = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
        let good = stored_part(dir.path(), &connection, &batch, 1);
        fs::copy(good, stored_part(dir.path(), &connection, &batch, 4))?;
        let error = fetch(dir.path(), &batch, false).expect_err("damaged");
        assert!(error.contains("part_4"), "{error}");
        assert_parts(&fetch(dir.path(), &batch, true).expect("the good ones"), 3);
        Ok(())
    }

    #[test]
    fn a_batch_whose_files_expired_says_so() -> Result<()> {
        let (dir, connection) = setup()?;
        let batch = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
        for number in 1..=4 {
            fs::remove_file(stored_part(dir.path(), &connection, &batch, number))?;
        }
        connection.execute(
            "UPDATE jobs SET finished_ms = ?1",
            [now_unix_ms()? - 8 * 86_400_000],
        )?;
        for partial in [false, true] {
            let error = fetch(dir.path(), &batch, partial).expect_err("expired");
            assert_eq!(error, results_deleted());
        }
        Ok(())
    }

    #[test]
    fn a_render_piece_without_a_frame_is_not_complete() -> Result<()> {
        let (dir, connection) = setup()?;
        let scene = dir.path().join("s.blend");
        fs::write(&scene, "scene")?;
        let batch = crate::batch::submit_batch(
            dir.path(),
            SubmitOptions {
                job_type: fusion_build::blender::RENDER_TYPE.to_owned(),
                args: ["s.blend", "{first}", "{last}"].map(str::to_owned).to_vec(),
                files: vec![(scene, "s.blend".to_owned())],
                ..options(0)
            },
            (1, 4),
            Some(4),
        )?;
        run_on(&connection, "node-a", "node-a", 1_000)?;
        let job = job_at(&connection, &batch, 1, false);
        let frames = ["frame_000001.png", "frame_000003.png"].map(|name| (name, name));
        complete_with(dir.path(), &connection, "node-a", &job, &frames)?;
        let error = fetch(dir.path(), &batch, false).expect_err("two frames are missing");
        assert!(
            error.contains("frame_000002.png (piece 1-4)")
                && error.contains("frame_000004.png")
                && !error.contains("frame_000003.png"),
            "{error}"
        );
        // Repeated, now with all of them.
        assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 1);
        run_on(&connection, "node-a", "node-a", 1_000)?;
        let names: Vec<String> = (1..=4).map(fusion_build::blender::frame_file).collect();
        let frames: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), n.as_str())).collect();
        complete_with(dir.path(), &connection, "node-a", &job, &frames)?;
        let out = fetch(dir.path(), &batch, false).expect("every frame");
        assert_eq!(fs::read_dir(out)?.count(), 4);
        Ok(())
    }

    #[test]
    fn a_render_whose_scene_changes_the_names_is_whole() -> Result<()> {
        let (dir, connection) = setup()?;
        let scene = dir.path().join("s.blend");
        fs::write(&scene, "scene")?;
        for names in [
            ["frame_000001_L.png", "frame_000001_R.png"],
            ["frame_000001", "other.txt"],
        ] {
            let batch = crate::batch::submit_batch(
                dir.path(),
                SubmitOptions {
                    node: None,
                    job_type: fusion_build::blender::RENDER_TYPE.to_owned(),
                    args: ["s.blend", "{first}", "{last}"].map(str::to_owned).to_vec(),
                    files: vec![(scene.clone(), "s.blend".to_owned())],
                    ..options(0)
                },
                (1, 1),
                Some(1),
            )?;
            let job = job_at(&connection, &batch, 1, false);
            place(&connection, &job, "node-a")?;
            start_on(&connection, "node-a", false, "p")?;
            let files = names.map(|name| (name, name));
            complete_with(dir.path(), &connection, "node-a", &job, &files)?;
            let out = fetch(dir.path(), &batch, false).expect("whole");
            assert_eq!(fs::read_dir(out)?.count(), 2);
        }
        Ok(())
    }

    /// One-piece batch, placed on `node`.
    fn piece_on(dir: &Path, connection: &Connection, node: &str) -> Result<(String, String)> {
        let batch = crate::batch::submit_batch(
            dir,
            SubmitOptions {
                node: None,
                args: vec!["{first}".to_owned()],
                ..options(0)
            },
            (1, 1),
            Some(1),
        )?;
        let job = job_at(connection, &batch, 1, false);
        place(connection, &job, node)?;
        Ok((batch, job))
    }

    fn place(connection: &Connection, job: &str, node: &str) -> Result<()> {
        connection.execute(
            "UPDATE jobs SET node_id = ?2, placement = 'chosen', not_before_ms = NULL WHERE job_id = ?1",
            params![job, node],
        )?;
        Ok(())
    }

    /// What `node` is given starts there, with `program`. Returns how much.
    fn start_on(
        connection: &Connection,
        node: &str,
        cacheable: bool,
        program: &str,
    ) -> Result<usize> {
        let types = [fusion_proto::v1::JobTypeInfo {
            name: "echo".to_owned(),
            cacheable,
            program_sha256: if cacheable {
                program.repeat(64)
            } else {
                String::new()
            },
            environment: if cacheable {
                "a".repeat(64)
            } else {
                String::new()
            },
            ..Default::default()
        }];
        let mut commands = collect_commands(connection, node, node)?;
        use_results(connection, &mut commands, &types)?;
        for submit in dispatched(&commands) {
            let start = JobStart {
                job_id: submit.job_id.clone(),
                program_sha256: program.repeat(64),
                ..JobStart::default()
            };
            record_event(connection, node, node, event(Event::Start(start)))?;
        }
        Ok(commands.len())
    }

    #[test]
    fn a_repeated_piece_does_not_keep_the_result_key_of_its_earlier_run() -> Result<()> {
        let (dir, connection) = setup()?;
        let (batch, piece) = piece_on(dir.path(), &connection, "node-a")?;
        assert_eq!(start_on(&connection, "node-a", true, "p")?, 1);
        complete_with(
            dir.path(),
            &connection,
            "node-a",
            &piece,
            &[("r", "from A")],
        )?;
        fs::remove_file(stored_part(dir.path(), &connection, &batch, 1))?;
        assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 1);
        // Now on B: another program, not cacheable there.
        place(&connection, &piece, "node-b")?;
        assert_eq!(start_on(&connection, "node-b", false, "q")?, 1);
        // The same request on A runs there: it does not wait for B's.
        let (_, other) = piece_on(dir.path(), &connection, "node-a")?;
        assert_eq!(start_on(&connection, "node-a", true, "p")?, 1);
        complete_with(
            dir.path(),
            &connection,
            "node-b",
            &piece,
            &[("r", "from B")],
        )?;
        assert_eq!(state(&connection, &other), "running");
        Ok(())
    }

    #[test]
    fn a_failed_piece_repeated_elsewhere_is_not_recorded_under_the_earlier_key() -> Result<()> {
        let (dir, connection) = setup()?;
        let (batch, piece) = piece_on(dir.path(), &connection, "node-a")?;
        start_on(&connection, "node-a", true, "p")?;
        connection.execute("UPDATE jobs SET state = 'failed', finished_ms = 1", [])?;
        assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 1);
        place(&connection, &piece, "node-b")?;
        start_on(&connection, "node-b", false, "p")?;
        complete_with(
            dir.path(),
            &connection,
            "node-b",
            &piece,
            &[("r", "from B")],
        )?;
        assert_eq!(state(&connection, &piece), "completed");
        let recorded: i64 =
            connection.query_row("SELECT COUNT(*) FROM executions", [], |row| row.get(0))?;
        assert_eq!(recorded, 0);
        Ok(())
    }

    #[test]
    fn a_repeated_piece_forgets_that_it_was_being_stopped() -> Result<()> {
        let (dir, connection) = setup()?;
        let (batch, piece) = piece_on(dir.path(), &connection, "node-a")?;
        start_on(&connection, "node-a", false, "p")?;
        connection.execute("UPDATE jobs SET cancel_requested = 1, preempted = 1", [])?;
        // It completed before the stop arrived.
        complete_with(dir.path(), &connection, "node-a", &piece, &[("r", "x")])?;
        fs::remove_file(stored_part(dir.path(), &connection, &batch, 1))?;
        crate::batch::retry_batch(dir.path(), &batch, false)?;
        place(&connection, &piece, "node-a")?;
        start_on(&connection, "node-a", false, "p")?;
        let failed = fusion_proto::v1::JobFailed {
            job_id: piece.clone(),
            kind: JobFailureKind::NonzeroExit.into(),
            exit_code: Some(1),
            ..fusion_proto::v1::JobFailed::default()
        };
        record_event(
            &connection,
            "node-a",
            "node-a",
            event(Event::Failed(failed)),
        )?;
        assert_eq!(state(&connection, &piece), "failed");
        Ok(())
    }

    #[test]
    fn a_piece_both_runs_of_which_lost_a_file_is_repeated_once() -> Result<()> {
        let (dir, connection) = setup()?;
        let (batch, piece) = piece_on(dir.path(), &connection, "node-a")?;
        start_on(&connection, "node-a", false, "p")?;
        complete_with(dir.path(), &connection, "node-a", &piece, &[("r", "x")])?;
        connection.execute(
            "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state, created_ms,
                               finished_ms, batch_id, batch_first, batch_last, batch_pieces, copy_of,
                               outputs_json, placement)
             SELECT 'twin', 'node-b', job_type, args_json, 60, 'completed', created_ms + 1,
                    finished_ms + 1, batch_id, 1, 1, 1, job_id, outputs_json, 'chosen' FROM jobs",
            [],
        )?;
        fs::remove_file(stored_part(dir.path(), &connection, &batch, 1))?;
        assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 1);
        assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 0);
        let error = fetch(dir.path(), &batch, false).expect_err("it is being repeated");
        assert!(error.contains("1-1 (queued)"), "{error}");
        Ok(())
    }

    #[test]
    fn an_old_batch_with_files_left_can_be_fetched_in_part() -> Result<()> {
        let (dir, connection) = setup()?;
        let batch = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
        connection.execute(
            "UPDATE jobs SET finished_ms = ?1",
            [now_unix_ms()? - 8 * 86_400_000],
        )?;
        let parts = (1..=4)
            .map(|first| stored_part(dir.path(), &connection, &batch, first))
            .collect::<Vec<_>>();
        fs::remove_file(&parts[2])?;
        let out = fetch(dir.path(), &batch, true).expect("the three there are");
        assert_eq!(fs::read_dir(&out)?.count(), 3);
        for part in [0, 1, 3] {
            fs::remove_file(&parts[part])?;
        }
        let error = fetch(dir.path(), &batch, true).expect_err("none left");
        assert!(error.contains("deleted"), "{error}");
        Ok(())
    }

    #[test]
    fn batches_from_before_schema_8_get_a_size_only_if_nothing_was_lost() -> Result<()> {
        let (dir, connection) = setup()?;
        let day = 86_400_000;
        let now = now_unix_ms()?;
        let before = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
        let after = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
        for (batch, sent) in [(&before, now - 10 * day), (&after, now - 2 * day)] {
            connection.execute(
                "UPDATE jobs SET created_ms = ?2 WHERE batch_id = ?1",
                params![batch, sent],
            )?;
        }
        // One forgotten between the two; one revoked and still listed lost nothing.
        connection.execute(
            "INSERT INTO revoked_nodes (node_id, node_name, revoked_ms)
             VALUES ('gone', 'gone', ?1), ('node-b', 'worker-b', ?2)",
            [now - 5 * day, now],
        )?;
        let rows = |connection: &Connection| -> Result<i64> {
            Ok(connection.query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))?)
        };
        let had = rows(&connection)?;
        connection.execute("ALTER TABLE jobs DROP COLUMN batch_pieces", [])?;
        connection.pragma_update(None, "user_version", 7)?;
        drop(connection);
        crate::initialize_database(dir.path())?;
        let connection = open_database(dir.path())?;
        assert_eq!(rows(&connection)?, had);
        assert!(
            fs::read_dir(crate::backup::backups_dir(dir.path()))?
                .flatten()
                .any(|entry| entry
                    .file_name()
                    .to_string_lossy()
                    .contains("before-schema-")),
            "no copy was made"
        );
        assert_parts(&fetch(dir.path(), &after, false).expect("whole"), 4);
        let error = fetch(dir.path(), &before, false).expect_err("it may have lost pieces");
        assert!(error.contains("Size unknown"), "{error}");
        assert_parts(&fetch(dir.path(), &before, true).expect("what there is"), 4);
        Ok(())
    }

    #[test]
    fn batch_retry_repeats_only_what_is_missing() -> Result<()> {
        let (dir, connection) = setup()?;
        let owners = ["node-a"; 4];
        let batch = batch_done_by(dir.path(), &connection, &owners, &[2, 4])?;
        connection.execute(
            "UPDATE jobs SET state = 'cancelled', finished_ms = 1 WHERE batch_first = 2",
            [],
        )?;
        fs::remove_file(stored_part(dir.path(), &connection, &batch, 3))?;
        // Piece 4 still runs, piece 1 is fine.
        assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 2);
        let states: Vec<String> = pieces_of(&connection, &batch)
            .into_iter()
            .map(|piece| piece.2)
            .collect();
        assert_eq!(states, ["completed", "queued", "queued", "running"]);
        // Else, if it leaves no files this time, the old list would stand.
        let third = job_at(&connection, &batch, 3, false);
        assert!(manifest(&connection, &third, "outputs_json")?.is_empty());
        assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 0);
        connection.execute(
            "UPDATE jobs SET node_id = 'node-a', placement = 'chosen' WHERE state = 'queued'",
            [],
        )?;
        run_on(&connection, "node-a", "node-a", 1_000)?;
        for number in 2..=4 {
            let job = job_at(&connection, &batch, number, false);
            let (path, contents) = (format!("part_{number}"), format!("result {number}"));
            complete_with(
                dir.path(),
                &connection,
                "node-a",
                &job,
                &[(&path, &contents)],
            )?;
        }
        assert_parts(&fetch(dir.path(), &batch, false).expect("whole"), 4);
        // `job retry` still refuses one that completed.
        assert!(retry(dir.path(), &job_at(&connection, &batch, 1, false)).is_err());
        Ok(())
    }

    #[test]
    fn batch_retry_refuses_what_could_not_run_and_changes_nothing() -> Result<()> {
        let states = |connection: &Connection, batch: &str| -> Vec<String> {
            pieces_of(connection, batch)
                .into_iter()
                .map(|piece| piece.2)
                .collect()
        };
        // Sent with --node to a Worker that is revoked now.
        let (dir, connection) = setup()?;
        let batch = batch_done_by(dir.path(), &connection, &FOUR, &[2, 3])?;
        connection.execute(
            "UPDATE jobs SET state = 'cancelled', placement = NULL WHERE state = 'running'",
            [],
        )?;
        crate::revoke_node(&connection, "node-b", "worker-b", now_unix_ms()?)?;
        let had = states(&connection, &batch);
        let error = crate::batch::retry_batch(dir.path(), &batch, false).expect_err("revoked");
        assert!(error.to_string().contains("worker-b"), "{error}");
        assert_eq!(states(&connection, &batch), had);
        // Its input file is gone.
        connection.execute("DELETE FROM revoked_nodes", [])?;
        connection.execute(
            "UPDATE jobs SET inputs_json = ?1 WHERE batch_first = 3",
            [
                serde_json::json!([{ "path": "in", "sha256": "a".repeat(64), "size": 1,
                                   "executable": false }])
                .to_string(),
            ],
        )?;
        let error = crate::batch::retry_batch(dir.path(), &batch, false).expect_err("no input");
        assert!(error.to_string().contains("input file in"), "{error}");
        assert_eq!(states(&connection, &batch), had);
        Ok(())
    }

    #[test]
    fn batch_retry_check_repairs_a_damaged_file() -> Result<()> {
        let (dir, connection) = setup()?;
        let batch = batch_done_by(dir.path(), &connection, &["node-a"; 4], &[])?;
        let good = stored_part(dir.path(), &connection, &batch, 1);
        fs::copy(good, stored_part(dir.path(), &connection, &batch, 4))?;
        assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 0);
        assert_eq!(crate::batch::retry_batch(dir.path(), &batch, true)?, 1);
        connection.execute(
            "UPDATE jobs SET node_id = 'node-a', placement = 'chosen' WHERE state = 'queued'",
            [],
        )?;
        run_on(&connection, "node-a", "node-a", 1_000)?;
        let job = job_at(&connection, &batch, 4, false);
        // The same contents: the damaged file must not win over it.
        let four = [("part_4", "result 4")];
        complete_with(dir.path(), &connection, "node-a", &job, &four)?;
        assert_parts(&fetch(dir.path(), &batch, false).expect("repaired"), 4);
        Ok(())
    }

    #[test]
    fn a_damaged_result_of_the_cache_is_computed_again() -> Result<()> {
        let (dir, connection) = setup()?;
        for _ in 0..2 {
            run_cached(dir.path(), &connection, 'a', "x")?;
        }
        let (job, reused) = run_cached(dir.path(), &connection, 'a', "x")?;
        if !reused {
            // It is reused only once the type is qualified.
            connection.execute("UPDATE results SET state = 'confirmed'", [])?;
        }
        let id = manifest(&connection, &job, "outputs_json")?[0]
            .sha256
            .clone();
        let store = artifact_store(dir.path());
        fs::write(store.path(&id).expect("stored"), "damaged")?;
        assert!(store.remove_damaged(&id)?);
        assert!(!store.remove_damaged(&id)?, "nothing left to remove");
        let (again, reused) = run_cached(dir.path(), &connection, 'a', "x")?;
        assert!(!reused, "a result without its file must not be reused");
        assert_eq!(state(&connection, &again), "completed");
        store.check(&id)?;
        assert!(!store.remove_damaged(&id)?, "a good file stays");
        Ok(())
    }

    #[test]
    fn copies_never_preempt_skip_pinned_pieces_and_failures_do_not_look_fast() -> Result<()> {
        let (dir, connection) = setup()?;
        let both = ["node-a".to_owned(), "node-b".to_owned()];
        let all = |_: &str| Some(budget());
        let batch = |range, node: Option<&str>, priority| {
            crate::batch::submit_batch(
                dir.path(),
                SubmitOptions {
                    node: node.map(str::to_owned),
                    args: vec!["{first}".to_owned()],
                    priority,
                    // Small enough that freezing could make room for it.
                    cpu_millicores: Some(1000),
                    memory_max_bytes: Some(1 << 30),
                    ..options(0)
                },
                range,
                Some(1),
            )
        };
        // A high-priority batch: node-b's piece is slow, node-a then takes
        // a low-priority job. The copy waits; it does not freeze that job.
        let urgent = batch((1, 2), None, 1)?;
        assign_waiting(&connection, &both, all)?;
        run_on(&connection, "node-a", "sa", 2_000)?;
        run_on(&connection, "node-b", "sb", 60_000)?;
        let first = job_at(&connection, &urgent, 1, false);
        record_event(&connection, "node-a", "sa", complete(&first))?;
        let low = submit_job(
            dir.path(),
            SubmitOptions {
                node: None,
                priority: -1,
                cpu_millicores: Some(4000),
                memory_max_bytes: Some(1 << 30),
                ..options(0)
            },
        )?;
        assign_waiting(&connection, &["node-a".to_owned()], all)?;
        run_on(&connection, "node-a", "sa", 0)?;
        copy_slow_pieces(&connection)?;
        let copy = job_at(&connection, &urgent, 2, true);
        assign_waiting(&connection, &both, all)?;
        assert_eq!(node_of(&connection, &copy).0, "");
        let frozen: i64 = connection.query_row(
            "SELECT COALESCE(freeze_wanted, 0) FROM jobs WHERE job_id = ?1",
            [&low],
            |row| row.get(0),
        )?;
        assert_eq!(frozen, 0);
        // A batch sent with --node stays there: no copy elsewhere.
        let pinned = batch((1, 2), Some("worker-b"), 0)?;
        run_on(&connection, "node-b", "sb2", 60_000)?;
        connection.execute(
            "UPDATE jobs SET started_ms = started_ms + 58000 WHERE batch_id = ?1 AND batch_first = 1",
            [&pinned],
        )?;
        let pinned_first = job_at(&connection, &pinned, 1, false);
        record_event(&connection, "node-b", "sb2", complete(&pinned_first))?;
        copy_slow_pieces(&connection)?;
        assert_eq!(pieces_of(&connection, &pinned).len(), 2);
        // A Worker whose piece failed after 1 s is not taken as fast.
        let failing = batch((1, 3), None, 0)?;
        let candidates = load_candidates(&connection, &both, all)?;
        connection.execute(
            "UPDATE jobs SET node_id = 'node-b', started_ms = ?2 - 1000, finished_ms = ?2,
                    state = 'failed', placement = 'x'
             WHERE batch_id = ?1 AND batch_first = 1",
            params![failing, now_unix_ms()?],
        )?;
        connection.execute(
            "UPDATE jobs SET node_id = 'node-a', started_ms = ?2 - 10000, finished_ms = ?2,
                    state = 'completed', placement = 'x'
             WHERE batch_id = ?1 AND batch_first = 2",
            params![failing, now_unix_ms()?],
        )?;
        let echo = crate::assign::Wanted {
            job_type: "echo".to_owned(),
            ..Default::default()
        };
        let (seconds, left, _) = batch_pace(&connection, &failing, &candidates, &echo)?;
        assert_eq!(left, 1);
        assert_eq!(seconds.len(), 1, "{seconds:?}");
        assert_eq!(seconds[0].0, "node-a");
        // node-a does a piece in 10 s; node-b, 4 times slower by its
        // benchmark, is guessed at 40 s before it runs any.
        for (node, speed) in [("node-a", 400), ("node-b", 100)] {
            connection.execute(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   max_attempts, created_ms, finished_ms)
                 VALUES (?1, ?1, 'benchmark', '[]', 60, 'completed', 1, 0, 0)",
                [node],
            )?;
            connection.execute(
                "INSERT INTO job_logs (job_id, stream, data, received_ms) VALUES (?1, 'stdout', ?2, 0)",
                params![node, format!("FUSION_BENCHMARK {{\"single_mops\":{speed}}}\n").into_bytes()],
            )?;
        }
        let (seconds, _, _) = batch_pace(&connection, &failing, &candidates, &echo)?;
        let b = seconds
            .iter()
            .find(|pace| pace.0 == "node-b")
            .expect("node-b");
        assert!((b.1 - 40.0).abs() < 0.5, "{seconds:?}");
        // Before any piece completes, the one that started last does not
        // look the fastest: node-a, 4 times faster, started earlier.
        let fresh = batch((1, 2), None, 0)?;
        for (first, node, ago) in [(1, "node-a", 3000), (2, "node-b", 100)] {
            connection.execute(
                "UPDATE jobs SET node_id = ?2, started_ms = ?3, state = 'running', placement = 'x'
                 WHERE batch_id = ?1 AND batch_first = ?4",
                params![fresh, node, now_unix_ms()? - ago, first],
            )?;
        }
        let (seconds, _, _) = batch_pace(&connection, &fresh, &candidates, &echo)?;
        let of = |node: &str| seconds.iter().find(|pace| pace.0 == node).expect("paced").1;
        assert!(of("node-a") * 3.9 < of("node-b"), "{seconds:?}");
        // A new batch with 500 MB of input: node-b gets it in 100 s, node-a
        // in 1 s. Until a piece completes, node-b waits; once one has, the
        // transfer is weighed with the rest (and node-a, sooner, never waits).
        connection.execute(
            "UPDATE nodes SET download_bps = CASE node_id WHEN 'node-a' THEN 5e8 ELSE 5e6 END",
            [],
        )?;
        let candidates = load_candidates(&connection, &both, all)?;
        let big = crate::assign::Wanted {
            input_bytes: 500_000_000,
            ..echo.clone()
        };
        let new = batch((1, 2), None, 0)?;
        let (_, _, fetching) = batch_pace(&connection, &new, &candidates, &big)?;
        assert_eq!(fetching.len(), 1, "{fetching:?}");
        assert_eq!(fetching[0].0, "node-b");
        let (_, _, fetching) = batch_pace(&connection, &failing, &candidates, &big)?;
        assert!(fetching.is_empty(), "{fetching:?}");
        // When every Worker must wait as long, none waits.
        connection.execute("UPDATE nodes SET download_bps = 5e6", [])?;
        let candidates = load_candidates(&connection, &both, all)?;
        let (_, _, fetching) = batch_pace(&connection, &new, &candidates, &big)?;
        assert!(fetching.is_empty(), "{fetching:?}");
        Ok(())
    }

    #[test]
    fn a_worker_that_completed_a_job_with_a_file_has_it() -> Result<()> {
        let (_dir, connection) = setup()?;
        for (job, node, state) in [("j1", "node-a", "completed"), ("j2", "node-b", "failed")] {
            connection.execute(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   max_attempts, created_ms, inputs_json)
                 VALUES (?1, ?2, 'xz', '[]', 60, ?3, 1, 0,
                         '[{\"path\":\"d\",\"sha256\":\"abc\",\"size\":5}]')",
                params![job, node, state],
            )?;
        }
        assert!(recent_files(&connection, "node-a")?.contains("abc"));
        assert_eq!(recent_files(&connection, "node-a")?.len(), 1);
        assert!(recent_files(&connection, "node-b")?.is_empty());
        Ok(())
    }

    #[test]
    fn a_type_s_last_batches_tell_how_much_slower_a_worker_is() -> Result<()> {
        let (_dir, connection) = setup()?;
        // Pieces of two batches (different sizes); node-c ran in neither
        // with the others, and a copy says nothing.
        for (n, batch, node, ms, copy) in [
            (1, "b1", "node-a", 1000, None),
            (2, "b1", "node-a", 1200, None),
            (3, "b1", "node-b", 2200, None),
            (4, "b2", "node-a", 4000, None),
            (5, "b2", "node-b", 4800, None),
            (6, "b2", "node-b", 100, Some("x")),
            (7, "b3", "node-c", 900, None),
        ] {
            connection.execute(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   max_attempts, created_ms, started_ms, finished_ms, batch_id, copy_of)
                 VALUES (?1, ?2, 'xz', '[]', 60, 'completed', 1, 0, 0, ?3, ?4, ?5)",
                params![format!("j{n}"), node, ms, batch, copy],
            )?;
        }
        let nodes = ["node-a", "node-b", "node-c"];
        let factors = type_factors(&connection, "xz", "now", &nodes)?;
        assert_eq!(factors.len(), 2, "{factors:?}");
        // 2200 / 1100 in b1 and 4800 / 4000 in b2: 1.6 against node-a (1.5
        // the other way round, whichever is the reference).
        let slower = factors["node-b"] / factors["node-a"];
        assert!((1.49..=1.61).contains(&slower), "{factors:?}");
        assert!(type_factors(&connection, "xz", "b1", &nodes)?.len() < 2);
        Ok(())
    }

    #[test]
    fn a_group_starts_only_whole_and_starts_again_whole() -> Result<()> {
        let (dir, connection) = setup()?;
        connection.execute(
            "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
             VALUES ('node-c', 'worker-c', '2', 0)",
            [],
        )?;
        let run = crate::service::start(
            dir.path(),
            r#"{ "name": "g", "group": true, "restart": 1,
                 "roles": { "rank": { "type": "echo", "count": 3 } } }"#,
            &[],
            &[],
        )?;
        let members = || -> Result<Vec<(String, String, String, String)>> {
            Ok(connection
                .prepare(
                    "SELECT job_id, node_id, state, COALESCE(placement, '') FROM jobs
                     WHERE run_id = ?1 ORDER BY member_name",
                )?
                .query_map([&run], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })?
                .collect::<rusqlite::Result<_>>()?)
        };
        let support = |_: &str| {
            Some(fusion_proto::v1::JobSupport {
                networks: true,
                ..budget()
            })
        };
        // Each member takes a whole Worker: 3 do not fit in 2, so none goes.
        let two = ["node-a".to_owned(), "node-b".to_owned()];
        place_groups(&connection, &two, support)?;
        assign_waiting(&connection, &two, support)?;
        for (_, node, _, why) in members()? {
            assert_eq!(node, "");
            assert!(
                why.contains("the group waits until all its 3 members fit at once"),
                "{why}"
            );
        }
        assert!(dispatched(&collect_commands(&connection, "node-a", "sa")?).is_empty());
        // With a third Worker all go at once, one on each.
        let three = [
            "node-a".to_owned(),
            "node-b".to_owned(),
            "node-c".to_owned(),
        ];
        place_groups(&connection, &three, support)?;
        let mut nodes = members()?.into_iter().map(|m| m.1).collect::<Vec<_>>();
        nodes.sort();
        assert_eq!(nodes, ["node-a", "node-b", "node-c"]);
        // One goes before its member is sent, and another has its own
        // already: that one is stopped, and all wait to go together again.
        run_on(&connection, "node-a", "sa", 0)?;
        assign_waiting(&connection, &two, support)?;
        crate::service::stop_after_critical(&connection)?;
        crate::service::release(&connection)?;
        for (job_id, node, state, _) in members()? {
            if state == "queued" {
                assert_eq!(node, "");
                continue;
            }
            assert_eq!(node, "node-a");
            assert!(system_log(&connection, &job_id).contains("another member of its group"));
            record_event(
                &connection,
                &node,
                "sa",
                fail(&job_id, JobFailureKind::Cancelled),
            )?;
        }
        place_groups(&connection, &two, support)?;
        assert!(members()?.iter().all(|m| m.1.is_empty()));
        place_groups(&connection, &three, support)?;
        assert!(members()?.iter().all(|m| !m.1.is_empty()));
        for (node, session) in [("node-a", "sa"), ("node-b", "sb"), ("node-c", "sc")] {
            run_on(&connection, node, session, 0)?;
        }
        // One fails: it waits to start again, and the others are stopped.
        let (broken, node, ..) = members()?.remove(1);
        let session = |node: &str| format!("s{}", &node[5..]);
        record_event(
            &connection,
            &node,
            &session(&node),
            fail(&broken, JobFailureKind::NonzeroExit),
        )?;
        assert!(system_log(&connection, &broken).contains("its whole group starts again"));
        crate::service::stop_after_critical(&connection)?;
        for (job_id, node, state, _) in members()? {
            if job_id == broken {
                assert_eq!(state, "queued");
                continue;
            }
            assert!(system_log(&connection, &job_id).contains("another member of its group"));
            record_event(
                &connection,
                &node,
                &session(&node),
                fail(&job_id, JobFailureKind::Cancelled),
            )?;
        }
        // All wait again, none sent until the pause ends; then all go. The
        // pause is 1 s, which a busy machine may take to get here.
        connection.execute(
            "UPDATE jobs SET not_before_ms = not_before_ms + 60000 WHERE run_id = ?1",
            [&run],
        )?;
        assert!(members()?.iter().all(|m| m.1.is_empty() && m.2 == "queued"));
        place_groups(&connection, &three, support)?;
        assert!(members()?.iter().all(|m| m.1.is_empty()));
        connection.execute(
            "UPDATE jobs SET not_before_ms = NULL WHERE run_id = ?1",
            [&run],
        )?;
        place_groups(&connection, &three, support)?;
        assert!(members()?.iter().all(|m| !m.1.is_empty()));
        for (node, session) in [("node-a", "sa"), ("node-b", "sb"), ("node-c", "sc")] {
            run_on(&connection, node, session, 0)?;
        }
        // No restart left: the next failure stops the whole service.
        let (broken, node, ..) = members()?.remove(0);
        record_event(
            &connection,
            &node,
            &session(&node),
            fail(&broken, JobFailureKind::NonzeroExit),
        )?;
        assert_eq!(state(&connection, &broken), "failed");
        crate::service::stop_after_critical(&connection)?;
        let left = connection.query_row(
            "SELECT COUNT(*) FROM jobs WHERE run_id = ?1 AND cancel_requested = 0
             AND state IN ('queued', 'dispatched', 'running')",
            [&run],
            |row| row.get::<_, i64>(0),
        )?;
        assert_eq!(left, 0);
        Ok(())
    }

    #[test]
    fn a_group_that_finds_no_room_in_time_fails() -> Result<()> {
        let (dir, connection) = setup()?;
        let run = crate::service::start(
            dir.path(),
            r#"{ "name": "g", "group": true, "group_wait_secs": 0,
                 "roles": { "rank": { "type": "echo", "count": 3 } } }"#,
            &[],
            &[],
        )?;
        let support = |_: &str| {
            Some(fusion_proto::v1::JobSupport {
                networks: true,
                ..budget()
            })
        };
        place_groups(&connection, &["node-a".to_owned()], support)?;
        let failed: Vec<String> = connection
            .prepare("SELECT message FROM jobs WHERE run_id = ?1 AND state = 'failed'")?
            .query_map([&run], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(failed.len(), 3);
        assert!(
            failed[0].starts_with("no room in time: the group waits"),
            "{}",
            failed[0]
        );
        Ok(())
    }

    #[test]
    fn a_group_member_is_given_up_sooner_than_other_jobs() -> Result<()> {
        let (dir, connection) = setup()?;
        crate::service::start(
            dir.path(),
            r#"{ "name": "g", "group": true, "restart": 1,
                 "roles": { "rank": { "type": "echo", "nodes": ["worker-a"] } } }"#,
            &[],
            &[],
        )?;
        let support = |_: &str| {
            Some(fusion_proto::v1::JobSupport {
                networks: true,
                ..budget()
            })
        };
        place_groups(&connection, &["node-a".to_owned()], support)?;
        let plain = submit(dir.path(), 0)?;
        run_on(&connection, "node-a", "sa", 0)?;
        let member: String = connection.query_row(
            "SELECT job_id FROM jobs WHERE member_name = 'rank-0'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(state(&connection, &member), "running");
        interrupt_where(&connection, "sa", GROUP_MEMBERS)?;
        // The member is given up (its group starts again); the plain job
        // still waits for its Worker.
        assert_eq!(state(&connection, &member), "queued");
        assert!(system_log(&connection, &member).contains("its whole group starts again"));
        assert_ne!(state(&connection, &plain), "queued");
        assert_ne!(state(&connection, &plain), "interrupted");
        Ok(())
    }

    /// Block 3: L2 (files per job), L8 (time per Worker), L9 (the table
    /// forgets the entry used longest ago) and nothing decoded inside the
    /// transaction for a file that was not prepared.
    #[test]
    fn png_decoding_is_limited_per_job_worker_and_table() -> Result<()> {
        use crate::png_pixels::tests::Png;
        let (dir, _connection) = setup()?;
        let store = artifact_store(dir.path());
        let mut outputs = Vec::new();
        for i in 0..=PNG_JOB_FILES {
            let file = dir.path().join("frame.png");
            fs::write(&file, Png::rgba(2 + (i / 200) as u32, 2, i as u8).encode())?;
            outputs.push(store.add_file(&file)?.0);
        }
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let rules = crate::png_pixels::NAME;
        let pins = prepare_png_digests(dir.path(), ("node-l2", "l2"), rules, &outputs, &cancel);
        let pinned = |sha256: &String| {
            PNG_DIGESTS
                .lock()
                .unwrap()
                .pinned
                .contains_key(&format!("{rules}:{sha256}"))
        };
        assert!(pinned(&outputs[0]), "kept until its event is recorded");
        drop(pins);
        assert!(!pinned(&outputs[0]));
        let known = |sha256: &String| {
            PNG_DIGESTS
                .lock()
                .unwrap()
                .entries
                .contains_key(&format!("{rules}:{sha256}"))
        };
        assert!(outputs[..PNG_JOB_FILES].iter().all(known));
        assert!(
            !known(&outputs[PNG_JOB_FILES]),
            "file 257 of a job is not decoded"
        );

        // Inside the transaction, a file not prepared counts by its bytes.
        let entry = artifact::Entry {
            path: "frame.png".to_owned(),
            sha256: outputs[PNG_JOB_FILES].clone(),
            size: 1,
            executable: false,
        };
        let compared = compared_outputs(&[&entry], crate::png_pixels::NAME);
        assert_eq!(compared, vec![entry.clone()]);
        assert!(
            !known(&outputs[PNG_JOB_FILES]),
            "nothing decoded in the transaction"
        );

        // L8: a Worker that used its minute goes by bytes.
        assert!(node_may_decode("node-l8"));
        node_decoded("node-l8", "l8", PNG_NODE_TIME + Duration::from_secs(1));
        assert!(!node_may_decode("node-l8"));
        let _ = prepare_png_digests(
            dir.path(),
            ("node-l8", "l8"),
            rules,
            &outputs[PNG_JOB_FILES..],
            &cancel,
        );
        assert!(!known(&outputs[PNG_JOB_FILES]));
        // Another Worker is not affected.
        let _ = prepare_png_digests(
            dir.path(),
            ("node-l8b", "l8b"),
            rules,
            &outputs[PNG_JOB_FILES..],
            &cancel,
        );
        assert!(known(&outputs[PNG_JOB_FILES]));

        // L2 counts decodings: files decoded before do not use it up.
        let file = dir.path().join("frame.png");
        fs::write(&file, Png::rgba(9, 9, 1).encode())?;
        outputs.push(store.add_file(&file)?.0);
        let _ = prepare_png_digests(dir.path(), ("node-l2", "l2"), rules, &outputs, &cancel);
        assert!(known(outputs.last().unwrap()), "file 258, the only new one");

        // L9.
        let mut recent = Recent::default();
        for i in 0..Recent::SIZE {
            recent.insert(&format!("k{i}"), None);
        }
        assert!(recent.get("k0").is_some());
        recent.insert("new", None);
        assert_eq!(recent.entries.len(), Recent::SIZE);
        assert!(recent.get("k0").is_some(), "used lately: kept");
        assert!(recent.get("k1").is_none(), "used longest ago: forgotten");
        // A pinned entry is not forgotten, however old.
        PinnedDigests::pin(&mut recent, "k2", &mut Vec::new());
        recent.insert("newer", None);
        assert!(recent.get("k2").is_some(), "pinned: kept");
        assert!(recent.get("k3").is_none());
        Ok(())
    }
}
