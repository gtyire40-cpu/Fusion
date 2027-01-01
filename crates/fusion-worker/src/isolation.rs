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
    os::unix::{fs::MetadataExt as _, process::ExitStatusExt as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use crate::closed_root::ClosedRoot;
use fusion_resources::{CgroupManager, Controllers, Limits};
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
/// The same, for what goes over a limit on purpose (see [`load`]).
pub(crate) const LIMITS_ARG: &str = "__fusion-limits";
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
    pub(crate) fn new(code: &str, seen: impl Into<String>) -> Self {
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
            "L1" => fusion_i18n::t!(
                "memory is not held back: it went over its limit and the kernel did not stop it",
                "la memoria no se frena: pasó de su límite sin que el núcleo lo parara"
            ),
            "L2" => fusion_i18n::t!(
                "it can start more processes than its limit",
                "puede abrir más procesos que su límite"
            ),
            "L3" => fusion_i18n::t!(
                "the CPU is not held back over its quota",
                "la CPU no se frena por encima de su cuota"
            ),
            "L4" => fusion_i18n::t!(
                "the job was not inside its cgroup, where its limits are",
                "el trabajo no quedó dentro de su cgroup, donde están sus límites"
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
    let first = args.next();
    if first.as_deref() == Some(OsStr::new(LIMITS_ARG)) {
        let what = args.next().unwrap_or_default();
        std::process::exit(load(&what.to_string_lossy()));
    }
    if first.as_deref() != Some(OsStr::new(CHECK_ARG)) {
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
    // Also the system shown writable, the very thing I2 is about.
    let whole =
        |three: &[OsString]| (three[0] == "--ro-bind" || three[0] == "--bind") && three[2] == "/";
    if args.windows(3).any(whole) {
        return run(binary, bwrap, args, None);
    }
    // A closed root does not have the libraries this binary needs (none when
    // it is static, as the released ones): only to be able to look.
    let end = args.iter().position(|arg| arg == "--");
    let mut args = args[..end.unwrap_or(args.len())].to_vec();
    args.extend(own_libraries(binary)?);
    run(binary, bwrap, &args, None)
}

/// The mounts of the libraries of `binary`, always this Fusion.
fn own_libraries(binary: &Path) -> Result<Vec<OsString>, String> {
    static OWN: std::sync::OnceLock<Result<Vec<OsString>, String>> = std::sync::OnceLock::new();
    OWN.get_or_init(|| {
        crate::job_types::libraries(binary)
            .and_then(|own| ClosedRoot::only(&own))
            .map(|root| root.mounts())
            .map_err(|error| format!("{error:#}"))
    })
    .clone()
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
    let status = wait(&mut child, || false)?;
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

/// Waits for `child` to end, or stops it once `enough`.
fn wait(
    child: &mut std::process::Child,
    enough: impl Fn() -> bool,
) -> Result<std::process::ExitStatus, String> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if enough() => {
                let _ = child.kill();
                return child.wait().map_err(|error| error.to_string());
            }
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
    }
}

/// The limits this machine really applies to a job: their controller is
/// delegated, and going over them on purpose was stopped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Enforceable {
    pub memory: bool,
    pub cpu: bool,
    pub pids: bool,
}

/// What happened when each limit was gone over.
#[derive(Debug, Default)]
pub(crate) struct LimitOutcome {
    pub memory_killed: bool,
    pub oom_kills: u64,
    /// Without swap accounting it goes to swap instead of being killed: it
    /// reached its limit, and was held there.
    pub memory_held: bool,
    pub pids_refused: bool,
    pub throttled: u64,
}

pub(crate) fn judge_limits(
    controllers: Controllers,
    outcome: &LimitOutcome,
) -> (Enforceable, Vec<Finding>) {
    let mut found = Vec::new();
    // One that is not delegated has not failed: it is just not there.
    let mut works = |delegated: bool, worked: bool, code: &str| {
        if delegated && !worked {
            found.push(Finding::new(code, ""));
        }
        delegated && worked
    };
    let memory = (outcome.memory_killed && outcome.oom_kills > 0) || outcome.memory_held;
    let enforceable = Enforceable {
        memory: works(controllers.memory, memory, "L1"),
        pids: works(controllers.pids, outcome.pids_refused, "L2"),
        cpu: works(controllers.cpu, outcome.throttled > 0, "L3"),
    };
    (enforceable, found)
}

/// Goes over a limit on purpose (this binary, inside a trial cgroup).
fn load(what: &str) -> i32 {
    match what {
        "memory" => {
            let mut block = vec![0_u8; 128 << 20];
            for page in block.chunks_mut(4096) {
                page[0] = 1;
            }
            std::hint::black_box(&block);
            0
        }
        // 0: one was refused.
        "pids" => {
            for _ in 0..16 {
                let child = Command::new("/proc/self/exe")
                    .args([LIMITS_ARG, "sleep"])
                    .spawn();
                match child {
                    Ok(_) => {}
                    Err(error) if error.raw_os_error() == Some(libc::EAGAIN) => return 0,
                    Err(_) => return 2,
                }
            }
            1
        }
        "spin" => {
            let started = Instant::now();
            while started.elapsed() < LIMIT {
                std::hint::spin_loop();
            }
            0
        }
        "sleep" => {
            std::thread::sleep(Duration::from_secs(2));
            0
        }
        "look" => crate::limits::answer_look(std::env::args_os().nth(3).is_some()),
        _ => 126,
    }
}

/// L1-L3: goes over each limit in a cgroup of its own, started like a job,
/// and looks at whether the kernel stopped it. `broken`: with no limit set,
/// to see it fail. An error is why it could not be tried, which says nothing
/// of the limits.
pub(crate) fn force_limits(
    manager: &CgroupManager,
    binary: &Path,
    broken: bool,
) -> Result<(Enforceable, Vec<Finding>), String> {
    let set = |limits: Limits| {
        manager
            .create_trial(&if broken { Limits::default() } else { limits })
            .map_err(|error| format!("{error:#}"))
    };
    let cgroup = set(Limits {
        memory_max_bytes: Some(32 << 20),
        pids_max: Some(8),
        cpu_millicores: None,
    })?;
    let cgroup = crate::executor::CgroupGuard(Some(cgroup));
    let trial = cgroup.0.as_ref().expect("just made");
    let run = |what: &str, enough: &dyn Fn() -> bool| {
        let mut child = Command::new(binary)
            .arg(crate::JOB_EXEC_SHIM_ARG)
            .arg(trial.procs_file())
            .arg(binary)
            .args([LIMITS_ARG, what])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| error.to_string())?;
        wait(&mut child, enough)
    };
    let controllers = manager.controllers();
    let mut outcome = LimitOutcome::default();
    let odd = |what: &str, status: std::process::ExitStatus| Err(format!("{what}: {status}"));
    if controllers.memory {
        let status = run("memory", &|| false)?;
        outcome.memory_killed = status.signal() == Some(libc::SIGKILL);
        if !outcome.memory_killed && !status.success() {
            return odd("memory", status);
        }
        outcome.oom_kills = trial.count("memory.events", "oom_kill");
        // Someone else's kill (the whole machine without memory).
        if outcome.memory_killed && outcome.oom_kills == 0 {
            return odd("memory", status);
        }
        outcome.memory_held = !trial.path().join("memory.swap.max").exists()
            && trial.count("memory.events", "max") > 0;
    }
    if controllers.pids {
        let status = run("pids", &|| false)?;
        outcome.pids_refused = trial.count("pids.events", "max") > 0;
        // Refused by another limit (`ulimit -u`): this one was not reached.
        if !outcome.pids_refused && status.code() != Some(1) {
            return odd("pids", status);
        }
    }
    if controllers.cpu {
        // Only now: the others would take long with so little. It is the
        // least there is, so that a very busy machine gives it more.
        set(Limits {
            cpu_millicores: Some(10),
            ..Limits::default()
        })?;
        let throttled = || trial.count("cpu.stat", "nr_throttled");
        let used = || trial.cpu_usec().unwrap_or(0);
        let before = used();
        // In 20 s it may use 0.2 s. Less than one says nothing: a machine so
        // busy that it got none.
        let status = run("spin", &|| throttled() > 0 || used() - before > 1_000_000)?;
        outcome.throttled = throttled();
        if outcome.throttled == 0 && used() - before <= 1_000_000 {
            return odd("cpu", status);
        }
    }
    Ok(judge_limits(controllers, &outcome))
}

/// How things were when the sandbox and the limits were last looked at.
#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    /// The bubblewrap file: its inode and when it last changed.
    pub bwrap: Option<(u64, i64, i64)>,
    /// How long this machine has been suspended since it started.
    pub asleep: Duration,
    pub at: Instant,
}

impl Snapshot {
    fn now(bwrap: Option<&Path>) -> Self {
        Self {
            bwrap: bwrap
                .and_then(|path| std::fs::metadata(path).ok())
                .map(|seen| (seen.ino(), seen.ctime(), seen.ctime_nsec())),
            asleep: crate::time_asleep(),
            at: Instant::now(),
        }
    }
}

/// Why to look again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Due {
    /// It could not be looked at last time.
    Pending,
    /// bubblewrap is another one. Not the kernel: a new one starts the
    /// Worker again, which looks when it starts.
    Changed,
    Resumed,
    Daily,
}

impl Due {
    fn explain(self) -> String {
        match self {
            Self::Pending => {
                fusion_i18n::t!("last time it could not be done", "la última vez no se pudo")
            }
            Self::Changed => {
                fusion_i18n::t!("bubblewrap has changed", "bubblewrap ha cambiado")
            }
            Self::Resumed => {
                fusion_i18n::t!("back from a suspension", "al volver de una suspensión")
            }
            Self::Daily => fusion_i18n::t!("once a day", "una vez al día"),
        }
    }
}

pub(crate) fn due(last: Option<&Snapshot>, now: &Snapshot) -> Option<Due> {
    let Some(last) = last else {
        return Some(Due::Pending);
    };
    if now.bwrap != last.bwrap {
        Some(Due::Changed)
    } else if now.asleep.saturating_sub(last.asleep) >= Duration::from_secs(30) {
        Some(Due::Resumed)
    } else if now.at.duration_since(last.at) >= Duration::from_secs(24 * 3600) {
        Some(Due::Daily)
    } else {
        None
    }
}

/// Looks again at the sandbox and the limits while the Worker runs, when
/// [`due`]. `looked`: whether the limits could be tried when it started.
pub(crate) async fn keep_looking(
    registry: std::sync::Arc<crate::job_types::JobRegistry>,
    cgroups: Option<CgroupManager>,
    data_dir: PathBuf,
    looked: bool,
) {
    let bwrap = registry.sandbox_program().map(Path::to_owned);
    if bwrap.is_none() && cgroups.is_none() {
        return;
    }
    let mut last = looked.then(|| Snapshot::now(bwrap.as_deref()));
    let mut failed = 0;
    let mut wait = Duration::from_secs(if looked { 600 } else { 60 });
    loop {
        tokio::time::sleep(wait).await;
        wait = Duration::from_secs(600);
        let now = Snapshot::now(bwrap.as_deref());
        let Some(why) = due(last.as_ref(), &now) else {
            continue;
        };
        let (with, manager, dir) = (bwrap.clone(), cgroups.clone(), data_dir.clone());
        let seen = tokio::task::spawn_blocking(move || {
            let binary = crate::net::shim_binary(&dir).map_err(|error| error.to_string());
            let sandbox = with.map(|bwrap| {
                let binary = binary.clone()?;
                check(&binary, &bwrap, &dir, false)
            });
            let limits = manager.map(|manager| force_limits(&manager, &binary?, false));
            (sandbox, limits)
        })
        .await;
        let Ok((sandbox, limits)) = seen else {
            continue;
        };
        let why = why.explain();
        say!(
            "{}",
            fusion_i18n::t!(
                "Sandbox and limits looked at again: {why}.",
                "Caja y límites comprobados otra vez: {why}."
            )
        );
        let mut looked = true;
        if let Some(result) = sandbox {
            looked &= result.is_ok();
            registry.all_checked(result.is_ok(), &verdict(result).map(drop));
        }
        if let Some(result) = limits {
            looked &= result.is_ok();
            failed = if result.is_ok() { 0 } else { failed + 1 };
            registry.limits_checked(result, failed);
        }
        last = looked.then_some(now);
    }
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
            let args = crate::sandbox::sandbox_args(
                Path::new("/"),
                job.path(),
                "check",
                "1",
                "1",
                &[],
                None,
            );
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
    fn limits_count_only_when_their_test_passed() {
        let all = Controllers {
            cpu: true,
            memory: true,
            pids: true,
        };
        let good = || LimitOutcome {
            memory_killed: true,
            oom_kills: 1,
            pids_refused: true,
            throttled: 3,
            ..LimitOutcome::default()
        };
        let works = Enforceable {
            memory: true,
            cpu: true,
            pids: true,
        };
        assert_eq!(judge_limits(all, &good()), (works, Vec::new()));
        type Break = fn(&mut LimitOutcome);
        let broken: [(&str, Break, Enforceable); 4] = [
            (
                "L1",
                |seen| seen.memory_killed = false,
                Enforceable {
                    memory: false,
                    ..works
                },
            ),
            // Killed by something else.
            (
                "L1",
                |seen| seen.oom_kills = 0,
                Enforceable {
                    memory: false,
                    ..works
                },
            ),
            (
                "L2",
                |seen| seen.pids_refused = false,
                Enforceable {
                    pids: false,
                    ..works
                },
            ),
            (
                "L3",
                |seen| seen.throttled = 0,
                Enforceable {
                    cpu: false,
                    ..works
                },
            ),
        ];
        for (code, change, left) in broken {
            let mut seen = good();
            change(&mut seen);
            let (now, found) = judge_limits(all, &seen);
            assert_eq!(now, left, "{code}");
            assert_eq!(found.len(), 1, "{code}: {found:?}");
            assert!(found[0].is_problem() && found[0].code == code, "{found:?}");
            let text = found[0].explain();
            assert!(text.ends_with(&format!(" ({code})")), "{text}");
        }
        // Without swap accounting it is not killed, but it is held.
        let mut swapped = good();
        (swapped.memory_killed, swapped.oom_kills) = (false, 0);
        swapped.memory_held = true;
        assert_eq!(judge_limits(all, &swapped), (works, Vec::new()));
        // A controller that is not there is not a failure of the test.
        let none = judge_limits(Controllers::default(), &LimitOutcome::default());
        assert_eq!(none, (Enforceable::default(), Vec::new()));
    }

    #[test]
    fn the_sandbox_is_checked_again_when_something_changed() {
        let last = Snapshot {
            bwrap: Some((1, 2, 3)),
            asleep: Duration::from_secs(100),
            at: Instant::now(),
        };
        let after = |change: fn(&mut Snapshot)| {
            let mut now = last.clone();
            now.at += Duration::from_secs(3600);
            change(&mut now);
            due(Some(&last), &now)
        };
        assert_eq!(after(|_| {}), None);
        assert_eq!(after(|now| now.bwrap = Some((9, 2, 3))), Some(Due::Changed));
        assert_eq!(
            after(|now| now.asleep += Duration::from_secs(60)),
            Some(Due::Resumed)
        );
        assert_eq!(
            after(|now| now.at += Duration::from_secs(23 * 3600)),
            Some(Due::Daily)
        );
        assert_eq!(due(None, &last), Some(Due::Pending));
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
