//! Alfa 1a: the sandbox a job type runs in with `"sandbox": true` (and the
//! Blender adapter always), built with bubblewrap. For any program.
//!
//! No network, the system read-only, and none of the owner's folders: the
//! homes, /root, /run, /var, /mnt, /media and /srv are empty, and so is the
//! Worker's own data folder. The program sees its own folder read-only, the
//! job's inputs read-only at [`INPUT`] and a writable [`OUTPUT`], and runs
//! in their parent, so `in/` and `out/` work as outside the sandbox.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use crate::closed_root::ClosedRoot;

/// Where the job's in/ is seen inside the sandbox.
pub const INPUT: &str = "/tmp/job/in";
/// Where the job's out/ is seen inside the sandbox.
pub const OUTPUT: &str = "/tmp/job/out";
/// Set to the threads a job may really use (its CPU limit, not `nproc`,
/// which inside a quota still counts every CPU): OpenMP and the BLAS
/// libraries read them, and any program can read `FUSION_THREADS`.
pub const THREAD_VARS: &[&str] = &[
    "OMP_NUM_THREADS",
    "OPENBLAS_NUM_THREADS",
    "MKL_NUM_THREADS",
    "FUSION_THREADS",
];

/// The value of one of THREAD_VARS: FUSION_THREADS is the job's threads,
/// the libraries' ones what the type gives them (`inner_threads`).
pub fn thread_value<'a>(var: &str, threads: &'a str, library_threads: &'a str) -> &'a str {
    if var == "FUSION_THREADS" {
        threads
    } else {
        library_threads
    }
}

pub(crate) const HIDDEN: &[&str] = &[
    "/home",
    "/root",
    "/run",
    "/tmp",
    "/var",
    "/mnt",
    "/media",
    "/srv",
    // Energy counters (RAPL): fine-grained power leaks other programs' data (CVE-2020-8694).
    "/sys/devices/virtual/powercap",
];

/// The bubblewrap that runs job sandboxes here, if it can: the namespaces
/// and mounts of [`sandbox_args`], /proc included, which some systems (a
/// Docker container) refuse even where compilation units' sandbox works.
/// Without it a Worker would offer sandboxed types whose jobs all fail.
pub fn probe() -> Result<PathBuf, String> {
    let bwrap = fusion_build::remote::probe_sandbox()?;
    let output = std::process::Command::new(&bwrap)
        .args(["--unshare-all", "--die-with-parent", "--new-session"])
        .args(["--ro-bind", "/", "/", "--tmpfs", "/tmp"])
        .args(["--dev", "/dev", "--proc", "/proc", "/bin/true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("running bubblewrap: {error}"))?;
    if output.status.success() {
        Ok(bwrap)
    } else {
        Err(format!(
            "bubblewrap cannot create a job sandbox on this system: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// The bubblewrap arguments, up to and including `--`, to run `program`
/// (already resolved) for the job in `work_dir`, which is inside the
/// Worker's data folder.
/// `read_only`: more folders shown read-only (the job type's `read_only`).
pub fn sandbox_args(
    program: &Path,
    work_dir: &Path,
    job_id: &str,
    threads: &str,
    library_threads: &str,
    read_only: &[PathBuf],
    root: Option<&ClosedRoot>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/bin:/bin",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "TMPDIR",
        "/tmp",
        "--setenv",
        "LANG",
        "C.UTF-8",
        "--setenv",
        "FUSION_JOB_ID",
        job_id,
    ]
    .iter()
    .map(OsString::from)
    .collect();
    for var in THREAD_VARS {
        let value = thread_value(var, threads, library_threads);
        args.extend(["--setenv".into(), (*var).into(), value.into()]);
    }
    match root {
        Some(root) => {
            args.extend(["--unsetenv".into(), "FUSION_JOB_ID".into()]);
            args.extend(root.args());
            args.extend(["--tmpfs".into(), "/tmp".into()]);
        }
        None => whole_system(&mut args, program, work_dir, read_only),
    }
    for (flag, from, to) in [
        ("--ro-bind", work_dir.join("in"), PathBuf::from(INPUT)),
        ("--bind", work_dir.join("out"), PathBuf::from(OUTPUT)),
    ] {
        args.extend([flag.into(), from.into(), to.into()]);
    }
    args.extend(
        [
            "--dev", "/dev", "--proc", "/proc", "--chdir", "/tmp/job", "--",
        ]
        .iter()
        .map(OsString::from),
    );
    args
}

/// The system read-only, without the owner's folders.
fn whole_system(args: &mut Vec<OsString>, program: &Path, work_dir: &Path, read_only: &[PathBuf]) {
    args.extend(["--ro-bind", "/", "/"].map(OsString::from));
    let mut tmpfs = |path: &Path| {
        args.push("--tmpfs".into());
        args.push(path.as_os_str().to_owned());
    };
    let data = work_dir.parent().and_then(Path::parent);
    for folder in emptied(data) {
        tmpfs(&folder);
    }
    // The program's folder, which may be in a hidden one (e.g. Blender
    // downloaded into a home; /opt and /usr are not hidden).
    // A program right in a hidden folder, a home (/home/ana/blender), the
    // folders of every program's data and settings (~/.local/share,
    // ~/.config: Fusion's keys too) or the Worker's data gets only its own
    // file: its folder would be all of it.
    // Compared by real path: /home may be a link to /data/home.
    let mut shows = Vec::new();
    if let Some(install) = program.parent() {
        let is = |path: &Path| install == path || install == real(path);
        let homes = Path::new("/home");
        let broad = install.parent().is_none()
            || HIDDEN.iter().any(|hidden| is(Path::new(hidden)))
            || install.parent() == Some(homes)
            || install.parent() == Some(&real(homes))
            || own_folders().iter().any(|own| own.starts_with(install))
            || data.is_some_and(is);
        let shown = if broad { program } else { install };
        args.extend(["--ro-bind".into(), shown.into(), shown.into()]);
        shows.push(shown.to_owned());
    }
    for shown in read_only {
        args.extend(["--ro-bind".into(), shown.into(), shown.into()]);
        shows.push(real(shown));
    }
    // Fusion's own folders (keys, other jobs) inside one just shown
    // (/opt/app/data): hidden again, over it.
    let own = data
        .map(real)
        .into_iter()
        .chain(own_folders().into_iter().skip(1));
    for own in own.collect::<std::collections::BTreeSet<_>>() {
        if own.is_dir() && shows.iter().any(|shown| own.starts_with(shown)) {
            args.extend(["--tmpfs".into(), own.into()]);
        }
    }
}

/// [`sandbox_args`] for `program` as it was given, which may be a link, and
/// the path to run after them.
pub fn wrap(
    program: &Path,
    work_dir: &Path,
    job_id: &str,
    threads: &str,
    library_threads: &str,
    read_only: &[PathBuf],
    root: Option<&ClosedRoot>,
) -> (Vec<OsString>, PathBuf) {
    let real = std::fs::canonicalize(program).unwrap_or_else(|_| program.into());
    // Fusion's own binary is mounted by join_network: no folder of
    // this machine to show for it ("/" has none).
    let ours = program == Path::new(crate::net::SHIM);
    let shown_program = if ours { Path::new("/") } else { real.as_path() };
    let mut wrapped = sandbox_args(
        shown_program,
        work_dir,
        job_id,
        threads,
        library_threads,
        read_only,
        root,
    );
    // Called by its own name: a multi-call program (busybox as
    // /bin/sh) acts on it. In a hidden folder the real file is
    // mounted there (bubblewrap cannot mount on a visible link).
    let called = called_as(program, &real);
    if root.is_some() {
        return (wrapped, called);
    }
    // A link inside a read_only folder (a venv's python) already
    // shows, and bubblewrap cannot mount through it.
    let shown = read_only.iter().any(|folder| called.starts_with(folder));
    if called != real && hidden(&called, work_dir.parent().and_then(Path::parent)) && !shown {
        let end = wrapped.pop();
        wrapped.extend([
            "--ro-bind".into(),
            real.into_os_string(),
            called.clone().into_os_string(),
        ]);
        wrapped.extend(end);
    }
    (wrapped, called)
}

fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.into())
}

/// The home first and, usually in it, the folders with Fusion's keys: the
/// Master's and the releases'. By real path.
pub(crate) fn own_folders() -> Vec<PathBuf> {
    [
        // First, also when there is none.
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .or(Some("/home".into())),
        fusion_network::default_data_dir().ok(),
        fusion_i18n::config_path().and_then(|file| Some(file.parent()?.to_owned())),
    ]
    .into_iter()
    .flatten()
    // The folder may not be there yet; the one it goes in is.
    .map(|own| match (own.parent(), own.file_name()) {
        (Some(above), Some(name)) if !own.exists() => real(above).join(name),
        _ => real(&own),
    })
    .collect()
}

/// The folders the sandbox empties: [`HIDDEN`] and, wherever they really
/// are, the owner's home, Fusion's folders and this Worker's data. Not one
/// inside another: the empty folders on the way to it would show (e.g. the
/// owner's name in /home).
pub(crate) fn emptied(data: Option<&Path>) -> Vec<PathBuf> {
    use std::os::unix::fs::MetadataExt as _;
    let mut folders: Vec<PathBuf> = HIDDEN
        .iter()
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .collect();
    let mut more = own_folders();
    // The home of a system user may be / or /usr/sbin.
    let me = nix::unistd::geteuid().as_raw();
    if !std::fs::metadata(&more[0]).is_ok_and(|seen| seen.uid() == me) {
        more.remove(0);
    }
    more.extend(data.map(real));
    // The one outside first.
    more.sort();
    for own in more {
        if own.is_dir() && own.parent().is_some() && !within(&own, &folders) {
            folders.push(own);
        }
    }
    folders
}

fn within(path: &Path, folders: &[PathBuf]) -> bool {
    folders
        .iter()
        .any(|folder| path.starts_with(folder) || path.starts_with(real(folder)))
}

/// Whether `path` is in a folder the sandbox of a Worker with this `data`
/// empties.
pub fn hidden(path: &Path, data: Option<&Path>) -> bool {
    within(path, &emptied(data))
}

/// The path to call `program` by inside the sandbox: its own file name in
/// its folder's real path (`real` is where the links lead).
pub fn called_as(program: &Path, real: &Path) -> PathBuf {
    program
        .parent()
        .and_then(|folder| std::fs::canonicalize(folder).ok())
        .zip(program.file_name())
        .map_or_else(|| real.to_owned(), |(folder, name)| folder.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_called_by_its_own_name() {
        let dir = tempfile::tempdir().expect("dir");
        let real = dir.path().join("busybox");
        std::fs::write(&real, "").expect("real");
        let link = dir.path().join("sh");
        std::os::unix::fs::symlink(&real, &link).expect("link");
        let real = std::fs::canonicalize(&real).expect("real");
        let called = called_as(&link, &real);
        assert_eq!(called.file_name().unwrap(), "sh");
        assert_eq!(called.parent(), real.parent());
        assert_eq!(called_as(&real, &real), real);
        assert!(hidden(Path::new("/home/ana/bin/blender"), None));
        assert!(!hidden(Path::new("/bin/sh"), None));
        // The data is a link to another disk: where it really is.
        let (disk, link) = (dir.path().join("disk"), dir.path().join("data"));
        std::fs::create_dir(&disk).expect("disk");
        std::os::unix::fs::symlink(&disk, &link).expect("link");
        let disk = std::fs::canonicalize(&disk).expect("real");
        assert!(hidden(&disk.join("node.key"), Some(&link)));
    }

    /// Among every program's data or settings (~/.local/share, ~/.local,
    /// ~/.config), or in Fusion's: only the program's file, not its folder.
    #[test]
    fn a_program_among_the_owners_data_shows_only_itself() {
        let own = fusion_network::default_data_dir().expect("HOME");
        let share = own.parent().expect("share");
        let share = std::fs::canonicalize(share).unwrap_or_else(|_| share.into());
        let config = fusion_i18n::config_path().expect("HOME");
        let config = config.ancestors().nth(2).expect("config");
        let config = std::fs::canonicalize(config).unwrap_or_else(|_| config.into());
        for (folder, alone) in [
            (config.clone(), true),
            (config.join("fusion"), true),
            (config.join("blender"), false),
            (share.join("fusion"), true),
            (share.clone(), true),
            (share.parent().expect("above").into(), true),
            (share.join("blender"), false),
        ] {
            let program = folder.join("app");
            let job = Path::new("/srv/fusion/jobs/1");
            let args = sandbox_args(&program, job, "1", "1", "1", &[], None);
            let shows = |path: &Path| {
                args.windows(2)
                    .any(|two| two == ["--ro-bind".as_ref(), path.as_os_str()])
            };
            assert_eq!(shows(&program), alone, "{}", program.display());
            assert_eq!(shows(&folder), !alone, "{}", program.display());
        }
    }

    /// Fusion's folders inside one shown by the type: hidden again after it.
    #[test]
    fn a_shown_folder_does_not_show_fusions_own() {
        let dir = tempfile::tempdir().expect("dir");
        let shown = std::fs::canonicalize(dir.path()).expect("real");
        let data = shown.join("data");
        std::fs::create_dir(&data).expect("data");
        let job = data.join("jobs/1");
        let shows = [shown.clone()];
        let args = sandbox_args(
            Path::new("/usr/bin/true"),
            &job,
            "1",
            "1",
            "1",
            &shows,
            None,
        );
        let at = |flag: &str, path: &Path| {
            args.windows(2)
                .rposition(|two| two == [flag.as_ref(), path.as_os_str()])
        };
        assert!(at("--ro-bind", &shown).expect("shown") < at("--tmpfs", &data).expect("hidden"));
    }

    #[test]
    fn the_sandbox_hides_the_owner_and_has_no_network() {
        let args = sandbox_args(
            Path::new("/opt/blender/blender"),
            Path::new("/home/ana/.local/share/fusion/jobs/1234"),
            "1234",
            "2",
            "1",
            &[PathBuf::from("/home/ana/venv")],
            None,
        );
        let text: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let joined = text.join(" ");
        assert!(joined.starts_with("--unshare-all"), "{joined}");
        assert!(joined.contains("--clearenv"));
        // inner_threads 1: the libraries get it, the job its own 2.
        assert!(joined.contains("--setenv OMP_NUM_THREADS 1"), "{joined}");
        assert!(
            joined.contains("--setenv OPENBLAS_NUM_THREADS 1"),
            "{joined}"
        );
        assert!(joined.contains("--setenv FUSION_THREADS 2"), "{joined}");
        if Path::new("/home").is_dir() {
            assert!(joined.contains("--tmpfs /home"), "{joined}");
        }
        if Path::new("/sys/devices/virtual/powercap").is_dir() {
            assert!(joined.contains("--tmpfs /sys/devices/virtual/powercap"));
        }
        assert!(joined.contains("--ro-bind /opt/blender /opt/blender"));
        assert!(joined.contains("--ro-bind /home/ana/venv /home/ana/venv"));
        assert!(joined.contains(&format!(
            "--ro-bind /home/ana/.local/share/fusion/jobs/1234/in {INPUT}"
        )));
        assert!(joined.contains(&format!(
            "--bind /home/ana/.local/share/fusion/jobs/1234/out {OUTPUT}"
        )));
        assert_eq!(text.last().unwrap(), "--");
        // Its data folder is in a hidden home already: no path to it shows.
        assert!(!joined.contains("--tmpfs /home/ana"), "{joined}");
    }

    #[test]
    fn a_program_right_in_a_home_does_not_show_the_home() {
        let joined = |program: &str| {
            sandbox_args(
                Path::new(program),
                Path::new("/data/jobs/1"),
                "1",
                "1",
                "1",
                &[],
                None,
            )
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ")
        };
        let home = joined("/home/ana/blender");
        assert!(home.contains("--ro-bind /home/ana/blender /home/ana/blender"));
        assert!(!home.contains("--ro-bind /home/ana /home/ana"), "{home}");
        assert!(joined("/root/tool").contains("--ro-bind /root/tool /root/tool"));
        assert!(
            joined("/home/ana/blender-4.2/blender")
                .contains("--ro-bind /home/ana/blender-4.2 /home/ana/blender-4.2")
        );
    }
}
