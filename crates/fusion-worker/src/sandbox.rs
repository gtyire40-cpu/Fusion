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

const HIDDEN: &[&str] = &[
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
        "--ro-bind",
        "/",
        "/",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    for var in THREAD_VARS {
        let value = thread_value(var, threads, library_threads);
        args.extend(["--setenv".into(), (*var).into(), value.into()]);
    }
    let mut tmpfs = |path: &Path| {
        args.push("--tmpfs".into());
        args.push(path.as_os_str().to_owned());
    };
    for hidden in HIDDEN {
        if Path::new(hidden).is_dir() {
            tmpfs(Path::new(hidden));
        }
    }
    // The Worker's data folder (its key, other jobs), wherever it is.
    // Not when it is inside a hidden folder already: the empty folders on
    // the way to it would show (e.g. the owner's name in /home).
    if let Some(data) = work_dir.parent().and_then(Path::parent) {
        let hidden = HIDDEN.iter().any(|hidden| data.starts_with(hidden));
        if !hidden && data.components().count() > 1 && data.is_dir() {
            tmpfs(data);
        }
    }
    // The program's folder, which may be in a hidden one (e.g. Blender
    // downloaded into a home; /opt and /usr are not hidden).
    // A program right in a hidden folder or a home (/home/ana/blender)
    // gets only its own file: its folder would be the whole home.
    if let Some(install) = program.parent() {
        let broad = install.parent().is_none()
            || HIDDEN.iter().any(|hidden| install == Path::new(hidden))
            || install.parent() == Some(Path::new("/home"));
        let shown = if broad { program } else { install };
        args.extend(["--ro-bind".into(), shown.into(), shown.into()]);
    }
    for shown in read_only {
        args.extend(["--ro-bind".into(), shown.into(), shown.into()]);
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

/// Whether `path` is in a folder the sandbox empties.
pub fn hidden(path: &Path) -> bool {
    HIDDEN.iter().any(|hidden| path.starts_with(hidden))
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
        assert!(hidden(Path::new("/home/ana/bin/blender")));
        assert!(!hidden(Path::new("/bin/sh")));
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
