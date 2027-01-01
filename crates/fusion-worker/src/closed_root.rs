//! FCC: the closed root. A job type with `"closed_root": true` sees only its
//! program, the libraries the loader resolves for it and the folders of its
//! `read_only`, instead of the whole system read-only: exactly what its
//! environment E covers. Anything else of the system (fonts, settings, a
//! helper program) is not there, so it cannot change a result unnoticed.
//!
//! /proc and /dev are still this machine's: the CPU model, for example, is
//! seen (`hardware_sensitive`).

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

/// Links to /usr in most systems (/lib -> usr/lib): they are there too, so
/// a file is found by both names.
const TOPS: &[&str] = &["bin", "sbin", "lib", "lib32", "lib64", "libx32"];
/// The locale Fusion sets (LANG=C.UTF-8), where glibc keeps it in files.
const LOCALE: &str = "/usr/lib/locale/C.utf8";
/// A folder larger than this is a mistake (/usr whole), not a program's.
const MAX_ENTRIES: usize = 300_000;
/// Set besides the sandbox's own, so a program does not take them from the
/// moment or the machine. No FUSION_JOB_ID: it is another in every job.
const FIXED: &[(&str, &str)] = &[
    ("TZ", "UTC0"),
    ("PYTHONHASHSEED", "0"),
    // 1980-01-01: the first date a zip file can have.
    ("SOURCE_DATE_EPOCH", "315532800"),
];

/// What a closed root shows, each at its place.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClosedRoot {
    links: Vec<(PathBuf, PathBuf)>,
    /// Where it is seen, and what it is here.
    mounts: BTreeMap<PathBuf, PathBuf>,
    /// Of `mounts`, the owner's `read_only` (and the locale).
    folders: Vec<PathBuf>,
}

impl ClosedRoot {
    pub fn new(program: &Path, libraries: &[PathBuf], read_only: &[PathBuf]) -> Result<Self> {
        let mut root = Self {
            links: links(),
            ..Self::default()
        };
        let locale = Path::new(LOCALE);
        for folder in read_only
            .iter()
            .map(PathBuf::as_path)
            .chain(locale.is_dir().then_some(locale))
        {
            let from = real(folder)?;
            if let Some(own) = crate::sandbox::own_folders()
                .into_iter()
                .find(|own| own.starts_with(&from))
            {
                bail!(fusion_i18n::t!(
                    "read_only {} shows Fusion's own folder or the whole home ({})",
                    "read_only {} deja ver una carpeta de Fusion o la personal entera ({})",
                    folder.display(),
                    own.display()
                ));
            }
            for at in [root.place(folder), from.clone()] {
                if root.mounts.insert(at.clone(), from.clone()).is_none() {
                    root.folders.push(at);
                }
            }
        }
        root.folders.sort();
        root.libraries(libraries)?;
        // A module in those folders (Python's, ImageMagick's) or a helper
        // program needs its libraries as much as the program does.
        let mut inside = Vec::new();
        for folder in &root.folders {
            for entry in walk(&root.mounts[folder])? {
                if entry.seen.is_file() && elf(&entry.path)? {
                    inside.push(entry.path);
                }
            }
        }
        root.libraries(&crate::job_types::libraries_of(&inside)?)?;
        let from = real(program)?;
        root.show(crate::sandbox::called_as(program, &from), &from);
        root.show(root.place(&from), &from);
        Ok(root)
    }

    /// Only these libraries.
    pub fn only(libraries: &[PathBuf]) -> Result<Self> {
        let mut root = Self {
            links: links(),
            ..Self::default()
        };
        root.libraries(libraries)?;
        Ok(root)
    }

    fn libraries(&mut self, libraries: &[PathBuf]) -> Result<()> {
        // Beside the C library too, which is always looked in: without this
        // machine's /etc/ld.so.cache nothing says where the others are.
        let beside = libraries
            .iter()
            .find(|library| {
                library.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy();
                    name.starts_with("libc.so") || name.starts_with("libc.musl")
                })
            })
            .and_then(|library| self.place(library).parent().map(Path::to_owned));
        for library in libraries {
            let from = real(library)?;
            self.show(self.place(library), &from);
            if let Some((beside, name)) = beside.as_ref().zip(library.file_name()) {
                self.show(beside.join(name), &from);
            }
        }
        Ok(())
    }

    /// Unless a folder shows it already, or it has something there.
    fn show(&mut self, at: PathBuf, from: &Path) {
        if !self.folders.iter().any(|folder| at.starts_with(folder)) {
            self.mounts.entry(at).or_insert_with(|| from.to_owned());
        }
    }

    /// `path` without going through one of the links: nothing can be
    /// mounted through them.
    fn place(&self, path: &Path) -> PathBuf {
        self.links
            .iter()
            .find_map(|(to, top)| Some(Path::new("/").join(to).join(path.strip_prefix(top).ok()?)))
            .unwrap_or_else(|| path.to_owned())
    }

    /// bubblewrap's arguments for it, instead of the whole system.
    pub fn args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = ["--hostname", "fusion"].map(Into::into).into();
        for (var, value) in FIXED {
            args.extend(["--setenv".into(), (*var).into(), (*value).into()]);
        }
        for (to, top) in &self.links {
            args.extend(["--symlink".into(), to.into(), top.into()]);
        }
        args.extend(self.mounts());
        args
    }

    pub fn mounts(&self) -> Vec<OsString> {
        let one = |(at, from): (&PathBuf, &PathBuf)| ["--ro-bind".into(), from.into(), at.into()];
        self.mounts.iter().flat_map(one).collect()
    }

    /// What it adds to E: everything it shows, by name and content.
    pub fn fingerprint(&self) -> Result<[u8; 32]> {
        let mut hash = Sha256::new();
        for (to, top) in &self.links {
            field(&mut hash, top.as_os_str().as_bytes());
            field(&mut hash, to.as_os_str().as_bytes());
        }
        for (at, from) in &self.mounts {
            field(&mut hash, at.as_os_str().as_bytes());
            let entries = walk(from)?;
            let contents = contents(&entries)?;
            for (entry, content) in entries.iter().zip(contents) {
                field(&mut hash, entry.inside.as_os_str().as_bytes());
                field(&mut hash, &content);
            }
        }
        Ok(hash.finalize().into())
    }

    /// Every file and folder it shows, to know whether one changed.
    pub fn stamp(&self, hash: &mut Sha256) -> Result<()> {
        for from in self.mounts.values() {
            for entry in walk(from)? {
                stamp(hash, &entry.path, &entry.seen);
            }
        }
        Ok(())
    }
}

fn real(path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path).with_context(|| format!("looking for {}", path.display()))
}

pub(crate) fn elf(path: &Path) -> Result<bool> {
    use std::io::Read as _;
    let mut start = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(4).read_to_end(&mut start))
        .with_context(|| format!("reading {}", path.display()))?;
    Ok(start == b"\x7fELF")
}

fn links() -> Vec<(PathBuf, PathBuf)> {
    TOPS.iter()
        .filter_map(|top| {
            let top = Path::new("/").join(top);
            Some((fs::read_link(&top).ok()?, top))
        })
        .collect()
}

/// How a file is now, without reading it: any write, or another file put in
/// its place, changes it.
pub fn stamp(hash: &mut Sha256, path: &Path, seen: &fs::Metadata) {
    field(hash, path.as_os_str().as_bytes());
    for number in [
        seen.dev(),
        seen.ino(),
        seen.size(),
        seen.mtime() as u64,
        seen.mtime_nsec() as u64,
        seen.ctime() as u64,
        seen.ctime_nsec() as u64,
    ] {
        hash.update(number.to_le_bytes());
    }
}

fn field(hash: &mut Sha256, value: &[u8]) {
    hash.update((value.len() as u64).to_le_bytes());
    hash.update(value);
}

struct Entry {
    path: PathBuf,
    /// From the folder that is shown.
    inside: PathBuf,
    seen: fs::Metadata,
}

/// `top` and all that is in it, in order. Links are not followed.
fn walk(top: &Path) -> Result<Vec<Entry>> {
    let look = |path: PathBuf| -> Result<Entry> {
        let seen = fs::symlink_metadata(&path)
            .with_context(|| format!("looking at {}", path.display()))?;
        Ok(Entry {
            inside: path.strip_prefix(top).unwrap_or(&path).to_owned(),
            path,
            seen,
        })
    };
    let mut found = vec![look(top.to_owned())?];
    let mut next = 0;
    while let Some(entry) = found.get(next) {
        next += 1;
        if !entry.seen.is_dir() {
            continue;
        }
        let folder = entry.path.clone();
        let reading = || format!("reading {}", folder.display());
        let mut inside = Vec::new();
        for one in fs::read_dir(&folder).with_context(reading)? {
            inside.push(one.with_context(reading)?.path());
        }
        inside.sort();
        for path in inside {
            found.push(look(path)?);
        }
        if found.len() > MAX_ENTRIES {
            bail!(fusion_i18n::t!(
                "read_only {} has more than {MAX_ENTRIES} files: show only the program's folders",
                "read_only {} tiene más de {MAX_ENTRIES} archivos: enseña solo las carpetas del programa",
                top.display()
            ));
        }
    }
    Ok(found)
}

/// What each entry is, with the SHA-256 of a file's bytes. On a few threads:
/// a folder such as Blender's takes seconds on an old machine.
fn contents(entries: &[Entry]) -> Result<Vec<Vec<u8>>> {
    let one = |entry: &Entry| -> Result<Vec<u8>> {
        let kind = entry.seen.file_type();
        if kind.is_symlink() {
            let to = fs::read_link(&entry.path)
                .with_context(|| format!("reading {}", entry.path.display()))?;
            return Ok([b"link ", to.as_os_str().as_bytes()].concat());
        }
        if !kind.is_file() {
            return Ok(if kind.is_dir() { "folder" } else { "other" }.into());
        }
        let mut hash = Sha256::new();
        fs::File::open(&entry.path)
            .and_then(|mut file| std::io::copy(&mut file, &mut hash))
            .with_context(|| format!("reading {}", entry.path.display()))?;
        let runs = entry.seen.mode() & 0o111 != 0;
        Ok([
            if runs { b"program " } else { b"file    " },
            &hash.finalize()[..],
        ]
        .concat())
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut found = vec![Vec::new(); entries.len()];
    std::thread::scope(|scope| -> Result<()> {
        let running: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| -> Result<Vec<(usize, Vec<u8>)>> {
                    let mut mine = Vec::new();
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(entry) = entries.get(index) else {
                            return Ok(mine);
                        };
                        mine.push((index, one(entry)?));
                    }
                })
            })
            .collect();
        for thread in running {
            for (index, content) in thread.join().expect("hashing thread")? {
                found[index] = content;
            }
        }
        Ok(())
    })?;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(folder: &Path) -> ClosedRoot {
        ClosedRoot::new(Path::new("/bin/ls"), &[], &[folder.to_owned()]).expect("root")
    }

    #[test]
    fn it_shows_only_what_it_was_given() {
        let folder = tempfile::tempdir().expect("tempdir");
        let given = fs::canonicalize(folder.path()).expect("real");
        let args = root(&given).args();
        let shown: Vec<&Path> = args
            .windows(3)
            .filter(|three| three[0] == "--ro-bind")
            .map(|three| Path::new(&three[2]))
            .collect();
        assert!(shown.contains(&given.as_path()), "{shown:?}");
        assert!(!shown.contains(&Path::new("/")), "{shown:?}");
        // Nothing is mounted through a link.
        for at in &shown {
            let top = Path::new("/").join(at.components().nth(1).expect("top"));
            assert!(!top.is_symlink(), "{}", at.display());
        }
        // Not the owner's home, nor what holds it.
        let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
        assert!(ClosedRoot::new(Path::new("/bin/ls"), &[], &[home]).is_err());
        assert!(ClosedRoot::new(Path::new("/bin/ls"), &[], &["/not/there".into()]).is_err());
    }

    #[test]
    fn any_change_in_a_folder_changes_its_fingerprint() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = fs::canonicalize(dir.path()).expect("real");
        let now = || root(&folder).fingerprint().expect("fingerprint");
        let mut seen = vec![now()];
        assert_eq!(seen[0], now());
        let mut changed = |what: &str| {
            let new = now();
            assert!(!seen.contains(&new), "{what}");
            seen.push(new);
        };
        let file = folder.join("a");
        fs::write(&file, "1").expect("write");
        changed("a file");
        fs::write(&file, "2").expect("write");
        changed("its bytes");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).expect("mode");
        changed("it runs");
        fs::rename(&file, folder.join("b")).expect("rename");
        changed("its name");
        symlink("b", folder.join("c")).expect("link");
        changed("a link");
        fs::create_dir(folder.join("d")).expect("folder");
        changed("an empty folder");
    }
}
