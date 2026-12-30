//! Part 4g: units preprocessed on the Worker, from the files they were
//! made from last time (design section 3.7).
//!
//! On a slow machine, preprocessing is most of what a distributed build
//! costs it. A unit compiled here before has a manifest (direct mode) that
//! says which files it read; when one of them changed, those files (with
//! their current content) travel instead of the preprocessed code, and the
//! Worker preprocesses them in its sandbox, with this machine's compiler,
//! at the same paths. The tree travels as the unit's source, so it is
//! compressed against the previous unit like any other (most of it is the
//! same headers).
//!
//! The Worker's result must be the one this machine would get, or none:
//! - the Worker sees only the files sent (and the compiler package), so it
//!   can only find fewer files than here, never others: a unit that now
//!   includes a file that was not sent fails there and is preprocessed
//!   here;
//! - finding fewer files must not change which file an `#include` takes,
//!   nor what `__has_include` answers ([`check`]). Every `#include` that
//!   runs is in the text of a file sent (its includer was used, so sent),
//!   so its name is known; it is looked for in the command's and the
//!   compiler's directories, and next to the includer when quoted. For an
//!   `#include`, a file of that name here that was not sent is only in the
//!   way if one of that name was sent too (otherwise the Worker finds
//!   nothing and fails). For `__has_include`, no file of that name may
//!   exist here unsent at all. An include named through a macro counts as
//!   every name a file sent has from where its includer looks. A
//!   `__has_include` through a macro, `#embed` and the time macros rule
//!   the tree out;
//! - each file is read between two identical `stat` calls, long enough
//!   after its last change, and the manifest written afterwards holds those
//!   states, so the object is never filed under content it was not made
//!   from.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
};

use crate::history;

const MAGIC: &[u8] = b"fusion-tree-1\n";
/// After a tree, files sent before ([`grow`]): never unpacked, only there
/// for the next units to be compressed against.
const REFERENCE: &[u8] = b"fusion-tree-reference\n";
/// Most bytes of files in one tree, and files in it.
pub const MAX_TREE_BYTES: u64 = 256 << 20;
const MAX_FILES: usize = history::MAX_DEPS;
/// Variables that change what the preprocessor reads: not in the sandbox,
/// so a unit built with them preprocesses here.
const UNSANDBOXED_ENV: &[&str] = &[
    "CPATH",
    "C_INCLUDE_PATH",
    "CPLUS_INCLUDE_PATH",
    "OBJC_INCLUDE_PATH",
    "GCC_EXEC_PREFIX",
    "COMPILER_PATH",
    "SOURCE_DATE_EPOCH",
    "DEPENDENCIES_OUTPUT",
    "SUNPRO_DEPENDENCIES",
];
/// In the files, these rule the tree out (see the module documentation).
const RULED_OUT: &[&[u8]] = &[
    b"#embed",
    b"__has_embed",
    b"__DATE__",
    b"__TIME__",
    b"__TIMESTAMP__",
];
/// Top directories of the sandbox that a tree may not use.
const RESERVED: &[&str] = &["dev", "proc", "work"];

/// A unit's files and directories, as they travel.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tree {
    /// Where the preprocessor runs.
    pub cwd: String,
    /// Directories that exist here and must exist there (the include
    /// directories), possibly empty.
    pub dirs: Vec<String>,
    /// Absolute paths and contents.
    pub files: Vec<(String, Vec<u8>)>,
}

impl Tree {
    pub fn encode(&self) -> Vec<u8> {
        let size: usize = self.files.iter().map(|(p, c)| p.len() + c.len() + 12).sum();
        let mut out = Vec::with_capacity(size + 1024);
        out.extend_from_slice(MAGIC);
        put(&mut out, self.cwd.as_bytes());
        out.extend_from_slice(&(self.dirs.len() as u32).to_le_bytes());
        for dir in &self.dirs {
            put(&mut out, dir.as_bytes());
        }
        out.extend_from_slice(&(self.files.len() as u32).to_le_bytes());
        for (path, content) in &self.files {
            put(&mut out, path.as_bytes());
            put(&mut out, content);
        }
        out
    }

    /// The tree in `data`, every path checked ([`valid_path`]).
    pub fn decode(data: &[u8]) -> Result<Self, String> {
        let mut rest = data.strip_prefix(MAGIC).ok_or(fusion_i18n::t!(
            "not a file tree",
            "no es un árbol de archivos"
        ))?;
        let text = |rest: &mut &[u8]| -> Result<String, String> {
            let bytes = take(rest)?;
            let text = String::from_utf8(bytes.to_vec()).map_err(|_| "a path is not UTF-8")?;
            valid_path(&text)?;
            Ok(text)
        };
        let cwd = text(&mut rest)?;
        let dirs = (0..count(&mut rest)?)
            .map(|_| text(&mut rest))
            .collect::<Result<Vec<_>, _>>()?;
        let files_count = count(&mut rest)?;
        if files_count > MAX_FILES {
            return Err(fusion_i18n::t!(
                "too many files in the tree",
                "demasiados archivos en el árbol"
            ));
        }
        let mut files = Vec::with_capacity(files_count);
        for _ in 0..files_count {
            let path = text(&mut rest)?;
            files.push((path, take(&mut rest)?.to_vec()));
        }
        if !rest.is_empty() && !rest.starts_with(REFERENCE) {
            return Err(fusion_i18n::t!(
                "bytes after the tree",
                "bytes de más después del árbol"
            ));
        }
        Ok(Self { cwd, dirs, files })
    }

    /// Writes the tree under `root` (`root/usr/include/stdio.h` for
    /// `/usr/include/stdio.h`).
    pub fn unpack(&self, root: &Path) -> Result<(), String> {
        let inside = |path: &str| root.join(path.trim_start_matches('/'));
        for dir in self.dirs.iter().chain([&self.cwd]) {
            fs::create_dir_all(inside(dir)).map_err(|error| format!("creating {dir}: {error}"))?;
        }
        for (path, content) in &self.files {
            let target = inside(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|error| format!("creating {path}: {error}"))?;
            }
            fs::write(&target, content).map_err(|error| format!("writing {path}: {error}"))?;
        }
        Ok(())
    }
}

/// For [`crate::delta::Sender::pack_grown`]: the tree `raw` (as is), then
/// as reference the files of `base` (its tree's and its reference's) that
/// `raw` lacks, up to [`crate::delta::MAX_BASE_BYTES`]. `None` when `raw`
/// brings no file `base` lacks, or is not a tree; `raw` itself when `base`
/// is not a tree (it then becomes the reference). Files are told
/// apart by path and size: a header changed to one of the same size only
/// compresses worse, the reference is never unpacked.
pub fn grow(raw: &[u8], base: &[u8]) -> Option<Vec<u8>> {
    let (tree, own) = entries(raw)?;
    if !own.is_empty() {
        return None;
    }
    let Some((base_tree, base_reference)) = entries(base) else {
        return Some(raw.to_vec());
    };
    let mut previous: Vec<(&[u8], &[u8])> = base_tree;
    let mut rest = base_reference.strip_prefix(REFERENCE).unwrap_or_default();
    while !rest.is_empty() {
        previous.push((take(&mut rest).ok()?, take(&mut rest).ok()?));
    }
    let known: std::collections::HashSet<(&[u8], usize)> = previous
        .iter()
        .map(|(path, content)| (*path, content.len()))
        .collect();
    let mine: std::collections::HashSet<(&[u8], usize)> = tree
        .iter()
        .map(|(path, content)| (*path, content.len()))
        .collect();
    if mine.is_subset(&known) {
        return None;
    }
    let mut out = raw.to_vec();
    out.extend_from_slice(REFERENCE);
    for (path, content) in previous {
        if mine.contains(&(path, content.len())) {
            continue;
        }
        if out.len() + path.len() + content.len() + 16 > crate::delta::MAX_BASE_BYTES {
            break;
        }
        put(&mut out, path);
        put(&mut out, content);
    }
    Some(out)
}

/// The files of the tree in `data` (unchecked: only the sender reads them)
/// and what follows it.
type Entries<'a> = Vec<(&'a [u8], &'a [u8])>;

fn entries(data: &[u8]) -> Option<(Entries<'_>, &[u8])> {
    let mut rest = data.strip_prefix(MAGIC)?;
    take(&mut rest).ok()?;
    for _ in 0..count(&mut rest).ok()? {
        take(&mut rest).ok()?;
    }
    let files = count(&mut rest).ok()?;
    let mut out = Vec::with_capacity(files.min(MAX_FILES));
    for _ in 0..files {
        out.push((take(&mut rest).ok()?, take(&mut rest).ok()?));
    }
    Some((out, rest))
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn count(rest: &mut &[u8]) -> Result<usize, String> {
    let (head, tail) = rest.split_at_checked(4).ok_or("truncated tree")?;
    *rest = tail;
    Ok(u32::from_le_bytes(head.try_into().expect("4 bytes")) as usize)
}

fn take<'a>(rest: &mut &'a [u8]) -> Result<&'a [u8], String> {
    let (head, tail) = rest.split_at_checked(8).ok_or("truncated tree")?;
    let len = usize::try_from(u64::from_le_bytes(head.try_into().expect("8 bytes")))
        .map_err(|_| "truncated tree")?;
    let (value, tail) = tail.split_at_checked(len).ok_or("truncated tree")?;
    *rest = tail;
    Ok(value)
}

/// An absolute, plain path (no `.`, `..`, empty parts or NUL) outside the
/// sandbox's own directories.
pub fn valid_path(path: &str) -> Result<(), String> {
    let plain = path.starts_with('/')
        && !path.contains('\0')
        && path.len() < 4096
        && path[1..]
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if !plain {
        return Err(format!("unusable path in the tree: {path:?}"));
    }
    let top = path[1..].split('/').next().unwrap_or_default();
    if RESERVED.contains(&top) {
        return Err(format!("the tree uses /{top}, which the sandbox keeps"));
    }
    Ok(())
}

/// The files of a unit, read for the tree: each with the `stat` state it
/// had before and after it was read.
pub struct Gathered {
    pub tree: Tree,
    /// Each file sent and the state it was read in.
    pub states: BTreeMap<PathBuf, crate::direct::FileState>,
}

/// Reads `files` (from the unit's manifest) into a tree, if the Worker
/// can only preprocess them as this machine would. `dirs` are the
/// directories where the preprocessor looks for files (the include
/// directories of the command and the compiler's own); `settled_before`
/// is the latest change time a file may have (nanoseconds).
/// `command_names` are the files the command includes itself
/// (`-include`, `-imacros`).
pub fn gather(
    files: &[PathBuf],
    dirs: &[PathBuf],
    command_names: &[String],
    cwd: &Path,
    settled_before: i128,
) -> Result<Gathered, String> {
    if let Some(variable) = UNSANDBOXED_ENV
        .iter()
        .find(|variable| std::env::var_os(variable).is_some())
    {
        return Err(format!("{variable} is set"));
    }
    if files.is_empty() || files.len() > MAX_FILES {
        return Err("no files, or too many".to_owned());
    }
    let text = |path: &Path| -> Result<String, String> {
        let text = path.to_str().ok_or("a path is not UTF-8")?.to_owned();
        valid_path(&text)?;
        Ok(text)
    };
    let cwd_text = text(cwd)?;
    let mut budget = MAX_TREE_BYTES;
    let mut states = BTreeMap::new();
    let mut contents = Vec::with_capacity(files.len());
    for original in files {
        // Depfiles keep `./` and `dir/../` as written; send the plain path
        // when it is the same file (a symlinked `dir` would make it another).
        let normal = history::normalize(original);
        if normal != *original && !same_file(original, &normal) {
            return Err(format!(
                "{} is not the file {}",
                original.display(),
                normal.display()
            ));
        }
        let path = normal.as_path();
        let path_text = text(path)?;
        let before =
            crate::direct::FileState::of(path).ok_or_else(|| format!("{path_text} is gone"))?;
        if before.changed >= settled_before {
            return Err(format!("{path_text} changed moments ago"));
        }
        let content = fs::read(path).map_err(|error| format!("reading {path_text}: {error}"))?;
        if crate::direct::FileState::of(path).as_ref() != Some(&before) {
            return Err(format!("{path_text} changed while it was read"));
        }
        budget = budget
            .checked_sub(content.len() as u64)
            .ok_or("the files are too large")?;
        if let Some(word) = RULED_OUT
            .iter()
            .find(|word| memchr::memmem::find(&content, word).is_some())
        {
            return Err(format!(
                "{path_text} uses {}",
                String::from_utf8_lossy(word)
            ));
        }
        states.insert(history::normalize(path), before);
        contents.push((path_text, content));
    }
    // Where the preprocessor may look: the given directories and those of
    // the files themselves (quoted includes start next to the includer).
    let mut search: BTreeSet<PathBuf> = dirs.iter().map(|dir| history::normalize(dir)).collect();
    search.extend(
        files
            .iter()
            .filter_map(|path| path.parent().map(history::normalize)),
    );
    let sent: HashSet<PathBuf> = files.iter().map(|path| history::normalize(path)).collect();
    let base: BTreeSet<PathBuf> = dirs.iter().map(|dir| history::normalize(dir)).collect();
    check(&contents, command_names, &base, &sent)?;
    let existing_dirs = search
        .iter()
        .filter(|dir| dir.is_dir())
        .map(|dir| text(dir))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Gathered {
        tree: Tree {
            cwd: cwd_text,
            dirs: existing_dirs,
            files: contents,
        },
        states,
    })
}

fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

/// The check of the module documentation: no file here that the Worker
/// would miss could have been chosen instead of a file sent, nor change a
/// `__has_include`.
///
/// Where a name is looked for: in `base` (the command's and the
/// compiler's directories) and, for a quoted name, also next to the file
/// that names it. The names are those the files and the command include:
/// every `#include` that runs is in the text of a file sent (its includer
/// was used, so it was sent) or on the command line. If one names its
/// file through a macro, every name a file sent has from where that file
/// looks is checked too.
fn check(
    contents: &[(String, Vec<u8>)],
    command_names: &[String],
    base: &BTreeSet<PathBuf>,
    sent: &HashSet<PathBuf>,
) -> Result<(), String> {
    // Most units name the same headers from many files: each path is
    // looked at once.
    let seen = std::cell::RefCell::new(std::collections::HashMap::<PathBuf, bool>::new());
    let exists = |path: &PathBuf| -> bool {
        if let Some(known) = seen.borrow().get(path) {
            return *known;
        }
        let found = fs::symlink_metadata(path).is_ok();
        seen.borrow_mut().insert(path.clone(), found);
        found
    };
    // The candidates of `name` in `dirs`: whether one was sent, and one
    // here that was not.
    let candidates = |name: &Path, dirs: &mut dyn Iterator<Item = &PathBuf>| {
        if name.components().any(|part| {
            !matches!(
                part,
                Component::Normal(_) | Component::CurDir | Component::ParentDir
            )
        }) {
            return Err(format!("unusual include name {}", name.display()));
        }
        // `dir/../x.h`: the Worker's directories are plain, so there it is
        // the plain path; here too, unless `dir` is a link elsewhere.
        let dotted = name
            .components()
            .any(|part| !matches!(part, Component::Normal(_)));
        // The directories are plain already: with a plain name, so is the
        // whole path (thousands of them per unit).
        let plain = history::normalize(name);
        let mut any_sent = false;
        let mut unsent = None;
        for dir in dirs {
            let candidate = if dotted {
                history::normalize(&dir.join(name))
            } else {
                dir.join(&plain)
            };
            if dotted {
                let as_named = dir.join(name);
                let named_exists = fs::symlink_metadata(&as_named).is_ok();
                if named_exists != exists(&candidate)
                    || (named_exists && !same_file(&as_named, &candidate))
                {
                    return Err(format!(
                        "{} is not the file {}",
                        as_named.display(),
                        candidate.display()
                    ));
                }
            }
            if sent.contains(&candidate) {
                any_sent = true;
            } else if unsent.is_none() && exists(&candidate) {
                unsent = Some(candidate);
            }
        }
        Ok((any_sent, unsent))
    };
    let in_the_way = |candidate: PathBuf| {
        Err(format!(
            "{} exists here and was not sent: it might be the one taken",
            candidate.display()
        ))
    };
    // A command's -include: looked for like a quoted name, from the
    // working directory (part of base).
    // Files with an include named through a macro: where they are.
    let mut computed: BTreeSet<Option<PathBuf>> = BTreeSet::new();
    let mut lookups: BTreeSet<(PathBuf, Option<PathBuf>, bool)> = command_names
        .iter()
        .map(|name| (PathBuf::from(name), None, false))
        .collect();
    for (path, content) in contents {
        // One already in `base` adds nothing: the same lookups once.
        let next_to = Path::new(path)
            .parent()
            .map(history::normalize)
            .filter(|dir| !base.contains(dir));
        let (names, macro_named) = include_names(content);
        if macro_named {
            computed.insert(next_to.clone());
        }
        for (name, quoted) in names {
            lookups.insert((
                PathBuf::from(name),
                next_to.clone().filter(|_| quoted),
                false,
            ));
        }
        for (name, quoted) in has_include_names(content).map_err(|why| format!("{path}: {why}"))? {
            lookups.insert((
                PathBuf::from(name),
                next_to.clone().filter(|_| quoted),
                true,
            ));
        }
    }
    for (name, next_to, asked) in &lookups {
        // An absolute name is looked for as it is.
        if name.is_absolute() {
            let name = history::normalize(name);
            if *asked && !sent.contains(&name) && exists(&name) {
                return in_the_way(name);
            }
            continue;
        }
        let (any_sent, unsent) = candidates(name, &mut base.iter().chain(next_to))?;
        // `__has_include` must answer the same: no file of that name here
        // unsent. An `#include`: the Worker can only take another file
        // than here if one of that name was sent and one here was not;
        // with none sent it finds nothing (or a file of the compiler
        // package, refused when the result comes back) and the unit is
        // preprocessed here.
        if let Some(unsent) = unsent {
            if *asked || any_sent {
                return in_the_way(unsent);
            }
        }
    }
    // An include named through a macro may name any file, looked for
    // where that file's includes are: every name a file sent has from
    // there is checked as an `#include`.
    // shortcut: a macro that expands to a name with `..` is not modelled
    // (as the direct mode does not see a header only `__has_include`
    // looked for); model it if a project ever needs it.
    for next_to in &computed {
        let chain: Vec<&PathBuf> = base.iter().chain(next_to).collect();
        for path in sent {
            for dir in &chain {
                let Ok(name) = path.strip_prefix(dir) else {
                    continue;
                };
                if name.as_os_str().is_empty() {
                    continue;
                }
                if let (true, Some(unsent)) = candidates(name, &mut chain.iter().copied())? {
                    return in_the_way(unsent);
                }
            }
        }
    }
    Ok(())
}

/// The names in the `#include`, `#include_next` and `#import` lines of
/// `code`, and whether one names its file through a macro (or anything
/// else than `"…"` or `<…>`). Lines in comments or in `#if 0` count too:
/// more names to check, never fewer.
pub fn include_names(code: &[u8]) -> (Vec<(String, bool)>, bool) {
    let mut names = Vec::new();
    let mut computed = false;
    for hash in memchr::memchr_iter(b'#', code) {
        // Only blanks may come before it in its line.
        let mut before = code[..hash].iter().rev();
        if before
            .find(|byte| **byte == b'\n' || !byte.is_ascii_whitespace())
            .is_some_and(|byte| *byte != b'\n')
        {
            continue;
        }
        let rest = &code[hash + 1..];
        let rest = rest.split(|byte| *byte == b'\n').next();
        let rest = rest.unwrap_or_default().trim_ascii_start();
        let rest = ["include_next", "include", "import"]
            .iter()
            .find_map(|word| rest.strip_prefix(word.as_bytes()));
        let Some(rest) = rest else {
            continue;
        };
        // `#includes` or the like: another word.
        if rest
            .first()
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            continue;
        }
        let rest = rest.trim_ascii_start();
        let close = match rest.first() {
            Some(b'"') => b'"',
            Some(b'<') => b'>',
            _ => {
                computed = true;
                continue;
            }
        };
        match rest[1..].iter().position(|byte| *byte == close) {
            Some(end) => match std::str::from_utf8(&rest[1..1 + end]) {
                Ok(name) => names.push((name.to_owned(), close == b'"')),
                Err(_) => computed = true,
            },
            None => computed = true,
        }
    }
    (names, computed)
}

/// The names `__has_include` and `__has_include_next` ask for in `code`.
/// `Err` when one is given through a macro (its name is not known).
/// Occurrences not followed by `(` (`#ifdef __has_include`) ask nothing.
/// Each with whether it is quoted.
pub fn has_include_names(code: &[u8]) -> Result<Vec<(String, bool)>, String> {
    const WORD: &[u8] = b"__has_include";
    let mut names = Vec::new();
    for start in memchr::memmem::find_iter(code, WORD) {
        let mut rest = &code[start + WORD.len()..];
        rest = rest.strip_prefix(b"_next").unwrap_or(rest);
        // Part of a longer identifier.
        if rest
            .first()
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            continue;
        }
        let skip_space = |rest: &[u8]| -> usize {
            rest.iter()
                .take_while(|byte| matches!(byte, b' ' | b'\t'))
                .count()
        };
        rest = &rest[skip_space(rest)..];
        let Some(inner) = rest.strip_prefix(b"(") else {
            continue;
        };
        let inner = &inner[skip_space(inner)..];
        let close = match inner.first() {
            Some(b'"') => b'"',
            Some(b'<') => b'>',
            _ => return Err("__has_include of a name given through a macro".to_owned()),
        };
        let body = &inner[1..];
        let end = body
            .iter()
            .position(|byte| *byte == close || *byte == b'\n')
            .filter(|&end| body[end] == close)
            .ok_or("unterminated __has_include")?;
        let name = std::str::from_utf8(&body[..end]).map_err(|_| "a name is not UTF-8")?;
        names.push((name.to_owned(), close == b'"'));
    }
    Ok(names)
}

/// The bubblewrap mounts that show the compiler package at `package` and
/// the unpacked tree at `tree` as one file system: each directory present
/// in both is entered, everything else is mounted whole; a file in both is
/// taken from the tree (this machine's content now). Assumes `--dev /dev`
/// and `--tmpfs /tmp` come first: a tree under /tmp is mounted inside it.
pub fn merged_mounts(package: &Path, tree: &Path) -> Result<Vec<OsString>, String> {
    let mut out = Vec::new();
    merge(Some(package), Some(tree), Path::new("/"), &mut out, true)?;
    Ok(out)
}

fn merge(
    package: Option<&Path>,
    tree: Option<&Path>,
    target: &Path,
    out: &mut Vec<OsString>,
    top: bool,
) -> Result<(), String> {
    let list = |dir: Option<&Path>| -> Result<BTreeSet<OsString>, String> {
        let Some(dir) = dir else {
            return Ok(BTreeSet::new());
        };
        fs::read_dir(dir)
            .map_err(|error| format!("listing {}: {error}", dir.display()))?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<Result<_, _>>()
            .map_err(|error| format!("listing {}: {error}", dir.display()))
    };
    let package_names = list(package)?;
    let tree_names = list(tree)?;
    let bind = |out: &mut Vec<OsString>, source: PathBuf, target: PathBuf| {
        out.push("--ro-bind".into());
        out.push(source.into_os_string());
        out.push(target.into_os_string());
    };
    for name in package_names.union(&tree_names) {
        let target = target.join(name);
        let in_package = package
            .map(|dir| dir.join(name))
            .filter(|_| package_names.contains(name));
        let in_tree = tree
            .map(|dir| dir.join(name))
            .filter(|_| tree_names.contains(name));
        // /dev and /tmp are the sandbox's own: what the tree has under /tmp
        // goes inside (a tree never has /dev, see valid_path).
        if top && name == "dev" {
            continue;
        }
        if top && name == "tmp" {
            if let Some(in_tree) = in_tree {
                merge(None, Some(&in_tree), &target, out, false)?;
            }
            continue;
        }
        match (in_package, in_tree) {
            (Some(source), None) | (None, Some(source)) => bind(out, source, target),
            (Some(in_package), Some(in_tree)) => {
                let package_kind = fs::symlink_metadata(&in_package)
                    .map_err(|error| format!("{}: {error}", in_package.display()))?;
                let tree_kind = fs::symlink_metadata(&in_tree)
                    .map_err(|error| format!("{}: {error}", in_tree.display()))?;
                if package_kind.is_dir() && tree_kind.is_dir() {
                    merge(Some(&in_package), Some(&in_tree), &target, out, false)?;
                } else if package_kind.is_file() && tree_kind.is_file() {
                    bind(out, in_tree, target);
                } else {
                    return Err(format!(
                        "{} is not the same kind of file in the tree and in the compiler package",
                        target.display()
                    ));
                }
            }
            (None, None) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_travels_unchanged_and_bad_paths_are_refused() {
        let tree = Tree {
            cwd: "/home/u/p".to_owned(),
            dirs: vec!["/home/u/p/inc".to_owned(), "/usr/include".to_owned()],
            files: vec![
                ("/home/u/p/a.c".to_owned(), b"int a;\n".to_vec()),
                ("/usr/include/stdio.h".to_owned(), Vec::new()),
            ],
        };
        assert_eq!(Tree::decode(&tree.encode()).expect("decode"), tree);
        assert!(Tree::decode(b"other").is_err());
        let mut truncated = tree.encode();
        truncated.pop();
        assert!(Tree::decode(&truncated).is_err());
        for bad in [
            "relative",
            "/a/../b",
            "/a//b",
            "/a/./b",
            "/work/x",
            "/dev/null",
            "/a/\0",
        ] {
            assert!(valid_path(bad).is_err(), "{bad}");
        }
        assert!(valid_path("/tmp/project/a.h").is_ok());
    }

    #[test]
    fn has_include_names_are_found_and_macros_refused() {
        let code = b"#ifdef __has_include\n# if __has_include (\"linux/stat.h\")\n#endif\n\
                     #if defined(__has_include) && __has_include_next(<x/y.h>)\n#endif\n\
                     int __has_include_like;\n";
        assert_eq!(
            has_include_names(code).expect("names"),
            [
                ("linux/stat.h".to_owned(), true),
                ("x/y.h".to_owned(), false)
            ]
        );
        assert!(has_include_names(b"#if __has_include(HEADER)\n").is_err());
        assert!(has_include_names(b"#if __has_include(\"open\n").is_err());
    }

    #[test]
    fn include_names_are_read_and_macros_noticed() {
        let code = b"#include <stdio.h>\n  #  include_next \"bits/x.h\"\n#import <y.h>\n\
                     #includes no\n#define X 1\n";
        assert_eq!(
            include_names(code),
            (
                vec![
                    ("stdio.h".to_owned(), false),
                    ("bits/x.h".to_owned(), true),
                    ("y.h".to_owned(), false)
                ],
                false
            )
        );
        assert!(include_names(b"#include HEADER\n").1);
        assert!(include_names(b"#include <unterminated\n").1);
        // Only the first thing in its line counts, and lines end at `\r\n`
        // or at the end of the file as well.
        let code = b"x #include \"no.h\"\n# #include \"no.h\"\n\n\t\x0c#include \"a.h\" #include \"no.h\"\r\n\
                     #\n#include\n #include <b.h>";
        let names = vec![("a.h".to_owned(), true), ("b.h".to_owned(), false)];
        assert_eq!(include_names(code), (names, true));
    }

    #[test]
    fn a_header_named_like_another_in_its_directory_is_not_in_the_way() {
        // bits/byteswap.h is included as <bits/byteswap.h>: a byteswap.h
        // next to bits/ is no candidate for it.
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path();
        write(&dir.join("inc/bits/byteswap.h"), "");
        write(&dir.join("inc/byteswap.h"), "");
        write(&dir.join("a.c"), "#include <bits/byteswap.h>\n");
        let files = vec![dir.join("a.c"), dir.join("inc/bits/byteswap.h")];
        let dirs = vec![dir.join("inc")];
        assert!(gather(&files, &dirs, &[], dir, i128::MAX).is_ok());
        // Through a macro, the name is unknown: every name of a file sent
        // counts, where the includer looks. A value.h sent from inc2 with
        // another one here in inc1: refused.
        write(&dir.join("inc2/value.h"), "");
        write(&dir.join("inc1/value.h"), "");
        write(&dir.join("a.c"), "#include VALUE_H\n");
        let files = vec![dir.join("a.c"), dir.join("inc2/value.h")];
        let dirs = vec![dir.join("inc1"), dir.join("inc2")];
        let refused = gather(&files, &dirs, &[], dir, i128::MAX)
            .err()
            .expect("refused");
        assert!(refused.contains("inc1/value.h"), "{refused}");
        // Without the one in inc1, the Worker can only take what is here.
        fs::remove_file(dir.join("inc1/value.h")).expect("remove");
        assert!(gather(&files, &dirs, &[], dir, i128::MAX).is_ok());
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(path, text).expect("write");
    }

    #[test]
    fn dot_paths_are_sent_plain_unless_a_symlink_makes_them_another_file() {
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path();
        write(&dir.join("x.h"), "");
        write(&dir.join("sub/a.h"), "");
        write(&dir.join("a.c"), "#include \"sub/a.h\"\n#include \"x.h\"\n");
        let files = vec![
            dir.join("./a.c"),
            dir.join("sub/a.h"),
            dir.join("sub/../x.h"),
        ];
        let gathered = gather(&files, &[], &[], dir, i128::MAX).expect("plain paths");
        let sent: Vec<&str> = gathered
            .tree
            .files
            .iter()
            .map(|(path, _)| path.as_str())
            .collect();
        assert!(
            sent.iter()
                .all(|path| !path.contains("/./") && !path.contains("/../")),
            "{sent:?}"
        );
        // link/.. is not dir when link points elsewhere.
        write(&dir.join("elsewhere/inner/y.h"), "");
        write(&dir.join("elsewhere/x.h"), "");
        std::os::unix::fs::symlink(dir.join("elsewhere/inner"), dir.join("link")).expect("symlink");
        let files = vec![dir.join("a.c"), dir.join("link/../x.h")];
        assert!(gather(&files, &[], &[], dir, i128::MAX).is_err());
        // An include named with `..` from a plain directory: the same file
        // there and here.
        write(&dir.join("sub/b.h"), "#include \"../x.h\"\n");
        write(&dir.join("b.c"), "#include \"sub/b.h\"\n");
        let files = vec![dir.join("b.c"), dir.join("sub/b.h"), dir.join("x.h")];
        assert!(gather(&files, &[], &[], dir, i128::MAX).is_ok());
        // From the linked directory, `../x.h` is elsewhere/x.h here but
        // x.h on the Worker.
        write(&dir.join("elsewhere/inner/c.h"), "#include \"../x.h\"\n");
        write(&dir.join("c.c"), "#include \"link/c.h\"\n");
        let files = vec![dir.join("c.c"), dir.join("link/c.h"), dir.join("x.h")];
        let refused = gather(&files, &[], &[], dir, i128::MAX)
            .err()
            .expect("refused");
        assert!(refused.contains("is not the file"), "{refused}");
    }

    #[test]
    fn a_grown_reference_holds_every_file_sent_and_unpacks_as_the_unit() {
        let tree = |files: &[(&str, &str)]| {
            Tree {
                cwd: "/src".to_owned(),
                dirs: vec![],
                files: files
                    .iter()
                    .map(|(path, content)| ((*path).to_owned(), content.as_bytes().to_vec()))
                    .collect(),
            }
            .encode()
        };
        let first = tree(&[("/src/a.c", "a"), ("/inc/x.h", "x")]);
        let second = tree(&[("/src/b.c", "bb"), ("/inc/x.h", "x"), ("/inc/y.h", "y")]);
        let grown = grow(&second, &first).expect("b.c and y.h are new");
        // The Worker sees only the unit.
        assert_eq!(
            Tree::decode(&grown).expect("decode"),
            Tree::decode(&second).expect("decode")
        );
        // Nothing new against the grown one: no new reference.
        assert!(grow(&tree(&[("/inc/y.h", "y"), ("/src/a.c", "a")]), &grown).is_none());
        // a.c is still there, from the first reference.
        assert!(grow(&tree(&[("/src/a.c", "a")]), &grown).is_none());
        assert!(grow(&tree(&[("/src/c.c", "c")]), &grown).is_some());
        // Only trees; a reference that is not one gives way.
        assert!(grow(b"int x;", &first).is_none());
        assert!(grow(&grown, &first).is_none());
        assert_eq!(grow(&first, b"int x;").as_deref(), Some(&first[..]));
    }

    #[test]
    fn a_file_that_could_be_taken_instead_rules_the_tree_out() {
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path();
        let (inc1, inc2) = (dir.join("inc1"), dir.join("inc2"));
        write(&inc2.join("value.h"), "#define VALUE 1\n");
        write(&dir.join("a.c"), "#include <value.h>\n");
        let files = vec![dir.join("a.c"), inc2.join("value.h")];
        let dirs = vec![inc1.clone(), inc2.clone()];
        let later = i128::MAX;
        let gathered = gather(&files, &dirs, &[], dir, later).expect("nothing in the way");
        assert_eq!(gathered.tree.files.len(), 2);
        assert_eq!(gathered.states.len(), 2);

        // A value.h in an earlier directory, here only: refused.
        write(&inc1.join("value.h"), "#define VALUE 2\n");
        let refused = gather(&files, &dirs, &[], dir, later)
            .err()
            .expect("refused");
        assert!(refused.contains("inc1/value.h"), "{refused}");
        fs::remove_file(inc1.join("value.h")).expect("remove");

        // A name only __has_include asks for, here and not sent: refused.
        write(
            &dir.join("a.c"),
            "#if __has_include(<extra.h>)\n#endif\n#include <value.h>\n",
        );
        assert!(
            gather(&files, &dirs, &[], dir, later).is_ok(),
            "extra.h is nowhere"
        );
        write(&inc1.join("extra.h"), "");
        let refused = gather(&files, &dirs, &[], dir, later)
            .err()
            .expect("refused");
        assert!(refused.contains("extra.h"), "{refused}");

        // Files changed moments ago, and the time macros, too.
        assert!(gather(&files, &dirs, &[], dir, 0).is_err());
        fs::remove_file(inc1.join("extra.h")).expect("remove");
        write(&dir.join("a.c"), "const char *t = __TIME__;\n");
        assert!(gather(&files, &dirs, &[], dir, later).is_err());
    }

    #[test]
    fn the_tree_and_the_package_make_one_file_system() {
        let root = tempfile::tempdir().expect("tempdir");
        let (package, tree) = (root.path().join("package"), root.path().join("tree"));
        write(&package.join("usr/bin/gcc"), "");
        write(&package.join("usr/lib/gcc/13/include/stddef.h"), "package");
        write(&tree.join("usr/lib/gcc/13/include/stddef.h"), "tree");
        write(&tree.join("usr/include/stdio.h"), "");
        write(&tree.join("tmp/project/a.c"), "");
        let mounts = merged_mounts(&package, &tree).expect("mounts");
        let pairs: Vec<(String, String)> = mounts
            .chunks(3)
            .map(|chunk| {
                assert_eq!(chunk[0], "--ro-bind");
                (
                    chunk[1]
                        .to_string_lossy()
                        .replace(&*root.path().to_string_lossy(), ""),
                    chunk[2].to_string_lossy().into_owned(),
                )
            })
            .collect();
        let expected = [
            ("/tree/tmp/project", "/tmp/project"),
            ("/package/usr/bin", "/usr/bin"),
            ("/tree/usr/include", "/usr/include"),
            (
                "/tree/usr/lib/gcc/13/include/stddef.h",
                "/usr/lib/gcc/13/include/stddef.h",
            ),
        ];
        for (source, target) in expected {
            assert!(
                pairs.iter().any(|(s, t)| s == source && t == target),
                "{source} -> {target} missing in {pairs:?}"
            );
        }
        assert_eq!(pairs.len(), expected.len(), "{pairs:?}");
    }
}
