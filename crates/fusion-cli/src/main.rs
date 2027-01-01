use anyhow::{Context, Result};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};

mod doctor;
mod help_es;
mod service;
use fusion_master::MasterCommand;
use fusion_worker::WorkerCommand;

#[derive(Debug, Parser)]
#[command(name = "fusion", version, about = "Distributed computing for Linux")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run Master operations.
    Master {
        #[command(subcommand)]
        command: MasterCommand,
    },
    /// Run Worker operations.
    Worker {
        #[command(subcommand)]
        command: WorkerCommand,
    },
    /// Inspect cluster nodes.
    Nodes {
        #[command(subcommand)]
        command: NodesCommand,
    },
    /// Submit and manage remote jobs (run on the Master).
    Job {
        #[command(subcommand)]
        command: JobCommand,
    },
    /// Follow and collect batches: jobs split into pieces (job submit --range).
    Batch {
        #[command(subcommand)]
        command: BatchCommand,
    },
    /// Services: several processes of a program started together in one private network, each with its name there (run on the Master).
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// MPI programs on the Workers, as a group (run on the Master).
    Mpi {
        #[command(subcommand)]
        command: MpiCommand,
    },
    /// Ray programs on the Workers, as a service (run on the Master).
    Ray {
        #[command(subcommand)]
        command: RayCommand,
    },
    /// Render a Blender scene on the Workers (run on the Master): its resources must be packed in the .blend. Waits and copies the frames to a folder.
    Render {
        /// The .blend file.
        scene: std::path::PathBuf,
        /// Frames to render, e.g. 1-250. Default: the scene's own range.
        #[arg(long, value_name = "FIRST-LAST")]
        frames: Option<String>,
        /// Frames per piece: each free Worker takes the next piece. Default: two pieces per connected Worker (one piece with one Worker).
        #[arg(long, value_name = "N")]
        per: Option<u64>,
        /// The Blender on this machine that checks the scene first.
        #[arg(long, default_value = "blender", value_name = "PATH")]
        blender: std::path::PathBuf,
        /// Blender version the Workers must have. Default: the one of --blender.
        #[arg(long, value_name = "VERSION")]
        blender_version: Option<String>,
        /// Folder for the frames (created if missing). Default: NAME-frames here.
        #[arg(long, value_name = "DIR")]
        out: Option<std::path::PathBuf>,
        /// Queue it and return without waiting (collect it later with fusion batch fetch).
        #[arg(long)]
        no_wait: bool,
        /// Not before this time: HH:MM (the next time the clock shows it) or "YYYY-MM-DD HH:MM". It is queued and returns without waiting.
        #[arg(long, value_name = "TIME")]
        at: Option<String>,
        /// Seconds each piece may take.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Times to retry a piece whose Worker went away.
        #[arg(long, default_value_t = 3, value_name = "N")]
        retries: u32,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Job types described by a sheet: split a work, run it on the Workers
    /// and join its results (run on the Master). The format is on trial: it
    /// may still change.
    Type {
        #[command(subcommand)]
        command: TypeCommand,
    },
    /// Run a build with every compiler call going through Fusion's cache
    /// (for example: fusion build -- make -j8).
    Build {
        /// Compile only on this machine, even if a Master is running here.
        #[arg(long)]
        local: bool,
        /// Data directory of the Master that distributes the build.
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
        /// The build command and its arguments.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<std::ffi::OsString>,
    },
    /// Compile ahead while editing: watches the files of the last build in
    /// this directory and compiles the units an edit touches, in the
    /// background, so the next build finds them in the cache.
    Watch {
        /// Compile only on this machine, even if a Master is running here.
        #[arg(long)]
        local: bool,
        /// Data directory of the Master (or Worker) that distributes builds.
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
        /// Keep compiling on battery (it pauses by default).
        #[arg(long)]
        on_battery: bool,
        // For an editor's terminals: started by their compilers.
        #[arg(long, hide = true)]
        terminals: Option<String>,
    },
    /// Compile through Fusion: fusion cc <compiler> <arguments> (what
    /// `fusion build` uses; also a CMake compiler launcher: "fusion;cc").
    Cc {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },
    /// Inspect or empty the compilation cache.
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
    },
    /// Compiler packages sent to Workers (run on the Master).
    Toolchain {
        #[command(subcommand)]
        command: ToolchainCommand,
    },
    /// Compile one unit on a given Worker (run on the Master).
    Unit {
        #[command(subcommand)]
        command: UnitCommand,
    },
    /// Check this machine and say what stops Fusion from working here and
    /// how to fix it. Changes nothing.
    Doctor {
        /// Data folder, when it is not the usual one (the installed
        /// services' own folders are read from them).
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Show or change the language of Fusion's messages (en, es).
    Language {
        /// en (English) or es (Español). Without it, shows the current one.
        lang: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ToolchainCommand {
    /// Package a compiler (GCC) so Workers can compile with exactly it.
    Pack {
        /// Compiler name or path.
        #[arg(default_value = "gcc")]
        compiler: std::ffi::OsString,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// List the compiler packages of this Master.
    List {
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum UnitCommand {
    /// Time the calibration unit on a Worker and on this machine, with the
    /// same compiler, and compare them.
    Calibrate {
        /// Worker node ID or name.
        #[arg(long)]
        node: String,
        /// Compiler name or path.
        #[arg(long, default_value = "gcc")]
        compiler: std::ffi::OsString,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Compile on a Worker: fusion unit compile --node N -- gcc -O2 -c foo.c -o foo.o
    Compile {
        /// Worker node ID or name.
        #[arg(long)]
        node: String,
        /// Also compile locally and compare both objects byte by byte.
        #[arg(long)]
        check: bool,
        /// Maximum compile time in seconds.
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
        /// The compiler call.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        call: Vec<std::ffi::OsString>,
    },
}

#[derive(Debug, Subcommand)]
enum CacheCommand {
    /// Show where the cache is and how big it is.
    Stats,
    /// Delete every cached compilation.
    Clear,
}

#[derive(Debug, Subcommand)]
// Parsed once per run: the size of `Submit` does not matter.
#[allow(clippy::large_enum_variant)]
enum JobCommand {
    /// Queue a job of a registered type on a Worker.
    Submit {
        /// Worker node ID or name. Without it, the Master chooses one that
        /// runs the job type and meets the requirements, with room in its
        /// budget (see `fusion job show`).
        #[arg(long)]
        node: Option<String>,
        /// Maximum run time in seconds. Default: 3600, or the job type's
        /// maximum on the Worker if lower.
        #[arg(long)]
        timeout: Option<u64>,
        /// Times to retry the job (on another Worker if the Master chose it) when it fails for a cause in --retry-on. Default: 0, and 3 for each piece of a batch (--range).
        #[arg(long)]
        retries: Option<u32>,
        /// Failure causes that use --retries: disconnect (the Worker went
        /// away), error (it could not start), exit (non-zero exit or killed),
        /// timeout, oom (memory limit), rejected (the Worker refused it).
        /// Default: disconnect. A job type marked not idempotent on the
        /// Worker is never retried by itself (see `fusion job retry`).
        #[arg(long, value_name = "CAUSE,...", value_delimiter = ',')]
        retry_on: Vec<String>,
        /// Queue priority: higher goes first, then older.
        #[arg(long, default_value = "normal", value_parser = ["low", "normal", "high"])]
        priority: String,
        /// Compute it ahead, in case it is asked for later: it only uses free
        /// room on a Worker where its type is cacheable, is cancelled when that
        /// room is needed or after --useful-for, and the same request submitted
        /// later takes it over or reuses its result.
        #[arg(long, conflicts_with_all = ["node", "priority", "network"])]
        speculative: bool,
        /// With --speculative: how long it may be useful (e.g. 90s, 10m, 1h). Default: 10m.
        #[arg(long, value_name = "TIME", requires = "speculative")]
        useful_for: Option<String>,
        /// Not before this time: HH:MM (the next time the clock shows it) or "YYYY-MM-DD HH:MM". It waits in the queue without taking a Worker.
        #[arg(long, value_name = "TIME", conflicts_with = "speculative")]
        at: Option<String>,
        /// Memory limit for the job (e.g. 512M, 2G), or auto: what the jobs of its type used, so several fit at once (one that needs more runs again without it), or all: the Worker budget. Default: auto.
        #[arg(long, value_name = "SIZE|auto|all")]
        memory: Option<String>,
        /// CPU limit for the job in cores (e.g. 1.5), or auto: what the jobs of its type used, so several fit at once, or all: the Worker budget. Default: auto.
        #[arg(long, value_name = "CPUS|auto|all")]
        cpus: Option<String>,
        /// Maximum number of processes for the job. Default: the Worker budget.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
        pids: Option<u64>,
        /// Requirement: the Worker must have at least this many logical CPUs.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
        min_cpus: Option<u32>,
        /// Requirement: the Worker must have this much memory available (e.g. 4G).
        #[arg(long, value_name = "SIZE")]
        min_memory: Option<String>,
        /// Requirement: accepted CPU architectures, comma-separated (e.g. x86_64,aarch64).
        #[arg(long, value_name = "ARCH,...", value_delimiter = ',')]
        architectures: Vec<String>,
        /// Input file for the job, placed read-only in its in/ folder: PATH, or PATH=NAME to give it another name there. Repeat it for more files.
        #[arg(long = "file", value_name = "PATH[=NAME]")]
        files: Vec<String>,
        /// Make it a batch: one job per piece of this range (e.g. 1-100), each with {first} and {last} in its arguments replaced by its piece. Follow it with fusion batch show.
        #[arg(long, value_name = "FIRST-LAST")]
        range: Option<String>,
        /// Numbers per piece of a --range batch, or auto: pieces of about 3 s going by the last batches of the same type (1 the first time).
        #[arg(long, default_value = "1", requires = "range", value_name = "N|auto")]
        per: String,
        /// Run it in the private network NAME, with the other jobs submitted with the same NAME while they run: each gets its own address there (10.77.0.x, in FUSION_NET_ADDRESS) and reaches nothing else. Its type must have "sandbox": true.
        #[arg(long, value_name = "NAME", conflicts_with = "range")]
        network: Option<String>,
        /// Job type registered on the Worker (for example: echo, sleep).
        job_type: String,
        /// Arguments for the job type.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// List recent jobs.
    List {
        #[arg(long, default_value_t = 50)]
        limit: u32,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// How jobs did lately: how many ended and how, jobs per minute, time
    /// in the queue, and per Worker the CPU they really used against what
    /// was reserved.
    Stats {
        /// The last this many minutes.
        #[arg(long, default_value_t = 60)]
        minutes: u32,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Copy a finished job's result files (its out/ folder) to a folder.
    Fetch {
        /// Job ID or a unique prefix.
        job: String,
        /// Folder to copy them to (created if missing). Default: the job ID.
        dir: Option<std::path::PathBuf>,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Show details of a job.
    Show {
        /// Job ID or a unique prefix.
        job: String,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Print a job's output.
    Logs {
        /// Job ID or a unique prefix.
        job: String,
        /// Keep printing output until the job ends.
        #[arg(long, short)]
        follow: bool,
        /// Also the output of earlier attempts (by default, the last one).
        #[arg(long)]
        all_attempts: bool,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Cancel a queued or running job.
    Cancel {
        /// Job ID or a unique prefix.
        job: String,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Queue again a job that failed, timed out, was interrupted, rejected
    /// or cancelled (one more attempt).
    Retry {
        /// Job ID or a unique prefix.
        job: String,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum TypeCommand {
    /// Keep a sheet on this Master, to run it by its name.
    Import {
        /// The .json sheet.
        file: std::path::PathBuf,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// The sheets kept, with what each one asks for.
    List {
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Split a work, run it on the Workers that have that same sheet and join its results.
    Run {
        /// The name of a sheet kept with import, or a .json sheet.
        sheet: String,
        /// An input file (repeat it for more). A folder stands for the files right in it.
        #[arg(long = "input", value_name = "NAME=FILE")]
        inputs: Vec<String>,
        /// A value the sheet asks for (repeat it for more).
        #[arg(long = "set", value_name = "NAME=VALUE", allow_hyphen_values = true)]
        values: Vec<String>,
        /// Numbers in each piece, for a sheet that splits by range. Default: Fusion chooses.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
        per: Option<u64>,
        /// Where the joined result goes: a new file or folder, as the sheet says.
        #[arg(long, value_name = "PATH", required_unless_present = "no_wait")]
        out: Option<std::path::PathBuf>,
        /// Queue it and return without waiting (join it later with fusion type collect).
        #[arg(long, conflicts_with = "out")]
        no_wait: bool,
        /// Not before this time: HH:MM (the next time the clock shows it) or "YYYY-MM-DD HH:MM".
        #[arg(long, value_name = "TIME")]
        at: Option<String>,
        /// Only on this Worker. Default: the Master chooses.
        #[arg(long, value_name = "NODE")]
        node: Option<String>,
        /// Memory limit of each piece (e.g. 512M, 2G), or auto: what its pieces use, or all: the Worker budget. Default: auto.
        #[arg(long, value_name = "SIZE|auto|all")]
        memory: Option<String>,
        /// CPU limit of each piece in cores (e.g. 1.5), or auto: what its pieces use, or all: the Worker budget. Default: auto.
        #[arg(long, value_name = "CPUS|auto|all")]
        cpus: Option<String>,
        /// Seconds each piece may take.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Times to retry a piece whose Worker went away.
        #[arg(long, default_value_t = 3, value_name = "N")]
        retries: u32,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Join the results of a finished batch of a sheet.
    Collect {
        /// The batch, or the start of its identifier.
        batch: String,
        /// Where the joined result goes: a new file or folder, as the sheet says.
        out: std::path::PathBuf,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum BatchCommand {
    /// How far a batch got: pieces done, waiting or failed, and where each ran.
    Show {
        /// Batch ID or a unique prefix.
        batch: String,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Copy the results of all the pieces of a finished batch to one folder.
    Fetch {
        /// Batch ID or a unique prefix.
        batch: String,
        /// Folder to copy them to (created if missing). Default: the batch ID.
        dir: Option<std::path::PathBuf>,
        /// Copy what there is of a batch that is not complete, saying what is missing.
        #[arg(long)]
        partial: bool,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Queue again the pieces of a batch that failed, were cancelled or lost their files.
    Retry {
        /// Batch ID or a unique prefix.
        batch: String,
        /// Also read every result file whole and repeat the pieces with a damaged one.
        #[arg(long)]
        check: bool,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Cancel the pieces of a batch that have not finished.
    Cancel {
        /// Batch ID or a unique prefix.
        batch: String,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum RayCommand {
    /// Run a Ray script on a Ray cluster started for it on the Workers (their `ray` job type: a Python with Ray). Shows its output, copies its results (its out/ folder) to a folder named after the service and exits with its exit code.
    Run {
        /// The Python script; its ray.init() joins the cluster.
        script: std::path::PathBuf,
        /// Ray nodes besides the script's own, its head. Each takes a whole Worker.
        #[arg(long, default_value_t = 1)]
        workers: u32,
        /// Input file for main, placed read-only in its in/ folder: PATH, or PATH=NAME. Repeat it for more files.
        #[arg(long = "file", value_name = "PATH[=NAME]")]
        files: Vec<String>,
        /// Arguments for the script.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum MpiCommand {
    /// Run an MPI program with mpirun on a group of Workers (their `mpi` job type: Open MPI's mpirun with "adapter": "mpi"), all started at once. Shows its output, copies its results (rank 0's out/ folder) to a folder named after the service and exits with its exit code.
    Run {
        /// The program: an executable built with Open MPI, or a Python script (.py). Every Worker of the group gets it.
        program: std::path::PathBuf,
        /// MPI processes, one per Worker: rank 0 runs mpirun. Each takes a whole Worker.
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u32).range(1..=65))]
        ranks: u32,
        /// Input file for every process, placed read-only in its in/ folder: PATH, or PATH=NAME. Repeat it for more files.
        #[arg(long = "file", value_name = "PATH[=NAME]")]
        files: Vec<String>,
        /// The Open MPI every Worker must have (default: this machine's, from mpirun --version), whole: e.g. "Open MPI 4.1.6 (Debian OpenMPI)".
        #[arg(long)]
        mpi_version: Option<String>,
        /// Arguments for the program.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum ServiceCommand {
    /// Start every member of a service template (a JSON file with its name and roles).
    Start {
        /// The template file.
        template: std::path::PathBuf,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Run a service template with a main: start it, show main's output, copy its results (its out/ folder) to a folder named after the service, stop everything when main ends and exit with its exit code. Ctrl+C stops the service.
    Run {
        /// The template file.
        template: std::path::PathBuf,
        /// Input file for main, placed read-only in its in/ folder: PATH, or PATH=NAME. Repeat it for more files.
        #[arg(long = "file", value_name = "PATH[=NAME]")]
        files: Vec<String>,
        /// Arguments added to main's.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// List the latest services.
    List {
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Each member of a service: its name, address, Worker and state.
    Show {
        /// Service ID or a unique start of it.
        service: String,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Stop every member of a service.
    Stop {
        /// Service ID or a unique start of it.
        service: String,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum NodesCommand {
    /// Let a paired node launch builds that the Master distributes
    /// (`fusion build` on that machine, with its Worker running).
    AllowBuild {
        /// Node ID or name.
        node: String,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Stop a node from launching builds through the Master.
    DenyBuild {
        /// Node ID or name.
        node: String,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Send a node no new jobs or compilation units; it finishes what it
    /// has (for example, to update it). `fusion nodes list` says when it is done.
    Drain {
        /// Node ID or name.
        node: String,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Let a node that returned a wrong object compile again (check the
    /// machine first: its memory, its overclocking).
    AllowCompile {
        /// Node ID or name.
        node: String,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Let a drained node take jobs and compilation units again.
    Undrain {
        /// Node ID or name.
        node: String,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// List paired workers and their current status.
    List {
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
    /// Show hardware capabilities for a paired worker.
    Show {
        node_id: String,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        data_dir: Option<std::path::PathBuf>,
    },
}

fn main() {
    // Compiler calls come first and skip the async runtime and the argument
    // parser: a build makes hundreds of them.
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let Some(call) = fusion_build::masquerade_call(args.clone()) {
        fusion_build::terminals::join();
        std::process::exit(compile(call));
    }
    if args.get(1).is_some_and(|arg| arg == "cc") {
        std::process::exit(compile(args[2..].to_vec()));
    }
    // Must run before the async runtime starts: it may exec a job program.
    fusion_worker::maybe_run_job_exec_shim();
    fusion_worker::isolation::maybe_run_isolation_check();
    fusion_worker::net::maybe_run_net_shim();
    fusion_worker::mpi::maybe_run_mpi();
    fusion_worker::benchmark::maybe_run_benchmark();
    if let Err(error) = run() {
        // What `main() -> Result` prints, with anyhow's heading translated.
        let text = format!("Error: {error:?}");
        if fusion_i18n::is_es() {
            eprintln!(
                "{}",
                text.replacen("\n\nCaused by:\n", "\n\nCausado por:\n", 1)
            );
        } else {
            eprintln!("{text}");
        }
        std::process::exit(1);
    }
}

/// A compiler call: through the Master of this machine when `fusion build`
/// distributes the build, otherwise locally with the cache.
fn compile(args: Vec<std::ffi::OsString>) -> i32 {
    let placer = std::env::var_os(fusion_build::MASTER_ENV)
        .filter(|socket| !socket.is_empty())
        .and_then(|socket| {
            fusion_master::placement::SocketPlacer::new(socket.into())
                .map_err(|error| {
                    eprintln!(
                        "{}",
                        fusion_i18n::t!(
                            "fusion: compiling locally: {error:#}",
                            "fusion: compilando en local: {error:#}"
                        )
                    )
                })
                .ok()
        });
    match &placer {
        Some(placer) => fusion_build::cc::run_with(args, Some(placer)),
        None => fusion_build::cc::run(args),
    }
}

/// Units that can compile at once for this build: this machine's
/// processors, plus what the Workers that can take its units compile at
/// once when the build is distributed. Said when Workers help, with the
/// `-j` that uses them all. Also whether some Worker takes units as file
/// trees (part 4g).
async fn build_jobs(master: Option<&std::path::Path>, announce: bool) -> (usize, bool) {
    let here = std::thread::available_parallelism().map_or(1, usize::from);
    let Some(socket) = master else {
        return (here, false);
    };
    match fusion_master::build::capacity(socket).await {
        Some(reply) if reply.workers > 0 => {
            let slots = usize::try_from(reply.slots).unwrap_or(usize::MAX).max(here);
            // Units preprocessed on the Workers leave this machine room for
            // more in flight, which hides their trips (measured on a
            // 4-thread laptop over Wi-Fi: 17.6 s at 1.6x, 21.7 s at 1x).
            let jobs = if reply.trees {
                slots.saturating_add(slots / 2)
            } else {
                slots
            };
            if announce {
                let workers = reply.workers;
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "fusion build: {slots} units can compile at once ({here} on this machine, the \
                         rest on {workers} Worker(s)): make -j{jobs} uses them all \
                         ($FUSION_JOBS in the build).",
                        "fusion build: pueden compilarse {slots} unidades a la vez ({here} en este equipo y \
                         el resto en {workers} Worker(s)): make -j{jobs} las usa todas \
                         ($FUSION_JOBS en la compilación)."
                    )
                );
            }
            (jobs, reply.trees)
        }
        _ => (here, false),
    }
}

/// The socket that distributes a build: the Master's if one runs on this
/// machine, otherwise the Worker's, which relays it to its Master. An
/// explicit `--data-dir` must have one of them.
fn master_socket(
    data_dir: Option<std::path::PathBuf>,
    who: &str,
) -> Result<Option<std::path::PathBuf>> {
    let explicit = data_dir.is_some();
    let dir = fusion_master::resolve_data_dir(data_dir)?;
    let master = fusion_master::build::socket_path(&dir);
    let worker = fusion_worker::build_relay::socket_path(&dir);
    let answers =
        |socket: &std::path::Path| std::os::unix::net::UnixStream::connect(socket).is_ok();
    if answers(&master) {
        eprintln!(
            "{}",
            fusion_i18n::t!(
                "{who}: the Master on this machine distributes the build (--local to compile only here).",
                "{who}: el Master de este equipo reparte la compilación (--local para compilar solo aquí)."
            )
        );
        return Ok(Some(master));
    }
    if answers(&worker) {
        eprintln!(
            "{}",
            fusion_i18n::t!(
                "{who}: the Worker on this machine sends the build to its Master, which \
                 distributes it if this node may launch builds (--local to compile only here).",
                "{who}: el Worker de este equipo manda la compilación a su Master, que la \
                 reparte si este nodo puede lanzar compilaciones (--local para compilar solo aquí)."
            )
        );
        return Ok(Some(worker));
    }
    // Left by a Master or a Worker that did not stop cleanly.
    for (socket, kind) in [(&master, "Master"), (&worker, "Worker")] {
        if socket.exists() {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "{who}: no {kind} answers on {}; compiling only here.",
                    "{who}: ningún {kind} contesta en {}; se compila solo aquí.",
                    socket.display()
                )
            );
            return Ok(None);
        }
    }
    if explicit {
        anyhow::bail!(
            "{}",
            fusion_i18n::t!(
                "no Master running with that data directory ({} does not exist), and no Worker either ({})",
                "no hay ningún Master en marcha con esa carpeta de datos ({} no existe), ni tampoco un Worker ({})",
                master.display(),
                worker.display()
            )
        )
    }
    Ok(None)
}

/// Short commands end quietly when their reader goes away, as other Unix
/// tools (`fusion job list | head`): Rust ignores SIGPIPE, so printing then
/// panics. 141 is what a shell reports for SIGPIPE. Servers and builds keep
/// running when nobody reads their messages.
fn quiet_broken_pipe() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or("");
        if message.contains("Broken pipe") {
            std::process::exit(141);
        }
        default(info);
    }));
}

#[tokio::main]
async fn run() -> Result<()> {
    let cli = if fusion_i18n::is_es() {
        let matches = help_es::translate(Cli::command())
            .try_get_matches()
            .unwrap_or_else(|error| help_es::exit(error));
        Cli::from_arg_matches(&matches).unwrap_or_else(|error| help_es::exit(error))
    } else {
        Cli::parse()
    };
    if matches!(
        cli.command,
        Command::Nodes { .. }
            | Command::Job { .. }
            | Command::Cache { .. }
            | Command::Toolchain { .. }
            | Command::Unit { .. }
    ) {
        quiet_broken_pipe();
    }
    if !matches!(cli.command, Command::Language { .. }) {
        fusion_i18n::ask_if_first_run();
    }
    match cli.command {
        Command::Language { lang } => language(lang),
        Command::Doctor { data_dir } => doctor::run(data_dir),
        Command::Master {
            command: MasterCommand::Install { print, options },
        } => service::install(service::Role::Master, options, print),
        Command::Master {
            command: MasterCommand::Uninstall,
        } => service::uninstall(service::Role::Master),
        Command::Worker {
            command: WorkerCommand::Install { print, options },
        } => service::install(service::Role::Worker, options, print),
        Command::Worker {
            command: WorkerCommand::Uninstall,
        } => service::uninstall(service::Role::Worker),
        Command::Master { command } => fusion_master::run(command).await,
        Command::Worker { mut command } => {
            service::default_worker_dir(&mut command);
            fusion_worker::run(command).await
        }
        Command::Nodes {
            command: NodesCommand::AllowBuild { node, data_dir },
        } => fusion_master::build::set_build_permission(
            &fusion_master::resolve_data_dir(data_dir)?,
            &node,
            true,
        ),
        Command::Nodes {
            command: NodesCommand::DenyBuild { node, data_dir },
        } => fusion_master::build::set_build_permission(
            &fusion_master::resolve_data_dir(data_dir)?,
            &node,
            false,
        ),
        Command::Nodes {
            command: NodesCommand::Drain { node, data_dir },
        } => fusion_master::set_drained(&fusion_master::resolve_data_dir(data_dir)?, &node, true),
        Command::Nodes {
            command: NodesCommand::AllowCompile { node, data_dir },
        } => fusion_master::allow_compile(&fusion_master::resolve_data_dir(data_dir)?, &node),
        Command::Nodes {
            command: NodesCommand::Undrain { node, data_dir },
        } => fusion_master::set_drained(&fusion_master::resolve_data_dir(data_dir)?, &node, false),
        Command::Nodes {
            command: NodesCommand::List { data_dir },
        } => fusion_master::list_nodes(&fusion_master::resolve_data_dir(data_dir)?),
        Command::Nodes {
            command:
                NodesCommand::Show {
                    node_id,
                    json,
                    data_dir,
                },
        } => fusion_master::show_node(&fusion_master::resolve_data_dir(data_dir)?, &node_id, json),
        Command::Job { command } => run_job_command(command).await,
        Command::Render {
            scene,
            frames,
            per,
            blender,
            blender_version,
            out,
            no_wait,
            at,
            timeout,
            retries,
            data_dir,
        } => fusion_master::render::render(
            &fusion_master::resolve_data_dir(data_dir)?,
            fusion_master::render::RenderOptions {
                scene,
                frames: frames
                    .as_deref()
                    .map(fusion_master::batch::parse_range)
                    .transpose()?,
                per,
                blender,
                blender_version,
                out,
                not_before_ms: at
                    .as_deref()
                    .map(fusion_master::jobs::parse_at)
                    .transpose()?,
                wait: !no_wait,
                timeout_secs: timeout,
                retries,
            },
        ),
        Command::Type { command } => run_type_command(command),
        Command::Batch { command } => {
            use fusion_master::{batch, resolve_data_dir};
            match command {
                BatchCommand::Show {
                    batch: id,
                    data_dir,
                } => batch::show_batch(&resolve_data_dir(data_dir)?, &id),
                BatchCommand::Fetch {
                    batch: id,
                    dir,
                    partial,
                    data_dir,
                } => batch::fetch_batch(&resolve_data_dir(data_dir)?, &id, dir, partial),
                BatchCommand::Retry {
                    batch: id,
                    check,
                    data_dir,
                } => batch::retry_batch(&resolve_data_dir(data_dir)?, &id, check).map(|_| ()),
                BatchCommand::Cancel {
                    batch: id,
                    data_dir,
                } => batch::cancel_batch(&resolve_data_dir(data_dir)?, &id).map(|_| ()),
            }
        }
        Command::Service { command } => {
            use fusion_master::{resolve_data_dir, service};
            match command {
                ServiceCommand::Start { template, data_dir } => service::start(
                    &resolve_data_dir(data_dir)?,
                    &read_template(&template)?,
                    &[],
                    &[],
                )
                .map(drop),
                ServiceCommand::Run {
                    template,
                    files,
                    args,
                    data_dir,
                } => {
                    let files: Vec<_> = files
                        .iter()
                        .map(|file| fusion_master::jobs::file_argument(file))
                        .collect();
                    let text = read_template(&template)?;
                    let code =
                        service::run(&resolve_data_dir(data_dir)?, &text, &args, &files).await?;
                    std::process::exit(code)
                }
                ServiceCommand::List { data_dir } => service::list(&resolve_data_dir(data_dir)?),
                ServiceCommand::Show {
                    service: id,
                    data_dir,
                } => service::show(&resolve_data_dir(data_dir)?, &id),
                ServiceCommand::Stop {
                    service: id,
                    data_dir,
                } => service::stop(&resolve_data_dir(data_dir)?, &id),
            }
        }
        Command::Ray {
            command:
                RayCommand::Run {
                    script,
                    workers,
                    files,
                    args,
                    data_dir,
                },
        } => {
            use fusion_master::{jobs::file_argument, resolve_data_dir, service};
            let name = script
                .file_name()
                .and_then(|name| name.to_str())
                .with_context(|| {
                    fusion_i18n::t!(
                        "the script needs a file name",
                        "el script necesita un nombre de archivo"
                    )
                })?
                .to_owned();
            let mut inputs = vec![(script, name.clone())];
            inputs.extend(files.iter().map(|file| file_argument(file)));
            let text = service::ray_template(workers, &name);
            let code = service::run(&resolve_data_dir(data_dir)?, &text, &args, &inputs).await?;
            std::process::exit(code)
        }
        Command::Mpi {
            command:
                MpiCommand::Run {
                    program,
                    ranks,
                    files,
                    mpi_version,
                    args,
                    data_dir,
                },
        } => {
            use fusion_master::{jobs::file_argument, resolve_data_dir, service};
            let name = program
                .file_name()
                .and_then(|name| name.to_str())
                .with_context(|| {
                    fusion_i18n::t!(
                        "the program needs a file name",
                        "el programa necesita un nombre de archivo"
                    )
                })?
                .to_owned();
            let version = match mpi_version {
                Some(version) => version,
                None => fusion_worker::mpi::version(std::path::Path::new("mpirun")).with_context(|| {
                    fusion_i18n::t!(
                        "every Worker needs the same Open MPI: give it with --mpi-version, or install Open MPI here",
                        "todos los Workers necesitan el mismo Open MPI: dilo con --mpi-version, o instala Open MPI aquí"
                    )
                })?,
            };
            println!(
                "{}",
                fusion_i18n::t!(
                    "{ranks} MPI process(es), {version} on every Worker.",
                    "{ranks} proceso(s) MPI, {version} en todos los Workers."
                )
            );
            let mut inputs = vec![(program, name.clone())];
            inputs.extend(files.iter().map(|file| file_argument(file)));
            let text = service::mpi_template(ranks, &name, &version);
            let code = service::run(&resolve_data_dir(data_dir)?, &text, &args, &inputs).await?;
            std::process::exit(code)
        }
        Command::Build {
            local,
            data_dir,
            command,
        } => {
            let master = if local {
                None
            } else {
                master_socket(data_dir, "fusion build")?
            };
            let (jobs, trees) = build_jobs(master.as_deref(), true).await;
            let code = fusion_build::build::run(command, master, jobs, trees).await?;
            std::process::exit(code)
        }
        Command::Watch {
            local,
            data_dir,
            on_battery,
            terminals,
        } => {
            if let Some(kind) = terminals {
                return fusion_build::terminals::run(kind == "color").await;
            }
            let master = if local {
                None
            } else {
                master_socket(data_dir, "fusion watch")?
            };
            // shortcut: asked once at start; a Worker that accepts trees
            // and joins later is used from the next `fusion watch`.
            let (jobs, trees) = build_jobs(master.as_deref(), false).await;
            fusion_build::watch::run(fusion_build::watch::Options {
                root: std::env::current_dir().with_context(|| {
                    fusion_i18n::t!(
                        "reading the working directory",
                        "leyendo la carpeta de trabajo"
                    )
                })?,
                // The next build most likely runs in a terminal like this one.
                color: std::io::IsTerminal::is_terminal(&std::io::stdout()),
                ready: None,
                master,
                on_battery,
                trees,
                jobs,
            })
            .await
        }
        // Handled in main(); kept here for the help text.
        Command::Cc { args } => std::process::exit(compile(args)),
        Command::Cache {
            command: CacheCommand::Stats,
        } => fusion_build::cache_stats(),
        Command::Cache {
            command: CacheCommand::Clear,
        } => fusion_build::cache_clear(),
        Command::Toolchain {
            command: ToolchainCommand::Pack { compiler, data_dir },
        } => fusion_master::build::pack_command(
            &fusion_master::resolve_data_dir(data_dir)?,
            &compiler,
        ),
        Command::Toolchain {
            command: ToolchainCommand::List { data_dir },
        } => fusion_master::build::list_command(&fusion_master::resolve_data_dir(data_dir)?),
        Command::Unit {
            command:
                UnitCommand::Calibrate {
                    node,
                    compiler,
                    data_dir,
                },
        } => {
            fusion_master::build::calibrate_command(
                &fusion_master::resolve_data_dir(data_dir)?,
                &node,
                &compiler,
            )
            .await
        }
        Command::Unit {
            command:
                UnitCommand::Compile {
                    node,
                    check,
                    timeout,
                    data_dir,
                    call,
                },
        } => {
            let code = fusion_master::build::compile_command(
                &fusion_master::resolve_data_dir(data_dir)?,
                &node,
                check,
                timeout,
                &call,
            )
            .await?;
            std::process::exit(code)
        }
    }
}

/// `--memory` and `--cpus` as a job keeps them.
struct Limits {
    auto_memory: bool,
    auto_cpu: bool,
    memory_max_bytes: Option<u64>,
    cpu_millicores: Option<u32>,
}

/// What is not given is `auto`, said on stderr so nobody is surprised;
/// `auto` never costs a job its result (no measures, no limits; short of
/// memory, it runs again without it). `all`: the whole Worker, as without
/// them before. Only one given used to leave the other at the whole Worker,
/// and then the jobs ran one at a time however small they were.
fn limits(memory: Option<&str>, cpus: Option<&str>) -> Result<Limits> {
    if memory.is_none() || cpus.is_none() {
        let which = match (memory, cpus) {
            (None, None) => "--cpus --memory",
            (None, _) => "--memory",
            _ => "--cpus",
        };
        eprintln!(
            "{}",
            fusion_i18n::t!(
                "limits: auto for {which} (not given; all gives it the whole Worker)",
                "límites: auto en {which} (no se puso; all da el Worker entero)"
            )
        );
    }
    let (memory, cpus) = (memory.unwrap_or("auto"), cpus.unwrap_or("auto"));
    Ok(Limits {
        auto_memory: memory == "auto",
        auto_cpu: cpus == "auto",
        memory_max_bytes: chosen(memory)
            .map(fusion_resources::parse_size)
            .transpose()?,
        cpu_millicores: chosen(cpus).map(fusion_resources::parse_cpus).transpose()?,
    })
}

/// A number for `--memory` or `--cpus`, not a word.
fn chosen(asked: &str) -> Option<&str> {
    (!matches!(asked, "auto" | "all")).then_some(asked)
}

#[test]
fn a_limit_not_given_is_auto_and_all_is_the_whole_worker() {
    let auto = limits(None, None).unwrap();
    assert!(auto.auto_memory && auto.auto_cpu);
    assert_eq!((auto.memory_max_bytes, auto.cpu_millicores), (None, None));
    let all = limits(Some("all"), Some("all")).unwrap();
    assert!(!all.auto_memory && !all.auto_cpu);
    assert_eq!((all.memory_max_bytes, all.cpu_millicores), (None, None));
    // Only one given: the other is auto too.
    let cpus = limits(None, Some("2")).unwrap();
    assert!(cpus.auto_memory && !cpus.auto_cpu);
    assert_eq!(
        (cpus.memory_max_bytes, cpus.cpu_millicores),
        (None, Some(2000))
    );
    let memory = limits(Some("1G"), None).unwrap();
    assert!(!memory.auto_memory && memory.auto_cpu);
    assert_eq!(memory.memory_max_bytes, Some(1 << 30));
    assert!(limits(Some("auto"), Some("x")).is_err());
}

/// `90`, `90s`, `10m` or `1h`, in seconds.
fn parse_secs(text: &str) -> Result<u64> {
    let text = text.trim();
    let (number, unit) = match text.strip_suffix(['s', 'm', 'h']) {
        Some(number) => (number, &text[number.len()..]),
        None => (text, "s"),
    };
    let number: u64 = number.parse().map_err(|_| {
        anyhow::anyhow!(
            "{}",
            fusion_i18n::t!(
                "{text:?}: use seconds, or a number with s, m or h",
                "{text:?}: usa segundos, o un número con s, m o h"
            )
        )
    })?;
    Ok(number
        * match unit {
            "m" => 60,
            "h" => 3600,
            _ => 1,
        })
}

fn run_type_command(command: TypeCommand) -> anyhow::Result<()> {
    use fusion_master::{jobs, resolve_data_dir, sheets};
    match command {
        TypeCommand::Import { file, data_dir } => {
            sheets::import(&resolve_data_dir(data_dir)?, &file)
        }
        TypeCommand::List { data_dir } => sheets::list(&resolve_data_dir(data_dir)?),
        TypeCommand::Run {
            sheet,
            inputs,
            values,
            per,
            out,
            no_wait: _,
            at,
            node,
            memory,
            cpus,
            timeout,
            retries,
            data_dir,
        } => {
            let Limits {
                auto_memory,
                auto_cpu,
                memory_max_bytes,
                cpu_millicores,
            } = limits(memory.as_deref(), cpus.as_deref())?;
            sheets::run(
                &resolve_data_dir(data_dir)?,
                sheets::Run {
                    sheet,
                    inputs,
                    values,
                    per,
                    out,
                    options: jobs::SubmitOptions {
                        node,
                        job_type: String::new(),
                        args: Vec::new(),
                        timeout_secs: timeout,
                        retries,
                        retry_on: Vec::new(),
                        priority: 0,
                        auto_memory,
                        auto_cpu,
                        memory_max_bytes,
                        cpu_millicores,
                        pids_max: None,
                        min_cpus: None,
                        min_memory_bytes: None,
                        architectures: Vec::new(),
                        files: Vec::new(),
                        type_version: None,
                        network: None,
                        useful_for_secs: None,
                        not_before_ms: at.as_deref().map(jobs::parse_at).transpose()?,
                    },
                },
            )
        }
        TypeCommand::Collect {
            batch,
            out,
            data_dir,
        } => sheets::collect(&resolve_data_dir(data_dir)?, &batch, &out),
    }
}

async fn run_job_command(command: JobCommand) -> Result<()> {
    use fusion_master::{jobs, resolve_data_dir};
    match command {
        JobCommand::Submit {
            node,
            timeout,
            retries,
            retry_on,
            priority,
            speculative,
            useful_for,
            at,
            memory,
            cpus,
            pids,
            min_cpus,
            min_memory,
            architectures,
            files,
            range,
            per,
            network,
            job_type,
            args,
            data_dir,
        } => {
            let data_dir = resolve_data_dir(data_dir)?;
            let Limits {
                auto_memory,
                auto_cpu,
                memory_max_bytes,
                cpu_millicores,
            } = limits(memory.as_deref(), cpus.as_deref())?;
            let options = jobs::SubmitOptions {
                node,
                job_type,
                args,
                timeout_secs: timeout,
                // A batch's pieces are retried by default: a Worker that
                // goes away must not leave a hole in the result.
                retries: retries.unwrap_or(if range.is_some() { 3 } else { 0 }),
                retry_on,
                priority: match priority.as_str() {
                    "low" => -1,
                    "high" => 1,
                    _ => 0,
                },
                auto_memory,
                auto_cpu,
                memory_max_bytes,
                cpu_millicores,
                pids_max: pids,
                min_cpus,
                min_memory_bytes: min_memory
                    .as_deref()
                    .map(fusion_resources::parse_size)
                    .transpose()?,
                architectures,
                files: files.iter().map(|file| jobs::file_argument(file)).collect(),
                type_version: None,
                network,
                useful_for_secs: speculative
                    .then(|| parse_secs(useful_for.as_deref().unwrap_or("10m")))
                    .transpose()?,
                not_before_ms: at.as_deref().map(jobs::parse_at).transpose()?,
            };
            match range {
                Some(range) => fusion_master::batch::submit_batch(
                    &data_dir,
                    options,
                    fusion_master::batch::parse_range(&range)?,
                    match per.as_str() {
                        "auto" => None,
                        number => Some(number.parse().map_err(|_| {
                            anyhow::anyhow!(fusion_i18n::t!(
                                "--per {number:?}: use a number or auto",
                                "--per {number:?}: usa un número o auto"
                            ))
                        })?),
                    },
                )
                .map(drop),
                None => jobs::submit_job(&data_dir, options).map(drop),
            }
        }
        JobCommand::Fetch { job, dir, data_dir } => {
            jobs::fetch_outputs(&resolve_data_dir(data_dir)?, &job, dir)
        }
        JobCommand::List { limit, data_dir } => {
            jobs::list_jobs(&resolve_data_dir(data_dir)?, limit)
        }
        JobCommand::Show { job, data_dir } => jobs::show_job(&resolve_data_dir(data_dir)?, &job),
        JobCommand::Stats { minutes, data_dir } => {
            jobs::job_stats(&resolve_data_dir(data_dir)?, minutes)
        }
        JobCommand::Logs {
            job,
            follow,
            all_attempts,
            data_dir,
        } => jobs::job_logs(&resolve_data_dir(data_dir)?, &job, follow, all_attempts).await,
        JobCommand::Cancel { job, data_dir } => {
            jobs::cancel_job(&resolve_data_dir(data_dir)?, &job)
        }
        JobCommand::Retry { job, data_dir } => jobs::retry_job(&resolve_data_dir(data_dir)?, &job),
    }
}

/// `fusion language [en|es]`.
fn language(lang: Option<String>) -> Result<()> {
    use fusion_i18n::{Lang, t};
    let Some(text) = lang else {
        let source = if std::env::var_os(fusion_i18n::ENV).is_some() {
            t!("from {}", "por {}", fusion_i18n::ENV)
        } else if fusion_i18n::saved().is_some() {
            t!("saved", "guardado")
        } else {
            t!("default; not chosen yet", "por defecto; aún no elegido")
        };
        println!("{} ({source})", fusion_i18n::lang().code());
        return Ok(());
    };
    let Some(chosen) = Lang::parse(&text) else {
        anyhow::bail!(t!(
            "Unknown language {text:?}: use en or es.",
            "Idioma desconocido {text:?}: usa en o es."
        ));
    };
    fusion_i18n::save(chosen)?;
    println!(
        "{}",
        match chosen {
            Lang::En => "Fusion's messages are now in English.",
            Lang::Es => "Los mensajes de Fusion ahora están en español.",
        }
    );
    Ok(())
}

fn read_template(path: &std::path::Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}
