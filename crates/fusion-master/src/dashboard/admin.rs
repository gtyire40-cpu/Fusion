//! The dashboard's «Manage machines» screen: pairing codes, requests,
//! drain, builds, revoke and forget, nicknames and notes, and a log of what
//! was done from the page. Each action calls what the CLI calls.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{BENCHMARK_TYPE, Dashboard};
use crate::code_pairing;

/// Entries the log keeps, and codes the history shows.
const LOG_KEPT: i64 = 500;
const LOG_SHOWN: i64 = 60;
const CODES_SHOWN: i64 = 10;
/// Jobs the Jobs tab lists, newest first.
const JOBS_SHOWN: i64 = 60;
/// How long the search for Masters on the network listens.
const DISCOVER_FOR: Duration = Duration::from_secs(3);
const ALIAS_MAX: usize = 64;
const NOTE_MAX: usize = 500;
/// The Worker's default port for pairing codes (`worker join --code-port`).
const DEFAULT_CODE_PORT: u16 = 50054;

pub(crate) fn ensure_schema(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS node_notes (
             node_id TEXT PRIMARY KEY NOT NULL,
             alias TEXT NOT NULL DEFAULT '',
             note TEXT NOT NULL DEFAULT ''
         );
         CREATE TABLE IF NOT EXISTS admin_log (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             ms INTEGER NOT NULL,
             action TEXT NOT NULL,
             node_id TEXT,
             node_name TEXT,
             detail TEXT NOT NULL DEFAULT ''
         );",
    )
}

/// Notes in the log that `node_id` was left out of compiling for a wrong
/// object of `unit`.
pub(crate) fn log_left_out(data_dir: &std::path::Path, node_id: &str, unit: &str) {
    let noted = crate::open_database(data_dir).and_then(|connection| {
        let name: String = connection.query_row(
            "SELECT node_name FROM nodes WHERE node_id = ?1",
            [node_id],
            |row| row.get(0),
        )?;
        let unit: String = unit.chars().take(200).collect();
        log(&connection, "compile-out", Some((node_id, &name)), &unit)
    });
    // Without the dashboard there is no log: the Master's output says it.
    let _ = noted;
}

fn log(
    connection: &Connection,
    action: &str,
    node: Option<(&str, &str)>,
    detail: &str,
) -> Result<()> {
    connection.execute(
        "INSERT INTO admin_log (ms, action, node_id, node_name, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            crate::now_unix_ms()?,
            action,
            node.map(|n| n.0),
            node.map(|n| n.1),
            detail
        ],
    )?;
    connection.execute(
        "DELETE FROM admin_log WHERE id <= (SELECT MAX(id) FROM admin_log) - ?1",
        [LOG_KEPT],
    )?;
    Ok(())
}

/// What the page sends with an action; each action reads what it needs.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Asked {
    node: String,
    on: bool,
    ttl_secs: u64,
    approval: bool,
    confirm: String,
    backup: bool,
    alias: String,
    note: String,
    /// A job's ID (cancel, retry).
    job: String,
    // A new job, as `fusion job submit` takes it (0 and empty: the default).
    #[serde(rename = "type")]
    job_type: String,
    args: Vec<String>,
    timeout_secs: u64,
    priority: i64,
    retries: u32,
    retry_on: Vec<String>,
    cpu_millicores: u32,
    memory_mib: u64,
    /// `--cpus auto --memory auto`.
    auto_limits: bool,
    min_cpus: u32,
    min_memory_mib: u64,
    /// Which cache to clear: shared or local.
    which: String,
    /// A compiler to package, and a package to remove.
    compiler: String,
    id: String,
    /// Only the diagnosis of an application (app-check).
    only_seen: bool,
    /// What to use for it (app-use).
    key: String,
    // A render: its .blend, its frames (empty: the scene's) and its folder.
    scene: String,
    frames: String,
    out: String,
    // A sheet launched (id: its SHA-256): its values by name, and numbers
    // per piece (0: as --per auto).
    values: std::collections::BTreeMap<String, String>,
    per: u64,
}

const MIB: u64 = 1024 * 1024;
/// Arguments a job from the page may carry.
const MAX_ARGS: usize = 64;

/// A nickname or note may hold any text but control characters.
fn clean(text: &str, max: usize, what: &str) -> Result<String> {
    let text = text.trim();
    if text.chars().count() > max || text.chars().any(char::is_control) {
        bail!("e_{what}");
    }
    Ok(text.to_owned())
}

impl Dashboard {
    /// `GET /api/v1/admin`.
    pub(super) fn admin(&self) -> Result<Value> {
        let connection = crate::open_database(&self.data_dir)?;
        let now = crate::now_unix_ms()?;

        // The newest code, its state brought up to date.
        let latest: Option<i64> =
            connection.query_row("SELECT MAX(id) FROM pairing_codes", [], |row| row.get(0))?;
        if let Some(id) = latest {
            code_pairing::code_state(&connection, id, now)?;
        }
        let mut codes = connection.prepare(
            "SELECT id, code, created_ms, expires_ms, attempts_left, require_approval, state,
                    node_id, node_name
             FROM pairing_codes ORDER BY id DESC LIMIT ?1",
        )?;
        let codes = codes
            .query_map([CODES_SHOWN], |row| {
                let state: String = row.get(6)?;
                let code: String = row.get(1)?;
                Ok(json!({
                    "id": row.get::<_, i64>(0)?,
                    // Only the code that still works is shown.
                    "code": (state == "active").then(|| fusion_network::code_pairing::format_code(&code)),
                    "created_ms": row.get::<_, i64>(2)?,
                    "expires_ms": row.get::<_, i64>(3)?,
                    "attempts_left": row.get::<_, i64>(4)?,
                    "approval": row.get::<_, bool>(5)?,
                    "state": state,
                    "node_id": row.get::<_, Option<String>>(7)?,
                    "node_name": row.get::<_, Option<String>>(8)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let named = |sql: &str| -> Result<Vec<Value>> {
            let mut statement = connection.prepare(sql)?;
            let rows = statement.query_map([], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "name": row.get::<_, String>(1)?,
                }))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let pending = named(
            "SELECT node_id, node_name FROM pairing_requests WHERE state = 1 ORDER BY node_name",
        )?;
        // Forgotten: its records are gone, only the refusal is kept.
        let mut revoked = connection.prepare(
            "SELECT node_id, node_name, revoked_ms,
                    NOT EXISTS (SELECT 1 FROM nodes n WHERE n.node_id = r.node_id)
                    AND NOT EXISTS (SELECT 1 FROM pairing_requests p WHERE p.node_id = r.node_id)
             FROM revoked_nodes r ORDER BY revoked_ms DESC",
        )?;
        let revoked = revoked
            .query_map([], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "name": row.get::<_, String>(1)?,
                    "ms": row.get::<_, i64>(2)?,
                    "forgotten": row.get::<_, bool>(3)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut extra = connection.prepare(
            "SELECT nodes.software_version, node_notes.note,
                    EXISTS (SELECT 1 FROM build_permissions b WHERE b.node_id = nodes.node_id)
             FROM nodes LEFT JOIN node_notes USING (node_id) WHERE nodes.node_id = ?1",
        )?;
        let mut nodes = Vec::new();
        for node in self.nodes(&connection, now)? {
            if node.state == "revoked" {
                continue;
            }
            let (version, note, may_build): (Option<String>, Option<String>, bool) = extra
                .query_row([&node.id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?;
            let features = (node.state == "online")
                .then(|| self.hub.features(&node.id))
                .flatten();
            let jobs = features
                .as_ref()
                .and_then(|features| features.jobs.as_ref());
            nodes.push(json!({
                "id": node.id,
                "name": node.name,
                "alias": node.alias,
                "note": note.unwrap_or_default(),
                "state": node.state,
                "paused": node.paused,
                "drained": node.drained,
                "wrong_objects": node.wrong_objects,
                "last_seen_ms": node.last_seen_ms,
                "protocol": node.protocol,
                "version": version,
                "may_build": may_build,
                "jobs_running": node.jobs_running,
                "diag": features.as_ref().map(|features| json!({
                    "compile": features.compile.available,
                    "compile_reason": features.compile.unavailable_reason,
                    "slots": features.compile.slots,
                    "arch": features.compile.arch,
                    "jobs": jobs.is_some(),
                    "freeze": jobs.is_some_and(|jobs| jobs.can_freeze),
                    "master_budget": jobs.is_some_and(|jobs| jobs.master_budget),
                    "test": jobs.is_some_and(|jobs| jobs.types.iter().any(|info| info.name == BENCHMARK_TYPE)),
                })),
            }));
        }

        let mut entries = connection.prepare(
            "SELECT ms, action, node_id, node_name, detail FROM admin_log ORDER BY id DESC LIMIT ?1",
        )?;
        let entries = entries
            .query_map([LOG_SHOWN], |row| {
                Ok(json!({
                    "ms": row.get::<_, i64>(0)?,
                    "action": row.get::<_, String>(1)?,
                    "node_id": row.get::<_, Option<String>>(2)?,
                    "node_name": row.get::<_, Option<String>>(3)?,
                    "detail": row.get::<_, String>(4)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let code_port = self
            .setup
            .ports
            .iter()
            .find(|(service, _)| *service == "code")
            .map(|(_, address)| address.port());
        let mut addresses: Vec<String> = fusion_discovery::local_ip_addresses()
            .unwrap_or_default()
            .into_iter()
            // Link-local IPv6 needs an interface name a command cannot guess.
            .filter(|ip| match ip {
                std::net::IpAddr::V4(ip) => !ip.is_loopback() && !ip.is_unspecified(),
                std::net::IpAddr::V6(ip) => {
                    !ip.is_loopback() && !ip.is_unspecified() && !ip.is_unicast_link_local()
                }
            })
            .map(|ip| ip.to_string())
            .collect();
        addresses.dedup();
        // Jobs, and the types each connected Worker runs.
        let mut jobs = connection.prepare(&format!(
            "SELECT jobs.job_id, jobs.job_type, jobs.node_id, nodes.node_name, jobs.state,
                    jobs.created_ms, jobs.finished_ms, jobs.message, jobs.priority
             FROM jobs LEFT JOIN nodes ON nodes.node_id = jobs.node_id
             ORDER BY (jobs.state = 'queued' OR jobs.state IN {}) DESC, jobs.created_ms DESC
             LIMIT ?1",
            crate::jobs::ACTIVE_STATES
        ))?;
        let jobs = jobs
            .query_map([JOBS_SHOWN], |row| {
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "type": row.get::<_, String>(1)?,
                    "node_id": row.get::<_, String>(2)?,
                    "node_name": row.get::<_, Option<String>>(3)?,
                    "state": row.get::<_, String>(4)?,
                    "created_ms": row.get::<_, i64>(5)?,
                    "finished_ms": row.get::<_, Option<i64>>(6)?,
                    "message": row.get::<_, Option<String>>(7)?,
                    "priority": row.get::<_, Option<i64>>(8)?.unwrap_or(0),
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut types: std::collections::BTreeMap<String, Value> =
            std::collections::BTreeMap::new();
        for node in &nodes {
            let (Some(id), "online") = (node["id"].as_str(), node["state"].as_str().unwrap_or(""))
            else {
                continue;
            };
            let Some(support) = self.hub.features(id).and_then(|features| features.jobs) else {
                continue;
            };
            for info in support.types {
                let entry = types.entry(info.name.clone()).or_insert_with(|| {
                    json!({ "name": info.name, "max_timeout_secs": 0, "not_idempotent": false, "nodes": [] })
                });
                entry["nodes"]
                    .as_array_mut()
                    .expect("array")
                    .push(node["id"].clone());
                // The strictest of the Workers that run it.
                if info.not_idempotent {
                    entry["not_idempotent"] = json!(true);
                }
                let known = entry["max_timeout_secs"].as_u64().unwrap_or(0);
                if info.max_timeout_secs > 0 && (known == 0 || info.max_timeout_secs < known) {
                    entry["max_timeout_secs"] = json!(info.max_timeout_secs);
                }
            }
        }

        let toolchains =
            fusion_build::toolchain::list_stored(&crate::build::toolchain_dir(&self.data_dir))
                .unwrap_or_default()
                .into_iter()
                .map(|(id, manifest)| {
                    let bytes = std::fs::metadata(
                        crate::build::toolchain_dir(&self.data_dir).join(format!("{id}.ftc")),
                    )
                    .map_or(0, |meta| meta.len());
                    json!({
                        "id": id, "version": manifest.version, "arch": manifest.arch,
                        "driver": manifest.driver, "bytes": bytes,
                    })
                })
                .collect::<Vec<_>>();

        Ok(json!({
            "now_ms": now,
            "jobs": jobs,
            "job_types": types.into_values().collect::<Vec<_>>(),
            "retry_causes": crate::jobs::RETRY_CAUSES,
            "toolchains": toolchains,
            "backups": super::backups(&self.data_dir).into_iter()
                .map(|(ms, name, bytes)| json!({ "name": name, "ms": ms, "bytes": bytes }))
                .collect::<Vec<_>>(),
            "backups_dir": crate::backup::backups_dir(&self.data_dir).display().to_string(),
            "data_dir": self.data_dir.display().to_string(),
            "master": {
                "version": fusion_network::protocol::SOFTWARE_VERSION,
                "addresses": addresses,
                "mdns": self.setup.announcing,
                "code_port": code_port.filter(|port| *port != DEFAULT_CODE_PORT),
            },
            "codes": codes,
            "pending": pending,
            "nodes": nodes,
            "revoked": revoked,
            "log": entries,
        }))
    }

    /// `GET /api/v1/admin/caches`: what each cache holds (lists every
    /// entry, so the page asks for it now and then, not on every refresh).
    pub(super) fn caches(&self) -> Result<Value> {
        let shared = self.cache.stats();
        let local = fusion_build::cache::Cache::default_root().ok().map(|root| {
            let usage = fusion_build::cache::Cache::open(root.clone()).usage().ok();
            json!({
                "path": root.display().to_string(),
                "entries": usage.as_ref().map(|usage| usage.entries),
                "bytes": usage.as_ref().map(|usage| usage.bytes),
            })
        });
        Ok(json!({
            "shared": {
                "path": self.data_dir.join("shared-cache").display().to_string(),
                "entries": shared.map(|stats| stats.0),
                "bytes": shared.map(|stats| stats.1),
                "hits": self.cache.hits(),
            },
            "local": local,
        }))
    }

    /// `POST /api/v1/admin/<action>`: what was done, for the page's note.
    pub(super) fn admin_act(&self, action: &str, asked: &Asked) -> Result<Value> {
        let connection = crate::open_database(&self.data_dir)?;
        let data_dir = &self.data_dir;
        let node = asked.node.as_str();
        // Revoke and forget remove a machine: its exact name, typed, says so.
        let confirmed = |name: &str| -> Result<()> {
            if asked.confirm.trim() != name {
                bail!("e_confirm");
            }
            Ok(())
        };
        let backup = |label: &str| -> Result<Option<String>> {
            if !asked.backup {
                return Ok(None);
            }
            let copy = crate::backup::make(data_dir, &format!("panel-{label}-"))?;
            Ok(copy
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()))
        };
        let answer = match action {
            "code" => {
                let ttl = Duration::from_secs(asked.ttl_secs);
                if !(30..=3600).contains(&asked.ttl_secs) {
                    bail!("e_ttl");
                }
                let (_, _) = code_pairing::create_code(
                    &connection,
                    ttl,
                    asked.approval,
                    crate::now_unix_ms()?,
                )?;
                let minutes = asked.ttl_secs.div_ceil(60);
                log(&connection, "code", None, &format!("{minutes} min"))?;
                json!({ "ok": true })
            }
            "code-cancel" => {
                let cancelled = connection.execute(
                    "UPDATE pairing_codes SET state = 'cancelled' WHERE state = 'active'",
                    [],
                )?;
                if cancelled > 0 {
                    log(&connection, "code-cancel", None, "")?;
                }
                json!({ "ok": true })
            }
            "approve" | "reject" => {
                let name: String = connection
                    .query_row(
                        "SELECT node_name FROM pairing_requests WHERE node_id = ?1 AND state = 1",
                        [node],
                        |row| row.get(0),
                    )
                    .optional()?
                    .context("e_not_found")?;
                if action == "approve" {
                    crate::approve_request(data_dir, node)?;
                } else {
                    crate::reject_request(data_dir, node)?;
                }
                log(&connection, action, Some((node, &name)), "")?;
                json!({ "ok": true })
            }
            "drain" => {
                let (id, name, running) = crate::drain_node(data_dir, node, asked.on)?;
                log(
                    &connection,
                    if asked.on { "drain" } else { "undrain" },
                    Some((&id, &name)),
                    "",
                )?;
                json!({ "ok": true, "running": running })
            }
            "compile-in" => {
                let (id, name) = crate::jobs::resolve_node(&connection, node)?;
                if crate::set_wrong_objects(&connection, &id, false)? {
                    log(&connection, "compile-in", Some((&id, &name)), "")?;
                }
                json!({ "ok": true })
            }
            "drain-all" => {
                let changed = connection.execute(
                    "UPDATE nodes SET drained = ?1 WHERE drained != ?1
                       AND node_id NOT IN (SELECT node_id FROM revoked_nodes)",
                    [asked.on],
                )?;
                log(
                    &connection,
                    if asked.on { "drain-all" } else { "undrain-all" },
                    None,
                    &changed.to_string(),
                )?;
                json!({ "ok": true, "changed": changed })
            }
            "build" => {
                let (id, name, changed) =
                    crate::build::change_build_permission(data_dir, node, asked.on)?;
                if changed {
                    log(
                        &connection,
                        if asked.on {
                            "build-allow"
                        } else {
                            "build-deny"
                        },
                        Some((&id, &name)),
                        "",
                    )?;
                }
                json!({ "ok": true })
            }
            "revoke" => {
                let (id, name) = crate::jobs::resolve_node(&connection, node)?;
                confirmed(&name)?;
                let copy = backup("revoke")?;
                let (id, name, cancelled) = crate::revoke_known(data_dir, &id)?;
                log(
                    &connection,
                    "revoke",
                    Some((&id, &name)),
                    &cancelled.unwrap_or(0).to_string(),
                )?;
                json!({ "ok": true, "cancelled": cancelled, "backup": copy })
            }
            "forget" => {
                let name: String = connection
                    .query_row(
                        "SELECT node_name FROM revoked_nodes WHERE node_id = ?1",
                        [node],
                        |row| row.get(0),
                    )
                    .optional()?
                    .context("e_not_found")?;
                confirmed(&name)?;
                let copy = backup("forget")?;
                crate::forget(data_dir, node)?;
                log(&connection, "forget", Some((node, &name)), "")?;
                json!({ "ok": true, "backup": copy })
            }
            "note" => {
                let (id, name) = crate::jobs::resolve_node(&connection, node)?;
                let alias = clean(&asked.alias, ALIAS_MAX, "alias")?;
                let note = clean(&asked.note, NOTE_MAX, "note")?;
                if alias.is_empty() && note.is_empty() {
                    connection.execute("DELETE FROM node_notes WHERE node_id = ?1", [&id])?;
                } else {
                    connection.execute(
                        "INSERT INTO node_notes (node_id, alias, note) VALUES (?1, ?2, ?3)
                         ON CONFLICT (node_id) DO UPDATE SET alias = excluded.alias, note = excluded.note",
                        params![id, alias, note],
                    )?;
                }
                log(&connection, "note", Some((&id, &name)), &alias)?;
                json!({ "ok": true })
            }
            "backup" => {
                let copy = crate::backup::make(data_dir, "panel-")?;
                let file = copy
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned());
                log(&connection, "backup", None, file.as_deref().unwrap_or(""))?;
                json!({ "ok": true, "backup": file })
            }
            "benchmark" => {
                let (id, name) = crate::jobs::resolve_node(&connection, node)?;
                let answer = self.start_benchmarks(Some(&id))?;
                if answer["started"].as_array().is_none_or(Vec::is_empty) {
                    bail!("e_no_test");
                }
                log(&connection, "benchmark", Some((&id, &name)), "")?;
                answer
            }
            "job-submit" => {
                if asked.args.len() > MAX_ARGS {
                    bail!("e_args");
                }
                let mib = |value: u64| (value > 0).then(|| value.saturating_mul(MIB));
                let chosen = (!node.is_empty()).then(|| node.to_owned());
                let (id, name) = crate::jobs::queue_job(
                    data_dir,
                    crate::jobs::SubmitOptions {
                        files: Vec::new(),
                        type_version: None,
                        network: None,
                        useful_for_secs: None,
                        not_before_ms: None,
                        node: chosen,
                        job_type: asked.job_type.trim().to_owned(),
                        args: asked.args.clone(),
                        timeout_secs: (asked.timeout_secs > 0).then_some(asked.timeout_secs),
                        retries: asked.retries,
                        retry_on: asked.retry_on.clone(),
                        priority: asked.priority,
                        memory_max_bytes: mib(asked.memory_mib),
                        cpu_millicores: (asked.cpu_millicores > 0).then_some(asked.cpu_millicores),
                        auto_memory: asked.auto_limits,
                        auto_cpu: asked.auto_limits,
                        pids_max: None,
                        min_cpus: (asked.min_cpus > 0).then_some(asked.min_cpus),
                        min_memory_bytes: mib(asked.min_memory_mib),
                        architectures: Vec::new(),
                    },
                )?;
                let target = (!name.is_empty()).then_some((node, name.as_str()));
                log(&connection, "job-submit", target, &asked.job_type)?;
                json!({ "ok": true, "job": id })
            }
            "job-cancel" | "job-retry" => {
                let id = if action == "job-cancel" {
                    crate::jobs::cancel(data_dir, &asked.job)?.0
                } else {
                    crate::jobs::retry(data_dir, &asked.job)?
                };
                let job_type: String = connection.query_row(
                    "SELECT job_type FROM jobs WHERE job_id = ?1",
                    [&id],
                    |row| row.get(0),
                )?;
                log(
                    &connection,
                    action,
                    None,
                    &format!("{job_type} {}", &id[..8.min(id.len())]),
                )?;
                json!({ "ok": true, "job": id })
            }
            "app-check" => {
                let answer = self.start_check(&asked.id, &asked.node, asked.only_seen)?;
                log(&connection, "app-check", None, &asked.id)?;
                answer
            }
            "app-look" => self.look_app(&asked.id, &asked.node)?,
            "app-use" => {
                let answer = self.use_for_app(&asked.id, &asked.node, &asked.key, asked.on)?;
                let did = format!("{} {} {}", asked.id, asked.key, asked.on);
                let name: Option<String> = connection
                    .query_row(
                        "SELECT node_name FROM nodes WHERE node_id = ?1",
                        [&asked.node],
                        |row| row.get(0),
                    )
                    .optional()?;
                let node = name.as_deref().map(|name| (asked.node.as_str(), name));
                log(&connection, action, node, &did)?;
                answer
            }
            "app-check-stop" => self.stop_check(),
            "app-check-enough" => self.enough(),
            "app-render" => {
                let answer = self.start_render(&asked.scene, &asked.frames, &asked.out)?;
                log(&connection, "app-render", None, &asked.scene)?;
                answer
            }
            "app-render-stop" => self.stop_render(),
            "accelerate" => {
                let answer = super::accelerate::set(data_dir, &asked.id, asked.on)?;
                log(
                    &connection,
                    action,
                    None,
                    &format!("{} {}", asked.id, asked.on),
                )?;
                answer
            }
            "app-sheet" => {
                let answer = self.start_sheet(&asked.id, &asked.values, asked.per, &asked.out)?;
                log(&connection, "app-sheet", None, &asked.id)?;
                answer
            }
            "app-sheet-stop" => self.stop_sheet(),
            "cache-clear" => {
                match asked.which.as_str() {
                    "shared" => self.cache.clear().map_err(anyhow::Error::msg)?,
                    "local" => fusion_build::cache::Cache::open(
                        fusion_build::cache::Cache::default_root()?,
                    )
                    .clear()?,
                    _ => bail!("e_request"),
                }
                *self.cache_usage.lock().expect("cache usage lock") = None;
                log(&connection, "cache-clear", None, &asked.which)?;
                json!({ "ok": true })
            }
            "toolchain-pack" => {
                let compiler = if asked.compiler.trim().is_empty() {
                    "gcc"
                } else {
                    asked.compiler.trim()
                };
                let path = fusion_build::compiler::resolve(std::ffi::OsStr::new(compiler))?;
                let package = fusion_build::toolchain::pack(&path)?;
                fusion_build::toolchain::store(&package, &crate::build::toolchain_dir(data_dir))?;
                let detail = format!("GCC {} {}", package.manifest.version, package.manifest.arch);
                log(&connection, "toolchain-pack", None, &detail)?;
                json!({ "ok": true, "id": package.id, "detail": detail })
            }
            "toolchain-remove" => {
                if !fusion_build::toolchain::is_package_id(&asked.id) {
                    bail!("e_not_found");
                }
                let dir = crate::build::toolchain_dir(data_dir);
                let package = dir.join(format!("{}.ftc", asked.id));
                if !package.exists() {
                    bail!("e_not_found");
                }
                std::fs::remove_file(&package)?;
                let _ = std::fs::remove_file(dir.join(format!("{}.json", asked.id)));
                log(&connection, "toolchain-remove", None, &asked.id[..12])?;
                json!({ "ok": true })
            }
            "discover" => {
                let fingerprint = self.setup.fingerprint.replace(':', "");
                let masters = fusion_discovery::mdns::browse(DISCOVER_FOR, None)?
                    .into_iter()
                    .map(|master| {
                        json!({
                            "instance": master.instance,
                            "this": master.matches_ca(&fingerprint),
                            "ca_prefix": master.ca_prefix,
                            "node_port": master.node_port,
                            "code_port": master.pairing_port,
                            "addresses": master.addresses.iter().map(ToString::to_string).collect::<Vec<_>>(),
                        })
                    })
                    .collect::<Vec<_>>();
                json!({ "ok": true, "masters": masters })
            }
            _ => bail!("e_not_found"),
        };
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nickname_or_note_refuses_control_characters_and_length() {
        assert_eq!(clean("  T410  ", ALIAS_MAX, "alias").unwrap(), "T410");
        assert!(clean("a\u{1b}[31m", ALIAS_MAX, "alias").is_err());
        assert!(clean(&"x".repeat(ALIAS_MAX + 1), ALIAS_MAX, "alias").is_err());
        assert!(clean(&"ñ".repeat(ALIAS_MAX), ALIAS_MAX, "alias").is_ok());
    }

    #[test]
    fn the_log_keeps_only_its_newest_entries() {
        let connection = Connection::open_in_memory().unwrap();
        ensure_schema(&connection).unwrap();
        for _ in 0..LOG_KEPT + 5 {
            log(&connection, "backup", None, "").unwrap();
        }
        let count: i64 = connection
            .query_row("SELECT COUNT(*) FROM admin_log", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, LOG_KEPT);
    }
}
