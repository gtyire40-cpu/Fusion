//! Two jobs of the running Master that keep the cluster going:
//!
//! - **S2, copies elsewhere:** once a day it sends one Worker (chosen with
//!   `fusion master offsite enable`) an encrypted copy of its database and
//!   its CA. Only the owner's recovery key opens it; the Worker cannot.
//! - **D4, updates:** `fusion master update-workers` asks for a program; the
//!   Master signs it with its CA key and gives it to the Workers one by one
//!   (drain, update, wait for it to come back, undrain), stopping at the
//!   first that fails.

use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use fusion_i18n::t;
use fusion_proto::v1::{
    ArtifactEntry, KeepBackup, MasterJobCommand, SelfUpdate, master_job_command::Command,
};
use serde::{Deserialize, Serialize};

use crate::{build::UnitHub, jobs::ConnectedWorkers, now_unix_ms, open_database};

const OFFSITE_KEY: &str = "offsite-key";
const OFFSITE_STATE: &str = "offsite.json";
/// How often a copy goes, and how long to wait for a Worker's answer
/// before sending again.
const OFFSITE_EVERY_MS: i64 = 24 * 3600 * 1000;
const OFFSITE_RETRY_MS: i64 = 3600 * 1000;
/// What a copy holds, besides the database.
const CA_FILES: [&str; 2] = ["ca.pem", "ca-key.pem"];
const DATABASE: &str = "fusion.sqlite3";

const UPDATE_REQUEST: &str = "update-request.json";
/// Its presence turns the updates from GitHub on (`fusion master auto-update on`).
const AUTO_UPDATE: &str = "auto-update";
const AUTO_STATUS: &str = "auto-update.json";
/// Where the releases are. `FUSION_RELEASES_URL` replaces it (tests).
const RELEASES: &str = "https://api.github.com/repos/gtyire40-cpu/Fusion/releases/latest";
/// Rounds of 2 s: the first look 2 minutes after starting, then every 3 hours.
const AUTO_FIRST: u64 = 60;
const AUTO_EVERY: u64 = 5400;
/// Rounds of 2 s: Workers behind this Master are looked for 90 s after it
/// starts (they reconnect) and then every 5 minutes.
const BEHIND_FIRST: u64 = 45;
const BEHIND_EVERY: u64 = 150;
const UPDATE_STATUS: &str = "update-status.json";
/// How long a drained Worker may take to finish its jobs, and to come back
/// with the new program.
const DRAIN_PATIENCE: Duration = Duration::from_secs(3600);
const RETURN_PATIENCE: Duration = Duration::from_secs(180);

#[derive(Default, Serialize, Deserialize)]
struct Offsite {
    node_id: String,
    node_name: String,
    last_sent_ms: i64,
    last_kept_ms: i64,
    last_kept_sha256: String,
}

fn read_json<T: for<'a> Deserialize<'a>>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, serde_json::to_vec_pretty(value)?)?;
    fs::rename(&temporary, path)?;
    Ok(())
}

fn offsite_key(data_dir: &Path) -> Result<[u8; 32]> {
    let text = fs::read_to_string(data_dir.join(OFFSITE_KEY))
        .with_context(|| fusion_i18n::t!("reading the copy key", "leyendo la clave de la copia"))?;
    fusion_network::seal::parse_key(&text)
}

/// `fusion master offsite enable NODE`: copies go to NODE from now on.
/// Makes the recovery key the first time and shows it.
pub fn offsite_enable(data_dir: &Path, node: &str) -> Result<()> {
    let connection = open_database(data_dir)?;
    let (node_id, node_name) = crate::jobs::resolve_node(&connection, node)?;
    let key_path = data_dir.join(OFFSITE_KEY);
    let new_key = !key_path.is_file();
    if new_key {
        let key = fusion_network::seal::new_key()?;
        fs::write(&key_path, fusion_network::seal::key_text(&key))?;
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600))?;
    }
    let mut state: Offsite = read_json(&data_dir.join(OFFSITE_STATE)).unwrap_or_default();
    if state.node_id != node_id {
        state = Offsite::default();
    }
    state.node_id = node_id;
    state.node_name = node_name.clone();
    write_json(&data_dir.join(OFFSITE_STATE), &state)?;
    println!(
        "{}",
        t!(
            "Copies of this Master go to {node_name} once a day (the first within a minute, if it is connected).",
            "Las copias de este Master van a {node_name} una vez al día (la primera en un minuto, si está conectado)."
        )
    );
    if new_key {
        println!();
        offsite_show_key(data_dir)?;
    }
    Ok(())
}

/// `fusion master offsite key`.
pub fn offsite_show_key(data_dir: &Path) -> Result<()> {
    let key = fs::read_to_string(data_dir.join(OFFSITE_KEY)).map_err(|_| {
        anyhow::anyhow!(t!(
            "copies are not enabled: fusion master offsite enable <Worker>",
            "las copias no están activadas: fusion master offsite enable <Worker>"
        ))
    })?;
    println!(
        "{}",
        t!(
            "Recovery key (write it down somewhere that is not this machine, e.g. a password manager):",
            "Clave de recuperación (apúntala fuera de este equipo, por ejemplo en un gestor de contraseñas):"
        )
    );
    println!("\n    {}\n", key.trim());
    println!(
        "{}",
        t!(
            "Without it the copies cannot be opened, by anyone. If this machine breaks, the key on it is lost too.",
            "Sin ella nadie puede abrir las copias. Si este equipo se estropea, la clave que guarda se pierde con él."
        )
    );
    Ok(())
}

/// `fusion master offsite disable`: no more copies (the kept ones stay).
pub fn offsite_disable(data_dir: &Path) -> Result<()> {
    match fs::remove_file(data_dir.join(OFFSITE_STATE)) {
        Ok(()) => println!(
            "{}",
            t!(
                "No more copies are sent. The Worker keeps the ones it has; the recovery key stays the same.",
                "Ya no se envían copias. El Worker conserva las que tiene; la clave de recuperación no cambia."
            )
        ),
        Err(_) => println!(
            "{}",
            t!(
                "Copies were not enabled.",
                "Las copias no estaban activadas."
            )
        ),
    }
    Ok(())
}

/// `fusion master offsite status`.
pub fn offsite_status(data_dir: &Path) -> Result<()> {
    let Some(state) = read_json::<Offsite>(&data_dir.join(OFFSITE_STATE)) else {
        println!(
            "{}",
            t!(
                "Copies are not enabled: fusion master offsite enable <Worker>",
                "Las copias no están activadas: fusion master offsite enable <Worker>"
            )
        );
        return Ok(());
    };
    let ago = |ms: i64| -> String {
        if ms == 0 {
            return t!("never", "nunca");
        }
        let minutes = (now_unix_ms().unwrap_or(ms) - ms).max(0) / 60_000;
        if minutes < 120 {
            t!("{minutes} min ago", "hace {minutes} min")
        } else {
            t!("{} h ago", "hace {} h", minutes / 60)
        }
    };
    println!(
        "{}",
        t!("Copies go to: {}", "Las copias van a: {}", state.node_name)
    );
    println!(
        "{}",
        t!(
            "Last sent: {}",
            "Última enviada: {}",
            ago(state.last_sent_ms)
        )
    );
    println!(
        "{}",
        t!(
            "Last kept by the Worker: {}",
            "Última guardada por el Worker: {}",
            ago(state.last_kept_ms)
        )
    );
    Ok(())
}

/// The plain contents of a copy: each file as name, size and bytes.
fn bundle(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in files {
        out.extend_from_slice(&u16::try_from(name.len()).unwrap_or(u16::MAX).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&(data.len() as u64).to_be_bytes());
        out.extend_from_slice(data);
    }
    out
}

fn unbundle(mut data: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    let mut files = Vec::new();
    let take = |data: &mut &[u8], n: usize| -> Result<Vec<u8>> {
        ensure!(
            data.len() >= n,
            "{}",
            fusion_i18n::t!("the copy is cut short", "la copia está cortada")
        );
        let (head, rest) = data.split_at(n);
        *data = rest;
        Ok(head.to_vec())
    };
    while !data.is_empty() {
        let name_len = u16::from_be_bytes(take(&mut data, 2)?.try_into().expect("2 bytes"));
        let name = String::from_utf8(take(&mut data, usize::from(name_len))?)?;
        let size = u64::from_be_bytes(take(&mut data, 8)?.try_into().expect("8 bytes"));
        files.push((name, take(&mut data, usize::try_from(size)?)?));
    }
    Ok(files)
}

/// A sealed copy of the Master: its database (a consistent hot copy) and
/// its CA, compressed and encrypted with the copy key.
fn make_copy(data_dir: &Path, key: &[u8; 32]) -> Result<Vec<u8>> {
    let temporary = tempfile::tempdir_in(data_dir)?;
    let database = temporary.path().join(DATABASE);
    crate::backup::copy_to(data_dir, &database)?;
    let mut files = vec![(DATABASE.to_owned(), fs::read(&database)?)];
    for name in CA_FILES {
        files.push((name.to_owned(), fs::read(data_dir.join(name))?));
    }
    let compressed = zstd::encode_all(bundle(&files).as_slice(), 3)?;
    fusion_network::seal::seal(key, &compressed)
}

/// `fusion master offsite restore COPY --key KEY`: puts the database and
/// the CA of a copy in `data_dir`, keeping what they replace.
pub fn offsite_restore(data_dir: &Path, copy: &Path, key: &str) -> Result<()> {
    let key = fusion_network::seal::parse_key(key)?;
    let sealed = fs::read(copy).with_context(|| format!("reading {}", copy.display()))?;
    let compressed = fusion_network::seal::open(&key, &sealed)?;
    let mut plain = Vec::new();
    zstd::stream::read::Decoder::new(compressed.as_slice())?.read_to_end(&mut plain)?;
    let files = unbundle(&plain)?;
    let file = |name: &str| {
        files
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, data)| data)
            .with_context(|| format!("the copy has no {name}"))
    };
    fs::create_dir_all(data_dir)?;
    let database = data_dir.join("restored-from-offsite.sqlite3");
    fs::write(&database, file(DATABASE)?)?;
    // Checks it and refuses while a Master runs here, before the CA is touched.
    let kept = crate::backup::restore(data_dir, &database);
    for end in ["", "-shm", "-wal"] {
        let _ = fs::remove_file(format!("{}{end}", database.display()));
    }
    kept?;
    let stamp = now_unix_ms()?;
    for name in CA_FILES {
        let target = data_dir.join(name);
        let data = file(name)?;
        if target.is_file() && fs::read(&target)? != *data {
            fs::rename(
                &target,
                data_dir.join(format!("{name}.before-restore-{stamp}")),
            )?;
        }
        let mode = if name == "ca-key.pem" { 0o600 } else { 0o644 };
        // Made with its mode, so the CA key is never readable by others.
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&target)?
            .write_all(data)?;
        fs::set_permissions(&target, fs::Permissions::from_mode(mode))?;
    }
    println!(
        "{}",
        t!(
            "Restored the database and the CA in {}. Start the Master: its Workers connect to it as before.",
            "Restaurados la base de datos y la CA en {}. Arranca el Master: sus Workers se conectan como antes.",
            data_dir.display()
        )
    );
    Ok(())
}

/// Offers `file` (in the store) to `node_id` and sends it `command`.
async fn give(
    hub: &UnitHub,
    workers: &ConnectedWorkers,
    node_id: &str,
    sha256: &str,
    command: Command,
) -> Result<()> {
    let (_, sender) = workers
        .sender(node_id)
        .with_context(|| t!("{node_id} is not connected", "{node_id} no está conectado"))?;
    hub.offer(node_id, sha256);
    sender
        .send(Ok(MasterJobCommand {
            command: Some(command),
        }))
        .await
        .map_err(|_| {
            anyhow::anyhow!(fusion_i18n::t!(
                "the job channel closed",
                "el canal de trabajos se cerró"
            ))
        })
}

/// Runs in the Master: copies elsewhere and updates, checked often.
pub async fn run(data_dir: PathBuf, hub: Arc<UnitHub>, workers: ConnectedWorkers) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    let mut rounds = 0u64;
    // Workers already given this Master's program: one try each.
    let mut tried = HashSet::new();
    loop {
        tick.tick().await;
        rounds += 1;
        if rounds % 30 == 1 {
            if let Err(error) = offsite_round(&data_dir, &hub, &workers).await {
                eprintln!(
                    "{}",
                    t!(
                        "Copy elsewhere: {error:#}",
                        "Copia en otro equipo: {error:#}"
                    )
                );
            }
        }
        if rounds % AUTO_EVERY == AUTO_FIRST && data_dir.join(AUTO_UPDATE).is_file() {
            let dir = data_dir.clone();
            let result = tokio::task::spawn_blocking(move || check_release(&dir)).await;
            let text = match result {
                Ok(Ok(text)) => text,
                Ok(Err(error)) => said(format!("failed: {error:#}"), format!("falló: {error:#}")),
                Err(_) => said("stopped".to_owned(), "parada".to_owned()),
            };
            let shown = if fusion_i18n::is_es() {
                &text.es
            } else {
                &text.en
            };
            println!(
                "{}",
                t!(
                    "Updates from GitHub: {shown}",
                    "Actualizaciones de GitHub: {shown}"
                )
            );
            let _ = write_json(
                &data_dir.join(AUTO_STATUS),
                &AutoStatus {
                    checked_ms: now_unix_ms().unwrap_or(0),
                    result: text.en,
                    result_es: text.es,
                },
            );
        }
        if rounds % BEHIND_EVERY == BEHIND_FIRST
            && data_dir.join(AUTO_UPDATE).is_file()
            && !data_dir.join(UPDATE_REQUEST).exists()
        {
            match behind(&data_dir, &hub, &workers, &mut tried) {
                Ok(nodes) if nodes.is_empty() => {}
                Ok(nodes) => {
                    let dir = data_dir.clone();
                    let asked = tokio::task::spawn_blocking(move || {
                        request_update(&dir, &std::env::current_exe()?, nodes)
                    })
                    .await;
                    if let Ok(Err(error)) = asked {
                        eprintln!(
                            "{}",
                            t!(
                                "Updating the Workers: {error:#}",
                                "Actualizando los Workers: {error:#}"
                            )
                        );
                    }
                }
                Err(error) => eprintln!(
                    "{}",
                    t!(
                        "Updating the Workers: {error:#}",
                        "Actualizando los Workers: {error:#}"
                    )
                ),
            }
        }
        if data_dir.join(UPDATE_REQUEST).is_file() {
            if let Err(error) = update_round(&data_dir, &hub, &workers).await {
                status(
                    &data_dir,
                    "",
                    &t!("Stopped: {error:#}", "Parado: {error:#}"),
                    Some(false),
                );
            }
        }
    }
}

async fn offsite_round(data_dir: &Path, hub: &UnitHub, workers: &ConnectedWorkers) -> Result<()> {
    let path = data_dir.join(OFFSITE_STATE);
    let Some(mut state) = read_json::<Offsite>(&path) else {
        return Ok(());
    };
    let now = now_unix_ms()?;
    if let Some(sha256) = hub.take_backup_kept(&state.node_id) {
        state.last_kept_ms = now;
        state.last_kept_sha256 = sha256;
        write_json(&path, &state)?;
        println!(
            "{}",
            t!("Copy kept by {}.", "Copia guardada en {}.", state.node_name)
        );
    }
    let due = now - state.last_kept_ms >= OFFSITE_EVERY_MS
        && now - state.last_sent_ms >= OFFSITE_RETRY_MS;
    let able = hub
        .features(&state.node_id)
        .and_then(|features| features.jobs)
        .is_some_and(|jobs| jobs.keeps_backups);
    if !due || !able || workers.sender(&state.node_id).is_none() {
        return Ok(());
    }
    let key = offsite_key(data_dir)?;
    let dir = data_dir.to_owned();
    let sealed = tokio::task::spawn_blocking(move || -> Result<(String, u64)> {
        let sealed = make_copy(&dir, &key)?;
        let file = tempfile::NamedTempFile::new_in(&dir)?;
        fs::write(file.path(), &sealed)?;
        crate::jobs::artifact_store(&dir).add_file(file.path())
    })
    .await??;
    let (sha256, size) = sealed;
    let name = format!("fusion-master-{now}.s2");
    let command = Command::KeepBackup(KeepBackup {
        file: Some(ArtifactEntry {
            path: name,
            sha256: sha256.clone(),
            size,
            executable: false,
        }),
    });
    give(hub, workers, &state.node_id, &sha256, command).await?;
    state.last_sent_ms = now;
    write_json(&path, &state)?;
    Ok(())
}

/// What `fusion master update-workers` asks the running Master.
#[derive(Serialize, Deserialize)]
struct UpdateRequest {
    sha256: String,
    size: u64,
    signature: String,
    version: String,
    /// Node IDs or names; empty: every paired Worker.
    nodes: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct UpdateStatus {
    lines: Vec<String>,
    /// Set when the round ended: whether every Worker is up to date.
    finished: Option<bool>,
}

fn status(data_dir: &Path, node: &str, text: &str, finished: Option<bool>) {
    let path = data_dir.join(UPDATE_STATUS);
    let mut current: UpdateStatus = read_json(&path).unwrap_or_default();
    let line = if node.is_empty() {
        text.to_owned()
    } else {
        format!("{node}: {text}")
    };
    println!("{}", t!("Update: {line}", "Actualización: {line}"));
    current.lines.push(line);
    current.finished = finished;
    let _ = write_json(&path, &current);
}

#[derive(Serialize, Deserialize)]
struct AutoStatus {
    checked_ms: i64,
    /// In English; `result_es` in Spanish: the reader picks its own
    /// language, not the Master's (empty in files from before 0.1.5).
    result: String,
    #[serde(default)]
    result_es: String,
}

/// A result of one look at GitHub, in both languages.
struct Said {
    en: String,
    es: String,
}

fn said(en: String, es: String) -> Said {
    Said { en, es }
}

/// `fusion master auto-update [on|off]`: without a word, how it is.
pub fn auto_update(data_dir: &Path, turn: Option<bool>) -> Result<()> {
    let flag = data_dir.join(AUTO_UPDATE);
    match turn {
        Some(true) => {
            fs::create_dir_all(data_dir)?;
            fs::write(&flag, "")?;
            println!(
                "{}",
                t!(
                    "On: this Master looks for a new release on GitHub 2 minutes after it starts and every 3 hours and installs it, and gives its version to every Worker that connects with an older one. It needs a Master installed with install.sh (in ~/.local) and running as a service.",
                    "Activado: este Master busca una versión nueva en GitHub 2 minutos después de arrancar y cada 3 horas y la instala, y da su versión a cada Worker que se conecte con una más vieja. Necesita un Master instalado con install.sh (en ~/.local) y en marcha como servicio."
                )
            );
            if let Some(reason) = cannot_replace(&std::env::current_exe()?) {
                println!("{}", t!("Warning: {reason}", "Aviso: {reason}"));
            }
        }
        Some(false) => {
            let _ = fs::remove_file(&flag);
            println!("{}", t!("Off.", "Desactivado."));
        }
        None => {
            println!(
                "{}",
                if flag.is_file() {
                    t!("On.", "Activado.")
                } else {
                    t!("Off.", "Desactivado.")
                }
            );
            if let Some(last) = read_json::<AutoStatus>(&data_dir.join(AUTO_STATUS)) {
                let ago = (now_unix_ms()? - last.checked_ms) / 60_000;
                let result = if fusion_i18n::is_es() && !last.result_es.is_empty() {
                    &last.result_es
                } else {
                    &last.result
                };
                println!(
                    "{}",
                    t!(
                        "Last look: {ago} min ago: {}",
                        "Última búsqueda: hace {ago} min: {}",
                        result
                    )
                );
            }
        }
    }
    Ok(())
}

/// Why this program cannot be replaced by its own user, if it cannot.
fn cannot_replace(program: &Path) -> Option<String> {
    let dir = program.parent()?;
    nix::unistd::access(dir, nix::unistd::AccessFlags::W_OK)
        .is_err()
        .then(|| {
            t!(
                "{} cannot be changed by this user (installed with the .deb?): install Fusion with install.sh to update it by itself",
                "{} no lo puede cambiar este usuario (¿instalado con el .deb?): instala Fusion con install.sh para que se actualice solo",
                dir.display()
            )
        })
}

/// `a.b.c` (anything after `+` or `-` aside) newer than `than`.
fn newer(version: &str, than: &str) -> bool {
    let parts = |text: &str| -> Vec<u64> {
        text.trim_start_matches('v')
            .split(['+', '-'])
            .next()
            .unwrap_or("")
            .split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    parts(version) > parts(than)
}

fn curl(args: &[&str]) -> Result<Vec<u8>> {
    let output = std::process::Command::new("curl")
        .args(["-fsSL", "--max-time", "300"])
        .args(args)
        .output()
        .context("running curl")?;
    ensure!(
        output.status.success(),
        "curl: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

/// One look at GitHub: installs a newer release, checked against its
/// signature, with its install.sh. What happened, for the log.
fn check_release(data_dir: &Path) -> Result<Said> {
    let url = std::env::var("FUSION_RELEASES_URL").unwrap_or_else(|_| RELEASES.to_owned());
    let answer = match curl(&["-H", "Accept: application/vnd.github+json", &url]) {
        // GitHub answers 404 while no release is published.
        Err(error) if format!("{error:#}").contains("404") => {
            return Ok(said(
                "no release published yet".to_owned(),
                "aún no hay ninguna versión publicada".to_owned(),
            ));
        }
        answer => answer?,
    };
    let release: serde_json::Value = serde_json::from_slice(&answer)
        .with_context(|| fusion_i18n::t!("reading the release", "leyendo la versión publicada"))?;
    let tag = release["tag_name"]
        .as_str()
        .context("the release has no tag")?;
    let version = tag.trim_start_matches('v');
    let current = fusion_network::protocol::SOFTWARE_VERSION;
    if !newer(version, current) {
        return Ok(said(
            format!("{current} is the newest"),
            format!("{current} es la más nueva"),
        ));
    }
    ensure!(
        std::env::consts::ARCH == "x86_64",
        "{}",
        fusion_i18n::t!(
            "the releases are only for x86_64",
            "las versiones publicadas son solo para x86_64"
        )
    );
    let program = std::env::current_exe()?;
    if let Some(reason) = cannot_replace(&program) {
        bail!(reason);
    }
    let package = format!("fusion-{version}-x86_64.tar.gz");
    let asset = |name: &str| -> Result<String> {
        release["assets"]
            .as_array()
            .and_then(|assets| {
                assets
                    .iter()
                    .find(|asset| asset["name"] == name)
                    .and_then(|asset| asset["browser_download_url"].as_str())
            })
            .map(str::to_owned)
            .with_context(|| format!("the release has no {name}"))
    };
    let dir = tempfile::tempdir_in(data_dir)?;
    let sums = curl(&[&asset("SHA256SUMS")?])?;
    let signature = curl(&[&asset("SHA256SUMS.sig")?])?;
    fusion_network::seal::verify_release(&sums, &signature)?;
    let tarball = dir.path().join(&package);
    curl(&["-o", &tarball.to_string_lossy(), &asset(&package)?])?;
    let digest = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(fs::read(&tarball)?));
    let listed = String::from_utf8_lossy(&sums).lines().any(|line| {
        line.split_whitespace().collect::<Vec<_>>() == [digest.as_str(), package.as_str()]
    });
    ensure!(
        listed,
        "{}",
        fusion_i18n::t!(
            "{package} does not match the signed SHA256SUMS",
            "{package} no corresponde al SHA256SUMS firmado"
        )
    );
    let unpacked = std::process::Command::new("tar")
        .arg("xzf")
        .arg(&tarball)
        .arg("-C")
        .arg(dir.path())
        .status()?;
    ensure!(unpacked.success(), "unpacking {package}");
    let folder = dir.path().join(package.trim_end_matches(".tar.gz"));
    let runs = std::process::Command::new(folder.join("bin/fusion"))
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    ensure!(
        runs,
        "{}",
        fusion_i18n::t!(
            "the new program does not run here",
            "el programa nuevo no funciona aquí"
        )
    );
    println!(
        "{}",
        t!(
            "Updates from GitHub: installing {version}; the Master restarts.",
            "Actualizaciones de GitHub: instalando {version}; el Master se reinicia."
        )
    );
    // Written now: the restart ends this process before the loop could.
    let _ = write_json(
        &data_dir.join(AUTO_STATUS),
        &AutoStatus {
            checked_ms: now_unix_ms().unwrap_or(0),
            result: format!("{version} installed"),
            result_es: format!("{version} instalada"),
        },
    );
    // Outside this service's processes: install.sh restarts it.
    let mut install = if which("systemd-run") {
        let mut command = std::process::Command::new("systemd-run");
        command.args(["--user", "--wait", "--collect", "--quiet", "sh"]);
        command
    } else {
        std::process::Command::new("sh")
    };
    let installed = install.arg(folder.join("install.sh")).status()?;
    ensure!(installed.success(), "install.sh failed");
    Ok(said(
        format!("{version} installed; restart the Master to use it"),
        format!("{version} instalada; reinicia el Master para usarla"),
    ))
}

fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// Connected Workers with an older Fusion than this Master that can update
/// themselves and were not tried yet (a failed one waits for a restart).
fn behind(
    data_dir: &Path,
    hub: &UnitHub,
    workers: &ConnectedWorkers,
    tried: &mut HashSet<String>,
) -> Result<Vec<String>> {
    let connection = open_database(data_dir)?;
    let mut statement = connection.prepare(
        "SELECT node_id, COALESCE(software_version, '') FROM nodes WHERE node_id NOT IN (SELECT node_id FROM revoked_nodes)",
    )?;
    let nodes: Vec<(String, String)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mine = fusion_network::protocol::SOFTWARE_VERSION;
    let due: Vec<String> = nodes
        .into_iter()
        .filter(|(node_id, version)| {
            newer(mine, version)
                && !tried.contains(node_id)
                && workers.sender(node_id).is_some()
                && hub
                    .features(node_id)
                    .and_then(|features| features.jobs)
                    .is_some_and(|jobs| jobs.self_update)
        })
        .map(|(node_id, _)| node_id)
        .collect();
    tried.extend(due.iter().cloned());
    Ok(due)
}

/// `fusion master update-workers`: stores and signs `program`, asks the
/// running Master to roll it out and follows it until it ends.
pub fn update_workers(data_dir: &Path, program: Option<PathBuf>, nodes: Vec<String>) -> Result<()> {
    ensure!(
        crate::master_running(data_dir),
        t!(
            "the Master is not running with this data directory",
            "el Master no está en marcha con esta carpeta de datos"
        )
    );
    ensure!(
        !data_dir.join(UPDATE_REQUEST).exists(),
        t!(
            "an update is already going on",
            "ya hay una actualización en marcha"
        )
    );
    let program = match program {
        Some(path) => path,
        None => std::env::current_exe()?,
    };
    let (version, sha256) = request_update(data_dir, &program, nodes)?;
    println!(
        "{}",
        t!(
            "Updating the Workers to {version} ({}, {}…), one at a time:",
            "Actualizando los Workers a {version} ({}, {}…), de uno en uno:",
            program.display(),
            &sha256[..12]
        )
    );
    let mut shown = 0;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let current: UpdateStatus = read_json(&data_dir.join(UPDATE_STATUS)).unwrap_or_default();
        for line in &current.lines[shown.min(current.lines.len())..] {
            println!("  {line}");
        }
        shown = current.lines.len();
        match current.finished {
            Some(true) => return Ok(()),
            Some(false) => bail!(t!(
                "some Workers were not updated (see above)",
                "algunos Workers no se actualizaron (mira arriba)"
            )),
            None => {}
        }
    }
}

/// Stores and signs `program` and asks the running Master (the loop in
/// [`run`]) to give it to `nodes` (empty: every Worker).
fn request_update(data_dir: &Path, program: &Path, nodes: Vec<String>) -> Result<(String, String)> {
    let program =
        fs::canonicalize(program).with_context(|| format!("finding {}", program.display()))?;
    let output = std::process::Command::new(&program)
        .arg("--version")
        .output()
        .with_context(|| format!("running {}", program.display()))?;
    ensure!(
        output.status.success(),
        t!(
            "{} does not run here",
            "{} no funciona aquí",
            program.display()
        )
    );
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let (sha256, size) = crate::jobs::artifact_store(data_dir).add_file(&program)?;
    let ca_key = fs::read_to_string(data_dir.join("ca-key.pem")).context("reading the CA key")?;
    let signature = hex::encode(fusion_network::seal::sign_update(&ca_key, &sha256)?);
    let _ = fs::remove_file(data_dir.join(UPDATE_STATUS));
    write_json(
        &data_dir.join(UPDATE_REQUEST),
        &UpdateRequest {
            sha256: sha256.clone(),
            size,
            signature,
            version: version.clone(),
            nodes,
        },
    )?;
    Ok((version, sha256))
}

async fn update_round(data_dir: &Path, hub: &UnitHub, workers: &ConnectedWorkers) -> Result<()> {
    let request_path = data_dir.join(UPDATE_REQUEST);
    let request: Option<UpdateRequest> = read_json(&request_path);
    let _ = fs::remove_file(&request_path);
    let request = request.with_context(|| {
        fusion_i18n::t!(
            "unreadable update request",
            "petición de actualización ilegible"
        )
    })?;
    let connection = open_database(data_dir)?;
    let targets: Vec<(String, String)> = if request.nodes.is_empty() {
        let mut statement = connection.prepare(
            "SELECT node_id, node_name FROM nodes WHERE node_id NOT IN (SELECT node_id FROM revoked_nodes) ORDER BY node_name",
        )?;
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    } else {
        request
            .nodes
            .iter()
            .map(|node| crate::jobs::resolve_node(&connection, node))
            .collect::<Result<_>>()?
    };
    drop(connection);
    let signature = hex::decode(&request.signature)?;
    let mut all_ok = true;
    for (node_id, node_name) in targets {
        let say = |text: &str| status(data_dir, &node_name, text, None);
        let Some(jobs) = hub.features(&node_id).and_then(|features| features.jobs) else {
            say(&t!(
                "not connected: not updated",
                "no está conectado: no se actualiza"
            ));
            all_ok = false;
            continue;
        };
        if workers.sender(&node_id).is_none() {
            say(&t!(
                "not connected: not updated",
                "no está conectado: no se actualiza"
            ));
            all_ok = false;
            continue;
        }
        if jobs.binary_sha256 == request.sha256 {
            say(&t!("already has it", "ya la tiene"));
            continue;
        }
        if !jobs.self_update {
            let why = if jobs.self_update_blocked.is_empty() {
                t!(
                    "its Fusion is too old to update itself",
                    "su Fusion es demasiado antiguo para actualizarse solo"
                )
            } else {
                jobs.self_update_blocked.clone()
            };
            say(&t!(
                "cannot update itself: {why}",
                "no puede actualizarse solo: {why}"
            ));
            all_ok = false;
            continue;
        }
        let was_drained = open_database(data_dir)?.query_row(
            "SELECT drained FROM nodes WHERE node_id = ?1",
            [&node_id],
            |row| row.get::<_, bool>(0),
        )?;
        crate::drain_node(data_dir, &node_id, true)?;
        say(&t!(
            "drained; waiting for its jobs to end",
            "drenado; esperando a que terminen sus trabajos"
        ));
        let result = update_one(data_dir, hub, workers, &node_id, &request, &signature).await;
        match &result {
            Ok(()) => say(&t!("updated and back", "actualizado y de vuelta")),
            Err(error) => say(&t!("failed: {error:#}", "falló: {error:#}")),
        }
        // A Worker that never came back stays drained, for its owner to look at.
        if !was_drained && workers.sender(&node_id).is_some() {
            crate::drain_node(data_dir, &node_id, false)?;
        }
        if result.is_err() {
            status(
                data_dir,
                "",
                &t!(
                    "Stopped: the rest are not updated.",
                    "Parado: los demás no se actualizan."
                ),
                Some(false),
            );
            return Ok(());
        }
    }
    status(
        data_dir,
        "",
        &if all_ok {
            t!("Done.", "Hecho.")
        } else {
            t!(
                "Done, with Workers left out (see above).",
                "Hecho, con Workers sin actualizar (mira arriba)."
            )
        },
        Some(all_ok),
    );
    Ok(())
}

async fn update_one(
    data_dir: &Path,
    hub: &UnitHub,
    workers: &ConnectedWorkers,
    node_id: &str,
    request: &UpdateRequest,
    signature: &[u8],
) -> Result<()> {
    let started = tokio::time::Instant::now();
    loop {
        let active: i64 = open_database(data_dir)?.query_row(
            &format!(
                "SELECT COUNT(*) FROM jobs WHERE node_id = ?1 AND state IN {}",
                crate::jobs::ACTIVE_STATES
            ),
            [node_id],
            |row| row.get(0),
        )?;
        if active == 0 {
            break;
        }
        ensure!(
            started.elapsed() < DRAIN_PATIENCE,
            t!(
                "its jobs did not end within an hour",
                "sus trabajos no terminaron en una hora"
            )
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    // Units in flight end within seconds of draining.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let _ = hub.take_update_failed(node_id);
    let command = Command::SelfUpdate(SelfUpdate {
        file: Some(ArtifactEntry {
            path: "fusion".to_owned(),
            sha256: request.sha256.clone(),
            size: request.size,
            executable: true,
        }),
        signature: signature.to_vec(),
    });
    give(hub, workers, node_id, &request.sha256, command).await?;
    let started = tokio::time::Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if let Some((_, reason)) = hub.take_update_failed(node_id) {
            bail!("{reason}");
        }
        let arrived = hub
            .features(node_id)
            .and_then(|features| features.jobs)
            .is_some_and(|jobs| jobs.binary_sha256 == request.sha256);
        if arrived && workers.sender(node_id).is_some() {
            return Ok(());
        }
        ensure!(
            started.elapsed() < RETURN_PATIENCE,
            t!(
                "it did not come back with the new program within 3 minutes (it stays drained)",
                "no volvió con el programa nuevo en 3 minutos (se queda drenado)"
            )
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_higher_version_is_newer() {
        assert!(newer("v0.1.2", "0.1.1"));
        assert!(newer("0.2.0", "0.1.9"));
        assert!(newer("0.1.10", "0.1.9"));
        assert!(!newer("v0.1.1", "0.1.1"));
        assert!(!newer("0.1.0", "0.1.1"));
        assert!(!newer("0.1.1+202612", "0.1.1"));
    }

    #[test]
    fn a_copy_bundles_and_unbundles_its_files() {
        let files = vec![
            ("a".to_owned(), b"one".to_vec()),
            ("ca-key.pem".to_owned(), Vec::new()),
        ];
        assert_eq!(unbundle(&bundle(&files)).expect("unbundle"), files);
        let mut cut = bundle(&files);
        cut.truncate(cut.len() - 1);
        assert!(unbundle(&cut[..5]).is_err());
    }
}
