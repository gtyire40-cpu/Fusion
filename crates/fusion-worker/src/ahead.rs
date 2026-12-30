//! Predictive Compute for what opens: while an application its owner chose
//! is open, Fusion notes which parts of which files the system had to read
//! for it, and the next times asks for them before it does: when the Worker
//! starts and the machine is doing nothing else, when its launcher opens and
//! when it opens. It is only the system's own cache of files: what does not
//! fit is not asked, and it is let go as soon as something else needs it.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    os::{
        fd::AsRawFd as _,
        unix::{
            ffi::OsStrExt as _,
            fs::{MetadataExt as _, OpenOptionsExt as _},
        },
    },
    path::{Path, PathBuf},
    ptr,
    sync::Mutex,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use nix::{fcntl::PosixFadviseAdvice, libc};
use sha2::{Digest as _, Sha256};

use crate::apps::{self, Entry, Open, Starts};

/// Parts closer than this are read as one.
const GAP: u64 = 256 * 1024;
/// Asked at most, and never over half of what memory is free.
const MOST: u64 = 3 << 30;
const MAX_FILES: usize = 60_000;
const MAX_LIST: u64 = 16 << 20;
/// The disk's own cache unit asked in one go.
const PIECE: u64 = 4 << 20;

/// Parts of a file, in order: from and up to.
type Parts = Vec<(u64, u64)>;

fn list(data_dir: &Path, id: &str) -> PathBuf {
    let name = format!("{:x}", Sha256::digest(id.as_bytes()));
    data_dir.join("ahead").join(name)
}

/// One whose pages the system does not tell is noted whole up to this.
const MOST_BLIND: u64 = 256 << 20;

/// Whether the system tells this user which pages of it are in memory: of a
/// file they neither own nor could write, it says that all of them are.
fn told(path: &Path, meta: &fs::Metadata) -> bool {
    use nix::unistd::{AccessFlags, access, geteuid};
    let mine = geteuid();
    mine.is_root() || meta.uid() == mine.as_raw() || access(path, AccessFlags::W_OK).is_ok()
}

/// Which pages of `file` are in memory, if it is one of those [`told`].
#[allow(unsafe_code)]
fn resident(file: &fs::File, bytes: u64, page: u64) -> Option<Vec<bool>> {
    let length = usize::try_from(bytes).ok()?;
    let mut pages = vec![0_u8; usize::try_from(bytes.div_ceil(page)).ok()?];
    // SAFETY: a new mapping where the system chooses, never read here: a
    // file that shrinks meanwhile only makes mincore fail.
    let start = unsafe {
        libc::mmap(
            ptr::null_mut(),
            length,
            libc::PROT_READ,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        )
    };
    if start == libc::MAP_FAILED {
        return None;
    }
    // SAFETY: `start` and `length` are that mapping, and `pages` has one
    // byte for each of its pages; it is unmapped once, after its last use.
    let known = unsafe {
        let known = libc::mincore(start, length, pages.as_mut_ptr().cast()) == 0;
        libc::munmap(start, length);
        known
    };
    known.then(|| pages.iter().map(|page| page & 1 == 1).collect())
}

/// Sorted, without overlaps, and those nearly together as one.
fn joined(mut parts: Parts) -> Parts {
    parts.sort_unstable();
    let mut all: Parts = Vec::new();
    for (from, to) in parts {
        match all.last_mut() {
            Some(last) if from <= last.1.saturating_add(GAP) => last.1 = last.1.max(to),
            _ => all.push((from, to)),
        }
    }
    all
}

fn in_memory(path: &Path) -> Option<Parts> {
    let file = fs::File::open(path).ok()?;
    let bytes = file.metadata().ok()?.len();
    let page = crate::observe::page_size();
    let mut parts = Vec::new();
    for (at, here) in resident(&file, bytes, page)?.into_iter().enumerate() {
        if here {
            let from = at as u64 * page;
            parts.push((from, (from + page).min(bytes)));
        }
    }
    Some(joined(parts))
}

/// Regular files under `folder`, never past links.
fn files_in(folder: &Path, files: &mut Vec<PathBuf>) {
    let mut left = vec![folder.to_owned()];
    while let Some(folder) = left.pop() {
        for item in fs::read_dir(folder).into_iter().flatten().flatten() {
            if files.len() >= MAX_FILES {
                return;
            }
            match item.file_type() {
                Ok(kind) if kind.is_dir() => left.push(item.path()),
                Ok(kind) if kind.is_file() => files.push(item.path()),
                _ => {}
            }
        }
    }
}

/// The folder of a program that has one to itself: never the system's, nor
/// the home folder.
fn own_folder(program: &Path, home: &Path) -> Option<PathBuf> {
    let mut folder = program.parent()?;
    while let Some(name) = folder.file_name().and_then(|name| name.to_str()) {
        let inner = ["bin", "bin64", "lib", "lib64", "x86_64", "x64", "win64"];
        if !inner.contains(&name.to_lowercase().as_str()) {
            break;
        }
        folder = folder.parent()?;
    }
    let inside = |root: &Path, least: usize| {
        let rest = folder.strip_prefix(root).ok();
        rest.is_some_and(|rest| rest.components().count() >= least)
    };
    let hidden = folder.to_string_lossy().contains("/.");
    // One step under home it may be Downloads, with everything in it.
    let own = home != Path::new("") && inside(home, 2) && !hidden
        || ["/opt", "/usr/lib", "/usr/share"]
            .iter()
            .any(|root| inside(Path::new(root), 1));
    own.then(|| folder.to_owned())
}

/// The files its processes have open or mapped, and their programs.
fn files_of(proc: &Path, pids: &[u32]) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut files, mut programs) = (Vec::new(), Vec::new());
    for pid in pids {
        let dir = proc.join(pid.to_string());
        programs.extend(fs::read_link(dir.join("exe")));
        let maps = fs::read(dir.join("maps")).unwrap_or_default();
        for line in maps.split(|byte| *byte == b'\n') {
            if let Some(at) = line.iter().position(|byte| *byte == b'/') {
                files.push(PathBuf::from(std::ffi::OsStr::from_bytes(&line[at..])));
            }
        }
        for fd in fs::read_dir(dir.join("fd")).into_iter().flatten().flatten() {
            files.extend(fs::read_link(fd.path()));
        }
    }
    for list in [&mut files, &mut programs] {
        list.sort_unstable();
        list.dedup();
    }
    let real = |path: &PathBuf| {
        let system = ["/dev", "/proc", "/sys", "/run", "/memfd:"];
        path.is_absolute() && !system.iter().any(|root| path.starts_with(root))
    };
    files.retain(real);
    programs.retain(real);
    (files, programs)
}

/// Adds what is in memory of the files of an application that is open: its
/// folder's and those it has open. How much is noted.
pub fn learn(
    data_dir: &Path,
    proc: &Path,
    id: &str,
    folder: Option<&Path>,
    pids: &[u32],
) -> Result<u64> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let (mut files, programs) = files_of(proc, pids);
    let mut folders: Vec<PathBuf> = folder.map(Path::to_owned).into_iter().collect();
    if folders.is_empty() {
        folders.extend(programs.iter().filter_map(|one| own_folder(one, &home)));
        folders.sort_unstable();
        folders.dedup();
    }
    // Of those installed by the system, only what it has open.
    let used: BTreeSet<PathBuf> = files.iter().cloned().collect();
    for folder in &folders {
        files_in(folder, &mut files);
    }
    files.sort_unstable();
    files.dedup();
    let path = list(data_dir, id);
    let mut all = read_list(&path);
    for file in files {
        if file.as_os_str().as_bytes().contains(&b'\n') {
            continue;
        }
        let meta = fs::metadata(&file).ok();
        let Some(meta) = meta.filter(|meta| meta.is_file() && meta.len() > 0) else {
            continue;
        };
        let parts = if told(&file, &meta) {
            in_memory(&file)
        } else {
            (used.contains(&file) && meta.len() <= MOST_BLIND).then(|| vec![(0, meta.len())])
        };
        if let Some(parts) = parts {
            if !parts.is_empty() {
                let known = all.entry(file).or_default();
                *known = joined(known.iter().copied().chain(parts).collect());
            }
        }
    }
    // Gone with an update.
    all.retain(|file, _| file.exists());
    let mut text = Vec::new();
    for (file, parts) in &all {
        for (from, to) in parts {
            text.extend_from_slice(format!("{from} {} ", to - from).as_bytes());
            text.extend_from_slice(file.as_os_str().as_bytes());
            text.push(b'\n');
        }
    }
    fs::create_dir_all(data_dir.join("ahead"))?;
    let new = path.with_extension("new");
    // It names what its owner uses: only for them.
    fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&new)
        .and_then(|mut file| file.write_all(&text))
        .and_then(|()| fs::rename(&new, &path))
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(total(&all))
}

fn total(all: &BTreeMap<PathBuf, Parts>) -> u64 {
    all.values().flatten().map(|(from, to)| to - from).sum()
}

fn read_list(path: &Path) -> BTreeMap<PathBuf, Parts> {
    let mut all: BTreeMap<PathBuf, Parts> = BTreeMap::new();
    if fs::metadata(path).map_or(0, |meta| meta.len()) > MAX_LIST {
        return all;
    }
    for line in fs::read(path).unwrap_or_default().split(|b| *b == b'\n') {
        let mut fields = line.splitn(3, |byte| *byte == b' ');
        let mut number = || {
            std::str::from_utf8(fields.next()?)
                .ok()?
                .parse::<u64>()
                .ok()
        };
        let (Some(from), Some(length)) = (number(), number()) else {
            continue;
        };
        if let Some(file) = fields.next().filter(|file| file.starts_with(b"/")) {
            let file = PathBuf::from(std::ffi::OsStr::from_bytes(file));
            let parts = all.entry(file).or_default();
            parts.push((from, from.saturating_add(length)));
        }
    }
    all
}

/// How much is noted of `id`; none: not seen open yet.
pub fn noted(data_dir: &Path, id: &str) -> Option<u64> {
    let all = read_list(&list(data_dir, id));
    (!all.is_empty()).then(|| total(&all))
}

/// What is free for it now: half of what the system could give.
fn room(meminfo: &str) -> u64 {
    let free = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))
        .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok());
    (free.unwrap_or(0) * 1024 / 2).min(MOST)
}

/// Asks the system for what is noted of `ids`, in that order. How much was
/// asked.
pub fn read(data_dir: &Path, ids: &[String]) -> u64 {
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut left = room(&meminfo);
    let before = left;
    for (path, parts) in ids.iter().flat_map(|id| read_list(&list(data_dir, id))) {
        // What it was has gone, or is something else now.
        if !fs::metadata(&path).is_ok_and(|meta| meta.is_file()) {
            continue;
        }
        let Ok(file) = fs::File::open(&path) else {
            continue;
        };
        for (from, to) in parts {
            let mut at = from;
            while at < to {
                let size = (to - at).min(PIECE);
                if size > left {
                    return before - left;
                }
                let advice = PosixFadviseAdvice::POSIX_FADV_WILLNEED;
                let (offset, length) = (at as i64, size as i64);
                let _ = nix::fcntl::posix_fadvise(file.as_raw_fd(), offset, length, advice);
                left -= size;
                at += size;
            }
        }
    }
    before - left
}

/// Something to do apart, for it takes a while.
#[derive(Debug, PartialEq, Eq)]
pub enum Task {
    Read(Vec<String>),
    Learn {
        id: String,
        folder: Option<PathBuf>,
        pids: Vec<u32>,
    },
}

/// The programs that start games, to read theirs ahead when one opens.
pub const LAUNCHERS: [&str; 2] = ["steam", "net.lutris.Lutris"];

/// When to read and when to note.
#[derive(Default)]
pub struct Follow {
    since: Option<Instant>,
    started: bool,
    launchers: Vec<String>,
    /// Since when each one is open, and the times it was noted.
    open: BTreeMap<String, (Instant, u32)>,
}

impl Follow {
    /// `idle`: the machine has nothing else to do.
    pub fn tick(
        &mut self,
        now: Instant,
        chosen: &[String],
        entries: &[Entry],
        open: &[(Open, Option<Starts>)],
        idle: bool,
    ) -> Vec<Task> {
        let mut tasks = Vec::new();
        let since = *self.since.get_or_insert(now);
        if !self.started && idle && now.duration_since(since) >= SETTLED {
            self.started = true;
            tasks.push(Task::Read(chosen.to_vec()));
        }
        let entry = |id: &str| entries.iter().find(|entry| entry.id == id);
        let is_open = |id: &str| open.iter().find(|(one, _)| one.id == id);
        for (launcher, steam) in LAUNCHERS.into_iter().zip([true, false]) {
            let known = self.launchers.iter().position(|one| one == launcher);
            match (known, is_open(launcher).is_some()) {
                (None, true) => {
                    self.launchers.push(launcher.to_owned());
                    let mut games = chosen.to_vec();
                    games.retain(
                        |id| match entry(id).and_then(|entry| entry.starts.as_ref()) {
                            Some(Starts::SteamGame(_)) => steam,
                            Some(Starts::LutrisGame { .. }) => !steam,
                            _ => false,
                        },
                    );
                    tasks.push(Task::Read(games));
                }
                (Some(at), false) => drop(self.launchers.remove(at)),
                _ => {}
            }
        }
        let learn = |id: &str, pids: Vec<u32>| Task::Learn {
            id: id.to_owned(),
            folder: entry(id).and_then(|entry| entry.folder.clone()),
            pids,
        };
        self.open.retain(|id, (_, times)| {
            let still = is_open(id).is_some();
            // Closed too soon: what its own folder says is still there.
            let folder = entry(id).is_some_and(|entry| entry.folder.is_some());
            if !still && *times == 0 && folder {
                tasks.push(learn(id, Vec::new()));
            }
            still
        });
        for id in chosen {
            let Some((one, _)) = is_open(id) else {
                continue;
            };
            let (since, times) = self.open.entry(id.clone()).or_insert_with(|| {
                tasks.push(Task::Read(vec![id.clone()]));
                (now, 0)
            });
            // Once it has loaded, soon again and then now and then.
            let next = match u64::from(*times) {
                0 => 40,
                1 => 180,
                times => 600 * (times - 1),
            };
            if now.duration_since(*since) >= Duration::from_secs(next) {
                *times += 1;
                tasks.push(learn(id, one.pids.clone()));
            }
        }
        tasks.retain(|task| *task != Task::Read(Vec::new()));
        tasks
    }
}

/// The Worker starts with the session: not in the middle of that.
const SETTLED: Duration = Duration::from_secs(60);

/// One after another, in a thread that ends with them.
pub fn run(data_dir: &Path, tasks: Vec<Task>) {
    static ONE: Mutex<()> = Mutex::new(());
    if tasks.is_empty() {
        return;
    }
    let data_dir = data_dir.to_owned();
    let work = move || {
        let _one = ONE.lock();
        for task in tasks {
            match task {
                Task::Read(ids) => drop(read(&data_dir, &ids)),
                Task::Learn { id, folder, pids } => {
                    let proc = Path::new("/proc");
                    if let Err(error) = learn(&data_dir, proc, &id, folder.as_deref(), &pids) {
                        eprintln!("{error:#}");
                    }
                    // It may have been taken back while it was noted.
                    forget(&data_dir, &apps::marks(&data_dir, apps::AHEAD_FILE));
                }
            }
        }
    };
    let _ = std::thread::Builder::new()
        .name("ahead".to_owned())
        .spawn(work);
}

/// Drops the lists of those no longer chosen.
pub fn forget(data_dir: &Path, chosen: &[String]) {
    let kept: Vec<PathBuf> = chosen.iter().map(|id| list(data_dir, id)).collect();
    for item in fs::read_dir(data_dir.join("ahead"))
        .into_iter()
        .flatten()
        .flatten()
    {
        if !kept.contains(&item.path()) {
            let _ = fs::remove_file(item.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_read_is_noted_and_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("juego con espacios");
        fs::create_dir_all(game.join("data")).unwrap();
        fs::write(game.join("data/a.pak"), vec![7; 900_000]).unwrap();
        fs::write(game.join("empty"), "").unwrap();
        std::os::unix::fs::symlink("/", game.join("everything")).unwrap();
        let proc = dir.path().join("proc");
        fs::create_dir_all(proc.join("9/fd")).unwrap();
        let other = dir.path().join("saved");
        fs::write(&other, "x".repeat(5000)).unwrap();
        std::os::unix::fs::symlink(&other, proc.join("9/fd/3")).unwrap();
        fs::write(proc.join("9/maps"), "0-1 r--p 0 0:0 0   /gone/lib.so\n").unwrap();

        let id = "Dots & Co";
        assert_eq!(noted(dir.path(), id), None);
        // Just written: still in memory, where the file system says it.
        let seen = learn(dir.path(), &proc, id, Some(&game), &[9]).unwrap();
        assert!(seen == 905_000 || seen == 0, "{seen}");
        let again = learn(dir.path(), &proc, id, Some(&game), &[9]).unwrap();
        assert_eq!(again, seen);
        if seen > 0 {
            assert_eq!(noted(dir.path(), id), Some(seen));
            assert_eq!(read(dir.path(), &[id.to_owned()]), seen);
            fs::remove_file(&other).unwrap();
            assert_eq!(
                learn(dir.path(), &proc, id, Some(&game), &[]).unwrap(),
                900_000
            );
        }
        forget(dir.path(), &[id.to_owned()]);
        assert_eq!(noted(dir.path(), id).is_some(), seen > 0);
        forget(dir.path(), &[]);
        assert_eq!(noted(dir.path(), id), None);
        assert_eq!(read(dir.path(), &[id.to_owned()]), 0);
    }

    /// The system says that all of a file like these is in memory.
    #[test]
    fn of_what_the_system_installed_only_what_is_open() {
        let sh = fs::canonicalize("/bin/sh").unwrap();
        let bytes = fs::metadata(&sh).unwrap().len();
        if told(&sh, &fs::metadata(&sh).unwrap()) {
            return; // root, as in some containers
        }
        let dir = tempfile::tempdir().unwrap();
        let proc = dir.path().join("proc");
        fs::create_dir_all(proc.join("9")).unwrap();
        fs::write(proc.join("9/maps"), "").unwrap();
        let folder = sh.parent().unwrap();
        let learnt = |id: &str| learn(dir.path(), &proc, id, Some(folder), &[9]).unwrap();
        assert_eq!(learnt("closed"), 0);
        let line = format!("0-1 r--p 0 0:0 0   {}\n", sh.display());
        fs::write(proc.join("9/maps"), line).unwrap();
        assert_eq!(learnt("open"), bytes);
    }

    #[test]
    fn parts_join_and_memory_sets_the_limit() {
        let far = GAP * 4;
        assert_eq!(
            joined(vec![(far, far + 5), (0, 10), (12, 20), (5, 15)]),
            [(0, 20), (far, far + 5)]
        );
        assert_eq!(room("MemAvailable:    2048 kB\n"), 1 << 20);
        assert_eq!(room("MemAvailable: 99999999 kB\n"), MOST);
        assert_eq!(room(""), 0);
    }

    #[test]
    fn only_a_folder_of_its_own_is_looked_at() {
        let home = Path::new("/home/x");
        let own = |program: &str| own_folder(Path::new(program), home);
        assert_eq!(
            own("/home/x/juegos/stk/bin/supertuxkart"),
            Some("/home/x/juegos/stk".into())
        );
        assert_eq!(own("/opt/brave/brave"), Some("/opt/brave".into()));
        assert_eq!(
            own("/usr/lib/firefox/firefox"),
            Some("/usr/lib/firefox".into())
        );
        for system in [
            "/usr/bin/python3",
            "/home/x/tool",
            "/home/x/.local/bin/y",
            "/bin/sh",
        ] {
            assert_eq!(own(system), None, "{system}");
        }
    }

    #[test]
    fn it_reads_before_it_is_needed_and_notes_once_loaded() {
        let game = |id: &str, starts| Entry {
            id: id.into(),
            name: id.into(),
            category: "game",
            starts: Some(starts),
            folder: Some("/games/x".into()),
        };
        let entries = [
            game("dots", Starts::SteamGame(1)),
            game("stk", Starts::Program("stk".into())),
        ];
        let chosen = ["dots".to_owned(), "stk".to_owned()];
        let open = |id: &str| {
            let open = Open {
                id: id.into(),
                cgroup: String::new(),
                pids: vec![5],
            };
            (open, None)
        };
        let start = Instant::now();
        let mut follow = Follow::default();
        let mut tick = |secs: u64, open: &[(Open, Option<Starts>)], idle| {
            follow.tick(
                start + Duration::from_secs(secs),
                &chosen,
                &entries,
                open,
                idle,
            )
        };
        let all = || Task::Read(chosen.to_vec());
        let dots = || Task::Read(vec!["dots".into()]);
        assert_eq!(tick(0, &[], true), []);
        assert_eq!(tick(70, &[], false), [], "it waits for the machine");
        assert_eq!(tick(72, &[], true), [all()]);
        assert_eq!(tick(74, &[], true), []);
        assert_eq!(tick(80, &[open("steam")], true), [dots()]);
        let both = [open("steam"), open("dots")];
        assert_eq!(tick(90, &both, true), [dots()]);
        assert_eq!(tick(100, &both, true), []);
        let noted = tick(130, &both, true);
        assert!(
            matches!(&noted[..], [Task::Learn { id, pids, .. }] if id == "dots" && pids == &[5])
        );
        assert_eq!(tick(132, &both, true), []);
        assert_eq!(tick(280, &both, true).len(), 1);
        assert_eq!(tick(600, &both, true), []);
        assert_eq!(tick(700, &both, true).len(), 1);
        assert_eq!(tick(710, &[], true), []);
        assert_eq!(tick(720, &both, true).len(), 2, "opened again");
        let closed = tick(730, &[], true);
        assert!(matches!(&closed[..], [Task::Learn { pids, .. }] if pids.is_empty()));
    }
}
