//! Runs authorised jobs as child processes and reports their lifecycle.
//!
//! Each job runs in its own process group so that cancellation, timeouts and
//! losing the Master terminate the whole process tree, not only the direct
//! child. Resource limits (cgroups v2) are added on top of this in Phase 3b.

use std::{
    collections::HashMap,
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use fusion_proto::v1::{
    JobAccept, JobCancel, JobComplete, JobFailed, JobFailureKind, JobProgress, JobStart, JobSubmit,
    MasterJobCommand, OutputStream, WorkerJobEvent, master_job_command::Command,
    worker_job_event::Event,
};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use crate::job_types::JobRegistry;

/// Time a job gets to exit after SIGTERM before the group is killed.
const TERMINATE_GRACE: Duration = Duration::from_secs(5);
const OUTPUT_CHUNK_BYTES: usize = 16 * 1024;
const MAX_CONCURRENT_JOBS: usize = 64;

pub struct Executor {
    registry: Arc<JobRegistry>,
    events: mpsc::Sender<WorkerJobEvent>,
    work_root: PathBuf,
    running: HashMap<String, RunningJob>,
}

struct RunningJob {
    cancel: Option<oneshot::Sender<String>>,
    handle: JoinHandle<()>,
}

impl Executor {
    pub fn new(
        registry: Arc<JobRegistry>,
        events: mpsc::Sender<WorkerJobEvent>,
        work_root: PathBuf,
    ) -> Self {
        Self {
            registry,
            events,
            work_root,
            running: HashMap::new(),
        }
    }

    pub fn running_jobs(&self) -> usize {
        self.running
            .values()
            .filter(|job| !job.handle.is_finished())
            .count()
    }

    pub async fn handle(&mut self, command: MasterJobCommand) {
        self.running.retain(|_, job| !job.handle.is_finished());
        match command.command {
            Some(Command::Submit(submit)) => self.submit(submit).await,
            Some(Command::Cancel(cancel)) => self.cancel(cancel),
            None => {}
        }
    }

    async fn submit(&mut self, submit: JobSubmit) {
        let job_id = submit.job_id.clone();
        let decision = if uuid::Uuid::parse_str(&job_id).is_err() {
            Err("job_id must be a UUID".to_owned())
        } else if self.running.contains_key(&job_id) {
            Err("job is already running on this Worker".to_owned())
        } else if self.running.len() >= MAX_CONCURRENT_JOBS {
            Err(format!(
                "Worker is already running {MAX_CONCURRENT_JOBS} jobs"
            ))
        } else {
            self.registry
                .resolve(&submit.job_type, &submit.args, submit.timeout_secs)
                .map_err(|error| format!("{error:#}"))
        };
        let resolved = match decision {
            Ok(resolved) => resolved,
            Err(reason) => {
                println!("Rejected job {job_id}: {reason}");
                send(
                    &self.events,
                    Event::Accept(JobAccept {
                        job_id,
                        accepted: false,
                        reason,
                    }),
                )
                .await;
                return;
            }
        };
        send(
            &self.events,
            Event::Accept(JobAccept {
                job_id: job_id.clone(),
                accepted: true,
                reason: String::new(),
            }),
        )
        .await;
        println!(
            "Running job {job_id} ({}): {} {:?}",
            submit.job_type,
            resolved.program.display(),
            resolved.args
        );
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let events = self.events.clone();
        let work_dir = self.work_root.join(&job_id);
        let task_job_id = job_id.clone();
        let handle = tokio::spawn(async move {
            let event = run_job(
                &task_job_id,
                &resolved.program,
                &resolved.args,
                Duration::from_secs(resolved.timeout_secs),
                &work_dir,
                cancel_rx,
                &events,
            )
            .await;
            let _ = tokio::fs::remove_dir_all(&work_dir).await;
            match &event {
                Event::Complete(_) => println!("Job {task_job_id} completed."),
                Event::Failed(failed) => {
                    println!("Job {task_job_id} ended: {}", failed.message);
                }
                _ => {}
            }
            send(&events, event).await;
        });
        self.running.insert(
            job_id,
            RunningJob {
                cancel: Some(cancel_tx),
                handle,
            },
        );
    }

    fn cancel(&mut self, cancel: JobCancel) {
        if let Some(job) = self.running.get_mut(&cancel.job_id) {
            if let Some(sender) = job.cancel.take() {
                println!("Cancelling job {}.", cancel.job_id);
                let reason = if cancel.reason.is_empty() {
                    "cancelled by the Master".to_owned()
                } else {
                    cancel.reason
                };
                let _ = sender.send(reason);
            }
        }
    }

    /// Cancels every running job and waits for them to stop. Used when the
    /// Worker shuts down or loses the Master, so no process is orphaned.
    pub async fn shutdown(&mut self, reason: &str) {
        for (_, mut job) in self.running.drain() {
            if let Some(sender) = job.cancel.take() {
                let _ = sender.send(reason.to_owned());
            }
            let abort = job.handle.abort_handle();
            if tokio::time::timeout(TERMINATE_GRACE * 2, &mut job.handle)
                .await
                .is_err()
            {
                abort.abort();
            }
        }
    }
}

impl Drop for Executor {
    fn drop(&mut self) {
        // Aborting drops the task's ProcessGroupGuard, which kills the group.
        for job in self.running.values() {
            job.handle.abort();
        }
    }
}

/// Kills the whole process group when dropped, including on task abort.
struct ProcessGroupGuard(Option<Pid>);

impl ProcessGroupGuard {
    fn signal(&self, signal: Signal) {
        if let Some(pgid) = self.0 {
            let _ = killpg(pgid, signal);
        }
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        self.signal(Signal::SIGKILL);
    }
}

async fn run_job(
    job_id: &str,
    program: &Path,
    args: &[String],
    timeout: Duration,
    work_dir: &Path,
    mut cancel: oneshot::Receiver<String>,
    events: &mpsc::Sender<WorkerJobEvent>,
) -> Event {
    if let Err(error) = tokio::fs::create_dir_all(work_dir).await {
        return failed(
            job_id,
            JobFailureKind::Error,
            format!("creating job directory: {error}"),
            None,
        );
    }
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .current_dir(work_dir)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .env("FUSION_JOB_ID", job_id)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return failed(
                job_id,
                JobFailureKind::Error,
                format!("starting {}: {error}", program.display()),
                None,
            );
        }
    };
    let group = ProcessGroupGuard(
        child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .map(Pid::from_raw),
    );
    send(
        events,
        Event::Start(JobStart {
            job_id: job_id.to_owned(),
            started_unix_ms: now_unix_ms(),
        }),
    )
    .await;

    let mut readers = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        readers.push(tokio::spawn(forward_output(
            job_id.to_owned(),
            OutputStream::Stdout,
            stdout,
            events.clone(),
        )));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(tokio::spawn(forward_output(
            job_id.to_owned(),
            OutputStream::Stderr,
            stderr,
            events.clone(),
        )));
    }

    enum Ending {
        Exited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled(String),
    }
    let ending = tokio::select! {
        status = child.wait() => Ending::Exited(status),
        () = tokio::time::sleep(timeout) => Ending::TimedOut,
        reason = &mut cancel => Ending::Cancelled(
            reason.unwrap_or_else(|_| "Worker is shutting down".to_owned())
        ),
    };
    let ending = match ending {
        Ending::Exited(status) => Ending::Exited(status),
        other => {
            group.signal(Signal::SIGTERM);
            if tokio::time::timeout(TERMINATE_GRACE, child.wait())
                .await
                .is_err()
            {
                group.signal(Signal::SIGKILL);
                let _ = child.wait().await;
            }
            other
        }
    };
    // Remove any processes the job left behind in its group.
    drop(group);
    for reader in readers {
        let abort = reader.abort_handle();
        if tokio::time::timeout(Duration::from_secs(2), reader)
            .await
            .is_err()
        {
            abort.abort();
        }
    }

    match ending {
        Ending::TimedOut => failed(
            job_id,
            JobFailureKind::Timeout,
            format!("timed out after {} s", timeout.as_secs()),
            None,
        ),
        Ending::Cancelled(reason) => failed(job_id, JobFailureKind::Cancelled, reason, None),
        Ending::Exited(Err(error)) => failed(
            job_id,
            JobFailureKind::Error,
            format!("waiting for the job: {error}"),
            None,
        ),
        Ending::Exited(Ok(status)) => match (status.code(), status.signal()) {
            (Some(0), _) => Event::Complete(JobComplete {
                job_id: job_id.to_owned(),
                exit_code: 0,
                finished_unix_ms: now_unix_ms(),
            }),
            (Some(code), _) => failed(
                job_id,
                JobFailureKind::NonzeroExit,
                format!("exited with code {code}"),
                Some(code),
            ),
            (None, Some(signal)) => failed(
                job_id,
                JobFailureKind::Killed,
                format!("killed by signal {signal}"),
                None,
            ),
            (None, None) => failed(
                job_id,
                JobFailureKind::Error,
                "ended without an exit status".to_owned(),
                None,
            ),
        },
    }
}

async fn forward_output(
    job_id: String,
    stream: OutputStream,
    mut reader: impl AsyncRead + Unpin,
    events: mpsc::Sender<WorkerJobEvent>,
) {
    let mut buffer = vec![0_u8; OUTPUT_CHUNK_BYTES];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                send(
                    &events,
                    Event::Progress(JobProgress {
                        job_id: job_id.clone(),
                        stream: stream as i32,
                        data: buffer[..read].to_vec(),
                    }),
                )
                .await;
            }
        }
    }
}

fn failed(job_id: &str, kind: JobFailureKind, message: String, exit_code: Option<i32>) -> Event {
    Event::Failed(JobFailed {
        job_id: job_id.to_owned(),
        kind: kind as i32,
        message,
        exit_code,
        finished_unix_ms: now_unix_ms(),
    })
}

async fn send(events: &mpsc::Sender<WorkerJobEvent>, event: Event) {
    // If the Master is gone the session ends and cancels every job.
    let _ = events.send(WorkerJobEvent { event: Some(event) }).await;
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn collect_until_terminal(
        events: &mut mpsc::Receiver<WorkerJobEvent>,
    ) -> (Vec<Event>, Event) {
        let mut seen = Vec::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .expect("job should report within 20 s")
                .expect("event channel open")
                .event
                .expect("event set");
            match event {
                Event::Complete(_) | Event::Failed(_) => return (seen, event),
                other => seen.push(other),
            }
        }
    }

    fn submit(job_id: &str, job_type: &str, args: &[&str], timeout_secs: u64) -> MasterJobCommand {
        MasterJobCommand {
            command: Some(Command::Submit(JobSubmit {
                job_id: job_id.to_owned(),
                job_type: job_type.to_owned(),
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                timeout_secs,
                limits: None,
            })),
        }
    }

    fn executor(dir: &Path, registry: JobRegistry) -> (Executor, mpsc::Receiver<WorkerJobEvent>) {
        let (tx, rx) = mpsc::channel(64);
        (Executor::new(Arc::new(registry), tx, dir.to_path_buf()), rx)
    }

    #[tokio::test]
    async fn echo_job_streams_output_and_completes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        let job_id = uuid::Uuid::new_v4().to_string();
        executor
            .handle(submit(&job_id, "echo", &["hola", "fusion"], 10))
            .await;

        let (seen, terminal) = collect_until_terminal(&mut events).await;
        assert!(matches!(&seen[0], Event::Accept(accept) if accept.accepted));
        assert!(seen.iter().any(|event| matches!(event, Event::Start(_))));
        let output: Vec<u8> = seen
            .iter()
            .filter_map(|event| match event {
                Event::Progress(progress) => Some(progress.data.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(output, b"hola fusion\n");
        assert!(matches!(terminal, Event::Complete(complete) if complete.exit_code == 0));
    }

    #[tokio::test]
    async fn unregistered_job_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        executor
            .handle(submit(
                &uuid::Uuid::new_v4().to_string(),
                "sh",
                &["-c", "id"],
                10,
            ))
            .await;
        let event = events.recv().await.expect("event").event.expect("set");
        assert!(matches!(event, Event::Accept(accept) if !accept.accepted));
    }

    #[tokio::test]
    async fn timeout_kills_the_job() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut executor, mut events) = executor(dir.path(), JobRegistry::defaults());
        executor
            .handle(submit(
                &uuid::Uuid::new_v4().to_string(),
                "sleep",
                &["30"],
                1,
            ))
            .await;
        let (_, terminal) = collect_until_terminal(&mut events).await;
        assert!(
            matches!(terminal, Event::Failed(failed) if failed.kind == JobFailureKind::Timeout as i32)
        );
    }

    #[tokio::test]
    async fn cancel_terminates_the_whole_process_group() {
        let dir = tempfile::tempdir().expect("tempdir");
        // A shell that starts a grandchild: both must die on cancel.
        let marker = dir.path().join("grandchild-alive");
        let registry = JobRegistry::from_json(&format!(
            r#"{{ "tree": {{ "program": "/bin/sh", "fixed_args": ["-c", "(sleep 3; touch {}) & sleep 30"] }} }}"#,
            marker.display()
        ))
        .expect("registry");
        let (mut executor, mut events) = executor(dir.path(), registry);
        let job_id = uuid::Uuid::new_v4().to_string();
        executor.handle(submit(&job_id, "tree", &[], 60)).await;
        loop {
            let event = events.recv().await.expect("event").event.expect("set");
            if matches!(event, Event::Start(_)) {
                break;
            }
        }
        executor
            .handle(MasterJobCommand {
                command: Some(Command::Cancel(JobCancel {
                    job_id: job_id.clone(),
                    reason: String::new(),
                })),
            })
            .await;
        let (_, terminal) = collect_until_terminal(&mut events).await;
        assert!(
            matches!(terminal, Event::Failed(failed) if failed.kind == JobFailureKind::Cancelled as i32)
        );
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!marker.exists(), "grandchild survived cancellation");
    }

    #[tokio::test]
    async fn nonzero_exit_is_reported_as_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry =
            JobRegistry::from_json(r#"{ "fail": { "program": "/bin/false" } }"#).expect("registry");
        let (mut executor, mut events) = executor(dir.path(), registry);
        executor
            .handle(submit(&uuid::Uuid::new_v4().to_string(), "fail", &[], 10))
            .await;
        let (_, terminal) = collect_until_terminal(&mut events).await;
        assert!(matches!(terminal, Event::Failed(failed) if failed.exit_code == Some(1)));
    }
}
