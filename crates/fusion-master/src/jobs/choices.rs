//! What the owner switches on or off for all of Fusion in the panel's
//! «Choose» (Elegir): kept in the Master's database, so the queue, the cache
//! and the foresight read it where they already look.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension as _, params};

/// FCM: the limits of a job sent with `auto` are chosen by Fusion. Off: a
/// job without limits of its own gets a whole Worker, as before `auto`.
pub const LIMITS: &str = "auto_limits";
/// FCC: a confirmed result is served again. Off: everything runs, and
/// nothing is computed ahead (it would only be used from the cache).
pub const RESULTS: &str = "reuse_results";
/// Predictive Compute: every type whose results can be kept may be computed
/// ahead, not only those whose owner says `"predict": true`.
pub const AHEAD: &str = "ahead_all";
/// Predictive Compute: after two renders of one scene that follow each
/// other, the next stretch of frames (see `foresee::frames`).
pub const FRAMES_AHEAD: &str = "frames_ahead";

const ALL: [&str; 4] = [LIMITS, RESULTS, AHEAD, FRAMES_AHEAD];

/// What it is until the owner changes it: what Fusion did before.
fn default(key: &str) -> bool {
    matches!(key, LIMITS | RESULTS)
}

pub(super) fn ensure_schema(connection: &Connection) -> Result<()> {
    connection.execute(
        "CREATE TABLE IF NOT EXISTS choices (
             key TEXT PRIMARY KEY NOT NULL,
             on_ INTEGER NOT NULL
         )",
        [],
    )?;
    Ok(())
}

pub fn on(connection: &Connection, key: &str) -> Result<bool> {
    let saved: Option<bool> = connection
        .prepare_cached("SELECT on_ FROM choices WHERE key = ?1")?
        .query_row([key], |row| row.get(0))
        .optional()?;
    Ok(saved.unwrap_or_else(|| default(key)))
}

pub fn set(connection: &Connection, key: &str, on: bool) -> Result<()> {
    anyhow::ensure!(ALL.contains(&key), "e_request");
    connection.execute(
        "INSERT INTO choices (key, on_) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET on_ = excluded.on_",
        params![key, on],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_choice_is_what_fusion_did_until_it_is_changed() {
        let connection = Connection::open_in_memory().unwrap();
        ensure_schema(&connection).unwrap();
        let now = |key| on(&connection, key).unwrap();
        assert!(now(LIMITS) && now(RESULTS));
        assert!(!now(AHEAD) && !now(FRAMES_AHEAD));
        set(&connection, RESULTS, false).unwrap();
        set(&connection, AHEAD, true).unwrap();
        assert!(!now(RESULTS) && now(AHEAD));
        set(&connection, RESULTS, true).unwrap();
        assert!(now(RESULTS));
        assert!(set(&connection, "anything", true).is_err());
    }
}
