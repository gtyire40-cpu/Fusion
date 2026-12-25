//! The dashboard's «Applications» section (Aplicaciones A and B): what the
//! menu of each machine has, only where its owner shares it; the job types
//! set by hand; and the library of what passed a real check (`app_checks`).
//! Read only.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::Result;
use fusion_proto::v1::{AppList, DetectedApp};
use serde_json::{Map, Value, json};

use super::{BENCHMARK_TYPE, Dashboard};
use crate::jobs::{RAN, truncate};

/// An application Fusion knows: its key, its name, what Fusion does for it
/// (splits its work or helps what it starts), its desktop ids and its job
/// type. Kept here, not taken from the data sheets (7b): a sheet names no
/// application and no desktop id, none comes with Fusion, and the Master only
/// gets its SHA-256. A type is the application its owner set it up as.
struct Known {
    key: &'static str,
    name: &'static str,
    answer: &'static str,
    desktop: &'static [&'static str],
    job_type: Option<&'static str>,
}

const KNOWN: &[Known] = &[
    Known {
        key: "blender",
        name: "Blender",
        answer: "splits",
        desktop: &["blender", "org.blender.Blender"],
        job_type: Some(fusion_build::blender::RENDER_TYPE),
    },
    Known {
        key: "mpi",
        name: "MPI",
        answer: "splits",
        desktop: &[],
        job_type: Some("mpi"),
    },
    Known {
        key: "vscode",
        name: "VS Code",
        answer: "helps",
        desktop: &[
            "code",
            "code-oss",
            "codium",
            "visual-studio-code",
            "com.visualstudio.code",
            "com.vscodium.codium",
        ],
        job_type: None,
    },
];

/// Whether `id` is one of the library's own, by its key or in a menu.
pub(super) fn is_known(id: &str) -> bool {
    KNOWN
        .iter()
        .any(|known| known.key == id || known.desktop.contains(&id))
}

/// The key of the library's application that has `id` in a menu.
pub(super) fn known_key(id: &str) -> Option<&'static str> {
    let known = KNOWN.iter().find(|known| known.desktop.contains(&id));
    known.map(|known| known.key)
}

/// What a paired Worker announces is not limited when it registers.
const MAX_GENERIC: usize = 100;
const MAX_NAME: usize = 128;
/// Per machine, as the Worker keeps them.
const MAX_APPS: usize = 1000;
const MAX_APP_NAME: usize = 80;
const CATEGORIES: [&str; 10] = [
    "game",
    "settings",
    "development",
    "graphics",
    "media",
    "network",
    "office",
    "science",
    "terminal",
    "other",
];

/// A heartbeat's list as the Master keeps it: nothing unless shared, ids
/// of the Worker's own rules, names without control characters, at most
/// [`MAX_APPS`]. The page writes them as text.
pub(crate) fn checked_apps(list: AppList) -> AppList {
    if !list.shared {
        return AppList::default();
    }
    let (usable, can_speed) = (list.usable, list.can_speed);
    let mut seen = HashSet::new();
    let apps = list
        .apps
        .into_iter()
        .filter_map(|app| {
            let id_ok = fusion_network::protocol::valid_app_id(&app.id);
            let name: String = app
                .name
                .chars()
                .filter(|&c| !fusion_network::protocol::invisible(c))
                .take(MAX_APP_NAME)
                .collect();
            let name = name.trim().to_owned();
            if !id_ok || name.is_empty() || !seen.insert(app.id.clone()) {
                return None;
            }
            let category = if CATEGORIES.contains(&app.category.as_str()) {
                app.category.clone()
            } else {
                "other".to_owned()
            };
            Some(DetectedApp {
                name,
                category,
                ..app
            })
        })
        .take(MAX_APPS)
        .collect();
    AppList {
        shared: true,
        usable,
        can_speed,
        apps,
    }
}

fn all_apps(lists: &[(String, AppList)]) -> impl Iterator<Item = (&str, &DetectedApp)> {
    lists
        .iter()
        .flat_map(|(node, list)| list.apps.iter().map(move |app| (node.as_str(), app)))
}

/// Schema 9: what passed a check, per application and machine: the last
/// good run (its version and when) and the last failure (when and why),
/// apart, so a failure never hides the last good run. Made once, with the
/// good runs of Blender and MPI already stored (RAN: run, not served from a
/// stored result); then [`note_app_check`] adds each one that ends.
/// Compiling waits for the check (part D): the Master never stored which
/// machine compiled what.
pub(crate) fn ensure_schema(connection: &rusqlite::Connection) -> Result<()> {
    super::check::ensure_schema(connection)?;
    let exists: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'app_checks')",
        [],
        |row| row.get(0),
    )?;
    if exists {
        return Ok(());
    }
    connection.execute_batch(
        "CREATE TABLE app_checks (
             app TEXT NOT NULL,
             node_id TEXT NOT NULL,
             version TEXT NOT NULL DEFAULT '',
             ok_ms INTEGER,
             failed_ms INTEGER,
             reason TEXT NOT NULL DEFAULT '',
             PRIMARY KEY (app, node_id)
         );",
    )?;
    // SQLite takes the version of the row with MAX(finished_ms).
    connection.execute(
        &format!(
            "INSERT INTO app_checks (app, node_id, version, ok_ms)
             SELECT CASE job_type WHEN 'mpi' THEN 'mpi' ELSE 'blender' END,
                    node_id, job_type_version, MAX(finished_ms)
             FROM (SELECT node_id, job_type, job_type_version, finished_ms FROM jobs
                   WHERE job_type IN (?1, 'mpi') AND state = 'completed'
                     AND finished_ms IS NOT NULL AND {RAN}
                   UNION ALL
                   -- When an MPI group's mpirun ends well, Fusion stops the
                   -- other members: cancelled, but each did its part.
                   SELECT node_id, job_type, job_type_version, finished_ms FROM jobs
                   WHERE run_id IS NOT NULL AND state = 'cancelled' AND job_type = 'mpi'
                     AND started_ms IS NOT NULL AND finished_ms IS NOT NULL
                     AND EXISTS (SELECT 1 FROM jobs AS main WHERE main.run_id = jobs.run_id
                                 AND main.member_name = 'main-0' AND main.state = 'completed'))
             WHERE COALESCE(job_type_version, '') <> ''
               AND node_id IN (SELECT node_id FROM nodes)
             GROUP BY 1, 2"
        ),
        [fusion_build::blender::RENDER_TYPE],
    )?;
    Ok(())
}

/// A job of Blender or MPI has just ended (in the transaction that closes
/// it): a good run that really ran is its machine's last good one, with its
/// version; a failure is its last failure, with its message. When an MPI
/// group's main-0 ends well, every member that started did its part.
pub(crate) fn note_app_check(
    connection: &rusqlite::Connection,
    job_id: &str,
    now: i64,
) -> Result<()> {
    use rusqlite::OptionalExtension;
    type Row = (
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        bool,
        String,
    );
    let row: Option<Row> = connection
        .query_row(
            &format!(
                "SELECT node_id, job_type, state, COALESCE(job_type_version, ''), run_id,
                        member_name, {RAN}, COALESCE(message, '')
                 FROM jobs WHERE job_id = ?1"
            ),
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
        )
        .optional()?;
    let Some((node, job_type, state, version, run, member, ran, message)) = row else {
        return Ok(());
    };
    let app = match job_type.as_str() {
        fusion_build::blender::RENDER_TYPE => "blender",
        "mpi" => "mpi",
        _ => return Ok(()),
    };
    if !ran {
        return Ok(());
    }
    match state.as_str() {
        "completed" => {
            let mut good = vec![(node, version)];
            if let (Some(run), Some("main-0")) = (&run, member.as_deref()) {
                good = connection
                    .prepare_cached(
                        "SELECT node_id, COALESCE(job_type_version, '') FROM jobs
                         WHERE run_id = ?1 AND job_type = 'mpi'
                           AND (started_ms IS NOT NULL OR job_id = ?2)",
                    )?
                    .query_map([run, job_id], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?;
            }
            // «Checked» needs a version.
            for (node, version) in good.into_iter().filter(|(_, version)| !version.is_empty()) {
                connection.execute(
                    "INSERT INTO app_checks (app, node_id, version, ok_ms) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (app, node_id) DO UPDATE
                     SET version = excluded.version, ok_ms = excluded.ok_ms",
                    rusqlite::params![app, node, version, now],
                )?;
            }
        }
        "failed" | "timed_out" | "oom_killed" => {
            connection.execute(
                "INSERT INTO app_checks (app, node_id, failed_ms, reason) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (app, node_id) DO UPDATE
                 SET failed_ms = excluded.failed_ms, reason = excluded.reason",
                rusqlite::params![app, node, now, truncate(&message, 256)],
            )?;
        }
        _ => {}
    }
    Ok(())
}

/// One row of «Detected»: the same application on the machines that have it.
struct Detected {
    name: String,
    category: String,
    answer: &'static str,
    known: bool,
    nodes: Vec<String>,
    /// The machines that have it in their menu, not only as a job type (it
    /// can be opened and watched there), and what each one says of it.
    menu: HashMap<String, DetectedApp>,
}

impl Detected {
    fn add(&mut self, node: &str) {
        if !self.nodes.iter().any(|id| id == node) {
            self.nodes.push(node.to_owned());
        }
    }

    /// The name its checks have on that machine.
    fn key<'a>(&'a self, row: &'a str, node: &str) -> &'a str {
        let own = self.menu.get(node).filter(|_| !self.known);
        own.map_or(row, |app| &app.id)
    }
}

fn known_row(known: &Known) -> Detected {
    Detected {
        name: known.name.to_owned(),
        category: "other".to_owned(),
        answer: known.answer,
        known: true,
        nodes: Vec::new(),
        menu: HashMap::new(),
    }
}

/// The applications of these machines' menus, by row. The same one may have
/// another id elsewhere (a distribution's package, Flatpak, a game with or
/// without a menu entry): the same id or else the same name is one row, whose
/// id is the first of its ids.
fn menu_rows<'a>(
    lists: impl Iterator<Item = (&'a str, &'a DetectedApp)>,
) -> BTreeMap<String, Detected> {
    let mut rows: Vec<Detected> = Vec::new();
    let mut known_rows: BTreeMap<String, Detected> = BTreeMap::new();
    let mut by_id: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (node, app) in lists {
        let known = KNOWN
            .iter()
            .find(|known| known.desktop.contains(&app.id.as_str()));
        if let Some(known) = known {
            let row = known_rows
                .entry(known.key.to_owned())
                .or_insert_with(|| known_row(known));
            row.add(node);
            row.menu.entry(node.to_owned()).or_insert(app.clone());
            continue;
        }
        let name = app.name.to_lowercase();
        let at = [by_id.get(app.id.as_str()), by_name.get(&name)]
            .into_iter()
            .flatten()
            .flatten()
            .copied()
            .find(|at| !rows[*at].menu.contains_key(node));
        let at = at.unwrap_or_else(|| {
            rows.push(Detected {
                name: app.name.clone(),
                category: app.category.clone(),
                answer: "room",
                known: false,
                nodes: Vec::new(),
                menu: HashMap::new(),
            });
            rows.len() - 1
        });
        for list in [
            by_id.entry(&app.id).or_default(),
            by_name.entry(name).or_default(),
        ] {
            if !list.contains(&at) {
                list.push(at);
            }
        }
        rows[at].add(node);
        rows[at].menu.insert(node.to_owned(), app.clone());
    }
    for row in rows {
        let mut id = row.menu.values().map(|app| &app.id).min().cloned();
        while let Some(taken) = id.take_if(|id| known_rows.contains_key(id)) {
            id = Some(format!("{taken} 2"));
        }
        known_rows.insert(id.expect("a row has a machine"), row);
    }
    known_rows
}

impl Dashboard {
    /// The connected machines that have an application in their menu, each
    /// with what it says of it; and the id of its row. `app`: that id, or the
    /// one it has on some machine.
    pub(super) fn having(
        &self,
        connection: &rusqlite::Connection,
        app: &str,
    ) -> Result<(String, Vec<(super::NodeView, DetectedApp)>)> {
        let mut nodes = self.nodes(connection, crate::now_unix_ms()?)?;
        nodes.retain(|node| node.state == "online");
        let lists: Vec<(String, AppList)> = nodes
            .iter()
            .filter_map(|node| Some((node.id.clone(), self.hub.features(&node.id)?.apps?)))
            .collect();
        let mut rows = menu_rows(all_apps(&lists));
        let key = known_key(app).unwrap_or(app);
        let row = rows.remove_entry(key).or_else(|| {
            rows.into_iter()
                .find(|(_, row)| !row.known && row.menu.values().any(|one| one.id == app))
        });
        let Some((id, mut row)) = row else {
            anyhow::bail!("e_check_app");
        };
        let having = nodes
            .into_iter()
            .filter_map(|node| {
                let app = row.menu.remove(&node.id)?;
                Some((node, app))
            })
            .collect();
        Ok((id, having))
    }

    pub(super) fn apps(&self) -> Result<Value> {
        let connection = crate::open_database(&self.data_dir)?;
        let now = crate::now_unix_ms()?;
        // (app, node) → (version, last good, last failure, its reason).
        type Check = (String, Option<i64>, Option<i64>, String);
        let mut checks: HashMap<(String, String), Check> = HashMap::new();
        let mut statement = connection
            .prepare("SELECT app, node_id, version, ok_ms, failed_ms, reason FROM app_checks")?;
        for row in statement.query_map([], |row| {
            Ok((
                (row.get(0)?, row.get(1)?),
                (row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?),
            ))
        })? {
            let (key, check) = row?;
            checks.insert(key, check);
        }

        let mut nodes = Vec::new();
        let all = self.nodes(&connection, now)?;
        let lists: Vec<(String, AppList)> = all
            .iter()
            .filter(|node| node.state == "online")
            .filter_map(|node| Some((node.id.clone(), self.hub.features(&node.id)?.apps?)))
            .collect();
        let mut detected = menu_rows(all_apps(&lists));
        let mut manual: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut long_names = HashSet::new();
        // (app, node) → the version its type announces, while online.
        let mut announced: HashMap<(String, String), String> = HashMap::new();
        let mut online_ids = Vec::new();
        for node in all {
            if node.state == "revoked" {
                continue;
            }
            let online = node.state == "online";
            let features = online.then(|| self.hub.features(&node.id)).flatten();
            let sharing = match &features {
                None => "offline",
                Some(features) => match &features.apps {
                    Some(list) if list.shared => "shared",
                    Some(_) => "off",
                    None if features.protocol < fusion_network::protocol::ATTEMPTS => "old",
                    None => "waiting",
                },
            };
            if let Some(features) = &features {
                online_ids.push(node.id.clone());
                // VS Code compiles there with this Master's GCC.
                if features.compile.available {
                    let gcc = super::check::master_compiler().unwrap_or("gcc");
                    announced.insert(("vscode".to_owned(), node.id.clone()), gcc.to_owned());
                }
                for info in features.jobs.iter().flat_map(|jobs| &jobs.types) {
                    if info.name == BENCHMARK_TYPE {
                        continue;
                    }
                    if let Some(known) = KNOWN
                        .iter()
                        .find(|known| known.job_type == Some(info.name.as_str()))
                    {
                        announced.insert(
                            (known.key.to_owned(), node.id.clone()),
                            truncate(&info.version, 128),
                        );
                        detected
                            .entry(known.key.to_owned())
                            .or_insert_with(|| known_row(known))
                            .add(&node.id);
                    } else if info.name.chars().count() > MAX_NAME {
                        long_names.insert(info.name.clone());
                    } else {
                        let on = manual.entry(info.name.clone()).or_default();
                        if !on.contains(&node.id) {
                            on.push(node.id.clone());
                        }
                    }
                }
            }
            nodes.push(json!({
                "id": node.id,
                "name": node.name,
                "alias": node.alias,
                "state": node.state,
                "paused": node.paused,
                "drained": node.drained,
                "busy": node.busy,
                "apps": sharing,
                "usable": features.as_ref().and_then(|features| features.apps.as_ref())
                    .is_some_and(|list| list.usable),
                "here": features.as_ref().is_some_and(|features| crate::placement::same_machine(&features.compile.machine)),
            }));
        }

        // The library: what passed a check on at least one machine.
        let mut library = Vec::new();
        let mut status: HashMap<&str, &str> = HashMap::new();
        for known in KNOWN
            .iter()
            .filter(|known| known.job_type.is_some() || known.key == "vscode")
        {
            if !checks
                .iter()
                .any(|((app, _), check)| app == known.key && check.1.is_some())
            {
                continue;
            }
            let mut cells = Map::new();
            let mut ids: Vec<&String> = online_ids.iter().collect();
            ids.extend(
                checks
                    .keys()
                    .filter(|(app, node)| app == known.key && !online_ids.contains(node))
                    .map(|(_, node)| node),
            );
            for node in ids {
                let key = (known.key.to_owned(), node.clone());
                let has = announced.get(&key);
                let online = online_ids.contains(node);
                let cell = match (checks.get(&key), has) {
                    // The last failure is newer: it shows, with the last good run kept.
                    (Some((version, ok, Some(failed), reason)), _)
                        if ok.is_none_or(|ok| *failed > ok) =>
                    {
                        json!({
                            "state": "failed",
                            "at_ms": failed,
                            "reason": truncate(reason, 256),
                            "ok_ms": ok,
                            "version": truncate(version, 128),
                        })
                    }
                    (Some((_, Some(_), _, _)), None) if online => json!({ "state": "missing" }),
                    (Some((version, Some(ok), _, _)), has) => {
                        let redo = has.is_some_and(|has| has != version);
                        json!({
                            "state": if redo { "redo" } else { "checked" },
                            "version": truncate(version, 128),
                            "now": has,
                            "at_ms": ok,
                        })
                    }
                    (_, None) => json!({ "state": "missing" }),
                    (_, Some(version)) => json!({ "state": "unchecked", "now": version }),
                };
                cells.insert(node.clone(), cell);
            }
            let states: Vec<&str> = cells
                .values()
                .filter_map(|cell| cell["state"].as_str())
                .collect();
            status.insert(
                known.key,
                if states.contains(&"checked") {
                    "checked"
                } else if states.contains(&"redo") {
                    "redo"
                } else {
                    "unchecked"
                },
            );
            library.push(json!({ "id": known.key, "name": known.name, "cells": cells }));
        }

        // Who helps with each one now, for the library's cards.
        let mut helpers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (app, node) in announced.keys() {
            helpers.entry(app).or_default().push(node);
        }
        for nodes in helpers.values_mut() {
            nodes.sort_unstable();
        }

        let mut rows: Vec<(String, Detected)> = detected.into_iter().collect();
        // What people use before what the system needs.
        let order = |row: &Detected| match row.category.as_str() {
            _ if row.known => 0,
            "game" => 1,
            "settings" => 3,
            "terminal" => 4,
            _ => 2,
        };
        rows.sort_by_key(|(_, row)| (order(row), row.name.to_lowercase()));
        let can_check = |id: &str| {
            matches!(id, "blender" | "vscode") && announced.keys().any(|(app, _)| app == id)
        };
        for entry in &mut library {
            entry["can_check"] = json!(entry["id"].as_str().is_some_and(can_check));
        }
        let accelerate = super::accelerate::view(&self.data_dir);
        let diagnosed = super::check::diagnosed(&connection)?;
        // The others, where they were tried and while their owner shares
        // them: watched, or seen making room.
        let mut tried: HashMap<&str, Vec<&str>> = HashMap::new();
        for (id, row) in &rows {
            let mut cells = Map::new();
            for node in row.menu.keys() {
                let key = (row.key(id, node).to_owned(), node.clone());
                let seen = diagnosed.get(&key);
                if seen.is_some() {
                    tried.entry(id).or_default().push(node);
                }
                let room = checks.get(&key).and_then(|check| check.1);
                let at = match (seen, room) {
                    _ if row.known => None,
                    (seen, room) => seen.copied().max(room),
                };
                if let Some(at) = at {
                    let state = if seen.is_some() { "seen" } else { "checked" };
                    let cell = json!({ "state": state, "version": "", "at_ms": at });
                    cells.insert(node.clone(), cell);
                }
            }
            if !cells.is_empty() {
                status.insert(id, "checked");
                library.push(json!({
                    "id": id, "name": row.name, "cells": cells, "room": true, "can_check": true,
                }));
            }
        }
        let detected: Vec<Value> = rows
            .iter()
            .map(|(id, row)| {
                // What is on there; nothing to say of most.
                let on: Map<String, Value> = row
                    .menu
                    .iter()
                    .filter_map(|(node, app)| {
                        let on = [
                            ("prefer", app.prefer),
                            ("files", app.ahead),
                            ("shaders", app.shaders),
                            ("room", app.room),
                        ];
                        let on: Vec<&str> = on
                            .iter()
                            .filter(|(_, on)| *on)
                            .map(|(key, _)| *key)
                            .collect();
                        (!on.is_empty()).then(|| (node.clone(), json!(on)))
                    })
                    .collect();
                json!({
                    "id": id,
                    "name": row.name,
                    "category": row.category,
                    "answer": row.answer,
                    "known": row.known,
                    "nodes": row.nodes,
                    "menu": !row.menu.is_empty(),
                    "on": on,
                    "tried": tried.get(id.as_str()).map(Vec::as_slice).unwrap_or_default(),
                    "can_check": can_check(id) || (!row.known && !row.menu.is_empty()),
                    "status": status.get(id.as_str()).copied().unwrap_or("unchecked"),
                })
            })
            .collect();
        let omitted = long_names.len() + manual.len().saturating_sub(MAX_GENERIC);
        let manual: Vec<Value> = manual
            .into_iter()
            .take(MAX_GENERIC)
            .map(|(name, nodes)| json!({ "type": name, "nodes": nodes }))
            .collect();
        Ok(json!({
            "nodes": nodes,
            "detected": detected,
            "manual": manual,
            "omitted_types": omitted,
            "library": library,
            "helpers": helpers,
            "accelerate": accelerate,
            "sheets": self.sheets_view(&connection, now)?,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Arc};

    use fusion_proto::v1::{CompileSupport, JobSupport, JobTypeInfo};
    use rusqlite::params;
    use serde_json::json;

    use super::*;
    use crate::{build::UnitHub, dashboard::Setup, shared_cache::SharedCache};

    fn page(dir: &Path, hub: &Arc<UnitHub>) -> Dashboard {
        crate::initialize_database(dir).expect("database");
        Dashboard::new(
            dir.to_owned(),
            Arc::clone(hub),
            Arc::new(SharedCache::open(dir)),
            Setup {
                fingerprint: String::new(),
                ports: Vec::new(),
                mdns: None,
                announcing: false,
            },
        )
        .expect("dashboard")
    }

    fn node(dir: &Path, id: &str, last_seen_ms: i64) {
        crate::open_database(dir)
            .expect("open")
            .execute(
                "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                 VALUES (?1, ?1, '7', ?2)",
                params![id, last_seen_ms],
            )
            .expect("node");
    }

    fn info(name: &str, version: &str, hash: &str) -> JobTypeInfo {
        JobTypeInfo {
            name: name.into(),
            version: version.into(),
            program_sha256: hash.into(),
            ..JobTypeInfo::default()
        }
    }

    fn jobs(types: Vec<JobTypeInfo>) -> Option<JobSupport> {
        Some(JobSupport {
            types,
            networks: true,
            ..JobSupport::default()
        })
    }

    fn no_compile() -> Option<CompileSupport> {
        Some(CompileSupport {
            available: false,
            unavailable_reason: "not allowed".into(),
            ..CompileSupport::default()
        })
    }

    /// One job row: (id, node, type, state, finished, version, hash, key).
    #[allow(clippy::too_many_arguments)]
    fn job(
        dir: &Path,
        id: &str,
        node: &str,
        job_type: &str,
        state: &str,
        started: i64,
        finished: i64,
        version: Option<&str>,
        hash: Option<&str>,
        key: Option<&str>,
    ) {
        crate::open_database(dir)
            .expect("open")
            .execute(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   created_ms, started_ms, finished_ms, job_type_version,
                                   program_sha256, result_key)
                 VALUES (?1, ?2, ?3, '[]', 60, ?4, 1, ?5, ?6, ?7, ?8, ?9)",
                params![
                    id, node, job_type, state, started, finished, version, hash, key
                ],
            )
            .expect("job");
    }

    fn done(dir: &Path, id: &str, node: &str, job_type: &str, finished: i64, version: &str) {
        job(
            dir,
            id,
            node,
            job_type,
            "completed",
            finished - 10,
            finished,
            Some(version),
            None,
            None,
        );
    }

    fn now() -> i64 {
        crate::now_unix_ms().expect("now")
    }

    fn set(dir: &Path, sql: &str) {
        crate::open_database(dir)
            .expect("open")
            .execute(sql, [])
            .expect("update");
    }

    fn app(id: &str, name: &str, category: &str) -> DetectedApp {
        DetectedApp {
            id: id.into(),
            name: name.into(),
            category: category.into(),
            ..DetectedApp::default()
        }
    }

    fn shared(apps: Vec<DetectedApp>) -> AppList {
        checked_apps(AppList {
            shared: true,
            apps,
            ..AppList::default()
        })
    }

    fn row<'a>(answer: &'a Value, id: &str) -> Option<&'a Value> {
        answer["detected"]
            .as_array()
            .expect("detected")
            .iter()
            .find(|row| row["id"] == id)
    }

    fn node_json<'a>(answer: &'a Value, id: &str) -> &'a Value {
        answer["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .find(|node| node["id"] == id)
            .expect("node")
    }

    fn library_cell<'a>(answer: &'a Value, app: &str, node: &str) -> &'a Value {
        &answer["library"]
            .as_array()
            .expect("library")
            .iter()
            .find(|entry| entry["id"] == app)
            .unwrap_or_else(|| panic!("{app} not in the library: {answer}"))["cells"][node]
    }

    #[test]
    fn off_and_older_workers_show_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        for (id, protocol) in [("old", 8), ("new", 9)] {
            node(dir.path(), id, now());
            hub.set_node(id, protocol, no_compile(), jobs(Vec::new()));
        }
        node(dir.path(), "gone", now() - 60_000);
        let answer = page.apps().expect("apps");
        assert_eq!(node_json(&answer, "old")["apps"], "old");
        assert_eq!(node_json(&answer, "new")["apps"], "waiting");
        assert_eq!(node_json(&answer, "gone")["apps"], "offline");
        // Off: the Master keeps nothing, even if a Worker sent names.
        hub.set_apps(
            "new",
            checked_apps(AppList {
                apps: vec![app("brave", "Brave", "network")],
                ..AppList::default()
            }),
        );
        let answer = page.apps().expect("apps");
        assert_eq!(node_json(&answer, "new")["apps"], "off");
        assert_eq!(answer["detected"], json!([]));
        hub.set_apps("new", shared(vec![app("brave", "Brave", "network")]));
        let answer = page.apps().expect("apps");
        assert_eq!(node_json(&answer, "new")["apps"], "shared");
        assert_eq!(
            row(&answer, "brave").expect("brave")["nodes"],
            json!(["new"])
        );
        // Off again (H2): gone from the page.
        hub.set_apps("new", checked_apps(AppList::default()));
        assert!(row(&page.apps().expect("apps"), "brave").is_none());
    }

    #[test]
    fn known_applications_merge_and_the_others_only_make_room() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        for id in ["w1", "w2"] {
            node(dir.path(), id, now());
        }
        hub.set_node("w1", 9, no_compile(), jobs(Vec::new()));
        hub.set_node(
            "w2",
            9,
            no_compile(),
            jobs(vec![info("blender-render", "4.5.1", "")]),
        );
        hub.set_apps(
            "w1",
            shared(vec![
                app("org.blender.Blender", "Blender (flatpak)", "graphics"),
                app("code", "Visual Studio Code", "development"),
                app("brave-browser", "<img src=x onerror=alert(1)>", "network"),
                app("gnome-control-center", "Ajustes", "settings"),
                app("steam", "Steam", "game"),
            ]),
        );
        let answer = page.apps().expect("apps");
        let blender = row(&answer, "blender").expect("blender");
        assert_eq!(blender["nodes"], json!(["w1", "w2"]));
        assert_eq!(
            (blender["answer"].as_str(), blender["known"].as_bool()),
            (Some("splits"), Some(true))
        );
        assert_eq!(blender["status"], "unchecked");
        assert_eq!(row(&answer, "vscode").expect("vscode")["answer"], "helps");
        let brave = row(&answer, "brave-browser").expect("brave");
        assert_eq!(brave["answer"], "room");
        // Sent as it came: the page writes it as text.
        assert_eq!(brave["name"], "<img src=x onerror=alert(1)>");
        assert_eq!(
            row(&answer, "gnome-control-center").expect("settings")["answer"],
            "room"
        );
        assert_eq!(row(&answer, "steam").expect("steam")["category"], "game");
        // Known ones first.
        assert_eq!(answer["detected"][0]["id"], "blender");
        let rows = answer["detected"].as_array().expect("rows").iter();
        let ids: Vec<&str> = rows.filter_map(|row| row["id"].as_str()).skip(2).collect();
        assert_eq!(ids, ["steam", "brave-browser", "gnome-control-center"]);
    }

    #[test]
    fn one_application_is_one_row_with_all_its_machines() {
        let lists = [
            // The same by its id, whatever its name in each language.
            ("a", vec![app("calc", "Calculator", "office")]),
            ("b", vec![app("calc", "Calculadora", "office")]),
            // The same by its name: one is a package, the other a flatpak.
            ("a", vec![app("gimp", "GIMP", "graphics")]),
            ("b", vec![app("org.gimp.GIMP", "Gimp", "graphics")]),
            // Two with the same name on one machine are two.
            ("a", vec![app("term", "Terminal", "other")]),
            ("a", vec![app("xterm", "Terminal", "other")]),
        ];
        let all = lists
            .iter()
            .flat_map(|(node, apps)| apps.iter().map(move |app| (*node, app)));
        let rows = menu_rows(all);
        let ids: Vec<&str> = rows.keys().map(String::as_str).collect();
        assert_eq!(ids, ["calc", "gimp", "term", "xterm"]);
        assert_eq!(rows["calc"].nodes, ["a", "b"]);
        // Each machine is asked with the id it has there.
        assert_eq!(rows["gimp"].key("gimp", "a"), "gimp");
        assert_eq!(rows["gimp"].key("gimp", "b"), "org.gimp.GIMP");
        assert_eq!(rows["term"].nodes, ["a"]);
    }

    #[test]
    fn what_a_worker_sends_is_checked() {
        let mut apps = vec![
            app("../etc", "Bad id", "other"),
            app("ok", "a\u{202e}b\x07c", "nonsense"),
            app("ok", "Twice", "other"),
            app("blank", " \t ", "other"),
            app(&"x".repeat(129), "Long id", "other"),
            app("long", &"é".repeat(300), "game"),
        ];
        apps.extend((0..1100).map(|n| app(&format!("a{n}"), "A", "other")));
        let list = shared(apps);
        assert_eq!(list.apps.len(), MAX_APPS);
        assert_eq!(list.apps[0].id, "ok");
        assert_eq!(list.apps[0].name, "abc");
        assert_eq!(list.apps[0].category, "other");
        assert_eq!(list.apps[1].name.chars().count(), MAX_APP_NAME);
        assert_eq!(list.apps[1].category, "game");
    }

    #[test]
    fn busy_says_only_busy() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        hub.set_node("w1", 9, no_compile(), jobs(Vec::new()));
        set(dir.path(), "UPDATE nodes SET busy = 1");
        let answer = page.apps().expect("apps");
        assert_eq!(node_json(&answer, "w1")["busy"], true);
    }

    #[test]
    fn the_library_starts_with_the_good_runs_already_stored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        for id in ["w1", "w2", "w3", "w4"] {
            node(dir.path(), id, now());
        }
        done(dir.path(), "b1", "w1", "blender-render", 100, "4.5.1");
        done(dir.path(), "b2", "w1", "blender-render", 300, "4.5.2");
        // A result served from another run checks nobody (RAN).
        job(
            dir.path(),
            "b3",
            "w2",
            "blender-render",
            "completed",
            200,
            200,
            Some("4.5.1"),
            None,
            Some("key"),
        );
        // Failed, unversioned and other types count for nothing.
        job(
            dir.path(),
            "b4",
            "w3",
            "blender-render",
            "failed",
            10,
            20,
            Some("4.5.1"),
            None,
            None,
        );
        done(dir.path(), "b5", "w3", "blender-render", 100, "");
        done(dir.path(), "z1", "w3", "zst", 100, "1");
        // Every member of an MPI group whose mpirun ended well.
        for (member, node, state) in [("main-0", "w3", "completed"), ("rank-0", "w4", "cancelled")]
        {
            let id = format!("m-{member}");
            job(
                dir.path(),
                &id,
                node,
                "mpi",
                state,
                50,
                150,
                Some("5.0"),
                None,
                None,
            );
            set(
                dir.path(),
                &format!(
                    "UPDATE jobs SET run_id = 'm', member_name = '{member}' WHERE job_id = '{id}'"
                ),
            );
        }
        let connection = crate::open_database(dir.path()).expect("open");
        connection
            .execute("DROP TABLE app_checks", [])
            .expect("drop");
        ensure_schema(&connection).expect("schema");
        // Only once: a second call keeps what is there.
        connection
            .execute("DELETE FROM app_checks WHERE node_id = 'w4'", [])
            .expect("delete");
        ensure_schema(&connection).expect("schema");
        let rows: Vec<(String, String, String, i64)> = connection
            .prepare("SELECT app, node_id, version, ok_ms FROM app_checks ORDER BY 1, 2")
            .expect("prepare")
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .expect("query")
            .collect::<rusqlite::Result<_>>()
            .expect("rows");
        assert_eq!(
            rows,
            [
                (
                    "blender".to_owned(),
                    "w1".to_owned(),
                    "4.5.2".to_owned(),
                    300
                ),
                ("mpi".to_owned(), "w3".to_owned(), "5.0".to_owned(), 150),
            ]
        );
        drop(page);
    }

    #[test]
    fn a_new_version_means_check_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        for id in ["w1", "w2", "w3"] {
            node(dir.path(), id, now());
        }
        node(dir.path(), "off", now() - 60_000);
        let answer = page.apps().expect("apps");
        assert_eq!(answer["library"], json!([]), "nothing checked yet");
        set(
            dir.path(),
            "INSERT INTO app_checks (app, node_id, version, ok_ms, failed_ms, reason) VALUES
             ('blender', 'w1', '4.5.1', 100, NULL, ''),
             ('blender', 'w3', '4.5.1', 50, 90, 'different pixels'),
             ('blender', 'off', '4.5.1', 80, NULL, '')",
        );
        hub.set_node(
            "w1",
            9,
            no_compile(),
            jobs(vec![info("blender-render", "4.5.2", "")]),
        );
        hub.set_node("w2", 9, no_compile(), jobs(Vec::new()));
        hub.set_node(
            "w3",
            9,
            no_compile(),
            jobs(vec![info("blender-render", "4.5.1", "")]),
        );
        let answer = page.apps().expect("apps");
        assert_eq!(library_cell(&answer, "blender", "w1")["state"], "redo");
        assert_eq!(library_cell(&answer, "blender", "w2")["state"], "missing");
        let failed = library_cell(&answer, "blender", "w3");
        assert_eq!(
            (failed["state"].as_str(), failed["reason"].as_str()),
            (Some("failed"), Some("different pixels"))
        );
        assert_eq!(
            (failed["ok_ms"].as_i64(), failed["version"].as_str()),
            (Some(50), Some("4.5.1"))
        );
        assert_eq!(library_cell(&answer, "blender", "off")["state"], "checked");
        // An offline machine keeps what it passed; it says nothing new.
        assert_eq!(
            row(&answer, "blender").expect("blender")["status"],
            "checked"
        );
        hub.set_node(
            "w1",
            9,
            no_compile(),
            jobs(vec![info("blender-render", "4.5.1", "")]),
        );
        let answer = page.apps().expect("apps");
        assert_eq!(library_cell(&answer, "blender", "w1")["state"], "checked");
        assert_eq!(library_cell(&answer, "blender", "w1")["version"], "4.5.1");
        // Without the offline one, a changed version is all there is.
        set(dir.path(), "DELETE FROM app_checks WHERE node_id = 'off'");
        hub.set_node(
            "w1",
            9,
            no_compile(),
            jobs(vec![info("blender-render", "4.6", "")]),
        );
        let answer = page.apps().expect("apps");
        assert_eq!(row(&answer, "blender").expect("blender")["status"], "redo");
        // Compiling never enters before its check (part D).
        assert!(
            answer["library"]
                .as_array()
                .expect("library")
                .iter()
                .all(|entry| entry["id"] != "compile")
        );
    }

    #[test]
    fn a_worker_cannot_flood_the_hand_made_list() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        let mut types: Vec<JobTypeInfo> = (0..150)
            .map(|n| info(&format!("t{n:03}"), "1", ""))
            .collect();
        types.push(info(&"x".repeat(129), "1", ""));
        types.push(info(&format!("a{}", "y".repeat(127)), "1", ""));
        types.push(info("blender-render", "4.5.1", ""));
        types.push(info(BENCHMARK_TYPE, "1", ""));
        hub.set_node("w1", 9, no_compile(), jobs(types));
        let answer = page.apps().expect("apps");
        let manual = answer["manual"].as_array().expect("manual");
        assert_eq!(manual.len(), 100);
        assert_eq!(answer["omitted_types"], 52);
        assert_eq!(manual[0]["type"], format!("a{}", "y".repeat(127)));
        assert!(
            manual
                .iter()
                .all(|entry| entry["type"] != "blender-render" && entry["type"] != BENCHMARK_TYPE)
        );
    }

    fn check_row(
        dir: &Path,
        app: &str,
        node: &str,
    ) -> Option<(String, Option<i64>, Option<i64>, String)> {
        use rusqlite::OptionalExtension;
        crate::open_database(dir)
            .expect("open")
            .query_row(
                "SELECT version, ok_ms, failed_ms, reason FROM app_checks WHERE app = ?1 AND node_id = ?2",
                [app, node],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .expect("query")
    }

    #[test]
    fn each_ended_job_is_noted_and_a_failure_keeps_the_last_good_run() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let _page = page(dir.path(), &hub);
        for id in ["w1", "w2", "w3"] {
            node(dir.path(), id, now());
        }
        let connection = crate::open_database(dir.path()).expect("open");
        let note = |id: &str, at: i64| note_app_check(&connection, id, at).expect("note");
        done(dir.path(), "b1", "w1", "blender-render", 100, "4.5.1");
        note("b1", 100);
        assert_eq!(
            check_row(dir.path(), "blender", "w1"),
            Some(("4.5.1".into(), Some(100), None, String::new()))
        );
        job(
            dir.path(),
            "b2",
            "w1",
            "blender-render",
            "failed",
            150,
            200,
            Some("4.5.1"),
            None,
            None,
        );
        set(
            dir.path(),
            "UPDATE jobs SET message = 'exit status 1' WHERE job_id = 'b2'",
        );
        note("b2", 200);
        assert_eq!(
            check_row(dir.path(), "blender", "w1"),
            Some(("4.5.1".into(), Some(100), Some(200), "exit status 1".into()))
        );
        done(dir.path(), "b3", "w1", "blender-render", 300, "4.6");
        note("b3", 300);
        assert_eq!(
            check_row(dir.path(), "blender", "w1").map(|row| (row.0, row.1)),
            Some(("4.6".into(), Some(300)))
        );
        // A served result, an unversioned run, a cancelled one and other types note nothing.
        job(
            dir.path(),
            "r1",
            "w2",
            "blender-render",
            "completed",
            200,
            200,
            Some("4.5.1"),
            None,
            Some("key"),
        );
        done(dir.path(), "u1", "w2", "blender-render", 200, "");
        job(
            dir.path(),
            "c1",
            "w2",
            "blender-render",
            "cancelled",
            10,
            20,
            Some("4.5.1"),
            None,
            None,
        );
        done(dir.path(), "z1", "w2", "zst", 200, "1");
        for id in ["r1", "u1", "c1", "z1"] {
            note(id, 200);
        }
        assert_eq!(check_row(dir.path(), "blender", "w2"), None);
        assert_eq!(check_row(dir.path(), "zst", "w2"), None);
        // MPI: when main-0 ends well, every member that started is noted.
        for (member, node, state, started) in [
            ("main-0", "w2", "completed", Some(50)),
            ("rank-0", "w3", "running", Some(60)),
            ("rank-1", "w1", "queued", None),
        ] {
            let id = format!("m-{member}");
            job(
                dir.path(),
                &id,
                node,
                "mpi",
                state,
                0,
                150,
                Some("5.0"),
                None,
                None,
            );
            let started = started.map_or("NULL".to_owned(), |ms: i64| ms.to_string());
            set(
                dir.path(),
                &format!(
                    "UPDATE jobs SET run_id = 'm', member_name = '{member}', started_ms = {started} WHERE job_id = '{id}'"
                ),
            );
        }
        note("m-main-0", 400);
        assert_eq!(
            check_row(dir.path(), "mpi", "w2").and_then(|row| row.1),
            Some(400)
        );
        assert_eq!(
            check_row(dir.path(), "mpi", "w3").and_then(|row| row.1),
            Some(400)
        );
        assert_eq!(check_row(dir.path(), "mpi", "w1"), None, "never started");
    }

    #[tokio::test]
    async fn apps_is_served_read_only() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        let listener =
            crate::dashboard::bind("127.0.0.1:0".parse().expect("address")).expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(crate::dashboard::serve(listener, Arc::new(page)));
        let ask = |method: &str, host: String| {
            let text = format!(
                "{method} /api/v1/apps HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
            );
            async move {
                let mut stream = tokio::net::TcpStream::connect(address)
                    .await
                    .expect("connect");
                stream.write_all(text.as_bytes()).await.expect("write");
                let mut answer = Vec::new();
                stream.read_to_end(&mut answer).await.expect("read");
                String::from_utf8_lossy(&answer).into_owned()
            }
        };
        let here = format!("127.0.0.1:{}", address.port());
        let answer = ask("GET", here.clone()).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        let body: Value =
            serde_json::from_str(answer.split("\r\n\r\n").nth(1).expect("body")).expect("json");
        assert_eq!(body["library"], json!([]));
        let answer = ask("POST", here).await;
        assert!(answer.starts_with("HTTP/1.1 405"), "{answer}");
        let answer = ask("GET", format!("evil.example:{}", address.port())).await;
        assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    }

    /// The value of `key` in each language table of app.js, in order.
    fn texts(key: &str) -> Vec<String> {
        let js = crate::dashboard::APP_JS;
        let pattern = format!("{key}: \"");
        js.match_indices(&pattern)
            .filter(|(at, _)| {
                !js[..*at]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
            })
            .map(|(at, _)| {
                let rest = &js[at + pattern.len()..];
                let mut text = String::new();
                let mut escaped = false;
                for c in rest.chars() {
                    match c {
                        '"' if !escaped => break,
                        '\\' if !escaped => escaped = true,
                        _ => {
                            escaped = false;
                            text.push(c);
                        }
                    }
                }
                text
            })
            .collect()
    }

    #[test]
    fn apps_menu_and_texts_exist_in_both_languages() {
        use crate::dashboard::{APP_CSS, INDEX};
        assert!(INDEX.contains(r##"href="#/apps/library""##));
        assert!(INDEX.contains(r##"href="#/apps/detected""##));
        // drawChrome reads each link's icon every second.
        let links: Vec<&str> = INDEX
            .split("<a ")
            .filter(|link| link.contains(r#"data-route="apps""#))
            .collect();
        assert_eq!(links.len(), 2);
        for link in links {
            let link = &link[..link.find("</a>").expect("closed")];
            assert!(link.contains(r##"<use href="#i-"##), "{link}");
        }
        assert!(APP_CSS.contains(r#"[data-estado="apps-error"] .view-error"#));

        let mut keys: Vec<String> = [
            "nav_apps",
            "nav_apps_library",
            "nav_apps_detected",
            "lib_proven",
            "lib_proven_intro",
            "lib_yours",
            "lib_acc",
            "lib_acc_off_blender",
            "lib_acc_off_vscode",
            "lib_acc_on_blender",
            "lib_acc_on_vscode",
            "lib_acc_alone_blender",
            "lib_acc_alone_vscode",
            "e_acc_blender",
            "e_acc_vscode",
            "e_acc_gcc",
            "e_acc_terminal",
            "e_acc_settings",
            "e_acc_changed",
            "lib_help_on",
            "lib_help_none",
            "lib_help_here",
            "lib_help_blender",
            "lib_help_compile",
            "lib_sheets",
            "lib_name_vscode",
            "lib_name_video",
            "lib_name_zstd",
            "sh_intro",
            "sh_nobody",
            "sh_launch",
            "sh_doing",
            "sh_done",
            "sh_cancelled",
            "e_sheet_unknown",
            "e_sheet_value",
            "e_sheet_busy",
            "app_library_intro",
            "app_detected_intro",
            "app_col_app",
            "app_filter_node",
            "app_search",
            "app_col_does",
            "app_col_where",
            "app_col_status",
            "app_answer_splits",
            "app_answer_helps",
            "app_answer_room",
            "app_status_checked",
            "app_check_note",
            "app_status_redo",
            "app_share_off",
            "app_share_old",
            "app_share_waiting",
            "app_busy",
            "app_manual",
            "app_omitted",
            "app_none_detected",
            "app_lib_works",
            "app_lib_checked",
            "app_lib_failed",
            "app_lib_last_ok",
            "app_lib_redo",
            "app_lib_missing",
            "app_lib_unchecked",
            "app_lib_empty",
            "app_lib_how",
            "card_needs",
            "card_limits",
            "card_validated",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        for card in ["blender", "ray", "mpi", "vscode", "video", "zstd"] {
            for part in ["what", "needs", "limits", "validated"] {
                keys.push(format!("card_{card}_{part}"));
            }
        }
        // What each choice is, and every reason check/choose.rs gives.
        for (tech, whys) in [
            ("blender", "helped alone"),
            ("vscode", "compiled no_compile compiles"),
            ("ahead", "compiled no_compile compiles"),
            ("prefer", "game usual waited slow card calm"),
            ("files", "unseen unknown waited little"),
            ("shaders", "unseen full fits"),
            ("room", "game heavy light"),
        ] {
            keys.push(format!("ch_n_{tech}"));
            keys.extend(whys.split(' ').map(|why| format!("ch_y_{tech}_{why}")));
        }
        for key in &keys {
            let found = texts(key);
            assert_eq!(found.len(), 2, "{key}: once in English, once in Spanish");
            assert_ne!(found[0], found[1], "{key} is not translated");
        }
    }
}
