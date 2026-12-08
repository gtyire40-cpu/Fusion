//! Phase 6: the dashboard, a read-only web page served by the Master
//! (design in docs/dashboard.md). It reads what the CLI reads (the
//! database and the Master's state in memory) and decides nothing.

use std::{
    collections::VecDeque,
    convert::Infallible,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use anyhow::{Context, Result};
use http_body_util::Full;
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{self, HeaderValue},
};
use hyper_util::rt::{TokioIo, TokioTimer};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::{build::UnitHub, shared_cache::SharedCache};

/// Where `--dashboard` listens without an address.
pub const DEFAULT_BIND: &str = "127.0.0.1:50055";
/// The charts keep one point every 30 s (Workers send telemetry every
/// 10 s, older ones every 30 s).
const SAMPLE_EVERY: Duration = Duration::from_secs(30);
/// Two hours of samples, in memory only.
const HISTORY_SAMPLES: usize = 240;
/// Telemetry older than this (three missed updates from an older Worker)
/// says nothing about now.
const STALE_TELEMETRY_MS: i64 = 95_000;
/// Heartbeats come every 5 s: an older word on Fusion's use is not now.
const STALE_USAGE_MS: i64 = 20_000;
/// Listing the shared cache reads every entry: once a minute.
const CACHE_USAGE_EVERY: u64 = 2;

const INDEX: &str = include_str!("dashboard/index.html");
const APP_JS: &str = include_str!("dashboard/app.js");
const APP_CSS: &str = include_str!("dashboard/app.css");
const TOKENS_CSS: &str = include_str!("dashboard/tokens.css");
const BASE_CSS: &str = include_str!("dashboard/base.css");
/// VT323 (SIL Open Font License, dashboard/vt323-OFL.txt), Latin only.
const FONT: &[u8] = include_bytes!("dashboard/vt323.woff2");
const FONT_LICENSE: &str = include_str!("dashboard/vt323-OFL.txt");

pub struct Dashboard {
    data_dir: PathBuf,
    hub: Arc<UnitHub>,
    cache: Arc<SharedCache>,
    name: String,
    started_ms: i64,
    history: Mutex<VecDeque<Sample>>,
    cache_usage: Mutex<Option<(u64, u64)>>,
    setup: Setup,
}

/// How this Master was started, for the Settings screen.
#[derive(Debug)]
pub struct Setup {
    pub fingerprint: String,
    /// Each service and the address it really listens on.
    pub ports: Vec<(&'static str, SocketAddr)>,
    /// The interfaces asked for (empty: all), or `None` with `--no-mdns`.
    pub mdns: Option<Vec<String>>,
    /// Whether the announcement is running now.
    pub announcing: bool,
}

/// Finished jobs listed on the Jobs screen.
const JOB_HISTORY: u32 = 100;
/// The Jobs screen's lanes and figures cover this long.
const JOB_WINDOW_MS: i64 = 30 * 60_000;
/// A job's output shown on its page: the end of it.
const LOG_TAIL_BYTES: usize = 64 * 1024;

/// The columns of a job row, as [`job_row`] reads them.
const JOB_COLUMNS: &str = "jobs.job_id, jobs.job_type, jobs.node_id, nodes.node_name, jobs.state,
    COALESCE(jobs.priority, 0), jobs.attempts, jobs.max_attempts, jobs.created_ms,
    jobs.started_ms, jobs.finished_ms, jobs.timeout_secs, jobs.cpu_millicores,
    jobs.memory_max_bytes, jobs.eff_cpu_millicores, jobs.eff_memory_max_bytes, jobs.placement,
    COALESCE(jobs.freeze_wanted, 0), jobs.cancel_requested, jobs.exit_code, jobs.not_before_ms";

fn job_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let state: String = row.get(4)?;
    Ok(json!({
        "id": row.get::<_, String>(0)?,
        "type": row.get::<_, String>(1)?,
        // "" while the Master has not chosen a Worker.
        "node_id": row.get::<_, String>(2)?,
        "node_name": row.get::<_, Option<String>>(3)?,
        "frozen": row.get::<_, bool>(17)? && state == "running",
        "state": state,
        "priority": row.get::<_, i64>(5)?,
        "attempts": row.get::<_, i64>(6)?,
        "max_attempts": row.get::<_, i64>(7)?,
        "created_ms": row.get::<_, i64>(8)?,
        "started_ms": row.get::<_, Option<i64>>(9)?,
        "finished_ms": row.get::<_, Option<i64>>(10)?,
        "timeout_secs": row.get::<_, i64>(11)?,
        "cpu_millicores": row.get::<_, Option<i64>>(12)?,
        "memory_bytes": row.get::<_, Option<i64>>(13)?,
        "eff_cpu_millicores": row.get::<_, Option<i64>>(14)?,
        "eff_memory_bytes": row.get::<_, Option<i64>>(15)?,
        "placement": row.get::<_, Option<String>>(16)?,
        "cancel_requested": row.get::<_, bool>(18)?,
        "exit_code": row.get::<_, Option<i64>>(19)?,
        "not_before_ms": row.get::<_, Option<i64>>(20)?,
    }))
}

fn jobs_where(
    connection: &Connection,
    tail: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Value>> {
    let mut statement = connection.prepare(&format!(
        "SELECT {JOB_COLUMNS} FROM jobs LEFT JOIN nodes ON nodes.node_id = jobs.node_id {tail}"
    ))?;
    let rows = statement.query_map(params, job_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The `p`-th percentile of sorted `values` (nearest rank), as `fusion job stats`.
fn percentile(values: &[i64], p: usize) -> Option<i64> {
    let rank = (values.len() * p).div_ceil(100).max(1);
    values.get(rank.min(values.len()).checked_sub(1)?).copied()
}

/// Copies listed on the Settings screen, newest first.
const BACKUPS_SHOWN: usize = 10;

/// The cluster at one moment, for the charts.
#[derive(Clone, Debug, Serialize)]
struct Sample {
    ms: i64,
    jobs_running: u64,
    jobs_queued: u64,
    units_in_flight: u64,
    /// Over the connected machines with fresh telemetry, weighted by their
    /// threads; `None` when there is none.
    cpu_percent: Option<f64>,
    memory_percent: Option<f64>,
    /// Each machine with fresh telemetry, for its own chart; served by
    /// `/api/v1/nodes/{id}`, not with the overview.
    #[serde(skip)]
    per_node: Vec<NodePoint>,
}

#[derive(Clone, Debug, Default)]
struct NodePoint {
    id: String,
    cpu_percent: Option<f64>,
    memory_percent: Option<f64>,
    /// The rest is for the Resources screen (`/api/v1/history`).
    cpu_cores: Option<f64>,
    memory_bytes: Option<f64>,
    fusion_cpu_cores: Option<f64>,
    fusion_memory_bytes: Option<f64>,
    budget_cpu_cores: Option<f64>,
    budget_memory_bytes: Option<f64>,
    temperature_celsius: Option<f64>,
    load_1: Option<f64>,
}

/// One machine, as the page shows it. `None` is "no data", never zero.
#[derive(Debug, Serialize)]
struct NodeView {
    id: String,
    name: String,
    /// online, offline or revoked.
    state: &'static str,
    paused: bool,
    drained: bool,
    last_seen_ms: i64,
    protocol: String,
    /// The last telemetry (hardware and use), as `fusion nodes show` reads it.
    hardware: Option<Value>,
    hardware_ms: Option<i64>,
    /// Whether that telemetry is recent enough to describe now.
    fresh: bool,
    /// Its budget for jobs, while it is connected and announces one.
    budget: Option<Budget>,
    /// Whether it takes compilation units, while it is connected.
    compile: Option<Compile>,
    jobs_running: u64,
    units_in_flight: u64,
    units: crate::build::UnitCounts,
    /// What all of Fusion uses there now (Worker, jobs, units), while it
    /// is connected and its Worker tells it; `None` otherwise.
    fusion: Option<crate::build::FusionUsage>,
}

#[derive(Debug, Serialize)]
struct Budget {
    cpu_millicores: u32,
    memory_bytes: u64,
}

#[derive(Debug, Serialize)]
struct Compile {
    available: bool,
    slots: u32,
}

impl Dashboard {
    pub fn new(
        data_dir: PathBuf,
        hub: Arc<UnitHub>,
        cache: Arc<SharedCache>,
        setup: Setup,
    ) -> Result<Self> {
        let name = std::fs::read_to_string("/proc/sys/kernel/hostname")
            .map(|name| name.trim().to_owned())
            .ok()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Master".to_owned());
        Ok(Self {
            data_dir,
            hub,
            cache,
            name,
            started_ms: crate::now_unix_ms()?,
            history: Mutex::new(VecDeque::new()),
            cache_usage: Mutex::new(None),
            setup,
        })
    }

    fn nodes(&self, connection: &Connection, now: i64) -> Result<Vec<NodeView>> {
        let mut statement = connection.prepare(&format!(
            "SELECT node_id, node_name, last_seen_ms, protocol_version,
                    EXISTS (SELECT 1 FROM revoked_nodes WHERE revoked_nodes.node_id = nodes.node_id),
                    drained, paused, capabilities_json, capabilities_updated_ms,
                    (SELECT COUNT(*) FROM jobs WHERE jobs.node_id = nodes.node_id
                     AND jobs.state IN {})
             FROM nodes ORDER BY node_name, node_id",
            crate::jobs::ACTIVE_STATES
        ))?;
        let flight = self.hub.units_in_flight();
        let counts = self.hub.unit_counts();
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, bool>(4)?,
                row.get::<_, Option<bool>>(5)?,
                row.get::<_, Option<bool>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<i64>>(8)?,
                row.get::<_, i64>(9)?,
            ))
        })?;
        let mut nodes = Vec::new();
        for row in rows {
            let (
                id,
                name,
                last_seen_ms,
                protocol,
                revoked,
                drained,
                paused,
                hardware,
                hardware_ms,
                running,
            ) = row?;
            let online = !revoked && now.saturating_sub(last_seen_ms) <= crate::OFFLINE_AFTER_MS;
            let features = online.then(|| self.hub.features(&id)).flatten();
            nodes.push(NodeView {
                state: if revoked {
                    "revoked"
                } else if online {
                    "online"
                } else {
                    "offline"
                },
                paused: paused.unwrap_or(false),
                drained: drained.unwrap_or(false),
                last_seen_ms,
                protocol,
                hardware: hardware.and_then(|json| serde_json::from_str(&json).ok()),
                fresh: online
                    && hardware_ms.is_some_and(|ms| now.saturating_sub(ms) <= STALE_TELEMETRY_MS),
                hardware_ms,
                budget: features.as_ref().and_then(|features| {
                    features.jobs.as_ref().map(|jobs| Budget {
                        cpu_millicores: jobs.cpu_millicores,
                        memory_bytes: jobs.memory_max_bytes,
                    })
                }),
                compile: features.as_ref().map(|features| Compile {
                    available: features.compile.available,
                    slots: features.compile.slots,
                }),
                jobs_running: u64::try_from(running).unwrap_or(0),
                units_in_flight: flight.get(&id).copied().unwrap_or(0),
                units: counts.get(&id).copied().unwrap_or_default(),
                fusion: online
                    .then(|| self.hub.fusion_usage(&id))
                    .flatten()
                    .filter(|usage| now.saturating_sub(usage.ms) <= STALE_USAGE_MS),
                id,
                name,
            });
        }
        Ok(nodes)
    }

    fn job_counts(connection: &Connection) -> Result<(u64, u64)> {
        Ok(connection.query_row(
            &format!(
                "SELECT COUNT(*) FILTER (WHERE state IN {}),
                        COUNT(*) FILTER (WHERE state = 'queued') FROM jobs",
                crate::jobs::ACTIVE_STATES
            ),
            [],
            |row| Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?)),
        )?)
    }

    /// The latest job events: what the activity list shows.
    fn events(connection: &Connection) -> Result<Vec<Value>> {
        let mut statement = connection.prepare(
            "SELECT jobs.job_id, jobs.job_type, jobs.state, nodes.node_name, jobs.node_id,
                    COALESCE(jobs.finished_ms, jobs.started_ms, jobs.created_ms) AS at_ms
             FROM jobs LEFT JOIN nodes ON nodes.node_id = jobs.node_id
             ORDER BY at_ms DESC LIMIT 8",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(json!({
                "job_id": row.get::<_, String>(0)?,
                "job_type": row.get::<_, String>(1)?,
                "state": row.get::<_, String>(2)?,
                "node_name": row.get::<_, Option<String>>(3)?,
                "node_id": row.get::<_, String>(4)?,
                "ms": row.get::<_, i64>(5)?,
            }))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Everything the Overview screen shows.
    fn overview(&self) -> Result<Value> {
        let connection = crate::open_database(&self.data_dir)?;
        let now = crate::now_unix_ms()?;
        let nodes = self.nodes(&connection, now)?;
        let (running, queued) = Self::job_counts(&connection)?;
        let history: Vec<Sample> = self
            .history
            .lock()
            .expect("history lock")
            .iter()
            .cloned()
            .collect();
        let usage = *self.cache_usage.lock().expect("cache usage lock");
        Ok(json!({
            "master": {
                "name": self.name,
                "version": env!("CARGO_PKG_VERSION"),
                "started_ms": self.started_ms,
                "now_ms": now,
                "lang": if fusion_i18n::is_es() { "es" } else { "en" },
            },
            "units_in_flight": nodes.iter().map(|node| node.units_in_flight).sum::<u64>(),
            "nodes": nodes,
            "jobs": { "running": running, "queued": queued },
            "cache": {
                "hits": self.cache.hits(),
                "entries": usage.map(|(entries, _)| entries),
                "bytes": usage.map(|(_, bytes)| bytes),
            },
            "history": history,
            "events": Self::events(&connection)?,
        }))
    }

    /// Everything the Jobs screen shows: what runs, the queue in the order
    /// it leaves, the last finished jobs, and the last half hour.
    fn jobs(&self) -> Result<Value> {
        let connection = crate::open_database(&self.data_dir)?;
        let now = crate::now_unix_ms()?;
        let since = now - JOB_WINDOW_MS;
        let active = crate::jobs::ACTIVE_STATES;
        let running = jobs_where(
            &connection,
            &format!("WHERE jobs.state IN {active} ORDER BY jobs.started_ms, jobs.created_ms"),
            [],
        )?;
        // The order the Master takes them in (priority, then age).
        let queued = jobs_where(
            &connection,
            "WHERE jobs.state = 'queued' ORDER BY COALESCE(jobs.priority, 0) DESC, jobs.created_ms",
            [],
        )?;
        let history = jobs_where(
            &connection,
            &format!(
                "WHERE jobs.state NOT IN {active} AND jobs.state != 'queued'
                 ORDER BY COALESCE(jobs.finished_ms, jobs.created_ms) DESC LIMIT ?1"
            ),
            [JOB_HISTORY],
        )?;
        let lanes = jobs_where(
            &connection,
            &format!(
                "WHERE jobs.started_ms IS NOT NULL
                   AND (jobs.finished_ms IS NULL AND jobs.state IN {active} OR jobs.finished_ms >= ?1)
                 ORDER BY jobs.started_ms"
            ),
            [since],
        )?;
        let ended: Vec<(String, i64)> = connection
            .prepare("SELECT state, COUNT(*) FROM jobs WHERE finished_ms >= ?1 GROUP BY state ORDER BY 2 DESC")?
            .query_map([since], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut waits: Vec<i64> = connection
            .prepare("SELECT started_ms - created_ms FROM jobs WHERE started_ms >= ?1")?
            .query_map([since], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        waits.sort_unstable();
        // What the Workers really used against what was reserved (E2).
        let workers: Vec<Value> = connection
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
                let measured: Option<i64> = row.get(3)?;
                let cpu_usec: Option<i64> = row.get(4)?;
                let reserved: Option<i64> = row.get(5)?;
                let (used, reserved) = match (measured, cpu_usec, reserved) {
                    (Some(ms), Some(usec), Some(reserved)) if ms > 0 && reserved > 0 => (
                        Some(usec as f64 / 1000.0 / ms as f64),
                        Some(reserved as f64 / 1000.0 / ms as f64),
                    ),
                    _ => (None, None),
                };
                Ok(json!({
                    "name": row.get::<_, String>(0)?,
                    "jobs": row.get::<_, i64>(1)?,
                    "run_ms": row.get::<_, i64>(2)?,
                    "cpus_used": used,
                    "cpus_reserved": reserved,
                    "memory_peak": row.get::<_, Option<i64>>(6)?,
                }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(json!({
            "now_ms": now,
            "window_ms": JOB_WINDOW_MS,
            "running": running,
            "queued": queued,
            "history": history,
            "lanes": lanes,
            "stats": {
                "ended": ended.iter().map(|(state, count)| json!({ "state": state, "count": count })).collect::<Vec<_>>(),
                "started": waits.len(),
                "wait_median_ms": percentile(&waits, 50),
                "wait_p95_ms": percentile(&waits, 95),
                "wait_max_ms": waits.last(),
                "workers": workers,
            },
        }))
    }

    /// One job, as `fusion job show` tells it, and the end of its output.
    /// `None` when there is no such job.
    fn job(&self, id: &str) -> Result<Option<Value>> {
        let connection = crate::open_database(&self.data_dir)?;
        let Some(mut job) = jobs_where(&connection, "WHERE jobs.job_id = ?1", [id])?.pop() else {
            return Ok(None);
        };
        let (
            args,
            message,
            cpu_usec,
            peak,
            log_bytes,
            retry_on,
            not_idempotent,
            cpus,
            memory,
            architectures,
        ) = connection.query_row(
            "SELECT args_json, message, used_cpu_usec, used_memory_peak_bytes, log_bytes,
                        COALESCE(retry_on, 'disconnect'), COALESCE(not_idempotent, 0),
                        req_min_cpus, req_min_memory_bytes, req_architectures
                 FROM jobs WHERE job_id = ?1",
            [id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, bool>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                    row.get::<_, Option<i64>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                ))
            },
        )?;
        // The newest chunks up to the size shown, then oldest first.
        let mut logs = Vec::new();
        let mut shown = 0;
        let mut statement = connection.prepare(
            "SELECT stream, attempt, data FROM job_logs WHERE job_id = ?1 ORDER BY seq DESC",
        )?;
        let mut rows = statement.query([id])?;
        while let Some(row) = rows.next()? {
            let data: Vec<u8> = row.get(2)?;
            // The chunk that does not fit whole gives its end.
            let room = LOG_TAIL_BYTES - shown;
            let data = &data[data.len().saturating_sub(room)..];
            shown += data.len();
            logs.push(json!({
                "stream": row.get::<_, String>(0)?,
                "attempt": row.get::<_, Option<i64>>(1)?,
                "text": String::from_utf8_lossy(data),
            }));
            if shown == LOG_TAIL_BYTES {
                break;
            }
        }
        logs.reverse();
        let extra = json!({
            "args": serde_json::from_str::<Value>(&args).unwrap_or(Value::Null),
            "message": message,
            "used_cpu_usec": cpu_usec,
            "used_memory_peak": peak,
            "log_bytes": log_bytes,
            "log_shown": shown,
            "retry_on": retry_on,
            "not_idempotent": not_idempotent,
            "req_min_cpus": cpus,
            "req_min_memory_bytes": memory,
            "req_architectures": architectures,
            "logs": logs,
        });
        if let (Value::Object(job), Value::Object(extra)) = (&mut job, extra) {
            job.extend(extra);
        }
        Ok(Some(job))
    }

    /// One machine's chart: its use at every sample of the last two hours,
    /// `null` where it sent nothing fresh.
    fn node_history(&self, id: &str) -> Value {
        let history = self.history.lock().expect("history lock");
        let points: Vec<Value> = history
            .iter()
            .map(|sample| {
                let point = sample.per_node.iter().find(|point| point.id == id);
                json!({
                    "ms": sample.ms,
                    "cpu_percent": point.and_then(|point| point.cpu_percent),
                    "memory_percent": point.and_then(|point| point.memory_percent),
                })
            })
            .collect();
        json!({ "id": id, "history": points })
    }

    /// The Resources screen: every machine of the last 2 h, one value per
    /// sample (null where it sent nothing), aligned with `ms`.
    fn history_series(&self) -> Value {
        let history = self.history.lock().expect("history lock");
        let mut ids: Vec<&str> = Vec::new();
        for point in history.iter().flat_map(|sample| &sample.per_node) {
            if !ids.contains(&point.id.as_str()) {
                ids.push(&point.id);
            }
        }
        let nodes: Vec<Value> = ids
            .iter()
            .map(|id| {
                let points: Vec<Option<&NodePoint>> = history
                    .iter()
                    .map(|sample| sample.per_node.iter().find(|point| point.id == *id))
                    .collect();
                let series = |value: fn(&NodePoint) -> Option<f64>| -> Vec<Option<f64>> {
                    points.iter().map(|point| point.and_then(value)).collect()
                };
                json!({
                    "id": id,
                    "cpu_cores": series(|point| point.cpu_cores),
                    "memory_bytes": series(|point| point.memory_bytes),
                    "fusion_cpu_cores": series(|point| point.fusion_cpu_cores),
                    "fusion_memory_bytes": series(|point| point.fusion_memory_bytes),
                    "budget_cpu_cores": series(|point| point.budget_cpu_cores),
                    "budget_memory_bytes": series(|point| point.budget_memory_bytes),
                    "temperature_celsius": series(|point| point.temperature_celsius),
                    "load_1": series(|point| point.load_1),
                })
            })
            .collect();
        json!({
            "every_ms": u64::try_from(SAMPLE_EVERY.as_millis()).unwrap_or(u64::MAX),
            "ms": history.iter().map(|sample| sample.ms).collect::<Vec<_>>(),
            "nodes": nodes,
        })
    }

    /// Everything the Settings screen shows. Read-only, like the rest.
    fn settings(&self, dashboard: SocketAddr) -> Result<Value> {
        let connection = crate::open_database(&self.data_dir)?;
        let database = crate::backup::database_path(&self.data_dir);
        let size = |path: &std::path::Path| std::fs::metadata(path).map_or(0, |meta| meta.len());
        let mut wal = database.clone().into_os_string();
        wal.push("-wal");
        let mut backups: Vec<(i64, String, u64)> =
            std::fs::read_dir(crate::backup::backups_dir(&self.data_dir))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    let meta = entry.metadata().ok()?;
                    let ms = meta
                        .modified()
                        .ok()?
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()?
                        .as_millis();
                    (meta.is_file() && name.ends_with(".sqlite3"))
                        .then(|| (i64::try_from(ms).unwrap_or(i64::MAX), name, meta.len()))
                })
                .collect();
        backups.sort_by(|a, b| b.0.cmp(&a.0));
        let backup_count = backups.len();
        let named = |sql: &str| -> Result<Vec<Value>> {
            let mut statement = connection.prepare(sql)?;
            let rows = statement.query_map([], |row| {
                Ok(json!({ "id": row.get::<_, String>(0)?, "name": row.get::<_, Option<String>>(1)? }))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let count =
            |sql: &str| -> Result<i64> { Ok(connection.query_row(sql, [], |row| row.get(0))?) };
        Ok(json!({
            "master": {
                "name": self.name,
                "version": env!("CARGO_PKG_VERSION"),
                "protocol_min": fusion_network::protocol::MIN_PROTOCOL,
                "protocol_max": fusion_network::protocol::MAX_PROTOCOL,
                "started_ms": self.started_ms,
                "now_ms": crate::now_unix_ms()?,
                "data_dir": self.data_dir.display().to_string(),
                "fingerprint": self.setup.fingerprint,
                "ports": self.setup.ports.iter()
                    .map(|(service, address)| json!({ "service": service, "address": address.to_string() }))
                    .collect::<Vec<_>>(),
                "mdns": {
                    "enabled": self.setup.mdns.is_some(),
                    "announcing": self.setup.announcing,
                    "interfaces": self.setup.mdns,
                },
            },
            "database": {
                "bytes": size(&database) + size(std::path::Path::new(&wal)),
                "schema": connection.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?,
                "backup_count": backup_count,
                "backups": backups.into_iter().take(BACKUPS_SHOWN)
                    .map(|(ms, name, bytes)| json!({ "name": name, "ms": ms, "bytes": bytes }))
                    .collect::<Vec<_>>(),
                "daily_kept": crate::backup::KEEP,
            },
            "access": {
                "dashboard": dashboard.to_string(),
                "hosts": allowed_hosts(dashboard),
                "remote": false,
            },
            "nodes": {
                "paired": count("SELECT COUNT(*) FROM nodes WHERE node_id NOT IN (SELECT node_id FROM revoked_nodes)")?,
                "revoked": count("SELECT COUNT(*) FROM revoked_nodes")?,
                "pending": named("SELECT node_id, node_name FROM pairing_requests WHERE state = 1 ORDER BY node_name")?,
                "build": named("SELECT p.node_id, n.node_name FROM build_permissions p LEFT JOIN nodes n USING (node_id) ORDER BY n.node_name")?,
            },
        }))
    }

    fn sample(&self) -> Result<Sample> {
        let connection = crate::open_database(&self.data_dir)?;
        let now = crate::now_unix_ms()?;
        let nodes = self.nodes(&connection, now)?;
        let (jobs_running, jobs_queued) = Self::job_counts(&connection)?;
        let (mut busy, mut threads, mut used, mut total) = (0.0, 0.0, 0.0, 0.0);
        let mut per_node = Vec::new();
        for node in nodes.iter().filter(|node| node.fresh) {
            let Some(hardware) = &node.hardware else {
                continue;
            };
            let mut point = NodePoint {
                id: node.id.clone(),
                fusion_cpu_cores: node
                    .fusion
                    .and_then(|usage| usage.cpu_millicores)
                    .map(|millicores| f64::from(millicores) / 1000.0),
                #[allow(clippy::cast_precision_loss)] // bytes to draw, not to count
                fusion_memory_bytes: node
                    .fusion
                    .and_then(|usage| usage.memory_bytes)
                    .map(|bytes| bytes as f64),
                budget_cpu_cores: node
                    .budget
                    .as_ref()
                    .map(|budget| f64::from(budget.cpu_millicores) / 1000.0),
                #[allow(clippy::cast_precision_loss)]
                budget_memory_bytes: node.budget.as_ref().map(|budget| budget.memory_bytes as f64),
                temperature_celsius: hardware["cpu"]["temperature_celsius"].as_f64(),
                load_1: hardware["cpu"]["load_average_1"].as_f64(),
                ..NodePoint::default()
            };
            if let (Some(percent), Some(count)) = (
                hardware["cpu"]["utilization_percent"].as_f64(),
                hardware["cpu"]["logical_threads"].as_f64(),
            ) {
                busy += percent * count;
                threads += count;
                point.cpu_percent = Some(percent);
                point.cpu_cores = Some(percent * count / 100.0);
            }
            if let (Some(node_used), Some(node_total)) = (
                hardware["memory"]["used_bytes"].as_f64(),
                hardware["memory"]["total_bytes"].as_f64(),
            ) {
                used += node_used;
                total += node_total;
                point.memory_percent = (node_total > 0.0).then(|| node_used / node_total * 100.0);
                point.memory_bytes = Some(node_used);
            }
            per_node.push(point);
        }
        Ok(Sample {
            ms: now,
            jobs_running,
            jobs_queued,
            units_in_flight: nodes.iter().map(|node| node.units_in_flight).sum(),
            cpu_percent: (threads > 0.0).then(|| busy / threads),
            memory_percent: (total > 0.0).then(|| used / total * 100.0),
            per_node,
        })
    }

    fn record(&self, round: u64) {
        match self.sample() {
            Ok(sample) => {
                let mut history = self.history.lock().expect("history lock");
                if history.len() == HISTORY_SAMPLES {
                    history.pop_front();
                }
                history.push_back(sample);
            }
            Err(error) => eprintln!("Dashboard: could not sample the cluster: {error:#}"),
        }
        if round % CACHE_USAGE_EVERY == 0 {
            *self.cache_usage.lock().expect("cache usage lock") = self.cache.stats();
        }
    }

    async fn respond(
        self: Arc<Self>,
        request: Request<Incoming>,
        hosts: &[String],
        address: SocketAddr,
    ) -> Response<Full<Bytes>> {
        // Against DNS rebinding: a page from elsewhere that resolves its own
        // name to this machine still sends its own name.
        let host_ok = request
            .headers()
            .get(header::HOST)
            .and_then(|host| host.to_str().ok())
            .is_some_and(|host| {
                hosts
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(host))
            });
        if !host_ok {
            return reply(
                StatusCode::FORBIDDEN,
                "text/plain; charset=utf-8",
                "unknown host\n",
            );
        }
        if request.method() != Method::GET && request.method() != Method::HEAD {
            let mut response = reply(
                StatusCode::METHOD_NOT_ALLOWED,
                "text/plain; charset=utf-8",
                "read-only\n",
            );
            response
                .headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
            return response;
        }
        match request.uri().path() {
            "/" | "/index.html" => reply(StatusCode::OK, "text/html; charset=utf-8", INDEX),
            "/app.js" => reply(StatusCode::OK, "text/javascript; charset=utf-8", APP_JS),
            "/app.css" => reply(StatusCode::OK, "text/css; charset=utf-8", APP_CSS),
            "/tokens.css" => reply(StatusCode::OK, "text/css; charset=utf-8", TOKENS_CSS),
            "/base.css" => reply(StatusCode::OK, "text/css; charset=utf-8", BASE_CSS),
            "/vt323.woff2" => reply(StatusCode::OK, "font/woff2", FONT),
            "/vt323-OFL.txt" => reply(StatusCode::OK, "text/plain; charset=utf-8", FONT_LICENSE),
            path if path.starts_with("/api/v1/jobs/") => {
                let id = &path["/api/v1/jobs/".len()..];
                if !is_id(id) {
                    return reply(
                        StatusCode::NOT_FOUND,
                        "text/plain; charset=utf-8",
                        "not found\n",
                    );
                }
                let (dashboard, id) = (Arc::clone(&self), id.to_owned());
                match tokio::task::spawn_blocking(move || dashboard.job(&id)).await {
                    Ok(Ok(Some(job))) => reply(StatusCode::OK, "application/json", job.to_string()),
                    Ok(Ok(None)) => reply(
                        StatusCode::NOT_FOUND,
                        "application/json",
                        json!({ "error": "no such job" }).to_string(),
                    ),
                    Ok(Err(error)) => reply(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "application/json",
                        json!({ "error": format!("{error:#}") }).to_string(),
                    ),
                    Err(_) => reply(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "application/json",
                        json!({ "error": "the request stopped" }).to_string(),
                    ),
                }
            }
            "/api/v1/history" => reply(
                StatusCode::OK,
                "application/json",
                self.history_series().to_string(),
            ),
            path if path.starts_with("/api/v1/nodes/") => {
                let id = &path["/api/v1/nodes/".len()..];
                if !is_id(id) {
                    return reply(
                        StatusCode::NOT_FOUND,
                        "text/plain; charset=utf-8",
                        "not found\n",
                    );
                }
                reply(
                    StatusCode::OK,
                    "application/json",
                    self.node_history(id).to_string(),
                )
            }
            path @ ("/api/v1/overview" | "/api/v1/settings" | "/api/v1/jobs") => {
                let dashboard = Arc::clone(&self);
                let path = path.to_owned();
                match tokio::task::spawn_blocking(move || match path.as_str() {
                    "/api/v1/settings" => dashboard.settings(address),
                    "/api/v1/jobs" => dashboard.jobs(),
                    _ => dashboard.overview(),
                })
                .await
                {
                    Ok(Ok(answer)) => reply(StatusCode::OK, "application/json", answer.to_string()),
                    Ok(Err(error)) => reply(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "application/json",
                        json!({ "error": format!("{error:#}") }).to_string(),
                    ),
                    Err(_) => reply(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "application/json",
                        json!({ "error": "the request stopped" }).to_string(),
                    ),
                }
            }
            _ => reply(
                StatusCode::NOT_FOUND,
                "text/plain; charset=utf-8",
                "not found\n",
            ),
        }
    }
}

fn reply(
    status: StatusCode,
    content_type: &'static str,
    body: impl Into<Bytes>,
) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(body.into()));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// Node and job IDs are UUIDs: anything else is not one.
fn is_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The `Host` values a browser sends for `address`.
fn allowed_hosts(address: SocketAddr) -> Vec<String> {
    let port = address.port();
    let mut hosts = vec![address.to_string()];
    if address.ip().is_loopback() {
        hosts.extend([
            format!("127.0.0.1:{port}"),
            format!("localhost:{port}"),
            format!("[::1]:{port}"),
        ]);
    }
    hosts
}

/// Whether the dashboard may listen at `address` (v1: only this machine;
/// remote access comes with the token and the VPN guide, B1).
pub fn check_bind(address: SocketAddr) -> Result<()> {
    if address.ip().is_loopback() {
        Ok(())
    } else {
        anyhow::bail!(fusion_i18n::t!(
            "the dashboard listens only on this machine for now (127.0.0.1 or [::1]), not on {address}",
            "por ahora la dashboard solo escucha en este equipo (127.0.0.1 o [::1]), no en {address}"
        ))
    }
}

/// Serves the dashboard until the listener fails.
pub async fn serve(listener: TcpListener, dashboard: Arc<Dashboard>) -> Result<()> {
    let address = listener.local_addr()?;
    let hosts = Arc::new(allowed_hosts(address));
    tokio::spawn(sample_forever(Arc::downgrade(&dashboard)));
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                // Out of file descriptors and the like: try again shortly.
                eprintln!("Dashboard: could not accept a connection: {error}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let (dashboard, hosts) = (Arc::clone(&dashboard), Arc::clone(&hosts));
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |request| {
                let (dashboard, hosts) = (Arc::clone(&dashboard), Arc::clone(&hosts));
                async move { Ok::<_, Infallible>(dashboard.respond(request, &hosts, address).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(10))
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

async fn sample_forever(dashboard: Weak<Dashboard>) {
    let mut tick = tokio::time::interval(SAMPLE_EVERY);
    for round in 0u64.. {
        tick.tick().await;
        let Some(dashboard) = dashboard.upgrade() else {
            return;
        };
        let _ = tokio::task::spawn_blocking(move || dashboard.record(round)).await;
    }
}

/// Binds the dashboard's listener.
pub fn bind(address: SocketAddr) -> Result<TcpListener> {
    check_bind(address)?;
    let listener = std::net::TcpListener::bind(address)
        .with_context(|| format!("binding the dashboard at {address}"))?;
    listener.set_nonblocking(true)?;
    Ok(TcpListener::from_std(listener)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn request(address: SocketAddr, text: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(address)
            .await
            .expect("connect");
        stream.write_all(text.as_bytes()).await.expect("write");
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.expect("read");
        String::from_utf8_lossy(&answer).into_owned()
    }

    #[tokio::test]
    async fn serves_real_data_only_and_only_to_this_machine() {
        let dir = tempfile::tempdir().expect("tempdir");
        crate::initialize_database(dir.path()).expect("database");
        // A Worker that never sent its telemetry.
        crate::open_database(dir.path())
            .expect("open")
            .execute(
                "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                 VALUES ('w1', 'quiet', '6', 0)",
                [],
            )
            .expect("node");
        // One online now, whose Fusion share is told; one gone, whose stale share is not.
        let now = crate::now_unix_ms().expect("now");
        crate::open_database(dir.path())
            .expect("open")
            .execute(
                "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                 VALUES ('w2', 'busy', '6', ?1)",
                [now],
            )
            .expect("node");
        let hub = Arc::new(UnitHub::default());
        for id in ["w1", "w2"] {
            hub.set_fusion_usage(
                id,
                crate::build::FusionUsage {
                    memory_bytes: Some(100 << 20),
                    cpu_millicores: Some(250),
                    ms: now,
                },
            );
        }
        let page = Dashboard::new(
            dir.path().to_owned(),
            hub,
            Arc::new(SharedCache::open(dir.path())),
            Setup {
                fingerprint: "AB:CD".into(),
                ports: vec![("node", "127.0.0.1:50051".parse().expect("address"))],
                mdns: None,
                announcing: false,
            },
        )
        .expect("dashboard");
        let listener = bind("127.0.0.1:0".parse().expect("address")).expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(serve(listener, Arc::new(page)));
        let host = format!(
            "Host: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            address.port()
        );

        let answer = request(address, &format!("GET /api/v1/overview HTTP/1.1\r\n{host}")).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(
            answer.contains("content-security-policy: default-src 'self'"),
            "{answer}"
        );
        let body: Value =
            serde_json::from_str(answer.split("\r\n\r\n").nth(1).expect("body")).expect("json");
        let named = |name: &str| {
            body["nodes"]
                .as_array()
                .expect("nodes")
                .iter()
                .find(|node| node["name"] == name)
                .expect("node")
                .clone()
        };
        let busy = named("busy");
        assert_eq!(busy["fusion"]["memory_bytes"], 100 << 20, "{busy}");
        assert_eq!(busy["fusion"]["cpu_millicores"], 250, "{busy}");
        let node = &named("quiet");
        assert!(node["fusion"].is_null(), "{node}");
        assert_eq!(node["name"], "quiet");
        assert_eq!(node["state"], "offline");
        // No data is null, never zero.
        assert!(
            node["hardware"].is_null() && node["budget"].is_null(),
            "{node}"
        );
        assert_eq!(node["fresh"], false);
        // Not measured yet (null), or measured empty by the first sample,
        // which may run before this request.
        assert!(
            body["cache"]["entries"].is_null() || body["cache"]["entries"] == 0,
            "{body}"
        );

        let answer = request(address, &format!("GET /api/v1/history HTTP/1.1\r\n{host}")).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        let series: Value =
            serde_json::from_str(answer.split("\r\n\r\n").nth(1).expect("body")).expect("json");
        assert_eq!(series["every_ms"], 30_000);
        assert!(series["nodes"].is_array(), "{series}");

        let answer = request(address, &format!("GET /api/v1/settings HTTP/1.1\r\n{host}")).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        let settings: Value =
            serde_json::from_str(answer.split("\r\n\r\n").nth(1).expect("body")).expect("json");
        assert_eq!(settings["master"]["fingerprint"], "AB:CD");
        assert_eq!(settings["master"]["mdns"]["enabled"], false);
        assert_eq!(settings["access"]["dashboard"], address.to_string());
        assert_eq!(settings["access"]["remote"], false);
        assert_eq!(settings["nodes"]["paired"], 2);
        assert_eq!(settings["database"]["backup_count"], 0);

        crate::open_database(dir.path())
            .expect("open")
            .execute_batch(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state, created_ms)
                 VALUES ('j1', '', 'echo', '[\"hi\"]', 60, 'queued', 5),
                        ('j2', 'w1', 'sleep', '[]', 60, 'completed', 1);
                 UPDATE jobs SET started_ms = 2, finished_ms = 3 WHERE job_id = 'j2';
                 INSERT INTO job_logs (job_id, stream, data, received_ms, attempt)
                 VALUES ('j2', 'stdout', CAST('done' AS BLOB), 3, 1);",
            )
            .expect("jobs");
        let answer = request(address, &format!("GET /api/v1/jobs HTTP/1.1\r\n{host}")).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        let jobs: Value =
            serde_json::from_str(answer.split("\r\n\r\n").nth(1).expect("body")).expect("json");
        assert_eq!(jobs["queued"][0]["id"], "j1");
        assert_eq!(jobs["queued"][0]["node_id"], "");
        assert_eq!(jobs["history"][0]["node_name"], "quiet");
        assert!(jobs["running"].as_array().expect("running").is_empty());
        let answer = request(address, &format!("GET /api/v1/jobs/j2 HTTP/1.1\r\n{host}")).await;
        let job: Value =
            serde_json::from_str(answer.split("\r\n\r\n").nth(1).expect("body")).expect("json");
        assert_eq!(job["logs"][0]["text"], "done");
        assert_eq!(job["args"], json!([]));
        let missing = request(
            address,
            &format!("GET /api/v1/jobs/nope HTTP/1.1\r\n{host}"),
        )
        .await;
        assert!(missing.starts_with("HTTP/1.1 404"), "{missing}");

        let answer = request(address, &format!("GET /api/v1/nodes/w1 HTTP/1.1\r\n{host}")).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        let bad = request(
            address,
            &format!("GET /api/v1/nodes/..%2F HTTP/1.1\r\n{host}"),
        )
        .await;
        assert!(bad.starts_with("HTTP/1.1 404"), "{bad}");

        let page = request(address, &format!("GET / HTTP/1.1\r\n{host}")).await;
        assert!(
            page.starts_with("HTTP/1.1 200") && page.contains("<script src=\"app.js\""),
            "{page}"
        );

        // Another name for this machine: a page elsewhere doing DNS rebinding.
        let foreign = request(
            address,
            &format!("GET /api/v1/overview HTTP/1.1\r\nHost: evil.example:{}\r\nConnection: close\r\n\r\n", address.port()),
        )
        .await;
        assert!(foreign.starts_with("HTTP/1.1 403"), "{foreign}");

        // Read-only.
        let post = request(
            address,
            &format!("POST /api/v1/overview HTTP/1.1\r\nContent-Length: 0\r\n{host}"),
        )
        .await;
        assert!(post.starts_with("HTTP/1.1 405"), "{post}");
    }

    #[test]
    fn a_machine_chart_has_gaps_where_it_sent_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let page = Dashboard::new(
            dir.path().to_owned(),
            Arc::new(UnitHub::default()),
            Arc::new(SharedCache::open(dir.path())),
            Setup {
                fingerprint: String::new(),
                ports: Vec::new(),
                mdns: None,
                announcing: false,
            },
        )
        .expect("dashboard");
        let sample = |ms, per_node| Sample {
            ms,
            jobs_running: 0,
            jobs_queued: 0,
            units_in_flight: 0,
            cpu_percent: None,
            memory_percent: None,
            per_node,
        };
        page.history.lock().expect("history").extend([
            sample(
                1,
                vec![NodePoint {
                    id: "a".into(),
                    cpu_percent: Some(40.0),
                    memory_percent: Some(50.0),
                    cpu_cores: Some(3.2),
                    ..NodePoint::default()
                }],
            ),
            sample(2, Vec::new()),
        ]);
        let chart = page.node_history("a");
        assert_eq!(chart["history"][0]["cpu_percent"], 40.0);
        assert!(chart["history"][1]["cpu_percent"].is_null(), "{chart}");
        assert!(page.node_history("b")["history"][0]["memory_percent"].is_null());
        // The Resources screen: one series per machine seen, null where it was silent.
        let series = page.history_series();
        assert_eq!(series["ms"], json!([1, 2]));
        assert_eq!(series["nodes"][0]["id"], "a");
        assert_eq!(series["nodes"][0]["cpu_cores"], json!([3.2, null]));
        assert_eq!(series["nodes"][0]["load_1"], json!([null, null]));
        assert_eq!(series["nodes"].as_array().expect("nodes").len(), 1);
    }

    #[test]
    fn a_long_output_shows_its_end() {
        let dir = tempfile::tempdir().expect("tempdir");
        crate::initialize_database(dir.path()).expect("database");
        let connection = crate::open_database(dir.path()).expect("open");
        connection
            .execute(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state, created_ms)
                 VALUES ('j', '', 'echo', '[]', 60, 'completed', 1)",
                [],
            )
            .expect("job");
        let mut big = vec![b'a'; LOG_TAIL_BYTES];
        big.extend_from_slice(b"END");
        for chunk in [b"first".to_vec(), big] {
            connection
                .execute(
                    "INSERT INTO job_logs (job_id, stream, data, received_ms) VALUES ('j', 'stdout', ?1, 1)",
                    [chunk],
                )
                .expect("log");
        }
        let page = Dashboard::new(
            dir.path().to_owned(),
            Arc::new(UnitHub::default()),
            Arc::new(SharedCache::open(dir.path())),
            Setup {
                fingerprint: String::new(),
                ports: Vec::new(),
                mdns: None,
                announcing: false,
            },
        )
        .expect("dashboard");
        let job = page.job("j").expect("read").expect("job");
        assert_eq!(job["log_shown"], LOG_TAIL_BYTES);
        let logs = job["logs"].as_array().expect("logs");
        assert_eq!(logs.len(), 1, "the older chunk does not fit");
        assert!(logs[0]["text"].as_str().expect("text").ends_with("END"));
    }

    #[test]
    fn listens_only_on_this_machine() {
        assert!(check_bind("127.0.0.1:50055".parse().expect("v4")).is_ok());
        assert!(check_bind("[::1]:50055".parse().expect("v6")).is_ok());
        assert!(check_bind("0.0.0.0:50055".parse().expect("any")).is_err());
        assert!(check_bind("192.168.1.10:50055".parse().expect("lan")).is_err());
    }
}
