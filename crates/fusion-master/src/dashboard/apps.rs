//! The dashboard's «Applications» section: what each connected machine
//! announces and whether it really ran it. Read only.

use std::{
    collections::{BTreeSet, HashMap},
    time::{Duration, Instant},
};

use anyhow::Result;
use serde_json::{Map, Value, json};

use super::{BENCHMARK_TYPE, Dashboard};
use crate::jobs::{RAN, truncate};

// REHACER EN 7b: la integración se deduce por el nombre del tipo. Con las
// fichas de 7b, el Master sabrá qué ficha usa cada tipo.
pub(super) enum Recognised {
    Type(&'static str),
    Compile,
}
pub(super) const INTEGRATIONS: &[(&str, Recognised)] = &[
    (
        "blender",
        Recognised::Type(fusion_build::blender::RENDER_TYPE),
    ),
    ("mpi", Recognised::Type("mpi")),
    ("compile", Recognised::Compile),
];

/// The query over all jobs is slow with a big table: its answer is kept
/// this long.
pub(super) const CHECKED_EVERY: Duration = Duration::from_secs(30);
/// What a paired Worker announces is not limited when it registers.
const MAX_GENERIC: usize = 100;
const MAX_NAME: usize = 128;

/// The last good run of each (node, type, version), with its hash.
pub(super) type Checked = HashMap<(String, String, String), Vec<(String, i64)>>;

impl Dashboard {
    fn checked(&self, connection: &rusqlite::Connection) -> Result<Checked> {
        // Held during the query: two open pages never run it at once.
        let mut kept = self.checked.lock().expect("checked lock");
        if let Some((at, checked)) = kept.as_ref() {
            if at.elapsed() < CHECKED_EVERY {
                return Ok(checked.clone());
            }
        }
        let mut statement = connection.prepare(&format!(
            "SELECT node_id, job_type, COALESCE(job_type_version, ''),
                    COALESCE(program_sha256, ''), MAX(finished_ms)
             FROM jobs WHERE state = 'completed' AND finished_ms IS NOT NULL AND {RAN}
             GROUP BY 1, 2, 3, 4
             UNION ALL
             -- When an MPI group's mpirun ends well, Fusion stops the other
             -- members: cancelled, but each did its part.
             SELECT node_id, job_type, COALESCE(job_type_version, ''),
                    COALESCE(program_sha256, ''), MAX(finished_ms)
             FROM jobs WHERE run_id IS NOT NULL AND state = 'cancelled' AND job_type = 'mpi'
               AND started_ms IS NOT NULL AND finished_ms IS NOT NULL
               AND EXISTS (SELECT 1 FROM jobs AS main WHERE main.run_id = jobs.run_id
                           AND main.member_name = 'main-0' AND main.state = 'completed')
             GROUP BY 1, 2, 3, 4"
        ))?;
        let mut checked = Checked::new();
        let rows = statement.query_map([], |row| {
            Ok((
                (row.get(0)?, row.get(1)?, row.get(2)?),
                (row.get(3)?, row.get(4)?),
            ))
        })?;
        for row in rows {
            let (key, run) = row?;
            checked.entry(key).or_default().push(run);
        }
        *kept = Some((Instant::now(), checked.clone()));
        Ok(checked)
    }

    pub(super) fn apps(&self) -> Result<Value> {
        let connection = crate::open_database(&self.data_dir)?;
        let now = crate::now_unix_ms()?;
        let checked = self.checked(&connection)?;

        let mut nodes = Vec::new();
        // Per type name: node id → its cell.
        let mut cells: HashMap<String, Map<String, Value>> = HashMap::new();
        let mut compile = Map::new();
        let mut long_names = BTreeSet::new();
        for node in self.nodes(&connection, now)? {
            if node.state == "revoked" {
                continue;
            }
            let online = node.state == "online";
            let features = online.then(|| self.hub.features(&node.id)).flatten();
            let available = online && !node.paused && !node.drained;
            let mut compile_reason = String::new();
            if let Some(features) = &features {
                if features.compile.available {
                    compile.insert(
                        node.id.clone(),
                        json!({
                            "arch": truncate(&features.compile.arch, 128),
                            "slots": features.compile.slots,
                            "available": available,
                        }),
                    );
                } else {
                    compile_reason = truncate(&features.compile.unavailable_reason, 256);
                }
                for info in features.jobs.iter().flat_map(|jobs| &jobs.types) {
                    if info.name == BENCHMARK_TYPE {
                        continue;
                    }
                    if info.name.chars().count() > MAX_NAME {
                        long_names.insert(info.name.clone());
                        continue;
                    }
                    let row = cells.entry(info.name.clone()).or_default();
                    if row.contains_key(&node.id) {
                        continue;
                    }
                    let runs =
                        checked.get(&(node.id.clone(), info.name.clone(), info.version.clone()));
                    let checked_ms = runs.and_then(|runs| {
                        runs.iter()
                            .filter(|(hash, _)| {
                                info.program_sha256.is_empty() || *hash == info.program_sha256
                            })
                            .map(|(_, ms)| *ms)
                            .max()
                    });
                    // Without private networks the Master gives it no MPI jobs.
                    let no_networks = info.name == "mpi"
                        && !features.jobs.as_ref().is_some_and(|jobs| jobs.networks);
                    let mut cell = json!({
                        "version": truncate(&info.version, 128),
                        "hash_announced": !info.program_sha256.is_empty(),
                        "checked_ms": checked_ms,
                        "available": available && !no_networks,
                    });
                    if no_networks {
                        cell["no_networks"] = json!(true);
                    }
                    row.insert(node.id.clone(), cell);
                }
            }
            nodes.push(json!({
                "id": node.id,
                "name": node.name,
                "alias": node.alias,
                "state": node.state,
                "paused": node.paused,
                "drained": node.drained,
                "tells_jobs": features.as_ref().is_some_and(|features| features.jobs.is_some()),
                "compile_reason": compile_reason,
            }));
        }

        let mut apps: Vec<Value> = INTEGRATIONS
            .iter()
            .map(|(id, recognised)| match recognised {
                Recognised::Type(name) => json!({
                    "id": id,
                    "kind": "integration",
                    "type": name,
                    "cells": cells.remove(*name).unwrap_or_default(),
                }),
                Recognised::Compile => json!({
                    "id": id,
                    "kind": "integration",
                    "type": null,
                    "cells": std::mem::take(&mut compile),
                }),
            })
            .collect();
        // The integrations' types were taken out of `cells` above.
        let mut generic: Vec<(String, Map<String, Value>)> = cells.into_iter().collect();
        generic.sort_by(|a, b| a.0.cmp(&b.0));
        let omitted = long_names.len() + generic.len().saturating_sub(MAX_GENERIC);
        apps.extend(generic.into_iter().take(MAX_GENERIC).map(|(name, cells)| {
            json!({
                "id": format!("type:{name}"),
                "kind": "generic",
                "type": name,
                "cells": cells,
            })
        }));
        Ok(json!({ "nodes": nodes, "omitted_types": omitted, "apps": apps }))
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Arc};

    use fusion_proto::v1::{CompileSupport, JobSupport, JobTypeInfo};
    use rusqlite::params;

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

    fn fresh(page: &Dashboard) -> Value {
        page.checked.lock().expect("checked").take();
        page.apps().expect("apps")
    }

    fn row<'a>(answer: &'a Value, id: &str) -> &'a Value {
        answer["apps"]
            .as_array()
            .expect("apps")
            .iter()
            .find(|app| app["id"] == id)
            .unwrap_or_else(|| panic!("no row {id}: {answer}"))
    }

    fn cell<'a>(answer: &'a Value, id: &str, node: &str) -> &'a Value {
        &row(answer, id)["cells"][node]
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

    #[test]
    fn the_four_levels_are_separate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        hub.set_node("w1", 7, no_compile(), jobs(vec![info("zst", "1", "")]));

        let answer = fresh(&page);
        assert_eq!(cell(&answer, "type:zst", "w1")["checked_ms"], Value::Null);
        assert_eq!(cell(&answer, "type:zst", "w1")["available"], true);

        done(dir.path(), "j1", "w1", "zst", 100, "1");
        done(dir.path(), "j2", "w1", "zst", 200, "1");
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "type:zst", "w1")["checked_ms"], 200);

        for column in ["paused", "drained"] {
            set(dir.path(), &format!("UPDATE nodes SET {column} = 1"));
            let answer = fresh(&page);
            assert_eq!(
                cell(&answer, "type:zst", "w1")["available"],
                false,
                "{column}"
            );
            assert_eq!(
                cell(&answer, "type:zst", "w1")["checked_ms"],
                200,
                "{column}"
            );
            set(dir.path(), &format!("UPDATE nodes SET {column} = 0"));
        }
    }

    #[test]
    fn only_its_own_good_runs_count() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        hub.set_node("w1", 7, no_compile(), jobs(vec![info("zst", "1", "")]));
        for (id, state) in [("f", "failed"), ("c", "cancelled")] {
            job(
                dir.path(),
                id,
                "w1",
                "zst",
                state,
                1,
                100,
                Some("1"),
                None,
                None,
            );
        }
        done(dir.path(), "other", "w1", "gzip", 100, "1");
        done(dir.path(), "elsewhere", "w2", "zst", 100, "1");
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "type:zst", "w1")["checked_ms"], Value::Null);
    }

    /// When rank 0 (`mpirun`) ends, Fusion stops the other members: they end
    /// `cancelled` with their part done.
    #[test]
    fn every_member_of_a_finished_mpi_group_is_checked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        for id in ["w1", "w2"] {
            node(dir.path(), id, now());
            hub.set_node(
                id,
                7,
                no_compile(),
                jobs(vec![info("mpi", "1", ""), info("ray", "1", "")]),
            );
        }
        for (job_type, id) in [("mpi", "m"), ("ray", "r")] {
            for (member, node, state) in [("main-0", "w1", "failed"), ("rank-0", "w2", "cancelled")]
            {
                let job_id = format!("{id}-{member}");
                job(
                    dir.path(),
                    &job_id,
                    node,
                    job_type,
                    state,
                    50,
                    100,
                    Some("1"),
                    None,
                    None,
                );
                set(
                    dir.path(),
                    &format!(
                        "UPDATE jobs SET run_id = '{id}', member_name = '{member}'
                         WHERE job_id = '{job_id}'"
                    ),
                );
            }
        }
        let answer = fresh(&page);
        for node in ["w1", "w2"] {
            assert_eq!(cell(&answer, "mpi", node)["checked_ms"], Value::Null);
        }
        set(
            dir.path(),
            "UPDATE jobs SET state = 'completed' WHERE member_name = 'main-0'",
        );
        let answer = fresh(&page);
        for node in ["w1", "w2"] {
            assert_eq!(cell(&answer, "mpi", node)["checked_ms"], 100, "{node}");
        }
        // Only MPI needs every member for its main to end well.
        assert_eq!(cell(&answer, "type:ray", "w2")["checked_ms"], Value::Null);
        // One that never started did nothing.
        set(
            dir.path(),
            "UPDATE jobs SET started_ms = NULL WHERE member_name = 'rank-0'",
        );
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "mpi", "w2")["checked_ms"], Value::Null);
    }

    #[test]
    fn a_reused_result_checks_nobody() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        for id in ["w1", "w2", "w3"] {
            node(dir.path(), id, now());
            hub.set_node(id, 7, no_compile(), jobs(vec![info("zst", "1", "aa")]));
        }
        job(
            dir.path(),
            "ran",
            "w1",
            "zst",
            "completed",
            50,
            100,
            Some("1"),
            Some("aa"),
            Some("k"),
        );
        job(
            dir.path(),
            "reused",
            "w2",
            "zst",
            "completed",
            150,
            150,
            Some("1"),
            Some("aa"),
            Some("k"),
        );
        // Ran in 0 ms, but ran: it has its execution.
        job(
            dir.path(),
            "quick",
            "w3",
            "zst",
            "completed",
            170,
            170,
            Some("1"),
            Some("aa"),
            Some("k"),
        );
        let connection = crate::open_database(dir.path()).expect("open");
        for (id, node) in [("ran", "w1"), ("quick", "w3")] {
            connection
                .execute(
                    "INSERT INTO executions (job_id, key, node_id, output_sha256, finished_ms)
                     VALUES (?1, 'k', ?2, 'out', 1)",
                    params![id, node],
                )
                .expect("execution");
        }
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "type:zst", "w1")["checked_ms"], 100);
        assert_eq!(cell(&answer, "type:zst", "w2")["checked_ms"], Value::Null);
        assert_eq!(cell(&answer, "type:zst", "w3")["checked_ms"], 170);
    }

    #[test]
    fn another_version_is_not_checked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        hub.set_node("w1", 7, no_compile(), jobs(vec![info("zst", "2", "")]));
        done(dir.path(), "j1", "w1", "zst", 100, "1");
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "type:zst", "w1")["checked_ms"], Value::Null);
    }

    #[test]
    fn an_announced_hash_must_match() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        hub.set_node("w1", 7, no_compile(), jobs(vec![info("zst", "1", "aa")]));
        for (id, hash) in [("bb", Some("bb")), ("none", None)] {
            job(
                dir.path(),
                id,
                "w1",
                "zst",
                "completed",
                1,
                100,
                Some("1"),
                hash,
                None,
            );
        }
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "type:zst", "w1")["checked_ms"], Value::Null);
        assert_eq!(cell(&answer, "type:zst", "w1")["hash_announced"], true);
        job(
            dir.path(),
            "aa",
            "w1",
            "zst",
            "completed",
            1,
            90,
            Some("1"),
            Some("aa"),
            None,
        );
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "type:zst", "w1")["checked_ms"], 90);
        assert!(
            !answer.to_string().contains("\"aa\""),
            "the hash is not sent: {answer}"
        );
    }

    #[test]
    fn an_empty_announced_hash_is_not_compared() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        hub.set_node(
            "w1",
            7,
            no_compile(),
            jobs(vec![info("blender-render", "4.5.1", "")]),
        );
        job(
            dir.path(),
            "j",
            "w1",
            "blender-render",
            "completed",
            1,
            100,
            Some("4.5.1"),
            Some("bb"),
            None,
        );
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "blender", "w1")["checked_ms"], 100);
        assert_eq!(cell(&answer, "blender", "w1")["hash_announced"], false);
        assert_eq!(cell(&answer, "blender", "w1")["version"], "4.5.1");
    }

    #[test]
    fn an_unversioned_type_is_not_checked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        hub.set_node("w1", 7, no_compile(), jobs(vec![info("zst", "", "")]));
        done(dir.path(), "v1", "w1", "zst", 100, "1");
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "type:zst", "w1")["checked_ms"], Value::Null);
        job(
            dir.path(),
            "none",
            "w1",
            "zst",
            "completed",
            1,
            80,
            None,
            None,
            None,
        );
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "type:zst", "w1")["checked_ms"], 80);
        assert_eq!(cell(&answer, "type:zst", "w1")["version"], "");
    }

    #[test]
    fn an_offline_node_has_no_cells() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        let compile = || {
            Some(CompileSupport {
                available: true,
                arch: "x86_64".into(),
                slots: 4,
                ..CompileSupport::default()
            })
        };
        node(dir.path(), "w1", now() - crate::OFFLINE_AFTER_MS - 1000);
        hub.set_node("w1", 7, compile(), jobs(vec![info("zst", "1", "")]));
        node(dir.path(), "gone", now());
        hub.set_node("gone", 7, compile(), jobs(vec![info("zst", "1", "")]));
        crate::open_database(dir.path())
            .expect("open")
            .execute(
                "INSERT INTO revoked_nodes (node_id, node_name, revoked_ms) VALUES ('gone', 'gone', 1)",
                [],
            )
            .expect("revoke");

        let answer = fresh(&page);
        let nodes = answer["nodes"].as_array().expect("nodes");
        assert_eq!(nodes.len(), 1, "{answer}");
        assert_eq!(nodes[0]["id"], "w1");
        assert_eq!(nodes[0]["state"], "offline");
        for app in answer["apps"].as_array().expect("apps") {
            assert_eq!(app["cells"], json!({}), "{app}");
        }

        set(
            dir.path(),
            &format!("UPDATE nodes SET last_seen_ms = {}", now()),
        );
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "type:zst", "w1")["available"], true);
        assert_eq!(cell(&answer, "compile", "w1")["slots"], 4);
    }

    #[test]
    fn mpi_needs_private_networks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        let types = vec![info("mpi", "Open MPI 4.1.6", ""), info("zst", "1", "")];
        hub.set_node("w1", 7, no_compile(), jobs(types.clone()));
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "mpi", "w1")["available"], true);
        assert_eq!(cell(&answer, "mpi", "w1").get("no_networks"), None);

        hub.set_node(
            "w1",
            7,
            no_compile(),
            Some(JobSupport {
                types,
                networks: false,
                ..JobSupport::default()
            }),
        );
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "mpi", "w1")["available"], false);
        assert_eq!(cell(&answer, "mpi", "w1")["no_networks"], true);
        assert_eq!(cell(&answer, "type:zst", "w1")["available"], true);
    }

    #[test]
    fn an_old_worker_says_nothing_about_its_jobs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        hub.set_node("w1", 5, None, None);
        let answer = fresh(&page);
        assert_eq!(answer["nodes"][0]["tells_jobs"], false);
        assert_ne!(answer["nodes"][0]["compile_reason"], "");
        for app in answer["apps"].as_array().expect("apps") {
            assert_eq!(app["cells"], json!({}), "{app}");
        }
    }

    #[test]
    fn integrations_come_first_and_benchmark_is_hidden() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        hub.set_node(
            "w1",
            7,
            no_compile(),
            jobs(vec![
                info("zst", "1", ""),
                info("blender-render", "4.5.1", ""),
                info("abc", "", ""),
                info("benchmark", "", ""),
            ]),
        );
        let answer = fresh(&page);
        let ids: Vec<&str> = answer["apps"]
            .as_array()
            .expect("apps")
            .iter()
            .map(|app| app["id"].as_str().expect("id"))
            .collect();
        assert_eq!(ids, ["blender", "mpi", "compile", "type:abc", "type:zst"]);
        assert_eq!(answer["omitted_types"], 0);
    }

    #[test]
    fn a_worker_cannot_flood_the_page() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        let mut types: Vec<JobTypeInfo> = (0..150)
            .map(|n| info(&format!("t{n:03}"), "1", ""))
            .collect();
        types.push(info(&"x".repeat(129), "1", ""));
        // Sorts first, so it is shown.
        types.push(info(
            &format!("a{}", "y".repeat(127)),
            &"v".repeat(1000),
            "",
        ));
        types.push(info("blender-render", "4.5.1", ""));
        hub.set_node("w1", 7, no_compile(), jobs(types));
        let answer = fresh(&page);
        let apps = answer["apps"].as_array().expect("apps");
        assert_eq!(apps.len(), 3 + 100);
        // 151 short generic names, 100 shown; and the long one.
        assert_eq!(answer["omitted_types"], 52);
        let long = cell(&answer, &format!("type:a{}", "y".repeat(127)), "w1");
        assert_eq!(
            long["version"].as_str().expect("version").chars().count(),
            128
        );
        assert!(long["version"].as_str().expect("version").ends_with('…'));
        assert_eq!(cell(&answer, "blender", "w1")["version"], "4.5.1");
    }

    #[test]
    fn compile_has_no_checked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        hub.set_node(
            "w1",
            7,
            Some(CompileSupport {
                available: true,
                arch: "x86_64".into(),
                slots: 4,
                ..CompileSupport::default()
            }),
            jobs(Vec::new()),
        );
        let answer = fresh(&page);
        let compile = cell(&answer, "compile", "w1");
        assert_eq!(compile["arch"], "x86_64");
        assert_eq!(compile["slots"], 4);
        assert_eq!(compile.get("checked_ms"), None);
        assert_eq!(answer["nodes"][0]["compile_reason"], "");

        hub.set_node("w1", 7, no_compile(), jobs(Vec::new()));
        let answer = fresh(&page);
        assert_eq!(cell(&answer, "compile", "w1"), &Value::Null);
        assert_eq!(answer["nodes"][0]["compile_reason"], "not allowed");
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
        assert_eq!(body["apps"][0]["id"], "blender");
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

        let same = ["app_name_blender", "app_name_mpi"];
        let mut keys = vec![
            "nav_apps",
            "nav_apps_library",
            "nav_apps_detected",
            "app_library_intro",
            "app_detected_intro",
            "app_col_app",
            "app_name_blender",
            "app_name_mpi",
            "app_name_compile",
            "app_name_generic",
            "app_announced",
            "app_level_checked",
            "app_checked",
            "app_finished_unversioned",
            "app_same_version",
            "app_unchecked",
            "app_available",
            "app_paused",
            "app_drained",
            "app_no_networks",
            "app_not_announced",
            "app_old_worker",
            "app_offline",
            "app_versions_differ",
            "app_compile_cell",
            "app_generic",
            "app_integration",
            "app_omitted",
            "app_filter_node",
            "app_filter_level",
            "app_filter_kind",
            "card_what",
            "card_needs",
            "card_limits",
            "card_validated",
            "card_open",
            "card_in_network",
            "card_in_network_compile",
            "card_generic_in_network",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        for card in ["blender", "mpi", "compile", "generic"] {
            for part in ["what", "needs", "limits", "validated"] {
                keys.push(format!("card_{card}_{part}"));
            }
        }
        for key in &keys {
            let found = texts(key);
            assert_eq!(found.len(), 2, "{key}: once in English, once in Spanish");
            if !same.contains(&key.as_str()) {
                assert_ne!(found[0], found[1], "{key} is not translated");
            }
        }
    }

    #[test]
    fn checked_is_read_every_30_seconds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = Arc::new(UnitHub::default());
        let page = page(dir.path(), &hub);
        node(dir.path(), "w1", now());
        hub.set_node("w1", 7, no_compile(), jobs(vec![info("zst", "1", "")]));
        let answer = page.apps().expect("apps");
        assert_eq!(cell(&answer, "type:zst", "w1")["checked_ms"], Value::Null);

        done(dir.path(), "j1", "w1", "zst", 100, "1");
        set(dir.path(), "UPDATE nodes SET paused = 1");
        let answer = page.apps().expect("apps");
        assert_eq!(cell(&answer, "type:zst", "w1")["checked_ms"], Value::Null);
        assert_eq!(cell(&answer, "type:zst", "w1")["available"], false);

        if let Some((at, _)) = page.checked.lock().expect("checked").as_mut() {
            *at = Instant::now()
                .checked_sub(CHECKED_EVERY + Duration::from_secs(1))
                .expect("past");
        }
        let answer = page.apps().expect("apps");
        assert_eq!(cell(&answer, "type:zst", "w1")["checked_ms"], 100);
    }
}
