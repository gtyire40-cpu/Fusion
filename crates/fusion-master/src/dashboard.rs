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
/// The Workers send their telemetry every 30 s: sampling faster adds
/// nothing.
const SAMPLE_EVERY: Duration = Duration::from_secs(30);
/// Two hours of samples, in memory only.
const HISTORY_SAMPLES: usize = 240;
/// Telemetry older than this (three missed updates) says nothing about now.
const STALE_TELEMETRY_MS: i64 = 95_000;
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

#[derive(Clone, Debug)]
struct NodePoint {
    id: String,
    cpu_percent: Option<f64>,
    memory_percent: Option<f64>,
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
            "SELECT jobs.job_id, jobs.job_type, jobs.state, nodes.node_name,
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
                "ms": row.get::<_, i64>(4)?,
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
                cpu_percent: None,
                memory_percent: None,
            };
            if let (Some(percent), Some(count)) = (
                hardware["cpu"]["utilization_percent"].as_f64(),
                hardware["cpu"]["logical_threads"].as_f64(),
            ) {
                busy += percent * count;
                threads += count;
                point.cpu_percent = Some(percent);
            }
            if let (Some(node_used), Some(node_total)) = (
                hardware["memory"]["used_bytes"].as_f64(),
                hardware["memory"]["total_bytes"].as_f64(),
            ) {
                used += node_used;
                total += node_total;
                point.memory_percent = (node_total > 0.0).then(|| node_used / node_total * 100.0);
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
            path if path.starts_with("/api/v1/nodes/") => {
                let id = &path["/api/v1/nodes/".len()..];
                // Node IDs are UUIDs: anything else is not one.
                if id.is_empty()
                    || id.len() > 64
                    || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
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
            path @ ("/api/v1/overview" | "/api/v1/settings") => {
                let dashboard = Arc::clone(&self);
                let settings = path.ends_with("settings");
                match tokio::task::spawn_blocking(move || {
                    if settings {
                        dashboard.settings(address)
                    } else {
                        dashboard.overview()
                    }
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
        let page = Dashboard::new(
            dir.path().to_owned(),
            Arc::new(UnitHub::default()),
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
        let node = &body["nodes"][0];
        assert_eq!(node["name"], "quiet");
        assert_eq!(node["state"], "offline");
        // No data is null, never zero.
        assert!(
            node["hardware"].is_null() && node["budget"].is_null(),
            "{node}"
        );
        assert_eq!(node["fresh"], false);
        assert!(body["cache"]["entries"].is_null(), "{body}");

        let answer = request(address, &format!("GET /api/v1/settings HTTP/1.1\r\n{host}")).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        let settings: Value =
            serde_json::from_str(answer.split("\r\n\r\n").nth(1).expect("body")).expect("json");
        assert_eq!(settings["master"]["fingerprint"], "AB:CD");
        assert_eq!(settings["master"]["mdns"]["enabled"], false);
        assert_eq!(settings["access"]["dashboard"], address.to_string());
        assert_eq!(settings["access"]["remote"], false);
        assert_eq!(settings["nodes"]["paired"], 1);
        assert_eq!(settings["database"]["backup_count"], 0);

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
                }],
            ),
            sample(2, Vec::new()),
        ]);
        let chart = page.node_history("a");
        assert_eq!(chart["history"][0]["cpu_percent"], 40.0);
        assert!(chart["history"][1]["cpu_percent"].is_null(), "{chart}");
        assert!(page.node_history("b")["history"][0]["memory_percent"].is_null());
    }

    #[test]
    fn listens_only_on_this_machine() {
        assert!(check_bind("127.0.0.1:50055".parse().expect("v4")).is_ok());
        assert!(check_bind("[::1]:50055".parse().expect("v6")).is_ok());
        assert!(check_bind("0.0.0.0:50055".parse().expect("any")).is_err());
        assert!(check_bind("192.168.1.10:50055".parse().expect("lan")).is_err());
    }
}
