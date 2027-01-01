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
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use fusion_network::protocol;
use fusion_proto::v1::{
    CapacityReply, CapacityRequest, CompileSupport, JobCancel, JobFailureKind, JobSubmit,
    JobSupport, MasterJobCommand, PlaceMessage, PlaceReply, ToolchainPresence, ToolchainRequest,
    ToolchainUpload, UnitRequest, UnitResult,
    build_service_server::{BuildService, BuildServiceServer},
    master_job_command::Command,
    place_message,
    remote_build_service_server::{RemoteBuildService, RemoteBuildServiceServer},
    worker_job_event::Event,
};
use tokio::sync::oneshot;
use tonic::{Request, Response, Status, Streaming};

use crate::{
    jobs::ConnectedWorkers,
    open_database,
    placement::{Client, Planner},
};

/// Where the Master keeps compiler packages.
pub fn toolchain_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("toolchains")
}

/// Compiler packages sent by other nodes for their builds: apart from
/// this machine's own, so they are never taken for a local compiler.
pub fn received_toolchain_dir(data_dir: &Path) -> PathBuf {
    toolchain_dir(data_dir).join("received")
}

/// Where the package `id` is stored, this machine's or a received one.
pub fn stored_package(data_dir: &Path, id: &str) -> Option<PathBuf> {
    if !fusion_build::toolchain::is_package_id(id) {
        return None;
    }
    [toolchain_dir(data_dir), received_toolchain_dir(data_dir)]
        .into_iter()
        .map(|dir| dir.join(format!("{id}.ftc")))
        .find(|path| path.is_file())
}

/// The socket for compilation requests from this machine.
pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join("build.sock")
}

/// Extra time for a Worker to download a compiler package the first time.
pub(crate) const DOWNLOAD_ALLOWANCE: Duration = Duration::from_secs(120);
const MAX_UNIT_TIMEOUT_SECS: u64 = 3600;

#[derive(Clone, Debug)]
pub(crate) struct NodeFeatures {
    pub(crate) protocol: u32,
    pub(crate) compile: CompileSupport,
    /// Phase 5: its job types and budget (`None` from older Workers).
    pub(crate) jobs: Option<JobSupport>,
    /// Aplicaciones: its menu as its owner shares it, from its heartbeats
    /// (`None` until one brings it: older Workers never do).
    pub(crate) apps: Option<fusion_proto::v1::AppList>,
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
    /// Seconds each node took to compile the calibration unit, per
    /// compiler package: (node, package) → fastest time seen.
    calibrations: Mutex<HashMap<(String, String), f64>>,
    /// What each node that launches builds asked this Master to keep: its
    /// next units come compressed against it (protocol 5).
    received: Mutex<HashMap<String, Arc<fusion_build::delta::Bases>>>,
    /// What each Worker kept of the units sent to it, per session (a new
    /// session is a Worker that starts with nothing kept).
    sending: Mutex<HashMap<String, (String, Arc<fusion_build::delta::Sender>)>>,
    /// How fast the units of each node that launches builds reach this
    /// Master: told to it, to decide whether compressing them pays.
    links: Mutex<HashMap<String, Arc<Mutex<fusion_build::delta::Throughput>>>>,
    /// Nodes that take no new units now, and why (drained or paused, Phase
    /// 5c), as the job dispatcher reads them every half second.
    held: Mutex<HashMap<String, String>>,
    /// Nodes caught returning a wrong object: no units until their owner
    /// lets them back (`nodes.wrong_objects` in the database).
    wrong: Mutex<std::collections::HashSet<String>>,
    /// Held while `wrong` is read from the database or written to it, so an
    /// older reading never undoes a node just left out.
    wrong_order: Mutex<()>,
    /// Phase 6 dashboard: units each Worker answered since the Master
    /// started (kept in memory only).
    units: Mutex<HashMap<String, UnitCounts>>,
    /// Phase 6 dashboard: what all of Fusion uses on each Worker, from its
    /// last heartbeat that said it.
    usage: Mutex<HashMap<String, FusionUsage>>,
    /// Phase 6 dashboard: units each node that launches builds asked for
    /// since the Master started ("" is the Master's own machine).
    launches: Mutex<HashMap<String, LaunchCounts>>,
    /// Phase 6 dashboard: a budget asked for each Worker, sent with its
    /// next commands (only the latest counts).
    budget_requests: Mutex<HashMap<String, fusion_proto::v1::JobBudget>>,
    /// S2 and D4: files offered to one Worker outside its jobs (node, sha256).
    offered: Mutex<std::collections::HashSet<(String, String)>>,
    /// S2: the last copy each Worker said it kept.
    backups_kept: Mutex<HashMap<String, String>>,
    /// D4: updates a Worker refused or could not apply: sha256 and why.
    updates_failed: Mutex<HashMap<String, (String, String)>>,
    /// Diagnosis: an application asked to be watched on each Worker (empty:
    /// no more), and what it last said of it, with the request it answers.
    observe_requests: Mutex<HashMap<String, fusion_proto::v1::Observe>>,
    app_requests: Mutex<HashMap<String, Vec<fusion_proto::v1::SetApp>>>,
    observed: Mutex<HashMap<String, (u64, Option<fusion_proto::v1::Observed>)>>,
}

/// The units one node that launches builds asked this Master to place.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct LaunchCounts {
    pub asked: u64,
    /// Answered from the Master's shared cache.
    pub from_cache: u64,
}

/// What Fusion itself (the Worker, its jobs and units) uses on a machine.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct FusionUsage {
    pub memory_bytes: Option<u64>,
    pub cpu_millicores: Option<u32>,
    /// When the Master heard it.
    pub ms: i64,
}

/// How the units sent to one Worker ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub struct UnitCounts {
    /// Compiled.
    pub ok: u64,
    /// The compiler rejected the code (the Worker did its job).
    pub code_errors: u64,
    /// The Worker could not compile it (refused, failed, gone, too slow).
    pub failed: u64,
    /// Compiling time of the compiled ones.
    pub run_millis: u64,
}

impl UnitHub {
    fn received(&self, node_id: &str) -> Arc<fusion_build::delta::Bases> {
        Arc::clone(
            self.received
                .lock()
                .expect("received lock")
                .entry(node_id.to_owned())
                .or_default(),
        )
    }

    fn link(&self, node_id: &str) -> Arc<Mutex<fusion_build::delta::Throughput>> {
        Arc::clone(
            self.links
                .lock()
                .expect("links lock")
                .entry(node_id.to_owned())
                .or_default(),
        )
    }

    fn sending(&self, node_id: &str, session: &str) -> Arc<fusion_build::delta::Sender> {
        let mut sending = self.sending.lock().expect("sending lock");
        let entry = sending
            .entry(node_id.to_owned())
            .or_insert_with(|| (session.to_owned(), Arc::default()));
        if entry.0 != session {
            *entry = (session.to_owned(), Arc::default());
        }
        Arc::clone(&entry.1)
    }

    /// Called when a node registers: its negotiated protocol, whether it
    /// accepts units and the jobs it runs.
    pub fn set_node(
        &self,
        node_id: &str,
        protocol: u32,
        compile: Option<CompileSupport>,
        jobs: Option<JobSupport>,
    ) {
        let compile = compile.unwrap_or_else(|| CompileSupport {
            available: false,
            unavailable_reason: fusion_i18n::t!(
                "this Worker runs a Fusion version without compilation units",
                "este Worker usa una versión de Fusion sin unidades de compilación"
            ),
            ..CompileSupport::default()
        });
        self.features.lock().expect("features lock").insert(
            node_id.to_owned(),
            NodeFeatures {
                protocol,
                compile,
                jobs,
                apps: None,
            },
        );
    }

    /// Aplicaciones: what a heartbeat brought, already checked.
    pub(crate) fn set_apps(&self, node_id: &str, apps: fusion_proto::v1::AppList) {
        if let Some(features) = self
            .features
            .lock()
            .expect("features lock")
            .get_mut(node_id)
        {
            features.apps = Some(apps);
        }
    }

    /// A Worker's budget for jobs now (heartbeat): the Master places jobs
    /// within it from now on.
    pub fn set_job_budget(&self, node_id: &str, cpu_millicores: u32, memory_max_bytes: u64) {
        if let Some(jobs) = self
            .features
            .lock()
            .expect("features lock")
            .get_mut(node_id)
            .and_then(|features| features.jobs.as_mut())
        {
            jobs.cpu_millicores = cpu_millicores;
            jobs.memory_max_bytes = memory_max_bytes;
        }
    }

    /// Phase 5: the units it compiles at once now (from its heartbeat).
    pub fn set_unit_slots(&self, node_id: &str, slots: u32) {
        if let Some(features) = self
            .features
            .lock()
            .expect("features lock")
            .get_mut(node_id)
        {
            features.compile.slots = slots;
        }
    }

    /// Lets `node_id` download `sha256` from the store (S2, D4).
    pub(crate) fn offer(&self, node_id: &str, sha256: &str) {
        self.offered
            .lock()
            .expect("offered lock")
            .insert((node_id.to_owned(), sha256.to_owned()));
    }

    pub(crate) fn is_offered(&self, node_id: &str, sha256: &str) -> bool {
        self.offered
            .lock()
            .expect("offered lock")
            .contains(&(node_id.to_owned(), sha256.to_owned()))
    }

    pub(crate) fn take_backup_kept(&self, node_id: &str) -> Option<String> {
        self.backups_kept.lock().expect("kept lock").remove(node_id)
    }

    pub(crate) fn take_update_failed(&self, node_id: &str) -> Option<(String, String)> {
        self.updates_failed
            .lock()
            .expect("failed lock")
            .remove(node_id)
    }

    /// Handles a job event if it belongs to a unit, or is an answer to a
    /// copy (S2) or an update (D4). Returns whether it did.
    pub fn take_event(&self, node_id: &str, event: &Event) -> bool {
        let job_id = match event {
            Event::BackupKept(kept) => {
                self.backups_kept
                    .lock()
                    .expect("kept lock")
                    .insert(node_id.to_owned(), kept.sha256.clone());
                return true;
            }
            Event::UpdateFailed(failed) => {
                self.updates_failed.lock().expect("failed lock").insert(
                    node_id.to_owned(),
                    (failed.sha256.clone(), failed.reason.clone()),
                );
                return true;
            }
            Event::Observed(seen) => {
                let mut observed = self.observed.lock().expect("seen lock");
                match observed.get_mut(node_id) {
                    Some((request, last)) if *request == seen.request => *last = Some(seen.clone()),
                    // The end of an earlier one, maybe of another application.
                    _ => {}
                }
                return true;
            }
            Event::Accept(e) => &e.job_id,
            Event::Start(e) => &e.job_id,
            Event::Progress(e) => &e.job_id,
            Event::Complete(e) => &e.job_id,
            Event::Failed(e) => &e.job_id,
            Event::Resume(_) => return false,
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
                from_cache: false,
                tree: complete.tree.clone(),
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
                    from_cache: false,
                    tree: None,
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
                let _ = unit.done.send(error_result(
                    node_id,
                    fusion_i18n::t!("the Worker disconnected", "el Worker se desconectó"),
                ));
            }
        }
        drop(pending);
        // Its next connection may take another path (another Wi-Fi, the
        // cable): measured afresh, so that units stuck in this cut do not
        // keep its builds compiling at home for many builds afterwards.
        self.links.lock().expect("links lock").remove(node_id);
    }

    /// Records a node's time for the calibration unit with a package; the
    /// fastest run counts (slower ones were disturbed by something else).
    pub fn record_calibration(&self, node_id: &str, toolchain_id: &str, seconds: f64) {
        if !seconds.is_finite() || seconds <= 0.0 {
            return;
        }
        let mut calibrations = self.calibrations.lock().expect("calibrations lock");
        let entry = calibrations
            .entry((node_id.to_owned(), toolchain_id.to_owned()))
            .or_insert(seconds);
        *entry = entry.min(seconds);
    }

    /// A node's calibration with a package, if it has one.
    pub fn calibration(&self, node_id: &str, toolchain_id: &str) -> Option<f64> {
        self.calibrations
            .lock()
            .expect("calibrations lock")
            .get(&(node_id.to_owned(), toolchain_id.to_owned()))
            .copied()
    }

    pub(crate) fn set_held(&self, held: HashMap<String, String>) {
        *self.held.lock().expect("held lock") = held;
    }

    /// Why `node_id` takes no new units now, if it does not.
    pub(crate) fn held(&self, node_id: &str) -> Option<String> {
        self.held.lock().expect("held lock").get(node_id).cloned()
    }

    /// Whether `node_id` was caught returning a wrong object.
    pub(crate) fn wrong(&self, node_id: &str) -> bool {
        self.wrong.lock().expect("wrong lock").contains(node_id)
    }

    /// Whether `node_id` takes new units now.
    pub(crate) fn takes_units(&self, node_id: &str) -> bool {
        self.held(node_id).is_none() && !self.wrong(node_id)
    }

    /// Reads again the nodes left out (the job dispatcher, with `held`).
    pub(crate) fn refresh_wrong(&self, connection: &rusqlite::Connection) -> rusqlite::Result<()> {
        let _order = self.wrong_order.lock().expect("wrong order lock");
        let nodes = connection
            .prepare_cached("SELECT node_id FROM nodes WHERE wrong_objects = 1")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        *self.wrong.lock().expect("wrong lock") = nodes;
        Ok(())
    }

    /// Leaves `node_id` out of compiling. Returns whether it was not yet.
    pub(crate) fn leave_out(&self, data_dir: &Path, node_id: &str) -> Result<bool> {
        let _order = self.wrong_order.lock().expect("wrong order lock");
        // In memory first: at once, whatever the database takes.
        self.wrong
            .lock()
            .expect("wrong lock")
            .insert(node_id.to_owned());
        crate::set_wrong_objects(&open_database(data_dir)?, node_id, true)
    }

    /// Counts how a unit sent to `node_id` ended.
    pub(crate) fn record_unit(&self, node_id: &str, outcome: &Result<UnitResult, String>) {
        let mut units = self.units.lock().expect("units lock");
        let counts = units.entry(node_id.to_owned()).or_default();
        match outcome {
            Ok(result) if result.error.is_empty() && result.exit_code == 0 => {
                counts.ok += 1;
                counts.run_millis += result.run_millis;
            }
            Ok(result) if result.error.is_empty() => counts.code_errors += 1,
            _ => counts.failed += 1,
        }
    }

    /// Phase 6: what Fusion uses on a Worker, from its heartbeat.
    /// Phase 5: what its running jobs may still grow by (last heartbeat).
    pub fn set_memory_headroom(&self, node_id: &str, bytes: u64) {
        if let Some(jobs) = self
            .features
            .lock()
            .expect("features lock")
            .get_mut(node_id)
            .and_then(|features| features.jobs.as_mut())
        {
            jobs.jobs_memory_headroom_bytes = bytes;
        }
    }

    pub fn set_fusion_usage(&self, node_id: &str, usage: FusionUsage) {
        self.usage
            .lock()
            .expect("usage lock")
            .insert(node_id.to_owned(), usage);
    }

    pub(crate) fn request_budget(&self, node_id: &str, budget: fusion_proto::v1::JobBudget) {
        self.budget_requests
            .lock()
            .expect("budget lock")
            .insert(node_id.to_owned(), budget);
    }

    pub(crate) fn take_budget_request(&self, node_id: &str) -> Option<fusion_proto::v1::JobBudget> {
        self.budget_requests
            .lock()
            .expect("budget lock")
            .remove(node_id)
    }

    /// What to use for an application there, in the order it was asked.
    pub(crate) fn request_set_app(&self, node_id: &str, asked: fusion_proto::v1::SetApp) {
        let mut requests = self.app_requests.lock().expect("app lock");
        requests.entry(node_id.to_owned()).or_default().push(asked);
    }

    pub(crate) fn take_app_requests(&self, node_id: &str) -> Vec<fusion_proto::v1::SetApp> {
        let mut requests = self.app_requests.lock().expect("app lock");
        requests.remove(node_id).unwrap_or_default()
    }

    /// Watch `app` there (empty: stop), forgetting what was seen before, and
    /// open it if `start`.
    pub(crate) fn request_observe(&self, node_id: &str, app: &str, seconds: u32, start: bool) {
        let mut request = 0;
        if !app.is_empty() {
            let mut observed = self.observed.lock().expect("seen lock");
            let last = observed.get(node_id).map_or(0, |(request, _)| *request);
            // By the clock: neither is it one from before this Master started.
            let now = crate::now_unix_ms().unwrap_or(0);
            request = u64::try_from(now).unwrap_or(0).max(last + 1);
            observed.insert(node_id.to_owned(), (request, None));
        }
        let asked = fusion_proto::v1::Observe {
            app: app.to_owned(),
            seconds,
            start,
            request,
        };
        self.observe_requests
            .lock()
            .expect("observe lock")
            .insert(node_id.to_owned(), asked);
    }

    pub(crate) fn take_observe_request(&self, node_id: &str) -> Option<fusion_proto::v1::Observe> {
        self.observe_requests
            .lock()
            .expect("observe lock")
            .remove(node_id)
    }

    pub(crate) fn observed(&self, node_id: &str) -> Option<fusion_proto::v1::Observed> {
        let observed = self.observed.lock().expect("seen lock");
        observed.get(node_id).and_then(|(_, last)| last.clone())
    }

    pub(crate) fn fusion_usage(&self, node_id: &str) -> Option<FusionUsage> {
        self.usage.lock().expect("usage lock").get(node_id).copied()
    }

    /// A unit asked by `launcher` ("" for this machine), and whether the
    /// shared cache answered it.
    pub(crate) fn record_launch(&self, launcher: &str, from_cache: bool) {
        let mut launches = self.launches.lock().expect("launches lock");
        let counts = launches.entry(launcher.to_owned()).or_default();
        if from_cache {
            counts.from_cache += 1;
        } else {
            counts.asked += 1;
        }
    }

    pub(crate) fn launch_counts(&self) -> HashMap<String, LaunchCounts> {
        self.launches.lock().expect("launches lock").clone()
    }

    /// A node's calibrations: (compiler package, seconds), fastest first.
    pub(crate) fn calibrations_of(&self, node_id: &str) -> Vec<(String, f64)> {
        let mut found: Vec<(String, f64)> = self
            .calibrations
            .lock()
            .expect("calibrations lock")
            .iter()
            .filter(|((node, _), _)| node == node_id)
            .map(|((_, package), seconds)| (package.clone(), *seconds))
            .collect();
        found.sort_by(|a, b| a.1.total_cmp(&b.1));
        found
    }

    pub(crate) fn unit_counts(&self) -> HashMap<String, UnitCounts> {
        self.units.lock().expect("units lock").clone()
    }

    /// Units waiting for their result, per node.
    pub(crate) fn units_in_flight(&self) -> HashMap<String, u64> {
        let mut flight = HashMap::new();
        for unit in self.pending.lock().expect("pending lock").values() {
            *flight.entry(unit.node_id.clone()).or_default() += 1;
        }
        flight
    }

    pub(crate) fn features(&self, node_id: &str) -> Option<NodeFeatures> {
        self.features
            .lock()
            .expect("features lock")
            .get(node_id)
            .cloned()
    }
}

/// A unit as the Master holds it (compressed alone) recompressed against
/// what the receiver kept; returns it and, if it must be kept, its id.
fn pack(
    bases: &fusion_build::delta::Sender,
    slot: &str,
    mut unit: fusion_proto::v1::CompileUnit,
) -> Result<(fusion_proto::v1::CompileUnit, Option<String>), String> {
    let source = fusion_build::delta::decompress(&unit.source_zstd, None, unit.source_size)?;
    let grow = unit
        .tree
        .is_some()
        .then_some(fusion_build::tree::grow as fusion_build::delta::Grow);
    let packed = bases
        .pack_grown(slot, &source, fusion_build::delta::LEVEL, grow)
        .map_err(|error| format!("compressing the unit: {error}"))?;
    if let Some(raw) = &packed.raw {
        unit.source_size = raw.len() as u64;
    }
    unit.source_zstd = packed.data;
    unit.source_base = packed.base;
    unit.keep_as_base = packed.keep.is_some();
    Ok((unit, packed.keep))
}

/// A unit from a node, possibly compressed against one it sent before
/// (kept if it asks): back to a unit compressed alone, as every other
/// part of the Master expects.
fn open_from(
    bases: &fusion_build::delta::Bases,
    mut unit: fusion_proto::v1::CompileUnit,
) -> Result<fusion_proto::v1::CompileUnit, String> {
    if unit.source_base.is_empty() && !unit.keep_as_base {
        return Ok(unit);
    }
    if unit.source_size > MAX_RELAYED_SOURCE {
        return Err(fusion_i18n::t!(
            "the preprocessed unit is too large",
            "la unidad preprocesada es demasiado grande"
        ));
    }
    let source = bases.open(
        &unit.source_zstd,
        unit.source_size,
        &unit.source_base,
        unit.keep_as_base,
    )?;
    unit.source_zstd = zstd::encode_all(&source[..], 1).map_err(|error| error.to_string())?;
    unit.source_base.clear();
    unit.keep_as_base = false;
    Ok(unit)
}

/// Largest unit a node may send (a Worker's own bound).
const MAX_RELAYED_SOURCE: u64 = 512 << 20;

/// Whether `unit` is Fusion's calibration unit (cheap size check first).
fn is_calibration_unit(unit: &fusion_proto::v1::CompileUnit) -> bool {
    use fusion_build::calibration;
    if unit.source_size != calibration::source().len() as u64 {
        return false;
    }
    // Never more than the announced size (a client could send a small
    // stream that expands without end).
    let mut source = Vec::new();
    zstd::stream::read::Decoder::new(&unit.source_zstd[..])
        .and_then(|decoder| {
            use std::io::Read;
            decoder.take(unit.source_size + 1).read_to_end(&mut source)
        })
        .is_ok()
        && calibration::is_calibration(&unit.args, unit.cxx, &source)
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
    pub(crate) async fn compile(&self, request: UnitRequest) -> Result<UnitResult, String> {
        let unit = request.unit.ok_or("the request has no unit")?;
        let (node_id, node_name, revoked) = crate::blocking(|| {
            let connection = open_database(&self.data_dir)?;
            let (node_id, node_name) = crate::jobs::resolve_node(&connection, &request.node)?;
            let revoked = crate::is_revoked(&connection, &node_id)?;
            anyhow::Ok((node_id, node_name, revoked))
        })
        .map_err(|error| format!("{error:#}"))?;
        if revoked {
            return Err(format!("{node_name} has been revoked"));
        }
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
        if stored_package(&self.data_dir, &unit.toolchain_id).is_none() {
            return Err(fusion_i18n::t!(
                "unknown compiler package (run fusion toolchain pack first)",
                "paquete del compilador desconocido (ejecuta antes fusion toolchain pack)"
            ));
        }
        let (session, _) = self
            .workers
            .sender(&node_id)
            .ok_or_else(|| format!("{node_name} is not connected"))?;

        // The calibration unit is an ordinary unit; its time is recorded.
        let calibrating = is_calibration_unit(&unit);
        let timeout_secs = request.timeout_secs.clamp(1, MAX_UNIT_TIMEOUT_SECS);
        // Against what this Worker kept, if it speaks protocol 5: most of a
        // unit is the same headers as the last one. If it lost it (it
        // restarted), once more alone. Not to a Worker on this machine:
        // no network to save, only processor time to spend.
        if features.protocol < protocol::SOURCE_BASES
            || crate::placement::same_machine(&features.compile.machine)
        {
            return self
                .dispatch(&node_id, &node_name, unit, timeout_secs, calibrating)
                .await;
        }
        let bases = self.hub.sending(&node_id, &session);
        // Trees and preprocessed code do not resemble each other.
        let slot = format!("{}:{}:{}", unit.toolchain_id, unit.cxx, unit.tree.is_some());
        let mut retried = false;
        loop {
            let (packed, keep): (fusion_proto::v1::CompileUnit, Option<String>) = {
                let (bases, slot, unit) = (Arc::clone(&bases), slot.clone(), unit.clone());
                tokio::task::spawn_blocking(move || pack(&bases, &slot, unit))
                    .await
                    .map_err(|error| format!("compressing the unit: {error}"))??
            };
            let packed_base = packed.source_base.clone();
            let result = self
                .dispatch(&node_id, &node_name, packed, timeout_secs, calibrating)
                .await?;
            if result.error.contains(fusion_build::delta::UNKNOWN_BASE) && !retried {
                bases.forget(&slot);
                retried = true;
                continue;
            }
            if result.error.is_empty() {
                if let Some(id) = keep {
                    bases.arrived(&slot, &id);
                }
                if !packed_base.is_empty() && bases.first_success() {
                    println!(
                        "{}",
                        fusion_i18n::t!(
                            "Units for {node_name} now go compressed against an earlier unit (most of each is the same headers as the last one).",
                            "Las unidades para {node_name} van ahora comprimidas contra otra anterior (casi todo son las mismas cabeceras que en la última)."
                        )
                    );
                }
            }
            return Ok(result);
        }
    }

    /// Sends one unit to a Worker and waits for its result.
    async fn dispatch(
        &self,
        node_id: &str,
        node_name: &str,
        unit: fusion_proto::v1::CompileUnit,
        timeout_secs: u64,
        calibrating: bool,
    ) -> Result<UnitResult, String> {
        let (session, sender) = self
            .workers
            .sender(node_id)
            .ok_or_else(|| format!("{node_name} is not connected"))?;
        let node_id = node_id.to_owned();
        let toolchain_id = unit.toolchain_id.clone();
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
        let outcome = match tokio::time::timeout(wait, result).await {
            Ok(Ok(result)) => {
                if calibrating && result.error.is_empty() && result.exit_code == 0 {
                    self.hub.record_calibration(
                        &node_id,
                        &toolchain_id,
                        result.run_millis as f64 / 1000.0,
                    );
                }
                Ok(result)
            }
            Ok(Err(_)) => Err(format!("{node_name} did not answer")),
            // The guard cancels it on the Worker.
            Err(_) => Err(format!("{node_name} took longer than {} s", wait.as_secs())),
        };
        self.hub.record_unit(&node_id, &outcome);
        outcome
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
                    reason: fusion_i18n::t!(
                        "nobody waits for this unit any more",
                        "ya nadie espera esta unidad"
                    ),
                    attempt_id: String::new(),
                })),
            }));
        }
    }
}

/// The build socket's service: single units and distributed builds.
struct BuildServer {
    api: BuildApi,
    planner: Arc<Planner>,
}

#[tonic::async_trait]
impl BuildService for BuildServer {
    async fn compile_unit(
        &self,
        request: Request<UnitRequest>,
    ) -> Result<Response<UnitResult>, Status> {
        let request = request.into_inner();
        let node = request.node.clone();
        // Fusion's own failures travel in the result, so the client can
        // tell them from the compiler's verdict and compile locally.
        Ok(Response::new(match self.api.compile(request).await {
            Ok(result) => result,
            Err(error) => error_result(&node, error),
        }))
    }

    async fn capacity(
        &self,
        _request: Request<CapacityRequest>,
    ) -> Result<Response<CapacityReply>, Status> {
        let (slots, workers, trees) = self.planner.helpers(None);
        let here = std::thread::available_parallelism().map_or(1, usize::from);
        Ok(Response::new(CapacityReply {
            slots: slots.saturating_add(u32::try_from(here).unwrap_or(u32::MAX)),
            workers,
            trees,
        }))
    }

    type PlaceStream = tokio_stream::wrappers::ReceiverStream<Result<PlaceReply, Status>>;

    async fn place(
        &self,
        request: Request<Streaming<PlaceMessage>>,
    ) -> Result<Response<Self::PlaceStream>, Status> {
        let mut inbound = request.into_inner();
        let first = inbound
            .message()
            .await?
            .ok_or_else(|| Status::invalid_argument("no unit"))?;
        // Part 5e.3: or asked about before the client preprocesses it.
        let (request, asking) = match first.kind {
            Some(place_message::Kind::Request(request)) => (request, false),
            Some(place_message::Kind::Ask(request)) => (request, true),
            _ => {
                return Err(Status::invalid_argument(fusion_i18n::t!(
                    "the first message must be the unit",
                    "el primer mensaje tiene que ser la unidad"
                )));
            }
        };
        let (out, replies) = tokio::sync::mpsc::channel(2);
        tokio::spawn(Arc::clone(&self.planner).handle(Client::Here, request, asking, inbound, out));
        Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
            replies,
        )))
    }
}

// ------------------------------------------------- builds from other nodes

/// Largest compiler package a node may send (compressed). GCC with its
/// libraries is around 50-100 MB.
const MAX_UPLOAD_BYTES: usize = 1 << 30;
/// Room for packages from other nodes, all together.
const MAX_RECEIVED_BYTES: u64 = 8 << 30;

/// Bytes taken by the received packages.
fn received_bytes(data_dir: &Path) -> u64 {
    std::fs::read_dir(received_toolchain_dir(data_dir))
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.metadata().ok())
                .map(|metadata| metadata.len())
                .sum()
        })
        .unwrap_or(0)
}

/// Creates the table of nodes allowed to launch builds.
pub(crate) fn ensure_schema(connection: &rusqlite::Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS build_permissions (
             node_id TEXT PRIMARY KEY NOT NULL,
             granted_ms INTEGER NOT NULL
         );",
    )
}

/// Whether `node_id` may launch builds through the Master.
pub(crate) fn may_build(
    connection: &rusqlite::Connection,
    node_id: &str,
) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM build_permissions WHERE node_id = ?1)",
        [node_id],
        |row| row.get(0),
    )
}

/// `fusion nodes allow-build <node>` and `deny-build`: lets a paired node
/// launch builds that the Master distributes, or stops it.
pub fn set_build_permission(data_dir: &Path, node: &str, allowed: bool) -> Result<()> {
    let (node_id, node_name, changed) = change_build_permission(data_dir, node, allowed)?;
    if allowed {
        println!(
            "{}",
            fusion_i18n::t!(
                "{node_name} ({node_id}) may launch builds: `fusion build` there uses this Master.",
                "{node_name} ({node_id}) puede lanzar compilaciones: `fusion build` allí usa este Master."
            )
        );
        println!(
            "{}",
            fusion_i18n::t!(
                "Its share runs on that machine; the rest goes to the Workers that accept compilation units. Undo with `fusion nodes deny-build {node_name}`.",
                "Su parte se compila en ese equipo; el resto va a los Workers que aceptan unidades de compilación. Para deshacerlo: `fusion nodes deny-build {node_name}`."
            )
        );
    } else if !changed {
        println!(
            "{}",
            fusion_i18n::t!(
                "{node_name} ({node_id}) was not allowed to launch builds.",
                "{node_name} ({node_id}) no tenía permiso para lanzar builds."
            )
        );
    } else {
        println!(
            "{}",
            fusion_i18n::t!(
                "{node_name} ({node_id}) may no longer launch builds (its units in flight finish).",
                "{node_name} ({node_id}) ya no puede lanzar compilaciones (las unidades en curso terminan)."
            )
        );
    }
    Ok(())
}

/// Grants or takes away a node's leave to launch builds: its ID, its name
/// and whether anything changed.
pub(crate) fn change_build_permission(
    data_dir: &Path,
    node: &str,
    allowed: bool,
) -> Result<(String, String, bool)> {
    let connection = open_database(data_dir)?;
    let (node_id, node_name) = crate::jobs::resolve_node(&connection, node)?;
    if allowed {
        if crate::is_revoked(&connection, &node_id)? {
            anyhow::bail!(
                "{}",
                fusion_i18n::t!(
                    "{node_name} ({node_id}) has been revoked",
                    "{node_name} ({node_id}) está revocado"
                )
            );
        }
        let added = connection.execute(
            "INSERT OR IGNORE INTO build_permissions (node_id, granted_ms) VALUES (?1, ?2)",
            rusqlite::params![node_id, crate::now_unix_ms()?],
        )?;
        Ok((node_id, node_name, added > 0))
    } else {
        let removed = connection.execute(
            "DELETE FROM build_permissions WHERE node_id = ?1",
            [&node_id],
        )?;
        Ok((node_id, node_name, removed > 0))
    }
}

/// Builds launched from other nodes, relayed by their Worker over mTLS.
pub struct RemoteBuildServer {
    data_dir: PathBuf,
    planner: Arc<Planner>,
}

/// The service for the node port.
pub fn remote_service(
    data_dir: PathBuf,
    planner: Arc<Planner>,
) -> RemoteBuildServiceServer<RemoteBuildServer> {
    RemoteBuildServiceServer::new(RemoteBuildServer { data_dir, planner })
        .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
        .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES)
}

impl RemoteBuildServer {
    /// The calling node, if it may launch builds: (id, name).
    fn allowed<T>(&self, request: &Request<T>) -> Result<(String, String), Status> {
        let node_id = crate::peer_node_id(request)?;
        let connection = open_database(&self.data_dir)
            .map_err(|error| Status::internal(format!("opening node database: {error}")))?;
        crate::reject_revoked(&connection, &node_id)?;
        let name = connection
            .query_row(
                "SELECT node_name FROM nodes WHERE node_id = ?1",
                [&node_id],
                |row| row.get::<_, String>(0),
            )
            .map_err(|_| {
                Status::permission_denied(fusion_i18n::t!(
                    "this node is not registered",
                    "este nodo no está registrado"
                ))
            })?;
        let allowed = may_build(&connection, &node_id)
            .map_err(|error| Status::internal(format!("checking build permission: {error}")))?;
        if !allowed {
            return Err(Status::permission_denied(format!(
                "{name} may not launch builds on this Master: run `fusion nodes allow-build \
                 {name}` on the Master to allow it"
            )));
        }
        Ok((node_id, name))
    }
}

#[tonic::async_trait]
impl RemoteBuildService for RemoteBuildServer {
    async fn has_toolchain(
        &self,
        request: Request<ToolchainRequest>,
    ) -> Result<Response<ToolchainPresence>, Status> {
        self.allowed(&request)?;
        let id = request.into_inner().toolchain_id;
        Ok(Response::new(ToolchainPresence {
            stored: stored_package(&self.data_dir, &id).is_some(),
        }))
    }

    async fn upload_toolchain(
        &self,
        request: Request<Streaming<ToolchainUpload>>,
    ) -> Result<Response<ToolchainPresence>, Status> {
        let (_, name) = self.allowed(&request)?;
        let mut chunks = request.into_inner();
        let mut id = String::new();
        let mut data = Vec::new();
        while let Some(chunk) = chunks.message().await? {
            if id.is_empty() {
                id = chunk.toolchain_id;
                if !fusion_build::toolchain::is_package_id(&id) {
                    return Err(Status::invalid_argument(fusion_i18n::t!(
                        "invalid compiler package id",
                        "id de paquete del compilador no válido"
                    )));
                }
            }
            if data.len() + chunk.data.len() > MAX_UPLOAD_BYTES {
                return Err(Status::resource_exhausted(fusion_i18n::t!(
                    "compiler package too large",
                    "paquete del compilador demasiado grande"
                )));
            }
            data.extend_from_slice(&chunk.data);
        }
        if id.is_empty() {
            return Err(Status::invalid_argument("no compiler package"));
        }
        if stored_package(&self.data_dir, &id).is_none() {
            if received_bytes(&self.data_dir) + data.len() as u64 > MAX_RECEIVED_BYTES {
                return Err(Status::resource_exhausted(format!(
                    "no room for more compiler packages from other nodes (8 GB in {}); \
                     delete the ones no longer used there",
                    received_toolchain_dir(&self.data_dir).display()
                )));
            }
            let dir = received_toolchain_dir(&self.data_dir);
            let stored_id = id.clone();
            let manifest = tokio::task::spawn_blocking(move || {
                fusion_build::toolchain::store_received(&data, &stored_id, &dir)
            })
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(|error| Status::invalid_argument(format!("{error:#}")))?;
            println!(
                "{}",
                fusion_i18n::t!(
                    "Received compiler package {} from {name} ({} {} for {}).",
                    "Recibido el paquete del compilador {} de {name} ({} {} para {}).",
                    id.get(..12).unwrap_or(&id),
                    manifest.kind,
                    manifest.version,
                    manifest.arch
                )
            );
        }
        Ok(Response::new(ToolchainPresence { stored: true }))
    }

    async fn capacity(
        &self,
        request: Request<CapacityRequest>,
    ) -> Result<Response<CapacityReply>, Status> {
        let (id, _) = self.allowed(&request)?;
        let (slots, workers, trees) = self.planner.helpers(Some(&id));
        Ok(Response::new(CapacityReply {
            slots,
            workers,
            trees,
        }))
    }

    type PlaceStream = tokio_stream::wrappers::ReceiverStream<Result<PlaceReply, Status>>;

    async fn place(
        &self,
        request: Request<Streaming<PlaceMessage>>,
    ) -> Result<Response<Self::PlaceStream>, Status> {
        let (id, name) = self.allowed(&request)?;
        let mut inbound = request.into_inner();
        // How fast this node's units arrive (only the arrival: opening the
        // unit below may wait for this machine's processors).
        let link = self.planner.api.hub.link(&id);
        link.lock().expect("link lock").arriving(Instant::now());
        let first = inbound.message().await;
        let bandwidth = {
            // The unit is nearly all of the message.
            let bytes = match &first {
                Ok(Some(PlaceMessage {
                    kind: Some(place_message::Kind::Request(request)),
                })) => request
                    .unit
                    .as_ref()
                    .map_or(0, |unit| unit.source_zstd.len()),
                _ => 0,
            };
            let mut link = link.lock().expect("link lock");
            link.arrived(bytes, Instant::now());
            link.bandwidth()
        };
        let first = first?.ok_or_else(|| Status::invalid_argument("no unit"))?;
        let Some(place_message::Kind::Request(mut request)) = first.kind else {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "the first message must be the unit",
                "el primer mensaje tiene que ser la unidad"
            )));
        };
        if stored_package(&self.data_dir, &request.toolchain_id).is_none() {
            return Err(Status::failed_precondition(fusion_i18n::t!(
                "the Master does not have this compiler package",
                "el Master no tiene este paquete del compilador"
            )));
        }
        // Opened (and kept, if asked) before answering: the node takes the
        // answer as the sign that what it asked to keep is here.
        if let Some(unit) = request.unit.take() {
            let bases = self.planner.api.hub.received(&id);
            let unit = tokio::task::spawn_blocking({
                let bases = Arc::clone(&bases);
                move || open_from(&bases, unit)
            })
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(Status::invalid_argument)?;
            request.unit = Some(unit);
            if bases.first_reference() {
                println!(
                    "{}",
                    fusion_i18n::t!(
                        "Units from {name} now arrive compressed against an earlier unit (most of each is the same headers as the last one).",
                        "Las unidades de {name} llegan ahora comprimidas contra otra anterior (casi todo son las mismas cabeceras que en la última)."
                    )
                );
            }
        }
        let (out, replies) = tokio::sync::mpsc::channel(2);
        tokio::spawn(Arc::clone(&self.planner).handle(
            Client::Node { id, name },
            request,
            false,
            inbound,
            out,
        ));
        let mut response = Response::new(tokio_stream::wrappers::ReceiverStream::new(replies));
        if let Some(value) = bandwidth.and_then(|bandwidth| format!("{bandwidth:.0}").parse().ok())
        {
            response
                .metadata_mut()
                .insert(fusion_build::delta::LINK_HEADER, value);
        }
        Ok(response)
    }
}

/// Serves compilation requests on the Unix socket until the Master stops.
/// If the socket cannot be created the Master keeps running without it.
pub async fn serve(api: BuildApi, planner: Arc<Planner>) -> Result<()> {
    let path = socket_path(&api.data_dir);
    // Private from the start; replaces a socket left by a Master that did
    // not stop cleanly.
    let listener = match fusion_build::socket::bind_private(&path) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "WARNING: compilation requests are disabled: cannot create {}: {error}",
                    "AVISO: las peticiones de compilación están desactivadas: no se puede crear {}: {error}",
                    path.display()
                )
            );
            return std::future::pending().await;
        }
    };
    tonic::transport::Server::builder()
        .add_service(
            BuildServiceServer::new(BuildServer { planner, api })
                .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
                .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES),
        )
        .serve_with_incoming(tokio_stream::wrappers::UnixListenerStream::new(listener))
        .await
        .with_context(|| {
            fusion_i18n::t!(
                "compilation request service",
                "servicio de peticiones de compilación"
            )
        })
}

// ------------------------------------------------------------ command line

/// `fusion toolchain pack [compiler]`: packs a compiler into the Master's
/// store (once per compiler version).
pub fn pack_command(data_dir: &Path, compiler: &std::ffi::OsStr) -> Result<()> {
    use fusion_build::toolchain;
    let path = fusion_build::compiler::resolve(compiler)?;
    println!(
        "{}",
        fusion_i18n::t!("Packing {}…", "Empaquetando {}…", path.display())
    );
    let package = toolchain::pack(&path)?;
    toolchain::store(&package, &toolchain_dir(data_dir))?;
    println!(
        "{}",
        fusion_i18n::t!(
            "Compiler package {}: GCC {} for {}, {} files, {:.1} MB ({:.1} MB compressed).",
            "Paquete del compilador {}: GCC {} para {}, {} archivos, {:.1} MB ({:.1} MB comprimido).",
            package.id,
            package.manifest.version,
            package.manifest.arch,
            package.files,
            package.uncompressed_bytes as f64 / 1e6,
            package.compressed.len() as f64 / 1e6
        )
    );
    Ok(())
}

/// `fusion toolchain list`.
pub fn list_command(data_dir: &Path) -> Result<()> {
    let stored = fusion_build::toolchain::list_stored(&toolchain_dir(data_dir))?;
    if stored.is_empty() {
        println!(
            "{}",
            fusion_i18n::t!(
                "No compiler packages. Create one with: fusion toolchain pack gcc",
                "No hay paquetes de compilador. Crea uno con: fusion toolchain pack gcc"
            )
        );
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
    connect_socket(&socket_path(data_dir)).await
}

/// A client of the build socket at `path`.
/// How many units can compile at once for a build of this machine (its
/// processors and the Workers that can take its units), and how many
/// Workers, asked on the build socket; `None` if nobody answers.
pub async fn capacity(socket: &Path) -> Option<fusion_proto::v1::CapacityReply> {
    let ask = async {
        let mut client = connect_socket(socket).await.ok()?;
        let reply = client
            .capacity(fusion_proto::v1::CapacityRequest {})
            .await
            .ok()?
            .into_inner();
        Some(reply)
    };
    tokio::time::timeout(Duration::from_secs(5), ask)
        .await
        .ok()
        .flatten()
}

pub(crate) async fn connect_socket(
    path: &Path,
) -> Result<fusion_proto::v1::build_service_client::BuildServiceClient<tonic::transport::Channel>> {
    let path = path.to_path_buf();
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
        .with_context(|| {
            fusion_i18n::t!(
                "connecting to the Master (is `fusion master start` running?)",
                "conectando con el Master (¿está en marcha `fusion master start`?)"
            )
        })?;
    Ok(
        fusion_proto::v1::build_service_client::BuildServiceClient::new(channel)
            .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
            .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES),
    )
}

/// The stored package of `compiler_path` (packing it the first time) and
/// the compiler's identity.
pub(crate) fn toolchain_for(data_dir: &Path, compiler_path: &Path) -> Result<(String, String)> {
    use fusion_build::{compiler, toolchain};
    let store = toolchain_dir(data_dir);
    let identity = compiler::identity_uncached(&std::fs::canonicalize(compiler_path)?)?;
    let id = match toolchain::find_by_identity(&store, &identity)? {
        Some(id) => id,
        None => {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "Packing {} (once per compiler version)…",
                    "Empaquetando {} (una vez por versión del compilador)…",
                    compiler_path.display()
                )
            );
            let package = toolchain::pack(compiler_path)?;
            toolchain::store(&package, &store)?;
            package.id
        }
    };
    Ok((id, identity))
}

/// `fusion unit calibrate --node N`: times the calibration unit on a Worker
/// (in its sandbox, with this machine's compiler package) and here, and
/// shows how they compare. The Master keeps the Worker's time.
pub async fn calibrate_command(
    data_dir: &Path,
    node: &str,
    compiler: &std::ffi::OsStr,
) -> Result<()> {
    use fusion_build::{cache::Cache, calibration, compiler as cc};
    use fusion_proto::v1::CompileUnit;

    let compiler_path = cc::resolve(compiler)?;
    let (toolchain_id, identity) = toolchain_for(data_dir, &compiler_path)?;
    eprintln!(
        "{}",
        fusion_i18n::t!(
            "Timing the calibration unit here…",
            "Midiendo aquí la unidad de calibración…"
        )
    );
    let here = calibration::local(
        &Cache::open(Cache::default_root()?),
        &compiler_path,
        &identity,
    )?;
    let source = calibration::source();
    let unit = CompileUnit {
        toolchain_id,
        args: calibration::ARGS
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect(),
        cxx: false,
        source_zstd: zstd::encode_all(source.as_bytes(), 3)?,
        source_size: source.len() as u64,
        source_base: String::new(),
        keep_as_base: false,
        tree: None,
    };
    eprintln!(
        "{}",
        fusion_i18n::t!(
            "Timing it on {node} (the first time it also downloads the compiler)…",
            "Midiéndola en {node} (la primera vez también descarga el compilador)…"
        )
    );
    let mut client = connect(data_dir).await?;
    let budget = std::time::Instant::now();
    let mut times = Vec::new();
    for _ in 0..calibration::MAX_RUNS {
        let result = client
            .compile_unit(UnitRequest {
                node: node.to_owned(),
                unit: Some(unit.clone()),
                timeout_secs: 600,
            })
            .await
            .with_context(|| fusion_i18n::t!("asking the Master", "preguntando al Master"))?
            .into_inner();
        anyhow::ensure!(
            result.error.is_empty(),
            "{}",
            fusion_i18n::t!(
                "could not compile on {node}: {}",
                "no se pudo compilar en {node}: {}",
                result.error
            )
        );
        anyhow::ensure!(
            result.exit_code == 0,
            "{}",
            fusion_i18n::t!(
                "the calibration unit failed on {node}: {}",
                "la unidad de calibración falló en {node}: {}",
                String::from_utf8_lossy(&result.diagnostics)
            )
        );
        times.push(Duration::from_millis(result.run_millis));
        // The first run may include unpacking; the budget starts after it.
        if times.len() == 1 {
            continue;
        }
        if calibration::stable(&times) || budget.elapsed() >= calibration::TIME_BUDGET {
            break;
        }
    }
    let there = times.iter().min().expect("one run").as_secs_f64();
    println!(
        "{}",
        fusion_i18n::t!("This machine: {here:.2} s", "Este equipo: {here:.2} s")
    );
    println!("{node}: {there:.2} s");
    let ratio = there / here;
    if ratio >= 1.0 {
        println!(
            "{}",
            fusion_i18n::t!(
                "{node} takes {ratio:.1}× as long as this machine with the same compiler.",
                "{node} tarda {ratio:.1} veces lo que este equipo con el mismo compilador."
            )
        );
    } else {
        println!(
            "{}",
            fusion_i18n::t!(
                "{node} is {:.1}× as fast as this machine with the same compiler.",
                "{node} es {:.1}× tan rápido como este equipo con el mismo compilador.",
                1.0 / ratio
            )
        );
    }
    Ok(())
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

    use fusion_build::{compiler, remote};
    use fusion_proto::v1::CompileUnit;

    let (name, rest) = call.split_first().with_context(|| {
        fusion_i18n::t!(
            "missing compiler: fusion unit compile --node N -- gcc -c foo.c -o foo.o",
            "falta el compilador: fusion unit compile --node N -- gcc -c foo.c -o foo.o"
        )
    })?;
    let compiler_path = compiler::resolve(name)?;
    let unit = fusion_build::invocation::classify(rest).map_err(|reason| {
        anyhow::anyhow!(
            "{}",
            fusion_i18n::t!(
                "not a single compilation to an object file ({reason:?})",
                "no es una sola compilación a un fichero objeto ({reason:?})"
            )
        )
    })?;
    if let Some(reason) = remote::local_only_reason(&unit) {
        anyhow::bail!(
            "{}",
            fusion_i18n::t!(
                "this unit must be compiled locally: {reason}",
                "esta unidad se tiene que compilar en local: {reason}"
            )
        );
    }
    let (toolchain_id, _) = toolchain_for(data_dir, &compiler_path)?;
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
            source_base: String::new(),
            keep_as_base: false,
            tree: None,
        }),
        timeout_secs,
    };
    let started = std::time::Instant::now();
    let result = connect(data_dir)
        .await?
        .compile_unit(request)
        .await
        .with_context(|| fusion_i18n::t!("asking the Master", "preguntando al Master"))?
        .into_inner();
    let _ = std::io::stderr().write_all(&result.diagnostics);
    if !result.error.is_empty() {
        anyhow::bail!(
            "{}",
            fusion_i18n::t!(
                "could not compile on {node}: {}",
                "no se pudo compilar en {node}: {}",
                result.error
            )
        );
    }
    if result.exit_code != 0 {
        // As GCC does: no old object file left behind to look current.
        let _ = std::fs::remove_file(&unit.output);
        return Ok(result.exit_code);
    }
    let object = zstd::decode_all(&result.object_zstd[..])
        .with_context(|| fusion_i18n::t!("reading the object file", "leyendo el archivo objeto"))?;
    fusion_build::cache::write_atomically(&unit.output, &object, None)?;
    eprintln!(
        "{}",
        fusion_i18n::t!(
            "Compiled on {node}: {} ms in the compiler, {} ms in total.",
            "Compilado en {node}: {} ms en el compilador, {} ms en total.",
            result.run_millis,
            started.elapsed().as_millis()
        )
    );
    if check {
        let work = tempfile::tempdir()?;
        std::fs::write(work.path().join(remote::input_name(cxx)), &source)?;
        let work_text = work.path().to_str().with_context(|| {
            fusion_i18n::t!(
                "temporary path is not UTF-8",
                "la ruta temporal no es UTF-8"
            )
        })?;
        let local = std::process::Command::new(&compiler_path)
            .args(remote::compile_args(&args, cxx, work_text))
            .output()
            .context("compiling locally")?;
        anyhow::ensure!(
            local.status.success(),
            "{}",
            fusion_i18n::t!(
                "the local compilation failed: {}",
                "falló la compilación local: {}",
                String::from_utf8_lossy(&local.stderr)
            )
        );
        let local_object = std::fs::read(work.path().join(remote::OUTPUT_NAME))?;
        if local_object == object {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "Identical to a local compilation of the same unit ({} bytes).",
                    "Igual que una compilación local de la misma unidad ({} bytes).",
                    object.len()
                )
            );
        } else {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "DIFFERENT from a local compilation of the same unit.",
                    "DISTINTO de una compilación local de la misma unidad."
                )
            );
            return Ok(1);
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fusion_proto::v1::{JobAccept, JobComplete, JobFailed};

    /// Units stuck in a Wi-Fi cut measured the link as almost dead; after
    /// the node reconnects, its first good sample is the speed (not an
    /// average with the cut that would take many builds to forget).
    #[test]
    fn a_node_that_reconnects_measures_its_link_again() {
        let hub = UnitHub::default();
        let start = std::time::Instant::now();
        let sample = |hub: &UnitHub, node: &str, at: f64, seconds: f64, bytes: usize| {
            let link = hub.link(node);
            let mut link = link.lock().expect("link lock");
            link.arriving(start + Duration::from_secs_f64(at));
            link.arrived(bytes, start + Duration::from_secs_f64(at + seconds));
            link.bandwidth().expect("measured")
        };
        let fast = 1_000_000.0;
        assert_eq!(sample(&hub, "n", 0.0, 1.0, 1_000_000), fast);
        // The cut: two slow samples in a row bring it down to them.
        sample(&hub, "n", 1.0, 20.0, 1_000);
        let cut = sample(&hub, "n", 21.0, 20.0, 1_000);
        assert!(cut < 100.0, "{cut}");
        // Another node going away changes nothing here.
        hub.session_closed("other", "s1");
        assert_eq!(
            hub.link("n").lock().expect("link lock").bandwidth(),
            Some(cut)
        );
        // This one reconnects: no speed until measured again, then the new.
        hub.session_closed("n", "s1");
        assert_eq!(hub.link("n").lock().expect("link lock").bandwidth(), None);
        assert_eq!(sample(&hub, "n", 41.0, 1.0, 1_000_000), fast);
    }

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
    fn calibration_units_are_recognised_and_the_fastest_time_kept() {
        use fusion_build::calibration;
        let source = calibration::source();
        let mut unit = fusion_proto::v1::CompileUnit {
            toolchain_id: "t".repeat(64),
            args: calibration::ARGS.iter().map(|a| (*a).to_owned()).collect(),
            cxx: false,
            source_zstd: zstd::encode_all(source.as_bytes(), 3).expect("zstd"),
            source_size: source.len() as u64,
            source_base: String::new(),
            keep_as_base: false,
            tree: None,
        };
        assert!(is_calibration_unit(&unit));
        unit.args.push("-g".to_owned());
        assert!(!is_calibration_unit(&unit));

        let hub = UnitHub::default();
        assert_eq!(hub.calibration("n1", "t1"), None);
        hub.record_calibration("n1", "t1", 2.0);
        hub.record_calibration("n1", "t1", 1.5);
        hub.record_calibration("n1", "t1", 3.0);
        hub.record_calibration("n1", "t1", f64::NAN);
        assert_eq!(hub.calibration("n1", "t1"), Some(1.5));
        // Per node and per compiler package.
        assert_eq!(hub.calibration("n1", "t2"), None);
        assert_eq!(hub.calibration("n2", "t1"), None);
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
                retry_later: false,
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
