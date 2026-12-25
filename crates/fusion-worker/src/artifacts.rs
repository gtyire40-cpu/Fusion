//! Job files on the Worker (Alfa 1a).
//!
//! Input files are downloaded from the Master into a cache by content
//! (`<sha256>`), so a file used by several jobs travels once. A cut
//! download resumes from what already arrived (`<sha256>.zst.part`), and a
//! file is only used once it unpacks to its SHA-256. Each job gets its own
//! copy, read-only, in its in/ folder; whatever it leaves in out/ is
//! uploaded to the Master as its results.

use std::{
    collections::HashMap,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use fusion_build::artifact;
use fusion_network::protocol;
use fusion_proto::v1::{
    ArtifactEntry, ArtifactRequest, ArtifactUpload, node_service_client::NodeServiceClient,
};
use tokio::{io::AsyncWriteExt, sync::Mutex};
use tonic::transport::Channel;

/// Wait between attempts while the Master cannot be reached.
const RETRY_WAIT: Duration = Duration::from_secs(2);
/// How long a result keeps being offered to a Master that cannot be
/// reached: longer than it keeps the jobs of a disconnected Worker.
const UPLOAD_PATIENCE: Duration = Duration::from_secs(150);

/// Default most for the cache (design decision 4), besides 10 % of the
/// free disk.
const DEFAULT_CACHE_BYTES: u64 = 5 << 30;
/// Leftovers of a cut download are kept this long to resume it.
const KEEP_PARTS: Duration = Duration::from_secs(24 * 3600);
/// How often out/ is looked at while the job runs.
const EARLY_SCAN: Duration = Duration::from_secs(1);
/// A result sent while the job ran counts at its end only if sent less
/// than this ago: the Master deletes a file no job names after an hour.
const REUSE_SENT: Duration = Duration::from_secs(30 * 60);

/// A result's size and change time: if both are the same, so is the file.
type Stamp = (u64, std::time::SystemTime);

/// Results sent while their job ran, by name: the file's stamp when it was
/// read, when it was sent, and its entry.
pub type Sent =
    Arc<std::sync::Mutex<HashMap<String, (Stamp, tokio::time::Instant, ArtifactEntry)>>>;

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

pub struct Transfer {
    cache: PathBuf,
    /// The owner's limit for the cache (`--files-cache`); `None`: the
    /// lower of 5 GiB and 10 % of the free disk.
    cache_limit: Option<u64>,
    /// The current connection to the Master: replaced on reconnecting, so
    /// a download in progress continues over the new one.
    channel: std::sync::Mutex<Option<Channel>>,
    /// One download at a time per file.
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl Transfer {
    pub fn new(cache: PathBuf, cache_limit: Option<u64>) -> Self {
        Self {
            cache,
            cache_limit,
            channel: std::sync::Mutex::new(None),
            locks: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_channel(&self, channel: Channel) {
        *self.channel.lock().expect("channel lock") = Some(channel);
    }

    fn client(&self) -> Result<NodeServiceClient<Channel>> {
        let channel = self
            .channel
            .lock()
            .expect("channel lock")
            .clone()
            .with_context(|| {
                fusion_i18n::t!(
                    "not connected to the Master",
                    "no hay conexión con el Master"
                )
            })?;
        Ok(NodeServiceClient::new(channel).max_decoding_message_size(protocol::MAX_MESSAGE_BYTES))
    }

    /// The cached copy of `entry`, downloading what is missing.
    pub async fn fetch(&self, entry: &ArtifactEntry) -> Result<PathBuf> {
        ensure!(
            artifact::is_id(&entry.sha256),
            "{}",
            fusion_i18n::t!("invalid file id", "id de archivo no válido")
        );
        let target = self.cache.join(&entry.sha256);
        if target.is_file() {
            touch(&target);
            return Ok(target);
        }
        let lock = Arc::clone(
            self.locks
                .lock()
                .await
                .entry(entry.sha256.clone())
                .or_default(),
        );
        let _guard = lock.lock().await;
        if target.is_file() {
            touch(&target);
            return Ok(target);
        }
        tokio::fs::create_dir_all(&self.cache).await?;
        // The download and the unpacked file, leaving the owner's reserve.
        artifact::ensure_room(&self.cache, entry.size.saturating_mul(2))
            .with_context(|| format!("receiving {}", entry.path))?;
        let part = self.cache.join(format!("{}.zst.part", entry.sha256));
        loop {
            match self.download(&entry.sha256, &part).await {
                Ok(true) => break,
                // The stream ended early: go on from where it stopped.
                Ok(false) => {}
                Err(error) if is_permanent(&error) => {
                    let _ = tokio::fs::remove_file(&part).await;
                    return Err(error);
                }
                Err(_) => tokio::time::sleep(RETRY_WAIT).await,
            }
        }
        let (id, size, dest) = (entry.sha256.clone(), entry.size, target.clone());
        let unpacked_part = part.clone();
        let unpacked =
            tokio::task::spawn_blocking(move || artifact::unpack(&unpacked_part, &id, size, &dest))
                .await?;
        let _ = tokio::fs::remove_file(&part).await;
        unpacked.with_context(|| format!("checking {}", entry.path))?;
        // Read-only: the cache is never changed in place.
        tokio::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o444)).await?;
        Ok(target)
    }

    /// Keeps the cache within its limit, deleting the files used longest
    /// ago first (never those in `keep`), and old leftovers.
    pub async fn trim(&self, keep: Vec<String>) {
        let (cache, limit) = (self.cache.clone(), self.cache_limit);
        let _ = tokio::task::spawn_blocking(move || trim_cache(&cache, limit, &keep)).await;
    }

    /// Appends to `part` from where it stops. `true` when complete.
    async fn download(&self, id: &str, part: &Path) -> Result<bool> {
        let offset = tokio::fs::metadata(part).await.map_or(0, |meta| meta.len());
        let mut client = self.client()?;
        let mut stream = match client
            .get_artifact(ArtifactRequest {
                sha256: id.to_owned(),
                offset,
            })
            .await
        {
            Ok(response) => response.into_inner(),
            // Longer than the file: what was kept is wrong, start again.
            Err(status) if status.code() == tonic::Code::OutOfRange => {
                tokio::fs::remove_file(part).await?;
                return Ok(false);
            }
            Err(status) => return Err(status.into()),
        };
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(part)
            .await?;
        let mut total = None;
        let mut have = offset;
        let received: Result<()> = async {
            while let Some(chunk) = stream.message().await? {
                if total.is_none() {
                    total = Some(chunk.compressed_size);
                }
                have += chunk.data.len() as u64;
                file.write_all(&chunk.data).await?;
            }
            Ok(())
        }
        .await;
        // Also after a cut: tokio writes in the background, and the next
        // attempt asks from the size on disk, so all of it must be there.
        file.flush().await?;
        received?;
        let total = total.context("the Master sent no data")?;
        ensure!(
            have <= total,
            "{}",
            fusion_i18n::t!(
                "received more than the file's size",
                "se recibió más que el tamaño del archivo"
            )
        );
        Ok(have == total)
    }

    /// Uploads one result file; returns its manifest entry. Tried again
    /// while the Master cannot be reached, for up to [`UPLOAD_PATIENCE`].
    pub async fn upload(&self, job_id: &str, path: &Path, name: String) -> Result<ArtifactEntry> {
        let source = path.to_owned();
        let cache = self.cache.clone();
        // One pass, never following a link: what is hashed is what is sent.
        let (sha256, size, executable, compressed) = tokio::task::spawn_blocking(move || {
            use sha2::Digest;
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::create_dir_all(&cache)?;
            let input = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(nix::libc::O_NOFOLLOW)
                .open(&source)
                .with_context(|| format!("opening {}", source.display()))?;
            let executable = input.metadata()?.permissions().mode() & 0o111 != 0;
            let compressed = tempfile::NamedTempFile::new_in(&cache)?;
            let mut encoder = zstd::stream::write::Encoder::new(compressed.as_file(), 3)?;
            let mut hashing = HashingReader {
                inner: input,
                hasher: sha2::Sha256::new(),
                size: 0,
            };
            std::io::copy(&mut hashing, &mut encoder)?;
            encoder.finish()?;
            let sha256 = fusion_build::compiler::hex(&hashing.hasher.finalize());
            anyhow::Ok((sha256, hashing.size, executable, compressed))
        })
        .await??;
        let deadline = tokio::time::Instant::now() + UPLOAD_PATIENCE;
        loop {
            match self.send(job_id, &sha256, compressed.path()).await {
                Ok(()) => break,
                Err(error) if !is_permanent(&error) && tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(RETRY_WAIT).await;
                }
                Err(error) => return Err(error.context(format!("uploading result {name}"))),
            }
        }
        Ok(ArtifactEntry {
            path: name,
            sha256,
            size,
            executable,
        })
    }

    /// Streams a compressed file to the Master, a chunk at a time.
    async fn send(&self, job_id: &str, sha256: &str, compressed: &Path) -> Result<()> {
        use tokio::io::AsyncReadExt;
        let mut client = self.client()?;
        let mut file = tokio::fs::File::open(compressed).await?;
        let (sender, receiver) = tokio::sync::mpsc::channel(4);
        let (job_id, sha256) = (job_id.to_owned(), sha256.to_owned());
        let reader = tokio::spawn(async move {
            let mut first = true;
            loop {
                let mut data = vec![0u8; artifact::CHUNK_BYTES];
                let read = file.read(&mut data).await?;
                // The first message always goes: it names the file.
                if read == 0 && !first {
                    break;
                }
                data.truncate(read);
                let message = ArtifactUpload {
                    job_id: if first { job_id.clone() } else { String::new() },
                    sha256: if first { sha256.clone() } else { String::new() },
                    data,
                };
                first = false;
                if sender.send(message).await.is_err() || read == 0 {
                    break;
                }
            }
            anyhow::Ok(())
        });
        client
            .put_artifact(tokio_stream::wrappers::ReceiverStream::new(receiver))
            .await?;
        reader.await??;
        Ok(())
    }
}

struct HashingReader<R> {
    inner: R,
    hasher: sha2::Sha256,
    size: u64,
}

impl<R: std::io::Read> std::io::Read for HashingReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        use sha2::Digest;
        let read = self.inner.read(buffer)?;
        self.hasher.update(&buffer[..read]);
        self.size += read as u64;
        Ok(read)
    }
}

/// Marks a cached file as just used (the cache deletes by last use).
fn touch(path: &Path) {
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
}

/// See [`Transfer::trim`]. Returns the files deleted.
fn trim_cache(cache: &Path, limit: Option<u64>, keep: &[String]) -> Vec<String> {
    artifact::remove_stale(cache, KEEP_PARTS, |name| name.ends_with(".zst.part"));
    // Temporary files of an unpack or upload that never finished.
    artifact::remove_stale(cache, Duration::from_secs(3600), |name| {
        name.starts_with(".tmp")
    });
    let Ok(entries) = std::fs::read_dir(cache) else {
        return Vec::new();
    };
    let mut files: Vec<(std::time::SystemTime, u64, String)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let meta = entry.metadata().ok()?;
            (artifact::is_id(&name) && meta.is_file())
                .then(|| Some((meta.modified().ok()?, meta.len(), name)))
                .flatten()
        })
        .collect();
    let mut used: u64 = files.iter().map(|(_, size, _)| size).sum();
    let limit = limit.unwrap_or_else(|| {
        let free = artifact::disk_space(cache).map_or(u64::MAX, |(free, _)| free);
        DEFAULT_CACHE_BYTES.min(free.saturating_add(used) / 10)
    });
    files.sort();
    let mut deleted = Vec::new();
    for (_, size, name) in files {
        if used <= limit {
            break;
        }
        if keep.contains(&name) {
            continue;
        }
        if std::fs::remove_file(cache.join(&name)).is_ok() {
            used -= size;
            deleted.push(name);
        }
    }
    deleted
}

/// Errors that trying again cannot fix.
fn is_permanent(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<tonic::Status>().is_some_and(|status| {
            matches!(
                status.code(),
                tonic::Code::PermissionDenied
                    | tonic::Code::NotFound
                    | tonic::Code::InvalidArgument
                    | tonic::Code::Unauthenticated
            )
        })
    })
}

/// Checks a job's input manifest.
pub fn check_inputs(inputs: &[ArtifactEntry]) -> Result<(), String> {
    artifact::check_manifest(&inputs.iter().map(to_entry).collect::<Vec<_>>())
        .map_err(|error| format!("{error:#}"))
}

fn to_entry(entry: &ArtifactEntry) -> artifact::Entry {
    artifact::Entry {
        path: entry.path.clone(),
        sha256: entry.sha256.clone(),
        size: entry.size,
        executable: entry.executable,
    }
}

/// Puts a job's inputs, read-only, in `work_dir/in`, and creates `out`.
/// `sandboxed`: the job sees `in` only through a read-only mount, so a
/// file there may be the cached one itself (a hard link), not a copy.
pub async fn stage(
    transfer: &Transfer,
    inputs: &[ArtifactEntry],
    work_dir: &Path,
    sandboxed: bool,
) -> Result<()> {
    let input_dir = work_dir.join("in");
    tokio::fs::create_dir_all(&input_dir).await?;
    tokio::fs::create_dir_all(work_dir.join("out")).await?;
    for entry in inputs {
        let cached = transfer.fetch(entry).await?;
        // Checked again here: this path is written on this machine.
        artifact::check_path(&entry.path)?;
        let target = input_dir.join(&entry.path);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        // Linked, nothing is written: many pieces of a batch at once copied
        // GiBs, and the disk's writeback held the Master's database back
        // for seconds. Not an executable one: its mode would change the
        // cached file's. Kept alive by the link if the cache drops it.
        if sandboxed && !entry.executable && tokio::fs::hard_link(&cached, &target).await.is_ok() {
            continue;
        }
        artifact::ensure_room(work_dir, entry.size)
            .with_context(|| format!("copying {}", entry.path))?;
        // A copy: outside a sandbox the job runs as this user and could
        // change a shared file.
        if tokio::fs::copy(&cached, &target).await.is_err() {
            // Another job's trim may have just deleted it: once more.
            let cached = transfer.fetch(entry).await?;
            tokio::fs::copy(&cached, &target).await?;
        }
        let mode = if entry.executable { 0o555 } else { 0o444 };
        tokio::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode)).await?;
    }
    transfer
        .trim(inputs.iter().map(|entry| entry.sha256.clone()).collect())
        .await;
    Ok(())
}

/// The files a job left in `work_dir/out`, uploaded to the Master.
/// `expected`: how many they must be, checked before sending any.
pub async fn collect(
    transfer: &Transfer,
    job_id: &str,
    work_dir: &Path,
    sent: &Sent,
    expected: Option<u64>,
) -> Result<Vec<ArtifactEntry>> {
    let out = work_dir.join("out");
    let found = tokio::task::spawn_blocking(move || list_results(&out)).await??;
    if let Some(expected) = expected.filter(|expected| *expected != found.len() as u64) {
        bail!(fusion_build::sheet::Refused::new(
            "F13",
            fusion_i18n::t!(
                "it left {} file(s) and its sheet says {expected}",
                "ha dejado {} archivo(s), y su ficha dice {expected}",
                found.len()
            )
        ));
    }
    let mut entries = Vec::new();
    for (name, path) in found {
        let early = sent.lock().expect("sent results").remove(&name);
        entries.push(
            match early
                .filter(|(was, at, _)| stamp(&path) == Some(*was) && at.elapsed() < REUSE_SENT)
            {
                Some((_, _, entry)) => entry,
                None => transfer.upload(job_id, &path, name).await?,
            },
        );
    }
    check_inputs(&entries).map_err(anyhow::Error::msg)?;
    Ok(entries)
}

/// Sends, while the job runs, each result that stayed the same for a
/// scan, so at its end only the last ones are left (a render's frames).
/// Runs until aborted; what fails here is sent again by [`collect`].
pub async fn send_early(transfer: Arc<Transfer>, job_id: String, work_dir: PathBuf, sent: Sent) {
    let out = work_dir.join("out");
    let mut seen: HashMap<String, Stamp> = HashMap::new();
    loop {
        tokio::time::sleep(EARLY_SCAN).await;
        let dir = out.clone();
        let Ok(Ok(found)) = tokio::task::spawn_blocking(move || list_results(&dir)).await else {
            continue;
        };
        let mut now = HashMap::new();
        for (name, path) in found {
            let Some(before) = stamp(&path) else { continue };
            let steady = seen.get(&name) == Some(&before);
            now.insert(name.clone(), before);
            let done = sent
                .lock()
                .expect("sent results")
                .get(&name)
                .is_some_and(|(was, _, _)| *was == before);
            if !steady || done {
                continue;
            }
            let Ok(entry) = transfer.upload(&job_id, &path, name.clone()).await else {
                continue;
            };
            // Changed while it was read: sent again later.
            if stamp(&path) == Some(before) {
                sent.lock()
                    .expect("sent results")
                    .insert(name, (before, tokio::time::Instant::now(), entry));
            }
        }
        seen = now;
    }
}

/// Regular files under `out`, with their paths relative to it. A link or
/// any other kind of file is refused: only what the job wrote counts.
fn list_results(out: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut found = Vec::new();
    // out/ itself replaced by a link would make the Worker's own files
    // (outside a sandbox) look like results.
    match std::fs::symlink_metadata(out) {
        Ok(meta) if !meta.file_type().is_dir() => {
            bail!(fusion_i18n::t!(
                "out is not a folder (links are not allowed)",
                "out no es una carpeta (no se admiten enlaces)"
            ))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(found),
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    let mut total = 0u64;
    let mut pending = vec![out.to_owned()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            let name = path
                .strip_prefix(out)?
                .to_str()
                .with_context(|| {
                    fusion_i18n::t!(
                        "a result's name is not valid UTF-8",
                        "el nombre de un resultado no es UTF-8 válido"
                    )
                })?
                .to_owned();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                artifact::check_path(&name)?;
                total += entry.metadata()?.len();
                ensure!(
                    found.len() < artifact::MAX_FILES,
                    "{}",
                    fusion_i18n::t!(
                        "too many result files (at most {})",
                        "demasiados archivos de resultado (como mucho {})",
                        artifact::MAX_FILES
                    )
                );
                ensure!(
                    total <= artifact::MAX_JOB_BYTES,
                    "{}",
                    fusion_i18n::t!(
                        "the results are too large (at most {} bytes)",
                        "los resultados son demasiado grandes (como mucho {} bytes)",
                        artifact::MAX_JOB_BYTES
                    )
                );
                found.push((name, path));
            } else {
                bail!(fusion_i18n::t!(
                    "result {name} is not a regular file (links are not allowed)",
                    "el resultado {name} no es un archivo normal (no se admiten enlaces)"
                ));
            }
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_regular_files_only() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let out = dir.path().join("out");
        std::fs::create_dir_all(out.join("frames"))?;
        std::fs::write(out.join("frames/0001.png"), b"png")?;
        std::fs::write(out.join("log.txt"), b"ok")?;
        let names: Vec<String> = list_results(&out)?
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, ["frames/0001.png", "log.txt"]);

        // A link to a file outside (here the Worker's own files) is refused.
        std::os::unix::fs::symlink("/etc/hostname", out.join("stolen"))?;
        assert!(list_results(&out).is_err());
        // And so is out/ itself as a link to another folder.
        let swapped = dir.path().join("swapped");
        std::os::unix::fs::symlink("/etc", &swapped)?;
        assert!(list_results(&swapped).is_err());
        // No out/ at all: no results.
        assert!(list_results(&dir.path().join("none"))?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_result_sent_while_the_job_ran_is_not_sent_again() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let out = dir.path().join("out");
        std::fs::create_dir_all(&out)?;
        let frame = out.join("0001.png");
        std::fs::write(&frame, b"png")?;
        let entry = ArtifactEntry {
            path: "0001.png".to_owned(),
            sha256: "a".repeat(64),
            size: 3,
            executable: false,
        };
        let sent = Sent::default();
        let was = stamp(&frame).context("stamp")?;
        sent.lock().unwrap().insert(
            "0001.png".to_owned(),
            (was, tokio::time::Instant::now(), entry.clone()),
        );
        // No Master at all: only the entry sent before can make this pass.
        let transfer = Transfer::new(dir.path().join("cache"), None);
        let entries = collect(&transfer, "job", dir.path(), &sent, Some(1)).await?;
        assert_eq!(entries, [entry]);
        // Written again after it was sent: its stamp no longer matches.
        std::thread::sleep(Duration::from_millis(10));
        std::fs::write(&frame, b"png2")?;
        assert_ne!(stamp(&frame), Some(was));
        Ok(())
    }

    /// F13: said before anything is sent (there is no Master here).
    #[tokio::test]
    async fn missing_or_extra_files_fail_a_sheet_s_job() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let out = dir.path().join("out");
        std::fs::create_dir_all(&out)?;
        let transfer = Transfer::new(dir.path().join("cache"), None);
        let sent = Sent::default();
        let refused = |result: Result<Vec<ArtifactEntry>>| {
            let error = result.expect_err("refused");
            let refused = error.downcast_ref::<fusion_build::sheet::Refused>();
            refused.map(|refused| refused.code)
        };
        // A type without a sheet may leave nothing.
        assert_eq!(
            collect(&transfer, "job", dir.path(), &sent, None).await?,
            []
        );
        let none = collect(&transfer, "job", dir.path(), &sent, Some(1)).await;
        assert_eq!(refused(none), Some("F13"));
        std::fs::write(out.join("a"), b"a")?;
        std::fs::write(out.join("b"), b"b")?;
        let two = collect(&transfer, "job", dir.path(), &sent, Some(1)).await;
        assert_eq!(refused(two), Some("F13"));
        Ok(())
    }

    #[tokio::test]
    async fn a_sandboxed_job_gets_the_cached_input_itself_others_a_copy() -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir()?;
        let cache = dir.path().join("cache");
        std::fs::create_dir_all(&cache)?;
        let cached = cache.join("b".repeat(64));
        std::fs::write(&cached, b"data")?;
        let entry = ArtifactEntry {
            path: "data".to_owned(),
            sha256: "b".repeat(64),
            size: 4,
            executable: false,
        };
        // Already cached: no Master needed.
        let transfer = Transfer::new(cache, None);
        let inode = std::fs::metadata(&cached)?.ino();
        for (job, sandboxed) in [("boxed", true), ("plain", false)] {
            let work = dir.path().join(job);
            stage(&transfer, std::slice::from_ref(&entry), &work, sandboxed).await?;
            let staged = work.join("in/data");
            assert_eq!(std::fs::read(&staged)?, b"data");
            assert_eq!(std::fs::metadata(&staged)?.ino() == inode, sandboxed);
        }
        Ok(())
    }

    #[test]
    fn the_cache_deletes_what_was_used_longest_ago_first() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ids: Vec<String> = ["1", "2", "3", "4"].iter().map(|c| c.repeat(64)).collect();
        let now = std::time::SystemTime::now();
        for (age, id) in ids.iter().enumerate() {
            let path = dir.path().join(id);
            std::fs::write(&path, [0u8; 100])?;
            // ids[0] used last, ids[3] longest ago.
            let file = std::fs::File::options().write(true).open(&path)?;
            file.set_modified(now - Duration::from_secs(60 * (age as u64 + 1)))?;
        }
        let part = dir.path().join(format!("{}.zst.part", "5".repeat(64)));
        std::fs::write(&part, b"cut")?;
        let file = std::fs::File::options().write(true).open(&part)?;
        file.set_modified(now - KEEP_PARTS - Duration::from_secs(60))?;
        // Room for two: the two oldest go, except one the job needs.
        let deleted = trim_cache(dir.path(), Some(200), &[ids[3].clone()]);
        assert_eq!(deleted, [ids[2].clone(), ids[1].clone()]);
        assert!(dir.path().join(&ids[0]).exists() && dir.path().join(&ids[3]).exists());
        assert!(!part.exists(), "an old leftover stays");
        Ok(())
    }
}
