//! Alfa 1b: the private network of a job submitted with `--network`, on the
//! Worker's side.
//!
//! The job runs in its sandbox (no network of its own, see crate::sandbox),
//! started through [`NET_SHIM_ARG`]: inside the sandbox, this binary creates
//! the interface `fusion0` with the job's address, hands the Worker the
//! interface's file over a socket and then runs the job's program. The
//! Worker reads the packets the job writes there and sends each to the job
//! of its destination: on this Worker directly, else through the Master
//! (crates/fusion-master/src/relay.rs), which only lets packets travel
//! between jobs of the same run.

use std::{
    collections::HashMap,
    ffi::OsStr,
    fs::File,
    io::{IoSlice, IoSliceMut, Read, Write},
    net::Ipv4Addr,
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use fusion_proto::v1::{PeerFrame, node_service_client::NodeServiceClient};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::{
    libc,
    sys::{socket, statvfs::statvfs},
};
use tokio::{net::UnixListener, sync::mpsc, task::JoinHandle};
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Channel;

/// Hidden first argument that turns the binary into the network shim.
pub const NET_SHIM_ARG: &str = "__fusion-net";
/// Where this binary is seen inside the sandbox.
pub const SHIM: &str = "/run/fusion/fusion";
/// Where the socket to the Worker is seen inside the sandbox.
pub const SOCKET: &str = "/run/fusion/net.sock";
const INTERFACE: &str = "fusion0";
/// Variable with the "name:port" the shim waits for before the program.
pub const WAIT_FOR: &str = "FUSION_WAIT_FOR";
/// How long the shim waits for them.
const WAIT_LIMIT: Duration = Duration::from_secs(300);
/// Frames waiting to go to the Master; when full, packets are dropped.
const QUEUE: usize = 256;

/// Must be called first in `main`. When started as `<binary> __fusion-net
/// <socket> <address/prefix> <program> [args...]` (inside the sandbox),
/// sets up the job's interface, hands it to the Worker and runs the
/// program; otherwise returns at once.
pub fn maybe_run_net_shim() {
    use std::os::unix::process::ExitStatusExt;

    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(NET_SHIM_ARG)) {
        return;
    }
    let (Some(socket), Some(address), Some(program)) = (args.next(), args.next(), args.next())
    else {
        eprintln!(
            "{}",
            fusion_i18n::t!(
                "fusion: invalid network launcher invocation",
                "fusion: llamada no válida al lanzador de red"
            )
        );
        std::process::exit(126);
    };
    // "-": a probe (see [`probe`]), with no Worker to hand fusion0 to.
    let socket = (socket != "-").then(|| std::path::PathBuf::from(socket));
    if let Err(error) = set_up(socket.as_deref(), &address.to_string_lossy()) {
        eprintln!(
            "{}",
            fusion_i18n::t!(
                "fusion: could not set up the job's private network: {error:#}",
                "fusion: no se pudo preparar la red privada del trabajo: {error:#}"
            )
        );
        std::process::exit(126);
    }
    let wait_for = std::env::var(WAIT_FOR).unwrap_or_default();
    if let Err(error) = wait_until_ready(&wait_for, WAIT_LIMIT) {
        eprintln!("fusion: {error:#}");
        std::process::exit(126);
    }
    // A child, not an exec: when the program ends, the sandbox and its
    // network go with this process, so it first lets the program's last
    // bytes reach the other members (else a member waiting for them and for
    // the close sent after them would wait forever).
    let status = match std::process::Command::new(&program).args(args).status() {
        Ok(status) => status,
        Err(error) => {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "fusion: could not start {}: {error}",
                    "fusion: no se pudo arrancar {}: {error}",
                    Path::new(&program).display()
                )
            );
            std::process::exit(127);
        }
    };
    let deadline = std::time::Instant::now() + LINGER;
    if sending() {
        while sending() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        // The close went out with the last bytes: time for the Worker to
        // read it from fusion0.
        std::thread::sleep(Duration::from_millis(100));
    }
    std::process::exit(
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
    );
}

/// The longest a finished program's sandbox stays for its connections (a
/// gone peer never acknowledges; the Master's relay resets those sooner).
const LINGER: Duration = Duration::from_secs(5);

/// Whether a TCP connection of this network namespace still has bytes to
/// deliver (see [`unsent`]).
fn sending() -> bool {
    ["/proc/net/tcp", "/proc/net/tcp6"]
        .iter()
        .any(|path| std::fs::read_to_string(path).is_ok_and(|table| unsent(&table)))
}

/// In a /proc/net/tcp table: a connection with bytes not yet acknowledged
/// (tx_queue). Not one whose close alone waits (tx_queue counts the FIN as
/// 1 in FIN_WAIT1, CLOSING and LAST_ACK): its peer may be gone, and the
/// close already left with the last bytes.
fn unsent(table: &str) -> bool {
    table.lines().skip(1).any(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let closing = matches!(fields.get(3), Some(&("04" | "0B" | "09")));
        let queued = fields
            .get(4)
            .and_then(|queues| queues.split(':').next())
            .and_then(|tx| u32::from_str_radix(tx, 16).ok())
            .unwrap_or(0);
        queued > u32::from(closing)
    })
}

/// Waits until each "name:port" of `list` accepts a connection (the
/// members this one starts after are ready), for at most `limit`.
fn wait_until_ready(list: &str, limit: Duration) -> Result<()> {
    use std::net::{TcpStream, ToSocketAddrs};
    let deadline = std::time::Instant::now() + limit;
    for target in list.split_whitespace() {
        loop {
            let answered = target.to_socket_addrs().ok().and_then(|mut found| {
                found
                    .next()
                    .and_then(|at| TcpStream::connect_timeout(&at, Duration::from_secs(1)).ok())
            });
            if answered.is_some() {
                break;
            }
            if std::time::Instant::now() > deadline {
                bail!(fusion_i18n::t!(
                    "{target} did not answer in {} s",
                    "{target} no respondió en {} s",
                    limit.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    Ok(())
}

/// `10.77.0.2/24` → the address and its prefix length.
pub fn parse_address(text: &str) -> Option<(Ipv4Addr, u8)> {
    let (address, prefix) = text.split_once('/')?;
    let prefix: u8 = prefix
        .parse()
        .ok()
        .filter(|prefix| (1..=30).contains(prefix))?;
    Some((address.parse().ok()?, prefix))
}

/// This running Fusion's own binary, copied once into `data_dir`, for the
/// shim inside a network job's sandbox. Not the installed file: an update
/// replaces it while the Worker runs (its path then no longer exists).
pub(crate) fn shim_binary(data_dir: &Path) -> std::io::Result<PathBuf> {
    static COPIED: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    if let Some(path) = COPIED.get() {
        return Ok(path.clone());
    }
    let copy = || -> std::io::Result<PathBuf> {
        let path = data_dir.join("net-shim");
        // Written aside, then renamed: jobs running an older copy keep theirs.
        let part = data_dir.join("net-shim.part");
        if let Err(error) = std::fs::copy("/proc/self/exe", &part) {
            let _ = std::fs::remove_file(&part);
            return Err(error);
        }
        std::fs::rename(&part, &path)?;
        Ok(path)
    };
    let runs = !statvfs(data_dir)
        .is_ok_and(|fs| fs.flags().contains(nix::sys::statvfs::FsFlags::ST_NOEXEC));
    // Nothing can be run from there, or there is no room: the installed file,
    // good until an update replaces it.
    let path = match if runs { copy().ok() } else { None } {
        Some(path) => path,
        None => std::env::current_exe()?,
    };
    Ok(COPIED.get_or_init(|| path).clone())
}

/// Whether jobs can run in private networks here: the sandbox of
/// [`crate::sandbox`] with the shim setting up fusion0 inside, run once.
/// Why not, otherwise (in English: it also goes to the Master).
pub fn probe() -> Result<(), String> {
    let bwrap = crate::sandbox::probe()?;
    let binary = std::env::current_exe().map_err(|error| format!("finding Fusion: {error}"))?;
    let output = std::process::Command::new(bwrap)
        .args(["--unshare-all", "--die-with-parent", "--new-session"])
        .args(["--uid", "0", "--gid", "0", "--cap-add", "CAP_NET_ADMIN"])
        .args(["--ro-bind", "/", "/", "--tmpfs", "/run", "--proc", "/proc"])
        .args([
            "--dev",
            "/dev",
            "--dev-bind",
            "/dev/net/tun",
            "/dev/net/tun",
        ])
        .arg("--ro-bind")
        .arg(&binary)
        .args([SHIM, SHIM, NET_SHIM_ARG, "-", "10.77.0.1/24", "/bin/true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("running bubblewrap: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&output.stderr);
    let why = why.trim().trim_start_matches("fusion: ");
    Err(if why.is_empty() {
        fusion_i18n::t!(
            "the private network test failed",
            "falló la prueba de la red privada"
        )
    } else {
        why.to_owned()
    })
}

fn set_up(socket_path: Option<&Path>, address: &str) -> Result<()> {
    let (address, prefix) = parse_address(address).context("invalid address")?;
    let tun = File::options()
        .read(true)
        .write(true)
        .open("/dev/net/tun")
        .context("opening /dev/net/tun")?;
    let mut request = interface_request(INTERFACE);
    request[16..18].copy_from_slice(&((libc::IFF_TUN | libc::IFF_NO_PI) as u16).to_ne_bytes());
    // TUNSETIFF: not in every libc this builds with (musl).
    ioctl(tun.as_raw_fd(), 0x4004_54CA, &mut request).context("creating fusion0")?;
    let control = std::net::UdpSocket::bind("0.0.0.0:0").with_context(|| {
        fusion_i18n::t!("opening a control socket", "abriendo un socket de control")
    })?;
    let control = control.as_raw_fd();
    let mask = Ipv4Addr::from(u32::MAX << (32 - prefix));
    for (what, value) in [(libc::SIOCSIFADDR, address), (libc::SIOCSIFNETMASK, mask)] {
        let mut request = interface_request(INTERFACE);
        request[16..18].copy_from_slice(&(libc::AF_INET as u16).to_ne_bytes());
        request[20..24].copy_from_slice(&value.octets());
        ioctl(control, what, &mut request)
            .with_context(|| format!("setting {value} on fusion0"))?;
    }
    for name in ["lo", INTERFACE] {
        let mut request = interface_request(name);
        ioctl(control, libc::SIOCGIFFLAGS, &mut request)
            .with_context(|| format!("reading {name}"))?;
        let flags = u16::from_ne_bytes([request[16], request[17]]) | libc::IFF_UP as u16;
        request[16..18].copy_from_slice(&flags.to_ne_bytes());
        ioctl(control, libc::SIOCSIFFLAGS, &mut request)
            .with_context(|| format!("bringing {name} up"))?;
    }
    let Some(socket_path) = socket_path else {
        return Ok(());
    };
    let stream = UnixStream::connect(socket_path)
        .with_context(|| fusion_i18n::t!("reaching the Worker", "llegando al Worker"))?;
    let fds = [tun.as_raw_fd()];
    socket::sendmsg::<()>(
        stream.as_raw_fd(),
        &[IoSlice::new(b"t")],
        &[socket::ControlMessage::ScmRights(&fds)],
        socket::MsgFlags::empty(),
        None,
    )
    .with_context(|| {
        fusion_i18n::t!("handing fusion0 to the Worker", "pasando fusion0 al Worker")
    })?;
    Ok(())
}

/// A `struct ifreq` as bytes: the interface name, then at 16 the flags or
/// a sockaddr_in. 40 bytes, its size on 64-bit Linux (32 on 32-bit, which
/// reads no further than 32).
fn interface_request(name: &str) -> [u8; 40] {
    let mut request = [0; 40];
    request[..name.len().min(15)].copy_from_slice(&name.as_bytes()[..name.len().min(15)]);
    request
}

#[allow(unsafe_code)]
// `what` as c_ulong, the type of the SIOC* constants in glibc and musl:
// musl's ioctl itself takes a c_int.
fn ioctl(fd: RawFd, what: libc::c_ulong, request: &mut [u8; 40]) -> Result<()> {
    // SAFETY: every request used here reads and writes one ifreq, which
    // fits in `request`, borrowed for the whole call.
    if unsafe { libc::ioctl(fd, what as _, request.as_mut_ptr()) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

type Tun = Arc<File>;

/// The jobs of this Worker in private networks, and its link to the
/// Master's relay.
#[derive(Default)]
pub struct Net {
    members: Mutex<HashMap<(String, Ipv4Addr), Tun>>,
    link: Mutex<Option<mpsc::Sender<PeerFrame>>>,
}

impl Net {
    /// Opens the link to the relay over `channel`, for as long as this
    /// connection to the Master lasts.
    pub fn connect(self: &Arc<Self>, channel: Channel) {
        let net = Arc::clone(self);
        tokio::spawn(async move {
            let (link, frames) = mpsc::channel(QUEUE);
            *net.link.lock().expect("net lock") = Some(link.clone());
            let reply = NodeServiceClient::new(channel)
                .peer_link(ReceiverStream::new(frames))
                .await;
            if let Ok(reply) = reply {
                let mut received = reply.into_inner();
                while let Ok(Some(frame)) = received.message().await {
                    for packet in &frame.packets {
                        net.deliver(&frame.run_id, packet);
                    }
                }
            }
            let mut open = net.link.lock().expect("net lock");
            if open.as_ref().is_some_and(|open| open.same_channel(&link)) {
                *open = None;
            }
        });
    }

    /// Writes `packet` to the job of `run` with its destination address on
    /// this Worker, if there is one. A full interface drops it.
    fn deliver(&self, run: &str, packet: &[u8]) {
        let Some((_, destination)) = ends(packet) else {
            return;
        };
        let tun = self
            .members
            .lock()
            .expect("net lock")
            .get(&(run.to_owned(), destination))
            .cloned();
        if let Some(tun) = tun {
            let _ = (&*tun).write(packet);
        }
    }

    /// A packet the job at `source` in `run` wrote: to its destination.
    fn send(&self, run: &str, source: Ipv4Addr, packet: Vec<u8>) {
        match ends(&packet) {
            Some((from, destination)) if from == source => {
                let local = self
                    .members
                    .lock()
                    .expect("net lock")
                    .contains_key(&(run.to_owned(), destination));
                if local {
                    self.deliver(run, &packet);
                } else if let Some(link) = self.link.lock().expect("net lock").as_ref() {
                    let _ = link.try_send(PeerFrame {
                        run_id: run.to_owned(),
                        node_id: String::new(),
                        packets: vec![packet],
                    });
                }
            }
            // Not from its own address: dropped (the Master checks too).
            _ => {}
        }
    }

    /// Carries the packets of the job at `address` in `run`, whose shim
    /// connects to `listener`, until the returned guard is dropped.
    pub fn attach(
        self: &Arc<Self>,
        run: String,
        address: Ipv4Addr,
        listener: UnixListener,
    ) -> Member {
        let net = Arc::clone(self);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let key = (run.clone(), address);
        let task = tokio::spawn(async move {
            let tun = match tokio::time::timeout(Duration::from_secs(30), receive(listener)).await {
                Ok(Ok(tun)) => Arc::new(tun),
                Ok(Err(error)) => {
                    eprintln!(
                        "{}",
                        fusion_i18n::t!(
                            "fusion: a job's private network did not start: {error:#}",
                            "fusion: la red privada de un trabajo no arrancó: {error:#}"
                        )
                    );
                    return;
                }
                Err(_) => return,
            };
            {
                // Under the lock: a Member dropped meanwhile set `stop` first.
                let mut members = net.members.lock().expect("net lock");
                if stopped.load(Ordering::SeqCst) {
                    return;
                }
                members.insert((run.clone(), address), Arc::clone(&tun));
            }
            // A thread, not async: it checks `stop` between short waits, so
            // the interface closes when the job leaves even if idle.
            std::thread::spawn(move || {
                let mut buffer = vec![0; 65_536];
                while !stopped.load(Ordering::Relaxed) {
                    let mut ready = [PollFd::new(tun.as_fd(), PollFlags::POLLIN)];
                    match poll(&mut ready, PollTimeout::from(200u16)) {
                        Ok(0) => {}
                        Ok(_) => match (&*tun).read(&mut buffer) {
                            Ok(size) if size > 0 => {
                                net.send(&run, address, buffer[..size].to_vec());
                            }
                            _ => return,
                        },
                        Err(nix::errno::Errno::EINTR) => {}
                        Err(_) => return,
                    }
                }
            });
        });
        Member {
            net: Arc::clone(self),
            key,
            stop,
            task,
        }
    }
}

/// A job's place in its private network; leaving drops it.
pub struct Member {
    net: Arc<Net>,
    key: (String, Ipv4Addr),
    stop: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl Drop for Member {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.task.abort();
        self.net.members.lock().expect("net lock").remove(&self.key);
    }
}

/// The interface the shim hands over on `listener`.
async fn receive(listener: UnixListener) -> Result<File> {
    let (stream, _) = listener
        .accept()
        .await
        .with_context(|| fusion_i18n::t!("waiting for the job", "esperando al trabajo"))?;
    let stream = stream.into_std()?;
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    tokio::task::spawn_blocking(move || -> Result<File> {
        let mut byte = [0u8; 1];
        let mut space = nix::cmsg_space!([RawFd; 1]);
        let mut slices = [IoSliceMut::new(&mut byte)];
        let message = socket::recvmsg::<()>(
            stream.as_raw_fd(),
            &mut slices,
            Some(&mut space),
            socket::MsgFlags::MSG_CMSG_CLOEXEC,
        )
        .context("receiving fusion0")?;
        for control in message.cmsgs().context("reading fusion0")? {
            if let socket::ControlMessageOwned::ScmRights(fds) = control {
                if let Some(&fd) = fds.first() {
                    return Ok(File::from(owned(fd)));
                }
            }
        }
        bail!("the job sent no interface")
    })
    .await?
}

#[allow(unsafe_code)]
fn owned(fd: RawFd) -> OwnedFd {
    // SAFETY: the kernel just gave this process the descriptor (SCM_RIGHTS)
    // and nothing else owns it.
    unsafe { OwnedFd::from_raw_fd(fd) }
}

/// The job's /etc/hosts from the Master's "address name" lines, and the
/// names in it. Lines that are not an IPv4 address and a plain name are
/// left out: they end in a file the job's programs read.
pub fn hosts_file(hosts: &[String]) -> (String, Vec<String>) {
    let mut file = "127.0.0.1 localhost\n".to_owned();
    let mut names = Vec::new();
    for line in hosts {
        let Some((address, name)) = line.split_once(' ') else {
            continue;
        };
        let plain = !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if plain && address.parse::<Ipv4Addr>().is_ok() {
            file.push_str(&format!("{address} {name}\n"));
            names.push(name.to_owned());
        }
    }
    (file, names)
}

/// Source and destination of an IPv4 packet.
fn ends(packet: &[u8]) -> Option<(Ipv4Addr, Ipv4Addr)> {
    if packet.len() < 20 || packet[0] >> 4 != 4 {
        return None;
    }
    let address =
        |at: usize| Ipv4Addr::new(packet[at], packet[at + 1], packet[at + 2], packet[at + 3]);
    Some((address(12), address(16)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shim_is_a_copy_of_the_running_program() {
        let dir = tempfile::tempdir().unwrap();
        let shim = shim_binary(dir.path()).unwrap();
        let running = std::fs::read("/proc/self/exe").unwrap();
        assert_eq!(std::fs::read(&shim).unwrap(), running);
        assert!(!dir.path().join("net-shim.part").exists());
    }

    #[test]
    fn a_connection_still_sending_keeps_the_sandbox() {
        let head = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";
        let row = |state: &str, tx: &str| {
            format!(
                "   0: 0100000A:2328 0200000A:A1B2 {state} {tx}:00000000 00:00000000 00000000     0        0 1\n"
            )
        };
        assert!(!unsent(head));
        assert!(
            !unsent(&(head.to_owned() + &row("0A", "00000000"))),
            "listening"
        );
        assert!(
            !unsent(&(head.to_owned() + &row("06", "00000000"))),
            "time wait"
        );
        assert!(!unsent(&(head.to_owned() + &row("01", "00000000"))), "idle");
        assert!(
            unsent(&(head.to_owned() + &row("01", "0000F000"))),
            "bytes queued"
        );
        assert!(
            unsent(&(head.to_owned() + &row("04", "00000A00"))),
            "closing with bytes"
        );
        assert!(
            !unsent(&(head.to_owned() + &row("04", "00000001"))),
            "only the close"
        );
        assert!(
            !unsent(&(head.to_owned() + &row("09", "00000001"))),
            "only the close, last ack"
        );
        assert!(
            unsent(&(head.to_owned() + &row("01", "00000001"))),
            "one byte"
        );
    }

    #[test]
    fn addresses_parse_with_their_prefix() {
        assert_eq!(
            parse_address("10.77.0.2/24"),
            Some((Ipv4Addr::new(10, 77, 0, 2), 24))
        );
        for bad in ["10.77.0.2", "10.77.0.2/0", "10.77.0.2/31", "x/24", ""] {
            assert_eq!(parse_address(bad), None, "{bad}");
        }
    }

    #[test]
    fn waiting_ends_when_the_port_answers_or_the_limit_passes() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let open = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        assert!(wait_until_ready(&open, Duration::from_secs(2)).is_ok());
        assert!(wait_until_ready("", Duration::ZERO).is_ok());
        // Port 0 never answers (a port just closed could be taken again).
        let error = wait_until_ready("127.0.0.1:0", Duration::ZERO).unwrap_err();
        assert!(error.to_string().contains("did not answer"), "{error}");
    }

    #[test]
    fn hosts_keep_only_plain_lines() {
        let (file, names) = hosts_file(&[
            "10.77.0.1 head-0".into(),
            "10.77.0.2 worker-0".into(),
            "10.77.0.3 bad\nname".into(),
            "nonsense".into(),
            "1.2.3 x".into(),
        ]);
        assert_eq!(
            file,
            "127.0.0.1 localhost\n10.77.0.1 head-0\n10.77.0.2 worker-0\n"
        );
        assert_eq!(names, ["head-0", "worker-0"]);
    }

    #[test]
    fn packets_with_a_forged_source_are_dropped() {
        let net = Net::default();
        let (link, mut sent) = mpsc::channel(4);
        *net.link.lock().unwrap() = Some(link);
        let mut packet = vec![0x45; 20];
        packet[12..16].copy_from_slice(&[10, 77, 0, 1]);
        packet[16..20].copy_from_slice(&[10, 77, 0, 2]);
        net.send("run", Ipv4Addr::new(10, 77, 0, 9), packet.clone());
        assert!(sent.try_recv().is_err());
        net.send("run", Ipv4Addr::new(10, 77, 0, 1), packet.clone());
        assert_eq!(sent.try_recv().unwrap().packets, vec![packet]);
    }
}
