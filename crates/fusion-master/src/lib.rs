mod assign;
pub mod backup;
pub mod batch;
pub mod build;
pub mod code_pairing;
pub mod dashboard;
pub mod jobs;
pub mod placement;
#[doc(hidden)]
pub mod png_pixels;
mod relay;
pub mod render;
pub mod service;
pub mod shared_cache;
pub mod sheets;
pub mod upkeep;

use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use fusion_discovery::{
    ConnectionType, CpuCapabilities, HardwareSnapshot, MemoryCapabilities, NetworkInterface,
};
use fusion_i18n::t;
use fusion_network::{
    ca_fingerprint, default_data_dir, master_identity, protocol, sign_worker_csr,
    tonic_ca_certificate, tonic_identity, validate_worker_csr,
};
use fusion_proto::v1::{
    HeartbeatRequest, NodeRegister, NodeStatus, PairingRequest, PairingResponse, PairingState,
    PairingStatusRequest, PairingStatusResponse, RenewReply, RenewRequest,
    code_pairing_service_server::CodePairingServiceServer,
    job_service_server::JobServiceServer,
    node_service_server::{NodeService, NodeServiceServer},
    pairing_service_server::{PairingService, PairingServiceServer},
};
use rusqlite::{Connection, OptionalExtension, params};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{
    Request, Response, Status,
    transport::{Server, ServerTlsConfig},
};
use x509_parser::prelude::*;

pub(crate) const OFFLINE_AFTER_MS: i64 = 15_000;
/// Pairing requests accepted at most this often across the whole Master.
const PAIRING_REQUEST_INTERVAL: Duration = Duration::from_secs(1);
/// Pending pairing requests kept at once; more are refused until the
/// operator approves or rejects some.
const MAX_PENDING_PAIRING_REQUESTS: i64 = 32;

/// `fusion master offsite`.
#[derive(Debug, Subcommand)]
pub enum OffsiteCommand {
    /// Send the copies to this Worker (ID or name). The first time it makes
    /// the recovery key and shows it: write it down away from this machine.
    Enable {
        node: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Stop sending copies (the Worker keeps the ones it has).
    Disable {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Where the copies go and when the last one was kept.
    Status {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Show the recovery key again.
    Key {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Put a copy back (database and CA) with its recovery key. The Master
    /// must be stopped; what it replaces is kept next to it.
    Restore {
        /// The copy, from the Worker's master-copies folder.
        copy: PathBuf,
        #[arg(long)]
        key: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum MasterCommand {
    /// Install the Master as a user service (systemd) that starts with your session and restarts if it stops. Takes the options of `fusion master start`.
    Install {
        /// Print the service file instead of installing it.
        #[arg(long)]
        print: bool,
        /// The options of `fusion master start` it runs with.
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "START_OPTIONS"
        )]
        options: Vec<String>,
    },
    /// Stop and remove the service of `fusion master install`.
    Uninstall,
    /// Start the Fusion Master services.
    Start {
        /// Extra address or hostname for the TLS certificate. Optional: the
        /// certificate is always valid for the name "fusion-master" and for
        /// every local IP address.
        #[arg(long)]
        advertise_host: Option<String>,
        #[arg(long, default_value = "[::]:50051")]
        pairing_bind: SocketAddr,
        #[arg(long, default_value = "[::]:50052")]
        node_bind: SocketAddr,
        #[arg(long, default_value = "[::]:50053")]
        ca_bind: SocketAddr,
        /// Address of the code pairing service (`fusion master pair`).
        #[arg(long, default_value = "[::]:50054")]
        pairing_code_bind: SocketAddr,
        /// Serve the dashboard, a read-only web page with the state of the
        /// cluster, at this address of this machine (default 127.0.0.1:50055).
        #[arg(long, value_name = "ADDRESS", num_args = 0..=1, default_missing_value = dashboard::DEFAULT_BIND)]
        dashboard: Option<SocketAddr>,
        /// Do not announce this Master on the local network (mDNS).
        #[arg(long)]
        no_mdns: bool,
        /// Announce only on this interface (repeatable), e.g. to skip docker0.
        #[arg(
            long = "mdns-interface",
            value_name = "NAME",
            conflicts_with = "no_mdns"
        )]
        mdns_interfaces: Vec<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Show a one-time code that pairs a new Worker, and wait for it.
    Pair {
        /// How long the code stays valid (e.g. 10m, 90s, 1h).
        #[arg(long, default_value = "10m", value_parser = code_pairing::parse_ttl)]
        ttl: std::time::Duration,
        /// Still require `fusion master approve` after the code is used.
        #[arg(long)]
        require_approval: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Show workers waiting for approval.
    Pending {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Approve a worker's pairing request.
    Approve {
        node_id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Reject a worker's pairing request.
    Reject {
        node_id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Revoke a paired Worker: it is refused on every connection from now on,
    /// its open job channel is closed and its unfinished jobs are cancelled.
    Revoke {
        /// Worker node ID or name.
        node: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Delete a revoked Worker's records (node, pairing request, jobs and
    /// logs). Its identity stays blocked. Revoke it first.
    Forget {
        /// Worker node ID or name.
        node: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// List paired workers and their current status.
    Nodes {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Make a consistent copy of the Master's database (also while the
    /// Master runs). Without --output it goes to <data dir>/backups.
    Backup {
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Put a copy made by `fusion master backup` back as the database. The
    /// Master must be stopped; the database it replaces is kept next to it.
    Restore {
        backup: PathBuf,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Keep an encrypted copy of this Master (database and CA) on a Worker,
    /// once a day, to get it back if this machine breaks (S2).
    Offsite {
        #[command(subcommand)]
        command: OffsiteCommand,
    },
    /// Give the Workers a new Fusion program, signed by this Master, one at
    /// a time: drain, update, wait until it is back, undrain (D4). Stops at
    /// the first that fails. The Master must be running.
    UpdateWorkers {
        /// The program to give them. Default: this one.
        #[arg(long)]
        program: Option<PathBuf>,
        /// Only these Workers (ID or name; repeatable). Default: all.
        #[arg(long = "node")]
        nodes: Vec<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Install new releases from GitHub by itself, then give them to the
    /// Workers. Without on or off, shows how it is and the last look
    AutoUpdate {
        #[arg(value_parser = ["on", "off"])]
        turn: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Show detailed capabilities for a paired worker.
    Show {
        node_id: String,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

pub async fn run(command: MasterCommand) -> Result<()> {
    match command {
        MasterCommand::Install { .. } | MasterCommand::Uninstall => {
            bail!(fusion_i18n::t!(
                "`fusion master install` and `uninstall` are run by the fusion command",
                "`fusion master install` y `uninstall` los ejecuta la orden fusion"
            ))
        }
        MasterCommand::Start {
            advertise_host,
            pairing_bind,
            node_bind,
            ca_bind,
            pairing_code_bind,
            dashboard,
            no_mdns,
            mdns_interfaces,
            data_dir,
        } => {
            start(
                advertise_host.as_deref(),
                Binds {
                    pairing: pairing_bind,
                    node: node_bind,
                    ca: ca_bind,
                    pairing_code: pairing_code_bind,
                    dashboard,
                    mdns: (!no_mdns).then_some(mdns_interfaces),
                },
                resolve_data_dir(data_dir)?,
            )
            .await
        }
        MasterCommand::Pair {
            ttl,
            require_approval,
            data_dir,
        } => code_pairing::pair_command(&resolve_data_dir(data_dir)?, ttl, require_approval).await,
        MasterCommand::Pending { data_dir } => list_pending(&resolve_data_dir(data_dir)?),
        MasterCommand::Approve { node_id, data_dir } => {
            approve(&resolve_data_dir(data_dir)?, &node_id)
        }
        MasterCommand::Reject { node_id, data_dir } => {
            reject(&resolve_data_dir(data_dir)?, &node_id)
        }
        MasterCommand::Revoke { node, data_dir } => revoke(&resolve_data_dir(data_dir)?, &node),
        MasterCommand::Forget { node, data_dir } => {
            forget(&resolve_data_dir(data_dir)?, &node).map(|outcome| println!("{outcome}"))
        }
        MasterCommand::Nodes { data_dir } => list_nodes(&resolve_data_dir(data_dir)?),
        MasterCommand::Show {
            node_id,
            json,
            data_dir,
        } => show_node(&resolve_data_dir(data_dir)?, &node_id, json),
        MasterCommand::Backup { output, data_dir } => {
            let data_dir = resolve_data_dir(data_dir)?;
            let path = match output {
                Some(output) => {
                    backup::copy_to(&data_dir, &output)?;
                    output
                }
                None => backup::make(&data_dir, "manual-")?,
            };
            let path = path.display();
            println!(
                "{}",
                t!(
                    "Database copied to {path} (checked).",
                    "Base de datos copiada a {path} (comprobada)."
                )
            );
            println!(
                "{}",
                t!(
                    "The CA files (ca.pem, ca-key.pem) are not in it: back them up apart, and keep ca-key.pem private.",
                    "Los archivos de la CA (ca.pem, ca-key.pem) no van dentro: cópialos aparte y guarda ca-key.pem en privado."
                )
            );
            Ok(())
        }
        MasterCommand::Offsite { command } => match command {
            OffsiteCommand::Enable { node, data_dir } => {
                upkeep::offsite_enable(&resolve_data_dir(data_dir)?, &node)
            }
            OffsiteCommand::Disable { data_dir } => {
                upkeep::offsite_disable(&resolve_data_dir(data_dir)?)
            }
            OffsiteCommand::Status { data_dir } => {
                upkeep::offsite_status(&resolve_data_dir(data_dir)?)
            }
            OffsiteCommand::Key { data_dir } => {
                upkeep::offsite_show_key(&resolve_data_dir(data_dir)?)
            }
            OffsiteCommand::Restore {
                copy,
                key,
                data_dir,
            } => upkeep::offsite_restore(&resolve_data_dir(data_dir)?, &copy, &key),
        },
        MasterCommand::UpdateWorkers {
            program,
            nodes,
            data_dir,
        } => upkeep::update_workers(&resolve_data_dir(data_dir)?, program, nodes),
        MasterCommand::AutoUpdate { turn, data_dir } => {
            upkeep::auto_update(&resolve_data_dir(data_dir)?, turn.map(|turn| turn == "on"))
        }
        MasterCommand::Restore { backup, data_dir } => {
            let data_dir = resolve_data_dir(data_dir)?;
            let kept = backup::restore(&data_dir, &backup)?;
            let (backup, kept) = (backup.display(), kept.display());
            println!(
                "{}",
                t!(
                    "Restored the database from {backup}.",
                    "Base de datos restaurada desde {backup}."
                )
            );
            println!(
                "{}",
                t!(
                    "The one it replaced is kept as {kept}.",
                    "La que había se guarda como {kept}."
                )
            );
            Ok(())
        }
    }
}

pub fn resolve_data_dir(data_dir: Option<PathBuf>) -> Result<PathBuf> {
    data_dir.map(Ok).unwrap_or_else(default_data_dir)
}

pub fn list_nodes(data_dir: &Path) -> Result<()> {
    let connection = open_database(data_dir)?;
    let mut statement = connection.prepare(
        &format!(
            "SELECT node_id, node_name, last_seen_ms,
                    EXISTS (SELECT 1 FROM revoked_nodes WHERE revoked_nodes.node_id = nodes.node_id),
                    drained, paused,
                    (SELECT COUNT(*) FROM jobs WHERE jobs.node_id = nodes.node_id
                     AND jobs.state IN {}),
                    wrong_objects
             FROM nodes ORDER BY node_name, node_id",
            jobs::ACTIVE_STATES
        ),
    )?;
    let now = now_unix_ms()?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, bool>(3)?,
            row.get::<_, bool>(4)?,
            row.get::<_, bool>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, bool>(7)?,
        ))
    })?;
    println!(
        "{:<36}  {:<20}  {}",
        t!("NODE ID", "ID DEL NODO"),
        t!("NAME", "NOMBRE"),
        t!("STATUS", "ESTADO")
    );
    for row in rows {
        let (node_id, node_name, last_seen_ms, revoked, drained, paused, running, wrong) = row?;
        let online = now.saturating_sub(last_seen_ms) <= OFFLINE_AFTER_MS;
        let mut status = if revoked {
            t!("revoked", "revocado")
        } else if online {
            t!("online", "conectado")
        } else {
            t!("offline", "desconectado")
        };
        if !revoked && online && paused {
            status.push_str(&t!(
                ", paused by its owner or while its programs use the CPU",
                ", pausado por su dueño o mientras sus programas usan la CPU"
            ));
        }
        if !revoked && drained {
            status.push_str(&match running {
                0 => t!(", drained (no jobs left)", ", drenado (sin trabajos)"),
                n => t!(
                    ", draining ({n} job(s) left)",
                    ", drenando (quedan {n} trabajo(s))"
                ),
            });
        }
        if !revoked && wrong {
            status.push_str(&t!(
                ", left out of compiling: it returned a wrong object (fusion nodes allow-compile)",
                ", apartado de compilar: devolvió un objeto malo (fusion nodes allow-compile)"
            ));
        }
        println!("{node_id:<36}  {node_name:<20}  {status}");
    }
    Ok(())
}

pub fn show_node(data_dir: &Path, node_id: &str, json: bool) -> Result<()> {
    let connection = open_database(data_dir)?;
    let node = connection
        .query_row(
            "SELECT node_name, last_seen_ms, capabilities_json, capabilities_updated_ms FROM nodes WHERE node_id = ?1",
            [node_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?
        .with_context(|| format!("unknown node {node_id}"))?;
    let capabilities_json = node.2.with_context(|| {
        fusion_i18n::t!(
            "this node has not sent hardware capabilities yet",
            "este nodo aún no ha mandado sus capacidades de hardware"
        )
    })?;
    let capabilities: HardwareSnapshot =
        serde_json::from_str(&capabilities_json).with_context(|| {
            fusion_i18n::t!(
                "stored node capabilities are invalid",
                "las capacidades guardadas del nodo no son válidas"
            )
        })?;
    let detail = NodeDetail {
        node_id,
        node_name: node.0,
        online: now_unix_ms()?.saturating_sub(node.1) <= OFFLINE_AFTER_MS,
        capabilities_updated_unix_ms: node.3.unwrap_or_default(),
        capabilities,
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&detail)?);
    } else {
        print_node_detail(&detail);
    }
    Ok(())
}

#[derive(serde::Serialize)]
struct NodeDetail<'a> {
    node_id: &'a str,
    node_name: String,
    online: bool,
    capabilities_updated_unix_ms: i64,
    capabilities: HardwareSnapshot,
}

fn print_node_detail(detail: &NodeDetail<'_>) {
    let cpu = &detail.capabilities.cpu;
    let memory = &detail.capabilities.memory;
    let (name, id) = (&detail.node_name, detail.node_id);
    println!("{}", t!("Node: {name} ({id})", "Nodo: {name} ({id})"));
    let status = if detail.online {
        t!("online", "conectado")
    } else {
        t!("offline", "desconectado")
    };
    println!("{}", t!("Status: {status}", "Estado: {status}"));
    let updated = detail.capabilities_updated_unix_ms;
    println!(
        "{}",
        t!(
            "Capabilities updated: {updated} ms (Unix)",
            "Datos del equipo actualizados: {updated} ms (Unix)"
        )
    );
    println!(
        "{}",
        fusion_i18n::t!(
            "CPU: {} {} ({})",
            "CPU: {} {} ({})",
            cpu.vendor,
            cpu.model,
            cpu.architecture
        )
    );
    let physical = cpu
        .physical_cores
        .map_or_else(|| t!("unknown", "desconocidos"), |value| value.to_string());
    let logical = cpu.logical_threads;
    println!(
        "{}",
        t!(
            "Cores: {physical} physical / {logical} logical",
            "Núcleos: {physical} físicos / {logical} lógicos"
        )
    );
    print_optional(
        &t!("CPU instruction level", "Nivel de instrucciones de la CPU"),
        cpu.level.clone(),
    );
    print_optional(
        &t!("CPU maximum frequency", "Frecuencia máxima de CPU"),
        cpu.max_frequency_mhz.map(|value| format!("{value} MHz")),
    );
    print_optional(
        &t!("CPU utilization", "Uso de CPU"),
        cpu.utilization_percent.map(|value| format!("{value:.1}%")),
    );
    print_optional(
        &t!("CPU temperature", "Temperatura de CPU"),
        cpu.temperature_celsius.map(|value| format!("{value:.1} C")),
    );
    let (one, five, fifteen) = (
        format_optional(cpu.load_average_1),
        format_optional(cpu.load_average_5),
        format_optional(cpu.load_average_15),
    );
    println!(
        "{}",
        t!(
            "Load average: {one} / {five} / {fifteen}",
            "Carga media: {one} / {five} / {fifteen}"
        )
    );
    let total = format_bytes(memory.total_bytes);
    let used = format_bytes(memory.used_bytes);
    let available = format_bytes(memory.available_bytes);
    let free = format_bytes(memory.free_bytes);
    println!("{}", t!("Memory total: {total}", "Memoria total: {total}"));
    println!("{}", t!("Memory used: {used}", "Memoria usada: {used}"));
    println!(
        "{}",
        t!(
            "Memory available: {available}",
            "Memoria disponible: {available}"
        )
    );
    println!("{}", t!("Memory free: {free}", "Memoria libre: {free}"));
    let gpus = &detail.capabilities.gpus;
    if !gpus.is_empty() {
        println!(
            "{}",
            t!(
                "Graphics cards (Fusion does not use them yet):",
                "Gráficas (Fusion aún no las usa):"
            )
        );
    }
    for gpu in gpus {
        let memory = gpu.memory_bytes.map(format_bytes);
        let extra: Vec<String> = [gpu.driver.clone(), memory].into_iter().flatten().collect();
        let extra = if extra.is_empty() {
            String::new()
        } else {
            format!(" ({})", extra.join(", "))
        };
        println!("  {} {}{extra}", gpu.vendor, gpu.name);
    }
    print_optional(
        &t!("Primary local IP", "IP local principal"),
        detail.capabilities.primary_local_ip.clone(),
    );
    print_optional(
        &t!(
            "Master round-trip latency",
            "Latencia de ida y vuelta al Master"
        ),
        detail
            .capabilities
            .master_latency_ms
            .map(|value| format!("{value:.2} ms")),
    );
    println!("{}", t!("Network interfaces:", "Interfaces de red:"));
    for interface in &detail.capabilities.network_interfaces {
        println!(
            "  {} ({:?}, {})",
            interface.name,
            interface.connection_type,
            if interface.is_up {
                t!("up", "activa")
            } else {
                t!("down", "inactiva")
            }
        );
        let addresses = if interface.addresses.is_empty() {
            t!("none", "ninguna")
        } else {
            interface.addresses.join(", ")
        };
        println!(
            "{}",
            t!("    addresses: {addresses}", "    direcciones: {addresses}")
        );
        print_optional(
            &t!("    link speed", "    velocidad del enlace"),
            interface.speed_mbps.map(|value| format!("{value} Mbps")),
        );
    }
}

fn print_optional(label: &str, value: Option<String>) {
    println!(
        "{label}: {}",
        value.unwrap_or_else(|| t!("unavailable", "no disponible"))
    );
}

fn format_optional(value: Option<f64>) -> String {
    value.map_or_else(
        || t!("unavailable", "no disponible"),
        |value| format!("{value:.2}"),
    )
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.2} {}", UNITS[unit])
}

fn list_pending(data_dir: &Path) -> Result<()> {
    let connection = open_database(data_dir)?;
    let mut statement = connection.prepare(
        "SELECT node_id, node_name FROM pairing_requests WHERE state = 1 ORDER BY node_name",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut any = false;
    for row in rows {
        any = true;
        let (node_id, node_name) = row?;
        println!("{node_id}  {node_name}");
    }
    if !any {
        println!(
            "{}",
            t!(
                "No pending pairing requests.",
                "No hay solicitudes de emparejamiento pendientes."
            )
        );
    }
    Ok(())
}

fn approve(data_dir: &Path, node_id: &str) -> Result<()> {
    approve_request(data_dir, node_id)?;
    println!(
        "{}",
        t!(
            "Approved worker {node_id}. It can now connect to the Master.",
            "Worker {node_id} aprobado. Ya puede conectarse al Master."
        )
    );
    Ok(())
}

/// Signs a pending Worker's certificate: it may connect from now on.
pub(crate) fn approve_request(data_dir: &Path, node_id: &str) -> Result<()> {
    let connection = open_database(data_dir)?;
    let csr: Option<String> = connection
        .query_row(
            "SELECT csr_pem FROM pairing_requests WHERE node_id = ?1 AND state = 1",
            [node_id],
            |row| row.get(0),
        )
        .optional()?;
    let csr = csr.with_context(|| format!("no pending pairing request for {node_id}"))?;
    if is_revoked(&connection, node_id)? {
        bail!(
            "{}",
            fusion_i18n::t!(
                "{node_id} has been revoked and cannot be approved again",
                "{node_id} está revocado y no se puede volver a aprobar"
            )
        );
    }
    let cert_pem = sign_worker_csr(data_dir, node_id, &csr)?;
    let changed = connection.execute(
        "UPDATE pairing_requests SET state = 2, certificate_pem = ?2 WHERE node_id = ?1 AND state = 1",
        params![node_id, cert_pem],
    )?;
    if changed != 1 {
        bail!(
            "{}",
            fusion_i18n::t!(
                "pairing request for {node_id} changed while it was being approved",
                "la petición de emparejamiento de {node_id} cambió mientras se aprobaba"
            )
        );
    }
    Ok(())
}

fn revoke(data_dir: &Path, node: &str) -> Result<()> {
    let (node_id, node_name, cancelled) = revoke_known(data_dir, node)?;
    let Some(cancelled) = cancelled else {
        println!(
            "{}",
            t!(
                "{node_name} ({node_id}) was already revoked.",
                "{node_name} ({node_id}) ya estaba revocado."
            )
        );
        return Ok(());
    };
    println!(
        "{}",
        t!(
            "Revoked {node_name} ({node_id}).",
            "{node_name} ({node_id}) revocado."
        )
    );
    println!(
        "{}",
        t!(
            "It is refused on every connection from now on; a running Master closes its job channel within a second. Unfinished jobs cancelled: {cancelled}.",
            "Desde ahora se rechaza cada conexión suya; un Master en marcha cierra su canal de trabajos en un segundo. Trabajos sin terminar cancelados: {cancelled}."
        )
    );
    println!(
        "{}",
        t!(
            "To use that machine again, pair it again as a new Worker (move its worker-identity.json and worker-{node_id} directory aside first).",
            "Para volver a usar ese equipo, emparéjalo otra vez como Worker nuevo (antes aparta su worker-identity.json y la carpeta worker-{node_id})."
        )
    );
    Ok(())
}

/// Revokes a Worker by ID or name: its ID, its name and how many jobs were
/// cancelled, or `None` when it was revoked already.
pub(crate) fn revoke_known(data_dir: &Path, node: &str) -> Result<(String, String, Option<usize>)> {
    let connection = open_database(data_dir)?;
    // Registered Workers by ID or name; approved ones that never connected
    // by ID.
    let (node_id, node_name) = match jobs::resolve_node(&connection, node) {
        Ok(found) => found,
        Err(error) => connection
            .query_row(
                "SELECT node_id, node_name FROM pairing_requests WHERE node_id = ?1 AND state = 2",
                [node],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?
            .ok_or(error)?,
    };
    if is_revoked(&connection, &node_id)? {
        return Ok((node_id, node_name, None));
    }
    let cancelled = revoke_node(&connection, &node_id, &node_name, now_unix_ms()?)?;
    Ok((node_id, node_name, Some(cancelled)))
}

/// Finds a node to forget: registered ones by ID or name, otherwise any
/// known ID (approved but never connected, or already forgotten).
fn resolve_known_node(connection: &Connection, node: &str) -> Result<(String, String)> {
    let not_registered = match jobs::resolve_node(connection, node) {
        Ok(found) => return Ok(found),
        Err(error) => error,
    };
    if not_registered
        .to_string()
        .contains(&fusion_i18n::t!("several nodes", "varios nodos"))
    {
        return Err(not_registered);
    }
    connection
        .query_row(
            "SELECT node_id, node_name FROM pairing_requests WHERE node_id = ?1
             UNION ALL
             SELECT node_id, node_name FROM revoked_nodes WHERE node_id = ?1
             LIMIT 1",
            [node],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?
        .ok_or(not_registered)
}

/// What `forget` removed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Forgotten {
    node_id: String,
    node_name: String,
    node_record: bool,
    pairing_request: bool,
    jobs: usize,
    log_entries: usize,
    /// Pieces of batches it ran: kept, their batch needs them.
    kept_pieces: usize,
}

impl std::fmt::Display for Forgotten {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            node_id,
            node_name,
            node_record,
            pairing_request,
            jobs,
            log_entries,
            kept_pieces,
        } = self;
        if !node_record && !pairing_request && *jobs == 0 {
            return write!(
                f,
                "{}",
                fusion_i18n::t!(
                    "{node_name} ({node_id}) was already forgotten.",
                    "{node_name} ({node_id}) ya estaba olvidado."
                )
            );
        }
        writeln!(
            f,
            "{}",
            fusion_i18n::t!(
                "Forgot {node_name} ({node_id}): removed its node record, its pairing request and \
                 {jobs} job(s) with {log_entries} log entries.",
                "{node_name} ({node_id}) olvidado: borrados su registro de nodo, su petición de \
                 emparejamiento y {jobs} trabajo(s) con {log_entries} líneas de registro."
            )
        )?;
        if *kept_pieces > 0 {
            writeln!(
                f,
                "{}",
                fusion_i18n::t!(
                    "Its {kept_pieces} piece(s) of batches are kept: those batches need them.",
                    "Se conservan sus {kept_pieces} trozo(s) de lotes: esos lotes los necesitan."
                )
            )?;
        }
        write!(
            f,
            "{}",
            fusion_i18n::t!(
                "Its identity stays blocked: the Master keeps refusing it if it tries to connect.",
                "Su identidad sigue bloqueada: el Master la seguirá rechazando si intenta conectarse."
            )
        )
    }
}

/// Deletes a revoked node's records. Refuses nodes that are not revoked,
/// so an authorised Worker is never removed by mistake. The revocation
/// itself is kept, so the old identity stays refused, and so are the
/// pieces of batches it ran: without their rows a batch looks complete.
pub(crate) fn forget(data_dir: &Path, node: &str) -> Result<Forgotten> {
    let connection = open_database(data_dir)?;
    let (node_id, node_name) = resolve_known_node(&connection, node)?;
    if !is_revoked(&connection, &node_id)? {
        bail!(
            "{}",
            fusion_i18n::t!(
                "{node_name} ({node_id}) is not revoked, so it is not forgotten. If that Worker must go, run `fusion master revoke {node_id}` first and then forget it",
                "{node_name} ({node_id}) no está revocado, así que no se olvida. Si ese Worker tiene que irse, ejecuta antes `fusion master revoke {node_id}` y luego olvídalo"
            )
        );
    }
    let transaction = connection.unchecked_transaction()?;
    let log_entries = transaction.execute(
        "DELETE FROM job_logs WHERE job_id IN
             (SELECT job_id FROM jobs WHERE node_id = ?1 AND batch_id IS NULL)",
        [&node_id],
    )?;
    let jobs = transaction.execute(
        "DELETE FROM jobs WHERE node_id = ?1 AND batch_id IS NULL",
        [&node_id],
    )?;
    // Whatever it still ran will never come back.
    transaction.execute(
        &format!(
            "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, finished_ms = ?2,
                    message = 'cancelled: the node was revoked'
             WHERE node_id = ?1 AND (state = 'queued' OR state IN {})",
            jobs::ACTIVE_STATES
        ),
        params![node_id, now_unix_ms()?],
    )?;
    let kept_pieces = transaction.query_row(
        "SELECT COUNT(*) FROM jobs WHERE node_id = ?1",
        [&node_id],
        |row| row.get(0),
    )?;
    let node_record = transaction.execute("DELETE FROM nodes WHERE node_id = ?1", [&node_id])? > 0;
    transaction.execute(
        "DELETE FROM build_permissions WHERE node_id = ?1",
        [&node_id],
    )?;
    transaction.execute("DELETE FROM node_notes WHERE node_id = ?1", [&node_id])?;
    transaction.execute("DELETE FROM app_checks WHERE node_id = ?1", [&node_id])?;
    transaction.execute("DELETE FROM app_diagnoses WHERE node_id = ?1", [&node_id])?;
    let pairing_request = transaction.execute(
        "DELETE FROM pairing_requests WHERE node_id = ?1",
        [&node_id],
    )? > 0;
    transaction.commit()?;
    Ok(Forgotten {
        node_id,
        node_name,
        node_record,
        pairing_request,
        jobs,
        log_entries,
        kept_pieces,
    })
}

/// Records the revocation and cancels the node's unfinished jobs. Returns
/// how many jobs were cancelled or marked for cancellation.
fn revoke_node(connection: &Connection, node_id: &str, node_name: &str, now: i64) -> Result<usize> {
    let transaction = connection.unchecked_transaction()?;
    transaction.execute(
        "INSERT OR IGNORE INTO revoked_nodes (node_id, node_name, revoked_ms) VALUES (?1, ?2, ?3)",
        params![node_id, node_name, now],
    )?;
    let queued = transaction.execute(
        "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, finished_ms = ?2,
                message = 'cancelled: the node was revoked'
         WHERE node_id = ?1 AND state = 'queued'",
        params![node_id, now],
    )?;
    // Running jobs become "cancelled" when their channel closes.
    let running = transaction.execute(
        &format!(
            "UPDATE jobs SET cancel_requested = 1, preempted = 0
             WHERE node_id = ?1 AND state IN {}",
            jobs::ACTIVE_STATES
        ),
        [node_id],
    )?;
    transaction.commit()?;
    Ok(queued + running)
}

pub(crate) fn is_revoked(connection: &Connection, node_id: &str) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM revoked_nodes WHERE node_id = ?1)",
        [node_id],
        |row| row.get(0),
    )
}

/// Refuses a revoked node on any RPC. Permission denied makes the Worker
/// stop instead of retrying.
pub(crate) fn reject_revoked(connection: &Connection, node_id: &str) -> Result<(), Status> {
    match is_revoked(connection, node_id) {
        Ok(false) => Ok(()),
        Ok(true) => Err(Status::permission_denied(revoked_message())),
        Err(error) => Err(Status::internal(format!("checking revocation: {error}"))),
    }
}

pub(crate) fn revoked_message() -> String {
    fusion_i18n::t!(
        "this Worker has been revoked on the Master; pair it again as a new Worker to rejoin",
        "este Worker está revocado en el Master; emparéjalo otra vez como Worker nuevo para volver"
    )
}

/// Allows one event per interval, for every caller together.
pub(crate) struct RateLimiter {
    interval: Duration,
    last: Mutex<Option<Instant>>,
}

impl RateLimiter {
    pub(crate) fn new(interval: Duration) -> Self {
        Self {
            interval,
            last: Mutex::new(None),
        }
    }

    pub(crate) fn try_acquire_at(&self, now: Instant) -> bool {
        let mut last = self.last.lock().expect("rate limiter lock");
        if last.is_some_and(|previous| now.saturating_duration_since(previous) < self.interval) {
            return false;
        }
        *last = Some(now);
        true
    }
}

fn reject(data_dir: &Path, node_id: &str) -> Result<()> {
    reject_request(data_dir, node_id)?;
    println!(
        "{}",
        t!("Rejected worker {node_id}.", "Worker {node_id} rechazado.")
    );
    Ok(())
}

/// Turns a pending Worker down.
pub(crate) fn reject_request(data_dir: &Path, node_id: &str) -> Result<()> {
    let connection = open_database(data_dir)?;
    let changed = connection.execute(
        "UPDATE pairing_requests SET state = 3 WHERE node_id = ?1 AND state = 1",
        [node_id],
    )?;
    if changed != 1 {
        bail!(
            "{}",
            fusion_i18n::t!(
                "no pending pairing request for {node_id}",
                "no hay ninguna petición de emparejamiento pendiente de {node_id}"
            )
        );
    }
    Ok(())
}

struct Binds {
    pairing: SocketAddr,
    node: SocketAddr,
    ca: SocketAddr,
    pairing_code: SocketAddr,
    dashboard: Option<SocketAddr>,
    /// Interfaces to announce on (empty: all), or `None` without mDNS.
    mdns: Option<Vec<String>>,
}

async fn start(advertise_host: Option<&str>, binds: Binds, data_dir: PathBuf) -> Result<()> {
    let Binds {
        pairing: pairing_bind,
        node: node_bind,
        ca: ca_bind,
        pairing_code: pairing_code_bind,
        dashboard: dashboard_bind,
        mdns,
    } = binds;
    let local_ips = fusion_discovery::local_ip_addresses().unwrap_or_else(|error| {
        eprintln!(
            "{}",
            t!(
                "WARNING: could not list local IP addresses ({error:#}); Workers that verify this Master by IP address (older versions) may fail to connect.",
                "AVISO: no se pudieron listar las IP locales ({error:#}); los Workers que comprueban este Master por su IP (versiones anteriores) pueden no conectarse."
            )
        );
        Vec::new()
    });
    // Before the CA and the database: one Master per data directory.
    let _instance = hold_instance_lock(&data_dir)?;
    let identity = master_identity(&data_dir, advertise_host, &local_ips)?;
    initialize_database(&data_dir)?;
    // Before any Worker reconnects: the jobs a Worker may still take back.
    let earlier_jobs = jobs::active_jobs_at_start(&open_database(&data_dir)?)?;
    let pairing_listener = bind_listener(pairing_bind)
        .with_context(|| format!("binding pairing service at {pairing_bind}"))?;
    let node_listener =
        bind_listener(node_bind).with_context(|| format!("binding node service at {node_bind}"))?;
    let ca_listener =
        bind_listener(ca_bind).with_context(|| format!("binding CA endpoint at {ca_bind}"))?;
    let pairing_code_listener = bind_listener(pairing_code_bind)
        .with_context(|| format!("binding code pairing service at {pairing_code_bind}"))?;
    let dashboard_listener = dashboard_bind.map(dashboard::bind).transpose()?;
    let mut ports = vec![
        ("node", node_listener.local_addr()?),
        ("pairing", pairing_listener.local_addr()?),
        ("code", pairing_code_listener.local_addr()?),
        ("ca", ca_listener.local_addr()?),
    ];
    if let Some(listener) = &dashboard_listener {
        ports.push(("dashboard", listener.local_addr()?));
    }

    let fingerprint = ca_fingerprint(&identity.ca_pem)?;
    println!(
        "{}",
        t!("Fusion Master starting.", "Arrancando el Master de Fusion.")
    );
    println!(
        "{}",
        t!(
            "Master CA SHA-256 fingerprint: {fingerprint}",
            "Huella SHA-256 de la CA del Master: {fingerprint}"
        )
    );
    let names = identity.certificate_names.join(", ");
    println!(
        "{}",
        t!(
            "TLS certificate valid for: {names}",
            "Certificado TLS válido para: {names}"
        )
    );
    println!(
        "{}",
        t!(
            "Pairing TLS: {pairing_bind}",
            "Emparejamiento TLS: {pairing_bind}"
        )
    );
    println!(
        "{}",
        t!("Node mTLS:   {node_bind}", "Nodos mTLS:   {node_bind}")
    );
    println!(
        "{}",
        t!(
            "CA download: http://{ca_bind}/ca.pem",
            "Descarga de la CA: http://{ca_bind}/ca.pem"
        )
    );
    println!(
        "{}",
        t!(
            "Code pairing: {pairing_code_bind} (create a code with: fusion master pair)",
            "Emparejar con código: {pairing_code_bind} (crea un código con: fusion master pair)"
        )
    );
    // Kept while the Master runs and withdrawn when it stops. Being found
    // grants nothing: Workers still need a code or the CA they saved when
    // pairing.
    let announcement = match &mdns {
        None => {
            println!(
                "{}",
                t!(
                    "mDNS: disabled (--no-mdns); Workers must be given this Master's IP.",
                    "mDNS: desactivado (--no-mdns); hay que dar a los Workers la IP de este Master."
                )
            );
            None
        }
        Some(interfaces) => {
            // What is really bound (a configured port 0 means "any", and
            // [::] may have fallen back to 0.0.0.0).
            let node = node_listener.local_addr()?;
            let reachable_port = |listener: &TcpListener| -> Result<Option<u16>> {
                let address = listener.local_addr()?;
                Ok(serves_announced_addresses(address.ip(), node.ip()).then_some(address.port()))
            };
            match fusion_discovery::mdns::announce(&fusion_discovery::mdns::AnnounceOptions {
                ca_fingerprint: &fingerprint,
                node_port: node.port(),
                pairing_port: reachable_port(&pairing_code_listener)?,
                approval_port: reachable_port(&pairing_listener)?,
                interfaces,
                listen: node.ip(),
            }) {
                Ok(announcement) => {
                    let (instance, service) =
                        (&announcement.instance, fusion_discovery::mdns::SERVICE_TYPE);
                    let on = if interfaces.is_empty() {
                        t!("all interfaces", "todas las interfaces")
                    } else {
                        interfaces.join(", ")
                    };
                    println!(
                        "{}",
                        t!(
                            "mDNS: announcing {instance} ({service}) on {on}.",
                            "mDNS: anunciando {instance} ({service}) en {on}."
                        )
                    );
                    Some(announcement)
                }
                Err(error) => {
                    println!(
                        "{}",
                        t!(
                            "mDNS: not announced; Workers must be given this Master's IP.",
                            "mDNS: sin anunciar; hay que dar a los Workers la IP de este Master."
                        )
                    );
                    eprintln!(
                        "{}",
                        t!(
                            "WARNING: mDNS announcement failed ({error:#}). Check that UDP 5353 is allowed.",
                            "AVISO: falló el anuncio mDNS ({error:#}). Comprueba que se permite UDP 5353."
                        )
                    );
                    None
                }
            }
        }
    };
    println!(
        "{}",
        t!(
            "Approve requests with: fusion master pending / fusion master approve <node-id>",
            "Aprueba solicitudes con: fusion master pending / fusion master approve <id-del-nodo>"
        )
    );
    if let Some(listener) = &dashboard_listener {
        let address = listener.local_addr()?;
        println!(
            "{}",
            t!(
                "Dashboard: http://{address}/",
                "Dashboard: http://{address}/"
            )
        );
    }
    let shown = data_dir.display();
    println!(
        "{}",
        t!("Data directory: {shown}", "Carpeta de datos: {shown}")
    );

    let pair_tls = ServerTlsConfig::new().identity(tonic_identity(
        &identity.server_cert_pem,
        &identity.server_key_pem,
    ));
    let node_tls = ServerTlsConfig::new()
        .identity(tonic_identity(
            &identity.server_cert_pem,
            &identity.server_key_pem,
        ))
        .client_ca_root(tonic_ca_certificate(&identity.ca_pem));
    let pairing = PairingApi {
        data_dir: data_dir.clone(),
        limiter: Arc::new(RateLimiter::new(PAIRING_REQUEST_INTERVAL)),
    };
    let hub = Arc::new(build::UnitHub::default());
    let nodes = NodeApi {
        data_dir: data_dir.clone(),
        hub: Arc::clone(&hub),
        relay: Arc::default(),
    };
    relay::follow_runs(data_dir.clone(), Arc::clone(&nodes.relay));
    let workers = jobs::ConnectedWorkers::default();
    let channels = Arc::new(Mutex::new(Some(tokio::task::JoinSet::new())));
    let job_api = jobs::JobApi {
        data_dir: data_dir.clone(),
        workers: workers.clone(),
        hub: Arc::clone(&hub),
        channels: Arc::clone(&channels),
    };
    let build_api = build::BuildApi {
        data_dir: data_dir.clone(),
        workers: workers.clone(),
        hub: Arc::clone(&hub),
    };
    // One planner for the builds of this machine and of other nodes: it
    // owns the Workers' slots.
    let planner = placement::Planner::new(build_api.clone());
    let dashboard_server = {
        let setup = dashboard::Setup {
            fingerprint: fingerprint.clone(),
            ports,
            mdns: mdns.clone(),
            announcing: announcement.is_some(),
        };
        let shared = planner.shared_cache();
        let (data_dir, hub, builds) = (data_dir.clone(), Arc::clone(&hub), build_api.clone());
        async move {
            match dashboard_listener {
                Some(listener) => {
                    let page = dashboard::Dashboard::new(data_dir, hub, shared, setup)?;
                    let _ = page.builds.set(builds);
                    dashboard::serve(listener, Arc::new(page)).await
                }
                None => std::future::pending().await,
            }
        }
    };
    let remote_builds = build::remote_service(data_dir.clone(), Arc::clone(&planner));
    let build_server = build::serve(build_api, planner);
    let daily_backups = tokio::spawn(backup::run_daily(data_dir.clone()));
    tokio::spawn(jobs::expire_after_restart(data_dir.clone(), earlier_jobs));
    tokio::spawn(jobs::clean_files_hourly(data_dir.clone()));
    tokio::spawn(upkeep::run(
        data_dir.clone(),
        Arc::clone(&hub),
        workers.clone(),
    ));

    let pair_server = Server::builder()
        .tls_config(pair_tls)?
        .add_service(PairingServiceServer::new(pairing))
        .serve_with_incoming(TcpListenerStream::new(pairing_listener));
    let node_server = Server::builder()
        .tls_config(node_tls)?
        // Detect Workers that vanish without closing their job stream.
        .http2_keepalive_interval(Some(Duration::from_secs(5)))
        .http2_keepalive_timeout(Some(Duration::from_secs(10)))
        .add_service(
            NodeServiceServer::new(nodes).max_encoding_message_size(protocol::MAX_MESSAGE_BYTES),
        )
        .add_service(remote_builds)
        .add_service(
            JobServiceServer::new(job_api)
                .max_decoding_message_size(protocol::MAX_MESSAGE_BYTES)
                .max_encoding_message_size(protocol::MAX_MESSAGE_BYTES),
        )
        .serve_with_incoming(TcpListenerStream::new(node_listener));
    // No TLS: SPAKE2 authenticates the exchange (see code_pairing).
    let code_server = Server::builder()
        .timeout(code_pairing::SESSION_TIMEOUT)
        .add_service(CodePairingServiceServer::new(
            code_pairing::CodePairingApi::new(data_dir.clone(), identity.ca_pem.clone()),
        ))
        .serve_with_incoming(TcpListenerStream::new(pairing_code_listener));
    let ca_server = serve_ca(ca_listener, Arc::new(identity.ca_pem));
    // Its own task: its SQLite work hands its thread over (`blocking`).
    let dispatcher = tokio::spawn(jobs::run_dispatcher(
        data_dir.clone(),
        workers,
        Arc::clone(&hub),
    ));
    tokio::pin!(
        pair_server,
        node_server,
        code_server,
        ca_server,
        dispatcher,
        build_server,
        dashboard_server
    );

    let result = tokio::select! {
        result = &mut pair_server => result.with_context(|| fusion_i18n::t!("pairing service stopped", "el servicio de emparejamiento se paró")),
        result = &mut node_server => result.with_context(|| fusion_i18n::t!("node service stopped", "el servicio de nodos se paró")),
        result = &mut code_server => result.with_context(|| fusion_i18n::t!("code pairing service stopped", "el servicio de emparejamiento con código se paró")),
        result = &mut ca_server => result.with_context(|| fusion_i18n::t!("CA download service stopped", "el servicio de descarga de la CA se paró")),
        result = &mut dispatcher => result.map_err(anyhow::Error::from).and_then(|result| result).with_context(|| fusion_i18n::t!("job dispatcher stopped", "el repartidor de trabajos se paró")),
        result = &mut build_server => result.with_context(|| fusion_i18n::t!("compilation request service stopped", "el servicio de peticiones de compilación se paró")),
        result = &mut dashboard_server => result.context("dashboard stopped"),
        result = tokio::signal::ctrl_c() => {
            result.with_context(|| fusion_i18n::t!("waiting for shutdown signal", "esperando la señal de apagado"))?;
            println!("{}", t!("Stopping Fusion Master.", "Parando el Master de Fusion."));
            png_pixels::stop_all();
            Ok(())
        }
    };
    // Whatever still waits for a database that another program holds: the
    // queue is on disk, as if the power went off.
    std::thread::spawn(|| {
        std::thread::sleep(STOP_WITHIN);
        eprintln!(
            "{}",
            t!(
                "WARNING: the database is still busy; closing without waiting for it.",
                "AVISO: la base de datos sigue ocupada; se cierra sin esperarla."
            )
        );
        std::process::exit(1);
    });
    // Ended before the runtime: one coming back from the database to a
    // runtime that is closing panics.
    let open = channels.lock().expect("channels lock").take();
    if let Some(mut open) = open {
        open.shutdown().await;
    }
    daily_backups.abort();
    dispatcher.abort();
    if !dispatcher.is_finished() {
        let _ = (&mut dispatcher).await;
    }
    // Withdrawing waits for the goodbye packet: keep it off the async threads.
    if let Some(announcement) = announcement {
        let _ = tokio::task::spawn_blocking(move || announcement.withdraw()).await;
    }
    result
}

/// Binds a listening socket. The unspecified IPv6 address `[::]` (the
/// default) accepts IPv4 and IPv6, whatever `net.ipv6.bindv6only` says: a
/// direct cable without DHCP only has IPv6 link-local addresses. On a host
/// without IPv6 it falls back to `0.0.0.0`.
fn bind_listener(address: SocketAddr) -> Result<TcpListener> {
    if address.ip() == std::net::IpAddr::from(std::net::Ipv6Addr::UNSPECIFIED) {
        match dual_stack_listener(address) {
            Ok(listener) => return Ok(listener),
            Err(error) => {
                let fallback = SocketAddr::from(([0, 0, 0, 0], address.port()));
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "WARNING: cannot listen on IPv6 ({error}); using {fallback} (IPv4 only).",
                        "AVISO: no se puede escuchar en IPv6 ({error}); se usa {fallback} (solo IPv4)."
                    )
                );
                return std_listener(fallback);
            }
        }
    }
    std_listener(address)
}

fn dual_stack_listener(address: SocketAddr) -> std::io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_only_v6(false)?;
    socket.set_reuse_address(true)?;
    socket.bind(&address.into())?;
    socket.listen(1024)?;
    socket.set_nonblocking(true)?;
    TcpListener::from_std(socket.into())
}

fn std_listener(address: SocketAddr) -> Result<TcpListener> {
    let listener = std::net::TcpListener::bind(address)?;
    listener.set_nonblocking(true)?;
    Ok(TcpListener::from_std(listener)?)
}

/// Whether a service bound to `bind` can be reached at the addresses
/// announced for a node service bound to `node`.
fn serves_announced_addresses(bind: std::net::IpAddr, node: std::net::IpAddr) -> bool {
    if bind == node {
        return true;
    }
    match bind {
        // [::] (dual-stack) serves every address.
        std::net::IpAddr::V6(v6) if v6.is_unspecified() => true,
        // 0.0.0.0 serves every IPv4 address; enough when IPv4 is announced.
        std::net::IpAddr::V4(v4) if v4.is_unspecified() => node.is_ipv4(),
        _ => false,
    }
}

async fn serve_ca(listener: TcpListener, ca_pem: Arc<String>) -> Result<()> {
    loop {
        let (stream, _) = listener.accept().await?;
        let ca_pem = Arc::clone(&ca_pem);
        tokio::spawn(async move {
            if let Err(error) = handle_ca_request(stream, &ca_pem).await {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "CA endpoint request failed: {error}",
                        "Falló una petición al servicio de la CA: {error}"
                    )
                );
            }
        });
    }
}

async fn handle_ca_request(mut stream: TcpStream, ca_pem: &str) -> Result<()> {
    let mut request = [0_u8; 1024];
    let read = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut request))
        .await
        .with_context(|| {
            fusion_i18n::t!(
                "timed out waiting for CA request",
                "se acabó el tiempo esperando la petición de la CA"
            )
        })??;
    let is_ca_request = request[..read].starts_with(b"GET /ca.pem HTTP/1.");
    let (status, body) = if is_ca_request {
        ("200 OK", ca_pem)
    } else {
        ("404 Not Found", "Not found\n")
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    Ok(())
}

#[derive(Clone)]
struct PairingApi {
    data_dir: PathBuf,
    limiter: Arc<RateLimiter>,
}

#[tonic::async_trait]
impl PairingService for PairingApi {
    async fn request_pairing(
        &self,
        request: Request<PairingRequest>,
    ) -> Result<Response<PairingResponse>, Status> {
        let request = request.into_inner();
        if request.request_id.len() > 64
            || request.node_name.trim().is_empty()
            || request.node_name.len() > 128
            || request.certificate_signing_request_pem.len() > 16_384
        {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "invalid pairing request fields",
                "campos de la petición de emparejamiento no válidos"
            )));
        }
        validate_worker_csr(&request.certificate_signing_request_pem).map_err(|_| {
            Status::invalid_argument(fusion_i18n::t!(
                "invalid Worker certificate signing request",
                "petición de firma de certificado del Worker no válida"
            ))
        })?;
        uuid::Uuid::parse_str(&request.request_id).map_err(|_| {
            Status::invalid_argument(fusion_i18n::t!(
                "request_id must be a UUID",
                "request_id tiene que ser un UUID"
            ))
        })?;
        if !self.limiter.try_acquire_at(Instant::now()) {
            return Err(Status::resource_exhausted(
                "too many pairing requests; try again in a few seconds",
            ));
        }

        let connection = open_database(&self.data_dir)
            .map_err(|error| Status::internal(format!("opening pairing database: {error}")))?;
        let pending: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pairing_requests WHERE state = 1",
                [],
                |row| row.get(0),
            )
            .map_err(|error| Status::internal(format!("counting pairing requests: {error}")))?;
        if pending >= MAX_PENDING_PAIRING_REQUESTS {
            return Err(Status::resource_exhausted(format!(
                "the Master already has {pending} pending pairing requests; ask its operator \
                 to approve or reject them (fusion master pending)"
            )));
        }
        connection
            .execute(
                "INSERT INTO pairing_requests (node_id, node_name, csr_pem, state, certificate_pem) VALUES (?1, ?2, ?3, 1, '')",
                params![request.request_id, request.node_name, request.certificate_signing_request_pem],
            )
            .map_err(|error| match error {
                rusqlite::Error::SqliteFailure(code, _) if code.code == rusqlite::ErrorCode::ConstraintViolation => {
                    Status::already_exists(fusion_i18n::t!("pairing request already exists", "la petición de emparejamiento ya existe"))
                }
                other => Status::internal(format!("storing pairing request: {other}")),
            })?;

        Ok(Response::new(PairingResponse {
            request_id: request.request_id,
        }))
    }

    async fn get_pairing_status(
        &self,
        request: Request<PairingStatusRequest>,
    ) -> Result<Response<PairingStatusResponse>, Status> {
        let request_id = request.into_inner().request_id;
        let connection = open_database(&self.data_dir)
            .map_err(|error| Status::internal(format!("opening pairing database: {error}")))?;
        let result = connection
            .query_row(
                "SELECT state, certificate_pem FROM pairing_requests WHERE node_id = ?1",
                [request_id],
                |row| Ok((row.get::<_, i32>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|error| Status::internal(format!("reading pairing request: {error}")))?
            .ok_or_else(|| {
                Status::not_found(fusion_i18n::t!(
                    "pairing request not found",
                    "no se encontró la petición de emparejamiento"
                ))
            })?;
        let state = match result.0 {
            1 => PairingState::Pending,
            2 => PairingState::Approved,
            3 => PairingState::Rejected,
            _ => {
                return Err(Status::internal(fusion_i18n::t!(
                    "unknown pairing request state",
                    "estado desconocido de la petición de emparejamiento"
                )));
            }
        };
        Ok(Response::new(PairingStatusResponse {
            state: state as i32,
            certificate_pem: result.1,
            message: String::new(),
        }))
    }
}

#[derive(Clone)]
struct NodeApi {
    data_dir: PathBuf,
    hub: Arc<build::UnitHub>,
    relay: Arc<relay::Relay>,
}

#[tonic::async_trait]
impl NodeService for NodeApi {
    type GetToolchainStream =
        tokio_stream::wrappers::ReceiverStream<Result<fusion_proto::v1::ToolchainChunk, Status>>;

    /// A compiler package for a paired, registered Worker, in chunks.
    async fn get_toolchain(
        &self,
        request: Request<fusion_proto::v1::ToolchainRequest>,
    ) -> Result<Response<Self::GetToolchainStream>, Status> {
        let cert_node_id = peer_node_id(&request)?;
        {
            let connection = open_database(&self.data_dir)
                .map_err(|error| Status::internal(format!("opening node database: {error}")))?;
            reject_revoked(&connection, &cert_node_id)?;
            connection
                .query_row(
                    "SELECT 1 FROM nodes WHERE node_id = ?1",
                    [&cert_node_id],
                    |_| Ok(()),
                )
                .optional()
                .map_err(|error| Status::internal(format!("checking registered worker: {error}")))?
                .ok_or_else(|| {
                    Status::permission_denied(fusion_i18n::t!(
                        "worker is not registered",
                        "el Worker no está registrado"
                    ))
                })?;
        }
        let id = request.into_inner().toolchain_id;
        if !fusion_build::toolchain::is_package_id(&id) {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "invalid compiler package id",
                "id de paquete del compilador no válido"
            )));
        }
        let path = build::stored_package(&self.data_dir, &id).ok_or_else(|| {
            Status::not_found(fusion_i18n::t!(
                "unknown compiler package",
                "paquete del compilador desconocido"
            ))
        })?;
        let data = tokio::fs::read(&path).await.map_err(|_| {
            Status::not_found(fusion_i18n::t!(
                "unknown compiler package",
                "paquete del compilador desconocido"
            ))
        })?;
        let (sender, receiver) = tokio::sync::mpsc::channel(4);
        tokio::spawn(async move {
            for chunk in data.chunks(1 << 20) {
                let chunk = fusion_proto::v1::ToolchainChunk {
                    data: chunk.to_vec(),
                };
                if sender.send(Ok(chunk)).await.is_err() {
                    break;
                }
            }
        });
        Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
            receiver,
        )))
    }

    type PeerLinkStream =
        tokio_stream::wrappers::ReceiverStream<Result<fusion_proto::v1::PeerFrame, Status>>;

    /// Alfa 1b: this Worker's frames for the private networks of its runs.
    async fn peer_link(
        &self,
        request: Request<tonic::Streaming<fusion_proto::v1::PeerFrame>>,
    ) -> Result<Response<Self::PeerLinkStream>, Status> {
        let node_id = peer_node_id(&request)?;
        {
            let connection = open_database(&self.data_dir)
                .map_err(|error| Status::internal(format!("opening node database: {error}")))?;
            reject_revoked(&connection, &node_id)?;
            connection
                .query_row("SELECT 1 FROM nodes WHERE node_id = ?1", [&node_id], |_| {
                    Ok(())
                })
                .optional()
                .map_err(|error| Status::internal(format!("checking registered worker: {error}")))?
                .ok_or_else(|| {
                    Status::permission_denied(fusion_i18n::t!(
                        "worker is not registered",
                        "el Worker no está registrado"
                    ))
                })?;
        }
        let (link, frames) = self.relay.open(&node_id);
        let relay = Arc::clone(&self.relay);
        let mut sent = request.into_inner();
        tokio::spawn(async move {
            while let Ok(Some(frame)) = sent.message().await {
                relay.forward(&node_id, frame);
            }
            relay.close(&node_id, &link);
        });
        Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
            frames,
        )))
    }

    type GetArtifactStream =
        tokio_stream::wrappers::ReceiverStream<Result<fusion_proto::v1::ArtifactChunk, Status>>;

    /// An input file of a job dispatched to this Worker, from `offset`.
    async fn get_artifact(
        &self,
        request: Request<fusion_proto::v1::ArtifactRequest>,
    ) -> Result<Response<Self::GetArtifactStream>, Status> {
        use tokio::io::AsyncSeekExt;
        let node_id = peer_node_id(&request)?;
        let fusion_proto::v1::ArtifactRequest { sha256, offset } = request.into_inner();
        if !fusion_build::artifact::is_id(&sha256) {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "invalid artifact id",
                "id de archivo no válido"
            )));
        }
        {
            let connection = open_database(&self.data_dir)
                .map_err(|error| Status::internal(format!("opening node database: {error}")))?;
            reject_revoked(&connection, &node_id)?;
            // Only the files of its own active jobs.
            let allowed = connection
                .query_row(
                    &format!(
                        "SELECT EXISTS (SELECT 1 FROM jobs WHERE node_id = ?1
                         AND state IN {} AND inputs_json LIKE ?2)",
                        jobs::ACTIVE_STATES
                    ),
                    params![node_id, format!("%\"sha256\":\"{sha256}\"%")],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(|error| Status::internal(format!("checking the job: {error}")))?;
            if !allowed && !self.hub.is_offered(&node_id, &sha256) {
                return Err(Status::permission_denied(
                    "no active job of this Worker has that file",
                ));
            }
        }
        let path = jobs::artifact_store(&self.data_dir)
            .path(&sha256)
            .ok_or_else(|| {
                Status::not_found(fusion_i18n::t!(
                    "the file is not in the Master's store",
                    "el archivo no está en el almacén del Master"
                ))
            })?;
        let mut file = tokio::fs::File::open(&path).await.map_err(|_| {
            Status::not_found(fusion_i18n::t!(
                "the file is not in the Master's store",
                "el archivo no está en el almacén del Master"
            ))
        })?;
        let compressed_size = file
            .metadata()
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .len();
        if offset > compressed_size {
            return Err(Status::out_of_range(fusion_i18n::t!(
                "offset past the end of the file",
                "posición más allá del final del archivo"
            )));
        }
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|error| Status::internal(error.to_string()))?;
        let (sender, receiver) = tokio::sync::mpsc::channel(QUEUED_CHUNKS);
        let data_dir = self.data_dir.clone();
        tokio::spawn(async move {
            let mut first = true;
            let started = std::time::Instant::now();
            let mut sent = 0u64;
            loop {
                let mut data = vec![0u8; fusion_build::artifact::CHUNK_BYTES];
                let read = match file.read(&mut data).await {
                    Ok(read) => read,
                    Err(error) => {
                        let _ = sender.send(Err(Status::internal(error.to_string()))).await;
                        break;
                    }
                };
                // Always one message, so the size arrives even when empty.
                if read == 0 && !first {
                    break;
                }
                data.truncate(read);
                let chunk = fusion_proto::v1::ArtifactChunk {
                    data,
                    compressed_size: if first { compressed_size } else { 0 },
                };
                first = false;
                if sender.send(Ok(chunk)).await.is_err() || read == 0 {
                    break;
                }
                sent += read as u64;
            }
            // Phase 5: the speed to this Worker, from big files only (small
            // ones measure the round trip, not the link).
            if let Some(speed) = download_speed(sent, started.elapsed().as_secs_f64()) {
                if let Err(error) = record_download_speed(&data_dir, &node_id, speed) {
                    eprintln!(
                        "{}",
                        fusion_i18n::t!(
                            "Could not record the download speed of {node_id}: {error:#}",
                            "No se pudo guardar la velocidad de descarga de {node_id}: {error:#}"
                        )
                    );
                }
            }
        });
        Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
            receiver,
        )))
    }

    /// A result file of a job running on this Worker.
    async fn put_artifact(
        &self,
        request: Request<tonic::Streaming<fusion_proto::v1::ArtifactUpload>>,
    ) -> Result<Response<fusion_proto::v1::ArtifactStored>, Status> {
        let node_id = peer_node_id(&request)?;
        let mut stream = request.into_inner();
        let first = stream
            .message()
            .await?
            .ok_or_else(|| Status::invalid_argument("no file"))?;
        let sha256 = first.sha256.clone();
        if !fusion_build::artifact::is_id(&sha256) {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "invalid artifact id",
                "id de archivo no válido"
            )));
        }
        {
            let connection = open_database(&self.data_dir)
                .map_err(|error| Status::internal(format!("opening node database: {error}")))?;
            reject_revoked(&connection, &node_id)?;
            let active = connection
                .query_row(
                    &format!(
                        "SELECT EXISTS (SELECT 1 FROM jobs WHERE job_id = ?1 AND node_id = ?2
                         AND state IN {})",
                        jobs::ACTIVE_STATES
                    ),
                    params![first.job_id, node_id],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(|error| Status::internal(format!("checking the job: {error}")))?;
            if !active {
                return Err(Status::permission_denied(fusion_i18n::t!(
                    "that job is not running on this Worker",
                    "ese trabajo no está en marcha en este Worker"
                )));
            }
        }
        let store = jobs::artifact_store(&self.data_dir);
        tokio::fs::create_dir_all(store.dir())
            .await
            .map_err(|error| Status::internal(error.to_string()))?;
        let no_room =
            |error: anyhow::Error| Status::resource_exhausted(format!("on the Master: {error:#}"));
        fusion_build::artifact::ensure_room(store.dir(), 0).map_err(no_room)?;
        // Received apart, and only moved into the store once checked.
        let part = store
            .dir()
            .join(format!("upload-{}.part", uuid::Uuid::new_v4()));
        let mut file = tokio::fs::File::create(&part)
            .await
            .map_err(|error| Status::internal(error.to_string()))?;
        let mut received = 0u64;
        let mut data = first.data;
        let result: Result<(), Status> = async {
            loop {
                received += data.len() as u64;
                // Compressed data never grows much past the original.
                if received > fusion_build::artifact::MAX_FILE_BYTES + (64 << 20) {
                    return Err(Status::resource_exhausted(fusion_i18n::t!(
                        "result file too large",
                        "archivo de resultado demasiado grande"
                    )));
                }
                file.write_all(&data)
                    .await
                    .map_err(|error| Status::internal(error.to_string()))?;
                // Every 64 MiB: the owner's reserve is never used up.
                if received % (64 << 20) < data.len() as u64 {
                    fusion_build::artifact::ensure_room(store.dir(), 0).map_err(no_room)?;
                }
                match stream.message().await? {
                    Some(next) => data = next.data,
                    None => break,
                }
            }
            file.flush()
                .await
                .map_err(|error| Status::internal(error.to_string()))
        }
        .await;
        drop(file);
        if let Err(status) = result {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(status);
        }
        let checked = part.clone();
        let size = tokio::task::spawn_blocking(move || {
            store.add_compressed(&checked, &sha256, fusion_build::artifact::MAX_FILE_BYTES)
        })
        .await
        .map_err(|error| Status::internal(error.to_string()))?;
        match size {
            Ok(size) => Ok(Response::new(fusion_proto::v1::ArtifactStored { size })),
            Err(error) => {
                let _ = tokio::fs::remove_file(&part).await;
                Err(Status::invalid_argument(format!("{error:#}")))
            }
        }
    }

    async fn renew_certificate(
        &self,
        request: Request<RenewRequest>,
    ) -> Result<Response<RenewReply>, Status> {
        let node_id = peer_node_id(&request)?;
        let csr_pem = request.into_inner().csr_pem;
        blocking(|| {
            let connection = open_database(&self.data_dir)
                .map_err(|error| Status::internal(format!("opening node database: {error}")))?;
            reject_revoked(&connection, &node_id)?;
            // Only for one that was let in, and always with its own node_id:
            // what the request says of itself is not read.
            let node_name: String = connection
                .query_row(
                    "SELECT node_name FROM pairing_requests WHERE node_id = ?1 AND state = 2",
                    [&node_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| Status::internal(format!("checking worker pairing: {error}")))?
                .ok_or_else(|| {
                    Status::permission_denied(fusion_i18n::t!(
                        "worker has not been approved",
                        "el Worker no ha sido aprobado"
                    ))
                })?;
            let certificate_pem = sign_worker_csr(&self.data_dir, &node_id, &csr_pem)
                .map_err(|error| Status::invalid_argument(format!("{error:#}")))?;
            println!(
                "{}",
                t!(
                    "Renewed the certificate of {node_name} ({node_id}).",
                    "Renovado el certificado de {node_name} ({node_id})."
                )
            );
            Ok(Response::new(RenewReply { certificate_pem }))
        })
    }

    async fn register(
        &self,
        request: Request<NodeRegister>,
    ) -> Result<Response<NodeStatus>, Status> {
        let cert_node_id = peer_node_id(&request)?;
        let register = request.into_inner();
        if register.node_id != cert_node_id {
            return Err(Status::permission_denied(fusion_i18n::t!(
                "node_id does not match the client certificate",
                "node_id no corresponde al certificado del cliente"
            )));
        }
        // Not the text Masters from before the version negotiation used
        // ("invalid node name or unsupported protocol version"): Workers read
        // that one as "this Master is too old".
        if register.node_name.trim().is_empty() {
            return Err(Status::invalid_argument("invalid node name"));
        }

        blocking(|| {
            let connection = open_database(&self.data_dir)
                .map_err(|error| Status::internal(format!("opening node database: {error}")))?;
            // Authorization first: a revoked Worker is told it is revoked, whatever
            // its version.
            reject_revoked(&connection, &cert_node_id)?;
            let paired_name = connection
                .query_row(
                    "SELECT node_name FROM pairing_requests WHERE node_id = ?1 AND state = 2",
                    [&register.node_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(|error| Status::internal(format!("checking worker pairing: {error}")))?
                .ok_or_else(|| {
                    Status::permission_denied(fusion_i18n::t!(
                        "worker has not been approved",
                        "el Worker no ha sido aprobado"
                    ))
                })?;
            if paired_name != register.node_name {
                return Err(Status::permission_denied(fusion_i18n::t!(
                    "node name does not match the approved pairing request",
                    "el nombre del nodo no corresponde a la petición de emparejamiento aprobada"
                )));
            }

            let Some(worker_protocols) = protocol::worker_range(
                &register.protocol_version,
                register.min_protocol,
                register.max_protocol,
            ) else {
                return Err(Status::invalid_argument(format!(
                    "invalid protocol versions: {:?} ({}-{})",
                    register.protocol_version, register.min_protocol, register.max_protocol
                )));
            };
            let Some(negotiated) = protocol::negotiate(&worker_protocols, &protocol::supported())
            else {
                let mismatch = protocol::Mismatch {
                    worker: worker_protocols,
                    master: protocol::supported(),
                    worker_software: Some(register.software_version.clone()),
                    master_software: Some(protocol::SOFTWARE_VERSION.to_owned()),
                };
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "Refused {} ({}): {mismatch}",
                        "Rechazado {} ({}): {mismatch}",
                        register.node_name,
                        register.node_id
                    )
                );
                return Err(Status::failed_precondition(mismatch.to_string()));
            };
            let last_seen = now_unix_ms()
                .map_err(|error| Status::internal(format!("reading system clock: {error}")))?;
            connection
                .execute(
                    "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms, software_version) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(node_id) DO UPDATE SET node_name = excluded.node_name, protocol_version = excluded.protocol_version, last_seen_ms = excluded.last_seen_ms, software_version = excluded.software_version, busy = 0",
                    params![register.node_id, register.node_name, negotiated.to_string(), last_seen, register.software_version],
                )
                .map_err(|error| Status::internal(format!("registering worker: {error}")))?;

            self.hub.set_node(
                &register.node_id,
                negotiated,
                register.compile.clone(),
                register.jobs.clone(),
            );
            let mut status = node_status(register.node_id, register.node_name, last_seen);
            status.protocol = negotiated;
            Ok(Response::new(status))
        })
    }

    async fn heartbeat(
        &self,
        request: Request<HeartbeatRequest>,
    ) -> Result<Response<NodeStatus>, Status> {
        let cert_node_id = peer_node_id(&request)?;
        let heartbeat = request.into_inner();
        if heartbeat.node_id != cert_node_id {
            return Err(Status::permission_denied(fusion_i18n::t!(
                "node_id does not match the client certificate",
                "node_id no corresponde al certificado del cliente"
            )));
        }
        let (node_name, last_seen) = blocking(|| -> Result<(String, i64), Status> {
            let connection = open_database(&self.data_dir)
                .map_err(|error| Status::internal(format!("opening node database: {error}")))?;
            reject_revoked(&connection, &cert_node_id)?;
            let node_name = connection
                .query_row(
                    "SELECT node_name FROM nodes WHERE node_id = ?1",
                    [&heartbeat.node_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(|error| Status::internal(format!("checking registered worker: {error}")))?
                .ok_or_else(|| {
                    Status::permission_denied(fusion_i18n::t!(
                        "worker is not registered",
                        "el Worker no está registrado"
                    ))
                })?;
            let last_seen = now_unix_ms()
                .map_err(|error| Status::internal(format!("reading system clock: {error}")))?;
            connection
                .execute(
                    "UPDATE nodes SET last_seen_ms = ?2, paused = ?3, busy = ?4, on_battery = ?5 WHERE node_id = ?1",
                    params![
                        heartbeat.node_id,
                        last_seen,
                        heartbeat.paused,
                        heartbeat.busy,
                        heartbeat.on_battery
                    ],
                )
                .map_err(|error| Status::internal(format!("updating heartbeat: {error}")))?;
            Ok((node_name, last_seen))
        })?;
        // Aplicaciones: only when it changed or the connection is new.
        if let Some(apps) = heartbeat.apps {
            self.hub
                .set_apps(&cert_node_id, dashboard::checked_apps(apps));
        }
        if let Some(budget) = heartbeat.budget {
            self.hub.set_job_budget(
                &cert_node_id,
                budget.cpu_millicores,
                budget.memory_max_bytes,
            );
        }
        if let Some(bytes) = heartbeat.jobs_memory_headroom_bytes {
            self.hub.set_memory_headroom(&cert_node_id, bytes);
        }
        if heartbeat.unit_slots > 0 {
            self.hub.set_unit_slots(&cert_node_id, heartbeat.unit_slots);
        }
        // Phase 6: Workers from before (or without cgroups) say nothing.
        if heartbeat.fusion_memory_bytes.is_some() || heartbeat.fusion_cpu_millicores.is_some() {
            self.hub.set_fusion_usage(
                &cert_node_id,
                build::FusionUsage {
                    memory_bytes: heartbeat.fusion_memory_bytes,
                    cpu_millicores: heartbeat.fusion_cpu_millicores,
                    ms: last_seen,
                },
            );
        }
        Ok(Response::new(node_status(
            heartbeat.node_id,
            node_name,
            last_seen,
        )))
    }

    async fn update_resources(
        &self,
        request: Request<fusion_proto::v1::ResourceUpdate>,
    ) -> Result<Response<NodeStatus>, Status> {
        let cert_node_id = peer_node_id(&request)?;
        let capabilities = request.into_inner().capabilities.ok_or_else(|| {
            Status::invalid_argument(fusion_i18n::t!(
                "resource update is missing capabilities",
                "a la actualización de recursos le faltan las capacidades"
            ))
        })?;
        if capabilities.node_id != cert_node_id {
            return Err(Status::permission_denied(fusion_i18n::t!(
                "node_id does not match the client certificate",
                "node_id no corresponde al certificado del cliente"
            )));
        }
        validate_capabilities(&capabilities)?;
        blocking(|| {
            let connection = open_database(&self.data_dir)
                .map_err(|error| Status::internal(format!("opening node database: {error}")))?;
            reject_revoked(&connection, &cert_node_id)?;
            let node_name = connection
                .query_row(
                    "SELECT node_name FROM nodes WHERE node_id = ?1",
                    [&capabilities.node_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(|error| Status::internal(format!("checking registered worker: {error}")))?
                .ok_or_else(|| {
                    Status::permission_denied(fusion_i18n::t!(
                        "worker is not registered",
                        "el Worker no está registrado"
                    ))
                })?;

            let received_at = now_unix_ms()
                .map_err(|error| Status::internal(format!("reading system clock: {error}")))?;
            let node_id = capabilities.node_id.clone();
            let snapshot = snapshot_from_proto(capabilities).map_err(|error| {
                Status::invalid_argument(format!("invalid capabilities: {error}"))
            })?;
            let serialized = serde_json::to_string(&snapshot).map_err(|error| {
                Status::internal(format!("serializing node capabilities: {error}"))
            })?;
            connection
                .execute(
                    "UPDATE nodes SET capabilities_json = ?2, capabilities_updated_ms = ?3, last_seen_ms = ?3 WHERE node_id = ?1",
                    params![node_id, serialized, received_at],
                )
                .map_err(|error| Status::internal(format!("storing node capabilities: {error}")))?;

            Ok(Response::new(node_status(node_id, node_name, received_at)))
        })
    }
}

fn validate_capabilities(capabilities: &fusion_proto::v1::NodeCapabilities) -> Result<(), Status> {
    let Some(cpu) = capabilities.cpu.as_ref() else {
        return Err(Status::invalid_argument(fusion_i18n::t!(
            "CPU capabilities are required",
            "hacen falta las capacidades de CPU"
        )));
    };
    let Some(memory) = capabilities.memory.as_ref() else {
        return Err(Status::invalid_argument(fusion_i18n::t!(
            "memory capabilities are required",
            "hacen falta las capacidades de memoria"
        )));
    };
    if capabilities.observed_unix_ms <= 0
        || cpu.vendor.len() > 256
        || cpu.model.len() > 512
        || cpu.architecture.len() > 64
        || cpu.architecture.is_empty()
        || cpu.logical_threads == 0
        || cpu.logical_threads > 4096
        || cpu
            .physical_cores
            .is_some_and(|cores| cores == 0 || cores > 4096)
        || memory.total_bytes == 0
        || memory.used_bytes > memory.total_bytes
        || memory.available_bytes > memory.total_bytes
        || memory.free_bytes > memory.total_bytes
        || memory.used_bytes != memory.total_bytes.saturating_sub(memory.available_bytes)
        || memory.free_bytes > memory.available_bytes
        || capabilities.network_interfaces.len() > 64
        || capabilities
            .primary_local_ip
            .as_ref()
            .is_some_and(|address| address.len() > 128)
    {
        return Err(Status::invalid_argument(fusion_i18n::t!(
            "invalid hardware capability fields",
            "campos de capacidades de hardware no válidos"
        )));
    }
    if let Some(value) = cpu.utilization_percent {
        if !value.is_finite() || !(0.0..=100.0).contains(&value) {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "CPU utilization must be between 0 and 100",
                "el uso de CPU tiene que estar entre 0 y 100"
            )));
        }
    }
    if let Some(value) = cpu.temperature_celsius {
        if !value.is_finite() || !(-20.0..=150.0).contains(&value) {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "CPU temperature is outside supported range",
                "la temperatura de la CPU está fuera del rango admitido"
            )));
        }
    }
    for load in [cpu.load_average_1, cpu.load_average_5, cpu.load_average_15]
        .into_iter()
        .flatten()
    {
        if !load.is_finite() || load < 0.0 {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "CPU load averages must be non-negative",
                "las cargas medias de CPU no pueden ser negativas"
            )));
        }
    }
    if let Some(value) = capabilities.master_latency_ms {
        if !value.is_finite() || value < 0.0 {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "master latency must be non-negative",
                "la latencia al Master no puede ser negativa"
            )));
        }
    }
    for interface in &capabilities.network_interfaces {
        if interface.name.is_empty()
            || interface.name.len() > 64
            || interface.addresses.len() > 32
            || interface
                .addresses
                .iter()
                .any(|address| address.len() > 128)
        {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "invalid network interface fields",
                "campos de interfaz de red no válidos"
            )));
        }
        if fusion_proto::v1::ConnectionType::try_from(interface.connection_type).is_err() {
            return Err(Status::invalid_argument(fusion_i18n::t!(
                "unknown network interface connection type",
                "tipo de conexión de interfaz de red desconocido"
            )));
        }
    }
    Ok(())
}

fn snapshot_from_proto(
    capabilities: fusion_proto::v1::NodeCapabilities,
) -> anyhow::Result<HardwareSnapshot> {
    let cpu = capabilities.cpu.with_context(|| {
        fusion_i18n::t!(
            "CPU capabilities are required",
            "hacen falta las capacidades de CPU"
        )
    })?;
    let memory = capabilities.memory.with_context(|| {
        fusion_i18n::t!(
            "memory capabilities are required",
            "hacen falta las capacidades de memoria"
        )
    })?;
    Ok(HardwareSnapshot {
        observed_unix_ms: capabilities.observed_unix_ms,
        cpu: CpuCapabilities {
            vendor: cpu.vendor,
            model: cpu.model,
            architecture: cpu.architecture,
            physical_cores: cpu.physical_cores,
            logical_threads: cpu.logical_threads,
            max_frequency_mhz: cpu.max_frequency_mhz,
            utilization_percent: cpu.utilization_percent,
            temperature_celsius: cpu.temperature_celsius,
            load_average_1: cpu.load_average_1,
            load_average_5: cpu.load_average_5,
            load_average_15: cpu.load_average_15,
            level: cpu.level,
        },
        memory: MemoryCapabilities {
            total_bytes: memory.total_bytes,
            used_bytes: memory.used_bytes,
            available_bytes: memory.available_bytes,
            free_bytes: memory.free_bytes,
        },
        network_interfaces: capabilities
            .network_interfaces
            .into_iter()
            .map(|interface| NetworkInterface {
                name: interface.name,
                addresses: interface.addresses,
                connection_type: match fusion_proto::v1::ConnectionType::try_from(
                    interface.connection_type,
                )
                .unwrap_or(fusion_proto::v1::ConnectionType::Unspecified)
                {
                    fusion_proto::v1::ConnectionType::Ethernet => ConnectionType::Ethernet,
                    fusion_proto::v1::ConnectionType::Wifi => ConnectionType::Wifi,
                    fusion_proto::v1::ConnectionType::Loopback => ConnectionType::Loopback,
                    _ => ConnectionType::Other,
                },
                speed_mbps: interface.speed_mbps,
                is_up: interface.is_up,
            })
            .collect(),
        primary_local_ip: capabilities.primary_local_ip,
        master_latency_ms: capabilities.master_latency_ms,
        gpus: capabilities
            .gpus
            .into_iter()
            .map(|gpu| fusion_discovery::Gpu {
                vendor: gpu.vendor,
                name: gpu.name,
                driver: gpu.driver,
                memory_bytes: gpu.memory_bytes,
            })
            .collect(),
    })
}

pub(crate) fn peer_node_id<T>(request: &Request<T>) -> Result<String, Status> {
    let certificates = request.peer_certs().ok_or_else(|| {
        Status::unauthenticated(fusion_i18n::t!(
            "client certificate is required",
            "hace falta el certificado del cliente"
        ))
    })?;
    let certificate = certificates.first().ok_or_else(|| {
        Status::unauthenticated(fusion_i18n::t!(
            "client certificate is missing",
            "falta el certificado del cliente"
        ))
    })?;
    let (_, certificate) = parse_x509_certificate(certificate.as_ref()).map_err(|_| {
        Status::unauthenticated(fusion_i18n::t!(
            "invalid client certificate",
            "certificado del cliente no válido"
        ))
    })?;
    certificate
        .subject()
        .iter_common_name()
        .next()
        .and_then(|name| name.as_str().ok())
        .map(str::to_owned)
        .ok_or_else(|| Status::unauthenticated("client certificate has no node identity"))
}

fn node_status(node_id: String, node_name: String, last_seen: i64) -> NodeStatus {
    NodeStatus {
        node_id,
        node_name,
        last_seen_unix_ms: last_seen,
        online: true,
        // Only the answer to Register carries the negotiated version.
        protocol: 0,
        software_version: protocol::SOFTWARE_VERSION.to_owned(),
    }
}

/// Bumped with every change to the database schema: before a database
/// of an older version changes, a copy of it is made (S1).
/// 2: the job columns of Phase 5 (placement, priority, retries) and the node
/// columns `drained` and `paused`.
/// 3: the job columns `inputs_json` and `outputs_json` (Alfa 1a), the
/// batch and type-version columns, `preempted` (Phase 5d without cgroups)
/// and the node column `download_bps` (Phase 5).
/// 4: the job columns `run_id` and `net_address` (Alfa 1b).
/// 5: the tables `results` and `executions` and the job columns
/// `result_key` and `result_program` (Predictive Compute 1a).
/// 6: the job column `useful_until_ms` (Predictive Compute 1b).
/// 7: the job column `result_comparator` (FCC).
/// 8: the job column `batch_pieces` (how many pieces its batch has).
/// 9: the job columns `attempt_id` (which sending of it is the current one)
/// and `req_sheet` (Phase 7b: the data sheet its batch uses), and the table
/// `sheets` (Phase 7c: those that batches were split with).
/// 10: the node column `wrong_objects` (left out of compiling).
const SCHEMA_VERSION: i64 = 10;

fn schema_version(connection: &Connection) -> Result<i64> {
    Ok(connection.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

/// Copies a database with data before its schema changes: checked
/// (integrity and the rows of every table), synced, and only then named as
/// a copy. Refused without room for the copy and the migration's journal.
fn backup_before_migration(connection: &Connection, data_dir: &Path, version: i64) -> Result<()> {
    let has_data: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'nodes')",
        [],
        |row| row.get(0),
    )?;
    if !has_data {
        return Ok(());
    }
    let size: u64 = ["fusion.sqlite3", "fusion.sqlite3-wal"]
        .iter()
        .filter_map(|name| std::fs::metadata(data_dir.join(name)).ok())
        .map(|metadata| metadata.len())
        .sum();
    fusion_build::artifact::ensure_room(
        &backup::backups_dir(data_dir),
        size.saturating_mul(2).saturating_add(64 << 20),
    )
    .with_context(|| {
        t!(
            "no room to copy the database before changing its schema: nothing was changed",
            "no hay sitio para copiar la base de datos antes de cambiar su esquema: no se ha cambiado nada"
        )
    })?;
    let copy = backup::make(data_dir, &format!("before-schema-{SCHEMA_VERSION}-"))
        .and_then(|copy| backup::same_rows(connection, &copy).map(|()| copy))
        .with_context(|| {
            t!(
                "copying the database before changing its schema",
                "copiando la base de datos antes de cambiar su esquema"
            )
        })?;
    eprintln!(
        "{}",
        t!(
            "The database schema changes (version {version} to {SCHEMA_VERSION}); a copy \
             was made first: {}",
            "El esquema de la base de datos cambia (versión {version} a {SCHEMA_VERSION}); \
             antes se hizo una copia: {}",
            copy.display()
        )
    );
    Ok(())
}

/// The smallest file sent to a Worker whose transfer measures its speed.
const MEASURED_DOWNLOAD_BYTES: u64 = 16 << 20;

/// Chunks of a file waiting to go out: queued at once, before the Worker
/// has them.
const QUEUED_CHUNKS: usize = 4;

/// The speed to a Worker from `sent` bytes queued in `seconds`. The last
/// chunks were only queued, not received, when the time stopped: they do
/// not count. `None` for a file too small to tell.
// shortcut: HTTP/2's own window is not discounted either; it is small next
// to 16 MiB.
fn download_speed(sent: u64, seconds: f64) -> Option<f64> {
    let queued = (QUEUED_CHUNKS * fusion_build::artifact::CHUNK_BYTES) as u64;
    (sent >= MEASURED_DOWNLOAD_BYTES).then(|| (sent - queued) as f64 / seconds.max(0.001))
}

/// Smooths each new measure with the last one (a busy moment counts half).
fn record_download_speed(data_dir: &Path, node_id: &str, speed: f64) -> Result<()> {
    open_database(data_dir)?.execute(
        "UPDATE nodes SET download_bps = CASE WHEN download_bps IS NULL THEN ?2
                                             ELSE (download_bps + ?2) / 2 END
         WHERE node_id = ?1",
        params![node_id, speed],
    )?;
    Ok(())
}

/// Held while a Master runs with this data directory.
const INSTANCE_LOCK: &str = "master.lock";

fn open_instance_lock(data_dir: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(data_dir.join(INSTANCE_LOCK))
}

/// Takes the data directory for this Master, or says another one has it
/// (two Masters on one database and CA would undo each other's work).
fn hold_instance_lock(data_dir: &Path) -> Result<nix::fcntl::Flock<fs::File>> {
    fs::create_dir_all(data_dir).with_context(|| format!("creating {}", data_dir.display()))?;
    let file = open_instance_lock(data_dir)
        .with_context(|| format!("opening {}", data_dir.join(INSTANCE_LOCK).display()))?;
    nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusiveNonblock).map_err(|_| {
        anyhow::anyhow!(fusion_i18n::t!(
            "another Fusion Master is running with {}: stop it first",
            "ya hay otro Master de Fusion en marcha con {}: páralo primero",
            data_dir.display()
        ))
    })
}

/// Whether a Master runs with this data directory now.
pub(crate) fn master_running(data_dir: &Path) -> bool {
    if !data_dir.join(INSTANCE_LOCK).exists() {
        return false;
    }
    let Ok(file) = open_instance_lock(data_dir) else {
        return false;
    };
    nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusiveNonblock).is_err()
}

/// Brings the database to [`SCHEMA_VERSION`]; only `master start` calls it,
/// holding the instance lock (one Master per data directory). A database
/// of a newer schema is refused before anything changes. Otherwise: copy
/// first (checked and synced), then every step and the new version in one
/// exclusive transaction, so a cut leaves the database as it was.
fn initialize_database(data_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    // Else it would start with an empty database, and no word about it.
    if !backup::database_path(data_dir).exists() && data_dir.join(backup::RESTORING).exists() {
        bail!(t!(
            "a restore was cut short and {} has no database: run fusion master restore again (what it replaced is there as fusion.sqlite3.before-restore-…)",
            "una restauración se cortó a medias y {} no tiene base de datos: repite fusion master restore (lo que había está ahí como fusion.sqlite3.before-restore-…)",
            data_dir.display()
        ));
    }
    let mut connection = Connection::open(data_dir.join("fusion.sqlite3"))?;
    connection.busy_timeout(BUSY)?;
    let version = schema_version(&connection)?;
    if version > SCHEMA_VERSION {
        bail!(t!(
            "the database in {} has schema {version}, newer than this Master ({SCHEMA_VERSION}): nothing was changed. Use the newer Fusion, or restore a copy from before (fusion master restore, see {})",
            "la base de datos de {} tiene el esquema {version}, más nuevo que el de este Master ({SCHEMA_VERSION}): no se ha cambiado nada. Usa el Fusion más nuevo o restaura una copia de antes (fusion master restore, mira {})",
            data_dir.display(),
            backup::backups_dir(data_dir).display()
        ));
    }
    // Before this Master makes any copy (this one, the daily one).
    backup::remove_stale_partials(data_dir);
    if version < SCHEMA_VERSION {
        backup_before_migration(&connection, data_dir, version)?;
    }
    // After the copy, outside the transaction: SQLite does not change the
    // journal mode inside one.
    connection.pragma_update(None, "journal_mode", "WAL")?;
    if version == SCHEMA_VERSION {
        return Ok(());
    }
    let migration =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Exclusive)?;
    if schema_version(&migration)? != version {
        bail!(t!(
            "the database changed while it was being updated: start the Master again",
            "la base de datos cambió mientras se ponía al día: arranca otra vez el Master"
        ));
    }
    migration.execute_batch(
        "CREATE TABLE IF NOT EXISTS pairing_requests (
             node_id TEXT PRIMARY KEY NOT NULL,
             node_name TEXT NOT NULL,
             csr_pem TEXT NOT NULL,
             state INTEGER NOT NULL CHECK (state IN (1, 2, 3)),
             certificate_pem TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS nodes (
             node_id TEXT PRIMARY KEY NOT NULL,
             node_name TEXT NOT NULL,
             protocol_version TEXT NOT NULL,
             last_seen_ms INTEGER NOT NULL,
             capabilities_json TEXT,
             capabilities_updated_ms INTEGER
         );
         CREATE TABLE IF NOT EXISTS revoked_nodes (
             node_id TEXT PRIMARY KEY NOT NULL,
             node_name TEXT NOT NULL,
             revoked_ms INTEGER NOT NULL
         );",
    )?;
    ensure_node_capability_columns(&migration)?;
    jobs::ensure_schema(&migration)?;
    build::ensure_schema(&migration)?;
    code_pairing::ensure_schema(&migration)?;
    dashboard::admin::ensure_schema(&migration)?;
    dashboard::ensure_apps_schema(&migration)?;
    if version < 8 {
        batch::size_old_batches(&migration)?;
    }
    migration.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    migration.commit()?;
    Ok(())
}

/// Runs SQLite work from async code. A write waits up to [`BUSY`] for its
/// turn; on an async thread that stops every task of that thread, the
/// network ones included, for as long (measured: a 35 s lock froze the
/// dashboard and cut every Worker's connection). Outside a multi-thread
/// runtime (tests) it just runs.
pub(crate) fn blocking<T>(work: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current().map(|handle| handle.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(work),
        _ => work(),
    }
}

/// How long the Master may take to stop: less than the 30 s of its unit.
const STOP_WITHIN: Duration = Duration::from_secs(20);

/// How long a write waits its turn. Each one is brief, but on a computer
/// that is writing hard to its disk even a brief one can take seconds.
const BUSY: Duration = Duration::from_secs(30);

/// Opens the database of a Master's data directory for clients and for the
/// running Master. Never creates it nor changes its schema: only
/// `master start` does (`initialize_database`), so a client can never
/// migrate a database under a running Master of another version.
fn open_database(data_dir: &Path) -> Result<Connection> {
    let path = data_dir.join("fusion.sqlite3");
    if !path.is_file() {
        bail!(t!(
            "there is no Fusion database in {}: start the Master there first (fusion master start)",
            "no hay ninguna base de datos de Fusion en {}: arranca primero el Master allí (fusion master start)",
            data_dir.display()
        ));
    }
    let connection = Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
            | rusqlite::OpenFlags::SQLITE_OPEN_URI
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("opening database in {}", data_dir.display()))?;
    connection.busy_timeout(BUSY)?;
    let version = schema_version(&connection)?;
    if version < SCHEMA_VERSION {
        bail!(t!(
            "the database in {} has schema {version} and this program uses {SCHEMA_VERSION}: start this version's Master (fusion master start) to update it",
            "la base de datos de {} tiene el esquema {version} y este programa usa el {SCHEMA_VERSION}: arranca el Master de esta versión (fusion master start) para ponerla al día",
            data_dir.display()
        ));
    }
    if version > SCHEMA_VERSION {
        bail!(t!(
            "the database in {} has schema {version}, newer than this program ({SCHEMA_VERSION}): update this program",
            "la base de datos de {} tiene el esquema {version}, más nuevo que el de este programa ({SCHEMA_VERSION}): actualiza este programa",
            data_dir.display()
        ));
    }
    Ok(connection)
}

fn ensure_node_capability_columns(connection: &Connection) -> Result<()> {
    let mut statement = connection.prepare("PRAGMA table_info(nodes)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    if !columns.iter().any(|column| column == "capabilities_json") {
        connection.execute("ALTER TABLE nodes ADD COLUMN capabilities_json TEXT", [])?;
    }
    if !columns
        .iter()
        .any(|column| column == "capabilities_updated_ms")
    {
        connection.execute(
            "ALTER TABLE nodes ADD COLUMN capabilities_updated_ms INTEGER",
            [],
        )?;
    }
    // Phase 6: the Fusion version the Worker said when it registered.
    if !columns.iter().any(|column| column == "software_version") {
        connection.execute("ALTER TABLE nodes ADD COLUMN software_version TEXT", [])?;
    }
    // Phase 5c: drained by the Master (`fusion nodes drain`) and paused by
    // its owner (`fusion worker pause`, told in each heartbeat).
    // Aplicaciones (C): an application its owner marked is open.
    // Predictive Compute: on battery, nothing is computed ahead there.
    // It returned a wrong object: compiles nothing until its owner says so.
    for column in ["drained", "paused", "busy", "wrong_objects", "on_battery"] {
        if !columns.iter().any(|existing| existing == column) {
            connection.execute(
                &format!("ALTER TABLE nodes ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"),
                [],
            )?;
        }
    }
    // Phase 5: how fast the job files the Master sent reached it (bytes
    // per second, smoothed; NULL: not measured).
    if !columns.iter().any(|column| column == "download_bps") {
        connection.execute("ALTER TABLE nodes ADD COLUMN download_bps REAL", [])?;
    }
    Ok(())
}

/// Drains a node or lets it work again: its ID, its name and the jobs it
/// still runs.
pub(crate) fn drain_node(
    data_dir: &Path,
    node: &str,
    drained: bool,
) -> Result<(String, String, i64)> {
    let connection = open_database(data_dir)?;
    let (node_id, node_name) = jobs::resolve_node(&connection, node)?;
    connection.execute(
        "UPDATE nodes SET drained = ?2 WHERE node_id = ?1",
        params![node_id, drained],
    )?;
    let running: i64 = connection.query_row(
        &format!(
            "SELECT COUNT(*) FROM jobs WHERE node_id = ?1 AND state IN {}",
            jobs::ACTIVE_STATES
        ),
        [&node_id],
        |row| row.get(0),
    )?;
    Ok((node_id, node_name, running))
}

/// Leaves a node out of compiling (it returned a wrong object) or lets it
/// back. Returns whether that changed anything.
pub(crate) fn set_wrong_objects(
    connection: &Connection,
    node_id: &str,
    wrong: bool,
) -> Result<bool> {
    let changed = connection.execute(
        "UPDATE nodes SET wrong_objects = ?2 WHERE node_id = ?1 AND wrong_objects != ?2",
        params![node_id, wrong],
    )?;
    Ok(changed > 0)
}

/// `fusion nodes allow-compile`: lets a node left out compile again.
pub fn allow_compile(data_dir: &Path, node: &str) -> Result<()> {
    let connection = open_database(data_dir)?;
    let (node_id, node_name) = jobs::resolve_node(&connection, node)?;
    if set_wrong_objects(&connection, &node_id, false)? {
        println!(
            "{}",
            t!(
                "{node_name} ({node_id}) gets compilation units again within a second.",
                "{node_name} ({node_id}) vuelve a recibir unidades de compilación en un segundo."
            )
        );
    } else {
        println!(
            "{}",
            t!(
                "{node_name} ({node_id}) was not left out of compiling.",
                "{node_name} ({node_id}) no estaba apartado de compilar."
            )
        );
    }
    Ok(())
}

/// Phase 5c: why a node takes no new jobs or units, if it does not.
/// Aplicaciones (C): `busy` never says which application.
pub(crate) fn hold_reason(drained: bool, paused: bool, busy: bool) -> Option<String> {
    match (drained, paused, busy) {
        (true, _, _) => Some(fusion_i18n::t!(
            "drained (fusion nodes undrain to use it again)",
            "drenado (fusion nodes undrain para volver a usarlo)"
        )),
        (false, true, _) => Some(fusion_i18n::t!(
            "paused by its owner or while its programs use the CPU",
            "pausado por su dueño o mientras sus programas usan la CPU"
        )),
        (false, false, true) => Some(fusion_i18n::t!(
            "busy: its owner is using it",
            "ocupado por su dueño"
        )),
        (false, false, false) => None,
    }
}

/// Phase 5c (D3): stops sending new jobs and units to a node, which
/// finishes what it has; or lets it take them again.
pub fn set_drained(data_dir: &Path, node: &str, drained: bool) -> Result<()> {
    let (node_id, node_name, running) = drain_node(data_dir, node, drained)?;
    if drained {
        println!(
            "{}",
            t!(
                "{node_name} ({node_id}) is drained: within a second it takes no new jobs or compilation units, and it finishes the {running} job(s) it has.",
                "{node_name} ({node_id}) drenado: en un segundo deja de recibir trabajos y unidades de compilación, y termina los {running} trabajo(s) que tiene."
            )
        );
        println!(
            "{}",
            t!(
                "`fusion nodes list` says when it has none left. Undo with `fusion nodes undrain {node_name}`.",
                "`fusion nodes list` dice cuándo ya no le quedan. Para deshacerlo: `fusion nodes undrain {node_name}`."
            )
        );
    } else {
        println!(
            "{}",
            t!(
                "{node_name} ({node_id}) takes jobs and compilation units again within a second.",
                "{node_name} ({node_id}) vuelve a recibir trabajos y unidades de compilación en un segundo."
            )
        );
    }
    Ok(())
}

pub(crate) fn now_unix_ms() -> Result<i64> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .with_context(|| {
            fusion_i18n::t!(
                "system clock is before the Unix epoch",
                "el reloj del sistema está antes de la época Unix"
            )
        })?;
    duration.as_millis().try_into().with_context(|| {
        fusion_i18n::t!(
            "system clock timestamp exceeds supported range",
            "la hora del sistema se sale del rango admitido"
        )
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_download_speed_leaves_out_what_was_only_queued() {
        const MIB: u64 = 1 << 20;
        // 4-8 MiB fit in the queue at once: they measure nothing.
        assert_eq!(super::download_speed(8 * MIB, 0.001), None);
        // 64 MiB in 2 s: the last 4 MiB were still on their way.
        assert_eq!(
            super::download_speed(64 * MIB, 2.0),
            Some((30 * MIB) as f64)
        );
    }

    use super::*;

    #[test]
    fn one_master_per_data_directory() -> Result<()> {
        let directory = tempfile::tempdir()?;
        assert!(!master_running(directory.path()));
        let held = hold_instance_lock(directory.path())?;
        assert!(master_running(directory.path()));
        let second = hold_instance_lock(directory.path()).expect_err("second Master");
        assert!(second.to_string().contains("stop it first"), "{second}");
        drop(held);
        assert!(!master_running(directory.path()));
        hold_instance_lock(directory.path())?;
        Ok(())
    }

    #[test]
    fn a_migration_that_fails_halfway_changes_nothing() -> Result<()> {
        let directory = tempfile::tempdir()?;
        initialize_database(directory.path())?;
        let has_column = |connection: &Connection| -> Result<bool> {
            Ok(connection
                .prepare("PRAGMA table_info(jobs)")?
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .iter()
                .any(|column| column == "result_comparator"))
        };
        // A database of before `result_comparator` whose last step fails:
        // a view holds the name of an index the migration creates late.
        let connection = Connection::open(directory.path().join("fusion.sqlite3"))?;
        connection.execute_batch(
            "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                 VALUES ('a', 'a', '8', 0);
             ALTER TABLE jobs DROP COLUMN result_comparator;
             DROP INDEX jobs_queued;
             CREATE VIEW jobs_queued AS SELECT 1;
             PRAGMA user_version = 6;",
        )?;
        drop(connection);
        initialize_database(directory.path()).expect_err("the last step fails");
        let connection = Connection::open(directory.path().join("fusion.sqlite3"))?;
        let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        assert_eq!(version, 6, "the version did not move");
        assert!(!has_column(&connection)?, "nor did the earlier steps stay");
        // Once the cause is gone, the next start finishes it.
        connection.execute_batch("DROP VIEW jobs_queued;")?;
        drop(connection);
        initialize_database(directory.path())?;
        assert!(has_column(&open_database(directory.path())?)?);
        Ok(())
    }

    #[test]
    fn existing_phase_one_database_gains_capability_columns() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let database_path = directory.path().join("fusion.sqlite3");
        let connection = Connection::open(&database_path)?;
        connection.execute_batch(
            "CREATE TABLE nodes (
                node_id TEXT PRIMARY KEY NOT NULL,
                node_name TEXT NOT NULL,
                protocol_version TEXT NOT NULL,
                last_seen_ms INTEGER NOT NULL
            );
            INSERT INTO nodes VALUES ('worker-1', 'legacy-worker', '2', 1234);",
        )?;
        drop(connection);

        initialize_database(directory.path())?;
        let connection = open_database(directory.path())?;
        let (name, capabilities): (String, Option<String>) = connection.query_row(
            "SELECT node_name, capabilities_json FROM nodes WHERE node_id = 'worker-1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(name, "legacy-worker");
        assert_eq!(capabilities, None);
        Ok(())
    }

    #[test]
    fn resource_updates_require_cpu_and_memory_capabilities() {
        let empty = fusion_proto::v1::NodeCapabilities::default();
        assert!(validate_capabilities(&empty).is_err());
    }

    #[test]
    fn pairing_requests_are_rate_limited() {
        let limiter = RateLimiter::new(Duration::from_secs(1));
        let start = Instant::now();
        assert!(limiter.try_acquire_at(start));
        assert!(!limiter.try_acquire_at(start + Duration::from_millis(500)));
        assert!(limiter.try_acquire_at(start + Duration::from_millis(1000)));
        assert!(!limiter.try_acquire_at(start + Duration::from_millis(1999)));
    }

    #[test]
    fn revoking_refuses_the_node_and_cancels_its_jobs() -> Result<()> {
        let directory = tempfile::tempdir()?;
        initialize_database(directory.path())?;
        let connection = open_database(directory.path())?;
        connection.execute(
            "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
             VALUES ('node-a', 'worker-a', '2', 0), ('node-b', 'worker-b', '2', 0)",
            [],
        )?;
        let submit = |node: &str| {
            jobs::submit_job(
                directory.path(),
                jobs::SubmitOptions {
                    files: Vec::new(),
                    type_version: None,
                    network: None,
                    useful_for_secs: None,
                    not_before_ms: None,
                    node: Some(node.to_owned()),
                    job_type: "echo".to_owned(),
                    args: Vec::new(),
                    timeout_secs: Some(60),
                    retries: 3,
                    retry_on: Vec::new(),
                    priority: 0,
                    memory_max_bytes: None,
                    cpu_millicores: None,
                    auto_memory: false,
                    auto_cpu: false,
                    pids_max: None,
                    min_cpus: None,
                    min_memory_bytes: None,
                    architectures: Vec::new(),
                },
            )
        };
        let queued = submit("worker-a")?;
        let running = submit("worker-a")?;
        let other = submit("worker-b")?;
        connection.execute(
            "UPDATE jobs SET state = 'running', attempts = 1 WHERE job_id = ?1",
            [&running],
        )?;

        assert_eq!(revoke_node(&connection, "node-a", "worker-a", 1)?, 2);
        assert!(is_revoked(&connection, "node-a")?);
        assert!(!is_revoked(&connection, "node-b")?);
        let status = reject_revoked(&connection, "node-a").expect_err("revoked");
        assert_eq!(status.code(), tonic::Code::PermissionDenied);
        assert!(reject_revoked(&connection, "node-b").is_ok());

        let job = |id: &str| -> Result<(String, bool)> {
            Ok(connection.query_row(
                "SELECT state, cancel_requested FROM jobs WHERE job_id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        };
        assert_eq!(job(&queued)?, ("cancelled".to_owned(), true));
        // Cancelled (not retried) once its channel closes.
        assert_eq!(job(&running)?, ("running".to_owned(), true));
        assert_eq!(job(&other)?, ("queued".to_owned(), false));

        let error = submit("worker-a").expect_err("revoked node").to_string();
        assert!(error.contains("revoked"), "{error}");
        Ok(())
    }

    #[test]
    fn revoked_nodes_cannot_be_approved_again() -> Result<()> {
        let directory = tempfile::tempdir()?;
        initialize_database(directory.path())?;
        fusion_network::master_identity(directory.path(), None, &[])?;
        let connection = open_database(directory.path())?;
        let node_id = "1a9e3fd7-39cf-4fc6-93c0-862326fa1a6c";
        let (csr, _) = fusion_network::create_worker_csr(node_id, "worker-a")?;
        connection.execute(
            "INSERT INTO pairing_requests (node_id, node_name, csr_pem, state, certificate_pem)
             VALUES (?1, 'worker-a', ?2, 1, '')",
            params![node_id, csr],
        )?;
        revoke_node(&connection, node_id, "worker-a", 1)?;
        let error = approve(directory.path(), node_id).expect_err("revoked");
        assert!(error.to_string().contains("revoked"), "{error}");
        Ok(())
    }

    fn pairing_request() -> Request<PairingRequest> {
        let node_id = uuid::Uuid::new_v4().to_string();
        let (csr, _) = fusion_network::create_worker_csr(&node_id, "worker").expect("csr");
        Request::new(PairingRequest {
            request_id: node_id,
            node_name: "worker".to_owned(),
            certificate_signing_request_pem: csr,
        })
    }

    #[tokio::test]
    async fn legacy_pairing_is_rate_limited_and_capped() -> Result<()> {
        let directory = tempfile::tempdir()?;
        initialize_database(directory.path())?;
        let api = PairingApi {
            data_dir: directory.path().to_path_buf(),
            limiter: Arc::new(RateLimiter::new(Duration::from_secs(60))),
        };
        api.request_pairing(pairing_request()).await?;
        let status = api
            .request_pairing(pairing_request())
            .await
            .expect_err("second request within the interval");
        assert_eq!(status.code(), tonic::Code::ResourceExhausted);
        assert!(status.message().starts_with("too many"), "{status}");

        // With the table full of pending requests, even a well-timed
        // request is refused.
        let connection = open_database(directory.path())?;
        for index in 1..MAX_PENDING_PAIRING_REQUESTS {
            connection.execute(
                "INSERT INTO pairing_requests (node_id, node_name, csr_pem, state, certificate_pem)
                 VALUES (?1, 'filler', '', 1, '')",
                [format!("filler-{index}")],
            )?;
        }
        let api = PairingApi {
            data_dir: directory.path().to_path_buf(),
            limiter: Arc::new(RateLimiter::new(Duration::from_secs(60))),
        };
        let status = api
            .request_pairing(pairing_request())
            .await
            .expect_err("pending table full");
        assert_eq!(status.code(), tonic::Code::ResourceExhausted);
        assert!(
            status.message().contains("pending pairing requests"),
            "{status}"
        );
        Ok(())
    }

    fn forget_fixture() -> Result<(tempfile::TempDir, Connection)> {
        let directory = tempfile::tempdir()?;
        initialize_database(directory.path())?;
        let connection = open_database(directory.path())?;
        for (node_id, name) in [
            ("node-a", "worker-a"),
            ("node-b", "worker-b"),
            ("node-c", "twin"),
            ("node-d", "twin"),
        ] {
            connection.execute(
                "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
                 VALUES (?1, ?2, '2', 0)",
                params![node_id, name],
            )?;
            connection.execute(
                "INSERT INTO pairing_requests (node_id, node_name, csr_pem, state, certificate_pem)
                 VALUES (?1, ?2, '', 2, 'cert')",
                params![node_id, name],
            )?;
        }
        for node in ["worker-a", "worker-b"] {
            let job = jobs::submit_job(
                directory.path(),
                jobs::SubmitOptions {
                    files: Vec::new(),
                    type_version: None,
                    network: None,
                    useful_for_secs: None,
                    not_before_ms: None,
                    node: Some(node.to_owned()),
                    job_type: "echo".to_owned(),
                    args: Vec::new(),
                    timeout_secs: Some(60),
                    retries: 0,
                    retry_on: Vec::new(),
                    priority: 0,
                    memory_max_bytes: None,
                    cpu_millicores: None,
                    auto_memory: false,
                    auto_cpu: false,
                    pids_max: None,
                    min_cpus: None,
                    min_memory_bytes: None,
                    architectures: Vec::new(),
                },
            )?;
            connection.execute(
                "INSERT INTO job_logs (job_id, stream, data, received_ms) VALUES (?1, 'stdout', x'00', 0)",
                [&job],
            )?;
        }
        Ok((directory, connection))
    }

    fn count(connection: &Connection, sql: &str, node_id: &str) -> Result<i64> {
        Ok(connection.query_row(sql, [node_id], |row| row.get(0))?)
    }

    #[test]
    fn only_allowed_nodes_launch_builds_until_denied_revoked_or_forgotten() -> Result<()> {
        let (directory, connection) = forget_fixture()?;
        let may = |node: &str| build::may_build(&connection, node).expect("query");
        assert!(!may("node-a"), "nobody may launch builds by default");
        build::set_build_permission(directory.path(), "worker-a", true)?;
        assert!(may("node-a"));
        assert!(!may("node-b"), "only the node named");
        // Twice is fine; unknown or ambiguous names are refused.
        build::set_build_permission(directory.path(), "node-a", true)?;
        assert!(build::set_build_permission(directory.path(), "nobody", true).is_err());
        assert!(build::set_build_permission(directory.path(), "twin", true).is_err());
        build::set_build_permission(directory.path(), "worker-a", false)?;
        assert!(!may("node-a"));
        // A revoked node is not allowed again; forgetting a node takes its
        // permission with it.
        build::set_build_permission(directory.path(), "worker-b", true)?;
        revoke_node(&connection, "node-b", "worker-b", 1)?;
        assert!(build::set_build_permission(directory.path(), "worker-b", true).is_err());
        forget(directory.path(), "worker-b")?;
        assert!(!may("node-b"));
        Ok(())
    }

    #[test]
    fn only_revoked_nodes_are_forgotten() -> Result<()> {
        let (directory, connection) = forget_fixture()?;
        let error = forget(directory.path(), "worker-a").expect_err("not revoked");
        assert!(error.to_string().contains("is not revoked"), "{error}");
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM nodes WHERE node_id = ?1",
                "node-a"
            )?,
            1
        );

        revoke_node(&connection, "node-a", "worker-a", 1)?;
        let outcome = forget(directory.path(), "worker-a")?;
        assert_eq!(
            outcome,
            Forgotten {
                node_id: "node-a".to_owned(),
                node_name: "worker-a".to_owned(),
                node_record: true,
                pairing_request: true,
                jobs: 1,
                log_entries: 1,
                kept_pieces: 0,
            }
        );
        for sql in [
            "SELECT COUNT(*) FROM nodes WHERE node_id = ?1",
            "SELECT COUNT(*) FROM pairing_requests WHERE node_id = ?1",
            "SELECT COUNT(*) FROM jobs WHERE node_id = ?1",
        ] {
            assert_eq!(count(&connection, sql, "node-a")?, 0, "{sql}");
        }
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM job_logs WHERE job_id IN (SELECT job_id FROM jobs WHERE node_id = ?1)",
                "node-b"
            )?,
            1
        );
        // The other Worker is untouched.
        for sql in [
            "SELECT COUNT(*) FROM nodes WHERE node_id = ?1",
            "SELECT COUNT(*) FROM pairing_requests WHERE node_id = ?1",
            "SELECT COUNT(*) FROM jobs WHERE node_id = ?1",
        ] {
            assert_eq!(count(&connection, sql, "node-b")?, 1, "{sql}");
        }
        // The forgotten identity is still refused.
        let status = reject_revoked(&connection, "node-a").expect_err("still blocked");
        assert_eq!(status.code(), tonic::Code::PermissionDenied);
        // Forgetting again by ID is harmless and says so.
        let again = forget(directory.path(), "node-a")?;
        assert!(again.to_string().contains("already forgotten"), "{again}");
        Ok(())
    }

    #[test]
    fn forget_refuses_unknown_and_ambiguous_nodes() -> Result<()> {
        let (directory, connection) = forget_fixture()?;
        revoke_node(&connection, "node-c", "twin", 1)?;
        let error = forget(directory.path(), "twin").expect_err("ambiguous");
        assert!(error.to_string().contains("several nodes"), "{error}");
        let error = forget(directory.path(), "nobody").expect_err("unknown");
        assert!(error.to_string().contains("unknown node"), "{error}");
        assert!(forget(directory.path(), "node-c")?.node_record);
        assert_eq!(
            count(
                &connection,
                "SELECT COUNT(*) FROM nodes WHERE node_id = ?1",
                "node-d"
            )?,
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_default_bind_accepts_ipv4_and_ipv6() -> Result<()> {
        let listener = bind_listener("[::]:0".parse()?)?;
        let port = listener.local_addr()?.port();
        if listener.local_addr()?.is_ipv6() {
            tokio::net::TcpStream::connect(("::1", port)).await?;
        }
        // IPv4 clients reach the same [::] listener (or the 0.0.0.0 fallback).
        tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        Ok(())
    }

    #[test]
    fn pairing_ports_are_announced_only_where_reachable() {
        let any6: std::net::IpAddr = "::".parse().expect("ip");
        let any4: std::net::IpAddr = "0.0.0.0".parse().expect("ip");
        let lan: std::net::IpAddr = "10.10.10.1".parse().expect("ip");
        let local: std::net::IpAddr = "127.0.0.1".parse().expect("ip");
        assert!(serves_announced_addresses(any6, any6));
        assert!(serves_announced_addresses(any6, lan));
        assert!(serves_announced_addresses(any4, any4));
        assert!(serves_announced_addresses(any4, lan));
        // IPv6 addresses are announced but 0.0.0.0 does not serve them.
        assert!(!serves_announced_addresses(any4, any6));
        assert!(serves_announced_addresses(lan, lan));
        assert!(!serves_announced_addresses(local, any6));
        assert!(!serves_announced_addresses(local, lan));
    }
}
