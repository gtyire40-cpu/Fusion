//! Phase 4b: one compilation unit compiled on a Worker with the Master's
//! packed compiler, in a bubblewrap sandbox, end to end with real processes.
//!
//! Where bubblewrap cannot create a sandbox (containers, Flatpak, kernels
//! without user namespaces) the same tests check that the Master explains
//! why instead. Skipped without gcc.

mod common;

use std::{fs, path::Path, process::Command};

use common::{BINARY, start_master, start_worker};

fn gcc_available() -> bool {
    Command::new("gcc")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn unit_compile(data_dir: &Path, project: &Path, args: &[&str]) -> (bool, String) {
    let output = Command::new(BINARY)
        .current_dir(project)
        .args(["unit", "compile", "--node", "e2e-worker", "--data-dir"])
        .arg(data_dir)
        .args(args)
        .output()
        .expect("fusion unit compile");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// `fusion unit calibrate`, with its own cache so the user's is untouched.
fn calibrate(data_dir: &Path, cache: &Path) -> (bool, String, String) {
    let output = Command::new(BINARY)
        .env("FUSION_CACHE_DIR", cache)
        .args(["unit", "calibrate", "--node", "e2e-worker", "--data-dir"])
        .arg(data_dir)
        .output()
        .expect("fusion unit calibrate");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn a_unit_compiles_on_the_worker_like_it_does_here() {
    if !gcc_available() {
        eprintln!("skipped: needs gcc");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let project = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (_worker, _lines, _node_id, startup) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope", "--compile-units"],
    );
    fs::write(
        project.path().join("util.h"),
        "#define TWICE(x) ((x) * 2)\n",
    )
    .expect("header");
    fs::write(
        project.path().join("foo.c"),
        "#include \"util.h\"\nint foo(int x) { int unused; return TWICE(x); }\n",
    )
    .expect("source");
    fs::write(project.path().join("bad.c"), "int broken( { return 0; }\n").expect("bad");

    let (ok, stderr) = unit_compile(
        data_dir.path(),
        project.path(),
        &[
            "--check", "--", "gcc", "-O2", "-g", "-Wall", "-c", "foo.c", "-o", "foo.o",
        ],
    );
    match fusion_build::remote::probe_sandbox() {
        Ok(_) => {
            assert!(startup.contains("Compilation units: enabled"), "{startup}");
            assert!(ok, "{stderr}");
            assert!(stderr.contains("Compiled on e2e-worker"), "{stderr}");
            assert!(
                stderr.contains("Identical to a local compilation"),
                "{stderr}"
            );
            // The compiler's warning comes back from the Worker.
            assert!(stderr.contains("unused"), "{stderr}");
            assert!(project.path().join("foo.o").exists());
            // An error in the code is the compiler's verdict, shown as is.
            let (ok, stderr) = unit_compile(
                data_dir.path(),
                project.path(),
                &["--", "gcc", "-O2", "-c", "bad.c", "-o", "bad.o"],
            );
            assert!(!ok);
            assert!(stderr.contains("bad.c"), "{stderr}");
            assert!(!stderr.contains("could not compile on"), "{stderr}");
            assert!(!project.path().join("bad.o").exists());
            // Calibration: the same unit timed in the Worker's sandbox and
            // here, with the same compiler.
            let cache = tempfile::tempdir().expect("cache");
            let (ok, stdout, stderr) = calibrate(data_dir.path(), cache.path());
            assert!(ok, "{stdout}{stderr}");
            assert!(stdout.contains("This machine: "), "{stdout}");
            assert!(stdout.contains("e2e-worker: "), "{stdout}");
            assert!(stdout.contains("with the same compiler"), "{stdout}");
            eprintln!("{stdout}");
        }
        Err(reason) => {
            // CI sets this where the sandbox must work: no silent fallback.
            assert!(
                std::env::var_os("FUSION_REQUIRE_SANDBOX").is_none(),
                "FUSION_REQUIRE_SANDBOX is set but: {reason}"
            );
            eprintln!("no sandbox here ({reason}): checking the explanation instead");
            // (The Worker's warning goes to its standard error.)
            assert!(!startup.contains("Compilation units: enabled"), "{startup}");
            assert!(!ok);
            assert!(
                stderr.contains("does not accept compilation units"),
                "{stderr}"
            );
            assert!(stderr.contains("bubblewrap"), "{stderr}");
            assert!(!project.path().join("foo.o").exists());
            let cache = tempfile::tempdir().expect("cache");
            let (ok, _, stderr) = calibrate(data_dir.path(), cache.path());
            assert!(!ok);
            assert!(
                stderr.contains("does not accept compilation units"),
                "{stderr}"
            );
        }
    }
}

#[test]
fn workers_that_did_not_opt_in_or_are_older_get_no_units() {
    if !gcc_available() {
        eprintln!("skipped: needs gcc");
        return;
    }
    let project = tempfile::tempdir().expect("tempdir");
    fs::write(
        project.path().join("foo.c"),
        "int foo(void) { return 1; }\n",
    )
    .expect("source");
    for (extra, expected) in [
        (vec![], "--compile-units"),
        (
            vec!["--compile-units", "--simulate-protocol", "2-2"],
            "older Fusion",
        ),
    ] {
        let data_dir = tempfile::tempdir().expect("tempdir");
        let worker_dir = tempfile::tempdir().expect("tempdir");
        let ports = common::free_ports();
        let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
        let mut args = vec!["--allow-unlimited", "--no-systemd-scope"];
        args.extend(extra);
        let (_worker, _lines, _node_id, _) = start_worker(
            data_dir.path(),
            worker_dir.path(),
            ports,
            &fingerprint,
            &args,
        );
        let (ok, stderr) = unit_compile(
            data_dir.path(),
            project.path(),
            &["--", "gcc", "-c", "foo.c", "-o", "foo.o"],
        );
        assert!(!ok);
        assert!(stderr.contains(expected), "{expected}: {stderr}");
        assert!(!project.path().join("foo.o").exists());
    }
}
