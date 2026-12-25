//! Compiling ahead for the terminals of an editor («Accelerate with Fusion»,
//! Predictive Compute). Nobody runs `fusion build` there, so the compilers
//! themselves note what they compile in a folder of the Master's, and the
//! first one leaves this running: it keeps each project's history and does
//! what `fusion watch` does. Started by the terminal, it has its compiler,
//! its language and its sandbox, which an object's key depends on; the
//! Master, outside, would compile ahead what nobody asks for.
//!
//! It is on while the folder exists.

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::IsTerminal as _,
    path::{Path, PathBuf},
    process::Stdio,
    sync::OnceLock,
    time::Duration,
};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use tokio::{sync::mpsc, task::JoinSet, time::Instant};

use crate::{MASTER_ENV, ahead, cache::Cache, cc, history, history::Unit, watch};

/// The folder, in the environment of those terminals.
pub const DIR_ENV: &str = "FUSION_AHEAD_DIR";
/// How often it reads what was compiled.
const READ: Duration = Duration::from_secs(1);
/// Without anything compiled this long, it ends (the next compiler starts
/// another).
const IDLE: Duration = Duration::from_secs(4 * 3600);
/// Projects watched at once, the last ones compiled.
const MOST_PROJECTS: usize = 4;

/// Where this compiler call notes what it did.
static LOG: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn log_file() -> Option<PathBuf> {
    LOG.get().cloned()
}

/// What it did since it was switched on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Counts {
    /// Units the terminals compiled, and those already done.
    pub units: u64,
    pub reused: u64,
    /// Units compiled ahead, and those then asked for.
    pub ahead: u64,
    pub used: u64,
}

/// Terminals whose objects have the same keys share one: same sandbox or
/// none, same language, coloured messages or not.
fn world(color: bool) -> String {
    let sandbox = Path::new("/.flatpak-info").exists();
    let mut text = format!("{sandbox} {color}");
    for name in cc::MESSAGE_ENV {
        text.push_str(&format!(" {name}={:?}", std::env::var_os(name)));
    }
    history::short_hash(&text)
}

/// Called by a compiler that runs under its own name, before compiling.
pub fn join() {
    let Some(dir) = std::env::var_os(DIR_ENV).map(PathBuf::from) else {
        return;
    };
    // `fusion build` keeps its own.
    if !dir.is_dir() || std::env::var_os(crate::LOG_ENV).is_some() {
        return;
    }
    let color = std::io::stderr().is_terminal();
    let world = world(color);
    let log = dir.join(format!("{world}.log"));
    let mut options = fs::OpenOptions::new();
    if options.append(true).create(true).open(&log).is_err() {
        return;
    }
    let _ = LOG.set(log);
    if hold(&dir, &world).is_none() {
        return; // there is one
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    // It outlives this build, and has nothing of its terminal.
    let _ = std::process::Command::new(exe)
        .args([
            "watch",
            "--terminals",
            if color { "color" } else { "plain" },
        ])
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn hold(dir: &Path, world: &str) -> Option<nix::fcntl::Flock<fs::File>> {
    let file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join(format!("{world}.lock")))
        .ok()?;
    nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusiveNonblock).ok()
}

/// What all of them did.
pub fn counts(dir: &Path) -> Counts {
    let mut all = Counts::default();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|end| end != "json") {
            continue;
        }
        let one = fs::read(&path).ok();
        let one: Counts = one
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        all.units += one.units;
        all.reused += one.reused;
        all.ahead += one.ahead;
        all.used += one.used;
    }
    all
}

/// The project a unit belongs to: the closest folder above with a `.git`,
/// or the one it was compiled in.
fn project(cwd: &Path) -> PathBuf {
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(cwd)
        .to_owned()
}

/// Takes what was noted since the last time.
fn take(log: &Path) -> Vec<Unit> {
    let taken = log.with_extension("taken");
    if fs::metadata(log).map_or(0, |meta| meta.len()) == 0 || fs::rename(log, &taken).is_err() {
        return Vec::new();
    }
    // One noted between the two is lost: at worst it is not done ahead.
    let _ = fs::write(log, b"");
    let text = fs::read(&taken).unwrap_or_default();
    let _ = fs::remove_file(&taken);
    ahead::units_in_log(&String::from_utf8_lossy(&text))
}

/// `fusion watch --terminals`: until the folder goes, or nothing is
/// compiled for [`IDLE`].
pub async fn run(color: bool) -> Result<()> {
    let dir = PathBuf::from(std::env::var_os(DIR_ENV).context("no folder")?);
    let world = world(color);
    let Some(_held) = hold(&dir, &world) else {
        return Ok(());
    };
    let _ = nix::unistd::setsid();
    let cache = Cache::default_root()?;
    let master = std::env::var_os(MASTER_ENV).map(PathBuf::from);
    let log = dir.join(format!("{world}.log"));
    let told = dir.join(format!("{world}.json"));
    let mut counts = fs::read(&told)
        .ok()
        .and_then(|data| serde_json::from_slice::<Counts>(&data).ok())
        .unwrap_or_default();
    let (done, mut finished) = mpsc::unbounded_channel::<Unit>();
    let mut waiting: HashSet<PathBuf> = HashSet::new();
    // Each project, when it was last compiled and what stops it.
    let mut projects: HashMap<PathBuf, (Instant, tokio::task::AbortHandle)> = HashMap::new();
    let mut running = JoinSet::new();
    let mut last = Instant::now();
    loop {
        tokio::time::sleep(READ).await;
        if !dir.is_dir() || last.elapsed() > IDLE {
            return Ok(());
        }
        let before = counts;
        while let Ok(unit) = finished.try_recv() {
            counts.ahead += 1;
            waiting.insert(unit.output);
        }
        let mut seen: HashMap<PathBuf, Vec<Unit>> = HashMap::new();
        for unit in take(&log) {
            counts.units += 1;
            let ahead = waiting.remove(&unit.output);
            if unit.seconds <= 0.0 {
                counts.reused += 1;
                counts.used += u64::from(ahead);
            }
            seen.entry(project(&unit.cwd)).or_default().push(unit);
        }
        while running.try_join_next().is_some() {}
        for (root, units) in seen {
            last = Instant::now();
            let path = history::path(&cache, &root);
            let mut history = history::History::load(&path);
            history.merge(units);
            history.save(&path)?;
            if let Some((at, task)) = projects.get_mut(&root) {
                *at = last;
                if !task.is_finished() {
                    continue;
                }
            }
            let task = running.spawn(watch::run(watch::Options {
                root: root.clone(),
                master: master.clone(),
                on_battery: false,
                trees: false,
                jobs: 1,
                color,
                ready: Some(done.clone()),
            }));
            projects.insert(root, (last, task));
        }
        while projects.len() > MOST_PROJECTS {
            let oldest = projects.iter().min_by_key(|(_, (at, _))| *at);
            let oldest = oldest.map(|(root, _)| root.clone()).expect("some");
            if let Some((_, task)) = projects.remove(&oldest) {
                task.abort();
            }
        }
        if counts != before {
            crate::cache::write_atomically(&told, &serde_json::to_vec(&counts)?, Some(0o600))?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_noted_is_taken_once_and_counted_by_project() {
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("app/src");
        fs::create_dir_all(&inside).unwrap();
        let alone = Path::new("/nowhere/app/src");
        assert_eq!(project(alone), alone);
        fs::create_dir(dir.path().join("app/.git")).unwrap();
        assert_eq!(project(&inside), dir.path().join("app"));

        let log = dir.path().join("w.log");
        assert!(take(&log).is_empty());
        let unit = Unit {
            cwd: inside.clone(),
            compiler: "gcc".into(),
            args: vec!["-c".into(), "a.c".into()],
            output: inside.join("a.o"),
            deps: vec![inside.join("a.c")],
            seconds: 0.5,
        };
        let line = format!(
            "hit\ta.c\nunit\t{}\n",
            serde_json::to_string(&unit).unwrap()
        );
        fs::write(&log, line).unwrap();
        assert_eq!(take(&log), [unit]);
        assert!(take(&log).is_empty() && log.exists());

        fs::write(
            dir.path().join("a.json"),
            r#"{"units":3,"reused":2,"ahead":1,"used":1}"#,
        )
        .unwrap();
        fs::write(dir.path().join("b.json"), "broken").unwrap();
        let all = counts(dir.path());
        assert_eq!((all.units, all.reused, all.ahead, all.used), (3, 2, 1, 1));
    }

    #[test]
    fn only_one_per_kind_of_terminal() {
        let dir = tempfile::tempdir().unwrap();
        assert_ne!(world(true), world(false));
        let one = hold(dir.path(), "w").expect("free");
        assert!(hold(dir.path(), "w").is_none());
        assert!(hold(dir.path(), "other").is_some());
        drop(one);
        assert!(hold(dir.path(), "w").is_some());
    }
}
