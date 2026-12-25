//! Aplicaciones (parts A and C): the applications of this machine's menu,
//! read from its .desktop files without starting any; whether its owner
//! lets the Master see them (`apps-share`); and the ones its owner marked
//! to make room (`apps-room`): while one is open, the Worker tells the
//! Master «busy», never which one.

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail};
use fusion_network::protocol::{invisible, valid_app_id};
use fusion_proto::v1::{AppList, DetectedApp};

/// Present (with "see") while its owner shares the list; absent: off.
pub const SHARE_FILE: &str = "apps-share";
/// The desktop ids its owner marked to make room, one per line.
pub const ROOM_FILE: &str = "apps-room";
/// Larger .desktop files are skipped: a menu entry is a few KiB.
const MAX_FILE: u64 = 64 * 1024;
/// Files looked at in all, against a folder full of junk.
const MAX_FILES: usize = 4000;
/// Entries kept and sent.
pub const MAX_APPS: usize = 500;
pub const MAX_NAME: usize = 80;
/// Marks kept.
const MAX_ROOM: usize = 32;
/// How long a marked application must stay closed before the Worker takes
/// work again: opening and closing it quickly does not flap.
pub const ROOM_LINGER: Duration = Duration::from_secs(20);
/// The categories a Master accepts.
pub const CATEGORIES: [&str; 9] = [
    "game",
    "settings",
    "development",
    "graphics",
    "media",
    "network",
    "office",
    "science",
    "other",
];

/// What an entry starts, to know whether it is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Starts {
    /// The name of its program.
    Program(String),
    /// A game Steam starts, by its number: Steam runs each one under a
    /// process of its own that says it.
    SteamGame(u32),
}

/// One menu entry. `starts` stays here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub category: &'static str,
    pub starts: Option<Starts>,
}

/// What the Worker knows of its applications now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Local {
    pub shared: bool,
    pub entries: Vec<Entry>,
    /// A marked application that is open (or closed less than
    /// [`ROOM_LINGER`] ago).
    pub open: Option<String>,
}

impl Local {
    /// What the Master may see: nothing unless shared.
    pub fn list(&self) -> AppList {
        AppList {
            shared: self.shared,
            apps: if self.shared {
                self.entries
                    .iter()
                    .map(|entry| DetectedApp {
                        id: entry.id.clone(),
                        name: entry.name.clone(),
                        category: entry.category.to_owned(),
                    })
                    .collect()
            } else {
                Vec::new()
            },
        }
    }
}

/// Where menu entries live, first ones first (XDG order, then flatpak and
/// snap, which a service may not have in XDG_DATA_DIRS).
pub fn dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut data: Vec<PathBuf> = Vec::new();
    match std::env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        Some(path) => data.push(PathBuf::from(path)),
        None => data.extend(home.as_ref().map(|home| home.join(".local/share"))),
    }
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    data.extend(
        system
            .split(':')
            .filter(|dir| dir.starts_with('/'))
            .map(PathBuf::from),
    );
    data.extend(
        home.as_ref()
            .map(|home| home.join(".local/share/flatpak/exports/share")),
    );
    data.push(PathBuf::from("/var/lib/flatpak/exports/share"));
    let mut dirs: Vec<PathBuf> = data.iter().map(|dir| dir.join("applications")).collect();
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    let mut seen = Vec::new();
    dirs.retain(|dir| {
        let new = !seen.contains(dir);
        seen.push(dir.clone());
        new
    });
    dirs
}

/// When each folder last changed: a new stamp means read them again.
pub fn stamp(dirs: &[PathBuf]) -> Vec<Option<SystemTime>> {
    dirs.iter()
        .map(|dir| fs::metadata(dir).and_then(|meta| meta.modified()).ok())
        .collect()
}

/// The visible applications of these folders, by name. The first entry of
/// an id wins, also when it hides it (Hidden=true in the user's folder).
pub fn scan(dirs: &[PathBuf]) -> Vec<Entry> {
    let mut seen: Vec<String> = Vec::new();
    let mut entries = Vec::new();
    let mut budget = MAX_FILES;
    for dir in dirs {
        let mut files = Vec::new();
        collect(dir, dir, 0, &mut files, &mut budget);
        files.sort();
        for (id, path) in files {
            if seen.contains(&id) {
                continue;
            }
            seen.push(id.clone());
            if let Some(entry) = read_entry(&path).and_then(|text| parse(&id, &text, lang())) {
                entries.push(entry);
            }
        }
    }
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    entries.truncate(MAX_APPS);
    entries
}

/// The .desktop files under `dir` (subfolders make ids with '-').
fn collect(
    root: &Path,
    dir: &Path,
    depth: usize,
    files: &mut Vec<(String, PathBuf)>,
    budget: &mut usize,
) {
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    for item in read.flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let path = item.path();
        let Ok(kind) = item.file_type() else {
            continue;
        };
        if kind.is_dir() && depth < 2 {
            collect(root, &path, depth + 1, files, budget);
            continue;
        }
        let Some(relative) = path
            .strip_prefix(root)
            .ok()
            .and_then(|relative| relative.to_str())
        else {
            continue;
        };
        if let Some(id) = relative.strip_suffix(".desktop") {
            let id = id.replace('/', "-");
            if valid_app_id(&id) {
                files.push((id, path));
            }
        }
    }
}

/// A file's text if it is small enough (links are followed: flatpak's
/// exports are links).
fn read_entry(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_FILE {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// A name to show: no control or invisible formatting characters, at most
/// [`MAX_NAME`] characters, not empty.
pub fn clean_name(name: &str) -> Option<String> {
    let clean: String = name
        .chars()
        .filter(|&c| !invisible(c))
        .take(MAX_NAME)
        .collect();
    let clean = clean.trim();
    (!clean.is_empty()).then(|| clean.to_owned())
}

/// One category for its Categories= list.
pub fn category(categories: &str) -> &'static str {
    let has = |wanted: &[&str]| {
        categories
            .split(';')
            .any(|category| wanted.contains(&category.trim()))
    };
    if has(&["Game"]) {
        "game"
    } else if has(&["Settings", "System"]) {
        "settings"
    } else if has(&["Development"]) {
        "development"
    } else if has(&["Graphics"]) {
        "graphics"
    } else if has(&["AudioVideo", "Audio", "Video"]) {
        "media"
    } else if has(&["Network"]) {
        "network"
    } else if has(&["Office"]) {
        "office"
    } else if has(&["Education", "Science"]) {
        "science"
    } else {
        "other"
    }
}

/// The Worker's language, for the names of its menu.
fn lang() -> &'static str {
    if fusion_i18n::is_es() { "es" } else { "en" }
}

/// Its [Desktop Entry] group, if it is a visible application. Its name in
/// `lang` (Name[es], or else Name[es_ES] and the like) when it has one.
fn parse(id: &str, text: &str, lang: &str) -> Option<Entry> {
    let mut in_entry = false;
    let (mut kind, mut name, mut categories, mut exec) = (None, None, "", None);
    // (name, whether the key was exactly Name[lang]).
    let mut local: Option<(&str, bool)> = None;
    let mut hidden = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Type" => kind = Some(value),
            "Name" => name = Some(value),
            "Categories" => categories = value,
            "Exec" => exec = Some(value),
            // Commands that open a terminal are not applications here: Parrot's
            // menu has 600, and they pushed the real ones out of the list.
            "NoDisplay" | "Hidden" | "Terminal" => hidden |= value == "true",
            key => {
                if let Some(locale) = key
                    .strip_prefix("Name[")
                    .and_then(|rest| rest.strip_suffix(']'))
                {
                    let exact = locale == lang;
                    let near = locale
                        .strip_prefix(lang)
                        .is_some_and(|rest| rest.starts_with(['_', '.', '@']));
                    if (exact || near) && !local.is_some_and(|(_, was_exact)| was_exact) {
                        local = Some((value, exact));
                    }
                }
            }
        }
    }
    if kind != Some("Application") || hidden {
        return None;
    }
    Some(Entry {
        id: id.to_owned(),
        // A local name that cleans to nothing falls back to Name.
        name: local
            .and_then(|(local, _)| clean_name(local))
            .or_else(|| clean_name(name?))?,
        category: category(categories),
        starts: exec.and_then(starts),
    })
}

/// What an Exec= line starts (Steam's own entry is steam, not a game).
fn starts(exec: &str) -> Option<Starts> {
    exec.split_whitespace()
        .find_map(|word| word.trim_matches('"').strip_prefix("steam://rungameid/"))
        .and_then(|game| game.parse().ok())
        .map(Starts::SteamGame)
        .or_else(|| program(exec).map(Starts::Program))
}

/// The name of the program an Exec= line starts, past `env VAR=…`; none
/// for flatpak (its scope gives it away instead).
fn program(exec: &str) -> Option<String> {
    let mut words = exec.split_whitespace().map(|word| word.trim_matches('"'));
    let mut word = words.next()?;
    if word == "env" || word.ends_with("/env") {
        word = words.find(|word| !word.contains('='))?;
    }
    let name = Path::new(word).file_name()?.to_str()?;
    // An interpreter or a runner would match every other script it runs:
    // only the desktop's scope tells those apart.
    let shared = [
        "flatpak", "sh", "bash", "dash", "zsh", "perl", "ruby", "java", "node", "nodejs", "gjs",
        "wine", "wine64", "mono", "dotnet", "electron", "snap", "steam", "xdg-open",
    ];
    let runner = shared.contains(&name)
        || ["python", "electron", "lua", "php", "java"]
            .iter()
            .any(|prefix| name.starts_with(prefix));
    (!runner && !name.is_empty() && name.len() <= 64).then(|| name.to_owned())
}

/// Whether its owner shares the list.
pub fn shared(data_dir: &Path) -> bool {
    fs::read_to_string(data_dir.join(SHARE_FILE)).is_ok_and(|text| text.trim() == "see")
}

/// `fusion worker apps off|see`.
pub fn set_shared(data_dir: &Path, on: bool) -> Result<()> {
    let path = data_dir.join(SHARE_FILE);
    if on {
        fs::create_dir_all(data_dir)?;
        fs::write(&path, "see\n").with_context(|| format!("writing {}", path.display()))
    } else {
        match fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(error).with_context(|| format!("removing {}", path.display()))
            }
            _ => Ok(()),
        }
    }
}

/// The ids its owner marked to make room.
pub fn room(data_dir: &Path) -> Vec<String> {
    let text = fs::read_to_string(data_dir.join(ROOM_FILE)).unwrap_or_default();
    let mut ids: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|id| valid_app_id(id))
        .map(str::to_owned)
        .collect();
    ids.dedup();
    ids.truncate(MAX_ROOM);
    ids
}

/// `fusion worker apps room|unroom <id>`.
pub fn set_room(data_dir: &Path, id: &str, on: bool) -> Result<()> {
    if !valid_app_id(id) {
        bail!(fusion_i18n::t!(
            "{id:?} is not an application id (see fusion worker apps)",
            "{id:?} no es un identificador de aplicación (mira fusion worker apps)"
        ));
    }
    let mut ids = room(data_dir);
    ids.retain(|marked| marked != id);
    if on {
        if ids.len() >= MAX_ROOM {
            bail!(fusion_i18n::t!(
                "at most {MAX_ROOM} applications can be marked",
                "como mucho se pueden marcar {MAX_ROOM} aplicaciones"
            ));
        }
        ids.push(id.to_owned());
    }
    fs::create_dir_all(data_dir)?;
    let path = data_dir.join(ROOM_FILE);
    let text: String = ids.iter().flat_map(|id| [id.as_str(), "\n"]).collect();
    fs::write(&path, text).with_context(|| format!("writing {}", path.display()))
}

/// How systemd writes an id in a unit name ('-' is "\x2d").
fn escaped(id: &str) -> String {
    id.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b':' | b'_' | b'.' => {
                char::from(byte).to_string()
            }
            _ => format!("\\x{byte:02x}"),
        })
        .collect()
}

/// The Steam game a process of this command line runs: Steam starts each
/// one as `…/reaper SteamLaunch AppId=<n> -- …`, which lives as long as it.
fn steam_game(cmdline: &str) -> Option<u32> {
    let mut args = cmdline.split('\0').skip_while(|arg| *arg != "SteamLaunch");
    args.nth(1)?.strip_prefix("AppId=")?.parse().ok()
}

/// The first of `marked` (id, what it starts) that has a process under
/// `proc`: a desktop session puts each launched application in a scope named
/// app-<launcher>-<id>-<n>.scope (flatpak too); otherwise the name of the
/// program it runs. A Steam game only by its number: opened from the menu
/// with Steam closed, its scope is Steam's, and stays after the game.
/// shortcut: misses other programs started by another one (Lutris games); a
/// list of their processes per ficha when hardware shows it (H5).
pub fn open_now(proc: &Path, marked: &[(String, Option<Starts>)], own: &Own) -> Option<String> {
    if marked.is_empty() {
        return None;
    }
    let scopes: Vec<(String, String)> = marked
        .iter()
        .map(|(id, _)| {
            let id_escaped = escaped(id);
            (format!("-{id_escaped}-"), format!("-{id_escaped}@"))
        })
        .collect();
    let games = marked
        .iter()
        .any(|(_, starts)| matches!(starts, Some(Starts::SteamGame(_))));
    // (pid, parent, cgroup, what it runs).
    let mut seen: Vec<(u32, u32, String, Option<Starts>)> = Vec::new();
    for item in fs::read_dir(proc).ok()?.flatten() {
        let Some(pid) = item
            .file_name()
            .to_str()
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        let dir = item.path();
        let small = |name: &str| {
            let mut text = String::new();
            if let Ok(file) = fs::File::open(dir.join(name)) {
                let _ = file.take(4096).read_to_string(&mut text);
            }
            text
        };
        // "pid (name) state ppid …": the name may hold spaces and ')'.
        let stat = small("stat");
        let parent = stat
            .rfind(')')
            .and_then(|end| stat[end + 1..].split_whitespace().nth(1))
            .and_then(|ppid| ppid.parse().ok())
            .unwrap_or(0);
        let exe = fs::read_link(dir.join("exe"))
            .ok()
            .and_then(|path| Some(path.file_name()?.to_str()?.to_owned()));
        let game = (games && exe.as_deref() == Some("reaper"))
            .then(|| steam_game(&small("cmdline")))
            .flatten()
            .map(Starts::SteamGame);
        let runs = game.or(exe.map(Starts::Program));
        seen.push((pid, parent, small("cgroup"), runs));
    }
    // The Worker's own: what descends from it, and what runs in its cgroup
    // (jobs moved there may have another parent).
    let mut fusion = vec![own.pid];
    let mut grew = true;
    while grew {
        grew = false;
        for (pid, parent, _, _) in &seen {
            if fusion.contains(parent) && !fusion.contains(pid) {
                fusion.push(*pid);
                grew = true;
            }
        }
    }
    let in_own_cgroup = |cgroup: &str| {
        own.cgroup.as_deref().is_some_and(|mine| {
            cgroup.lines().any(|line| {
                line.split_once("::").is_some_and(|(_, path)| {
                    path.strip_prefix(mine)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                })
            })
        })
    };
    for (pid, _, cgroup, runs) in &seen {
        if fusion.contains(pid) || in_own_cgroup(cgroup) {
            continue;
        }
        for ((id, starts), (dash, at)) in marked.iter().zip(&scopes) {
            let game = matches!(starts, Some(Starts::SteamGame(_)));
            let scoped = !game
                && cgroup.split('/').any(|unit| {
                    unit.starts_with("app-")
                        && (unit.contains(dash.as_str()) || unit.contains(at.as_str()))
                });
            if scoped || (runs.is_some() && runs == starts) {
                return Some(id.clone());
            }
        }
    }
    None
}

/// The Worker itself, whose processes never make it busy.
#[derive(Clone, Debug, Default)]
pub struct Own {
    pub pid: u32,
    /// Its cgroup as /proc/<pid>/cgroup writes it ("/user.slice/…"), when
    /// it has one of its own for its jobs.
    pub cgroup: Option<String>,
}

/// Follows what is open with [`ROOM_LINGER`]: the application seen last,
/// until it has been closed that long.
#[derive(Default)]
pub struct Linger {
    last: Option<(String, Instant)>,
}

impl Linger {
    pub fn update(&mut self, seen: Option<String>, now: Instant) -> Option<String> {
        match seen {
            Some(id) => self.last = Some((id, now)),
            None => {
                if self
                    .last
                    .as_ref()
                    .is_some_and(|(_, at)| now.duration_since(*at) >= ROOM_LINGER)
                {
                    self.last = None;
                }
            }
        }
        self.last.as_ref().map(|(id, _)| id.clone())
    }
}

/// What `fusion worker apps` prints, and the panel shows.
pub fn marked_programs(entries: &[Entry], room: &[String]) -> Vec<(String, Option<Starts>)> {
    room.iter()
        .map(|id| {
            let starts = entries
                .iter()
                .find(|entry| &entry.id == id)
                .and_then(|entry| entry.starts.clone());
            (id.clone(), starts)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn app(name: &str, extra: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName={name}\nExec=/usr/bin/{name} %U\n{extra}")
    }

    #[test]
    fn reads_the_menu_without_starting_anything() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "org.blender.Blender.desktop",
            &app("Blender", "Categories=Graphics;3DGraphics;\n"),
        );
        write(
            dir.path(),
            "steam.desktop",
            &app("Steam", "Categories=Game;\n"),
        );
        write(
            dir.path(),
            "gnome-control.desktop",
            &app("Ajustes", "Categories=GNOME;Settings;\n"),
        );
        write(
            dir.path(),
            "kde4/okular.desktop",
            &app("Okular", "Categories=Office;\n"),
        );
        let entries = scan(&[dir.path().to_path_buf()]);
        let found: Vec<_> = entries
            .iter()
            .map(|e| (e.id.as_str(), e.category))
            .collect();
        assert_eq!(
            found,
            [
                ("gnome-control", "settings"),
                ("org.blender.Blender", "graphics"),
                ("kde4-okular", "office"),
                ("steam", "game"),
            ]
        );
        assert_eq!(entries[1].starts, Some(Starts::Program("Blender".into())));
    }

    #[test]
    fn broken_huge_hidden_and_repeated_files_are_skipped() {
        let (user, system) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // Broken: no group, not UTF-8, no name, not an application.
        write(
            system.path(),
            "nogroup.desktop",
            "Type=Application\nName=X\n",
        );
        fs::write(
            system.path().join("binary.desktop"),
            [0xff, 0xfe, 0x00, 0x9f],
        )
        .unwrap();
        write(
            system.path(),
            "noname.desktop",
            "[Desktop Entry]\nType=Application\n",
        );
        write(
            system.path(),
            "link.desktop",
            "[Desktop Entry]\nType=Link\nName=Web\n",
        );
        write(
            system.path(),
            "nodisplay.desktop",
            &app("Hidden", "NoDisplay=true\n"),
        );
        write(
            system.path(),
            "samdump2.desktop",
            &app("samdump2", "Terminal=true\n"),
        );
        // Huge: past 64 KiB.
        let huge = app("Huge", &"X-Pad=y\n".repeat(10_000));
        write(system.path(), "huge.desktop", &huge);
        // The user's copy hides the system's, and repeated ids count once.
        write(
            system.path(),
            "brave.desktop",
            &app("Brave", "Categories=Network;\n"),
        );
        write(user.path(), "brave.desktop", &app("Brave", "Hidden=true\n"));
        write(system.path(), "code.desktop", &app("Code", ""));
        write(user.path(), "code.desktop", &app("Code mine", ""));
        // A bad id is never read.
        write(system.path(), "bad\nid.desktop", &app("Bad", ""));
        let entries = scan(&[user.path().to_path_buf(), system.path().to_path_buf()]);
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Code mine"]);
    }

    #[test]
    fn malicious_names_are_cut_and_cleaned() {
        assert_eq!(
            clean_name("<img src=x onerror=alert(1)>").as_deref(),
            Some("<img src=x onerror=alert(1)>"),
            "kept as text: the page writes textContent"
        );
        assert_eq!(
            clean_name("a\u{202e}b\u{200b}c\x07").as_deref(),
            Some("abc")
        );
        assert_eq!(clean_name(" \t ").as_deref(), None);
        assert_eq!(
            clean_name(&"é".repeat(500)).unwrap().chars().count(),
            MAX_NAME
        );
        for bad in [
            "",
            "../etc/passwd",
            " a",
            "a\n",
            "a\u{202e}b",
            &"a".repeat(129),
        ] {
            assert!(!valid_app_id(bad), "{bad:?}");
        }
        for good in ["org.signal.Signal", "Garry's Mod", "Empire: Total War"] {
            assert!(valid_app_id(good), "{good}");
        }
    }

    #[test]
    fn at_most_max_apps_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..MAX_APPS + 20 {
            write(
                dir.path(),
                &format!("a{n:04}.desktop"),
                &app(&format!("A{n:04}"), ""),
            );
        }
        assert_eq!(scan(&[dir.path().to_path_buf()]).len(), MAX_APPS);
    }

    #[test]
    fn off_sends_nothing() {
        let local = Local {
            shared: false,
            entries: vec![Entry {
                id: "brave".into(),
                name: "Brave".into(),
                category: "network",
                starts: None,
            }],
            open: None,
        };
        assert_eq!(
            local.list(),
            AppList {
                shared: false,
                apps: vec![]
            }
        );
        let local = Local {
            shared: true,
            ..local
        };
        assert_eq!(local.list().apps.len(), 1);
    }

    #[test]
    fn share_and_room_marks_live_in_the_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!shared(dir.path()));
        set_shared(dir.path(), true).unwrap();
        assert!(shared(dir.path()));
        set_shared(dir.path(), false).unwrap();
        set_shared(dir.path(), false).unwrap();
        assert!(!shared(dir.path()));
        set_room(dir.path(), "steam", true).unwrap();
        set_room(dir.path(), "brave", true).unwrap();
        set_room(dir.path(), "steam", true).unwrap();
        assert_eq!(room(dir.path()), ["brave", "steam"]);
        set_room(dir.path(), "brave", false).unwrap();
        assert_eq!(room(dir.path()), ["steam"]);
        assert!(set_room(dir.path(), "a\nb", true).is_err());
    }

    #[test]
    fn an_open_application_is_found_by_scope_or_program() {
        let proc = tempfile::tempdir().unwrap();
        let nobody = Own {
            pid: 1,
            cgroup: None,
        };
        write(
            proc.path(),
            "100/cgroup",
            "0::/user.slice/user@1000.service/app.slice/app-gnome-brave\\x2dbrowser-4242.scope\n",
        );
        write(
            proc.path(),
            "200/cgroup",
            "0::/user.slice/user@1000.service/app.slice/app-flatpak-org.signal.Signal-77.scope\n",
        );
        write(proc.path(), "self/cgroup", "0::/app-gnome-steam-1.scope\n");
        let marked = |id: &str, program: Option<&str>| {
            vec![(
                id.to_owned(),
                program.map(|name| Starts::Program(name.to_owned())),
            )]
        };
        assert_eq!(
            open_now(proc.path(), &marked("brave-browser", None), &nobody).as_deref(),
            Some("brave-browser")
        );
        assert_eq!(
            open_now(proc.path(), &marked("org.signal.Signal", None), &nobody).as_deref(),
            Some("org.signal.Signal")
        );
        assert_eq!(
            open_now(proc.path(), &marked("brave", None), &nobody),
            None,
            "brave is not brave-browser"
        );
        assert_eq!(
            open_now(proc.path(), &marked("steam", None), &nobody),
            None,
            "only numbered processes"
        );
        std::os::unix::fs::symlink("/usr/bin/true", proc.path().join("100/exe")).unwrap();
        assert_eq!(
            open_now(proc.path(), &marked("x", Some("true")), &nobody).as_deref(),
            Some("x")
        );
        assert_eq!(open_now(proc.path(), &[], &nobody), None);
    }

    /// The command lines are those of Steam's own log on the ASUS.
    #[test]
    fn a_steam_game_is_open_while_steams_process_for_it_lives() {
        let menu = tempfile::tempdir().unwrap();
        for (name, game) in [("Garry's Mod", "4000"), ("Hearts of Iron IV", "394360")] {
            write(
                menu.path(),
                &format!("{name}.desktop"),
                &format!(
                    "[Desktop Entry]\nType=Application\nName={name}\nExec=steam steam://rungameid/{game}\n"
                ),
            );
        }
        let entries = scan(&[menu.path().to_path_buf()]);
        let data = tempfile::tempdir().unwrap();
        for entry in &entries {
            set_room(data.path(), &entry.id, true).unwrap();
        }
        let marked = marked_programs(&entries, &room(data.path()));
        assert_eq!(marked.len(), 2);
        let proc = tempfile::tempdir().unwrap();
        let nobody = Own {
            pid: 1,
            cgroup: None,
        };
        let open = || open_now(proc.path(), &marked, &nobody);
        // Steam alone, in the scope of the game that opened it.
        let steam = "0::/user.slice/app.slice/app-cosmic-Garry\\x27s\\x20Mod-9.scope\n";
        write(proc.path(), "10/cgroup", steam);
        write(proc.path(), "10/cmdline", "/home/x/.steam/steam\0");
        std::os::unix::fs::symlink("/x/ubuntu12_32/steam", proc.path().join("10/exe")).unwrap();
        assert_eq!(open(), None);
        write(proc.path(), "20/cgroup", steam);
        write(
            proc.path(),
            "20/cmdline",
            "/x/steamrt64/reaper\0SteamLaunch\0AppId=394360\0--\0/x/_v2-entry-point\0",
        );
        std::os::unix::fs::symlink("/x/steamrt64/reaper", proc.path().join("20/exe")).unwrap();
        assert_eq!(open().as_deref(), Some("Hearts of Iron IV"));
        fs::remove_dir_all(proc.path().join("20")).unwrap();
        assert_eq!(open(), None);
    }

    #[test]
    fn a_name_with_spaces_is_found_by_its_scope() {
        assert_eq!(escaped("Garry's Mod-2"), "Garry\\x27s\\x20Mod\\x2d2");
    }

    #[test]
    fn the_workers_own_jobs_never_make_it_busy() {
        let proc = tempfile::tempdir().unwrap();
        let stat = |pid: u32, parent: u32| format!("{pid} (bl ender) S {parent} 1 1 0\n");
        // 500 is the Worker, 501 its job's sandbox, 502 the blender it runs.
        write(proc.path(), "500/stat", &stat(500, 1));
        write(proc.path(), "501/stat", &stat(501, 500));
        write(proc.path(), "502/stat", &stat(502, 501));
        write(
            proc.path(),
            "502/cgroup",
            "0::/user.slice/fusion.scope/jobs/j1\n",
        );
        std::os::unix::fs::symlink("/opt/blender/blender", proc.path().join("502/exe")).unwrap();
        // 600 was moved into its jobs cgroup and has another parent.
        write(proc.path(), "600/stat", &stat(600, 1));
        write(
            proc.path(),
            "600/cgroup",
            "0::/user.slice/fusion.scope/jobs/j2\n",
        );
        std::os::unix::fs::symlink("/opt/blender/blender", proc.path().join("600/exe")).unwrap();
        // A scope whose name only starts like it is not its own.
        write(proc.path(), "700/stat", &stat(700, 1));
        write(
            proc.path(),
            "700/cgroup",
            "0::/user.slice/fusion.scope2/x\n",
        );
        let marked = vec![(
            "blender".to_owned(),
            Some(Starts::Program("blender".to_owned())),
        )];
        let own = Own {
            pid: 500,
            cgroup: Some("/user.slice/fusion.scope".to_owned()),
        };
        assert_eq!(
            open_now(proc.path(), &marked, &own),
            None,
            "only Fusion's blender runs"
        );
        std::os::unix::fs::symlink("/opt/blender/blender", proc.path().join("700/exe")).unwrap();
        assert_eq!(
            open_now(proc.path(), &marked, &own).as_deref(),
            Some("blender"),
            "the owner's"
        );
        // Without its own cgroup, the moved one counts; its descendants still do not.
        let tree_only = Own {
            pid: 500,
            cgroup: None,
        };
        fs::remove_file(proc.path().join("700/exe")).unwrap();
        assert_eq!(
            open_now(proc.path(), &marked, &tree_only).as_deref(),
            Some("blender")
        );
        fs::remove_file(proc.path().join("600/exe")).unwrap();
        assert_eq!(open_now(proc.path(), &marked, &tree_only), None);
    }

    #[test]
    fn closing_and_opening_quickly_does_not_flap() {
        let start = Instant::now();
        let mut linger = Linger::default();
        assert_eq!(
            linger.update(Some("steam".into()), start),
            Some("steam".into())
        );
        assert_eq!(
            linger.update(None, start + Duration::from_secs(5)),
            Some("steam".into())
        );
        assert_eq!(
            linger.update(Some("steam".into()), start + Duration::from_secs(6)),
            Some("steam".into())
        );
        assert_eq!(
            linger.update(None, start + Duration::from_secs(25)),
            Some("steam".into())
        );
        assert_eq!(
            linger.update(None, start + ROOM_LINGER + Duration::from_secs(6)),
            None
        );
    }

    #[test]
    fn the_name_comes_in_the_worker_language() {
        let text = "[Desktop Entry]\nType=Application\nName=Files\nName[es_ES]=Archivos (ES)\nName[es]=Archivos\nName[esperanto]=Dosieroj\nName[de]=Dateien\n";
        assert_eq!(parse("files", text, "es").unwrap().name, "Archivos");
        assert_eq!(parse("files", text, "en").unwrap().name, "Files");
        let near = "[Desktop Entry]\nType=Application\nName=Files\nName[es_MX]=Archivos MX\n";
        assert_eq!(parse("files", near, "es").unwrap().name, "Archivos MX");
        // Cleaned and cut as Name; empty falls back to Name; other groups do not count.
        let odd = "[Desktop Entry]\nType=Application\nName=Files\nName[es]=\u{202e} \n[Desktop Action new]\nName[es]=Nueva\n".to_owned();
        assert_eq!(parse("files", &odd, "es").unwrap().name, "Files");
        let long = format!(
            "[Desktop Entry]\nType=Application\nName=X\nName[es]={}\x07\n",
            "ñ".repeat(200)
        );
        assert_eq!(
            parse("x", &long, "es").unwrap().name.chars().count(),
            MAX_NAME
        );
    }

    #[test]
    fn exec_lines_give_the_program_name() {
        assert_eq!(
            program("env GDK_BACKEND=x11 /opt/brave/brave %U").as_deref(),
            Some("brave")
        );
        assert_eq!(
            program("\"/usr/bin/code\" --new-window").as_deref(),
            Some("code")
        );
        assert_eq!(program("/usr/bin/flatpak run org.signal.Signal"), None);
        for exec in [
            "python3 /usr/bin/meld",
            "/usr/bin/python3.12 -m thing",
            "sh -c 'x'",
            "bash /opt/a.sh",
            "java -jar app.jar",
            "electron28 /usr/lib/app",
            "gjs /usr/bin/x",
            "env A=1 node app.js",
            "wine game.exe",
            "steam steam://rungameid/1",
        ] {
            assert_eq!(program(exec), None, "{exec}");
        }
        assert_eq!(program(""), None);
    }
}
