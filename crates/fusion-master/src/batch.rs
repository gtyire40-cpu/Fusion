//! Batches (Alfa 1a): a big job split into pieces that are normal jobs.
//!
//! `fusion job submit --range 1-100 --per 5` queues 20 jobs; in each, the
//! arguments `{first}` and `{last}` become its piece (1 and 5, 6 and 10…).
//! There is no scheduler of its own: each piece waits in the queue like any
//! job, so each Worker that becomes free takes the next one, a fast Worker
//! does more pieces than a slow one, and a piece of a Worker that fails is
//! retried like any job. A piece completes once; its results then count.
//! The input files are stored once for all the pieces.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use fusion_build::artifact;
use fusion_i18n::t;
use rusqlite::OptionalExtension;

use crate::{
    jobs::{self, Piece, SubmitOptions},
    open_database,
};

/// Most pieces in one batch.
const MAX_PIECES: u64 = 10_000;
/// `--per auto` aims at pieces this long: with the worst cost per job
/// measured (X9: 137 ms) about 5 % goes to handing them out.
const PIECE_TARGET_MS: f64 = 3000.0;
/// ...but never fewer pieces than this per thread of the Workers, so that
/// the last pieces still spread out (see batch_pace).
const PIECES_PER_THREAD: u64 = 4;
/// Earlier completed pieces of the type that `--per auto` looks at.
const HISTORY_PIECES: u32 = 200;

/// `FIRST-LAST`, or one number.
pub fn parse_range(text: &str) -> Result<(u64, u64)> {
    let (first, last) = text.split_once('-').unwrap_or((text, text));
    let parse = |value: &str| {
        value
            .trim()
            .parse::<u64>()
            .with_context(|| format!("--range {text:?}: use FIRST-LAST, e.g. 1-100"))
    };
    let (first, last) = (parse(first)?, parse(last)?);
    if first > last {
        bail!(fusion_i18n::t!(
            "--range {text:?}: the first number is larger than the last",
            "--range {text:?}: el primer número es mayor que el último"
        ));
    }
    // The database keeps them as i64; also keeps the piece count below from
    // overflowing.
    if last > i64::MAX as u64 {
        bail!(fusion_i18n::t!(
            "--range {text:?}: at most {}",
            "--range {text:?}: como mucho {}",
            i64::MAX
        ));
    }
    Ok((first, last))
}

/// The pieces of `first..=last`, `per` at a time.
fn pieces(first: u64, last: u64, per: u64) -> Vec<(u64, u64)> {
    let mut pieces = Vec::new();
    let mut start = first;
    loop {
        let end = start.saturating_add(per - 1).min(last);
        pieces.push((start, end));
        if end == last {
            return pieces;
        }
        start = end + 1;
    }
}

/// `--per auto` (FCM, granularity): numbers per piece so that a piece
/// lasts about [`PIECE_TARGET_MS`] going by the median of `unit_ms` (ms
/// per number in the type's last pieces), with at least
/// [`PIECES_PER_THREAD`] pieces per thread. Without history, 1.
fn choose_per(unit_ms: Option<f64>, numbers: u64, threads: u64) -> u64 {
    let spread = numbers.div_ceil(PIECES_PER_THREAD * threads.max(1)).max(1);
    let per = match unit_ms {
        Some(ms) => ((PIECE_TARGET_MS / ms.max(0.001)).round() as u64).clamp(1, spread),
        None => 1,
    };
    per.max(numbers.div_ceil(MAX_PIECES))
}

/// [`choose_per`] from the database, and why, for the user.
// shortcut: one median for the whole type, whatever this batch's arguments or Workers; measure this batch first (a probe piece) if types vary that much.
fn auto_per(data_dir: &Path, job_type: &str, numbers: u64) -> Result<(u64, String)> {
    let connection = open_database(data_dir)?;
    let mut units: Vec<f64> = connection
        .prepare(
            "SELECT (finished_ms - started_ms) * 1.0 / (batch_last - batch_first + 1) FROM jobs
             WHERE job_type = ?1 AND batch_id IS NOT NULL AND state = 'completed'
               AND finished_ms > started_ms
             ORDER BY finished_ms DESC LIMIT ?2",
        )?
        .query_map(rusqlite::params![job_type, HISTORY_PIECES], |row| {
            row.get(0)
        })?
        .collect::<rusqlite::Result<_>>()?;
    units.sort_by(f64::total_cmp);
    let median = units.get(units.len() / 2).copied();
    let threads: u64 = connection.query_row(
        "SELECT COALESCE(SUM(json_extract(capabilities_json, '$.cpu.logical_threads')), 0)
         FROM nodes WHERE last_seen_ms > ?1",
        [crate::now_unix_ms()? - 120_000],
        |row| row.get::<_, i64>(0),
    )? as u64;
    let per = choose_per(median, numbers, threads);
    let why = match median {
        Some(unit) => {
            let (pieces, secs) = (units.len(), unit * per as f64 / 1000.0);
            t!(
                "--per auto: {per} (about {unit:.1} ms per number in the last {pieces} pieces of this type: pieces of about {secs:.2} s; at least {PIECES_PER_THREAD} pieces per thread of {threads})",
                "--per auto: {per} (unos {unit:.1} ms por número en los últimos {pieces} trozos de este tipo: trozos de unos {secs:.2} s; al menos {PIECES_PER_THREAD} trozos por hilo de {threads})"
            )
        }
        None => t!(
            "--per auto: {per} (no earlier pieces of this type yet; its next batch adjusts)",
            "--per auto: {per} (aún no hay trozos anteriores de este tipo; su próximo lote se ajusta)"
        ),
    };
    Ok((per, why))
}

/// Queues a batch; returns its ID. `per` None: `--per auto`.
pub fn submit_batch(
    data_dir: &Path,
    options: SubmitOptions,
    (first, last): (u64, u64),
    per: Option<u64>,
) -> Result<String> {
    let per = match per {
        Some(per) => per,
        None => {
            let (per, why) = auto_per(data_dir, &options.job_type, last - first + 1)?;
            println!("{why}");
            per
        }
    };
    if per == 0 {
        bail!(fusion_i18n::t!(
            "--per must be greater than zero",
            "--per tiene que ser mayor que cero"
        ));
    }
    let count = (last - first) / per + 1;
    if count > MAX_PIECES {
        bail!(fusion_i18n::t!(
            "--range {first}-{last} --per {per} makes {count} pieces (at most {MAX_PIECES}); use a larger --per",
            "--range {first}-{last} --per {per} da {count} trozos (como mucho {MAX_PIECES}); usa un --per mayor"
        ));
    }
    // Without them every piece would do the same work.
    if !options
        .args
        .iter()
        .any(|arg| arg.contains("{first}") || arg.contains("{last}"))
    {
        bail!(
            "{}",
            t!(
                "a batch needs {{first}} or {{last}} in the job's arguments: each piece gets its own range there",
                "un lote necesita {{first}} o {{last}} en los argumentos del trabajo: ahí recibe cada trozo su rango"
            )
        );
    }
    let inputs = jobs::store_inputs(data_dir, &options.files)?;
    let batch_id = uuid::Uuid::new_v4().to_string();
    // All the pieces or none: a batch is never left half queued.
    let mut connection = open_database(data_dir)?;
    let transaction = connection.transaction()?;
    for (start, end) in pieces(first, last, per) {
        let mut piece_options = options.clone();
        piece_options.args = options
            .args
            .iter()
            .map(|arg| {
                arg.replace("{first}", &start.to_string())
                    .replace("{last}", &end.to_string())
            })
            .collect();
        jobs::queue_piece(
            data_dir,
            &transaction,
            piece_options,
            Some(Piece {
                batch_id: &batch_id,
                first: start,
                last: end,
                inputs: &inputs,
            }),
        )?;
    }
    transaction.commit()?;
    println!(
        "{}",
        t!(
            "Batch {batch_id} queued: {count} job(s) for {first}-{last}, {per} at a time.",
            "Lote {batch_id} en cola: {count} trabajo(s) para {first}-{last}, de {per} en {per}."
        )
    );
    println!(
        "{}",
        t!(
            "Follow it with: fusion batch show {batch_id}",
            "Síguelo con: fusion batch show {batch_id}"
        )
    );
    Ok(batch_id)
}

/// A batch ID, or a unique prefix of one.
fn resolve_batch(connection: &rusqlite::Connection, batch: &str) -> Result<String> {
    if batch.len() < 4 || !batch.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        bail!(fusion_i18n::t!(
            "{batch:?} is not a batch ID (or the start of one, at least 4 characters)",
            "{batch:?} no es un ID de lote (ni el principio de uno, de al menos 4 caracteres)"
        ));
    }
    let mut statement = connection
        .prepare("SELECT DISTINCT batch_id FROM jobs WHERE batch_id LIKE ?1 || '%' LIMIT 2")?;
    let found = statement
        .query_map([batch], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => bail!("no batch {batch}"),
        _ => bail!(fusion_i18n::t!(
            "{batch} is the start of more than one batch: give more of it",
            "{batch} es el principio de más de un lote: da más caracteres"
        )),
    }
}

pub(crate) struct PieceRow {
    job_id: String,
    first: u64,
    last: u64,
    pub(crate) state: String,
    node: String,
    attempts: i64,
    seconds: Option<f64>,
    finished_ms: Option<i64>,
    copy: bool,
    /// How many times it ran or was queued: 2 with a copy (see
    /// `jobs::copy_slow_pieces`).
    runs: usize,
}

/// One row per piece. A piece with a copy counts once: the run that
/// completed first, else the one still active, else the first run.
pub(crate) fn piece_rows(
    connection: &rusqlite::Connection,
    batch_id: &str,
) -> Result<Vec<PieceRow>> {
    let mut statement = connection.prepare(
        "SELECT jobs.job_id, batch_first, batch_last, state,
                CASE WHEN jobs.node_id = '' THEN '' ELSE COALESCE(nodes.node_name, jobs.node_id) END,
                attempts, started_ms, finished_ms, copy_of IS NOT NULL
         FROM jobs LEFT JOIN nodes ON nodes.node_id = jobs.node_id
         WHERE batch_id = ?1 ORDER BY batch_first, copy_of IS NOT NULL, created_ms",
    )?;
    let rows = statement
        .query_map([batch_id], |row| {
            let started: Option<i64> = row.get(6)?;
            let finished: Option<i64> = row.get(7)?;
            Ok(PieceRow {
                job_id: row.get(0)?,
                first: row.get::<_, i64>(1)?.try_into().unwrap_or(0),
                last: row.get::<_, i64>(2)?.try_into().unwrap_or(0),
                state: row.get(3)?,
                node: row.get(4)?,
                attempts: row.get(5)?,
                seconds: started
                    .zip(finished)
                    .map(|(start, end)| (end - start) as f64 / 1000.0),
                finished_ms: finished,
                copy: row.get(8)?,
                runs: 1,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut pieces: Vec<PieceRow> = Vec::new();
    for row in rows {
        match pieces.last_mut() {
            Some(piece) if piece.first == row.first => {
                let runs = piece.runs + 1;
                if counts_before(&row, piece) {
                    *piece = row;
                }
                piece.runs = runs;
            }
            _ => pieces.push(row),
        }
    }
    Ok(pieces)
}

impl PieceRow {
    pub(crate) fn job_id(&self) -> &str {
        &self.job_id
    }
}

/// It ended without completing (failed, cancelled, timed out…).
pub(crate) fn ended_otherwise(piece: &PieceRow) -> bool {
    !matches!(
        piece.state.as_str(),
        "completed" | "queued" | "dispatched" | "running"
    )
}

/// `a` stands for its piece rather than `b`: completed (the first to),
/// then still active, then the first run.
fn counts_before(a: &PieceRow, b: &PieceRow) -> bool {
    let rank = |row: &PieceRow| match row.state.as_str() {
        "completed" => 0,
        "queued" | "dispatched" | "running" => 1,
        _ => 2,
    };
    match rank(a).cmp(&rank(b)) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Equal => rank(a) == 0 && a.finished_ms < b.finished_ms,
        std::cmp::Ordering::Greater => false,
    }
}

/// `fusion batch show`: how far it got and which piece ran where.
pub fn show_batch(data_dir: &Path, batch: &str) -> Result<()> {
    let connection = open_database(data_dir)?;
    let batch_id = resolve_batch(&connection, batch)?;
    let rows = piece_rows(&connection, &batch_id)?;
    let job_type: Option<String> = connection
        .query_row(
            "SELECT job_type FROM jobs WHERE batch_id = ?1 LIMIT 1",
            [&batch_id],
            |row| row.get(0),
        )
        .optional()?;
    let mut by_state: BTreeMap<&str, usize> = BTreeMap::new();
    for row in &rows {
        *by_state.entry(row.state.as_str()).or_default() += 1;
    }
    let done = by_state.get("completed").copied().unwrap_or(0);
    let total = rows.len();
    let (first, last) = (
        rows.first().map_or(0, |row| row.first),
        rows.last().map_or(0, |row| row.last),
    );
    let kind = job_type.unwrap_or_default();
    println!("{}", t!("Batch: {batch_id}", "Lote: {batch_id}"));
    println!(
        "{}",
        t!(
            "Type: {kind}  Range: {first}-{last} in {total} piece(s)",
            "Tipo: {kind}  Rango: {first}-{last} en {total} trozo(s)"
        )
    );
    let states: Vec<String> = by_state
        .iter()
        .map(|(state, count)| crate::jobs::state_count(state, *count))
        .collect();
    println!(
        "{}",
        t!(
            "Done: {done}/{total} ({})",
            "Hechos: {done}/{total} ({})",
            states.join(", ")
        )
    );
    // Per Worker: how many pieces each did, so a fast one shows.
    let mut by_node: BTreeMap<&str, usize> = BTreeMap::new();
    for row in rows.iter().filter(|row| row.state == "completed") {
        *by_node.entry(row.node.as_str()).or_default() += 1;
    }
    if !by_node.is_empty() {
        let shares: Vec<String> = by_node
            .iter()
            .map(|(node, count)| format!("{node} {count}"))
            .collect();
        println!("{}", t!("Done by: {}", "Hechos por: {}", shares.join(", ")));
    }
    println!();
    for row in &rows {
        let seconds = row
            .seconds
            .map_or_else(|| "-".to_owned(), |value| format!("{value:.1} s"));
        let runs = match (row.runs, row.copy) {
            (1, _) => String::new(),
            (_, true) => t!("  (its copy, done first)", "  (su copia, acabó antes)"),
            (_, false) => t!("  (it had a copy)", "  (tuvo una copia)"),
        };
        println!(
            "{:>13}  {:<11}  {:<16}  {:>8}  {}x  {}{runs}",
            format!("{}-{}", row.first, row.last),
            row.state,
            if row.node.is_empty() { "-" } else { &row.node },
            seconds,
            row.attempts,
            &row.job_id[..8.min(row.job_id.len())]
        );
    }
    Ok(())
}

/// `fusion batch cancel`: the pieces still waiting are cancelled now, the
/// running ones are stopped on their Workers. Returns how many of each.
pub fn cancel_batch(data_dir: &Path, batch: &str) -> Result<(usize, usize)> {
    let connection = open_database(data_dir)?;
    let batch_id = resolve_batch(&connection, batch)?;
    let now = crate::now_unix_ms()?;
    let waiting = connection.execute(
        "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, finished_ms = ?2,
                message = 'cancelled before it started'
         WHERE batch_id = ?1 AND state = 'queued'",
        rusqlite::params![batch_id, now],
    )?;
    let running = connection.execute(
        &format!(
            "UPDATE jobs SET cancel_requested = 1, preempted = 0 WHERE batch_id = ?1 AND state IN {}",
            jobs::ACTIVE_STATES
        ),
        [&batch_id],
    )?;
    println!(
        "{}",
        t!(
            "Batch {batch_id}: {waiting} waiting piece(s) cancelled, {running} running piece(s) being stopped.",
            "Lote {batch_id}: {waiting} trozo(s) en espera cancelados, {running} trozo(s) en marcha parándose."
        )
    );
    Ok((waiting, running))
}

/// `fusion batch fetch`: the results of all its pieces in one folder.
/// Only once every piece completed; two pieces that wrote the same path
/// with different contents are an error, never one overwriting the other.
pub fn fetch_batch(data_dir: &Path, batch: &str, dir: Option<PathBuf>) -> Result<()> {
    let connection = open_database(data_dir)?;
    let batch_id = resolve_batch(&connection, batch)?;
    let rows = piece_rows(&connection, &batch_id)?;
    let missing: Vec<String> = rows
        .iter()
        .filter(|row| row.state != "completed")
        .map(|row| format!("{}-{} ({})", row.first, row.last, row.state))
        .collect();
    if !missing.is_empty() {
        let (count, list) = (missing.len(), missing.join(", "));
        bail!(
            "{}",
            t!(
                "{count} piece(s) of batch {batch_id} are not completed: {list}",
                "{count} trozo(s) del lote {batch_id} no están terminados: {list}"
            )
        );
    }
    let mut merged: BTreeMap<String, artifact::Entry> = BTreeMap::new();
    for row in &rows {
        for entry in jobs::manifest(&connection, &row.job_id, "outputs_json")? {
            match merged.get(&entry.path) {
                Some(earlier) if earlier.sha256 != entry.sha256 => bail!(
                    "{}",
                    t!(
                        "two pieces wrote {} with different contents (the piece {}-{} is one): name each piece's results apart, e.g. with {{first}}",
                        "dos trozos escribieron {} con contenido distinto (uno es el trozo {}-{}): nombra aparte los resultados de cada trozo, por ejemplo con {{first}}",
                        entry.path,
                        row.first,
                        row.last
                    )
                ),
                _ => {
                    merged.insert(entry.path.clone(), entry);
                }
            }
        }
    }
    let outputs: Vec<artifact::Entry> = merged.into_values().collect();
    let dir = dir.unwrap_or_else(|| PathBuf::from(&batch_id));
    jobs::write_outputs(data_dir, &outputs, &dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_split_into_pieces_without_gaps_or_overlaps() {
        assert_eq!(parse_range("1-100").unwrap(), (1, 100));
        assert_eq!(parse_range("7").unwrap(), (7, 7));
        assert!(parse_range("10-1").is_err());
        assert!(parse_range("a-b").is_err());
        assert!(parse_range("0-18446744073709551615").is_err());
        assert_eq!(pieces(1, 10, 4), [(1, 4), (5, 8), (9, 10)]);
        assert_eq!(pieces(5, 5, 3), [(5, 5)]);
        assert_eq!(pieces(0, u64::MAX, u64::MAX).len(), 2);
        let all = pieces(1, 100, 7);
        assert_eq!(all.first().unwrap().0, 1);
        assert_eq!(all.last().unwrap().1, 100);
        assert!(all.windows(2).all(|pair| pair[0].1 + 1 == pair[1].0));
    }

    #[test]
    fn per_auto_aims_at_pieces_of_seconds_but_keeps_them_spread() {
        // No history: one at a time, as without --per.
        assert_eq!(choose_per(None, 2000, 20), 1);
        // 10 ms per number: 300 would make 7 pieces; 4 per thread of 20
        // asks for 80 at least, so 25.
        assert_eq!(choose_per(Some(10.0), 2000, 20), 25);
        // With a million numbers the 3 s target wins.
        assert_eq!(choose_per(Some(10.0), 1_000_000, 20), 300);
        // Long numbers (5 s each): one per piece.
        assert_eq!(choose_per(Some(5000.0), 40, 20), 1);
        // No Worker seen: still a number, never zero.
        assert_eq!(choose_per(Some(10.0), 10, 0), 3);
        // Never more pieces than a batch may have.
        assert_eq!(choose_per(Some(1e9), 1_000_000, 20), 100);
    }
}
