//! The files of jobs: what they take, what they give back, and their cleaning.

use super::*;

/// Job files are kept this long after their job ends (Alfa 1a).
pub const KEEP_FILES: Duration = Duration::from_secs(7 * 86_400);

/// Every hour: [`clean_files`].
pub async fn clean_files_hourly(data_dir: PathBuf) {
    let mut tick = tokio::time::interval(Duration::from_secs(3600));
    loop {
        tick.tick().await;
        let dir = data_dir.clone();
        match tokio::task::spawn_blocking(move || clean_files(&dir)).await {
            Ok(Ok(0)) => {}
            Ok(Ok(count)) => println!(
                "{}",
                t!(
                    "Deleted {count} job file(s) no job needs any more.",
                    "Borrados {count} archivo(s) de trabajos que ya no necesita ningún trabajo."
                )
            ),
            Ok(Err(error)) => eprintln!(
                "{}",
                t!(
                    "WARNING: cleaning job files failed: {error:#}",
                    "AVISO: falló la limpieza de archivos de trabajos: {error:#}"
                )
            ),
            Err(_) => {}
        }
    }
}

/// Deletes from the store the files no job needs: not used by a job that
/// waits, runs or ended less than [`KEEP_FILES`] ago; a batch's pieces
/// count from the end of its last one. Also leftovers of
/// cut uploads. A file stored in the last hour stays (its job may be
/// being created). Returns how many files it deleted.
pub(crate) fn clean_files(data_dir: &Path) -> Result<usize> {
    let store = artifact_store(data_dir);
    let young = Duration::from_secs(3600);
    artifact::remove_stale(store.dir(), young, |name| {
        name.starts_with("upload-") || name.starts_with(".tmp")
    });
    if !store.dir().is_dir() {
        return Ok(0);
    }
    let connection = open_database(data_dir)?;
    let cutoff = now_unix_ms()? - i64::try_from(KEEP_FILES.as_millis()).unwrap_or(i64::MAX);
    let mut needed = std::collections::HashSet::new();
    // Predictive Compute 1a: a result nobody used for as long is dropped;
    // the others keep their files. Disputes stay, without files.
    connection.execute(
        "DELETE FROM results WHERE state != 'disputed' AND used_ms < ?1",
        [cutoff],
    )?;
    let mut kept =
        connection.prepare("SELECT outputs_json FROM results WHERE state != 'disputed'")?;
    for json in kept.query_map([], |row| row.get::<_, String>(0))? {
        let entries: Vec<artifact::Entry> =
            serde_json::from_str(&json?).context("stored results")?;
        needed.extend(entries.into_iter().map(|entry| entry.sha256));
    }
    drop(kept);
    let mut statement = connection.prepare(
        "SELECT inputs_json, outputs_json FROM jobs
         WHERE (inputs_json IS NOT NULL OR outputs_json IS NOT NULL)
           AND (finished_ms IS NULL OR finished_ms >= ?1 OR state IN ('queued', 'dispatched', 'running')
                OR batch_id IN (
                    SELECT batch_id FROM jobs WHERE batch_id IS NOT NULL
                       AND (finished_ms IS NULL OR finished_ms >= ?1
                            OR state IN ('queued', 'dispatched', 'running'))))",
    )?;
    let rows = statement.query_map([cutoff], |row| {
        Ok((
            row.get::<_, Option<String>>(0)?,
            row.get::<_, Option<String>>(1)?,
        ))
    })?;
    for row in rows {
        let (inputs, outputs) = row?;
        for json in [inputs, outputs].into_iter().flatten() {
            let entries: Vec<artifact::Entry> = serde_json::from_str(&json).with_context(|| {
                fusion_i18n::t!("stored job files", "archivos guardados del trabajo")
            })?;
            needed.extend(entries.into_iter().map(|entry| entry.sha256));
        }
    }
    store.remove_unneeded(young, |id| needed.contains(id))
}

/// Where the Master keeps job files (Alfa 1a).
pub fn artifact_store(data_dir: &Path) -> artifact::Store {
    artifact::Store::new(data_dir.join("artifacts"))
}

/// Copies a job's input files into the store; returns their manifest. Never
/// inside a transaction: it can take many seconds.
pub(crate) fn store_inputs(
    data_dir: &Path,
    files: &[(PathBuf, String)],
) -> Result<Vec<artifact::Entry>> {
    // Names, sizes and count first: nothing is copied for a job that is
    // refused anyway.
    let mut planned = Vec::new();
    for (source, path) in files {
        let metadata =
            fs::metadata(source).with_context(|| format!("--file {}", source.display()))?;
        if !metadata.is_file() {
            bail!(fusion_i18n::t!(
                "--file {}: not a regular file",
                "--file {}: no es un archivo normal",
                source.display()
            ));
        }
        planned.push(artifact::Entry {
            path: path.clone(),
            sha256: "0".repeat(64),
            size: metadata.len(),
            executable: false,
        });
    }
    artifact::check_manifest(&planned).context("--file")?;
    let store = artifact_store(data_dir);
    artifact::ensure_room(store.dir(), planned.iter().map(|entry| entry.size).sum())
        .context("--file")?;
    let mut entries = Vec::new();
    for (source, path) in files {
        let metadata =
            fs::metadata(source).with_context(|| format!("--file {}", source.display()))?;
        let (sha256, size) = store
            .add_file(source)
            .with_context(|| format!("--file {}", source.display()))?;
        entries.push(artifact::Entry {
            path: path.clone(),
            sha256,
            size,
            executable: metadata.permissions().mode() & 0o111 != 0,
        });
    }
    artifact::check_manifest(&entries).context("--file")?;
    Ok(entries)
}

/// `--file PATH` or `PATH=NAME`: the file and its path in the job's in/.
pub fn file_argument(argument: &str) -> (PathBuf, String) {
    // A file whose own name has `=` in it is taken whole.
    let whole = Path::new(argument).exists();
    match argument.rsplit_once('=').filter(|_| !whole) {
        Some((source, name)) if !source.is_empty() => (PathBuf::from(source), name.to_owned()),
        _ => {
            let source = PathBuf::from(argument);
            let name = source
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            (source, name)
        }
    }
}

pub(crate) fn manifest(
    connection: &Connection,
    job_id: &str,
    column: &str,
) -> Result<Vec<artifact::Entry>> {
    let json: Option<String> = connection.query_row(
        &format!("SELECT {column} FROM jobs WHERE job_id = ?1"),
        [job_id],
        |row| row.get(0),
    )?;
    Ok(match json {
        Some(json) => serde_json::from_str(&json).with_context(|| {
            fusion_i18n::t!("stored job files", "archivos guardados del trabajo")
        })?,
        None => Vec::new(),
    })
}

/// `fusion job fetch`: a finished job's results into `dir`.
pub fn fetch_outputs(data_dir: &Path, job: &str, dir: Option<PathBuf>) -> Result<()> {
    let connection = open_database(data_dir)?;
    let job_id = resolve_job_id(&connection, job)?;
    let state: String = connection.query_row(
        "SELECT state FROM jobs WHERE job_id = ?1",
        [&job_id],
        |row| row.get(0),
    )?;
    if state != "completed" {
        let state = state_name(&state);
        bail!(
            "{}",
            t!(
                "job {job_id} is {state}: only a completed job has results",
                "el trabajo {job_id} está {state}: solo uno terminado tiene resultados"
            )
        );
    }
    let outputs = manifest(&connection, &job_id, "outputs_json")?;
    artifact::check_manifest(&outputs)?;
    let dir = dir.unwrap_or_else(|| PathBuf::from(&job_id));
    write_outputs(data_dir, &outputs, &dir)
}

pub(crate) fn results_deleted() -> String {
    let days = KEEP_FILES.as_secs() / 86_400;
    t!(
        "the results were deleted: job files are kept {days} days after the job ends",
        "los resultados se borraron: los archivos se guardan {days} días después de terminar el trabajo"
    )
}

/// Writes result files from the store into `dir`. The limits of a job are
/// checked by the caller: a batch may leave more.
pub(crate) fn write_outputs(
    data_dir: &Path,
    outputs: &[artifact::Entry],
    dir: &Path,
) -> Result<()> {
    // Checked again here: these paths are written on this machine.
    artifact::check_paths(outputs)?;
    let store = artifact_store(data_dir);
    if outputs
        .iter()
        .any(|entry| store.path(&entry.sha256).is_none())
    {
        bail!("{}", results_deleted());
    }
    // Without the owner's reserve: the owner is who asks for them.
    let needed = outputs
        .iter()
        .fold(0u64, |total, entry| total.saturating_add(entry.size));
    if let Some((free, _)) = artifact::disk_space(artifact::nearest(dir)) {
        if free < needed {
            let (needed, free) = (format_bytes(needed), format_bytes(free));
            bail!(t!(
                "not enough disk for the results: {needed} needed, {free} free. Nothing was copied",
                "no hay sitio en el disco para los resultados: hacen falta {needed} y quedan {free}. No se ha copiado nada"
            ));
        }
    }
    // All of them before the first is written: a damaged one must not leave
    // a folder that looks like the results.
    for entry in outputs {
        store
            .check(&entry.sha256)
            .with_context(|| entry.path.clone())?;
    }
    extract_all(&store, outputs, dir)?;
    let (count, folder) = (outputs.len(), dir.display());
    println!(
        "{}",
        t!(
            "{count} result file(s) in {folder}",
            "{count} archivo(s) de resultado en {folder}"
        )
    );
    Ok(())
}

/// Writes files from the store into `dir`. Their paths must be checked
/// already (`check_manifest`).
pub(crate) fn extract_all<'a>(
    store: &artifact::Store,
    files: impl IntoIterator<Item = &'a artifact::Entry>,
    dir: &Path,
) -> Result<()> {
    for entry in files {
        let target = dir.join(&entry.path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        store
            .extract(&entry.sha256, &target)
            .with_context(|| entry.path.clone())?;
        if entry.executable {
            fs::set_permissions(&target, fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

pub(crate) fn to_proto(entry: artifact::Entry) -> ArtifactEntry {
    ArtifactEntry {
        path: entry.path,
        sha256: entry.sha256,
        size: entry.size,
        executable: entry.executable,
    }
}

pub(super) fn from_proto(entry: &ArtifactEntry) -> artifact::Entry {
    artifact::Entry {
        path: entry.path.clone(),
        sha256: entry.sha256.clone(),
        size: entry.size,
        executable: entry.executable,
    }
}
