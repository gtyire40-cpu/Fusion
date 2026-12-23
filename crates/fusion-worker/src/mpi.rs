//! Alfa 1c: `mpirun` without ssh. In a service's private network, each
//! member but main runs [`AGENT_ARG`] (this binary, `/run/fusion/fusion`
//! in its sandbox), which listens on [`AGENT_PORT`]; main's `mpirun` gets
//! `/run/fusion/fusion __fusion-mpi-launch` as its remote shell
//! (`--mca plm_rsh_agent`): instead of ssh, [`LAUNCH_ARG`] sends the
//! command to the agent of that member, which runs it in its own sandbox,
//! and brings back its output and exit code.
//!
//! No password or key: only members of the same run reach the port (the
//! relay keeps runs apart), and the agent runs nothing its member could not.
//!
//! Frames from the agent: a tag byte ([`STDOUT`], [`STDERR`], [`EXIT`]),
//! a big-endian u32 length, then the bytes (for EXIT, an i32 code).

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

/// Hidden first argument: the agent of a member.
pub const AGENT_ARG: &str = "__fusion-mpi-agent";
/// Hidden first argument: `mpirun`'s remote shell, `HOST COMMAND...`.
pub const LAUNCH_ARG: &str = "__fusion-mpi-launch";
/// Hidden first argument: main's `mpirun`, started with [`QUICK_START`]
/// and leave to run as root (`MPIRUN ARGS...`).
pub const RUN_ARG: &str = "__fusion-mpi-run";
/// What the Master asks a member of the `mpi` adapter for: an agent...
pub const AGENT_ROLE: &str = "agent";
/// ...or main: `main HOSTS PROGRAM ARGS...`, HOSTS being every member
/// (main-0 first) and PROGRAM an input file.
pub const MAIN_ROLE: &str = "main";
/// Where the agents listen, on each member's private address.
pub const AGENT_PORT: u16 = 7077;
const STDOUT: u8 = 1;
const STDERR: u8 = 2;
const EXIT: u8 = 3;
/// The longest command line the agent takes (`orted` with its options is
/// about 1 KiB).
const LONGEST: usize = 64 * 1024;
/// For every Open MPI process: no looking for GPUs and displays, which
/// costs seconds at each start (and more in a sandbox, which has none).
// shortcut: no CUDA-aware MPI; let a job type ask for GPUs if anyone needs it.
// Inside the sandbox a member is root (of its own namespace only), which
// Open MPI refuses unless told.
pub const QUICK_START: [(&str, &str); 4] = [
    ("HWLOC_COMPONENTS", "-gl,-opencl,-cuda,-nvml"),
    ("OMPI_MCA_btl", "^smcuda"),
    ("OMPI_ALLOW_RUN_AS_ROOT", "1"),
    ("OMPI_ALLOW_RUN_AS_ROOT_CONFIRM", "1"),
];
/// How long the launcher retries an agent that does not answer yet.
const CONNECT_LIMIT: Duration = Duration::from_secs(60);

/// Must be called first in `main`: runs the agent or the launcher when
/// started as one, otherwise returns at once.
pub fn maybe_run_mpi() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some(AGENT_ARG) => agent(args.get(1).map(Path::new)).map(|()| 0),
        Some(LAUNCH_ARG) => launch(&args[1..]),
        Some(RUN_ARG) => run_mpirun(&args[1..]),
        _ => return,
    };
    match result {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("fusion: {error:#}");
            std::process::exit(255);
        }
    }
}

/// Serves `mpirun`'s commands until the member is stopped, with the Open
/// MPI of `mpirun` (this Worker's, wherever it is installed).
fn agent(mpirun: Option<&Path>) -> Result<()> {
    let local = mpirun.map(local_env).unwrap_or_default();
    let address = std::env::var("FUSION_NET_ADDRESS")
        .ok()
        .and_then(|text| crate::net::parse_address(&text))
        .map(|(ip, _)| ip)
        .with_context(|| {
            fusion_i18n::t!(
                "the MPI agent runs only in a private network",
                "el agente MPI solo funciona en una red privada"
            )
        })?;
    let listener = TcpListener::bind((address, AGENT_PORT))
        .with_context(|| format!("listening on {address}:{AGENT_PORT}"))?;
    println!(
        "{}",
        fusion_i18n::t!(
            "fusion: MPI agent listening on {address}:{AGENT_PORT}",
            "fusion: agente MPI escuchando en {address}:{AGENT_PORT}"
        )
    );
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let local = local.clone();
        std::thread::spawn(move || {
            if let Err(error) = serve(stream, &local) {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "fusion: MPI agent: {error:#}",
                        "fusion: agente MPI: {error:#}"
                    )
                );
            }
        });
    }
    Ok(())
}

/// One command: its line in, its output and exit code out.
fn serve(stream: TcpStream, local: &[(String, String)]) -> Result<()> {
    let mut line = Vec::new();
    BufReader::new(&stream)
        .take(LONGEST as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        // Fusion's readiness check connects and sends nothing.
        return Ok(());
    }
    let command = String::from_utf8(line)
        .with_context(|| fusion_i18n::t!("the command is not UTF-8", "la orden no es UTF-8"))?;
    eprintln!(
        "{}",
        fusion_i18n::t!(
            "fusion: MPI agent runs: {command}",
            "fusion: el agente MPI ejecuta: {command}"
        )
    );
    let mut child = Command::new("/bin/sh")
        .args(["-c", &command])
        .envs(QUICK_START.iter().copied())
        .envs(local.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| fusion_i18n::t!("starting the command", "arrancando la orden"))?;
    let out = Arc::new(Mutex::new(stream));
    let pumps = [
        (
            STDOUT,
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
        ),
        (
            STDERR,
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
        ),
    ]
    .map(|(tag, from)| {
        let out = Arc::clone(&out);
        std::thread::spawn(move || {
            let Some(mut from) = from else { return };
            let mut buffer = [0; 16 * 1024];
            while let Ok(read) = from.read(&mut buffer) {
                let lock = out.lock();
                let sent = lock.is_ok_and(|mut to| frame(&mut *to, tag, &buffer[..read]).is_ok());
                if read == 0 || !sent {
                    break;
                }
            }
        })
    });
    let status = child.wait()?;
    for pump in pumps {
        let _ = pump.join();
    }
    let code = status.code().unwrap_or(255);
    let mut to = out.lock().map_err(|_| anyhow::anyhow!("output lock"))?;
    frame(&mut *to, EXIT, &code.to_be_bytes())?;
    Ok(())
}

fn frame(to: &mut impl Write, tag: u8, data: &[u8]) -> std::io::Result<()> {
    if data.is_empty() && tag != EXIT {
        return Ok(());
    }
    let length = u32::try_from(data.len()).map_err(std::io::Error::other)?;
    to.write_all(&[tag])?;
    to.write_all(&length.to_be_bytes())?;
    to.write_all(data)
}

/// main: `mpirun` with [`QUICK_START`].
fn run_mpirun(args: &[String]) -> Result<i32> {
    use std::os::unix::process::CommandExt;
    let Some((mpirun, args)) = args.split_first() else {
        bail!(fusion_i18n::t!(
            "usage: {RUN_ARG} MPIRUN ARGS...",
            "uso: {RUN_ARG} MPIRUN ARGS..."
        ));
    };
    let error = Command::new(mpirun)
        .args(args)
        .envs(QUICK_START.iter().copied())
        .envs(local_env(Path::new(mpirun)))
        .exec();
    bail!(fusion_i18n::t!(
        "could not start {mpirun}: {error}",
        "no se pudo arrancar {mpirun}: {error}"
    ))
}

/// The `mpi` adapter: what a member runs (this binary inside its sandbox,
/// [`crate::net::SHIM`], with these arguments) for what the Master asked
/// (see [`AGENT_ROLE`] and [`MAIN_ROLE`]), and the input it needs.
pub fn adapter_args(mpirun: &Path, asked: &[String]) -> Result<(Vec<String>, Option<String>)> {
    match asked {
        [role] if role == AGENT_ROLE => Ok((
            vec![AGENT_ARG.to_owned(), mpirun.to_string_lossy().into_owned()],
            None,
        )),
        [role, hosts, program, rest @ ..] if role == MAIN_ROLE => {
            let names: Vec<&str> = hosts.split(',').collect();
            let plain = |name: &&str| {
                !name.is_empty()
                    && name.len() <= 64
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            };
            if names.len() > 254 || !names.iter().all(plain) {
                bail!(fusion_i18n::t!(
                    "the mpi adapter's hosts must be member names separated by commas",
                    "los equipos del adaptador mpi tienen que ser nombres de miembros separados por comas"
                ));
            }
            fusion_build::artifact::check_path(program)?;
            let mut args: Vec<String> = [
                RUN_ARG,
                &mpirun.to_string_lossy(),
                "--mca",
                "plm_rsh_agent",
                &format!("{} {LAUNCH_ARG}", crate::net::SHIM),
                // Plain `orted`: each agent starts its own Worker's Open
                // MPI, installed wherever that Worker has it.
                "--noprefix",
                // mpirun starts every agent itself: they need no ssh either.
                "--mca",
                "plm_rsh_no_tree_spawn",
                "1",
                "--mca",
                "btl",
                "self,tcp",
                "--mca",
                "btl_tcp_if_include",
                "fusion0",
                "--mca",
                "oob_tcp_if_include",
                "fusion0",
                "--host",
                hosts,
                "-np",
                &names.len().to_string(),
            ]
            .map(str::to_owned)
            .to_vec();
            let path = format!("{}/{program}", crate::sandbox::INPUT);
            if program.ends_with(".py") {
                args.push("python3".to_owned());
            }
            args.push(path);
            args.extend(rest.iter().cloned());
            Ok((args, Some(program.clone())))
        }
        _ => bail!(fusion_i18n::t!(
            "the mpi adapter takes `{AGENT_ROLE}` or `{MAIN_ROLE} HOSTS PROGRAM ARGS...`",
            "el adaptador mpi admite `{AGENT_ROLE}` o `{MAIN_ROLE} HOSTS PROGRAM ARGS...`"
        )),
    }
}

/// What the processes of an Open MPI installed outside /usr (e.g. with
/// conda in a home folder) need to find their programs and libraries.
fn local_env(mpirun: &Path) -> Vec<(String, String)> {
    let Some(prefix) = mpirun.parent().and_then(Path::parent) else {
        return Vec::new();
    };
    let prefix = prefix.to_string_lossy();
    let mut env = vec![("PATH".to_owned(), format!("{prefix}/bin:/usr/bin:/bin"))];
    // Not OPAL_PREFIX: mpirun turns it into PMIX_INSTALL_PREFIX and passes
    // it to every process, so on a machine whose Open MPI is in another
    // folder PMIx finds none of its parts and MPI_Init hangs. Conda's Open
    // MPI knows its folder without it.
    if prefix != "/usr" {
        env.push(("LD_LIBRARY_PATH".to_owned(), format!("{prefix}/lib")));
    }
    env
}

/// The Open MPI of `mpirun` and who built it, e.g. "Open MPI 4.1.6
/// (Debian OpenMPI)": every member must have the same. The same version
/// built by others (Debian, conda) does not work together: their parts
/// inside (PMIx, hwloc) differ.
pub fn version(mpirun: &Path) -> Result<String> {
    let text = fusion_build::blender::run(mpirun, &["--version"], Duration::from_secs(30))?;
    let number = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("mpirun (Open MPI) "))
        .map(|number| number.trim().to_owned())
        .with_context(|| format!("{} is not Open MPI's mpirun", mpirun.display()))?;
    // ompi_info beside it (a bare `mpirun`: the one on PATH).
    let info = mpirun.with_file_name("ompi_info");
    let output = Command::new(if mpirun.parent() == Some(Path::new("")) {
        Path::new("ompi_info")
    } else {
        info.as_path()
    })
    .arg("--parsable")
    .envs(local_env(mpirun))
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .output()
    .with_context(|| format!("running {}", info.display()))?;
    let package = String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("package:"))
        .map(str::trim)
        .unwrap_or("unknown build")
        .to_owned();
    let version = format!("Open MPI {number} ({package})");
    if version.len() > 128 || version.chars().any(char::is_control) {
        bail!(fusion_i18n::t!(
            "{}: an Open MPI version Fusion cannot announce",
            "{}: una versión de Open MPI que Fusion no puede anunciar",
            mpirun.display()
        ));
    }
    Ok(version)
}

/// As `mpirun` calls ssh: `HOST COMMAND...`. Returns the command's exit
/// code.
fn launch(args: &[String]) -> Result<i32> {
    let Some((host, command)) = args.split_first() else {
        bail!(fusion_i18n::t!(
            "usage: {LAUNCH_ARG} HOST COMMAND...",
            "uso: {LAUNCH_ARG} HOST COMMAND..."
        ));
    };
    // ssh's own options, which mpirun may add (e.g. -x), are not ours.
    let command: Vec<&str> = command
        .iter()
        .map(String::as_str)
        .skip_while(|arg| arg.starts_with('-'))
        .collect();
    let line = command.join(" ");
    if line.is_empty() || line.len() > LONGEST || line.contains('\n') {
        bail!("{LAUNCH_ARG}: no command, or one too long or with a line break");
    }
    let address = resolve(host)?;
    let deadline = Instant::now() + CONNECT_LIMIT;
    let mut stream = loop {
        match TcpStream::connect_timeout(&(address, AGENT_PORT).into(), Duration::from_secs(2)) {
            Ok(stream) => break stream,
            Err(error) if Instant::now() > deadline => {
                bail!(fusion_i18n::t!(
                    "the MPI agent of {host} does not answer: {error}",
                    "el agente MPI de {host} no responde: {error}"
                ))
            }
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    };
    stream.write_all(line.as_bytes())?;
    stream.write_all(b"\n")?;
    let mut reader = BufReader::new(stream);
    loop {
        let mut head = [0; 5];
        reader
            .read_exact(&mut head)
            .with_context(|| format!("the MPI agent of {host} hung up"))?;
        let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
        let mut data = vec![0; length];
        reader.read_exact(&mut data)?;
        match head[0] {
            STDOUT => std::io::stdout().write_all(&data)?,
            STDERR => std::io::stderr().write_all(&data)?,
            EXIT if length == 4 => {
                return Ok(i32::from_be_bytes([data[0], data[1], data[2], data[3]]));
            }
            _ => bail!(fusion_i18n::t!(
                "the MPI agent of {host} sent something unknown",
                "el agente MPI de {host} mandó algo desconocido"
            )),
        }
    }
}

/// A member's name (from the sandbox's /etc/hosts) or address.
fn resolve(host: &str) -> Result<Ipv4Addr> {
    use std::net::{SocketAddr, ToSocketAddrs};
    (host, AGENT_PORT)
        .to_socket_addrs()
        .with_context(|| format!("no member {host}"))?
        .find_map(|at| match at {
            SocketAddr::V4(at) => Some(*at.ip()),
            SocketAddr::V6(_) => None,
        })
        .with_context(|| format!("no IPv4 address for {host}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_runs_through_the_agent_with_its_output_and_code() -> Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                serve(stream, &[]).expect("serve");
            }
        });
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        stream.write_all(b"echo out; echo err >&2; exit 7\n")?;
        let mut got = Vec::new();
        stream.read_to_end(&mut got)?;
        let mut frames = Vec::new();
        let mut rest = got.as_slice();
        while rest.len() >= 5 {
            let length = u32::from_be_bytes([rest[1], rest[2], rest[3], rest[4]]) as usize;
            frames.push((rest[0], rest[5..5 + length].to_vec()));
            rest = &rest[5 + length..];
        }
        assert!(frames.contains(&(STDOUT, b"out\n".to_vec())), "{frames:?}");
        assert!(frames.contains(&(STDERR, b"err\n".to_vec())), "{frames:?}");
        assert_eq!(frames.last(), Some(&(EXIT, 7_i32.to_be_bytes().to_vec())));
        // A connection that sends nothing (a readiness check) is fine.
        drop(TcpStream::connect((Ipv4Addr::LOCALHOST, port))?);
        Ok(())
    }

    #[test]
    fn the_adapter_builds_each_members_command() {
        let mpirun = Path::new("/usr/bin/mpirun");
        let (agent, needs) = adapter_args(mpirun, &["agent".to_owned()]).expect("agent");
        assert_eq!(agent, [AGENT_ARG, "/usr/bin/mpirun"]);
        assert_eq!(needs, None);
        assert_eq!(
            local_env(mpirun),
            [("PATH".to_owned(), "/usr/bin:/usr/bin:/bin".to_owned())]
        );
        let conda = local_env(Path::new("/home/ana/mpi/bin/mpirun"));
        assert!(!conda.iter().any(|(key, _)| key == "OPAL_PREFIX"));
        assert!(conda.contains(&("LD_LIBRARY_PATH".to_owned(), "/home/ana/mpi/lib".to_owned())));
        let asked = ["main", "main-0,rank-0", "sum.py", "--steps", "9"].map(str::to_owned);
        let (main, needs) = adapter_args(mpirun, &asked).expect("main");
        assert_eq!(needs.as_deref(), Some("sum.py"));
        assert_eq!(main[..2], [RUN_ARG, "/usr/bin/mpirun"]);
        let tail = main.iter().rev().take(6).rev().cloned().collect::<Vec<_>>();
        assert_eq!(
            tail,
            ["-np", "2", "python3", "/tmp/job/in/sum.py", "--steps", "9"]
        );
        for bad in [
            vec!["main", "main-0;rm", "a.py"],
            vec!["main", "main-0", "../a"],
            vec!["main", "main-0"],
            vec!["worker"],
        ] {
            let bad = bad.into_iter().map(str::to_owned).collect::<Vec<_>>();
            assert!(adapter_args(mpirun, &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_launcher_needs_a_command() {
        assert!(launch(&[]).is_err());
        assert!(launch(&["rank-1".to_owned()]).is_err());
        assert!(launch(&["rank-1".to_owned(), "a\nb".to_owned()]).is_err());
    }
}
