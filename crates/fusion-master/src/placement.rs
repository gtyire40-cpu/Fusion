//! Distributed builds (Phase 4c): the Master decides where each unit of a
//! build compiles, with the scheduler of `fusion-scheduler`.
//!
//! `fusion cc` (started by `fusion build`) opens a `Place` stream on the
//! build socket for each unit the cache does not have. The Master answers
//! with the result of a compilation on a Worker, or with `CompileHere`,
//! after which the client compiles and reports its time. The stream stays
//! open while the unit is in flight: if the client goes away, the unit is
//! cancelled and its slot freed.
//!
//! The first time a compiler is seen, the Master packs it and calibrates
//! this machine and every Worker that accepts units with it (design 3.4).
//! A Worker that fails a unit is excluded for that unit, which is placed
//! once more and then compiled here. Nothing here can break a build: every
//! problem ends in `CompileHere`, and a client that cannot reach the Master
//! compiles locally.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use fusion_build::{cache::Cache, calibration, toolchain};
use fusion_proto::v1::{
    CompileHere, CompileUnit, LocalDone, PlaceMessage, PlaceReply, PlaceRequest, UnitRequest,
    UnitResult, place_message, place_reply,
};
use fusion_scheduler::{Observation, Scheduler, Ticket, Unit};
use tokio::sync::{OnceCell, mpsc, oneshot};
use tonic::{Status, Streaming};

use crate::{
    build::{BuildApi, toolchain_dir},
    open_database,
};

/// The scheduler's name for the machine of the Master (the one building).
pub const LOCAL: &str = "local";
/// Time allowed to calibrate a Worker (the first unit also downloads the
/// compiler package).
const CALIBRATION_TIMEOUT_SECS: u64 = 300;
/// How long the first unit of a new compiler waits for the Workers'
/// calibrations; slower ones finish in the background and join then.
const FIRST_CALIBRATION_WAIT: Duration = Duration::from_secs(30);
/// A Worker that failed its calibration, or this many units in a row, is
/// left out for [`BENCH_TIME`] and then tried again: every unit would
/// otherwise lose a round trip on it (or calibrate it once more).
const STRIKES: u32 = 3;
const BENCH_TIME: Duration = Duration::from_secs(60);

/// A compiler ready for distributed builds.
#[derive(Clone, Debug)]
struct Setup {
    toolchain_id: String,
    arch: String,
}

/// A compiler's setup, done by the first unit that needs it.
type SetupCell = OnceCell<Result<Setup, String>>;

#[derive(Default)]
struct State {
    /// One scheduler per compiler package: speeds depend on the compiler.
    schedulers: HashMap<String, Scheduler>,
    /// Units waiting for a slot: woken with `true` when the scheduler
    /// hands them out, `false` if their node went away.
    waiters: HashMap<(String, Ticket), oneshot::Sender<bool>>,
    /// Workers being calibrated, per package.
    calibrating: HashSet<(String, String)>,
    /// Slots and display name of each Worker seen.
    workers: HashMap<String, (usize, String)>,
    /// Workers left out until a moment, per package.
    benched: HashMap<(String, String), Instant>,
    /// Units failed in a row by each Worker, per package.
    strikes: HashMap<(String, String), u32>,
}

impl State {
    fn is_benched(&mut self, node: &str, toolchain: &str) -> bool {
        let key = (node.to_owned(), toolchain.to_owned());
        match self.benched.get(&key) {
            Some(until) if Instant::now() < *until => true,
            Some(_) => {
                self.benched.remove(&key);
                false
            }
            None => false,
        }
    }
}

pub struct Planner {
    api: BuildApi,
    clock: Instant,
    state: Mutex<State>,
    /// Per compiler identity: packed and calibrated once.
    setups: Mutex<HashMap<String, Arc<SetupCell>>>,
}

impl Planner {
    pub fn new(api: BuildApi) -> Arc<Self> {
        Arc::new(Self {
            api,
            clock: Instant::now(),
            state: Mutex::new(State::default()),
            setups: Mutex::new(HashMap::new()),
        })
    }

    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    /// Packs the compiler and calibrates the nodes, once per compiler.
    async fn setup(self: &Arc<Self>, compiler: &Path, identity: &str) -> Result<Setup, String> {
        let cell = Arc::clone(
            self.setups
                .lock()
                .expect("setups lock")
                .entry(identity.to_owned())
                .or_default(),
        );
        cell.get_or_init(|| self.prepare(compiler.to_path_buf(), identity.to_owned()))
            .await
            .clone()
    }

    async fn prepare(
        self: &Arc<Self>,
        compiler: PathBuf,
        identity: String,
    ) -> Result<Setup, String> {
        let store = toolchain_dir(&self.api.data_dir);
        let data_dir = self.api.data_dir.clone();
        let (setup, local_seconds) = tokio::task::spawn_blocking(move || -> Result<_> {
            // The client says which compiler; check it is that one.
            let real = std::fs::canonicalize(&compiler)?;
            anyhow::ensure!(
                fusion_build::compiler::identity_uncached(&real)? == identity,
                "the compiler changed while the build started"
            );
            let id = match toolchain::find_by_identity(&store, &identity)? {
                Some(id) => id,
                None => {
                    println!("Packing {} for distributed builds…", real.display());
                    let package = toolchain::pack(&real)?;
                    toolchain::store(&package, &store)?;
                    package.id
                }
            };
            let manifest = toolchain::list_stored(&store)?
                .into_iter()
                .find(|(stored, _)| *stored == id)
                .map(|(_, manifest)| manifest)
                .context("the compiler package disappeared")?;
            let cache = Cache::open(data_dir.join("calibration"));
            let seconds = calibration::local(&cache, &real, &identity)?;
            Ok((
                Setup {
                    toolchain_id: id,
                    arch: manifest.arch,
                },
                seconds,
            ))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("{error:#}"))?;
        println!(
            "Distributed builds with compiler package {}: this machine takes {local_seconds:.2} s \
             for the calibration unit.",
            setup.toolchain_id.get(..12).unwrap_or(&setup.toolchain_id)
        );
        {
            let mut state = self.state.lock().expect("state lock");
            let scheduler = state
                .schedulers
                .entry(setup.toolchain_id.clone())
                .or_insert_with(|| Scheduler::new(calibration::source().len() as u64));
            let slots = std::thread::available_parallelism().map_or(1, usize::from);
            scheduler.add_node(LOCAL, slots, true);
            scheduler.set_speed(LOCAL, local_seconds);
        }
        // Calibrate the Workers there are now before the first unit, so
        // that it can already use them (for a while: a slow one joins when
        // it is done).
        let deadline = tokio::time::Instant::now() + FIRST_CALIBRATION_WAIT;
        for calibration in self.calibrate_new(&setup) {
            let _ = tokio::time::timeout_at(deadline, calibration).await;
        }
        Ok(setup)
    }

    /// Brings the nodes up to date and calibrates the new Workers in the
    /// background; each joins the scheduler when its calibration ends.
    fn calibrate_new(self: &Arc<Self>, setup: &Setup) -> Vec<tokio::task::JoinHandle<()>> {
        let pending = self.sync_nodes(setup);
        pending
            .into_iter()
            .map(|node| {
                let planner = Arc::clone(self);
                let setup = setup.clone();
                tokio::spawn(async move {
                    planner.calibrate(&node, &setup).await;
                    planner.sync_nodes(&setup);
                })
            })
            .collect()
    }

    /// Times the calibration unit on a Worker; the hub records it.
    async fn calibrate(self: &Arc<Self>, node_id: &str, setup: &Setup) {
        let source = calibration::source();
        let unit = CompileUnit {
            toolchain_id: setup.toolchain_id.clone(),
            args: calibration::ARGS
                .iter()
                .map(|arg| (*arg).to_owned())
                .collect(),
            cxx: false,
            source_zstd: zstd::encode_all(source.as_bytes(), 3).unwrap_or_default(),
            source_size: source.len() as u64,
        };
        let name = self.name_of(node_id);
        // Twice: the fastest counts (the first may read from a cold disk).
        for _ in 0..2 {
            let request = UnitRequest {
                node: node_id.to_owned(),
                unit: Some(unit.clone()),
                timeout_secs: CALIBRATION_TIMEOUT_SECS,
            };
            match self.api.compile(request).await {
                Ok(result) if result.error.is_empty() && result.exit_code == 0 => {}
                Ok(result) => {
                    let error = if result.error.is_empty() {
                        String::from_utf8_lossy(&result.diagnostics).into_owned()
                    } else {
                        result.error
                    };
                    eprintln!("Could not calibrate {name}: {}", error.trim());
                    break;
                }
                Err(error) => {
                    eprintln!("Could not calibrate {name}: {error}");
                    break;
                }
            }
        }
        let calibrated = self.api.hub.calibration(node_id, &setup.toolchain_id);
        if let Some(seconds) = calibrated {
            println!("Calibrated {name}: {seconds:.2} s for the calibration unit.");
        }
        let key = (node_id.to_owned(), setup.toolchain_id.clone());
        let mut state = self.state.lock().expect("state lock");
        if calibrated.is_none() {
            state
                .benched
                .insert(key.clone(), Instant::now() + BENCH_TIME);
        }
        state.calibrating.remove(&key);
    }

    /// A Worker compiled a unit: its failures were not in a row.
    fn clear_strikes(&self, node_id: &str, setup: &Setup) {
        self.state
            .lock()
            .expect("state lock")
            .strikes
            .remove(&(node_id.to_owned(), setup.toolchain_id.clone()));
    }

    /// A Worker failed a unit (not the code's fault). After [`STRIKES`] in
    /// a row it is left out for a while. Returns whether it was.
    fn strike(&self, node_id: &str, setup: &Setup) -> bool {
        let key = (node_id.to_owned(), setup.toolchain_id.clone());
        let mut state = self.state.lock().expect("state lock");
        let strikes = state.strikes.entry(key.clone()).or_default();
        *strikes += 1;
        if *strikes < STRIKES {
            return false;
        }
        state.strikes.remove(&key);
        state.benched.insert(key, Instant::now() + BENCH_TIME);
        true
    }

    fn name_of(&self, node_id: &str) -> String {
        self.state
            .lock()
            .expect("state lock")
            .workers
            .get(node_id)
            .map_or_else(|| node_id.to_owned(), |(_, name)| name.clone())
    }

    /// Brings the scheduler of `setup` in line with the connected Workers:
    /// calibrated ones are added, gone ones removed. Returns the Workers
    /// that still need a calibration (marked as being calibrated).
    fn sync_nodes(&self, setup: &Setup) -> Vec<String> {
        let pending = self.sync_scheduler(setup);
        // New slots may let waiting units start.
        self.pump();
        pending
    }

    fn sync_scheduler(&self, setup: &Setup) -> Vec<String> {
        let connected = self.api.workers.node_ids();
        let eligible: Vec<String> = connected
            .into_iter()
            .filter(|node| {
                self.api.hub.features(node).is_some_and(|features| {
                    features.protocol >= fusion_network::protocol::COMPILE_UNITS
                        && features.compile.available
                        && features.compile.arch == setup.arch
                })
            })
            .collect();
        let (eligible, unknown) = {
            let mut state = self.state.lock().expect("state lock");
            let eligible: Vec<String> = eligible
                .into_iter()
                .filter(|node| !state.is_benched(node, &setup.toolchain_id))
                .collect();
            let unknown: Vec<String> = eligible
                .iter()
                .filter(|node| !state.workers.contains_key(*node))
                .cloned()
                .collect();
            (eligible, unknown)
        };
        let details: Vec<(String, usize, String)> = unknown
            .into_iter()
            .map(|node| {
                let (slots, name) = worker_details(&self.api.data_dir, &node);
                (node, slots, name)
            })
            .collect();
        let mut state = self.state.lock().expect("state lock");
        for (node, slots, name) in details {
            state.workers.insert(node, (slots, name));
        }
        let mut to_calibrate = Vec::new();
        let mut known: Vec<(String, usize, Option<f64>)> = Vec::new();
        for node in &eligible {
            let slots = state.workers.get(node).map_or(1, |(slots, _)| *slots);
            match self.api.hub.calibration(node, &setup.toolchain_id) {
                Some(seconds) => known.push((node.clone(), slots, Some(seconds))),
                None => {
                    if state
                        .calibrating
                        .insert((node.clone(), setup.toolchain_id.clone()))
                    {
                        to_calibrate.push(node.clone());
                    }
                }
            }
        }
        let state = &mut *state;
        let Some(scheduler) = state.schedulers.get_mut(&setup.toolchain_id) else {
            return to_calibrate;
        };
        for (node, slots, seconds) in known {
            let new = scheduler.speed(&node).is_none();
            scheduler.add_node(&node, slots, false);
            if new {
                if let Some(seconds) = seconds {
                    scheduler.set_speed(&node, seconds);
                }
            }
        }
        // Workers gone: their running units fail on their own (the hub
        // ends them), the waiting ones are told to look for another node.
        let gone: Vec<String> = scheduler
            .node_ids()
            .into_iter()
            .filter(|node| node != LOCAL && !eligible.contains(node))
            .collect();
        for node in gone {
            for lost in scheduler.remove_node(&node) {
                if let Some(waiter) = state
                    .waiters
                    .remove(&(setup.toolchain_id.clone(), lost.ticket))
                {
                    let _ = waiter.send(false);
                }
            }
        }
        to_calibrate
    }

    /// Wakes the units whose turn came.
    fn pump(&self) {
        let now = self.now();
        let mut state = self.state.lock().expect("state lock");
        let mut ready = Vec::new();
        for (toolchain, scheduler) in &mut state.schedulers {
            for (ticket, _) in scheduler.ready(now) {
                ready.push((toolchain.clone(), ticket));
            }
        }
        for key in ready {
            if let Some(waiter) = state.waiters.remove(&key) {
                let _ = waiter.send(true);
            }
        }
    }

    /// Handles one unit, from its request to its end.
    pub async fn handle(
        self: Arc<Self>,
        request: PlaceRequest,
        mut inbound: Streaming<PlaceMessage>,
        out: mpsc::Sender<Result<PlaceReply, Status>>,
    ) {
        let here = |reason: String| PlaceReply {
            kind: Some(place_reply::Kind::Here(CompileHere { reason })),
        };
        let Some(mut unit) = request.unit.clone() else {
            let _ = out.send(Err(Status::invalid_argument("no unit"))).await;
            return;
        };
        let setup = match self
            .setup(Path::new(&request.compiler), &request.compiler_identity)
            .await
        {
            Ok(setup) => setup,
            Err(reason) => {
                let _ = out
                    .send(Ok(here(format!("cannot distribute: {reason}"))))
                    .await;
                return;
            }
        };
        // Workers that connected since: calibrated in the background.
        drop(self.calibrate_new(&setup));
        unit.toolchain_id = setup.toolchain_id.clone();
        let scheduled = Unit {
            key: request.unit_key.clone(),
            source_bytes: unit.source_size,
            // The unit there and an object of about the same size back.
            transfer_bytes: unit.source_zstd.len() as u64 * 2,
        };
        let mut excluded: Vec<String> = Vec::new();
        let mut last_failure = String::new();
        // Placed at most twice: a unit that fails on two nodes compiles
        // here.
        while excluded.len() < 2 {
            let now = self.now();
            let (assignment, turn) = {
                let mut state = self.state.lock().expect("state lock");
                let excluded: Vec<&str> = excluded.iter().map(String::as_str).collect();
                let Some(scheduler) = state.schedulers.get_mut(&setup.toolchain_id) else {
                    break;
                };
                let Some(assignment) = scheduler.assign(&scheduled, now, &excluded) else {
                    break;
                };
                let turn = if scheduler.is_running(assignment.ticket) {
                    None
                } else {
                    let (wake, turn) = oneshot::channel();
                    state
                        .waiters
                        .insert((setup.toolchain_id.clone(), assignment.ticket), wake);
                    Some(turn)
                };
                (assignment, turn)
            };
            let mut guard = TicketGuard {
                planner: &self,
                toolchain: &setup.toolchain_id,
                ticket: assignment.ticket,
                armed: true,
            };
            let node = assignment.node.clone();
            if let Some(turn) = turn {
                let started = tokio::select! {
                    started = turn => started.unwrap_or(false),
                    _ = out.closed() => return,
                };
                if !started {
                    // Its node went away before its turn.
                    guard.armed = false;
                    excluded.push(node);
                    continue;
                }
            }
            if node == LOCAL {
                let reason = format!(
                    "this machine is the best choice ({:.1} s estimated)",
                    assignment.finish - now
                );
                if out.send(Ok(here(reason))).await.is_err() {
                    return;
                }
                // The client compiles and reports; a closed stream cancels.
                if let Ok(Some(PlaceMessage {
                    kind: Some(place_message::Kind::Done(LocalDone { run_millis, ok })),
                })) = inbound.message().await
                {
                    self.finish(&setup, assignment.ticket, ok, run_millis, now);
                    guard.armed = false;
                }
                return;
            }
            let name = self.name_of(&node);
            let remote = UnitRequest {
                node: node.clone(),
                unit: Some(unit.clone()),
                timeout_secs: request.timeout_secs,
            };
            let result = tokio::select! {
                result = self.api.compile(remote) => result,
                _ = out.closed() => return,
            };
            match result {
                Ok(result) if result.error.is_empty() => {
                    self.clear_strikes(&node, &setup);
                    self.finish(
                        &setup,
                        assignment.ticket,
                        result.exit_code == 0,
                        result.run_millis,
                        now,
                    );
                    guard.armed = false;
                    let reply = PlaceReply {
                        kind: Some(place_reply::Kind::Result(UnitResult {
                            node_id: name,
                            ..result
                        })),
                    };
                    let _ = out.send(Ok(reply)).await;
                    return;
                }
                Ok(UnitResult { error, .. }) | Err(error) => {
                    {
                        let mut state = self.state.lock().expect("state lock");
                        if let Some(scheduler) = state.schedulers.get_mut(&setup.toolchain_id) {
                            scheduler.failed(assignment.ticket);
                        }
                    }
                    guard.armed = false;
                    self.pump();
                    eprintln!("{}: {name} failed: {error}", request_name(&request));
                    if self.strike(&node, &setup) {
                        eprintln!(
                            "{name} failed {STRIKES} units in a row: left out for {} s.",
                            BENCH_TIME.as_secs()
                        );
                        // Its waiting units look for another node.
                        self.sync_nodes(&setup);
                    }
                    last_failure = format!("{name} failed: {error}");
                    excluded.push(node);
                }
            }
        }
        let reason = if last_failure.is_empty() {
            "no other node can take it".to_owned()
        } else {
            last_failure
        };
        let _ = out.send(Ok(here(reason))).await;
    }

    /// A unit ended: learn from it (only if the compiler succeeded: a
    /// failed compilation says nothing about speed) and wake the next.
    fn finish(&self, setup: &Setup, ticket: Ticket, ok: bool, run_millis: u64, placed: f64) {
        let now = self.now();
        {
            let mut state = self.state.lock().expect("state lock");
            if let Some(scheduler) = state.schedulers.get_mut(&setup.toolchain_id) {
                if ok && run_millis > 0 {
                    scheduler.finished(
                        ticket,
                        now,
                        Observation {
                            run_secs: run_millis as f64 / 1000.0,
                            total_secs: now - placed,
                        },
                    );
                } else {
                    scheduler.cancel(ticket);
                }
            }
        }
        self.pump();
    }
}

fn request_name(request: &PlaceRequest) -> &str {
    if request.unit_name.is_empty() {
        "unit"
    } else {
        &request.unit_name
    }
}

/// Cancels a ticket if its unit ends in any other way (the client went
/// away, the request was dropped).
struct TicketGuard<'a> {
    planner: &'a Planner,
    toolchain: &'a str,
    ticket: Ticket,
    armed: bool,
}

impl Drop for TicketGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        {
            let mut state = self.planner.state.lock().expect("state lock");
            state
                .waiters
                .remove(&(self.toolchain.to_owned(), self.ticket));
            if let Some(scheduler) = state.schedulers.get_mut(self.toolchain) {
                scheduler.cancel(self.ticket);
            }
        }
        self.planner.pump();
    }
}

/// Slots (logical CPUs it reported) and name of a Worker.
fn worker_details(data_dir: &Path, node_id: &str) -> (usize, String) {
    let found = open_database(data_dir).ok().and_then(|connection| {
        connection
            .query_row(
                "SELECT node_name, capabilities_json FROM nodes WHERE node_id = ?1",
                [node_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .ok()
    });
    let Some((name, capabilities)) = found else {
        return (1, node_id.to_owned());
    };
    let threads = capabilities
        .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
        .and_then(|value| value["cpu"]["logical_threads"].as_u64())
        .filter(|threads| (1..=4096).contains(threads))
        .map_or(1, |threads| threads as usize);
    (threads, name)
}

// ------------------------------------------------------------ the client

/// The placer `fusion cc` uses during `fusion build`: asks the Master on
/// this machine over its build socket.
pub struct SocketPlacer {
    socket: PathBuf,
    runtime: Arc<tokio::runtime::Runtime>,
}

impl SocketPlacer {
    pub fn new(socket: PathBuf) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("starting the async runtime")?;
        Ok(Self {
            socket,
            runtime: Arc::new(runtime),
        })
    }
}

/// How long a compiler call waits for the Master to answer at all; beyond
/// it the unit compiles here. Waiting for a free slot is not limited (the
/// Master hands units out as nodes free up).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

impl fusion_build::cc::Placer for SocketPlacer {
    fn place(
        &self,
        request: fusion_build::cc::PlaceRequest<'_>,
    ) -> Result<fusion_build::cc::Placement> {
        use fusion_build::cc::Placement;
        let message = PlaceMessage {
            kind: Some(place_message::Kind::Request(PlaceRequest {
                // Absolute: the Master does not run in this directory.
                compiler: std::fs::canonicalize(request.compiler)
                    .unwrap_or_else(|_| request.compiler.to_path_buf())
                    .to_string_lossy()
                    .into_owned(),
                compiler_identity: request.identity.to_owned(),
                unit_key: request.unit_key,
                unit: Some(CompileUnit {
                    toolchain_id: String::new(),
                    args: request.args,
                    cxx: request.cxx,
                    source_zstd: zstd::encode_all(request.source, 1)?,
                    source_size: request.source.len() as u64,
                }),
                timeout_secs: 600,
                unit_name: request.name.to_owned(),
            })),
        };
        let socket = self.socket.clone();
        let runtime = Arc::clone(&self.runtime);
        self.runtime.block_on(async move {
            let mut client =
                tokio::time::timeout(CONNECT_TIMEOUT, crate::build::connect_socket(&socket))
                    .await
                    .context("the Master did not answer")??;
            let (sender, receiver) = mpsc::channel(2);
            sender.send(message).await.context("sending the unit")?;
            let mut replies = client
                .place(tokio_stream::wrappers::ReceiverStream::new(receiver))
                .await
                .context("asking the Master")?
                .into_inner();
            let reply = replies
                .message()
                .await
                .context("waiting for the Master")?
                .context("the Master closed the request")?;
            match reply.kind {
                Some(place_reply::Kind::Result(result)) => {
                    anyhow::ensure!(result.error.is_empty(), "{}", result.error);
                    let object = if result.exit_code == 0 {
                        zstd::decode_all(&result.object_zstd[..])
                            .context("reading the object file")?
                    } else {
                        Vec::new()
                    };
                    Ok(Placement::Compiled {
                        node: result.node_id,
                        exit_code: result.exit_code,
                        object,
                        diagnostics: result.diagnostics,
                    })
                }
                Some(place_reply::Kind::Here(CompileHere { reason })) => Ok(Placement::Here {
                    reason,
                    turn: Box::new(Turn {
                        runtime,
                        _client: client,
                        sender,
                        replies,
                    }),
                }),
                None => anyhow::bail!("empty answer from the Master"),
            }
        })
    }
}

/// A unit this machine compiles: reports to the Master when done.
struct Turn {
    runtime: Arc<tokio::runtime::Runtime>,
    /// Keeps the connection while this machine compiles.
    _client: fusion_proto::v1::build_service_client::BuildServiceClient<tonic::transport::Channel>,
    sender: mpsc::Sender<PlaceMessage>,
    replies: Streaming<PlaceReply>,
}

impl fusion_build::cc::LocalTurn for Turn {
    fn done(self: Box<Self>, run_millis: u64, ok: bool) {
        let Turn {
            runtime,
            _client,
            sender,
            mut replies,
        } = *self;
        runtime.block_on(async move {
            let done = PlaceMessage {
                kind: Some(place_message::Kind::Done(LocalDone { run_millis, ok })),
            };
            if sender.send(done).await.is_ok() {
                drop(sender);
                // Wait (briefly) until the Master took it, so the report is
                // not lost when this process exits right after.
                let _ = tokio::time::timeout(Duration::from_secs(2), replies.message()).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planner() -> (tempfile::TempDir, Arc<Planner>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let api = BuildApi {
            data_dir: dir.path().to_path_buf(),
            workers: crate::jobs::ConnectedWorkers::default(),
            hub: Arc::default(),
        };
        (dir, Planner::new(api))
    }

    fn setup() -> Setup {
        Setup {
            toolchain_id: "t".repeat(64),
            arch: "x86_64".to_owned(),
        }
    }

    #[test]
    fn a_worker_is_left_out_after_failures_in_a_row_only() {
        let (_dir, planner) = planner();
        let setup = setup();
        let benched = |planner: &Planner| {
            planner
                .state
                .lock()
                .expect("state lock")
                .is_benched("w", &setup.toolchain_id)
        };
        // Failures with successes in between never add up.
        for _ in 0..5 {
            for _ in 1..STRIKES {
                assert!(!planner.strike("w", &setup));
            }
            planner.clear_strikes("w", &setup);
        }
        assert!(!benched(&planner));
        for _ in 1..STRIKES {
            assert!(!planner.strike("w", &setup));
        }
        assert!(planner.strike("w", &setup));
        assert!(benched(&planner));
        // Only for that package.
        assert!(
            !planner
                .state
                .lock()
                .expect("state lock")
                .is_benched("w", "other")
        );
        // And only for a while.
        planner.state.lock().expect("state lock").benched.insert(
            ("w".to_owned(), setup.toolchain_id.clone()),
            Instant::now() - Duration::from_secs(1),
        );
        assert!(!benched(&planner));
    }

    #[test]
    fn units_wait_for_a_slot_and_are_woken_in_turn() {
        let (_dir, planner) = planner();
        let setup = setup();
        {
            let mut state = planner.state.lock().expect("state lock");
            let mut scheduler = Scheduler::new(1000);
            scheduler.add_node(LOCAL, 1, true);
            scheduler.set_speed(LOCAL, 1.0);
            state
                .schedulers
                .insert(setup.toolchain_id.clone(), scheduler);
        }
        let unit = |key: &str| Unit {
            key: key.to_owned(),
            source_bytes: 1000,
            transfer_bytes: 0,
        };
        let (first, second) = {
            let mut state = planner.state.lock().expect("state lock");
            let scheduler = state
                .schedulers
                .get_mut(&setup.toolchain_id)
                .expect("scheduler");
            let first = scheduler.assign(&unit("a"), 0.0, &[]).expect("first");
            let second = scheduler.assign(&unit("b"), 0.0, &[]).expect("second");
            assert!(scheduler.is_running(first.ticket));
            assert!(!scheduler.is_running(second.ticket));
            (first.ticket, second.ticket)
        };
        let (wake, mut turn) = oneshot::channel();
        planner
            .state
            .lock()
            .expect("state lock")
            .waiters
            .insert((setup.toolchain_id.clone(), second), wake);
        planner.pump();
        assert!(turn.try_recv().is_err(), "woken before a slot freed");
        planner.finish(&setup, first, true, 1000, 0.0);
        assert_eq!(turn.try_recv(), Ok(true));
        // A unit whose client went away frees its slot too.
        drop(TicketGuard {
            planner: &planner,
            toolchain: &setup.toolchain_id,
            ticket: second,
            armed: true,
        });
        let state = planner.state.lock().expect("state lock");
        let scheduler = &state.schedulers[&setup.toolchain_id];
        assert!(!scheduler.is_running(second));
        assert!(!scheduler.anything_waiting());
    }
}
