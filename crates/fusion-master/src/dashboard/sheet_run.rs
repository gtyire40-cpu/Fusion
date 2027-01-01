//! Applications, data sheets (7c from the page): the sheets kept in this
//! Master, which machines have that same one, and a launch as `fusion type
//! run` does it, followed piece by piece to its result. One at a time, in
//! memory: if the Master restarts, the batch goes on and `fusion type
//! collect` joins it. The page never authorises a sheet for an owner.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use fusion_build::sheet::{self, Collect, Kind, Split};
use fusion_i18n::t;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use super::{
    Dashboard,
    launch::{PATIENCE, typed},
};
use crate::{batch, jobs::SubmitOptions, render, sheets};

/// What one machine did for it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Machine {
    name: String,
    works: bool,
    pieces: u64,
}

#[derive(Debug)]
pub(super) struct SheetRun {
    name: String,
    out: PathBuf,
    /// copying, running, saving, done, failed, cancelled or lost.
    stage: &'static str,
    /// Why it failed, or why it waits.
    message: String,
    batch: String,
    done: u64,
    total: u64,
    started: Instant,
    ended: Option<Instant>,
    machines: Vec<Machine>,
    stop: bool,
}

pub(super) type Shared = Arc<Mutex<Option<SheetRun>>>;

impl SheetRun {
    fn over(&self) -> bool {
        matches!(self.stage, "done" | "failed" | "cancelled" | "lost")
    }
}

/// The last sheet kept with each name: (sha256, content).
fn kept(connection: &Connection) -> Result<Vec<(String, Vec<u8>)>> {
    let mut statement = connection.prepare(
        "SELECT sha256, content FROM sheets AS one WHERE added_ms =
             (SELECT MAX(added_ms) FROM sheets WHERE name = one.name)
         ORDER BY name",
    )?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn kind_view(kind: &Kind, params: &[sheet::Param]) -> Value {
    match kind {
        Kind::Input { ends_with } => json!({ "kind": "input", "ends_with": ends_with }),
        Kind::Integer {
            min,
            max,
            not_below,
        } => json!({
            "kind": "integer", "min": min, "max": max,
            "not_below": not_below.and_then(|at| params.get(at)).map(|param| &param.name),
        }),
        Kind::Choice { of } => json!({ "kind": "choice", "of": of }),
        Kind::Text { max } => json!({ "kind": "text", "max": max }),
    }
}

impl Dashboard {
    /// The «Sheets» part of `GET /api/v1/apps`.
    pub(super) fn sheets_view(&self, connection: &Connection, now: i64) -> Result<Vec<Value>> {
        let mut announced = Vec::new();
        for node in self.nodes(connection, now)? {
            if node.state != "online" {
                continue;
            }
            let Some(jobs) = self.hub.features(&node.id).and_then(|one| one.jobs) else {
                continue;
            };
            for info in jobs.types.into_iter().filter(|info| !info.sheet.is_empty()) {
                announced.push((info.name, info.sheet, node.id.clone()));
            }
        }
        let mut list = Vec::new();
        for (sha256, content) in kept(connection)? {
            // Kept checked by `fusion type import`; one this Fusion cannot
            // read any more is left out, not shown half.
            let Ok(sheet) = sheet::read(&content) else {
                continue;
            };
            let mut same = Vec::new();
            let mut other = Vec::new();
            for (name, of, node) in &announced {
                if *name == sheet.name {
                    (if *of == sha256 { &mut same } else { &mut other }).push(node);
                }
            }
            let params: Vec<Value> = sheet
                .params
                .iter()
                .map(|param| {
                    let mut view = kind_view(&param.kind, &sheet.params);
                    view["name"] = json!(param.name);
                    view
                })
                .collect();
            let split = match sheet.split {
                Split::None => "none",
                Split::Range { .. } => "range",
                Split::Files { .. } => "files",
                Split::Blocks { .. } => "blocks",
            };
            list.push(json!({
                "name": sheet.name,
                "sha256": sha256,
                "short": crate::assign::sheet_name(&sha256),
                "params": params,
                "split": split,
                "collect": if sheet.collect == Collect::Concat { "file" } else { "folder" },
                "same": same,
                "other": other,
            }));
        }
        Ok(list)
    }

    /// `POST /api/v1/admin/app-sheet`: what is wrong is said before
    /// anything is copied.
    pub(super) fn start_sheet(
        &self,
        sha256: &str,
        values: &BTreeMap<String, String>,
        per: u64,
        out: &str,
    ) -> Result<Value> {
        if !fusion_build::artifact::is_id(sha256) {
            bail!("e_request");
        }
        let connection = crate::open_database(&self.data_dir)?;
        let content: Vec<u8> = connection
            .query_row(
                "SELECT content FROM sheets WHERE sha256 = ?1",
                [sha256],
                |row| row.get(0),
            )
            .optional()?
            .context("e_sheet_unknown")?;
        drop(connection);
        let sheet = sheet::read(&content)?;
        let (mut given, mut set) = (Vec::new(), Vec::new());
        for param in &sheet.params {
            let value = values.get(&param.name).map(|value| value.trim());
            let value = value
                .filter(|value| !value.is_empty())
                .context("e_sheet_value")?;
            match param.kind {
                Kind::Input { .. } => given.push((param.name.clone(), typed(value)?)),
                _ => set.push((param.name.clone(), value.to_owned())),
            }
        }
        if values
            .keys()
            .any(|name| !sheet.params.iter().any(|param| param.name == *name))
        {
            bail!("e_request");
        }
        let out = typed(out)?;
        if out.symlink_metadata().is_ok() {
            bail!("e_render_out");
        }
        sheets::writable(&out)?;
        let inputs = sheets::inputs_of(&sheet, given)?;
        let per = (per > 0).then_some(per);
        let trial = sheets::Request {
            sheet: &content,
            inputs: inputs.clone(),
            values: set.clone(),
            per,
            options: options(),
        };
        sheets::check(&self.data_dir, &trial)?;
        let mut current = self.sheet_run.lock().expect("sheet run lock");
        if current.as_ref().is_some_and(|run| !run.over()) {
            bail!("e_sheet_busy");
        }
        *current = Some(SheetRun {
            name: sheet.name.clone(),
            out: out.clone(),
            stage: "copying",
            message: String::new(),
            batch: String::new(),
            done: 0,
            total: 0,
            started: Instant::now(),
            ended: None,
            machines: Vec::new(),
            stop: false,
        });
        drop(current);
        let (data_dir, run) = (self.data_dir.clone(), Arc::clone(&self.sheet_run));
        std::thread::spawn(move || {
            let request = sheets::Request {
                sheet: &content,
                inputs,
                values: set,
                per,
                options: options(),
            };
            let end = follow(&data_dir, &run, request, &out);
            if let Some(run) = run.lock().expect("sheet run lock").as_mut() {
                run.ended = Some(Instant::now());
                run.stage = match &end {
                    Ok(stage) => stage,
                    Err(_) => "failed",
                };
                run.message = match end {
                    Ok("lost") => std::mem::take(&mut run.message),
                    Ok(_) => String::new(),
                    Err(error) => format!("{error:#}"),
                };
            }
        });
        Ok(json!({ "ok": true }))
    }

    /// `POST /api/v1/admin/app-sheet-stop`.
    pub(super) fn stop_sheet(&self) -> Value {
        if let Some(run) = self.sheet_run.lock().expect("sheet run lock").as_mut() {
            run.stop = true;
            if run.stage == "copying" {
                run.message = t!(
                    "It will stop when the files are copied",
                    "Se parará cuando acabe de copiar los archivos"
                );
            }
        }
        json!({ "ok": true })
    }

    /// `GET /api/v1/apps/sheet-run`: the one under way or the last one.
    pub(super) fn sheet_run_view(&self) -> Value {
        let current = self.sheet_run.lock().expect("sheet run lock");
        let Some(run) = current.as_ref() else {
            return Value::Null;
        };
        let until = run.ended.unwrap_or_else(Instant::now);
        json!({
            "name": run.name,
            "out": run.out,
            "stage": run.stage,
            "message": run.message,
            "batch": run.batch,
            "done": run.done,
            "total": run.total,
            "secs": (until - run.started).as_secs(),
            "machines": run.machines.iter().map(|one| json!({
                "name": one.name, "works": one.works, "pieces": one.pieces,
            })).collect::<Vec<_>>(),
        })
    }
}

/// `GET /api/v1/apps/sheet/<sha256>`: the file itself, for an owner to
/// authorise on their machine.
pub(super) fn sheet_file(data_dir: &Path, sha256: &str) -> Option<Vec<u8>> {
    if !fusion_build::artifact::is_id(sha256) {
        return None;
    }
    crate::open_database(data_dir)
        .ok()?
        .query_row(
            "SELECT content FROM sheets WHERE sha256 = ?1",
            [sha256],
            |row| row.get(0),
        )
        .ok()
}

/// As `fusion type run --memory auto --cpus auto`: three tries per piece, and
/// as many at once as fit.
fn options() -> SubmitOptions {
    SubmitOptions {
        node: None,
        job_type: String::new(),
        args: Vec::new(),
        timeout_secs: None,
        retries: 3,
        retry_on: Vec::new(),
        priority: 0,
        memory_max_bytes: None,
        cpu_millicores: None,
        auto_memory: true,
        auto_cpu: true,
        pids_max: None,
        min_cpus: None,
        min_memory_bytes: None,
        architectures: Vec::new(),
        files: Vec::new(),
        type_version: None,
        network: None,
        useful_for_secs: None,
        not_before_ms: None,
    }
}

/// Copies and queues, waits piece by piece and joins.
fn follow(
    data_dir: &Path,
    run: &Shared,
    request: sheets::Request<'_>,
    out: &Path,
) -> Result<&'static str> {
    let queued = sheets::submit(data_dir, request)?;
    let id = queued.batch_id;
    {
        let mut current = run.lock().expect("sheet run lock");
        let run = current.as_mut().context("no run")?;
        run.batch.clone_from(&id);
        run.total = queued.pieces;
        run.stage = "running";
    }
    watch(data_dir, run, &id, out, PATIENCE)
}

/// Follows a queued batch to its result. As with a render, a failed look (a
/// busy database) is not a failed batch until `patience` runs out.
fn watch(
    data_dir: &Path,
    run: &Shared,
    id: &str,
    out: &Path,
    patience: Duration,
) -> Result<&'static str> {
    let collect = sheets::collect_command(data_dir, id, out);
    let mut cancelled = false;
    let mut blind: Option<Instant> = None;
    loop {
        let stop = run
            .lock()
            .expect("sheet run lock")
            .as_ref()
            .is_some_and(|run| run.stop);
        let mut look = || -> Result<_> {
            if stop && !cancelled {
                batch::cancel_batch(data_dir, id)?;
                cancelled = true;
            }
            Ok((
                render::progress(data_dir, id)?,
                machines(&crate::open_database(data_dir)?, id)?,
                render::waiting_reason(data_dir, id)?,
            ))
        };
        let ((done, left, failed, total), machines, waits) = match look() {
            Ok(seen) => seen,
            Err(error) if blind.get_or_insert_with(Instant::now).elapsed() < patience => {
                if let Some(run) = run.lock().expect("sheet run lock").as_mut() {
                    run.message = render::looking_again(&error);
                }
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            Err(error) => {
                if let Some(run) = run.lock().expect("sheet run lock").as_mut() {
                    run.message = t!(
                        "the queue could not be read ({error:#}). When it ends: {collect}",
                        "no se ha podido leer la cola ({error:#}). Cuando acabe: {collect}"
                    );
                }
                return Ok("lost");
            }
        };
        blind = None;
        {
            let mut current = run.lock().expect("sheet run lock");
            let run = current.as_mut().context("no run")?;
            (run.done, run.total, run.machines) = (done, total, machines);
            run.message = waits.unwrap_or_default();
            if left == 0 && failed == 0 {
                run.stage = "saving";
            }
        }
        if left == 0 {
            if cancelled && failed > 0 {
                return Ok("cancelled");
            }
            if failed > 0 {
                let why = render::first_failure(data_dir, id)?;
                let retry = render::batch_command(data_dir, "batch retry", id, None);
                bail!(t!(
                    "{why}. What is done is kept: this repeats only the rest: {retry} ; and when it ends: {collect}",
                    "{why}. Lo hecho se conserva: esto repite solo lo que falta: {retry} ; y cuando acabe: {collect}"
                ));
            }
            sheets::collect_or_how(data_dir, id, out)?;
            return Ok("done");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Pieces each machine finished (a copy that won counts for its machine),
/// and whether it has one running now. Those that had one stay listed
/// after a cancel.
fn machines(connection: &Connection, batch: &str) -> Result<Vec<Machine>> {
    let mut statement = connection.prepare_cached(
        "SELECT COALESCE(nodes.node_name, jobs.node_id),
                COUNT(*) FILTER (WHERE jobs.state = 'completed'),
                COUNT(*) FILTER (WHERE jobs.state IN ('dispatched', 'running')) > 0
         FROM jobs LEFT JOIN nodes USING (node_id)
         WHERE batch_id = ?1 AND jobs.node_id <> ''
         GROUP BY jobs.node_id ORDER BY 1",
    )?;
    let rows = statement.query_map([batch], |row| {
        Ok(Machine {
            name: row.get(0)?,
            pieces: row.get(1)?,
            works: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use fusion_proto::v1::{CompileSupport, JobSupport, JobTypeInfo};
    use rusqlite::params;

    use super::*;
    use crate::{build::UnitHub, dashboard::Setup, shared_cache::SharedCache};

    const SHEET: &str = r#"{ "format": 1, "name": "shrink", "idempotent": true,
      "version": { "args": ["-v"], "line_starts": "shrink " },
      "params": [
        { "name": "video", "kind": "input", "ends_with": ".txt" },
        { "name": "height", "kind": "choice", "of": ["480", "720"] }
      ],
      "command": ["{in}/{video}", "{height}", "{out}/{video}"],
      "outputs": { "files": 1 },
      "split": { "by": "files", "input": "video" }, "collect": { "as": "folder" } }"#;

    /// A page with `machines` online, each announcing a type `shrink` from
    /// the sheet with that SHA-256.
    fn page(dir: &Path, machines: &[(&str, &str)]) -> Dashboard {
        crate::initialize_database(dir).expect("database");
        let hub = Arc::new(UnitHub::default());
        for (id, sheet) in machines {
            crate::open_database(dir)
                .expect("open")
                .execute(
                    "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                     VALUES (?1, ?1, '9', ?2)",
                    params![id, crate::now_unix_ms().expect("now")],
                )
                .expect("node");
            let types = vec![JobTypeInfo {
                name: "shrink".into(),
                sheet: (*sheet).into(),
                ..JobTypeInfo::default()
            }];
            let jobs = JobSupport {
                types,
                ..JobSupport::default()
            };
            hub.set_node(id, 9, Some(CompileSupport::default()), Some(jobs));
        }
        let setup = Setup {
            fingerprint: String::new(),
            ports: Vec::new(),
            mdns: None,
            announcing: false,
        };
        Dashboard::new(dir.to_owned(), hub, Arc::new(SharedCache::open(dir)), setup).expect("page")
    }

    fn kept_sheet(dir: &Path) -> String {
        let file = dir.join("shrink.json");
        std::fs::write(&file, SHEET).expect("sheet");
        sheets::import(dir, &file).expect("import");
        sheet::read(SHEET.as_bytes()).expect("read").sha256
    }

    fn until(page: &Dashboard, stage: &[&str]) -> Value {
        for _ in 0..200 {
            let view = page.sheet_run_view();
            if stage.iter().any(|one| view["stage"] == *one) {
                return view;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("not {stage:?}: {}", page.sheet_run_view());
    }

    #[test]
    fn the_list_tells_which_machines_have_that_same_sheet() {
        let dir = tempfile::tempdir().expect("dir");
        let sha = sheet::read(SHEET.as_bytes()).expect("read").sha256;
        let other = "f".repeat(64);
        let page = page(dir.path(), &[("a", &sha), ("b", &other)]);
        kept_sheet(dir.path());
        let connection = crate::open_database(dir.path()).expect("open");
        let list = page
            .sheets_view(&connection, crate::now_unix_ms().expect("now"))
            .expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(
            (&list[0]["same"], &list[0]["other"]),
            (&json!(["a"]), &json!(["b"]))
        );
        assert_eq!(
            list[0]["params"][1],
            json!({ "name": "height", "kind": "choice", "of": ["480", "720"] })
        );
        assert_eq!(
            (&list[0]["split"], &list[0]["collect"]),
            (&json!("files"), &json!("folder"))
        );
        assert_eq!(
            sheet_file(dir.path(), &sha).as_deref(),
            Some(SHEET.as_bytes())
        );
        assert!(sheet_file(dir.path(), "../x").is_none());
    }

    #[test]
    fn what_is_wrong_is_said_before_anything_is_copied() {
        let dir = tempfile::tempdir().expect("dir");
        let page = page(dir.path(), &[]);
        let sha = kept_sheet(dir.path());
        let input = dir.path().join("in");
        std::fs::create_dir(&input).expect("in");
        std::fs::write(input.join("a.txt"), "a").expect("a");
        let out = dir.path().join("out").display().to_string();
        let values = |video: &str, height: &str| {
            BTreeMap::from([
                ("video".to_owned(), video.to_owned()),
                ("height".to_owned(), height.to_owned()),
            ])
        };
        let good = values(&input.display().to_string(), "720");
        let why = |sha: &str, values: &BTreeMap<String, String>, out: &str| {
            page.start_sheet(sha, values, 0, out)
                .expect_err("refused")
                .to_string()
        };
        assert_eq!(why("nope", &good, &out), "e_request");
        assert_eq!(why(&"0".repeat(64), &good, &out), "e_sheet_unknown");
        assert_eq!(why(&sha, &values("", "720"), &out), "e_sheet_value");
        assert_eq!(why(&sha, &values("in", "720"), &out), "e_render_path");
        assert_eq!(
            why(&sha, &good, &dir.path().display().to_string()),
            "e_render_out"
        );
        let mut more = good.clone();
        more.insert("other".into(), "1".into());
        assert_eq!(why(&sha, &more, &out), "e_request");
        assert!(why(&sha, &values(&input.display().to_string(), "1080"), &out).contains("F"));
        assert_eq!(page.sheet_run_view(), Value::Null, "nothing started");
        let jobs: i64 = crate::open_database(dir.path())
            .expect("open")
            .query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
            .expect("count");
        assert_eq!(jobs, 0);
    }

    #[test]
    fn a_launch_counts_real_pieces_and_joins_them() {
        let dir = tempfile::tempdir().expect("dir");
        let sha = sheet::read(SHEET.as_bytes()).expect("read").sha256;
        let page = page(dir.path(), &[("a", &sha)]);
        kept_sheet(dir.path());
        let input = dir.path().join("in");
        std::fs::create_dir(&input).expect("in");
        for name in ["a.txt", "b.txt", "skip.mp4"] {
            std::fs::write(input.join(name), name).expect("file");
        }
        let out = dir.path().join("out");
        let values = BTreeMap::from([
            ("video".to_owned(), input.display().to_string()),
            ("height".to_owned(), "480".to_owned()),
        ]);
        page.start_sheet(&sha, &values, 0, &out.display().to_string())
            .expect("start");
        let busy = page.start_sheet(
            &sha,
            &values,
            0,
            &dir.path().join("o2").display().to_string(),
        );
        assert_eq!(busy.expect_err("one at a time").to_string(), "e_sheet_busy");
        let view = until(&page, &["running"]);
        assert_eq!(
            (&view["done"], &view["total"]),
            (&json!(0), &json!(2)),
            "{view}"
        );

        let connection = crate::open_database(dir.path()).expect("open");
        let pieces: Vec<(String, String)> = connection
            .prepare("SELECT job_id, args_json FROM jobs ORDER BY batch_first")
            .expect("pieces")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("rows")
            .collect::<rusqlite::Result<_>>()
            .expect("all");
        let store = crate::jobs::artifact_store(dir.path());
        for (at, (job, args)) in pieces.iter().enumerate() {
            let name: Vec<String> = serde_json::from_str(args).expect("args");
            let result = dir.path().join(format!("r{at}"));
            std::fs::write(&result, format!("small {}", name[0])).expect("result");
            let (sha256, size) = store.add_file(&result).expect("store");
            let outputs = json!([{ "path": name[0], "sha256": sha256, "size": size }]);
            connection
                .execute(
                    "UPDATE jobs SET state = 'completed', node_id = 'a', started_ms = 1,
                            finished_ms = ?3, outputs_json = ?2 WHERE job_id = ?1",
                    params![job, outputs.to_string(), crate::now_unix_ms().expect("now")],
                )
                .expect("end");
            if at == 0 {
                let view = until(&page, &["running"]);
                for _ in 0..100 {
                    if page.sheet_run_view()["done"] == 1 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                assert_eq!(page.sheet_run_view()["machines"][0]["pieces"], 1, "{view}");
            }
        }
        let view = until(&page, &["done", "failed"]);
        assert_eq!(view["stage"], "done", "{view}");
        assert_eq!(
            view["machines"],
            json!([{ "name": "a", "works": false, "pieces": 2 }])
        );
        let mut joined: Vec<_> = std::fs::read_dir(&out)
            .expect("out")
            .map(|one| one.expect("entry").file_name().into_string().expect("name"))
            .collect();
        joined.sort();
        assert_eq!(joined, ["a.txt", "b.txt"]);
    }

    #[test]
    fn a_failed_look_is_not_a_failed_batch() {
        // A folder with no database: it cannot be looked at.
        let dir = tempfile::tempdir().expect("dir");
        let out = dir.path().join("out");
        let run: Shared = Arc::new(Mutex::new(Some(SheetRun {
            name: String::new(),
            out: out.clone(),
            stage: "running",
            message: String::new(),
            batch: String::new(),
            done: 0,
            total: 0,
            started: Instant::now(),
            ended: None,
            machines: Vec::new(),
            stop: false,
        })));
        // Not a failure: the batch goes on, and the page says how to join it.
        let lost = watch(dir.path(), &run, "batch", &out, Duration::ZERO).expect("blind");
        assert_eq!(lost, "lost");
        let message = run
            .lock()
            .expect("lock")
            .as_ref()
            .expect("run")
            .message
            .clone();
        let collect = sheets::collect_command(dir.path(), "batch", &out);
        assert!(message.ends_with(&collect), "{message}");
        let begun = Instant::now();
        let patience = Duration::from_millis(600);
        watch(dir.path(), &run, "batch", &out, patience).expect("blind");
        assert!(begun.elapsed() >= patience);
    }

    #[test]
    fn stopping_cancels_the_batch() {
        let dir = tempfile::tempdir().expect("dir");
        let sha = sheet::read(SHEET.as_bytes()).expect("read").sha256;
        let page = page(dir.path(), &[("a", &sha)]);
        kept_sheet(dir.path());
        let input = dir.path().join("a.txt");
        std::fs::write(&input, "a").expect("a");
        let values = BTreeMap::from([
            ("video".to_owned(), input.display().to_string()),
            ("height".to_owned(), "480".to_owned()),
        ]);
        let out = dir.path().join("out");
        page.start_sheet(&sha, &values, 0, &out.display().to_string())
            .expect("start");
        until(&page, &["running"]);
        page.stop_sheet();
        let view = until(&page, &["cancelled", "failed"]);
        assert_eq!(view["stage"], "cancelled", "{view}");
        // A piece no machine took yet is not listed as a nameless machine.
        assert!(
            view["machines"]
                .as_array()
                .expect("machines")
                .iter()
                .all(|m| m["name"] != ""),
            "{view}"
        );
        assert!(!out.exists());
    }
}
