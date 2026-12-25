//! The games Steam and Lutris have installed, with or without a menu entry:
//! read from their own records, without starting either. Other launchers'
//! games only show if they are in the menu.

use std::{
    collections::HashSet,
    fs,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::apps::{Entry, Starts, clean_name};

/// Steam's own parts have no menu entry of the player's either.
const REDISTRIBUTABLES: u32 = 228_980;
const MAX_GAMES: usize = 1000;
/// A record is a few KiB.
const MAX_RECORD: u64 = 256 * 1024;

/// Where Steam keeps its libraries, as each package puts them.
const STEAM: [&str; 5] = [
    ".steam/steam",
    ".steam/debian-installation",
    ".local/share/Steam",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
    "snap/steam/common/.local/share/Steam",
];
/// Lutris' list, and where it keeps each game's settings.
const LUTRIS: [(&str, &str); 2] = [
    (".local/share/lutris/pga.db", ".config/lutris/games"),
    (
        ".var/app/net.lutris.Lutris/data/lutris/pga.db",
        ".var/app/net.lutris.Lutris/config/lutris/games",
    ),
];

fn record(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let small = meta.is_file() && meta.len() <= MAX_RECORD;
    let bytes = small.then(|| fs::read(path).ok()).flatten()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The values of `key` in one of Steam's files: `"key"  "value"` lines.
fn values<'a>(text: &'a str, key: &'a str) -> impl Iterator<Item = &'a str> {
    text.lines().filter_map(move |line| {
        let mut parts = line.trim().split('"');
        (parts.nth(1)? == key).then(|| parts.nth(1)).flatten()
    })
}

/// The `steamapps` folder of each library, once.
fn libraries(home: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for root in STEAM.map(|root| home.join(root).join("steamapps")) {
        let listed = record(&root.join("libraryfolders.vdf")).unwrap_or_default();
        let others = values(&listed, "path").map(|path| Path::new(path).join("steamapps"));
        for folder in std::iter::once(root.clone()).chain(others) {
            if let Ok(folder) = folder.canonicalize() {
                if !found.contains(&folder) {
                    found.push(folder);
                }
            }
        }
    }
    found
}

/// Folders and files that change when a game is installed or removed.
pub fn places(home: &Path) -> Vec<PathBuf> {
    let lists = LUTRIS.iter().map(|(list, _)| home.join(list));
    libraries(home).into_iter().chain(lists).collect()
}

fn steam(home: &Path) -> Vec<Entry> {
    let mut games = Vec::new();
    for library in libraries(home) {
        for item in fs::read_dir(&library).into_iter().flatten().flatten() {
            let name = item.file_name();
            let name = name.to_string_lossy();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            let Some(text) = record(&item.path()) else {
                continue;
            };
            let value = |key| values(&text, key).next();
            let number = |key| value(key)?.parse::<u32>().ok();
            // Bit 4: all of it is there, also with an update waiting.
            let installed = number("StateFlags").is_some_and(|flags| flags & 4 != 0);
            let (Some(id), Some(name)) = (number("appid"), value("name").and_then(clean_name))
            else {
                continue;
            };
            let folder = value("installdir")
                .filter(|dir| !dir.contains('/') && ![".", ".."].contains(dir))
                .map(|dir| library.join("common").join(dir))
                .filter(|dir| dir.is_dir());
            // Proton and the like.
            let tool = folder
                .as_ref()
                .is_some_and(|dir| dir.join("toolmanifest.vdf").exists());
            if !installed || tool || id == REDISTRIBUTABLES {
                continue;
            }
            games.push(Entry {
                id: format!("steam-{id}"),
                name,
                category: "game",
                starts: Some(Starts::SteamGame(id)),
                folder,
            });
        }
    }
    games
}

/// The folder of the program one of Lutris' settings files starts.
fn lutris_folder(settings: &str) -> Option<PathBuf> {
    let value = |key: &str| {
        settings
            .lines()
            .find_map(|line| line.trim().strip_prefix(key))
            .map(|value| PathBuf::from(value.trim().trim_matches(['"', '\''])))
    };
    let folder = value("working_dir:").or_else(|| Some(value("exe:")?.parent()?.to_owned()))?;
    (folder.is_absolute() && folder.is_dir()).then_some(folder)
}

fn lutris(home: &Path) -> Vec<Entry> {
    let mut games = Vec::new();
    for (list, settings) in LUTRIS {
        let list = home.join(list);
        // Absent, busy or from another version: none, and it looks again
        // when it changes.
        let read = || -> rusqlite::Result<Vec<(String, String, String)>> {
            let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
            let list = rusqlite::Connection::open_with_flags(&list, flags)?;
            list.busy_timeout(Duration::from_millis(300))?;
            let mut rows = list.prepare(
                "SELECT name, slug, COALESCE(configpath, '') FROM games
                 WHERE installed = 1 AND name <> '' AND slug <> '' LIMIT 1000",
            )?;
            rows.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect()
        };
        if !list.is_file() {
            continue;
        }
        for (title, slug, config) in read().unwrap_or_default() {
            let id = format!("lutris-{slug}");
            let Some(name) = clean_name(&title) else {
                continue;
            };
            if !fusion_network::protocol::valid_app_id(&id) {
                continue;
            }
            let plain = !config.is_empty() && !config.contains('/');
            let settings = home.join(settings).join(format!("{config}.yml"));
            let settings = plain.then(|| record(&settings)).flatten();
            games.push(Entry {
                id,
                name,
                category: "game",
                starts: Some(Starts::LutrisGame { title, slug }),
                folder: settings.as_deref().and_then(lutris_folder),
            });
        }
    }
    games
}

/// Whether a folder is only a game's, as far as it can be told: not the
/// system's, the home folder, one of its hidden ones or a whole disk. All of it is read ahead.
fn only_its(folder: &Path, home: &Path) -> bool {
    let (Ok(folder), Ok(home)) = (folder.canonicalize(), home.canonicalize()) else {
        return false;
    };
    let depth = |path: &Path| path.components().count();
    let disk = |path: &Path| fs::metadata(path).ok().map(|meta| meta.dev());
    if folder.parent().and_then(disk) != disk(&folder) {
        return false;
    }
    if let Ok(rest) = folder.strip_prefix(&home) {
        return depth(rest) >= if rest.starts_with(".local") { 4 } else { 2 };
    }
    if home.starts_with(&folder) {
        return false;
    }
    let system = [
        "/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/proc", "/sbin", "/sys", "/usr", "/var",
    ];
    !system.iter().any(|root| folder.starts_with(root))
        && depth(&folder) > if folder.starts_with("/opt") { 2 } else { 3 }
}

/// Adds them to the menu's `entries`: one that has an entry keeps it, and
/// gets its folder.
pub fn add(entries: &mut Vec<Entry>, home: &Path) {
    let mut names: HashSet<String> = HashSet::new();
    for mut game in steam(home).into_iter().chain(lutris(home)).take(MAX_GAMES) {
        game.folder = game.folder.filter(|folder| only_its(folder, home));
        let own = |entry: &&mut Entry| entry.starts == game.starts;
        if let Some(entry) = entries.iter_mut().find(own) {
            entry.folder = game.folder;
            names.insert(game.name.to_lowercase());
        } else if entries.iter().any(|entry| entry.id == game.id) {
            // Another program took its id: two with the same would be mixed up.
        } else if names.insert(game.name.to_lowercase()) {
            // Lutris also lists Steam's: once.
            entries.push(game);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_is_not_only_a_games_is_not_read_ahead() {
        let home = tempfile::tempdir().unwrap();
        let game = home.path().join("Games/doom");
        fs::create_dir_all(&game).unwrap();
        let own = |folder: &Path| only_its(folder, home.path());
        assert!(own(&game));
        assert!(!own(home.path()) && !own(&home.path().join("Games")));
        assert!(!own(&game.join("../../..")) && !own(&game.join("gone")));
        for system in ["/", "/usr/bin", "/usr/share/applications", "/etc"] {
            assert!(!own(Path::new(system)), "{system}");
        }
    }

    #[test]
    fn installed_games_show_without_a_menu_entry_and_their_tools_do_not() {
        let home = tempfile::tempdir().unwrap();
        let steam = home.path().join(".local/share/Steam/steamapps");
        let other = home.path().join("disco/steamapps");
        for dir in [&steam, &other] {
            fs::create_dir_all(dir.join("common")).unwrap();
        }
        // The usual link: the same library, not twice.
        fs::create_dir(home.path().join(".steam")).unwrap();
        let link = home.path().join(".steam/steam");
        std::os::unix::fs::symlink(home.path().join(".local/share/Steam"), link).unwrap();
        fs::write(
            steam.join("libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n",
                home.path().join("disco").display()
            ),
        )
        .unwrap();
        let game = |dir: &Path, id: u32, name: &str, flags: u32| {
            fs::write(
                dir.join(format!("appmanifest_{id}.acf")),
                format!(
                    "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n\t\"StateFlags\"\t\t\"{flags}\"\n\t\"installdir\"\t\t\"{name}\"\n}}\n"
                ),
            )
            .unwrap();
            fs::create_dir_all(dir.join("common").join(name)).unwrap();
        };
        game(&steam, 3_902_430, "War of Dots", 4);
        game(&steam, 42_960, "Victoria II", 518);
        game(&steam, 7, "Half there", 1026);
        game(&steam, 1_493_710, "Proton Experimental", 4);
        fs::write(
            steam.join("common/Proton Experimental/toolmanifest.vdf"),
            "",
        )
        .unwrap();
        game(&steam, 228_980, "Steamworks Common Redistributables", 4);
        game(&other, 8, "On the other disk", 4);

        let lutris = home.path().join(".local/share/lutris");
        let settings = home.path().join(".config/lutris/games");
        fs::create_dir_all(&lutris).unwrap();
        fs::create_dir_all(&settings).unwrap();
        let list = rusqlite::Connection::open(lutris.join("pga.db")).unwrap();
        list.execute_batch(
            "CREATE TABLE games (name TEXT, slug TEXT, configpath TEXT, installed INTEGER);
             INSERT INTO games VALUES ('Two Point', 'two-point', 'two-point-1', 1),
                 ('War of Dots', 'war-of-dots', NULL, 1), ('Not here', 'not-here', '', 0);",
        )
        .unwrap();
        fs::write(
            settings.join("two-point-1.yml"),
            format!("game:\n  exe: {}/juego.x86\n", other.display()),
        )
        .unwrap();

        let mut entries = vec![Entry {
            id: "War of Dots".into(),
            name: "War of Dots".into(),
            category: "game",
            starts: Some(Starts::SteamGame(3_902_430)),
            folder: None,
        }];
        add(&mut entries, home.path());
        let mut found: Vec<_> = entries.iter().map(|entry| entry.id.as_str()).collect();
        found[1..].sort_unstable();
        assert_eq!(
            found,
            ["War of Dots", "lutris-two-point", "steam-42960", "steam-8"]
        );
        assert!(entries.iter().all(|entry| entry.folder.is_some()));
        assert_eq!(places(home.path()).len(), 4);
        add(&mut Vec::new(), Path::new("/nonexistent"));
    }
}
