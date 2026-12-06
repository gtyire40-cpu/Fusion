//! Phase 4c: `fusion build` distributed by the Master between this machine
//! and a Worker, end to end with real processes.
//!
//! The objects must be byte for byte those of a build without Fusion, and
//! when the Worker can sandbox units some of them must be compiled there.
//! Where bubblewrap cannot create a sandbox the build still works, all of
//! it here. Skipped without gcc.

mod common;

use std::{fs, path::Path, process::Command};

use common::{BINARY, start_master, start_worker};

fn gcc_available() -> bool {
    Command::new("gcc")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// A C file with enough work for the compiler to take a moment.
fn source(index: usize) -> String {
    let mut text = format!("/* unit {index} */\nunsigned long seed{index} = {index};\n");
    for function in 0..40 {
        text.push_str(&format!(
            "unsigned long f{index}_{function}(unsigned long x) {{\n  \
             unsigned long acc = x ^ {};\n  \
             for (int k = 0; k < {}; k++) {{ acc = acc * {} + k; if (acc & 4) acc ^= acc >> 3; }}\n  \
             switch (acc % 5) {{ case 0: acc += seed{index}; break; case 1: acc <<= 2; break; \
             case 2: acc -= {function}; break; default: acc ^= 77; }}\n  \
             return acc;\n}}\n",
            index * 1000 + function,
            8 + function % 7,
            2 * function + 3
        ));
    }
    text
}

/// Runs the build script through `fusion build`; returns its error output.
fn fusion_build(project: &Path, data_dir: &Path, cache: &Path) -> String {
    let output = Command::new(BINARY)
        .current_dir(project)
        .env("FUSION_CACHE_DIR", cache)
        .env("LC_ALL", "C")
        .arg("build")
        .arg("--data-dir")
        .arg(data_dir)
        .args(["--", "sh", "build.sh"])
        .output()
        .expect("fusion build");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{stderr}");
    stderr
}

#[test]
fn a_build_is_shared_between_this_machine_and_a_worker() {
    if !gcc_available() {
        eprintln!("skipped: needs gcc");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let project = tempfile::tempdir().expect("tempdir");
    let cache = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (_worker, _lines, _node_id, _startup) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope", "--compile-units"],
    );

    // More units at once than this machine has threads, so that waiting
    // for a local slot is worse than sending some to the Worker.
    let threads = std::thread::available_parallelism().map_or(2, usize::from);
    let units = (2 * threads + 4).min(48);
    let names: Vec<String> = (0..units).map(|index| format!("u{index}")).collect();
    for (index, name) in names.iter().enumerate() {
        fs::write(project.path().join(format!("{name}.c")), source(index)).expect("source");
    }
    // A build that starts every compiler call at once, through `cc` in the
    // PATH like make does, and fails if any of them fails.
    let mut script = String::from("set -e\npids=\n");
    for name in &names {
        script.push_str(&format!(
            "cc -O2 -MMD -MP -c {name}.c -o {name}.o & pids=\"$pids $!\"\n"
        ));
    }
    script.push_str("for pid in $pids; do wait $pid; done\n");
    fs::write(project.path().join("build.sh"), script).expect("script");

    // The same objects compiled without Fusion.
    let reference = project.path().join("reference");
    fs::create_dir(&reference).expect("reference dir");
    for name in &names {
        let status = Command::new("cc")
            .current_dir(project.path())
            .args(["-O2", "-MMD", "-MP", "-c", &format!("{name}.c"), "-o"])
            .arg(reference.join(format!("{name}.o")))
            .status()
            .expect("cc");
        assert!(status.success());
    }
    // Objects byte for byte; dependency files name the object as the
    // build did (the reference ones name reference/…).
    let same_as_reference = |when: &str| {
        for name in &names {
            let object = format!("{name}.o");
            assert!(
                fs::read(project.path().join(&object)).expect("object")
                    == fs::read(reference.join(&object)).expect("reference object"),
                "{object} differs from the build without Fusion ({when})"
            );
            let deps = format!("{name}.d");
            let expected = fs::read_to_string(reference.join(&deps))
                .expect("reference deps")
                .replace(&format!("{}/", reference.display()), "");
            assert_eq!(
                fs::read_to_string(project.path().join(&deps)).expect("deps"),
                expected,
                "{deps} differs from the build without Fusion ({when})"
            );
        }
    };

    let report = fusion_build(project.path(), data_dir.path(), cache.path());
    eprintln!("{report}");
    assert!(
        report.contains("the Master on this machine distributes"),
        "{report}"
    );
    assert!(
        report.contains(&format!(
            "{units} compilations: 0 from the cache, {units} compiled"
        )),
        "{report}"
    );
    same_as_reference("first build");
    match fusion_build::remote::probe_sandbox() {
        Ok(_) => assert!(report.contains("on e2e-worker"), "{report}"),
        Err(reason) => {
            assert!(
                std::env::var_os("FUSION_REQUIRE_SANDBOX").is_none(),
                "FUSION_REQUIRE_SANDBOX is set but: {reason}"
            );
            eprintln!("no sandbox here ({reason}): everything compiles here");
            assert!(!report.contains("on e2e-worker"), "{report}");
        }
    }

    // Again: the units compiled on the Worker are in the cache too.
    for name in &names {
        fs::remove_file(project.path().join(format!("{name}.o"))).expect("remove object");
    }
    let report = fusion_build(project.path(), data_dir.path(), cache.path());
    assert!(
        report.contains(&format!(
            "{units} compilations: {units} from the cache, 0 compiled"
        )),
        "{report}"
    );
    same_as_reference("from the cache");
}

#[test]
fn without_a_master_the_build_compiles_here() {
    if !gcc_available() {
        eprintln!("skipped: needs gcc");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let project = tempfile::tempdir().expect("tempdir");
    fs::write(project.path().join("a.c"), source(0)).expect("source");
    fs::write(project.path().join("build.sh"), "cc -O2 -c a.c -o a.o\n").expect("script");
    // An explicit data directory without a Master is a mistake to report.
    let output = Command::new(BINARY)
        .current_dir(project.path())
        .arg("build")
        .arg("--data-dir")
        .arg(data_dir.path())
        .args(["--", "sh", "build.sh"])
        .output()
        .expect("fusion build");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no Master running"), "{stderr}");

    // A Master socket nobody answers on (a Master that crashed): the build
    // says so and compiles here.
    let socket = data_dir.path().join("build.sock");
    drop(std::os::unix::net::UnixListener::bind(&socket).expect("socket"));
    let cache = tempfile::tempdir().expect("tempdir");
    let report = fusion_build(project.path(), data_dir.path(), cache.path());
    assert!(report.contains("no Master answers"), "{report}");
    assert!(
        report.contains("1 compilations: 0 from the cache, 1 compiled"),
        "{report}"
    );
    assert!(!report.contains(" here, "), "{report}");
    assert!(project.path().join("a.o").exists());

    // The Master stops in the middle of a build: compiler calls that were
    // told to use it compile here.
    fs::remove_file(project.path().join("a.o")).expect("remove object");
    let cache = tempfile::tempdir().expect("tempdir");
    let output = Command::new(BINARY)
        .current_dir(project.path())
        .env("FUSION_CACHE_DIR", cache.path())
        .env("FUSION_MASTER_SOCKET", &socket)
        .args(["cc", "cc", "-O2", "-c", "a.c", "-o", "a.o"])
        .output()
        .expect("fusion cc");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(project.path().join("a.o").exists());
}
