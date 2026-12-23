//! Compiling units before the build asks for them (design section 3.6).
//!
//! Each unit runs as `fusion cc` with [`history::ahead_args`]: it goes
//! through the cache and, when the build is distributed, through the Master
//! like any other unit, and its result only goes into the cache. While it
//! compiles it holds the unit's lock ([`crate::cache::Cache::compiling`]),
//! so the build, if it asks for the same unit meanwhile, waits for it
//! instead of compiling it twice.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
};

use anyhow::{Context, Result};

use crate::{
    AHEAD_COLOR_ENV, LOG_ENV, MASQUERADE_ENV, MASTER_ENV,
    cache::Cache,
    history::{self, Unit},
};

/// How units are compiled ahead.
#[derive(Clone, Debug)]
pub struct Options {
    /// The Fusion executable.
    pub exe: PathBuf,
    /// Where to distribute them (the Master's or the Worker's socket).
    pub master: Option<PathBuf>,
    /// Whether the build's compiler messages go to a terminal.
    pub color: bool,
    /// At the lowest priority (`fusion watch`: the machine is the user's).
    pub idle: bool,
    /// Units with changed files go to the Workers as trees (part 4g), so
    /// the Workers also do their preprocessing.
    pub trees: bool,
}

/// A unit compiling ahead; stopped when dropped.
pub struct Running {
    pub unit: Unit,
    child: tokio::process::Child,
    work: tempfile::TempDir,
}

impl Running {
    /// Waits for it; whether it compiled (its result is in the cache).
    pub async fn wait(&mut self) -> bool {
        self.child.wait().await.is_ok_and(|status| status.success())
    }

    /// The unit as it compiled now: its files may have changed since the
    /// build (a new `#include`). `None` if `fusion cc` did not say.
    pub fn as_compiled(&self) -> Option<Unit> {
        let log = fs::read_to_string(self.work.path().join(UNIT_LOG)).ok()?;
        let compiled = units_in_log(&log).into_iter().next()?;
        Some(Unit {
            deps: compiled.deps,
            ..self.unit.clone()
        })
    }
}

/// Where the `fusion cc` of a unit compiled ahead reports it.
const UNIT_LOG: &str = "unit.log";

/// Starts compiling `unit` ahead.
pub fn spawn(unit: &Unit, options: &Options) -> Result<Running> {
    let work = tempfile::Builder::new()
        .prefix("fusion-ahead-")
        .tempdir()
        .with_context(|| {
            fusion_i18n::t!(
                "creating a temporary directory",
                "creando una carpeta temporal"
            )
        })?;
    let args = history::ahead_args(&unit.args, &work.path().join("ahead.o"));
    // Its own log, apart from any build's summary.
    let log = work.path().join(UNIT_LOG);
    fs::write(&log, b"").with_context(|| {
        fusion_i18n::t!(
            "creating the unit's log",
            "creando el registro de la unidad"
        )
    })?;
    let nice = options
        .idle
        .then(|| crate::compiler::resolve(std::ffi::OsStr::new("nice")).ok());
    let mut command = match nice.flatten() {
        Some(nice) => {
            let mut command = tokio::process::Command::new(nice);
            command.args(["-n", "19"]).arg(&options.exe);
            command
        }
        None => tokio::process::Command::new(&options.exe),
    };
    command
        .arg("cc")
        .arg(&unit.compiler)
        .args(args)
        .current_dir(&unit.cwd)
        // Not part of any build's summary (the build counts it as a hit).
        .env(LOG_ENV, &log)
        .env_remove(MASQUERADE_ENV)
        .env(AHEAD_COLOR_ENV, if options.color { "1" } else { "0" })
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match &options.master {
        Some(socket) => command.env(MASTER_ENV, socket),
        None => command.env_remove(MASTER_ENV),
    };
    if options.trees {
        command
            .env(crate::TREES_ENV, "1")
            .env(crate::AHEAD_OF_ENV, serde_json::to_string(&unit.args)?);
    } else {
        command
            .env_remove(crate::TREES_ENV)
            .env_remove(crate::AHEAD_OF_ENV);
    }
    let child = command
        .spawn()
        .with_context(|| format!("compiling {} ahead", unit.name()))?;
    Ok(Running {
        unit: unit.clone(),
        child,
        work,
    })
}

/// The units of a build, from the lines `fusion cc` left in its log.
pub fn units_in_log(log: &str) -> Vec<Unit> {
    log.lines()
        .filter_map(|line| line.strip_prefix("unit\t"))
        .filter_map(|json| serde_json::from_str(json).ok())
        .collect()
}

/// Held by `fusion build` while it runs: `fusion watch` starts nothing new
/// meanwhile (the build needs the slots; what is already compiling ahead
/// the build waits for instead of compiling it again).
pub fn hold_build_marker(cache_root: &Path) -> Option<nix::fcntl::Flock<fs::File>> {
    let file = open_marker(cache_root)?;
    nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockShared).ok()
}

/// Whether a `fusion build` is running with this cache.
pub fn build_running(cache_root: &Path) -> bool {
    let Some(file) = open_marker(cache_root) else {
        return false;
    };
    nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusiveNonblock).is_err()
}

fn open_marker(cache_root: &Path) -> Option<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    Cache::create_private_dir(cache_root).ok()?;
    fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(cache_root.join("build-running"))
        .ok()
}

/// Whether this machine runs on battery: it has a mains supply and none is
/// online. Unknown counts as not on battery.
pub fn on_battery() -> bool {
    on_battery_in(Path::new("/sys/class/power_supply"))
}

fn on_battery_in(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut mains = false;
    for entry in entries.flatten() {
        let read = |name: &str| {
            fs::read_to_string(entry.path().join(name))
                .map(|text| text.trim().to_owned())
                .unwrap_or_default()
        };
        if read("type") == "Mains" {
            mains = true;
            if read("online") == "1" {
                return false;
            }
        }
    }
    mains
}

/// The first names of `units`, for messages.
pub fn describe(units: &[Unit]) -> String {
    let mut names: Vec<String> = units.iter().take(3).map(Unit::name).collect();
    if units.len() > 3 {
        names.push(fusion_i18n::t!("and {} more", "y {} más", units.len() - 3));
    }
    names.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_is_mains_present_and_none_online() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(!on_battery_in(dir.path()), "no supplies: a desktop");
        let supply = |name: &str, kind: &str, online: Option<&str>| {
            let path = dir.path().join(name);
            fs::create_dir_all(&path).expect("dir");
            fs::write(path.join("type"), format!("{kind}\n")).expect("type");
            if let Some(online) = online {
                fs::write(path.join("online"), format!("{online}\n")).expect("online");
            }
        };
        supply("BAT0", "Battery", None);
        assert!(!on_battery_in(dir.path()), "a battery alone says nothing");
        supply("AC", "Mains", Some("0"));
        assert!(on_battery_in(dir.path()));
        supply("ADP1", "Mains", Some("1"));
        assert!(!on_battery_in(dir.path()));
    }

    #[test]
    fn a_running_build_is_seen_while_it_holds_the_marker() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(!build_running(dir.path()));
        let first = hold_build_marker(dir.path()).expect("marker");
        // Two builds at once are fine.
        let second = hold_build_marker(dir.path()).expect("marker");
        assert!(build_running(dir.path()));
        drop(first);
        assert!(build_running(dir.path()));
        drop(second);
        assert!(!build_running(dir.path()));
    }
}
