//! Aplicaciones (parts A and C): the applications of this machine's menu,
//! read from its .desktop files without starting any, and the games of
//! `games`; whether its owner lets the Master see them, or also use them
//! (`apps-share`); and what is chosen for each one, one file each: to make
//! room (`apps-room`: while one is open, the Worker tells the Master «busy»,
//! never which one), and what speeds it up (`prefer`, `ahead`, `shaders`).

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail};
use fusion_network::protocol::{invisible, valid_app_id};
use fusion_proto::v1::{AppList, DetectedApp};

/// "see" or "use" while its owner shares the list; absent: off.
const SHARE_FILE: &str = "apps-share";
/// What is chosen for each application: its id in the file, one per line.
pub const ROOM_FILE: &str = "apps-room";
pub const PREFER_FILE: &str = "apps-prefer";
pub const AHEAD_FILE: &str = "apps-ahead";
pub const SHADERS_FILE: &str = "apps-shaders";
/// Larger .desktop files are skipped: a menu entry is a few KiB.
const MAX_FILE: u64 = 64 * 1024;
/// Files looked at in all, against a folder full of junk.
const MAX_FILES: usize = 4000;
/// Entries kept and sent: terminal commands are the first to go (Parrot's
/// menu has 600).
pub const MAX_APPS: usize = 1000;
pub const MAX_NAME: usize = 80;
/// Kept in each file.
pub const MAX_MARKS: usize = 32;
/// How long a marked application must stay closed before the Worker takes
/// work again: opening and closing it quickly does not flap.
pub const ROOM_LINGER: Duration = Duration::from_secs(20);
/// The categories a Master accepts.
pub const CATEGORIES: [&str; 10] = [
    "game",
    "settings",
    "development",
    "graphics",
    "media",
    "network",
    "office",
    "science",
    "terminal",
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
    /// One Lutris starts, under a process of its own that says its title.
    LutrisGame { title: String, slug: String },
}

impl Starts {
    pub fn is_game(&self) -> bool {
        !matches!(self, Self::Program(_))
    }
}

/// One menu entry. `starts` and `folder` stay here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub category: &'static str,
    pub starts: Option<Starts>,
    /// Where a game is installed, when its launcher says it.
    pub folder: Option<PathBuf>,
}

/// What its owner lets the Master do with its applications.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Share {
    #[default]
    Off,
    /// See their names.
    See,
    /// Also open one of them, watch it and choose what is used for it.
    Use,
}

impl Share {
    pub fn word(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::See => "see",
            Self::Use => "use",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        [Self::Off, Self::See, Self::Use]
            .into_iter()
            .find(|share| share.word() == word)
    }
}

/// What is chosen for the applications, by their ids.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chosen {
    pub room: Vec<String>,
    pub prefer: Vec<String>,
    pub ahead: Vec<String>,
    pub shaders: Vec<String>,
}

impl Chosen {
    pub fn read(data_dir: &Path) -> Self {
        Self {
            room: marks(data_dir, ROOM_FILE),
            prefer: marks(data_dir, PREFER_FILE),
            ahead: marks(data_dir, AHEAD_FILE),
            shaders: marks(data_dir, SHADERS_FILE),
        }
    }

    /// Those looked for while they are open.
    pub fn followed(&self) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for id in self.room.iter().chain(&self.prefer).chain(&self.ahead) {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        ids
    }
}

/// What the Worker knows of its applications now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Local {
    pub share: Share,
    pub chosen: Chosen,
    pub entries: Vec<Entry>,
    /// A marked application that is open (or closed less than
    /// [`ROOM_LINGER`] ago).
    pub open: Option<String>,
    /// It starts again when its jobs end, for what its owner ticked (see
    /// `helps`): until then it takes nothing new.
    pub restarting: bool,
    /// Those with preference now, and why others have none (see `prefer`).
    pub preferred: Vec<String>,
    pub not_preferred: Vec<(String, &'static str)>,
    /// The machine goes at full speed for one of them.
    pub full_speed: bool,
    /// It has such a setting.
    pub can_speed: bool,
}

impl Local {
    /// What the Master may see: nothing unless shared.
    pub fn list(&self) -> AppList {
        let usable = self.share == Share::Use;
        let has = |ids: &[String], entry: &Entry| usable && ids.contains(&entry.id);
        AppList {
            shared: self.share != Share::Off,
            usable,
            can_speed: usable && self.can_speed,
            apps: if self.share != Share::Off {
                self.entries
                    .iter()
                    .map(|entry| DetectedApp {
                        id: entry.id.clone(),
                        name: entry.name.clone(),
                        category: entry.category.to_owned(),
                        room: has(&self.chosen.room, entry),
                        prefer: has(&self.chosen.prefer, entry),
                        ahead: has(&self.chosen.ahead, entry),
                        shaders: has(&self.chosen.shaders, entry),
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

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// When each folder last changed: a new stamp means read them again.
pub fn stamp(dirs: &[PathBuf]) -> Vec<Option<SystemTime>> {
    dirs.iter()
        .chain(&crate::games::places(&home()))
        .map(|dir| fs::metadata(dir).and_then(|meta| meta.modified()).ok())
        .collect()
}

/// All this machine has: its menu's and its launchers' games, by name.
pub fn all(dirs: &[PathBuf]) -> Vec<Entry> {
    let mut entries = scan(dirs);
    crate::games::add(&mut entries, &home());
    let name = |entry: &Entry| entry.name.to_lowercase();
    entries.sort_by_key(|entry| (entry.category == "terminal", name(entry)));
    entries.truncate(MAX_APPS);
    entries.sort_by_key(name);
    entries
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
    entries
}

/// The Exec= line of the menu entry `id`: the first one of that id, as
/// [`scan`] does.
pub fn exec(dirs: &[PathBuf], id: &str) -> Option<String> {
    let mut budget = MAX_FILES;
    let path = dirs.iter().find_map(|dir| {
        let mut files = Vec::new();
        collect(dir, dir, 0, &mut files, &mut budget);
        files.sort();
        files.into_iter().find(|(one, _)| one == id)
    })?;
    exec_line(&read_entry(&path.1)?).map(str::to_owned)
}

fn exec_line(text: &str) -> Option<&str> {
    text.lines()
        .skip_while(|line| line.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| line.trim().strip_prefix("Exec="))
}

/// The programs, by full path, of the menu entries whose id has `word`.
pub fn menu_programs(dirs: &[PathBuf], word: &str) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut budget = MAX_FILES;
    for dir in dirs {
        collect(dir, dir, 0, &mut files, &mut budget);
    }
    files
        .into_iter()
        .filter(|(id, _)| id.to_lowercase().contains(word))
        .filter_map(|(_, path)| {
            let text = read_entry(&path)?;
            let exec = exec_line(&text)?;
            // Its first full path, past `env VAR=…`; quoted, it may have spaces.
            let start = exec.find('/')?;
            let end = if exec[..start].ends_with('"') {
                '"'
            } else {
                ' '
            };
            let program = PathBuf::from(exec[start..].split(end).next()?);
            // Never an argument: `blender /a/scene.blend`.
            let before = exec[..start].trim_end_matches('"').split_whitespace();
            before
                .into_iter()
                .all(|word| word == "env" || word.contains('='))
                .then_some(program)
        })
        .filter(|program| program.file_name().is_some_and(|name| name != "env"))
        .collect()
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
    // Opening a pipe would wait for who writes to it.
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = fs::File::open(path).ok()?;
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
    let (mut hidden, mut terminal) = (false, false);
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
            "NoDisplay" | "Hidden" => hidden |= value == "true",
            "Terminal" => terminal = value == "true",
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
        category: if terminal {
            "terminal"
        } else {
            category(categories)
        },
        starts: exec.and_then(starts),
        folder: None,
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

/// What its owner lets the Master do.
pub fn share(data_dir: &Path) -> Share {
    let text = fs::read_to_string(data_dir.join(SHARE_FILE)).unwrap_or_default();
    Share::from_word(text.trim()).unwrap_or_default()
}

/// `fusion worker apps off|see|use`.
pub fn set_share(data_dir: &Path, share: Share) -> Result<()> {
    let path = data_dir.join(SHARE_FILE);
    if share != Share::Off {
        fs::create_dir_all(data_dir)?;
        fs::write(&path, format!("{}\n", share.word()))
            .with_context(|| format!("writing {}", path.display()))
    } else {
        match fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(error).with_context(|| format!("removing {}", path.display()))
            }
            _ => Ok(()),
        }
    }
}

/// The ids in `file`, one of the above.
pub fn marks(data_dir: &Path, file: &str) -> Vec<String> {
    let text = fs::read_to_string(data_dir.join(file)).unwrap_or_default();
    let mut ids: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|id| valid_app_id(id))
        .map(str::to_owned)
        .collect();
    ids.dedup();
    ids.truncate(MAX_MARKS);
    ids
}

/// Puts `id` in `file`, or takes it out.
pub fn set_mark(data_dir: &Path, file: &str, id: &str, on: bool) -> Result<()> {
    if !valid_app_id(id) {
        bail!(fusion_i18n::t!(
            "{id:?} is not an application id (see fusion worker apps)",
            "{id:?} no es un identificador de aplicación (mira fusion worker apps)"
        ));
    }
    let mut ids = marks(data_dir, file);
    ids.retain(|marked| marked != id);
    if on {
        if ids.len() >= MAX_MARKS {
            bail!(fusion_i18n::t!(
                "at most {MAX_MARKS} applications can be marked",
                "como mucho se pueden marcar {MAX_MARKS} aplicaciones"
            ));
        }
        ids.push(id.to_owned());
    }
    fs::create_dir_all(data_dir)?;
    let path = data_dir.join(file);
    let text: String = ids.iter().flat_map(|id| [id.as_str(), "\n"]).collect();
    // Whole or not at all: read again every two seconds.
    let new = path.with_extension("new");
    fs::write(&new, text)
        .and_then(|()| fs::rename(&new, &path))
        .with_context(|| format!("writing {}", path.display()))
}

/// How systemd writes an id in a unit name ('-' is "\x2d").
pub fn escaped(id: &str) -> String {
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

/// The title of the Lutris game a process of this command line runs: Lutris
/// starts each one as `python3 …/lutris-wrapper <title> <n> <n> …`, which
/// then may call itself `lutris-wrapper: <title>`, and lives as long as it.
fn lutris_game(cmdline: &str) -> Option<&str> {
    let mut args = cmdline.split('\0');
    let first = args.next()?;
    if let Some(title) = first.strip_prefix("lutris-wrapper: ") {
        return Some(title.trim_end());
    }
    args.next()?
        .ends_with("/lutris-wrapper")
        .then(|| args.next())
        .flatten()
}

/// Whether a program of this name may be a launcher's process for a game.
fn wraps_games(name: &str) -> bool {
    name == "reaper" || name.starts_with("python")
}

/// What a process runs, by its program and its command line. Of a Lutris
/// game, only its title.
pub fn runs(exe: &str, cmdline: &str) -> Option<Starts> {
    let name = Path::new(exe).file_name()?.to_str()?;
    let game = match name {
        "reaper" => steam_game(cmdline).map(Starts::SteamGame),
        name if wraps_games(name) => lutris_game(cmdline).map(|title| Starts::LutrisGame {
            title: title.to_owned(),
            slug: String::new(),
        }),
        _ => None,
    };
    Some(game.unwrap_or_else(|| Starts::Program(name.to_owned())))
}

/// How the group of its own that Fusion gave to `id` starts (see `prefer`).
pub fn own_group(id: &str) -> String {
    format!("app-fusion-own-{}-", escaped(id))
}

/// Whether a process in `cgroup` that runs `runs` is the application `id`,
/// which starts `starts` (see [`open_now`]).
pub fn is_app(id: &str, starts: Option<&Starts>, cgroup: &str, runs: Option<&Starts>) -> bool {
    let own = own_group(id);
    let id = escaped(id);
    let (dash, at) = (format!("-{id}-"), format!("-{id}@"));
    let scoped = cgroup.split('/').any(|unit| {
        // A game's is its launcher's, unless Fusion gave it one.
        if starts.is_some_and(Starts::is_game) {
            unit.starts_with(own.as_str())
        } else {
            unit.starts_with("app-") && (unit.contains(dash.as_str()) || unit.contains(at.as_str()))
        }
    });
    let same = match (runs, starts) {
        (Some(Starts::LutrisGame { title, .. }), Some(Starts::LutrisGame { title: own, .. })) => {
            title == own
        }
        (Some(runs), Some(starts)) => runs == starts,
        _ => false,
    };
    scoped || same
}

/// The first of `marked` (id, what it starts) that has a process under
/// `proc`: a desktop session puts each launched application in a scope named
/// app-<launcher>-<id>-<n>.scope (flatpak too); otherwise the name of the
/// program it runs. A Steam game only by its number: opened from the menu
/// with Steam closed, its scope is Steam's, and stays after the game.
#[cfg(test)]
pub fn open_now(proc: &Path, marked: &[(String, Option<Starts>)], own: &Own) -> Option<String> {
    let first = open_all(proc, marked, own).into_iter().next();
    first.map(|one| one.id)
}

/// One that is open: its id, the cgroup of one of its processes, and all of
/// them with what they started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Open {
    pub id: String,
    pub cgroup: String,
    pub pids: Vec<u32>,
}

/// All those open.
/// shortcut: misses what another program starts (other launchers' games); a
/// list of their processes per ficha when hardware shows it (H5).
pub fn open_all(proc: &Path, marked: &[(String, Option<Starts>)], own: &Own) -> Vec<Open> {
    let mut open: Vec<Open> = Vec::new();
    if marked.is_empty() {
        return open;
    }
    let games = marked
        .iter()
        .any(|(_, starts)| starts.as_ref().is_some_and(Starts::is_game));
    // (pid, parent, cgroup, what it runs).
    let mut seen: Vec<(u32, u32, String, Option<Starts>)> = Vec::new();
    for item in fs::read_dir(proc).into_iter().flatten().flatten() {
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
            .and_then(|path| Some(path.to_str()?.to_owned()))
            .unwrap_or_default();
        let program = exe.rsplit('/').next().unwrap_or_default();
        let cmdline = if games && wraps_games(program) {
            small("cmdline")
        } else {
            String::new()
        };
        let runs = runs(&exe, &cmdline);
        seen.push((pid, parent, small("cgroup"), runs));
    }
    // The Worker's own: what descends from it, and what runs in its cgroup
    // (jobs moved there may have another parent).
    let descend = |family: &mut Vec<u32>| {
        let mut grew = true;
        while grew {
            grew = false;
            for (pid, parent, _, _) in &seen {
                if family.contains(parent) && !family.contains(pid) {
                    family.push(*pid);
                    grew = true;
                }
            }
        }
    };
    let mut fusion = vec![own.pid];
    descend(&mut fusion);
    for (pid, _, cgroup, runs) in &seen {
        if fusion.contains(pid) || own.has(cgroup) {
            continue;
        }
        for (id, starts) in marked {
            if !is_app(id, starts.as_ref(), cgroup, runs.as_ref()) {
                continue;
            }
            match open.iter_mut().find(|one| &one.id == id) {
                Some(one) => one.pids.push(*pid),
                None => open.push(Open {
                    id: id.clone(),
                    cgroup: cgroup.clone(),
                    pids: vec![*pid],
                }),
            }
        }
    }
    for one in &mut open {
        descend(&mut one.pids);
        // The Worker itself may have been started from a marked terminal.
        one.pids.retain(|pid| {
            let its = |(seen, _, cgroup, _): &(u32, u32, String, _)| seen == pid && own.has(cgroup);
            !fusion.contains(pid) && !seen.iter().any(its)
        });
    }
    open
}

/// The Worker itself, whose processes never make it busy.
#[derive(Clone, Debug, Default)]
pub struct Own {
    pub pid: u32,
    /// Its cgroup as /proc/<pid>/cgroup writes it ("/user.slice/…"), when
    /// it has one of its own for its jobs.
    pub cgroup: Option<String>,
}

impl Own {
    /// Whether a process of this cgroup file is in the Worker's.
    pub fn has(&self, cgroup: &str) -> bool {
        self.cgroup.as_deref().is_some_and(|mine| {
            cgroup.lines().any(|line| {
                line.split_once("::").is_some_and(|(_, path)| {
                    path.strip_prefix(mine)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                })
            })
        })
    }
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
            &app("samdump2", "Terminal=true\nCategories=System;\n"),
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
        let found: Vec<_> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.category))
            .collect();
        assert_eq!(found, [("Code mine", "other"), ("samdump2", "terminal")]);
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
            // The commands first by name, and the last ones to stay.
            let extra = if n < 40 { "Terminal=true\n" } else { "" };
            write(
                dir.path(),
                &format!("a{n:04}.desktop"),
                &app(&format!("A{n:04}"), extra),
            );
        }
        let kept = all(&[dir.path().to_path_buf()]);
        let commands = kept.iter().filter(|e| e.category == "terminal").count();
        assert_eq!(kept.len(), MAX_APPS);
        assert!(commands <= 20, "{commands}");
    }

    #[test]
    fn off_sends_nothing() {
        let local = Local {
            entries: vec![Entry {
                id: "brave".into(),
                name: "Brave".into(),
                category: "network",
                starts: None,
                folder: None,
            }],
            chosen: Chosen {
                prefer: vec!["brave".into()],
                ..Chosen::default()
            },
            can_speed: true,
            ..Local::default()
        };
        assert_eq!(local.list(), AppList::default());
        // What is chosen, only to who may change it.
        for (share, tells) in [(Share::See, false), (Share::Use, true)] {
            let local = Local {
                share,
                ..local.clone()
            };
            let list = local.list();
            assert_eq!((list.usable, list.apps[0].prefer), (tells, tells));
            assert_eq!(list.can_speed, tells);
        }
    }

    #[test]
    fn share_and_room_marks_live_in_the_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        let (one, other) = (ROOM_FILE, PREFER_FILE);
        for word in ["off", "use", "see", "off", "off"] {
            let wanted = Share::from_word(word).unwrap();
            set_share(dir.path(), wanted).unwrap();
            assert_eq!(share(dir.path()), wanted);
        }
        set_mark(dir.path(), one, "steam", true).unwrap();
        set_mark(dir.path(), one, "brave", true).unwrap();
        set_mark(dir.path(), one, "steam", true).unwrap();
        set_mark(dir.path(), other, "steam", true).unwrap();
        set_mark(dir.path(), other, "code", true).unwrap();
        let chosen = Chosen::read(dir.path());
        assert_eq!(chosen.room, ["brave", "steam"]);
        assert_eq!(chosen.followed(), ["brave", "steam", "code"]);
        set_mark(dir.path(), one, "brave", false).unwrap();
        assert_eq!(marks(dir.path(), one), ["steam"]);
        assert!(set_mark(dir.path(), one, "a\nb", true).is_err());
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
            set_mark(data.path(), ROOM_FILE, &entry.id, true).unwrap();
        }
        let marked = marked_programs(&entries, &marks(data.path(), ROOM_FILE));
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
        // What it started is the game's too, whatever it is called.
        write(proc.path(), "21/stat", "21 (juego) S 20 1 1 0\n");
        write(proc.path(), "21/cgroup", steam);
        let all = open_all(proc.path(), &marked, &nobody);
        assert_eq!((all.len(), &all[0].pids[..]), (1, &[20, 21][..]));
        // The Worker started from it, and its jobs, are not the game's.
        write(proc.path(), "30/stat", "30 (fusion) S 20 1 1 0\n");
        write(proc.path(), "31/stat", "31 (cc) S 30 1 1 0\n");
        write(proc.path(), "32/stat", "32 (cc) S 20 1 1 0\n");
        write(proc.path(), "32/cgroup", "0::/app.slice/fusion.scope/job\n");
        let worker = Own {
            pid: 30,
            cgroup: Some("/app.slice/fusion.scope".to_owned()),
        };
        let all = open_all(proc.path(), &marked, &worker);
        assert_eq!(all[0].pids, [20, 21]);
        fs::remove_dir_all(proc.path().join("20")).unwrap();
        assert_eq!(open(), None);
        // The group Fusion gave it is only the game's.
        write(
            proc.path(),
            "21/cgroup",
            "0::/app.slice/app-fusion-own-Garry\\x27s\\x20Mod-20.scope\n",
        );
        assert_eq!(open().as_deref(), Some("Garry's Mod"));
    }

    /// As /usr/share/lutris/bin/lutris-wrapper is called, and calls itself.
    #[test]
    fn a_lutris_game_is_known_by_its_title() {
        let game = |title: &str| Starts::LutrisGame {
            title: title.into(),
            slug: "slug".into(),
        };
        for cmdline in [
            "python3\0/usr/share/lutris/bin/lutris-wrapper\0GTA IV\x000\x000\x00wine\0",
            "lutris-wrapper: GTA IV\0",
        ] {
            let runs = runs("/usr/bin/python3.12", cmdline);
            let open = |title| is_app("lutris-x", Some(&game(title)), "", runs.as_ref());
            assert!(open("GTA IV") && !open("GTA"), "{cmdline}");
        }
        let other = runs("/usr/bin/python3.12", "python3\0/usr/bin/lutris\0");
        assert_eq!(other, Some(Starts::Program("python3.12".into())));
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
