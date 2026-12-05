//! Compilation units (Phase 4b): the Master sends a unit to a Worker over
//! its job channel and hands the result back to whoever asked.
//!
//! Units are not stored in the job database: they are short, many, and the
//! client waits for them. Requests come from this machine only, over a Unix
//! socket in the data directory that only this user can open.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result};
use fusion_network::protocol;
use fusion_proto::v1::{
    CompileSupport, JobCancel, JobFailureKind, JobSubmit, MasterJobCommand, UnitRequest,
    UnitResult,
    build_service_server::{BuildService, BuildServiceServer},
    master_job_command::Command,
    worker_job_event::Event,
};
use tokio::sync::oneshot;
use tonic::{Request, Response, Status};

use crate::{jobs::ConnectedWorkers, open_database};

/// Where the Master keeps compiler packages.
pub fn toolchain_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("toolchains")
}

/// The socket for compilation requests from this machine.
pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join("build.sock")
}

/// Extra time for a Worker to download a compiler package the first time.
const DOWNLOAD_ALLOWANCE: Duration = Duration::from_secs(120);
const MAX_UNIT_TIMEOUT_SECS: u64 = 3600;

#[derive(Clone, Debug)]
struct NodeFeatures {
    protocol: u32,
    compile: CompileSupport,
}

/// A unit sent to a Worker and waiting for its result.
struct PendingUnit {
    node_id: String,
    /// The job channel it was sent over: only that channel closing loses it.
    session: String,
    done: oneshot::Sender<UnitResult>,
}

type Pending = HashMap<String, PendingUnit>;

/// Units in flight and what each connected node can do.
#[derive(Default)]
pub struct UnitHub {
    pending: Mutex<Pending>,
    features: Mutex<HashMap<String, NodeFeatures>>,
}

impl UnitHub {
    /// Called when a node registers: its negotiated protocol and whether it
    /// accepts units.
    pub fn set_node(&self, node_id: &str, protocol: u32, compile: Option<CompileSupport>) {
        let compile = compile.unwrap_or_else(|| CompileSupport {
            available: false,
            unavailable_reason: "this Worker runs a Fusion version without compilation units"
                .to_owned(),
            arch: String::new(),
        });
        self.features
            .lock()
            .expect("features lock")
            .insert(node_id.to_owned(), NodeFeatures { protocol, compile });
    }

    /// Handles a job event if it belongs to a unit. Returns whether it did.
    pub fn take_event(&self, node_id: &str, event: &Event) -> bool {
        let job_id = match event {
            Event::Accept(e) => &e.job_id,
            Event::Start(e) => &e.job_id,
            Event::Progress(e) => &e.job_id,
            Event::Complete(e) => &e.job_id,
            Event::Failed(e) => &e.job_id,
        };
        let mut pending = self.pending.lock().expect("pending lock");
        let Some(unit) = pending.get(job_id) else {
            return false;
        };
        if unit.node_id != node_id {
            // Only the Worker the unit was sent to can answer it.
            return true;
        }
        let result = match event {
            Event::Accept(accept) if !accept.accepted => Some(error_result(
                node_id,
                format!("the Worker refused the unit: {}", accept.reason),
            )),
            Event::Complete(complete) => Some(UnitResult {
                node_id: node_id.to_owned(),
                error: String::new(),
                exit_code: complete.exit_code,
                object_zstd: complete.object_zstd.clone(),
                diagnostics: complete.diagnostics.clone(),
                run_millis: complete.run_millis,
            }),
            // The compiler's own verdict: an error in the code.
            Event::Failed(failed) if failed.kind == JobFailureKind::NonzeroExit as i32 => {
                Some(UnitResult {
                    node_id: node_id.to_owned(),
                    error: String::new(),
                    exit_code: failed.exit_code.unwrap_or(1),
                    object_zstd: Vec::new(),
                    diagnostics: failed.diagnostics.clone(),
                    run_millis: 0,
                })
            }
            Event::Failed(failed) => Some(UnitResult {
                diagnostics: failed.diagnostics.clone(),
                ..error_result(node_id, failed.message.clone())
            }),
            _ => None,
        };
        if let Some(result) = result {
            if let Some(unit) = pending.remove(job_id) {
                let _ = unit.done.send(result);
            }
        }
        true
    }

    /// A job channel closed: the units sent over it will not come back.
    /// Units sent over a newer channel of the same node (it reconnected
    /// before the old one finished closing) are not affected.
    pub fn session_closed(&self, node_id: &str, session: &str) {
        let mut pending = self.pending.lock().expect("pending lock");
        let lost: Vec<String> = pending
            .iter()
            .filter(|(_, unit)| unit.node_id == node_id && unit.session == session)
            .map(|(job_id, _)| job_id.clone())
            .collect();
        for job_id in lost {
            if let Some(unit) = pending.remove(&job_id) {
                let _ = unit
                    .done
                    .send(error_result(node_id, "the Worker disconnected".to_owned()));
            }
        }
    }

    fn features(&self, node_id: &str) -> Option<NodeFeatures> {
        self.features
            .lock()
            .expect("features lock")
            .get(node_id)
            .cloned()
    }
}

fn error_result(node_id: &str, error: String) -> UnitResult {
    UnitResult {
        node_id: node_id.to_owned(),
        error,
        exit_code: -1,
        ..UnitResult::default()
    }
}

#[derive(Clone)]
pub struct BuildApi {
    pub data_dir: PathBuf,
    pub workers: ConnectedWorkers,
    pub hub: Arc<UnitHub>,
}

impl BuildApi {
    async fn compile(&self, request: UnitRequest) -> Result<UnitResult, String> {
        let unit = request.unit.ok_or("the request has no unit")?;
        let (node_id, node_name) = {
            let connection = open_database(&self.data_dir).map_err(|e| format!("{e:#}"))?;
            let (node_id, node_name) = crate::jobs::resolve_node(&connection, &request.node)
                .map_err(|e| format!("{e:#}"))?;
            if crate::is_revoked(&connection, &node_id).map_err(|e| format!("{e:#}"))? {
                return Err(format!("{node_name} has been revoked"));
            }
            (node_id, node_name)
        };
        let features = self
            .hub
            .features(&node_id)
            .ok_or_else(|| format!("{node_name} has not connected since the Master started"))?;
        if features.protocol < protocol::COMPILE_UNITS {
            return Err(format!(
                "{node_name} runs an older Fusion (protocol {}) without compilation units",
                features.protocol
            ));
        }
        if !features.compile.available {
            return Err(format!(
                "{node_name} does not accept compilation units: {}",
                features.compile.unavailable_reason
            ));
        }
        let package = toolchain_dir(&self.data_dir).join(format!("{}.ftc", unit.toolchain_id));
        if unit.toolchain_id.len() != 64 || !package.is_file() {
            return Err("unknown compiler package (run fusion toolchain pack first)".to_owned());
        }
        let (session, sender) = self
            .workers
            .sender(&node_id)
            .ok_or_else(|| format!("{node_name} is not connected"))?;

        let timeout_secs = request.timeout_secs.clamp(1, MAX_UNIT_TIMEOUT_SECS);
        let job_id = uuid::Uuid::new_v4().to_string();
        let (done, result) = oneshot::channel();
        self.hub.pending.lock().expect("pending lock").insert(
            job_id.clone(),
            PendingUnit {
                node_id: node_id.clone(),
                session,
                done,
            },
        );
        // If nobody waits any more (the client went away, or the wait timed
        // out), forget the unit and tell the Worker to stop it.
        let _guard = PendingGuard {
            hub: &self.hub,
            job_id: job_id.clone(),
            sender: sender.clone(),
        };
        let command = MasterJobCommand {
            command: Some(Command::Submit(JobSubmit {
                job_id: job_id.clone(),
                job_type: "compile_unit".to_owned(),
                timeout_secs,
                compile: Some(unit),
                ..JobSubmit::default()
            })),
        };
        if sender.send(Ok(command)).await.is_err() {
            return Err(format!("{node_name} disconnected"));
        }
        let wait = Duration::from_secs(timeout_secs) + DOWNLOAD_ALLOWANCE;
        match tokio::time::timeout(wait, result).await {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(_)) => Err(format!("{node_name} did not answer")),
            // The guard cancels it on the Worker.
            Err(_) => Err(format!("{node_name} took longer than {} s", wait.as_secs())),
        }
    }
}

/// Removes a unit nobody waits for any more and cancels it on its Worker.
/// Runs when the request ends in any way, including the client leaving
/// (the request future is dropped); after a result it finds nothing to do.
struct PendingGuard<'a> {
    hub: &'a UnitHub,
    job_id: String,
    sender: crate::jobs::CommandSender,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        let removed = self
            .hub
            .pending
            .lock()
            .map(|mut pending| pending.remove(&self.job_id).is_some())
            .unwrap_or(false);
        if removed {
            // Best effort: no waiting in drop. If the channel is full or
            // closed, the Worker's own timeout ends the unit.
            let _ = self.sender.try_send(Ok(MasterJobCommand {
                command: Some(Command::Cancel(JobCancel {
                    job_id: std::mem::take(&mut self.job_id),
                    reason: "nobody waits for this unit any more".to_owned(),
                })),
            }));
        }
    }
}

#[tonic::async_trait]
impl BuildService for BuildApi {
    async fn compile_unit(
        &self,
        request: Request<UnitRequest>,
    ) -> Result<Response<UnitResult>, Status> {
        let request = request.into_inner();
        let node = request.node.clone();
        // Fusion's own failures travel in the result, so the client can
        // tell them from the compiler's verdict and compile locally.
        Ok(Response::new(match self.compile(request).await {
            Ok(result) => result,
            Err(error) => error_result(&node, error),
        }))
    }
}

/// Serves compilation requests on the Unix socket until the Master stops.
/// If the socket cannot be created the Master keeps running without it.
pub async fn serve(api: BuildApi) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let path = socket_path(&api.data_dir);
    // A socket left by a Master that did not stop cleanly.
    let _ = std::fs::remove_file(&path);
    let listener = match tokio::net::UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!(
                "WARNING: compilation requests are disabled: cannot create {}: {error}",
                path.display()
            );
            return std::future::pending().await;
        }
    };
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("restricting {}", path.display()))?;
    tonic::transport::Server::builder()
        .add_service(
            BuildServiceServer::new(api)
                .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
                .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES),
        )
        .serve_with_incoming(tokio_stream::wrappers::UnixListenerStream::new(listener))
        .await
        .context("compilation request service")
}

// ------------------------------------------------------------ command line

/// `fusion toolchain pack [compiler]`: packs a compiler into the Master's
/// store (once per compiler version).
pub fn pack_command(data_dir: &Path, compiler: &std::ffi::OsStr) -> Result<()> {
    use fusion_build::toolchain;
    let path = fusion_build::compiler::resolve(compiler)?;
    println!("Packing {}…", path.display());
    let package = toolchain::pack(&path)?;
    toolchain::store(&package, &toolchain_dir(data_dir))?;
    println!(
        "Compiler package {}: GCC {} for {}, {} files, {:.1} MB ({:.1} MB compressed).",
        package.id,
        package.manifest.version,
        package.manifest.arch,
        package.files,
        package.uncompressed_bytes as f64 / 1e6,
        package.compressed.len() as f64 / 1e6
    );
    Ok(())
}

/// `fusion toolchain list`.
pub fn list_command(data_dir: &Path) -> Result<()> {
    let stored = fusion_build::toolchain::list_stored(&toolchain_dir(data_dir))?;
    if stored.is_empty() {
        println!("No compiler packages. Create one with: fusion toolchain pack gcc");
    }
    for (id, manifest) in stored {
        println!(
            "{id}  GCC {}  {}  {}",
            manifest.version, manifest.arch, manifest.driver
        );
    }
    Ok(())
}

async fn connect(
    data_dir: &Path,
) -> Result<fusion_proto::v1::build_service_client::BuildServiceClient<tonic::transport::Channel>> {
    let path = socket_path(data_dir);
    let channel = tonic::transport::Endpoint::try_from("http://fusion-master.local")?
        .connect_with_connector(tower::service_fn(move |_: tonic::transport::Uri| {
            let path = path.clone();
            async move {
                Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(
                    tokio::net::UnixStream::connect(path).await?,
                ))
            }
        }))
        .await
        .context("connecting to the Master (is `fusion master start` running?)")?;
    Ok(
        fusion_proto::v1::build_service_client::BuildServiceClient::new(channel)
            .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
            .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES),
    )
}

/// `fusion unit compile --node N -- gcc … -c foo.c -o foo.o`: compiles one
/// unit on a given Worker and writes the object here. With `check`, also
/// compiles the same unit locally and compares both objects byte by byte.
/// Returns the exit code to use.
pub async fn compile_command(
    data_dir: &Path,
    node: &str,
    check: bool,
    timeout_secs: u64,
    call: &[std::ffi::OsString],
) -> Result<i32> {
    use std::io::Write;

    use fusion_build::{compiler, remote, toolchain};
    use fusion_proto::v1::CompileUnit;

    let (name, rest) = call
        .split_first()
        .context("missing compiler: fusion unit compile --node N -- gcc -c foo.c -o foo.o")?;
    let compiler_path = compiler::resolve(name)?;
    let unit = fusion_build::invocation::classify(rest).map_err(|reason| {
        anyhow::anyhow!("not a single compilation to an object file ({reason:?})")
    })?;
    if let Some(reason) = remote::local_only_reason(&unit) {
        anyhow::bail!("this unit must be compiled locally: {reason}");
    }
    let store = toolchain_dir(data_dir);
    let identity = compiler::identity_uncached(&std::fs::canonicalize(&compiler_path)?)?;
    let toolchain_id = match toolchain::find_by_identity(&store, &identity)? {
        Some(id) => id,
        None => {
            eprintln!(
                "Packing {} (once per compiler version)…",
                compiler_path.display()
            );
            let package = toolchain::pack(&compiler_path)?;
            toolchain::store(&package, &store)?;
            package.id
        }
    };
    let preprocessed = std::process::Command::new(&compiler_path)
        .args(remote::preprocess_args(&unit))
        .stdin(std::process::Stdio::null())
        .output()
        .context("preprocessing")?;
    if !preprocessed.status.success() {
        let _ = std::io::stderr().write_all(&preprocessed.stderr);
        return Ok(preprocessed.status.code().unwrap_or(1));
    }
    let source = preprocessed.stdout;
    let cxx = remote::is_cxx(&unit);
    let args = remote::remote_args(&unit);
    let request = UnitRequest {
        node: node.to_owned(),
        unit: Some(CompileUnit {
            toolchain_id,
            args: args.clone(),
            cxx,
            source_zstd: zstd::encode_all(&source[..], 3)?,
            source_size: source.len() as u64,
        }),
        timeout_secs,
    };
    let started = std::time::Instant::now();
    let result = connect(data_dir)
        .await?
        .compile_unit(request)
        .await
        .context("asking the Master")?
        .into_inner();
    let _ = std::io::stderr().write_all(&result.diagnostics);
    if !result.error.is_empty() {
        anyhow::bail!("could not compile on {node}: {}", result.error);
    }
    if result.exit_code != 0 {
        // As GCC does: no old object file left behind to look current.
        let _ = std::fs::remove_file(&unit.output);
        return Ok(result.exit_code);
    }
    let object = zstd::decode_all(&result.object_zstd[..]).context("reading the object file")?;
    fusion_build::cache::write_atomically(&unit.output, &object, None)?;
    eprintln!(
        "Compiled on {node}: {} ms in the compiler, {} ms in total.",
        result.run_millis,
        started.elapsed().as_millis()
    );
    if check {
        let work = tempfile::tempdir()?;
        std::fs::write(work.path().join(remote::input_name(cxx)), &source)?;
        let work_text = work
            .path()
            .to_str()
            .context("temporary path is not UTF-8")?;
        let local = std::process::Command::new(&compiler_path)
            .args(remote::compile_args(&args, cxx, work_text))
            .output()
            .context("compiling locally")?;
        anyhow::ensure!(
            local.status.success(),
            "the local compilation failed: {}",
            String::from_utf8_lossy(&local.stderr)
        );
        let local_object = std::fs::read(work.path().join(remote::OUTPUT_NAME))?;
        if local_object == object {
            eprintln!(
                "Identical to a local compilation of the same unit ({} bytes).",
                object.len()
            );
        } else {
            eprintln!("DIFFERENT from a local compilation of the same unit.");
            return Ok(1);
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fusion_proto::v1::{JobAccept, JobComplete, JobFailed};

    fn hub_with(job_id: &str, node: &str) -> (UnitHub, oneshot::Receiver<UnitResult>) {
        let hub = UnitHub::default();
        let (tx, rx) = oneshot::channel();
        hub.pending.lock().expect("lock").insert(
            job_id.to_owned(),
            PendingUnit {
                node_id: node.to_owned(),
                session: "s1".to_owned(),
                done: tx,
            },
        );
        (hub, rx)
    }

    #[test]
    fn results_reach_the_waiting_request_only_from_the_right_worker() {
        let (hub, mut rx) = hub_with("j1", "n1");
        let complete = Event::Complete(JobComplete {
            job_id: "j1".to_owned(),
            object_zstd: vec![1, 2, 3],
            diagnostics: b"warning".to_vec(),
            run_millis: 42,
            ..JobComplete::default()
        });
        // Another node cannot answer someone else's unit.
        assert!(hub.take_event("n2", &complete));
        assert!(rx.try_recv().is_err());
        assert!(hub.take_event("n1", &complete));
        let result = rx.try_recv().expect("result");
        assert_eq!(result.object_zstd, vec![1, 2, 3]);
        assert_eq!(result.run_millis, 42);
        assert!(result.error.is_empty());
        // Ordinary jobs are not units.
        assert!(!hub.take_event("n1", &complete));
    }

    #[test]
    fn compiler_errors_and_fusion_errors_are_told_apart() {
        let (hub, mut rx) = hub_with("j1", "n1");
        hub.take_event(
            "n1",
            &Event::Failed(JobFailed {
                job_id: "j1".to_owned(),
                kind: JobFailureKind::NonzeroExit as i32,
                exit_code: Some(1),
                diagnostics: b"error: expected ';'".to_vec(),
                ..JobFailed::default()
            }),
        );
        let result = rx.try_recv().expect("result");
        assert!(result.error.is_empty());
        assert_eq!(result.exit_code, 1);

        let (hub, mut rx) = hub_with("j2", "n1");
        hub.take_event(
            "n1",
            &Event::Accept(JobAccept {
                job_id: "j2".to_owned(),
                accepted: false,
                reason: "no sandbox".to_owned(),
            }),
        );
        assert!(rx.try_recv().expect("result").error.contains("no sandbox"));

        // A closing old channel does not take the units of the new one.
        let (hub, mut rx) = hub_with("j3", "n1");
        hub.session_closed("n1", "s0-old");
        assert!(rx.try_recv().is_err());
        hub.session_closed("n1", "s1");
        assert!(
            rx.try_recv()
                .expect("result")
                .error
                .contains("disconnected")
        );
    }
}
