//! Yields the machine to its owner: while programs outside Fusion use the
//! CPU, every job is frozen (the same as a pause, but on its own), and a
//! second after they stop the jobs go on. Measured on the X280 and the
//! ASUS (docs/computo-predictivo.md, phase 0): a job beside the owner's
//! programs made them 27–127 % slower even with a low CPU weight (shared
//! cores, caches and turbo, and desktops whose programs live outside the
//! user's systemd manager); frozen, it made no difference.

use nix::libc;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often the CPU use is read.
const POLL: Duration = Duration::from_millis(50);
/// CPUs used outside Fusion above which the owner counts as busy.
const BUSY_CPUS: f64 = 0.3;
/// Readings in a row above it before freezing (250 ms): right after a
/// thaw one reading is often above it, from the thaw itself, and desktop
/// helpers make short bursts (on the X280 a panel applet ran `sensors`
/// for ~200 ms every 5 s, which froze the jobs a quarter of the time).
const POLLS: u32 = 5;
/// Time without the owner using the CPU before the jobs go on.
const QUIET: Duration = Duration::from_secs(1);

/// Whether the owner is busy, from successive readings.
#[derive(Debug)]
struct Watch {
    over: u32,
    calm_since: Instant,
    busy: bool,
}

impl Watch {
    fn new(now: Instant) -> Self {
        Self {
            over: 0,
            calm_since: now,
            busy: false,
        }
    }

    /// Takes a reading (CPUs used outside Fusion); the new state when it
    /// changes.
    fn step(&mut self, other_cpus: f64, now: Instant) -> Option<bool> {
        if other_cpus > BUSY_CPUS {
            self.over += 1;
            self.calm_since = now;
        } else {
            self.over = 0;
        }
        let busy = if self.busy {
            now.duration_since(self.calm_since) < QUIET
        } else {
            self.over >= POLLS
        };
        (busy != self.busy).then(|| {
            self.busy = busy;
            busy
        })
    }
}

/// `usage_usec` of a cgroup's `cpu.stat`: the root cgroup's counts every
/// program of the machine, in µs (`/proc/stat` only counts 10 ms ticks, too
/// coarse to read every 50 ms).
fn usage_usec(dir: &Path) -> Option<u64> {
    std::fs::read_to_string(dir.join("cpu.stat"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("usage_usec "))?
        .trim()
        .parse()
        .ok()
}

/// Gives this process (the Worker) and everything it starts from now on a
/// core-scheduling cookie of their own: a job never runs on one hardware
/// thread while the owner's program runs on the other of the same core
/// (that made it 27 % slower on the X280). Jobs still share cores among
/// themselves. Needs Linux 5.14 with core scheduling; why not, otherwise.
#[allow(unsafe_code)]
pub fn own_cores() -> Result<(), String> {
    const PR_SCHED_CORE: libc::c_int = 62;
    const PR_SCHED_CORE_CREATE: libc::c_ulong = 1;
    const PR_SCHED_CORE_SCOPE_THREAD_GROUP: libc::c_ulong = 1;
    // SAFETY: prctl with integer arguments only; it touches no memory of ours.
    let result = unsafe {
        libc::prctl(
            PR_SCHED_CORE,
            PR_SCHED_CORE_CREATE,
            0 as libc::c_ulong,
            PR_SCHED_CORE_SCOPE_THREAD_GROUP,
            0 as libc::c_ulong,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().to_string())
    }
}

/// Follows the CPU use for as long as the Worker runs, freezing its jobs
/// while the owner uses the CPU. `fusion`: the Worker's own cgroup (itself
/// and its jobs), `root`: the cgroup2 mount.
pub async fn follow(
    executor: Arc<tokio::sync::Mutex<crate::executor::Executor>>,
    root: PathBuf,
    fusion: PathBuf,
) {
    let read = || Some((usage_usec(&root)?, usage_usec(&fusion)?, Instant::now()));
    let Some(mut last) = read() else {
        say!(
            "{}",
            fusion_i18n::t!(
                "Cannot read the machine's CPU use ({}/cpu.stat): jobs do not yield to the owner's programs.",
                "No se puede leer el uso de CPU del equipo ({}/cpu.stat): los trabajos no ceden ante los programas del dueño.",
                root.display()
            )
        );
        return;
    };
    let mut watch = Watch::new(last.2);
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let Some(now) = read() else { continue };
        let seconds = now.2.duration_since(last.2).as_secs_f64();
        let machine = now.0.saturating_sub(last.0) as f64;
        let ours = now.1.saturating_sub(last.1) as f64;
        last = now;
        if seconds <= 0.0 {
            continue;
        }
        let other = (machine - ours).max(0.0) / 1e6 / seconds;
        if let Some(busy) = watch.step(other, now.2) {
            executor.lock().await.set_busy(busy).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_is_busy_after_five_readings_and_free_after_a_quiet_second() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut watch = Watch::new(start);
        assert_eq!(watch.step(0.1, at(50)), None);
        // One reading above it (as right after a thaw) is not enough.
        assert_eq!(watch.step(0.5, at(100)), None);
        assert_eq!(watch.step(0.0, at(150)), None);
        // A 200 ms burst (four readings) is not either.
        for ms in [200, 250, 300, 350] {
            assert_eq!(watch.step(2.0, at(ms)), None);
        }
        assert_eq!(watch.step(0.0, at(400)), None);
        for ms in [450, 500, 550, 600] {
            assert_eq!(watch.step(2.0, at(ms)), None);
        }
        assert_eq!(watch.step(2.0, at(650)), Some(true));
        assert_eq!(watch.step(2.0, at(700)), None);
        // Calm, but not for a second yet; a blip starts the second again.
        assert_eq!(watch.step(0.0, at(800)), None);
        assert_eq!(watch.step(0.4, at(900)), None);
        assert_eq!(watch.step(0.0, at(1800)), None);
        assert_eq!(watch.step(0.0, at(1950)), Some(false));
        assert_eq!(watch.step(0.0, at(2000)), None);
    }

    #[test]
    fn cpu_use_is_read_from_cpu_stat() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("cpu.stat"),
            "usage_usec 7490633000\nuser_usec 6488693000\n",
        )
        .unwrap();
        assert_eq!(usage_usec(dir.path()), Some(7_490_633_000));
        assert_eq!(usage_usec(&dir.path().join("missing")), None);
    }
}
