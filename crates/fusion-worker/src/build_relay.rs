//! Builds launched on this machine and distributed by the Master (Phase
//! 4c). `fusion build` finds this Worker's socket and sends each unit to
//! it; the Worker relays the unit to the Master over its own mTLS
//! connection, so nothing new has to be found, opened or trusted. The
//! Master accepts it only from nodes allowed with `fusion nodes
//! allow-build`. What the Master places "here" is compiled by `fusion cc`
//! on this machine; whatever cannot be relayed is compiled here too.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use fusion_build::{cache::Cache, calibration, toolchain};
use fusion_network::protocol;
use fusion_proto::v1::{
    CapacityReply, CapacityRequest, CompileHere, PlaceMessage, PlaceReply, PlaceRequest, SendUnit,
    ToolchainRequest, ToolchainUpload, UnitRequest, UnitResult,
    build_service_server::{BuildService, BuildServiceServer},
    place_message, place_reply,
    remote_build_service_client::RemoteBuildServiceClient,
};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tonic::{Request, Response, Status, Streaming, transport::Channel};

/// The socket `fusion build` looks for in the Worker's data directory. Not
/// `build.sock`: a Master on the same machine may share the directory.
pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join("worker-build.sock")
}

const CHUNK_BYTES: usize = 1 << 20;

/// After the Master says no other machine can take units of these builds,
/// how long units compile here without asking it again (each question
/// crosses the network, and on a poor Wi-Fi costs more than the unit).
const ALONE_FOR: Duration = Duration::from_secs(10);

/// Units sent to the Master at once when a connection starts (open: the
/// Master must see a build's parallelism to share it; a slow link closes
/// it within seconds), and at most.
const START_WINDOW: f64 = 64.0;
const MAX_WINDOW: f64 = 256.0;
/// The window shrinks at most this often (the units in flight when the
/// link turned slow all come back slow: one cut is enough for them).
const CUT_EVERY: Duration = Duration::from_secs(1);

/// How many units are in flight to the Master and how many may be: grows
/// by one with each unit that comes back in good time, halves when one is
/// slow (its trip took longer than compiling it here would) or fails. The
/// units beyond it compile here at once instead of waiting on the link:
/// on a cable the window grows past what the build ever has in flight, on
/// a poor Wi-Fi it shrinks to a few and this machine compiles the rest.
#[derive(Debug)]
struct Window {
    size: f64,
    in_flight: usize,
    last_cut: Option<Instant>,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            size: START_WINDOW,
            in_flight: 0,
            last_cut: None,
        }
    }
}

impl Window {
    fn admit(&mut self) -> bool {
        if (self.in_flight as f64) < self.size.floor().max(1.0) {
            self.in_flight += 1;
            true
        } else {
            false
        }
    }

    fn observe(&mut self, slow: bool, now: Instant) {
        if !slow {
            self.size = (self.size + 1.0).min(MAX_WINDOW);
        } else if self
            .last_cut
            .is_none_or(|cut| now.duration_since(cut) >= CUT_EVERY)
        {
            self.size = (self.size / 2.0).max(1.0);
            self.last_cut = Some(now);
        }
    }
}

/// Every so many units, one goes against a reference whatever the costs
/// say, so that what it saves stays measured.
const MEASURE_EVERY: u64 = 16;
/// On a link too slow to send units, one goes anyway this often.
const PROBE_EVERY: Duration = Duration::from_secs(5);

/// Bytes on their way to the Master, counted while a unit is sent.
struct Pending {
    costs: Arc<Mutex<Costs>>,
    bytes: usize,
}

impl Pending {
    fn new(costs: Arc<Mutex<Costs>>, bytes: usize) -> Self {
        costs.lock().expect("costs lock").pending += bytes;
        Self { costs, bytes }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        let mut costs = self.costs.lock().expect("costs lock");
        costs.pending = costs.pending.saturating_sub(self.bytes);
    }
}

/// Whether compressing a unit against a reference pays on this link, from
/// what this machine and this link measured: the time it takes here, the
/// share of the unit it saves, and how fast the link carries bytes. On a
/// fast cable, sending the unit as `fusion cc` compressed it is quicker
/// than the work of shrinking it; on a Wi-Fi the bytes saved win by far.
/// The speed is the Master's: it measures how fast this node's units
/// reach it ([`fusion_build::delta::Throughput`]) and says it with each
/// answer.
#[derive(Debug, Default)]
struct Costs {
    /// Bytes per second, as the Master last measured it.
    bandwidth: Option<f64>,
    /// Bytes sent that the Master has not taken yet.
    pending: usize,
    /// Last unit sent although the link looked too slow (to keep its
    /// speed measured).
    last_probe: Option<Instant>,
    /// Seconds per byte of the unit as `fusion cc` sent it.
    packing: Option<f64>,
    /// Size against a reference over size alone.
    ratio: Option<f64>,
    units: u64,
    /// Size alone of the last unit weighed, standing for the next one
    /// when it is asked about before it is preprocessed (part 5e.6).
    last_bytes: usize,
}

fn average(old: Option<f64>, new: f64) -> f64 {
    old.map_or(new, |old| old * 0.8 + new * 0.2)
}

impl Costs {
    fn use_reference(&mut self, alone_bytes: usize) -> bool {
        self.units += 1;
        if self.units % MEASURE_EVERY == 0 {
            return true;
        }
        match (self.bandwidth, self.packing, self.ratio) {
            (Some(bandwidth), Some(packing), Some(ratio)) if bandwidth > 0.0 => {
                let bytes = alone_bytes as f64;
                let saved = bytes * (1.0 - ratio).max(0.0) / bandwidth;
                saved > packing * bytes
            }
            // Not measured yet.
            _ => true,
        }
    }

    fn packed(&mut self, alone_bytes: usize, packed_bytes: usize, seconds: f64, referenced: bool) {
        if alone_bytes == 0 {
            return;
        }
        self.packing = Some(average(self.packing, seconds / alone_bytes as f64));
        if referenced {
            self.ratio = Some(average(
                self.ratio,
                packed_bytes as f64 / alone_bytes as f64,
            ));
        }
    }

    /// Whether a unit of `alone_bytes` would reach the Master sooner than
    /// it compiles here (`local_seconds`), behind the bytes already on
    /// their way. On a link that carries a few KB per second, sending is
    /// slower than compiling: the unit stays here, and only every
    /// [`PROBE_EVERY`] one goes anyway, alone on the link, so the speed
    /// stays measured. Not measured yet: sent.
    fn worth_sending(&mut self, alone_bytes: usize, local_seconds: f64, now: Instant) -> bool {
        self.last_bytes = alone_bytes;
        if self.arrives_in_time(alone_bytes, local_seconds) {
            return true;
        }
        let probe = self.probe_due(now);
        if probe {
            self.last_probe = Some(now);
        }
        probe
    }

    /// Whether [`Self::worth_sending`] would send a unit like the last
    /// one, asked before the unit is preprocessed (part 5e.6).
    fn looks_worth(&self, local_seconds: f64, now: Instant) -> bool {
        self.arrives_in_time(self.last_bytes, local_seconds) || self.probe_due(now)
    }

    fn arrives_in_time(&self, alone_bytes: usize, local_seconds: f64) -> bool {
        let Some(bandwidth) = self.bandwidth.filter(|bandwidth| *bandwidth > 0.0) else {
            return true;
        };
        let bytes = alone_bytes as f64 * self.ratio.unwrap_or(1.0).min(1.0);
        (self.pending as f64 + bytes) / bandwidth <= local_seconds
    }

    fn probe_due(&self, now: Instant) -> bool {
        self.pending == 0
            && self
                .last_probe
                .is_none_or(|last| now.saturating_duration_since(last) >= PROBE_EVERY)
    }

    /// The Master's measure of the link.
    fn link(&mut self, bandwidth: f64) {
        if bandwidth > 0.0 {
            self.bandwidth = Some(bandwidth);
        }
    }
}

/// A place in the window, given back when the unit ends in any way.
struct InFlight(Arc<Mutex<Window>>);

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut window = self.0.lock().expect("window lock");
        window.in_flight = window.in_flight.saturating_sub(1);
    }
}

/// Whether a unit's trip to the Master and back (beyond its compilation
/// there) was slow: longer than twice what compiling it here takes (the
/// calibration unit's time stands for that), and at least a second.
fn slow_trip(trip: Duration, local_seconds: f64) -> bool {
    trip.as_secs_f64() > (2.0 * local_seconds).max(1.0)
}

/// A compiler of this machine, packed and timed.
#[derive(Clone, Debug)]
struct Prepared {
    toolchain_id: String,
    local_seconds: f64,
}

#[derive(Default)]
struct Link {
    channel: Option<Channel>,
    /// The Master's last answer about the Workers for builds (`None`
    /// inside: it did not answer in time). Part 5e.6: a build gets it at
    /// once while a new one is asked for, instead of waiting a round
    /// trip that on a bad link takes seconds.
    capacity: Option<Option<CapacityReply>>,
    /// Packages the Master of this connection is known to have.
    on_master: HashSet<String>,
    /// A refusal from the Master was already shown for this connection.
    refusal_shown: bool,
    /// Per compiler identity (the Master decides per compiler): until
    /// when its units compile here without asking (see [`ALONE_FOR`]).
    alone_until: HashMap<String, Instant>,
    /// Units compressed against earlier ones (if the Master negotiated
    /// protocol 5): what the Master of this connection kept.
    bases: Option<Arc<fusion_build::delta::Sender>>,
    /// How many units go to the Master at once on this connection.
    window: Arc<Mutex<Window>>,
    /// What compressing against a reference costs and saves on it.
    costs: Arc<Mutex<Costs>>,
}

struct Inner {
    data_dir: PathBuf,
    link: Mutex<Link>,
    /// Per compiler identity (packing is slow and its result does not
    /// change; a compiler that cannot be packed stays so).
    prepared: tokio::sync::Mutex<HashMap<String, Result<Prepared, String>>>,
    /// Held while a package is checked or sent, so that it goes once.
    upload: Arc<tokio::sync::Mutex<()>>,
    /// When the first package sent started.
    upload_started: Mutex<Option<Instant>>,
    /// Part 5e.6: units this Worker tells to compile on this machine wait
    /// for one of its threads (as the Master's own builds do): a build
    /// launched with a high -j on a slow link would otherwise run all of
    /// them at once and fight for the CPU.
    turns: Arc<tokio::sync::Semaphore>,
}

/// Relays builds to the Master while the Worker is connected.
#[derive(Clone)]
pub(crate) struct Relay(Arc<Inner>);

impl Relay {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self(Arc::new(Inner {
            data_dir,
            link: Mutex::new(Link::default()),
            prepared: tokio::sync::Mutex::new(HashMap::new()),
            upload: Arc::new(tokio::sync::Mutex::new(())),
            upload_started: Mutex::new(None),
            turns: Arc::new(tokio::sync::Semaphore::new(cpus_here())),
        }))
    }

    /// The Worker reached its Master over `channel`.
    pub(crate) fn connected(&self, channel: Channel, protocol: u32) {
        *self.0.link.lock().expect("link lock") = Link {
            channel: Some(channel),
            bases: (protocol >= protocol::SOURCE_BASES)
                .then(|| Arc::new(fusion_build::delta::Sender::default())),
            ..Link::default()
        };
    }

    /// The same Master, with this Worker's new certificate: units in flight
    /// end over the old connection.
    pub(crate) fn renewed(&self, channel: Channel) {
        let bases = self.0.link.lock().expect("link lock").bases.is_some();
        self.connected(channel, if bases { protocol::SOURCE_BASES } else { 0 });
    }

    fn bases(&self) -> Option<(Arc<fusion_build::delta::Sender>, Arc<Mutex<Costs>>)> {
        let link = self.0.link.lock().expect("link lock");
        link.bases
            .clone()
            .map(|bases| (bases, Arc::clone(&link.costs)))
    }

    /// A place for one more unit in flight to the Master, if there is one.
    fn admit(&self) -> Option<InFlight> {
        let window = Arc::clone(&self.0.link.lock().expect("link lock").window);
        let admitted = window.lock().expect("window lock").admit();
        admitted.then_some(InFlight(window))
    }

    /// The connection ended: units are compiled here until it is back.
    pub(crate) fn disconnected(&self) {
        *self.0.link.lock().expect("link lock") = Link::default();
    }

    fn channel(&self) -> Option<Channel> {
        self.0.link.lock().expect("link lock").channel.clone()
    }

    /// Whether the Master said moments ago that nobody can help with the
    /// units of this compiler.
    fn alone_now(&self, compiler_identity: &str) -> bool {
        self.0
            .link
            .lock()
            .expect("link lock")
            .alone_until
            .get(compiler_identity)
            .is_some_and(|until| Instant::now() < *until)
    }

    fn mark_alone(&self, compiler_identity: &str) {
        self.0
            .link
            .lock()
            .expect("link lock")
            .alone_until
            .insert(compiler_identity.to_owned(), Instant::now() + ALONE_FOR);
    }

    /// Shows a refusal from the Master once per connection, on the
    /// Worker's output: `fusion cc` compiles here without a word.
    fn show_refusal(&self, reason: &str) {
        let first = {
            let mut link = self.0.link.lock().expect("link lock");
            !std::mem::replace(&mut link.refusal_shown, true)
        };
        if first {
            say!(
                "{}",
                fusion_i18n::t!(
                    "A build on this machine compiles only here: {reason}",
                    "Un build en este equipo compila solo aquí: {reason}"
                )
            );
        }
    }

    /// Packs and times a compiler of this machine, once.
    async fn prepare(&self, compiler: &str, identity: &str) -> Result<Prepared, String> {
        let mut prepared = self.0.prepared.lock().await;
        if let Some(known) = prepared.get(identity) {
            return known.clone();
        }
        let data_dir = self.0.data_dir.clone();
        let compiler = PathBuf::from(compiler);
        let wanted = identity.to_owned();
        let packing = tokio::task::spawn_blocking(move || -> anyhow::Result<Prepared> {
            let real = std::fs::canonicalize(&compiler)?;
            anyhow::ensure!(
                fusion_build::compiler::identity_uncached(&real)? == wanted,
                "{}",
                fusion_i18n::t!(
                    "the compiler changed while the build started",
                    "el compilador cambió mientras empezaba la compilación"
                )
            );
            let store = data_dir.join("build-toolchains");
            let toolchain_id = match toolchain::find_by_identity(&store, &wanted)? {
                Some(id) => id,
                None => {
                    say!(
                        "{}",
                        fusion_i18n::t!(
                            "Packing {} for builds through the Master…",
                            "Empaquetando {} para los builds a través del Master…",
                            real.display()
                        )
                    );
                    let package = toolchain::pack(&real)?;
                    toolchain::store(&package, &store)?;
                    package.id
                }
            };
            let cache = Cache::open(data_dir.join("calibration"));
            let local_seconds = calibration::local(&cache, &real, &wanted)?;
            Ok(Prepared {
                toolchain_id,
                local_seconds,
            })
        })
        .await;
        match packing {
            Ok(result) => {
                let result = result.map_err(|error| format!("{error:#}"));
                prepared.insert(identity.to_owned(), result.clone());
                result
            }
            // A crash of the packing task is not a lasting answer.
            Err(error) => Err(error.to_string()),
        }
    }

    /// `Ok` once the Master has the package. It goes in the background and
    /// units wait for it at most UPLOAD_WAIT from its start, then compile
    /// here: on a slow link it can take minutes (part 5e.6).
    async fn ensure_on_master(&self, channel: &Channel, id: &str) -> Result<(), String> {
        const UPLOAD_WAIT: Duration = Duration::from_secs(5);
        if self.on_master(id) {
            return Ok(());
        }
        if let Ok(guard) = Arc::clone(&self.0.upload).try_lock_owned() {
            // Only the first try is waited for: after a failed one, a
            // slow link would make every retry stall the build again.
            self.0
                .upload_started
                .lock()
                .expect("upload lock")
                .get_or_insert_with(Instant::now);
            let relay = self.clone();
            let channel = channel.clone();
            let id = id.to_owned();
            tokio::spawn(async move {
                let _upload = guard;
                if let Err(reason) = relay.upload(&channel, &id).await {
                    say!(
                        "{}",
                        fusion_i18n::t!(
                            "The compiler package did not reach the Master: {reason}",
                            "El paquete del compilador no llegó al Master: {reason}"
                        )
                    );
                }
            });
        }
        let started = *self.0.upload_started.lock().expect("upload lock");
        let wait = started.map_or(Duration::ZERO, |at| {
            (at + UPLOAD_WAIT).saturating_duration_since(Instant::now())
        });
        let _ = tokio::time::timeout(wait, self.0.upload.lock()).await;
        if self.on_master(id) {
            return Ok(());
        }
        Err(fusion_i18n::t!(
            "the compiler package is still on its way to the Master",
            "el paquete del compilador aún va de camino al Master"
        ))
    }

    fn on_master(&self, id: &str) -> bool {
        self.0
            .link
            .lock()
            .expect("link lock")
            .on_master
            .contains(id)
    }

    /// Sends the package unless the Master has it already.
    async fn upload(&self, channel: &Channel, id: &str) -> Result<(), String> {
        if self.on_master(id) {
            return Ok(());
        }
        let mut client = RemoteBuildServiceClient::new(channel.clone())
            .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
            .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES);
        let stored = client
            .has_toolchain(ToolchainRequest {
                toolchain_id: id.to_owned(),
            })
            .await
            .map_err(|status| self.describe(&status))?
            .into_inner()
            .stored;
        if !stored {
            let path = self
                .0
                .data_dir
                .join("build-toolchains")
                .join(format!("{id}.ftc"));
            let data = Arc::new(
                tokio::fs::read(&path)
                    .await
                    .map_err(|error| format!("reading {}: {error}", path.display()))?,
            );
            say!(
                "{}",
                fusion_i18n::t!(
                    "Sending compiler package {} to the Master ({:.1} MB)…",
                    "Mandando el paquete del compilador {} al Master ({:.1} MB)…",
                    id.get(..12).unwrap_or(id),
                    data.len() as f64 / 1e6
                )
            );
            let count = data.len().div_ceil(CHUNK_BYTES).max(1);
            let id_first = id.to_owned();
            let chunks = tokio_stream::iter((0..count).map(move |index| {
                let start = index * CHUNK_BYTES;
                let end = (start + CHUNK_BYTES).min(data.len());
                ToolchainUpload {
                    toolchain_id: if index == 0 {
                        id_first.clone()
                    } else {
                        String::new()
                    },
                    data: data[start..end].to_vec(),
                }
            }));
            client
                .upload_toolchain(chunks)
                .await
                .map_err(|status| self.describe(&status))?;
        }
        self.0
            .link
            .lock()
            .expect("link lock")
            .on_master
            .insert(id.to_owned());
        Ok(())
    }

    /// A Master error as a reason to compile here; refusals are shown.
    fn describe(&self, status: &Status) -> String {
        let reason = match status.code() {
            tonic::Code::Unimplemented => {
                fusion_i18n::t!(
                    "the Master runs a Fusion without builds from other nodes",
                    "el Master usa un Fusion sin compilaciones de otros nodos"
                )
            }
            _ => status.message().to_owned(),
        };
        if matches!(
            status.code(),
            tonic::Code::PermissionDenied | tonic::Code::Unimplemented
        ) {
            self.show_refusal(&reason);
        }
        reason
    }

    /// Relays one unit. `Err` (a reason to compile here) only before the
    /// client got anything from the Master.
    /// The channel and the compiler package, once the Master has it.
    async fn ready(&self, request: &PlaceRequest) -> Result<(Channel, Prepared), String> {
        let channel = self.channel().ok_or_else(|| {
            fusion_i18n::t!(
                "this Worker is not connected to its Master",
                "este Worker no está conectado a su Master"
            )
        })?;
        let prepared = self
            .prepare(&request.compiler, &request.compiler_identity)
            .await?;
        self.ensure_on_master(&channel, &prepared.toolchain_id)
            .await?;
        Ok((channel, prepared))
    }

    /// Part 5e.6: asked before the client preprocesses the unit. `Err` (a
    /// reason to compile there from the source) when it would not be sent
    /// anyway: on a slow link, preprocessing it for nothing costs a third
    /// more than compiling it.
    async fn worth_asking(&self, request: &PlaceRequest) -> Result<(), String> {
        let (_, prepared) = self.ready(request).await?;
        let worth = self.bases().is_none_or(|(_, link_costs)| {
            link_costs
                .lock()
                .expect("costs lock")
                .looks_worth(prepared.local_seconds, Instant::now())
        });
        if !worth {
            return Err(fusion_i18n::t!(
                "the link to the Master is slower than compiling here",
                "la conexión con el Master es más lenta que compilar aquí"
            ));
        }
        Ok(())
    }

    async fn relay(
        &self,
        mut request: PlaceRequest,
        inbound: &mut Option<Streaming<PlaceMessage>>,
        out: &mpsc::Sender<Result<PlaceReply, Status>>,
        in_flight: InFlight,
    ) -> Result<(), String> {
        let window = Arc::clone(&in_flight.0);
        // Held while the unit uses the link: until the Master answers.
        let mut in_flight = Some(in_flight);
        let (channel, prepared) = self.ready(&request).await?;
        let identity = request.compiler_identity.clone();
        // A link that would take longer to carry the unit than this
        // machine takes to compile it.
        if let (Some((_, link_costs)), Some(unit)) = (self.bases(), request.unit.as_ref()) {
            let worth = link_costs.lock().expect("costs lock").worth_sending(
                unit.source_zstd.len(),
                prepared.local_seconds,
                Instant::now(),
            );
            if !worth {
                return Err(fusion_i18n::t!(
                    "the link to the Master is slower than compiling here",
                    "la conexión con el Master es más lenta que compilar aquí"
                ));
            }
        }
        // Against what the Master kept of this compiler's units: most of a
        // unit is the same headers as the last one.
        let costs: Option<Arc<Mutex<Costs>>>;
        let packed = match (self.bases(), request.unit.take()) {
            (Some((bases, link_costs)), Some(unit))
                if link_costs
                    .lock()
                    .expect("costs lock")
                    .use_reference(unit.source_zstd.len()) =>
            {
                // Trees and preprocessed code do not resemble each other.
                let slot = format!(
                    "{}:{}:{}",
                    prepared.toolchain_id,
                    unit.cxx,
                    unit.tree.is_some()
                );
                let alone = unit.source_zstd.len();
                let started = Instant::now();
                let (unit, keep) = tokio::task::spawn_blocking({
                    let bases = Arc::clone(&bases);
                    let slot = slot.clone();
                    move || pack(&bases, &slot, unit)
                })
                .await
                .map_err(|error| format!("compressing the unit: {error}"))??;
                link_costs.lock().expect("costs lock").packed(
                    alone,
                    unit.source_zstd.len(),
                    started.elapsed().as_secs_f64(),
                    !unit.source_base.is_empty(),
                );
                request.unit = Some(unit);
                costs = Some(link_costs);
                Some((bases, slot, keep))
            }
            (bases, unit) => {
                costs = bases.map(|(_, costs)| costs);
                request.unit = unit;
                None
            }
        };
        request.toolchain_id = prepared.toolchain_id;
        request.local_seconds = prepared.local_seconds;
        let request_seconds = prepared.local_seconds;
        request.local_slots = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .try_into()
            .unwrap_or(u32::MAX);
        let unit_bytes = request
            .unit
            .as_ref()
            .map_or(0, |unit| unit.source_zstd.len());
        let first = PlaceMessage {
            kind: Some(place_message::Kind::Request(request)),
        };
        // What the client sends next (its LocalDone) follows the unit; a
        // broken client stream simply ends it. The client's stream is
        // taken only once the Master took the call: before, a refusal
        // leaves it here for a turn of this machine.
        let (to_master, outbound) = mpsc::channel(2);
        let _ = to_master.try_send(first);
        let outbound = tokio_stream::wrappers::ReceiverStream::new(outbound);
        let mut client = RemoteBuildServiceClient::new(channel)
            .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
            .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES);
        let local_seconds = request_seconds;
        // Counted until the Master has taken the unit.
        let pending = costs
            .as_ref()
            .map(|costs| Pending::new(Arc::clone(costs), unit_bytes));
        let sent = Instant::now();
        let observe = |slow: bool| {
            window
                .lock()
                .expect("window lock")
                .observe(slow, Instant::now());
        };
        let mut replies = match client.place(outbound).await {
            Ok(replies) => {
                // The Master answers once it has taken the whole unit.
                let measured = replies
                    .metadata()
                    .get(fusion_build::delta::LINK_HEADER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<f64>().ok());
                if let (Some(costs), Some(bandwidth)) = (&costs, measured) {
                    costs.lock().expect("costs lock").link(bandwidth);
                }
                if let Some(inbound) = inbound.take() {
                    tokio::spawn(async move {
                        let mut inbound = inbound.map_while(Result::ok);
                        while let Some(message) = inbound.next().await {
                            if to_master.send(message).await.is_err() {
                                break;
                            }
                        }
                    });
                }
                replies.into_inner()
            }
            Err(status) => {
                observe(true);
                if status
                    .message()
                    .starts_with(fusion_build::delta::UNKNOWN_BASE)
                {
                    // The Master lost what it kept: start over.
                    if let Some((bases, slot, _)) = &packed {
                        bases.forget(slot);
                    }
                }
                return Err(self.describe(&status));
            }
        };
        drop(pending);
        // The Master answers only after it opened (and kept) the unit.
        if let Some((bases, slot, Some(id))) = &packed {
            bases.arrived(slot, id);
        }
        let mut answered = false;
        loop {
            tokio::select! {
                reply = replies.message() => match reply {
                    Ok(Some(reply)) => {
                        // The trip of a unit compiled elsewhere: all the
                        // wait but its compilation there. (A unit placed
                        // here may wait for a free slot of this machine:
                        // that says nothing about the link.)
                        if let (false, Some(place_reply::Kind::Result(result))) =
                            (answered, &reply.kind)
                        {
                            let trip = sent
                                .elapsed()
                                .saturating_sub(Duration::from_millis(result.run_millis));
                            observe(slow_trip(trip, local_seconds));
                        }
                        answered = true;
                        // Placed here: the unit no longer uses the link.
                        if matches!(&reply.kind, Some(place_reply::Kind::Here(_))) {
                            in_flight.take();
                        }
                        if matches!(
                            &reply.kind,
                            Some(place_reply::Kind::Here(CompileHere { alone: true, .. }))
                        ) {
                            self.mark_alone(&identity);
                        }
                        if out.send(Ok(reply)).await.is_err() {
                            return Ok(());
                        }
                    }
                    Ok(None) => return Ok(()),
                    Err(status) if !answered => {
                        observe(true);
                        return Err(self.describe(&status));
                    }
                    Err(status) => {
                        let _ = out.send(Err(status)).await;
                        return Ok(());
                    }
                },
                // `fusion cc` went away: dropping the call tells the Master.
                () = out.closed() => return Ok(()),
            }
        }
    }
}

#[tonic::async_trait]
impl BuildService for Relay {
    async fn compile_unit(
        &self,
        _request: Request<UnitRequest>,
    ) -> Result<Response<UnitResult>, Status> {
        Err(Status::unimplemented(fusion_i18n::t!(
            "single units are compiled from the Master (fusion unit compile)",
            "las unidades sueltas se compilan desde el Master (fusion unit compile)"
        )))
    }

    /// This machine's processors and, if its Master answers in a moment,
    /// what the Workers that can take its units compile at once.
    async fn capacity(
        &self,
        _request: Request<CapacityRequest>,
    ) -> Result<Response<CapacityReply>, Status> {
        let here = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .try_into()
            .unwrap_or(u32::MAX);
        let mut reply = CapacityReply {
            slots: here,
            workers: 0,
            trees: false,
        };
        if let Some(channel) = self.channel() {
            let relay = self.clone();
            // A Master from before protocol 5, or one that does not answer:
            // only this machine is counted. A second at most: a link that
            // takes longer (3 s on a bad Wi-Fi busy with the compiler
            // package) would not carry the units anyway.
            let ask = async move {
                let mut client = RemoteBuildServiceClient::new(channel);
                let asked = tokio::time::timeout(
                    Duration::from_secs(1),
                    client.capacity(CapacityRequest {}),
                )
                .await;
                let remote = match asked {
                    Ok(Ok(remote)) => Some(remote.into_inner()),
                    _ => None,
                };
                relay.0.link.lock().expect("link lock").capacity = Some(remote);
                remote
            };
            let known = self.0.link.lock().expect("link lock").capacity;
            let remote = match known {
                Some(remote) => {
                    tokio::spawn(ask);
                    remote
                }
                None => ask.await,
            };
            if let Some(remote) = remote {
                reply.slots = reply.slots.saturating_add(remote.slots);
                reply.workers = remote.workers;
                reply.trees = remote.trees;
            }
        }
        Ok(Response::new(reply))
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
        let (out, replies) = mpsc::channel(2);
        let relay = self.clone();
        if self.alone_now(&request.compiler_identity) {
            tokio::spawn(async move {
                let reason = "no other machine can take units of this build".to_owned();
                relay.here(reason, true, Some(inbound), &out).await;
            });
            return Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
                replies,
            )));
        }
        if asking {
            tokio::spawn(async move {
                if let Err(reason) = relay.worth_asking(&request).await {
                    relay.here(reason, false, Some(inbound), &out).await;
                    return;
                }
                let send = PlaceReply {
                    kind: Some(place_reply::Kind::Send(SendUnit {})),
                };
                if out.send(Ok(send)).await.is_err() {
                    return;
                }
                // The unit's code follows the question.
                if let Ok(Some(PlaceMessage {
                    kind: Some(place_message::Kind::Unit(unit)),
                })) = inbound.message().await
                {
                    let mut request = request;
                    request.unit = Some(unit);
                    relay.forward(request, inbound, out).await;
                }
            });
        } else {
            tokio::spawn(async move { relay.forward(request, inbound, out).await });
        }
        Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
            replies,
        )))
    }
}

impl Relay {
    /// Relays the unit, or tells the client to compile it there.
    async fn forward(
        &self,
        request: PlaceRequest,
        inbound: Streaming<PlaceMessage>,
        out: mpsc::Sender<Result<PlaceReply, Status>>,
    ) {
        let mut inbound = Some(inbound);
        // The link carries as many units as it takes in good time; the
        // rest compile here.
        let reason = match self.admit() {
            None => fusion_i18n::t!(
                "the link to the Master is busy or slow",
                "la conexión con el Master está ocupada o es lenta"
            ),
            Some(in_flight) => match self.relay(request, &mut inbound, &out, in_flight).await {
                Ok(()) => return,
                Err(reason) => reason,
            },
        };
        self.here(reason, false, inbound, &out).await;
    }

    /// Tells the client to compile the unit there, once one of this
    /// machine's turns is free, and keeps the turn until the client says
    /// it is done or goes away.
    // shortcut: without the client's stream (the Master failed after it
    // took the call) no turn is kept; rare, fine until it shows.
    async fn here(
        &self,
        reason: String,
        alone: bool,
        inbound: Option<Streaming<PlaceMessage>>,
        out: &mpsc::Sender<Result<PlaceReply, Status>>,
    ) {
        let turn = match &inbound {
            Some(_) => Arc::clone(&self.0.turns).acquire_owned().await.ok(),
            None => None,
        };
        let here = PlaceReply {
            kind: Some(place_reply::Kind::Here(CompileHere { reason, alone })),
        };
        if out.send(Ok(here)).await.is_err() {
            return;
        }
        if let Some(mut inbound) = inbound {
            let _ = inbound.message().await;
        }
        drop(turn);
    }
}

/// The threads this process may run on, as `nproc` counts them: what
/// `make -j$(nproc)` would use without Fusion. (The standard library's
/// count also rounds a CPU quota down: 1 on a box limited to 1.4 CPUs.)
fn cpus_here() -> usize {
    use nix::sched::{CpuSet, sched_getaffinity};
    sched_getaffinity(nix::unistd::Pid::from_raw(0))
        .map(|set| {
            (0..CpuSet::count())
                .filter(|&cpu| set.is_set(cpu).unwrap_or(false))
                .count()
        })
        .unwrap_or(0)
        .max(1)
}

/// Recompresses a unit from `fusion cc` (alone) against what the Master
/// kept; returns it and, if the Master must keep it, its id.
fn pack(
    bases: &fusion_build::delta::Sender,
    slot: &str,
    mut unit: fusion_proto::v1::CompileUnit,
) -> Result<(fusion_proto::v1::CompileUnit, Option<String>), String> {
    if !unit.source_base.is_empty() || unit.keep_as_base {
        return Err(fusion_i18n::t!(
            "fusion cc sent a unit compressed against another",
            "fusion cc mandó una unidad comprimida respecto a otra"
        ));
    }
    if unit.source_size > MAX_UNIT_SOURCE {
        return Err(fusion_i18n::t!(
            "the preprocessed unit is too large",
            "la unidad preprocesada es demasiado grande"
        ));
    }
    let source = fusion_build::delta::decompress(&unit.source_zstd, None, unit.source_size)?;
    // A tree also carries, once, the files of earlier trees that the
    // reference lacks: the next ones then find all their headers in it.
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

/// Largest unit the relay recompresses (the Worker's own bound).
const MAX_UNIT_SOURCE: u64 = 512 << 20;

/// Removes the socket when the Worker stops.
pub(crate) struct SocketGuard(PathBuf);

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Opens the socket (only this user can use it) and serves it in the
/// background. Without it the Worker runs as before; builds compile here.
pub(crate) fn start(relay: Relay) -> Option<(tokio::task::JoinHandle<()>, SocketGuard)> {
    let path = socket_path(&relay.0.data_dir);
    if std::os::unix::net::UnixStream::connect(&path).is_ok() {
        say_err!(
            "{}",
            fusion_i18n::t!(
                "WARNING: another Worker serves builds on {}; this one does not.",
                "AVISO: otro Worker atiende las compilaciones en {}; este no.",
                path.display()
            )
        );
        return None;
    }
    // Private from the start; replaces a socket left by a Worker that did
    // not stop cleanly.
    let listener = match fusion_build::socket::bind_private(&path) {
        Ok(listener) => listener,
        Err(error) => {
            say_err!(
                "{}",
                fusion_i18n::t!(
                    "WARNING: builds from this machine cannot use the Master: cannot create {}: {error}",
                    "AVISO: las compilaciones de este equipo no pueden usar el Master: no se puede crear {}: {error}",
                    path.display()
                )
            );
            return None;
        }
    };
    let guard = SocketGuard(path);
    let task = tokio::spawn(async move {
        let result = tonic::transport::Server::builder()
            .add_service(
                BuildServiceServer::new(relay)
                    .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
                    .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES),
            )
            .serve_with_incoming(tokio_stream::wrappers::UnixListenerStream::new(listener))
            .await;
        if let Err(error) = result {
            say_err!(
                "{}",
                fusion_i18n::t!(
                    "Builds from this machine stopped using the Master: {error}",
                    "Los builds de este equipo dejaron de usar el Master: {error}"
                )
            );
        }
    });
    Some((task, guard))
}

#[cfg(test)]
mod window_tests {
    use super::*;

    #[test]
    fn the_window_grows_on_a_good_link_and_shrinks_on_a_slow_one() {
        let start = Instant::now();
        let mut window = Window::default();
        // As many as it allows, then no more until one comes back.
        let allowed = (0..100).take_while(|_| window.admit()).count();
        assert_eq!(allowed, START_WINDOW as usize);
        window.in_flight -= 1;
        window.observe(false, start);
        assert!(window.admit() && window.admit());
        assert!(!window.admit());
        // Slow: halved, once for all the units of the same moment.
        window.observe(true, start);
        assert_eq!(window.size, (START_WINDOW + 1.0) / 2.0);
        window.observe(true, start + Duration::from_millis(500));
        assert_eq!(window.size, (START_WINDOW + 1.0) / 2.0);
        for second in 1..=10 {
            window.observe(true, start + Duration::from_secs(second));
        }
        assert_eq!(window.size, 1.0, "never below one unit");
        window.in_flight = 0;
        assert!(window.admit() && !window.admit());
        // A good link brings it back, up to the most.
        for _ in 0..1000 {
            window.observe(false, start);
        }
        assert_eq!(window.size, MAX_WINDOW);
    }

    #[test]
    fn a_trip_is_slow_beyond_twice_a_local_compilation() {
        // A machine that compiles the calibration unit in 1.2 s.
        assert!(!slow_trip(Duration::from_millis(300), 1.2));
        assert!(!slow_trip(Duration::from_millis(2300), 1.2));
        assert!(slow_trip(Duration::from_millis(2500), 1.2));
        // A fast machine still allows a second.
        assert!(!slow_trip(Duration::from_millis(900), 0.2));
        assert!(slow_trip(Duration::from_millis(1100), 0.2));
    }

    #[test]
    fn references_are_used_where_the_bytes_they_save_take_longer_than_the_work() {
        // A unit of 640 KB alone, 130 KB against a reference, 12 ms to pack.
        let measured = |bandwidth: f64| {
            let mut costs = Costs::default();
            assert!(costs.use_reference(640_000), "not measured yet");
            costs.packed(640_000, 130_000, 0.012, true);
            costs.link(bandwidth);
            costs
        };
        // Gigabit cable (~100 MB/s): sending 510 KB more takes 5 ms.
        let mut cable = measured(100e6);
        let choices: Vec<bool> = (0..32).map(|_| cable.use_reference(640_000)).collect();
        assert_eq!(
            choices.iter().filter(|used| **used).count(),
            2,
            "only to keep measuring: {choices:?}"
        );
        // Wi-Fi (~3 MB/s): 170 ms more.
        let mut wifi = measured(3e6);
        assert!((0..32).all(|_| wifi.use_reference(640_000)));
    }

    #[test]
    fn this_machine_has_at_least_one_thread() {
        assert!(cpus_here() >= 1);
    }

    #[test]
    fn a_unit_stays_here_when_the_link_would_carry_it_slower_than_compiling_it() {
        let now = Instant::now();
        // Not measured yet: sent.
        let mut costs = Costs::default();
        assert!(costs.worth_sending(640_000, 0.5, now));
        // A cable (200 MB/s): units of 640 KB arrive in 3 ms, even behind
        // 16 others.
        costs.link(200e6);
        costs.pending = 16 * 640_000;
        assert!(costs.worth_sending(640_000, 0.5, now));
        // A poor Wi-Fi (40 KB/s), units of 130 KB against a reference
        // (3 s each) and 0.5 s to compile one here: they stay here, but
        // with nothing on its way, one goes every few seconds to keep the
        // link measured.
        let mut poor = Costs::default();
        poor.packed(640_000, 130_000, 0.012, true);
        poor.link(40e3);
        assert!(poor.worth_sending(640_000, 0.5, now), "first probe");
        poor.pending = 130_000;
        assert!(!poor.worth_sending(640_000, 0.5, now + PROBE_EVERY));
        poor.pending = 0;
        assert!(!poor.worth_sending(640_000, 0.5, now + Duration::from_secs(1)));
        assert!(poor.worth_sending(640_000, 0.5, now + PROBE_EVERY));
        // A slower machine (3 s per unit) still sends them.
        assert!(poor.worth_sending(640_000, 3.5, now + Duration::from_secs(6)));
        // Asked before preprocessing, the last unit stands for the next
        // one; asking does not use up the probe.
        poor.pending = 0;
        let later = now + Duration::from_secs(7);
        assert!(!poor.looks_worth(0.5, later));
        assert!(poor.looks_worth(3.5, later));
        assert!(poor.looks_worth(0.5, now + 2 * PROBE_EVERY));
        assert!(poor.looks_worth(0.5, now + 2 * PROBE_EVERY));
        // Bytes counted while on their way, given back however it ends.
        let shared = Arc::new(Mutex::new(Costs::default()));
        {
            let _on_its_way = Pending::new(Arc::clone(&shared), 1000);
            assert_eq!(shared.lock().expect("costs").pending, 1000);
        }
        assert_eq!(shared.lock().expect("costs").pending, 0);
    }

    #[test]
    fn places_in_the_window_are_given_back_however_the_unit_ends() {
        let window = Arc::new(Mutex::new(Window::default()));
        let held: Vec<InFlight> = (0..3)
            .map(|_| {
                assert!(window.lock().expect("window").admit());
                InFlight(Arc::clone(&window))
            })
            .collect();
        assert_eq!(window.lock().expect("window").in_flight, 3);
        drop(held);
        assert_eq!(window.lock().expect("window").in_flight, 0);
    }
}
