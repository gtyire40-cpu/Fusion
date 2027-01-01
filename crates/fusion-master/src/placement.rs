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
    CompileHere, CompileUnit, LocalDone, Mismatch, PlaceMessage, PlaceReply, PlaceRequest,
    SendUnit, UnitRequest, UnitResult, place_message, place_reply,
};
use fusion_scheduler::{Learned, Observation, Scheduler, Ticket, Unit};
use tokio::{
    sync::{OnceCell, mpsc, oneshot},
    task::JoinSet,
};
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
/// How often what the schedulers learned is written to disk (when it
/// changed), so a restarted Master starts from it.
const SAVE_EVERY_TICKS: u64 = 30;

/// Who launched a build: this machine (through the build socket) or
/// another node allowed to (through its Worker, RemoteBuildService).
#[derive(Clone, Debug)]
pub enum Client {
    Here,
    Node { id: String, name: String },
}

/// A compiler ready for distributed builds.
#[derive(Clone, Debug)]
struct Setup {
    toolchain_id: String,
    arch: String,
    /// Its scheduler. In it, [`LOCAL`] is the machine that launched the
    /// build: each client has its own.
    key: String,
    /// The node that launched the build, when it is not this machine. It
    /// compiles what is placed on [`LOCAL`] and never gets its own units
    /// as a Worker.
    client: Option<String>,
    /// The compiler itself, when it is this machine's: what a Worker makes
    /// with it can be compared here.
    compiler: Option<PathBuf>,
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
    /// Workers whose calibration unit gave this machine's own object, per
    /// package, since the Master started or they were let back.
    checked: HashSet<(String, String)>,
    /// Logical CPUs and display name of each Worker seen (its slots when it
    /// does not announce them).
    workers: HashMap<String, (usize, String)>,
    /// Workers left out until a moment, per package.
    benched: HashMap<(String, String), Instant>,
    /// Units failed in a row by each Worker, per package.
    strikes: HashMap<(String, String), u32>,
    /// Where to send copy orders for each ticket compiling on a Worker.
    copies: HashMap<(String, Ticket), mpsc::Sender<CopyOrder>>,
    /// Node speeds learned before a restart, per package.
    remembered: HashMap<String, HashMap<String, f64>>,
    /// Node calibrations from before a restart, per package (anchors).
    anchors: HashMap<String, HashMap<String, f64>>,
    /// Packages whose scheduler learned something not yet saved.
    dirty: HashSet<String>,
    /// Schedulers whose [`LOCAL`] is another machine: no copies there (the
    /// Master cannot compile for it).
    remote: HashSet<String>,
    /// Schedulers already told (on the Master's output) that no other
    /// machine can take their units; forgotten when one can again.
    alone: HashSet<String>,
}

/// An order for the handler of a unit compiling on a Worker.
#[derive(Debug)]
enum CopyOrder {
    /// The scheduler placed a copy (a slot is free at the end of the build
    /// and the copy would finish sooner): run it.
    Run { ticket: Ticket, node: String },
    /// The unit is late: place a copy elsewhere if a slot is free now.
    Late { ticket: Ticket },
}

/// The result of one attempt at a unit: its ticket, node and outcome.
type Attempt = (Ticket, String, Result<UnitResult, String>);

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

/// Bounds on what a client node says about itself.
const MAX_CALIBRATION_SECONDS: f64 = 600.0;
const MAX_CLIENT_SLOTS: usize = 1024;

/// The manifest of a package the Master has (its own or received).
fn remote_manifest(data_dir: &Path, id: &str) -> Option<toolchain::Manifest> {
    let package = crate::build::stored_package(data_dir, id)?;
    let json = std::fs::read(package.with_extension("json")).ok()?;
    serde_json::from_slice(&json).ok()
}

/// The start of a package id, for messages.
fn short(id: &str) -> &str {
    id.get(..12).unwrap_or(id)
}

pub struct Planner {
    pub(crate) api: BuildApi,
    clock: Instant,
    state: Mutex<State>,
    /// Per compiler identity (or package and client, for builds from
    /// other nodes): packed and calibrated once.
    setups: Mutex<HashMap<String, Arc<SetupCell>>>,
    /// Units Workers compiled, for any node that builds the same again.
    shared: Arc<crate::shared_cache::SharedCache>,
    /// Part 5e.3: size and compressed size of the last unit that came with
    /// its code, to plan a unit asked about before it has any.
    typical_unit: Mutex<(u64, u64)>,
}

impl Planner {
    pub fn new(api: BuildApi) -> Arc<Self> {
        let planner = Arc::new(Self {
            shared: Arc::new(crate::shared_cache::SharedCache::open(&api.data_dir)),
            api,
            clock: Instant::now(),
            state: Mutex::new(State::default()),
            setups: Mutex::new(HashMap::new()),
            typical_unit: Mutex::new((0, 0)),
        });
        // Late units are looked for every second (no event announces them).
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let weak = Arc::downgrade(&planner);
            runtime.spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                for count in 1u64.. {
                    tick.tick().await;
                    let Some(planner) = weak.upgrade() else {
                        return;
                    };
                    planner.order_copies();
                    if count % SAVE_EVERY_TICKS == 0 {
                        let planner = Arc::clone(&planner);
                        let _ = tokio::task::spawn_blocking(move || planner.save_learned()).await;
                    }
                }
            });
        }
        planner
    }

    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    /// Packs the compiler and calibrates the nodes, once per compiler (and
    /// client).
    async fn setup(
        self: &Arc<Self>,
        client: &Client,
        request: &PlaceRequest,
    ) -> Result<Setup, String> {
        let key = match client {
            Client::Here => request.compiler_identity.clone(),
            Client::Node { id, .. } => format!("{}@{id}", request.toolchain_id),
        };
        let cell = Arc::clone(
            self.setups
                .lock()
                .expect("setups lock")
                .entry(key.clone())
                .or_default(),
        );
        cell.get_or_init(|| async {
            let (setup, local_seconds, local_slots) = match client {
                Client::Here => {
                    self.prepare_here(
                        PathBuf::from(&request.compiler),
                        request.compiler_identity.clone(),
                        key,
                    )
                    .await?
                }
                Client::Node { id, .. } => self.prepare_remote(request, id, key)?,
            };
            match client {
                Client::Here => println!("{}", fusion_i18n::t!("Distributed builds with compiler package {}: this machine takes {local_seconds:.2} s for the calibration unit.", "Compilación repartida con el paquete de compilador {}: este equipo tarda {local_seconds:.2} s en la unidad de calibración.", short(&setup.toolchain_id))),
                Client::Node { name, .. } => println!("{}", fusion_i18n::t!("Builds from {name} with compiler package {}: it takes {local_seconds:.2} s for the calibration unit and compiles {local_slots} at once.", "Compilaciones de {name} con el paquete de compilador {}: tarda {local_seconds:.2} s en la unidad de calibración y compila {local_slots} a la vez.", short(&setup.toolchain_id))),
            }
            self.start_scheduler(&setup, local_seconds, local_slots)
                .await;
            Ok(setup)
        })
        .await
        .clone()
    }

    /// This machine's compiler: packed if new, and timed here.
    async fn prepare_here(
        self: &Arc<Self>,
        compiler: PathBuf,
        identity: String,
        key: String,
    ) -> Result<(Setup, f64, usize), String> {
        let store = toolchain_dir(&self.api.data_dir);
        let data_dir = self.api.data_dir.clone();
        let (setup, local_seconds) = tokio::task::spawn_blocking(move || -> Result<_> {
            // The client says which compiler; check it is that one.
            let real = std::fs::canonicalize(&compiler)?;
            anyhow::ensure!(
                fusion_build::compiler::identity_uncached(&real)? == identity,
                "{}",
                fusion_i18n::t!(
                    "the compiler changed while the build started",
                    "el compilador cambió mientras empezaba la compilación"
                )
            );
            let id = match toolchain::find_by_identity(&store, &identity)? {
                Some(id) => id,
                None => {
                    println!(
                        "{}",
                        fusion_i18n::t!(
                            "Packing {} for distributed builds…",
                            "Empaquetando {} para los builds repartidos…",
                            real.display()
                        )
                    );
                    let package = toolchain::pack(&real)?;
                    toolchain::store(&package, &store)?;
                    package.id
                }
            };
            let manifest = toolchain::list_stored(&store)?
                .into_iter()
                .find(|(stored, _)| *stored == id)
                .map(|(_, manifest)| manifest)
                .with_context(|| {
                    fusion_i18n::t!(
                        "the compiler package disappeared",
                        "el paquete del compilador desapareció"
                    )
                })?;
            let cache = Cache::open(data_dir.join("calibration"));
            let seconds = calibration::local(&cache, &real, &identity)?;
            Ok((
                Setup {
                    toolchain_id: id,
                    arch: manifest.arch,
                    key,
                    client: None,
                    compiler: Some(real),
                },
                seconds,
            ))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("{error:#}"))?;
        // One thread left to Fusion's own work outside the turns (part
        // 5e.3): starting each compiler call, preprocessing the units that
        // go out, the bookkeeping after compiling, this Master. With every
        // thread compiling, that work took them from the compilers (8 %
        // more compiling time with `make -j33`).
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let slots = threads.saturating_sub(1).max(1);
        Ok((setup, local_seconds, slots))
    }

    /// The compiler of another node: its package must be here already
    /// (sent with UploadToolchain); its time and slots are what it says.
    fn prepare_remote(
        &self,
        request: &PlaceRequest,
        client: &str,
        key: String,
    ) -> Result<(Setup, f64, usize), String> {
        let id = &request.toolchain_id;
        let manifest = remote_manifest(&self.api.data_dir, id).ok_or_else(|| {
            fusion_i18n::t!(
                "the Master does not have this compiler package",
                "el Master no tiene este paquete del compilador"
            )
        })?;
        let seconds = request.local_seconds;
        if !(seconds.is_finite() && seconds > 0.0 && seconds <= MAX_CALIBRATION_SECONDS) {
            return Err(format!("invalid calibration time {seconds}"));
        }
        let slots = (request.local_slots as usize).clamp(1, MAX_CLIENT_SLOTS);
        Ok((
            Setup {
                toolchain_id: id.clone(),
                arch: manifest.arch,
                key,
                client: Some(client.to_owned()),
                compiler: None,
            },
            seconds,
            slots,
        ))
    }

    /// The scheduler of a new setup: what it learned before, the client
    /// machine and the Workers calibrated (for a while).
    async fn start_scheduler(self: &Arc<Self>, setup: &Setup, local_seconds: f64, slots: usize) {
        let learned = load_learned(&self.api.data_dir, &setup.key);
        {
            let mut state = self.state.lock().expect("state lock");
            let speeds: HashMap<String, f64> = learned
                .as_ref()
                .map(|learned| learned.speeds.iter().cloned().collect())
                .unwrap_or_default();
            let scheduler = state
                .schedulers
                .entry(setup.key.clone())
                .or_insert_with(|| Scheduler::new(calibration::source().len() as u64));
            if let Some(learned) = &learned {
                scheduler.remember(learned);
            }
            scheduler.add_node(LOCAL, slots, true);
            // What real units taught beats a calibration taken in a moment.
            scheduler.set_speed(LOCAL, speeds.get(LOCAL).copied().unwrap_or(local_seconds));
            scheduler.set_anchor(LOCAL, local_seconds);
            state.remembered.insert(setup.key.clone(), speeds);
            let anchors = learned
                .as_ref()
                .map(|learned| learned.anchors.iter().cloned().collect())
                .unwrap_or_default();
            state.anchors.insert(setup.key.clone(), anchors);
            if setup.client.is_some() {
                state.remote.insert(setup.key.clone());
            }
        }
        // Calibrate the Workers there are now before the first unit, so
        // that it can already use them (for a while: a slow one joins when
        // it is done).
        let deadline = tokio::time::Instant::now() + FIRST_CALIBRATION_WAIT;
        for calibration in self.calibrate_new(setup) {
            let _ = tokio::time::timeout_at(deadline, calibration).await;
        }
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

    /// Times the calibration unit on a Worker; the hub records it. One that
    /// returns another object than this machine's is left out before it
    /// gets any unit of a build.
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
            source_base: String::new(),
            keep_as_base: false,
            tree: None,
        };
        let name = self.name_of(node_id);
        let mut objects = Vec::new();
        // Twice: the fastest counts (the first may read from a cold disk).
        for _ in 0..2 {
            let request = UnitRequest {
                node: node_id.to_owned(),
                unit: Some(unit.clone()),
                timeout_secs: CALIBRATION_TIMEOUT_SECS,
            };
            match self.api.compile(request).await {
                Ok(result) if result.error.is_empty() && result.exit_code == 0 => {
                    objects.push(result.object_zstd);
                }
                Ok(result) => {
                    let error = if result.error.is_empty() {
                        String::from_utf8_lossy(&result.diagnostics).into_owned()
                    } else {
                        result.error
                    };
                    eprintln!(
                        "{}",
                        fusion_i18n::t!(
                            "Could not calibrate {name}: {}",
                            "No se pudo calibrar {name}: {}",
                            error.trim()
                        )
                    );
                    break;
                }
                Err(error) => {
                    eprintln!(
                        "{}",
                        fusion_i18n::t!(
                            "Could not calibrate {name}: {error}",
                            "No se pudo calibrar {name}: {error}"
                        )
                    );
                    break;
                }
            }
        }
        let calibrated = self.api.hub.calibration(node_id, &setup.toolchain_id);
        let wrong = match &setup.compiler {
            Some(compiler) if !objects.is_empty() => differ(compiler, &unit, &objects).await,
            _ => false,
        };
        if wrong {
            let unit = fusion_i18n::t!("the calibration unit", "la unidad de calibración");
            self.leave_out(node_id, &unit).await;
        } else if let Some(seconds) = calibrated {
            println!(
                "{}",
                fusion_i18n::t!(
                    "Calibrated {name}: {seconds:.2} s for the calibration unit.",
                    "Calibrado {name}: {seconds:.2} s para la unidad de calibración."
                )
            );
        }
        let key = (node_id.to_owned(), setup.toolchain_id.clone());
        let mut state = self.state.lock().expect("state lock");
        if calibrated.is_none() {
            state
                .benched
                .insert(key.clone(), Instant::now() + BENCH_TIME);
        } else if !wrong && setup.compiler.is_some() {
            state.checked.insert(key.clone());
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
        // A Worker that disconnected is not broken: its units are lost with
        // the connection, and it is welcome back as soon as it returns.
        if self.api.workers.sender(node_id).is_none() {
            return false;
        }
        let key = (node_id.to_owned(), setup.toolchain_id.clone());
        let mut state = self.state.lock().expect("state lock");
        if state.is_benched(node_id, &setup.toolchain_id) {
            return false;
        }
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
        let known = |state: &State| state.workers.get(node_id).map(|(_, name)| name.clone());
        if let Some(name) = known(&self.state.lock().expect("state lock")) {
            return name;
        }
        // Not connected since the Master started (an object of its in the
        // shared cache): read once.
        let details = crate::blocking(|| worker_details(&self.api.data_dir, node_id));
        let name = details.1.clone();
        let mut state = self.state.lock().expect("state lock");
        state.workers.entry(node_id.to_owned()).or_insert(details);
        name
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
            // The client compiles its own share as LOCAL.
            .filter(|node| setup.client.as_ref() != Some(node))
            .filter(|node| self.api.hub.takes_units(node))
            .filter(|node| {
                self.api.hub.features(node).is_some_and(|features| {
                    features.protocol >= fusion_network::protocol::COMPILE_UNITS
                        && features.compile.available
                        && features.compile.arch == setup.arch
                        // A Worker on this machine shares its processors
                        // with LOCAL: not for this machine's own builds.
                        && !(setup.client.is_none()
                            && same_machine(&features.compile.machine))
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
                let (threads, name) = worker_details(&self.api.data_dir, &node);
                (node, threads, name)
            })
            .collect();
        let mut state = self.state.lock().expect("state lock");
        for (node, threads, name) in details {
            state.workers.insert(node, (threads, name));
        }
        let mut to_calibrate = Vec::new();
        // (node, slots, speed to start from, calibration)
        let mut known: Vec<(String, usize, Option<f64>, Option<f64>)> = Vec::new();
        for node in &eligible {
            // What it says it compiles at once now (within its CPU budget:
            // one that came back with another budget is not held to the
            // old one); older Workers do not say: their processors.
            let announced = self
                .api
                .hub
                .features(node)
                .map_or(0, |features| features.compile.slots as usize);
            let slots = if announced > 0 {
                announced
            } else {
                state.workers.get(node).map_or(1, |(threads, _)| *threads)
            };
            // A speed learned before a restart counts as a calibration.
            let remembered = state
                .remembered
                .get(&setup.key)
                .and_then(|speeds| speeds.get(node))
                .copied();
            let calibration = self
                .api
                .hub
                .calibration(node, &setup.toolchain_id)
                .or_else(|| {
                    state
                        .anchors
                        .get(&setup.key)
                        .and_then(|anchors| anchors.get(node))
                        .copied()
                });
            let checked = setup.compiler.is_none()
                || state
                    .checked
                    .contains(&(node.clone(), setup.toolchain_id.clone()));
            match remembered.or(calibration).filter(|_| checked) {
                Some(seconds) => {
                    known.push((node.clone(), slots, Some(seconds), calibration));
                    // Remembered from before calibrations were kept: one
                    // now, in the background, to anchor what it learns.
                    if calibration.is_none()
                        && state
                            .calibrating
                            .insert((node.clone(), setup.toolchain_id.clone()))
                    {
                        to_calibrate.push(node.clone());
                    }
                }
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
        let Some(scheduler) = state.schedulers.get_mut(&setup.key) else {
            return to_calibrate;
        };
        for (node, slots, seconds, calibration) in known {
            let new = scheduler.speed(&node).is_none();
            scheduler.add_node(&node, slots, false);
            if new {
                if let Some(seconds) = seconds {
                    scheduler.set_speed(&node, seconds);
                }
            }
            if let Some(calibration) = calibration {
                scheduler.set_anchor(&node, calibration);
            }
        }
        forget_nodes(state, &setup.key, |node| eligible.iter().any(|e| e == node));
        to_calibrate
    }

    /// The Workers that can take units of builds of `client` (this
    /// machine if `None`) now, how many units they compile at once, and
    /// whether some take units as file trees (part 4g).
    pub(crate) fn helpers(&self, client: Option<&str>) -> (u32, u32, bool) {
        let state = self.state.lock().expect("state lock");
        let mut slots = 0_u32;
        let mut workers = 0_u32;
        let mut trees = false;
        for node in self.api.workers.node_ids() {
            if client == Some(node.as_str()) || !self.api.hub.takes_units(&node) {
                continue;
            }
            let Some(features) = self.api.hub.features(&node) else {
                continue;
            };
            let able = features.protocol >= fusion_network::protocol::COMPILE_UNITS
                && features.compile.available
                && !(client.is_none() && same_machine(&features.compile.machine))
                && !state
                    .benched
                    .iter()
                    .any(|((benched, _), until)| *benched == node && Instant::now() < *until);
            if !able {
                continue;
            }
            let announced = features.compile.slots;
            let node_slots = if announced > 0 {
                announced
            } else {
                state.workers.get(&node).map_or(1, |(threads, _)| {
                    u32::try_from(*threads).unwrap_or(u32::MAX)
                })
            };
            slots = slots.saturating_add(node_slots);
            workers += 1;
            trees |= features.compile.trees;
        }
        (slots, workers, trees)
    }

    /// Whether no other machine can take units of `setup` now: its
    /// scheduler has only [`LOCAL`] and no Worker is being calibrated for
    /// it. Said once on the Master's output, until that changes.
    fn alone(&self, setup: &Setup, client: &Client) -> bool {
        let mut state = self.state.lock().expect("state lock");
        let alone = state
            .schedulers
            .get(&setup.key)
            .is_some_and(|scheduler| scheduler.node_ids().iter().all(|node| node == LOCAL))
            && !state
                .calibrating
                .iter()
                .any(|(_, toolchain)| *toolchain == setup.toolchain_id);
        if !alone {
            state.alone.remove(&setup.key);
        } else if state.alone.insert(setup.key.clone()) {
            // Workers left out for a while after failures are not missing.
            let toolchain = &setup.toolchain_id;
            let benched = state
                .benched
                .iter()
                .any(|((_, package), until)| package == toolchain && Instant::now() < *until);
            let what = if self
                .api
                .workers
                .node_ids()
                .iter()
                .any(|node| self.api.hub.wrong(node))
            {
                fusion_i18n::t!(
                    "a Worker is left out because it returned a wrong object (`fusion nodes list` says which)",
                    "un Worker está apartado porque devolvió un objeto malo (`fusion nodes list` dice cuál)"
                )
            } else if benched {
                fusion_i18n::t!(
                    "the Workers that could are left out for a minute after failing units",
                    "los Workers que podían quedan fuera un minuto tras fallar unidades"
                )
            } else {
                fusion_i18n::t!(
                    "tick «Help compiling» in the panel of other machines, or start `fusion worker join --compile-units` there",
                    "marca «Ayudar a compilar» en el panel de otros equipos, o arranca allí `fusion worker join --compile-units`"
                )
            };
            match client {
                Client::Here => println!(
                    "{}",
                    fusion_i18n::t!(
                        "No other machine can take units of the builds of this machine right now: they compile here ({what}).",
                        "Ningún otro equipo puede coger ahora unidades de las compilaciones de este: se compilan aquí ({what})."
                    )
                ),
                Client::Node { name, .. } => println!(
                    "{}",
                    fusion_i18n::t!(
                        "No other machine can take units of the builds of {name} right now: they compile there ({what}; this machine helps only with a Worker of its own, started with its own --data-dir).",
                        "Ningún otro equipo puede coger ahora unidades de las compilaciones de {name}: se compilan allí ({what}; este equipo solo ayuda con un Worker propio, arrancado con su propio --data-dir)."
                    )
                ),
            }
        }
        alone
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
        drop(state);
        self.order_copies();
    }

    /// Free slots with nothing waiting take copies of the running units
    /// that would finish sooner there, and late units get a copy (design
    /// 3.5). Only units compiling on a Worker are copied: their handler
    /// here takes whichever result comes first.
    /// The Master's shared cache (the dashboard reads its numbers).
    pub(crate) fn shared_cache(&self) -> Arc<crate::shared_cache::SharedCache> {
        Arc::clone(&self.shared)
    }

    fn order_copies(&self) {
        self.order_copies_at(self.now());
    }

    fn order_copies_at(&self, now: f64) {
        // Drained or paused Workers (Phase 5c) count as gone too: their
        // waiting units go elsewhere, the ones compiling finish.
        let connected: HashSet<String> = self
            .api
            .workers
            .node_ids()
            .into_iter()
            .filter(|node| self.api.hub.takes_units(node))
            .collect();
        let mut state = self.state.lock().expect("state lock");
        let state = &mut *state;
        // A Worker that disconnected takes no more units or copies (they
        // would fail at once, over and over, until the next unit arrives).
        let toolchains: Vec<String> = state.schedulers.keys().cloned().collect();
        for toolchain in toolchains {
            forget_nodes(state, &toolchain, |node| connected.contains(node));
        }
        for (toolchain, scheduler) in &mut state.schedulers {
            let remote = state.remote.contains(toolchain);
            for node in scheduler.node_ids() {
                if remote && node == LOCAL {
                    continue;
                }
                while let Some((original, copy)) = scheduler.duplicate_for(&node, now) {
                    let sender = if scheduler.node_of(original) == Some(LOCAL) {
                        None
                    } else {
                        state.copies.get(&(toolchain.clone(), original))
                    };
                    let order = CopyOrder::Run {
                        ticket: copy.ticket,
                        node: node.clone(),
                    };
                    if sender.is_none_or(|sender| sender.try_send(order).is_err()) {
                        // Nobody can run it: undone.
                        scheduler.failed(copy.ticket);
                        break;
                    }
                }
            }
            for late in scheduler.stragglers(now) {
                if let Some(sender) = state.copies.get(&(toolchain.clone(), late)) {
                    let _ = sender.try_send(CopyOrder::Late { ticket: late });
                }
            }
        }
    }

    /// A copy of the late unit `original` on a node other than `busy`, if
    /// one can start now.
    fn place_late_copy(
        &self,
        setup: &Setup,
        original: Ticket,
        unit: &Unit,
        busy: &[String],
    ) -> Option<(Ticket, String)> {
        let now = self.now();
        let mut state = self.state.lock().expect("state lock");
        let scheduler = state.schedulers.get_mut(&setup.key)?;
        let mut busy: Vec<&str> = busy.iter().map(String::as_str).collect();
        if setup.client.is_some() {
            // That machine compiles only what it is given at first.
            busy.push(LOCAL);
        }
        let copy = scheduler.assign(unit, now, &busy)?;
        if !scheduler.is_running(copy.ticket) {
            // It would have to wait: not worth it.
            scheduler.failed(copy.ticket);
            return None;
        }
        scheduler.pair(original, copy.ticket);
        Some((copy.ticket, copy.node))
    }

    /// Starts one attempt at `unit` on `node` (this machine compiles it
    /// itself when `node` is [`LOCAL`]).
    fn spawn_attempt(
        self: &Arc<Self>,
        attempts: &mut JoinSet<Attempt>,
        ticket: Ticket,
        node: String,
        compiler: &str,
        unit: &CompileUnit,
        timeout_secs: u64,
    ) {
        let unit = unit.clone();
        if node == LOCAL {
            let compiler = PathBuf::from(compiler);
            attempts.spawn(async move {
                let result = compile_here(&compiler, &unit).await;
                (ticket, node, result)
            });
        } else {
            let planner = Arc::clone(self);
            attempts.spawn(async move {
                let request = UnitRequest {
                    node: node.clone(),
                    unit: Some(unit),
                    timeout_secs,
                };
                let result = planner.api.compile(request).await;
                (ticket, node, result)
            });
        }
    }

    /// Handles one unit, from its request to its end.
    /// Part 5e.3: asks the client for the code of a unit it asked about.
    async fn code_of(
        out: &mpsc::Sender<Result<PlaceReply, Status>>,
        inbound: &mut Streaming<PlaceMessage>,
    ) -> Option<CompileUnit> {
        let send = PlaceReply {
            kind: Some(place_reply::Kind::Send(SendUnit {})),
        };
        out.send(Ok(send)).await.ok()?;
        match inbound.message().await {
            Ok(Some(PlaceMessage {
                kind: Some(place_message::Kind::Unit(code)),
            })) => Some(code),
            _ => None,
        }
    }

    /// Part 5e.3: the typical size of a unit, from one that came with its
    /// code (a running average, so one odd unit does not decide).
    fn learn_size(&self, unit: &CompileUnit) {
        let mut typical = self.typical_unit.lock().expect("unit lock");
        let size = (unit.source_size, unit.source_zstd.len() as u64);
        *typical = if *typical == (0, 0) {
            size
        } else {
            ((typical.0 * 7 + size.0) / 8, (typical.1 * 7 + size.1) / 8)
        };
    }

    /// The key of `unit` in the shared cache.
    async fn shared_key(&self, unit: &CompileUnit) -> Option<String> {
        let unit = unit.clone();
        tokio::task::spawn_blocking(move || crate::shared_cache::SharedCache::key(&unit))
            .await
            .ok()
            .and_then(Result::ok)
    }

    /// The result kept for `key`: compiled before, for this node or
    /// another.
    async fn shared_result(&self, key: Option<&String>) -> Option<(UnitResult, String)> {
        let (shared, key) = (Arc::clone(&self.shared), key?.clone());
        let (mut result, maker) = tokio::task::spawn_blocking(move || shared.lookup(&key))
            .await
            .ok()
            .flatten()?;
        if self.api.hub.wrong(&maker) {
            return None;
        }
        if !maker.is_empty() {
            result.node_id = self.name_of(&maker);
        }
        Some((result, maker))
    }

    /// Leaves out of compiling the Worker that returned a wrong object for
    /// `unit`, and forgets every object of its in the shared cache.
    async fn leave_out(&self, node_id: &str, unit: &str) {
        let (hub, shared) = (Arc::clone(&self.api.hub), Arc::clone(&self.shared));
        let (data_dir, node, unit) = (
            self.api.data_dir.clone(),
            node_id.to_owned(),
            unit.to_owned(),
        );
        let name = self.name_of(node_id);
        // Let back, it is checked again first.
        self.state
            .lock()
            .expect("state lock")
            .checked
            .retain(|(node, _)| node != node_id);
        let done = tokio::task::spawn_blocking(move || {
            let new = hub.leave_out(&data_dir, &node);
            let forgotten = shared.forget_maker(&node);
            if let Ok(true) = new {
                crate::dashboard::admin::log_left_out(&data_dir, &node, &unit);
            }
            (new, forgotten)
        })
        .await;
        match done {
            Ok((Ok(true), Ok(forgotten))) => eprintln!(
                "{}",
                fusion_i18n::t!(
                    "{name} is left out of compiling: it returned a wrong object. {forgotten} object(s) of its removed from the shared cache. To let it back: `fusion nodes allow-compile {name}`.",
                    "{name} queda apartado de compilar: devolvió un objeto malo. Borrados de la caché compartida {forgotten} objeto(s) suyos. Para readmitirlo: `fusion nodes allow-compile {name}`."
                )
            ),
            Ok((Ok(false), Ok(_))) | Err(_) => {}
            Ok((Err(error), _)) => eprintln!(
                "{}",
                fusion_i18n::t!(
                    "Leaving {name} out of compiling could not be saved: {error:#}",
                    "No se pudo guardar que {name} queda apartado de compilar: {error:#}"
                )
            ),
            Ok((_, Err(error))) => eprintln!(
                "{}",
                fusion_i18n::t!(
                    "Removing the objects of {name} from the shared cache failed: {error}",
                    "Falló el borrado de los objetos de {name} de la caché compartida: {error}"
                )
            ),
        }
    }

    /// Sends a unit's result, then waits for the client to end the call:
    /// if its sample check got another object, it says so first, and the
    /// Worker that made it (`maker`; empty: this machine) is left out
    /// (`stored` first puts the result in the shared cache).
    #[allow(clippy::too_many_arguments)]
    async fn reply(
        &self,
        out: &mpsc::Sender<Result<PlaceReply, Status>>,
        inbound: &mut Streaming<PlaceMessage>,
        result: UnitResult,
        shared_key: Option<&String>,
        stored: Option<tokio::task::JoinHandle<()>>,
        name: &str,
        maker: &str,
    ) {
        let from = match result.node_id.as_str() {
            made if result.from_cache => fusion_i18n::t!(
                "the shared cache (made by {made})",
                "la caché compartida (lo hizo {made})"
            ),
            "" => "this machine".to_owned(),
            node => node.to_owned(),
        };
        let reply = PlaceReply {
            kind: Some(place_reply::Kind::Result(result)),
        };
        let sent = out.send(Ok(reply)).await.is_ok();
        if let Some(stored) = stored {
            let _ = stored.await;
        }
        if !sent {
            return;
        }
        if let Ok(Some(PlaceMessage {
            kind: Some(place_message::Kind::Mismatch(_)),
        })) = inbound.message().await
        {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "{name}: the object from {from} differs from the one the build's machine compiled (sample check); it is no longer kept",
                    "{name}: el objeto de {from} no coincide con el que compiló el equipo del build (comprobación por muestreo); ya no se guarda"
                )
            );
            if let Some(key) = shared_key {
                self.shared.forget(key);
            }
            if !maker.is_empty() {
                self.leave_out(maker, name).await;
            }
        }
    }

    /// Places one unit. `asking` (part 5e.3): it has no code yet, which
    /// it is asked for only if it goes to a Worker.
    pub async fn handle(
        self: Arc<Self>,
        client: Client,
        request: PlaceRequest,
        mut asking: bool,
        mut inbound: Streaming<PlaceMessage>,
        out: mpsc::Sender<Result<PlaceReply, Status>>,
    ) {
        let here = |reason: String| PlaceReply {
            kind: Some(place_reply::Kind::Here(CompileHere {
                reason,
                alone: false,
            })),
        };
        let Some(mut unit) = request.unit.clone() else {
            let _ = out.send(Err(Status::invalid_argument("no unit"))).await;
            return;
        };
        let setup = match self.setup(&client, &request).await {
            Ok(setup) => setup,
            Err(reason) => {
                let _ = out
                    .send(Ok(here(format!("cannot distribute: {reason}"))))
                    .await;
                return;
            }
        };
        unit.toolchain_id = setup.toolchain_id.clone();
        let launcher = match &client {
            Client::Here => "",
            Client::Node { id, .. } => id.as_str(),
        };
        self.api.hub.record_launch(launcher, false);
        // Nothing to plan an asked unit with yet: its code first.
        if asking && *self.typical_unit.lock().expect("unit lock") == (0, 0) {
            let Some(code) = Self::code_of(&out, &mut inbound).await else {
                return;
            };
            unit = CompileUnit {
                toolchain_id: unit.toolchain_id,
                ..code
            };
            asking = false;
        }
        if !asking {
            self.learn_size(&unit);
        }
        // Compiled before, for this node or another: nothing to compile.
        let mut shared_key = if asking {
            None
        } else {
            self.shared_key(&unit).await
        };
        if let Some((result, maker)) = self.shared_result(shared_key.as_ref()).await {
            self.api.hub.record_launch(launcher, true);
            let (key, name) = (shared_key.as_ref(), request_name(&request));
            self.reply(&out, &mut inbound, result, key, None, name, &maker)
                .await;
            return;
        }
        // Workers that connected since: calibrated in the background.
        drop(self.calibrate_new(&setup));
        // Nobody to share with: a client on another node compiles at once,
        // without a turn (its own `make -j` limits it, as without Fusion)
        // and, relayed, without asking again for a while. This machine's
        // own builds keep their turns (part 5e.3): their `make -j` counts
        // the Workers too, and would run twice as many compilers as it has
        // processors.
        let alone = self.alone(&setup, &client);
        if alone && !matches!(client, Client::Here) {
            let _ = out
                .send(Ok(PlaceReply {
                    kind: Some(place_reply::Kind::Here(CompileHere {
                        reason: "no other machine can take units of this build".to_owned(),
                        alone: true,
                    })),
                }))
                .await;
            return;
        }
        let (source_bytes, packed_bytes) = if asking {
            *self.typical_unit.lock().expect("unit lock")
        } else {
            (unit.source_size, unit.source_zstd.len() as u64)
        };
        let scheduled = Unit {
            key: request.unit_key.clone(),
            source_bytes,
            // The unit there and an object of about the same size back.
            transfer_bytes: packed_bytes * 2,
        };
        let mut excluded: Vec<String> = Vec::new();
        // Part 4g: a tree only goes to Workers that preprocess trees (any
        // other would compile it as code), and has no copies (the Master
        // cannot compile one here).
        // Phase 5c: nor to a drained or paused one, also in the middle of
        // a build.
        let tree = unit.tree.is_some();
        let unable: Vec<String> = self
            .api
            .workers
            .node_ids()
            .into_iter()
            .filter(|node| {
                !self.api.hub.takes_units(node)
                    || (tree
                        && !self
                            .api
                            .hub
                            .features(node)
                            .is_some_and(|features| features.compile.trees))
            })
            .collect();
        let mut last_failure = String::new();
        // Placed at most twice: a unit that fails on two nodes compiles
        // here.
        while excluded.len() < 2 {
            let now = self.now();
            let (assignment, turn) = {
                let mut state = self.state.lock().expect("state lock");
                let excluded: Vec<&str> =
                    excluded.iter().chain(&unable).map(String::as_str).collect();
                let Some(scheduler) = state.schedulers.get_mut(&setup.key) else {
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
                        .insert((setup.key.clone(), assignment.ticket), wake);
                    Some(turn)
                };
                (assignment, turn)
            };
            let mut guard = TicketGuard {
                planner: &self,
                toolchain: &setup.key,
                tickets: vec![assignment.ticket],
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
                let reply = PlaceReply {
                    kind: Some(place_reply::Kind::Here(CompileHere { reason, alone })),
                };
                if out.send(Ok(reply)).await.is_err() {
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
            if asking {
                // Its code, now that it goes to a Worker (a closed stream
                // cancels; the guard gives the slot back).
                let Some(code) = Self::code_of(&out, &mut inbound).await else {
                    return;
                };
                unit = CompileUnit {
                    toolchain_id: unit.toolchain_id,
                    ..code
                };
                asking = false;
                self.learn_size(&unit);
                shared_key = self.shared_key(&unit).await;
                if let Some((result, maker)) = self.shared_result(shared_key.as_ref()).await {
                    self.api.hub.record_launch(launcher, true);
                    let (key, name) = (shared_key.as_ref(), request_name(&request));
                    self.reply(&out, &mut inbound, result, key, None, name, &maker)
                        .await;
                    return;
                }
            }
            // On a Worker. Copies may join it (a free slot at the end of
            // the build, or the unit is late): the first good result wins
            // and the other attempts are cancelled.
            let (orders_tx, mut orders) = mpsc::channel(4);
            self.state
                .lock()
                .expect("state lock")
                .copies
                .insert((setup.key.clone(), assignment.ticket), orders_tx.clone());
            let mut attempts: JoinSet<Attempt> = JoinSet::new();
            let mut placed: HashMap<Ticket, f64> = HashMap::from([(assignment.ticket, now)]);
            let mut on_nodes = vec![node.clone()];
            self.spawn_attempt(
                &mut attempts,
                assignment.ticket,
                node,
                &request.compiler,
                &unit,
                request.timeout_secs,
            );
            loop {
                tokio::select! {
                    joined = attempts.join_next() => {
                        // Every attempt failed: placed again, below.
                        let Some(joined) = joined else { break };
                        let Ok((ticket, on, result)) = joined else { continue };
                        on_nodes.retain(|node| *node != on);
                        let started = placed.get(&ticket).copied().unwrap_or(now);
                        // Caught meanwhile: what it was compiling is not used.
                        let result = if self.api.hub.wrong(&on) {
                            Err(fusion_i18n::t!(
                                "left out: it returned a wrong object",
                                "apartado: devolvió un objeto malo"
                            ))
                        } else {
                            result
                        };
                        match result {
                            Ok(result) if result.error.is_empty() => {
                                if on != LOCAL {
                                    self.clear_strikes(&on, &setup);
                                }
                                self.finish(
                                    &setup,
                                    ticket,
                                    result.exit_code == 0,
                                    result.run_millis,
                                    started,
                                );
                                guard.armed = false;
                                attempts.abort_all();
                                // Compiled here (a copy): reported as such.
                                let node_id = if on == LOCAL {
                                    String::new()
                                } else {
                                    self.name_of(&on)
                                };
                                let result = UnitResult { node_id, ..result };
                                // Kept for the next build that has it. Started
                                // before the reply, so a client that ends at
                                // once and builds again finds it there.
                                let maker = if on == LOCAL { String::new() } else { on };
                                let keep = shared_key.clone().map(|key| {
                                    let (shared, result) =
                                        (Arc::clone(&self.shared), result.clone());
                                    let (hub, maker) = (Arc::clone(&self.api.hub), maker.clone());
                                    tokio::task::spawn_blocking(move || {
                                        shared.store(&key, &result, &maker);
                                        // Caught while this was being stored.
                                        if hub.wrong(&maker) {
                                            shared.forget(&key);
                                        }
                                    })
                                });
                                let (key, name) = (shared_key.as_ref(), request_name(&request));
                                self.reply(&out, &mut inbound, result, key, keep, name, &maker)
                                    .await;
                                return;
                            }
                            Ok(UnitResult { error, .. }) | Err(error) => {
                                {
                                    let mut state = self.state.lock().expect("state lock");
                                    if let Some(scheduler) =
                                        state.schedulers.get_mut(&setup.key)
                                    {
                                        scheduler.failed(ticket);
                                    }
                                }
                                guard.tickets.retain(|live| *live != ticket);
                                self.pump();
                                let name = if on == LOCAL {
                                    "this machine".to_owned()
                                } else {
                                    self.name_of(&on)
                                };
                                eprintln!("{}", fusion_i18n::t!("{}: {name} failed: {error}", "{}: falló {name}: {error}", request_name(&request)));
                                if on != LOCAL && self.strike(&on, &setup) {
                                    eprintln!(
                                        "{}",
                                        fusion_i18n::t!(
                                            "{name} failed {STRIKES} units in a row: left out for {} s.",
                                            "{name} falló {STRIKES} unidades seguidas: fuera durante {} s.",
                                            BENCH_TIME.as_secs()
                                        )
                                    );
                                    // Its waiting units look for another node.
                                    self.sync_nodes(&setup);
                                }
                                last_failure = format!("{name} failed: {error}");
                                excluded.push(on);
                            }
                        }
                    }
                    Some(order) = orders.recv() => {
                        if tree {
                            if let CopyOrder::Run { ticket, .. } = order {
                                let mut state = self.state.lock().expect("state lock");
                                if let Some(scheduler) = state.schedulers.get_mut(&setup.key) {
                                    scheduler.cancel(ticket);
                                }
                                drop(state);
                                self.pump();
                            }
                            continue;
                        }
                        let copy = match order {
                            CopyOrder::Run { ticket, node } => Some((ticket, node)),
                            CopyOrder::Late { ticket } => {
                                self.place_late_copy(&setup, ticket, &scheduled, &on_nodes)
                            }
                        };
                        if let Some((ticket, on)) = copy {
                            println!(
                                "{}",
                                fusion_i18n::t!(
                                    "{}: copy on {} (the first result wins)",
                                    "{}: copia en {} (gana el primer resultado)",
                                    request_name(&request),
                                    if on == LOCAL {
                                        fusion_i18n::t!("this machine", "este equipo")
                                    } else {
                                        self.name_of(&on)
                                    }
                                )
                            );
                            placed.insert(ticket, self.now());
                            guard.tickets.push(ticket);
                            on_nodes.push(on.clone());
                            self.state.lock().expect("state lock").copies.insert(
                                (setup.key.clone(), ticket),
                                orders_tx.clone(),
                            );
                            self.spawn_attempt(
                                &mut attempts,
                                ticket,
                                on,
                                &request.compiler,
                                &unit,
                                request.timeout_secs,
                            );
                        }
                    }
                    _ = out.closed() => return,
                }
            }
            guard.armed = false;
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
            let state = &mut *state;
            if let Some(scheduler) = state.schedulers.get_mut(&setup.key) {
                if ok && run_millis > 0 {
                    scheduler.finished(
                        ticket,
                        now,
                        Observation {
                            run_secs: run_millis as f64 / 1000.0,
                            total_secs: now - placed,
                        },
                    );
                    state.dirty.insert(setup.key.clone());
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

/// Removes from the scheduler of `toolchain` the Workers that `keep`
/// rejects. Their running units fail on their own (the hub ends them); the
/// waiting ones are told to look for another node.
fn forget_nodes(state: &mut State, toolchain: &str, keep: impl Fn(&str) -> bool) {
    let Some(scheduler) = state.schedulers.get_mut(toolchain) else {
        return;
    };
    let gone: Vec<String> = scheduler
        .node_ids()
        .into_iter()
        .filter(|node| node != LOCAL && !keep(node))
        .collect();
    for node in gone {
        for lost in scheduler.remove_node(&node) {
            if let Some(waiter) = state.waiters.remove(&(toolchain.to_owned(), lost.ticket)) {
                let _ = waiter.send(false);
            }
        }
    }
}

/// Cancels the tickets of a unit (and its copies) if it ends in any other
/// way (the client went away, the request was dropped), and always stops
/// taking copy orders for them.
struct TicketGuard<'a> {
    planner: &'a Planner,
    toolchain: &'a str,
    tickets: Vec<Ticket>,
    armed: bool,
}

impl Drop for TicketGuard<'_> {
    fn drop(&mut self) {
        {
            let mut state = self.planner.state.lock().expect("state lock");
            for ticket in &self.tickets {
                let key = (self.toolchain.to_owned(), *ticket);
                state.copies.remove(&key);
                if self.armed {
                    state.waiters.remove(&key);
                    if let Some(scheduler) = state.schedulers.get_mut(self.toolchain) {
                        scheduler.cancel(*ticket);
                    }
                }
            }
        }
        if self.armed {
            self.planner.pump();
        }
    }
}

/// Whether any of a Worker's `objects` of `unit` differs from the one this
/// machine makes. Not if this machine does not repeat its own.
async fn differ(compiler: &Path, unit: &CompileUnit, objects: &[Vec<u8>]) -> bool {
    use std::io::Read;
    let here = || async {
        let result = compile_here(compiler, unit).await.ok()?;
        (result.exit_code == 0)
            .then(|| zstd::decode_all(&result.object_zstd[..]).ok())
            .flatten()
    };
    let Some(expected) = here().await else {
        return false;
    };
    let same = |object: &Vec<u8>| {
        let mut got = Vec::new();
        zstd::stream::read::Decoder::new(&object[..])
            .and_then(|decoder| {
                // A byte more than expected is enough to tell.
                decoder
                    .take(expected.len() as u64 + 1)
                    .read_to_end(&mut got)
            })
            .is_ok()
            && got == expected
    };
    !objects.iter().all(same) && here().await.is_some_and(|again| again == expected)
}

/// A copy of a unit compiled by the Master itself, on this machine: the
/// same command a Worker runs (and `fusion cc` when told to compile here),
/// so the object is the same. Stopped (the compiler killed) if the attempt
/// is cancelled.
async fn compile_here(compiler: &Path, unit: &CompileUnit) -> Result<UnitResult, String> {
    use std::io::Read;
    fusion_build::remote::check_remote_args(&unit.args)?;
    let mut source = Vec::new();
    zstd::stream::read::Decoder::new(&unit.source_zstd[..])
        .and_then(|decoder| decoder.take(unit.source_size).read_to_end(&mut source))
        .map_err(|error| format!("reading the unit: {error}"))?;
    let work = tempfile::tempdir().map_err(|error| error.to_string())?;
    let work_text = work.path().to_str().ok_or_else(|| {
        fusion_i18n::t!(
            "temporary path is not UTF-8",
            "la ruta temporal no es UTF-8"
        )
    })?;
    std::fs::write(
        work.path().join(fusion_build::remote::input_name(unit.cxx)),
        &source,
    )
    .map_err(|error| error.to_string())?;
    let started = Instant::now();
    let output = tokio::process::Command::new(compiler)
        .args(fusion_build::remote::compile_args(
            &unit.args, unit.cxx, work_text,
        ))
        // As on a Worker: with -g, a translated GCC writes translated names
        // in the object.
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| format!("running {}: {error}", compiler.display()))?;
    let run_millis = started.elapsed().as_millis() as u64;
    if !output.status.success() {
        return Ok(UnitResult {
            exit_code: output.status.code().unwrap_or(1),
            diagnostics: output.stderr,
            run_millis,
            ..UnitResult::default()
        });
    }
    let object = std::fs::read(work.path().join(fusion_build::remote::OUTPUT_NAME))
        .map_err(|error| format!("reading the object: {error}"))?;
    Ok(UnitResult {
        exit_code: 0,
        object_zstd: zstd::encode_all(&object[..], 1).map_err(|error| error.to_string())?,
        diagnostics: output.stderr,
        run_millis,
        ..UnitResult::default()
    })
}

impl Planner {
    /// Writes what the schedulers learned since the last time.
    fn save_learned(&self) {
        let learned: Vec<(String, Learned)> = {
            let mut state = self.state.lock().expect("state lock");
            let dirty: Vec<String> = state.dirty.drain().collect();
            dirty
                .into_iter()
                .filter_map(|toolchain| {
                    let learned = state.schedulers.get(&toolchain)?.learned();
                    Some((toolchain, learned))
                })
                .collect()
        };
        for (toolchain, learned) in learned {
            if let Err(error) = save_learned(&self.api.data_dir, &toolchain, &learned) {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Could not save what the build scheduler learned: {error:#}",
                        "No se pudo guardar lo que aprendió el planificador de builds: {error:#}"
                    )
                );
            }
        }
    }
}

/// The file of what the scheduler of a compiler package learned.
#[derive(serde::Serialize, serde::Deserialize)]
struct LearnedFile {
    /// The calibration unit the speeds are relative to: speeds measured
    /// against another unit are not comparable.
    calibration: u32,
    costs: Vec<(String, f64)>,
    cost_per_byte: f64,
    speeds: Vec<(String, f64)>,
    /// Calibrations, absent from files saved before.
    #[serde(default)]
    anchors: Vec<(String, f64)>,
}

fn learned_path(data_dir: &Path, toolchain_id: &str) -> PathBuf {
    data_dir
        .join("scheduler")
        .join(format!("{toolchain_id}.json"))
}

fn save_learned(data_dir: &Path, toolchain_id: &str, learned: &Learned) -> Result<()> {
    let file = LearnedFile {
        calibration: calibration::VERSION,
        costs: learned.costs.clone(),
        cost_per_byte: learned.cost_per_byte,
        speeds: learned.speeds.clone(),
        anchors: learned.anchors.clone(),
    };
    let path = learned_path(data_dir, toolchain_id);
    if let Some(dir) = path.parent() {
        Cache::create_private_dir(dir)?;
    }
    fusion_build::cache::write_atomically(&path, &serde_json::to_vec(&file)?, Some(0o600))
}

/// What was learned before, if it was saved with this calibration unit.
fn load_learned(data_dir: &Path, toolchain_id: &str) -> Option<Learned> {
    let text = std::fs::read(learned_path(data_dir, toolchain_id)).ok()?;
    let file: LearnedFile = serde_json::from_slice(&text).ok()?;
    (file.calibration == calibration::VERSION).then(|| Learned {
        costs: file.costs,
        cost_per_byte: file.cost_per_byte,
        speeds: file
            .speeds
            .into_iter()
            .filter(|(_, speed)| speed.is_finite() && *speed > 0.0)
            .collect(),
        anchors: file.anchors,
    })
}

/// Whether `machine` (as a Worker reported it) is this machine.
pub(crate) fn same_machine(machine: &str) -> bool {
    static THIS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let this = THIS.get_or_init(fusion_build::remote::machine_id);
    !machine.is_empty() && machine == this
}

/// Logical CPUs (as it reported them) and name of a Worker.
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
            .with_context(|| {
                fusion_i18n::t!(
                    "starting the async runtime",
                    "arrancando el entorno asíncrono"
                )
            })?;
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
        let asking = request.ask_first;
        let request = PlaceRequest {
            // Absolute: the Master does not run in this directory.
            compiler: std::fs::canonicalize(request.compiler)
                .unwrap_or_else(|_| request.compiler.to_path_buf())
                .to_string_lossy()
                .into_owned(),
            compiler_identity: request.identity.to_owned(),
            unit_key: request.unit_key.clone(),
            unit: Some(unit_of(&request)?),
            timeout_secs: 600,
            unit_name: request.name.to_owned(),
            // Filled in by the Worker that relays a build to the Master.
            ..PlaceRequest::default()
        };
        let message = PlaceMessage {
            kind: Some(if asking {
                place_message::Kind::Ask(request)
            } else {
                place_message::Kind::Request(request)
            }),
        };
        let socket = self.socket.clone();
        let runtime = Arc::clone(&self.runtime);
        self.runtime.block_on(async move {
            let mut client =
                tokio::time::timeout(CONNECT_TIMEOUT, crate::build::connect_socket(&socket))
                    .await
                    .with_context(|| {
                        fusion_i18n::t!("the Master did not answer", "el Master no respondió")
                    })??;
            let (sender, receiver) = mpsc::channel(2);
            sender
                .send(message)
                .await
                .with_context(|| fusion_i18n::t!("sending the unit", "mandando la unidad"))?;
            let mut replies = client
                .place(tokio_stream::wrappers::ReceiverStream::new(receiver))
                .await
                .with_context(|| fusion_i18n::t!("asking the Master", "preguntando al Master"))?
                .into_inner();
            let reply = replies
                .message()
                .await
                .with_context(|| fusion_i18n::t!("waiting for the Master", "esperando al Master"))?
                .with_context(|| {
                    fusion_i18n::t!(
                        "the Master closed the request",
                        "el Master cerró la petición"
                    )
                })?;
            placement_of(
                reply,
                Turn {
                    runtime,
                    _client: client,
                    sender,
                    replies,
                },
            )
        })
    }

    /// The Master on this machine and, since part 5e.6, a Worker that
    /// relays the build (an older one refuses the question: the unit is
    /// then preprocessed and sent as before).
    fn asks_first(&self) -> bool {
        true
    }
}

/// The unit as it travels: its code compressed (none when asking first).
fn unit_of(request: &fusion_build::cc::PlaceRequest<'_>) -> Result<CompileUnit> {
    Ok(CompileUnit {
        toolchain_id: String::new(),
        args: request.args.clone(),
        cxx: request.cxx,
        source_zstd: zstd::bulk::compress(request.source, 1)?,
        source_size: request.source.len() as u64,
        source_base: String::new(),
        keep_as_base: false,
        tree: request
            .tree
            .clone()
            .map(|preprocess_args| fusion_proto::v1::TreeUnit { preprocess_args }),
    })
}

/// What the Master's answer means for the unit; `connection` stays open
/// for a unit compiled here (its report) or whose code is still to send.
fn placement_of(reply: PlaceReply, connection: Turn) -> Result<fusion_build::cc::Placement> {
    use fusion_build::cc::Placement;
    match reply.kind {
        Some(place_reply::Kind::Result(result)) => {
            anyhow::ensure!(result.error.is_empty(), "{}", result.error);
            // A tree the Worker could not preprocess has no object.
            let unusable = result
                .tree
                .as_ref()
                .is_some_and(|tree| !tree.unusable.is_empty());
            let object = if result.exit_code == 0 && !unusable {
                zstd::decode_all(&result.object_zstd[..]).with_context(|| {
                    fusion_i18n::t!("reading the object file", "leyendo el archivo objeto")
                })?
            } else {
                Vec::new()
            };
            Ok(Placement::Compiled {
                node: result.node_id,
                exit_code: result.exit_code,
                object,
                diagnostics: result.diagnostics,
                run_millis: result.run_millis,
                shared: result.from_cache,
                tree: result.tree.map(|tree| fusion_build::cc::TreeReply {
                    unusable: tree.unusable,
                    code_sha256: tree.code_sha256,
                    files: tree.files,
                    depfile: tree.depfile,
                }),
                report: Some(Box::new(connection)),
            })
        }
        Some(place_reply::Kind::Here(CompileHere { reason, alone })) => Ok(Placement::Here {
            reason,
            alone,
            turn: Box::new(connection),
        }),
        Some(place_reply::Kind::Send(_)) => Ok(Placement::Send(Box::new(connection))),
        None => anyhow::bail!(fusion_i18n::t!(
            "empty answer from the Master",
            "respuesta vacía del Master"
        )),
    }
}

impl fusion_build::cc::PendingUnit for Turn {
    fn send(
        self: Box<Self>,
        request: fusion_build::cc::PlaceRequest<'_>,
    ) -> Result<fusion_build::cc::Placement> {
        let unit = unit_of(&request)?;
        let Turn {
            runtime,
            _client,
            sender,
            mut replies,
        } = *self;
        let handle = Arc::clone(&runtime);
        handle.block_on(async move {
            let message = PlaceMessage {
                kind: Some(place_message::Kind::Unit(unit)),
            };
            sender
                .send(message)
                .await
                .with_context(|| fusion_i18n::t!("sending the unit", "mandando la unidad"))?;
            let reply = replies
                .message()
                .await
                .with_context(|| fusion_i18n::t!("waiting for the Master", "esperando al Master"))?
                .with_context(|| {
                    fusion_i18n::t!(
                        "the Master closed the request",
                        "el Master cerró la petición"
                    )
                })?;
            placement_of(
                reply,
                Turn {
                    runtime,
                    _client,
                    sender,
                    replies,
                },
            )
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

impl fusion_build::cc::Report for Turn {
    fn mismatch(self: Box<Self>) {
        let Turn {
            runtime,
            _client,
            sender,
            mut replies,
        } = *self;
        runtime.block_on(async move {
            let mismatch = PlaceMessage {
                kind: Some(place_message::Kind::Mismatch(Mismatch {})),
            };
            if sender.send(mismatch).await.is_ok() {
                drop(sender);
                // The Master ends the call once it has noted it.
                let _ = tokio::time::timeout(CONNECT_TIMEOUT, replies.message()).await;
            }
        });
    }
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
    use fusion_proto::v1::CompileSupport;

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
            key: "t".repeat(64),
            client: None,
            compiler: None,
        }
    }

    /// A Worker caught once stays out, also after the Master starts again,
    /// until its owner lets it back.
    #[tokio::test]
    async fn a_worker_that_returned_a_wrong_object_is_out_until_let_back() {
        let (dir, planner) = planner();
        crate::initialize_database(dir.path()).expect("new database");
        let connection = open_database(dir.path()).expect("database");
        for node in ["w1", "w2"] {
            connection
                .execute(
                    "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                     VALUES (?1, ?1, '9', 0)",
                    [node],
                )
                .expect("node");
        }
        let hub = &planner.api.hub;
        assert!(hub.takes_units("w1"));
        planner.leave_out("w1", "a.c").await;
        assert!(!hub.takes_units("w1") && hub.takes_units("w2"));
        let restarted = crate::build::UnitHub::default();
        restarted.refresh_wrong(&connection).expect("read");
        assert!(!restarted.takes_units("w1") && restarted.takes_units("w2"));
        crate::allow_compile(dir.path(), "w1").expect("let back");
        hub.refresh_wrong(&connection).expect("read");
        assert!(hub.takes_units("w1"));
    }

    #[test]
    fn a_worker_is_left_out_after_failures_in_a_row_only() {
        let (_dir, planner) = planner();
        let setup = setup();
        // Units lost because a Worker disconnected do not count.
        for _ in 0..STRIKES + 1 {
            assert!(!planner.strike("w", &setup));
        }
        assert!(planner.state.lock().expect("state lock").strikes.is_empty());
        planner.api.workers.connect_for_test("w");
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
            tickets: vec![second],
            armed: true,
        });
        let state = planner.state.lock().expect("state lock");
        let scheduler = &state.schedulers[&setup.toolchain_id];
        assert!(!scheduler.is_running(second));
        assert!(!scheduler.anything_waiting());
    }

    /// A Worker that always returns wrong objects never gets a unit of a
    /// build: its calibration unit gives it away.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_worker_whose_calibration_object_is_wrong_gets_no_units() {
        use fusion_proto::v1::{JobComplete, master_job_command::Command, worker_job_event::Event};
        let Ok(gcc) = fusion_build::compiler::resolve(std::ffi::OsStr::new("gcc")) else {
            eprintln!("skipped: no gcc");
            return;
        };
        let (dir, planner) = planner();
        crate::initialize_database(dir.path()).expect("new database");
        let connection = open_database(dir.path()).expect("database");
        let setup = Setup {
            toolchain_id: "a".repeat(64),
            compiler: Some(gcc.clone()),
            ..setup()
        };
        let store = toolchain_dir(dir.path());
        std::fs::create_dir_all(&store).expect("store");
        std::fs::write(store.join(format!("{}.ftc", setup.toolchain_id)), "").expect("package");
        let mut scheduler = Scheduler::new(1000);
        scheduler.add_node(LOCAL, 4, true);
        planner
            .state
            .lock()
            .expect("state lock")
            .schedulers
            .insert(setup.key.clone(), scheduler);
        for (node, broken) in [("good", false), ("bad", true)] {
            connection
                .execute(
                    "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                     VALUES (?1, ?1, '9', 0)",
                    [node],
                )
                .expect("node");
            planner.api.hub.set_node(
                node,
                fusion_network::protocol::COMPILE_UNITS,
                Some(CompileSupport {
                    available: true,
                    arch: "x86_64".to_owned(),
                    slots: 2,
                    machine: "another machine".to_owned(),
                    ..CompileSupport::default()
                }),
                None,
            );
            let mut commands = planner.api.workers.connect_for_test(node);
            let (hub, gcc) = (Arc::clone(&planner.api.hub), gcc.clone());
            tokio::spawn(async move {
                while let Some(Ok(command)) = commands.recv().await {
                    let Some(Command::Submit(job)) = command.command else {
                        continue;
                    };
                    let unit = job.compile.expect("unit");
                    let made = compile_here(&gcc, &unit).await.expect("compile");
                    let mut object = zstd::decode_all(&made.object_zstd[..]).expect("object");
                    if broken {
                        let middle = object.len() / 2;
                        object[middle] ^= 1;
                    }
                    let done = Event::Complete(JobComplete {
                        job_id: job.job_id,
                        object_zstd: zstd::encode_all(&object[..], 1).expect("zstd"),
                        run_millis: 100,
                        ..JobComplete::default()
                    });
                    assert!(hub.take_event(node, &done));
                }
            });
        }
        let nodes = || {
            let mut nodes =
                planner.state.lock().expect("state lock").schedulers[&setup.key].node_ids();
            nodes.sort();
            nodes
        };
        // Known from before the restart: still nothing until it is checked.
        planner
            .api
            .hub
            .record_calibration("bad", &setup.toolchain_id, 1.0);
        let calibrations = planner.calibrate_new(&setup);
        assert_eq!(calibrations.len(), 2);
        assert_eq!(nodes(), [LOCAL]);
        for calibration in calibrations {
            calibration.await.expect("calibration");
        }
        assert_eq!(nodes(), ["good", LOCAL]);
        assert!(planner.api.hub.wrong("bad") && !planner.api.hub.wrong("good"));
        assert!(planner.calibrate_new(&setup).is_empty());
        // Let back without being repaired: checked, and out again.
        crate::allow_compile(dir.path(), "bad").expect("let back");
        planner.api.hub.refresh_wrong(&connection).expect("read");
        let again = planner.calibrate_new(&setup);
        assert_eq!(again.len(), 1);
        for calibration in again {
            calibration.await.expect("calibration");
        }
        assert_eq!(nodes(), ["good", LOCAL]);
        assert!(planner.api.hub.wrong("bad"));
    }

    #[test]
    fn the_nodes_of_a_build_follow_what_the_workers_announce() {
        let (_dir, planner) = planner();
        let setup = setup();
        {
            let mut state = planner.state.lock().expect("state lock");
            let mut scheduler = Scheduler::new(1000);
            scheduler.add_node(LOCAL, 4, true);
            state.schedulers.insert(setup.key.clone(), scheduler);
        }
        // Nobody else: alone.
        planner.sync_scheduler(&setup);
        assert!(planner.alone(&setup, &Client::Here));

        let support = |slots: u32, machine: String| CompileSupport {
            available: true,
            arch: "x86_64".to_owned(),
            slots,
            machine,
            ..CompileSupport::default()
        };
        // A Worker that compiles 3 at once (its CPU budget) on another machine.
        planner.api.workers.connect_for_test("w");
        planner.api.hub.set_node(
            "w",
            fusion_network::protocol::RESUMABLE_JOBS,
            Some(support(3, "another machine".to_owned())),
            None,
        );
        planner
            .api
            .hub
            .record_calibration("w", &setup.toolchain_id, 1.0);
        planner.sync_scheduler(&setup);
        let slots = |planner: &Planner, node: &str| {
            planner.state.lock().expect("state lock").schedulers[&setup.key].slots(node)
        };
        assert_eq!(slots(&planner, "w"), Some(3));
        assert!(!planner.alone(&setup, &Client::Here));
        // Back with another CPU budget: the new one counts.
        planner.api.hub.set_node(
            "w",
            fusion_network::protocol::RESUMABLE_JOBS,
            Some(support(2, "another machine".to_owned())),
            None,
        );
        planner.sync_scheduler(&setup);
        assert_eq!(slots(&planner, "w"), Some(2));

        // A Worker on this very machine is left out of this machine's builds,
        // but not of another node's.
        let this = fusion_build::remote::machine_id();
        if this.is_empty() {
            eprintln!("skipped the same-machine part: no machine-id here");
            return;
        }
        planner.api.workers.connect_for_test("same");
        planner.api.hub.set_node(
            "same",
            fusion_network::protocol::RESUMABLE_JOBS,
            Some(support(4, this)),
            None,
        );
        planner
            .api
            .hub
            .record_calibration("same", &setup.toolchain_id, 1.0);
        planner.sync_scheduler(&setup);
        let nodes = |planner: &Planner, key: &str| {
            let mut nodes = planner.state.lock().expect("state lock").schedulers[key].node_ids();
            nodes.sort();
            nodes
        };
        assert_eq!(nodes(&planner, &setup.key), [LOCAL, "w"]);
        let remote = Setup {
            key: format!("{}@client", setup.toolchain_id),
            client: Some("client".to_owned()),
            ..setup.clone()
        };
        {
            let mut state = planner.state.lock().expect("state lock");
            let mut scheduler = Scheduler::new(1000);
            scheduler.add_node(LOCAL, 4, true);
            state.schedulers.insert(remote.key.clone(), scheduler);
        }
        planner.sync_scheduler(&remote);
        assert_eq!(nodes(&planner, &remote.key), [LOCAL, "same", "w"]);
    }

    /// A scheduler with this machine (`local_seconds`, one slot) and a
    /// Worker `w` (`worker_seconds`, one slot).
    fn with_nodes(planner: &Planner, setup: &Setup, local_seconds: f64, worker_seconds: f64) {
        planner.api.workers.connect_for_test("w");
        let mut state = planner.state.lock().expect("state lock");
        let mut scheduler = Scheduler::new(1000);
        scheduler.add_node(LOCAL, 1, true);
        scheduler.set_speed(LOCAL, local_seconds);
        scheduler.add_node("w", 1, false);
        scheduler.set_speed("w", worker_seconds);
        state
            .schedulers
            .insert(setup.toolchain_id.clone(), scheduler);
    }

    fn unit(key: &str, bytes: u64) -> Unit {
        Unit {
            key: key.to_owned(),
            source_bytes: bytes,
            transfer_bytes: 0,
        }
    }

    #[test]
    fn a_worker_that_disconnects_takes_no_more_units() {
        let (_dir, planner) = planner();
        let setup = setup();
        with_nodes(&planner, &setup, 1.0, 1.0);
        let (running, waiting) = {
            let mut state = planner.state.lock().expect("state lock");
            let scheduler = state
                .schedulers
                .get_mut(&setup.toolchain_id)
                .expect("scheduler");
            let running = scheduler
                .assign(&unit("a", 1000), 0.0, &[LOCAL])
                .expect("first");
            let waiting = scheduler
                .assign(&unit("b", 1000), 0.0, &[LOCAL])
                .expect("second");
            assert_eq!(running.node, "w");
            assert_eq!(waiting.node, "w");
            assert!(!scheduler.is_running(waiting.ticket));
            (running.ticket, waiting.ticket)
        };
        let (wake, mut turn) = oneshot::channel();
        planner
            .state
            .lock()
            .expect("state lock")
            .waiters
            .insert((setup.toolchain_id.clone(), waiting), wake);
        planner.pump();
        assert!(turn.try_recv().is_err(), "told while still connected");
        planner.api.workers.remove_session("w", "test");
        planner.pump();
        // Its waiting unit looks for another node, and nothing more (no
        // copy either) is placed on it.
        assert_eq!(turn.try_recv(), Ok(false));
        let state = planner.state.lock().expect("state lock");
        let scheduler = &state.schedulers[&setup.toolchain_id];
        assert_eq!(scheduler.node_ids(), vec![LOCAL.to_owned()]);
        assert!(!scheduler.is_running(running));
    }

    #[test]
    fn a_free_slot_takes_a_copy_of_a_slow_workers_unit() {
        let (_dir, planner) = planner();
        let setup = setup();
        with_nodes(&planner, &setup, 1.0, 10.0);
        // This machine is busy with a short unit; a long one goes to the
        // Worker (or waits): force it there by excluding this machine.
        let (busy, slow) = {
            let mut state = planner.state.lock().expect("state lock");
            let scheduler = state
                .schedulers
                .get_mut(&setup.toolchain_id)
                .expect("scheduler");
            let busy = scheduler.assign(&unit("a", 1000), 0.0, &[]).expect("a");
            assert_eq!(busy.node, LOCAL);
            let slow = scheduler
                .assign(&unit("b", 4000), 0.0, &[LOCAL])
                .expect("b");
            assert_eq!(slow.node, "w");
            (busy.ticket, slow.ticket)
        };
        let (orders_tx, mut orders) = mpsc::channel(4);
        planner
            .state
            .lock()
            .expect("state lock")
            .copies
            .insert((setup.toolchain_id.clone(), slow), orders_tx);
        // While this machine is busy, no copy.
        planner.order_copies_at(0.5);
        assert!(orders.try_recv().is_err());
        // Once it is free, the Worker's unit (40 s there, 4 s here) is
        // copied here.
        planner.finish(&setup, busy, true, 1000, 0.0);
        match orders.try_recv() {
            Ok(CopyOrder::Run { node, .. }) => assert_eq!(node, LOCAL),
            other => panic!("expected a copy here, got {other:?}"),
        }
        // Only one copy per unit.
        planner.order_copies_at(1.5);
        assert!(orders.try_recv().is_err());
    }

    #[test]
    fn units_compiled_by_the_client_are_not_copied_and_late_ones_are() {
        let (_dir, planner) = planner();
        let setup = setup();
        // A slow machine here and a fast Worker: a free Worker slot would
        // copy this machine's unit, but the client compiles it, so the copy
        // is undone.
        with_nodes(&planner, &setup, 10.0, 1.0);
        let here = {
            let mut state = planner.state.lock().expect("state lock");
            let scheduler = state
                .schedulers
                .get_mut(&setup.toolchain_id)
                .expect("scheduler");
            scheduler
                .assign(&unit("a", 4000), 0.0, &["w"])
                .expect("a")
                .ticket
        };
        let (orders_tx, mut orders) = mpsc::channel(4);
        planner
            .state
            .lock()
            .expect("state lock")
            .copies
            .insert((setup.toolchain_id.clone(), here), orders_tx);
        planner.order_copies_at(1.0);
        assert!(orders.try_recv().is_err());
        {
            let state = planner.state.lock().expect("state lock");
            let scheduler = &state.schedulers[&setup.toolchain_id];
            // Undone: the Worker's slot is free again.
            assert!(scheduler.is_running(here));
            assert_eq!(scheduler.node_of(here), Some(LOCAL));
        }

        // A Worker unit far past its estimate asks for a copy.
        let (_dir, planner) = super::tests::planner();
        with_nodes(&planner, &setup, 1.0, 1.0);
        let late = {
            let mut state = planner.state.lock().expect("state lock");
            let scheduler = state
                .schedulers
                .get_mut(&setup.toolchain_id)
                .expect("scheduler");
            // Keep this machine busy so no end-of-build copy is made.
            scheduler
                .assign(&unit("busy", 100_000), 0.0, &[])
                .expect("busy");
            scheduler
                .assign(&unit("late", 1000), 0.0, &[LOCAL])
                .expect("late")
                .ticket
        };
        let (orders_tx, mut orders) = mpsc::channel(4);
        planner
            .state
            .lock()
            .expect("state lock")
            .copies
            .insert((setup.toolchain_id.clone(), late), orders_tx);
        planner.order_copies_at(5.0);
        assert!(orders.try_recv().is_err(), "not late yet");
        planner.order_copies_at(60.0);
        match orders.try_recv() {
            Ok(CopyOrder::Late { ticket }) => assert_eq!(ticket, late),
            other => panic!("expected a late order, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_copy_compiled_here_gives_the_object_of_a_worker() {
        let Ok(gcc) = fusion_build::compiler::resolve(std::ffi::OsStr::new("gcc")) else {
            eprintln!("skipped: no gcc");
            return;
        };
        let source = calibration::source();
        let unit = CompileUnit {
            toolchain_id: String::new(),
            args: vec!["-O2".to_owned()],
            cxx: false,
            source_zstd: zstd::encode_all(source.as_bytes(), 1).expect("zstd"),
            source_size: source.len() as u64,
            source_base: String::new(),
            keep_as_base: false,
            tree: None,
        };
        let result = compile_here(&gcc, &unit).await.expect("compile");
        assert_eq!(
            result.exit_code,
            0,
            "{}",
            String::from_utf8_lossy(&result.diagnostics)
        );
        assert!(result.node_id.is_empty());
        let object = zstd::decode_all(&result.object_zstd[..]).expect("object");
        // What a Worker (and fusion cc compiling here) runs, by hand.
        let work = tempfile::tempdir().expect("tempdir");
        let work_text = work.path().to_str().expect("UTF-8");
        std::fs::write(
            work.path().join(fusion_build::remote::input_name(false)),
            &source,
        )
        .expect("source");
        let status = std::process::Command::new(&gcc)
            .args(fusion_build::remote::compile_args(
                &unit.args, false, work_text,
            ))
            .status()
            .expect("gcc");
        assert!(status.success());
        let expected = std::fs::read(work.path().join(fusion_build::remote::OUTPUT_NAME))
            .expect("expected object");
        assert!(object == expected, "the copy's object differs");
        // A compiler error is the compiler's verdict, with its messages.
        let broken = CompileUnit {
            source_zstd: zstd::encode_all(&b"int broken( {"[..], 1).expect("zstd"),
            source_size: 13,
            source_base: String::new(),
            keep_as_base: false,
            tree: None,
            ..unit.clone()
        };
        let result = compile_here(&gcc, &broken).await.expect("verdict");
        assert_ne!(result.exit_code, 0);
        assert!(!result.diagnostics.is_empty());
        // Options a Worker would refuse are refused here too.
        let refused = CompileUnit {
            args: vec!["-fplugin=evil.so".to_owned()],
            ..unit
        };
        assert!(compile_here(&gcc, &refused).await.is_err());
    }

    #[test]
    fn what_the_scheduler_learned_is_saved_and_loaded_back() {
        let (dir, planner) = planner();
        let setup = setup();
        with_nodes(&planner, &setup, 1.0, 4.0);
        assert!(load_learned(dir.path(), &setup.toolchain_id).is_none());
        // Nothing learned: nothing written.
        planner.save_learned();
        assert!(load_learned(dir.path(), &setup.toolchain_id).is_none());
        let ticket = {
            let mut state = planner.state.lock().expect("state lock");
            let scheduler = state
                .schedulers
                .get_mut(&setup.toolchain_id)
                .expect("scheduler");
            scheduler
                .assign(&unit("a.c", 1000), 0.0, &[])
                .expect("a")
                .ticket
        };
        planner.finish(&setup, ticket, true, 3000, 0.0);
        planner.save_learned();
        let learned = load_learned(dir.path(), &setup.toolchain_id).expect("saved");
        assert_eq!(learned.costs.len(), 1);
        assert!(learned.speeds.iter().any(|(node, _)| node == "w"));
        let path = learned_path(dir.path(), &setup.toolchain_id);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).expect("file").permissions().mode() & 0o777,
            0o600
        );
        // Speeds measured against another calibration unit are not used.
        let text = std::fs::read_to_string(&path).expect("read");
        std::fs::write(
            &path,
            text.replace(
                &format!("\"calibration\":{}", calibration::VERSION),
                "\"calibration\":0",
            ),
        )
        .expect("write");
        assert!(load_learned(dir.path(), &setup.toolchain_id).is_none());
        // A damaged file is ignored, not an error.
        std::fs::write(&path, "{not json").expect("write");
        assert!(load_learned(dir.path(), &setup.toolchain_id).is_none());
    }
}
