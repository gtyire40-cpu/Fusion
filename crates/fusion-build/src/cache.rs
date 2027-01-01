//! The local compilation cache (design section 3.3).
//!
//! One file per key: the compiler messages and the object file. Entries are
//! written to a temporary file and renamed, so concurrent compilers never
//! see half an entry, and the last use is the file's modification time.

use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

use anyhow::{Context, Result, bail};

const MAGIC: &[u8] = b"FUSIONCC1\n";
/// Default maximum size: 5 GiB.
pub const DEFAULT_MAX_BYTES: u64 = 5 * 1024 * 1024 * 1024;
const ENTRIES: &str = "v1";
/// Lock files of the units being compiled.
const COMPILING: &str = "compiling";
/// Per machine, the keys of the objects it sent and nobody checked.
const RECEIVED: &str = "received";

pub struct Cache {
    root: PathBuf,
}

/// A cached compilation result.
#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub stderr: Vec<u8>,
    pub object: Vec<u8>,
}

/// Size and number of entries.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub entries: u64,
    pub bytes: u64,
}

impl Cache {
    /// The cache in `FUSION_CACHE_DIR`, else `$XDG_CACHE_HOME/fusion/cc`,
    /// else `~/.cache/fusion/cc`.
    pub fn default_root() -> Result<PathBuf> {
        if let Some(dir) = std::env::var_os("FUSION_CACHE_DIR").filter(|dir| !dir.is_empty()) {
            return Ok(PathBuf::from(dir));
        }
        if let Some(dir) = std::env::var_os("XDG_CACHE_HOME").filter(|dir| !dir.is_empty()) {
            return Ok(PathBuf::from(dir).join("fusion/cc"));
        }
        let home = std::env::var_os("HOME")
            .with_context(|| fusion_i18n::t!("HOME is not set", "HOME no está definido"))?;
        Ok(PathBuf::from(home).join(".cache/fusion/cc"))
    }

    pub fn open(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn entries_dir(&self) -> PathBuf {
        self.root.join(ENTRIES)
    }

    fn entry_path(&self, key: &str) -> PathBuf {
        self.entries_dir()
            .join(&key[..2])
            .join(format!("{key}.entry"))
    }

    /// Creates `dir` and its parents, private to the user.
    pub fn create_private_dir(dir: &Path) -> io::Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }

    pub fn get(&self, key: &str) -> Result<Option<Entry>> {
        let path = self.entry_path(key);
        let mut file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("opening {}", path.display())),
        };
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        let entry = decode(&data).with_context(|| format!("reading {}", path.display()))?;
        // Mark as recently used; a failure only affects eviction order.
        let _ = file.set_modified(SystemTime::now());
        Ok(Some(entry))
    }

    /// Deletes the entry of `key`, if there is one.
    pub fn remove(&self, key: &str) -> Result<()> {
        match fs::remove_file(self.entry_path(key)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Deletes the entries whose messages start with `start`; returns how
    /// many.
    pub fn remove_starting(&self, start: &[u8]) -> Result<u64> {
        let mut removed = 0;
        for (path, _, _) in self.list()? {
            let mut head = vec![0; MAGIC.len() + 8 + start.len()];
            let same = fs::File::open(&path)
                .and_then(|mut file| file.read_exact(&mut head))
                .is_ok()
                && head.starts_with(MAGIC)
                && head.ends_with(start);
            if same && fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn received_path(&self, from: &str) -> PathBuf {
        let name = crate::compiler::hex(crate::compiler::sha256(from.as_bytes()).as_ref());
        self.root.join(RECEIVED).join(name)
    }

    /// Notes that the entry of `key` is an object `from` sent and nobody
    /// checked, for [`Cache::forget_received`].
    // shortcut: a line per object received, kept after the entry is trimmed
    // (65 bytes); prune it in `trim` if these lists ever grow large.
    pub fn received(&self, from: &str, key: &str) -> Result<()> {
        let path = self.received_path(from);
        Self::create_private_dir(path.parent().expect("directory"))?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        // One write: lines of compilers running at once never mix.
        file.write_all(format!("{key}\n").as_bytes())?;
        Ok(())
    }

    /// Deletes every entry noted as sent by `from` (it was caught sending a
    /// wrong object); returns how many.
    pub fn forget_received(&self, from: &str) -> Result<u64> {
        let path = self.received_path(from);
        // Taken first: what arrives meanwhile starts a new list.
        let taken = path.with_extension(format!("{}-{}", std::process::id(), unique()));
        match fs::rename(&path, &taken) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            other => other?,
        }
        let mut removed = 0;
        for key in fs::read_to_string(&taken)?.lines() {
            if key.len() == 64
                && key.bytes().all(|byte| byte.is_ascii_hexdigit())
                && fs::remove_file(self.entry_path(key)).is_ok()
            {
                removed += 1;
            }
        }
        fs::remove_file(&taken)?;
        Ok(removed)
    }

    pub fn put(&self, key: &str, entry: &Entry) -> Result<()> {
        let path = self.entry_path(key);
        let dir = path.parent().expect("entry directory");
        Self::create_private_dir(dir).with_context(|| format!("creating {}", dir.display()))?;
        let mut data =
            Vec::with_capacity(MAGIC.len() + 8 + entry.stderr.len() + entry.object.len());
        data.extend_from_slice(MAGIC);
        data.extend_from_slice(&(entry.stderr.len() as u64).to_le_bytes());
        data.extend_from_slice(&entry.stderr);
        data.extend_from_slice(&entry.object);
        write_atomically(&path, &data, Some(0o600))
    }

    pub fn usage(&self) -> Result<Usage> {
        Ok(self
            .list()?
            .iter()
            .fold(Usage::default(), |usage, (_, _, bytes)| Usage {
                entries: usage.entries + 1,
                bytes: usage.bytes + bytes,
            }))
    }

    fn list(&self) -> Result<Vec<(PathBuf, SystemTime, u64)>> {
        let mut out = Vec::new();
        let top = match fs::read_dir(self.entries_dir()) {
            Ok(top) => top,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(error) => return Err(error.into()),
        };
        for shard in top.flatten() {
            let Ok(files) = fs::read_dir(shard.path()) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                if path.extension().is_none_or(|ext| ext != "entry") {
                    continue;
                }
                if let Ok(meta) = file.metadata() {
                    out.push((
                        path,
                        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        meta.len(),
                    ));
                }
            }
        }
        Ok(out)
    }

    /// Held while a unit with this key compiles. Another compilation of
    /// the same unit (one compiled ahead and the build that asks for it)
    /// waits for it and then finds the result in the cache. Released when
    /// dropped, and by the kernel if the process dies.
    pub fn compiling(&self, key: &str) -> Result<nix::fcntl::Flock<fs::File>> {
        use std::os::unix::fs::OpenOptionsExt;
        let dir = self.root.join(COMPILING);
        Self::create_private_dir(&dir)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .open(dir.join(key))?;
        nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusive).map_err(|(_, errno)| {
            anyhow::anyhow!(fusion_i18n::t!(
                "locking a unit being compiled: {errno}",
                "bloqueando una unidad que se está compilando: {errno}"
            ))
        })
    }

    /// Deletes the lock files of units not compiled for an hour (and not
    /// being compiled now).
    fn forget_old_locks(&self) {
        let Ok(entries) = fs::read_dir(self.root.join(COMPILING)) else {
            return;
        };
        let hour_ago = SystemTime::now() - std::time::Duration::from_secs(3600);
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|modified| modified < hour_ago);
            if !old {
                continue;
            }
            let Ok(file) = fs::File::open(entry.path()) else {
                continue;
            };
            if let Ok(_held) =
                nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusiveNonblock)
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// Removes the least recently used entries until the cache is at most
    /// 90 % of `max_bytes`, if it is over `max_bytes`. Returns the number
    /// of entries removed.
    pub fn trim(&self, max_bytes: u64) -> Result<u64> {
        self.forget_old_locks();
        let mut entries = self.list()?;
        let mut total: u64 = entries.iter().map(|(_, _, bytes)| bytes).sum();
        if total <= max_bytes {
            return Ok(0);
        }
        let target = max_bytes / 10 * 9;
        entries.sort_by_key(|(_, used, _)| *used);
        let mut removed = 0;
        for (path, _, bytes) in entries {
            if total <= target {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total -= bytes;
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Deletes every entry (only the entries: nothing else in the root).
    pub fn clear(&self) -> Result<()> {
        match fs::remove_dir_all(self.entries_dir()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

fn decode(data: &[u8]) -> Result<Entry> {
    let rest = data.strip_prefix(MAGIC).with_context(|| {
        fusion_i18n::t!(
            "not a Fusion cache entry",
            "no es una entrada de la caché de Fusion"
        )
    })?;
    if rest.len() < 8 {
        bail!(fusion_i18n::t!(
            "truncated cache entry",
            "entrada de la caché cortada"
        ));
    }
    let (length, rest) = rest.split_at(8);
    let length = u64::from_le_bytes(length.try_into().expect("8 bytes"));
    let length = usize::try_from(length).with_context(|| {
        fusion_i18n::t!(
            "cache entry too large",
            "entrada de la caché demasiado grande"
        )
    })?;
    if rest.len() < length {
        bail!(fusion_i18n::t!(
            "truncated cache entry",
            "entrada de la caché cortada"
        ));
    }
    let (stderr, object) = rest.split_at(length);
    Ok(Entry {
        stderr: stderr.to_vec(),
        object: object.to_vec(),
    })
}

/// Writes `data` to `path` through a temporary file in the same directory
/// and a rename: readers see the old file or the whole new one. With
/// `mode` the file gets exactly those permissions; without it, those of a
/// newly created file (0666 minus the umask), as a compiler would create.
pub fn write_atomically(path: &Path, data: &[u8], mode: Option<u32>) -> Result<()> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .with_context(|| {
            fusion_i18n::t!(
                "the path has no file name",
                "la ruta no tiene nombre de archivo"
            )
        })?
        .to_string_lossy();
    let temporary = dir.join(format!(
        ".{name}.fusion-{}-{}.tmp",
        std::process::id(),
        unique()
    ));
    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .with_context(|| format!("creating {}", temporary.display()))?;
        file.write_all(data)?;
        if let Some(mode) = mode {
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        fs::rename(&temporary, path).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |time| time.subsec_nanos() as u64);
    nanos ^ (COUNTER.fetch_add(1, Ordering::Relaxed) << 32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_A: &str = "aa11111111111111111111111111111111111111111111111111111111111111";
    const KEY_B: &str = "bb22222222222222222222222222222222222222222222222222222222222222";

    fn entry(fill: u8, size: usize) -> Entry {
        Entry {
            stderr: b"warning: x\n".to_vec(),
            object: vec![fill; size],
        }
    }

    #[test]
    fn entries_round_trip_and_misses_are_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::open(dir.path().to_path_buf());
        assert_eq!(cache.get(KEY_A).expect("get"), None);
        cache.put(KEY_A, &entry(7, 1000)).expect("put");
        assert_eq!(cache.get(KEY_A).expect("get"), Some(entry(7, 1000)));
        // An empty object and empty messages are valid too.
        let empty = Entry {
            stderr: Vec::new(),
            object: Vec::new(),
        };
        cache.put(KEY_B, &empty).expect("put");
        assert_eq!(cache.get(KEY_B).expect("get"), Some(empty));
        assert_eq!(cache.usage().expect("usage").entries, 2);
        // Private to the user.
        let mode = fs::metadata(dir.path().join("v1/aa"))
            .expect("shard")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn what_a_machine_sent_unchecked_is_forgotten_and_nothing_else() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::open(dir.path().to_path_buf());
        for key in [KEY_A, KEY_B] {
            cache.put(key, &entry(1, 10)).expect("put");
        }
        // Any name a machine can have; a line that is no key is ignored.
        cache.received("../x", KEY_A).expect("note");
        cache.received("../x", "../../etc").expect("note");
        cache.received("t410", KEY_B).expect("note");
        assert_eq!(cache.forget_received("../x").expect("forget"), 1);
        assert_eq!(cache.get(KEY_A).expect("get"), None);
        assert!(cache.get(KEY_B).expect("get").is_some());
        assert_eq!(cache.forget_received("../x").expect("again"), 0);

        cache.put(KEY_A, &entry(1, 10)).expect("put");
        cache
            .put(
                KEY_B,
                &Entry {
                    stderr: b"w1\n".to_vec(),
                    object: Vec::new(),
                },
            )
            .expect("put");
        assert_eq!(cache.remove_starting(b"w1\n").expect("remove"), 1);
        assert!(cache.get(KEY_A).expect("get").is_some());
        assert_eq!(cache.get(KEY_B).expect("get"), None);
    }

    #[test]
    fn corrupt_entries_are_errors_not_results() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::open(dir.path().to_path_buf());
        cache.put(KEY_A, &entry(1, 10)).expect("put");
        let path = cache.entry_path(KEY_A);
        fs::write(&path, b"FUSIONCC1\n\xff\xff\xff\xff\xff\xff\xff\x7f").expect("corrupt");
        assert!(cache.get(KEY_A).is_err());
        fs::write(&path, b"something else").expect("corrupt");
        assert!(cache.get(KEY_A).is_err());
    }

    #[test]
    fn concurrent_writers_never_leave_half_an_entry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let threads: Vec<_> = (0..8u8)
            .map(|fill| {
                let root = root.clone();
                std::thread::spawn(move || {
                    let cache = Cache::open(root);
                    for _ in 0..20 {
                        cache.put(KEY_A, &entry(fill, 64 * 1024)).expect("put");
                        let read = cache.get(KEY_A).expect("get").expect("present");
                        assert_eq!(read.object.len(), 64 * 1024);
                        let first = read.object[0];
                        assert!(read.object.iter().all(|byte| *byte == first));
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().expect("thread");
        }
        // No temporary files left behind.
        let leftovers = fs::read_dir(root.join("v1/aa"))
            .expect("shard")
            .filter(|file| {
                file.as_ref()
                    .is_ok_and(|file| file.file_name().to_string_lossy().ends_with(".tmp"))
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn trimming_removes_the_least_recently_used_first() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::open(dir.path().to_path_buf());
        let keys: Vec<String> = (0..10)
            .map(|i| format!("{i:02}{}", "0".repeat(62)))
            .collect();
        for (age, key) in keys.iter().enumerate() {
            cache.put(key, &entry(1, 1000)).expect("put");
            let when =
                SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000 + age as u64);
            fs::File::options()
                .write(true)
                .open(cache.entry_path(key))
                .expect("open")
                .set_modified(when)
                .expect("age");
        }
        // Using the oldest makes it the most recent.
        cache.get(&keys[0]).expect("get").expect("present");
        let size = cache.usage().expect("usage").bytes;
        assert_eq!(cache.trim(size).expect("trim"), 0, "under the limit");
        let removed = cache.trim(size / 2).expect("trim");
        assert!(removed >= 5, "{removed}");
        assert!(cache.usage().expect("usage").bytes <= size / 2);
        assert!(
            cache.get(&keys[0]).expect("get").is_some(),
            "recently used kept"
        );
        assert!(
            cache.get(&keys[1]).expect("get").is_none(),
            "oldest removed"
        );
        assert!(cache.get(&keys[9]).expect("get").is_some(), "newest kept");
    }

    #[test]
    fn object_files_get_the_permissions_a_compiler_would_give() {
        let dir = tempfile::tempdir().expect("tempdir");
        // What any program creating a file gets: 0666 minus the umask.
        let reference = dir.path().join("reference");
        fs::write(&reference, b"x").expect("reference");
        let object = dir.path().join("foo.o");
        write_atomically(&object, b"object", None).expect("write");
        let mode = |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode(&object), mode(&reference));
        // An explicit mode is applied exactly (cache entries are private).
        write_atomically(&object, b"object", Some(0o600)).expect("write");
        assert_eq!(mode(&object), 0o600);
    }

    #[test]
    fn clear_only_removes_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::open(dir.path().to_path_buf());
        cache.put(KEY_A, &entry(1, 10)).expect("put");
        fs::write(dir.path().join("other-file"), b"keep").expect("write");
        cache.clear().expect("clear");
        assert_eq!(cache.usage().expect("usage"), Usage::default());
        assert!(dir.path().join("other-file").exists());
    }
}
