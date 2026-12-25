//! Copies of the Master's database (S1).
//!
//! Hot copies with SQLite's backup API: consistent even while the Master
//! writes, and checked with `PRAGMA integrity_check` before being kept.
//! The running Master makes one a day and keeps the last [`KEEP`]; one is
//! made before every schema change; `fusion master backup` makes one when
//! asked and `fusion master restore` puts one back, keeping the database it
//! replaces.
//!
//! The database holds nodes, pairing requests, jobs and their output. The
//! CA (`ca.pem`, `ca-key.pem`) and the Master's certificate are files next
//! to it and are not in these copies: back them up apart, and keep
//! `ca-key.pem` private (whoever has it can create nodes).

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OpenFlags};

/// Daily copies kept.
pub const KEEP: usize = 7;
/// How old the newest daily copy may get.
const EVERY: Duration = Duration::from_secs(24 * 3600);
const DAILY_PREFIX: &str = "fusion-";
/// The copy a restore is about to put back. While it exists and the database
/// does not, a restore was cut short.
pub const RESTORING: &str = ".fusion.sqlite3.restoring";

pub fn database_path(data_dir: &Path) -> PathBuf {
    data_dir.join("fusion.sqlite3")
}

pub fn backups_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("backups")
}

/// `2026-12-06T10-20-30Z` for a moment (UTC), usable in file names.
fn timestamp(moment: SystemTime) -> String {
    let seconds = moment
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Days since 1970-01-01 to a civil date (H. Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}-{:02}-{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// Copies the database to `target` (which must not exist), checks the
/// copy and makes it private to the user.
pub fn copy_to(data_dir: &Path, target: &Path) -> Result<()> {
    copy_database(&database_path(data_dir), target)
}

fn copy_database(source: &Path, target: &Path) -> Result<()> {
    if !source.is_file() {
        bail!(
            "{}",
            fusion_i18n::t!(
                "no database at {}",
                "no hay base de datos en {}",
                source.display()
            )
        );
    }
    if target.exists() {
        bail!(
            "{}",
            fusion_i18n::t!("{} already exists", "{} ya existe", target.display())
        );
    }
    if let Some(dir) = target.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::DirBuilder::new()
            .recursive(true)
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
    }
    // Written under another name and renamed when complete and checked: a
    // copy cut short is never taken for a good one.
    let partial = target.with_extension("partial");
    let _ = fs::remove_file(&partial);
    let result = (|| -> Result<()> {
        let from = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("opening {}", source.display()))?;
        from.busy_timeout(Duration::from_secs(5))?;
        let mut to = Connection::open(&partial)?;
        fs::set_permissions(&partial, fs::Permissions::from_mode(0o600))?;
        {
            let backup = rusqlite::backup::Backup::new(&from, &mut to)?;
            backup.run_to_completion(256, Duration::from_millis(5), None)?;
        }
        // One self-contained file: a WAL copy opened later to check or
        // restore it would grow -wal and -shm files next to it.
        to.pragma_update(None, "journal_mode", "DELETE")?;
        check(&to)?;
        drop(to);
        // On disk before it takes a copy's name, and the name too.
        fs::File::open(&partial)?.sync_all()?;
        fs::rename(&partial, target)?;
        if let Some(dir) = target.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&partial);
        let _ = fs::remove_file(format!("{}-journal", partial.display()));
    }
    result.with_context(|| format!("copying the database to {}", target.display()))
}

/// The copy `copy` has as many rows in every table as `connection`'s
/// database. Only meaningful while nothing writes to it: before a schema
/// change, when clients refuse an older schema.
pub fn same_rows(connection: &Connection, copy: &Path) -> Result<()> {
    let counts = |connection: &Connection| -> Result<Vec<(String, i64)>> {
        let tables: Vec<String> = connection
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        tables
            .into_iter()
            .map(|table| {
                let rows = connection.query_row(
                    &format!("SELECT COUNT(*) FROM \"{}\"", table.replace('"', "\"\"")),
                    [],
                    |row| row.get(0),
                )?;
                Ok((table, rows))
            })
            .collect()
    };
    let copied = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (original, copied) = (counts(connection)?, counts(&copied)?);
    if original != copied {
        bail!(
            "{}",
            fusion_i18n::t!(
                "the copy {} does not have the same rows as the database",
                "la copia {} no tiene las mismas filas que la base de datos",
                copy.display()
            )
        );
    }
    Ok(())
}

/// Deletes copies cut short (`*.partial` and their `-journal`). Call it
/// holding the instance lock, before the Master makes copies: then the
/// copies only a Master makes (before a schema change, daily) are
/// leftovers of a killed one whatever their age. Any other (`fusion master
/// backup` runs beside a Master) goes once not written for 10 minutes: a
/// copy being made writes all the time.
pub fn remove_stale_partials(data_dir: &Path) {
    let Ok(entries) = fs::read_dir(backups_dir(data_dir)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let masters = name.starts_with("before-schema-") || name.starts_with(DAILY_PREFIX);
        let stale = masters
            || entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age >= Duration::from_secs(600));
        if stale && (name.ends_with(".partial") || name.ends_with(".partial-journal")) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// `PRAGMA integrity_check` must say `ok`.
fn check(connection: &Connection) -> Result<()> {
    let verdict: String = connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if verdict != "ok" {
        bail!(
            "{}",
            fusion_i18n::t!(
                "the copy is damaged: {verdict}",
                "la copia está dañada: {verdict}"
            )
        );
    }
    Ok(())
}

/// A copy in the backups directory named `<prefix><time>.sqlite3`.
pub fn make(data_dir: &Path, prefix: &str) -> Result<PathBuf> {
    let dir = backups_dir(data_dir);
    fs::DirBuilder::new()
        .recursive(true)
        .create(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let stamp = timestamp(SystemTime::now());
    let mut target = dir.join(format!("{prefix}{stamp}.sqlite3"));
    // Two in the same second (a test, a script): another name.
    let mut count = 1;
    while target.exists() {
        count += 1;
        target = dir.join(format!("{prefix}{stamp}-{count}.sqlite3"));
    }
    copy_to(data_dir, &target)?;
    Ok(target)
}

/// The daily copies, oldest first.
fn daily(data_dir: &Path) -> Vec<(SystemTime, PathBuf)> {
    let Ok(entries) = fs::read_dir(backups_dir(data_dir)) else {
        return Vec::new();
    };
    let mut copies: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with(DAILY_PREFIX) && name.ends_with(".sqlite3")
        })
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    // A copy dated more than a day ahead was made while the clock was
    // wrong (a flat CMOS battery): taken as the oldest, so it neither
    // stops the daily copies until that date nor stays forever.
    let now = SystemTime::now();
    for (modified, _) in &mut copies {
        if modified
            .duration_since(now)
            .is_ok_and(|ahead| ahead > EVERY)
        {
            *modified = UNIX_EPOCH;
        }
    }
    copies.sort();
    copies
}

/// Makes the daily copy if the newest one is older than a day, and keeps
/// only the last [`KEEP`]. Returns the new copy, if one was made.
pub fn daily_if_due(data_dir: &Path) -> Result<Option<PathBuf>> {
    let copies = daily(data_dir);
    let due = copies.last().is_none_or(|(modified, _)| {
        SystemTime::now()
            .duration_since(*modified)
            .is_ok_and(|age| age >= EVERY)
    });
    if !due {
        return Ok(None);
    }
    let made = make(data_dir, DAILY_PREFIX)?;
    let copies = daily(data_dir);
    for (_, old) in copies.iter().take(copies.len().saturating_sub(KEEP)) {
        let _ = fs::remove_file(old);
    }
    Ok(Some(made))
}

/// Runs in the Master: a daily copy, checked every hour.
pub async fn run_daily(data_dir: PathBuf) {
    let mut tick = tokio::time::interval(Duration::from_secs(3600));
    loop {
        tick.tick().await;
        // The compilers' cache of VS Code's terminals, on the same clock.
        let trimmed = tokio::task::spawn_blocking(crate::dashboard::accelerate::trim_cache);
        if let Ok(Err(error)) = trimmed.await {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "fusion: could not trim the cache: {error:#}",
                    "fusion: no se pudo recortar la caché: {error:#}"
                )
            );
        }
        let dir = data_dir.clone();
        match tokio::task::spawn_blocking(move || daily_if_due(&dir)).await {
            Ok(Ok(Some(path))) => println!(
                "{}",
                fusion_i18n::t!(
                    "Database backed up to {}.",
                    "Copia de la base de datos guardada en {}.",
                    path.display()
                )
            ),
            Ok(Ok(None)) => {}
            Ok(Err(error)) => eprintln!(
                "{}",
                fusion_i18n::t!(
                    "WARNING: the daily database backup failed: {error:#}",
                    "AVISO: falló la copia diaria de la base de datos: {error:#}"
                )
            ),
            Err(error) => eprintln!(
                "{}",
                fusion_i18n::t!(
                    "WARNING: the daily database backup failed: {error}",
                    "AVISO: falló la copia diaria de la base de datos: {error}"
                )
            ),
        }
    }
}

/// `fusion master restore <copy>`: puts a copy back as the database. The
/// Master must be stopped. The database it replaces is kept next to it
/// (with its journal) under a `.before-restore-<time>` name.
pub fn restore(data_dir: &Path, copy: &Path) -> Result<PathBuf> {
    if crate::master_running(data_dir)
        || std::os::unix::net::UnixStream::connect(crate::build::socket_path(data_dir)).is_ok()
    {
        bail!(
            "{}",
            fusion_i18n::t!(
                "the Master is running with this data directory: stop it first",
                "el Master está en marcha con esta carpeta de datos: páralo antes"
            )
        );
    }
    {
        let connection = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("opening {}", copy.display()))?;
        check(&connection).with_context(|| format!("checking {}", copy.display()))?;
        let has_nodes: bool = connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'nodes')",
            [],
            |row| row.get(0),
        )?;
        if !has_nodes {
            bail!(
                "{}",
                fusion_i18n::t!(
                    "{} is not a Fusion Master database",
                    "{} no es una base de datos de un Master de Fusion",
                    copy.display()
                )
            );
        }
    }
    // Ready before the current one is moved aside. Copied by SQLite, not as
    // a file: one that a killed Master left has changes only in its `-wal`.
    let temporary = data_dir.join(RESTORING);
    let _ = fs::remove_file(&temporary);
    let _ = fs::remove_file(data_dir.join(format!("{RESTORING}-journal")));
    copy_database(copy, &temporary)?;
    mark_waiting_jobs(&temporary).context("marking its waiting jobs")?;
    let database = database_path(data_dir);
    let stamp = timestamp(SystemTime::now());
    let mut kept = data_dir.join(format!("fusion.sqlite3.before-restore-{stamp}"));
    // Two in the same second: another name, never over the first one's.
    let mut count = 1;
    while kept.exists() {
        count += 1;
        kept = data_dir.join(format!("fusion.sqlite3.before-restore-{stamp}-{count}"));
    }
    // With its journal: changes not yet in the main file live there. Also
    // without a main file: a restore cut short here may have left only it.
    for suffix in ["", "-wal", "-shm"] {
        let from = PathBuf::from(format!("{}{suffix}", database.display()));
        if from.exists() {
            let to = PathBuf::from(format!("{}{suffix}", kept.display()));
            fs::rename(&from, &to).with_context(|| format!("moving {} aside", from.display()))?;
        }
    }
    fs::rename(&temporary, &database)?;
    fs::File::open(data_dir)?.sync_all()?;
    Ok(kept)
}

/// S3-0: what waits in the copy may have been sent after it was made; those
/// not safe to run twice then need a person (`jobs::mark_not_idempotent`).
fn mark_waiting_jobs(database: &Path) -> Result<()> {
    let connection = Connection::open(database)?;
    let columns = connection
        .prepare("SELECT name FROM pragma_table_info('jobs')")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    if columns.is_empty() {
        return Ok(());
    }
    // A copy from an earlier version: the rest is added when it starts.
    if !columns.iter().any(|name| name == "maybe_sent") {
        connection.execute("ALTER TABLE jobs ADD COLUMN maybe_sent INTEGER", [])?;
    }
    connection.execute("UPDATE jobs SET maybe_sent = 1 WHERE state = 'queued'", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes(path: &Path) -> Vec<String> {
        let connection = Connection::open(path).expect("open");
        let mut statement = connection
            .prepare("SELECT node_name FROM nodes ORDER BY node_name")
            .expect("query");
        statement
            .query_map([], |row| row.get(0))
            .expect("rows")
            .collect::<rusqlite::Result<_>>()
            .expect("names")
    }

    fn add_node(data_dir: &Path, name: &str) {
        crate::initialize_database(data_dir).expect("schema");
        let connection = crate::open_database(data_dir).expect("database");
        connection
            .execute(
                "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                 VALUES (?1, ?1, '4', 0)",
                [name],
            )
            .expect("insert");
    }

    #[test]
    fn a_copy_is_consistent_checked_and_private() {
        let dir = tempfile::tempdir().expect("tempdir");
        add_node(dir.path(), "a");
        // A writer holds the database open in WAL mode meanwhile.
        let writer = crate::open_database(dir.path()).expect("database");
        writer
            .execute_batch("PRAGMA journal_mode = WAL;")
            .expect("wal");
        writer
            .execute(
                "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                 VALUES ('b', 'b', '4', 0)",
                [],
            )
            .expect("insert");
        let copy = make(dir.path(), "manual-").expect("backup");
        assert_eq!(nodes(&copy), ["a", "b"]);
        let mode = fs::metadata(&copy).expect("copy").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // Never over an existing file; nothing half-written left behind.
        assert!(copy_to(dir.path(), &copy).is_err());
        assert!(
            !fs::read_dir(backups_dir(dir.path()))
                .expect("dir")
                .flatten()
                .any(|entry| entry.path().extension().is_some_and(|ext| ext == "partial"))
        );
        assert!(copy_to(&dir.path().join("none"), &dir.path().join("x")).is_err());
    }

    #[test]
    fn daily_copies_are_made_once_a_day_and_the_last_ones_kept() {
        let dir = tempfile::tempdir().expect("tempdir");
        add_node(dir.path(), "a");
        assert!(daily_if_due(dir.path()).expect("first").is_some());
        assert!(
            daily_if_due(dir.path()).expect("again").is_none(),
            "one a day"
        );
        // Ten older copies: a new one is due and only the last KEEP stay.
        let backups = backups_dir(dir.path());
        for day in 1..=10_u64 {
            let old = backups.join(format!("{DAILY_PREFIX}old-{day:02}.sqlite3"));
            fs::write(&old, b"x").expect("old copy");
            fs::File::options()
                .write(true)
                .open(&old)
                .expect("open")
                .set_modified(SystemTime::now() - EVERY * (12 - day as u32))
                .expect("age");
        }
        for (_, path) in daily(dir.path()) {
            if !path.to_string_lossy().contains("old-") {
                fs::File::options()
                    .write(true)
                    .open(&path)
                    .expect("open")
                    .set_modified(SystemTime::now() - EVERY * 2)
                    .expect("age");
            }
        }
        let made = daily_if_due(dir.path()).expect("due").expect("made");
        let left: Vec<PathBuf> = daily(dir.path())
            .into_iter()
            .map(|(_, path)| path)
            .collect();
        assert_eq!(left.len(), KEEP);
        assert_eq!(left.last(), Some(&made));
        assert!(
            !left
                .iter()
                .any(|path| path.ends_with("fusion-old-01.sqlite3"))
        );
        // Other copies (manual, before a schema change) are never rotated.
        let manual = make(dir.path(), "manual-").expect("manual");
        daily_if_due(dir.path()).expect("not due");
        assert!(manual.exists());
    }

    #[test]
    fn a_copy_made_with_the_clock_far_ahead_does_not_stop_the_daily_ones() {
        let dir = tempfile::tempdir().expect("tempdir");
        add_node(dir.path(), "a");
        let ahead = daily_if_due(dir.path()).expect("first").expect("made");
        fs::File::options()
            .write(true)
            .open(&ahead)
            .expect("open")
            .set_modified(SystemTime::now() + EVERY * 365)
            .expect("date ahead");
        let made = daily_if_due(dir.path()).expect("due").expect("made");
        assert!(
            daily_if_due(dir.path()).expect("again").is_none(),
            "then one a day again"
        );
        let order: Vec<PathBuf> = daily(dir.path()).into_iter().map(|(_, p)| p).collect();
        assert_eq!(
            order,
            [ahead, made],
            "the copy dated ahead counts as the oldest"
        );
    }

    #[test]
    fn a_restore_puts_the_copy_back_and_keeps_the_database_it_replaces() {
        let dir = tempfile::tempdir().expect("tempdir");
        add_node(dir.path(), "a");
        let copy = make(dir.path(), "manual-").expect("backup");
        add_node(dir.path(), "after-the-copy");
        let kept = restore(dir.path(), &copy).expect("restore");
        assert_eq!(nodes(&database_path(dir.path())), ["a"]);
        assert_eq!(nodes(&kept), ["a", "after-the-copy"]);
        // Another one at once does not take the place of what it kept.
        let again = restore(dir.path(), &copy).expect("restore again");
        assert_ne!(again, kept);
        assert_eq!(nodes(&kept), ["a", "after-the-copy"]);
        // Not a Fusion database, or damaged: refused, nothing touched.
        let other = dir.path().join("other.sqlite3");
        Connection::open(&other)
            .expect("open")
            .execute_batch("CREATE TABLE t (x INTEGER);")
            .expect("table");
        assert!(restore(dir.path(), &other).is_err());
        let junk = dir.path().join("junk.sqlite3");
        fs::write(&junk, b"not a database at all, just text").expect("junk");
        assert!(restore(dir.path(), &junk).is_err());
        assert_eq!(nodes(&database_path(dir.path())), ["a"]);
        // Never while the Master runs.
        let _listener =
            std::os::unix::net::UnixListener::bind(crate::build::socket_path(dir.path()))
                .expect("socket");
        let error = restore(dir.path(), &copy).expect_err("Master running");
        assert!(error.to_string().contains("stop it first"), "{error}");
    }

    #[test]
    fn undoing_a_restore_keeps_what_was_only_in_the_wal() {
        let dir = tempfile::tempdir().expect("tempdir");
        add_node(dir.path(), "a");
        let copy = make(dir.path(), "manual-").expect("backup");
        // As a killed Master leaves it: the last changes only in the -wal.
        let database = database_path(dir.path());
        let killed = dir.path().join("killed");
        fs::create_dir(&killed).expect("dir");
        let writer = Connection::open(&database).expect("open");
        writer
            .execute_batch(
                "PRAGMA wal_autocheckpoint = 0;
                 INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                     VALUES ('late', 'late', '4', 0);",
            )
            .expect("late change");
        for suffix in ["", "-wal"] {
            let name = format!("fusion.sqlite3{suffix}");
            fs::copy(dir.path().join(&name), killed.join(&name)).expect("copy");
        }
        let kept = restore(&killed, &copy).expect("restore");
        restore(&killed, &kept).expect("undo it");
        assert_eq!(nodes(&database_path(&killed)), ["a", "late"]);
    }

    #[test]
    fn a_restore_cut_short_never_starts_an_empty_database() {
        let dir = tempfile::tempdir().expect("tempdir");
        add_node(dir.path(), "a");
        let copy = make(dir.path(), "manual-").expect("backup");
        // Cut once the database was moved aside, before its -wal was.
        let database = database_path(dir.path());
        fs::copy(&copy, dir.path().join(RESTORING)).expect("ready");
        fs::rename(&database, dir.path().join("aside")).expect("moved");
        let wal = dir.path().join("fusion.sqlite3-wal");
        fs::write(&wal, b"of the one moved aside").expect("wal");
        let error = crate::initialize_database(dir.path()).expect_err("cut short");
        assert!(error.to_string().contains("restore again"), "{error}");
        assert!(!database.exists());
        restore(dir.path(), &copy).expect("again");
        assert!(!wal.exists(), "not the journal of the copy");
        crate::initialize_database(dir.path()).expect("start");
        assert_eq!(nodes(&database), ["a"]);
    }

    #[test]
    fn a_database_is_copied_before_its_schema_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        add_node(dir.path(), "a");
        let before = |dir: &Path| -> Vec<PathBuf> {
            fs::read_dir(backups_dir(dir))
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|entry| entry.path())
                        .filter(|path| path.to_string_lossy().contains("before-schema-"))
                        .collect()
                })
                .unwrap_or_default()
        };
        assert!(
            before(dir.path()).is_empty(),
            "a new database needs no copy"
        );
        // As a database from an older Fusion: a client refuses it and
        // changes nothing; the Master copies it once and updates it.
        let set_version = |version: i64| {
            Connection::open(database_path(dir.path()))
                .expect("open")
                .pragma_update(None, "user_version", version)
                .expect("version");
        };
        let version = || -> i64 {
            Connection::open(database_path(dir.path()))
                .expect("open")
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .expect("version")
        };
        set_version(0);
        let refused = crate::open_database(dir.path()).expect_err("older schema");
        assert!(
            refused.to_string().contains("fusion master start"),
            "{refused}"
        );
        assert_eq!(version(), 0, "a client never migrates");
        assert!(before(dir.path()).is_empty(), "nor copies");
        // Copies cut short: one a Master makes, an old and a new manual one.
        let backups = backups_dir(dir.path());
        let old = backups.join("manual-old.partial");
        let fresh = backups.join("manual-now.partial");
        let masters = backups.join("before-schema-1-now.partial");
        fs::create_dir_all(&backups).expect("backups");
        for path in [&old, &fresh, &masters] {
            fs::write(path, b"cut").expect("partial");
        }
        fs::write(backups.join("manual-old.partial-journal"), b"j").expect("journal");
        let long_ago = SystemTime::now() - Duration::from_secs(3600);
        for path in [&old, &backups.join("manual-old.partial-journal")] {
            fs::File::options()
                .write(true)
                .open(path)
                .and_then(|file| file.set_modified(long_ago))
                .expect("age");
        }
        crate::initialize_database(dir.path()).expect("migrate");
        crate::initialize_database(dir.path()).expect("again: nothing to do");
        crate::open_database(dir.path()).expect("now up to date");
        let copies = before(dir.path());
        assert_eq!(copies.len(), 1, "{copies:?}");
        assert_eq!(nodes(&copies[0]), ["a"]);
        // A Master's own copy cut short goes at once; another one by age.
        assert!(!masters.exists() && !old.exists() && fresh.exists());
        assert!(!backups.join("manual-old.partial-journal").exists());
        // A newer schema: refused before anything changes, by both.
        set_version(999);
        let master = crate::initialize_database(dir.path()).expect_err("newer schema");
        assert!(
            master.to_string().contains("nothing was changed"),
            "{master}"
        );
        assert!(crate::open_database(dir.path()).is_err());
        assert_eq!(version(), 999);
        assert_eq!(before(dir.path()).len(), 1);
    }

    #[test]
    fn timestamps_are_utc_civil_dates() {
        assert_eq!(timestamp(UNIX_EPOCH), "1970-01-01T00-00-00Z");
        let moment = UNIX_EPOCH + Duration::from_secs(1_796_552_430);
        assert_eq!(timestamp(moment), "2026-12-06T10-20-30Z");
        let leap = UNIX_EPOCH + Duration::from_secs(951_782_400);
        assert_eq!(timestamp(leap), "2000-02-29T00-00-00Z");
    }
}
