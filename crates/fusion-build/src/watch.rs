//! `fusion watch`: compiles ahead while the user edits (design section
//! 3.6, part 4d).
//!
//! From the history of the last builds in this directory it knows which
//! files each unit is made from. It watches the project's directories with
//! inotify; when changes stop for a second, the units that use a changed
//! file and are out of date compile in the background, the most expensive
//! first, at the lowest priority (and on the Master's nodes when one
//! distributes builds). The next build finds them in the cache. It starts
//! nothing while a build runs (the build needs the slots) or on battery.
//!
//! Correct whatever happens: a unit compiled ahead is stored under the key
//! of what it really compiled, so a file edited again meanwhile only makes
//! that work useless; the build never gets an old object.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, bail};
use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify, WatchDescriptor};
use tokio::{sync::mpsc, task::JoinSet, time::Instant};

use crate::{
    ahead,
    cache::Cache,
    history::{self, History, Unit},
};

/// Quiet time after the last change before compiling (files half saved).
const SETTLE: Duration = Duration::from_secs(1);
/// How often a pause (a build running, battery) is checked.
const RECHECK: Duration = Duration::from_secs(2);

pub struct Options {
    /// The project: where it is built from.
    pub root: PathBuf,
    /// Where to distribute the units (the Master's or the Worker's socket).
    pub master: Option<PathBuf>,
    /// Keep compiling on battery.
    pub on_battery: bool,
    /// Whether the Master's Workers preprocess trees (part 4g).
    pub trees: bool,
    /// Units compiling at once with `trees` (as `fusion build` would run
    /// them): this machine only gathers their files.
    pub jobs: usize,
    /// Whether the next build's messages go to a terminal.
    pub color: bool,
    /// Nobody reads what it says (an editor's terminals): each unit ready
    /// goes here instead.
    pub ready: Option<mpsc::UnboundedSender<Unit>>,
}

/// The project as the history knows it: its units and, for each file
/// (by its real path), the units made from it.
struct Project {
    units: Vec<Unit>,
    users: HashMap<PathBuf, Vec<usize>>,
    dirs: HashSet<PathBuf>,
    loaded: Option<SystemTime>,
}

impl Project {
    fn load(path: &Path, root: &Path) -> Self {
        Self::index(History::load(path).units, root, modified(path))
    }

    /// Which units use each file, and the directories to watch.
    fn index(units: Vec<Unit>, root: &Path, loaded: Option<SystemTime>) -> Self {
        let mut users: HashMap<PathBuf, Vec<usize>> = HashMap::new();
        let mut real: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
        let mut dirs = HashSet::new();
        for (index, unit) in units.iter().enumerate() {
            for dep in &unit.deps {
                let resolved = real
                    .entry(dep.clone())
                    .or_insert_with(|| std::fs::canonicalize(dep).ok())
                    .clone();
                let Some(resolved) = resolved else { continue };
                // Only the project's own files change while editing; the
                // system headers are not watched.
                if resolved.starts_with(root) {
                    if let Some(dir) = resolved.parent() {
                        dirs.insert(dir.to_path_buf());
                    }
                }
                users.entry(resolved).or_default().push(index);
            }
        }
        Self {
            units,
            users,
            dirs,
            loaded,
        }
    }

    /// A unit compiled with other files than the history says (an edit
    /// added or removed an `#include`): watches what it uses now.
    fn update(&mut self, index: usize, compiled: Unit, root: &Path) -> bool {
        if self.units[index].deps == compiled.deps {
            return false;
        }
        let mut units = std::mem::take(&mut self.units);
        units[index].deps = compiled.deps;
        *self = Self::index(units, root, self.loaded);
        true
    }

    /// The units that use one of `changed` and are out of date.
    fn affected(&self, changed: &HashSet<PathBuf>) -> Vec<usize> {
        let mut out: Vec<usize> = changed
            .iter()
            .filter_map(|path| self.users.get(path))
            .flatten()
            .copied()
            .collect::<HashSet<_>>()
            .into_iter()
            .filter(|index| self.units[*index].out_of_date() == Some(true))
            .collect();
        out.sort_by(|a, b| self.units[*b].seconds.total_cmp(&self.units[*a].seconds));
        out
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
}

/// Watches directories and sends the paths written, created, moved in or
/// deleted in them. One inotify instance: a thread reads it, and more
/// directories can be added while it does.
struct Watcher {
    inotify: Arc<Inotify>,
    dirs: Arc<Mutex<HashMap<WatchDescriptor, PathBuf>>>,
    watched: HashSet<PathBuf>,
}

impl Watcher {
    fn start() -> Result<(Self, mpsc::UnboundedReceiver<PathBuf>)> {
        let inotify = Arc::new(
            Inotify::init(InitFlags::IN_CLOEXEC)
                .with_context(|| fusion_i18n::t!("starting inotify", "arrancando inotify"))?,
        );
        let dirs: Arc<Mutex<HashMap<WatchDescriptor, PathBuf>>> = Arc::default();
        let (sender, receiver) = mpsc::unbounded_channel();
        let reader = Arc::clone(&inotify);
        let names = Arc::clone(&dirs);
        std::thread::spawn(move || {
            loop {
                let Ok(events) = reader.read_events() else {
                    return;
                };
                for event in events {
                    let dir = names.lock().expect("dirs lock").get(&event.wd).cloned();
                    let (Some(name), Some(dir)) = (event.name, dir) else {
                        continue;
                    };
                    if sender.send(dir.join(name)).is_err() {
                        return;
                    }
                }
            }
        });
        Ok((
            Self {
                inotify,
                dirs,
                watched: HashSet::new(),
            },
            receiver,
        ))
    }

    /// Watches the directories of `wanted` not watched yet.
    fn add(&mut self, wanted: &HashSet<PathBuf>) -> Result<()> {
        let flags = AddWatchFlags::IN_CLOSE_WRITE
            | AddWatchFlags::IN_MOVED_TO
            | AddWatchFlags::IN_CREATE
            | AddWatchFlags::IN_DELETE;
        for dir in wanted.difference(&self.watched.clone()) {
            match self.inotify.add_watch(dir, flags) {
                Ok(descriptor) => {
                    self.dirs
                        .lock()
                        .expect("dirs lock")
                        .insert(descriptor, dir.clone());
                    self.watched.insert(dir.clone());
                }
                Err(nix::errno::Errno::ENOSPC) => bail!(
                    "{}",
                    fusion_i18n::t!(
                        "the system allows no more inotify watches ({} directories here). Raise the limit, for example: sudo sysctl fs.inotify.max_user_watches=524288",
                        "el sistema no deja vigilar más carpetas con inotify ({} aquí). Sube el límite, por ejemplo: sudo sysctl fs.inotify.max_user_watches=524288",
                        wanted.len()
                    )
                ),
                // Gone since the build: nothing to watch there.
                Err(nix::errno::Errno::ENOENT) => {}
                Err(error) => {
                    return Err(error).with_context(|| format!("watching {}", dir.display()));
                }
            }
        }
        Ok(())
    }
}

/// Why nothing new starts now, if anything.
fn pause_reason(cache_root: &Path, on_battery: bool) -> Option<String> {
    if ahead::build_running(cache_root) {
        Some(fusion_i18n::t!(
            "a build is running",
            "hay una compilación en marcha"
        ))
    } else if !on_battery && ahead::on_battery() {
        Some(fusion_i18n::t!(
            "on battery (--on-battery to keep compiling)",
            "con batería (--on-battery para seguir compilando)"
        ))
    } else {
        None
    }
}

/// Runs until Ctrl+C.
pub async fn run(options: Options) -> Result<()> {
    let cache_root = Cache::default_root()?;
    let say = |text: String| {
        if options.ready.is_none() {
            println!("{text}");
        }
    };
    let history_path = history::path(&cache_root, &options.root);
    let root = std::fs::canonicalize(&options.root)?;
    let mut project = Project::load(&history_path, &root);
    if project.units.is_empty() {
        bail!(fusion_i18n::t!(
            "no build history for this directory: build here once with `fusion build -- <command>` \
             (from this same directory) and start `fusion watch` again",
            "no hay historial de compilación de esta carpeta: compila aquí una vez con \
             `fusion build -- <orden>` (desde esta misma carpeta) y vuelve a arrancar `fusion watch`"
        ));
    }
    let (mut watcher, mut changes) = Watcher::start()?;
    watcher.add(&project.dirs)?;
    say(fusion_i18n::t!(
        "Watching {} directories for the {} units of the last build. Ctrl+C to stop.",
        "Vigilando {} carpetas para las {} unidades de la última compilación. Ctrl+C para parar.",
        project.dirs.len(),
        project.units.len()
    ));
    let exe = std::env::current_exe().with_context(|| {
        fusion_i18n::t!(
            "finding the Fusion executable",
            "buscando el ejecutable de Fusion"
        )
    })?;
    let ahead_options = ahead::Options {
        exe,
        master: options.master.clone(),
        color: options.color,
        idle: true,
        trees: options.trees,
    };
    let here = std::thread::available_parallelism().map_or(1, usize::from);
    let slots = if options.trees {
        options.jobs.max(here)
    } else {
        here
    };
    // A tree only goes with files settled (`direct::UNSETTLED`): sooner,
    // after a `git pull`, every unit would be preprocessed here.
    let quiet = if options.trees {
        crate::direct::UNSETTLED + Duration::from_millis(250)
    } else {
        SETTLE
    };

    let mut changed: HashSet<PathBuf> = HashSet::new();
    let mut settle_at: Option<Instant> = None;
    let mut queue: Vec<usize> = Vec::new();
    let mut running: JoinSet<(usize, bool, Option<Unit>)> = JoinSet::new();
    let mut handles: HashMap<usize, tokio::task::AbortHandle> = HashMap::new();
    let mut ready: Vec<Unit> = Vec::new();
    let mut failed = 0_usize;
    let mut paused: Option<String> = None;
    loop {
        // Start what can start.
        let reason = if queue.is_empty() {
            None
        } else {
            pause_reason(&cache_root, options.on_battery)
        };
        if reason != paused {
            match &reason {
                Some(reason) => say(fusion_i18n::t!("Paused: {reason}.", "En pausa: {reason}.")),
                None if paused.is_some() => say(fusion_i18n::t!("Resumed.", "Reanudado.")),
                None => {}
            }
            paused = reason;
        }
        while paused.is_none() && running.len() < slots && !queue.is_empty() {
            let index = queue.remove(0);
            match ahead::spawn(&project.units[index], &ahead_options) {
                Ok(mut unit) => {
                    let handle = running.spawn(async move {
                        let ok = unit.wait().await;
                        (index, ok, unit.as_compiled())
                    });
                    handles.insert(index, handle);
                }
                Err(error) => {
                    eprintln!("{error:#}");
                    failed += 1;
                }
            }
        }
        let settle = async {
            match settle_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let recheck = async {
            if paused.is_some() {
                tokio::time::sleep(RECHECK).await
            } else {
                std::future::pending().await
            }
        };
        tokio::select! {
            path = changes.recv() => {
                let Some(path) = path else { bail!(fusion_i18n::t!("the file watcher stopped", "el vigilante de archivos se paró")) };
                let path = std::fs::canonicalize(&path).unwrap_or(path);
                if path == history_path || path.starts_with(&cache_root) {
                    continue;
                }
                changed.insert(path);
                settle_at = Some(Instant::now() + quiet);
            }
            () = settle => {
                settle_at = None;
                // A build since: its history knows the units of now.
                if modified(&history_path) != project.loaded {
                    let reloaded = Project::load(&history_path, &root);
                    if !reloaded.units.is_empty() {
                        watcher.add(&reloaded.dirs)?;
                        // Indices change: what was queued or running is redone.
                        // A new set, not abort_all: a task that already ended
                        // would still hand back an index of the old history.
                        queue.clear();
                        running = JoinSet::new();
                        handles.clear();
                        project = reloaded;
                    }
                }
                let affected = project.affected(&changed);
                changed.clear();
                for index in affected {
                    // Edited again while compiling: that result is useless.
                    if let Some(handle) = handles.remove(&index) {
                        handle.abort();
                    }
                    if !queue.contains(&index) {
                        queue.push(index);
                    }
                }
                let units = &project.units;
                queue.sort_by(|a, b| units[*b].seconds.total_cmp(&units[*a].seconds));
            }
            joined = running.join_next(), if !running.is_empty() => {
                if let Some(Ok((index, ok, compiled))) = joined {
                    handles.remove(&index);
                    if let Some(compiled) = compiled {
                        if project.update(index, compiled, &root) {
                            watcher.add(&project.dirs)?;
                        }
                    }
                    if ok {
                        if let Some(done) = &options.ready {
                            let _ = done.send(project.units[index].clone());
                        }
                        ready.push(project.units[index].clone());
                    } else {
                        failed += 1;
                    }
                }
                if running.is_empty() && queue.is_empty() && (!ready.is_empty() || failed > 0) {
                    let mut line = fusion_i18n::t!("{} unit(s) ready in the cache", "{} unidad(es) lista(s) en la caché", ready.len());
                    if !ready.is_empty() {
                        line.push_str(&format!(": {}", ahead::describe(&ready)));
                    }
                    if failed > 0 {
                        line.push_str(&format!(
                            "; {failed} did not compile (the build will show why)"
                        ));
                    }
                    say(format!("{line}."));
                    ready.clear();
                    failed = 0;
                }
            }
            () = recheck => {}
            result = tokio::signal::ctrl_c() => {
                result.with_context(|| fusion_i18n::t!("waiting for Ctrl+C", "esperando Ctrl+C"))?;
                say(fusion_i18n::t!("Stopping.", "Parando."));
                return Ok(());
            }
        }
    }
}
