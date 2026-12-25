//! VS Code, compiling: a small C file that comes with Fusion is compiled
//! for real on every free machine that accepts compilation units, by the
//! same road as `fusion build` (this Master's compiler package, the
//! Worker's sandbox), and the object files are compared byte by byte.

use std::{ffi::OsStr, path::Path, time::Duration};

use anyhow::{Context, Result, anyhow, bail, ensure};
use fusion_build::{invocation, remote, toolchain};
use fusion_proto::v1::CompileUnit;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tokio::runtime::Handle;

use super::{Check, Run, STEP, Shared};
use crate::{build::BuildApi, dashboard::Dashboard, jobs::truncate};

pub(super) const APP: &str = "vscode";
const SAMPLE: &str = include_str!("sample.c");
const INPUT: &str = "fusion-check.c";
const ARGS: [&str; 5] = ["-O2", "-c", INPUT, "-o", "fusion-check.o"];

/// The unit every machine compiles, and the compiler it names.
pub(super) struct Sample {
    unit: CompileUnit,
    version: String,
}

/// `gcc -dumpfullversion` of this Master, as the library names it.
/// shortcut: read once; a newer GCC here shows after the Master restarts.
pub(crate) fn master_compiler() -> Option<&'static str> {
    static VERSION: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    VERSION
        .get_or_init(|| {
            let out = std::process::Command::new("gcc")
                .arg("-dumpfullversion")
                .stdin(std::process::Stdio::null())
                .output()
                .ok()?;
            let version = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            (out.status.success() && !version.is_empty()).then(|| format!("gcc {version}"))
        })
        .as_deref()
}

/// Packs this Master's GCC (once per version) and preprocesses the sample
/// with it, as `fusion unit compile` does.
pub(super) fn prepare(data_dir: &Path) -> Result<Sample> {
    let compiler = fusion_build::compiler::resolve(OsStr::new("gcc"))?;
    let (toolchain_id, _) = crate::build::toolchain_for(data_dir, &compiler)?;
    let version = toolchain::list_stored(&crate::build::toolchain_dir(data_dir))?
        .into_iter()
        .find(|(id, _)| *id == toolchain_id)
        .map_or_else(
            || "gcc".to_owned(),
            |(_, manifest)| format!("gcc {}", manifest.version),
        );
    let unit = invocation::classify_str(ARGS.map(str::to_owned).to_vec())
        .map_err(|why| anyhow!("{why:?}"))?;
    let folder = tempfile::tempdir()?;
    std::fs::write(folder.path().join(INPUT), SAMPLE)?;
    let out = std::process::Command::new(&compiler)
        .args(remote::preprocess_args(&unit))
        .current_dir(folder.path())
        .stdin(std::process::Stdio::null())
        .output()
        .context("preprocessing")?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let source = out.stdout;
    Ok(Sample {
        unit: CompileUnit {
            toolchain_id,
            args: remote::remote_args(&unit),
            cxx: remote::is_cxx(&unit),
            source_zstd: zstd::encode_all(&source[..], 3)?,
            source_size: source.len() as u64,
            source_base: String::new(),
            keep_as_base: false,
            tree: None,
        },
        version,
    })
}

impl Dashboard {
    pub(super) fn start_compile(
        &self,
        connection: &Connection,
        current: &mut Option<Check>,
    ) -> Result<Value> {
        let Some(api) = self.builds.get().cloned() else {
            bail!("e_check_app");
        };
        let (mut runs, mut skipped) = (Vec::new(), Vec::new());
        for node in self.nodes(connection, crate::now_unix_ms()?)? {
            let compiles = self
                .hub
                .features(&node.id)
                .is_some_and(|features| features.compile.available);
            if node.state != "online" || !compiles {
                continue;
            }
            let name = node.alias.unwrap_or(node.name);
            match (node.paused, node.drained, node.busy) {
                (true, ..) => skipped.push((name, "paused")),
                (_, true, _) => skipped.push((name, "drained")),
                (.., true) => skipped.push((name, "busy")),
                _ => runs.push(Run {
                    job: node.id.clone(),
                    node: node.id,
                    name,
                    version: String::new(),
                    state: "queued".to_owned(),
                    reason: String::new(),
                    ms: None,
                    image: None,
                    bytes: None,
                }),
            }
        }
        if runs.is_empty() {
            bail!(if skipped.is_empty() {
                "e_check_none"
            } else {
                "e_check_held"
            });
        }
        let handle = Handle::try_current()?;
        *current = Some(Check {
            app: APP.to_owned(),
            kind: "compile",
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
        self.watch(move |data_dir, check| follow(data_dir, check, &api, &handle, prepare));
        Ok(json!({ "ok": true }))
    }
}

/// What one machine gave: its object file, or why there is none.
type Outcome = std::result::Result<(Vec<u8>, u64), String>;

fn outcome(result: std::result::Result<fusion_proto::v1::UnitResult, String>) -> Outcome {
    let result = result?;
    if !result.error.is_empty() {
        return Err(truncate(&result.error, 256));
    }
    if result.exit_code != 0 {
        let said = String::from_utf8_lossy(&result.diagnostics);
        let first = said
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("");
        return Err(truncate(
            &fusion_i18n::t!(
                "the compiler ended with {}: {first}",
                "el compilador terminó con {}: {first}",
                result.exit_code
            ),
            256,
        ));
    }
    let object = zstd::decode_all(&result.object_zstd[..]).map_err(|error| error.to_string())?;
    Ok((object, result.run_millis))
}

/// Prepares the sample, sends it to every machine at once and waits.
fn follow(
    data_dir: &Path,
    check: &Shared,
    api: &BuildApi,
    handle: &Handle,
    prepare: impl FnOnce(&Path) -> Result<Sample>,
) -> Result<()> {
    let nodes: Vec<String> = {
        let current = check.lock().expect("check lock");
        let Some(check) = current.as_ref() else {
            return Ok(());
        };
        check.runs.iter().map(|run| run.node.clone()).collect()
    };
    let sample = prepare(data_dir).map_err(|error| {
        truncate(
            &fusion_i18n::t!(
                "the Master could not prepare the sample: {error:#}",
                "el Master no ha podido preparar la muestra: {error:#}"
            ),
            256,
        )
    });
    let stopped = |check: &Shared| {
        check
            .lock()
            .expect("check lock")
            .as_ref()
            .is_none_or(|check| check.stop)
    };
    // Cancelled while the compiler was being packed: nothing is sent.
    if stopped(check) {
        if let Some(check) = check.lock().expect("check lock").as_mut() {
            for run in &mut check.runs {
                run.state = "cancelled".to_owned();
            }
            check.result = Some("stopped");
        }
        return Ok(());
    }
    // The compiler's time, and the time to fetch its package the first time.
    let wait = STEP + crate::build::DOWNLOAD_ALLOWANCE;
    let mut waits = Vec::new();
    for node in &nodes {
        let started = sample.as_ref().ok().map(|sample| {
            let request = fusion_proto::v1::UnitRequest {
                node: node.clone(),
                unit: Some(sample.unit.clone()),
                timeout_secs: STEP.as_secs(),
            };
            let api = api.clone();
            handle.spawn(async move {
                match tokio::time::timeout(wait, api.compile(request)).await {
                    Ok(result) => outcome(result),
                    Err(_) => Err(fusion_i18n::t!(
                        "no answer in {} s",
                        "sin respuesta en {} s",
                        wait.as_secs()
                    )),
                }
            })
        });
        waits.push(started);
    }
    if let Some(check) = check.lock().expect("check lock").as_mut() {
        for run in &mut check.runs {
            match &sample {
                Ok(sample) => {
                    (run.state, run.version) = ("running".to_owned(), sample.version.clone())
                }
                Err(why) => (run.state, run.reason) = ("failed".to_owned(), why.clone()),
            }
        }
    }
    let mut outcomes: Vec<Option<Outcome>> = vec![None; nodes.len()];
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let stop = stopped(check);
        for (wait, seen) in waits.iter_mut().zip(&mut outcomes) {
            let Some(task) = wait else { continue };
            if stop {
                // Dropping the unit tells its Worker to stop it.
                task.abort();
            }
            if task.is_finished() {
                let task = wait.take().expect("a task");
                *seen = match handle.block_on(task) {
                    Ok(outcome) => Some(outcome),
                    Err(error) if error.is_cancelled() => None,
                    Err(error) => Some(Err(truncate(&error.to_string(), 256))),
                };
            }
        }
        let all = waits.iter().all(Option::is_none);
        if let Some(check) = check.lock().expect("check lock").as_mut() {
            for (run, seen) in check.runs.iter_mut().zip(&outcomes) {
                match seen {
                    Some(Ok((object, ms))) => {
                        run.state = "completed".to_owned();
                        (run.ms, run.bytes) = (i64::try_from(*ms).ok(), Some(object.len() as u64));
                    }
                    Some(Err(why)) => (run.state, run.reason) = ("failed".to_owned(), why.clone()),
                    None if stop && run.state == "running" => run.state = "cancelled".to_owned(),
                    None => {}
                }
            }
        }
        if all {
            break;
        }
    }
    let objects: Vec<Option<&[u8]>> = outcomes
        .iter()
        .map(|seen| match seen {
            Some(Ok((object, _))) => Some(&object[..]),
            _ => None,
        })
        .collect();
    let (runs, stop) = {
        let current = check.lock().expect("check lock");
        let Some(check) = current.as_ref() else {
            return Ok(());
        };
        (check.runs.clone(), check.stop)
    };
    let (compared, failed) = compare(&runs, &objects);
    if !stop {
        record(
            &crate::open_database(data_dir)?,
            &runs,
            &failed,
            crate::now_unix_ms()?,
        )?;
    }
    let good = runs.iter().filter(|run| run.state == "completed").count();
    if let Some(check) = check.lock().expect("check lock").as_mut() {
        check.compared = compared;
        for (node, why) in &failed {
            if let Some(run) = check.runs.iter_mut().find(|run| run.node == *node) {
                (run.state, run.reason) = ("failed".to_owned(), why.clone());
            }
        }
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

/// The objects of the machines with the same compiler, byte by byte
/// against the first one's: how it went, and the machines whose object is
/// not the same.
fn compare(runs: &[Run], objects: &[Option<&[u8]>]) -> (&'static str, Vec<(String, String)>) {
    let good: Vec<(&Run, &[u8])> = runs
        .iter()
        .zip(objects)
        .filter_map(|(run, object)| Some((run, (*object)?)))
        .collect();
    let (mut pairs, mut failed) = (0, Vec::new());
    for (at, (run, object)) in good.iter().enumerate() {
        let first = good[..at]
            .iter()
            .find(|(one, _)| one.version == run.version);
        let Some((first, first_object)) = first else {
            continue;
        };
        pairs += 1;
        if object != first_object {
            failed.push((
                run.node.clone(),
                fusion_i18n::t!(
                    "its object file is not the one {} makes",
                    "su archivo objeto no es como el de {}",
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
    (compared, failed)
}

/// The library: each machine with its compiler and when, or why it failed.
fn record(
    connection: &Connection,
    runs: &[Run],
    failed: &[(String, String)],
    now: i64,
) -> Result<()> {
    for run in runs {
        let differs = failed.iter().find(|(node, _)| *node == run.node);
        match (run.state.as_str(), differs) {
            ("completed", None) => connection.execute(
                "INSERT INTO app_checks (app, node_id, version, ok_ms) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (app, node_id) DO UPDATE
                 SET version = excluded.version, ok_ms = excluded.ok_ms",
                params![APP, run.node, run.version, now],
            )?,
            ("cancelled", _) => 0,
            (_, differs) => connection.execute(
                "INSERT INTO app_checks (app, node_id, failed_ms, reason) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (app, node_id) DO UPDATE
                 SET failed_ms = excluded.failed_ms, reason = excluded.reason",
                params![
                    APP,
                    run.node,
                    now,
                    differs.map_or(&run.reason, |(_, why)| why)
                ],
            )?,
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use fusion_proto::v1::CompileSupport;

    use super::*;
    use crate::{build::UnitHub, dashboard::Setup, shared_cache::SharedCache};

    fn run(node: &str, version: &str) -> Run {
        Run {
            node: node.into(),
            name: node.into(),
            version: version.into(),
            job: node.into(),
            state: "completed".into(),
            reason: String::new(),
            ms: None,
            image: None,
            bytes: None,
        }
    }

    #[test]
    fn objects_are_compared_byte_by_byte_with_the_same_compiler() {
        let runs = [run("a", "gcc 13"), run("b", "gcc 13"), run("c", "gcc 14")];
        let same = compare(&runs, &[Some(b"obj"), Some(b"obj"), Some(b"other")]);
        assert_eq!(same, ("same", vec![]));
        let (compared, failed) = compare(&runs, &[Some(b"obj"), Some(b"obj2"), None]);
        assert_eq!(compared, "differ");
        assert_eq!(failed[0].0, "b");
        assert_eq!(compare(&runs[..1], &[Some(b"obj")]).0, "alone");
        assert_eq!(compare(&runs[1..], &[Some(b"x"), Some(b"y")]).0, "versions");
        assert_eq!(compare(&runs[..1], &[None]).0, "none");
    }

    fn page(dir: &Path, machines: &[(&str, u32, bool)]) -> Dashboard {
        crate::initialize_database(dir).expect("database");
        let hub = Arc::new(UnitHub::default());
        for (id, protocol, available) in machines {
            crate::open_database(dir)
                .expect("open")
                .execute(
                    "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                     VALUES (?1, ?1, '9', ?2)",
                    params![id, crate::now_unix_ms().expect("now")],
                )
                .expect("node");
            let compile = CompileSupport {
                available: *available,
                ..CompileSupport::default()
            };
            hub.set_node(id, *protocol, Some(compile), None);
        }
        let setup = Setup {
            fingerprint: String::new(),
            ports: Vec::new(),
            mdns: None,
            announcing: false,
        };
        let cache = Arc::new(SharedCache::open(dir));
        let page = Dashboard::new(dir.to_owned(), Arc::clone(&hub), cache, setup).expect("page");
        let _ = page.builds.set(BuildApi {
            data_dir: dir.to_owned(),
            workers: crate::jobs::ConnectedWorkers::default(),
            hub,
        });
        page
    }

    fn ended(page: &Dashboard) -> Value {
        // A busy machine may need more than a few seconds.
        for _ in 0..600 {
            let view = page.check_view();
            if !view["result"].is_null() {
                return view;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the check did not end: {}", page.check_view());
    }

    fn fake(_: &Path) -> Result<Sample> {
        Ok(Sample {
            unit: CompileUnit::default(),
            version: "gcc 13.3.0".into(),
        })
    }

    /// Each machine fails with its own reason, and the library keeps it.
    #[test]
    fn a_machine_that_cannot_compile_says_why_and_the_library_keeps_it() {
        let dir = tempfile::tempdir().expect("dir");
        let page = page(dir.path(), &[("old", 2, true), ("off", 9, false)]);
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let started = runtime.block_on(async { page.start_check(APP, "", false) });
        assert!(started.is_ok(), "{started:?}");
        let view = ended(&page);
        assert_eq!(view["kind"], "compile");
        assert_eq!(
            view["runs"].as_array().expect("runs").len(),
            1,
            "only who compiles"
        );
        assert_eq!(view["result"], "failed", "{view}");
        assert!(
            view["runs"][0]["reason"]
                .as_str()
                .expect("why")
                .contains("older Fusion"),
            "{view}"
        );
        let reason: String = crate::open_database(dir.path())
            .expect("open")
            .query_row(
                "SELECT reason FROM app_checks WHERE app = 'vscode' AND node_id = 'old'",
                [],
                |row| row.get(0),
            )
            .expect("kept");
        assert!(reason.contains("older Fusion"));
    }

    #[test]
    fn without_machines_that_compile_it_says_so() {
        let dir = tempfile::tempdir().expect("dir");
        let page = page(dir.path(), &[("off", 9, false)]);
        let why = page
            .start_check(APP, "", false)
            .expect_err("none")
            .to_string();
        assert_eq!(why, "e_check_none");
    }

    #[test]
    fn a_master_that_cannot_prepare_the_sample_fails_every_machine() {
        let dir = tempfile::tempdir().expect("dir");
        let page = page(dir.path(), &[("a", 9, true)]);
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        *page.check.lock().expect("lock") = Some(Check {
            app: APP.into(),
            kind: "compile",
            runs: vec![Run {
                state: "queued".into(),
                ..run("a", "")
            }],
            skipped: Vec::new(),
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
        let api = page.builds.get().expect("api").clone();
        follow(dir.path(), &page.check, &api, runtime.handle(), |_| {
            bail!("no gcc")
        })
        .expect("follow");
        let view = page.check_view();
        assert_eq!(view["result"], "failed", "{view}");
        assert!(
            view["runs"][0]["reason"]
                .as_str()
                .expect("why")
                .contains("no gcc")
        );
        // A fake sample reaches the road: here, a Worker that is not connected.
        *page.check.lock().expect("lock") = Some(Check {
            app: APP.into(),
            kind: "compile",
            runs: vec![Run {
                state: "queued".into(),
                ..run("a", "")
            }],
            skipped: Vec::new(),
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
        follow(dir.path(), &page.check, &api, runtime.handle(), fake).expect("follow");
        let view = page.check_view();
        assert_eq!(view["runs"][0]["version"], "gcc 13.3.0", "{view}");
        assert_eq!(view["result"], "failed", "{view}");
    }

    /// Cancelled while the Master packs its compiler: nothing goes out and
    /// the library keeps nothing.
    #[test]
    fn cancelling_while_the_sample_is_prepared_sends_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let page = page(dir.path(), &[("a", 9, true)]);
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        *page.check.lock().expect("lock") = Some(Check {
            app: APP.into(),
            kind: "compile",
            runs: vec![Run {
                state: "queued".into(),
                ..run("a", "")
            }],
            skipped: Vec::new(),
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
        let api = page.builds.get().expect("api").clone();
        follow(dir.path(), &page.check, &api, runtime.handle(), |path| {
            page.stop_check();
            fake(path)
        })
        .expect("follow");
        let view = page.check_view();
        assert_eq!(
            (&view["result"], &view["runs"][0]["state"]),
            (&json!("stopped"), &json!("cancelled")),
            "{view}"
        );
        let kept: i64 = crate::open_database(dir.path())
            .expect("open")
            .query_row("SELECT COUNT(*) FROM app_checks", [], |row| row.get(0))
            .expect("count");
        assert_eq!(kept, 0);
    }

    /// Real GCC on this machine, if it has one: the sample preprocesses.
    #[test]
    fn the_sample_compiles_with_this_machines_gcc() {
        if master_compiler().is_none() {
            return;
        }
        let dir = tempfile::tempdir().expect("dir");
        let out = std::process::Command::new("gcc")
            .args(["-O2", "-Wall", "-Werror", "-c", "-x", "c", "-", "-o"])
            .arg(dir.path().join("x.o"))
            .stdin(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write as _;
                child
                    .stdin
                    .take()
                    .expect("stdin")
                    .write_all(SAMPLE.as_bytes())?;
                child.wait()
            })
            .expect("gcc");
        assert!(out.success());
    }
}
