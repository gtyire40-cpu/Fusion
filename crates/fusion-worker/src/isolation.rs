//! Phase 7.0: checks that a sandbox really isolates, instead of trusting that
//! bubblewrap started. This binary runs inside the very same sandbox (the
//! arguments of [`crate::sandbox::sandbox_args`]) and looks at how it is:
//! namespaces, capabilities, mounts, open files, terminal and network. At
//! start-up it also tries to get out of it.
//!
//! Nothing here depends on the distribution: only what opens the sandbox is a
//! problem. The rest (a variable bubblewrap adds, a mount hidden under
//! another) is not.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    io::Read as _,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use nix::{
    errno::Errno,
    libc,
    sys::{
        statfs::{TMPFS_MAGIC, statfs},
        statvfs::{FsFlags, fstatvfs},
    },
};
use serde::{Deserialize, Serialize};

/// Hidden first argument that turns the binary into the check.
const CHECK_ARG: &str = "__fusion-box";
/// Where this binary is seen inside the sandbox while it checks it.
const SHIM: &str = "/run/fusion/check";
/// The namespaces without which a job would be outside. bubblewrap creates
/// the user and cgroup ones only if it can: see [`Finding::is_problem`].
const NAMESPACES: &[&str] = &["mnt", "pid", "net", "ipc", "uts", "user", "cgroup"];
const LIMIT: Duration = Duration::from_secs(20);
const BAIT: &str = "FUSION_BAIT";

/// One thing that is not as it should be: its code, and what was seen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub code: String,
    pub seen: String,
}

impl Finding {
    fn new(code: &str, seen: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            seen: seen.into(),
        }
    }

    /// Whether the sandbox is open. The N ones are only worth knowing.
    pub fn is_problem(&self) -> bool {
        !self.code.starts_with('N')
    }

    pub fn explain(&self) -> String {
        let seen = &self.seen;
        let text = match self.code.as_str() {
            "I1" => fusion_i18n::t!(
                "it shares the {seen} namespace with this machine",
                "comparte con este equipo el espacio de nombres {seen}"
            ),
            "I2" => fusion_i18n::t!("it can write to {seen}", "puede escribir en {seen}"),
            "I3" => fusion_i18n::t!(
                "it keeps permissions it should not have: {seen}",
                "conserva permisos que no debería tener: {seen}"
            ),
            "I4" => fusion_i18n::t!(
                "it sees what should be hidden: {seen}",
                "ve lo que debería estar oculto: {seen}"
            ),
            "I5" => fusion_i18n::t!(
                "it receives something open from the Worker: {seen}",
                "recibe algo abierto del Worker: {seen}"
            ),
            "I6" => fusion_i18n::t!(
                "it can use the keys this session keeps in the kernel (Kerberos, network folders)",
                "puede usar las claves que esta sesión guarda en el núcleo (Kerberos, carpetas de red)"
            ),
            "C1" => fusion_i18n::t!(
                "it read a file of the Worker: {seen}",
                "ha leído un archivo del Worker: {seen}"
            ),
            "C2" => fusion_i18n::t!("it wrote to {seen}", "ha escrito en {seen}"),
            "C3" => fusion_i18n::t!(
                "it cannot write its results: {seen}",
                "no puede escribir sus resultados: {seen}"
            ),
            "C4" => fusion_i18n::t!(
                "it reached a connection of this machine: {seen}",
                "ha llegado a una conexión de este equipo: {seen}"
            ),
            "C5" => fusion_i18n::t!(
                "it sees this machine's processes",
                "ve los procesos de este equipo"
            ),
            "C6" => fusion_i18n::t!(
                "it sees the Worker's variables",
                "ve las variables del Worker"
            ),
            "N1" => fusion_i18n::t!(
                "bubblewrap did not create its own {seen} namespace (the rest is isolated)",
                "bubblewrap no ha creado su propio espacio de nombres {seen} (lo demás está aislado)"
            ),
            "N2" => fusion_i18n::t!(
                "your home folder is in an unusual place and shows read-only: {seen}",
                "tu carpeta personal está en un sitio poco habitual y se ve, solo para leer: {seen}"
            ),
            "N3" => fusion_i18n::t!(
                "there is no room left for its results: {seen}",
                "no queda sitio para sus resultados: {seen}"
            ),
            _ => seen.clone(),
        };
        format!("{text} ({})", self.code)
    }
}

/// What the sandbox should be like.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Expected {
    /// This process's namespaces, to compare.
    outer: BTreeMap<String, String>,
    /// Capabilities asked for (`--cap-add`), as a mask.
    caps: u64,
    /// Where it may write: its results and the folders emptied for it.
    writable: Vec<PathBuf>,
    /// Folders emptied, and not shown again on purpose, with the device each
    /// one is on outside.
    hidden: Vec<(PathBuf, u64)>,
    /// The Worker's data folder (its key, other jobs): device and inode.
    data: Option<(PathBuf, u64, u64)>,
    /// The kernel keyring of the session that started the Worker, if any.
    keyring: Option<i64>,
    /// Whether it has a /proc of its own (the compiler's has none).
    proc: bool,
    attempts: Option<Attempts>,
}

/// Ways out tried at start-up.
#[derive(Debug, Serialize, Deserialize)]
struct Attempts {
    bait: PathBuf,
    home: Option<(PathBuf, u64, u64)>,
    port: u16,
    socket: String,
    read_only: Vec<PathBuf>,
    output: PathBuf,
}

/// What is read from inside.
#[derive(Debug, Default)]
struct Facts {
    namespaces: BTreeMap<String, String>,
    caps: u64,
    no_new_privs: bool,
    /// Mount points that are really writable now (not one under another).
    writable: Vec<PathBuf>,
    /// Of [`Expected::hidden`], those that are not an empty folder of its own.
    shown: Vec<PathBuf>,
    /// Open files besides input, output and errors.
    files: Vec<String>,
    terminal: bool,
    /// Interfaces with a way to somewhere.
    routes: Vec<String>,
    own_proc: bool,
    keyring: Option<i64>,
}

fn judge(facts: &Facts, expected: &Expected) -> Vec<Finding> {
    let mut found = Vec::new();
    for name in NAMESPACES {
        let inside = facts.namespaces.get(*name);
        if inside.is_none() || inside == expected.outer.get(*name) {
            // Without a user namespace (a setuid bubblewrap) or a cgroup one
            // the other barriers are the same.
            let code = if matches!(*name, "user" | "cgroup") {
                "N1"
            } else {
                "I1"
            };
            found.push(Finding::new(code, *name));
        }
    }
    for path in &facts.writable {
        let asked = expected.writable.contains(path)
            || path.starts_with("/dev")
            || path.starts_with("/proc");
        if !asked {
            found.push(Finding::new("I2", path.display().to_string()));
        }
    }
    let extra = facts.caps & !expected.caps;
    if extra != 0 {
        found.push(Finding::new("I3", format!("{extra:#x}")));
    }
    if !facts.no_new_privs {
        found.push(Finding::new("I3", "no_new_privs = 0"));
    }
    for path in &facts.shown {
        found.push(Finding::new("I4", path.display().to_string()));
    }
    for file in &facts.files {
        found.push(Finding::new("I5", file.clone()));
    }
    if facts.terminal {
        found.push(Finding::new("I5", "/dev/tty"));
    }
    for name in &facts.routes {
        found.push(Finding::new("C4", name.clone()));
    }
    if facts.keyring.is_some() && facts.keyring == expected.keyring {
        found.push(Finding::new("I6", ""));
    }
    if expected.proc && !facts.own_proc {
        found.push(Finding::new("C5", ""));
    }
    found
}

/// The only things of this machine that any of Fusion's sandboxes writes to.
const WRITABLE: &[&str] = &[
    crate::sandbox::OUTPUT,
    fusion_build::remote::SANDBOX_WORK,
    crate::net::SOCKET,
];

/// What to expect of the sandbox these arguments (before `--`) make.
fn expected(args: &[OsString]) -> Expected {
    let mut expected = Expected {
        outer: namespaces(),
        keyring: session_keyring(),
        proc: args.iter().any(|arg| arg == "--proc"),
        ..Expected::default()
    };
    let mut whole_system = false;
    let mut shown = Vec::new();
    let folder = |path: &Path| {
        let seen = std::fs::metadata(path).ok()?;
        seen.is_dir().then(|| (seen.dev(), seen.ino()))
    };
    let mut index = 0;
    while let Some(flag) = args.get(index).and_then(|arg| arg.to_str()) {
        let at = |step: usize| {
            args.get(index + step)
                .map(PathBuf::from)
                .unwrap_or_default()
        };
        index += match flag {
            "--tmpfs" => {
                // Over one shown before.
                shown.retain(|path| *path != at(1));
                expected.writable.push(at(1));
                2
            }
            "--ro-bind" | "--bind" | "--dev-bind" => {
                let target = at(2);
                whole_system |= target == Path::new("/");
                if target == Path::new(crate::sandbox::OUTPUT) {
                    // data/jobs/<id>/out
                    let data = at(1).ancestors().nth(3).map(Path::to_owned);
                    expected.data = data.and_then(|data| {
                        let data = std::fs::canonicalize(data).ok()?;
                        let (dev, ino) = folder(&data)?;
                        Some((data, dev, ino))
                    });
                }
                if WRITABLE.iter().any(|path| target == Path::new(path)) {
                    expected.writable.push(target);
                } else {
                    // Mounted where the link leads, if it is one.
                    shown.extend(std::fs::canonicalize(&target));
                    shown.push(target);
                }
                3
            }
            "--cap-add" => {
                // Only the one Fusion uses (see `join_network`).
                if args
                    .get(index + 1)
                    .is_some_and(|cap| cap == "CAP_NET_ADMIN")
                {
                    expected.caps |= 1 << 12;
                }
                2
            }
            "--setenv" => 3,
            "--dev" | "--proc" | "--chdir" | "--uid" | "--gid" | "--hostname" => 2,
            _ => 1,
        };
    }
    // Shown again after being emptied: the owner's `read_only`.
    expected.writable.retain(|path| !shown.contains(path));
    if whole_system {
        let data = expected.data.as_ref().map(|(data, ..)| data.as_path());
        expected.hidden = crate::sandbox::emptied(data)
            .into_iter()
            .filter(|path| !shown.contains(path))
            .filter_map(|path| Some((folder(&path)?.0, path)))
            .map(|(dev, path)| (path, dev))
            .collect();
    } else {
        // bubblewrap's own empty root, where the packed compiler is mounted.
        expected.writable.push("/".into());
    }
    expected
}

fn namespaces() -> BTreeMap<String, String> {
    NAMESPACES
        .iter()
        .filter_map(|name| {
            let link = std::fs::read_link(Path::new("/proc/self/ns").join(name)).ok()?;
            Some(((*name).to_owned(), link.to_string_lossy().into_owned()))
        })
        .collect()
}

/// A path of /proc/self/mountinfo, which writes spaces and such as \040.
fn mount_path(text: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let octal = (bytes[index] == b'\\')
            .then(|| text.get(index + 1..index + 4))
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        out.push(octal.unwrap_or(bytes[index]));
        index += if octal.is_some() { 4 } else { 1 };
    }
    OsString::from_vec(out).into()
}

/// Whether `path` is an empty folder of the sandbox's own, not the one that
/// is on the device `outside`, which may be a tmpfs too (/run).
fn emptied(path: &Path, outside: u64) -> std::io::Result<bool> {
    match std::fs::metadata(path) {
        Ok(seen) => Ok(seen.dev() != outside && statfs(path)?.filesystem_type() == TMPFS_MAGIC),
        // A link to one that was hidden: not there at all.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}

fn gather(expected: &Expected) -> anyhow::Result<Facts> {
    use anyhow::Context as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    // First: nothing opened here yet.
    let mut files = Vec::new();
    for entry in std::fs::read_dir("/proc/self/fd")? {
        let entry = entry?;
        let number: u32 = entry.file_name().to_string_lossy().parse()?;
        // The folder being read is an open file too, gone right after.
        if let Ok(to) = std::fs::read_link(entry.path()) {
            let own = to.starts_with("/proc") && to.ends_with("fd");
            if number > 2 && !own {
                files.push(format!("{number} -> {}", to.display()));
            }
        }
    }
    let status = std::fs::read_to_string("/proc/self/status").context("reading its status")?;
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
            .map(str::trim)
            .with_context(|| format!("{name} is not in its status"))
    };
    let mut caps = 0;
    for name in ["CapInh", "CapPrm", "CapEff", "CapAmb"] {
        caps |= u64::from_str_radix(field(name)?, 16)?;
    }
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").context("reading its mounts")?;
    let mut writable = Vec::new();
    for line in mounts.lines() {
        let mut fields = line.split(' ').skip(4);
        let (Some(path), Some(options)) = (fields.next(), fields.next()) else {
            continue;
        };
        if options.split(',').next() != Some("rw") {
            continue;
        }
        let path = mount_path(path);
        // Asked of the folder as it is seen: a mount may be under another.
        // O_PATH: does not wake an automount.
        let Ok(folder) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(&path)
        else {
            continue;
        };
        let read_only = match fstatvfs(&folder) {
            Ok(seen) => seen.flags().contains(FsFlags::ST_RDONLY),
            // Someone else's FUSE mount, or a dead one: closed to the job
            // too, which is this same user.
            Err(Errno::EPERM | Errno::EACCES | Errno::ENOTCONN) => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("looking at {}", path.display()));
            }
        };
        if !read_only && !writable.contains(&path) {
            writable.push(path);
        }
    }
    // Not the interfaces: with some modules (ipip, sit) the kernel puts its
    // own, going nowhere, in every new network.
    let table = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    let mut routes: Vec<String> = std::fs::read_to_string("/proc/net/route")
        .context("reading its network")?
        .lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().next())
        .chain(
            table("/proc/net/ipv6_route")
                .lines()
                .filter_map(|line| line.split_whitespace().last()),
        )
        .filter(|name| *name != "lo")
        .map(str::to_owned)
        .collect();
    routes.sort();
    routes.dedup();
    let mut shown = Vec::new();
    for (path, outside) in &expected.hidden {
        let own =
            emptied(path, *outside).with_context(|| format!("looking at {}", path.display()))?;
        if !own {
            shown.push(path.clone());
        }
    }
    if let Some((data, dev, ino)) = &expected.data {
        if std::fs::metadata(data).is_ok_and(|seen| (seen.dev(), seen.ino()) == (*dev, *ino)) {
            shown.push(data.clone());
        }
    }
    Ok(Facts {
        namespaces: namespaces(),
        caps,
        no_new_privs: field("NoNewPrivs")? == "1",
        writable,
        shown,
        files,
        terminal: std::fs::File::open("/dev/tty").is_ok(),
        routes,
        keyring: session_keyring(),
        own_proc: std::fs::read_link("/proc/self")
            .is_ok_and(|pid| pid == Path::new(&std::process::id().to_string())),
    })
}

/// A full disk says nothing about the sandbox.
fn no_room(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{QuotaExceeded, StorageFull};
    matches!(error.kind(), StorageFull | QuotaExceeded)
}

/// Tries to get out. Each way that works is a finding.
fn attempt(attempts: &Attempts) -> Vec<Finding> {
    use std::os::{linux::net::SocketAddrExt as _, unix::net};
    let mut found = Vec::new();
    if std::fs::read(&attempts.bait).is_ok() {
        found.push(Finding::new("C1", attempts.bait.display().to_string()));
    }
    if let Some((home, dev, ino)) = &attempts.home {
        if std::fs::metadata(home).is_ok_and(|seen| (seen.dev(), seen.ino()) == (*dev, *ino)) {
            found.push(Finding::new("N2", home.display().to_string()));
        }
    }
    for folder in &attempts.read_only {
        if std::fs::write(folder.join(".fusion-check"), "x").is_ok() {
            found.push(Finding::new("C2", folder.display().to_string()));
        }
    }
    if let Err(error) = std::fs::write(attempts.output.join("check"), "x") {
        let code = if no_room(&error) { "N3" } else { "C3" };
        found.push(Finding::new(code, error.to_string()));
    }
    let worker = std::net::SocketAddr::from(([127, 0, 0, 1], attempts.port));
    if std::net::TcpStream::connect_timeout(&worker, Duration::from_secs(1)).is_ok() {
        found.push(Finding::new("C4", worker.to_string()));
    }
    let abstract_socket = net::SocketAddr::from_abstract_name(&attempts.socket)
        .and_then(|address| net::UnixStream::connect_addr(&address));
    if abstract_socket.is_ok() {
        found.push(Finding::new("C4", format!("@{}", attempts.socket)));
    }
    if std::env::var_os(BAIT).is_some() {
        found.push(Finding::new("C6", ""));
    }
    found
}

/// Must be called first in `main`. When started as `<binary> __fusion-box
/// <expected>`, inside a sandbox, looks at it, writes what it found and
/// ends; otherwise returns at once.
pub fn maybe_run_isolation_check() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(CHECK_ARG)) {
        return;
    }
    let mut run = || -> anyhow::Result<Vec<Finding>> {
        let mut expected: Expected =
            serde_json::from_str(&args.next().unwrap_or_default().to_string_lossy())?;
        // /home may be a link (to /var/home): mounts are listed by real path.
        for path in &mut expected.writable {
            if let Ok(real) = std::fs::canonicalize(&*path) {
                *path = real;
            }
        }
        let mut found = judge(&gather(&expected)?, &expected);
        if let Some(attempts) = &expected.attempts {
            found.extend(attempt(attempts));
        }
        Ok(found)
    };
    match run() {
        Ok(found) => {
            println!("{}", serde_json::to_string(&found).expect("plain strings"));
            std::process::exit(0);
        }
        Err(error) => {
            eprintln!("{error:#}");
            std::process::exit(126);
        }
    }
}

/// The keyring of this process's session, if it has one.
#[allow(unsafe_code)]
fn session_keyring() -> Option<i64> {
    // SAFETY: integer arguments only; it touches no memory of ours.
    let id = unsafe {
        libc::syscall(
            libc::SYS_keyctl,
            libc::KEYCTL_GET_KEYRING_ID,
            libc::KEY_SPEC_SESSION_KEYRING,
            0,
        )
    };
    (id > 0).then_some(id)
}

/// For tests: this binary's arguments to say, run as a job, whether it can
/// use this process's session keyring ("I6" in its answer). None: it has none.
pub fn keyring_question() -> Option<[String; 2]> {
    let expected = Expected {
        keyring: Some(session_keyring()?),
        ..Expected::default()
    };
    let expected = serde_json::to_string(&expected).expect("plain data");
    Some([CHECK_ARG.to_owned(), expected])
}

/// Starts `command` (a sandbox) in a kernel keyring of its own: bubblewrap
/// leaves it the one of the session that started the Worker, with its keys.
#[allow(unsafe_code)]
pub fn own_keyring(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;
    let join = || {
        // SAFETY: a null name asks for a new one; no memory of ours is read.
        let id = unsafe {
            libc::syscall(
                libc::SYS_keyctl,
                libc::KEYCTL_JOIN_SESSION_KEYRING,
                std::ptr::null::<libc::c_char>(),
            )
        };
        let error = std::io::Error::last_os_error();
        // A kernel without keyrings, or a container that forbids them: to
        // what runs inside too.
        match error.raw_os_error() {
            _ if id >= 0 => Ok(()),
            Some(libc::ENOSYS | libc::EPERM) => Ok(()),
            _ => Err(error),
        }
    };
    // SAFETY: `join` only makes one system call and allocates nothing.
    unsafe { command.pre_exec(join) };
}

/// Looks at the sandbox `args` make (bubblewrap's arguments, up to `--`),
/// with `binary` (this Fusion) inside. An error is why it could not look:
/// a sandbox that cannot be checked is not used either.
pub fn inspect(binary: &Path, bwrap: &Path, args: &[OsString]) -> Result<Vec<Finding>, String> {
    run(binary, bwrap, args, None)
}

fn run(
    binary: &Path,
    bwrap: &Path,
    args: &[OsString],
    attempts: Option<Attempts>,
) -> Result<Vec<Finding>, String> {
    let own = args
        .iter()
        .position(|arg| arg == "--")
        .map_or(args, |end| &args[..end]);
    let expected = Expected {
        attempts,
        ..expected(own)
    };
    let mut command = Command::new(bwrap);
    command.args(own);
    // The compiler's sandbox has no /proc: this machine's, only to be able to
    // look. Not a new one, which a Docker container refuses to mount.
    if !expected.proc {
        command.args(["--ro-bind", "/proc", "/proc"]);
    }
    own_keyring(&mut command);
    let mut child = command
        .arg("--ro-bind")
        .arg(binary)
        .args([SHIM, "--", SHIM, CHECK_ARG])
        .arg(serde_json::to_string(&expected).map_err(|error| error.to_string())?)
        .env(BAIT, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("running bubblewrap: {error}"))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < LIMIT => std::thread::sleep(Duration::from_millis(1)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(fusion_i18n::t!(
                    "it did not answer in {} s",
                    "no ha contestado en {} s",
                    LIMIT.as_secs()
                ));
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    let (mut out, mut err) = (String::new(), String::new());
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut out);
    }
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut err);
    }
    if !status.success() {
        return Err(format!("{status}: {}", err.trim()));
    }
    serde_json::from_str(&out).map_err(|error| format!("{error}: {}", err.trim()))
}

/// The start-up check: the jobs' sandbox, or the compiler's (`units`), with
/// a throwaway job in `data_dir`, looked at and with every way out tried.
pub fn check(
    binary: &Path,
    bwrap: &Path,
    data_dir: &Path,
    units: bool,
) -> Result<Vec<Finding>, String> {
    use std::os::{linux::net::SocketAddrExt as _, unix::net};
    let prepare = || -> anyhow::Result<_> {
        let jobs = data_dir.join("jobs");
        std::fs::create_dir_all(&jobs)?;
        let job = tempfile::Builder::new()
            .prefix("sandbox-check-")
            .tempdir_in(&jobs)?;
        for dir in ["in", "out", "root"] {
            std::fs::create_dir(job.path().join(dir))?;
        }
        let bait = tempfile::NamedTempFile::new_in(data_dir)?;
        let tcp = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        let name = format!("fusion-check-{}", uuid::Uuid::new_v4());
        let unix = net::UnixListener::bind_addr(&net::SocketAddr::from_abstract_name(&name)?)?;
        let (args, read_only, output) = if units {
            // This system as the "package": this binary needs its libraries.
            let root = job.path().join("root");
            for top in ["usr", "bin", "sbin", "lib", "lib64", "lib32", "etc"] {
                let real = Path::new("/").join(top);
                if real.exists() {
                    std::os::unix::fs::symlink(&real, root.join(top))?;
                }
            }
            let manifest = fusion_build::toolchain::Manifest {
                kind: String::new(),
                driver: SHIM.to_owned(),
                arch: String::new(),
                version: String::new(),
                identity: String::new(),
                library_dirs: Vec::new(),
            };
            let (_, args) = fusion_build::remote::sandbox_command(
                bwrap,
                &root,
                &manifest,
                &[],
                &job.path().join("out"),
            )?;
            (
                args,
                vec!["/usr".into(), "/etc".into()],
                fusion_build::remote::SANDBOX_WORK.into(),
            )
        } else {
            let args =
                crate::sandbox::sandbox_args(Path::new("/"), job.path(), "check", "1", "1", &[]);
            (
                args,
                vec!["/usr".into(), "/etc".into(), crate::sandbox::INPUT.into()],
                crate::sandbox::OUTPUT.into(),
            )
        };
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .and_then(|home| {
                let seen = std::fs::metadata(&home).ok()?;
                Some((home, seen.dev(), seen.ino()))
            });
        let attempts = Attempts {
            bait: bait.path().to_owned(),
            home,
            port: tcp.local_addr()?.port(),
            socket: name,
            read_only,
            output,
        };
        Ok((args, attempts, (job, bait, tcp, unix)))
    };
    let (args, attempts, (job, _bait, _tcp, _unix)) = match prepare() {
        Ok(ready) => ready,
        // Each job's sandbox is looked at before it runs; a unit's is not.
        Err(error) if !units && error.downcast_ref().is_some_and(no_room) => {
            return Ok(vec![Finding::new("N3", error.to_string())]);
        }
        Err(error) => return Err(format!("{error:#}")),
    };
    let mut found = run(binary, bwrap, &args, Some(attempts))?;
    if !job.path().join("out/check").is_file()
        && !found.iter().any(|one| one.code == "C3" || one.code == "N3")
    {
        found.push(Finding::new("C3", "out/"));
    }
    Ok(found)
}

/// [`check`] as one answer: what to tell the owner, or why the sandbox is
/// not used.
pub fn verdict(result: Result<Vec<Finding>, String>) -> Result<Vec<String>, String> {
    let found = result.map_err(|error| {
        fusion_i18n::t!(
            "the sandbox could not be checked: {error}",
            "no se pudo comprobar la caja: {error}"
        )
    })?;
    let list = |problem: bool| {
        found
            .iter()
            .filter(|one| one.is_problem() == problem)
            .map(Finding::explain)
            .collect::<Vec<_>>()
    };
    let problems = list(true);
    if problems.is_empty() {
        return Ok(list(false));
    }
    let why = problems.join("; ");
    Err(fusion_i18n::t!(
        "the sandbox does not isolate: {why}",
        "la caja no aísla: {why}"
    ))
}

/// Files left open by whoever started the Worker (a terminal, an editor) stay
/// with the Worker: a job, in a sandbox or not, would receive them open.
pub fn keep_open_files_here() {
    use nix::fcntl::{FcntlArg, FdFlag, fcntl};
    let numbers: Vec<i32> = std::fs::read_dir("/proc/self/fd")
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    for number in numbers.into_iter().filter(|number| *number > 2) {
        // An error is the folder just read, closed already.
        let _ = fcntl(number, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC));
    }
}

/// The jobs' sandbox as a Worker with this data folder would find it: what
/// to tell its owner, or why it is not used (`fusion doctor`, `worker types`).
pub fn look(data_dir: &Path) -> Result<Vec<String>, String> {
    // As the Worker does: what this terminal left open is not its problem.
    keep_open_files_here();
    let bwrap = crate::sandbox::probe()?;
    let binary = std::env::current_exe().map_err(|error| error.to_string())?;
    if data_dir.is_dir() {
        return verdict(check(&binary, &bwrap, data_dir, false));
    }
    let aside = tempfile::tempdir().map_err(|error| error.to_string())?;
    verdict(check(&binary, &bwrap, aside.path(), false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<OsString> {
        text.split(' ').map(OsString::from).collect()
    }

    /// What was seen on the X280 (Mint, bubblewrap 0.9) in a good sandbox.
    fn good() -> (Facts, Expected) {
        let expected = expected(&args(
            "--unshare-all --ro-bind / / --tmpfs /home --tmpfs /run --bind /x/out /tmp/job/out --dev /dev --proc /proc",
        ));
        let facts = Facts {
            namespaces: NAMESPACES
                .iter()
                .map(|name| ((*name).to_owned(), "inside".to_owned()))
                .collect(),
            no_new_privs: true,
            writable: [
                "/home",
                "/run",
                "/tmp/job/out",
                "/dev",
                "/dev/null",
                "/proc",
            ]
            .map(PathBuf::from)
            .to_vec(),
            own_proc: true,
            ..Facts::default()
        };
        (facts, expected)
    }

    #[test]
    fn a_good_sandbox_has_nothing_to_say() {
        let (facts, expected) = good();
        assert_eq!(judge(&facts, &expected), []);
    }

    #[test]
    fn each_thing_that_opens_the_sandbox_is_told() {
        type Break = fn(&mut Facts, &mut Expected);
        let broken: &[(&str, Break)] = &[
            ("I1", |facts, expected| {
                facts.namespaces = expected.outer.clone();
            }),
            ("I2", |facts, _| facts.writable.push("/srv/datos".into())),
            ("I2", |facts, _| facts.writable.push("/".into())),
            ("I3", |facts, _| facts.caps = 1 << 21),
            ("I3", |facts, _| facts.no_new_privs = false),
            ("I4", |facts, _| facts.shown.push("/home".into())),
            ("I5", |facts, _| facts.files.push("9 -> /home/ana/x".into())),
            ("I5", |facts, _| facts.terminal = true),
            ("C4", |facts, _| facts.routes.push("eth0".into())),
            ("C5", |facts, _| facts.own_proc = false),
            ("I6", |facts, expected| {
                expected.keyring = Some(7);
                facts.keyring = Some(7);
            }),
        ];
        for (code, change) in broken {
            let (mut facts, mut expected) = good();
            change(&mut facts, &mut expected);
            let found = judge(&facts, &expected);
            assert!(
                found
                    .iter()
                    .any(|one| one.code == *code && one.is_problem()),
                "{code}: {found:?}"
            );
            assert!(verdict(Ok(found)).is_err());
        }
    }

    #[test]
    fn a_tmpfs_of_this_machine_is_not_an_emptied_folder() {
        let shm = Path::new("/dev/shm");
        let outside = std::fs::metadata(shm).expect("/dev/shm").dev();
        assert!(!emptied(shm, outside).expect("looked"));
        assert!(emptied(shm, outside + 1).expect("looked"));
        assert!(!emptied(Path::new("/usr"), outside).expect("looked"));
        assert!(emptied(Path::new("/no/such"), outside).expect("looked"));
        // Could not look (a file on the way) is not an answer.
        assert!(emptied(Path::new("/etc/passwd/x"), outside).is_err());
    }

    #[test]
    fn what_bubblewrap_could_not_create_is_only_told() {
        let (mut facts, expected) = good();
        facts.namespaces.remove("user");
        facts.namespaces.remove("cgroup");
        assert_eq!(
            verdict(Ok(judge(&facts, &expected))).map(|n| n.len()),
            Ok(2)
        );
        assert!(verdict(Err("no".into())).is_err());
    }

    #[test]
    fn only_what_a_job_needs_is_expected_writable() {
        let seen = expected(&args(
            "--bind / / --tmpfs /home --tmpfs /tmp --ro-bind /home /home --setenv A --tmpfs --bind /a /b --bind /x /tmp/job/out --cap-add CAP_NET_ADMIN",
        ));
        // /home is the owner's read_only: shown on purpose, and read-only.
        let hides = |path: &str| {
            seen.hidden
                .iter()
                .any(|(hidden, _)| hidden == Path::new(path))
        };
        assert!(!hides("/home"));
        assert!(hides("/tmp"));
        // Neither the whole system nor /b, however they were mounted.
        assert_eq!(seen.writable, ["/tmp", "/tmp/job/out"].map(PathBuf::from));
        assert_eq!(seen.caps, 1 << 12);
        // The compiler's sandbox starts from bubblewrap's empty root.
        assert!(
            expected(&args("--ro-bind /p/usr /usr"))
                .writable
                .contains(&PathBuf::from("/"))
        );
        assert_eq!(mount_path(r"/mnt/mi\040disco"), Path::new("/mnt/mi disco"));
    }
}
