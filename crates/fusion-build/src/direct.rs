//! Direct mode (design section 3.3, part A): a unit found in the cache
//! without preprocessing it.
//!
//! Preprocessing every unit to compute its key is most of what a cache hit
//! costs (on a slow machine, most of a full-cache build). After a unit has
//! been preprocessed once, its *manifest* says which files it was made from
//! (as `stat` saw each: device, inode, size and both times) and which result
//! key that gave. Next time, if
//! the same command finds every one of those files unchanged, the result
//! key is known without running the preprocessor.
//!
//! What can change the preprocessed code without changing those files, and
//! how it is covered:
//! - the command, the compiler, the working directory and the variables
//!   that change preprocessing: all in the direct key;
//! - a new header that shadows one that was used: in every directory that
//!   held a file of the unit, every include directory of the command and
//!   the compiler's own include directories, the manifest records which of
//!   the names in the unit's file paths exist (a header named like one the
//!   unit used, or a directory like `sys`, appearing there is seen). Not
//!   covered: a header that only a `__has_include` looked for, appearing
//!   later (as in ccache's direct mode);
//! - `__DATE__`, `__TIME__` and `__TIMESTAMP__`: a unit whose files use
//!   them never gets a manifest.
//!
//! Anything unusual (sysroots, preprocessor options passed through `-Wp,`,
//! dependency files requested through the environment) is not handled: the
//! unit is preprocessed as before.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{cache, compiler, history, invocation::Compilation};

/// Changing what goes into the key or the manifest changes it.
const VERSION: &str = "fusion-direct-3";
const DIR: &str = "direct";

/// Variables that change what the preprocessor reads or writes.
const PREPROCESS_ENV: &[&str] = &[
    "CPATH",
    "C_INCLUDE_PATH",
    "CPLUS_INCLUDE_PATH",
    "OBJC_INCLUDE_PATH",
    "SOURCE_DATE_EPOCH",
];
/// Variables that make the preprocessor write a dependency file of its own.
const DEPENDENCY_ENV: &[&str] = &["DEPENDENCIES_OUTPUT", "SUNPRO_DEPENDENCIES"];
/// Options whose effect on the include search this module does not model.
const UNMODELED: &[&str] = &[
    "--sysroot",
    "-isysroot",
    "-iprefix",
    "-iwithprefix",
    "-iwithprefixbefore",
    "-nostdinc",
    "-nostdinc++",
    "-I-",
];
/// Include directories given by the command (separate value or joined).
const INCLUDE_DIRS: &[&str] = &["-I", "-iquote", "-isystem", "-idirafter"];
/// Macros that change with the time of the compilation.
const TIME_MACROS: &[&[u8]] = &[b"__DATE__", b"__TIME__", b"__TIMESTAMP__"];
/// Most bytes of files read to look for the time macros (a bound, not a
/// goal).
const MAX_BYTES: u64 = 1 << 30;
/// A file changed this recently, measured from when its unit started to
/// be preprocessed, may have changed while it was read (and file systems
/// keep times with a coarse clock, FAT to two seconds): such a unit gets
/// no manifest this time.
pub(crate) const UNSETTLED: Duration = Duration::from_secs(3);
/// Part 5e.3b: the same on a local file system that keeps times to the
/// nanosecond, where a change made while the compiler ran is always dated
/// after it started (less a tick of the kernel's coarse clock).
const UNSETTLED_FINE: Duration = Duration::from_millis(100);
/// A directory unchanged for this long (the system's include directories)
/// is checked by its modification time, which changes whenever an entry is
/// added, removed or renamed, instead of being listed: listing them is most
/// of what checking a manifest costs.
const SETTLED_SECS: u64 = 600;

/// What a unit was made from last time, and the result key it gave.
#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    /// The ordinary cache key of the preprocessed code.
    pub result: String,
    /// Every file the preprocessor read, as `stat` saw it.
    files: Vec<(PathBuf, FileState)>,
    /// Part 5e.3b: the SHA-256 of each of `files`, in the same order: a
    /// file written again with the same content (a branch switched and
    /// back) still matches. Empty in manifests from before.
    #[serde(default)]
    hashes: Vec<String>,
    /// Directories that must look as they did.
    dirs: Vec<(PathBuf, DirState)>,
    /// The dependency file the build asked for, as the compiler wrote it.
    depfile: Option<(PathBuf, Vec<u8>)>,
}

/// A file as `stat` sees it. Its change time cannot be set by any program:
/// writing, renaming or replacing the file changes it, so the same state
/// means the same content (given [`UNSETTLED`]), without reading the file.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileState {
    device: u64,
    inode: u64,
    size: u64,
    modified: i128,
    pub(crate) changed: i128,
}

impl FileState {
    pub fn of(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::metadata(path).ok()?;
        metadata.is_file().then(|| Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.size(),
            modified: nanos(metadata.mtime(), metadata.mtime_nsec()),
            changed: nanos(metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}

fn nanos(seconds: i64, nanoseconds: i64) -> i128 {
    i128::from(seconds) * 1_000_000_000 + i128::from(nanoseconds)
}

/// How a directory looked when the manifest was written.
#[derive(Debug, Serialize, Deserialize)]
enum DirState {
    /// Its modification time (nanoseconds), for a directory unchanged for
    /// [`SETTLED_SECS`]: any other time means it changed.
    Settled(i128),
    /// The hash of its entries named like a part of the unit's file paths
    /// (`absent` if it could not be listed).
    Names(String),
    /// Part 5e.3b: a settled directory of the project, by its time or, if
    /// that changed (a file in it written again), by its names.
    Both(i128, String),
}

impl Manifest {
    /// The files of the unit, for the build's history.
    pub fn deps(&self) -> Vec<PathBuf> {
        self.files
            .iter()
            .map(|(path, _)| history::normalize(path))
            .collect()
    }

    /// Writes the dependency file the build asked for, as the
    /// preprocessor would have.
    pub fn write_depfile(&self) -> anyhow::Result<()> {
        if let Some((path, content)) = &self.depfile {
            cache::write_atomically(path, content, None)?;
        }
        Ok(())
    }
}

/// The direct key of `unit`: everything that decides what the preprocessor
/// reads and writes, except the content of the files. `None`: the unit
/// uses something this module does not model.
pub fn key(
    mode: &str,
    identity: &str,
    name: &OsStr,
    unit: &Compilation,
    color: bool,
    cwd: &Path,
    env: &[&str],
) -> Option<String> {
    if !usable(unit) {
        return None;
    }
    let mut hash = Sha256::new();
    let mut field = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    field(VERSION.as_bytes());
    field(mode.as_bytes());
    field(identity.as_bytes());
    field(name.as_encoded_bytes());
    field(cwd.as_os_str().as_encoded_bytes());
    field(&(unit.args.len() as u64).to_le_bytes());
    for arg in &unit.args {
        field(arg.as_bytes());
    }
    field(if color { b"color" } else { b"plain" });
    for variable in env.iter().chain(PREPROCESS_ENV) {
        field(variable.as_bytes());
        match std::env::var_os(variable) {
            Some(value) => field(value.as_encoded_bytes()),
            None => field(b"\0unset"),
        }
    }
    Some(compiler::hex(&hash.finalize()))
}

fn usable(unit: &Compilation) -> bool {
    if DEPENDENCY_ENV
        .iter()
        .any(|variable| std::env::var_os(variable).is_some())
    {
        return false;
    }
    !unit.args.iter().any(|arg| {
        arg.starts_with("-Wp,")
            || arg.starts_with("-Xpreprocessor")
            || arg.starts_with("--sysroot=")
            || UNMODELED.contains(&arg.as_str())
    })
}

fn path_of(root: &Path, key: &str) -> PathBuf {
    root.join(DIR).join(&key[..2]).join(format!("{key}.json"))
}

/// Manifests kept per direct key (part 5e.3b): one for each recent
/// content of the unit's files, so that going back to one finds it.
const MAX_MANIFESTS: usize = 4;

/// The manifests of `key`, newest first (a manifest from before 5e.3b is
/// a single object).
fn read_all(root: &Path, key: &str) -> Vec<Manifest> {
    let Ok(data) = fs::read(path_of(root, key)) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<Manifest>>(&data)
        .or_else(|_| serde_json::from_slice::<Manifest>(&data).map(|one| vec![one]))
        .unwrap_or_default()
}

/// The manifest of `key` whose files and directories are all as they
/// were: by their state or, failing that, by their content.
pub fn check(root: &Path, key: &str) -> Option<Manifest> {
    read_all(root, key).into_iter().find(still_valid)
}

fn still_valid(manifest: &Manifest) -> bool {
    for (index, (path, expected)) in manifest.files.iter().enumerate() {
        if FileState::of(path).as_ref() == Some(expected) {
            continue;
        }
        // An empty hash (a system header): its state only.
        let same = manifest
            .hashes
            .get(index)
            .is_some_and(|hash| !hash.is_empty() && content_hash(path).as_ref() == Some(hash));
        if !same {
            return false;
        }
    }
    let names = names_of(manifest.files.iter().map(|(path, _)| path.as_path()));
    manifest
        .dirs
        .iter()
        .all(|(dir, state)| unchanged(dir, state, &names))
}

/// SHA-256 of a file's content.
fn content_hash(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash).ok()?;
    Some(compiler::hex(&hash.finalize()))
}

/// How the unit was preprocessed, for [`remember`].
pub struct Preprocessed<'a> {
    /// The preprocessed code.
    pub code: &'a [u8],
    /// When the preprocessor started.
    pub started: SystemTime,
    /// The code keeps every use of the macros (`-fdirectives-only`), so
    /// the time macros can be looked for in it instead of in the files.
    pub macros_kept: bool,
}

/// Remembers what `unit` was made from, from the line markers of its
/// preprocessed code, and the `result` key it gave. Does nothing when the
/// unit uses the time macros, a file changed too recently or something
/// cannot be read: the unit is then preprocessed next time, as without
/// this module.
#[allow(clippy::too_many_arguments)]
pub fn remember(
    root: &Path,
    key: &str,
    result: &str,
    preprocessed: &Preprocessed<'_>,
    unit: &Compilation,
    cwd: &Path,
    compiler: &Path,
    identity: &str,
) {
    let _ = try_remember(
        root,
        key,
        result,
        preprocessed,
        unit,
        cwd,
        compiler,
        identity,
    );
}

#[allow(clippy::too_many_arguments)]
fn try_remember(
    root: &Path,
    key: &str,
    result: &str,
    preprocessed: &Preprocessed<'_>,
    unit: &Compilation,
    cwd: &Path,
    compiler: &Path,
    identity: &str,
) -> Option<()> {
    if preprocessed.macros_kept && uses_time_macros(preprocessed.code) {
        return None;
    }
    let names = history::marked_files(preprocessed.code);
    let mut manifest = build(
        root,
        names,
        preprocessed.started,
        !preprocessed.macros_kept,
        None,
        None,
        unit,
        cwd,
        compiler,
        identity,
    )?;
    manifest.result = result.to_owned();
    store(root, key, &manifest)
}

/// Depend mode: the manifest of a unit compiled without preprocessing it
/// first, from the files its dependency file lists (`depfile`, written by
/// that compilation with `-MD`, so system headers included). Its result
/// key is made from the direct key and the state of those files: the same
/// state means the same content, so the same object.
#[allow(clippy::too_many_arguments)]
pub fn from_depfile(
    root: &Path,
    key: &str,
    depfile: &[u8],
    started: SystemTime,
    unit: &Compilation,
    cwd: &Path,
    compiler: &Path,
    identity: &str,
) -> Option<Manifest> {
    let names = depfile_prerequisites(depfile)?;
    let mut manifest = build(
        root, names, started, true, None, None, unit, cwd, compiler, identity,
    )?;
    let mut hash = Sha256::new();
    hash.update(b"fusion-depend-1\0");
    hash.update(key.as_bytes());
    hash.update(serde_json::to_vec(&manifest.files).ok()?);
    manifest.result = compiler::hex(&hash.finalize());
    Some(manifest)
}

/// Whether direct key `key` has a manifest, current or not, or was
/// [marked](mark_known).
pub fn known(root: &Path, key: &str) -> bool {
    let path = path_of(root, key);
    path.exists() || path.with_extension("seen").exists()
}

/// Remembers that direct key `key` was compiled, for [`known`], when it
/// got no manifest.
pub fn mark_known(root: &Path, key: &str) {
    let path = path_of(root, key).with_extension("seen");
    if path
        .parent()
        .is_some_and(|parent| cache::Cache::create_private_dir(parent).is_ok())
    {
        let _ = cache::write_atomically(&path, b"", Some(0o600));
    }
}

/// Whether every file in `names` exists and has not changed since
/// `since` (by its change time, which no program can set).
pub fn unchanged_since(names: &[String], cwd: &Path, since: SystemTime) -> bool {
    let Some(since) = nanos_of(since) else {
        return false;
    };
    names
        .iter()
        .all(|name| FileState::of(&cwd.join(name)).is_some_and(|state| state.changed < since))
}

/// Part 4g: the manifest of a unit preprocessed elsewhere from files read
/// here in the `states` given (by normalized path): `names` are the files
/// its code came from, each of which must still be in that state.
#[allow(clippy::too_many_arguments)]
pub fn from_states(
    root: &Path,
    result: &str,
    names: Vec<String>,
    states: &std::collections::BTreeMap<PathBuf, FileState>,
    started: SystemTime,
    depfile: Option<&[u8]>,
    unit: &Compilation,
    cwd: &Path,
    compiler: &Path,
    identity: &str,
) -> Option<Manifest> {
    let mut manifest = build(
        root,
        names,
        started,
        false,
        Some(states),
        depfile,
        unit,
        cwd,
        compiler,
        identity,
    )?;
    manifest.result = result.to_owned();
    Some(manifest)
}

/// The files of the newest manifest of `key`, current or not (part 4g).
pub fn files_of(root: &Path, key: &str) -> Option<Vec<PathBuf>> {
    let manifest = read_all(root, key).into_iter().next()?;
    Some(manifest.files.into_iter().map(|(path, _)| path).collect())
}

/// Where the preprocessor looks for the unit's files besides next to
/// each includer: the command's include directories, the source's and
/// the compiler's own.
pub fn search_dirs(
    root: &Path,
    compiler: &Path,
    identity: &str,
    unit: &Compilation,
    cwd: &Path,
) -> Option<Vec<PathBuf>> {
    let mut dirs: Vec<PathBuf> = include_dirs(&unit.args)
        .into_iter()
        .map(|dir| cwd.join(dir))
        .collect();
    if let Some(parent) = cwd.join(&unit.args[unit.source_index]).parent() {
        dirs.push(parent.to_path_buf());
    }
    dirs.push(cwd.to_path_buf());
    dirs.extend(compiler_dirs(root, compiler, identity, unit)?);
    Some(dirs)
}

/// The latest change time (nanoseconds) a file may have to count as
/// settled for a unit started at `started`.
pub fn settled_before(started: SystemTime) -> Option<i128> {
    nanos_of(started.checked_sub(UNSETTLED)?)
}

/// Writes the manifest of direct key `key`, before the ones it already
/// had (up to [`MAX_MANIFESTS`]; one with the same result is replaced).
pub fn store(root: &Path, key: &str, manifest: &Manifest) -> Option<()> {
    let path = path_of(root, key);
    cache::Cache::create_private_dir(path.parent()?).ok()?;
    let older = read_all(root, key);
    let mut all: Vec<&Manifest> = vec![manifest];
    all.extend(
        older
            .iter()
            .filter(|old| old.result != manifest.result)
            .take(MAX_MANIFESTS - 1),
    );
    let json = serde_json::to_vec(&all).ok()?;
    cache::write_atomically(&path, &json, Some(0o600)).ok()
}

/// The manifest of a unit made from the files `names` (as the compiler
/// named them), without its result key. `None` when a file is missing,
/// changed too recently or (with `read_for_macros`) uses a time macro, or
/// (with `expected`, by normalized path) is not in the state given there.
#[allow(clippy::too_many_arguments)]
fn build(
    root: &Path,
    names: Vec<String>,
    started: SystemTime,
    read_for_macros: bool,
    expected: Option<&std::collections::BTreeMap<PathBuf, FileState>>,
    depfile: Option<&[u8]>,
    unit: &Compilation,
    cwd: &Path,
    compiler: &Path,
    identity: &str,
) -> Option<Manifest> {
    if names.is_empty() || names.len() > history::MAX_DEPS {
        return None;
    }
    let settled_before = nanos_of(started.checked_sub(UNSETTLED)?)?;
    let settled_before_fine = nanos_of(started.checked_sub(UNSETTLED_FINE)?)?;
    let mut budget = MAX_BYTES;
    let mut files = Vec::with_capacity(names.len());
    let mut hashes = Vec::with_capacity(names.len());
    let mut dirs = BTreeSet::new();
    let system = compiler_dirs(root, compiler, identity, unit)?;
    for name in names {
        // As the compiler named it: no normalisation, which could
        // name another file through a symbolic link.
        let path = cwd.join(&name);
        let state = FileState::of(&path)?;
        let settled = state.changed < settled_before
            || (state.changed < settled_before_fine && fine_clock(&path, &state));
        if !settled {
            return None;
        }
        if let Some(expected) = expected {
            if expected.get(&history::normalize(&path)) != Some(&state) {
                return None;
            }
        }
        // The compiler's own headers (most of a unit's files: 235 of 264
        // in Git) are not read: none uses a time macro, and a changed one
        // changes its state. No hash: only its state makes it current.
        // shortcut: a system header with __DATE__ would go unnoticed; read
        // them too if one ever shows up.
        let hash = if system.iter().any(|own| path.starts_with(own)) {
            String::new()
        } else {
            let (uses_time_macros, hash) = read_file(&path, &mut budget)?;
            if read_for_macros && uses_time_macros {
                return None;
            }
            // Read as it was compiled: not written again meanwhile.
            if FileState::of(&path).as_ref() != Some(&state) {
                return None;
            }
            hash
        };
        if let Some(parent) = path.parent() {
            dirs.insert(parent.to_path_buf());
        }
        files.push((path, state));
        hashes.push(hash);
    }

    let source = cwd.join(&unit.args[unit.source_index]);
    if let Some(parent) = source.parent() {
        dirs.insert(parent.to_path_buf());
    }
    for dir in include_dirs(&unit.args) {
        dirs.insert(cwd.join(dir));
    }
    dirs.extend(system.iter().cloned());
    let given = depfile;
    let depfile = match depfile_path(unit) {
        Some(path) => {
            let path = cwd.join(path);
            let content = match given {
                Some(content) => content.to_vec(),
                None => fs::read(&path).ok()?,
            };
            Some((path, content))
        }
        None => None,
    };
    let names = names_of(files.iter().map(|(path, _)| path.as_path()));
    Some(Manifest {
        result: String::new(),
        files,
        hashes,
        dirs: dirs
            .into_iter()
            .map(|dir| {
                // The compiler's own are large and seldom change: by time.
                let listed = !system.iter().any(|own| dir.starts_with(own));
                let state = dir_state(&dir, &names, listed);
                (dir, state)
            })
            .collect(),
        depfile,
    })
}

/// The prerequisites of the first rule of a dependency file as GCC writes
/// it (`obj.o: a.c b.h \` and so on; `\ ` is a space, `\#` a `#`, `$$` a
/// `$`). `None` if it does not look like one: then no manifest, never a
/// list with a file missing.
pub fn depfile_prerequisites(text: &[u8]) -> Option<Vec<String>> {
    let text = std::str::from_utf8(text).ok()?;
    let mut words: Vec<(String, bool)> = Vec::new();
    let mut word = String::new();
    let mut escaped_end = false;
    let mut chars = text.chars().peekable();
    let finish = |word: &mut String, escaped_end: &mut bool, words: &mut Vec<(String, bool)>| {
        if !word.is_empty() {
            words.push((std::mem::take(word), *escaped_end));
        }
        *escaped_end = false;
    };
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let mut slashes = 1;
                while chars.peek() == Some(&'\\') {
                    chars.next();
                    slashes += 1;
                }
                match chars.peek() {
                    Some(' ') | Some('\t') => {
                        word.extend(std::iter::repeat_n('\\', slashes / 2));
                        if slashes % 2 == 1 {
                            word.push(chars.next()?);
                            escaped_end = true;
                        }
                    }
                    Some('\n') if slashes == 1 => {
                        chars.next();
                        finish(&mut word, &mut escaped_end, &mut words);
                    }
                    Some('#') if slashes == 1 => {
                        word.push(chars.next()?);
                        escaped_end = true;
                    }
                    _ => word.extend(std::iter::repeat_n('\\', slashes)),
                }
            }
            '$' if chars.peek() == Some(&'$') => {
                chars.next();
                word.push('$');
                escaped_end = false;
            }
            ' ' | '\t' | '\r' => finish(&mut word, &mut escaped_end, &mut words),
            '\n' => {
                finish(&mut word, &mut escaped_end, &mut words);
                break;
            }
            _ => {
                word.push(c);
                escaped_end = false;
            }
        }
    }
    finish(&mut word, &mut escaped_end, &mut words);
    // The targets end at the first word ending in an unescaped colon.
    let colon = words
        .iter()
        .position(|(word, escaped)| word.ends_with(':') && !escaped)?;
    let out: Vec<String> = words[colon + 1..]
        .iter()
        .map(|(word, _)| word.clone())
        .collect();
    (!out.is_empty()).then_some(out)
}

/// Whether `path`, in `state`, is on a local file system whose times are
/// kept to the nanosecond (whole seconds in both times mean a coarse one;
/// a network file system has its own clock).
fn fine_clock(path: &Path, state: &FileState) -> bool {
    const FINE: &[i64] = &[
        0xEF53,      // ext2, ext3, ext4
        0x9123_683E, // btrfs
        0x5846_5342, // xfs
        0x0102_1994, // tmpfs
        0x794C_7630, // overlayfs
        0xF2F5_2010, // f2fs
        0x2FC1_2FC1, // zfs
        0xCA45_1A4E, // bcachefs
    ];
    let whole = |time: i128| time % 1_000_000_000 == 0;
    if whole(state.modified) && whole(state.changed) {
        return false;
    }
    nix::sys::statfs::statfs(path).is_ok_and(|fs| {
        #[allow(clippy::unnecessary_cast)]
        let kind = fs.filesystem_type().0 as i64;
        FINE.contains(&kind)
    })
}

/// Whether `code` mentions a time macro.
fn uses_time_macros(code: &[u8]) -> bool {
    TIME_MACROS
        .iter()
        .any(|name| memchr::memmem::find(code, name).is_some())
}

/// Whether a file mentions a time macro, and the SHA-256 of its content
/// (`None`: it cannot be read, or is over the `budget` left).
fn read_file(path: &Path, budget: &mut u64) -> Option<(bool, String)> {
    let file = fs::File::open(path).ok()?;
    let mut data = Vec::new();
    file.take(*budget + 1).read_to_end(&mut data).ok()?;
    *budget = budget.checked_sub(data.len() as u64)?;
    Some((
        uses_time_macros(&data),
        compiler::hex(compiler::sha256(&data).as_ref()),
    ))
}

/// `time` in nanoseconds since the epoch.
fn nanos_of(time: SystemTime) -> Option<i128> {
    let since = time.duration_since(std::time::UNIX_EPOCH).ok()?;
    since.as_nanos().try_into().ok()
}

/// Every name in the paths of the unit's files (`value.h`, `sys`,
/// `include`…): only an entry with one of these names can take the place
/// of a file the unit used.
fn names_of<'a>(files: impl Iterator<Item = &'a Path>) -> BTreeSet<Vec<u8>> {
    files
        .flat_map(|path| path.components())
        .filter_map(|component| match component {
            std::path::Component::Normal(name) => Some(name.as_encoded_bytes().to_vec()),
            _ => None,
        })
        .collect()
}

/// The state to remember for `dir`: its time if it has not changed for a
/// while, otherwise its entries.
fn dir_state(dir: &Path, names: &BTreeSet<Vec<u8>>, listed: bool) -> DirState {
    let settled = fs::metadata(dir)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_some_and(|age| age.as_secs() >= SETTLED_SECS);
    match modified(dir).filter(|_| settled) {
        Some(time) if listed => DirState::Both(time, hash_dir(dir, names)),
        Some(time) => DirState::Settled(time),
        None => DirState::Names(hash_dir(dir, names)),
    }
}

/// Whether `dir` looks as `state` says it did.
fn unchanged(dir: &Path, state: &DirState, names: &BTreeSet<Vec<u8>>) -> bool {
    match state {
        DirState::Settled(time) => modified(dir) == Some(*time),
        DirState::Names(hash) => &hash_dir(dir, names) == hash,
        DirState::Both(time, hash) => modified(dir) == Some(*time) || &hash_dir(dir, names) == hash,
    }
}

/// Modification time of `dir` in nanoseconds since the epoch.
fn modified(dir: &Path) -> Option<i128> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(dir).ok()?;
    Some(nanos(metadata.mtime(), metadata.mtime_nsec()))
}

/// Hash of the entries of `dir` among `names` (`absent` if it cannot be
/// listed). Other entries, such as the objects the build writes next to
/// its sources, cannot change what the preprocessor finds.
fn hash_dir(dir: &Path, names: &BTreeSet<Vec<u8>>) -> String {
    let Ok(entries) = fs::read_dir(dir) else {
        return "absent".to_owned();
    };
    let present: BTreeSet<_> = entries
        .flatten()
        .map(|entry| entry.file_name().into_encoded_bytes())
        .filter(|name| names.contains(name))
        .collect();
    let mut hash = Sha256::new();
    for name in present {
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(&name);
    }
    compiler::hex(&hash.finalize())
}

/// The include directories named by the command.
fn include_dirs(args: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if INCLUDE_DIRS.contains(&arg) {
            if let Some(value) = args.get(index + 1) {
                out.push(PathBuf::from(value));
            }
            index += 2;
            continue;
        }
        if let Some(value) = INCLUDE_DIRS
            .iter()
            .find_map(|option| arg.strip_prefix(option).filter(|value| !value.is_empty()))
        {
            out.push(PathBuf::from(value));
        }
        index += 1;
    }
    out
}

/// The dependency file the build asked for, if any.
pub fn depfile_path(unit: &Compilation) -> Option<PathBuf> {
    let dependencies = unit.dependencies.as_ref()?;
    if let Some(file) = &dependencies.add_file {
        return Some(file.clone());
    }
    let mut index = 0;
    let mut found = None;
    while index < unit.args.len() {
        let arg = &unit.args[index];
        if arg == "-MF" {
            found = unit.args.get(index + 1).map(PathBuf::from);
            index += 2;
            continue;
        }
        if let Some(value) = arg.strip_prefix("-MF").filter(|value| !value.is_empty()) {
            found = Some(PathBuf::from(value));
        }
        index += 1;
    }
    found
}

/// The compiler's own include directories for the unit's language, asked
/// once per compiler and remembered next to its identity.
fn compiler_dirs(
    root: &Path,
    compiler: &Path,
    identity: &str,
    unit: &Compilation,
) -> Option<Vec<PathBuf>> {
    let language = match unit.language {
        crate::invocation::Language::C => "c",
        crate::invocation::Language::Cxx => "c++",
    };
    let dir = root.join("compilers");
    let memo = dir.join(format!("{identity}.{language}.include"));
    if let Ok(text) = fs::read_to_string(&memo) {
        return Some(text.lines().map(PathBuf::from).collect());
    }
    let output = Command::new(compiler)
        .args(["-x", language, "-E", "-v", "-"])
        // Its words are read below: in English, whatever the user's language.
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let dirs = parse_search_dirs(&String::from_utf8_lossy(&output.stderr))?;
    if cache::Cache::create_private_dir(&dir).is_ok() {
        let mut text = String::new();
        for dir in &dirs {
            text.push_str(&dir.to_string_lossy());
            text.push('\n');
        }
        let _ = cache::write_atomically(&memo, text.as_bytes(), Some(0o600));
    }
    Some(dirs)
}

/// Part 5e.2: the dependency file `-MMD` would have written, from the one
/// the same compilation wrote with `-MD` (`full`): the same rule without
/// the system headers. `None` when the command moves the system
/// directories, or `full` is not laid out as [`make_rule`] writes it (a
/// compiler other than the GCC this was checked with).
pub fn without_system_headers(
    root: &Path,
    compiler: &Path,
    identity: &str,
    unit: &Compilation,
    full: &[u8],
) -> Option<Vec<u8>> {
    const MOVES_SYSTEM_DIRS: &[&str] =
        &["-nostdinc", "--sysroot", "-isysroot", "-iprefix", "-iwith"];
    if unit.args.iter().any(|arg| {
        MOVES_SYSTEM_DIRS
            .iter()
            .any(|option| arg.starts_with(option))
    }) {
        return None;
    }
    let mut system = compiler_dirs(root, compiler, identity, unit)?;
    let mut index = 0;
    while index < unit.args.len() {
        let arg = &unit.args[index];
        for option in ["-isystem", "-idirafter"] {
            if arg == option {
                system.extend(unit.args.get(index + 1).map(PathBuf::from));
            } else if let Some(dir) = arg.strip_prefix(option) {
                system.push(PathBuf::from(dir));
            }
        }
        index += 1;
    }
    drop_system_headers(std::str::from_utf8(full).ok()?, &system).map(String::into_bytes)
}

/// [`without_system_headers`] once the system directories are known.
/// shortcut: a header outside them marked `#pragma GCC system_header`
/// stays in the file (one prerequisite too many, harmless for make), until
/// a build needs the file byte for byte.
fn drop_system_headers(full: &str, system: &[PathBuf]) -> Option<String> {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut chars = full.chars().peekable();
    let mut end = 0;
    while let Some(c) = chars.next() {
        end += c.len_utf8();
        match c {
            '\\' if chars.peek() == Some(&'\n') => {
                chars.next();
                end += 1;
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            '\\' => {
                word.push(c);
                if let Some(next) = chars.next() {
                    end += next.len_utf8();
                    word.push(next);
                }
            }
            ' ' => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            '\n' => break,
            _ => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    let colon = words.iter().position(|word| word.ends_with(':'))?;
    let mut targets: Vec<&str> = words[..=colon].iter().map(String::as_str).collect();
    targets[colon] = targets[colon].strip_suffix(':')?;
    let deps: Vec<&str> = words[colon + 1..].iter().map(String::as_str).collect();
    let phony = end < full.len();
    if make_rule(&targets, &deps, phony) != full {
        return None;
    }
    let unescape = |word: &str| {
        word.replace("\\ ", " ")
            .replace("\\#", "#")
            .replace("$$", "$")
    };
    let kept: Vec<&str> = deps
        .iter()
        .enumerate()
        // The source always stays, wherever it is.
        .filter(|(index, word)| {
            *index == 0
                || !system
                    .iter()
                    .any(|dir| Path::new(&unescape(word)).starts_with(dir))
        })
        .map(|(_, word)| *word)
        .collect();
    Some(make_rule(&targets, &kept, phony))
}

/// A rule laid out as GCC writes it (libcpp's mkdeps.cc): words wrapped
/// before column 72, then with `-MP` an empty rule for each prerequisite
/// but the first.
fn make_rule(targets: &[&str], deps: &[&str], phony: bool) -> String {
    const COLUMNS: usize = 72;
    let mut out = String::new();
    let mut column = 0;
    for (index, word) in targets.iter().chain(deps).enumerate() {
        if index == targets.len() {
            out.push(':');
            column += 1;
        }
        if column > 0 && !word.is_empty() {
            if column + word.len() > COLUMNS {
                out.push_str(" \\\n");
                column = 0;
            }
            out.push(' ');
            column += 1;
        }
        out.push_str(word);
        column += word.len();
    }
    if deps.is_empty() {
        out.push(':');
    }
    out.push('\n');
    if phony {
        for word in deps.iter().skip(1) {
            out.push_str(word);
            out.push_str(":\n");
        }
    }
    out
}

/// The directories between "search starts here" and "End of search list"
/// in the output of `cc -E -v`.
fn parse_search_dirs(text: &str) -> Option<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    let mut inside = false;
    let mut ended = false;
    for line in text.lines() {
        if line.starts_with("#include") && line.contains("search starts here") {
            inside = true;
            continue;
        }
        if line.starts_with("End of search list") {
            ended = true;
            break;
        }
        if inside {
            let dir = line.trim().trim_end_matches(" (framework directory)");
            if !dir.is_empty() {
                dirs.push(PathBuf::from(dir));
            }
        }
    }
    ended.then_some(dirs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_headers_are_current_by_their_state_and_project_ones_also_by_content() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("cache");
        let system = dir.path().join("sys");
        let project = dir.path().join("src");
        fs::create_dir_all(root.join("compilers")).expect("compilers");
        fs::create_dir_all(&system).expect("sys");
        fs::create_dir_all(&project).expect("src");
        fs::write(
            root.join("compilers/id.c.include"),
            format!("{}\n", system.display()),
        )
        .expect("memo");
        fs::write(project.join("a.c"), "#include <s.h>\n#include \"p.h\"\n").expect("a.c");
        fs::write(system.join("s.h"), "int s;\n").expect("s.h");
        fs::write(project.join("p.h"), "int p;\n").expect("p.h");
        let unit =
            crate::invocation::classify_str(["-c", "a.c", "-o", "a.o"].map(String::from).to_vec())
                .expect("unit");
        // As GCC names them: system headers by their absolute path.
        let names = vec![
            "a.c".to_owned(),
            system.join("s.h").to_string_lossy().into_owned(),
            "p.h".to_owned(),
        ];
        let later = SystemTime::now() + Duration::from_secs(5);
        let manifest = build(
            &root,
            names,
            later,
            true,
            None,
            None,
            &unit,
            &project,
            Path::new("gcc"),
            "id",
        )
        .expect("manifest");
        // The system header is not read: no hash.
        assert!(manifest.hashes[1].is_empty());
        assert_eq!(manifest.hashes[2].len(), 64);
        assert!(still_valid(&manifest));
        // A project header written again with the same content: current.
        fs::remove_file(project.join("p.h")).expect("rm");
        fs::write(project.join("p.h"), "int p;\n").expect("p.h again");
        assert!(still_valid(&manifest));
        // A system header written again: no longer, whatever its content.
        fs::remove_file(system.join("s.h")).expect("rm");
        fs::write(system.join("s.h"), "int s;\n").expect("s.h again");
        assert!(!still_valid(&manifest));
    }

    #[test]
    fn search_dirs_are_read_from_the_compiler_output() {
        let text = "ignoring nonexistent directory \"/x\"\n\
                    #include \"...\" search starts here:\n\
                    #include <...> search starts here:\n \
                    /usr/lib/gcc/x86_64-linux-gnu/13/include\n \
                    /usr/local/include\n \
                    /usr/include\n\
                    End of search list.\n";
        assert_eq!(
            parse_search_dirs(text).expect("dirs"),
            vec![
                PathBuf::from("/usr/lib/gcc/x86_64-linux-gnu/13/include"),
                PathBuf::from("/usr/local/include"),
                PathBuf::from("/usr/include"),
            ]
        );
        assert!(parse_search_dirs("no list").is_none());
    }

    #[test]
    fn a_compiler_that_speaks_another_language_is_understood() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let gcc = dir.path().join("gcc");
        // What GCC 16 says with LANG=es_ES.UTF-8 and its translations.
        let script = "#!/bin/sh\nif [ \"$LC_ALL\" = C ]; then\n\
            printf '#include <...> search starts here:\\n /usr/include\\nEnd of search list.\\n' >&2\n\
            else\n\
            printf 'la búsqueda de #include <...> inicia aquí:\\n /usr/include\\nFin de la lista de búsqueda.\\n' >&2\n\
            fi\n";
        fs::write(&gcc, script).expect("gcc");
        fs::set_permissions(&gcc, fs::Permissions::from_mode(0o700)).expect("chmod");
        let unit =
            crate::invocation::classify_str(["-c", "a.c", "-o", "a.o"].map(String::from).to_vec())
                .expect("unit");
        // More than once: a script just written may be busy for a moment.
        let dirs = (0..20).find_map(|_| compiler_dirs(dir.path(), &gcc, "id", &unit));
        assert_eq!(dirs.expect("dirs"), [PathBuf::from("/usr/include")]);
    }

    #[test]
    fn a_settled_directory_is_checked_by_its_time_and_a_recent_one_by_names() {
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("include");
        fs::create_dir(&dir).expect("dir");
        fs::write(dir.join("value.h"), "#define VALUE 1\n").expect("header");
        let names = names_of([dir.join("value.h")].iter().map(PathBuf::as_path));

        // Just written: by names, so an object written next to it is fine
        // and a header named like one of the unit's is not.
        let recent = dir_state(&dir, &names, true);
        assert!(matches!(recent, DirState::Names(_)));
        fs::write(dir.join("value.o"), "").expect("object");
        assert!(unchanged(&dir, &recent, &names));

        // Unchanged for an hour: by its time; any new entry changes it.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        fs::File::open(&dir)
            .and_then(|handle| handle.set_modified(old))
            .expect("age the directory");
        let settled = dir_state(&dir, &names, false);
        assert!(matches!(settled, DirState::Settled(_)));
        assert!(unchanged(&dir, &settled, &names));
        // A project's directory (listed) also keeps its names: a file in it
        // written again changes its time, not what the preprocessor finds.
        let project = dir_state(&dir, &names, true);
        assert!(matches!(project, DirState::Both(..)));
        fs::write(dir.join("other.h"), "").expect("new header");
        assert!(!unchanged(&dir, &settled, &names));
        assert!(unchanged(&dir, &project, &names));
        fs::remove_file(dir.join("value.h")).expect("remove");
        assert!(!unchanged(&dir, &project, &names));
    }

    #[test]
    fn a_dependency_file_gives_every_file_of_its_first_rule() {
        let text = b"build/m.o: m.c /usr/include/stdc-predef.h a.h \\\n b\\ c$$\\#.h \\\n  d\\\\\\ e.h\n\na.h:\n";
        assert_eq!(
            depfile_prerequisites(text).expect("rule"),
            [
                "m.c",
                "/usr/include/stdc-predef.h",
                "a.h",
                "b c$#.h",
                "d\\ e.h"
            ]
        );
        // Not a dependency file: no list at all.
        assert!(depfile_prerequisites(b"").is_none());
        assert!(depfile_prerequisites(b"no colon here\n").is_none());
        assert!(depfile_prerequisites(b"m.o:\n").is_none());
    }

    /// Written by GCC 13.3 with `-I'inc dir' -MD -MP` and `-MMD -MP`.
    const GCC_MD: &str = r#"out/../u.o: u.c /usr/include/stdc-predef.h \
 /usr/lib/gcc/x86_64-linux-gnu/13/include/stddef.h \
 inc\ dir/a_rather_long_header_name_number_one.h \
 /usr/lib/gcc/x86_64-linux-gnu/13/include/stdint.h /usr/include/stdint.h \
 /usr/include/x86_64-linux-gnu/bits/libc-header-start.h \
 /usr/include/features.h /usr/include/features-time64.h \
 /usr/include/x86_64-linux-gnu/bits/wordsize.h \
 /usr/include/x86_64-linux-gnu/bits/timesize.h \
 /usr/include/x86_64-linux-gnu/sys/cdefs.h \
 /usr/include/x86_64-linux-gnu/bits/long-double.h \
 /usr/include/x86_64-linux-gnu/gnu/stubs.h \
 /usr/include/x86_64-linux-gnu/gnu/stubs-64.h \
 /usr/include/x86_64-linux-gnu/bits/types.h \
 /usr/include/x86_64-linux-gnu/bits/typesizes.h \
 /usr/include/x86_64-linux-gnu/bits/time64.h \
 /usr/include/x86_64-linux-gnu/bits/wchar.h \
 /usr/include/x86_64-linux-gnu/bits/stdint-intn.h \
 /usr/include/x86_64-linux-gnu/bits/stdint-uintn.h \
 /usr/include/x86_64-linux-gnu/bits/stdint-least.h \
 inc\ dir/b_another_long_header_for_wrapping.h inc\ dir/c.h
/usr/include/stdc-predef.h:
/usr/lib/gcc/x86_64-linux-gnu/13/include/stddef.h:
inc\ dir/a_rather_long_header_name_number_one.h:
/usr/lib/gcc/x86_64-linux-gnu/13/include/stdint.h:
/usr/include/stdint.h:
/usr/include/x86_64-linux-gnu/bits/libc-header-start.h:
/usr/include/features.h:
/usr/include/features-time64.h:
/usr/include/x86_64-linux-gnu/bits/wordsize.h:
/usr/include/x86_64-linux-gnu/bits/timesize.h:
/usr/include/x86_64-linux-gnu/sys/cdefs.h:
/usr/include/x86_64-linux-gnu/bits/long-double.h:
/usr/include/x86_64-linux-gnu/gnu/stubs.h:
/usr/include/x86_64-linux-gnu/gnu/stubs-64.h:
/usr/include/x86_64-linux-gnu/bits/types.h:
/usr/include/x86_64-linux-gnu/bits/typesizes.h:
/usr/include/x86_64-linux-gnu/bits/time64.h:
/usr/include/x86_64-linux-gnu/bits/wchar.h:
/usr/include/x86_64-linux-gnu/bits/stdint-intn.h:
/usr/include/x86_64-linux-gnu/bits/stdint-uintn.h:
/usr/include/x86_64-linux-gnu/bits/stdint-least.h:
inc\ dir/b_another_long_header_for_wrapping.h:
inc\ dir/c.h:
"#;
    const GCC_MMD: &str = r#"out/../u.o: u.c inc\ dir/a_rather_long_header_name_number_one.h \
 inc\ dir/b_another_long_header_for_wrapping.h inc\ dir/c.h
inc\ dir/a_rather_long_header_name_number_one.h:
inc\ dir/b_another_long_header_for_wrapping.h:
inc\ dir/c.h:
"#;

    #[test]
    fn the_mmd_file_is_the_md_one_without_system_headers_byte_for_byte() {
        let system: Vec<PathBuf> = [
            "/usr/lib/gcc/x86_64-linux-gnu/13/include",
            "/usr/local/include",
            "/usr/include/x86_64-linux-gnu",
            "/usr/include",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(
            drop_system_headers(GCC_MD, &system).as_deref(),
            Some(GCC_MMD)
        );
        // Without -MP, and with nothing to drop: unchanged.
        let rule = GCC_MD.split_inclusive('\n').take(20).collect::<String>();
        let local = drop_system_headers(GCC_MMD, &system);
        assert_eq!(local.as_deref(), Some(GCC_MMD));
        let without_mp = drop_system_headers(&rule, &system).unwrap();
        assert_eq!(
            without_mp,
            GCC_MMD.split_inclusive('\n').take(2).collect::<String>()
        );
        // Laid out some other way: not rewritten.
        let other = GCC_MD.replacen(" \\\n /usr/lib", " /usr/lib", 1);
        assert_eq!(drop_system_headers(&other, &system), None);
    }

    #[test]
    fn a_fine_clock_is_trusted_only_on_a_local_file_system_with_fine_times() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.h");
        fs::write(&file, "int a;\n").expect("write");
        let state = FileState::of(&file).expect("state");
        // Whole seconds in both times: a coarse clock, whatever the system.
        let coarse = FileState {
            modified: state.modified / 1_000_000_000 * 1_000_000_000,
            changed: state.changed / 1_000_000_000 * 1_000_000_000,
            ..FileState::of(&file).expect("state")
        };
        assert!(!fine_clock(&file, &coarse));
        // The temporary directory is on one of the usual local systems
        // here and in CI (tmpfs, ext4, btrfs, overlayfs in Docker).
        assert!(
            fine_clock(&file, &state),
            "{:?}",
            nix::sys::statfs::statfs(&file).map(|fs| fs.filesystem_type())
        );
    }

    #[test]
    fn include_dirs_are_read_from_the_command() {
        let args: Vec<String> = ["-Ia", "-I", "b", "-isystem", "c", "-iquoted", "-c", "x.c"]
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect();
        assert_eq!(
            include_dirs(&args),
            ["a", "b", "c", "d"].map(PathBuf::from).to_vec()
        );
    }
}
