//! The diagnosis: what a Worker saw of an application while somebody used
//! it, turned into an answer. What it says are possibilities: nothing was
//! speeded up while watching.

use std::collections::HashMap;

use anyhow::Result;
use fusion_proto::v1::Observed;
use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::{Value, json};

/// Watched less than this, nothing can be said.
const ENOUGH_SECS: u32 = 15;

/// The last diagnosis of each application on each machine, and the last one
/// with nothing switched on, to compare.
pub(crate) fn ensure_schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_diagnoses (
             app TEXT NOT NULL,
             node_id TEXT NOT NULL,
             seen_json TEXT NOT NULL,
             plain_json TEXT,
             PRIMARY KEY (app, node_id)
         );",
    )?;
    Ok(())
}

pub(super) fn keep(connection: &Connection, app: &str, node: &str, view: &Value) -> Result<()> {
    let on = &view["on"];
    let plain = ["fcm", "fcc", "pc", "files", "shaders"]
        .iter()
        .all(|key| on[key] != true);
    connection.execute(
        "INSERT INTO app_diagnoses (app, node_id, seen_json, plain_json)
         VALUES (?1, ?2, ?3, IIF(?4, ?3, NULL))
         ON CONFLICT (app, node_id) DO UPDATE SET seen_json = excluded.seen_json,
             plain_json = COALESCE(excluded.plain_json, plain_json)",
        params![app, node, view.to_string(), plain],
    )?;
    Ok(())
}

/// What to compare a new one with: the last with nothing switched on.
pub(super) fn plain(connection: &Connection, app: &str, node: &str) -> Result<Option<Value>> {
    let text: Option<Option<String>> = connection
        .query_row(
            "SELECT plain_json FROM app_diagnoses WHERE app = ?1 AND node_id = ?2",
            params![app, node],
            |row| row.get(0),
        )
        .optional()?;
    Ok(text
        .flatten()
        .and_then(|text| serde_json::from_str(&text).ok()))
}

/// When each application was last watched on each machine.
pub(in crate::dashboard) fn diagnosed(
    connection: &Connection,
) -> Result<HashMap<(String, String), i64>> {
    let mut statement = connection.prepare(
        "SELECT app, node_id, COALESCE(json_extract(seen_json, '$.at_ms'), 0) FROM app_diagnoses",
    )?;
    let rows = statement.query_map([], |row| Ok(((row.get(0)?, row.get(1)?), row.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// What the page draws of `seen`, with what was switched on meanwhile. The
/// Worker is paired, but its numbers are its own: only names of programs
/// Fusion knows get through.
pub(super) fn view(app: &str, here: bool, seen: &Observed, accelerate: &Value) -> Value {
    let known = crate::dashboard::apps::is_known(app);
    let through = here && app == "vscode";
    let name_ok = |name: &str| {
        fusion_build::compiler::is_compiler_name(name)
            || ["blender", "ffmpeg", "zstd", "xz"].contains(&name)
    };
    let programs: Vec<_> = seen
        .programs
        .iter()
        .take(16)
        .map(|program| {
            let name = Some(program.name.as_str()).filter(|name| name.len() <= 64 && name_ok(name));
            (name, program)
        })
        .collect();
    // Of what it used, what Fusion knows how to share out or keep.
    let used_ms = u64::from(seen.cores_milli) * u64::from(seen.seconds);
    let known_ms: u64 = programs
        .iter()
        .filter(|(name, _)| name.is_some())
        .map(|(_, program)| program.run_ms)
        .fold(0, u64::saturating_add);
    let compiling =
        |name: &Option<&str>| name.is_some_and(fusion_build::compiler::is_compiler_name);
    let compiles: u32 = programs
        .iter()
        .filter(|(name, _)| compiling(name))
        .map(|(_, program)| program.count)
        .fold(0, u32::saturating_add);
    let most = programs
        .iter()
        .max_by_key(|(name, program)| (program.most_at_once, name.is_some()));
    let verdict = match known_ms {
        _ if seen.seconds < ENOUGH_SECS => "unknown",
        // VS Code by itself is not: what it compiles is.
        _ if known && (app != "vscode" || compiles > 0) => "speeds",
        known_ms if known_ms.saturating_mul(2) >= used_ms.max(1) => "speeds",
        known_ms if known_ms.saturating_mul(20) >= used_ms.max(1) => "partly",
        _ => "room",
    };
    let fcm = match seen {
        _ if seen.full_permille >= 200 => "full",
        _ if seen.one_thread_permille >= 300 => "one",
        _ if seen.waiting_permille >= 500 => "waits",
        _ => "some",
    };
    let fcc = match seen {
        _ if seen.launched == 0 => "none",
        _ if seen.repeated == 0 => "never",
        // Only what goes through Fusion can be kept: compiling.
        _ if programs
            .iter()
            .any(|(name, program)| compiling(name) && program.repeated > 0) =>
        {
            "repeats"
        }
        _ => "others",
    };
    let pc = match seen {
        _ if seen.bets < 3 => "none",
        _ if u64::from(seen.right) * 10 < u64::from(seen.bets) * 6 => "misses",
        _ => "hits",
    };
    let speeds = ["performance", "balanced", "power-saver"];
    let speed = speeds.into_iter().find(|speed| *speed == seen.speed);
    json!({
        "verdict": verdict,
        "ended": seen.ended,
        "open": seen.open,
        "not_started": seen.not_started,
        "seconds": seen.seconds,
        "looks": seen.looks,
        "every_ms": seen.every_ms,
        "cost": f64::from(seen.cost_permille) / 1000.0,
        "fcm": {
            "is": fcm,
            "cpus": seen.cpus,
            "cores": f64::from(seen.cores_milli) / 1000.0,
            "peak": f64::from(seen.peak_cores_milli) / 1000.0,
            "waiting": f64::from(seen.waiting_permille.min(1000)) / 1000.0,
            "one": f64::from(seen.one_thread_permille.min(1000)) / 1000.0,
            "full": f64::from(seen.full_permille.min(1000)) / 1000.0,
            "threads": seen.threads,
            "processes": seen.processes,
            "memory": seen.memory_bytes,
            "at_once": most.map_or(0, |(_, program)| program.most_at_once),
            "at_once_of": most.and_then(|(name, _)| *name),
            "own_group": seen.own_group,
            "wait": seen.cpu_wait_permille.map(|part| f64::from(part.min(1000)) / 1000.0),
        },
        "fcc": {
            "is": fcc,
            "launched": seen.launched,
            "repeated": seen.repeated.min(seen.launched),
            "repeated_ms": seen.repeated_ms,
        },
        "pc": { "is": pc, "bets": seen.bets, "right": seen.right.min(seen.bets) },
        "compiles": compiles,
        "compiling_ms": seen.compiling_ms,
        "disk": { "read": seen.read_bytes, "wait_ms": seen.disk_wait_ms, "ahead": seen.ahead },
        "card": { "drawing": seen.gpu_permille.map(|part| f64::from(part.min(1000)) / 1000.0) },
        "shaders": { "kept": seen.shaders_bytes, "most": seen.shaders_max_bytes },
        "machine": {
            "speed": speed,
            "plugged": seen.plugged,
        },
        "on": {
            "files": seen.ahead,
            "shaders": seen.shaders,
            "fcm": seen.preferred,
            "fcc": through && accelerate["vscode"] == true,
            "pc": through && accelerate["ahead"] == true,
        },
    })
}

#[cfg(test)]
mod tests {
    use fusion_proto::v1::ObservedProgram;

    use super::*;

    fn game() -> Observed {
        Observed {
            seconds: 60,
            cpus: 16,
            cores_milli: 2100,
            one_thread_permille: 700,
            threads: 40,
            ..Observed::default()
        }
    }

    #[test]
    fn a_game_only_gets_room_and_a_compilation_can_be_speeded_up() {
        let seen = view("wod", true, &game(), &Value::Null);
        assert_eq!(seen["verdict"], "room");
        assert_eq!(seen["fcm"]["is"], "one");
        assert_eq!(
            (&seen["fcc"]["is"], &seen["pc"]["is"]),
            (&json!("none"), &json!("none"))
        );

        let gcc = |repeated, name: &str| ObservedProgram {
            name: name.to_owned(),
            count: 40,
            most_at_once: 8,
            run_ms: 100_000,
            repeated,
            repeated_ms: 9000,
        };
        let mut build = Observed {
            launched: 40,
            repeated: 12,
            repeated_ms: 9000,
            bets: 10,
            right: 7,
            programs: vec![gcc(12, "gcc")],
            ..game()
        };
        let seen = view("editor", true, &build, &Value::Null);
        assert_eq!(seen["verdict"], "speeds");
        assert_eq!(
            (&seen["fcc"]["is"], &seen["pc"]["is"]),
            (&json!("repeats"), &json!("hits"))
        );
        assert_eq!(seen["fcm"]["at_once_of"], "gcc");
        assert_eq!(seen["compiles"], 40);

        // One Fusion does not know changes nothing it can do, and its name
        // does not get through.
        build.programs = vec![gcc(12, "secret-tool")];
        let seen = view("editor", true, &build, &Value::Null);
        assert_eq!(seen["verdict"], "room");
        assert_eq!(seen["fcc"]["is"], "others");
        assert!(!seen.to_string().contains("secret"));

        build.seconds = 5;
        assert_eq!(
            view("vscode", true, &build, &Value::Null)["verdict"],
            "unknown"
        );
        build.seconds = 50;
        let says = |app: &str| view(app, true, &build, &Value::Null)["verdict"].clone();
        assert_eq!(says("blender"), "speeds");
        // Without compiling there is nothing to share out.
        assert_eq!(says("vscode"), "room");
    }

    #[test]
    fn it_is_compared_with_the_last_one_with_nothing_on() -> Result<()> {
        let connection = Connection::open_in_memory()?;
        ensure_schema(&connection)?;
        ensure_schema(&connection)?;
        assert!(plain(&connection, "vscode", "a")?.is_none());
        let one = |n: u32, fcc: bool| json!({ "n": n, "on": { "fcc": fcc } });
        keep(&connection, "vscode", "a", &one(1, true))?;
        assert!(plain(&connection, "vscode", "a")?.is_none());
        keep(&connection, "vscode", "a", &one(2, false))?;
        keep(&connection, "vscode", "a", &one(3, true))?;
        assert_eq!(plain(&connection, "vscode", "a")?.expect("kept")["n"], 2);
        assert!(plain(&connection, "vscode", "b")?.is_none());
        let mut last = one(4, false);
        last["at_ms"] = json!(77);
        keep(&connection, "vscode", "a", &last)?;
        let key = ("vscode".to_owned(), "a".to_owned());
        assert_eq!(diagnosed(&connection)?, HashMap::from([(key, 77)]));
        Ok(())
    }
}
