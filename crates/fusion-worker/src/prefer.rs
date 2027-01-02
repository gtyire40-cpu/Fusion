//! Preference (FCM): while an application its owner chose is open, the
//! system gives it ten times the processor share of the rest when they
//! compete, and the machine goes at full speed if it is plugged in. It needs
//! a group of its own: when the desktop gave it none (Steam's games, what a
//! terminal starts), Fusion moves it and all it started to one. It lasts
//! until it closes, until its owner takes it back or until the Worker stops.

use std::{
    collections::BTreeMap,
    fs,
    io::Read as _,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use crate::apps::{self, Open, Starts};

/// The usual one is 100.
const WEIGHT: &str = "1000";

/// The systemd unit of `cgroup` when it is only this application's, and its
/// folder under /sys/fs/cgroup.
pub fn own_unit(id: &str, starts: Option<&Starts>, cgroup: &str) -> Option<(String, String)> {
    let path = cgroup.lines().find_map(|line| line.strip_prefix("0::"))?;
    // The desktop may put its parts in groups under its own.
    let mut folder = String::new();
    for part in path.split('/').skip(1) {
        folder = format!("{folder}/{part}");
        let unit = part.ends_with(".scope") || part.ends_with(".service");
        if unit && apps::is_app(id, starts, part, None) {
            return Some((part.to_owned(), folder));
        }
    }
    None
}

/// What was given, and what could not be: for the panel.
pub static NOW: Mutex<Given> = Mutex::new(Given {
    units: BTreeMap::new(),
    why: BTreeMap::new(),
    stopping: false,
});

/// How the machine got to full speed, while something asks for it.
static SPEED: Mutex<Option<Speed>> = Mutex::new(None);

/// A game that starts in steps (Steam's first launcher ends, then the game's
/// begins) is not there for a moment: full speed is kept this long after.
const LINGER: Duration = Duration::from_secs(15);
/// When something last asked for full speed.
static ASKED: Mutex<Option<Instant>> = Mutex::new(None);

/// Whether full speed is still wanted: asked now, or a moment ago while it
/// was had. Never once the Worker stops.
fn wanted(on: bool, stopping: bool, asked: &mut Option<Instant>, now: Instant, had: bool) -> bool {
    if stopping {
        *asked = None;
        return false;
    }
    if on {
        *asked = Some(now);
        return true;
    }
    had && asked.is_some_and(|when| now.duration_since(when) < LINGER)
}

enum Speed {
    /// It has no such setting, or it did not let it.
    Cannot,
    /// Its owner has it so.
    Already,
    /// Puts back the one it had when what it reads ends: in a unit of its
    /// own, so also if the Worker is killed.
    Until(Child),
}

/// The setting desktops use: power-profiles-daemon, tuned and Pop!_OS's own
/// answer to this name.
const POWER: [&str; 4] = [
    "net.hadess.PowerProfiles",
    "/net/hadess/PowerProfiles",
    "net.hadess.PowerProfiles",
    "ActiveProfile",
];

/// What is asked to the owner's systemd.
pub trait System {
    /// An empty weight is the one it had.
    fn weigh(&self, unit: &str, weight: &str) -> bool;
    /// Moves `pids` to a new group called `unit`.
    fn regroup(&self, unit: &str, pids: &[u32]) -> bool;
}

pub struct Systemd;

impl System for Systemd {
    fn weigh(&self, unit: &str, weight: &str) -> bool {
        Command::new("systemctl")
            .args(["--user", "set-property", "--runtime", "--", unit])
            .arg(format!("CPUWeight={weight}"))
            .output()
            .is_ok_and(|done| done.status.success())
    }

    fn regroup(&self, unit: &str, pids: &[u32]) -> bool {
        // One that has just ended would make it fail for all.
        let alive = |pid: &&u32| Path::new(&format!("/proc/{pid}")).exists();
        let pids: Vec<String> = pids.iter().filter(alive).map(u32::to_string).collect();
        Command::new("busctl")
            .args(["--user", "call", "org.freedesktop.systemd1"])
            .args(["/org/freedesktop/systemd1"])
            .args(["org.freedesktop.systemd1.Manager", "StartTransientUnit"])
            .args(["ssa(sv)a(sa(sv))", unit, "fail", "2"])
            .args(["Slice", "s", "app.slice"])
            .args(["PIDs", "au", &pids.len().to_string()])
            .args(&pids)
            .arg("0")
            .output()
            .is_ok_and(|done| done.status.success())
    }
}

#[derive(Default)]
pub struct Given {
    /// The unit of each application.
    pub units: BTreeMap<String, String>,
    pub why: BTreeMap<String, &'static str>,
    /// The Worker is stopping: nothing more is given.
    stopping: bool,
}

impl Given {
    fn has(&self, id: &str) -> bool {
        self.units.contains_key(id)
    }

    /// `open`: the applications open now, and what they start.
    pub fn follow(
        &mut self,
        chosen: &[String],
        open: &[(Open, Option<Starts>)],
        system: &impl System,
    ) {
        if self.stopping {
            return;
        }
        self.why.retain(|id, _| chosen.contains(id));
        self.units.retain(|id, unit| {
            let still = chosen.contains(id)
                && open.iter().any(|(one, starts)| {
                    &one.id == id
                        && own_unit(id, starts.as_ref(), &one.cgroup)
                            .is_some_and(|own| own.0 == *unit)
                });
            if !still {
                // Gone with the application, if it closed.
                system.weigh(unit, "");
            }
            still
        });
        for (one, starts) in open {
            let id = &one.id;
            if !chosen.contains(id) || self.has(id) || self.why.contains_key(id) {
                continue;
            }
            let own = own_unit(id, starts.as_ref(), &one.cgroup).map(|own| own.0);
            let shared = own.is_none();
            let unit = own.or_else(|| {
                let unit = format!("{}{}.scope", apps::own_group(id), one.pids.first()?);
                system.regroup(&unit, &one.pids).then_some(unit)
            });
            match unit {
                Some(unit) if system.weigh(&unit, WEIGHT) => {
                    self.units.insert(id.clone(), unit);
                }
                _ => {
                    let why = if shared { "shared" } else { "failed" };
                    self.why.insert(id.clone(), why);
                }
            }
        }
        // It may open another way the next time.
        self.why
            .retain(|id, _| open.iter().any(|(one, _)| &one.id == id));
    }

    /// The weight, not the group: the user's systemd does not let it be moved
    /// back, and an empty weight in a group of its own is the usual share.
    fn take_back(&mut self, system: &impl System) {
        self.stopping = true;
        for unit in std::mem::take(&mut self.units).into_values() {
            system.weigh(&unit, "");
        }
    }
}

pub fn has(id: &str) -> bool {
    NOW.lock().expect("preference lock").has(id)
}

/// The machine's speed setting, if it has one.
pub fn speed() -> Option<String> {
    let done = Command::new("busctl")
        .args(["--system", "get-property"])
        .args(POWER)
        .output()
        .ok()?;
    let text = String::from_utf8(done.stdout).ok()?;
    let name = text.trim().strip_prefix("s ")?.trim_matches('"').to_owned();
    let known = ["performance", "balanced", "power-saver"].contains(&name.as_str());
    (done.status.success() && known).then_some(name)
}

/// Whether it has one, asked once.
pub fn can_speed() -> bool {
    static CAN: OnceLock<bool> = OnceLock::new();
    *CAN.get_or_init(|| speed().is_some())
}

/// On battery only when every charger it has says so; without any (those that
/// charge by USB-C may not show it), when its battery is being used up.
pub fn plugged() -> bool {
    let supplies = fs::read_dir("/sys/class/power_supply");
    let folders = supplies.into_iter().flatten().flatten();
    let supplies: Vec<_> = folders.map(|supply| supply.path()).collect();
    let is = |path: &Path, name: &str, value: &str| {
        fs::read_to_string(path.join(name)).is_ok_and(|text| text.trim() == value)
    };
    let mut chargers = supplies.iter().filter(|path| is(path, "type", "Mains"));
    if chargers.clone().next().is_some() {
        return chargers.any(|path| !is(path, "online", "0"));
    }
    // A mouse's is of a device, not of the machine.
    !supplies.iter().any(|path| {
        is(path, "type", "Battery")
            && !is(path, "scope", "Device")
            && is(path, "status", "Discharging")
    })
}

/// Asks for full speed while `on` and plugged in, as any program of its owner
/// may; then puts back the one it had. Whether it is so now.
pub fn full_speed(on: bool) -> bool {
    let stopping = NOW.lock().expect("preference lock").stopping;
    let mut held = SPEED.lock().expect("speed lock");
    let mut asked = ASKED.lock().expect("asked lock");
    let on = wanted(on, stopping, &mut asked, Instant::now(), held.is_some());
    drop(asked);
    if !on || !plugged() {
        if let Some(Speed::Until(mut child)) = held.take() {
            drop(child.stdin.take());
            let _ = child.wait();
        }
        return false;
    }
    // Asked once each time: its owner may choose another one meanwhile.
    match held.get_or_insert_with(faster) {
        Speed::Cannot => false,
        Speed::Already => true,
        Speed::Until(child) => !child.try_wait().is_ok_and(|ended| ended.is_some()),
    }
}

fn faster() -> Speed {
    let Some(before) = speed() else {
        return Speed::Cannot;
    };
    if before == "performance" {
        return Speed::Already;
    }
    // Only if it is still the one asked here.
    let property = POWER.join(" ");
    let back = format!(
        "echo; cat; case $(busctl --system get-property {property}) in *performance*) \
         busctl --system set-property {property} s {before};; esac"
    );
    let guard = Command::new("systemd-run")
        .args(["--user", "--pipe", "--quiet", "--collect"])
        .args(["sh", "-c", &back])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut guard) = guard else {
        return Speed::Cannot;
    };
    // Nothing is changed until who puts it back is there.
    let mut there = [0];
    let mut says = guard.stdout.take();
    if says
        .as_mut()
        .is_none_or(|says| says.read_exact(&mut there).is_err())
    {
        let _ = guard.wait();
        return Speed::Cannot;
    }
    let _ = Command::new("busctl")
        .args(["--system", "set-property"])
        .args(POWER)
        .args(["s", "performance"])
        .output();
    if speed().as_deref() == Some("performance") {
        return Speed::Until(guard);
    }
    drop(guard.stdin.take());
    let _ = guard.wait();
    Speed::Cannot
}

/// As the Worker stops: everything as it was. Its jobs may take a while to
/// end, and nothing is given meanwhile.
pub fn stop() {
    NOW.lock().expect("preference lock").take_back(&Systemd);
    full_speed(false);
}

/// It did not stop after all.
pub fn go_on() {
    NOW.lock().expect("preference lock").stopping = false;
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    /// Notes what is asked, and answers what the second one says.
    struct Asked(RefCell<Vec<String>>, Cell<bool>);

    impl Asked {
        fn take(&self) -> Vec<String> {
            self.0.take()
        }
    }

    impl System for Asked {
        fn weigh(&self, unit: &str, weight: &str) -> bool {
            self.0.borrow_mut().push(format!("{unit}={weight}"));
            self.1.get()
        }

        fn regroup(&self, unit: &str, pids: &[u32]) -> bool {
            let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
            self.0
                .borrow_mut()
                .push(format!("{unit}: {}", pids.join(" ")));
            self.1.get()
        }
    }

    const APPS: &str = "0::/user.slice/user-1000.slice/user@1000.service/app.slice";

    #[test]
    fn full_speed_outlasts_a_game_that_is_gone_for_a_moment() {
        let (start, mut asked) = (Instant::now(), None);
        assert!(
            !wanted(false, false, &mut asked, start, false),
            "nothing asked"
        );
        assert!(wanted(true, false, &mut asked, start, false));
        // Steam's launcher ended, the game has not begun yet.
        let gap = start + Duration::from_secs(4);
        assert!(
            wanted(false, false, &mut asked, gap, true),
            "kept through the gap"
        );
        assert!(
            !wanted(false, false, &mut asked, gap, false),
            "never started by the gap"
        );
        assert!(
            !wanted(false, false, &mut asked, start + LINGER, true),
            "it closed"
        );
        // The Worker stops: at once, and not kept afterwards.
        assert!(wanted(true, false, &mut asked, gap, true));
        assert!(!wanted(true, true, &mut asked, gap, true));
        assert!(!wanted(false, false, &mut asked, gap, true));
    }

    #[test]
    fn only_a_group_of_its_own_gets_preference_and_it_is_taken_back() {
        let own = |id: &str, starts: Option<Starts>, unit: &str| {
            own_unit(id, starts.as_ref(), &format!("{APPS}/{unit}\n")).map(|own| own.0)
        };
        let blender = "app-gnome-blender-41.scope";
        assert_eq!(own("blender", None, blender).as_deref(), Some(blender));
        let service = "app-org.kde.konsole@84f.service";
        assert_eq!(
            own("org.kde.konsole", None, service).as_deref(),
            Some(service)
        );
        assert_eq!(own("blender", None, "app-gnome-konsole-4.scope"), None);
        // Steam's, with all its games.
        let game = Some(Starts::SteamGame(620));
        assert_eq!(own("steam", game, "app-gnome-steam-9.scope"), None);
        let folder = own_unit("blender", None, &format!("{APPS}/{blender}/tab\n"));
        assert!(folder.unwrap().1.ends_with(&format!("/{blender}")));

        let asked = Asked(RefCell::default(), Cell::new(true));
        let mut given = Given::default();
        let one = |id: &str, unit: &str, starts: Option<Starts>| {
            let open = Open {
                id: id.to_owned(),
                cgroup: format!("{APPS}/{unit}\n"),
                pids: vec![40, 41],
            };
            vec![(open, starts)]
        };
        let open = |unit: &str| one("blender", unit, None);
        let chosen = ["blender".to_owned(), "Dots".to_owned()];
        given.follow(&chosen, &open(blender), &asked);
        given.follow(&chosen, &open(blender), &asked);
        assert!(given.has("blender"));
        assert_eq!(asked.take(), [format!("{blender}=1000")]);
        given.follow(&[], &open(blender), &asked);
        assert!(!given.has("blender"));
        assert_eq!(asked.take(), [format!("{blender}=")]);

        // From a terminal, and one of Steam's: moved to a group of its own.
        let (own, steam) = ("app-fusion-own-blender-40.scope", "app-gnome-steam-9.scope");
        given.follow(&chosen, &open("app-gnome-konsole-4.scope"), &asked);
        assert_eq!(
            asked.take(),
            [format!("{own}: 40 41"), format!("{own}=1000")]
        );
        given.follow(&chosen, &open(own), &asked);
        assert!(given.has("blender") && asked.take().is_empty());
        let game = |unit: &str| one("Dots", unit, Some(Starts::SteamGame(620)));
        given.follow(&chosen, &game(steam), &asked);
        let own = "app-fusion-own-Dots-40.scope";
        assert!(asked.take().contains(&format!("{own}: 40 41")));
        given.follow(&chosen, &game(own), &asked);
        assert!(given.has("Dots") && asked.take().is_empty());
        given.follow(&chosen, &[], &asked);
        assert_eq!(asked.take(), [format!("{own}=")]);

        // The system refuses: said, and not asked every two seconds.
        asked.1.set(false);
        given.follow(&chosen, &game(steam), &asked);
        given.follow(&chosen, &game(steam), &asked);
        assert_eq!(given.why.get("Dots"), Some(&"shared"));
        assert_eq!(asked.take().len(), 1);
        given.follow(&chosen, &[], &asked);
        assert!(given.why.is_empty());
        asked.1.set(true);
        given.follow(&chosen, &open(blender), &asked);
        given.take_back(&asked);
        assert!(!given.has("blender"));
        // While its last jobs end, not again.
        asked.take();
        given.follow(&chosen, &open(blender), &asked);
        assert!(!given.has("blender") && asked.take().is_empty());
    }
}
