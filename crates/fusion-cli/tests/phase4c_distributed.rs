//! Phase 4c: `fusion build` distributed by the Master between this machine
//! and a Worker, end to end with real processes.
//!
//! The objects must be byte for byte those of a build without Fusion, and
//! when the Worker can sandbox units some of them must be compiled there.
//! Where bubblewrap cannot create a sandbox the build still works, all of
//! it here. Skipped without gcc.

mod common;

use std::{fs, path::Path, process::Command};

use common::{BINARY, read_until, start_master, start_named_worker, start_worker, start_worker_on};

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
    fusion_build_with(project, data_dir, cache, &[])
}

fn fusion_build_with(
    project: &Path,
    data_dir: &Path,
    cache: &Path,
    env: &[(&str, &str)],
) -> String {
    let output = Command::new(BINARY)
        .envs(env.iter().copied())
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
            // gcc breaks long lines, and the reference's path is longer.
            let one_line = |text: String| text.replace(" \\\n", "");
            let expected = fs::read_to_string(reference.join(&deps))
                .expect("reference deps")
                .replace(&format!("{}/", reference.display()), "");
            assert_eq!(
                one_line(fs::read_to_string(project.path().join(&deps)).expect("deps")),
                one_line(expected),
                "{deps} differs from the build without Fusion ({when})"
            );
        }
    };

    // Every unit from the Worker is compiled here too and compared (the
    // sample check): the same objects, so nothing is replaced.
    let report = fusion_build_with(
        project.path(),
        data_dir.path(),
        cache.path(),
        &[("FUSION_VERIFY", "1")],
    );
    eprintln!("{report}");
    assert!(!report.contains("DIFFERENT"), "{report}");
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
        Ok(_) => {
            assert!(report.contains("on e2e-worker"), "{report}");
            assert!(
                report.contains("checked by compiling them here too"),
                "{report}"
            );
        }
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

    // Second build from an empty cache, of units changed since (none in
    // the Master's cache: all compile, while one Worker dies).
    for name in &names {
        fs::remove_file(project_dir.path().join(format!("{name}.o"))).expect("remove");
        let path = project_dir.path().join(format!("{name}.c"));
        let mut text = fs::read_to_string(&path).expect("source");
        text.push_str(&format!("unsigned long changed_{name} = 2;\n"));
        fs::write(&path, text).expect("source");
        let status = Command::new("cc")
            .current_dir(project_dir.path())
            .args(["-O2", "-c", &format!("{name}.c"), "-o"])
            .arg(reference.join(format!("{name}.o")))
            .status()
            .expect("cc");
        assert!(status.success());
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
    // The first build sends the client's compiler and the builder is
    // calibrated with it in the background: on a slow machine the few units
    // can all finish here before that, so it may take another build.
    let mut report = rebuild("allowed");
    for again in 1..3 {
        if report.contains("on e2e-builder") {
            break;
        }
        report = rebuild(&format!("allowed, again {again}"));
    }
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
    // The giant one starts ahead; on a loaded machine a small one may
    // also pass the threshold (twice the median and 1 s), which is fine.
    let ahead = report
        .lines()
        .find_map(|line| line.split_once("out of date since the last build start now: "))
        .map(|(_, units)| units.trim_end_matches('.').to_owned())
        .unwrap_or_else(|| panic!("nothing started ahead: {report}"));
    assert!(ahead.split(", ").any(|unit| unit == "g.c"), "{report}");
    let from_cache = ahead.split(", ").count();
    assert!(
        report.contains(&format!(
            "7 compilations: {from_cache} from the cache, {} compiled",
            7 - from_cache
        )),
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

/// A Worker on the Master's own machine shares its processors with the
/// Master's builds: it takes none of their units, and those builds say
/// that nobody could help (and compile at once, without waiting for a
/// turn). It does help the builds that other machines launch.
#[test]
fn a_worker_on_the_masters_machine_helps_only_other_machines() {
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
    let (master, mut master_out, fingerprint) = start_master(data_dir.path(), ports);
    let same_dir = tempfile::tempdir().expect("tempdir");
    let (_same, _same_lines, _, _) = start_worker_on(
        data_dir.path(),
        same_dir.path(),
        ports,
        &fingerprint,
        "e2e-same",
        &["--allow-unlimited", "--no-systemd-scope", "--compile-units"],
        &common::master_machine(ports),
    );
    let threads = std::thread::available_parallelism().map_or(2, usize::from);
    let units = (2 * threads + 4).min(48);
    project(project_dir.path(), units, 1);
    let build = |launcher_dir: &Path| -> String {
        let cache = tempfile::tempdir().expect("tempdir");
        let report = fusion_build(project_dir.path(), launcher_dir, cache.path());
        assert!(
            report.contains(&format!(
                "{units} compilations: 0 from the cache, {units} compiled"
            )),
            "{report}"
        );
        report
    };

    // Launched on the Master's machine: all here, and said once.
    let report = build(data_dir.path());
    assert!(!report.contains("on e2e-same"), "{report}");
    assert_eq!(
        report.matches("no other machine could take units").count(),
        1,
        "{report}"
    );
    read_until(
        &mut master_out,
        "No other machine can take units of the builds of this machine",
    );

    // Launched on another machine: the Worker of the Master's machine helps.
    let client_dir = tempfile::tempdir().expect("tempdir");
    let (_client, _client_lines, _, _) = start_named_worker(
        data_dir.path(),
        client_dir.path(),
        ports,
        &fingerprint,
        "e2e-client",
        &["--allow-unlimited", "--no-systemd-scope"],
    );
    common::fusion(data_dir.path(), &["nodes", "allow-build", "e2e-client"]);
    let report = build(client_dir.path());
    assert!(report.contains("on e2e-same"), "{report}");
    assert!(!report.contains("no other machine"), "{report}");
    // Units for a Worker on the Master's machine go as they are: no
    // network to save, only processor time to spend compressing them.
    drop(master);
    let mut rest = String::new();
    let _ = std::io::Read::read_to_string(&mut master_out, &mut rest);
    assert!(
        !rest.contains("Units for e2e-same now go compressed"),
        "{rest}"
    );
}

/// A machine allowed to launch builds, with nobody else to help: the
/// Master says so once, and every unit compiles on that machine.
#[test]
fn with_nobody_to_help_a_relayed_build_compiles_where_it_was_launched() {
    if !gcc_available() {
        eprintln!("skipped: needs gcc");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let project_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, mut master_out, fingerprint) = start_master(data_dir.path(), ports);
    let client_dir = tempfile::tempdir().expect("tempdir");
    let (_client, _client_lines, _, _) = start_named_worker(
        data_dir.path(),
        client_dir.path(),
        ports,
        &fingerprint,
        "e2e-client",
        &["--allow-unlimited", "--no-systemd-scope"],
    );
    common::fusion(data_dir.path(), &["nodes", "allow-build", "e2e-client"]);
    let units = 24;
    project(project_dir.path(), units, 1);
    let cache = tempfile::tempdir().expect("tempdir");
    let report = fusion_build(project_dir.path(), client_dir.path(), cache.path());
    assert!(
        report.contains(&format!(
            "{units} compilations: 0 from the cache, {units} compiled"
        )),
        "{report}"
    );
    assert_eq!(
        report.matches("no other machine could take units").count(),
        1,
        "{report}"
    );
    read_until(
        &mut master_out,
        "No other machine can take units of the builds of e2e-client",
    );
}

/// A project whose units share a large header, as real ones do: built
/// first one unit alone (so the next ones can go against it), then the
/// rest at once. Returns the unit names.
fn project_with_header(dir: &Path, units: usize) -> Vec<String> {
    let mut header = String::from("#ifndef COMMON_H\n#define COMMON_H\n");
    for i in 0..4000 {
        header.push_str(&format!(
            "extern unsigned long common_function_{i}(unsigned long value, const char *name);\n"
        ));
    }
    header.push_str("#endif\n");
    fs::write(dir.join("common.h"), header).expect("header");
    let names: Vec<String> = (0..units).map(|index| format!("u{index}")).collect();
    for (index, name) in names.iter().enumerate() {
        fs::write(
            dir.join(format!("{name}.c")),
            format!("#include \"common.h\"\n{}", source(index)),
        )
        .expect("source");
    }
    let mut script = format!("set -e\ncc -O2 -c {0}.c -o {0}.o\npids=\n", names[0]);
    for name in &names[1..] {
        script.push_str(&format!(
            "cc -O2 -c {name}.c -o {name}.o & pids=\"$pids $!\"\n"
        ));
    }
    script.push_str("for pid in $pids; do wait $pid; done\n");
    fs::write(dir.join("build.sh"), script).expect("script");
    names
}

/// The objects of a build without Fusion, in `reference/`.
fn reference_objects(dir: &Path, names: &[String]) -> std::path::PathBuf {
    let reference = dir.join("reference");
    fs::create_dir(&reference).expect("reference dir");
    for name in names {
        let status = Command::new("cc")
            .current_dir(dir)
            .args(["-O2", "-c", &format!("{name}.c"), "-o"])
            .arg(reference.join(format!("{name}.o")))
            .status()
            .expect("cc");
        assert!(status.success());
    }
    reference
}

/// A build relayed from another node, with or without units compressed
/// against earlier ones (`protocol` simulated by both Workers, or theirs):
/// the objects are those of a build without Fusion, and the Master's output
/// says whether units travelled against earlier ones.
fn relayed_build_with_header(protocol: Option<&str>) -> String {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let project_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (master, mut master_out, fingerprint) = start_master(data_dir.path(), ports);
    let mut builder_args = vec!["--allow-unlimited", "--no-systemd-scope", "--compile-units"];
    let mut client_args = vec!["--allow-unlimited", "--no-systemd-scope"];
    if let Some(protocol) = protocol {
        builder_args.extend(["--simulate-protocol", protocol]);
        client_args.extend(["--simulate-protocol", protocol]);
    }
    let builder_dir = tempfile::tempdir().expect("tempdir");
    let (_builder, _builder_lines, _, _) = start_named_worker(
        data_dir.path(),
        builder_dir.path(),
        ports,
        &fingerprint,
        "e2e-builder",
        &builder_args,
    );
    let client_dir = tempfile::tempdir().expect("tempdir");
    let (_client, _client_lines, _, _) = start_named_worker(
        data_dir.path(),
        client_dir.path(),
        ports,
        &fingerprint,
        "e2e-client",
        &client_args,
    );
    common::fusion(data_dir.path(), &["nodes", "allow-build", "e2e-client"]);
    let units = 24;
    let names = project_with_header(project_dir.path(), units);
    let reference = reference_objects(project_dir.path(), &names);
    let cache = tempfile::tempdir().expect("tempdir");
    let report = fusion_build(project_dir.path(), client_dir.path(), cache.path());
    assert!(
        report.contains(&format!(
            "{units} compilations: 0 from the cache, {units} compiled"
        )),
        "{report}"
    );
    assert!(report.contains("on e2e-builder"), "{report}");
    for name in &names {
        let object = format!("{name}.o");
        assert!(
            fs::read(project_dir.path().join(&object)).expect("object")
                == fs::read(reference.join(&object)).expect("reference object"),
            "{object} differs from the build without Fusion"
        );
    }
    // Everything the Master said (it stops; its output ends).
    drop(master);
    let mut said = String::new();
    std::io::Read::read_to_string(&mut master_out, &mut said).expect("Master output");
    said
}

/// Units go compressed against an earlier unit of the build, both from the
/// node that launched it to the Master and from the Master to the Worker,
/// and arrive as they were: the same objects as without Fusion.
#[test]
fn units_travel_against_earlier_ones_and_build_the_same_objects() {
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
    let said = relayed_build_with_header(None);
    assert!(
        said.contains("Units from e2e-client now arrive compressed against an earlier unit"),
        "{said}"
    );
    assert!(
        said.contains("Units for e2e-builder now go compressed against an earlier unit"),
        "{said}"
    );
}

/// Workers that speak only protocol 4 get units compressed alone, as
/// before, and the build is the same.
#[test]
fn workers_of_protocol_4_get_units_as_before() {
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
    let said = relayed_build_with_header(Some("2-4"));
    assert!(
        !said.contains("compressed against an earlier unit"),
        "{said}"
    );
}

/// What a Worker compiled for one build is not compiled again for the next
/// one that has the same units, even from another cache (another machine,
/// or this one after clearing its own): it comes from the Master's cache,
/// with the same objects.
#[test]
fn units_compiled_once_come_from_the_masters_cache() {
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
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let builder_dir = tempfile::tempdir().expect("tempdir");
    let (_builder, _builder_lines, _, _) = start_named_worker(
        data_dir.path(),
        builder_dir.path(),
        ports,
        &fingerprint,
        "e2e-builder",
        &["--allow-unlimited", "--no-systemd-scope", "--compile-units"],
    );
    let client_dir = tempfile::tempdir().expect("tempdir");
    let (_client, _client_lines, _, _) = start_named_worker(
        data_dir.path(),
        client_dir.path(),
        ports,
        &fingerprint,
        "e2e-client",
        &["--allow-unlimited", "--no-systemd-scope"],
    );
    common::fusion(data_dir.path(), &["nodes", "allow-build", "e2e-client"]);
    let units = 24;
    let names = project_with_header(project_dir.path(), units);
    let reference = reference_objects(project_dir.path(), &names);
    let build = || -> String {
        for name in &names {
            let _ = fs::remove_file(project_dir.path().join(format!("{name}.o")));
        }
        // Each build with an empty cache of its own.
        let cache = tempfile::tempdir().expect("tempdir");
        let report = fusion_build(project_dir.path(), client_dir.path(), cache.path());
        for name in &names {
            let object = format!("{name}.o");
            assert!(
                fs::read(project_dir.path().join(&object)).expect("object")
                    == fs::read(reference.join(&object)).expect("reference object"),
                "{object} differs from the build without Fusion"
            );
        }
        report
    };
    let first = build();
    // "… (3 here, 21 on e2e-builder)": the number before the node.
    let on_builder: u64 = first
        .find(" on e2e-builder")
        .and_then(|at| first[..at].rsplit(|c: char| !c.is_ascii_digit()).next())
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("nothing compiled on the Worker: {first}"));
    assert!(on_builder > 0, "{first}");
    assert!(!first.contains("from the Master's cache"), "{first}");
    // The units the Worker compiled come back from the Master's cache, but
    // only those not placed here: since part 5e.3 a unit this machine
    // compiles is asked for without its code, so the Master cannot look it
    // up. How many stay here depends on timing (slow CI machines keep more).
    let second = build();
    let from_master: u64 = second
        .find(" from the Master's cache")
        .and_then(|at| second[..at].rsplit(|c: char| !c.is_ascii_digit()).next())
        .and_then(|count| count.parse().ok())
        .unwrap_or(0);
    assert!(
        (1..=on_builder).contains(&from_master),
        "first: {first}\nsecond: {second}"
    );

    // Wrong objects of the Worker in the Master's cache: the sample check
    // finds one and uses this machine's; the Master forgets all of that
    // Worker's and gives it no more units.
    let shared = fusion_build::cache::Cache::open(data_dir.path().join("shared-cache"));
    let keys: Vec<String> = walk_entries(&data_dir.path().join("shared-cache"));
    assert!(!keys.is_empty());
    let mut poisoned = 0;
    for key in &keys {
        let mut entry = shared.get(key).expect("entry").expect("entry");
        // Its first line says who made it (nobody: a copy made here).
        if entry.stderr.first() != Some(&b'\n') {
            entry.object = b"not an object".to_vec();
            shared.put(key, &entry).expect("poison");
            poisoned += 1;
        }
    }
    assert!(poisoned > 0);
    for name in &names {
        let _ = fs::remove_file(project_dir.path().join(format!("{name}.o")));
    }
    let cache = tempfile::tempdir().expect("tempdir");
    let third = fusion_build_with(
        project_dir.path(),
        client_dir.path(),
        cache.path(),
        &[("FUSION_VERIFY", "1")],
    );
    assert!(third.contains("DIFFERENT objects"), "{third}");
    for name in &names {
        let object = format!("{name}.o");
        assert!(
            fs::read(project_dir.path().join(&object)).expect("object")
                == fs::read(reference.join(&object)).expect("reference object"),
            "{object}: the wrong object was used"
        );
    }
    assert!(
        third.contains("e2e-builder returned a wrong object"),
        "{third}"
    );
    let left = walk_entries(&data_dir.path().join("shared-cache"))
        .iter()
        .filter_map(|key| shared.get(key).ok().flatten())
        .filter(|entry| entry.stderr.first() != Some(&b'\n'))
        .count();
    assert_eq!(left, 0, "{third}");
    let nodes = || common::fusion(data_dir.path(), &["nodes", "list"]);
    assert!(nodes().contains("left out of compiling"), "{}", nodes());
    let fourth = build();
    assert!(!fourth.contains(" on e2e-builder"), "{fourth}");
    common::fusion(data_dir.path(), &["nodes", "allow-compile", "e2e-builder"]);
    assert!(!nodes().contains("left out of compiling"), "{}", nodes());
}

/// The keys of a cache's entries (`v1/xx/<key>.entry`).
fn walk_entries(root: &Path) -> Vec<String> {
    let mut keys = Vec::new();
    for dir in fs::read_dir(root.join("v1"))
        .into_iter()
        .flatten()
        .flatten()
    {
        for entry in fs::read_dir(dir.path()).into_iter().flatten().flatten() {
            if let Some(key) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix(".entry"))
            {
                keys.push(key.to_owned());
            }
        }
    }
    keys
}

/// `fusion build` says how many units can compile at once (this machine
/// and the Workers that can take its units) and gives it to the build as
/// $FUSION_JOBS, for builds of the Master's machine and of other nodes.
#[test]
fn the_build_is_told_how_many_units_can_compile_at_once() {
    // Without a sandbox the Workers take no units and add no capacity.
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
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    fs::write(
        project_dir.path().join("build.sh"),
        "echo \"jobs=$FUSION_JOBS\" >&2\n",
    )
    .expect("script");
    let jobs = |launcher: &Path| -> (String, u64) {
        let cache = tempfile::tempdir().expect("tempdir");
        let report = fusion_build(project_dir.path(), launcher, cache.path());
        let jobs = report
            .lines()
            .find_map(|line| line.strip_prefix("jobs="))
            .and_then(|jobs| jobs.trim().parse().ok())
            .unwrap_or_else(|| panic!("no $FUSION_JOBS: {report}"));
        (report, jobs)
    };
    let threads = std::thread::available_parallelism().map_or(1, usize::from) as u64;
    // Nobody to help: this machine.
    let (report, alone) = jobs(data_dir.path());
    assert_eq!(alone, threads, "{report}");
    assert!(!report.contains("units can compile at once"), "{report}");

    let builder_dir = tempfile::tempdir().expect("tempdir");
    let (_builder, _builder_lines, _, _) = start_named_worker(
        data_dir.path(),
        builder_dir.path(),
        ports,
        &fingerprint,
        "e2e-builder",
        &["--allow-unlimited", "--no-systemd-scope", "--compile-units"],
    );
    // With a Worker that compiles as many at once as it has processors,
    // but one (it runs beside its Master: part 5e.7 leaves the owner a
    // thread against other nodes' units); it preprocesses trees (part 4g),
    // so half as many again are in flight.
    let slots = threads + threads.saturating_sub(1).max(1);
    let in_flight = slots + slots / 2;
    let (report, both) = jobs(data_dir.path());
    assert_eq!(both, in_flight, "{report}");
    assert!(
        report.contains(&format!(
            "{slots} units can compile at once ({threads} on this machine"
        )) && report.contains(&format!("make -j{in_flight} uses them all")),
        "{report}"
    );
    // From another node: its own processors and the Worker's (not its own
    // twice).
    let client_dir = tempfile::tempdir().expect("tempdir");
    let (_client, _client_lines, _, _) = start_named_worker(
        data_dir.path(),
        client_dir.path(),
        ports,
        &fingerprint,
        "e2e-client",
        &["--allow-unlimited", "--no-systemd-scope", "--compile-units"],
    );
    common::fusion(data_dir.path(), &["nodes", "allow-build", "e2e-client"]);
    let (report, relayed) = jobs(client_dir.path());
    assert_eq!(relayed, in_flight, "{report}");
}

/// Part 4g: once a header changes, units compiled before go to the Worker
/// as the tree of their files and are preprocessed there, with the same
/// objects as without Fusion; never when a file here (one that would hide
/// another) was not sent; and a unit that now needs a file that was not
/// sent is preprocessed here.
#[test]
fn units_with_a_changed_header_are_preprocessed_on_the_worker() {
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
    let dir = project_dir.path();
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let builder_dir = tempfile::tempdir().expect("tempdir");
    let (_builder, _builder_lines, _, _) = start_named_worker(
        data_dir.path(),
        builder_dir.path(),
        ports,
        &fingerprint,
        "e2e-builder",
        &["--allow-unlimited", "--no-systemd-scope", "--compile-units"],
    );
    // A small client (one slot of its own), as a laptop: its units go to
    // the Worker, as trees when they can.
    let client_dir = tempfile::tempdir().expect("tempdir");
    let (_client, _client_lines, _, _) = common::start_small_worker(
        data_dir.path(),
        client_dir.path(),
        ports,
        &fingerprint,
        "e2e-client",
        &["--allow-unlimited", "--no-systemd-scope"],
    );
    common::fusion(data_dir.path(), &["nodes", "allow-build", "e2e-client"]);

    // Units that include a header from the second of two include
    // directories, and one next to them.
    // More units than this machine has threads: some go to the Worker.
    let threads = std::thread::available_parallelism().map_or(2, usize::from);
    let names = project_with_header(dir, (2 * threads + 4).min(48));
    for inc in ["inc1", "inc2"] {
        fs::create_dir(dir.join(inc)).expect("include dir");
    }
    fs::write(dir.join("inc2/value.h"), "#define VALUE 1\n").expect("header");
    let flags = "-O2 -MD -Iinc1 -Iinc2";
    for name in &names {
        let path = dir.join(format!("{name}.c"));
        let text = fs::read_to_string(&path).expect("source");
        fs::write(
            &path,
            format!("#include <value.h>\nunsigned long value_of_{name} = VALUE;\n{text}"),
        )
        .expect("source");
    }
    let script = fs::read_to_string(dir.join("build.sh"))
        .expect("script")
        .replace("cc -O2 ", &format!("cc {flags} "));
    fs::write(dir.join("build.sh"), script).expect("script");

    let cache = tempfile::tempdir().expect("tempdir");
    let settle = || std::thread::sleep(std::time::Duration::from_millis(3200));
    let check = |when: &str| {
        let reference = dir.join("reference");
        let _ = fs::remove_dir_all(&reference);
        fs::create_dir(&reference).expect("reference dir");
        for name in &names {
            let mut args: Vec<String> = flags.split(' ').map(str::to_owned).collect();
            args.extend(["-c".to_owned(), format!("{name}.c"), "-o".to_owned()]);
            let status = Command::new("cc")
                .current_dir(dir)
                .args(&args)
                .arg(reference.join(format!("{name}.o")))
                .status()
                .expect("cc");
            assert!(status.success());
            let object = format!("{name}.o");
            assert!(
                fs::read(dir.join(&object)).expect("object")
                    == fs::read(reference.join(&object)).expect("reference object"),
                "{object} differs from the build without Fusion ({when})"
            );
            // The same rule; where GCC breaks the line depends on the
            // object's name (reference/… is longer).
            let unwrapped = |text: String| text.replace(" \\\n", "");
            let deps = format!("{name}.d");
            let expected = fs::read_to_string(reference.join(&deps))
                .expect("reference deps")
                .replace(&format!("{}/", reference.display()), "");
            assert_eq!(
                unwrapped(fs::read_to_string(dir.join(&deps)).expect("deps")),
                unwrapped(expected),
                "{deps} differs from the build without Fusion ({when})"
            );
        }
    };

    // 1. Compiled once, with the files settled: every unit has a manifest.
    settle();
    let report = fusion_build(dir, client_dir.path(), cache.path());
    assert!(!report.contains("preprocessed on a Worker"), "{report}");
    check("first build");

    // 2. The header changes: units go as trees.
    fs::write(dir.join("inc2/value.h"), "#define VALUE 2\n").expect("header");
    settle();
    let report = fusion_build(dir, client_dir.path(), cache.path());
    eprintln!("{report}");
    assert!(
        report.contains("preprocessed on a Worker from their files"),
        "{report}"
    );
    assert!(!report.contains("could not be there"), "{report}");
    check("trees");

    // 2b. With `fusion watch` (part 4g in the background): once the header
    //     changes, the watch has the Worker preprocess and compile the
    //     units, filed as the build asks for them, so the build finds them
    //     without preprocessing (with its dependency file). On a busy
    //     machine the Master may have had some compiled here instead: the
    //     build sends those again.
    {
        let mut watch = common::ChildGuard(
            Command::new(BINARY)
                .current_dir(dir)
                .env("FUSION_CACHE_DIR", cache.path())
                .env("LC_ALL", "C")
                .args(["watch", "--on-battery", "--data-dir"])
                .arg(client_dir.path())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("fusion watch"),
        );
        let mut out = std::io::BufReader::new(watch.0.stdout.take().expect("watch output"));
        read_until(&mut out, "Watching");
        fs::write(dir.join("inc2/value.h"), "#define VALUE 5\n").expect("header");
        // On a slow machine they may be announced in more than one round.
        let mut ready = 0;
        while ready < names.len() {
            let line = read_until(&mut out, "ready in the cache");
            ready += line
                .split_whitespace()
                .next()
                .and_then(|count| count.parse::<usize>().ok())
                .unwrap_or_else(|| panic!("{line}"));
        }
        assert_eq!(ready, names.len());
    }
    let report = fusion_build(dir, client_dir.path(), cache.path());
    eprintln!("{report}");
    assert!(
        report.contains("found in the cache without preprocessing"),
        "{report}"
    );
    check("compiled ahead as trees");

    // 3. A value.h appears in the first directory, here only: it would be
    //    the one taken, so nothing goes as a tree.
    fs::write(dir.join("inc1/value.h"), "#define VALUE 3\n").expect("header");
    fs::write(dir.join("inc2/value.h"), "#define VALUE 4\n").expect("header");
    settle();
    let report = fusion_build(dir, client_dir.path(), cache.path());
    assert!(!report.contains("preprocessed on a Worker"), "{report}");
    check("a header that hides the old one");

    // 4. The header now includes a file never sent: the Worker cannot
    //    preprocess it, so it is preprocessed here. (inc2/value.h goes: a
    //    file of that name not sent would rule the trees out.)
    fs::remove_file(dir.join("inc2/value.h")).expect("remove");
    fs::write(dir.join("inc1/extra.h"), "#define EXTRA 5\n").expect("header");
    fs::write(
        dir.join("inc1/value.h"),
        "#include \"extra.h\"\n#define VALUE EXTRA\n",
    )
    .expect("header");
    settle();
    let report = fusion_build(dir, client_dir.path(), cache.path());
    eprintln!("{report}");
    assert!(report.contains("could not be there"), "{report}");
    check("a file that was not sent");
}
