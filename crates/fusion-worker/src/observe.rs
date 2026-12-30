//! Applications, the diagnosis: one application its owner marked, watched
//! from outside the way `top` does while whoever is there uses it. Fusion's
//! three technologies do their sums on what they see and touch nothing: how
//! many cores it uses (FCM), which programs it runs again exactly the same
//! (FCC) and whether the next one could have been guessed (Predictive
//! Compute). What it runs is compared here and never leaves: the Master gets
//! numbers, and the names of programs Fusion itself knows.

use std::{
    collections::{HashMap, HashSet},
    fs,
    hash::{Hash as _, Hasher as _},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use fusion_proto::v1::{
    Observe, Observed, ObservedProgram, WorkerJobEvent, worker_job_event::Event,
};
use nix::time::{ClockId, clock_gettime};
use tokio::sync::mpsc;

use crate::apps::{self, Own, Starts};

/// How often it looks for new programs, at first and at most.
const LOOK: f64 = 0.1;
const SLOWEST: f64 = 1.0;
/// How often it reads what each one uses.
const MEASURE: f64 = 1.0;
/// It may take this long to open it.
const OPENS: f64 = 120.0;
/// Closed this long, it is over.
const CLOSED: f64 = 3.0;
/// The longest a Master may ask for.
const LONGEST: u32 = 600;
/// Looking may take this much of one core; over it, it looks less often.
const MOST_COST: f64 = 0.01;
/// A new process is looked at again until this old: it changes program
/// (exec), and the desktop moves it to its scope.
const YOUNG: f64 = 2.0;
/// shortcut: what it runs after this many is not compared, raise it if a
/// real diagnosis gets there.
const MOST_LAUNCHES: usize = 5000;
/// A longer order is compared, but no sequence is looked for in it.
const MAX_ORDER: usize = 1024;
const MAX_PROGRAMS: usize = 16;

/// The one being watched, for this machine's panel.
static WATCHED: Mutex<Option<(String, Arc<AtomicBool>)>> = Mutex::new(None);

pub fn watched() -> Option<String> {
    let watched = WATCHED.lock().expect("watched lock");
    watched.as_ref().map(|(id, _)| id.clone())
}

/// Seconds of the processor clock `id`.
fn clock(id: ClockId) -> f64 {
    clock_gettime(id).map_or(0.0, |time| Duration::from(time).as_secs_f64())
}

struct Stat {
    parent: u32,
    /// Ticks of its own, and of the children it has waited for.
    own: u64,
    reaped: u64,
    threads: u32,
    start: u64,
}

fn stat(path: &Path) -> Option<Stat> {
    let text = String::from_utf8_lossy(&fs::read(path).ok()?).into_owned();
    // "pid (name) state ppid …": the name may hold spaces and ')'.
    let fields: Vec<&str> = text[text.rfind(')')? + 1..].split_whitespace().collect();
    let number = |at: usize| fields.get(at)?.parse::<u64>().ok();
    Some(Stat {
        parent: u32::try_from(number(1)?).ok()?,
        own: number(11)? + number(12)?,
        reaped: number(13)? + number(14)?,
        threads: u32::try_from(number(17)?).ok()?,
        start: number(19)?,
    })
}

fn hash(parts: &[&[u8]]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut hasher);
    hasher.finish()
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Programs Fusion can share out or reuse: only their names are told.
fn known(name: &str) -> bool {
    name.len() <= 64
        && (fusion_build::compiler::is_compiler_name(name)
            || ["blender", "ffmpeg", "zstd", "xz"].contains(&name))
}

fn is_shell(name: &str) -> bool {
    ["sh", "bash", "dash", "zsh", "fish", "busybox"].contains(&name)
}

/// One program the application ran.
struct Launch {
    /// Its program and folder; with its order, what makes two the same.
    place: u64,
    key: u64,
    order: Option<String>,
    program: String,
    start: f64,
    /// Between the last look that saw it and the first that did not.
    end: Option<f64>,
    alive: f64,
    /// It ran none itself: `make` is not work, what it runs is.
    leaf: bool,
}

/// The order after `last`, when it is `before` with some of its numbers a
/// step further on (frame 1, frame 2…).
fn next_in_sequence(before: &str, last: &str) -> Option<String> {
    fn parts(text: &str) -> Vec<&str> {
        text.split_inclusive(|c: char| !c.is_ascii_digit())
            .flat_map(|part| {
                let digits = part.bytes().take_while(u8::is_ascii_digit).count();
                let (number, rest) = part.split_at(digits);
                [number, rest]
            })
            .collect()
    }
    let (before, last) = (parts(before), parts(last));
    if before.len() != last.len() {
        return None;
    }
    let mut next = String::new();
    let mut steps = false;
    for (old, new) in before.iter().zip(&last) {
        if old == new {
            next.push_str(new);
            continue;
        }
        let (old, value): (i64, i64) = (old.parse().ok()?, new.parse().ok()?);
        let value = value.checked_add(value.checked_sub(old)?)?;
        next.push_str(&format!("{:01$}", u64::try_from(value).ok()?, new.len()));
        steps = true;
    }
    steps.then_some(next)
}

/// What the FCC and Predictive Compute would have done with `launches`, in
/// the order they started.
#[derive(Debug, Default, PartialEq)]
struct Shadow {
    launched: u32,
    repeated: u32,
    repeated_ms: u64,
    bets: u32,
    right: u32,
    compiling_ms: u64,
    programs: Vec<(String, ObservedProgram)>,
}

fn shadow(launches: &[Launch], now: f64) -> Shadow {
    let mut all = Shadow::default();
    let mut order: Vec<&Launch> = launches.iter().filter(|launch| launch.leaf).collect();
    order.sort_by(|one, other| one.start.total_cmp(&other.start));
    // When the first of each ended: only then is there something to reuse.
    let mut ended: HashMap<u64, f64> = HashMap::new();
    let mut programs: HashMap<&str, ObservedProgram> = HashMap::new();
    // What came after each one the last time.
    let mut after: HashMap<u64, u64> = HashMap::new();
    let mut last: Option<&Launch> = None;
    let mut bet: Option<u64> = None;
    for launch in order {
        all.launched += 1;
        let ms = ((launch.end.unwrap_or(now) - launch.start).max(0.0) * 1000.0) as u64;
        let program = programs.entry(&launch.program).or_default();
        program.count += 1;
        program.run_ms += ms;
        let reusable = ended
            .get(&launch.key)
            .is_some_and(|end| *end <= launch.start);
        if launch.end.is_some() {
            let first = ended.entry(launch.key).or_insert(launch.alive);
            *first = first.min(launch.alive);
        }
        if reusable && launch.end.is_some() {
            all.repeated += 1;
            all.repeated_ms += ms;
            program.repeated += 1;
            program.repeated_ms += ms;
        }
        if let Some(bet) = bet {
            all.bets += 1;
            all.right += u32::from(bet == launch.key);
        }
        let sequence = last
            .filter(|last| last.place == launch.place)
            .and_then(|last| next_in_sequence(last.order.as_deref()?, launch.order.as_deref()?))
            .map(|order| hash(&[&launch.place.to_le_bytes(), order.as_bytes()]));
        if let Some(last) = last {
            after.insert(last.key, launch.key);
        }
        bet = sequence.or_else(|| after.get(&launch.key).copied());
        last = Some(launch);
    }
    for (name, program) in &mut programs {
        // Starts and ends in order; at the same moment, ends first.
        let mut edges: Vec<(f64, i32)> = launches
            .iter()
            .filter(|launch| launch.leaf && launch.program == *name)
            .flat_map(|launch| {
                let end = launch.end.map_or(now, |_| launch.alive);
                [(launch.start, 1), (end.max(launch.start), -1)]
            })
            .collect();
        edges.sort_by(|one, other| one.0.total_cmp(&other.0).then(one.1.cmp(&other.1)));
        let (mut at_once, mut most) = (0, 0);
        for (_, edge) in edges {
            at_once += edge;
            most = most.max(at_once);
        }
        program.most_at_once = most.unsigned_abs();
    }
    // By the clock: `make`, while it is there, or the compilers alone.
    let mut building: Vec<(f64, f64)> = launches
        .iter()
        .filter(|launch| !launch.leaf || fusion_build::compiler::is_compiler_name(&launch.program))
        .map(|launch| (launch.start, launch.end.unwrap_or(now)))
        .collect();
    if launches
        .iter()
        .any(|launch| fusion_build::compiler::is_compiler_name(&launch.program))
    {
        building.sort_by(|one, other| one.0.total_cmp(&other.0));
        let (mut until, mut total) = (0.0_f64, 0.0);
        for (start, end) in building {
            total += (end - start.max(until)).max(0.0);
            until = until.max(end);
        }
        all.compiling_ms = (total * 1000.0) as u64;
    }
    all.programs = programs
        .into_iter()
        .map(|(name, program)| (name.to_owned(), program))
        .collect();
    all.programs
        .sort_by_key(|(name, program)| (std::cmp::Reverse(program.run_ms), name.clone()));
    all
}

struct Process {
    parent: u32,
    exe: String,
    program: String,
    /// Under a compiler: its own parts (cc1, as), not programs apart.
    in_tool: bool,
    launch: Option<usize>,
    /// Looked at again while this young.
    since: f64,
    last_seen: f64,
    /// Its ticks when last read: `None` before the first time.
    ticks: Option<(u64, u64)>,
    threads: u32,
}

struct Observer {
    proc: PathBuf,
    id: String,
    starts: Option<Starts>,
    own: Own,
    hertz: f64,
    cpus: u32,
    /// Not the application's, and when each started.
    others: HashMap<u32, f64>,
    /// The last process number the system gave, and until when a new one is
    /// looked at again: nothing new, nothing to read.
    last_pid: Option<String>,
    young: f64,
    mine: HashMap<u32, Process>,
    /// Ticks of each thread of the busy ones.
    tids: HashMap<u32, u64>,
    launches: Vec<Launch>,
    /// When it was first seen open.
    began: Option<f64>,
    looks: u32,
    measured: f64,
    /// Seconds measured, and those waiting, on one full thread, and on
    /// nearly all the cores.
    seconds: f64,
    waiting: f64,
    one_thread: f64,
    full: f64,
    /// Core seconds.
    used: f64,
    peak: f64,
    threads: u32,
    processes: u32,
    memory: u64,
    /// Its own cgroup, and the microseconds some of it had waited for a
    /// core there, at first and now.
    group: Option<String>,
    waited: Option<(u64, u64)>,
    /// The same of the whole machine, waiting for the disk, since just
    /// before it opened.
    stalled: Option<(u64, u64)>,
    preferred: bool,
    /// Bytes each one has read from the disk.
    read: HashMap<u32, u64>,
    card: Card,
}

/// The graphics card's time for the application, as the driver tells it in
/// the information of each open file of the card. NVIDIA's own and nouveau
/// do not.
#[derive(Default)]
struct Card {
    /// The files of the card, found now and then: a game has thousands open.
    files: Vec<PathBuf>,
    looked: Option<f64>,
    /// By client: nanoseconds drawing when first seen, and now.
    clients: HashMap<String, (u64, u64)>,
    since: f64,
    until: f64,
}

impl Card {
    fn measure(&mut self, proc: &Path, pids: impl Iterator<Item = u32>, now: f64) {
        if self.looked.is_none_or(|looked| now - looked >= 10.0) {
            self.looked = Some(now);
            self.files.clear();
            for pid in pids {
                let dir = proc.join(pid.to_string());
                for fd in fs::read_dir(dir.join("fd")).into_iter().flatten().flatten() {
                    if fs::read_link(fd.path()).is_ok_and(|path| path.starts_with("/dev/dri")) {
                        self.files.push(dir.join("fdinfo").join(fd.file_name()));
                    }
                }
            }
        }
        for file in &self.files {
            let text = fs::read_to_string(file).unwrap_or_default();
            if let Some((client, drawing)) = drawing(&text) {
                if self.clients.is_empty() {
                    self.since = now;
                }
                let both = self.clients.entry(client).or_insert((drawing, drawing));
                both.1 = both.1.max(drawing);
                self.until = now;
            }
        }
    }

    /// Of the time it was looked at.
    fn permille(&self) -> Option<u32> {
        let seconds = self.until - self.since;
        let drawing: u64 = self.clients.values().map(|(from, to)| to - from).sum();
        (seconds >= 5.0).then(|| ((drawing as f64 / 1e6 / seconds) as u32).min(1000))
    }
}

/// The client of the card in a file's information, and its nanoseconds
/// drawing.
fn drawing(text: &str) -> Option<(String, u64)> {
    let value = |key: &str| {
        text.lines()
            .find_map(|line| Some(line.strip_prefix(key)?.trim()))
    };
    let time = value("drm-engine-render:").or_else(|| value("drm-engine-gfx:"))?;
    let client = format!(
        "{} {}",
        value("drm-pdev:").unwrap_or_default(),
        value("drm-client-id:")?
    );
    Some((client, time.strip_suffix("ns")?.trim().parse().ok()?))
}

impl Observer {
    fn new(proc: PathBuf, id: String, starts: Option<Starts>, own: Own, cpus: u32) -> Self {
        Self {
            proc,
            id,
            starts,
            own,
            hertz: nix::unistd::sysconf(nix::unistd::SysconfVar::CLK_TCK)
                .ok()
                .flatten()
                .map_or(100.0, |hertz| hertz as f64),
            cpus,
            others: HashMap::new(),
            last_pid: None,
            young: 0.0,
            mine: HashMap::new(),
            tids: HashMap::new(),
            launches: Vec::new(),
            began: None,
            looks: 0,
            measured: 0.0,
            seconds: 0.0,
            waiting: 0.0,
            one_thread: 0.0,
            full: 0.0,
            used: 0.0,
            peak: 0.0,
            threads: 0,
            processes: 0,
            memory: 0,
            group: None,
            waited: None,
            stalled: None,
            preferred: false,
            read: HashMap::new(),
            card: Card::default(),
        }
    }

    fn read(&self, pid: u32, name: &str) -> Vec<u8> {
        fs::read(self.proc.join(pid.to_string()).join(name)).unwrap_or_default()
    }

    fn link(&self, pid: u32, name: &str) -> String {
        fs::read_link(self.proc.join(pid.to_string()).join(name))
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn stat(&self, pid: u32) -> Option<Stat> {
        stat(&self.proc.join(pid.to_string()).join("stat"))
    }

    /// Whether it is Fusion's: under the Worker, or in its cgroup.
    fn is_fusion(&self, pid: u32, parent: u32, cgroup: &str) -> bool {
        let (mut pid, mut parent) = (pid, parent);
        for _ in 0..64 {
            if pid == self.own.pid {
                return true;
            }
            if parent <= 1 {
                break;
            }
            pid = parent;
            parent = self.stat(pid).map_or(0, |stat| stat.parent);
        }
        self.own.has(cgroup)
    }

    /// Finds what the application has open, and what it has run since.
    fn look(&mut self, now: f64) {
        self.looks += 1;
        if self.began.is_none() {
            self.stalled = stalled(&self.proc).map(|stalled| (stalled, stalled));
        }
        let last_pid = fs::read_to_string(self.proc.join("loadavg"))
            .ok()
            .and_then(|text| Some(text.split_whitespace().last()?.to_owned()));
        if last_pid.is_none() || last_pid != self.last_pid {
            self.last_pid = last_pid;
            // Once more: a new one gets its number before it can be seen.
            self.young = self.young.max(now + LOOK / 2.0);
        }
        let quiet = now > self.young;
        let pids: HashSet<u32> = if quiet {
            let alive = |pid: &u32| self.proc.join(pid.to_string()).exists();
            self.mine.keys().copied().filter(alive).collect()
        } else {
            let Ok(entries) = fs::read_dir(&self.proc) else {
                return;
            };
            let pids: HashSet<u32> = entries
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
                .collect();
            self.others.retain(|pid, _| pids.contains(pid));
            pids
        };
        let mut fresh: Vec<u32> = pids
            .iter()
            .filter(|pid| match self.mine.get(pid) {
                Some(process) => process.launch.is_none() && now - process.since < YOUNG,
                None => self.others.get(pid).is_none_or(|since| now - since < YOUNG),
            })
            .copied()
            .collect();
        fresh.sort_unstable();
        // Twice: a child may have a lower number than its parent.
        for _ in 0..2 {
            fresh.retain(|&pid| !self.classify(pid, now));
        }
        for (pid, process) in &mut self.mine {
            if pids.contains(pid) {
                process.last_seen = now;
                if let Some(launch) = process.launch {
                    // Starts are told in whole ticks, up to one early.
                    self.launches[launch].alive = now - 1.1 / self.hertz;
                }
            } else if let Some(launch) = process.launch {
                let end = (process.last_seen + now) / 2.0;
                self.launches[launch].end.get_or_insert(end);
            }
        }
        if self.began.is_none() && !self.mine.is_empty() {
            self.began = Some(now);
            // What it used before is not counted.
            self.measured = now;
            self.count(now);
            let waited = self.group.as_deref().and_then(waited);
            self.waited = waited.map(|waited| (waited, waited));
        }
    }

    /// Takes `pid` as the application's if it is, and as a program it ran
    /// if it is one. Whether there is no need to look at it again.
    fn classify(&mut self, pid: u32, now: f64) -> bool {
        let Some(stat) = self.stat(pid) else {
            return true;
        };
        let start = stat.start as f64 / self.hertz;
        self.young = self.young.max(start + YOUNG);
        let mut exe = self.link(pid, "exe");
        let order = self.read(pid, "cmdline");
        let argv0 = String::from_utf8_lossy(order.split(|byte| *byte == 0).next().unwrap_or(&[]))
            .into_owned();
        // One file that is many programs (Alpine's): by what it was called as.
        if file_name(&exe) == "busybox" {
            exe = format!("{exe}/{}", file_name(&argv0).trim_start_matches('-'));
        }
        // A compiler Fusion takes the place of is known by what it was
        // called as.
        let program = [file_name(&argv0), file_name(&exe)]
            .into_iter()
            .find(|name| known(name))
            .unwrap_or(file_name(&exe))
            .to_owned();
        let parent = self
            .mine
            .get(&stat.parent)
            .map(|parent| (parent.exe.clone(), parent.in_tool, known(&parent.program)));
        let new = !self.mine.contains_key(&pid);
        if new && parent.is_none() {
            let cgroup = String::from_utf8_lossy(&self.read(pid, "cgroup")).into_owned();
            let order = String::from_utf8_lossy(&order);
            let runs = apps::runs(&exe, &order);
            if !apps::is_app(&self.id, self.starts.as_ref(), &cgroup, runs.as_ref())
                || self.is_fusion(pid, stat.parent, &cgroup)
            {
                self.others.insert(pid, start);
                return false;
            }
        }
        if new && self.group.is_none() {
            let cgroup = String::from_utf8_lossy(&self.read(pid, "cgroup")).into_owned();
            let own = crate::prefer::own_unit(&self.id, self.starts.as_ref(), &cgroup);
            self.group = own.map(|(_, folder)| folder);
        }
        self.others.remove(&pid);
        let process = self.mine.entry(pid).or_insert_with(|| Process {
            parent: stat.parent,
            exe: String::new(),
            program: String::new(),
            in_tool: parent.as_ref().is_some_and(|parent| parent.1 || parent.2),
            launch: None,
            since: now,
            last_seen: now,
            ticks: None,
            threads: stat.threads,
        });
        (process.exe, process.program) = (exe.clone(), program.clone());
        // Of its own: a shell, itself again, a part of a compiler, or open
        // from before.
        let launched = parent.is_some_and(|(parent, ..)| parent != exe)
            && !exe.is_empty()
            && !order.is_empty()
            && !process.in_tool
            && !is_shell(&program)
            && self.began.is_some_and(|began| start >= began - LOOK);
        if !launched || self.launches.len() >= MOST_LAUNCHES {
            return false;
        }
        process.launch = Some(self.launches.len());
        let place = hash(&[exe.as_bytes(), self.link(pid, "cwd").as_bytes()]);
        self.launches.push(Launch {
            place,
            key: hash(&[&place.to_le_bytes(), &order]),
            order: String::from_utf8(order)
                .ok()
                .filter(|order| order.len() <= MAX_ORDER),
            program,
            start,
            end: None,
            alive: start,
            leaf: true,
        });
        let mut above = stat.parent;
        while let Some(process) = self.mine.get(&above) {
            if let Some(launch) = process.launch {
                self.launches[launch].leaf = false;
            }
            if process.parent == above {
                break;
            }
            above = process.parent;
        }
        true
    }

    /// Reads the ticks of each one: those used since the last time by all,
    /// and by the busiest thread.
    fn count(&mut self, now: f64) -> (f64, f64) {
        let elapsed = (now - self.measured).max(0.01);
        let first = self.seconds == 0.0 && now == self.measured;
        let mut used: i64 = 0;
        let mut busiest: u64 = 0;
        let (mut threads, mut memory) = (0, 0);
        let mut tids = HashMap::new();
        let mut gone = Vec::new();
        let pids: Vec<u32> = self.mine.keys().copied().collect();
        for pid in pids {
            let Some(stat) = self.stat(pid) else {
                gone.push(pid);
                continue;
            };
            let began = self.began.unwrap_or(now);
            let process = self.mine.get_mut(&pid).expect("one of them");
            let new = stat.start as f64 / self.hertz >= began;
            let (own, reaped) = process.ticks.unwrap_or(if new && !first {
                (0, 0)
            } else {
                (stat.own, stat.reaped)
            });
            let before = process.ticks.is_some();
            used += (stat.own + stat.reaped) as i64 - (own + reaped) as i64;
            process.ticks = Some((stat.own, stat.reaped));
            process.threads = stat.threads;
            threads += stat.threads;
            memory += private_bytes(&self.read(pid, "statm"));
            // Its threads one by one only when one of them could be full.
            if stat.own.saturating_sub(own) as f64 >= 0.5 * elapsed * self.hertz || first {
                let tasks = self.proc.join(pid.to_string()).join("task");
                for task in fs::read_dir(tasks).into_iter().flatten().flatten() {
                    let Some(tid) = task.file_name().to_str().and_then(|tid| tid.parse().ok())
                    else {
                        continue;
                    };
                    let Some(stat) = self::stat(&task.path().join("stat")) else {
                        continue;
                    };
                    let old = self.tids.get(&tid).copied();
                    let old = old.unwrap_or(if before || first { stat.own } else { 0 });
                    busiest = busiest.max(stat.own.saturating_sub(old));
                    tids.insert(tid, stat.own);
                }
            }
        }
        // Whoever waited for one that ended has its ticks now, and those up
        // to the last time were already counted.
        for pid in &gone {
            let mut above = self.mine[pid].parent;
            while gone.contains(&above) {
                above = self.mine[&above].parent;
            }
            if self.mine.contains_key(&above) {
                let (own, reaped) = self.mine[pid].ticks.unwrap_or_default();
                used -= (own + reaped) as i64;
            }
        }
        for pid in &gone {
            if let Some(launch) = self.mine[pid].launch {
                self.launches[launch].end.get_or_insert(now);
            }
            self.mine.remove(pid);
        }
        self.tids = tids;
        self.threads = self.threads.max(threads);
        self.processes = self
            .processes
            .max(u32::try_from(self.mine.len()).unwrap_or(u32::MAX));
        self.memory = self.memory.max(memory);
        (
            used.max(0) as f64 / self.hertz / elapsed,
            busiest as f64 / self.hertz / elapsed,
        )
    }

    fn measure(&mut self, now: f64) {
        let elapsed = now - self.measured;
        if elapsed <= 0.0 {
            return;
        }
        let (cores, busiest) = self.count(now);
        self.measured = now;
        if let Some(waited) = self.group.as_deref().and_then(waited) {
            self.waited.get_or_insert((waited, waited)).1 = waited;
        }
        if let (Some(all), Some(stalled)) = (&mut self.stalled, stalled(&self.proc)) {
            all.1 = stalled;
        }
        self.preferred |= crate::prefer::has(&self.id);
        self.card
            .measure(&self.proc, self.mine.keys().copied(), now);
        for pid in self.mine.keys().copied().collect::<Vec<u32>>() {
            let io = self.read(pid, "io");
            let bytes = String::from_utf8_lossy(&io)
                .lines()
                .find_map(|line| line.strip_prefix("read_bytes: ")?.parse().ok());
            if let Some(bytes) = bytes {
                self.read.insert(pid, bytes);
            }
        }
        // It closed meanwhile, and took its last ticks with it.
        if self.mine.is_empty() {
            return;
        }
        self.seconds += elapsed;
        self.used += cores * elapsed;
        self.peak = self.peak.max(cores);
        if cores >= 0.85 * f64::from(self.cpus) {
            self.full += elapsed;
        } else if busiest >= 0.85 {
            self.one_thread += elapsed;
        } else if cores < 0.5 {
            self.waiting += elapsed;
        }
    }

    fn told(&self, now: f64, every: f64, cost: f64) -> Observed {
        let share = |part: f64| (part / self.seconds.max(0.01) * 1000.0) as u32;
        let shadow = shadow(&self.launches, now);
        let mut programs: Vec<ObservedProgram> = Vec::new();
        for (name, mut program) in shadow.programs {
            // One Fusion does not know is told without its name.
            program.name = if known(&name) { name } else { String::new() };
            if programs.len() < MAX_PROGRAMS {
                programs.push(program);
            }
        }
        Observed {
            app: self.id.clone(),
            open: self.began.is_some(),
            seconds: self.seconds as u32,
            looks: self.looks,
            every_ms: (every * 1000.0) as u32,
            cost_permille: (cost * 1000.0).ceil() as u32,
            cpus: self.cpus,
            cores_milli: (self.used / self.seconds.max(0.01) * 1000.0) as u32,
            peak_cores_milli: (self.peak * 1000.0) as u32,
            waiting_permille: share(self.waiting),
            one_thread_permille: share(self.one_thread),
            full_permille: share(self.full),
            threads: self.threads,
            processes: self.processes,
            memory_bytes: self.memory,
            launched: shadow.launched,
            repeated: shadow.repeated,
            repeated_ms: shadow.repeated_ms,
            bets: shadow.bets,
            right: shadow.right,
            programs,
            compiling_ms: shadow.compiling_ms,
            preferred: self.preferred,
            read_bytes: self.read.values().sum(),
            gpu_permille: self.card.permille(),
            own_group: self.group.is_some(),
            cpu_wait_permille: self
                .waited
                .map(|(before, now)| share((now.saturating_sub(before)) as f64 / 1e6)),
            disk_wait_ms: self
                .stalled
                .map(|(before, now)| now.saturating_sub(before) / 1000),
            ..Observed::default()
        }
    }
}

/// The microseconds some process of this cgroup has waited for a core.
fn waited(group: &str) -> Option<u64> {
    pressure(format!("/sys/fs/cgroup{group}/cpu.pressure"), "some ")
}

/// The microseconds nothing ran on this machine because of its disk.
fn stalled(proc: &Path) -> Option<u64> {
    pressure(proc.join("pressure/io"), "full ")
}

fn pressure(file: impl AsRef<Path>, kind: &str) -> Option<u64> {
    let text = fs::read_to_string(file).ok()?;
    let line = text.lines().find(|line| line.starts_with(kind))?;
    line.split_once("total=")?.1.trim().parse().ok()
}

/// What only this process has in memory, from its statm.
fn private_bytes(statm: &[u8]) -> u64 {
    let text = String::from_utf8_lossy(statm);
    let mut pages = text
        .split_whitespace()
        .skip(1)
        .map_while(|pages| pages.parse::<u64>().ok());
    let (resident, shared) = (pages.next().unwrap_or(0), pages.next().unwrap_or(0));
    resident.saturating_sub(shared) * page_size()
}

/// Of memory: 4 KiB on x86, up to 64 KiB on ARM.
pub(crate) fn page_size() -> u64 {
    nix::unistd::sysconf(nix::unistd::SysconfVar::PAGE_SIZE)
        .ok()
        .flatten()
        .and_then(|page| u64::try_from(page).ok())
        .unwrap_or(4096)
}

/// Starts watching the application asked in a thread of its own, until it
/// closes, `stop` or its seconds, and opens it if asked; what it sees leaves
/// through `answers` as it goes.
pub fn start(
    data_dir: PathBuf,
    local: &apps::Local,
    own: Own,
    asked: Observe,
    stop: Arc<AtomicBool>,
    answers: mpsc::Sender<WorkerJobEvent>,
) {
    let app = asked.app;
    let entry = local.entries.iter().find(|entry| entry.id == app).cloned();
    let starts = entry.as_ref().and_then(|entry| entry.starts.clone());
    let cpus = std::thread::available_parallelism().map_or(1, |cpus| cpus.get() as u32);
    let watcher = Observer::new(PathBuf::from("/proc"), app, starts, own, cpus);
    let longest = f64::from(asked.seconds.clamp(1, LONGEST));
    let run = move || {
        *WATCHED.lock().expect("watched lock") = Some((watcher.id.clone(), Arc::clone(&stop)));
        let send = |told: Observed, wait: bool| {
            let event = WorkerJobEvent {
                event: Some(Event::Observed(told)),
                ..WorkerJobEvent::default()
            };
            if wait {
                let _ = answers.blocking_send(event);
            } else {
                // The next one says it all again.
                let _ = answers.try_send(event);
            }
        };
        // What this machine has, the same all along.
        let chosen = apps::Chosen::read(&data_dir);
        let (shaders_bytes, shaders_max_bytes) = crate::shaders::kept();
        let machine = Observed {
            ahead: chosen.ahead.contains(&watcher.id)
                && crate::ahead::noted(&data_dir, &watcher.id).is_some(),
            shaders: chosen.shaders.contains(&watcher.id),
            shaders_bytes,
            shaders_max_bytes,
            speed: crate::prefer::speed().unwrap_or_default(),
            plugged: crate::prefer::plugged(),
            ..Observed::default()
        };
        // Opened after looking once: all it does is seen.
        let start = || {
            let may = asked.start && apps::share(&data_dir) == apps::Share::Use;
            let opened = || entry.is_some_and(|entry| crate::launch::open(&apps::dirs(), &entry));
            !asked.start || (may && opened())
        };
        let with_machine = |seen: Observed| Observed {
            ahead: machine.ahead,
            shaders: machine.shaders,
            shaders_bytes: machine.shaders_bytes,
            shaders_max_bytes: machine.shaders_max_bytes,
            speed: machine.speed.clone(),
            plugged: machine.plugged,
            request: asked.request,
            ..seen
        };
        let told = watch(watcher, &data_dir, longest, &stop, start, |told| {
            send(with_machine(told), false);
        });
        let told = with_machine(told);
        // Unless another one has already taken its place.
        WATCHED
            .lock()
            .expect("watched lock")
            .take_if(|(_, its)| Arc::ptr_eq(its, &stop));
        send(told, true);
    };
    let _ = std::thread::Builder::new()
        .name("observe".to_owned())
        .spawn(run);
}

fn watch(
    mut watcher: Observer,
    data_dir: &Path,
    longest: f64,
    stop: &AtomicBool,
    start: impl FnOnce() -> bool,
    tell: impl Fn(Observed),
) -> Observed {
    let now = || clock(ClockId::CLOCK_BOOTTIME);
    let cost = || clock(ClockId::CLOCK_THREAD_CPUTIME_ID);
    let (started, spent) = (now(), cost());
    let mut every = LOOK;
    let mut checked = (started, spent);
    let mut told = started;
    let mut open = started;
    let mut start = Some(start);
    let mut started_it = true;
    loop {
        let at = now();
        // Its owner may allow it while it waits; until then, nothing is read.
        let may = apps::share(data_dir) == apps::Share::Use
            || apps::marks(data_dir, apps::ROOM_FILE).contains(&watcher.id);
        if may {
            watcher.look(at);
        }
        if let Some(start) = start.take() {
            // One already open is not opened again.
            started_it = watcher.began.is_some() || start();
        }
        if at - watcher.measured >= MEASURE && watcher.began.is_some() {
            watcher.measure(at);
        }
        if !watcher.mine.is_empty() {
            open = at;
        }
        if at - checked.0 >= 5.0 {
            if (cost() - checked.1) / (at - checked.0) > MOST_COST {
                every = (every * 2.0).min(SLOWEST);
            }
            checked = (at, cost());
        }
        let ended = if stop.load(Ordering::Relaxed) {
            "stopped"
        } else if watcher.began.is_none() && at - started > OPENS {
            "not-open"
        } else if watcher.began.is_some() && at - open > CLOSED {
            "closed"
        } else if watcher.began.is_some_and(|began| at - began >= longest) {
            "time"
        } else if watcher.began.is_some() && !may {
            "not-marked"
        } else {
            ""
        };
        let spent = (cost() - spent) / (at - started).max(0.01);
        if !ended.is_empty() {
            let mut all = watcher.told(at, every, spent);
            ended.clone_into(&mut all.ended);
            all.not_started = !started_it;
            return all;
        }
        if at - told >= 2.0 {
            told = at;
            tell(Observed {
                not_started: !started_it,
                ..watcher.told(at, every, spent)
            });
        }
        std::thread::sleep(Duration::from_secs_f64(every));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(order: &str, start: f64, end: f64) -> Launch {
        let place = hash(&[b"/usr/bin/ffmpeg", b"/home"]);
        Launch {
            place,
            key: hash(&[&place.to_le_bytes(), order.as_bytes()]),
            order: Some(order.to_owned()),
            program: "ffmpeg".to_owned(),
            start,
            end: Some(end),
            alive: end,
            leaf: true,
        }
    }

    #[test]
    fn a_sequence_goes_on_with_its_numbers() {
        let next = |before, last| next_in_sequence(before, last);
        assert_eq!(
            next("-i in_0001.png\0out_1.jpg", "-i in_0002.png\0out_2.jpg").as_deref(),
            Some("-i in_0003.png\0out_3.jpg")
        );
        assert_eq!(next("f 9", "f 10").as_deref(), Some("f 11"));
        assert_eq!(next("f 5", "f 3").as_deref(), Some("f 1"));
        assert_eq!(next("f 1", "f 0"), None);
        assert_eq!(next("-c a.c", "-c b.c"), None);
        assert_eq!(next("same 1", "same 1"), None);
        assert_eq!(next("f 99999999999999999999", "f 1"), None);
    }

    #[test]
    fn it_finds_what_repeats_what_could_be_guessed_and_what_runs_at_once() {
        // Three different ones, twice the same way: the second time all are
        // repeated, and from its second one all are guessed.
        let run = |from: f64| {
            ["-c a.c", "-c b.c", "-c c.c"]
                .into_iter()
                .enumerate()
                .map(move |(at, order)| launch(order, from + at as f64, from + at as f64 + 1.5))
        };
        let twice: Vec<Launch> = run(0.0).chain(run(10.0)).collect();
        let all = shadow(&twice, 20.0);
        assert_eq!((all.launched, all.repeated, all.repeated_ms), (6, 3, 4500));
        assert_eq!((all.bets, all.right), (2, 2));
        assert_eq!(all.programs.len(), 1);
        assert_eq!(all.programs[0].1.most_at_once, 2);
        // A sequence never repeats, and is guessed from its third one.
        let frames: Vec<Launch> = (1..=10)
            .map(|frame| launch(&format!("frame {frame}"), f64::from(frame), 20.0))
            .collect();
        let all = shadow(&frames, 20.0);
        assert_eq!((all.launched, all.repeated), (10, 0));
        assert_eq!((all.bets, all.right), (8, 8));
        // `make` for ten seconds, with a compiler inside, and another apart.
        let gcc = |start, end| Launch {
            program: "gcc".to_owned(),
            ..launch("-c a.c", start, end)
        };
        let make = Launch {
            leaf: false,
            ..launch("make", 1.0, 11.0)
        };
        let all = shadow(&[make, gcc(2.0, 3.0), gcc(12.0, 13.0)], 20.0);
        assert_eq!((all.launched, all.compiling_ms), (2, 11_000));
        // Two of the same at once: the first had nothing to give yet.
        let twins = [launch("engine", 0.0, 9.0), launch("engine", 0.1, 9.0)];
        assert_eq!(shadow(&twins, 9.0).repeated, 0);
        assert_eq!(shadow(&[], 1.0), Shadow::default());
    }

    /// Real processes: a program that starts others, seen from outside.
    #[test]
    fn it_sees_what_a_real_program_uses_and_runs() {
        let dir = tempfile::tempdir().unwrap();
        let script = "sleep 0.4; for i in 1 2 3; do sleep 0.3; done; \
                      i=0; while [ $i -lt 1500000 ]; do i=$((i+1)); done";
        fs::write(dir.path().join("run"), script).unwrap();
        let mut child = std::process::Command::new("sh")
            .args(["-c", "sh \"$1\"; true", "sh"])
            .arg(dir.path().join("run"))
            .spawn()
            .unwrap();
        let exe = fs::read_link(format!("/proc/{}/exe", child.id()));
        let mut watcher = Observer::new(
            PathBuf::from("/proc"),
            "x".to_owned(),
            None,
            Own::default(),
            4,
        );
        // The test gives the process itself, not its name: sh is anybody's.
        let now = || clock(ClockId::CLOCK_BOOTTIME);
        watcher.mine.insert(
            child.id(),
            Process {
                parent: 1,
                exe: exe.unwrap().to_string_lossy().into_owned(),
                program: "sh".to_owned(),
                in_tool: false,
                launch: None,
                since: now(),
                last_seen: now(),
                ticks: None,
                threads: 1,
            },
        );
        let mut last = now();
        while child.try_wait().unwrap().is_none() {
            watcher.look(now());
            if now() - last > 0.3 {
                last = now();
                watcher.measure(last);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        watcher.look(now());
        let told = watcher.told(now(), LOOK, 0.0);
        // The three sleeps are the same order; the first is another one.
        assert_eq!((told.launched, told.repeated), (4, 2), "{told:?}");
        assert!((400..1200).contains(&told.repeated_ms), "{told:?}");
        assert!(told.peak_cores_milli > 500, "{told:?}");
        assert!(told.one_thread_permille > 0, "{told:?}");
        assert_eq!(told.programs.len(), 1);
        assert_eq!(told.programs[0].name, "");
    }
}
