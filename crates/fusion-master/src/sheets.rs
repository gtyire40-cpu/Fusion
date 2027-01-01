//! Phase 7c: a big job split as its data sheet says, each piece with its own
//! files only, and its results joined. The same sheet, values and files give
//! the same pieces in the same order. The pieces are a normal batch
//! ([`crate::batch`]), tied to that sheet from the start.

use std::{
    collections::BTreeSet,
    fs,
    io::{BufWriter, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use fusion_build::{
    artifact::{self, Entry},
    sheet::{self, Collect, Kind, Outputs, Refused, Sheet, Split},
};
use fusion_i18n::t;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior::Immediate, params};

use crate::{
    batch::{self, MAX_PIECES},
    jobs::{self, Piece, SubmitOptions},
    now_unix_ms, open_database,
};

/// What to split and with what.
pub struct Request<'a> {
    /// The sheet, as its file has it.
    pub sheet: &'a [u8],
    /// The files of each `input` parameter: one, or several for the one that
    /// `files` splits by.
    pub inputs: Vec<(String, PathBuf)>,
    /// The other parameters. Those of a `range`, for the whole of it.
    pub values: Vec<(String, String)>,
    /// Numbers per piece of a `range`; `None`: as `--per auto`.
    pub per: Option<u64>,
    /// Its type, arguments and files are filled in here.
    pub options: SubmitOptions,
}

/// A batch just queued.
#[derive(Debug)]
pub struct Queued {
    pub batch_id: String,
    pub pieces: u64,
}

/// A stretch of a file here that becomes a job's file.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Part {
    source: PathBuf,
    /// Its name in in/.
    name: String,
    /// `None`: the whole file.
    offset: Option<u64>,
    size: u64,
}

/// One piece, before anything is copied.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Planned {
    first: u64,
    last: u64,
    values: Vec<String>,
    /// What only it gets.
    own: Option<Part>,
}

fn wrong(why: String) -> anyhow::Error {
    Refused::new("F11", why).into()
}

fn part(source: &Path) -> Result<Part> {
    let metadata = fs::metadata(source).with_context(|| source.display().to_string())?;
    if !metadata.is_file() {
        bail!(wrong(t!(
            "{} is not a regular file",
            "{} no es un archivo normal",
            source.display()
        )));
    }
    let name = source.file_name().unwrap_or_default().to_string_lossy();
    Ok(Part {
        source: source.to_owned(),
        name: name.into_owned(),
        offset: None,
        size: metadata.len(),
    })
}

/// The files every piece gets, and the pieces. Reads no file and copies
/// nothing; each piece is checked as its Worker will.
fn plan(
    data_dir: &Path,
    sheet: &Sheet,
    request: &Request<'_>,
) -> Result<(Vec<Part>, Vec<Planned>)> {
    for name in request
        .inputs
        .iter()
        .map(|(name, _)| name)
        .chain(request.values.iter().map(|(name, _)| name))
    {
        if !sheet.params.iter().any(|param| param.name == *name) {
            let known: Vec<_> = sheet.params.iter().map(|one| one.name.as_str()).collect();
            bail!(wrong(t!(
                "{} has no parameter {name:?} (it has: {})",
                "{} no tiene el parámetro {name:?} (tiene: {})",
                sheet.name,
                known.join(", ")
            )));
        }
    }
    let split_by = match sheet.split {
        Split::Files { input } | Split::Blocks { input, .. } => Some(input),
        Split::None | Split::Range { .. } => None,
    };
    let many = matches!(sheet.split, Split::Files { .. });
    let mut shared = Vec::new();
    let mut own = Vec::new();
    let mut values = Vec::new();
    for (at, param) in sheet.params.iter().enumerate() {
        let name = &param.name;
        let files: Vec<&PathBuf> = request
            .inputs
            .iter()
            .filter_map(|(of, file)| (of == name).then_some(file))
            .collect();
        let given: Vec<&String> = request
            .values
            .iter()
            .filter_map(|(of, value)| (of == name).then_some(value))
            .collect();
        let is_input = matches!(param.kind, Kind::Input { .. });
        let split = split_by == Some(at);
        let good = match (is_input, files.len(), given.len()) {
            (true, 1, 0) | (false, 0, 1) => true,
            (true, 2.., 0) => split && many,
            _ => false,
        };
        if !good {
            bail!(wrong(match (is_input, split && many) {
                (true, true) => t!(
                    "{name:?} takes one or more files",
                    "{name:?} lleva uno o más archivos"
                ),
                (true, false) => t!("{name:?} takes one file", "{name:?} lleva un archivo"),
                (false, _) => t!("{name:?} takes one value", "{name:?} lleva un valor"),
            }));
        }
        if split {
            own = files
                .into_iter()
                .map(|file| part(file))
                .collect::<Result<_>>()?;
            // Each piece puts its own here.
            values.push(String::new());
        } else if is_input {
            let file = part(files[0])?;
            values.push(file.name.clone());
            shared.push(file);
        } else {
            values.push(given[0].clone());
        }
    }
    let one = |at: u64, own: Part, input: usize| {
        let mut values = values.clone();
        values[input].clone_from(&own.name);
        Planned {
            first: at,
            last: at,
            values,
            own: Some(own),
        }
    };
    if request.per.is_some() && !matches!(sheet.split, Split::Range { .. }) {
        bail!(wrong(t!(
            "--per is for a sheet that splits by numbers (\"range\"); this one says itself what goes in each piece",
            "--per es para una ficha que parte por números (\"range\"); esta ya dice qué va en cada trozo"
        )));
    }
    let pieces: Vec<Planned> = match sheet.split {
        Split::None => vec![Planned {
            first: 0,
            last: 0,
            values,
            own: None,
        }],
        Split::Range { first, last } => {
            let number = |at: usize| values[at].parse::<u64>().ok();
            match (number(first), number(last)) {
                (Some(from), Some(to)) if from <= to => {
                    batch::split_range(data_dir, &sheet.name, (from, to), request.per)?
                        .1
                        .into_iter()
                        .map(|(from, to)| {
                            let mut values = values.clone();
                            values[first] = from.to_string();
                            values[last] = to.to_string();
                            Planned {
                                first: from,
                                last: to,
                                values,
                                own: None,
                            }
                        })
                        .collect()
                }
                // Refused below, saying which one and why.
                _ => vec![Planned {
                    first: 0,
                    last: 0,
                    values,
                    own: None,
                }],
            }
        }
        Split::Files { input } => {
            own.sort_by(|a, b| a.name.cmp(&b.name));
            few_enough(own.len() as u64)?;
            (0..)
                .zip(own)
                .map(|(at, file)| one(at, file, input))
                .collect()
        }
        Split::Blocks { input, mib } => {
            let whole = own.remove(0);
            let block = mib << 20;
            if whole.size == 0 {
                bail!(wrong(t!(
                    "{} is empty: there is nothing to split",
                    "{} está vacío: no hay nada que partir",
                    whole.source.display()
                )));
            }
            let count = whole.size.div_ceil(block);
            few_enough(count)?;
            (0..count)
                .map(|at| {
                    let offset = at * block;
                    let own = Part {
                        source: whole.source.clone(),
                        name: format!("{at:06}"),
                        offset: Some(offset),
                        size: block.min(whole.size - offset),
                    };
                    one(at, own, input)
                })
                .collect()
        }
    };
    let mut names = BTreeSet::new();
    let all = shared
        .iter()
        .chain(pieces.iter().filter_map(|one| one.own.as_ref()));
    for part in all {
        if !names.insert(&part.name) {
            bail!(wrong(t!(
                "two files are called {:?}: their results would be mixed up",
                "hay dos archivos que se llaman {:?}: sus resultados se confundirían",
                part.name
            )));
        }
    }
    for piece in &pieces {
        sheet.build(&piece.values, "in", "out")?;
        let files = shared.iter().chain(&piece.own);
        artifact::check_manifest(
            &files
                .map(|part| entry(part, "0".repeat(64)))
                .collect::<Vec<_>>(),
        )?;
    }
    Ok((shared, pieces))
}

fn few_enough(pieces: u64) -> Result<()> {
    if pieces > MAX_PIECES {
        bail!(wrong(t!(
            "that makes {pieces} pieces (at most {MAX_PIECES})",
            "eso da {pieces} trozos (como mucho {MAX_PIECES})"
        )));
    }
    Ok(())
}

fn entry(part: &Part, sha256: String) -> Entry {
    Entry {
        path: part.name.clone(),
        sha256,
        size: part.size,
        executable: false,
    }
}

/// What tells that a file is still the same one.
fn mark(source: &Path) -> Result<(u64, u64, u64, i64, i64)> {
    let now = fs::metadata(source).with_context(|| source.display().to_string())?;
    Ok((
        now.dev(),
        now.ino(),
        now.len(),
        now.mtime(),
        now.mtime_nsec(),
    ))
}

/// Copies `part` into the store.
fn store_part(store: &artifact::Store, part: &Part) -> Result<Entry> {
    let (sha256, size) = match part.offset {
        Some(offset) => store.add_part(&part.source, offset, part.size)?,
        None => store.add_file(&part.source)?,
    };
    let entry = entry(part, sha256);
    ensure!(size == part.size, "{}", changed(&part.source));
    Ok(entry)
}

fn changed(source: &Path) -> String {
    t!(
        "{} changed while it was being read: nothing was queued",
        "{} cambió mientras se leía: no se ha encolado nada",
        source.display()
    )
}

/// Splits, stores and queues. All the pieces, or none.
pub fn submit(data_dir: &Path, request: Request<'_>) -> Result<Queued> {
    let sheet = sheet::read(request.sheet)?;
    let (shared, pieces) = plan(data_dir, &sheet, &request)?;
    let count = pieces.len() as u64;
    let batch_id = uuid::Uuid::new_v4().to_string();
    let queue = |connection: &Connection, piece: &Planned, inputs: &[Entry]| {
        let options = SubmitOptions {
            job_type: sheet.name.clone(),
            args: piece.values.clone(),
            ..request.options.clone()
        };
        let place = Piece {
            batch_id: &batch_id,
            first: piece.first,
            last: piece.last,
            pieces: count,
        };
        jobs::queue_piece(connection, options, inputs, Some(place))
    };
    let mut connection = open_database(data_dir)?;
    // Tried without its files, and undone: nothing is copied for a batch
    // that is refused anyway.
    let trial = connection.transaction_with_behavior(Immediate)?;
    queue(&trial, &pieces[0], &[])?;
    trial.rollback()?;

    // Outside any transaction: gigabytes take minutes.
    let inputs = store_all(data_dir, &shared, &pieces)?;

    let transaction = connection.transaction_with_behavior(Immediate)?;
    // Running a file does not change which one its name means: importing does.
    transaction.execute(
        "INSERT INTO sheets (sha256, name, content, added_ms)
         VALUES (?1, ?2, ?3, CASE WHEN EXISTS (SELECT 1 FROM sheets WHERE name = ?2) THEN 0 ELSE ?4 END)
         ON CONFLICT (sha256) DO NOTHING",
        params![sheet.sha256, sheet.name, request.sheet, now_unix_ms()?],
    )?;
    for (piece, inputs) in pieces.iter().zip(&inputs) {
        queue(&transaction, piece, inputs)?;
    }
    transaction.execute(
        "UPDATE jobs SET req_sheet = ?2 WHERE batch_id = ?1",
        params![batch_id, sheet.sha256],
    )?;
    transaction.commit()?;
    Ok(Queued {
        batch_id,
        pieces: count,
    })
}

/// Far below the hour after which the cleanup deletes what no job asks for.
const RENEW_EVERY: Duration = Duration::from_secs(600);

/// Counts them as new for the cleanup.
fn renew(store: &artifact::Store, stored: &BTreeSet<String>) -> Result<()> {
    for sha256 in stored {
        ensure!(
            store.renew(sha256)?,
            "{}",
            t!(
                "a file of the batch was deleted from the store meanwhile: send it again",
                "un archivo del lote se borró del almacén mientras tanto: envíalo otra vez"
            )
        );
    }
    Ok(())
}

/// Copies every file into the store; returns those of each piece.
fn store_all(data_dir: &Path, shared: &[Part], pieces: &[Planned]) -> Result<Vec<Vec<Entry>>> {
    let store = jobs::artifact_store(data_dir);
    let all = || {
        shared
            .iter()
            .chain(pieces.iter().filter_map(|piece| piece.own.as_ref()))
    };
    artifact::ensure_room(store.dir(), all().map(|part| part.size).sum())?;
    let sources: BTreeSet<&PathBuf> = all().map(|part| &part.source).collect();
    let marks = |sources: &BTreeSet<&PathBuf>| -> Result<Vec<_>> {
        sources.iter().map(|source| mark(source)).collect()
    };
    let before = marks(&sources)?;
    // The cleanup deletes what no job asks for after an hour, and no job
    // asks for these yet.
    let mut stored: BTreeSet<String> = BTreeSet::new();
    let mut renewed = Instant::now();
    let mut keep = |part: &Part| -> Result<Entry> {
        if renewed.elapsed() >= RENEW_EVERY {
            renew(&store, &stored)?;
            renewed = Instant::now();
        }
        // Another batch may be filling the disk at the same time.
        artifact::ensure_room(store.dir(), part.size)?;
        let entry = store_part(&store, part)?;
        stored.insert(entry.sha256.clone());
        Ok(entry)
    };
    let shared: Vec<Entry> = shared.iter().map(&mut keep).collect::<Result<_>>()?;
    let mut inputs = Vec::with_capacity(pieces.len());
    for piece in pieces {
        let mut files = shared.clone();
        if let Some(own) = &piece.own {
            files.push(keep(own)?);
        }
        inputs.push(files);
    }
    // One block from before a change and another from after it would be a
    // file that never was.
    for ((source, was), is) in sources.iter().zip(before).zip(marks(&sources)?) {
        ensure!(was == is, "{}", changed(source));
    }
    renew(&store, &stored)?;
    Ok(inputs)
}

/// Keeps a sheet in the Master, checked: `fusion type run` finds it by name.
pub fn import(data_dir: &Path, file: &Path) -> Result<()> {
    let bytes = fs::read(file).with_context(|| file.display().to_string())?;
    let sheet = sheet::read(&bytes)?;
    // The last one imported with a name is the one that name means.
    open_database(data_dir)?.execute(
        "INSERT INTO sheets (sha256, name, content, added_ms) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (sha256) DO UPDATE SET added_ms = excluded.added_ms",
        params![sheet.sha256, sheet.name, bytes, now_unix_ms()?],
    )?;
    println!(
        "{}",
        t!(
            "Sheet {} kept ({}). It only says how to split and join: each Worker runs it if its owner authorises that same file (fusion worker types add).",
            "Ficha {} guardada ({}). Solo dice cómo partir y unir: cada Worker la ejecuta si su dueño autoriza ese mismo archivo (fusion worker types add).",
            sheet.name,
            crate::assign::sheet_name(&sheet.sha256)
        )
    );
    Ok(())
}

/// The sheets kept, the last of each name first.
pub fn list(data_dir: &Path) -> Result<()> {
    let connection = open_database(data_dir)?;
    let mut statement = connection
        .prepare("SELECT name, sha256, content FROM sheets ORDER BY name, added_ms DESC")?;
    let mut rows = statement.query([])?;
    let mut last = String::new();
    while let Some(row) = rows.next()? {
        let (name, sha256, content): (String, String, Vec<u8>) =
            (row.get(0)?, row.get(1)?, row.get(2)?);
        let old = if name == last {
            t!(" (an earlier one)", " (una anterior)")
        } else {
            String::new()
        };
        println!("{name} {}{old}", crate::assign::sheet_name(&sha256));
        if name != last {
            match sheet::read(&content) {
                Ok(sheet) => {
                    for param in sheet.params {
                        println!("  {}: {}", param.name, param.kind.describe());
                    }
                }
                // Kept by another version: the rest are still listed.
                Err(error) => println!("  {error:#}"),
            }
        }
        last = name;
    }
    if last.is_empty() {
        println!(
            "{}",
            t!(
                "No sheets kept. Keep one with: fusion type import FILE.json",
                "No hay fichas guardadas. Guarda una con: fusion type import ARCHIVO.json"
            )
        );
    }
    Ok(())
}

/// What `fusion type run` was asked for.
pub struct Run {
    /// A sheet kept with `import`, by its name, or its .json file.
    pub sheet: String,
    /// `name=file`; a folder stands for the files right in it.
    pub inputs: Vec<String>,
    /// `name=value`.
    pub values: Vec<String>,
    pub per: Option<u64>,
    /// `None`: only queued.
    pub out: Option<PathBuf>,
    pub options: SubmitOptions,
}

/// `fusion type run`: splits, queues, waits and joins.
pub fn run(data_dir: &Path, run: Run) -> Result<()> {
    let bytes = if run.sheet.ends_with(".json") {
        fs::read(&run.sheet).with_context(|| run.sheet.clone())?
    } else {
        open_database(data_dir)?
            .query_row(
                "SELECT content FROM sheets WHERE name = ?1 ORDER BY added_ms DESC LIMIT 1",
                [&run.sheet],
                |row| row.get(0),
            )
            .optional()?
            .with_context(|| {
                t!(
                    "no sheet called {:?} is kept here: fusion type import FILE.json",
                    "no hay ninguna ficha guardada que se llame {:?}: fusion type import ARCHIVO.json",
                    run.sheet
                )
            })?
    };
    let sheet = sheet::read(&bytes)?;
    // Before hours of work, not after them.
    if let Some(out) = &run.out {
        ensure!(fs::symlink_metadata(out).is_err(), "{}", there(out));
        writable(out)?;
    }
    let given = run
        .inputs
        .iter()
        .map(|text| pair(text).map(|(name, file)| (name, PathBuf::from(file))))
        .collect::<Result<Vec<_>>>()?;
    let inputs = inputs_of(&sheet, given)?;
    jobs::say_fit(
        data_dir,
        &SubmitOptions {
            job_type: sheet.name.clone(),
            ..run.options.clone()
        },
    )?;
    let queued = submit(
        data_dir,
        Request {
            sheet: &bytes,
            inputs,
            values: run
                .values
                .iter()
                .map(|text| pair(text))
                .collect::<Result<_>>()?,
            per: run.per,
            options: run.options,
        },
    )?;
    let (id, pieces) = (&queued.batch_id, queued.pieces);
    println!(
        "{}",
        t!(
            "Batch {id} queued: {} in {pieces} piece(s).",
            "Lote {id} en cola: {} en {pieces} trozo(s).",
            sheet.name
        )
    );
    let Some(out) = run.out else {
        println!(
            "{}",
            t!(
                "When it ends, join its results with: fusion type collect {id} PATH",
                "Cuando acabe, une sus resultados con: fusion type collect {id} RUTA"
            )
        );
        return Ok(());
    };
    println!(
        "{}",
        t!(
            "Waiting for it (Ctrl+C stops waiting, not the batch; then: {})",
            "Esperando (Ctrl+C deja de esperar, el lote sigue; luego: {})",
            collect_command(data_dir, id, &out)
        )
    );
    crate::render::wait(data_dir, id)?;
    collect_or_how(data_dir, id, &out)
}

/// The files given for each input: a folder stands for the files right in
/// it that end as the sheet asks.
pub(crate) fn inputs_of(
    sheet: &Sheet,
    given: Vec<(String, PathBuf)>,
) -> Result<Vec<(String, PathBuf)>> {
    let mut inputs = Vec::new();
    for (name, file) in given {
        if file.is_dir() {
            let end = sheet.params.iter().find_map(|param| match &param.kind {
                Kind::Input { ends_with } if param.name == name => ends_with.as_deref(),
                _ => None,
            });
            inputs.extend(
                files_in(&file, end)?
                    .into_iter()
                    .map(|file| (name.clone(), file)),
            );
        } else {
            inputs.push((name, file));
        }
    }
    Ok(inputs)
}

/// What `submit` would refuse, said before anything is copied.
pub(crate) fn check(data_dir: &Path, request: &Request<'_>) -> Result<()> {
    plan(data_dir, &sheet::read(request.sheet)?, request).map(|_| ())
}

fn pair(text: &str) -> Result<(String, String)> {
    let Some((name, value)) = text.split_once('=') else {
        bail!(wrong(t!(
            "{text:?}: write NAME=VALUE",
            "{text:?}: escribe NOMBRE=VALOR"
        )));
    };
    Ok((name.to_owned(), value.to_owned()))
}

/// The files right in a folder, those that end as the sheet asks. Hidden
/// ones and other folders do not count.
fn files_in(dir: &Path, end: Option<&str>) -> Result<Vec<PathBuf>> {
    let (mut files, mut left) = (Vec::new(), 0);
    for entry in fs::read_dir(dir).with_context(|| dir.display().to_string())? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if !path.is_file() || name.starts_with('.') {
            continue;
        }
        if end.is_none_or(|end| name.ends_with(end)) {
            files.push(path);
        } else {
            left += 1;
        }
    }
    // A camera's .MP4 is not a .mp4: said, or it would be missed later.
    if let (Some(end), 1..) = (end, left) {
        println!(
            "{}",
            t!(
                "{}: {left} file(s) left out, they do not end in {end}",
                "{}: {left} archivo(s) se quedan fuera, no acaban en {end}",
                dir.display()
            )
        );
    }
    if files.is_empty() {
        bail!(wrong(t!(
            "{}: there is no file for it there",
            "{}: ahí no hay ningún archivo que le sirva",
            dir.display()
        )));
    }
    Ok(files)
}

/// The order that joins a batch, to be copied as it is.
pub(crate) fn collect_command(data_dir: &Path, id: &str, out: &Path) -> String {
    crate::render::batch_command(data_dir, "type collect", id, Some(out))
}

/// Joins a batch that ended; if that fails, says how to try again.
pub(crate) fn collect_or_how(data_dir: &Path, id: &str, out: &Path) -> Result<()> {
    collect(data_dir, id, out).map_err(|error| {
        let collect = collect_command(data_dir, id, out);
        anyhow::anyhow!(t!(
            "the work is done, only joining it failed ({error:#}); to try again: {collect}",
            "el trabajo está hecho, solo ha fallado al unirlo ({error:#}); para repetirlo: {collect}"
        ))
    })
}

/// Whether a result can be written as `out`: folders missing are made then.
pub(crate) fn writable(out: &Path) -> Result<()> {
    let folder = artifact::nearest(out);
    tempfile::tempfile_in(folder).with_context(|| {
        t!(
            "the result cannot be written in {}",
            "no se puede escribir el resultado en {}",
            folder.display()
        )
    })?;
    Ok(())
}

fn there(out: &Path) -> String {
    t!(
        "{} already exists: nothing was written",
        "{} ya existe: no se ha escrito nada",
        out.display()
    )
}

/// Joins the results of a whole batch into `out` as its sheet says: a folder
/// or one file. What is there already is never touched, and `out` appears
/// whole or not at all.
pub fn collect(data_dir: &Path, batch: &str, out: &Path) -> Result<()> {
    let connection = open_database(data_dir)?;
    let batch_id = batch::resolve_batch(&connection, batch)?;
    let content: Option<Vec<u8>> = connection
        .query_row(
            "SELECT content FROM sheets WHERE sha256 =
                 (SELECT req_sheet FROM jobs WHERE batch_id = ?1 LIMIT 1)",
            [&batch_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(content) = content else {
        bail!(t!(
            "batch {batch_id} was not split with a sheet: use fusion batch fetch",
            "el lote {batch_id} no se partió con una ficha: usa fusion batch fetch"
        ));
    };
    let sheet = sheet::read(&content)?;
    let judged = batch::judge(&connection, data_dir, &batch_id)?;
    if judged.expired() {
        bail!("{}", jobs::results_deleted());
    }
    if let Some(why) = judged.lacks() {
        bail!(t!(
            "batch {batch_id} is not complete, nothing was joined.\n{why}\nfusion batch retry {batch_id} repeats the pieces that can be repeated",
            "el lote {batch_id} no está completo, no se ha unido nada.\n{why}\nfusion batch retry {batch_id} repite los trozos que se puedan repetir"
        ));
    }
    // Its Worker looked already; nobody relies on that here.
    let mut names = BTreeSet::new();
    let mut total = 0u64;
    for (piece, files) in judged.pieces.iter().zip(&judged.files) {
        let (first, last) = piece.range();
        let expected = match sheet.outputs {
            Outputs::Files(files) => files,
            Outputs::Range => last - first + 1,
        };
        if files.len() as u64 != expected {
            bail!(Refused::new(
                "F13",
                t!(
                    "piece {first}-{last} left {} file(s) and its sheet says {expected}",
                    "el trozo {first}-{last} dejó {} archivo(s) y su ficha dice {expected}",
                    files.len()
                )
            ));
        }
        // These paths are written on this machine.
        artifact::check_manifest(files)?;
        for file in files {
            total = total.saturating_add(file.size);
            if sheet.collect == Collect::Folder && !names.insert(&file.path) {
                bail!(t!(
                    "two pieces left a file called {:?} (piece {first}-{last} is one): nothing was joined",
                    "dos trozos dejaron un archivo llamado {:?} (uno es el trozo {first}-{last}): no se ha unido nada",
                    file.path
                ));
            }
        }
    }
    let there = || there(out);
    ensure!(fs::symlink_metadata(out).is_err(), "{}", there());
    // Beside it, so that it only has to change its name.
    let beside = match out.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    artifact::ensure_room(beside, total)?;
    fs::create_dir_all(beside).with_context(|| beside.display().to_string())?;
    let store = jobs::artifact_store(data_dir);
    let files = judged.files.iter().flatten();
    match sheet.collect {
        Collect::Concat => {
            let whole = tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o666))
                .tempfile_in(beside)?;
            let mut whole = BufWriter::new(whole);
            for file in files {
                store
                    .copy_to(&file.sha256, &mut whole)
                    .with_context(|| file.path.clone())?;
            }
            whole.flush()?;
            let whole = whole.into_inner().map_err(|error| error.into_error())?;
            whole.as_file().sync_all()?;
            whole.persist_noclobber(out).with_context(there)?;
        }
        Collect::Folder => {
            let folder = tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o777))
                .tempdir_in(beside)?;
            jobs::extract_all(&store, files, folder.path())?;
            // Over a folder with something in it, it fails.
            fs::rename(folder.path(), out).with_context(there)?;
            let _ = folder.keep();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    fn sheet_by(split: &str, collect: &str) -> String {
        let outputs = if split.contains("range") {
            "\"range\""
        } else {
            "1"
        };
        format!(
            r#"{{ "format": 1, "name": "tool", "idempotent": true,
              "version": {{ "args": ["-v"], "line_starts": "tool " }},
              "params": [
                {{ "name": "data", "kind": "input" }},
                {{ "name": "key", "kind": "input", "ends_with": ".key" }},
                {{ "name": "first", "kind": "integer", "min": 0, "max": 90 }},
                {{ "name": "last", "kind": "integer", "min": 0, "max": 90, "not_below": "first" }}
              ],
              "command": ["{{in}}/{{data}}", "{{in}}/{{key}}", "{{first}}", "{{last}}", "{{out}}"],
              "outputs": {{ "files": {outputs} }},
              "split": {{ {split} }}, "collect": {{ "as": "{collect}" }} }}"#
        )
    }

    const BLOCKS: &str = r#""by": "blocks", "input": "data", "mib": 1"#;
    const FILES: &str = r#""by": "files", "input": "data""#;
    const RANGE: &str = r#""by": "range", "first": "first", "last": "last""#;

    /// A piece: job, first, last, arguments and input files.
    type Sent = (String, u64, u64, Vec<String>, Vec<Entry>);

    struct Lab {
        dir: tempfile::TempDir,
        connection: Connection,
    }

    impl Lab {
        fn new() -> Result<Self> {
            let dir = tempfile::tempdir()?;
            crate::initialize_database(dir.path())?;
            fs::write(dir.path().join("a.key"), "key")?;
            let connection = open_database(dir.path())?;
            Ok(Self { dir, connection })
        }

        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.dir.path().join(name);
            fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            fs::write(&path, bytes).expect("file");
            path
        }

        fn request<'a>(&self, sheet: &'a str, data: &[PathBuf]) -> Request<'a> {
            let mut inputs = vec![("key".to_owned(), self.dir.path().join("a.key"))];
            inputs.extend(data.iter().map(|file| ("data".to_owned(), file.clone())));
            Request {
                sheet: sheet.as_bytes(),
                inputs,
                values: [("first", "1"), ("last", "9")]
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
                    .to_vec(),
                per: sheet.contains(r#""by": "range""#).then_some(4),
                options: SubmitOptions {
                    node: None,
                    job_type: String::new(),
                    args: Vec::new(),
                    timeout_secs: None,
                    retries: 3,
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
                    files: Vec::new(),
                    type_version: None,
                    network: None,
                    useful_for_secs: None,
                    not_before_ms: None,
                },
            }
        }

        fn pieces(&self, batch: &str) -> Vec<Sent> {
            self.connection
                .prepare(
                    "SELECT job_id, batch_first, batch_last, args_json, inputs_json FROM jobs
                     WHERE batch_id = ?1 AND batch_pieces = (SELECT COUNT(*) FROM jobs WHERE batch_id = ?1)
                     ORDER BY batch_first",
                )
                .and_then(|mut all| {
                    all.query_map([batch], |row| {
                        let json = |at| row.get::<_, String>(at);
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            serde_json::from_str(&json(3)?).expect("args"),
                            serde_json::from_str(&json(4)?).expect("inputs"),
                        ))
                    })?
                    .collect()
                })
                .expect("pieces")
        }

        fn content(&self, sha256: &str) -> Vec<u8> {
            let mut bytes = Vec::new();
            jobs::artifact_store(self.dir.path())
                .copy_to(sha256, &mut bytes)
                .expect("stored");
            bytes
        }

        /// Ends a piece as if a Worker had left `files`.
        fn complete(&self, job: &str, files: &[(&str, &[u8])]) -> Result<()> {
            let store = jobs::artifact_store(self.dir.path());
            let mut outputs = Vec::new();
            for (name, bytes) in files {
                let (sha256, size) = store.add_file(&self.file("result", bytes))?;
                outputs.push(Entry {
                    path: (*name).to_owned(),
                    sha256,
                    size,
                    executable: false,
                });
            }
            self.connection.execute(
                "UPDATE jobs SET state = 'completed', started_ms = 1, finished_ms = ?3,
                        outputs_json = ?2 WHERE job_id = ?1",
                params![job, serde_json::to_string(&outputs)?, now_unix_ms()?],
            )?;
            Ok(())
        }

        fn count(&self, table: &str) -> i64 {
            self.connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("count")
        }

        /// An empty folder to join into.
        fn target(&self) -> tempfile::TempDir {
            tempfile::tempdir_in(self.dir.path()).expect("folder")
        }
    }

    fn noise(len: usize) -> Vec<u8> {
        let mut state = 7u64;
        (0..len)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                (state >> 56) as u8
            })
            .collect()
    }

    /// T5: the blocks cover the file, one after another, and each piece gets
    /// its own and what is for all.
    #[test]
    fn blocks_joined_are_the_file_and_each_piece_gets_only_its_own() -> Result<()> {
        let sheet = sheet_by(BLOCKS, "concat");
        for (len, expected) in [(1, 1), (MIB, 1), (MIB + 1, 2), (3 * MIB, 3)] {
            let lab = Lab::new()?;
            let bytes = noise(len as usize);
            let data = lab.file("mis datos.tar", &bytes);
            let queued = submit(lab.dir.path(), lab.request(&sheet, &[data.clone()]))?;
            assert_eq!(queued.pieces, expected);
            let pieces = lab.pieces(&queued.batch_id);
            assert_eq!(pieces.len() as u64, expected);
            let mut joined = Vec::new();
            for (at, (_, first, last, args, inputs)) in pieces.iter().enumerate() {
                assert_eq!((*first, *last), (at as u64, at as u64));
                let name = format!("{at:06}");
                assert_eq!(args[..], [&*name, "a.key", "1", "9"].map(str::to_owned));
                let names: Vec<_> = inputs.iter().map(|one| one.path.as_str()).collect();
                assert_eq!(names, ["a.key", &*name]);
                joined.extend(lab.content(&inputs[1].sha256));
            }
            assert!(joined == bytes, "{len}");
            let again = submit(lab.dir.path(), lab.request(&sheet, &[data]))?;
            let same = |batch: &str| {
                let pieces = lab.pieces(batch).into_iter();
                pieces
                    .map(|one| (one.1, one.2, one.3, one.4))
                    .collect::<Vec<_>>()
            };
            assert_eq!(same(&queued.batch_id), same(&again.batch_id));
            assert_eq!(lab.count("sheets"), 1);
        }
        Ok(())
    }

    #[test]
    fn files_go_one_to_a_piece_in_order_of_name() -> Result<()> {
        let lab = Lab::new()?;
        let sheet = sheet_by(FILES, "folder");
        let data = ["x/c.png", "b c.png", "a.png"].map(|name| lab.file(name, name.as_bytes()));
        let queued = submit(lab.dir.path(), lab.request(&sheet, &data))?;
        let pieces = lab.pieces(&queued.batch_id);
        for (piece, (name, text)) in pieces.iter().zip([
            ("a.png", "a.png"),
            ("b c.png", "b c.png"),
            ("c.png", "x/c.png"),
        ]) {
            assert_eq!(piece.3[0], name);
            assert_eq!((piece.4.len(), piece.4[1].path.as_str()), (2, name));
            assert_eq!(lab.content(&piece.4[1].sha256), text.as_bytes());
        }
        assert_eq!(pieces.len(), 3);
        Ok(())
    }

    #[test]
    fn a_kept_sheet_runs_by_name_and_the_last_one_wins() -> Result<()> {
        let lab = Lab::new()?;
        let dir = lab.dir.path();
        let old = sheet_by(FILES, "folder");
        let new = format!("{old}\n");
        let name = sheet::read(old.as_bytes())?.name;
        let run = |sheet: &str, input: &Path, out: Option<PathBuf>| {
            super::run(
                dir,
                Run {
                    sheet: sheet.to_owned(),
                    inputs: vec![
                        format!("data={}", input.display()),
                        format!("key={}", lab.dir.path().join("a.key").display()),
                    ],
                    values: vec!["first=1".to_owned(), "last=9".to_owned()],
                    per: None,
                    out,
                    options: lab.request(&old, &[]).options,
                },
            )
        };
        let folder = lab.target();
        fs::write(folder.path().join("one"), "1")?;
        fs::write(folder.path().join(".hidden"), "2")?;
        assert!(run(&name, folder.path(), None).is_err(), "not kept yet");
        for text in [&old, &new, &old] {
            let file = lab.file("sheet.json", text.as_bytes());
            import(dir, &file)?;
        }
        assert_eq!(lab.count("sheets"), 2);
        // A place that is taken is refused before anything is queued.
        let taken = run(&name, folder.path(), Some(folder.path().to_owned()));
        assert!(taken.is_err());
        let nowhere = run(&name, folder.path(), Some(dir.join("a.key/new/out")));
        assert!(nowhere.is_err());
        assert_eq!(lab.count("jobs"), 0);
        run(&name, folder.path(), None)?;
        assert_eq!(lab.count("jobs"), 1);
        let used: String =
            open_database(dir)?.query_row("SELECT req_sheet FROM jobs", [], |row| row.get(0))?;
        assert_eq!(used, sheet::read(old.as_bytes())?.sha256);
        // Running a file, known or not, does not change what the name means.
        for (count, text) in [(2, new.clone()), (3, format!("{old}\n\n"))] {
            let file = lab.file("sheet.json", text.as_bytes());
            run(&file.display().to_string(), folder.path(), None)?;
            assert_eq!(lab.count("sheets"), count);
        }
        run(&name, folder.path(), None)?;
        let used: String = open_database(dir)?.query_row(
            "SELECT req_sheet FROM jobs ORDER BY rowid DESC LIMIT 1",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(used, sheet::read(old.as_bytes())?.sha256);
        // One that this version cannot read does not hide the others.
        lab.connection
            .execute("INSERT INTO sheets VALUES ('00', 'aa', X'7B7D', 1)", [])?;
        list(dir)?;
        Ok(())
    }

    #[test]
    fn a_range_gives_each_piece_its_numbers_and_the_same_files() -> Result<()> {
        let lab = Lab::new()?;
        let data = [lab.file("d", b"data")];
        let sheet = sheet_by(RANGE, "folder");
        let queued = submit(lab.dir.path(), lab.request(&sheet, &data))?;
        let pieces = lab.pieces(&queued.batch_id);
        let ranges: Vec<_> = pieces
            .iter()
            .map(|one| (one.1, one.2, one.3[2].as_str(), one.3[3].as_str()))
            .collect();
        assert_eq!(
            ranges,
            [(1, 4, "1", "4"), (5, 8, "5", "8"), (9, 9, "9", "9")]
        );
        assert!(pieces.iter().all(|one| one.4.len() == 2));
        // Without splitting, a batch of one: joined the same way.
        let sheet = sheet_by(r#""by": "none""#, "concat");
        let queued = submit(lab.dir.path(), lab.request(&sheet, &data))?;
        let pieces = lab.pieces(&queued.batch_id);
        assert_eq!(pieces[0].3[..], ["d", "a.key", "1", "9"].map(str::to_owned));
        assert_eq!(pieces.len(), 1);
        Ok(())
    }

    /// Nothing is copied or queued for what is refused anyway.
    #[test]
    fn what_cannot_be_split_leaves_nothing_behind() -> Result<()> {
        let lab = Lab::new()?;
        let (blocks, files, range) = (
            sheet_by(BLOCKS, "concat"),
            sheet_by(FILES, "folder"),
            sheet_by(RANGE, "folder"),
        );
        let data = lab.file("d", b"data");
        let empty = lab.file("empty", b"");
        // Sparse: it takes no disk.
        let huge = lab.dir.path().join("huge");
        fs::File::create(&huge)?.set_len(MAX_PIECES * MIB + 1)?;
        let refused = |request: Request<'_>, says: &str| {
            let error = submit(lab.dir.path(), request).expect_err(says);
            let error = format!("{error:#}");
            assert!(error.contains(says), "{says}: {error}");
        };
        refused(lab.request(&blocks, &[empty]), "F11: ");
        refused(lab.request(&blocks, &[huge]), "10001 pieces");
        refused(lab.request(&blocks, &[]), "\"data\" takes one file");
        let two = [data.clone(), lab.file("e", b"e")];
        refused(lab.request(&blocks, &two), "\"data\" takes one file");
        refused(lab.request(&files, &[]), "one or more files");
        refused(
            lab.request(&files, &[data.clone(), lab.file("x/d", b"other")]),
            "two files are called \"d\"",
        );
        refused(
            lab.request(&files, &[lab.file("a.key", b"key")]),
            "two files are called \"a.key\"",
        );
        refused(lab.request(&files, &[lab.file("%d", b"x")]), "F11: ");
        refused(
            lab.request(&files, &[lab.dir.path().to_owned()]),
            "not a regular file",
        );
        refused(lab.request(&files, &[lab.dir.path().join("none")]), "none");
        let with = |sheet, change: &dyn Fn(&mut Request<'_>)| {
            let mut request = lab.request(sheet, &[data.clone()]);
            change(&mut request);
            request
        };
        let set = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        refused(
            with(&range, &|one| one.values.push(set("nope", "1"))),
            "no parameter \"nope\"",
        );
        refused(
            with(&range, &|one| one.values.push(set("first", "1"))),
            "\"first\" takes one value",
        );
        refused(
            with(&range, &|one| one.values.clear()),
            "\"first\" takes one value",
        );
        refused(
            with(&range, &|one| one.values[0].1 = "10".to_owned()),
            "is below",
        );
        refused(
            with(&range, &|one| one.values[1].1 = "91".to_owned()),
            "F11: last",
        );
        refused(with(&range, &|one| one.per = Some(0)), "--per");
        refused(with(&files, &|one| one.per = Some(4)), "--per is for");
        // What only the queue checks.
        refused(
            with(&range, &|one| one.options.timeout_secs = Some(0)),
            "timeout",
        );
        assert!(!jobs::artifact_store(lab.dir.path()).dir().exists());
        assert_eq!((lab.count("jobs"), lab.count("sheets")), (0, 0));
        Ok(())
    }

    #[test]
    fn a_file_that_changes_while_it_is_split_is_refused() -> Result<()> {
        let lab = Lab::new()?;
        let sheet = sheet_by(BLOCKS, "concat");
        let data = lab.file("d", &noise(MIB as usize + 9));
        let request = lab.request(&sheet, &[data]);
        let read = sheet::read(request.sheet)?;
        let (shared, pieces) = plan(lab.dir.path(), &read, &request)?;
        store_all(lab.dir.path(), &shared, &pieces)?;
        lab.file("d", &noise(MIB as usize + 8));
        let error = store_all(lab.dir.path(), &shared, &pieces).unwrap_err();
        assert!(error.to_string().contains("changed while"), "{error}");
        // Written over all the time, always as long: no size tells.
        let bytes = noise(4 * MIB as usize);
        let data = lab.file("d", &bytes);
        let writing = std::sync::atomic::AtomicBool::new(true);
        let split = std::thread::scope(|scope| {
            scope.spawn(|| {
                while writing.load(std::sync::atomic::Ordering::Relaxed) {
                    let mut file = fs::OpenOptions::new().write(true).open(&data);
                    let file = file.as_mut().expect("open");
                    file.write_all(&bytes[..9]).expect("written");
                }
            });
            let split = submit(lab.dir.path(), lab.request(&sheet, &[data.clone()]));
            writing.store(false, std::sync::atomic::Ordering::Relaxed);
            split
        });
        let error = split.unwrap_err();
        assert!(error.to_string().contains("changed while"), "{error}");
        assert_eq!(lab.count("jobs"), 0);
        Ok(())
    }

    /// Others can write in the database while a big file is copied.
    #[test]
    fn copying_never_locks_the_queue() -> Result<()> {
        let lab = Lab::new()?;
        let sheet = sheet_by(BLOCKS, "concat");
        let data = lab.file("d", &noise(12 * MIB as usize));
        let store = jobs::artifact_store(lab.dir.path()).dir().to_owned();
        lab.connection.busy_timeout(std::time::Duration::ZERO)?;
        let mut free = 0;
        std::thread::scope(|scope| -> Result<()> {
            let (dir, request) = (lab.dir.path(), lab.request(&sheet, &[data]));
            let split = scope.spawn(move || submit(dir, request));
            while !split.is_finished() {
                let copying = fs::read_dir(&store).is_ok_and(|files| files.count() > 2);
                if copying
                    && lab
                        .connection
                        .execute_batch("BEGIN IMMEDIATE; ROLLBACK")
                        .is_ok()
                {
                    free += i32::from(lab.count("jobs") == 0);
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            split.join().expect("thread")?;
            Ok(())
        })?;
        assert!(free > 0, "the database was locked all the time");
        Ok(())
    }

    /// A copy of hours: what was stored first is still there at the end.
    #[test]
    fn the_cleanup_leaves_what_a_batch_is_still_copying() -> Result<()> {
        let lab = Lab::new()?;
        let store = jobs::artifact_store(lab.dir.path());
        let mut stored = BTreeSet::new();
        for (name, text) in [("one", "1"), ("two", "2")] {
            stored.insert(store.add_file(&lab.file(name, text.as_bytes()))?.0);
        }
        let old = std::time::SystemTime::now() - Duration::from_secs(7200);
        let age = || -> Result<()> {
            for file in fs::read_dir(store.dir())? {
                let file = fs::File::options().append(true).open(file?.path())?;
                file.set_modified(old)?;
            }
            Ok(())
        };
        age()?;
        renew(&store, &stored)?;
        assert_eq!(jobs::clean_files(lab.dir.path())?, 0);
        age()?;
        assert_eq!(jobs::clean_files(lab.dir.path())?, 2);
        assert!(renew(&store, &stored).is_err());
        Ok(())
    }

    #[test]
    fn all_the_pieces_are_queued_or_none() -> Result<()> {
        let lab = Lab::new()?;
        lab.connection.execute_batch(
            "CREATE TRIGGER fails BEFORE INSERT ON jobs WHEN NEW.batch_first = 2
             BEGIN SELECT RAISE(ABORT, 'disk full'); END",
        )?;
        let data = lab.file("d", &noise(3 * MIB as usize));
        let sheet = sheet_by(BLOCKS, "concat");
        assert!(submit(lab.dir.path(), lab.request(&sheet, &[data])).is_err());
        assert_eq!((lab.count("jobs"), lab.count("sheets")), (0, 0));
        Ok(())
    }

    /// T6: joined only whole, and never over something else.
    #[test]
    fn results_are_joined_in_order_and_only_when_whole() -> Result<()> {
        let lab = Lab::new()?;
        let sheet = sheet_by(BLOCKS, "concat");
        let data = lab.file("d", &noise(2 * MIB as usize + 5));
        let batch = submit(lab.dir.path(), lab.request(&sheet, &[data]))?.batch_id;
        let jobs: Vec<String> = lab.pieces(&batch).into_iter().map(|one| one.0).collect();
        let place = lab.target();
        let out = place.path().join("whole");
        let refused = |says: &str| {
            let error = format!("{:#}", collect(lab.dir.path(), &batch, &out).unwrap_err());
            assert!(error.contains(says), "{says}: {error}");
            assert_eq!(fs::read_dir(place.path()).unwrap().count(), 0, "{says}");
        };
        // The last one first: their order is not that of ending.
        lab.complete(&jobs[2], &[("z", b"three")])?;
        lab.complete(&jobs[0], &[("z", b"one,")])?;
        refused("1-1 (queued)");
        lab.complete(&jobs[1], &[("z", b"two,"), ("more", b"x")])?;
        refused("F13: ");
        lab.complete(&jobs[1], &[])?;
        refused("F13: ");
        lab.complete(&jobs[1], &[("../z", b"two,")])?;
        refused("..");
        lab.complete(&jobs[1], &[("z", b"two,")])?;
        // Damaged on the disk, and gone.
        let store = jobs::artifact_store(lab.dir.path());
        let outputs = jobs::manifest(&lab.connection, &jobs[1], "outputs_json")?;
        let stored = store.path(&outputs[0].sha256).expect("stored");
        let good = fs::read(&stored)?;
        let (other, _) = store.add_file(&lab.file("result", b"other"))?;
        fs::copy(store.path(&other).expect("stored"), &stored)?;
        refused("SHA-256");
        fs::remove_file(&stored)?;
        refused("z (piece 1-1)");
        fs::write(&stored, good)?;

        collect(lab.dir.path(), &batch, &out)?;
        assert_eq!(fs::read(&out)?, b"one,two,three");
        // Whoever may read a new file here may read this one.
        let usual = fs::metadata(lab.file("usual", b""))?.permissions();
        assert_eq!(fs::metadata(&out)?.permissions(), usual);
        // Again: the same; over it, never.
        let again = place.path().join("again");
        collect(lab.dir.path(), &batch, &again)?;
        assert_eq!(fs::read(&again)?, b"one,two,three");
        fs::write(&out, "mine")?;
        assert!(collect(lab.dir.path(), &batch, &out).is_err());
        assert_eq!(fs::read(&out)?, b"mine");
        assert_eq!(fs::read_dir(place.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn a_folder_never_has_one_piece_over_another() -> Result<()> {
        let lab = Lab::new()?;
        let sheet = sheet_by(FILES, "folder");
        let data = ["a", "b"].map(|name| lab.file(name, name.as_bytes()));
        let batch = submit(lab.dir.path(), lab.request(&sheet, &data))?.batch_id;
        let jobs: Vec<String> = lab.pieces(&batch).into_iter().map(|one| one.0).collect();
        let place = lab.target();
        let out = place.path().join("all");
        lab.complete(&jobs[0], &[("x.webp", b"same")])?;
        // The same name (even the same bytes), and a file where the other
        // has a folder.
        for clash in ["x.webp", "x.webp/y"] {
            lab.complete(&jobs[1], &[(clash, b"same")])?;
            assert!(collect(lab.dir.path(), &batch, &out).is_err(), "{clash}");
            assert_eq!(fs::read_dir(place.path())?.count(), 0, "{clash}");
        }
        lab.complete(&jobs[1], &[("in/y.webp", b"other")])?;
        fs::create_dir(&out)?;
        assert!(collect(lab.dir.path(), &batch, &out).is_err());
        fs::remove_dir(&out)?;
        collect(lab.dir.path(), &batch, &out)?;
        assert_eq!(fs::read(out.join("x.webp"))?, b"same");
        assert_eq!(fs::read(out.join("in/y.webp"))?, b"other");
        assert_eq!(fs::read_dir(place.path())?.count(), 1);
        // The folders on the way are made.
        let out = place.path().join("new/one/all");
        writable(&out)?;
        collect(lab.dir.path(), &batch, &out)?;
        assert_eq!(fs::read(out.join("x.webp"))?, b"same");
        Ok(())
    }

    /// Tied to its sheet from the start, and for good: its values and how it
    /// is joined are of that one.
    #[test]
    fn a_split_batch_never_changes_its_sheet() -> Result<()> {
        let lab = Lab::new()?;
        let sheet = sheet_by(RANGE, "folder");
        let data = [lab.file("d", b"data")];
        let batch = submit(lab.dir.path(), lab.request(&sheet, &data))?.batch_id;
        lab.connection
            .execute("UPDATE jobs SET state = 'failed'", [])?;
        batch::retry_batch(lab.dir.path(), &batch, false)?;
        let tied: Vec<Option<String>> = lab
            .connection
            .prepare("SELECT DISTINCT req_sheet FROM jobs")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(tied, [Some(sheet::read(sheet.as_bytes())?.sha256)]);
        // One sent without a sheet says what to use.
        lab.connection
            .execute("UPDATE jobs SET req_sheet = ''", [])?;
        let error = collect(lab.dir.path(), &batch, Path::new("never")).unwrap_err();
        assert!(error.to_string().contains("batch fetch"), "{error}");
        Ok(())
    }
}
