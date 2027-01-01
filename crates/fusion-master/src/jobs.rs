//! Phase 3: remote jobs.
//!
//! The CLI writes jobs and cancellation requests to SQLite. The running Master
//! dispatches them over the long-lived `JobChannel` stream each Worker opens,
//! and records every lifecycle event and output chunk the Worker reports.
//!
//! Every dispatch is tagged with the Worker session that received it. When a
//! session ends, only its own jobs are interrupted, so a fast reconnect never
//! interrupts jobs already sent over the new connection.

mod cache;
pub mod choices;
mod dispatch;
mod events;
mod files;
mod fit;
mod foresee;
mod show;
mod submit;
#[cfg(test)]
mod tests;

pub(crate) use cache::*;
pub use dispatch::*;
pub use events::*;
pub use files::*;
pub(crate) use fit::*;
use foresee::*;
pub use show::*;
pub use submit::*;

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

const DISPATCH_INTERVAL: Duration = Duration::from_millis(500);

/// A job ended: the dispatcher runs now instead of at its next tick, so a
/// batch's next piece does not wait up to DISPATCH_INTERVAL.
static JOB_ENDED: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub const DEFAULT_TIMEOUT_SECS: u64 = 3600;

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
/// Phase 7b: how long a batch waits before it is tied to one of two sheets
/// that the same number of Workers have: a Worker that connects a moment
/// later settles it. Measured 31-12-2026: with three Workers just started,
/// a batch sent at once went whole to the odd one in 9 of 23 runs.
pub(crate) const TIE_WAIT_MS: i64 = 3000;

/// Predictive Compute 1c: confirmed results (distinct keys, no dispute) a
/// cacheable type and version needs before any of them is reused. A
/// program that is not deterministic falls in dispute first.
pub const QUALIFIED: i64 = 3;

/// Hint brake: a type's hints stop running while fewer than this percent
/// of its last [`HINT_WINDOW`] scored hints were used in time (E5: at
/// most 40 % of the speculative energy wasted)...
const HINT_HIT_PERCENT: i64 = 60;

/// Alfa 1c: a group member queued again waits held for its whole group,
/// with its `after` waits back (SQL for an UPDATE of jobs).
pub(crate) const GROUP_HOLD: &str =
    "group_hold = CASE WHEN group_hold IS NULL THEN NULL ELSE 1 END,
     wait_members = CASE WHEN group_hold IS NULL THEN wait_members ELSE group_waits END";

/// Failure causes `--retry-on` accepts.
pub const RETRY_CAUSES: [&str; 6] = ["disconnect", "error", "exit", "timeout", "oom", "rejected"];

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
        // FCM: the limits it left to Fusion (`--memory auto`, `--cpus auto`),
        // as bits (see jobs/fit.rs; NULL: none).
        ("auto_limits", "INTEGER"),
        // FCM A1: threads that wanted a CPU at once (NULL: unknown).
        ("busy_threads", "INTEGER"),
        // Predictive Compute 2 (see jobs/foresee.rs): a request still to be
        // looked at (1: it came, 2: it ended), and the rule that made a
        // hint (NULL: somebody sent it).
        ("foresee", "INTEGER"),
        ("hint_rule", "TEXT"),
    ] {
        if !columns.iter().any(|existing| existing == column) {
            connection.execute(
                &format!("ALTER TABLE jobs ADD COLUMN {column} {sql_type}"),
                [],
            )?;
        }
    }
    choices::ensure_schema(connection)?;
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
    // FCM: whether one of a type ran out of the memory chosen for it, and
    // the type's last measured jobs.
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_short ON jobs (job_type) WHERE auto_limits >= 4",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_measured ON jobs (job_type, finished_ms)
         WHERE used_cpu_usec > 0",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_unlimited ON jobs (job_type, finished_ms)
         WHERE used_cpu_usec > 0 AND cpu_millicores IS NULL",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_held_back ON jobs (job_type, finished_ms)
         WHERE busy_threads >= 2",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_to_foresee ON jobs (foresee) WHERE foresee IS NOT NULL",
        [],
    )?;
    connection.execute(
        "CREATE INDEX IF NOT EXISTS jobs_requests ON jobs (created_ms)
         WHERE hint_until_ms IS NULL AND batch_id IS NULL",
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

    /// Tests: `node_id` holds a job channel; its commands come out here.
    #[cfg(test)]
    pub(crate) fn connect_for_test(
        &self,
        node_id: &str,
    ) -> mpsc::Receiver<Result<MasterJobCommand, Status>> {
        let (commands, sent) = mpsc::channel(1);
        self.0.lock().expect("worker map lock").insert(
            node_id.to_owned(),
            WorkerLink {
                session: "test".to_owned(),
                commands,
            },
        );
        sent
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
