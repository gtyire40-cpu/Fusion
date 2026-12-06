//! Phase 4d: `fusion watch` compiles ahead the units an edit touches, so
//! the next build finds them in the cache; and a build never gets an
//! object older than the sources it builds, whatever the watch is doing.
//! Skipped without gcc.

mod common;

use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use common::{BINARY, ChildGuard};

/// The lines of the watch's output, read by a thread so that waiting for
/// one can time out instead of hanging.
fn lines(output: std::process::ChildStdout) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    receiver
}

/// The next line containing `needle`, within 30 s.
fn wait_line(lines: &mpsc::Receiver<String>, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match lines.recv_timeout(left) {
            Ok(line) if line.contains(needle) => return line,
            Ok(_) => {}
            Err(_) => panic!("no line with {needle:?} from the watch within 30 s"),
        }
    }
}

/// Lets the watch finish what it was doing and forgets what it printed.
fn settle(lines: &mpsc::Receiver<String>) {
    std::thread::sleep(Duration::from_secs(4));
    while lines.try_recv().is_ok() {}
}

fn gcc_available() -> bool {
    Command::new("gcc")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// `fusion build --local` of the project's script; its error output.
fn build(project: &Path, cache: &Path) -> String {
    let output = Command::new(BINARY)
        .current_dir(project)
        .env("FUSION_CACHE_DIR", cache)
        .env("LC_ALL", "C")
        .args(["build", "--local", "--", "sh", "build.sh"])
        .output()
        .expect("fusion build");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{stderr}");
    stderr
}

/// Compiles the units without Fusion and compares the build's objects.
fn assert_current(project: &Path, names: &[&str], when: &str) {
    let reference = project.join("reference");
    let _ = fs::remove_dir_all(&reference);
    fs::create_dir(&reference).expect("reference dir");
    for name in names {
        let status = Command::new("cc")
            .current_dir(project)
            .args(["-O2", "-c", &format!("{name}.c"), "-o"])
            .arg(reference.join(format!("{name}.o")))
            .status()
            .expect("cc");
        assert!(status.success());
        let object = format!("{name}.o");
        assert!(
            fs::read(project.join(&object)).expect("object")
                == fs::read(reference.join(&object)).expect("reference"),
            "{object} is not the object of the current sources ({when})"
        );
    }
}

#[test]
fn an_edited_header_is_compiled_before_the_build_asks() {
    if !gcc_available() {
        eprintln!("skipped: needs gcc");
        return;
    }
    let project = tempfile::tempdir().expect("tempdir");
    let cache = tempfile::tempdir().expect("tempdir");
    let dir = project.path();
    let header = |weight: u32| {
        fs::write(dir.join("h.h"), format!("#define WEIGHT {weight}\n")).expect("header");
    };
    header(1);
    for name in ["a", "b"] {
        fs::write(
            dir.join(format!("{name}.c")),
            format!(
                "#include \"h.h\"\nint {name}(int x) {{ for (int k = 0; k < WEIGHT; k++) x = x * 3 + k; return x; }}\n"
            ),
        )
        .expect("source");
    }
    fs::write(dir.join("c.c"), "int c(int x) { return x + 1; }\n").expect("source");
    fs::write(
        dir.join("build.sh"),
        "set -e\ncc -O2 -c a.c -o a.o\ncc -O2 -c b.c -o b.o\ncc -O2 -c c.c -o c.o\n",
    )
    .expect("script");
    let names = ["a", "b", "c"];

    // A first build leaves the history the watch works from.
    let report = build(dir, cache.path());
    assert!(
        report.contains("3 compilations: 0 from the cache, 3 compiled"),
        "{report}"
    );

    let mut watch = ChildGuard(
        Command::new(BINARY)
            .current_dir(dir)
            .env("FUSION_CACHE_DIR", cache.path())
            .env("LC_ALL", "C")
            .args(["watch", "--local", "--on-battery"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("fusion watch"),
    );
    let out = lines(watch.0.stdout.take().expect("watch output"));
    let line = wait_line(&out, "Watching");
    assert!(line.contains("the 3 units"), "{line}");

    // The header changes: the two units that include it compile now.
    header(2);
    let line = wait_line(&out, "ready in the cache");
    assert!(line.starts_with("2 unit(s) ready"), "{line}");
    let report = build(dir, cache.path());
    assert!(
        report.contains("3 compilations: 3 from the cache, 0 compiled"),
        "{report}"
    );
    assert_current(dir, &names, "compiled ahead");

    // Edited again and built at once, while the watch may be waiting,
    // compiling or done: the objects are those of the new header.
    for weight in 3..6 {
        header(weight);
        build(dir, cache.path());
        assert_current(
            dir,
            &names,
            &format!("edited to {weight} and built at once"),
        );
    }

    // An edit adds an #include of a header in a directory the last build
    // did not use. With no build since, the watch learns it from the unit
    // it compiled: editing only that header compiles the unit again.
    settle(&out);
    fs::create_dir(dir.join("inc")).expect("inc");
    fs::write(dir.join("inc/n.h"), "#define STEP 1\n").expect("header");
    fs::write(
        dir.join("c.c"),
        "#include \"inc/n.h\"\nint c(int x) { return x + STEP; }\n",
    )
    .expect("source");
    let line = wait_line(&out, "ready in the cache");
    assert!(line.contains("c.c"), "{line}");
    fs::write(dir.join("inc/n.h"), "#define STEP 2\n").expect("header");
    let line = wait_line(&out, "ready in the cache");
    assert!(
        line.starts_with("1 unit(s) ready in the cache: c.c."),
        "{line}"
    );
    let report = build(dir, cache.path());
    assert!(
        report.contains("3 compilations: 3 from the cache, 0 compiled"),
        "{report}"
    );
    assert_current(dir, &names, "a new header edited");
}

#[test]
fn without_a_history_the_watch_says_what_to_do() {
    let project = tempfile::tempdir().expect("tempdir");
    let cache = tempfile::tempdir().expect("tempdir");
    let output = Command::new(BINARY)
        .current_dir(project.path())
        .env("FUSION_CACHE_DIR", cache.path())
        .args(["watch", "--local"])
        .output()
        .expect("fusion watch");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("no build history for this directory"),
        "{stderr}"
    );
}
