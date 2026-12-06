//! Phase 4c: `fusion build` distributed by the Master between this machine
//! and a Worker, end to end with real processes.
//!
//! The objects must be byte for byte those of a build without Fusion, and
//! when the Worker can sandbox units some of them must be compiled there.
//! Where bubblewrap cannot create a sandbox the build still works, all of
//! it here. Skipped without gcc.

mod common;

use std::{fs, path::Path, process::Command};

use common::{BINARY, read_until, start_master, start_named_worker, start_worker};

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

/// A project of `units` C files and a script that compiles them all at
/// once; returns the file names (without `.c`).
fn project(dir: &Path, units: usize, weight: usize) -> Vec<String> {
    let names: Vec<String> = (0..units).map(|index| format!("u{index}")).collect();
    for (index, name) in names.iter().enumerate() {
        let mut text = String::new();
        for part in 0..weight {
            text.push_str(&source(index * 100 + part).replace("seed", &format!("seed{part}_")));
        }
        fs::write(dir.join(format!("{name}.c")), text).expect("source");
    }
    let mut script = String::from("set -e\npids=\n");
    for name in &names {
        script.push_str(&format!(
            "cc -O2 -c {name}.c -o {name}.o & pids=\"$pids $!\"\n"
        ));
    }
    script.push_str("for pid in $pids; do wait $pid; done\n");
    fs::write(dir.join("build.sh"), script).expect("script");
    names
}

/// Two Workers share the build with this machine; one of them dies in the
/// middle of a build, which still ends well with the same objects.
#[test]
fn a_worker_that_dies_mid_build_does_not_break_it() {
    if !gcc_available() {
        eprintln!("skipped: needs gcc");
        return;
    }
    let sandbox = fusion_build::remote::probe_sandbox();
    if let Err(reason) = &sandbox {
        assert!(
            std::env::var_os("FUSION_REQUIRE_SANDBOX").is_none(),
            "FUSION_REQUIRE_SANDBOX is set but: {reason}"
        );
        eprintln!("skipped: no sandbox here ({reason})");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let project_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let worker_args = ["--allow-unlimited", "--no-systemd-scope", "--compile-units"];
    let dir_a = tempfile::tempdir().expect("tempdir");
    let (_worker_a, _lines_a, _, _) = start_named_worker(
        data_dir.path(),
        dir_a.path(),
        ports,
        &fingerprint,
        "e2e-a",
        &worker_args,
    );
    let dir_b = tempfile::tempdir().expect("tempdir");
    let (worker_b, lines_b, _, _) = start_named_worker(
        data_dir.path(),
        dir_b.path(),
        ports,
        &fingerprint,
        "e2e-b",
        &worker_args,
    );
    let threads = std::thread::available_parallelism().map_or(2, usize::from);
    let units = (3 * threads + 4).min(64);
    let names = project(project_dir.path(), units, 3);
    let reference = project_dir.path().join("reference");
    fs::create_dir(&reference).expect("reference dir");
    for name in &names {
        let status = Command::new("cc")
            .current_dir(project_dir.path())
            .args(["-O2", "-c", &format!("{name}.c"), "-o"])
            .arg(reference.join(format!("{name}.o")))
            .status()
            .expect("cc");
        assert!(status.success());
    }
    let same_as_reference = |when: &str| {
        for name in &names {
            let object = format!("{name}.o");
            assert!(
                fs::read(project_dir.path().join(&object)).expect("object")
                    == fs::read(reference.join(&object)).expect("reference object"),
                "{object} differs from the build without Fusion ({when})"
            );
        }
    };

    // First build: the compiler is packed and both Workers calibrated;
    // both get units.
    let cache = tempfile::tempdir().expect("tempdir");
    let report = fusion_build(project_dir.path(), data_dir.path(), cache.path());
    eprintln!("{report}");
    assert!(report.contains("on e2e-a"), "{report}");
    assert!(report.contains("on e2e-b"), "{report}");
    same_as_reference("two Workers");

    // Second build from an empty cache; one Worker dies during it.
    for name in &names {
        fs::remove_file(project_dir.path().join(format!("{name}.o"))).expect("remove");
    }
    let cache = tempfile::tempdir().expect("tempdir");
    let build = Command::new(BINARY)
        .current_dir(project_dir.path())
        .env("FUSION_CACHE_DIR", cache.path())
        .env("LC_ALL", "C")
        .arg("build")
        .arg("--data-dir")
        .arg(data_dir.path())
        .args(["--", "sh", "build.sh"])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("fusion build");
    std::thread::sleep(std::time::Duration::from_millis(1500));
    drop(worker_b);
    drop(lines_b);
    let output = build.wait_with_output().expect("build");
    let report = String::from_utf8_lossy(&output.stderr).into_owned();
    eprintln!("{report}");
    assert!(output.status.success(), "{report}");
    assert!(
        report.contains(&format!(
            "{units} compilations: 0 from the cache, {units} compiled"
        )),
        "{report}"
    );
    same_as_reference("a Worker died mid-build");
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

/// A build launched on another node (a Worker's machine) goes through its
/// Worker to the Master, which distributes it only once that node may
/// launch builds. The client compiles its share itself and never gets its
/// own units as a Worker.
#[test]
fn another_node_launches_builds_once_allowed() {
    if !gcc_available() {
        eprintln!("skipped: needs gcc");
        return;
    }
    if let Err(reason) = fusion_build::remote::probe_sandbox() {
        assert!(
            std::env::var_os("FUSION_REQUIRE_SANDBOX").is_none(),
            "FUSION_REQUIRE_SANDBOX is set but: {reason}"
        );
        eprintln!("skipped: no sandbox here ({reason})");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let project_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, mut master_out, fingerprint) = start_master(data_dir.path(), ports);
    let worker_args = ["--allow-unlimited", "--no-systemd-scope", "--compile-units"];
    let builder_dir = tempfile::tempdir().expect("tempdir");
    let (_builder, _builder_lines, _, _) = start_named_worker(
        data_dir.path(),
        builder_dir.path(),
        ports,
        &fingerprint,
        "e2e-builder",
        &worker_args,
    );
    // The client accepts units too: its own must still not come back to it.
    let client_dir = tempfile::tempdir().expect("tempdir");
    let (_client, mut client_lines, _, _) = start_named_worker(
        data_dir.path(),
        client_dir.path(),
        ports,
        &fingerprint,
        "e2e-client",
        &worker_args,
    );
    let threads = std::thread::available_parallelism().map_or(2, usize::from);
    let units = (2 * threads + 4).min(48);
    let names = project(project_dir.path(), units, 1);
    let reference = project_dir.path().join("reference");
    fs::create_dir(&reference).expect("reference dir");
    for name in &names {
        let status = Command::new("cc")
            .current_dir(project_dir.path())
            .args(["-O2", "-c", &format!("{name}.c"), "-o"])
            .arg(reference.join(format!("{name}.o")))
            .status()
            .expect("cc");
        assert!(status.success());
    }
    let rebuild = |when: &str| -> String {
        for name in &names {
            let _ = fs::remove_file(project_dir.path().join(format!("{name}.o")));
        }
        let cache = tempfile::tempdir().expect("tempdir");
        let report = fusion_build(project_dir.path(), client_dir.path(), cache.path());
        eprintln!("{when}:\n{report}");
        assert!(
            report.contains("the Worker on this machine sends the build"),
            "{report}"
        );
        assert!(
            report.contains(&format!(
                "{units} compilations: 0 from the cache, {units} compiled"
            )),
            "{report}"
        );
        for name in &names {
            let object = format!("{name}.o");
            assert!(
                fs::read(project_dir.path().join(&object)).expect("object")
                    == fs::read(reference.join(&object)).expect("reference object"),
                "{object} differs from the build without Fusion ({when})"
            );
        }
        report
    };

    // Not allowed yet: all of it here, and the client's Worker says why.
    let report = rebuild("not allowed");
    assert!(!report.contains("on e2e-builder"), "{report}");
    read_until(&mut client_lines, "may not launch builds");

    let allowed = common::fusion(data_dir.path(), &["nodes", "allow-build", "e2e-client"]);
    assert!(allowed.contains("may launch builds"), "{allowed}");
    let report = rebuild("allowed");
    assert!(report.contains("on e2e-builder"), "{report}");
    assert!(!report.contains("on e2e-client"), "{report}");
    // The client sent its compiler, which the Master keeps apart from its
    // own packages.
    read_until(&mut master_out, "Received compiler package");
    read_until(&mut master_out, "Builds from e2e-client");
    let received = data_dir.path().join("toolchains").join("received");
    assert!(
        fs::read_dir(&received)
            .expect("received packages")
            .flatten()
            .any(|entry| entry.path().extension().is_some_and(|ext| ext == "ftc")),
        "no package in {}",
        received.display()
    );
    let own = data_dir.path().join("toolchains");
    assert!(
        !fs::read_dir(&own)
            .expect("own packages")
            .flatten()
            .any(|entry| entry.path().extension().is_some_and(|ext| ext == "ftc")),
        "a received package is among the Master's own"
    );

    common::fusion(data_dir.path(), &["nodes", "deny-build", "e2e-client"]);
    let report = rebuild("denied again");
    assert!(!report.contains("on e2e-builder"), "{report}");
}

/// From the second build on, the expensive units out of date start when
/// the build starts: the build, which asks for the giant one last, finds
/// it in the cache (it waits for it if it is still compiling). The objects
/// are those of the edited sources, never older ones.
#[test]
fn expensive_units_start_ahead_in_the_next_build() {
    if !gcc_available() {
        eprintln!("skipped: needs gcc");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let project_dir = tempfile::tempdir().expect("tempdir");
    let cache = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, _) = start_master(data_dir.path(), ports);
    let dir = project_dir.path();
    let write_sources = |edit: &str| {
        for index in 0..6 {
            let text = format!("{}{edit}", source(index));
            fs::write(dir.join(format!("s{index}.c")), text).expect("source");
        }
        let mut giant = String::new();
        for part in 0..40 {
            giant.push_str(&source(1000 + part).replace("seed", &format!("seed{part}_")));
        }
        fs::write(dir.join("g.c"), format!("{giant}{edit}")).expect("giant");
    };
    write_sources("");
    // make's order: the small ones first, the giant one last.
    let mut script = String::from("set -e\n");
    for index in 0..6 {
        script.push_str(&format!("cc -O2 -c s{index}.c -o s{index}.o\n"));
    }
    script.push_str("sleep 2\ncc -O2 -c g.c -o g.o\n");
    fs::write(dir.join("build.sh"), script).expect("script");

    let report = fusion_build(dir, data_dir.path(), cache.path());
    assert!(!report.contains("start now"), "nothing known yet: {report}");
    assert!(
        report.contains("7 compilations: 0 from the cache, 7 compiled"),
        "{report}"
    );

    // Every source changes (the cache cannot help) and the build runs again.
    write_sources("int edited = 1;\n");
    let reference = dir.join("reference");
    fs::create_dir(&reference).expect("reference dir");
    let names: Vec<String> = (0..6)
        .map(|index| format!("s{index}"))
        .chain(["g".to_owned()])
        .collect();
    for name in &names {
        let status = Command::new("cc")
            .current_dir(dir)
            .args(["-O2", "-c", &format!("{name}.c"), "-o"])
            .arg(reference.join(format!("{name}.o")))
            .status()
            .expect("cc");
        assert!(status.success());
    }
    let report = fusion_build(dir, data_dir.path(), cache.path());
    eprintln!("{report}");
    assert!(
        report.contains("1 expensive unit(s) out of date since the last build start now: g.c"),
        "{report}"
    );
    assert!(
        report.contains("7 compilations: 1 from the cache, 6 compiled"),
        "{report}"
    );
    for name in &names {
        let object = format!("{name}.o");
        assert!(
            fs::read(dir.join(&object)).expect("object")
                == fs::read(reference.join(&object)).expect("reference object"),
            "{object} differs from the edited source compiled without Fusion"
        );
    }
}
