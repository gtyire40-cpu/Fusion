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
const UNSETTLED: Duration = Duration::from_secs(3);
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
    /// Directories that must look as they did.
    dirs: Vec<(PathBuf, DirState)>,
    /// The dependency file the build asked for, as the compiler wrote it.
    depfile: Option<(PathBuf, Vec<u8>)>,
}

/// A file as `stat` sees it. Its change time cannot be set by any program:
/// writing, renaming or replacing the file changes it, so the same state
/// means the same content (given [`UNSETTLED`]), without reading the file.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct FileState {
    device: u64,
    inode: u64,
    size: u64,
    modified: i128,
    changed: i128,
}

impl FileState {
    fn of(path: &Path) -> Option<Self> {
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

/// The manifest of `key` if every file and directory in it is as it was.
pub fn check(root: &Path, key: &str) -> Option<Manifest> {
    let data = fs::read(path_of(root, key)).ok()?;
    let manifest: Manifest = serde_json::from_slice(&data).ok()?;
    for (path, expected) in &manifest.files {
        if FileState::of(path).as_ref() != Some(expected) {
            return None;
        }
    }
    let names = names_of(manifest.files.iter().map(|(path, _)| path.as_path()));
    if !manifest
        .dirs
        .iter()
        .all(|(dir, state)| unchanged(dir, state, &names))
    {
        return None;
    }
    Some(manifest)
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
    let names = history::marked_files(preprocessed.code);
    if names.is_empty() || names.len() > history::MAX_DEPS {
        return None;
    }
    if preprocessed.macros_kept && uses_time_macros(preprocessed.code) {
        return None;
    }
    let settled_before = nanos_of(preprocessed.started.checked_sub(UNSETTLED)?)?;
    let mut budget = MAX_BYTES;
    let mut files = Vec::with_capacity(names.len());
    let mut dirs = BTreeSet::new();
    for name in names {
        // As the preprocessor named it: no normalisation, which could
        // name another file through a symbolic link.
        let path = cwd.join(&name);
        let state = FileState::of(&path)?;
        if state.changed >= settled_before {
            return None;
        }
        if !preprocessed.macros_kept && file_uses_time_macros(&path, &mut budget)? {
            return None;
        }
        if let Some(parent) = path.parent() {
            dirs.insert(parent.to_path_buf());
        }
        files.push((path, state));
    }
    let source = cwd.join(&unit.args[unit.source_index]);
    if let Some(parent) = source.parent() {
        dirs.insert(parent.to_path_buf());
    }
    for dir in include_dirs(&unit.args) {
        dirs.insert(cwd.join(dir));
    }
    for dir in compiler_dirs(root, compiler, identity, unit)? {
        dirs.insert(dir);
    }
    let depfile = match depfile_path(unit) {
        Some(path) => {
            let path = cwd.join(path);
            let content = fs::read(&path).ok()?;
            Some((path, content))
        }
        None => None,
    };
    let names = names_of(files.iter().map(|(path, _)| path.as_path()));
    let manifest = Manifest {
        result: result.to_owned(),
        files,
        dirs: dirs
            .into_iter()
            .map(|dir| {
                let state = dir_state(&dir, &names);
                (dir, state)
            })
            .collect(),
        depfile,
    };
    let path = path_of(root, key);
    cache::Cache::create_private_dir(path.parent()?).ok()?;
    let json = serde_json::to_vec(&manifest).ok()?;
    cache::write_atomically(&path, &json, Some(0o600)).ok()
}

/// Whether `code` mentions a time macro.
fn uses_time_macros(code: &[u8]) -> bool {
    TIME_MACROS
        .iter()
        .any(|name| memchr::memmem::find(code, name).is_some())
}

/// Whether a file mentions a time macro (`None`: it cannot be read).
fn file_uses_time_macros(path: &Path, budget: &mut u64) -> Option<bool> {
    let file = fs::File::open(path).ok()?;
    let mut data = Vec::new();
    file.take(*budget + 1).read_to_end(&mut data).ok()?;
    *budget = budget.checked_sub(data.len() as u64)?;
    Some(uses_time_macros(&data))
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
fn dir_state(dir: &Path, names: &BTreeSet<Vec<u8>>) -> DirState {
    let settled = fs::metadata(dir)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_some_and(|age| age.as_secs() >= SETTLED_SECS);
    match modified(dir).filter(|_| settled) {
        Some(time) => DirState::Settled(time),
        None => DirState::Names(hash_dir(dir, names)),
    }
}

/// Whether `dir` looks as `state` says it did.
fn unchanged(dir: &Path, state: &DirState, names: &BTreeSet<Vec<u8>>) -> bool {
    match state {
        DirState::Settled(time) => modified(dir) == Some(*time),
        DirState::Names(hash) => &hash_dir(dir, names) == hash,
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
fn depfile_path(unit: &Compilation) -> Option<PathBuf> {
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
    fn a_settled_directory_is_checked_by_its_time_and_a_recent_one_by_names() {
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("include");
        fs::create_dir(&dir).expect("dir");
        fs::write(dir.join("value.h"), "#define VALUE 1\n").expect("header");
        let names = names_of([dir.join("value.h")].iter().map(PathBuf::as_path));

        // Just written: by names, so an object written next to it is fine
        // and a header named like one of the unit's is not.
        let recent = dir_state(&dir, &names);
        assert!(matches!(recent, DirState::Names(_)));
        fs::write(dir.join("value.o"), "").expect("object");
        assert!(unchanged(&dir, &recent, &names));

        // Unchanged for an hour: by its time; any new entry changes it.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        fs::File::open(&dir)
            .and_then(|handle| handle.set_modified(old))
            .expect("age the directory");
        let settled = dir_state(&dir, &names);
        assert!(matches!(settled, DirState::Settled(_)));
        assert!(unchanged(&dir, &settled, &names));
        fs::write(dir.join("other.h"), "").expect("new header");
        assert!(!unchanged(&dir, &settled, &names));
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
