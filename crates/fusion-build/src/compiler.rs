//! Finding the real compiler and its identity (design section 3.2, item 2).

use std::{
    ffi::{OsStr, OsString},
    fs,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::cache::{Cache, write_atomically};

/// Names `fusion build` puts in front of `PATH` so that builds that call
/// the compiler by name go through Fusion.
pub const MASQUERADE_NAMES: &[&str] = &["cc", "c++", "gcc", "g++", "clang", "clang++"];

/// Whether `name` is a compiler `fusion build` intercepts: one of
/// [`MASQUERADE_NAMES`], also with a version or a target in front
/// (`gcc-12`, `clang++-18`, `x86_64-linux-gnu-gcc-13`), but not the tools
/// named after them (`gcc-ar`, `clang-format-18`).
pub fn is_compiler_name(name: &str) -> bool {
    let unversioned = match name.rsplit_once('-') {
        Some((rest, version))
            if !version.is_empty()
                && version.starts_with(|c: char| c.is_ascii_digit())
                && version.chars().all(|c| c.is_ascii_digit() || c == '.') =>
        {
            rest
        }
        _ => name,
    };
    MASQUERADE_NAMES.iter().any(|base| {
        unversioned == *base
            || unversioned
                .strip_suffix(base)
                .is_some_and(|target| target.len() > 1 && target.ends_with('-'))
    })
}

fn this_executable() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| fs::canonicalize(path).ok())
}

fn is_this_executable(path: &Path) -> bool {
    match (this_executable(), fs::canonicalize(path)) {
        (Some(this), Ok(path)) => this == path,
        _ => false,
    }
}

/// Compiler wrappers that put `gcc`, `cc`… links in `PATH` (ccache does on
/// Fedora as soon as it is installed). They are not the compiler: hashing
/// them would keep the same identity across compiler upgrades.
const WRAPPERS: &[&str] = &["ccache", "sccache", "distcc", "icecc", "buildcache"];

/// Whether `path` is a compiler wrapper (ccache…), not a compiler.
pub fn is_wrapper(path: &Path) -> bool {
    fs::canonicalize(path).ok().is_some_and(|real| {
        real.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| WRAPPERS.contains(&name))
    })
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The real compiler for `name`: the name itself if it is a path, else the
/// first match in `PATH` that is not Fusion (the masquerade directory links
/// back to Fusion and must be skipped, or it would call itself forever).
pub fn resolve(name: &OsStr) -> Result<PathBuf> {
    let as_path = Path::new(name);
    if as_path.components().count() > 1 || name.to_string_lossy().contains('/') {
        if is_this_executable(as_path) {
            bail!(
                "{}",
                fusion_i18n::t!(
                    "{} is Fusion itself, not a compiler",
                    "{} es el propio Fusion, no un compilador",
                    as_path.display()
                )
            );
        }
        return Ok(as_path.to_path_buf());
    }
    let path = std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin"));
    let masquerade = std::env::var_os(crate::MASQUERADE_ENV).map(PathBuf::from);
    resolve_in(name, &path, masquerade.as_deref())
}

/// Searches `name` in `path`, skipping `masquerade`, Fusion itself and,
/// unless a wrapper is what was asked for by name, compiler wrappers.
fn resolve_in(name: &OsStr, path: &OsStr, masquerade: Option<&Path>) -> Result<PathBuf> {
    let skip_wrappers = !name.to_str().is_some_and(|name| WRAPPERS.contains(&name));
    for dir in std::env::split_paths(path) {
        if masquerade == Some(dir.as_path()) {
            continue;
        }
        let candidate = dir.join(name);
        if is_executable_file(&candidate)
            && !is_this_executable(&candidate)
            && !(skip_wrappers && is_wrapper(&candidate))
        {
            return Ok(candidate);
        }
    }
    bail!(fusion_i18n::t!(
        "compiler {:?} not found in PATH (outside Fusion's own directory)",
        "no se encontró el compilador {:?} en el PATH (fuera de la carpeta de Fusion)",
        name
    ))
}

/// SHA-256 of the compiler: its executable and, for GCC, the real
/// compilers it runs (`cc1`, `cc1plus`). Remembered per path, size, time
/// and inode, so it is computed once per compiler version.
pub fn identity(cache: &Cache, compiler: &Path) -> Result<String> {
    let real = fs::canonicalize(compiler)
        .with_context(|| format!("finding compiler {}", compiler.display()))?;
    let meta = fs::metadata(&real)?;
    let mut memo_key = Sha256::new();
    memo_key.update(real.as_os_str().as_encoded_bytes());
    memo_key.update(meta.len().to_le_bytes());
    memo_key.update(meta.mtime().to_le_bytes());
    memo_key.update(meta.mtime_nsec().to_le_bytes());
    memo_key.update(meta.ino().to_le_bytes());
    memo_key.update(meta.dev().to_le_bytes());
    let memo_dir = cache.root().join("compilers");
    let memo_name = hex(&memo_key.finalize());
    let memo = memo_dir.join(&memo_name);
    let known = || {
        let known = fs::read_to_string(&memo).ok()?;
        Some(known.trim().to_owned()).filter(|known| known.len() == 64)
    };
    if let Some(known) = known() {
        return Ok(known);
    }

    // A build starts many at once: one reads the compiler (tens of MB), the
    // others wait for its answer. Without the lock, each one reads it.
    let _reading = cache.compiling(&memo_name).ok();
    if let Some(known) = known() {
        return Ok(known);
    }
    let id = identity_uncached(&real)?;
    if Cache::create_private_dir(&memo_dir).is_ok() {
        let _ = write_atomically(&memo, id.as_bytes(), Some(0o600));
    }
    Ok(id)
}

/// The identity of the compiler at `real` (a canonical path), computed
/// from its files without the memo.
pub fn identity_uncached(real: &Path) -> Result<String> {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    hash_file(&mut hash, real)?;
    for program in ["cc1", "cc1plus"] {
        if let Some(path) = gcc_program(real, program) {
            hash.update(program.as_bytes());
            hash_file(&mut hash, &path)?;
        }
    }
    Ok(hex(hash.finish().as_ref()))
}

/// SHA-256 of `data`. For large data: each unit's code is about 1 MB, and
/// hashing it was the largest part of what Fusion spends on it.
pub(crate) fn sha256(data: &[u8]) -> ring::digest::Digest {
    ring::digest::digest(&ring::digest::SHA256, data)
}

/// Where GCC keeps one of its programs, if this compiler is GCC and has it
/// (clang answers with the bare name, which is skipped).
fn gcc_program(compiler: &Path, program: &str) -> Option<PathBuf> {
    let output = Command::new(compiler)
        .arg(format!("-print-prog-name={program}"))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8(output.stdout).ok()?.trim());
    (path.is_absolute() && path.is_file()).then_some(path)
}

fn hash_file(hash: &mut ring::digest::Context, path: &Path) -> Result<()> {
    let mut file = fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        hash.update(&buffer[..read]);
    }
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

#[cfg(test)]
mod tests {

    #[test]
    fn versioned_and_cross_compilers_are_compilers_but_their_tools_are_not() {
        for name in [
            "cc",
            "g++",
            "clang++",
            "gcc-12",
            "clang-18",
            "clang++-18",
            "x86_64-linux-gnu-gcc",
            "x86_64-linux-gnu-gcc-13",
            "aarch64-linux-gnu-g++-12",
            "x86_64-pc-linux-gnu-gcc-13.2.1",
        ] {
            assert!(is_compiler_name(name), "{name}");
        }
        for name in [
            "gcc-ar",
            "gcc-nm-12",
            "x86_64-linux-gnu-gcc-ranlib-13",
            "clang-format",
            "clang-format-18",
            "c++filt",
            "gcc-",
            "-gcc",
            "ccache",
            "distcc",
            "make",
        ] {
            assert!(!is_compiler_name(name), "{name}");
        }
    }
    use super::*;

    #[test]
    fn paths_are_used_as_given_and_names_are_searched() {
        let resolved = resolve(OsStr::new("/usr/bin/some-compiler")).expect("path");
        assert_eq!(resolved, PathBuf::from("/usr/bin/some-compiler"));
        assert!(resolve(OsStr::new("fusion-no-such-compiler-xyz")).is_err());
    }

    #[test]
    fn compiler_wrappers_in_path_are_skipped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wrappers = dir.path().join("wrappers");
        let real = dir.path().join("real");
        fs::create_dir_all(&wrappers).expect("dir");
        fs::create_dir_all(&real).expect("dir");
        let make_exe = |path: &Path| {
            use std::os::unix::fs::PermissionsExt;
            fs::write(path, b"#!/bin/sh\n").expect("write");
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
        };
        // A ccache-style masquerade: wrappers/mycc -> ../ccache
        make_exe(&dir.path().join("ccache"));
        std::os::unix::fs::symlink(dir.path().join("ccache"), wrappers.join("mycc")).expect("link");
        make_exe(&real.join("mycc"));
        let path = std::env::join_paths([&wrappers, &real]).expect("PATH");
        let found = resolve_in(OsStr::new("mycc"), &path, None);
        assert_eq!(found.expect("resolve"), real.join("mycc"));
        // Asked for by name, the wrapper itself is found (and then run as
        // it is, without the cache: see cc::run).
        let dir_path = std::env::join_paths([dir.path()]).expect("PATH");
        let wrapper = resolve_in(OsStr::new("ccache"), &dir_path, None).expect("ccache");
        assert!(is_wrapper(&wrapper));
        assert!(is_wrapper(&wrappers.join("mycc")));
        assert!(!is_wrapper(&real.join("mycc")));
    }

    #[test]
    fn the_identity_changes_with_the_compiler_and_is_remembered() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::open(dir.path().join("cache"));
        let compiler = dir.path().join("fake-cc");
        fs::write(&compiler, b"#!/bin/sh\nexit 0\n").expect("write");
        let first = identity(&cache, &compiler).expect("identity");
        assert_eq!(first.len(), 64);
        assert_eq!(identity(&cache, &compiler).expect("again"), first);
        // A different compiler (new content, new size) is a new identity.
        fs::write(&compiler, b"#!/bin/sh\nexit 0\n# version 2\n").expect("write");
        assert_ne!(identity(&cache, &compiler).expect("changed"), first);
    }

    /// The keys of the cache and what other machines answer depend on it.
    #[test]
    fn the_fast_sha256_is_sha256() {
        for size in [0, 1, 63, 64, 1_000_003] {
            let data: Vec<u8> = (0..size).map(|at| (at % 251) as u8).collect();
            assert_eq!(sha256(&data).as_ref(), &Sha256::digest(&data)[..]);
        }
    }

    #[test]
    fn many_at_once_read_the_compiler_once() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::open(dir.path().join("cache"));
        let compiler = dir.path().join("fake-cc");
        let runs = dir.path().join("runs");
        // Reading it asks it twice: where cc1 is, and where cc1plus is.
        let script = format!("#!/bin/sh\necho run >> '{}'\nsleep 0.1\n", runs.display());
        fs::write(&compiler, script).expect("write");
        fs::set_permissions(&compiler, fs::Permissions::from_mode(0o700)).expect("chmod");
        let ids: Vec<String> = std::thread::scope(|scope| {
            let all: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| identity(&cache, &compiler).expect("identity")))
                .collect();
            all.into_iter()
                .map(|one| one.join().expect("thread"))
                .collect()
        });
        assert!(ids.iter().all(|id| *id == ids[0]));
        let runs = fs::read_to_string(&runs).expect("runs");
        assert!(runs.lines().count() <= 2, "{runs}");
    }
}
