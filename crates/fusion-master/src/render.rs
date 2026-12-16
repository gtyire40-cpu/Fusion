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
    pub wait: bool,
    pub timeout_secs: Option<u64>,
    pub retries: u32,
}

pub fn render(data_dir: &Path, options: RenderOptions) -> Result<()> {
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
        bail!("{name:?}: rename the scene without '{{'");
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
    let (first, last) = options.frames.unwrap_or(checked.frames);
    if last > blender::MAX_FRAME {
        bail!("--frames: Blender's last frame is {}", blender::MAX_FRAME);
    }
    let version = options.blender_version.unwrap_or(checked.version);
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
        pids_max: None,
        min_cpus: None,
        min_memory_bytes: None,
        architectures: Vec::new(),
        files: vec![(scene.clone(), name.clone())],
        type_version: Some(version),
        network: None,
    };
    let per = match options.per {
        Some(per) => per,
        None => per_for(last - first + 1, connected_workers(data_dir)?),
    };
    let batch_id = batch::submit_batch(data_dir, submit, (first, last), per)?;
    if !options.wait {
        return Ok(());
    }
    let out = options
        .out
        .unwrap_or_else(|| PathBuf::from(format!("{}-frames", name.trim_end_matches(".blend"))));
    println!(
        "{}",
        t!(
            "Waiting for it (Ctrl+C stops waiting, not the render; then: fusion batch fetch {batch_id} {})",
            "Esperando (Ctrl+C deja de esperar, el render sigue; luego: fusion batch fetch {batch_id} {})",
            out.display()
        )
    );
    let mut said = None;
    let mut waiting_said = None;
    loop {
        let (done, left, failed, total) = progress(data_dir, &batch_id)?;
        if said != Some(done) {
            println!("{}", t!("Done: {done}/{total}", "Hechos: {done}/{total}"));
            said = Some(done);
        }
        // Nothing runs: why the pieces wait (no Worker with that Blender,
        // none connected…), once each time it changes.
        let waiting = if crate::master_running(data_dir) {
            waiting_reason(data_dir, &batch_id)?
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
                let why = first_failure(data_dir, &batch_id)?;
                bail!(
                    "{}",
                    t!(
                        "{failed} piece(s) did not finish (the first: {why}); see all with: fusion batch show {batch_id}",
                        "{failed} trozo(s) no terminaron (el primero: {why}); todos en: fusion batch show {batch_id}"
                    )
                );
            }
            return batch::fetch_batch(data_dir, &batch_id, Some(out));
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

/// Workers seen lately and neither drained nor paused.
// shortcut: counts every Worker, also one without that Blender; the Master
// knows which have it only while running. Ask it if that ever misleads.
fn connected_workers(data_dir: &Path) -> Result<u64> {
    let connection = open_database(data_dir)?;
    let since = crate::now_unix_ms()? - crate::OFFLINE_AFTER_MS;
    Ok(connection.query_row(
        "SELECT COUNT(*) FROM nodes WHERE last_seen_ms >= ?1 AND drained = 0 AND paused = 0",
        [since],
        |row| row.get::<_, i64>(0),
    )? as u64)
}

/// The state and message of the first piece that ended without completing.
fn first_failure(data_dir: &Path, batch_id: &str) -> Result<String> {
    let connection = open_database(data_dir)?;
    let pieces = batch::piece_rows(&connection, batch_id)?;
    let failed = pieces
        .iter()
        .find(|piece| batch::ended_otherwise(piece))
        .context("no failed piece")?;
    Ok(connection.query_row(
        "SELECT state || ': ' || COALESCE(message, '') FROM jobs WHERE job_id = ?1",
        [failed.job_id()],
        |row| row.get(0),
    )?)
}

/// Why the pieces wait, if none of them runs.
fn waiting_reason(data_dir: &Path, batch_id: &str) -> Result<Option<String>> {
    let connection = open_database(data_dir)?;
    Ok(connection.query_row(
        "SELECT CASE WHEN COUNT(*) FILTER (WHERE state IN ('dispatched', 'running')) = 0
                     THEN MIN(placement) FILTER (WHERE state = 'queued'
                                                 AND placement LIKE 'waiting%' AND placement <> ?2)
                END
         FROM jobs WHERE batch_id = ?1",
        [batch_id, crate::jobs::CHOOSING],
        |row| row.get(0),
    )?)
}

/// Pieces completed, still waiting or running, ended otherwise, and all.
fn progress(data_dir: &Path, batch_id: &str) -> Result<(u64, u64, u64, u64)> {
    let connection = open_database(data_dir)?;
    let pieces = batch::piece_rows(&connection, batch_id)?;
    let count = |test: &dyn Fn(&batch::PieceRow) -> bool| {
        pieces.iter().filter(|piece| test(piece)).count() as u64
    };
    Ok((
        count(&|piece| piece.state == "completed"),
        count(&|piece| matches!(piece.state.as_str(), "queued" | "dispatched" | "running")),
        count(&batch::ended_otherwise),
        pieces.len() as u64,
    ))
}

#[cfg(test)]
mod per_tests {
    use super::per_for;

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
