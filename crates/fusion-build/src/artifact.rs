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
    io::{self, Read, Write},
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

/// Checks a whole manifest: paths, ids, sizes and that no path is both a
/// file and a folder.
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
    let mut paths = BTreeSet::new();
    let mut total = 0u64;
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
        total = total.saturating_add(entry.size);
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
    ensure!(
        total <= MAX_JOB_BYTES,
        "{}",
        fusion_i18n::t!(
            "the job's files are too large ({total} bytes, at most {MAX_JOB_BYTES})",
            "los archivos del trabajo son demasiado grandes ({total} bytes, como mucho {MAX_JOB_BYTES})"
        )
    );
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
    let probe = dir
        .ancestors()
        .find(|ancestor| ancestor.exists())
        .unwrap_or(dir);
    let Some((free, disk)) = disk_space(probe) else {
        return Ok(());
    };
    let keep = reserve(disk);
    ensure!(
        free >= needed.saturating_add(keep),
        "not enough disk: {needed} bytes needed, {free} free, and {keep} are always left \
         to the owner"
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

    /// Stores a local file; returns its SHA-256 and size.
    pub fn add_file(&self, source: &Path) -> Result<(String, u64)> {
        fs::create_dir_all(&self.dir)?;
        let mut input =
            fs::File::open(source).with_context(|| format!("opening {}", source.display()))?;
        let temp = tempfile::NamedTempFile::new_in(&self.dir)?;
        let mut encoder = zstd::stream::write::Encoder::new(temp, 3)?;
        let mut hasher = Sha256::new();
        let mut size = 0u64;
        let mut buffer = vec![0u8; 256 << 10];
        loop {
            let read = input
                .read(&mut buffer)
                .with_context(|| format!("reading {}", source.display()))?;
            if read == 0 {
                break;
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
            hasher.update(&buffer[..read]);
            encoder.write_all(&buffer[..read])?;
        }
        let temp = encoder.finish()?;
        let id = hex(&hasher.finalize());
        let target = self.dir.join(format!("{id}.zst"));
        if !target.is_file() {
            temp.as_file().sync_all()?;
            temp.persist(&target)?;
        }
        Ok((id, size))
    }

    /// Takes a received `<id>.zst` (moved into the store) after checking it
    /// decompresses to `id` within `max` bytes. Returns the size.
    pub fn add_compressed(&self, received: &Path, id: &str, max: u64) -> Result<u64> {
        ensure!(
            is_id(id),
            "{}",
            fusion_i18n::t!("invalid artifact id", "id de archivo no válido")
        );
        let size = decompress_checked(received, id, max, &mut io::sink())?;
        fs::create_dir_all(&self.dir)?;
        let target = self.dir.join(format!("{id}.zst"));
        if target.is_file() {
            let _ = fs::remove_file(received);
        } else {
            fs::rename(received, &target)?;
        }
        Ok(size)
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
}
