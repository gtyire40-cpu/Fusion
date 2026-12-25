//! Artifacts (Alfa 1a): the files that go into a job or come out of it.
//!
//! Each file is stored once on the Master, named by the SHA-256 of its
//! contents and compressed with zstd (`<sha256>.zst`), and travels that
//! way. A job carries a manifest: relative path, SHA-256, size and whether
//! it is executable. Paths are checked wherever a manifest arrives, because
//! the integrity of a file says nothing about where it may be written.

use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};

use crate::compiler::hex;

/// Default limits (design decision 4); a Worker's owner can lower its own.
pub const MAX_FILE_BYTES: u64 = 2 << 30;
pub const MAX_JOB_BYTES: u64 = 4 << 30;
pub const MAX_FILES: usize = 10_000;
const MAX_PATH_BYTES: usize = 1024;
/// Transfers go in chunks of this size (decision 5).
pub const CHUNK_BYTES: usize = 1 << 20;

/// One file of a job's manifest.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    #[serde(default)]
    pub executable: bool,
}

/// Whether `id` looks like an artifact id (a SHA-256 in lowercase hex).
pub fn is_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A path inside a job's folder: relative, with no `.`, `..` or empty parts.
pub fn check_path(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty(),
        "{}",
        fusion_i18n::t!("empty file path", "ruta de archivo vacía")
    );
    ensure!(
        path.len() <= MAX_PATH_BYTES,
        "{}",
        fusion_i18n::t!(
            "file path too long: {path:?}",
            "ruta de archivo demasiado larga: {path:?}"
        )
    );
    ensure!(
        !path.starts_with('/'),
        "{}",
        fusion_i18n::t!(
            "absolute file path: {path:?}",
            "ruta de archivo absoluta: {path:?}"
        )
    );
    for part in path.split('/') {
        ensure!(
            !part.is_empty() && part != "." && part != "..",
            "{}",
            fusion_i18n::t!(
                "file path must not have empty, `.` or `..` parts: {path:?}",
                "la ruta de archivo no puede tener partes vacías, `.` o `..`: {path:?}"
            )
        );
        ensure!(
            !part.chars().any(char::is_control),
            "{}",
            fusion_i18n::t!(
                "control character in file path: {path:?}",
                "carácter de control en la ruta de archivo: {path:?}"
            )
        );
    }
    Ok(())
}

/// Checks a job's whole manifest: [`check_paths`], how many files and their
/// size together.
pub fn check_manifest(entries: &[Entry]) -> Result<()> {
    ensure!(
        entries.len() <= MAX_FILES,
        "{}",
        fusion_i18n::t!(
            "too many files ({}, at most {MAX_FILES})",
            "demasiados archivos ({}, como mucho {MAX_FILES})",
            entries.len()
        )
    );
    check_paths(entries)?;
    let total = entries
        .iter()
        .fold(0u64, |total, entry| total.saturating_add(entry.size));
    ensure!(
        total <= MAX_JOB_BYTES,
        "{}",
        fusion_i18n::t!(
            "the job's files are too large ({total} bytes, at most {MAX_JOB_BYTES})",
            "los archivos del trabajo son demasiado grandes ({total} bytes, como mucho {MAX_JOB_BYTES})"
        )
    );
    Ok(())
}

/// Checks each file of a list (path, id, size), and that no path is there
/// twice or is both a file and a folder.
pub fn check_paths(entries: &[Entry]) -> Result<()> {
    let mut paths = BTreeSet::new();
    for entry in entries {
        check_path(&entry.path)?;
        ensure!(
            is_id(&entry.sha256),
            "{}",
            fusion_i18n::t!(
                "invalid SHA-256 for {:?}",
                "SHA-256 no válido para {:?}",
                entry.path
            )
        );
        ensure!(
            entry.size <= MAX_FILE_BYTES,
            "{}",
            fusion_i18n::t!(
                "{:?} is too large ({} bytes, at most {MAX_FILE_BYTES})",
                "{:?} es demasiado grande ({} bytes, como mucho {MAX_FILE_BYTES})",
                entry.path,
                entry.size
            )
        );
        ensure!(
            paths.insert(entry.path.as_str()),
            "{}",
            fusion_i18n::t!(
                "file listed twice: {:?}",
                "archivo repetido en la lista: {:?}",
                entry.path
            )
        );
    }
    for path in &paths {
        // "a" and "a/b": a file cannot also be a folder.
        if let Some(next) = paths
            .range::<str, _>((std::ops::Bound::Excluded(*path), std::ops::Bound::Unbounded))
            .next()
        {
            ensure!(
                !next.starts_with(&format!("{path}/")),
                "{}",
                fusion_i18n::t!(
                    "{path:?} is both a file and a folder",
                    "{path:?} es a la vez un archivo y una carpeta"
                )
            );
        }
    }
    Ok(())
}

/// `dir`, or the closest folder above it that is there already.
pub fn nearest(dir: &Path) -> &Path {
    dir.ancestors()
        .map(|one| match one.as_os_str().is_empty() {
            true => Path::new("."),
            false => one,
        })
        .find(|one| one.symlink_metadata().is_ok())
        .unwrap_or(dir)
}

/// Free bytes for this user on the disk of `path`, and the disk's size
/// (`None` if unknown).
pub fn disk_space(path: &Path) -> Option<(u64, u64)> {
    let stats = nix::sys::statvfs::statvfs(path).ok()?;
    let unit = stats.fragment_size() as u64;
    Some((
        (stats.blocks_available() as u64).saturating_mul(unit),
        (stats.blocks() as u64).saturating_mul(unit),
    ))
}

/// Disk always left free for the machine's owner (design decision 4):
/// 5 % of the disk, and at least 1 GiB.
pub fn reserve(disk: u64) -> u64 {
    (disk / 20).max(1 << 30)
}

/// Fails unless `needed` more bytes fit on the disk of `dir` and still
/// leave the owner's reserve. An unknown disk is not refused.
pub fn ensure_room(dir: &Path, needed: u64) -> Result<()> {
    let Some((free, disk)) = disk_space(nearest(dir)) else {
        return Ok(());
    };
    let keep = reserve(disk);
    ensure!(
        free >= needed.saturating_add(keep),
        "{}",
        fusion_i18n::t!(
            "not enough disk: {needed} bytes needed, {free} free, and {keep} are always left to the owner",
            "falta disco: hacen falta {needed} bytes, hay {free} libres y {keep} se dejan siempre al dueño"
        )
    );
    Ok(())
}

/// Deletes the files of `dir` older than `age` whose names `matches`:
/// leftovers of transfers that were cut or never finished.
pub fn remove_stale(dir: &Path, age: std::time::Duration, matches: impl Fn(&str) -> bool) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|elapsed| elapsed > age);
        if old && matches(name) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// SHA-256 and size of a file.
pub fn hash_file(path: &Path) -> Result<(String, u64)> {
    let mut file = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let size =
        io::copy(&mut file, &mut hasher).with_context(|| format!("reading {}", path.display()))?;
    Ok((hex(&hasher.finalize()), size))
}

/// Writes what it receives into a hasher, counting it.
struct HashSink {
    hasher: Sha256,
    size: u64,
}

impl Write for HashSink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.hasher.update(data);
        self.size += data.len() as u64;
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Writes into a hasher and into `out` at the same time.
struct Tee<'a> {
    sink: HashSink,
    out: &'a mut dyn Write,
}

impl Write for Tee<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.out.write_all(data)?;
        self.sink.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Copies `input` into `out` in 256 KiB reads, refusing a file larger than
/// [`MAX_FILE_BYTES`].
fn copy_limited(input: &mut dyn Read, out: &mut dyn Write, source: &Path) -> Result<()> {
    let mut buffer = vec![0u8; 256 << 10];
    let mut size = 0u64;
    loop {
        let read = input
            .read(&mut buffer)
            .with_context(|| format!("reading {}", source.display()))?;
        if read == 0 {
            return Ok(());
        }
        size += read as u64;
        ensure!(
            size <= MAX_FILE_BYTES,
            "{}",
            fusion_i18n::t!(
                "{} is too large (at most {MAX_FILE_BYTES} bytes)",
                "{} es demasiado grande (como mucho {MAX_FILE_BYTES} bytes)",
                source.display()
            )
        );
        out.write_all(&buffer[..read])?;
    }
}

/// Decompresses `compressed` into `out` (at most `max` bytes) and checks
/// that the result is `id`. Returns its size.
fn decompress_checked(compressed: &Path, id: &str, max: u64, out: &mut dyn Write) -> Result<u64> {
    let file = fs::File::open(compressed)?;
    let decoder = zstd::stream::read::Decoder::new(file)?;
    // One byte more than allowed: to tell "too large" from "exactly max".
    let mut limited = decoder.take(max + 1);
    let mut sink = HashSink {
        hasher: Sha256::new(),
        size: 0,
    };
    let mut buffer = vec![0u8; 256 << 10];
    loop {
        let read = limited.read(&mut buffer).with_context(|| {
            fusion_i18n::t!("decompressing the file", "descomprimiendo el archivo")
        })?;
        if read == 0 {
            break;
        }
        sink.write_all(&buffer[..read])?;
        out.write_all(&buffer[..read])?;
    }
    ensure!(
        sink.size <= max,
        "{}",
        fusion_i18n::t!(
            "the file is larger than {max} bytes",
            "el archivo pasa de {max} bytes"
        )
    );
    let got = hex(&sink.hasher.finalize());
    ensure!(
        got == id,
        "{}",
        fusion_i18n::t!(
            "the file does not match its SHA-256 (got {got})",
            "el archivo no corresponde a su SHA-256 (salió {got})"
        )
    );
    Ok(sink.size)
}

/// Unpacks a downloaded `<id>.zst` into `dest`, checking it is `id`. The
/// file appears whole or not at all.
pub fn unpack(compressed: &Path, id: &str, max: u64, dest: &Path) -> Result<u64> {
    let dir = dest.parent().with_context(|| {
        fusion_i18n::t!("destination has no folder", "el destino no tiene carpeta")
    })?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    let size = decompress_checked(compressed, id, max, temp.as_file_mut())?;
    temp.as_file().sync_all()?;
    temp.persist(dest)?;
    Ok(size)
}

/// The Master's store: `<dir>/<sha256>.zst`.
#[derive(Clone, Debug)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where artifact `id` is, if it is stored.
    pub fn path(&self, id: &str) -> Option<PathBuf> {
        is_id(id)
            .then(|| self.dir.join(format!("{id}.zst")))
            .filter(|path| path.is_file())
    }

    /// Takes the store's cleanup lock: shared to reuse a stored file,
    /// exclusive to delete. It is what keeps the cleanup (in the Master)
    /// from deleting a file that another process has just found.
    pub fn lock(&self, exclusive: bool) -> Result<nix::fcntl::Flock<fs::File>> {
        use nix::fcntl::{Flock, FlockArg};
        fs::create_dir_all(&self.dir)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join(".gc.lock"))?;
        let arg = if exclusive {
            FlockArg::LockExclusive
        } else {
            FlockArg::LockShared
        };
        Flock::lock(file, arg).map_err(|(_, error)| anyhow::anyhow!("locking the store: {error}"))
    }

    /// With the shared lock held: whether `<id>.zst` is stored, renewing its
    /// date so that the cleanup counts it as new.
    fn reuse(&self, id: &str) -> bool {
        fs::File::open(self.dir.join(format!("{id}.zst")))
            .and_then(|file| file.set_modified(std::time::SystemTime::now()))
            .is_ok()
    }

    /// Stores a local file; returns its SHA-256 and size. A file already
    /// stored is found by its SHA-256 and not compressed again.
    pub fn add_file(&self, source: &Path) -> Result<(String, u64)> {
        self.add_from(source, || fs::File::open(source))
    }

    /// Stores `len` bytes of a local file from `offset` on, as a file of
    /// their own.
    pub fn add_part(&self, source: &Path, offset: u64, len: u64) -> Result<(String, u64)> {
        self.add_from(source, || {
            let mut file = fs::File::open(source)?;
            file.seek(io::SeekFrom::Start(offset))?;
            Ok(file.take(len))
        })
    }

    fn add_from<R: Read>(
        &self,
        source: &Path,
        open: impl Fn() -> io::Result<R>,
    ) -> Result<(String, u64)> {
        let reading = || format!("reading {}", source.display());
        for _ in 0..2 {
            let mut sink = HashSink {
                hasher: Sha256::new(),
                size: 0,
            };
            copy_limited(&mut open().with_context(reading)?, &mut sink, source)?;
            let (id, size) = (hex(&sink.hasher.finalize()), sink.size);
            if self.renew(&id)? {
                return Ok((id, size));
            }
            // Second pass: the SHA-256 of exactly the bytes compressed.
            let temp = tempfile::NamedTempFile::new_in(&self.dir)?;
            let mut encoder = zstd::stream::write::Encoder::new(temp, 3)?;
            let mut tee = Tee {
                sink: HashSink {
                    hasher: Sha256::new(),
                    size: 0,
                },
                out: &mut encoder,
            };
            copy_limited(&mut open().with_context(reading)?, &mut tee, source)?;
            if hex(&tee.sink.hasher.finalize()) != id {
                continue; // The file changed while it was read: once more.
            }
            let temp = encoder.finish()?;
            decompress_checked(temp.path(), &id, MAX_FILE_BYTES, &mut io::sink())?;
            temp.as_file().sync_all()?;
            let _lock = self.lock(false)?;
            if !self.reuse(&id) {
                temp.persist(self.dir.join(format!("{id}.zst")))?;
            }
            self.sync_names()?;
            return Ok((id, size));
        }
        bail!(fusion_i18n::t!(
            "{} changed while it was being read",
            "{} cambió mientras se leía",
            source.display()
        ))
    }

    /// A file moved into the store is still there after a power cut: its name
    /// is on disk too, not only its contents.
    fn sync_names(&self) -> Result<()> {
        Ok(fs::File::open(&self.dir)?.sync_all()?)
    }

    /// Whether `id` is stored, counting it as new for the cleanup.
    pub fn renew(&self, id: &str) -> Result<bool> {
        let _lock = self.lock(false)?;
        Ok(self.reuse(id))
    }

    /// Deletes the stored files older than `young` that `needed` does not
    /// want; their age is read with the exclusive lock held. Returns how
    /// many it deleted.
    pub fn remove_unneeded(
        &self,
        young: std::time::Duration,
        needed: impl Fn(&str) -> bool,
    ) -> Result<usize> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Ok(0);
        };
        let _lock = self.lock(true)?;
        let mut deleted = 0;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".zst")) else {
                continue;
            };
            let recent = fs::metadata(entry.path())
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_none_or(|age| age < young);
            if is_id(id) && !needed(id) && !recent && fs::remove_file(entry.path()).is_ok() {
                deleted += 1;
            }
        }
        Ok(deleted)
    }

    /// Takes a received `<id>.zst` (moved into the store) after checking it
    /// decompresses to `id` within `max` bytes. Returns the size, with the
    /// file on disk: whoever sent it deletes its own after this.
    pub fn add_compressed(&self, received: &Path, id: &str, max: u64) -> Result<u64> {
        ensure!(
            is_id(id),
            "{}",
            fusion_i18n::t!("invalid artifact id", "id de archivo no válido")
        );
        let size = decompress_checked(received, id, max, &mut io::sink())?;
        fs::File::open(received)?.sync_all()?;
        let _lock = self.lock(false)?;
        if self.reuse(id) {
            let _ = fs::remove_file(received);
        } else {
            fs::rename(received, self.dir.join(format!("{id}.zst")))?;
        }
        self.sync_names()?;
        Ok(size)
    }

    /// Reads artifact `id` whole and checks its contents, writing nothing.
    pub fn check(&self, id: &str) -> Result<u64> {
        self.copy_to(id, &mut io::sink())
    }

    /// Writes the contents of artifact `id` into `out` and then checks them:
    /// after an error, `out` has what must not be used.
    pub fn copy_to(&self, id: &str, out: &mut dyn Write) -> Result<u64> {
        let Some(path) = self.path(id) else {
            bail!(fusion_i18n::t!(
                "artifact {id} is not in the store",
                "el archivo {id} no está en el almacén"
            ));
        };
        decompress_checked(&path, id, MAX_FILE_BYTES, out)
    }

    /// Deletes artifact `id` if its contents are wrong: while it is there,
    /// a good one that arrives is dropped as already stored.
    pub fn remove_damaged(&self, id: &str) -> Result<bool> {
        // One that cannot even be opened may be fine: it is not deleted.
        let damaged = || {
            self.path(id)
                .is_some_and(|path| fs::File::open(path).is_ok())
                && self.check(id).is_err()
        };
        if !damaged() {
            return Ok(false);
        }
        let _lock = self.lock(true)?;
        // Again with the lock: it may have been replaced meanwhile.
        if !damaged() {
            return Ok(false);
        }
        fs::remove_file(self.dir.join(format!("{id}.zst")))?;
        Ok(true)
    }

    /// Writes artifact `id` to `dest`, checking its contents.
    pub fn extract(&self, id: &str, dest: &Path) -> Result<u64> {
        let Some(path) = self.path(id) else {
            bail!(fusion_i18n::t!(
                "artifact {id} is not in the store",
                "el archivo {id} no está en el almacén"
            ));
        };
        unpack(&path, id, MAX_FILE_BYTES, dest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str) -> Entry {
        Entry {
            path: path.to_owned(),
            sha256: "a".repeat(64),
            size: 1,
            executable: false,
        }
    }

    #[test]
    fn the_owner_always_keeps_some_disk() -> Result<()> {
        assert_eq!(reserve(10 << 30), 1 << 30);
        assert_eq!(reserve(100 << 30), 5 << 30);
        let dir = tempfile::tempdir()?;
        ensure_room(dir.path(), 0)?;
        assert!(ensure_room(dir.path(), u64::MAX / 2).is_err());
        // A folder not created yet is measured on its parent's disk.
        ensure_room(&dir.path().join("not/yet"), 0)?;
        assert_eq!(nearest(&dir.path().join("not/yet")), dir.path());
        assert_eq!(nearest(Path::new("not-there/yet")), Path::new("."));
        Ok(())
    }

    #[test]
    fn the_parts_of_a_file_joined_are_the_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().join("store"));
        let source = dir.path().join("source");
        let bytes: Vec<u8> = (0..2_500_000u32)
            .map(|n| (n.wrapping_mul(n) >> 7) as u8)
            .collect();
        fs::write(&source, &bytes)?;
        let mut joined = Vec::new();
        for (at, len) in [(0, 1 << 20), (1 << 20, 1 << 20), (2 << 20, 402_848)] {
            let (id, size) = store.add_part(&source, at, 1 << 20)?;
            assert_eq!(size, len);
            assert!(store.renew(&id)?);
            assert_eq!(store.copy_to(&id, &mut joined)?, len);
        }
        assert!(joined == bytes);
        assert!(!store.renew(&"0".repeat(64))?);
        Ok(())
    }

    #[test]
    fn unsafe_paths_are_refused() {
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../x",
            "a//b",
            "./a",
            "a/.",
            "a/\n",
        ] {
            assert!(check_path(bad).is_err(), "{bad:?} accepted");
        }
        for good in ["scene.blend", "textures/wood.png", "a/b/c..d", ".hidden"] {
            check_path(good).unwrap();
        }
    }

    #[test]
    fn a_manifest_cannot_list_a_file_twice_or_as_a_folder() {
        assert!(check_manifest(&[entry("a"), entry("a")]).is_err());
        assert!(check_manifest(&[entry("a"), entry("a/b")]).is_err());
        check_manifest(&[entry("a"), entry("a.b"), entry("ab/c")]).unwrap();
        let mut big = entry("big");
        big.size = MAX_FILE_BYTES + 1;
        assert!(check_manifest(&[big]).is_err());
        let mut bad_id = entry("x");
        bad_id.sha256 = "A".repeat(64);
        assert!(check_manifest(&[bad_id]).is_err());
    }

    #[test]
    fn a_stored_file_comes_back_identical_and_corruption_is_caught() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("in.bin");
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(&source, &data)?;
        let store = Store::new(dir.path().join("store"));
        let (id, size) = store.add_file(&source)?;
        assert_eq!(size, data.len() as u64);
        assert_eq!(id, hex(&Sha256::digest(&data)));
        let out = dir.path().join("out.bin");
        store.extract(&id, &out)?;
        assert_eq!(fs::read(&out)?, data);

        // Received bytes that do not match their id are refused.
        let other = hex(&Sha256::digest(b"other"));
        let copy = dir.path().join("copy.zst");
        fs::copy(store.path(&id).unwrap(), &copy)?;
        assert!(store.add_compressed(&copy, &other, MAX_FILE_BYTES).is_err());
        assert!(store.path(&other).is_none());
        // Nor past the size allowed.
        assert!(store.add_compressed(&copy, &id, 1000).is_err());
        // A cut download does not unpack.
        let cut = dir.path().join("cut.zst");
        let whole = fs::read(store.path(&id).unwrap())?;
        fs::write(&cut, &whole[..whole.len() / 2])?;
        assert!(unpack(&cut, &id, MAX_FILE_BYTES, &dir.path().join("never")).is_err());
        assert!(!dir.path().join("never").exists());
        Ok(())
    }

    fn age(path: &Path, seconds: u64) -> Result<()> {
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(seconds);
        fs::File::open(path)?.set_modified(old)?;
        Ok(())
    }

    fn leftovers(dir: &Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(".tmp"))
            .count()
    }

    #[test]
    fn a_stored_file_is_reused_and_its_date_renewed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("in.bin");
        fs::write(&source, vec![7u8; 100_000])?;
        let store = Store::new(dir.path().join("store"));
        let (id, _) = store.add_file(&source)?;
        let stored = store.path(&id).unwrap();
        let before = fs::read(&stored)?;
        age(&stored, 7200)?;
        assert_eq!(store.add_file(&source)?.0, id);
        let elapsed = fs::metadata(&stored)?.modified()?.elapsed()?;
        assert!(elapsed.as_secs() < 60, "date not renewed: {elapsed:?}");
        assert_eq!(fs::read(&stored)?, before);
        assert_eq!(leftovers(store.dir()), 0);
        // The same for a file received from a Worker.
        age(&stored, 7200)?;
        let received = dir.path().join("store/upload-x");
        fs::write(&received, &before)?;
        store.add_compressed(&received, &id, MAX_FILE_BYTES)?;
        assert!(!received.exists());
        assert!(fs::metadata(&stored)?.modified()?.elapsed()?.as_secs() < 60);
        // Old and not needed: the cleanup deletes it; needed: it stays.
        age(&stored, 7200)?;
        let young = std::time::Duration::from_secs(3600);
        assert_eq!(store.remove_unneeded(young, |other| other == id)?, 0);
        assert_eq!(store.remove_unneeded(young, |_| false)?, 1);
        assert!(store.path(&id).is_none());
        Ok(())
    }

    #[test]
    fn a_file_that_changes_while_read_is_stored_as_read_or_refused() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().join("store"));
        let source = Path::new("changing");
        // Different contents at every read: never two equal passes.
        let reads = std::cell::Cell::new(0u8);
        let changing = || {
            reads.set(reads.get() + 1);
            Ok(io::Cursor::new(vec![reads.get(); 1000]))
        };
        let error = store.add_from(source, changing).unwrap_err();
        assert!(format!("{error:#}").contains("changed while"), "{error:#}");
        assert_eq!(reads.get(), 4);
        assert_eq!(leftovers(store.dir()), 0);
        assert_eq!(fs::read_dir(store.dir())?.count(), 1); // Only the lock.
        // Changes once (between the first two reads): stored on the retry,
        // under the SHA-256 of what was compressed.
        reads.set(0);
        let once = || {
            reads.set(reads.get() + 1);
            Ok(io::Cursor::new(vec![u8::from(reads.get() > 1); 1000]))
        };
        let (id, _) = store.add_from(source, once)?;
        assert_eq!(id, hex(&Sha256::digest(vec![1u8; 1000])));
        let out = dir.path().join("out");
        store.extract(&id, &out)?;
        assert_eq!(fs::read(&out)?, vec![1u8; 1000]);
        Ok(())
    }

    #[test]
    fn eight_threads_storing_one_new_file_leave_one_good_copy() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("in.bin");
        let data: Vec<u8> = (0..2_000_000u32).map(|i| (i % 253) as u8).collect();
        fs::write(&source, &data)?;
        let store = Store::new(dir.path().join("store"));
        let ids: Vec<String> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| store.add_file(&source).unwrap().0))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(ids.iter().all(|id| *id == ids[0]));
        let stored: Vec<_> = fs::read_dir(store.dir())?
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".zst"))
            .collect();
        assert_eq!(stored.len(), 1);
        assert_eq!(leftovers(store.dir()), 0);
        let out = dir.path().join("out");
        store.extract(&ids[0], &out)?;
        assert_eq!(fs::read(&out)?, data);
        Ok(())
    }

    #[test]
    fn storing_waits_for_the_cleanup_lock() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("in.bin");
        fs::write(&source, b"waits")?;
        let store = Store::new(dir.path().join("store"));
        let (id, _) = store.add_file(&source)?;
        let held = store.lock(true)?;
        let adder = std::thread::spawn({
            let store = store.clone();
            move || store.add_file(&source).unwrap()
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(
            !adder.is_finished(),
            "add_file did not wait for the cleanup"
        );
        fs::remove_file(store.path(&id).unwrap())?; // The cleanup deletes it.
        drop(held);
        assert_eq!(adder.join().unwrap().0, id);
        assert!(store.path(&id).is_some(), "stored again after the cleanup");
        Ok(())
    }

    /// The race of the review: the cleanup deletes an old file while a
    /// client finds it. Whatever the order, a file the client was given
    /// back is there afterwards.
    #[test]
    fn the_cleanup_never_deletes_a_file_just_reused() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("in.bin");
        fs::write(&source, vec![3u8; 4096])?;
        let store = Store::new(dir.path().join("store"));
        let young = std::time::Duration::from_secs(3600);
        let (mut deleted, mut runs) = (0, 1000);
        if let Ok(value) = std::env::var("FUSION_RACE_RUNS") {
            runs = value.parse()?;
        }
        for _ in 0..runs {
            let (id, _) = store.add_file(&source)?;
            age(&store.path(&id).unwrap(), 7200)?;
            let barrier = std::sync::Barrier::new(2);
            let (added, removed) = std::thread::scope(|scope| {
                let cleaner = scope.spawn(|| {
                    barrier.wait();
                    store.remove_unneeded(young, |_| false).unwrap()
                });
                barrier.wait();
                let added = store.add_file(&source).unwrap().0;
                (added, cleaner.join().unwrap())
            });
            assert_eq!(added, id);
            assert!(
                store.path(&id).is_some(),
                "the file was deleted after reuse"
            );
            deleted += removed;
        }
        // Both orders happened (with 1000 runs it is all but certain).
        eprintln!("cleanup went first in {deleted} of {runs} runs");
        Ok(())
    }

    /// A helper process for the test below, not a test on its own: for each
    /// line on stdin it runs one step of its role and answers one line.
    #[test]
    #[ignore = "run by the_race_holds_between_processes"]
    fn race_helper() -> Result<()> {
        let Ok(role) = std::env::var("FUSION_RACE_ROLE") else {
            return Ok(());
        };
        let dir = PathBuf::from(std::env::var("FUSION_RACE_DIR")?);
        let store = Store::new(dir.join("store"));
        let young = std::time::Duration::from_secs(3600);
        let mut out = io::stdout();
        // A Worker's result: an upload, received before the round starts.
        let upload = store.dir().join(format!("upload-{}", std::process::id()));
        let receive = || fs::copy(dir.join("result.zst"), &upload);
        if role == "upload" {
            receive()?;
        }
        for line in io::stdin().lines() {
            line?;
            let answer = match role.as_str() {
                "clean" => store.remove_unneeded(young, |_| false)?.to_string(),
                "file" => store.add_file(&dir.join("in.bin"))?.0,
                _ => {
                    let id = fs::read_to_string(dir.join("result.id"))?;
                    store.add_compressed(&upload, &id, MAX_FILE_BYTES)?;
                    receive()?;
                    id
                }
            };
            writeln!(out, "R {answer}")?;
            out.flush()?;
        }
        let _ = fs::remove_file(&upload);
        Ok(())
    }

    /// The race of the review between independent processes, as on the
    /// Master (cleanup) and a client or an upload (reuse): every round the
    /// stored file is old and not needed, and both start at once.
    #[test]
    fn the_race_holds_between_processes() -> Result<()> {
        use std::io::BufRead;
        use std::process::{Command, Stdio};
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().join("store"));
        fs::write(dir.path().join("in.bin"), vec![5u8; 8192])?;
        let (file_id, _) = store.add_file(&dir.path().join("in.bin"))?;
        let result = dir.path().join("result.bin");
        fs::write(&result, vec![9u8; 8192])?;
        let (result_id, _) = store.add_file(&result)?;
        fs::copy(
            store.path(&result_id).unwrap(),
            dir.path().join("result.zst"),
        )?;
        fs::write(dir.path().join("result.id"), &result_id)?;
        let runs: usize = std::env::var("FUSION_RACE_RUNS").map_or(Ok(1000), |v| v.parse())?;
        let spawn = |role: &str| -> Result<std::process::Child> {
            Ok(Command::new(std::env::current_exe()?)
                .args(["--ignored", "--exact", "artifact::tests::race_helper"])
                .args(["--nocapture", "--test-threads=1", "-q"])
                .env("FUSION_RACE_ROLE", role)
                .env("FUSION_RACE_DIR", dir.path())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?)
        };
        for (role, id) in [("file", &file_id), ("upload", &result_id)] {
            let mut cleaner = spawn("clean")?;
            let mut adder = spawn(role)?;
            let answers = |child: &mut std::process::Child| {
                io::BufReader::new(child.stdout.take().unwrap())
                    .lines()
                    .map_while(|line| line.ok())
                    .filter_map(|line| line.strip_prefix("R ").map(str::to_owned))
            };
            let (mut cleaned, mut added) = (answers(&mut cleaner), answers(&mut adder));
            let (mut to_cleaner, mut to_adder) =
                (cleaner.stdin.take().unwrap(), adder.stdin.take().unwrap());
            let mut first = 0;
            for round in 0..runs {
                let path = store.dir().join(format!("{id}.zst"));
                if !path.exists() {
                    store.add_file(&dir.path().join(if role == "file" {
                        "in.bin"
                    } else {
                        "result.bin"
                    }))?;
                }
                age(&path, 7200)?;
                writeln!(to_cleaner, "{round}")?;
                writeln!(to_adder, "{round}")?;
                let removed: usize = cleaned.next().context("cleaner ended")?.parse()?;
                assert_eq!(added.next().context("adder ended")?, *id);
                assert!(
                    path.is_file(),
                    "{role}: deleted after reuse in round {round}"
                );
                assert_eq!(
                    hash_file(&{
                        let out = dir.path().join("check");
                        store.extract(id, &out)?;
                        out
                    })?
                    .0,
                    *id
                );
                first += removed;
            }
            drop((to_cleaner, to_adder));
            assert!(cleaner.wait()?.success() && adder.wait()?.success());
            eprintln!("{role}: cleanup went first in {first} of {runs} rounds");
            let leftovers: Vec<_> = fs::read_dir(store.dir())?
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(".tmp") || name.starts_with("upload-"))
                .collect();
            assert!(leftovers.is_empty(), "{leftovers:?}");
        }
        Ok(())
    }
}
