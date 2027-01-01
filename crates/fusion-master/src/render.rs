//! `fusion render` (Alfa 1a): a Blender scene rendered by the Workers.
//!
//! The scene is checked first with this machine's Blender (the file is
//! the user's own here): if it needs anything from outside the file, or
//! uses what this version does not render the same everywhere, nothing
//! starts. Then it is one batch of `blender-render` pieces, all of them for
//! the same Blender version, and the frames are collected in one folder.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use fusion_build::blender;
use fusion_i18n::t;

use crate::{batch, jobs::SubmitOptions, open_database};

pub struct RenderOptions {
    pub scene: PathBuf,
    /// `None`: the scene's own range.
    pub frames: Option<(u64, u64)>,
    /// `None`: two pieces per connected Worker ([`per_for`]).
    pub per: Option<u64>,
    /// The Blender that checks the scene here.
    pub blender: PathBuf,
    /// `None`: that Blender's version.
    pub blender_version: Option<String>,
    /// `None`: `<scene name>-frames` here.
    pub out: Option<PathBuf>,
    /// Not before this instant (`--at`): it is only queued, without waiting for it.
    pub not_before_ms: Option<i64>,
    pub wait: bool,
    pub timeout_secs: Option<u64>,
    pub retries: u32,
}

/// Checks the scene and queues its batch: its ID and its frames. `None`,
/// with nothing queued: `stopped` meanwhile.
pub(crate) fn queue(
    data_dir: &Path,
    options: &RenderOptions,
    stopped: &dyn Fn() -> bool,
) -> Result<Option<(String, (u64, u64))>> {
    let scene = &options.scene;
    if !scene.is_file() {
        bail!("{}: no such file", scene.display());
    }
    let name = scene
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| name.ends_with(".blend"))
        .with_context(|| format!("{} is not a .blend file", scene.display()))?
        .to_owned();
    // The batch would read it as {first} or {last}.
    if name.contains('{') {
        bail!(fusion_i18n::t!(
            "{name:?}: rename the scene without '{{'",
            "{name:?}: cambia el nombre de la escena para que no lleve '{{'"
        ));
    }
    println!(
        "{}",
        t!(
            "Checking the scene with {}…",
            "Comprobando la escena con {}…",
            options.blender.display()
        )
    );
    let checked = blender::check_scene(&options.blender, scene).with_context(|| {
        t!(
            "checking the scene needs Blender on this machine (--blender PATH)",
            "comprobar la escena necesita Blender en este equipo (--blender RUTA)"
        )
    })?;
    if !checked.problems.is_empty() {
        let list = checked.problems.join("\n  ");
        bail!(
            "{}",
            t!(
                "the scene cannot be rendered on other machines yet:\n  {list}\nPack its resources (File > External Data > Pack Resources), bake or remove simulations, and use Cycles.",
                "la escena aún no se puede renderizar en otros equipos:\n  {list}\nEmpaqueta sus recursos (Archivo > Datos externos > Empaquetar recursos), hornea o quita las simulaciones y usa Cycles."
            )
        );
    }
    if stopped() {
        return Ok(None);
    }
    let (first, last) = options.frames.unwrap_or(checked.frames);
    if last > blender::MAX_FRAME {
        bail!(fusion_i18n::t!(
            "--frames: Blender's last frame is {}",
            "--frames: el último fotograma de Blender es {}",
            blender::MAX_FRAME
        ));
    }
    let version = options.blender_version.clone().unwrap_or(checked.version);
    println!(
        "{}",
        t!(
            "Scene ready: frames {first}-{last}, Blender {version} on every Worker.",
            "Escena lista: fotogramas {first}-{last}, Blender {version} en todos los Workers."
        )
    );
    let submit = SubmitOptions {
        node: None,
        job_type: blender::RENDER_TYPE.to_owned(),
        args: vec![name.clone(), "{first}".to_owned(), "{last}".to_owned()],
        timeout_secs: options.timeout_secs,
        retries: options.retries,
        retry_on: Vec::new(),
        priority: 0,
        memory_max_bytes: None,
        cpu_millicores: None,
        auto_memory: false,
        auto_cpu: false,
        pids_max: None,
        min_cpus: None,
        min_memory_bytes: None,
        architectures: Vec::new(),
        files: vec![(scene.clone(), name.clone())],
        type_version: Some(version),
        network: None,
        useful_for_secs: None,
        not_before_ms: options.not_before_ms,
    };
    let mut submit = submit;
    let per = match options.per {
        Some(per) => per,
        None => {
            let workers = connected_workers(data_dir)?;
            let helpers = helpers(&workers);
            for (name, slower) in workers
                .iter()
                .filter(|w| !helpers.contains(&w.id))
                .map(|w| {
                    (
                        &w.name,
                        workers.iter().filter_map(|f| f.speed).fold(0.0, f64::max)
                            / w.speed.unwrap_or(1.0),
                    )
                })
            {
                println!(
                    "{}",
                    t!(
                        "{name} gets no piece: it is about {slower:.0} times slower (its last benchmark), so it would not help (--per gives it pieces)",
                        "{name} no recibe trozos: es unas {slower:.0} veces más lento (su última prueba de rendimiento), así que no ayudaría (--per le da trozos)"
                    )
                );
            }
            // shortcut: with one helper among several Workers the piece is pinned to it (a
            // --node piece is not copied and waits if it goes away); with several helpers the
            // slow ones are only left out of the count. Add a per-batch exclusion if that misleads.
            // With --at, who is here now says nothing of who will be then.
            if options.not_before_ms.is_none() && helpers.len() == 1 && workers.len() > 1 {
                submit.node = Some(helpers[0].clone());
            }
            per_for(last - first + 1, helpers.len() as u64)
        }
    };
    let batch_id = batch::submit_batch(data_dir, submit, (first, last), Some(per))?;
    Ok(Some((batch_id, (first, last))))
}

pub fn render(data_dir: &Path, options: RenderOptions) -> Result<()> {
    let Some((batch_id, _)) = queue(data_dir, &options, &|| false)? else {
        return Ok(());
    };
    if !options.wait || options.not_before_ms.is_some() {
        return Ok(());
    }
    let out = options.out.unwrap_or_else(|| {
        let name = options.scene.file_stem().unwrap_or_default();
        PathBuf::from(format!("{}-frames", name.to_string_lossy()))
    });
    println!(
        "{}",
        t!(
            "Waiting for it (Ctrl+C stops waiting, not the render; then: {})",
            "Esperando (Ctrl+C deja de esperar, el render sigue; luego: {})",
            batch_command(data_dir, "batch fetch", &batch_id, Some(&out))
        )
    );
    wait(data_dir, &batch_id)?;
    batch::fetch_batch(data_dir, &batch_id, Some(out), false)
}

/// Waits for a batch, telling how far it gets; an error if a piece did not
/// finish.
pub(crate) fn wait(data_dir: &Path, batch_id: &str) -> Result<()> {
    let mut said = None;
    let mut waiting_said = None;
    loop {
        let (done, left, failed, total) = progress(data_dir, batch_id)?;
        if said != Some(done) {
            println!("{}", t!("Done: {done}/{total}", "Hechos: {done}/{total}"));
            said = Some(done);
        }
        // Nothing runs: why the pieces wait (no Worker with that Blender,
        // none connected…), once each time it changes.
        let waiting = if crate::master_running(data_dir) {
            waiting_reason(data_dir, batch_id)?
        } else {
            Some(t!(
                "the Master is not running here: the pieces wait until it starts (fusion master start)",
                "el Master no está en marcha aquí: los trozos esperan a que arranque (fusion master start)"
            ))
        };
        if waiting.is_some() && waiting != waiting_said {
            println!("  {}", waiting.as_deref().unwrap_or_default());
        }
        waiting_said = waiting;
        if left == 0 {
            if failed > 0 {
                let why = first_failure(data_dir, batch_id)?;
                bail!(
                    "{}",
                    t!(
                        "{failed} piece(s) did not finish (the first: {why}); see all with: fusion batch show {batch_id}",
                        "{failed} trozo(s) no terminaron (el primero: {why}); todos en: fusion batch show {batch_id}"
                    )
                );
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Part 5e.5: frames per piece by default, two pieces per Worker. Each
/// piece starts Blender and loads the scene again: with one frame per piece
/// 24 frames took 26 % longer than Blender alone, with one piece 5 %. Two
/// per Worker still lets a free fast one take a slow one's piece (a copy).
/// With one Worker (or none known) nobody can copy a piece: one piece
/// (part 5e.7: two cost a Blender start more, +8.6 %).
fn per_for(frames: u64, workers: u64) -> u64 {
    if workers <= 1 {
        return frames.max(1);
    }
    frames.div_ceil(2 * workers).max(1)
}

struct Worker {
    id: String,
    name: String,
    /// Multi-thread floating point of its last benchmark (Cycles is mostly that).
    speed: Option<f64>,
}

/// Workers seen lately and neither drained nor paused, with their speed.
// shortcut: counts every Worker, also one without that Blender; the Master
// knows which have it only while running. Ask it if that ever misleads.
fn connected_workers(data_dir: &Path) -> Result<Vec<Worker>> {
    let connection = open_database(data_dir)?;
    let since = crate::now_unix_ms()? - crate::OFFLINE_AFTER_MS;
    let speeds = crate::dashboard::benchmark_speeds(&connection, "float_multi_mops")?;
    let mut statement = connection.prepare(
        "SELECT node_id, node_name FROM nodes WHERE last_seen_ms >= ?1 AND drained = 0 AND paused = 0",
    )?;
    let workers = statement
        .query_map([since], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(workers
        .into_iter()
        .map(|(id, name)| Worker {
            speed: speeds.get(&id).copied(),
            id,
            name,
        })
        .collect())
}

/// The Workers worth splitting the render among, fastest first. With W of
/// them each gets two pieces of frames/(2W); a Worker s times slower than the
/// fastest ends its piece after s/(2W) of the frames' time on the fastest,
/// and all together end after 1/Σ(speed/fastest). It only helps if it ends by
/// then: otherwise a copy on a fast one wins and its Blender start is lost.
/// A Worker without a benchmark counts (it is measured by doing pieces).
fn helpers(workers: &[Worker]) -> Vec<String> {
    let fastest = workers.iter().filter_map(|w| w.speed).fold(0.0, f64::max);
    if fastest <= 0.0 {
        return workers.iter().map(|w| w.id.clone()).collect();
    }
    let mut sorted: Vec<&Worker> = workers.iter().collect();
    sorted.sort_by(|a, b| {
        b.speed
            .unwrap_or(fastest)
            .total_cmp(&a.speed.unwrap_or(fastest))
    });
    let mut chosen: Vec<&Worker> = Vec::new();
    for worker in sorted {
        let share = |w: &Worker| w.speed.unwrap_or(fastest) / fastest;
        let count = chosen.len() as f64 + 1.0;
        let together = 1.0 / (chosen.iter().map(|w| share(w)).sum::<f64>() + share(worker));
        if chosen.is_empty() || (1.0 / share(worker)) / (2.0 * count) <= together {
            chosen.push(worker);
        }
    }
    chosen.into_iter().map(|w| w.id.clone()).collect()
}

/// `fusion <what> <id> [out]`, with `what` like `batch fetch`, for someone to copy and run as it is: with
/// this Master's data folder when it is not the usual one.
pub(crate) fn batch_command(
    data_dir: &Path,
    what: &str,
    batch_id: &str,
    out: Option<&Path>,
) -> String {
    let mut command = format!("fusion {what}");
    if fusion_network::default_data_dir().ok().as_deref() != Some(data_dir) {
        command += &format!(" --data-dir {}", shell_word(data_dir));
    }
    command += &format!(" {batch_id}");
    if let Some(out) = out {
        command += &format!(" {}", shell_word(out));
    }
    command
}

/// `path` as one word of a shell, whatever it has in it.
fn shell_word(path: &Path) -> String {
    let text = path.display().to_string();
    let plain = |one: char| one.is_alphanumeric() || "/._-+,@%=:".contains(one);
    if !text.is_empty() && text.chars().all(plain) {
        return text;
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The state and message of the first piece that ended without completing.
pub(crate) fn first_failure(data_dir: &Path, batch_id: &str) -> Result<String> {
    let connection = open_database(data_dir)?;
    let pieces = batch::piece_rows(&connection, batch_id)?;
    let failed = pieces
        .iter()
        .find(|piece| batch::ended_otherwise(piece))
        .context("no failed piece")?;
    let (state, message): (String, String) = connection.query_row(
        "SELECT state, COALESCE(message, '') FROM jobs WHERE job_id = ?1",
        [failed.job_id()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(format!("{}: {message}", crate::jobs::state_name(&state)))
}

/// Why the pieces wait, if none of them runs.
pub(crate) fn waiting_reason(data_dir: &Path, batch_id: &str) -> Result<Option<String>> {
    let connection = open_database(data_dir)?;
    Ok(connection.query_row(
        "SELECT CASE WHEN COUNT(*) FILTER (WHERE state IN ('dispatched', 'running')) = 0
                     THEN MIN(why) FILTER (WHERE state = 'queued'
                                           AND (why LIKE 'waiting%' OR why LIKE 'esperando%')
                                           AND why <> ?2)
                END
         FROM (SELECT state, COALESCE(placement, message) AS why FROM jobs WHERE batch_id = ?1)",
        [batch_id, crate::jobs::CHOOSING],
        |row| row.get(0),
    )?)
}

/// Pieces completed, still waiting or running, ended otherwise, and all.
pub(crate) fn progress(data_dir: &Path, batch_id: &str) -> Result<(u64, u64, u64, u64)> {
    let connection = open_database(data_dir)?;
    let pieces = batch::piece_rows(&connection, batch_id)?;
    let count = |test: &dyn Fn(&batch::PieceRow) -> bool| {
        pieces.iter().filter(|piece| test(piece)).count() as u64
    };
    Ok((
        count(&|piece| piece.state == "completed"),
        count(&|piece| matches!(piece.state.as_str(), "queued" | "dispatched" | "running")),
        count(&batch::ended_otherwise),
        batch::expected(&pieces).unwrap_or(pieces.len() as u64),
    ))
}

/// What the page says while it cannot see how a batch goes.
pub(crate) fn looking_again(error: &anyhow::Error) -> String {
    t!(
        "The queue could not be read; trying again ({error:#})",
        "No se ha podido leer la cola; se vuelve a intentar ({error:#})"
    )
}

#[cfg(test)]
mod command_tests {
    use std::path::Path;

    use super::batch_command;

    #[test]
    fn a_command_shown_works_as_it_is_copied() {
        // What the shell passes on, one argument per line.
        let words = |command: &str| {
            let script = format!("fusion() {{ printf '%s\\n' \"$@\"; }}\n{command}\n");
            let output = std::process::Command::new("sh")
                .args(["-c", &script])
                .output()
                .expect("sh");
            assert!(output.status.success(), "{command}");
            String::from_utf8(output.stdout).expect("text")
        };
        for out in [
            "/home/ana/Fusion/render",
            "/home/ana/mis fotos",
            "/a/$HOME `id` & 'b' \"c\" (1); #d\\n*",
            "~/x",
            "/ñandú/日本",
        ] {
            let command =
                batch_command(Path::new("/x y"), "batch fetch", "id", Some(Path::new(out)));
            assert_eq!(
                words(&command),
                format!("batch\nfetch\n--data-dir\n/x y\nid\n{out}\n")
            );
        }
        let usual = fusion_network::default_data_dir().expect("folder");
        assert_eq!(
            batch_command(&usual, "batch retry", "id", None),
            "fusion batch retry id"
        );
    }
}

#[cfg(test)]
mod per_tests {
    use super::{Worker, helpers, per_for};

    fn worker(id: &str, speed: Option<f64>) -> Worker {
        Worker {
            id: id.to_owned(),
            name: id.to_owned(),
            speed,
        }
    }

    #[test]
    fn a_worker_too_slow_to_help_gets_no_piece() {
        // ASUS and X280 measured: 2691 against 389 (7 times slower) leaves the X280 out.
        let fast_and_slow = [worker("x280", Some(389.0)), worker("asus", Some(2691.0))];
        assert_eq!(helpers(&fast_and_slow), ["asus"]);
        // T410 and X280 (1.4 times): both help.
        let alike = [worker("t410", Some(280.0)), worker("x280", Some(389.0))];
        assert_eq!(helpers(&alike), ["x280", "t410"]);
        // Without a benchmark a Worker counts; with none known, all do.
        let unknown = [worker("asus", Some(2691.0)), worker("new", None)];
        assert_eq!(helpers(&unknown).len(), 2);
        assert_eq!(helpers(&[worker("a", None), worker("b", None)]).len(), 2);
        assert!(helpers(&[]).is_empty());
    }

    #[test]
    fn pieces_are_two_per_worker() {
        assert_eq!(per_for(24, 1), 24);
        assert_eq!(per_for(24, 2), 6);
        assert_eq!(per_for(24, 3), 4);
        assert_eq!(per_for(25, 3), 5);
        // Never zero, also with more Workers than frames or none known.
        assert_eq!(per_for(3, 10), 1);
        assert_eq!(per_for(24, 0), 24);
        assert_eq!(per_for(0, 1), 1);
    }
}
