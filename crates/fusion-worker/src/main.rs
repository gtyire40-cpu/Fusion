fn main() {
    fusion_worker::maybe_run_job_exec_shim();
    fusion_worker::isolation::maybe_run_isolation_check();
    fusion_worker::net::maybe_run_net_shim();
    fusion_worker::mpi::maybe_run_mpi();
    fusion_worker::benchmark::maybe_run_benchmark();
    if let Err(error) = run() {
        eprintln!("fusion-worker: {error:#}");
        std::process::exit(1);
    }
}

#[tokio::main]
async fn run() -> anyhow::Result<()> {
    use clap::Parser;
    use fusion_worker::WorkerCommand;

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        command: WorkerCommand,
    }

    fusion_worker::run(Cli::parse().command).await
}
