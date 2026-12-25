//! Final events of recent jobs (not units), to send again after a
//! reconnection. S3-0: also on disk, until the Master says it stored them,
//! so that a Worker that restarts does not lose a finished job.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use fusion_proto::v1::{JobFailureKind, WorkerJobEvent, worker_job_event::Event};
use prost::Message;

/// How long one is kept for a Master that never says it stored it (before
/// protocol 9): the Worker's grace period plus the time it takes to notice
/// a dead connection.
const KEEP_UNCONFIRMED: Duration = Duration::from_secs(180);
/// And for one that does.
const KEEP: Duration = Duration::from_secs(24 * 3600);
const MAX_KEPT: usize = 1024;
/// A job that ended this shortly before the Worker was told to stop may have
/// been stopped by the same signal (systemd's, a Ctrl+C, the shutdown).
const SAME_SIGNAL: Duration = Duration::from_secs(5);

struct Kept {
    /// Since when it is kept (see [`Finished::touch`]).
    since: Instant,
    /// `None`: in an earlier run.
    ended: Option<Instant>,
    event: WorkerJobEvent,
}

#[derive(Default)]
pub struct Finished {
    kept: HashMap<String, Kept>,
    /// Where they are also written; `None`: only in memory.
    dir: Option<PathBuf>,
}

/// The job a final event is about; `None` for any other event.
pub fn final_job(event: &WorkerJobEvent) -> Option<&str> {
    match event.event.as_ref()? {
        Event::Complete(complete) => Some(&complete.job_id),
        Event::Failed(failed) => Some(&failed.job_id),
        Event::Accept(accept) if !accept.accepted => Some(&accept.job_id),
        _ => None,
    }
}

/// Whether it only says that the job was stopped from outside.
fn cancelled(event: &WorkerJobEvent) -> bool {
    matches!(&event.event, Some(Event::Failed(failed))
        if failed.kind == JobFailureKind::Cancelled as i32)
}

/// Keeps a final event, on disk before in memory. `output`: all the job
/// printed, or `None` if not all of it was kept. It is then not written:
/// after a restart the job must be run again, not pass as completed with part
/// of its output.
pub async fn keep(
    finished: &Mutex<Finished>,
    event: WorkerJobEvent,
    output: Option<Vec<WorkerJobEvent>>,
) {
    let path = final_job(&event).and_then(|job_id| {
        let finished = finished.lock().expect("finished lock");
        finished.path(job_id)
    });
    // Without its attempt the Master could take it for a later one's.
    if let (Some(path), Some(mut events), false, false) =
        (path, output, event.attempt_id.is_empty(), cancelled(&event))
    {
        events.push(event.clone());
        // Outside the lock: a slow disk must not hold the Worker.
        let written = tokio::task::spawn_blocking(move || write(&path, &events)).await;
        if let Ok(Err(error)) = written {
            say_err!(
                "{}",
                fusion_i18n::t!(
                    "WARNING: the end of a job is only kept in memory: {error}",
                    "AVISO: el final de un trabajo solo se guarda en memoria: {error}"
                )
            );
        }
    }
    finished.lock().expect("finished lock").insert(event);
}

impl Finished {
    /// Those an earlier run of this Worker left in `dir`, where the next
    /// ones are written too; and the output of those jobs.
    pub fn open(dir: PathBuf) -> (Self, Vec<WorkerJobEvent>) {
        let mut finished = Self::default();
        let mut outputs = Vec::new();
        for file in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = file.path();
            let mut events = fs::read(&path)
                .ok()
                .and_then(|bytes| read_events(&bytes))
                .unwrap_or_default();
            let event = events.pop();
            match event.as_ref().and_then(final_job).map(str::to_owned) {
                // Not one half written (`.part`): its name is not its job's.
                Some(job_id) if path.file_name() == file_name(&job_id).as_deref() => {
                    let event = event.expect("just read");
                    outputs.append(&mut events);
                    let kept = Kept {
                        since: Instant::now(),
                        ended: None,
                        event,
                    };
                    finished.kept.insert(job_id, kept);
                }
                _ => {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        finished.dir = Some(dir);
        (finished, outputs)
    }

    fn insert(&mut self, event: WorkerJobEvent) {
        let Some(job_id) = final_job(&event).map(str::to_owned) else {
            return;
        };
        if self.kept.len() >= MAX_KEPT && !self.kept.contains_key(&job_id) {
            let oldest = self.kept.iter().min_by_key(|(_, kept)| kept.since);
            if let Some(oldest) = oldest.map(|(id, _)| id.clone()) {
                self.remove(&oldest);
            }
        }
        let now = Instant::now();
        let kept = Kept {
            since: now,
            ended: Some(now),
            event,
        };
        self.kept.insert(job_id, kept);
    }

    pub fn remove(&mut self, job_id: &str) {
        if self.kept.remove(job_id).is_some() {
            if let Some(path) = self.path(job_id) {
                let _ = fs::remove_file(path);
            }
        }
    }

    pub fn forget_cancelled(&mut self, job_id: &str) {
        if self
            .kept
            .get(job_id)
            .is_some_and(|kept| cancelled(&kept.event))
        {
            self.remove(job_id);
        }
    }

    /// The Worker was told to stop at `told`: how a job ended just before or
    /// since is not trusted (it could pass as completed half done); the Master
    /// interrupts it.
    pub fn forget_just_ended(&mut self, told: Instant) {
        let just = |kept: &Kept| kept.ended.is_some_and(|when| when + SAME_SIGNAL > told);
        let ids: Vec<String> = self
            .kept
            .iter()
            .filter(|(_, kept)| just(kept))
            .map(|(id, _)| id.clone())
            .collect();
        for job_id in ids {
            self.remove(&job_id);
        }
    }

    /// The Master has stored how this attempt ended.
    pub fn stored(&mut self, job_id: &str, attempt_id: &str) {
        if self
            .kept
            .get(job_id)
            .is_some_and(|kept| kept.event.attempt_id == attempt_id)
        {
            self.remove(job_id);
        }
    }

    pub fn events(&mut self) -> Vec<WorkerJobEvent> {
        let old: Vec<String> = self
            .kept
            .iter()
            .filter(|(_, kept)| {
                let keep = if kept.event.attempt_id.is_empty() {
                    KEEP_UNCONFIRMED
                } else {
                    KEEP
                };
                kept.since.elapsed() >= keep
            })
            .map(|(id, _)| id.clone())
            .collect();
        for job_id in old {
            self.remove(&job_id);
        }
        self.kept.values().map(|kept| kept.event.clone()).collect()
    }

    /// Restarts the time they are kept.
    pub fn touch(&mut self) {
        let now = Instant::now();
        for kept in self.kept.values_mut() {
            kept.since = now;
        }
    }

    pub fn clear(&mut self) {
        for job_id in self.kept.keys().cloned().collect::<Vec<_>>() {
            self.remove(&job_id);
        }
    }

    fn path(&self, job_id: &str) -> Option<PathBuf> {
        Some(self.dir.as_ref()?.join(file_name(job_id)?))
    }
}

/// `None` if the Master's `job_id` is not a UUID, to never write elsewhere.
fn file_name(job_id: &str) -> Option<std::ffi::OsString> {
    uuid::Uuid::parse_str(job_id)
        .ok()
        .map(|id| id.to_string().into())
}

fn read_events(mut bytes: &[u8]) -> Option<Vec<WorkerJobEvent>> {
    let mut events = Vec::new();
    while !bytes.is_empty() {
        events.push(WorkerJobEvent::decode_length_delimited(&mut bytes).ok()?);
    }
    Some(events)
}

/// Whole or not at all, also through a power cut.
fn write(path: &Path, events: &[WorkerJobEvent]) -> std::io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let dir = path.parent().expect("in a folder");
    fs::create_dir_all(dir)?;
    let part = path.with_extension("part");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&part)?;
    for event in events {
        file.write_all(&event.encode_length_delimited_to_vec())?;
    }
    file.sync_all()?;
    fs::rename(&part, path)?;
    fs::File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fusion_proto::v1::{JobComplete, JobProgress};

    fn complete(job_id: &str, attempt_id: &str) -> WorkerJobEvent {
        WorkerJobEvent {
            event: Some(Event::Complete(JobComplete {
                job_id: job_id.to_owned(),
                ..JobComplete::default()
            })),
            attempt_id: attempt_id.to_owned(),
            ..WorkerJobEvent::default()
        }
    }

    fn files(dir: &Path) -> usize {
        fs::read_dir(dir).map_or(0, |files| files.count())
    }

    #[tokio::test]
    async fn a_finished_job_survives_a_restart_until_the_master_stores_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dir = dir.path().join("finished");
        let id = uuid::Uuid::new_v4().to_string();
        let printed = WorkerJobEvent {
            event: Some(Event::Progress(JobProgress {
                job_id: id.clone(),
                data: b"hello".to_vec(),
                ..JobProgress::default()
            })),
            attempt_id: "one".to_owned(),
            ..WorkerJobEvent::default()
        };
        let before = Mutex::new(Finished::open(dir.clone()).0);
        keep(&before, complete(&id, "one"), Some(vec![printed.clone()])).await;
        // Part of its output is not there: only while this Worker lives.
        let partial = uuid::Uuid::new_v4().to_string();
        keep(&before, complete(&partial, "one"), None).await;
        assert_eq!(before.lock().expect("lock").events().len(), 2);
        // Cut half way through writing another, and a file of nobody.
        fs::write(dir.join("x.part"), b"half").expect("write");
        fs::write(dir.join(uuid::Uuid::new_v4().to_string()), b"\xff").expect("write");

        let (mut after, outputs) = Finished::open(dir.clone());
        assert_eq!(after.events(), vec![complete(&id, "one")]);
        assert_eq!(outputs, vec![printed]);
        assert_eq!(files(&dir), 1);
        after.stored(&id, "another attempt");
        assert_eq!(after.events().len(), 1);
        after.stored(&id, "one");
        assert!(after.events().is_empty());
        assert_eq!(files(&dir), 0);
    }

    #[tokio::test]
    async fn what_cannot_be_matched_later_is_not_written() {
        let dir = tempfile::tempdir().expect("tempdir");
        let finished = Mutex::new(Finished::open(dir.path().to_owned()).0);
        // A Master that does not say the attempt, and a name of its choosing.
        let old_master = complete(&uuid::Uuid::new_v4().to_string(), "");
        keep(&finished, old_master, Some(Vec::new())).await;
        keep(&finished, complete("../escaped", "one"), Some(Vec::new())).await;
        let mut finished = finished.into_inner().expect("lock");
        assert_eq!(finished.events().len(), 2);
        assert_eq!(files(dir.path()), 0);
        assert!(!dir.path().with_file_name("escaped").exists());
    }

    /// A job that finished before a long outage is still sent again at the
    /// reconnection (it was lost on the T410 when 180 s had passed).
    #[test]
    fn a_finished_job_outlives_a_long_outage() {
        let mut finished = Finished::default();
        let Some(long_ago) = Instant::now().checked_sub(KEEP_UNCONFIRMED * 2) else {
            return;
        };
        for (id, attempt) in [("old master", ""), ("new master", "one")] {
            let kept = Kept {
                since: long_ago,
                ended: Some(long_ago),
                event: complete(id, attempt),
            };
            finished.kept.insert(id.to_owned(), kept);
        }
        finished.touch();
        assert_eq!(finished.events().len(), 2);
        // Touched, but it did not end just now.
        finished.insert(complete("just now", "one"));
        finished.forget_just_ended(Instant::now());
        assert_eq!(finished.events().len(), 2);
        for kept in finished.kept.values_mut() {
            kept.since = long_ago;
        }
        // Only a Master that says when it has it is waited for.
        assert_eq!(finished.events(), vec![complete("new master", "one")]);
    }

    #[test]
    fn a_full_store_drops_the_oldest() {
        let mut finished = Finished::default();
        for id in 0..=MAX_KEPT {
            finished.insert(complete(&id.to_string(), ""));
        }
        assert_eq!(finished.events().len(), MAX_KEPT);
        assert!(!finished.kept.contains_key("0"));
    }
}
