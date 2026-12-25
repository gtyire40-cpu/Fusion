//! Applications, part E: a Blender animation launched from the page, as
//! `fusion render` does it, and followed to its folder. One at a time, in
//! memory: if the Master restarts, the batch goes on and `fusion batch
//! fetch` collects it.

use std::{
    collections::{HashMap, HashSet},
    io::Read as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail};
use fusion_i18n::t;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::Dashboard;
use crate::{batch, jobs::artifact_store, render};

/// The largest frame shown on the page.
const MAX_SHOWN: u64 = 24 << 20;
/// What Blender prints when a frame is on disk.
const SAVED: &[u8] = b"Saved: '";
/// How long it keeps trying when it cannot see how the batch goes.
pub(super) const PATIENCE: Duration = Duration::from_secs(300);

/// What one machine did for it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Machine {
    name: String,
    works: bool,
    frames: u64,
    /// The last frame it left, in the store.
    image: Option<String>,
}

#[derive(Debug)]
pub(super) struct Launch {
    scene: String,
    out: PathBuf,
    /// scene, running, saving, done, failed, cancelled or lost (it goes on,
    /// but can no longer be followed from here).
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

pub(super) type Shared = Arc<Mutex<Option<Launch>>>;

impl Launch {
    fn over(&self) -> bool {
        matches!(self.stage, "done" | "failed" | "cancelled" | "lost")
    }
}

fn home() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    Ok(PathBuf::from(home.context("e_render_path")?))
}

/// A path as typed on the page: whole, or from the home folder.
pub(super) fn typed(text: &str) -> Result<PathBuf> {
    let text = text.trim();
    let path = match text.strip_prefix("~/") {
        Some(rest) => home()?.join(rest),
        None => PathBuf::from(text),
    };
    if !path.is_absolute() || text.chars().any(char::is_control) {
        bail!("e_render_path");
    }
    Ok(path)
}

/// The Blender that checks the scene here: the one in the PATH, or the one
/// this machine's owner set for its own Worker. Never one the page names.
fn blender_here() -> Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut all = std::env::split_paths(&path).map(|dir| dir.join("blender"));
    if let Some(found) = all.find(|path| path.is_file()) {
        return Ok(found);
    }
    let types = fusion_network::default_data_dir()?.join("job-types.json");
    let types: Value = std::fs::read(types)
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default();
    types
        .as_object()
        .into_iter()
        .flat_map(|types| types.values())
        .find(|spec| spec["adapter"] == "blender")
        .and_then(|spec| spec["program"].as_str().map(PathBuf::from))
        .filter(|path| path.is_file())
        .context("e_render_blender")
}

impl Dashboard {
    /// `POST /api/v1/admin/app-render`.
    pub(super) fn start_render(&self, scene: &str, frames: &str, out: &str) -> Result<Value> {
        let scene = typed(scene)?;
        let name = scene.file_name().unwrap_or_default().to_string_lossy();
        if !name.ends_with(".blend") || !scene.is_file() {
            bail!("e_render_scene");
        }
        let name = name.into_owned();
        let frames = match frames.trim() {
            "" => None,
            text => {
                let range = batch::parse_range(text).ok();
                Some(range.context("e_render_frames")?)
            }
        };
        let out = typed(out)?;
        if out.symlink_metadata().is_ok() {
            bail!("e_render_out");
        }
        // Before hours of work, not after them.
        if tempfile::tempfile_in(fusion_build::artifact::nearest(&out)).is_err() {
            bail!("e_render_write");
        }
        let blender = blender_here()?;
        let mut current = self.launch.lock().expect("launch lock");
        if current.as_ref().is_some_and(|launch| !launch.over()) {
            bail!("e_render_busy");
        }
        *current = Some(Launch {
            scene: name,
            out: out.clone(),
            stage: "scene",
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
        let options = render::RenderOptions {
            scene,
            frames,
            per: None,
            blender,
            blender_version: None,
            out: None,
            not_before_ms: None,
            wait: false,
            timeout_secs: None,
            retries: 3,
        };
        let (data_dir, launch) = (self.data_dir.clone(), Arc::clone(&self.launch));
        std::thread::spawn(move || {
            let end = follow(&data_dir, &launch, &options);
            if let Some(launch) = launch.lock().expect("launch lock").as_mut() {
                launch.ended = Some(Instant::now());
                launch.stage = match &end {
                    Ok(stage) => stage,
                    Err(_) => "failed",
                };
                launch.message = match end {
                    Ok("lost") => std::mem::take(&mut launch.message),
                    Ok(_) => String::new(),
                    Err(error) => format!("{error:#}"),
                };
            }
        });
        Ok(json!({ "ok": true }))
    }

    /// `POST /api/v1/admin/app-render-stop`.
    pub(super) fn stop_render(&self) -> Value {
        if let Some(launch) = self.launch.lock().expect("launch lock").as_mut() {
            launch.stop = true;
            if launch.stage == "scene" {
                launch.message = t!(
                    "It will stop when Blender finishes reading the scene",
                    "Se parará cuando Blender acabe de leer la escena"
                );
            }
        }
        json!({ "ok": true })
    }

    /// `GET /api/v1/apps/render`: the one under way or the last one.
    pub(super) fn render_view(&self) -> Value {
        let current = self.launch.lock().expect("launch lock");
        let Some(launch) = current.as_ref() else {
            return Value::Null;
        };
        let until = launch.ended.unwrap_or_else(Instant::now);
        json!({
            "scene": launch.scene,
            "out": launch.out,
            "stage": launch.stage,
            "message": launch.message,
            "batch": launch.batch,
            "done": launch.done,
            "total": launch.total,
            "secs": (until - launch.started).as_secs(),
            "machines": launch.machines.iter().map(|one| json!({
                "name": one.name, "works": one.works, "frames": one.frames, "image": one.image,
            })).collect::<Vec<_>>(),
        })
    }

    /// `GET /api/v1/apps/render/<id>`: one of the frames the page shows.
    pub(super) fn render_image(&self, id: &str) -> Option<Vec<u8>> {
        let current = self.launch.lock().expect("launch lock");
        let mut shown = current.as_ref()?.machines.iter();
        shown.find(|one| one.image.as_deref() == Some(id))?;
        drop(current);
        let file = std::fs::File::open(artifact_store(&self.data_dir).path(id)?).ok()?;
        let mut bytes = Vec::new();
        let mut reader = zstd::stream::read::Decoder::new(file)
            .ok()?
            .take(MAX_SHOWN + 1);
        reader.read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 <= MAX_SHOWN).then_some(bytes)
    }
}

/// `GET /api/v1/apps/scenes`: the .blend files of the home folder, the last
/// changed first, to choose from instead of typing.
pub(super) fn scenes() -> Value {
    let Ok(home) = home() else {
        return json!([]);
    };
    let found = scenes_in(&home, Duration::from_secs(2));
    json!(
        found
            .iter()
            .take(100)
            .map(|(_, path)| path)
            .collect::<Vec<_>>()
    )
}

fn scenes_in(home: &Path, most: Duration) -> Vec<(SystemTime, PathBuf)> {
    let (start, mut found) = (Instant::now(), Vec::new());
    // Level by level: with a huge home, the time goes to the near folders.
    let mut level = vec![home.to_owned()];
    for _ in 0..6 {
        let mut next = Vec::new();
        for dir in level {
            if start.elapsed() > most {
                break;
            }
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = entry.file_name();
                // file_type does not follow links: no loops.
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if name.to_string_lossy().starts_with('.') {
                    continue;
                } else if kind.is_dir() {
                    next.push(entry.path());
                } else if kind.is_file() && name.to_string_lossy().ends_with(".blend") {
                    let when = entry.metadata().and_then(|data| data.modified());
                    found.push((when.unwrap_or(SystemTime::UNIX_EPOCH), entry.path()));
                }
            }
        }
        level = next;
    }
    found.sort_by(|a, b| b.cmp(a));
    found
}

/// Checks the scene, queues it, waits for it and saves its frames.
fn follow(
    data_dir: &Path,
    launch: &Shared,
    options: &render::RenderOptions,
) -> Result<&'static str> {
    let stopped = || {
        let current = launch.lock().expect("launch lock");
        current.as_ref().is_some_and(|launch| launch.stop)
    };
    let Some((id, (first, last))) = render::queue(data_dir, options, &stopped)? else {
        return Ok("cancelled");
    };
    {
        let mut current = launch.lock().expect("launch lock");
        let launch = current.as_mut().context("no launch")?;
        launch.batch.clone_from(&id);
        launch.total = last - first + 1;
        launch.stage = "running";
    }
    watch(data_dir, launch, &id, PATIENCE)
}

/// Follows a queued batch to its folder. A failed look (a busy database) is
/// not a failed render: only after `patience` of them does it give up.
fn watch(data_dir: &Path, launch: &Shared, id: &str, patience: Duration) -> Result<&'static str> {
    let mut cancelled = false;
    let mut logs = HashMap::new();
    let mut blind: Option<Instant> = None;
    let out = {
        let current = launch.lock().expect("launch lock");
        current.as_ref().context("no launch")?.out.clone()
    };
    let fetch = render::batch_command(data_dir, "batch fetch", id, Some(&out));
    loop {
        let stop = {
            let current = launch.lock().expect("launch lock");
            current.as_ref().is_some_and(|launch| launch.stop)
        };
        let mut look = || -> Result<_> {
            if stop && !cancelled {
                batch::cancel_batch(data_dir, id)?;
                cancelled = true;
            }
            let (_, left, failed, _) = render::progress(data_dir, id)?;
            let seen = machines(&crate::open_database(data_dir)?, id, &mut logs)?;
            Ok((left, failed, seen, render::waiting_reason(data_dir, id)?))
        };
        let (left, failed, (done, machines), waits) = match look() {
            Ok(seen) => seen,
            Err(error) if blind.get_or_insert_with(Instant::now).elapsed() < patience => {
                if let Some(launch) = launch.lock().expect("launch lock").as_mut() {
                    launch.message = render::looking_again(&error);
                }
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            Err(error) => {
                if let Some(launch) = launch.lock().expect("launch lock").as_mut() {
                    // The command goes last, so that it can be copied whole.
                    launch.message = t!(
                        "the queue could not be read ({error:#}). When it ends: {fetch}",
                        "no se ha podido leer la cola ({error:#}). Cuando acabe: {fetch}"
                    );
                }
                return Ok("lost");
            }
        };
        blind = None;
        {
            let mut current = launch.lock().expect("launch lock");
            let launch = current.as_mut().context("no launch")?;
            launch.done = done.min(launch.total);
            launch.machines = machines;
            launch.message = waits.unwrap_or_default();
            if left == 0 && failed == 0 {
                launch.stage = "saving";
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
                    "{why}. What is done is kept: this repeats only the rest: {retry} ; and when it ends: {fetch}",
                    "{why}. Lo hecho se conserva: esto repite solo lo que falta: {retry} ; y cuando acabe: {fetch}"
                ));
            }
            if let Err(error) = batch::fetch_batch(data_dir, id, Some(out), false) {
                bail!(t!(
                    "the frames are done but could not be saved ({error:#}); to try again: {fetch}",
                    "los fotogramas están hechos pero no se han podido guardar ({error:#}); para repetirlo: {fetch}"
                ));
            }
            return Ok("done");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// How much of a running piece's output has been read.
#[derive(Default)]
struct Reading {
    seq: i64,
    /// The end of what was read: a mark may be cut in two.
    tail: Vec<u8>,
    saved: u64,
}

/// The frames ready (those of the pieces that ended, and those the running
/// ones say they have saved) and what each machine did.
fn machines(
    connection: &Connection,
    batch: &str,
    logs: &mut HashMap<(String, i64), Reading>,
) -> Result<(u64, Vec<Machine>)> {
    let mut statement = connection.prepare_cached(
        "SELECT jobs.job_id, jobs.node_id, COALESCE(nodes.node_name, ''), jobs.state,
                jobs.batch_last - jobs.batch_first + 1, jobs.outputs_json,
                jobs.batch_first, jobs.attempts
         FROM jobs LEFT JOIN nodes USING (node_id)
         WHERE batch_id = ?1 AND state IN ('completed', 'dispatched', 'running')
         ORDER BY state != 'completed', jobs.finished_ms, copy_of IS NOT NULL",
    )?;
    // A piece with a copy counts once: the run that ended first.
    let mut pieces = HashSet::new();
    let mut all: Vec<(String, Machine)> = Vec::new();
    let mut done = 0;
    let mut rows = statement.query([batch])?;
    while let Some(row) = rows.next()? {
        let (job, node, state): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(3)?);
        let size: u64 = row.get(4)?;
        if !pieces.insert(row.get::<_, i64>(6)?) {
            continue;
        }
        let at = match all.iter().position(|(id, _)| *id == node) {
            Some(at) => at,
            None => {
                let name = row.get(2)?;
                all.push((
                    node,
                    Machine {
                        name,
                        ..Machine::default()
                    },
                ));
                all.len() - 1
            }
        };
        let machine = &mut all[at].1;
        let frames = if state == "completed" {
            let outputs: Option<String> = row.get(5)?;
            let entries: Vec<fusion_build::artifact::Entry> = outputs
                .and_then(|json| serde_json::from_str(&json).ok())
                .unwrap_or_default();
            let last = entries.into_iter().filter(|one| {
                one.path.to_ascii_lowercase().ends_with(".png") && one.size <= MAX_SHOWN
            });
            if let Some(last) = last.max_by(|a, b| a.path.cmp(&b.path)) {
                machine.image = Some(last.sha256);
            }
            size
        } else {
            machine.works = true;
            // Each attempt starts the piece again.
            let attempt: i64 = row.get(7)?;
            let read = logs.entry((job.clone(), attempt)).or_default();
            read_saved(connection, &job, attempt, read)?;
            read.saved.min(size)
        };
        machine.frames += frames;
        done += frames;
    }
    all.sort_by(|a, b| a.1.name.cmp(&b.1.name));
    Ok((done, all.into_iter().map(|(_, machine)| machine).collect()))
}

fn read_saved(connection: &Connection, job: &str, attempt: i64, read: &mut Reading) -> Result<()> {
    let mut statement = connection.prepare_cached(
        "SELECT seq, data FROM job_logs WHERE job_id = ?1 AND seq > ?2 AND stream = 'stdout'
           AND (attempt IS NULL OR attempt = ?3)
         ORDER BY seq",
    )?;
    let mut rows = statement.query(params![job, read.seq, attempt])?;
    while let Some(row) = rows.next()? {
        read.seq = row.get(0)?;
        read.tail.extend(row.get::<_, Vec<u8>>(1)?);
        let marks = read.tail.windows(SAVED.len()).filter(|part| *part == SAVED);
        read.saved += marks.count() as u64;
        // Shorter than a mark, so none is counted twice.
        let keep = read.tail.len().min(SAVED.len() - 1);
        read.tail.drain(..read.tail.len() - keep);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scenes_of_the_home_folder_the_last_first() {
        let home = tempfile::tempdir().expect("home");
        for name in ["a.blend", "x/y/b.blend", ".cache/c.blend", "x/b.blend1"] {
            let path = home.path().join(name);
            std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
            std::fs::write(&path, "x").expect("file");
        }
        let old = std::fs::File::open(home.path().join("a.blend")).expect("file");
        old.set_modified(SystemTime::UNIX_EPOCH).expect("time");
        // A folder that contains itself does not hang it.
        std::os::unix::fs::symlink(home.path(), home.path().join("x/loop")).expect("link");
        let found: Vec<_> = scenes_in(home.path(), Duration::from_secs(5))
            .into_iter()
            .map(|(_, path)| path)
            .collect();
        let expected = ["x/y/b.blend", "a.blend"].map(|name| home.path().join(name));
        assert_eq!(found, expected);
    }

    #[test]
    fn frames_are_counted_as_blender_saves_them() {
        let dir = tempfile::tempdir().expect("dir");
        crate::initialize_database(dir.path()).expect("database");
        let connection = crate::open_database(dir.path()).expect("open");
        let job = |id: &str, node: &str, state: &str, (first, last): (u64, u64), out: &str| {
            connection
                .execute(
                    "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                       created_ms, batch_id, batch_first, batch_last, outputs_json)
                     VALUES (?1, ?2, 'blender-render', '[]', 60, ?3, 1, 'batch', ?4, ?5, ?6)",
                    params![id, node, state, first, last, out],
                )
                .expect("job");
        };
        let sha = |n: u8| format!("{n:064x}");
        let png =
            |n: u8| json!({ "path": format!("frame_{n:04}.png"), "sha256": sha(n), "size": 9 });
        let outputs = json!([png(1), png(2)]).to_string();
        job("one", "a", "completed", (1, 2), &outputs);
        job("two", "a", "running", (3, 6), "[]");
        job("three", "b", "queued", (7, 8), "[]");
        let log = |stream: &str, text: &str| {
            connection
                .execute(
                    "INSERT INTO job_logs (job_id, stream, data, received_ms) VALUES ('two', ?1, ?2, 1)",
                    params![stream, text.as_bytes()],
                )
                .expect("log");
        };
        let mut logs = HashMap::new();
        // One whole and one cut in two; what goes to stderr does not count.
        log("stdout", "Saved: '/tmp/3.png'\nTime: 1\nSav");
        log("stderr", "Saved: 'no'");
        assert_eq!(machines(&connection, "batch", &mut logs).expect("one").0, 3);
        log("stdout", "ed: '/tmp/4.png'\n");
        let (done, all) = machines(&connection, "batch", &mut logs).expect("two");
        assert_eq!((done, all.len()), (4, 1));
        assert_eq!(all[0].frames, 4);
        assert!(all[0].works);
        assert_eq!(all[0].image, Some(sha(2)));
        // Read again, nothing new: the same.
        assert_eq!(
            machines(&connection, "batch", &mut logs).expect("again").0,
            4
        );
    }

    #[test]
    fn a_copy_counts_for_its_piece_and_an_attempt_from_zero() {
        let dir = tempfile::tempdir().expect("dir");
        crate::initialize_database(dir.path()).expect("database");
        let connection = crate::open_database(dir.path()).expect("open");
        connection
            .execute_batch(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   created_ms, finished_ms, batch_id, batch_first, batch_last,
                                   outputs_json, copy_of, attempts)
                 VALUES ('one', 'slow', 'x', '[]', 60, 'running', 1, NULL, 'b', 1, 4, NULL, NULL, 1),
                        ('two', 'fast', 'x', '[]', 60, 'completed', 2, 9, 'b', 1, 4, '[]', 'one', 1),
                        ('again', 'fast', 'x', '[]', 60, 'running', 1, NULL, 'b', 5, 8, NULL, NULL, 1)",
            )
            .expect("jobs");
        let log = |job: &str, attempt: i64, text: &str| {
            connection
                .execute(
                    "INSERT INTO job_logs (job_id, stream, data, received_ms, attempt)
                     VALUES (?1, 'stdout', ?2, 1, ?3)",
                    params![job, text.as_bytes(), attempt],
                )
                .expect("log");
        };
        let mut logs = HashMap::new();
        let mut done = || machines(&connection, "b", &mut logs).expect("machines").0;
        // The copy ended first: its piece is done, once, also while the
        // original is being stopped and after.
        log("one", 1, "Saved: '1'\nSaved: '2'\n");
        log("again", 1, "Saved: '5'\nSaved: '6'\nSaved: '7'\n");
        assert_eq!(done(), 4 + 3);
        connection
            .execute(
                "UPDATE jobs SET state = 'cancelled' WHERE job_id = 'one'",
                [],
            )
            .expect("cancelled");
        assert_eq!(done(), 4 + 3);
        connection
            .execute("UPDATE jobs SET attempts = 2 WHERE job_id = 'again'", [])
            .expect("again");
        assert_eq!(done(), 4);
        log("again", 2, "Saved: '5'\n");
        assert_eq!(done(), 4 + 1);
    }

    fn launched(out: PathBuf) -> Launch {
        Launch {
            scene: String::new(),
            out,
            stage: "scene",
            message: String::new(),
            batch: String::new(),
            done: 0,
            total: 0,
            started: Instant::now(),
            ended: None,
            machines: Vec::new(),
            stop: false,
        }
    }

    #[test]
    fn a_failed_look_is_not_a_failed_render() {
        let dir = tempfile::tempdir().expect("dir");
        crate::initialize_database(dir.path()).expect("database");
        let connection = crate::open_database(dir.path()).expect("open");
        connection
            .execute(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   created_ms, batch_id, batch_first, batch_last, batch_pieces)
                 VALUES ('one', 'a', 'x', '[]', 60, 'running', 1, 'batch', 1, 4, 1)",
                [],
            )
            .expect("job");
        let rename = |from: &str, to: &str| {
            connection
                .execute_batch(&format!("ALTER TABLE {from} RENAME TO {to}"))
                .expect("rename");
        };
        rename("jobs", "away");
        let launch: Shared = Arc::new(Mutex::new(Some(launched(dir.path().join("out")))));
        let out = dir.path().join("out");
        let fetch = render::batch_command(dir.path(), "batch fetch", "batch", Some(&out));
        // Not a failure: the batch goes on, and the page says how to fetch it.
        let lost = watch(dir.path(), &launch, "batch", Duration::ZERO).expect("no patience");
        assert_eq!(lost, "lost");
        let message = launch
            .lock()
            .expect("lock")
            .as_ref()
            .expect("launch")
            .message
            .clone();
        assert!(message.ends_with(&fetch), "{message}");
        std::thread::scope(|scope| {
            let follows = scope.spawn(|| watch(dir.path(), &launch, "batch", PATIENCE));
            std::thread::sleep(Duration::from_millis(700));
            assert!(!follows.is_finished());
            rename("away", "jobs");
            connection
                .execute("UPDATE jobs SET state = 'failed'", [])
                .expect("failed");
            // It saw how the batch ended, not that it could not look.
            let error = follows.join().expect("thread").expect_err("the job failed");
            let error = format!("{error:#}");
            assert!(error.contains("fusion batch retry"), "{error}");
            assert!(error.ends_with(&fetch), "{error}");
        });
    }

    #[test]
    fn frames_that_cannot_be_saved_say_how_to_save_them() {
        let dir = tempfile::tempdir().expect("dir");
        crate::initialize_database(dir.path()).expect("database");
        let source = dir.path().join("a file");
        std::fs::write(&source, "frame").expect("frame");
        let (sha256, size) = artifact_store(dir.path())
            .add_file(&source)
            .expect("stored");
        let outputs = json!([{ "path": "frame_000001.png", "sha256": sha256, "size": size }]);
        crate::open_database(dir.path())
            .expect("open")
            .execute(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   created_ms, batch_id, batch_first, batch_last, batch_pieces,
                                   outputs_json)
                 VALUES ('one', 'a', 'x', '[]', 60, 'completed', 1, 'batch', 1, 1, 1, ?1)",
                [outputs.to_string()],
            )
            .expect("job");
        // A file stands where the folder should be.
        let out = source.join("mine");
        let launch: Shared = Arc::new(Mutex::new(Some(launched(out.clone()))));
        let error = watch(dir.path(), &launch, "batch", PATIENCE).expect_err("not saved");
        let error = format!("{error:#}");
        let fetch = render::batch_command(dir.path(), "batch fetch", "batch", Some(&out));
        assert!(
            error.contains("could not be saved") && error.ends_with(&fetch),
            "{error}"
        );
    }

    #[test]
    fn a_render_stopped_while_the_scene_is_read_queues_nothing() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("dir");
        crate::initialize_database(dir.path()).expect("database");
        let (scene, blender) = (dir.path().join("a.blend"), dir.path().join("blender"));
        std::fs::write(&scene, "x").expect("scene");
        std::fs::write(
            &blender,
            "#!/bin/sh\necho FUSION-VERSION:9.9.9\necho FUSION-FRAMES:1-6\n",
        )
        .expect("blender");
        std::fs::set_permissions(&blender, std::fs::Permissions::from_mode(0o755)).expect("mode");
        let options = render::RenderOptions {
            scene,
            frames: None,
            per: None,
            blender,
            blender_version: None,
            out: None,
            not_before_ms: None,
            wait: false,
            timeout_secs: None,
            retries: 0,
        };
        let mut asked = launched(dir.path().join("out"));
        asked.stop = true;
        let launch: Shared = Arc::new(Mutex::new(Some(asked)));
        assert_eq!(
            follow(dir.path(), &launch, &options).expect("stopped"),
            "cancelled"
        );
        let jobs: i64 = crate::open_database(dir.path())
            .expect("open")
            .query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
            .expect("count");
        assert_eq!(jobs, 0);
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_told_before_the_render() {
        let dir = tempfile::tempdir().expect("dir");
        let page = Dashboard::new(
            dir.path().to_owned(),
            Arc::new(crate::build::UnitHub::default()),
            Arc::new(crate::shared_cache::SharedCache::open(dir.path())),
            super::super::Setup {
                fingerprint: String::new(),
                ports: Vec::new(),
                mdns: None,
                announcing: false,
            },
        )
        .expect("page");
        let scene = dir.path().join("a.blend");
        std::fs::write(&scene, "x").expect("scene");
        let start = |out: &str| {
            let out = dir.path().join(out).display().to_string();
            page.start_render(&scene.display().to_string(), "", &out)
        };
        // The scene is a file, so no folder can be made in it.
        let error = start("a.blend/new/out").expect_err("not a folder");
        assert_eq!(error.to_string(), "e_render_write");
        assert!(page.render_view().is_null());
        assert!(!dir.path().join("new").exists());
    }

    #[test]
    fn only_whole_paths_are_taken() {
        assert!(typed("escena.blend").is_err());
        assert!(typed("").is_err());
        assert!(typed("/a\nb").is_err());
        assert_eq!(
            typed(" /a/b c.blend ").expect("path"),
            Path::new("/a/b c.blend")
        );
        assert!(typed("~/x").expect("home").is_absolute());
    }
}
