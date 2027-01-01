//! Applications, part D: trying one for real. A small sample that comes
//! with Fusion runs on every machine set up for the application, one at a
//! time per machine and as any other job, and the results are compared.
//! The page draws each step when its machine answers. One check at a time,
//! in memory: a Master that restarts forgets the window, not the jobs,
//! whose end goes to the library by itself (see `note_app_check`).
//!
//! An application Fusion can only make room for (Brave, a game…) runs
//! nothing: whoever is there opens it and closes it, and the check is that
//! the Master sees that machine stop taking jobs and take them again. While
//! it is open its machine watches it, for the diagnosis; the applications of
//! the library can be diagnosed the same way.

use std::{
    io::Read as _,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::Dashboard;

mod choose;
mod compile;
mod diagnosis;
use crate::build::UnitHub;
use crate::jobs::{SubmitOptions, artifact_store, queue_job, truncate};
pub(crate) use compile::master_compiler;
pub(super) use diagnosis::{diagnosed, ensure_schema};

/// Fusion's own cube: 256 × 160, Cycles on the CPU, 24 samples.
const SAMPLE: &[u8] = include_bytes!("sample.blend");
const SAMPLE_NAME: &str = "sample.blend";
/// A machine may take this long to start it, and as long to do it.
const STEP: Duration = Duration::from_secs(120);
/// The longest an application is watched while it is used.
const WATCHED: Duration = Duration::from_secs(600);
/// Two processors never do exactly the same sums: measured between a Ryzen,
/// an i5-520M and a third one, the furthest channel was 13 of 255 away and
/// 0.1 % of them differed at all. Far apart is over 16, in 1 of 1000 pixels.
const FAR: u16 = 16 * 257;
const FAR_SHARE: f64 = 0.001;

#[derive(Clone, Debug)]
struct Run {
    node: String,
    name: String,
    version: String,
    job: String,
    /// The job's state, and why it ended badly.
    state: String,
    reason: String,
    ms: Option<i64>,
    /// Its frame, in the store.
    image: Option<String>,
    /// Compiling: the size of its object file.
    bytes: Option<u64>,
}

#[derive(Debug)]
pub(super) struct Check {
    app: String,
    /// What is done: "frames" (Blender) or "room".
    kind: &'static str,
    runs: Vec<Run>,
    /// Set up for it, but not taking jobs now: its name and why.
    skipped: Vec<(String, &'static str)>,
    compared: &'static str,
    /// The largest share of pixels far apart, of 1.
    apart: f64,
    result: Option<&'static str>,
    stop: bool,
    /// Only a diagnosis: of one of the library's, which has its own check.
    only_seen: bool,
    /// Watched enough: what there is, is the diagnosis.
    enough: bool,
    /// What its machine sees of it (see `diagnosis`), and the last time.
    seen: Option<Value>,
    before: Option<Value>,
    /// On this Master's own machine.
    here: bool,
    /// What its machine calls it: its checks are kept by it.
    key: String,
    /// Fusion opens it, or tells whoever is there to.
    opens: bool,
}

/// To choose one of these machines.
fn names<T>(having: &[(super::NodeView, T)]) -> Vec<Value> {
    having
        .iter()
        .map(|(one, _)| json!({ "id": one.id, "name": one.alias.as_ref().unwrap_or(&one.name) }))
        .collect()
}

pub(super) type Shared = Arc<Mutex<Option<Check>>>;

fn ended(state: &str) -> bool {
    !matches!(state, "queued" | "dispatched" | "running")
}

impl Dashboard {
    /// `POST /api/v1/admin/app-check`. `node`: only for those that make
    /// room, where it is opened; with several and none chosen, the answer
    /// is the list to choose from.
    /// `only_seen`: only the diagnosis, also of one of the library's.
    pub(super) fn start_check(&self, app: &str, node: &str, only_seen: bool) -> Result<Value> {
        let mut current = self.check.lock().expect("check lock");
        if current.as_ref().is_some_and(|check| check.result.is_none()) {
            bail!("e_check_busy");
        }
        let connection = crate::open_database(&self.data_dir)?;
        if only_seen {
            self.start_room(&connection, &mut current, app, node, true)
        } else if app == "blender" {
            self.start_frames(&connection, &mut current)
        } else if app == compile::APP {
            self.start_compile(&connection, &mut current)
        } else {
            self.start_room(&connection, &mut current, app, node, false)
        }
    }

    fn start_frames(&self, connection: &Connection, current: &mut Option<Check>) -> Result<Value> {
        let (mut ready, mut skipped) = (Vec::new(), Vec::new());
        for node in self.nodes(connection, crate::now_unix_ms()?)? {
            if node.state != "online" {
                continue;
            }
            let version = self.hub.features(&node.id).and_then(|features| {
                let types = features.jobs?.types;
                let render = fusion_build::blender::RENDER_TYPE;
                let info = types.into_iter().find(|info| info.name == render)?;
                Some(truncate(&info.version, 128))
            });
            let Some(version) = version else { continue };
            let name = node.alias.unwrap_or(node.name);
            // It would wait there for its owner, not for the machine.
            match (node.paused, node.drained, node.busy) {
                (true, ..) => skipped.push((name, "paused")),
                (_, true, _) => skipped.push((name, "drained")),
                (.., true) => skipped.push((name, "busy")),
                _ => ready.push((node.id, name, version)),
            }
        }
        if ready.is_empty() {
            bail!(if skipped.is_empty() {
                "e_check_none"
            } else {
                "e_check_held"
            });
        }
        let folder = tempfile::tempdir()?;
        let sample = folder.path().join(SAMPLE_NAME);
        std::fs::write(&sample, SAMPLE)?;
        let mut runs = Vec::new();
        for (node, name, version) in ready {
            let (job, _) = queue_job(
                &self.data_dir,
                SubmitOptions {
                    node: Some(node.clone()),
                    job_type: fusion_build::blender::RENDER_TYPE.to_owned(),
                    args: vec![SAMPLE_NAME.to_owned(), "1".to_owned(), "1".to_owned()],
                    timeout_secs: Some(STEP.as_secs()),
                    retries: 0,
                    retry_on: Vec::new(),
                    // Somebody is watching, and it lasts seconds.
                    priority: 1,
                    memory_max_bytes: None,
                    cpu_millicores: None,
                    auto_memory: false,
                    auto_cpu: false,
                    pids_max: None,
                    min_cpus: None,
                    min_memory_bytes: None,
                    architectures: Vec::new(),
                    files: vec![(sample.clone(), SAMPLE_NAME.to_owned())],
                    type_version: None,
                    network: None,
                    useful_for_secs: None,
                    not_before_ms: None,
                },
            )?;
            runs.push(Run {
                node,
                name,
                version,
                job,
                state: "queued".to_owned(),
                reason: String::new(),
                ms: None,
                image: None,
                bytes: None,
            });
        }
        *current = Some(Check {
            app: "blender".to_owned(),
            kind: "frames",
            runs,
            skipped,
            compared: "waiting",
            apart: 0.0,
            result: None,
            stop: false,
            only_seen: false,
            enough: false,
            seen: None,
            before: None,
            here: false,
            key: String::new(),
            opens: false,
        });
        self.watch(follow);
        Ok(json!({ "ok": true }))
    }

    /// Runs `follow` until the check ends, in a thread of its own.
    fn watch(&self, follow: impl FnOnce(&Path, &Shared) -> Result<()> + Send + 'static) {
        let (data_dir, check) = (self.data_dir.clone(), Arc::clone(&self.check));
        std::thread::spawn(move || {
            if let Err(error) = follow(&data_dir, &check) {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Checking an application stopped: {error:#}",
                        "La prueba de una aplicación se ha parado: {error:#}"
                    )
                );
                if let Some(check) = check.lock().expect("check lock").as_mut() {
                    check.result.get_or_insert("failed");
                }
            }
        });
    }

    fn start_room(
        &self,
        connection: &Connection,
        current: &mut Option<Check>,
        app: &str,
        node: &str,
        only_seen: bool,
    ) -> Result<Value> {
        // The library's own names are not a menu entry's to take.
        if !only_seen && super::apps::is_known(app) {
            bail!("e_check_app");
        }
        let (app, mut having) = self.having(connection, app)?;
        having.retain(|(one, _)| node.is_empty() || one.id == node);
        if having.len() > 1 {
            return Ok(json!({ "ok": true, "choose": names(&having) }));
        }
        let Some((one, found)) = having.pop() else {
            bail!("e_check_app");
        };
        let features = self.hub.features(&one.id);
        let here = features
            .as_ref()
            .is_some_and(|features| crate::placement::same_machine(&features.compile.machine));
        let usable = features
            .as_ref()
            .is_some_and(|features| features.apps.as_ref().is_some_and(|list| list.usable));
        // Something else is open there: who would have made room?
        if one.busy && !usable {
            bail!("e_check_open");
        }
        // A Worker from before does not know how to watch.
        let watches = features
            .is_some_and(|features| features.protocol >= fusion_network::protocol::ATTEMPTS);
        if only_seen && !watches {
            bail!("e_check_old");
        }
        // Where its owner lets it, Fusion opens it: watching it is the check,
        // without marking it to make room. What needs a terminal is opened by
        // whoever is there.
        let only_seen = only_seen || usable;
        if watches {
            let seconds = u32::try_from(WATCHED.as_secs()).expect("ten minutes");
            let start = usable && found.category != "terminal";
            self.hub.request_observe(&one.id, &found.id, seconds, start);
        }
        let key = super::apps::known_key(&found.id).map_or(found.id, str::to_owned);
        *current = Some(Check {
            only_seen,
            opens: usable,
            // Nothing to wait for: only the room it makes is checked.
            enough: !watches,
            seen: None,
            before: diagnosis::plain(connection, &key, &one.id)?,
            here,
            key,
            app,
            kind: "room",
            runs: vec![Run {
                node: one.id,
                name: one.alias.unwrap_or(one.name),
                version: String::new(),
                job: String::new(),
                state: "open".to_owned(),
                reason: String::new(),
                ms: None,
                image: None,
                bytes: None,
            }],
            skipped: Vec::new(),
            compared: "none",
            apart: 0.0,
            result: None,
            stop: false,
        });
        let hub = Arc::clone(&self.hub);
        self.watch(move |data_dir, check| follow_room(data_dir, &hub, check, STEP));
        Ok(json!({ "ok": true }))
    }

    /// `POST /api/v1/admin/app-check-stop`.
    pub(super) fn stop_check(&self) -> Value {
        if let Some(check) = self.check.lock().expect("check lock").as_mut() {
            check.stop = true;
        }
        json!({ "ok": true })
    }

    /// `POST /api/v1/admin/app-check-enough`: the diagnosis is what was seen
    /// until now.
    pub(super) fn enough(&self) -> Value {
        if let Some(check) = self.check.lock().expect("check lock").as_mut() {
            check.enough = true;
        }
        json!({ "ok": true })
    }

    /// `GET /api/v1/apps/check`: the one under way or the last one.
    pub(super) fn check_view(&self) -> Value {
        let current = self.check.lock().expect("check lock");
        let Some(check) = current.as_ref() else {
            return Value::Null;
        };
        json!({
            "app": check.app,
            "kind": check.kind,
            "result": check.result,
            "only_seen": check.only_seen,
            "enough": check.enough,
            "seen": check.seen,
            "opens": check.opens,
            "before": check.before,
            "compared": check.compared,
            "apart": check.apart,
            "skipped": check.skipped.iter()
                .map(|(name, why)| json!({ "name": name, "why": why })).collect::<Vec<_>>(),
            "runs": check.runs.iter().map(|run| json!({
                "node": run.node, "name": run.name, "version": run.version, "job": run.job,
                "state": run.state, "reason": run.reason, "ms": run.ms,
                "image": run.image.is_some(), "bytes": run.bytes,
            })).collect::<Vec<_>>(),
        })
    }

    /// `GET /api/v1/apps/check/<job>`: the frame that job made.
    pub(super) fn check_image(&self, job: &str) -> Option<Vec<u8>> {
        let image = {
            let current = self.check.lock().expect("check lock");
            let runs = &current.as_ref()?.runs;
            runs.iter().find(|run| run.job == job)?.image.clone()?
        };
        stored(&self.data_dir, &image)
    }
}

/// A frame of the sample from the store: it came from a Worker, so no more
/// than one can weigh.
fn stored(data_dir: &Path, id: &str) -> Option<Vec<u8>> {
    const MOST: u64 = 4 << 20;
    let file = std::fs::File::open(artifact_store(data_dir).path(id)?).ok()?;
    let mut bytes = Vec::new();
    let mut reader = zstd::stream::read::Decoder::new(file).ok()?.take(MOST + 1);
    reader.read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MOST && bytes.starts_with(b"\x89PNG\r\n\x1a\n")).then_some(bytes)
}

/// Follows the jobs to their end, then compares.
fn follow(data_dir: &Path, check: &Shared) -> Result<()> {
    let connection = crate::open_database(data_dir)?;
    let started = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let (jobs, stop) = {
            let current = check.lock().expect("check lock");
            let Some(check) = current.as_ref() else {
                return Ok(());
            };
            let jobs: Vec<String> = check.runs.iter().map(|run| run.job.clone()).collect();
            (jobs, check.stop)
        };
        let mut seen = Vec::new();
        for job in &jobs {
            seen.push(look(&connection, job)?);
        }
        for (job, (state, ..)) in jobs.iter().zip(&seen) {
            // Waiting too long there, or its window was closed.
            if !ended(state) && (stop || state == "queued" && started.elapsed() > STEP) {
                // Refused if it has just ended: the next look says so.
                let _ = crate::jobs::cancel(data_dir, job);
            }
        }
        let all = seen.iter().all(|(state, ..)| ended(state));
        {
            let mut current = check.lock().expect("check lock");
            let Some(check) = current.as_mut() else {
                return Ok(());
            };
            for (run, (state, reason, ms, image)) in check.runs.iter_mut().zip(seen) {
                let late = state == "cancelled" && !stop;
                run.reason = if late { "late".to_owned() } else { reason };
                (run.state, run.ms, run.image) = (state, ms, image);
            }
        }
        if all {
            break;
        }
        // Its own limits end the jobs long before; never a thread for ever.
        if started.elapsed() > 4 * STEP {
            bail!("the jobs did not end");
        }
    }
    let (runs, stop) = {
        let current = check.lock().expect("check lock");
        let Some(check) = current.as_ref() else {
            return Ok(());
        };
        (check.runs.clone(), check.stop)
    };
    let (compared, apart, failed) = compare(data_dir, &runs);
    if !failed.is_empty() {
        let now = crate::now_unix_ms()?;
        for (node, reason) in &failed {
            connection.execute(
                "UPDATE app_checks SET failed_ms = ?2, reason = ?3 WHERE app = 'blender' AND node_id = ?1",
                params![node, now, reason],
            )?;
        }
    }
    let good = runs.iter().filter(|run| run.state == "completed").count();
    if let Some(check) = check.lock().expect("check lock").as_mut() {
        (check.compared, check.apart) = (compared, apart);
        check.result = Some(if stop {
            "stopped"
        } else if good < runs.len() || !failed.is_empty() {
            "failed"
        } else if good == 1 {
            "alone"
        } else {
            "passed"
        });
    }
    Ok(())
}

/// Waits for whoever is there to open it (its machine says it is busy) and
/// to close it (it takes jobs again), each within `step`. While it is open
/// its machine tells what it sees of it: closing it, asking for no more or
/// [`WATCHED`] ends that.
fn follow_room(data_dir: &Path, hub: &UnitHub, check: &Shared, step: Duration) -> Result<()> {
    let connection = crate::open_database(data_dir)?;
    let mut since = Instant::now();
    // True from the start if its Worker does not know how to watch.
    let mut asked_enough = {
        let current = check.lock().expect("check lock");
        current.as_ref().is_some_and(|check| check.enough)
    };
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let (app, node, state, stop, enough, only_seen, here) = {
            let current = check.lock().expect("check lock");
            let Some(check) = current.as_ref() else {
                return Ok(());
            };
            (
                check.key.clone(),
                check.runs[0].node.clone(),
                check.runs[0].state.clone(),
                check.stop,
                check.enough,
                check.only_seen,
                check.here,
            )
        };
        let now = crate::now_unix_ms()?;
        let seen = hub.observed(&node);
        let watched = seen.as_ref().is_some_and(|seen| !seen.ended.is_empty());
        let opened = seen.as_ref().is_some_and(|seen| seen.open);
        let view = seen.map(|seen| {
            let on = super::accelerate::view(data_dir);
            let mut view = diagnosis::view(&app, here, &seen, &on);
            view["at_ms"] = json!(now);
            view
        });
        if (stop || enough) && !asked_enough {
            asked_enough = true;
            hub.request_observe(&node, "", 0, false);
            since = Instant::now();
        }
        let (busy, last): (bool, i64) = connection.query_row(
            "SELECT busy, last_seen_ms FROM nodes WHERE node_id = ?1",
            [&node],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        // Time to use it as long as it is watched, then to close it.
        let left = if state == "close" && !watched && !asked_enough {
            WATCHED + step
        } else {
            step
        };
        let (next, reason) = match state.as_str() {
            _ if stop => ("cancelled", ""),
            // Its Worker went, and what it last said means nothing.
            _ if now - last > crate::OFFLINE_AFTER_MS => ("failed", "gone"),
            "open" if only_seen && opened => ("close", ""),
            "open" if !only_seen && busy => ("close", ""),
            "open" if since.elapsed() > step => ("failed", "not-open"),
            // Only looking: it need not be closed.
            "close" if only_seen && watched => ("completed", ""),
            "close" if !only_seen && !busy => ("completed", ""),
            "close" if since.elapsed() > left => ("failed", "not-closed"),
            _ => ("", ""),
        };
        if let Some(check) = check.lock().expect("check lock").as_mut() {
            check.seen = view.or_else(|| check.seen.take());
        }
        if next.is_empty() {
            // From when the watching ended, there is `step` to close it.
            if watched && !asked_enough {
                asked_enough = true;
                since = Instant::now();
            }
            continue;
        }
        if next == "failed" {
            // If it was still to be sent, it would open there much later.
            hub.request_observe(&node, "", 0, false);
        }
        if next == "completed" && !only_seen {
            connection.execute(
                "INSERT INTO app_checks (app, node_id, ok_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT (app, node_id) DO UPDATE SET ok_ms = excluded.ok_ms",
                params![app, node, now],
            )?;
        }
        since = Instant::now();
        if let Some(check) = check.lock().expect("check lock").as_mut() {
            if let (true, Some(seen)) = (next == "completed", &check.seen) {
                diagnosis::keep(&connection, &app, &node, seen)?;
            }
            let run = &mut check.runs[0];
            (run.state, run.reason) = (next.to_owned(), reason.to_owned());
            check.result = match next {
                "completed" => Some("passed"),
                "failed" => Some("failed"),
                "cancelled" => Some("stopped"),
                _ => None,
            };
            if check.result.is_some() {
                return Ok(());
            }
        }
    }
}

type Seen = (String, String, Option<i64>, Option<String>);

fn look(connection: &Connection, job: &str) -> Result<Seen> {
    Ok(connection.query_row(
        "SELECT state, COALESCE(message, ''), finished_ms - started_ms, outputs_json
         FROM jobs WHERE job_id = ?1",
        [job],
        |row| {
            let outputs: Option<String> = row.get(3)?;
            let image = outputs
                .and_then(|json| {
                    serde_json::from_str::<Vec<fusion_build::artifact::Entry>>(&json).ok()
                })
                .and_then(|entries| entries.into_iter().next())
                .map(|entry| entry.sha256);
            let message: String = row.get(1)?;
            Ok((row.get(0)?, truncate(&message, 256), row.get(2)?, image))
        },
    )?)
}

/// The frames of the machines with the same version, against the first
/// one's: how it went, the largest share of pixels far apart, and the
/// machines whose frame is not the same, with why.
fn compare(data_dir: &Path, runs: &[Run]) -> (&'static str, f64, Vec<(String, String)>) {
    let good: Vec<&Run> = runs.iter().filter(|run| run.state == "completed").collect();
    let (mut pairs, mut most, mut failed) = (0, 0.0_f64, Vec::new());
    let frame = |run: &Run| {
        let bytes = stored(data_dir, run.image.as_deref()?)?;
        crate::png_pixels::small_image(&bytes[..])
    };
    for (at, run) in good.iter().enumerate() {
        let first = good[..at].iter().find(|one| one.version == run.version);
        let Some(first) = first else {
            if frame(run).is_none() {
                failed.push((run.node.clone(), no_frame()));
            }
            continue;
        };
        pairs += 1;
        let (Some(one), Some(other)) = (frame(first), frame(run)) else {
            failed.push((run.node.clone(), no_frame()));
            continue;
        };
        let apart = apart(&one, &other);
        most = most.max(apart);
        if apart > FAR_SHARE {
            failed.push((
                run.node.clone(),
                fusion_i18n::t!(
                    "its frame is not the one {} makes",
                    "su fotograma no es como el de {}",
                    first.name
                ),
            ));
        }
    }
    let compared = match (good.len(), pairs) {
        _ if !failed.is_empty() => "differ",
        (0, _) => "none",
        (1, _) => "alone",
        (_, 0) => "versions",
        _ => "same",
    };
    (compared, most, failed)
}

fn no_frame() -> String {
    fusion_i18n::t!(
        "it left no frame that can be read",
        "no ha dejado un fotograma que se pueda leer"
    )
}

/// The share of pixels with a channel far apart; all of them if the sizes
/// are not the same.
fn apart(one: &(u32, u32, Vec<u16>), other: &(u32, u32, Vec<u16>)) -> f64 {
    if (one.0, one.1) != (other.0, other.1) || one.2.is_empty() {
        return 1.0;
    }
    let far = one
        .2
        .chunks(4)
        .zip(other.2.chunks(4))
        .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > FAR))
        .count();
    #[allow(clippy::cast_precision_loss)] // a share to show
    let share = far as f64 / (one.2.len() / 4) as f64;
    share
}

#[cfg(test)]
mod tests {
    use fusion_proto::v1::{AppList, CompileSupport, DetectedApp, JobSupport, JobTypeInfo};

    use super::*;
    use crate::{dashboard::Setup, shared_cache::SharedCache};

    fn page(dir: &Path, machines: &[&str]) -> Dashboard {
        crate::initialize_database(dir).expect("database");
        let hub = Arc::new(UnitHub::default());
        for id in machines {
            crate::open_database(dir)
                .expect("open")
                .execute(
                    "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                     VALUES (?1, ?1, '9', ?2)",
                    params![id, crate::now_unix_ms().expect("now")],
                )
                .expect("node");
            let types = vec![JobTypeInfo {
                name: fusion_build::blender::RENDER_TYPE.into(),
                version: "Blender 4.5.1".into(),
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
        let cache = Arc::new(SharedCache::open(dir));
        Dashboard::new(dir.to_owned(), hub, cache, setup).expect("dashboard")
    }

    /// The jobs end as a Worker would leave them, with `frame` as output.
    fn finish(dir: &Path, node: &str, state: &str, frame: &[u8]) {
        let file = dir.join(format!("frame-{node}"));
        std::fs::write(&file, frame).expect("frame");
        let (sha256, bytes) = artifact_store(dir).add_file(&file).expect("store");
        let outputs = json!([{ "path": "frame_0001.png", "sha256": sha256, "size": bytes }]);
        crate::open_database(dir)
            .expect("open")
            .execute(
                "UPDATE jobs SET state = ?2, started_ms = 1000, finished_ms = 3500,
                                 outputs_json = ?3, message = 'it broke' WHERE node_id = ?1",
                params![node, state, outputs.to_string()],
            )
            .expect("end");
    }

    fn ended(page: &Dashboard) -> Value {
        for _ in 0..100 {
            let view = page.check_view();
            if !view["result"].is_null() {
                return view;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the check did not end: {}", page.check_view());
    }

    fn suite(name: &str) -> Vec<u8> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/pngsuite");
        std::fs::read(dir.join(name)).expect("test image")
    }

    #[test]
    fn a_check_sends_the_sample_to_each_machine_and_compares_the_frames() {
        let dir = tempfile::tempdir().expect("dir");
        let page = page(dir.path(), &["a", "b"]);
        assert_eq!(page.check_view(), Value::Null);
        page.start_check("blender", "", false).expect("start");
        let busy = page
            .start_check("blender", "", false)
            .expect_err("one at a time");
        assert_eq!(busy.to_string(), "e_check_busy");
        let view = page.check_view();
        assert_eq!(view["runs"].as_array().expect("runs").len(), 2, "{view}");
        assert_eq!(view["compared"], "waiting");

        // The same pixels, in two files that are not the same.
        finish(dir.path(), "a", "completed", &suite("basn2c08.png"));
        finish(dir.path(), "b", "completed", &suite("basi2c08.png"));
        let view = ended(&page);
        assert_eq!(
            (&view["result"], &view["compared"]),
            (&json!("passed"), &json!("same")),
            "{view}"
        );
        assert_eq!(view["runs"][0]["ms"], 2500);
        let job = view["runs"][0]["job"].as_str().expect("job");
        assert!(page.check_image(job).is_some());
        assert!(page.check_image("another").is_none());
    }

    #[test]
    fn frames_that_differ_or_a_machine_that_fails_do_not_pass() {
        let dir = tempfile::tempdir().expect("dir");
        let page = page(dir.path(), &["a", "b"]);
        page.start_check("blender", "", false).expect("start");
        finish(dir.path(), "a", "completed", &suite("basn2c08.png"));
        finish(dir.path(), "b", "completed", &suite("basn0g08.png"));
        let view = ended(&page);
        assert_eq!(
            (&view["result"], &view["compared"]),
            (&json!("failed"), &json!("differ")),
            "{view}"
        );

        page.start_check("blender", "", false).expect("again");
        finish(dir.path(), "a", "completed", &suite("basn2c08.png"));
        finish(dir.path(), "b", "failed", b"");
        let view = ended(&page);
        assert_eq!(
            (&view["result"], &view["compared"]),
            (&json!("failed"), &json!("alone")),
            "{view}"
        );
        assert_eq!(view["runs"][1]["reason"], "it broke");
    }

    #[test]
    fn stopping_cancels_its_jobs_and_without_machines_it_says_so() {
        let dir = tempfile::tempdir().expect("dir");
        let one = page(dir.path(), &["a"]);
        one.start_check("blender", "", false).expect("start");
        one.stop_check();
        let view = ended(&one);
        assert_eq!(view["result"], "stopped", "{view}");
        assert_eq!(view["runs"][0]["state"], "cancelled");

        let dir = tempfile::tempdir().expect("dir");
        let none = page(dir.path(), &[]);
        let why = |app| {
            none.start_check(app, "", false)
                .expect_err("no")
                .to_string()
        };
        assert_eq!(why("blender"), "e_check_none");
        assert_eq!(why("gimp"), "e_check_app");
    }

    #[test]
    fn making_room_is_seen_from_its_machine() {
        let dir = tempfile::tempdir().expect("dir");
        let page = page(dir.path(), &["a", "b"]);
        let brave = |id: &str| DetectedApp {
            id: id.into(),
            name: "Brave".into(),
            category: "network".into(),
            ..DetectedApp::default()
        };
        for node in ["a", "b"] {
            let apps = vec![brave("brave"), brave("mpi")];
            let list = AppList {
                shared: true,
                apps,
                ..AppList::default()
            };
            page.hub.set_apps(node, list);
        }
        let no = |app, node| {
            page.start_check(app, node, false)
                .expect_err("no")
                .to_string()
        };
        assert_eq!(no("gimp", ""), "e_check_app");
        // It would pass for the MPI of the library.
        assert_eq!(no("mpi", "a"), "e_check_app");
        let choose = page.start_check("brave", "", false).expect("choose");
        assert_eq!(choose["choose"].as_array().expect("list").len(), 2);
        assert_eq!(page.check_view(), Value::Null);

        let busy = |on: bool| {
            crate::open_database(dir.path())
                .expect("open")
                .execute("UPDATE nodes SET busy = ?1 WHERE node_id = 'a'", [on])
                .expect("busy");
        };
        busy(true);
        assert_eq!(no("brave", "a"), "e_check_open");
        busy(false);
        page.start_check("brave", "a", false).expect("start");
        assert_eq!(page.check_view()["runs"][0]["state"], "open");
        busy(true);
        std::thread::sleep(Duration::from_millis(900));
        assert_eq!(page.check_view()["runs"][0]["state"], "close");
        busy(false);
        assert_eq!(ended(&page)["result"], "passed");
        let answer = page.apps().expect("apps");
        let row = |list: &str| {
            let all = answer[list].as_array().expect("list");
            all.iter().find(|row| row["id"] == "brave").cloned()
        };
        assert_eq!(row("detected").expect("row")["status"], "checked");
        let card = row("library").expect("card");
        assert_eq!(
            (&card["name"], &card["room"]),
            (&json!("Brave"), &json!(true))
        );
        assert_eq!(card["cells"]["a"]["state"], "checked");
        // Its owner shares it no more: out of the library too.
        page.hub.set_apps("a", AppList::default());
        page.hub.set_apps("b", AppList::default());
        let library = page.apps().expect("apps")["library"].clone();
        assert_eq!(library, json!([]));
    }

    #[test]
    fn what_is_chosen_reaches_its_machine_only_with_its_owners_leave() {
        let dir = tempfile::tempdir().expect("dir");
        let page = page(dir.path(), &["a", "b"]);
        let list = |id: &str, usable: bool, prefer: bool| AppList {
            shared: true,
            usable,
            can_speed: false,
            apps: vec![DetectedApp {
                id: id.into(),
                name: "GIMP".into(),
                category: "graphics".into(),
                prefer,
                ..DetectedApp::default()
            }],
        };
        page.hub.set_apps("a", list("gimp", false, false));
        page.hub.set_apps("b", list("org.gimp.GIMP", true, false));
        let choose = page.look_app("gimp", "").expect("which");
        assert_eq!(choose["choose"].as_array().expect("list").len(), 2);
        let used = |node, key| page.use_for_app("gimp", node, key, true);
        let no = |node, key| used(node, key).expect_err("no").to_string();
        assert_eq!(no("a", "prefer"), "e_app_use");
        assert_eq!(no("b", "sh"), "e_request");
        assert_eq!(no("c", "prefer"), "e_check_app");
        assert!(page.hub.take_app_requests("a").is_empty());
        used("b", "prefer").expect("asked");
        let asked = page.hub.take_app_requests("b");
        assert_eq!(asked.len(), 1);
        assert_eq!(
            (asked[0].app.as_str(), asked[0].prefer, asked[0].room),
            ("org.gimp.GIMP", Some(true), None)
        );
        // On when its machine says so, not when it is asked.
        let on = |page: &Dashboard| {
            let look = page.look_app("gimp", "b").expect("look");
            look["techs"][0]["on"] == true
        };
        assert!(!on(&page));
        assert_eq!(
            page.look_app("gimp", "b").expect("look")["can_speed"],
            false
        );
        page.hub.set_apps("b", list("org.gimp.GIMP", true, true));
        assert!(on(&page));
    }

    #[test]
    fn nobody_opening_it_does_not_pass() {
        let dir = tempfile::tempdir().expect("dir");
        let page = page(dir.path(), &["a"]);
        let run = Run {
            node: "a".into(),
            name: "a".into(),
            version: String::new(),
            job: String::new(),
            state: "open".into(),
            reason: String::new(),
            ms: None,
            image: None,
            bytes: None,
        };
        *page.check.lock().expect("lock") = Some(Check {
            app: "brave".into(),
            kind: "room",
            runs: vec![run],
            skipped: Vec::new(),
            compared: "none",
            apart: 0.0,
            result: None,
            stop: false,
            only_seen: false,
            enough: true,
            seen: None,
            before: None,
            here: false,
            key: "brave".into(),
            opens: false,
        });
        follow_room(
            dir.path(),
            &page.hub,
            &page.check,
            Duration::from_millis(500),
        )
        .expect("follow");
        let view = page.check_view();
        assert_eq!(view["result"], "failed");
        assert_eq!(view["runs"][0]["reason"], "not-open");
    }

    /// The end of an earlier watch, maybe of another application, must not
    /// pass for this one's; nor may a request outlive its check.
    #[test]
    fn only_what_answers_the_last_request_counts() {
        use fusion_proto::v1::{Observed, worker_job_event::Event};
        let hub = UnitHub::default();
        let says = |request: u64| {
            hub.take_event(
                "a",
                &Event::Observed(Observed {
                    ended: "stopped".into(),
                    request,
                    ..Observed::default()
                }),
            )
        };
        assert!(says(0));
        assert!(hub.observed("a").is_none(), "nobody asked");
        hub.request_observe("a", "one", 60, true);
        let first = hub.take_observe_request("a").expect("asked").request;
        hub.request_observe("a", "two", 60, true);
        let second = hub.take_observe_request("a").expect("asked").request;
        assert!(second > first && first > 0);
        says(first);
        assert!(hub.observed("a").is_none(), "it is the other one's end");
        // Asking for no more still waits for the last word of this one.
        hub.request_observe("a", "", 0, false);
        says(second);
        assert_eq!(hub.observed("a").expect("its own").request, second);
    }

    #[test]
    fn small_differences_between_processors_are_not_another_frame() {
        let frame = |far: usize, by: u16| {
            let mut pixels = vec![1000_u16; 4 * 10_000];
            for pixel in pixels.chunks_mut(4).take(far) {
                pixel[1] += by;
            }
            (100, 100, pixels)
        };
        let flat = frame(0, 0);
        assert!(apart(&flat, &frame(10_000, FAR)) == 0.0);
        assert!(apart(&flat, &frame(10, FAR + 1)) <= FAR_SHARE);
        assert!(apart(&flat, &frame(11, FAR + 1)) > FAR_SHARE);
        assert!(apart(&flat, &(50, 200, vec![1000; 40_000])) > FAR_SHARE);
    }
}
