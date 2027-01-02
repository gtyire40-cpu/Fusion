/// Prints a line on the Worker's output. Whoever reads it may be gone (a
/// `tee` that died, a closed terminal): then the line is lost, but the
/// Worker and its jobs go on (`println!` would panic).
macro_rules! say {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

/// [`say!`] for the error output.
macro_rules! say_err {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

mod ahead;
pub mod apps;
pub mod artifacts;
pub mod benchmark;
pub mod build_relay;
pub mod closed_root;
pub mod compile;
pub mod dashboard;
pub mod executor;
mod finished;
mod games;
mod helps;
pub mod isolation;
pub mod job_types;
mod launch;
pub mod limits;
pub mod mpi;
pub mod net;
mod observe;
pub mod owner;
mod prefer;
mod renewal;
pub mod sandbox;
pub mod shaders;
pub mod types_d;
pub mod upkeep;

use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
    fmt, fs,
    net::{IpAddr, SocketAddr},
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use fusion_discovery::{
    ConnectionType, HardwareProbe, HardwareSnapshot,
    mdns::{self, DiscoveredMaster, MasterAddress},
};
use fusion_i18n::t;
use fusion_network::{
    MASTER_SERVER_NAME, code_pairing, create_worker_csr, default_data_dir, protocol,
    tonic_ca_certificate, tonic_identity, verify_fingerprint, write_private_file,
};
use fusion_proto::v1::{
    CodePairingFinish, CodePairingStart, CompileSupport, ConnectionType as ProtoConnectionType,
    CpuCapabilities as ProtoCpuCapabilities, HeartbeatRequest, JobBudget, JobSupport,
    MasterJobCommand, MemoryCapabilities as ProtoMemoryCapabilities,
    NetworkInterface as ProtoNetworkInterface, NodeCapabilities as ProtoNodeCapabilities,
    NodeRegister, PairingRequest, PairingState, PairingStatusRequest, RenewRequest, ResourceUpdate,
    ToolchainRequest, WorkerJobEvent, code_pairing_service_client::CodePairingServiceClient,
    job_service_client::JobServiceClient, master_job_command::Command,
    node_service_client::NodeServiceClient, pairing_service_client::PairingServiceClient,
    worker_job_event::Event as JobEvent,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
    time::Instant,
};
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::{Channel, ClientTlsConfig, Endpoint};
use uuid::Uuid;

use crate::{
    executor::{ExecutionPolicy, Executor},
    job_types::JobRegistry,
    limits::LimitOptions,
};

/// Hidden first argument that turns the binary into the job launcher shim.
pub const JOB_EXEC_SHIM_ARG: &str = "__fusion-job-exec";

/// Must be called first in `main`, before any runtime starts. When the
/// process was started as `<binary> __fusion-job-exec <cgroup.procs> <program>
/// [args...]`, it joins the job cgroup and execs the program; otherwise it
/// returns immediately. Joining before exec means no part of the job ever
/// runs outside its limits.
pub fn maybe_run_job_exec_shim() {
    use std::os::unix::process::CommandExt;

    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(JOB_EXEC_SHIM_ARG)) {
        return;
    }
    let (Some(procs_file), Some(program)) = (args.next(), args.next()) else {
        say_err!(
            "{}",
            fusion_i18n::t!(
                "fusion: invalid job launcher invocation",
                "fusion: llamada no válida al lanzador de trabajos"
            )
        );
        std::process::exit(126);
    };
    if let Err(error) = fs::write(&procs_file, "0") {
        say_err!(
            "{}",
            fusion_i18n::t!(
                "fusion: could not place the job in its cgroup ({}): {error}",
                "fusion: no se pudo meter el trabajo en su cgroup ({}): {error}",
                Path::new(&procs_file).display()
            )
        );
        std::process::exit(126);
    }
    let error = std::process::Command::new(&program).args(args).exec();
    say_err!(
        "{}",
        fusion_i18n::t!(
            "fusion: could not start {}: {error}",
            "fusion: no se pudo arrancar {}: {error}",
            Path::new(&program).display()
        )
    );
    std::process::exit(127);
}

const PAIRING_PORT: u16 = 50051;
const NODE_PORT: u16 = 50052;
const CA_PORT: u16 = 50053;
const CODE_PAIRING_PORT: u16 = 50054;
const WORKER_IDENTITY_FILE: &str = "worker-identity.json";

/// Whether a Worker with this data directory has paired already (its
/// identity is saved): `fusion worker install` needs one that has.
pub fn is_paired(data_dir: &Path) -> bool {
    data_dir.join(WORKER_IDENTITY_FILE).is_file()
}

/// For `fusion doctor`: this Worker's name, the addresses where it last
/// reached its Master and the Master's node port. None if it never paired.
pub fn paired_master(data_dir: &Path) -> Result<Option<(String, Vec<IpAddr>, u16)>> {
    Ok(load_worker_identity(data_dir)?.map(|identity| {
        (
            identity.node_name,
            identity.last_master_addresses,
            identity.last_master_node_port.unwrap_or(NODE_PORT),
        )
    }))
}
const RECONNECT_DELAY: Duration = Duration::from_secs(5);
/// After leaving on purpose ([`Retell`]): short, yet a type that keeps
/// changing cannot make it reconnect in a tight loop.
const RETELL_DELAY: Duration = Duration::from_millis(250);
/// Time to establish one connection (TCP and TLS) to one address.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
/// Announced addresses tried per Master and attempt.
const MAX_ANNOUNCED_ADDRESSES: usize = 8;
/// Free places in the event queue before handling a command (it sends a
/// few events itself), and how long to wait for them.
const EVENT_ROOM: usize = 16;
const EVENT_WAIT: Duration = Duration::from_secs(60);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(10);
/// The least memory the Master may leave for this Worker's jobs.
const MIN_MASTER_BUDGET_MEMORY: u64 = 64 * 1024 * 1024;
/// Heartbeats missed in a row that end the connection. One slow answer is
/// not a lost Master (the HTTP/2 keepalive detects a dead connection).
const MAX_MISSED_HEARTBEATS: u32 = 3;
/// How long running jobs are kept after losing the Master (protocol 4): if
/// it comes back in time, they are handed back to it; otherwise they stop.
const JOB_GRACE: Duration = Duration::from_secs(120);
/// The least left after losing the Master or waking from a suspension (which
/// counts in [`JOB_GRACE`]): time for the network and the Master to come back.
const WAKE_GRACE: Duration = Duration::from_secs(30);

/// How long this machine has been suspended since it started: the clock of
/// `Instant` and of tokio's timers stops meanwhile.
fn time_asleep() -> Duration {
    use nix::time::{ClockId, clock_gettime};
    let read = |clock| clock_gettime(clock).map_or(Duration::ZERO, Duration::from);
    let awake = read(ClockId::CLOCK_MONOTONIC);
    read(ClockId::CLOCK_BOOTTIME).saturating_sub(awake)
}

/// Whether the kept jobs stop, `waited` awake and `asleep` after the last
/// answer of the Master, which gave them up meanwhile. `woke`: since the last
/// suspension, if there was one meanwhile.
fn grace_over(waited: Duration, asleep: Duration, woke: Duration) -> bool {
    waited + asleep >= JOB_GRACE && waited.min(woke) >= WAKE_GRACE
}

#[derive(Debug, Subcommand)]
pub enum TypesCommand {
    /// Add a job type from its sheet (a JSON file that describes a command): shows the whole command and what a job may choose, and asks before authorising it on this machine. Being tried out: the format may change.
    Add {
        /// The sheet.
        sheet: PathBuf,
        /// Absolute path of the program it runs here.
        #[arg(long)]
        program: PathBuf,
        /// Longest time a job of it may take, in seconds.
        #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..))]
        max_timeout: Option<u64>,
        /// A folder it can read, besides the system's. Repeat it for more.
        #[arg(long, value_name = "FOLDER")]
        read_only: Vec<PathBuf>,
        /// Show it nothing else of the system: only its program, the libraries it uses and the --read-only folders. If its sheet is cacheable, its results also depend on what is in those folders.
        #[arg(long)]
        closed_root: bool,
        /// Authorise it without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Remove a sheet and its authorisation from this machine.
    Remove {
        /// Its name, as fusion worker types shows it.
        name: String,
    },
}

// Parsed once at startup; the size of the variants does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
pub enum WorkerCommand {
    /// Pair on first run, then reuse the saved identity and send heartbeats.
    Join {
        /// Master IP address. Optional: without it a new Worker finds the
        /// Master with mDNS, and a paired one tries the addresses where it
        /// last reached its Master, then mDNS. An IPv6 link-local address
        /// needs its interface: fe80::1%eth0.
        #[arg(value_parser = MasterAddress::parse_typed)]
        master_ip: Option<MasterAddress>,
        /// SHA-256 fingerprint of the Master CA (pairing with manual approval,
        /// the original flow). Without it, a new Worker pairs with a code
        /// from `fusion master pair` and a paired one uses its saved CA.
        #[arg(long)]
        fingerprint: Option<String>,
        /// Pairing code shown by `fusion master pair` (asked for if missing).
        #[arg(long, conflicts_with = "fingerprint")]
        code: Option<String>,
        /// Master to pair with when several are found on the network
        /// (instance name as `fusion worker discover` shows it). Only for a
        /// new Worker paired through mDNS.
        #[arg(long = "master", value_name = "NAME", conflicts_with_all = ["master_ip", "no_mdns"])]
        master_name: Option<String>,
        /// Do not look for the Master on the local network (mDNS).
        #[arg(long)]
        no_mdns: bool,
        #[arg(long, default_value_t = PAIRING_PORT)]
        pairing_port: u16,
        #[arg(long, default_value_t = CODE_PAIRING_PORT)]
        code_port: u16,
        #[arg(long, default_value_t = NODE_PORT)]
        node_port: u16,
        #[arg(long, default_value_t = CA_PORT)]
        ca_port: u16,
        #[arg(long)]
        name: Option<String>,
        /// Select a legacy Worker identity when multiple saved identities exist.
        #[arg(long, value_name = "UUID")]
        recover_node_id: Option<String>,
        #[arg(long, default_value_t = 300)]
        approval_timeout_secs: u64,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Allow running as root (not recommended: jobs would run as root).
        #[arg(long)]
        allow_root: bool,
        /// Accept compilation units from the Master (Phase 4): they run with
        /// the Master's compiler, in a bubblewrap sandbox without network,
        /// inside the job limits.
        #[arg(long)]
        compile_units: bool,
        /// Let the Master change this machine's budget for jobs (the marks
        /// of the dashboard), up to the machine's size. Without it, only
        /// `fusion worker budget` here changes it.
        #[arg(long)]
        allow_master_budget: bool,
        /// Most disk for the copies of job files this Worker keeps (e.g. 2G). Default: the lower of 5 GiB and 10 % of the free disk.
        #[arg(long, value_name = "SIZE")]
        files_cache: Option<String>,
        /// Where this Worker serves its own panel, a web page on this machine
        /// with its state, pause, budget, recent jobs and local cache. It is
        /// on by default at 127.0.0.1:50056; another address goes after `=`
        /// (--dashboard=127.0.0.1:8080)
        #[arg(long, value_name = "ADDRESS", num_args = 0..=1, require_equals = true, default_missing_value = dashboard::DEFAULT_BIND)]
        dashboard: Option<std::net::SocketAddr>,
        /// Do not serve this Worker's panel
        #[arg(long, conflicts_with = "dashboard")]
        no_dashboard: bool,
        /// Testing only: announce other protocol versions ("MIN-MAX") or
        /// register like a Worker from before the version negotiation
        /// ("legacy").
        #[arg(long, hide = true, value_parser = WorkerProtocol::parse)]
        simulate_protocol: Option<WorkerProtocol>,
        #[command(flatten)]
        limits: LimitOptions,
    },
    /// Pause this machine's Worker because you need the computer: its jobs
    /// are frozen without losing their work (their timeouts stop), its
    /// compilation units go to other machines and the Master sends it nothing
    /// new. It stays paused, also after a restart, until `fusion worker resume`.
    Pause {
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Also show the result as a desktop notification (for the menu).
        #[arg(long)]
        notify: bool,
    },
    /// Check this Worker's job types (job-types.json and its sheets) as it would start them: whether each is ready or off and why, its sandbox, version and risks.
    Types {
        #[command(subcommand)]
        action: Option<TypesCommand>,
        #[arg(long, global = true)]
        data_dir: Option<PathBuf>,
    },
    /// This machine's applications (its menu, read without opening any): whether the Master may see or use them (off at first) and the ones that make room. Without an action, lists them.
    Apps {
        /// off: the Master sees nothing; see: it sees their names; use: it may also open one, watch it and choose what is used for it; room or unroom ID: while that application is open, this machine takes no new jobs.
        #[arg(value_parser = ["off", "see", "use", "room", "unroom"])]
        action: Option<String>,
        /// The application, for room and unroom.
        id: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Resume a paused Worker: its jobs go on and it takes new work again.
    Resume {
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Also show the result as a desktop notification (for the menu).
        #[arg(long)]
        notify: bool,
    },
    /// Change this machine's budget for jobs without restarting the Worker
    /// (over its --max-job-* options; it stays after a restart). Running
    /// jobs go on. Without options, shows what was set.
    Budget {
        /// Total CPUs all jobs may use together (e.g. 2.5).
        #[arg(long, value_name = "CPUS")]
        cpus: Option<String>,
        /// Total memory all jobs may use together (e.g. 4G).
        #[arg(long, value_name = "SIZE")]
        memory: Option<String>,
        /// Maximum number of processes across all jobs.
        #[arg(long, value_name = "N")]
        pids: Option<u64>,
        /// Go back to the Worker's options.
        #[arg(long, conflicts_with_all = ["cpus", "memory", "pids"])]
        reset: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Install this Worker as a user service (systemd) that starts with your session and restarts if it stops. Takes the options of `fusion worker join`; pair it with `fusion worker join` first.
    Install {
        /// Print the service file instead of installing it.
        #[arg(long)]
        print: bool,
        /// The options of `fusion worker join` it runs with.
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "JOIN_OPTIONS"
        )]
        options: Vec<String>,
    },
    /// Stop and remove the service of `fusion worker install`.
    Uninstall,
    /// Go back to the program kept by the last update from the Master (and
    /// keep the current one, to go forward again).
    Rollback,
    /// List the Fusion Masters announced on the local network (mDNS).
    Discover {
        /// Seconds to listen for announcements.
        #[arg(long, default_value_t = 3)]
        seconds: u64,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

struct JoinOptions {
    /// The budget of its --max-job-* options (`fusion worker budget` goes
    /// over it).
    base_budget: fusion_resources::Budget,
    master_ip: Option<MasterAddress>,
    master_name: Option<String>,
    mdns: bool,
    expected_fingerprint: Option<String>,
    code: Option<String>,
    pairing_port: u16,
    code_port: u16,
    node_port: u16,
    ca_port: u16,
    node_name: Option<String>,
    recover_node_id: Option<String>,
    approval_timeout_secs: u64,
    data_dir: PathBuf,
    policy: ExecutionPolicy,
    protocol: WorkerProtocol,
    compile_units: bool,
    allow_master_budget: bool,
    /// Freeze the jobs while the owner's programs use the CPU (`owner.rs`).
    yield_cpu: bool,
    /// `--files-cache`: the owner's limit for the job files kept.
    files_cache: Option<u64>,
    dashboard: Option<std::net::SocketAddr>,
    /// No `--dashboard` nor `--no-dashboard`: the panel at its usual address,
    /// and a port in use is only a warning (another Worker on this machine).
    panel_by_default: bool,
}

/// The protocol versions this Worker announces when it registers.
#[derive(Clone, Debug)]
pub enum WorkerProtocol {
    Range(RangeInclusive<u32>),
    /// Like a binary from before the negotiation: only `"2"`, no range.
    Legacy,
}

impl WorkerProtocol {
    fn parse(text: &str) -> Result<Self, String> {
        if text == "legacy" {
            return Ok(Self::Legacy);
        }
        let parsed = text
            .split_once('-')
            .and_then(|(min, max)| Some((min.parse::<u32>().ok()?, max.parse::<u32>().ok()?)));
        match parsed {
            Some((min, max)) if min > 0 && min <= max => Ok(Self::Range(min..=max)),
            _ => Err(format!("expected MIN-MAX or legacy, got {text:?}")),
        }
    }

    fn range(&self) -> RangeInclusive<u32> {
        match self {
            Self::Range(range) => range.clone(),
            Self::Legacy => protocol::LEGACY_PROTOCOL..=protocol::LEGACY_PROTOCOL,
        }
    }

    fn register_message(&self, node_id: &str, node_name: &str) -> NodeRegister {
        match self {
            Self::Range(range) => NodeRegister {
                node_id: node_id.to_owned(),
                node_name: node_name.to_owned(),
                // Old Masters read only this field and accept only "2".
                protocol_version: range.start().to_string(),
                min_protocol: *range.start(),
                max_protocol: *range.end(),
                software_version: protocol::SOFTWARE_VERSION.to_owned(),
                // Filled in by the session.
                compile: None,
                jobs: None,
            },
            Self::Legacy => NodeRegister {
                node_id: node_id.to_owned(),
                node_name: node_name.to_owned(),
                protocol_version: protocol::LEGACY_PROTOCOL.to_string(),
                ..NodeRegister::default()
            },
        }
    }
}

/// The Master and this Worker have no protocol version in common. Retrying
/// cannot help: one of them has to be updated.
#[derive(Debug)]
struct IncompatibleVersions(String);

impl fmt::Display for IncompatibleVersions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for IncompatibleVersions {}

/// The Worker left on purpose to tell its Master what it runs now (a job
/// type or a limit changed): nothing failed, so it comes back at once.
#[derive(Debug)]
struct Retell(String);

impl fmt::Display for Retell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Retell {}

/// How long to wait before connecting again after `error`.
fn reconnect_delay(error: &anyhow::Error) -> Duration {
    if error
        .chain()
        .any(|cause| cause.downcast_ref::<Retell>().is_some())
    {
        RETELL_DELAY
    } else {
        RECONNECT_DELAY
    }
}

/// Explains a refused registration. A version mismatch becomes
/// [`IncompatibleVersions`], which stops the Worker.
fn registration_error(status: tonic::Status, announced: &RangeInclusive<u32>) -> anyhow::Error {
    let incompatible = match status.code() {
        // A Master with the negotiation explains the mismatch itself.
        tonic::Code::FailedPrecondition => Some(status.message().to_owned()),
        // A Master from before the negotiation only knows version 2, and
        // answered exactly this to any other (newer Masters never do).
        tonic::Code::InvalidArgument
            if status.message() == "invalid node name or unsupported protocol version" =>
        {
            Some(format!(
                "incompatible Fusion versions: the Master runs an older Fusion that only \
                 speaks protocol {} and this Worker (Fusion {}) speaks {}-{}; update the Master",
                protocol::LEGACY_PROTOCOL,
                protocol::SOFTWARE_VERSION,
                announced.start(),
                announced.end()
            ))
        }
        _ => None,
    };
    match incompatible {
        Some(message) => anyhow::Error::new(IncompatibleVersions(message)),
        None => anyhow::Error::new(status).context(fusion_i18n::t!(
            "registering Worker with the Master",
            "registrando el Worker en el Master"
        )),
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
struct WorkerIdentity {
    node_id: String,
    node_name: String,
    ca_fingerprint: String,
    /// Addresses where this Worker last reached its Master, most recent
    /// first. Missing in files written before Phase 3.5.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    last_master_addresses: Vec<IpAddr>,
    /// Node port of the last successful connection (it may be announced
    /// by the Master and differ from the default). Missing in older files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_master_node_port: Option<u16>,
}

/// Master addresses remembered per Worker.
const REMEMBERED_MASTER_ADDRESSES: usize = 5;

pub async fn run(command: WorkerCommand) -> Result<()> {
    match command {
        WorkerCommand::Install { .. } | WorkerCommand::Uninstall => {
            bail!(fusion_i18n::t!(
                "`fusion worker install` and `uninstall` are run by the fusion command",
                "`fusion worker install` y `uninstall` los ejecuta la orden fusion"
            ))
        }
        WorkerCommand::Rollback => upkeep::rollback(),
        WorkerCommand::Join {
            master_ip,
            fingerprint,
            code,
            master_name,
            no_mdns,
            pairing_port,
            code_port,
            node_port,
            ca_port,
            name,
            recover_node_id,
            approval_timeout_secs,
            data_dir,
            allow_root,
            simulate_protocol,
            compile_units,
            allow_master_budget,
            files_cache,
            dashboard,
            no_dashboard,
            limits,
        } => {
            if nix::unistd::geteuid().is_root() && !allow_root {
                bail!(
                    "{}",
                    fusion_i18n::t!(
                        "refusing to run the Worker as root: jobs would run with full privileges. Run it as an unprivileged user (or pass --allow-root)",
                        "el Worker no se ejecuta como root: los trabajos tendrían todos los permisos. Ejecútalo con un usuario normal (o usa --allow-root)"
                    )
                );
            }
            // Absolute: the sandbox mounts job folders by path, and a relative
            // one is not found from inside bubblewrap.
            let data_dir = std::path::absolute(match data_dir {
                Some(path) => path,
                None => default_data_dir()?,
            })?;
            // Both keep artifacts/, toolchains/ and calibration/ there, and the
            // Worker trims its copies: it would delete the Master's files.
            if data_dir.join("fusion.sqlite3").exists() {
                bail!(t!(
                    "{} is a Master's data folder: a Worker there could delete the Master's files. Give this Worker its own, e.g. --data-dir ~/.local/share/fusion-worker",
                    "{} es la carpeta de datos de un Master: un Worker ahí podría borrar archivos del Master. Dale a este Worker la suya, por ejemplo --data-dir ~/.local/share/fusion-worker",
                    data_dir.display()
                ));
            }
            // shortcut: a Master found through mDNS is not checked; its
            // Worker keeps one CPU back until it is started with the address.
            let mut limits = limits;
            limits.master_here = master_ip
                .as_ref()
                .is_some_and(|address| limits::is_this_machine(address.ip));
            let policy = limits::prepare(&limits, &data_dir)?;
            join(JoinOptions {
                yield_cpu: !limits.share_cpu && !limits.master_here,
                base_budget: limits::budget(&limits)?,
                master_ip,
                master_name,
                mdns: !no_mdns,
                expected_fingerprint: fingerprint,
                code,
                pairing_port,
                code_port,
                node_port,
                ca_port,
                node_name: name,
                recover_node_id,
                approval_timeout_secs,
                data_dir,
                policy,
                protocol: simulate_protocol.unwrap_or(WorkerProtocol::Range(protocol::supported())),
                compile_units,
                allow_master_budget,
                files_cache: files_cache
                    .as_deref()
                    .map(fusion_resources::parse_size)
                    .transpose()
                    .context("--files-cache")?,
                panel_by_default: dashboard.is_none() && !no_dashboard,
                dashboard,
            })
            .await
        }
        WorkerCommand::Types { action, data_dir } => {
            let data_dir = match data_dir {
                Some(path) => path,
                None => default_data_dir()?,
            };
            match action {
                None => job_types::print_report(&data_dir),
                Some(TypesCommand::Add {
                    sheet,
                    program,
                    max_timeout,
                    read_only,
                    closed_root,
                    yes,
                }) => types_d::add_command(
                    &data_dir,
                    &sheet,
                    program,
                    max_timeout,
                    read_only,
                    closed_root,
                    yes,
                ),
                Some(TypesCommand::Remove { name }) => types_d::remove_command(&data_dir, &name),
            }
        }
        WorkerCommand::Apps {
            action,
            id,
            data_dir,
        } => worker_apps(
            &match data_dir {
                Some(path) => path,
                None => default_data_dir()?,
            },
            action.as_deref(),
            id.as_deref(),
        ),
        WorkerCommand::Pause { data_dir, notify } => set_pause_mark(data_dir, true, notify),
        WorkerCommand::Resume { data_dir, notify } => set_pause_mark(data_dir, false, notify),
        WorkerCommand::Budget {
            cpus,
            memory,
            pids,
            reset,
            data_dir,
        } => {
            let data_dir = match data_dir {
                Some(path) => path,
                None => default_data_dir()?,
            };
            set_budget_file(&data_dir, cpus, memory, pids, reset)
        }
        WorkerCommand::Discover { seconds, data_dir } => {
            let data_dir = match data_dir {
                Some(path) => path,
                None => default_data_dir()?,
            };
            discover(Duration::from_secs(seconds.clamp(1, 30)), &data_dir).await
        }
    }
}

/// `fusion worker discover`: what this machine sees on the network.
async fn discover(listen: Duration, data_dir: &Path) -> Result<()> {
    let (service, seconds) = (mdns::SERVICE_TYPE, listen.as_secs());
    say!(
        "{}",
        t!(
            "Listening for Fusion Masters ({service}) for {seconds} s...",
            "Buscando Masters de Fusion ({service}) durante {seconds} s..."
        )
    );
    let masters = browse_masters(listen, None).await?;
    let saved_ca = load_worker_identity(data_dir)?.map(|identity| identity.ca_fingerprint);
    if masters.is_empty() {
        say!(
            "{}",
            t!("No Master found.", "No se encontró ningún Master.")
        );
        say!(
            "{}",
            t!(
                "Check that `fusion master start` is running without --no-mdns, that both machines share a network link, and that UDP port 5353 is allowed by the firewall.",
                "Comprueba que `fusion master start` está en marcha sin --no-mdns, que los dos equipos comparten una red y que el cortafuegos permite el puerto UDP 5353."
            )
        );
        return Ok(());
    }
    for master in &masters {
        let ours = saved_ca
            .as_deref()
            .is_some_and(|fingerprint| master.matches_ca(fingerprint));
        say!(
            "{}{}",
            master.instance,
            if ours {
                t!("  (this Worker's Master)", "  (el Master de este Worker)")
            } else {
                String::new()
            }
        );
        let prefix = &master.ca_prefix;
        say!(
            "{}",
            t!(
                "  CA fingerprint starts with: {prefix}",
                "  la huella de la CA empieza por: {prefix}"
            )
        );
        let node_port = master.node_port;
        let pairing_port = master.pairing_port.map_or_else(
            || t!("not announced", "sin anunciar"),
            |port| port.to_string(),
        );
        say!(
            "{}",
            t!(
                "  node port {node_port}, code pairing port {pairing_port}",
                "  puerto de nodos {node_port}, puerto para emparejar con código {pairing_port}"
            )
        );
        if master.addresses.is_empty() {
            say!(
                "{}",
                t!(
                    "  no usable address announced",
                    "  no anunció ninguna dirección utilizable"
                )
            );
        }
        for address in &master.addresses {
            let interface = address
                .interface
                .clone()
                .unwrap_or_else(|| t!("unknown interface", "interfaz desconocida"));
            say!("  {address} ({interface})");
        }
    }
    Ok(())
}

/// Runs an mDNS search off the async runtime.
async fn browse_masters(
    listen: Duration,
    wanted_ca: Option<String>,
) -> Result<Vec<DiscoveredMaster>> {
    tokio::task::spawn_blocking(move || mdns::browse(listen, wanted_ca.as_deref()))
        .await
        .with_context(|| fusion_i18n::t!("searching for Masters", "buscando Masters"))?
}

/// Picks the Master to pair with among those found.
fn select_master(masters: Vec<DiscoveredMaster>, wanted: Option<&str>) -> Result<DiscoveredMaster> {
    if masters.is_empty() {
        bail!(
            "{}",
            fusion_i18n::t!(
                "no Fusion Master found on the local network. Check that `fusion master start` is running there, that UDP port 5353 is allowed, or pass its IP address: fusion worker join <IP>",
                "no se ha encontrado ningún Master de Fusion en la red local. Comprueba que `fusion master start` está en marcha allí y que se permite el puerto UDP 5353, o da su dirección IP: fusion worker join <IP>"
            )
        );
    }
    let names = |masters: &[DiscoveredMaster]| {
        masters
            .iter()
            .map(|master| master.instance.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let named: Vec<DiscoveredMaster> = match wanted {
        None => masters,
        Some(name) => {
            let found: Vec<_> = masters
                .iter()
                .filter(|master| master.instance.eq_ignore_ascii_case(name))
                .cloned()
                .collect();
            if found.is_empty() {
                bail!(
                    "{}",
                    fusion_i18n::t!(
                        "no Master named {name:?} was found (found: {}); run `fusion worker discover` to see their names",
                        "no se ha encontrado ningún Master llamado {name:?} (encontrados: {}); `fusion worker discover` muestra sus nombres",
                        names(&masters)
                    )
                );
            }
            found
        }
    };
    let (mut usable, unusable): (Vec<_>, Vec<_>) = named
        .into_iter()
        .partition(|master| !master.addresses.is_empty());
    match usable.len() {
        1 => Ok(usable.remove(0)),
        0 => bail!(
            "{}",
            fusion_i18n::t!(
                "found {} but it announced no address this machine can use; pass its IP address: fusion worker join <IP>",
                "se ha encontrado {}, pero no anuncia ninguna dirección que este equipo pueda usar; da su dirección IP: fusion worker join <IP>",
                names(&unusable)
            )
        ),
        _ => bail!(
            "{}",
            fusion_i18n::t!(
                "several Fusion Masters were found: {}. Choose one with --master <NAME> or pass its IP address",
                "hay varios Masters de Fusion: {}. Elige uno con --master <NOMBRE> o da su dirección IP",
                names(&usable)
            )
        ),
    }
}

/// What `join` needs to connect, however the identity was obtained.
struct Resolved {
    ca_pem: String,
    node_id: String,
    node_name: String,
    certificate_pem: String,
    private_key_pem: String,
    pending_identity_save: Option<WorkerIdentity>,
    /// Address and node port used to pair, tried first when connecting.
    pairing_address: Option<(MasterAddress, u16)>,
}

/// The original flow: download the CA, check it against `--fingerprint`,
/// then reuse the saved identity or pair with manual approval.
async fn legacy_identity(
    options: &JoinOptions,
    recover_node_id: Option<String>,
    fingerprint: &str,
) -> Result<Resolved> {
    let master_ip = options.master_ip.as_ref().with_context(|| {
        fusion_i18n::t!(
            "--fingerprint needs the Master IP address: fusion worker join <IP> --fingerprint ...",
            "--fingerprint necesita la IP del Master: fusion worker join <IP> --fingerprint ..."
        )
    })?;
    let ca_pem = download_ca(master_ip.socket_addr(options.ca_port))
        .await
        .with_context(|| {
            fusion_i18n::t!(
                "ensure `fusion master start` is running and reachable",
                "comprueba que `fusion master start` está en marcha y se puede alcanzar"
            )
        })?;
    verify_fingerprint(&ca_pem, fingerprint)?;
    let current_ca_fingerprint = fusion_network::ca_fingerprint(&ca_pem)?;

    let (identity, recovered_legacy_identity) = match load_worker_identity(&options.data_dir)? {
        Some(identity)
            if recover_node_id
                .as_ref()
                .is_none_or(|node_id| node_id.eq_ignore_ascii_case(&identity.node_id)) =>
        {
            (Some(identity), false)
        }
        stored_identity => {
            let fallback_name = options.node_name.as_deref().or_else(|| {
                stored_identity
                    .as_ref()
                    .map(|identity| identity.node_name.as_str())
            });
            let identity = recover_legacy_worker_identity(
                &options.data_dir,
                &current_ca_fingerprint,
                fallback_name,
                recover_node_id.as_deref(),
            )?;
            let recovered = identity.is_some();
            (identity, recovered)
        }
    };
    let (node_id, node_name, certificate_pem, private_key_pem) = if let Some(identity) = identity {
        if identity.ca_fingerprint != current_ca_fingerprint {
            bail!(
                "{}",
                fusion_i18n::t!(
                    "saved Worker identity belongs to a different Master CA",
                    "la identidad guardada del Worker es de otra CA de Master"
                )
            );
        }
        if options
            .node_name
            .as_ref()
            .is_some_and(|name| name != &identity.node_name)
        {
            bail!(fusion_i18n::t!(
                "saved Worker identity is named {:?}; use that name or the original data directory",
                "la identidad guardada del Worker se llama {:?}; usa ese nombre o la carpeta de datos original",
                identity.node_name
            ));
        }
        let worker_dir = options
            .data_dir
            .join(format!("worker-{}", identity.node_id));
        let (certificate_pem, private_key_pem) = renewal::load(&worker_dir)?;
        let id = &identity.node_id;
        say!(
            "{}",
            t!(
                "Reusing Worker ID: {id}",
                "Se reutiliza el ID del Worker: {id}"
            )
        );
        (
            identity.node_id,
            identity.node_name,
            certificate_pem,
            private_key_pem,
        )
    } else {
        let node_name = options.node_name.clone().unwrap_or_else(default_node_name);
        let node_id = Uuid::new_v4().to_string();
        let (csr_pem, private_key_pem) = create_worker_csr(&node_id, &node_name)?;
        let pairing_channel =
            tls_channel(master_ip.socket_addr(options.pairing_port), &ca_pem, None)
                .await
                .with_context(|| {
                    fusion_i18n::t!(
                        "connecting to the Master pairing service",
                        "conectando con el servicio de emparejamiento del Master"
                    )
                })?;
        let mut pairing_client = PairingServiceClient::new(pairing_channel);
        // The Master accepts about one pairing request per second; if another
        // machine got there first, wait and try again a few times.
        let mut attempt = 1;
        loop {
            let result = pairing_client
                .request_pairing(PairingRequest {
                    request_id: node_id.clone(),
                    node_name: node_name.clone(),
                    certificate_signing_request_pem: csr_pem.clone(),
                })
                .await;
            match result {
                Ok(_) => break,
                Err(status)
                    if status.code() == tonic::Code::ResourceExhausted
                        && status.message().starts_with("too many")
                        && attempt < 5 =>
                {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                Err(status) => {
                    return Err(status).with_context(|| {
                        fusion_i18n::t!(
                            "requesting Worker approval",
                            "pidiendo la aprobación del Worker"
                        )
                    });
                }
            }
        }

        say!(
            "{}",
            t!(
                "Pairing request sent. Worker ID: {node_id}",
                "Solicitud de emparejamiento enviada. ID del Worker: {node_id}"
            )
        );
        say!(
            "{}",
            t!(
                "Approve it on the Master with: fusion master approve {node_id}",
                "Apruébalo en el Master con: fusion master approve {node_id}"
            )
        );
        let certificate_pem =
            wait_for_approval(&mut pairing_client, &node_id, options.approval_timeout_secs).await?;
        store_new_identity(
            &options.data_dir,
            &node_id,
            &node_name,
            &ca_pem,
            &certificate_pem,
            &private_key_pem,
        )?;
        (node_id, node_name, certificate_pem, private_key_pem)
    };

    let pending_identity_save = recovered_legacy_identity.then(|| WorkerIdentity {
        node_id: node_id.clone(),
        node_name: node_name.clone(),
        ca_fingerprint: current_ca_fingerprint.clone(),
        last_master_addresses: Vec::new(),
        last_master_node_port: None,
    });
    Ok(Resolved {
        ca_pem,
        node_id,
        node_name,
        certificate_pem,
        private_key_pem,
        pending_identity_save,
        pairing_address: None,
    })
}

/// Without `--fingerprint`: reuse the saved identity and the CA saved with
/// it, or pair a new Worker with a one-time code.
async fn saved_or_code_identity(options: &JoinOptions) -> Result<Resolved> {
    if let Some(identity) = load_worker_identity(&options.data_dir)? {
        if options.master_name.is_some() {
            say_err!(
                "{}",
                t!(
                    "WARNING: --master only chooses a Master when pairing; this Worker is already paired and connects to its own Master.",
                    "AVISO: --master solo elige Master al emparejar; este Worker ya está emparejado y se conecta a su propio Master."
                )
            );
        }
        if options.code.is_some() {
            bail!(fusion_i18n::t!(
                "this Worker is already paired as {} ({}); --code is only for new Workers",
                "este Worker ya está emparejado como {} ({}); --code es solo para Workers nuevos",
                identity.node_name,
                identity.node_id
            ));
        }
        if options
            .node_name
            .as_ref()
            .is_some_and(|name| name != &identity.node_name)
        {
            bail!(fusion_i18n::t!(
                "saved Worker identity is named {:?}; use that name or the original data directory",
                "la identidad guardada del Worker se llama {:?}; usa ese nombre o la carpeta de datos original",
                identity.node_name
            ));
        }
        let worker_dir = options
            .data_dir
            .join(format!("worker-{}", identity.node_id));
        let ca_pem = fs::read_to_string(worker_dir.join("ca.pem")).with_context(|| {
            fusion_i18n::t!(
                "reading the Master CA saved when this Worker paired",
                "leyendo la CA del Master guardada al emparejar este Worker"
            )
        })?;
        // The identity file and the CA must belong together.
        verify_fingerprint(&ca_pem, &identity.ca_fingerprint).with_context(|| {
            fusion_i18n::t!(
                "the saved Master CA does not match the saved Worker identity",
                "la CA guardada del Master no corresponde a la identidad guardada del Worker"
            )
        })?;
        let (certificate_pem, private_key_pem) = renewal::load(&worker_dir)?;
        let id = &identity.node_id;
        say!(
            "{}",
            t!(
                "Reusing Worker ID: {id}",
                "Se reutiliza el ID del Worker: {id}"
            )
        );
        return Ok(Resolved {
            ca_pem,
            node_id: identity.node_id,
            node_name: identity.node_name,
            certificate_pem,
            private_key_pem,
            pending_identity_save: None,
            pairing_address: None,
        });
    }
    code_pairing_identity(options).await
}

/// Pairs a new Worker with a code from `fusion master pair`. The CA comes
/// authenticated by the SPAKE2 exchange, so no fingerprint is needed.
async fn code_pairing_identity(options: &JoinOptions) -> Result<Resolved> {
    // Where to pair: the address given, or the Master found with mDNS.
    let (targets, ports) = match &options.master_ip {
        Some(address) => (
            vec![address.clone()],
            AnnouncedPorts {
                code: options.code_port,
                node: options.node_port,
                approval: options.pairing_port,
            },
        ),
        None if !options.mdns => bail!(
            "{}",
            fusion_i18n::t!(
                "this Worker is not paired yet: pass the Master IP address (fusion worker join <IP>) or allow mDNS discovery (remove --no-mdns)",
                "este Worker aún no está emparejado: da la dirección IP del Master (fusion worker join <IP>) o deja que lo busque en la red (quita --no-mdns)"
            )
        ),
        None => {
            say!(
                "{}",
                t!(
                    "Looking for Fusion Masters on the local network (mDNS)...",
                    "Buscando Masters de Fusion en la red local (mDNS)..."
                )
            );
            let masters = browse_masters(mdns::BROWSE_TIME, None).await?;
            let master = select_master(masters, options.master_name.as_deref())?;
            let (instance, prefix) = (&master.instance, &master.ca_prefix);
            say!(
                "{}",
                t!(
                    "Found Master {instance} (CA fingerprint starts with {prefix}).",
                    "Encontrado el Master {instance} (la huella de la CA empieza por {prefix})."
                )
            );
            // Ports as the Master announced them; the options are fallbacks.
            let ports = AnnouncedPorts {
                code: master.pairing_port.unwrap_or(options.code_port),
                node: master.node_port,
                approval: master.approval_port.unwrap_or(options.pairing_port),
            };
            (master.addresses, ports)
        }
    };
    let code_port = ports.code;
    let code = match &options.code {
        Some(code) => code.clone(),
        None => prompt_for_code().await?,
    };
    let code = code_pairing::normalize_code(&code)?;
    let node_name = options.node_name.clone().unwrap_or_else(default_node_name);
    let node_id = Uuid::new_v4().to_string();

    let mut failures = Vec::new();
    let mut connected = None;
    for target in &targets {
        let address = target.socket_addr(code_port);
        let endpoint = Endpoint::from_shared(format!("http://{MASTER_SERVER_NAME}:{code_port}"))?
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(Duration::from_secs(10));
        match connect_to(endpoint, address).await {
            Ok(channel) => {
                connected = Some((target.clone(), channel));
                break;
            }
            Err(error) => failures.push(format!("{target}: {:#}", anyhow::Error::new(error))),
        }
    }
    let Some((pairing_address, channel)) = connected else {
        bail!(
            "{}",
            fusion_i18n::t!(
                "could not reach the Master's code pairing service (port {code_port}); is `fusion master start` running and the port allowed?\n  {}",
                "no se llega al servicio de emparejamiento del Master (puerto {code_port}); ¿está `fusion master start` en marcha y el puerto permitido?\n  {}",
                failures.join("\n  ")
            )
        );
    };
    let mut client = CodePairingServiceClient::new(channel);
    let handshake = code_pairing::WorkerHandshake::start(&code)?;
    let challenge = client
        .start_code_pairing(CodePairingStart {
            spake_message: handshake.message().to_vec(),
        })
        .await
        .with_context(|| {
            fusion_i18n::t!(
                "starting code pairing",
                "empezando el emparejamiento con código"
            )
        })?
        .into_inner();
    let key = handshake.finish(&challenge.spake_message)?;
    key.verify_ca(&challenge.ca_pem, &challenge.ca_mac)?;
    let ca_pem = challenge.ca_pem;
    let ca_fingerprint = fusion_network::ca_fingerprint(&ca_pem)?;
    say!(
        "{}",
        t!(
            "Code accepted. Master CA SHA-256 fingerprint: {ca_fingerprint}",
            "Código aceptado. Huella SHA-256 de la CA del Master: {ca_fingerprint}"
        )
    );

    let (csr_pem, private_key_pem) = create_worker_csr(&node_id, &node_name)?;
    let result = client
        .finish_code_pairing(CodePairingFinish {
            session_id: challenge.session_id,
            node_id: node_id.clone(),
            node_name: node_name.clone(),
            request_mac: key.sign_request(&node_id, &node_name, &csr_pem),
            certificate_signing_request_pem: csr_pem,
        })
        .await
        .with_context(|| {
            fusion_i18n::t!(
                "finishing code pairing",
                "terminando el emparejamiento con código"
            )
        })?
        .into_inner();
    let approved = result.state == PairingState::Approved as i32;
    key.verify_result(approved, &result.certificate_pem, &result.result_mac)?;
    say!(
        "{}",
        t!(
            "Paired with a code. Worker ID: {node_id}",
            "Emparejado con código. ID del Worker: {node_id}"
        )
    );
    let certificate_pem = if approved {
        if result.certificate_pem.is_empty() {
            bail!(
                "{}",
                fusion_i18n::t!(
                    "the Master accepted the code but returned no certificate",
                    "el Master aceptó el código pero no devolvió ningún certificado"
                )
            );
        }
        result.certificate_pem
    } else if result.state == PairingState::Pending as i32 {
        say!(
            "{}",
            t!(
                "Approve it on the Master with: fusion master approve {node_id}",
                "Apruébalo en el Master con: fusion master approve {node_id}"
            )
        );
        let channel = tls_channel(pairing_address.socket_addr(ports.approval), &ca_pem, None)
            .await
            .with_context(|| {
                fusion_i18n::t!(
                    "connecting to the Master pairing service",
                    "conectando con el servicio de emparejamiento del Master"
                )
            })?;
        let mut pairing_client = PairingServiceClient::new(channel);
        wait_for_approval(&mut pairing_client, &node_id, options.approval_timeout_secs).await?
    } else {
        bail!(
            "{}",
            fusion_i18n::t!(
                "the Master returned an unexpected pairing state",
                "el Master devolvió un estado de emparejamiento inesperado"
            )
        );
    };
    store_new_identity(
        &options.data_dir,
        &node_id,
        &node_name,
        &ca_pem,
        &certificate_pem,
        &private_key_pem,
    )?;
    Ok(Resolved {
        ca_pem,
        node_id,
        node_name,
        certificate_pem,
        private_key_pem,
        pending_identity_save: None,
        pairing_address: Some((pairing_address, ports.node)),
    })
}

/// Ports of the Master's services, from its announcement or the options.
struct AnnouncedPorts {
    code: u16,
    node: u16,
    approval: u16,
}

async fn prompt_for_code() -> Result<String> {
    tokio::task::spawn_blocking(|| -> Result<String> {
        use std::io::Write as _;
        let mut out = std::io::stdout();
        let _ = write!(
            out,
            "Pairing code shown by `fusion master pair` on the Master: "
        );
        let _ = out.flush();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).with_context(|| {
            fusion_i18n::t!(
                "reading the pairing code",
                "leyendo el código de emparejamiento"
            )
        })?;
        if line.trim().is_empty() {
            bail!("{}", fusion_i18n::t!("no pairing code given. Run `fusion master pair` on the Master and type the code here, pass it with --code, or use --fingerprint for manual approval", "falta el código de emparejamiento. Ejecuta `fusion master pair` en el Master y escribe aquí el código, pásalo con --code, o usa --fingerprint para aprobarlo a mano"));
        }
        Ok(line.trim().to_owned())
    })
    .await
    .with_context(|| {
        fusion_i18n::t!(
            "reading the pairing code",
            "leyendo el código de emparejamiento"
        )
    })?
}

/// Polls the pairing service until the operator approves or rejects.
async fn wait_for_approval(
    pairing_client: &mut PairingServiceClient<Channel>,
    node_id: &str,
    timeout_secs: u64,
) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if Instant::now() >= deadline {
            bail!(
                "{}",
                fusion_i18n::t!(
                    "timed out waiting for Master approval",
                    "se acabó el tiempo esperando la aprobación del Master"
                )
            );
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        let response = pairing_client
            .get_pairing_status(PairingStatusRequest {
                request_id: node_id.to_owned(),
            })
            .await
            .with_context(|| {
                fusion_i18n::t!(
                    "checking pairing approval",
                    "comprobando la aprobación del emparejamiento"
                )
            })?
            .into_inner();
        match response.state {
            value if value == PairingState::Pending as i32 => {}
            value if value == PairingState::Approved as i32 => {
                if response.certificate_pem.is_empty() {
                    bail!(
                        "{}",
                        fusion_i18n::t!(
                            "Master approved the request but returned no certificate",
                            "el Master aprobó la petición pero no devolvió ningún certificado"
                        )
                    );
                }
                return Ok(response.certificate_pem);
            }
            value if value == PairingState::Rejected as i32 => {
                bail!(
                    "{}",
                    fusion_i18n::t!(
                        "Master rejected the pairing request",
                        "el Master rechazó la petición de emparejamiento"
                    )
                );
            }
            _ => bail!(
                "{}",
                fusion_i18n::t!(
                    "Master returned an unknown pairing state",
                    "el Master devolvió un estado de emparejamiento desconocido"
                )
            ),
        }
    }
}

fn store_new_identity(
    data_dir: &Path,
    node_id: &str,
    node_name: &str,
    ca_pem: &str,
    certificate_pem: &str,
    private_key_pem: &str,
) -> Result<()> {
    let worker_dir = data_dir.join(format!("worker-{node_id}"));
    fs::create_dir_all(&worker_dir)?;
    write_private_file(
        &worker_dir.join("worker-key.pem"),
        private_key_pem.as_bytes(),
    )?;
    fs::write(worker_dir.join("worker-cert.pem"), certificate_pem)?;
    fs::write(worker_dir.join("ca.pem"), ca_pem)?;
    save_worker_identity(
        data_dir,
        &WorkerIdentity {
            node_id: node_id.to_owned(),
            node_name: node_name.to_owned(),
            ca_fingerprint: fusion_network::ca_fingerprint(ca_pem)?,
            last_master_addresses: Vec::new(),
            last_master_node_port: None,
        },
    )
}

/// How many units this Worker compiles at once: its processors, or fewer
/// when the CPU budget of its jobs is smaller (more would only share it).
fn unit_slots(policy: &ExecutionPolicy, threads: usize) -> u32 {
    let cpu_limited = policy
        .cgroups
        .as_ref()
        .is_some_and(|cgroups| cgroups.controllers().cpu);
    slots_within(threads, cpu_limited.then_some(policy.budget.cpu_millicores))
}

pub(crate) fn slots_within(threads: usize, cpu_millicores: Option<u32>) -> u32 {
    let budget = cpu_millicores.map_or(usize::MAX, |millicores| {
        usize::try_from(millicores / 1000).unwrap_or(usize::MAX)
    });
    u32::try_from(threads.min(budget).max(1)).unwrap_or(u32::MAX)
}

/// Held while a Worker runs with this data directory.
const INSTANCE_LOCK: &str = "worker.lock";
/// Present while the owner keeps the Worker paused (Phase 5c).
const PAUSE_MARK: &str = "paused";
/// How often the Worker looks at the pause mark.
const PAUSE_CHECK: Duration = Duration::from_secs(1);
/// Checks between a change of what it helps with and starting again: the
/// Master hears first that it takes nothing new, and unticking undoes it.
const RESTART_NOTICE: u32 = 3;

/// Why any of what its owner ticked does not work now.
fn helps_why(
    ticked: &BTreeSet<&'static str>,
    registry: &JobRegistry,
    units: &CompileSupport,
    data_dir: &Path,
) -> BTreeMap<&'static str, String> {
    let render = fusion_build::blender::RENDER_TYPE;
    let mut whys = BTreeMap::new();
    if ticked.contains(helps::COMPILE) && !units.available {
        whys.insert(helps::COMPILE, units.unavailable_reason.clone());
    }
    let renders = registry.announced().iter().any(|kind| kind.name == render);
    if ticked.contains(helps::BLENDER) && !renders {
        let why = registry
            .off_reason(render)
            .map(str::to_owned)
            .or_else(|| helps::check(helps::BLENDER, data_dir).err())
            .unwrap_or_default();
        whys.insert(helps::BLENDER, why);
    }
    whys
}

/// `fusion worker pause` / `resume`: the running Worker follows the mark
/// within [`PAUSE_CHECK`]; one started later starts paused.
fn set_pause_mark(data_dir: Option<PathBuf>, paused: bool, notify: bool) -> Result<()> {
    let data_dir = match data_dir {
        Some(path) => path,
        None => default_data_dir()?,
    };
    let mark = data_dir.join(PAUSE_MARK);
    if paused {
        fs::create_dir_all(&data_dir)
            .with_context(|| format!("creating {}", data_dir.display()))?;
        fs::write(&mark, b"").with_context(|| format!("writing {}", mark.display()))?;
    } else {
        match fs::remove_file(&mark) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                tell(
                    &t!(
                        "The Worker was not paused.",
                        "El Worker no estaba en pausa."
                    ),
                    notify,
                );
                return Ok(());
            }
            Err(error) => {
                return Err(error).with_context(|| format!("removing {}", mark.display()));
            }
        }
    }
    // Taking the lock only to look: a running Worker holds it.
    let running = hold_instance_lock(&data_dir).is_err();
    let message = match (paused, running) {
        (true, true) => t!(
            "The Worker pauses within a second: its jobs are frozen and the Master sends it nothing new. `fusion worker resume` to go on.",
            "El Worker se pausa en un segundo: sus trabajos se congelan y el Master no le manda nada nuevo. `fusion worker resume` para seguir."
        ),
        (true, false) => t!(
            "No Worker is running here; it will start paused.",
            "Aquí no hay ningún Worker en marcha; arrancará en pausa."
        ),
        (false, true) => t!(
            "The Worker resumes within a second.",
            "El Worker sigue en un segundo."
        ),
        (false, false) => t!(
            "No Worker is running here; it will start normally.",
            "Aquí no hay ningún Worker en marcha; arrancará con normalidad."
        ),
    };
    tell(&message, notify);
    Ok(())
}

/// `fusion worker apps`: changes what was asked, then lists the menu.
fn worker_apps(data_dir: &Path, action: Option<&str>, id: Option<&str>) -> Result<()> {
    let entries = apps::all(&apps::dirs());
    match (action, id) {
        (Some(word @ ("off" | "see" | "use")), None) => {
            apps::set_share(data_dir, apps::Share::from_word(word).unwrap_or_default())?
        }
        (Some(room @ ("room" | "unroom")), Some(id)) => {
            if room == "room" && !entries.iter().any(|entry| entry.id == id) {
                bail!(t!(
                    "{id:?} is not in this machine's menu (see fusion worker apps)",
                    "{id:?} no está en el menú de este equipo (mira fusion worker apps)"
                ));
            }
            apps::set_mark(data_dir, apps::ROOM_FILE, id, room == "room")?
        }
        (None, None) => {}
        _ => bail!(t!(
            "use: fusion worker apps [off | see | use | room ID | unroom ID]",
            "uso: fusion worker apps [off | see | use | room ID | unroom ID]"
        )),
    }
    say!(
        "{}",
        match apps::share(data_dir) {
            apps::Share::Use => t!(
                "The Master sees the names of these applications, and may open one of them, watch it and choose what is used for it (fusion worker apps see, or off, to stop).",
                "El Master ve los nombres de estas aplicaciones, y puede abrir una, observarla y elegir qué se usa con ella (fusion worker apps see, u off, para que deje de poder)."
            ),
            apps::Share::See => t!(
                "The Master sees the names of these applications (fusion worker apps off to stop; use to let it also open and speed them up).",
                "El Master ve los nombres de estas aplicaciones (fusion worker apps off para dejar de compartirlas; use para que también pueda abrirlas y acelerarlas)."
            ),
            apps::Share::Off => t!(
                "This machine does not share its applications (fusion worker apps see to let the Master see their names).",
                "Este equipo no comparte sus aplicaciones (fusion worker apps see para que el Master vea sus nombres)."
            ),
        }
    );
    let room = apps::marks(data_dir, apps::ROOM_FILE);
    for entry in &entries {
        let mark = if room.contains(&entry.id) {
            "[x]"
        } else {
            "[ ]"
        };
        say!(
            "  {mark} {}  ({}, {})",
            entry.name,
            entry.id,
            entry.category
        );
    }
    say!(
        "{}",
        t!(
            "[x]: makes room. While it is open, this machine takes no new jobs; what runs stays. A running Worker follows changes within 2 seconds.",
            "[x]: hace sitio. Mientras está abierta, este equipo no recibe trabajos nuevos; lo que está en marcha sigue. Un Worker en marcha sigue los cambios en 2 segundos."
        )
    );
    Ok(())
}

/// Prints the message and, with `notify`, also shows it on the desktop
/// (notify-send; nothing if it is missing).
fn tell(message: &str, notify: bool) {
    say!("{message}");
    if notify {
        let _ = std::process::Command::new("notify-send")
            .args(["--app-name=Fusion", "--icon=fusion", "Fusion", message])
            .status();
    }
}

/// `fusion worker budget`: writes what changes over the options (keeping
/// what was set before), or removes it all with `reset`. The running
/// Worker follows it within [`PAUSE_CHECK`].
fn set_budget_file(
    data_dir: &Path,
    cpus: Option<String>,
    memory: Option<String>,
    pids: Option<u64>,
    reset: bool,
) -> Result<()> {
    let path = data_dir.join(limits::BUDGET_FILE);
    let running = hold_instance_lock(data_dir).is_err();
    if reset {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("removing {}", path.display()));
            }
        }
        if running {
            say!(
                "{}",
                t!(
                    "Budget back to the Worker's options within a second.",
                    "El presupuesto vuelve a las opciones del Worker en un segundo."
                )
            );
        } else {
            say!(
                "{}",
                t!(
                    "Budget back to the Worker's options.",
                    "El presupuesto vuelve a las opciones del Worker."
                )
            );
        }
        return Ok(());
    }
    let set: Vec<(String, String)> = limits::read_budget_file(data_dir)
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect();
    let changes = [
        ("cpus", cpus),
        ("memory", memory),
        ("pids", pids.map(|pids| pids.to_string())),
    ];
    if changes.iter().all(|(_, value)| value.is_none()) {
        if set.is_empty() {
            say!(
                "{}",
                t!(
                    "No budget set here: the Worker uses its options (--max-job-*).",
                    "Aquí no hay presupuesto fijado: el Worker usa sus opciones (--max-job-*)."
                )
            );
        } else {
            for (key, value) in &set {
                say!("{key} = {value}");
            }
        }
        return Ok(());
    }
    write_budget_file(data_dir, set, changes)?;
    if running {
        say!(
            "{}",
            t!(
                "The Worker changes its budget within a second (its output says whether it could) and tells the Master. Running jobs go on.",
                "El Worker cambia su presupuesto en un segundo (su salida dice si pudo) y se lo dice al Master. Los trabajos en marcha siguen."
            )
        );
    } else {
        say!(
            "{}",
            t!(
                "No Worker is running here; it will start with this budget.",
                "Aquí no hay ningún Worker en marcha; arrancará con este presupuesto."
            )
        );
    }
    Ok(())
}

/// Writes `changes` over what the budget file already set (`set`), checked
/// first, so a mistake is told now and not in the Worker's log.
fn write_budget_file<const N: usize>(
    data_dir: &Path,
    mut set: Vec<(String, String)>,
    changes: [(&str, Option<String>); N],
) -> Result<()> {
    for (key, value) in changes {
        if let Some(value) = value {
            set.retain(|(existing, _)| existing != key);
            set.push((key.to_owned(), value));
        }
    }
    let mut text = String::new();
    for (key, value) in &set {
        text.push_str(&format!("{key}={value}\n"));
    }
    limits::set_budget(fusion_resources::Budget::detect_default()?, &text)?;
    fs::create_dir_all(data_dir).with_context(|| format!("creating {}", data_dir.display()))?;
    let path = data_dir.join(limits::BUDGET_FILE);
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, &text).with_context(|| format!("writing {}", temporary.display()))?;
    fs::rename(&temporary, &path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// A budget the Master sent (from the dashboard): written to the budget
/// file like `fusion worker budget`, so it stays after a restart and the
/// running Worker applies it within [`PAUSE_CHECK`]. Only with
/// --allow-master-budget, and never above the machine.
fn master_budget(data_dir: &Path, allowed: bool, budget: &JobBudget) -> Result<String> {
    anyhow::ensure!(
        allowed,
        "{}",
        t!(
            "this Worker does not let the Master change its budget (start it with --allow-master-budget)",
            "este Worker no deja que el Master cambie su presupuesto (arráncalo con --allow-master-budget)"
        )
    );
    let (memory, cpus) = fusion_resources::machine_size()?;
    anyhow::ensure!(
        (10..=cpus.saturating_mul(1000)).contains(&budget.cpu_millicores)
            && (MIN_MASTER_BUDGET_MEMORY..=memory).contains(&budget.memory_max_bytes),
        "{}",
        t!(
            "budget outside this machine ({cpus} CPUs, {memory} bytes)",
            "presupuesto fuera de este equipo ({cpus} CPU, {memory} bytes)"
        )
    );
    let set = limits::read_budget_file(data_dir)
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect();
    let cpus = format!("{}", f64::from(budget.cpu_millicores) / 1000.0);
    write_budget_file(
        data_dir,
        set,
        [
            ("cpus", Some(cpus.clone())),
            ("memory", Some(budget.memory_max_bytes.to_string())),
        ],
    )?;
    let memory = fusion_resources::format_bytes(budget.memory_max_bytes);
    Ok(t!(
        "The Master asked for a budget of {cpus} CPUs and {memory}; it applies within a second.",
        "El Master pidió un presupuesto de {cpus} CPU y {memory}; se aplica en un segundo."
    ))
}

/// The Worker and what it runs, never an application of its owner's.
fn own_processes(policy: &executor::ExecutionPolicy) -> apps::Own {
    apps::Own {
        pid: std::process::id(),
        cgroup: policy.cgroups.as_ref().and_then(|cgroups| {
            let inside = cgroups.own_dir().strip_prefix("/sys/fs/cgroup").ok()?;
            Some(format!("/{}", inside.display()))
        }),
    }
}

/// Follows the pause mark and the budget file for as long as the Worker
/// runs (`base`: the budget of its options).
async fn follow_owner(
    data_dir: PathBuf,
    executor: Arc<tokio::sync::Mutex<Executor>>,
    base: fusion_resources::Budget,
    apps: tokio::sync::watch::Sender<apps::Local>,
    ticked: BTreeSet<&'static str>,
) {
    let mark = data_dir.join(PAUSE_MARK);
    let mut tick = tokio::time::interval(PAUSE_CHECK);
    let mut budget_file = limits::read_budget_file(&data_dir);
    let dirs = apps::dirs();
    let mut stamp = apps::stamp(&dirs);
    let mut linger = apps::Linger::default();
    let mut ahead = ahead::Follow::default();
    // Its own processes and its jobs' never make it busy.
    let own = own_processes(&executor.lock().await.policy);
    let mut ticks: u64 = 0;
    // Seconds since what it helps with is not what it started with.
    let mut changed: u32 = 0;
    let mut stuck = false;
    loop {
        tick.tick().await;
        ticks += 1;
        changed = if stuck || helps::ticked(&data_dir) == ticked {
            0
        } else {
            changed + 1
        };
        // Told first, so the Master sends nothing meanwhile. The lock stays
        // held: no job can start between looking and starting again.
        if changed > RESTART_NOTICE {
            let executor = executor.lock().await;
            if executor.running_jobs() == 0 {
                say!(
                    "{}",
                    t!(
                        "What this machine helps with changed in its panel: starting again to apply it.",
                        "En su panel ha cambiado con qué ayuda este equipo: se arranca otra vez para aplicarlo."
                    )
                );
                let error = upkeep::restart();
                stuck = true;
                say_err!(
                    "{}",
                    t!(
                        "It could not start again ({error:#}): restart the Worker to apply it.",
                        "No ha podido arrancar otra vez ({error:#}): reinicia el Worker para aplicarlo."
                    )
                );
            }
        }
        let restarting = changed > 0 && !stuck;
        // Aplicaciones: the menu every 10 s if its folders changed, the
        // marked ones every 2 s.
        if ticks % 2 == 0 {
            let fresh = if ticks % 10 == 0 {
                apps::stamp(&dirs)
            } else {
                stamp.clone()
            };
            let rescan = fresh != stamp;
            let (data_dir, dirs, old, own) = (
                data_dir.clone(),
                dirs.clone(),
                apps.borrow().clone(),
                own.clone(),
            );
            let idle = executor.lock().await.running_jobs() == 0;
            let mut follow = std::mem::take(&mut ahead);
            let read = tokio::task::spawn_blocking(move || {
                let entries = if rescan {
                    apps::all(&dirs)
                } else {
                    old.entries
                };
                let chosen = apps::Chosen::read(&data_dir);
                let mut marked = apps::marked_programs(&entries, &chosen.followed());
                if !chosen.ahead.is_empty() {
                    // Only to read ahead: neither makes it busy.
                    for id in ahead::LAUNCHERS {
                        if !marked.iter().any(|(one, _)| one == id) {
                            let starts = apps::Starts::Program(id.to_owned());
                            marked.push((id.to_owned(), Some(starts)));
                        }
                    }
                }
                let open: Vec<_> = apps::open_all(Path::new("/proc"), &marked, &own)
                    .into_iter()
                    .map(|one| {
                        let starts = marked.iter().find(|(id, _)| *id == one.id);
                        let starts = starts.and_then(|(_, starts)| starts.clone());
                        (one, starts)
                    })
                    .collect();
                let mut given = prefer::NOW.lock().expect("preference lock");
                given.follow(&chosen.prefer, &open, &prefer::Systemd);
                let preferred: Vec<String> = given.units.keys().cloned().collect();
                let why = given.why.iter().map(|(id, why)| (id.clone(), *why));
                let not_preferred: Vec<_> = why.collect();
                drop(given);
                // Also when it could not go first: at full speed it can.
                let full_speed =
                    prefer::full_speed(open.iter().any(|(one, _)| chosen.prefer.contains(&one.id)));
                let now = std::time::Instant::now();
                let tasks = follow.tick(now, &chosen.ahead, &entries, &open, idle && resting());
                ahead::run(&data_dir, tasks);
                if chosen.ahead != old.chosen.ahead {
                    ahead::forget(&data_dir, &chosen.ahead);
                }
                if let Err(error) = shaders::keep(!chosen.shaders.is_empty()) {
                    say_err!("{error:#}");
                }
                let open = open
                    .into_iter()
                    .map(|(one, _)| one.id)
                    .find(|id| chosen.room.contains(id));
                let local = apps::Local {
                    share: apps::share(&data_dir),
                    chosen,
                    entries,
                    open,
                    restarting,
                    preferred,
                    not_preferred,
                    full_speed,
                    can_speed: prefer::can_speed(),
                };
                (local, follow)
            })
            .await;
            if let Ok((mut new, follow)) = read {
                (stamp, ahead) = (fresh, follow);
                new.open = linger.update(new.open, std::time::Instant::now());
                apps.send_if_modified(|local| {
                    let changed = *local != new;
                    *local = new;
                    changed
                });
            }
        }
        let paused = mark.exists();
        let told = executor.lock().await.set_paused(paused).await;
        if !told.is_empty() {
            say!("{told}");
        }
        let file = limits::read_budget_file(&data_dir);
        if file != budget_file {
            budget_file = file;
            match limits::set_budget(base, &budget_file) {
                Ok(budget) => {
                    let told = executor.lock().await.set_budget(budget);
                    if !told.is_empty() {
                        say!("{told}");
                    }
                }
                Err(error) => say_err!(
                    "{}",
                    t!(
                        "Budget not changed: {error:#}",
                        "Presupuesto sin cambiar: {error:#}"
                    )
                ),
            }
        }
    }
}

/// What the Master asks to use for one application: only of this machine's
/// menu, and only while its owner lets it.
fn set_app(data_dir: &Path, local: &apps::Local, asked: &fusion_proto::v1::SetApp) -> Result<()> {
    if apps::share(data_dir) != apps::Share::Use {
        bail!(t!("its owner does not let it", "su dueño no se lo permite"));
    }
    if !local.entries.iter().any(|entry| entry.id == asked.app) {
        bail!(t!(
            "it is not in this machine's menu",
            "no está en el menú de este equipo"
        ));
    }
    for (file, on) in [
        (apps::ROOM_FILE, asked.room),
        (apps::PREFER_FILE, asked.prefer),
        (apps::AHEAD_FILE, asked.ahead),
        (apps::SHADERS_FILE, asked.shaders),
    ] {
        if let Some(on) = on {
            apps::set_mark(data_dir, file, &asked.app, on)?;
        }
    }
    Ok(())
}

/// Whether the machine has little to do: less than a quarter of its cores.
fn resting() -> bool {
    let load = fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let load = load
        .split(' ')
        .next()
        .and_then(|one| one.parse::<f64>().ok());
    let cpus = std::thread::available_parallelism().map_or(1, |cpus| cpus.get());
    load.is_some_and(|load| load < cpus as f64 / 4.0)
}

/// Takes the data directory for this Worker, or says another one has it.
fn hold_instance_lock(data_dir: &Path) -> Result<nix::fcntl::Flock<fs::File>> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::create_dir_all(data_dir).with_context(|| format!("creating {}", data_dir.display()))?;
    let path = data_dir.join(INSTANCE_LOCK);
    let file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusiveNonblock).map_err(|_| {
        anyhow::anyhow!(fusion_i18n::t!(
            "another Fusion Worker is running with {}: stop it first (or use another --data-dir)",
            "ya hay otro Worker de Fusion en marcha con {}: páralo primero (o usa otro --data-dir)",
            data_dir.display()
        ))
    })
}

async fn join(options: JoinOptions) -> Result<()> {
    if options
        .node_name
        .as_ref()
        .is_some_and(|name| name.trim().is_empty() || name.len() > 128)
    {
        bail!(
            "{}",
            fusion_i18n::t!(
                "Worker name must contain 1 to 128 characters",
                "el nombre del Worker debe tener de 1 a 128 caracteres"
            )
        );
    }
    let recover_node_id = options
        .recover_node_id
        .as_deref()
        .map(|node_id| {
            Uuid::parse_str(node_id)
                .map(|node_id| node_id.to_string())
                .with_context(|| {
                    fusion_i18n::t!(
                        "--recover-node-id must be a UUID",
                        "--recover-node-id tiene que ser un UUID"
                    )
                })
        })
        .transpose()?;
    // One Worker per data directory: a second one would share the identity
    // and, starting, delete the directories of the first one's jobs.
    let _instance = hold_instance_lock(&options.data_dir)?;
    // Bound now, so a port in use is told before pairing.
    let panel_listener = match options.dashboard {
        Some(address) => Some(dashboard::bind(address)?),
        None if options.panel_by_default => {
            match dashboard::bind(dashboard::DEFAULT_BIND.parse()?) {
                Ok(listener) => Some(listener),
                Err(error) => {
                    say!(
                        "{}",
                        t!(
                            "No panel for this Worker: {error:#}",
                            "Este Worker no tiene panel: {error:#}"
                        )
                    );
                    None
                }
            }
        }
        None => None,
    };
    // A Worker that was already paired keeps trying until its Master is
    // reachable (for example after both machines restart); a new one stops
    // at the first error so a mistyped address is reported at once.
    let previously_paired = load_worker_identity(&options.data_dir)?.is_some();
    let Resolved {
        ca_pem,
        node_id,
        node_name,
        certificate_pem,
        private_key_pem,
        pending_identity_save,
        pairing_address,
    } = match options.expected_fingerprint.as_deref() {
        Some(fingerprint) => legacy_identity(&options, recover_node_id, fingerprint).await?,
        None => {
            if recover_node_id.is_some() {
                bail!(
                    "{}",
                    fusion_i18n::t!(
                        "--recover-node-id needs --fingerprint",
                        "--recover-node-id necesita --fingerprint"
                    )
                );
            }
            saved_or_code_identity(&options).await?
        }
    };
    isolation::keep_open_files_here();
    let mut registry = JobRegistry::load(&options.data_dir).with_context(|| {
        fusion_i18n::t!(
            "loading the allowed job types",
            "cargando los tipos de trabajo permitidos"
        )
    })?;
    registry.check_isolation(&options.data_dir);
    let cgroups = options.policy.cgroups.clone();
    let looked = registry.check_limits(cgroups.as_ref(), &options.data_dir);
    let registry = Arc::new(registry);
    let _looking = AbortOnDrop(tokio::spawn(isolation::keep_looking(
        Arc::clone(&registry),
        cgroups,
        options.data_dir.clone(),
        looked,
    )));
    let watched = Arc::clone(&registry);
    let _watching = AbortOnDrop(tokio::spawn(async move {
        // Only file metadata unless something changed: about 13 ms for a
        // type that sees a whole Python (6500 files, measured 31-12-2026).
        loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            let types = Arc::clone(&watched);
            let _ = tokio::task::spawn_blocking(move || types.refresh_all()).await;
        }
    }));
    let offered = registry.announced();
    let names: Vec<_> = offered.iter().map(|kind| kind.name.as_str()).collect();
    let names = names.join(", ");
    say!(
        "{}",
        t!(
            "Allowed job types: {names}",
            "Tipos de trabajo permitidos: {names}"
        )
    );
    let first_addresses: Vec<(MasterAddress, u16)> = options
        .master_ip
        .clone()
        .map(|address| (address, options.node_port))
        .into_iter()
        .chain(pairing_address)
        .collect();
    // Fails now, instead of retrying forever, if there is nowhere to look.
    master_candidates(
        &first_addresses,
        &options.data_dir,
        options.mdns,
        options.node_port,
    )?;
    let ticked = helps::ticked(&options.data_dir);
    let compile_units = options.compile_units || ticked.contains(helps::COMPILE);
    let (compile_support, bwrap) = compile::support(compile_units, &options.data_dir);
    if compile_units {
        match &bwrap {
            Some(path) => {
                let path = path.display();
                say!(
                    "{}",
                    t!(
                        "Compilation units: enabled (sandbox: {path}).",
                        "Unidades de compilación: activadas (aislamiento: {path})."
                    )
                )
            }
            None => {
                let reason = &compile_support.unavailable_reason;
                say_err!(
                    "{}",
                    t!(
                        "WARNING: compilation units are disabled: {reason}",
                        "AVISO: las unidades de compilación están desactivadas: {reason}"
                    )
                )
            }
        }
    }
    let mut compile_support = compile_support;
    let session_compile_units = bwrap.is_some();
    // Beside its Master the jobs' budget is every CPU (its owner launched
    // them); units of other nodes' builds still leave the owner a thread.
    let unit_threads = {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let master_here = options
            .master_ip
            .as_ref()
            .is_some_and(|address| limits::is_this_machine(address.ip));
        if master_here {
            threads.saturating_sub(1).max(1)
        } else {
            threads
        }
    };
    compile_support.slots = unit_slots(&options.policy, unit_threads);
    let (update_blocked, binary_sha256) = upkeep::program_state();
    let networks = net::probe();
    if let Err(why) = &networks {
        say!(
            "{}",
            t!(
                "Private networks (services): not available here: {why}",
                "Redes privadas (servicios): no disponibles aquí: {why}"
            )
        );
    }
    let job_support = JobSupport {
        types: registry.announced(),
        cpu_millicores: options.policy.budget.cpu_millicores,
        memory_max_bytes: options.policy.budget.memory_max_bytes,
        can_freeze: options.policy.cgroups.is_some(),
        master_budget: options.allow_master_budget,
        keeps_backups: true,
        self_update: update_blocked.is_empty(),
        self_update_blocked: update_blocked,
        binary_sha256,
        networks: networks.is_ok(),
        networks_blocked: networks.err().unwrap_or_default(),
        jobs_memory_headroom_bytes: 0,
        // Its limits: see where it registers.
        ..JobSupport::default()
    };
    let policy = Arc::new(options.policy);
    let (event_tx, event_rx) = mpsc::channel(256);
    let answers = event_tx.clone();
    let executor = Executor::new(
        Arc::clone(&registry),
        event_tx,
        options.data_dir.join("jobs"),
        Arc::clone(&policy),
    )
    .with_finished(options.data_dir.join("finished"));
    let leftovers = executor.clear_leftovers();
    if leftovers > 0 {
        say!(
            "{}",
            t!(
                "Deleted {leftovers} job director(ies) left by an earlier run.",
                "Borradas {leftovers} carpeta(s) de trabajos de una ejecución anterior."
            )
        );
    }
    // Builds launched on this machine, relayed to the Master while connected.
    let relay = build_relay::Relay::new(options.data_dir.clone());
    let _relay_server =
        build_relay::start(relay.clone()).map(|(task, guard)| (AbortOnDrop(task), guard));
    let paused = executor.paused();
    let budget = executor.budget();
    let cpu_limited = policy
        .cgroups
        .as_ref()
        .is_some_and(|cgroups| cgroups.controllers().cpu);
    let executor = Arc::new(tokio::sync::Mutex::new(executor));
    let (apps_sender, apps) = tokio::sync::watch::channel(apps::Local {
        share: apps::share(&options.data_dir),
        chosen: apps::Chosen::read(&options.data_dir),
        entries: apps::all(&apps::dirs()),
        can_speed: prefer::can_speed(),
        ..apps::Local::default()
    });
    let _owner = AbortOnDrop(tokio::spawn(follow_owner(
        options.data_dir.clone(),
        Arc::clone(&executor),
        options.base_budget,
        apps_sender,
        ticked.clone(),
    )));
    let _yield = match &policy.cgroups {
        Some(cgroups) if options.yield_cpu => {
            if let Err(why) = owner::own_cores() {
                say!(
                    "{}",
                    t!(
                        "Jobs may share CPU cores with the owner's programs (no core scheduling: {why}).",
                        "Los trabajos pueden compartir núcleos con los programas del dueño (sin planificación por núcleo: {why})."
                    )
                );
            }
            Some(AbortOnDrop(tokio::spawn(owner::follow(
                Arc::clone(&executor),
                PathBuf::from("/sys/fs/cgroup"),
                cgroups.own_dir().to_path_buf(),
            ))))
        }
        _ => None,
    };
    let link = dashboard::Link::default();
    let _panel = match panel_listener {
        Some(listener) => {
            let address = listener.local_addr()?;
            let panel = dashboard::Panel {
                node_id: node_id.clone(),
                node_name: node_name.clone(),
                data_dir: options.data_dir.clone(),
                args: dashboard::shown_args(std::env::args()),
                link: Arc::clone(&link),
                paused: paused.clone(),
                budget: budget.clone(),
                base: options.base_budget,
                allow_master_budget: options.allow_master_budget,
                compile_units: session_compile_units,
                helps_why: helps_why(&ticked, &registry, &compile_support, &options.data_dir),
                ticked,
                registry: Arc::clone(&registry),
                journal: executor.lock().await.journal(),
                apps: apps.clone(),
            };
            say!(
                "{}",
                t!(
                    "Worker panel: http://{address}/",
                    "Panel del Worker: http://{address}/"
                )
            );
            Some(AbortOnDrop(tokio::spawn(dashboard::serve(
                listener,
                Arc::new(panel),
            ))))
        }
        None => None,
    };
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .with_context(|| {
        fusion_i18n::t!(
            "waiting for shutdown signal",
            "esperando la señal de apagado"
        )
    })?;
    let (told, stop) = tokio::sync::watch::channel(None);
    tokio::spawn(async move {
        interrupt.recv().await;
        told.send_replace(Some(Instant::now()));
    });
    let mut session = Session {
        stop,
        link,
        relay,
        executor,
        paused,
        apps,
        budget,
        cpu_limited,
        unit_threads,
        events: Arc::new(tokio::sync::Mutex::new(event_rx)),
        answers,
        stop_watching: Arc::default(),
        generation: Arc::new(AtomicU64::new(0)),
        asleep_at_contact: time_asleep(),
        first_addresses,
        mdns: options.mdns,
        node_port: options.node_port,
        ca_pem,
        validity: fusion_network::certificate_validity(&certificate_pem)?,
        renewal_tried: None,
        certificate_pem,
        private_key_pem,
        node_id,
        node_name,
        data_dir: options.data_dir.clone(),
        probe: HardwareProbe::new(),
        pending_identity_save,
        protocol: options.protocol,
        compile: compile_support,
        jobs: job_support,
        lost: registry.lost(),
        registry,
        bwrap,
        files: Arc::new(artifacts::Transfer::new(
            options.data_dir.join("artifacts"),
            options.files_cache,
        )),
        net: Arc::default(),
    };

    let mut connected_once = false;
    loop {
        // Jobs kept through a disconnection must stop in order (SIGTERM,
        // then SIGKILL) when the Worker leaves: Ctrl+C while reconnecting,
        // or a Master that now refuses it for good.
        // Here and not inside: whatever it was waiting for (a Master that
        // stopped answering), it stops at once.
        let stop = told_to_stop(session.stop.clone());
        let ended = tokio::select! {
            ended = session.run(&mut connected_once) => Some(ended),
            () = stop => None,
        };
        let error = match ended {
            None => {
                say!("{}", t!("Stopping Worker.", "Parando el Worker."));
                session
                    .stop_jobs(&fusion_i18n::t!(
                        "Worker is shutting down",
                        "el Worker se está apagando"
                    ))
                    .await;
                return Ok(());
            }
            Some(Err(error)) => error,
        };
        *session.link.lock().expect("link lock") = None;
        if (!connected_once && !previously_paired) || is_permanent_error(&error) {
            session
                .stop_jobs(&fusion_i18n::t!(
                    "the Master no longer accepts this Worker",
                    "el Master ya no acepta este Worker"
                ))
                .await;
            return Err(error);
        }
        if executor::now_unix_ms() > session.validity.ends_ms {
            let (ends, node_id) = (&session.validity.ends, &session.node_id);
            say_err!(
                "{}",
                t!(
                    "This Worker's certificate ended on {ends}, so its Master refuses it. Pair it again as a new Worker (move its worker-identity.json and worker-{node_id} directory aside first).",
                    "El certificado de este Worker caducó el {ends} y su Master lo rechaza. Emparéjalo otra vez como Worker nuevo (antes aparta su worker-identity.json y la carpeta worker-{node_id})."
                )
            );
        }
        let delay = reconnect_delay(&error);
        if connected_once && delay == RETELL_DELAY {
            say!("{error:#}");
        } else if connected_once {
            let seconds = RECONNECT_DELAY.as_secs();
            say_err!(
                "{}",
                t!(
                    "Lost connection to the Master: {error:#}",
                    "Se perdió la conexión con el Master: {error:#}"
                )
            );
            say_err!(
                "{}",
                t!(
                    "Reconnecting in {seconds} s.",
                    "Reconectando en {seconds} s."
                )
            );
        } else {
            let seconds = RECONNECT_DELAY.as_secs();
            say_err!(
                "{}",
                t!(
                    "The Master is not reachable yet: {error:#}",
                    "Aún no se llega al Master: {error:#}"
                )
            );
            say_err!(
                "{}",
                t!(
                    "Trying again in {seconds} s (Ctrl+C to stop).",
                    "Se vuelve a intentar en {seconds} s (Ctrl+C para parar)."
                )
            );
        }
        tokio::select! {
            () = told_to_stop(session.stop.clone()) => {
                say!("{}", t!("Stopping Worker.", "Parando el Worker."));
                session.stop_jobs(&fusion_i18n::t!("Worker is shutting down", "el Worker se está apagando")).await;
                return Ok(());
            }
            () = tokio::time::sleep(delay) => {}
        }
    }
}

/// Waits until the Worker is told to stop (at once if it already was).
async fn told_to_stop(mut stop: tokio::sync::watch::Receiver<Option<Instant>>) {
    if stop.wait_for(Option::is_some).await.is_err() {
        // Nobody listens any more: never.
        std::future::pending::<()>().await;
    }
}

/// Aborts a task when dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Session {
    /// When Ctrl+C or systemd told it to stop. Listened to all the time: a
    /// signal that arrives while something else is awaited is not lost.
    stop: tokio::sync::watch::Receiver<Option<Instant>>,
    /// Whether it reaches its Master now, for its panel.
    link: dashboard::Link,
    /// Relays builds launched on this machine to the Master.
    relay: build_relay::Relay,
    /// Runs the jobs; outlives each connection, so jobs can survive a
    /// short disconnection.
    executor: Arc<tokio::sync::Mutex<Executor>>,
    /// Whether its owner paused it, told to the Master in each heartbeat.
    paused: tokio::sync::watch::Receiver<bool>,
    /// Aplicaciones: its menu and whether a marked one is open, told to the
    /// Master in heartbeats (the list only when it changed).
    apps: tokio::sync::watch::Receiver<apps::Local>,
    /// Its budget for jobs now, told to the Master in each heartbeat.
    budget: tokio::sync::watch::Receiver<fusion_resources::Budget>,
    /// Whether its CPU budget is enforced (then it compiles at most that
    /// many units at once).
    cpu_limited: bool,
    /// Threads units may use: one fewer beside its Master.
    unit_threads: usize,
    /// Events of the jobs, forwarded to whichever job channel is open.
    events: Arc<tokio::sync::Mutex<mpsc::Receiver<WorkerJobEvent>>>,
    /// For answers to the Master that are not job events (S2, D4).
    answers: mpsc::Sender<WorkerJobEvent>,
    /// Ends the watching of an application under way.
    stop_watching: Arc<AtomicBool>,
    /// Counts job channels; a grace period ends only if no new one opened.
    generation: Arc<AtomicU64>,
    /// [`time_asleep`] when the Master last answered.
    asleep_at_contact: Duration,
    /// Addresses tried first on every attempt: the one given on the command
    /// line and the one used to pair. Remembered ones follow, then mDNS.
    first_addresses: Vec<(MasterAddress, u16)>,
    /// Look for the Master with mDNS when no known address answers.
    mdns: bool,
    node_port: u16,
    ca_pem: String,
    certificate_pem: String,
    private_key_pem: String,
    node_id: String,
    node_name: String,
    data_dir: PathBuf,
    probe: HardwareProbe,
    pending_identity_save: Option<WorkerIdentity>,
    /// Of `certificate_pem`, and when another was last asked for.
    validity: fusion_network::Validity,
    renewal_tried: Option<Instant>,
    protocol: WorkerProtocol,
    /// Whether this Worker accepts compilation units, told to the Master.
    compile: CompileSupport,
    /// The jobs it runs and its budget, told to the Master (Phase 5).
    jobs: JobSupport,
    /// Its job types: one can go off while it runs (Phase 7.0).
    registry: Arc<JobRegistry>,
    lost: tokio::sync::watch::Receiver<job_types::Lost>,
    /// The sandbox program, when units are accepted.
    bwrap: Option<PathBuf>,
    /// Job files (Alfa 1a): kept across connections, so a download cut by
    /// a disconnection goes on over the next one.
    files: Arc<artifacts::Transfer>,
    /// Alfa 1b: its jobs in private networks.
    net: Arc<net::Net>,
}

impl Session {
    /// Units it compiles at once within its budget now.
    fn unit_slots(&self, budget: &tokio::sync::watch::Receiver<fusion_resources::Budget>) -> u32 {
        slots_within(
            self.unit_threads,
            self.cpu_limited.then_some(budget.borrow().cpu_millicores),
        )
    }

    /// When it was told to stop, or now.
    fn told(&self) -> std::time::Instant {
        self.stop.borrow().unwrap_or_else(Instant::now).into_std()
    }

    /// Runs one connection to the Master, until it fails.
    async fn run(&mut self, connected_once: &mut bool) -> Result<Infallible> {
        let (master, master_addr, node_channel) = self.connect().await?;
        let mut node_client = NodeServiceClient::new(node_channel.clone());
        let announced = self.protocol.range();
        let mut register = self
            .protocol
            .register_message(&self.node_id, &self.node_name);
        if matches!(self.protocol, WorkerProtocol::Range(_)) {
            register.compile = Some(CompileSupport {
                slots: self.unit_slots(&self.budget),
                ..self.compile.clone()
            });
            // Phase 7.0: without what is off now. In a copy: it may come back.
            let mut jobs = self.jobs.clone();
            if let Some(why) = self.lost.borrow_and_update().get(&None) {
                jobs.networks = false;
                jobs.networks_blocked = why.clone();
            }
            jobs.types = self.registry.announced();
            let limits = self.registry.enforceable();
            jobs.limits_known = true;
            jobs.limit_memory = limits.memory;
            jobs.limit_cpu = limits.cpu;
            jobs.limit_pids = limits.pids;
            register.jobs = Some(jobs);
        }
        let status = node_client
            .register(register)
            .await
            .map_err(|status| registration_error(status, &announced))?
            .into_inner();
        let negotiated =
            protocol::accept_master_choice(&announced, status.protocol, &status.software_version)
                .map_err(|mismatch| IncompatibleVersions(mismatch.to_string()))?;
        if let Some(identity) = self.pending_identity_save.take() {
            save_worker_identity(&self.data_dir, &identity)?;
        }
        // Link-local IPv6 needs its interface, which can change: those are
        // found again with mDNS instead of being saved.
        if !master.is_link_local() {
            if let Err(error) = remember_master_address(
                &self.data_dir,
                &self.node_id,
                master.ip,
                master_addr.port(),
            ) {
                say_err!(
                    "{}",
                    fusion_i18n::t!(
                        "Could not remember the Master address: {error:#}",
                        "No se pudo guardar la dirección del Master: {error:#}"
                    )
                );
            }
        }
        *connected_once = true;
        *self.link.lock().expect("link lock") =
            Some((master_addr.to_string(), executor::now_unix_ms()));

        let initial_snapshot = self
            .probe
            .collect(Some(master_addr), None)
            .with_context(|| {
                fusion_i18n::t!(
                    "collecting initial hardware capabilities",
                    "leyendo las capacidades iniciales del hardware"
                )
            })?;
        node_client
            .update_resources(ResourceUpdate {
                capabilities: Some(snapshot_to_proto(&self.node_id, initial_snapshot)),
            })
            .await
            .with_context(|| {
                fusion_i18n::t!(
                    "sending initial hardware capabilities",
                    "enviando las capacidades iniciales del hardware"
                )
            })?;
        // Printed once the Master has stored the capabilities, so the line
        // means "ready". Keep its text: scripts and tests wait for it.
        say!(
            "{}",
            t!(
                "Worker registered and connected. Sending heartbeat every 5 seconds.",
                "Worker registrado y conectado. Envía un latido cada 5 segundos."
            )
        );
        say!(
            "{}",
            t!("Master address: {master}", "Dirección del Master: {master}")
        );
        if status.software_version.is_empty() {
            say!(
                "{}",
                t!(
                    "Protocol version: {negotiated} (Master from before version negotiation)",
                    "Versión del protocolo: {negotiated} (Master de antes de negociar versiones)"
                )
            );
        } else {
            let version = &status.software_version;
            say!(
                "{}",
                t!(
                    "Protocol version: {negotiated} (Master: Fusion {version})",
                    "Versión del protocolo: {negotiated} (Master: Fusion {version})"
                )
            );
        }

        // Units only come from a Master that negotiated them.
        let compile = self
            .bwrap
            .clone()
            .filter(|_| negotiated >= protocol::COMPILE_UNITS)
            .map(|bwrap| {
                Arc::new(compile::CompileContext::new(
                    bwrap,
                    self.data_dir.join("toolchains"),
                    toolchain_fetcher(node_channel.clone()),
                ))
            });
        let resumable = negotiated >= protocol::RESUMABLE_JOBS;
        // Builds go over a connection of their own (see build_channel); if
        // it cannot be opened, over this one, as before.
        let relay_channel = match build_channel(
            master_addr,
            &self.ca_pem,
            (&self.certificate_pem, &self.private_key_pem),
        )
        .await
        {
            Ok(channel) => channel,
            Err(error) => {
                say_err!(
                    "{}",
                    fusion_i18n::t!(
                        "Builds share the main connection: {error:#}",
                        "Los builds comparten la conexión principal: {error:#}"
                    )
                );
                node_channel.clone()
            }
        };
        self.relay.connected(relay_channel, negotiated);
        // Files only with a Master that speaks them (Alfa 1a).
        {
            let mut executor = self.executor.lock().await;
            if negotiated >= protocol::ARTIFACTS {
                self.files.set_channel(node_channel.clone());
                executor.set_files(Some(Arc::clone(&self.files)));
            } else {
                executor.set_files(None);
            }
            // Private networks too (Alfa 1b), if this machine can make them.
            if negotiated >= protocol::NETWORKS
                && self.jobs.networks
                && !self.lost.borrow().contains_key(&None)
            {
                self.net.connect(node_channel.clone());
                executor.set_net(Some(Arc::clone(&self.net)));
            } else {
                executor.set_net(None);
            }
        }
        let result = self
            .job_session(
                &mut node_client,
                node_channel,
                compile,
                resumable,
                negotiated >= protocol::OUTPUT_OFFSETS,
                master_addr,
            )
            .await;
        self.relay.disconnected();
        let mut executor = self.executor.lock().await;
        match &result {
            Err(error) if resumable && !is_permanent_error(error) => {
                executor
                    .stop_units(&fusion_i18n::t!(
                        "the connection to the Master was lost",
                        "se perdió la conexión con el Master"
                    ))
                    .await;
                let kept = executor.running_jobs();
                drop(executor);
                if kept > 0 {
                    let seconds = JOB_GRACE.as_secs();
                    say!(
                        "{}",
                        t!(
                            "Keeping {kept} running job(s) for up to {seconds} s while reconnecting.",
                            "Se mantienen {kept} trabajo(s) en marcha hasta {seconds} s mientras se reconecta."
                        )
                    );
                }
                self.watch_grace();
            }
            _ => {
                let reason = fusion_i18n::t!(
                    "Worker lost the connection to the Master",
                    "el Worker perdió la conexión con el Master"
                );
                if executor.running_jobs() > 0 {
                    {
                        let running = executor.running_jobs();
                        say!(
                            "{}",
                            t!(
                                "Stopping {running} running job(s).",
                                "Parando {running} trabajo(s) en marcha."
                            )
                        );
                    }
                }
                let told = self.told();
                executor.shutdown(&reason, told).await;
            }
        }
        result
    }

    /// Opens the job channel (handing back the jobs kept from an earlier
    /// one, with protocol 4) and serves it until the connection ends.
    async fn job_session(
        &mut self,
        node_client: &mut NodeServiceClient<Channel>,
        node_channel: Channel,
        compile: Option<Arc<compile::CompileContext>>,
        resumable: bool,
        resend_output: bool,
        master_addr: SocketAddr,
    ) -> Result<Infallible> {
        // From here a grace period still running belongs to the past.
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.asleep_at_contact = time_asleep();
        let resume = {
            let mut executor = self.executor.lock().await;
            executor.set_compile(compile);
            if resumable {
                executor.touch_finished();
                let resume = executor.resumable();
                // R6: what the Master may have missed of their output
                // goes before their final events.
                let output = if resend_output {
                    executor.kept_output(&resume.job_ids)
                } else {
                    Vec::new()
                };
                Some((resume, output, executor.finished_events()))
            } else {
                // An older Master interrupted them itself.
                let left = executor.running_jobs();
                if left > 0 {
                    say!(
                        "{}",
                        t!(
                            "Stopping {left} job(s) from the previous connection: this Master cannot take them back.",
                            "Parando {left} trabajo(s) de la conexión anterior: este Master no puede recuperarlos."
                        )
                    );
                }
                executor
                    .shutdown(
                        &fusion_i18n::t!(
                            "the Master cannot take back jobs of an earlier connection",
                            "el Master no puede recuperar trabajos de una conexión anterior"
                        ),
                        std::time::Instant::now(),
                    )
                    .await;
                executor.forget_finished();
                None
            }
        };
        if resume.is_none() {
            let mut events = self.events.lock().await;
            while events.try_recv().is_ok() {}
        }
        let kept = resume
            .as_ref()
            .map_or(0, |(resume, ..)| resume.job_ids.len());
        // The job channel carries the events of the persistent queue; with
        // protocol 4 it opens with JobResume and the final events kept.
        let (session_tx, session_rx) = mpsc::channel(256);
        let events = Arc::clone(&self.events);
        let _forwarder = AbortOnDrop(tokio::spawn(async move {
            if let Some((resume, output, finals)) = resume {
                let resume = WorkerJobEvent {
                    event: Some(JobEvent::Resume(resume)),
                    ..WorkerJobEvent::default()
                };
                if session_tx.send(resume).await.is_err() {
                    return;
                }
                for event in output {
                    if session_tx.send(event).await.is_err() {
                        return;
                    }
                }
                // Then what waited in the queue: the rest of the output of
                // the jobs that ended, which the Master ignores after their
                // final event.
                let queued = events.lock().await.len();
                for _ in 0..queued {
                    let event = events.lock().await.recv().await;
                    let Some(event) = event else { return };
                    if session_tx.send(event).await.is_err() {
                        return;
                    }
                }
                for event in finals {
                    if session_tx.send(event).await.is_err() {
                        return;
                    }
                }
            }
            loop {
                let event = events.lock().await.recv().await;
                let Some(event) = event else { return };
                if session_tx.send(event).await.is_err() {
                    return;
                }
            }
        }));
        let mut commands = JobServiceClient::new(node_channel)
            .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
            .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES)
            .job_channel(ReceiverStream::new(session_rx))
            .await
            .with_context(|| {
                fusion_i18n::t!("opening the job channel", "abriendo el canal de trabajos")
            })?
            .into_inner();
        say!(
            "{}",
            t!(
                "Job channel open. Waiting for jobs.",
                "Canal de trabajos abierto. Esperando trabajos."
            )
        );
        if kept > 0 {
            say!(
                "{}",
                t!(
                    "Told the Master about {kept} recent job(s) to take back.",
                    "Avisado el Master de {kept} trabajo(s) recientes para recuperar."
                )
            );
        }
        let executor = Arc::clone(&self.executor);
        let served = self
            .serve(node_client, &mut commands, &executor, master_addr)
            .await;
        // What finished just before the connection died may never have
        // reached the Master: kept until the next one, however long.
        executor.lock().await.touch_finished();
        served
    }

    /// After losing the Master: the kept jobs stop if no new job channel
    /// opens within [`JOB_GRACE`].
    fn watch_grace(&self) {
        let generation = Arc::clone(&self.generation);
        let seen = generation.load(Ordering::SeqCst);
        let executor = Arc::clone(&self.executor);
        let events = Arc::clone(&self.events);
        let asleep_before = self.asleep_at_contact;
        tokio::spawn(async move {
            let lost = Instant::now();
            let (mut woke, mut slept) = (lost, time_asleep());
            // Second by second: the machine may be suspended meanwhile.
            while !grace_over(
                lost.elapsed(),
                slept.saturating_sub(asleep_before),
                woke.elapsed(),
            ) {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let now = time_asleep();
                if now.saturating_sub(slept) >= Duration::from_secs(1) {
                    (woke, slept) = (Instant::now(), now);
                }
                if generation.load(Ordering::SeqCst) != seen {
                    return;
                }
            }
            let mut executor = executor.lock().await;
            if generation.load(Ordering::SeqCst) != seen {
                return;
            }
            let running = executor.running_jobs();
            if running > 0 {
                let seconds = JOB_GRACE.as_secs();
                say!(
                    "{}",
                    t!(
                        "The Master did not come back in {seconds} s: stopping {running} running job(s).",
                        "El Master no volvió en {seconds} s: parando {running} trabajo(s) en marcha."
                    )
                );
            }
            executor
                .abandon(&fusion_i18n::t!(
                    "the Worker lost the Master for too long",
                    "el Worker estuvo sin el Master demasiado tiempo"
                ))
                .await;
            drop(executor);
            // Their final events are not sent: the Master interrupts them.
            if let Ok(mut events) = events.try_lock() {
                while events.try_recv().is_ok() {}
            }
        });
    }

    /// Stops every job (the Worker stops).
    async fn stop_jobs(&self, reason: &str) {
        let _ = tokio::task::spawn_blocking(prefer::stop).await;
        let mut executor = self.executor.lock().await;
        if executor.running_jobs() > 0 {
            {
                let running = executor.running_jobs();
                say!(
                    "{}",
                    t!(
                        "Stopping {running} running job(s).",
                        "Parando {running} trabajo(s) en marcha."
                    )
                );
            }
        }
        executor.shutdown(reason, self.told()).await;
    }

    /// Tries the known addresses in order, then (with mDNS) the addresses
    /// where this Worker's own Master is announced, and returns the first
    /// that completes the mTLS handshake with the saved CA. A host that
    /// answers but cannot prove it is our Master is skipped like an
    /// unreachable one, so a fake announcement gets nowhere.
    async fn connect(&self) -> Result<(MasterAddress, SocketAddr, Channel)> {
        let mut failures = Vec::new();
        let mut tried = Vec::new();
        let identity = Some((self.certificate_pem.as_str(), self.private_key_pem.as_str()));
        let known = master_candidates(
            &self.first_addresses,
            &self.data_dir,
            self.mdns,
            self.node_port,
        )?;
        for (address, port) in known {
            let socket = address.socket_addr(port);
            tried.push(socket);
            match tls_channel(socket, &self.ca_pem, identity).await {
                Ok(channel) => return Ok((address, socket, channel)),
                Err(error) => failures.push(format!("{address}: {error:#}")),
            }
        }
        if self.mdns {
            let fingerprint = fusion_network::ca_fingerprint(&self.ca_pem)?;
            match browse_masters(mdns::BROWSE_TIME, Some(fingerprint.clone())).await {
                Ok(masters) => {
                    let ours: Vec<_> = masters
                        .into_iter()
                        .filter(|master| master.matches_ca(&fingerprint))
                        .collect();
                    if ours.is_empty() {
                        failures.push(fusion_i18n::t!(
                            "mDNS: this Worker's Master is not announced",
                            "mDNS: el Master de este Worker no se anuncia"
                        ));
                    }
                    for master in ours {
                        for address in master.addresses.into_iter().take(MAX_ANNOUNCED_ADDRESSES) {
                            let socket = address.socket_addr(master.node_port);
                            if tried.contains(&socket) {
                                continue;
                            }
                            tried.push(socket);
                            match tls_channel(socket, &self.ca_pem, identity).await {
                                Ok(channel) => return Ok((address, socket, channel)),
                                Err(error) => failures.push(format!("{address}: {error:#}")),
                            }
                        }
                    }
                }
                Err(error) => failures.push(format!("mDNS: {error:#}")),
            }
        }
        bail!(
            "{}",
            fusion_i18n::t!(
                "could not reach the Master:\n  {}",
                "no se pudo llegar al Master:\n  {}",
                failures.join("\n  ")
            )
        )
    }

    /// Changes this Worker's certificate for a new one, with a new key, when
    /// its end is near. A failure only waits for the next try.
    async fn renew_if_due(
        &mut self,
        master_now_ms: i64,
        node_client: &mut NodeServiceClient<Channel>,
        master_addr: SocketAddr,
        heartbeat: HeartbeatRequest,
    ) {
        if master_now_ms < self.validity.renew_from_ms
            || self
                .renewal_tried
                .is_some_and(|tried| tried.elapsed() < renewal::RETRY)
        {
            return;
        }
        self.renewal_tried = Some(Instant::now());
        let ends = self.validity.ends.clone();
        let renewed = tokio::time::timeout(
            renewal::TIMEOUT,
            self.renew(node_client, master_addr, heartbeat),
        )
        .await
        .map_err(anyhow::Error::from)
        .and_then(|renewed| renewed);
        match renewed {
            Ok(()) => {
                let ends = &self.validity.ends;
                say!(
                    "{}",
                    t!(
                        "This Worker's certificate was renewed: valid until {ends}.",
                        "Certificado de este Worker renovado: vale hasta el {ends}."
                    )
                );
            }
            Err(error)
                if error
                    .downcast_ref::<tonic::Status>()
                    .is_some_and(|status| status.code() == tonic::Code::Unimplemented) =>
            {
                say_err!(
                    "{}",
                    t!(
                        "This Worker's certificate ends on {ends} and its Master is too old to renew it: update Fusion on the Master.",
                        "El certificado de este Worker caduca el {ends} y su Master es demasiado antiguo para renovarlo: actualiza Fusion en el Master."
                    )
                );
            }
            Err(error) => say_err!(
                "{}",
                t!(
                    "Could not renew this Worker's certificate (valid until {ends}); it will try again: {error:#}",
                    "No se pudo renovar el certificado de este Worker (vale hasta el {ends}); lo volverá a intentar: {error:#}"
                )
            ),
        }
    }

    async fn renew(
        &mut self,
        node_client: &mut NodeServiceClient<Channel>,
        master_addr: SocketAddr,
        heartbeat: HeartbeatRequest,
    ) -> Result<()> {
        let (csr_pem, private_key_pem) = create_worker_csr(&self.node_id, &self.node_name)?;
        let certificate_pem = node_client
            .renew_certificate(RenewRequest { csr_pem })
            .await?
            .into_inner()
            .certificate_pem;
        let validity = fusion_network::certificate_validity(&certificate_pem)?;
        // Used once before the old one goes: the Master must take it.
        let channel = build_channel(
            master_addr,
            &self.ca_pem,
            (&certificate_pem, &private_key_pem),
        )
        .await?;
        NodeServiceClient::new(channel.clone())
            .heartbeat(heartbeat)
            .await?;
        let worker_dir = self.data_dir.join(format!("worker-{}", self.node_id));
        renewal::store(&worker_dir, &certificate_pem, &private_key_pem)?;
        self.certificate_pem = certificate_pem;
        self.private_key_pem = private_key_pem;
        self.validity = validity;
        // The builds' connection opens again by itself, with the certificate
        // it was made with. The main one ends with the session.
        self.relay.renewed(channel);
        Ok(())
    }

    async fn serve(
        &mut self,
        node_client: &mut NodeServiceClient<Channel>,
        commands: &mut tonic::Streaming<MasterJobCommand>,
        executor: &tokio::sync::Mutex<Executor>,
        master_addr: SocketAddr,
    ) -> Result<Infallible> {
        let mut missed_heartbeats = 0;
        let mut heartbeat = tokio::time::interval(Duration::from_secs(5));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        heartbeat.tick().await;
        let mut telemetry = tokio::time::interval(Duration::from_secs(3));
        telemetry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        telemetry.tick().await;
        let mut master_latency_ms = None;
        let mut paused = self.paused.clone();
        let mut apps = self.apps.clone();
        // What this connection's Master has of the list: sent on the first
        // heartbeat and when it changes.
        let mut apps_sent: Option<fusion_proto::v1::AppList> = None;
        let mut budget = self.budget.clone();
        let mut lost = self.lost.clone();
        // Phase 6: what all of Fusion uses here, told with every heartbeat.
        let policy = Arc::clone(&executor.lock().await.policy);
        let own_cgroup = policy
            .cgroups
            .as_ref()
            .map(|cgroups| cgroups.own_dir().to_owned());
        let mut cpu_before: Option<(Instant, u64)> = None;
        loop {
            tokio::select! {
                // Told to the Master at once, not at the next heartbeat.
                Ok(()) = paused.changed() => heartbeat.reset_immediately(),
                Ok(()) = apps.changed() => heartbeat.reset_immediately(),
                Ok(()) = budget.changed() => heartbeat.reset_immediately(),
                // What it runs is only told when it registers; its jobs go
                // on through a reconnection.
                Ok(()) = lost.changed() => return Err(Retell(fusion_i18n::t!(
                    "a job type or a limit changed here; reconnecting to tell the Master",
                    "aquí ha cambiado un tipo de trabajo o un límite; se reconecta para decírselo al Master"
                )).into()),
                command = commands.message() => {
                    match command.with_context(|| fusion_i18n::t!("receiving commands from the Master", "recibiendo órdenes del Master"))? {
                        Some(MasterJobCommand { command: Some(Command::Budget(budget)) }) => {
                            match master_budget(&self.data_dir, self.jobs.master_budget, &budget) {
                                Ok(told) => say!("{told}"),
                                Err(error) => say_err!("{}", t!("Budget from the Master refused: {error:#}", "Presupuesto del Master rechazado: {error:#}")),
                            }
                        }
                        Some(MasterJobCommand { command: Some(Command::KeepBackup(keep)) }) => {
                            let (files, dir, answers) = (Arc::clone(&self.files), self.data_dir.clone(), self.answers.clone());
                            tokio::spawn(async move {
                                let Some(entry) = keep.file else { return };
                                match upkeep::keep_copy(&files, &dir, &entry).await {
                                    Ok(sha256) => {
                                        say!("{}", t!("Kept a copy of the Master (encrypted).", "Guardada una copia del Master (cifrada)."));
                                        let event = JobEvent::BackupKept(fusion_proto::v1::BackupKept { sha256 });
                                        let _ = answers.send(WorkerJobEvent { event: Some(event), ..WorkerJobEvent::default() }).await;
                                    }
                                    Err(error) => say_err!("{}", t!("Could not keep the Master's copy: {error:#}", "No se pudo guardar la copia del Master: {error:#}")),
                                }
                            });
                        }
                        Some(MasterJobCommand { command: Some(Command::SelfUpdate(update)) }) => {
                            let (files, ca_pem, answers) = (Arc::clone(&self.files), self.ca_pem.clone(), self.answers.clone());
                            tokio::spawn(async move {
                                let Some(entry) = update.file else { return };
                                let error = match upkeep::apply_update(&files, &ca_pem, &entry, &update.signature).await {
                                    Ok(()) => return,
                                    Err(error) => error,
                                };
                                say_err!("{}", t!("Update from the Master refused: {error:#}", "Actualización del Master rechazada: {error:#}"));
                                let event = JobEvent::UpdateFailed(fusion_proto::v1::UpdateFailed {
                                    sha256: entry.sha256,
                                    reason: format!("{error:#}"),
                                });
                                let _ = answers.send(WorkerJobEvent { event: Some(event), ..WorkerJobEvent::default() }).await;
                            });
                        }
                        Some(MasterJobCommand { command: Some(Command::Observe(asked)) }) => {
                            // One at a time: another, or none, ends it.
                            self.stop_watching.store(true, Ordering::Relaxed);
                            if !asked.app.is_empty() {
                                say!("{}", t!(
                                    "The Master asked to watch {} from outside, to see what could speed it up.",
                                    "El Master ha pedido observar {} desde fuera, para ver qué podría acelerarla.",
                                    asked.app
                                ));
                                self.stop_watching = Arc::default();
                                observe::start(
                                    self.data_dir.clone(),
                                    &self.apps.borrow(),
                                    own_processes(&policy),
                                    asked,
                                    Arc::clone(&self.stop_watching),
                                    self.answers.clone(),
                                );
                            }
                        }
                        Some(MasterJobCommand { command: Some(Command::SetApp(asked)) }) => {
                            let local = self.apps.borrow().clone();
                            if let Err(error) = set_app(&self.data_dir, &local, &asked) {
                                say_err!("{}", t!("What the Master asked for an application was refused: {error:#}", "Rechazado lo que el Master ha pedido para una aplicación: {error:#}"));
                            }
                        }
                        Some(command) => {
                            // Its events leave through this session. If they
                            // stopped (the Master closed it while this Worker
                            // was stopped), handling it would wait forever
                            // with the executor locked: reconnect instead
                            // (22-12-2026).
                            let room = self.answers.reserve_many(EVENT_ROOM);
                            if tokio::time::timeout(EVENT_WAIT, room).await.is_err() {
                                bail!("{}", fusion_i18n::t!("job events stopped leaving for the Master", "los eventos de trabajos dejaron de llegar al Master"));
                            }
                            executor.lock().await.handle(command).await
                        }
                        None => bail!("{}", fusion_i18n::t!("the Master closed the job channel", "el Master cerró el canal de trabajos")),
                    }
                }
                _ = heartbeat.tick() => {
                    let started = Instant::now();
                    let (fusion_memory_bytes, fusion_cpu_millicores) = match &own_cgroup {
                        Some(dir) => {
                            let (memory, cpu_usec) = fusion_resources::usage(dir);
                            let millicores = cpu_usec.and_then(|usec| {
                                let before = cpu_before.replace((started, usec));
                                let (at, then) = before?;
                                let elapsed = started.duration_since(at).as_micros() as f64;
                                (elapsed > 0.0).then(|| {
                                    (usec.saturating_sub(then) as f64 * 1000.0 / elapsed) as u32
                                })
                            });
                            (memory, millicores)
                        }
                        None => (None, None),
                    };
                    // Read on its own: a borrow held across the await below
                    // blocks the owner watcher's send_replace, which blocks
                    // a runtime thread, and the Worker hung (21-12-2026).
                    let paused_now = *paused.borrow();
                    let (app_list, busy) = {
                        let local = apps.borrow();
                        (local.list(), local.open.is_some() || local.restarting)
                    };
                    let apps_new = (apps_sent.as_ref() != Some(&app_list)).then(|| app_list.clone());
                    let request = HeartbeatRequest {
                        node_id: self.node_id.clone(),
                        paused: paused_now,
                        budget: Some({
                            let budget = *budget.borrow();
                            JobBudget {
                                cpu_millicores: budget.cpu_millicores,
                                memory_max_bytes: budget.memory_max_bytes,
                            }
                        }),
                        // Phase 5: a new budget changes it without
                        // reconnecting.
                        unit_slots: self.unit_slots(&budget),
                        fusion_memory_bytes,
                        fusion_cpu_millicores,
                        jobs_memory_headroom_bytes: policy
                            .cgroups
                            .as_ref()
                            .map(fusion_resources::CgroupManager::memory_headroom),
                        apps: apps_new,
                        busy,
                        on_battery: !prefer::plugged(),
                    };
                    // Without the applications: the same ones, sent once.
                    let again = HeartbeatRequest { apps: None, ..request.clone() };
                    let answer = tokio::time::timeout(HEARTBEAT_TIMEOUT, node_client.heartbeat(request))
                    .await
                    .with_context(|| fusion_i18n::t!("heartbeat to the Master timed out", "el latido al Master no tuvo respuesta a tiempo"))
                    .and_then(|answer| answer.with_context(|| fusion_i18n::t!("sending heartbeat to the Master", "enviando el latido al Master")));
                    match answer {
                        Ok(status) => {
                            apps_sent = Some(app_list);
                            missed_heartbeats = 0;
                            self.asleep_at_contact = time_asleep();
                            master_latency_ms =
                                Some(started.elapsed().as_secs_f64() * 1000.0);
                            // By the Master's clock: it is the one that
                            // refuses a certificate.
                            let now = status.into_inner().last_seen_unix_ms;
                            self.renew_if_due(now, node_client, master_addr, again).await;
                        }
                        // Being refused (revoked) is final at once.
                        Err(error) if is_permanent_error(&error) => return Err(error),
                        Err(error) => {
                            missed_heartbeats += 1;
                            // After a long sleep the Master gave this
                            // connection up: one is enough.
                            let asleep = time_asleep().saturating_sub(self.asleep_at_contact);
                            if missed_heartbeats >= MAX_MISSED_HEARTBEATS || asleep >= JOB_GRACE {
                                return Err(error.context(format!(
                                    "{missed_heartbeats} heartbeats in a row failed"
                                )));
                            }
                            say_err!(
                            "{}",
                            t!(
                                "Heartbeat failed ({missed_heartbeats}): {error:#}",
                                "Falló el latido ({missed_heartbeats}): {error:#}"
                            )
                        );
                        }
                    }
                }
                _ = telemetry.tick() => {
                    // Not essential: a failure is reported and the
                    // connection goes on.
                    let sent = match self.probe.collect(Some(master_addr), master_latency_ms) {
                        Ok(snapshot) => node_client
                            .update_resources(ResourceUpdate {
                                capabilities: Some(snapshot_to_proto(&self.node_id, snapshot)),
                            })
                            .await
                            .map(|_| ())
                            .map_err(anyhow::Error::from),
                        Err(error) => Err(error),
                    };
                    if let Err(error) = sent {
                        if is_permanent_error(&error) {
                            return Err(error);
                        }
                        say_err!("{}", fusion_i18n::t!("Could not update the hardware capabilities: {error:#}", "No se pudo actualizar el hardware anunciado: {error:#}"));
                    }
                }
            }
        }
    }
}

/// Downloads compiler packages from the Master over the node channel.
fn toolchain_fetcher(channel: Channel) -> compile::Fetcher {
    Arc::new(move |toolchain_id: String| {
        let mut client = NodeServiceClient::new(channel.clone())
            .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES);
        Box::pin(async move {
            let mut stream = client
                .get_toolchain(ToolchainRequest { toolchain_id })
                .await?
                .into_inner();
            let mut data = Vec::new();
            while let Some(chunk) = stream.message().await? {
                data.extend_from_slice(&chunk.data);
                anyhow::ensure!(data.len() < 4 << 30, "compiler package too large");
            }
            Ok(data)
        })
    })
}

/// Errors that retrying cannot fix: the Worker stops instead of reconnecting.
fn is_permanent_error(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<IncompatibleVersions>().is_some() || is_authorization_status(cause)
    })
}

fn is_authorization_status(cause: &(dyn std::error::Error + 'static)) -> bool {
    cause.downcast_ref::<tonic::Status>().is_some_and(|status| {
        matches!(
            status.code(),
            tonic::Code::PermissionDenied | tonic::Code::Unauthenticated
        )
    })
}

fn load_worker_identity(data_dir: &Path) -> Result<Option<WorkerIdentity>> {
    let path = data_dir.join(WORKER_IDENTITY_FILE);
    let contents = match fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    let identity: WorkerIdentity = serde_json::from_str(&contents).with_context(|| {
        fusion_i18n::t!(
            "parsing saved Worker identity",
            "leyendo la identidad guardada del Worker"
        )
    })?;
    Uuid::parse_str(&identity.node_id).with_context(|| {
        fusion_i18n::t!(
            "saved Worker identity has an invalid node ID",
            "la identidad guardada del Worker tiene un ID de nodo no válido"
        )
    })?;
    Ok(Some(identity))
}

fn recover_legacy_worker_identity(
    data_dir: &Path,
    current_ca_fingerprint: &str,
    requested_node_name: Option<&str>,
    requested_node_id: Option<&str>,
) -> Result<Option<WorkerIdentity>> {
    let entries = match fs::read_dir(data_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("reading {}", data_dir.display())),
    };
    let mut candidates = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let directory_name = entry.file_name();
        let Some(node_id) = directory_name
            .to_string_lossy()
            .strip_prefix("worker-")
            .map(str::to_owned)
        else {
            continue;
        };
        if Uuid::parse_str(&node_id).is_err() {
            continue;
        }
        let worker_dir = entry.path();
        let ca_pem = match fs::read_to_string(worker_dir.join("ca.pem")) {
            Ok(ca_pem) => ca_pem,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| {
                    fusion_i18n::t!(
                        "reading legacy Worker CA certificate",
                        "leyendo el certificado antiguo de la CA del Worker"
                    )
                });
            }
        };
        if fusion_network::ca_fingerprint(&ca_pem)? != current_ca_fingerprint {
            continue;
        }
        if !worker_dir.join("worker-cert.pem").is_file()
            || !worker_dir.join("worker-key.pem").is_file()
        {
            continue;
        }
        candidates.push(node_id);
    }

    let Some(node_id) = select_recovery_candidate(candidates, requested_node_id)? else {
        return Ok(None);
    };
    let identity = WorkerIdentity {
        node_id: node_id.clone(),
        node_name: requested_node_name
            .map(str::to_owned)
            .unwrap_or_else(default_node_name),
        ca_fingerprint: current_ca_fingerprint.to_owned(),
        last_master_addresses: Vec::new(),
        last_master_node_port: None,
    };
    say!(
        "{}",
        t!(
            "Recovered legacy Worker ID: {node_id}",
            "Recuperado el ID antiguo del Worker: {node_id}"
        )
    );
    Ok(Some(identity))
}

fn select_recovery_candidate(
    mut candidates: Vec<String>,
    requested_node_id: Option<&str>,
) -> Result<Option<String>> {
    candidates.sort();
    candidates.dedup();
    if let Some(requested_node_id) = requested_node_id {
        return candidates
            .into_iter()
            .find(|node_id| node_id == requested_node_id)
            .map(Some)
            .ok_or_else(|| {
                anyhow::anyhow!(fusion_i18n::t!("Worker identity {requested_node_id} was not found among saved identities for this Master", "la identidad de Worker {requested_node_id} no está entre las identidades guardadas para este Master"
                ))
            });
    }
    match candidates.len() {
        0 => Ok(None),
        1 => Ok(candidates.pop()),
        _ => bail!(fusion_i18n::t!(
            "multiple saved Worker identities found: {}. Choose one with --recover-node-id <UUID>",
            "hay varias identidades de Worker guardadas: {}. Elige una con --recover-node-id <UUID>",
            candidates.join(", ")
        )),
    }
}

/// Writes a temporary file and renames it, so a crash never leaves a
/// half-written identity behind.
fn save_worker_identity(data_dir: &Path, identity: &WorkerIdentity) -> Result<()> {
    let path = data_dir.join(WORKER_IDENTITY_FILE);
    let temporary = data_dir.join(format!("{WORKER_IDENTITY_FILE}.tmp"));
    fs::write(&temporary, serde_json::to_vec_pretty(identity)?).with_context(|| {
        fusion_i18n::t!(
            "saving Worker identity",
            "guardando la identidad del Worker"
        )
    })?;
    fs::rename(&temporary, &path).with_context(|| {
        fusion_i18n::t!(
            "saving Worker identity",
            "guardando la identidad del Worker"
        )
    })
}

/// Known addresses and node ports to try, in order, without repeats:
/// `first` (given on the command line or used to pair, with their port),
/// then those where this Worker last reached its Master, with the port that
/// worked then (or `node_port` in files from before ports were saved).
/// Without mDNS, at least one is needed.
fn master_candidates(
    first: &[(MasterAddress, u16)],
    data_dir: &Path,
    mdns: bool,
    node_port: u16,
) -> Result<Vec<(MasterAddress, u16)>> {
    let (remembered, remembered_port) = load_worker_identity(data_dir)?
        .map(|identity| {
            (
                identity.last_master_addresses,
                identity.last_master_node_port,
            )
        })
        .unwrap_or_default();
    let remembered_port = remembered_port.unwrap_or(node_port);
    let mut candidates: Vec<(MasterAddress, u16)> = Vec::new();
    let all = first.iter().cloned().chain(
        remembered
            .into_iter()
            .map(|ip| (MasterAddress::from(ip), remembered_port)),
    );
    for (address, port) in all {
        if !candidates
            .iter()
            .any(|(known, known_port)| known.ip == address.ip && *known_port == port)
        {
            candidates.push((address, port));
        }
    }
    if candidates.is_empty() && !mdns {
        bail!(
            "{}",
            fusion_i18n::t!(
                "this Worker does not know where its Master is yet: run it once with the Master IP address (fusion worker join <IP>), or allow mDNS discovery (remove --no-mdns)",
                "este Worker aún no sabe dónde está su Master: ejecútalo una vez con la dirección IP del Master (fusion worker join <IP>) o deja que lo busque en la red (quita --no-mdns)"
            )
        );
    }
    Ok(candidates)
}

/// Moves `ip` to the front of the remembered addresses of this Worker and
/// records the node port that worked.
fn remember_master_address(data_dir: &Path, node_id: &str, ip: IpAddr, port: u16) -> Result<()> {
    let Some(mut identity) = load_worker_identity(data_dir)? else {
        return Ok(());
    };
    if identity.node_id != node_id
        || (identity.last_master_addresses.first() == Some(&ip)
            && identity.last_master_node_port == Some(port))
    {
        return Ok(());
    }
    identity.last_master_node_port = Some(port);
    identity.last_master_addresses.retain(|known| *known != ip);
    identity.last_master_addresses.insert(0, ip);
    identity
        .last_master_addresses
        .truncate(REMEMBERED_MASTER_ADDRESSES);
    save_worker_identity(data_dir, &identity)
}

fn snapshot_to_proto(node_id: &str, snapshot: HardwareSnapshot) -> ProtoNodeCapabilities {
    ProtoNodeCapabilities {
        node_id: node_id.to_owned(),
        observed_unix_ms: snapshot.observed_unix_ms,
        cpu: Some(ProtoCpuCapabilities {
            vendor: snapshot.cpu.vendor,
            model: snapshot.cpu.model,
            architecture: snapshot.cpu.architecture,
            physical_cores: snapshot.cpu.physical_cores,
            logical_threads: snapshot.cpu.logical_threads,
            max_frequency_mhz: snapshot.cpu.max_frequency_mhz,
            utilization_percent: snapshot.cpu.utilization_percent,
            temperature_celsius: snapshot.cpu.temperature_celsius,
            load_average_1: snapshot.cpu.load_average_1,
            load_average_5: snapshot.cpu.load_average_5,
            load_average_15: snapshot.cpu.load_average_15,
            level: snapshot.cpu.level,
        }),
        memory: Some(ProtoMemoryCapabilities {
            total_bytes: snapshot.memory.total_bytes,
            used_bytes: snapshot.memory.used_bytes,
            available_bytes: snapshot.memory.available_bytes,
            free_bytes: snapshot.memory.free_bytes,
        }),
        network_interfaces: snapshot
            .network_interfaces
            .into_iter()
            .map(|interface| ProtoNetworkInterface {
                name: interface.name,
                addresses: interface.addresses,
                connection_type: match interface.connection_type {
                    ConnectionType::Ethernet => ProtoConnectionType::Ethernet as i32,
                    ConnectionType::Wifi => ProtoConnectionType::Wifi as i32,
                    ConnectionType::Loopback => ProtoConnectionType::Loopback as i32,
                    ConnectionType::Other => ProtoConnectionType::Other as i32,
                },
                speed_mbps: interface.speed_mbps,
                is_up: interface.is_up,
            })
            .collect(),
        primary_local_ip: snapshot.primary_local_ip,
        master_latency_ms: snapshot.master_latency_ms,
        gpus: snapshot
            .gpus
            .into_iter()
            .map(|gpu| fusion_proto::v1::Gpu {
                vendor: gpu.vendor,
                name: gpu.name,
                driver: gpu.driver,
                memory_bytes: gpu.memory_bytes,
            })
            .collect(),
    }
}

/// Connects to exactly `address`, scope included: a URI cannot carry the
/// interface of an IPv6 link-local address (`fe80::1%eth0`), so tonic is
/// given its own TCP connector. TLS, for https endpoints, is added on top.
async fn connect_to(
    endpoint: Endpoint,
    address: SocketAddr,
) -> Result<Channel, tonic::transport::Error> {
    endpoint
        .connect_with_connector(tower::service_fn(
            move |_: tonic::transport::Uri| async move {
                let stream = TcpStream::connect(address).await?;
                // As tonic's own connector does: small gRPC frames
                // (heartbeats, job events) must not wait for Nagle.
                stream.set_nodelay(true)?;
                Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(stream))
            },
        ))
        .await
}

async fn tls_channel(
    address: SocketAddr,
    ca_pem: &str,
    identity: Option<(&str, &str)>,
) -> Result<Channel> {
    let endpoint = master_endpoint(address, ca_pem, identity)?
        // Detect a cut network on the long-lived job stream.
        .http2_keep_alive_interval(Duration::from_secs(5))
        .keep_alive_timeout(Duration::from_secs(10))
        .keep_alive_while_idle(true);
    connect_master(endpoint, address).await
}

/// A connection of its own for the builds this Worker relays: a build's
/// units (megabytes on a slow Wi-Fi) must not wait in front of the
/// heartbeats and job channel of the main connection, or the Master is
/// taken for dead and the connection cut, with the jobs on it. Same mTLS
/// identity; its keepalive is patient (a unit in flight may hold up the
/// pings for a while) and only runs while units are in flight.
async fn build_channel(
    address: SocketAddr,
    ca_pem: &str,
    identity: (&str, &str),
) -> Result<Channel> {
    let endpoint = master_endpoint(address, ca_pem, Some(identity))?
        .http2_keep_alive_interval(Duration::from_secs(10))
        .keep_alive_timeout(Duration::from_secs(20))
        .keep_alive_while_idle(false);
    connect_master(endpoint, address).await
}

fn master_endpoint(
    address: SocketAddr,
    ca_pem: &str,
    identity: Option<(&str, &str)>,
) -> Result<Endpoint> {
    // The Master is verified by its stable name, whatever address it has
    // now; only a certificate signed by the saved Fusion CA is accepted.
    let mut tls = ClientTlsConfig::new()
        .ca_certificate(tonic_ca_certificate(ca_pem))
        .domain_name(MASTER_SERVER_NAME);
    if let Some((certificate_pem, key_pem)) = identity {
        tls = tls.identity(tonic_identity(certificate_pem, key_pem));
    }
    Ok(
        Endpoint::from_shared(format!("https://{MASTER_SERVER_NAME}:{}", address.port()))?
            .tls_config(tls)?
            // On a LAN a live Master answers in milliseconds; a short timeout
            // keeps dead addresses (and fake announcements) from stalling.
            .connect_timeout(CONNECT_TIMEOUT),
    )
}

async fn connect_master(endpoint: Endpoint, address: SocketAddr) -> Result<Channel> {
    connect_to(endpoint, address).await.map_err(|error| {
        let error = anyhow::Error::new(error);
        let detail = format!("{error:#} {error:?}");
        if detail.contains("NotValidForName") || detail.contains("not valid for name") {
            error.context(format!(
                "the Master's certificate is not valid for \"{MASTER_SERVER_NAME}\"; \
                 the Master is probably running an older Fusion version: update it"
            ))
        } else {
            error
        }
    })
}

async fn download_ca(address: SocketAddr) -> Result<String> {
    let mut stream = TcpStream::connect(address)
        .await
        .with_context(|| format!("connecting to CA endpoint at {address}"))?;
    stream
        .write_all(b"GET /ca.pem HTTP/1.1\r\nHost: fusion\r\nConnection: close\r\n\r\n")
        .await?;
    let mut response = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        stream.take(16_385).read_to_end(&mut response),
    )
    .await
    .with_context(|| {
        fusion_i18n::t!(
            "timed out downloading Master CA certificate",
            "se acabó el tiempo descargando el certificado de la CA del Master"
        )
    })??;
    if response.len() > 16_384 {
        bail!(
            "{}",
            fusion_i18n::t!(
                "Master CA response exceeds the maximum permitted size",
                "la respuesta de la CA del Master supera el tamaño máximo permitido"
            )
        );
    }
    let response = String::from_utf8(response).with_context(|| {
        fusion_i18n::t!(
            "CA endpoint returned non-UTF-8 data",
            "la dirección de la CA devolvió datos que no son UTF-8"
        )
    })?;
    let (headers, body) = response.split_once("\r\n\r\n").with_context(|| {
        fusion_i18n::t!(
            "invalid response from Master CA endpoint",
            "respuesta no válida de la dirección de la CA del Master"
        )
    })?;
    if !headers.starts_with("HTTP/1.1 200 ") {
        bail!(fusion_i18n::t!(
            "Master CA endpoint returned {}",
            "la dirección de la CA del Master devolvió {}",
            headers.lines().next().unwrap_or("an error")
        ));
    }
    if body.len() > 16_384 || !body.contains("-----BEGIN CERTIFICATE-----") {
        bail!(
            "{}",
            fusion_i18n::t!(
                "Master returned an invalid CA certificate",
                "el Master devolvió un certificado de CA no válido"
            )
        );
    }
    Ok(body.to_owned())
}

/// The machine's name. Not $HOSTNAME: shells do not export it, so every
/// Worker started from a script or service was called "fusion-worker".
fn default_node_name() -> String {
    fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "fusion-worker".to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_master_uses_only_what_its_owner_lets_it() {
        use crate::apps::{self, Share};
        let dir = tempfile::tempdir().expect("dir");
        let asked = |app: &str| fusion_proto::v1::SetApp {
            app: app.to_owned(),
            prefer: Some(true),
            ..Default::default()
        };
        let local = apps::Local {
            entries: vec![apps::Entry {
                id: "gimp".to_owned(),
                name: "GIMP".to_owned(),
                category: "graphics",
                starts: None,
                folder: None,
            }],
            ..Default::default()
        };
        let set = |app: &str| super::set_app(dir.path(), &local, &asked(app)).is_ok();
        let on = || apps::Chosen::read(dir.path()).prefer;
        for share in [Share::Off, Share::See] {
            apps::set_share(dir.path(), share).expect("share");
            assert!(!set("gimp") && on().is_empty());
        }
        apps::set_share(dir.path(), Share::Use).expect("share");
        assert!(!set("../gimp") && !set("other") && on().is_empty());
        assert!(set("gimp"));
        assert_eq!(on().into_iter().collect::<Vec<_>>(), ["gimp"]);
        assert!(apps::Chosen::read(dir.path()).room.is_empty());
    }

    #[test]
    fn a_suspension_counts_in_the_grace_but_leaves_time_to_come_back() {
        use std::time::Duration;
        let after = |waited, asleep, woke| {
            let secs = Duration::from_secs;
            super::grace_over(secs(waited), secs(asleep), secs(woke))
        };
        let over = |waited, asleep| after(waited, asleep, waited);
        // Awake all along: as always.
        assert!(!over(119, 0));
        assert!(over(120, 0));
        // Ten minutes asleep: the Master gave the jobs up, but it may have
        // slept too, so there is time to ask it.
        assert!(!over(29, 600));
        assert!(over(30, 600));
        // Also if it was suspended a while after losing the Master.
        assert!(!after(40, 600, 0));
        assert!(!after(69, 600, 29));
        assert!(after(70, 600, 30));
        // A nap only shortens it.
        assert!(!over(59, 60));
        assert!(over(60, 60));
        // Reading both clocks one after the other is not a suspension.
        let before = super::time_asleep();
        std::thread::sleep(Duration::from_millis(20));
        assert!(super::time_asleep().abs_diff(before) < Duration::from_millis(5));
    }

    #[test]
    fn the_default_name_is_the_machine_name() {
        let name = super::default_node_name();
        let machine = std::fs::read_to_string("/proc/sys/kernel/hostname").expect("hostname");
        assert_eq!(name, machine.trim());
        assert!(!name.is_empty() && !name.contains('\n'));
    }

    use super::{
        DiscoveredMaster, MasterAddress, WorkerIdentity, hold_instance_lock, load_worker_identity,
        master_candidates, remember_master_address, save_worker_identity, select_master,
        select_recovery_candidate, slots_within,
    };

    fn candidates(first: Option<&str>, dir: &std::path::Path) -> Vec<IpAddr> {
        let first: Vec<(MasterAddress, u16)> = first
            .map(|text| (MasterAddress::from(ip(text)), 50052))
            .into_iter()
            .collect();
        master_candidates(&first, dir, false, 50052)
            .expect("candidates")
            .into_iter()
            .map(|(address, _)| address.ip)
            .collect()
    }
    use std::net::IpAddr;

    const NODE: &str = "1a9e3fd7-39cf-4fc6-93c0-862326fa1a6c";

    #[test]
    fn a_budget_from_the_master_needs_leave_and_fits_the_machine() {
        use super::{JobBudget, limits, master_budget};
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join(limits::BUDGET_FILE), "pids=50\n").expect("file");
        let budget = |cpu_millicores, memory_max_bytes| JobBudget {
            cpu_millicores,
            memory_max_bytes,
        };
        let asked = budget(1500, 512 << 20);
        // Without --allow-master-budget nothing changes.
        assert!(master_budget(dir.path(), false, &asked).is_err());
        assert_eq!(limits::read_budget_file(dir.path()), "pids=50\n");
        // Never above the machine, nor almost nothing.
        assert!(master_budget(dir.path(), true, &budget(u32::MAX, 512 << 20)).is_err());
        assert!(master_budget(dir.path(), true, &budget(1500, u64::MAX)).is_err());
        assert!(master_budget(dir.path(), true, &budget(1500, 1 << 20)).is_err());
        // Written like `fusion worker budget`, keeping what was set.
        master_budget(dir.path(), true, &asked).expect("budget");
        assert_eq!(
            limits::read_budget_file(dir.path()),
            "pids=50\ncpus=1.5\nmemory=536870912\n"
        );
    }

    #[test]
    fn version_mismatches_stop_the_worker_and_other_errors_do_not() {
        use super::{is_permanent_error, registration_error};
        let announced = 2..=2;
        // A Master with the negotiation explains the mismatch.
        let error = registration_error(
            tonic::Status::failed_precondition("incompatible Fusion versions: ..."),
            &announced,
        );
        assert!(is_permanent_error(&error), "{error:#}");
        // A Master from before it answers this to any version but 2.
        let error = registration_error(
            tonic::Status::invalid_argument("invalid node name or unsupported protocol version"),
            &(3..=4),
        );
        assert!(is_permanent_error(&error), "{error:#}");
        let text = format!("{error:#}");
        assert!(text.contains("update the Master"), "{text}");
        assert!(text.contains("speaks 3-4"), "{text}");
        // Not a version problem: the Worker keeps retrying.
        for status in [
            tonic::Status::unavailable("connection refused"),
            tonic::Status::invalid_argument("something else"),
            tonic::Status::internal("database"),
        ] {
            let error = registration_error(status, &announced);
            assert!(!is_permanent_error(&error), "{error:#}");
        }
        // Revocation still stops it.
        let error = registration_error(tonic::Status::permission_denied("revoked"), &announced);
        assert!(is_permanent_error(&error), "{error:#}");
    }

    #[test]
    fn leaving_to_tell_the_master_comes_back_at_once_and_failures_wait() {
        use super::{RECONNECT_DELAY, RETELL_DELAY, Retell, reconnect_delay};
        use anyhow::Context as _;
        let retell = Err::<(), _>(anyhow::Error::from(Retell("changed".into())))
            .context("job channel")
            .unwrap_err();
        assert_eq!(reconnect_delay(&retell), RETELL_DELAY);
        assert!(!super::is_permanent_error(&retell));
        let failed = anyhow::Error::from(tonic::Status::unavailable("connection refused"));
        assert_eq!(reconnect_delay(&failed), RECONNECT_DELAY);
    }

    #[test]
    fn the_simulated_protocol_is_parsed_and_sent_like_the_real_one() {
        use super::WorkerProtocol;
        let legacy = WorkerProtocol::parse("legacy").expect("legacy");
        let message = legacy.register_message(NODE, "w");
        assert_eq!(message.protocol_version, "2");
        assert_eq!((message.min_protocol, message.max_protocol), (0, 0));
        assert!(message.software_version.is_empty());

        let range = WorkerProtocol::parse("3-4").expect("range");
        let message = range.register_message(NODE, "w");
        assert_eq!(message.protocol_version, "3");
        assert_eq!((message.min_protocol, message.max_protocol), (3, 4));
        assert!(!message.software_version.is_empty());

        // This build sends "2" in the old field: old Masters accept only it.
        let current = WorkerProtocol::Range(fusion_network::protocol::supported());
        assert_eq!(current.register_message(NODE, "w").protocol_version, "2");

        for bad in ["", "3", "4-3", "0-2", "a-b", "LEGACY"] {
            assert!(WorkerProtocol::parse(bad).is_err(), "{bad}");
        }
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("IP")
    }

    #[test]
    fn identities_from_before_remembered_addresses_still_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("worker-identity.json"),
            format!(r#"{{"node_id": "{NODE}", "node_name": "t410", "ca_fingerprint": "AB"}}"#),
        )
        .expect("write");
        let identity = load_worker_identity(dir.path())
            .expect("load")
            .expect("identity");
        assert!(identity.last_master_addresses.is_empty());
        // Without a remembered address, the IP is required.
        let error = master_candidates(&[], dir.path(), false, 50052).expect_err("no address");
        assert!(
            error.to_string().contains("fusion worker join <IP>"),
            "{error}"
        );
        // With mDNS there is still somewhere to look.
        assert!(
            master_candidates(&[], dir.path(), true, 50052)
                .expect("mDNS")
                .is_empty()
        );
    }

    #[test]
    fn the_last_good_address_comes_first() {
        let dir = tempfile::tempdir().expect("tempdir");
        save_worker_identity(
            dir.path(),
            &WorkerIdentity {
                node_id: NODE.to_owned(),
                node_name: "t410".to_owned(),
                ca_fingerprint: "AB".to_owned(),
                last_master_addresses: Vec::new(),
                last_master_node_port: None,
            },
        )
        .expect("save");
        for address in ["10.10.10.1", "192.168.1.13", "10.10.10.1"] {
            remember_master_address(dir.path(), NODE, ip(address), 50052).expect("remember");
        }
        assert_eq!(
            candidates(None, dir.path()),
            [ip("10.10.10.1"), ip("192.168.1.13")]
        );
        // An address on the command line is tried first, without duplicates.
        assert_eq!(
            candidates(Some("192.168.1.13"), dir.path()),
            [ip("192.168.1.13"), ip("10.10.10.1")]
        );
        for index in 0..10 {
            remember_master_address(dir.path(), NODE, ip(&format!("10.0.0.{index}")), 50052)
                .expect("remember");
        }
        let remembered = candidates(None, dir.path());
        assert_eq!(remembered.len(), super::REMEMBERED_MASTER_ADDRESSES);
        assert_eq!(remembered[0], ip("10.0.0.9"));
        // Another Worker's identity is never modified.
        remember_master_address(dir.path(), "other", ip("10.9.9.9"), 50052).expect("remember");
        assert_eq!(candidates(None, dir.path())[0], ip("10.0.0.9"));
        assert!(!dir.path().join("worker-identity.json.tmp").exists());
    }

    #[test]
    fn multiple_legacy_identities_require_an_explicit_choice() {
        let error = select_recovery_candidate(
            vec![
                "e33becfe-ee3f-4b7d-918c-8a5a5139f92c".to_owned(),
                "d01eb058-5df6-4e2d-aca7-3b535d85467d".to_owned(),
            ],
            None,
        )
        .expect_err("ambiguous identities must not be selected automatically")
        .to_string();

        assert!(error.contains("e33becfe-ee3f-4b7d-918c-8a5a5139f92c"));
        assert!(error.contains("d01eb058-5df6-4e2d-aca7-3b535d85467d"));
        assert!(error.contains("--recover-node-id"));
    }

    #[test]
    fn explicit_legacy_identity_is_selected() {
        let selected = select_recovery_candidate(
            vec![
                "e33becfe-ee3f-4b7d-918c-8a5a5139f92c".to_owned(),
                "d01eb058-5df6-4e2d-aca7-3b535d85467d".to_owned(),
            ],
            Some("e33becfe-ee3f-4b7d-918c-8a5a5139f92c"),
        )
        .expect("identity selection should succeed");

        assert_eq!(
            selected.as_deref(),
            Some("e33becfe-ee3f-4b7d-918c-8a5a5139f92c")
        );
    }

    fn found(instance: &str, addresses: &[&str]) -> DiscoveredMaster {
        DiscoveredMaster {
            instance: instance.to_owned(),
            ca_prefix: "177d172987ec9e6e".to_owned(),
            node_port: 50052,
            pairing_port: Some(50054),
            approval_port: Some(50051),
            addresses: addresses
                .iter()
                .map(|text| MasterAddress::from(ip(text)))
                .collect(),
        }
    }

    #[test]
    fn a_single_master_is_chosen_and_several_need_a_name() {
        let one = select_master(vec![found("asus-177d", &["10.10.10.1"])], None).expect("one");
        assert_eq!(one.instance, "asus-177d");

        let error = select_master(Vec::new(), None).expect_err("none");
        assert!(
            error.to_string().contains("no Fusion Master found"),
            "{error}"
        );

        let two = || {
            vec![
                found("asus-177d", &["10.10.10.1"]),
                found("lab-9a3c", &["192.168.1.50"]),
            ]
        };
        let error = select_master(two(), None).expect_err("several");
        let message = error.to_string();
        assert!(
            message.contains("asus-177d") && message.contains("lab-9a3c"),
            "{message}"
        );
        assert!(message.contains("--master"), "{message}");
        assert_eq!(
            select_master(two(), Some("LAB-9A3C"))
                .expect("by name")
                .instance,
            "lab-9a3c"
        );
        let error = select_master(two(), Some("other")).expect_err("unknown name");
        assert!(error.to_string().contains("worker discover"), "{error}");
        // An announcement without a usable address cannot be paired with.
        assert!(select_master(vec![found("empty-0000", &[])], None).is_err());
    }

    #[test]
    fn the_same_address_and_port_is_tried_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let typed = (MasterAddress::from(ip("10.0.0.5")), 50052);
        // Typed on the command line and used to pair: one attempt.
        let first = [
            typed.clone(),
            typed.clone(),
            (MasterAddress::from(ip("10.0.0.5")), 6000),
        ];
        let known = master_candidates(&first, dir.path(), false, 50052).expect("candidates");
        let ports: Vec<u16> = known.iter().map(|(_, port)| *port).collect();
        assert_eq!(ports, [50052, 6000]);
    }

    #[test]
    fn masters_without_usable_addresses_are_explained() {
        let error = select_master(vec![found("asus-177d", &[])], None).expect_err("unusable");
        let message = error.to_string();
        assert!(
            message.contains("asus-177d") && message.contains("no address"),
            "{message}"
        );
        let error =
            select_master(vec![found("asus-177d", &[])], Some("asus-177d")).expect_err("unusable");
        assert!(error.to_string().contains("no address"), "{error}");
        let error = select_master(vec![found("asus-177d", &["10.0.0.1"])], Some("other"))
            .expect_err("unknown");
        assert!(error.to_string().contains("found: asus-177d"), "{error}");
    }

    #[test]
    fn remembered_addresses_keep_the_port_that_worked() {
        let dir = tempfile::tempdir().expect("tempdir");
        save_worker_identity(
            dir.path(),
            &WorkerIdentity {
                node_id: NODE.to_owned(),
                node_name: "t410".to_owned(),
                ca_fingerprint: "AB".to_owned(),
                last_master_addresses: Vec::new(),
                last_master_node_port: None,
            },
        )
        .expect("save");
        // Reached on a port announced over mDNS, not the default one.
        remember_master_address(dir.path(), NODE, ip("192.168.1.13"), 6000).expect("remember");
        let known = master_candidates(&[], dir.path(), false, 50052).expect("candidates");
        assert_eq!(known.len(), 1);
        assert_eq!(known[0].1, 6000);
    }

    #[test]
    fn one_worker_per_data_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let held = hold_instance_lock(dir.path()).expect("first Worker");
        let second = hold_instance_lock(dir.path()).expect_err("second Worker");
        assert!(second.to_string().contains("stop it first"), "{second}");
        drop(held);
        hold_instance_lock(dir.path()).expect("after the first stopped");
    }

    #[test]
    fn units_at_once_follow_the_cpu_budget() {
        assert_eq!(slots_within(4, None), 4, "no CPU limit: the processors");
        assert_eq!(slots_within(4, Some(3000)), 3);
        assert_eq!(
            slots_within(4, Some(3500)),
            3,
            "a part of a CPU runs no unit"
        );
        assert_eq!(
            slots_within(4, Some(8000)),
            4,
            "never more than the processors"
        );
        assert_eq!(slots_within(4, Some(500)), 1, "always at least one");
    }
}
