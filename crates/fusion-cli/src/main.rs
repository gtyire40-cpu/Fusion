use anyhow::Result;
use clap::{Parser, Subcommand};
use fusion_master::MasterCommand;
use fusion_worker::WorkerCommand;

#[derive(Debug, Parser)]
#[command(name = "fusion", about = "Distributed computing for Linux")]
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
}

#[derive(Debug, Subcommand)]
enum JobCommand {
    /// Queue a job of a registered type on a Worker.
    Submit {
        /// Worker node ID or name.
        #[arg(long)]
        node: String,
        /// Maximum run time in seconds.
        #[arg(long, default_value_t = fusion_master::jobs::DEFAULT_TIMEOUT_SECS)]
        timeout: u64,
        /// Times to retry if the Worker disconnects mid-run.
        #[arg(long, default_value_t = 0)]
        retries: u32,
        /// Memory limit for the job (e.g. 512M, 2G). Default: the Worker budget.
        #[arg(long, value_name = "SIZE")]
        memory: Option<String>,
        /// CPU limit for the job in cores (e.g. 1.5). Default: the Worker budget.
        #[arg(long, value_name = "CPUS")]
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
}

#[derive(Debug, Subcommand)]
enum NodesCommand {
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

fn main() -> Result<()> {
    // Must run before the async runtime starts: it may exec a job program.
    fusion_worker::maybe_run_job_exec_shim();
    run()
}

#[tokio::main]
async fn run() -> Result<()> {
    match Cli::parse().command {
        Command::Master { command } => fusion_master::run(command).await,
        Command::Worker { command } => fusion_worker::run(command).await,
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
    }
}

async fn run_job_command(command: JobCommand) -> Result<()> {
    use fusion_master::{jobs, resolve_data_dir};
    match command {
        JobCommand::Submit {
            node,
            timeout,
            retries,
            memory,
            cpus,
            pids,
            min_cpus,
            min_memory,
            architectures,
            job_type,
            args,
            data_dir,
        } => jobs::submit_job(
            &resolve_data_dir(data_dir)?,
            jobs::SubmitOptions {
                node,
                job_type,
                args,
                timeout_secs: timeout,
                retries,
                memory_max_bytes: memory
                    .as_deref()
                    .map(fusion_resources::parse_size)
                    .transpose()?,
                cpu_millicores: cpus
                    .as_deref()
                    .map(fusion_resources::parse_cpus)
                    .transpose()?,
                pids_max: pids,
                min_cpus,
                min_memory_bytes: min_memory
                    .as_deref()
                    .map(fusion_resources::parse_size)
                    .transpose()?,
                architectures,
            },
        )
        .map(drop),
        JobCommand::List { limit, data_dir } => {
            jobs::list_jobs(&resolve_data_dir(data_dir)?, limit)
        }
        JobCommand::Show { job, data_dir } => jobs::show_job(&resolve_data_dir(data_dir)?, &job),
        JobCommand::Logs {
            job,
            follow,
            data_dir,
        } => jobs::job_logs(&resolve_data_dir(data_dir)?, &job, follow).await,
        JobCommand::Cancel { job, data_dir } => {
            jobs::cancel_job(&resolve_data_dir(data_dir)?, &job)
        }
    }
}
