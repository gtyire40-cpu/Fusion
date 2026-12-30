//! What the last builds of a project compiled (design section 3.6): each
//! unit's directory, command, object file, the files it was made from and
//! how long it took. With it, units can be compiled before the build asks
//! for them: the expensive ones when `fusion build` starts, and the ones an
//! edit touches while `fusion watch` runs.
//!
//! Safe by construction: a unit compiled ahead goes into the cache under
//! the key of what it really compiled, and the build uses it only if its
//! own unit has exactly that key. A history that is old or wrong can only
//! waste work, never give a wrong object.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cache::{Cache, write_atomically};

const VERSION: u32 = 1;
/// Units kept per project, the most recently seen first.
const MAX_UNITS: usize = 50_000;
/// Files kept per unit (a unit with more is not compiled ahead).
pub const MAX_DEPS: usize = 20_000;

/// One unit as the build compiled it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Unit {
    /// Directory the compiler ran in.
    pub cwd: PathBuf,
    /// The compiler as the build named it (`cc`, `gcc`, a path).
    pub compiler: String,
    /// Its arguments, exactly as the build passed them.
    pub args: Vec<String>,
    /// The object file (absolute).
    pub output: PathBuf,
    /// The source and every file it included (absolute).
    pub deps: Vec<PathBuf>,
    /// Seconds the build waited for it, or 0 if it came from the cache.
    pub seconds: f64,
}

impl Unit {
    /// Whether the build would compile it again: its object is missing or
    /// older than one of its files. `None` if a file is gone (the unit
    /// changed; the build knows better).
    pub fn out_of_date(&self) -> Option<bool> {
        let built = modified(&self.output);
        let mut newest = SystemTime::UNIX_EPOCH;
        for dep in &self.deps {
            newest = newest.max(modified(dep)?);
        }
        Some(built.is_none_or(|built| built < newest))
    }

    /// Whether it was made from `path`.
    pub fn uses(&self, path: &Path) -> bool {
        self.deps.iter().any(|dep| dep == path)
    }

    /// A name for messages: its source as the build named it.
    pub fn name(&self) -> String {
        self.deps
            .first()
            .and_then(|source| source.strip_prefix(&self.cwd).ok())
            .map_or_else(
                || self.output.display().to_string(),
                |source| source.display().to_string(),
            )
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
}

/// The units of one project.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct History {
    version: u32,
    pub units: Vec<Unit>,
}

/// Where the history of the project built from `project` is kept.
pub fn path(cache_root: &Path, project: &Path) -> PathBuf {
    let hash = Sha256::digest(project.as_os_str().as_encoded_bytes());
    cache_root
        .join("history")
        .join(format!("{}.json", crate::compiler::hex(&hash)))
}

/// A short name for `text`.
pub(crate) fn short_hash(text: &str) -> String {
    crate::compiler::hex(&Sha256::digest(text.as_bytes())[..8])
}

impl History {
    /// The saved history; empty if there is none or it cannot be read.
    pub fn load(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|data| serde_json::from_slice::<Self>(&data).ok())
            .filter(|history| history.version == VERSION)
            .unwrap_or_default()
    }

    pub fn save(&mut self, path: &Path) -> Result<()> {
        self.version = VERSION;
        if let Some(dir) = path.parent() {
            Cache::create_private_dir(dir)
                .with_context(|| format!("creating {}", dir.display()))?;
        }
        write_atomically(path, &serde_json::to_vec(self)?, Some(0o600))
    }

    /// Adds the units of a build: each replaces the one with its object
    /// file. A unit from the cache keeps the time it took before.
    pub fn merge(&mut self, seen: Vec<Unit>) {
        let mut old: HashMap<PathBuf, Unit> = self
            .units
            .drain(..)
            .map(|unit| (unit.output.clone(), unit))
            .collect();
        let mut units = Vec::with_capacity(seen.len() + old.len());
        let mut placed: HashMap<PathBuf, usize> = HashMap::new();
        for mut unit in seen {
            let previous = old.remove(&unit.output);
            if unit.seconds <= 0.0 {
                unit.seconds = previous.map_or(0.0, |previous| previous.seconds);
            }
            match placed.get(&unit.output) {
                // Compiled twice in one build: the last one counts.
                Some(&index) => units[index] = unit,
                None => {
                    placed.insert(unit.output.clone(), units.len());
                    units.push(unit);
                }
            }
        }
        units.extend(old.into_values());
        units.truncate(MAX_UNITS);
        self.units = units;
    }

    /// The units worth starting when a build starts: out of date and
    /// expensive (at least twice the median and a second), the most
    /// expensive first, at most `limit`. The rest come in the build's own
    /// order without losing anything; an expensive one asked for last
    /// would finish last.
    pub fn expensive_out_of_date(&self, limit: usize) -> Vec<Unit> {
        let mut costs: Vec<f64> = self
            .units
            .iter()
            .map(|unit| unit.seconds)
            .filter(|seconds| *seconds > 0.0)
            .collect();
        if costs.is_empty() {
            return Vec::new();
        }
        costs.sort_by(f64::total_cmp);
        let threshold = (2.0 * costs[costs.len() / 2]).max(1.0);
        let mut chosen: Vec<Unit> = self
            .units
            .iter()
            .filter(|unit| unit.seconds >= threshold)
            .filter(|unit| unit.out_of_date() == Some(true))
            .cloned()
            .collect();
        chosen.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
        chosen.truncate(limit);
        chosen
    }
}

/// The files a unit was made from, from the line markers of its
/// preprocessed code (`# 12 "dir/file.h" 1`). Relative names are taken
/// from `cwd`; `<built-in>` and the like are left out.
pub fn deps_from_preprocessed(code: &[u8], cwd: &Path) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let mut deps = Vec::new();
    for name in marked_files(code) {
        let path = normalize(&cwd.join(&name));
        if seen.insert(path.clone()) {
            deps.push(path);
        }
    }
    deps
}

/// The file names in the line markers of preprocessed code, each once, in
/// order of appearance and as the preprocessor wrote them (at most
/// [`MAX_DEPS`] + 1).
pub fn marked_files(code: &[u8]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut names = Vec::new();
    // Few lines are markers: searched for, not looked at line by line.
    let first = code.starts_with(b"# ").then_some(2);
    let others = memchr::memmem::find_iter(code, b"\n# ").map(|at| at + 3);
    for start in first.into_iter().chain(others) {
        let rest = &code[start..];
        let rest = &rest[..memchr::memchr(b'\n', rest).unwrap_or(rest.len())];
        let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if digits == 0 {
            continue;
        }
        let Some(quoted) = rest[digits..].strip_prefix(b" \"") else {
            continue;
        };
        let Some(name) = unquote(quoted) else {
            continue;
        };
        // `<built-in>` and the like; with -g, the working directory
        // (`"/dir//"`), which is not a file of the unit.
        if name.is_empty() || name.starts_with('<') || name.ends_with('/') {
            continue;
        }
        if seen.insert(name.clone()) {
            names.push(name);
            if names.len() > MAX_DEPS {
                break;
            }
        }
    }
    names
}

/// `path` without `.` and `dir/..` components (as the build named its
/// files: `src/../inc/h.h` is `inc/h.h`), so that the same file has one
/// name. Symbolic links are left as they are.
pub fn normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.push("..");
                } else {
                    out.pop();
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// The name in a line marker, up to its closing quote (`\\` and `\"`
/// escaped, as GCC writes them).
fn unquote(text: &[u8]) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = text.iter();
    while let Some(&byte) = bytes.next() {
        match byte {
            b'"' => return String::from_utf8(out).ok(),
            b'\\' => out.push(*bytes.next()?),
            _ => out.push(byte),
        }
    }
    None
}

/// The arguments to compile `unit` ahead: the same compilation, but its
/// object goes to `output` and no dependency file is written (the build
/// writes its own). The cache key leaves both out, so the result is found
/// by the build's own call.
pub fn ahead_args(args: &[String], output: &Path) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 2);
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if matches!(arg, "-o" | "-MF" | "-MT" | "-MQ") {
            index += 2;
            continue;
        }
        let dependency_option = matches!(arg, "-MD" | "-MMD" | "-MP" | "-MG")
            || (arg.starts_with("-o") && arg.len() > 2)
            || ((arg.starts_with("-MF") || arg.starts_with("-MT") || arg.starts_with("-MQ"))
                && arg.len() > 3);
        if !dependency_option {
            out.push(arg.to_owned());
        }
        index += 1;
    }
    out.push("-o".to_owned());
    out.push(output.to_string_lossy().into_owned());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(output: &str, seconds: f64, deps: &[&Path]) -> Unit {
        Unit {
            cwd: PathBuf::from("/p"),
            compiler: "cc".to_owned(),
            args: vec!["-c".to_owned(), "a.c".to_owned()],
            output: PathBuf::from(output),
            deps: deps.iter().map(|dep| dep.to_path_buf()).collect(),
            seconds,
        }
    }

    #[test]
    fn the_files_of_a_unit_come_from_its_line_markers() {
        let code = b"# 1 \"a.c\"\n# 1 \"/p//\"\n# 1 \"<built-in>\"\n# 1 \"<command-line>\"\n\
            # 1 \"/usr/include/stdio.h\" 1 3 4\nint x;\n# 12 \"inc/my \\\"h\\\".h\" 1\n\
            # 40 \"a.c\" 2\n#define X 1\n#pragma once\n# 3 \"src/../inc/./my \\\"h\\\".h\" 1\n";
        assert_eq!(
            deps_from_preprocessed(code, Path::new("/p")),
            vec![
                PathBuf::from("/p/a.c"),
                PathBuf::from("/usr/include/stdio.h"),
                PathBuf::from("/p/inc/my \"h\".h"),
            ]
        );
        // Only at the start of a line, whole, and also in the last one.
        let code = b"int a; # 1 \"no.h\"\n\n# 2 \"cut\n# x \"no.h\"\n# 7 \"last.h\"";
        assert_eq!(marked_files(code), ["last.h"]);
        assert!(marked_files(b"").is_empty());
    }

    #[test]
    fn units_compiled_ahead_write_no_dependency_file_and_elsewhere() {
        let args: Vec<String> = "-O2 -MMD -MP -MF dep.d -MT x.o -MQx -c a.c -o a.o -Iinc"
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            ahead_args(&args, Path::new("/tmp/w/out.o")),
            ["-O2", "-c", "a.c", "-Iinc", "-o", "/tmp/w/out.o"]
        );
        let args = vec!["-c".to_owned(), "a.c".to_owned(), "-oa.o".to_owned()];
        assert_eq!(ahead_args(&args, Path::new("o")), ["-c", "a.c", "-o", "o"]);
    }

    #[test]
    fn a_build_replaces_its_units_and_keeps_the_others() {
        let mut history = History::default();
        history.merge(vec![unit("/p/a.o", 2.0, &[]), unit("/p/b.o", 1.0, &[])]);
        // From the cache: the time of before stays; compiled: the new one.
        history.merge(vec![unit("/p/a.o", 0.0, &[]), unit("/p/c.o", 3.0, &[])]);
        let seconds: HashMap<&Path, f64> = history
            .units
            .iter()
            .map(|unit| (unit.output.as_path(), unit.seconds))
            .collect();
        assert_eq!(seconds.len(), 3);
        assert_eq!(seconds[Path::new("/p/a.o")], 2.0);
        assert_eq!(seconds[Path::new("/p/b.o")], 1.0);
        assert_eq!(seconds[Path::new("/p/c.o")], 3.0);
        // Saved and loaded back.
        let dir = tempfile::tempdir().expect("tempdir");
        let file = path(dir.path(), Path::new("/p"));
        history.save(&file).expect("save");
        assert_eq!(History::load(&file).units, history.units);
        assert!(
            History::load(&dir.path().join("none.json"))
                .units
                .is_empty()
        );
        fs::write(&file, b"{broken").expect("write");
        assert!(History::load(&file).units.is_empty());
    }

    #[test]
    fn only_expensive_units_out_of_date_start_first() {
        let dir = tempfile::tempdir().expect("tempdir");
        let at = |path: &Path, seconds: u64| {
            fs::File::options()
                .write(true)
                .open(path)
                .expect("open")
                .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
                .expect("set time");
        };
        let source = dir.path().join("a.c");
        fs::write(&source, "int a;").expect("source");
        at(&source, 1_000_000);
        let current = dir.path().join("current.o");
        fs::write(&current, "o").expect("object");
        at(&current, 1_000_010);
        let missing = |name: &str| dir.path().join(name).display().to_string();
        let mut history = History::default();
        history.merge(vec![
            unit(&missing("giant.o"), 30.0, &[&source]),
            unit(&missing("big.o"), 9.0, &[&source]),
            unit(&current.display().to_string(), 40.0, &[&source]),
            unit(&missing("gone.o"), 50.0, &[&dir.path().join("gone.c")]),
            unit(&missing("s1.o"), 1.0, &[&source]),
            unit(&missing("s2.o"), 1.0, &[&source]),
            unit(&missing("s3.o"), 1.5, &[&source]),
            unit(&missing("s4.o"), 1.0, &[&source]),
            unit(&missing("s5.o"), 1.0, &[&source]),
            unit(&missing("s6.o"), 1.0, &[&source]),
        ]);
        let names = |units: Vec<Unit>| -> Vec<String> {
            units
                .iter()
                .map(|unit| {
                    unit.output
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect()
        };
        // Up to date (current.o) or with a file gone (gone.o): left out.
        assert_eq!(
            names(history.expensive_out_of_date(10)),
            ["giant.o", "big.o"]
        );
        assert_eq!(names(history.expensive_out_of_date(1)), ["giant.o"]);
        // An edit makes the up-to-date one out of date.
        at(&source, 1_000_020);
        assert_eq!(
            names(history.expensive_out_of_date(10)),
            ["current.o", "giant.o", "big.o"]
        );
    }
}
