//! The Worker's own panel (`fusion worker join --dashboard`): its state,
//! pause, budget, recent jobs and local build cache, on this machine only.
//! Same protections as the Master's dashboard (fusion-master/src/dashboard.rs):
//! loopback only, a `Host` allow-list, a strict CSP, and actions only as
//! same-origin JSON. It does what `fusion worker pause|resume|budget` do.

use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use http_body_util::Full;
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{self, HeaderValue},
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::watch};

use crate::{executor::Journal, job_types::JobRegistry, limits};

/// Where `--dashboard` listens without an address.
pub const DEFAULT_BIND: &str = "127.0.0.1:50056";
/// Where the Master's dashboard listens by default, for the page's switch.
// shortcut: only the default port is looked at; pass it in if someone moves it.
const MASTER_PANEL_PORT: u16 = 50055;

const PAGE: &str = include_str!("dashboard/worker.html");
const SCRIPT: &str = include_str!("dashboard/worker.js");
const MOTION_JS: &str = include_str!("../../fusion-master/src/dashboard/motion.js");
const APP_CSS: &str = include_str!("../../fusion-master/src/dashboard/app.css");
const TOKENS_CSS: &str = include_str!("../../fusion-master/src/dashboard/tokens.css");
const BASE_CSS: &str = include_str!("../../fusion-master/src/dashboard/base.css");
const FONT: &[u8] = include_bytes!("../../fusion-master/src/dashboard/vt323.woff2");
const FONT_LICENSE: &str = include_str!("../../fusion-master/src/dashboard/vt323-OFL.txt");

/// Whether this Worker reaches its Master now: its address and since when.
pub type Link = Arc<Mutex<Option<(String, i64)>>>;

/// What the panel reads.
pub struct Panel {
    pub node_id: String,
    pub node_name: String,
    pub data_dir: PathBuf,
    /// How it was started (a pairing code hidden).
    pub args: Vec<String>,
    pub link: Link,
    pub paused: watch::Receiver<bool>,
    pub budget: watch::Receiver<fusion_resources::Budget>,
    /// The budget of its --max-job-* options.
    pub base: fusion_resources::Budget,
    pub allow_master_budget: bool,
    pub compile_units: bool,
    /// What its owner had ticked to help with when it started, and why any
    /// of it does not work here.
    pub ticked: BTreeSet<&'static str>,
    pub helps_why: BTreeMap<&'static str, String>,
    pub registry: Arc<JobRegistry>,
    pub journal: Journal,
    /// Aplicaciones: its menu, what its owner shares and what is open.
    pub apps: watch::Receiver<crate::apps::Local>,
}

/// The body of an action: budget values, or what a sheet is allowed.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Asked {
    cpus: String,
    memory: String,
    pids: String,
    /// The application of `room` and `unroom`, what `help` is with, or the
    /// sheet of `type-look`, `type-allow` and `type-remove`.
    id: String,
    /// `type-look` and `type-allow`: the absolute path of its program here.
    program: String,
    /// Longest a job of it may take, in seconds; empty: as its sheet says.
    seconds: String,
    /// Folders it may read besides the system's, one per line.
    read_only: String,
    /// Show it nothing else of the system.
    closed_root: bool,
}

/// The command line without a pairing code's value.
pub fn shown_args(args: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut hide = false;
    args.into_iter()
        .map(|arg| {
            let shown = if hide {
                "…".to_owned()
            } else if arg.starts_with("--code=") {
                "--code=…".to_owned()
            } else {
                arg.clone()
            };
            hide = arg == "--code";
            shown
        })
        .collect()
}

fn budget_json(budget: &fusion_resources::Budget) -> Value {
    json!({
        "cpu_millicores": budget.cpu_millicores,
        "memory_bytes": budget.memory_max_bytes,
        "pids": budget.pids_max,
    })
}

impl Panel {
    fn state(&self) -> Value {
        let jobs: Vec<Value> = self
            .journal
            .lock()
            .expect("journal lock")
            .iter()
            .map(|entry| {
                let [stdout, stderr] = entry.tail();
                json!({
                    "id": entry.id,
                    "type": entry.job_type,
                    "started_ms": entry.started_ms,
                    "ended_ms": entry.ended_ms,
                    "outcome": entry.outcome,
                    "message": entry.message,
                    "stdout": stdout,
                    "stderr": stderr,
                })
            })
            .collect();
        let set: Vec<Value> = limits::read_budget_file(&self.data_dir)
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(key, value)| json!([key.trim(), value.trim()]))
            .collect();
        let (memory, cpus) = fusion_resources::machine_size().unwrap_or_default();
        let master = self.link.lock().expect("link lock").clone();
        json!({
            "now_ms": crate::executor::now_unix_ms(),
            "version": fusion_network::protocol::SOFTWARE_VERSION,
            "lang": if fusion_i18n::is_es() { "es" } else { "en" },
            "node_id": self.node_id,
            "node_name": self.node_name,
            "data_dir": self.data_dir.display().to_string(),
            "args": self.args,
            "master": master.map(|(address, since)| json!({ "address": address, "since_ms": since })),
            "paused": *self.paused.borrow(),
            "open_in": fusion_i18n::open_in().unwrap_or("ask"),
            "budget": budget_json(&self.budget.borrow()),
            "base": budget_json(&self.base),
            "set": set,
            "machine": { "cpus": cpus, "memory_bytes": memory },
            "allow_master_budget": self.allow_master_budget,
            "compile_units": self.compile_units,
            "apps": self.apps_json(),
            "helps": self.helps_json(),
            "jobs": jobs,
        })
    }

    /// What this machine can help with. `live`: it does now; `own`: by its
    /// own files or options, not by the box; `applying`: it changes when it
    /// starts again.
    fn helps_json(&self) -> Value {
        let now = crate::helps::ticked(&self.data_dir);
        let render = fusion_build::blender::RENDER_TYPE;
        let render = self
            .registry
            .announced()
            .iter()
            .any(|kind| kind.name == render);
        crate::helps::ALL
            .into_iter()
            .map(|id| {
                let live = if id == crate::helps::BLENDER {
                    render
                } else {
                    self.compile_units
                };
                json!({
                    "id": id,
                    "on": now.contains(id),
                    "live": live,
                    "own": live && !self.ticked.contains(id),
                    "applying": now.contains(id) != self.ticked.contains(id),
                    "why": self.helps_why.get(id),
                })
            })
            .collect()
    }

    /// Its menu as its owner sees it: all of it, shared or not, with the
    /// marks to make room.
    fn apps_json(&self) -> Value {
        let local = self.apps.borrow().clone();
        let chosen = crate::apps::Chosen::read(&self.data_dir);
        let entries: Vec<Value> = local
            .entries
            .iter()
            .map(|entry| {
                json!({
                    "id": entry.id,
                    "name": entry.name,
                    "category": entry.category,
                    "room": chosen.room.contains(&entry.id),
                    "prefer": chosen.prefer.contains(&entry.id),
                    "ahead": chosen.ahead.contains(&entry.id),
                    "ahead_bytes": chosen.ahead.contains(&entry.id)
                        .then(|| crate::ahead::noted(&self.data_dir, &entry.id)).flatten(),
                    "shaders": chosen.shaders.contains(&entry.id),
                    "preferred": local.preferred.contains(&entry.id),
                    "prefer_why": local.not_preferred.iter()
                        .find(|(id, _)| *id == entry.id).map(|(_, why)| *why),
                })
            })
            .collect();
        json!({
            "share": crate::apps::share(&self.data_dir).word(),
            "full_speed": local.full_speed,
            "can_speed": local.can_speed,
            "open": local.open,
            "watched": crate::observe::watched(),
            "entries": entries,
        })
    }

    /// The local build cache: it reads every entry, so the page asks seldom.
    fn cache(&self) -> Result<Value> {
        let root = fusion_build::cache::Cache::default_root()?;
        let usage = fusion_build::cache::Cache::open(root.clone()).usage().ok();
        Ok(json!({
            "path": root.display().to_string(),
            "entries": usage.as_ref().map(|usage| usage.entries),
            "bytes": usage.as_ref().map(|usage| usage.bytes),
        }))
    }

    /// The job types of this machine, as `fusion worker types` reports
    /// them, and the sheets of `types.d/` its owner authorises here.
    // shortcut: looks at the sandbox and the limits (about a second); the
    // page asks for it only when its card is open.
    fn types(&self) -> Result<Value> {
        let (file, reports) = JobRegistry::report(&self.data_dir)?;
        let sheets = crate::types_d::on_file(&self.data_dir);
        let types: Vec<Value> = reports
            .iter()
            .map(|report| {
                let sheet = sheets.iter().find(|one| one.name == report.name);
                json!({
                    "name": report.name,
                    "problems": report.problems,
                    "warnings": report.warnings,
                    "notes": report.notes,
                    "sheet": sheet.is_some(),
                    "authorised": sheet.is_some_and(|sheet| sheet.authorised),
                    "command": sheet.map(|sheet| sheet.command.clone()).unwrap_or_default(),
                    "unreadable": sheet.and_then(|sheet| sheet.unreadable.clone()),
                })
            })
            .collect();
        Ok(json!({
            "file": file.map(|path| path.display().to_string()),
            "types": types,
        }))
    }

    /// `POST /api/v1/worker/<action>`: what `fusion worker` does here.
    fn act(&self, action: &str, asked: &Asked) -> Result<Value> {
        let data_dir = self.data_dir.clone();
        match action {
            "pause" | "resume" => crate::set_pause_mark(Some(data_dir), action == "pause", false)?,
            "budget" => {
                // One value per line in the budget file: no line breaks in one.
                let value = |text: &str| -> Result<Option<String>> {
                    let text = text.trim();
                    if text.len() > 32 || text.contains(|c: char| c.is_control() || c == '=') {
                        bail!("e_request");
                    }
                    Ok((!text.is_empty()).then(|| text.to_owned()))
                };
                let pids = value(&asked.pids)?
                    .map(|pids| pids.parse::<u64>().context("pids"))
                    .transpose()?;
                let (cpus, memory) = (value(&asked.cpus)?, value(&asked.memory)?);
                if cpus.is_none() && memory.is_none() && pids.is_none() {
                    bail!("e_request");
                }
                crate::set_budget_file(&data_dir, cpus, memory, pids, false)?;
            }
            // Where fusion-app opens: this machine's setting.
            "open-ask" | "open-window" | "open-browser" => fusion_i18n::set_open_in(&action[5..])?,
            "apps-off" | "apps-see" | "apps-use" => {
                let share = crate::apps::Share::from_word(&action[5..]).unwrap_or_default();
                crate::apps::set_share(&data_dir, share)?
            }
            // Only an application of its menu.
            "room" | "unroom" | "prefer" | "unprefer" | "ahead" | "unahead" | "shaders"
            | "unshaders" => {
                let known = |entry: &crate::apps::Entry| entry.id == asked.id;
                if !self.apps.borrow().entries.iter().any(known) {
                    bail!("e_request");
                }
                let file = match action.trim_start_matches("un") {
                    "room" => crate::apps::ROOM_FILE,
                    "prefer" => crate::apps::PREFER_FILE,
                    "ahead" => crate::apps::AHEAD_FILE,
                    _ => crate::apps::SHADERS_FILE,
                };
                crate::apps::set_mark(&data_dir, file, &asked.id, !action.starts_with("un"))?
            }
            "help" | "unhelp" => crate::helps::set(&data_dir, &asked.id, action == "help")?,
            "budget-reset" => crate::set_budget_file(&data_dir, None, None, None, true)?,
            // As `fusion worker types add`: look at it first, then allow it.
            "type-look" | "type-allow" => {
                let seconds = asked.seconds.trim();
                let ready = crate::types_d::ready_on_file(
                    &data_dir,
                    &asked.id,
                    PathBuf::from(asked.program.trim()),
                    match seconds {
                        "" => None,
                        text => Some(text.parse::<u64>().context("seconds")?.max(1)),
                    },
                    asked
                        .read_only
                        .lines()
                        .map(str::trim)
                        .filter(|folder| !folder.is_empty())
                        .map(PathBuf::from)
                        .collect(),
                    asked.closed_root,
                )?;
                if action == "type-look" {
                    return Ok(json!({ "text": ready.describe() }));
                }
                ready.install(&data_dir)?;
            }
            "type-remove" => {
                if !crate::types_d::remove(&data_dir, &asked.id)? {
                    bail!("e_request");
                }
            }
            "cache-clear" => {
                fusion_build::cache::Cache::open(fusion_build::cache::Cache::default_root()?)
                    .clear()?
            }
            _ => bail!("e_request"),
        }
        Ok(json!({ "ok": true }))
    }
}

/// Whether something listens at `port` on this machine (the other panel).
async fn listening(port: u16) -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    matches!(
        tokio::time::timeout(
            Duration::from_millis(300),
            tokio::net::TcpStream::connect(address)
        )
        .await,
        Ok(Ok(_))
    )
}

async fn respond(
    panel: Arc<Panel>,
    request: Request<Incoming>,
    hosts: &[String],
) -> Response<Full<Bytes>> {
    // Against DNS rebinding: a page from elsewhere still sends its own name.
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
    let path = request.uri().path().to_owned();
    if request.method() == Method::POST {
        if let Some(action) = path.strip_prefix("/api/v1/worker/") {
            return post(panel, action.to_owned(), request, hosts).await;
        }
    }
    if request.method() != Method::GET && request.method() != Method::HEAD {
        let mut response = reply(
            StatusCode::METHOD_NOT_ALLOWED,
            "text/plain; charset=utf-8",
            "read-only\n",
        );
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD, POST"));
        return response;
    }
    match path.as_str() {
        "/" | "/index.html" => reply(StatusCode::OK, "text/html; charset=utf-8", PAGE),
        "/worker.js" => reply(StatusCode::OK, "text/javascript; charset=utf-8", SCRIPT),
        "/motion.js" => reply(StatusCode::OK, "text/javascript; charset=utf-8", MOTION_JS),
        "/app.css" => reply(StatusCode::OK, "text/css; charset=utf-8", APP_CSS),
        "/tokens.css" => reply(StatusCode::OK, "text/css; charset=utf-8", TOKENS_CSS),
        "/base.css" => reply(StatusCode::OK, "text/css; charset=utf-8", BASE_CSS),
        "/vt323.woff2" => reply(StatusCode::OK, "font/woff2", FONT),
        "/vt323-OFL.txt" => reply(StatusCode::OK, "text/plain; charset=utf-8", FONT_LICENSE),
        "/api/v1/worker" => reply(
            StatusCode::OK,
            "application/json",
            panel.state().to_string(),
        ),
        "/api/v1/panels" => {
            let master = listening(MASTER_PANEL_PORT)
                .await
                .then(|| format!("http://127.0.0.1:{MASTER_PANEL_PORT}/"));
            reply(
                StatusCode::OK,
                "application/json",
                json!({ "here": "worker", "master": master }).to_string(),
            )
        }
        "/api/v1/worker/types" => match tokio::task::spawn_blocking(move || panel.types()).await {
            Ok(Ok(answer)) => reply(StatusCode::OK, "application/json", answer.to_string()),
            Ok(Err(error)) => failure(StatusCode::INTERNAL_SERVER_ERROR, &format!("{error:#}")),
            Err(_) => failure(StatusCode::INTERNAL_SERVER_ERROR, "the request stopped"),
        },
        "/api/v1/worker/cache" => match tokio::task::spawn_blocking(move || panel.cache()).await {
            Ok(Ok(answer)) => reply(StatusCode::OK, "application/json", answer.to_string()),
            Ok(Err(error)) => failure(StatusCode::INTERNAL_SERVER_ERROR, &format!("{error:#}")),
            Err(_) => failure(StatusCode::INTERNAL_SERVER_ERROR, "the request stopped"),
        },
        _ => reply(
            StatusCode::NOT_FOUND,
            "text/plain; charset=utf-8",
            "not found\n",
        ),
    }
}

/// Against other sites (CSRF): JSON only, so a cross-site request needs a
/// preflight this server never answers, and the Origin, when sent, must be
/// this page.
async fn post(
    panel: Arc<Panel>,
    action: String,
    request: Request<Incoming>,
    hosts: &[String],
) -> Response<Full<Bytes>> {
    let headers = request.headers();
    let json_body = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    let same_origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .is_none_or(|origin| {
            hosts
                .iter()
                .any(|host| origin.eq_ignore_ascii_case(&format!("http://{host}")))
        })
        && headers
            .get("sec-fetch-site")
            .and_then(|value| value.to_str().ok())
            .is_none_or(|site| site == "same-origin");
    if !json_body || !same_origin {
        return failure(StatusCode::FORBIDDEN, "e_origin");
    }
    let body = match http_body_util::BodyExt::collect(http_body_util::Limited::new(
        request.into_body(),
        4 * 1024,
    ))
    .await
    {
        Ok(body) => body.to_bytes(),
        Err(_) => return failure(StatusCode::BAD_REQUEST, "e_request"),
    };
    let asked: Asked = if body.is_empty() {
        Asked::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(asked) => asked,
            Err(_) => return failure(StatusCode::BAD_REQUEST, "e_request"),
        }
    };
    match tokio::task::spawn_blocking(move || panel.act(&action, &asked)).await {
        Ok(Ok(answer)) => reply(StatusCode::OK, "application/json", answer.to_string()),
        Ok(Err(error)) => failure(StatusCode::BAD_REQUEST, &format!("{error:#}")),
        Err(_) => failure(StatusCode::INTERNAL_SERVER_ERROR, "the request stopped"),
    }
}

fn failure(status: StatusCode, error: &str) -> Response<Full<Bytes>> {
    reply(
        status,
        "application/json",
        json!({ "error": error }).to_string(),
    )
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
    vec![
        address.to_string(),
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
    ]
}

/// Binds the panel's listener: on this machine only.
pub fn bind(address: SocketAddr) -> Result<TcpListener> {
    if !address.ip().is_loopback() {
        bail!(fusion_i18n::t!(
            "the Worker's panel listens only on this machine (127.0.0.1 or [::1]), not on {address}",
            "el panel del Worker solo escucha en este equipo (127.0.0.1 o [::1]), no en {address}"
        ));
    }
    let listener = std::net::TcpListener::bind(address).with_context(|| {
        fusion_i18n::t!(
            "binding the Worker's panel at {address}",
            "abriendo el panel del Worker en {address}"
        )
    })?;
    listener.set_nonblocking(true)?;
    Ok(TcpListener::from_std(listener)?)
}

/// Serves the panel for as long as the Worker runs.
pub async fn serve(listener: TcpListener, panel: Arc<Panel>) {
    let Ok(address) = listener.local_addr() else {
        return;
    };
    let hosts = Arc::new(allowed_hosts(address));
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(_) => {
                // Out of file descriptors and the like: try again shortly.
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let (panel, hosts) = (Arc::clone(&panel), Arc::clone(&hosts));
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |request| {
                let (panel, hosts) = (Arc::clone(&panel), Arc::clone(&hosts));
                async move { Ok::<_, Infallible>(respond(panel, request, &hosts).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(10))
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use std::{os::unix::fs::PermissionsExt as _, path::Path};

    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn ask(address: SocketAddr, head: &str, body: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let request = format!(
            "{head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    }

    fn panel_of(data_dir: &Path) -> Panel {
        let budget = fusion_resources::Budget::detect_default().unwrap();
        Panel {
            node_id: "id".into(),
            node_name: "pc".into(),
            data_dir: data_dir.to_path_buf(),
            args: vec![],
            link: Link::default(),
            paused: watch::channel(false).1,
            budget: watch::channel(budget).1,
            base: budget,
            allow_master_budget: false,
            compile_units: false,
            ticked: BTreeSet::new(),
            helps_why: BTreeMap::new(),
            registry: Arc::new(JobRegistry::defaults()),
            journal: Journal::default(),
            apps: watch::channel(crate::apps::Local {
                entries: vec![crate::apps::Entry {
                    id: "steam".into(),
                    name: "Steam".into(),
                    category: "game",
                    starts: Some(crate::apps::Starts::Program("steam".into())),
                    folder: None,
                }],
                open: None,
                ..Default::default()
            })
            .1,
        }
    }

    #[tokio::test]
    async fn the_panel_acts_only_for_this_page_and_checks_what_it_writes() {
        let data_dir = tempfile::tempdir().unwrap();
        let panel = panel_of(data_dir.path());
        let listener = bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, Arc::new(panel)));
        let host = format!("Host: {address}");
        let post = |action: &str| {
            format!(
                "POST /api/v1/worker/{action} HTTP/1.1\r\n{host}\r\nContent-Type: application/json"
            )
        };

        let state = ask(
            address,
            &format!("GET /api/v1/worker HTTP/1.1\r\n{host}"),
            "",
        )
        .await;
        assert!(
            state.starts_with("HTTP/1.1 200") && state.contains("\"node_name\":\"pc\""),
            "{state}"
        );
        let elsewhere = ask(
            address,
            "GET /api/v1/worker HTTP/1.1\r\nHost: evil.example",
            "",
        )
        .await;
        assert!(elsewhere.starts_with("HTTP/1.1 403"), "{elsewhere}");
        // A form from another site can post, but not JSON, nor with its Origin.
        let form = ask(
            address,
            &format!("POST /api/v1/worker/pause HTTP/1.1\r\n{host}\r\nContent-Type: text/plain"),
            "{}",
        )
        .await;
        assert!(form.starts_with("HTTP/1.1 403"), "{form}");
        let origin = ask(
            address,
            &format!("{}\r\nOrigin: http://evil.example", post("pause")),
            "{}",
        )
        .await;
        assert!(origin.starts_with("HTTP/1.1 403"), "{origin}");
        assert!(!data_dir.path().join(crate::PAUSE_MARK).exists());

        let paused = ask(address, &post("pause"), "{}").await;
        assert!(paused.starts_with("HTTP/1.1 200"), "{paused}");
        assert!(data_dir.path().join(crate::PAUSE_MARK).exists());
        ask(address, &post("resume"), "").await;
        assert!(!data_dir.path().join(crate::PAUSE_MARK).exists());

        // One value per line of the budget file: a line break is refused.
        for body in [
            r#"{"cpus":"1\npids=1"}"#,
            r#"{}"#,
            r#"{"cpus":"x"}"#,
            r#"{"other":"1"}"#,
        ] {
            let refused = ask(address, &post("budget"), body).await;
            assert!(refused.starts_with("HTTP/1.1 400"), "{body}: {refused}");
        }
        assert_eq!(limits::read_budget_file(data_dir.path()), "");
        let set = ask(address, &post("budget"), r#"{"cpus":"1.5","pids":"64"}"#).await;
        assert!(set.starts_with("HTTP/1.1 200"), "{set}");
        assert_eq!(
            limits::read_budget_file(data_dir.path()),
            "cpus=1.5\npids=64\n"
        );
        ask(address, &post("budget-reset"), "").await;
        assert_eq!(limits::read_budget_file(data_dir.path()), "");
        // Aplicaciones: off by default, and only its own menu's ids marked.
        for (action, share) in [
            ("apps-see", crate::apps::Share::See),
            ("apps-use", crate::apps::Share::Use),
            ("apps-off", crate::apps::Share::Off),
        ] {
            ask(address, &post(action), "").await;
            assert_eq!(crate::apps::share(data_dir.path()), share);
        }
        for body in [r#"{"id":"brave"}"#, r#"{"id":"../x"}"#, r#"{}"#] {
            let refused = ask(address, &post("room"), body).await;
            assert!(refused.starts_with("HTTP/1.1 400"), "{body}: {refused}");
        }
        let marked = ask(address, &post("room"), r#"{"id":"steam"}"#).await;
        assert!(marked.starts_with("HTTP/1.1 200"), "{marked}");
        for action in ["prefer", "ahead", "shaders"] {
            ask(address, &post(action), r#"{"id":"steam"}"#).await;
        }
        let chosen = || crate::apps::Chosen::read(data_dir.path());
        let all = chosen();
        for ids in [all.room, all.prefer, all.ahead, all.shaders] {
            assert_eq!(ids, ["steam"]);
        }
        let state = ask(
            address,
            &format!("GET /api/v1/worker HTTP/1.1\r\n{host}"),
            "",
        )
        .await;
        assert!(state.contains(r#""room":true"#), "{state}");
        ask(address, &post("unroom"), r#"{"id":"steam"}"#).await;
        assert_eq!(chosen().followed(), ["steam"], "each one on its own");
        ask(address, &post("unprefer"), r#"{"id":"steam"}"#).await;
        ask(address, &post("unahead"), r#"{"id":"steam"}"#).await;
        assert!(chosen().followed().is_empty());
        // What it helps with: only the known ones; nothing here says it helps.
        assert!(state.contains(r#""id":"blender""#), "{state}");
        assert!(!state.contains(r#""live":true"#), "{state}");
        let refused = ask(address, &post("help"), r#"{"id":"mining"}"#).await;
        assert!(refused.starts_with("HTTP/1.1 400"), "{refused}");
        let unknown = ask(address, &post("shutdown"), "").await;
        assert!(unknown.starts_with("HTTP/1.1 400"), "{unknown}");
    }

    #[test]
    fn a_pairing_code_is_never_shown() {
        let args = [
            "fusion",
            "worker",
            "join",
            "--code",
            "ABCD-1234",
            "--code=XY",
            "--name",
            "pc",
        ]
        .map(String::from);
        assert_eq!(
            shown_args(args),
            [
                "fusion",
                "worker",
                "join",
                "--code",
                "…",
                "--code=…",
                "--name",
                "pc"
            ]
        );
    }
    /// Phase 7: its owner sees the sheets of `types.d` in the panel and
    /// authorises them there, without a terminal on this machine.
    #[tokio::test]
    async fn the_panel_lists_the_sheets_and_authorises_only_one_that_is_there() {
        const SHEET: &str = r#"{
            "format": 1, "name": "copy", "idempotent": true,
            "version": { "args": ["--version"], "line_starts": "ls " },
            "params": [{ "name": "file", "kind": "input" }],
            "command": ["{in}/{file}", "{out}/{file}.x"],
            "outputs": { "files": 1 }, "split": { "by": "none" }, "collect": { "as": "folder" }
        }"#;
        let data_dir = tempfile::tempdir().unwrap();
        let dir = data_dir.path().join(crate::types_d::DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let sheet = dir.join("copy.json");
        std::fs::write(&sheet, SHEET).unwrap();
        std::fs::set_permissions(&sheet, std::fs::Permissions::from_mode(0o600)).unwrap();
        let authorisation = dir.join("copy.local.json");

        let listener = bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, Arc::new(panel_of(data_dir.path()))));
        let host = format!("Host: {address}");
        let post = |action: &str| {
            format!(
                "POST /api/v1/worker/{action} HTTP/1.1\r\n{host}\r\nContent-Type: application/json"
            )
        };

        // It is listed, as a sheet this machine has not authorised.
        let listed = ask(
            address,
            &format!("GET /api/v1/worker/types HTTP/1.1\r\n{host}"),
            "",
        )
        .await;
        assert!(listed.starts_with("HTTP/1.1 200"), "{listed}");
        assert!(
            listed.contains(r#""name":"copy""#)
                && listed.contains(r#""sheet":true"#)
                && listed.contains(r#""authorised":false"#),
            "{listed}"
        );

        // Only a sheet of that folder (e_request), and only a program, which
        // is refused for what it is and not as an unknown sheet.
        for (action, body, unknown) in [
            ("type-look", r#"{"id":"nope","program":"/bin/ls"}"#, true),
            (
                "type-allow",
                r#"{"id":"../copy","program":"/bin/ls"}"#,
                true,
            ),
            ("type-remove", r#"{"id":"../copy"}"#, true),
            // An interpreter runs whatever its argument says: never a sheet's.
            ("type-look", r#"{"id":"copy","program":"/bin/sh"}"#, false),
            // Not the absolute path of a program here.
            ("type-look", r#"{"id":"copy","program":"ls"}"#, false),
        ] {
            let refused = ask(address, &post(action), body).await;
            assert!(refused.starts_with("HTTP/1.1 400"), "{body}: {refused}");
            assert_eq!(
                refused.contains(r#"{"error":"e_request"}"#),
                unknown,
                "{body}: {refused}"
            );
        }
        assert!(sheet.exists() && !authorisation.exists());

        // The whole thing, where the sandbox works (it runs the program).
        let allowed = ask(
            address,
            &post("type-allow"),
            r#"{"id":"copy","program":"/bin/ls"}"#,
        )
        .await;
        // Busybox's ls (Alpine) has no --version: the sheet cannot be read.
        let gnu_ls = std::process::Command::new("/bin/ls")
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success());
        if crate::sandbox::probe().is_err() || !gnu_ls {
            assert!(allowed.starts_with("HTTP/1.1 400"), "{allowed}");
            assert!(!authorisation.exists(), "authorised without a sandbox");
            eprintln!("skipped the rest: needs bubblewrap and GNU ls");
            return;
        }
        assert!(allowed.starts_with("HTTP/1.1 200"), "{allowed}");
        assert!(authorisation.exists());
        let gone = ask(address, &post("type-remove"), r#"{"id":"copy"}"#).await;
        assert!(gone.starts_with("HTTP/1.1 200"), "{gone}");
        assert!(!sheet.exists() && !authorisation.exists());
    }
}
