//! Phase 4a: `fusion build` and `fusion cc` with the local cache, end to end
//! with the system's C compiler and make. Skipped (with a message) on
//! machines without `cc` or `make`.

mod common;

use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

use common::BINARY;

const MAKEFILE: &str = "\
# CC fixed in the Makefile, as Git does: only the PATH masquerade sees it.
CC = cc
CFLAGS = -O2 -g -Wall -MMD -MP
OBJS = main.o util.o warn.o
app: $(OBJS)
\t$(CC) -o app $(OBJS)
%.o: %.c
\t$(CC) $(CFLAGS) -c $< -o $@
-include $(OBJS:.o=.d)
clean:
\trm -f app $(OBJS) $(OBJS:.o=.d)
";

fn have(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

struct Project {
    _dir: tempfile::TempDir,
    root: PathBuf,
    cache: PathBuf,
}

impl Project {
    fn new() -> Option<Self> {
        if !have("cc") || !have("make") {
            eprintln!("skipped: needs cc and make");
            return None;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("project");
        let cache = dir.path().join("cache");
        fs::create_dir(&root).expect("project dir");
        let files = [
            ("Makefile", MAKEFILE),
            ("util.h", "#define FACTOR 2\nint twice(int x);\n"),
            (
                "util.c",
                "#include \"util.h\"\nint twice(int x) { return x * FACTOR; }\n",
            ),
            (
                "main.c",
                "#include <stdio.h>\n#include \"util.h\"\n\
                 int main(void) { printf(\"%d\\n\", twice(21)); return 0; }\n",
            ),
            ("warn.c", "int warn(void) { int unused; return 0; }\n"),
        ];
        for (name, text) in files {
            fs::write(root.join(name), text).expect("write source");
        }
        Some(Self {
            _dir: dir,
            root,
            cache,
        })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.root)
            .env("FUSION_CACHE_DIR", &self.cache)
            .env("LC_ALL", "C");
        command
    }

    fn make(&self, target: &str) -> Output {
        let output = self
            .command("make")
            .args(["-s", target])
            .output()
            .expect("make");
        assert!(output.status.success(), "{}", text(&output.stderr));
        output
    }

    /// `fusion build --local -- make -s -j4` (never through a Master that
    /// may be running on this machine); returns its error output.
    fn fusion_build(&self) -> String {
        let output = self
            .command(BINARY)
            .args(["build", "--local", "--", "make", "-s", "-j4"])
            .output()
            .expect("fusion build");
        assert!(output.status.success(), "{}", text(&output.stderr));
        text(&output.stderr)
    }

    fn run_app(&self) -> String {
        let output = Command::new(self.path("app")).output().expect("run app");
        text(&output.stdout)
    }

    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.path(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
    }
}

/// Waits until the files just written count as settled for direct mode
/// (a file changed in the last 3 s may have changed while it was
/// preprocessed: its unit gets no manifest yet).
fn settle() {
    std::thread::sleep(std::time::Duration::from_millis(3200));
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

const OUTPUTS: &[&str] = &["main.o", "util.o", "warn.o", "main.d", "util.d", "warn.d"];

fn outputs(project: &Project) -> Vec<Vec<u8>> {
    OUTPUTS.iter().map(|name| project.read(name)).collect()
}

fn assert_same(project: &Project, expected: &[Vec<u8>], when: &str) {
    for (name, bytes) in OUTPUTS.iter().zip(expected) {
        assert!(
            &project.read(name) == bytes,
            "{name} differs from the build without Fusion ({when})"
        );
    }
}

#[test]
fn the_cache_gives_the_same_files_as_the_compiler_and_never_stale_ones() {
    let Some(project) = Project::new() else {
        return;
    };
    // Reference: the build without Fusion.
    project.make("app");
    assert_eq!(project.run_app(), "42\n");
    let plain = outputs(&project);
    project.make("clean");

    // 1. Empty cache: everything compiled, identical files.
    let report = project.fusion_build();
    assert!(
        report.contains("3 compilations: 0 from the cache, 3 compiled"),
        "{report}"
    );
    assert!(report.contains("1 other compiler calls"), "{report}");
    assert_same(&project, &plain, "first build");
    assert_eq!(project.run_app(), "42\n");

    // 2. After make clean: everything from the cache, identical object and
    //    dependency files, and the warning shown again.
    project.make("clean");
    let report = project.fusion_build();
    assert!(
        report.contains("3 compilations: 3 from the cache, 0 compiled"),
        "{report}"
    );
    assert!(
        report.contains("unused"),
        "the cached warning was not shown: {report}"
    );
    assert_same(&project, &plain, "from the cache");
    assert_eq!(project.run_app(), "42\n");

    // 3. A header change is never answered with an old object. main.c does
    //    not use FACTOR, so its preprocessed code is unchanged and it may
    //    come from the cache (not if it was compiled in depend mode, which
    //    files it only by the files it was made from); util.c must be
    //    compiled again.
    let header = fs::read_to_string(project.path("util.h")).expect("header");
    fs::write(
        project.path("util.h"),
        header.replace("FACTOR 2", "FACTOR 3"),
    )
    .expect("edit");
    let report = project.fusion_build();
    assert!(
        report.contains(" 1 compiled") || report.contains(" 2 compiled"),
        "{report}"
    );
    assert_eq!(project.run_app(), "63\n");
    project.make("clean");
    project.fusion_build();
    assert_eq!(project.run_app(), "63\n", "stale object after make clean");

    // 4. Back to the original header: the first results are reused.
    fs::write(project.path("util.h"), &header).expect("restore");
    project.make("clean");
    let report = project.fusion_build();
    assert!(report.contains("3 from the cache"), "{report}");
    assert_eq!(project.run_app(), "42\n");
    assert_same(&project, &plain, "after restoring the header");
}

#[test]
fn errors_are_reported_and_never_cached() {
    let Some(project) = Project::new() else {
        return;
    };
    fs::write(project.path("bad.c"), "int broken( { return 0; }\n").expect("write");
    for _ in 0..2 {
        let output = project
            .command(BINARY)
            .args(["cc", "cc", "-c", "bad.c", "-o", "bad.o"])
            .output()
            .expect("fusion cc");
        assert!(!output.status.success());
        assert!(
            text(&output.stderr).contains("bad.c"),
            "{}",
            text(&output.stderr)
        );
        assert!(!project.path("bad.o").exists());
    }
    // A missing header: the preprocessor fails, the compiler reports it.
    fs::write(project.path("missing.c"), "#include \"nope.h\"\n").expect("write");
    let output = project
        .command(BINARY)
        .args(["cc", "cc", "-c", "missing.c"])
        .output()
        .expect("fusion cc");
    assert!(!output.status.success());
    assert!(
        text(&output.stderr).contains("nope.h"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn other_compiler_calls_run_untouched() {
    let Some(project) = Project::new() else {
        return;
    };
    // Preprocessing to standard output.
    let output = project
        .command(BINARY)
        .args(["cc", "cc", "-E", "util.c"])
        .output()
        .expect("fusion cc -E");
    assert!(output.status.success());
    assert!(
        text(&output.stdout).contains("x * 2"),
        "{}",
        text(&output.stdout)
    );
    // Compiling and linking in one call (not cacheable): still works.
    let output = project
        .command(BINARY)
        .args(["cc", "cc", "main.c", "util.c", "-o", "app"])
        .output()
        .expect("fusion cc link");
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(project.run_app(), "42\n");
    // As a CMake launcher on top of the masquerade ("fusion;cc" then the
    // compiler path): the extra "fusion cc" is unwrapped.
    let output = project
        .command(BINARY)
        .args(["cc", BINARY, "cc", "cc", "-c", "util.c", "-o", "util.o"])
        .output()
        .expect("fusion cc launcher");
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(project.path("util.o").exists());
}

/// `make CC=gcc-12`: a compiler with a version in its name, found in PATH,
/// goes through Fusion too (it used to compile without it, silently).
#[test]
fn a_compiler_with_a_version_in_its_name_goes_through_fusion() {
    let Some(project) = Project::new() else {
        return;
    };
    let real = Command::new("sh")
        .args(["-c", "command -v cc"])
        .output()
        .expect("command -v cc");
    let real = text(&real.stdout).trim().to_owned();
    let bin = project._dir.path().join("bin");
    fs::create_dir(&bin).expect("bin dir");
    std::os::unix::fs::symlink(&real, bin.join("gcc-77")).expect("gcc-77 link");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let build = || {
        let output = project
            .command(BINARY)
            .env("PATH", &path)
            .args(["build", "--local", "--", "make", "-s", "-j4", "CC=gcc-77"])
            .output()
            .expect("fusion build");
        assert!(output.status.success(), "{}", text(&output.stderr));
        text(&output.stderr)
    };
    let first = build();
    assert!(
        first.contains("3 compilations: 0 from the cache, 3 compiled"),
        "{first}"
    );
    assert_eq!(project.run_app(), "42\n");
    project.make("clean");
    let second = build();
    assert!(
        second.contains("3 compilations: 3 from the cache"),
        "{second}"
    );
}

#[test]
fn the_cache_can_be_inspected_and_cleared() {
    let Some(project) = Project::new() else {
        return;
    };
    project.fusion_build();
    let stats = project
        .command(BINARY)
        .args(["cache", "stats"])
        .output()
        .expect("stats");
    assert!(
        text(&stats.stdout).contains("Entries: 3"),
        "{}",
        text(&stats.stdout)
    );
    let cleared = project
        .command(BINARY)
        .args(["cache", "clear"])
        .output()
        .expect("clear");
    assert!(cleared.status.success());
    let stats = project
        .command(BINARY)
        .args(["cache", "stats"])
        .output()
        .expect("stats");
    assert!(
        text(&stats.stdout).contains("Entries: 0"),
        "{}",
        text(&stats.stdout)
    );
    // The build still works, compiling again.
    project.make("clean");
    let report = project.fusion_build();
    assert!(report.contains("3 compiled"), "{report}");
}

/// Direct mode: once a unit was preprocessed, an unchanged unit comes from
/// the cache without preprocessing it, with the same object and dependency
/// files; a changed header is never missed.
#[test]
fn unchanged_units_come_from_the_cache_without_preprocessing() {
    let Some(project) = Project::new() else {
        return;
    };
    project.make("app");
    let plain = outputs(&project);
    project.make("clean");
    settle();
    let report = project.fusion_build();
    assert!(!report.contains("without preprocessing"), "{report}");

    // Nothing changed: all three without preprocessing, identical files
    // (the dependency files too, which the preprocessor used to write).
    project.make("clean");
    let report = project.fusion_build();
    assert!(
        report.contains("3 from the cache, 0 compiled")
            && report.contains("3 found in the cache without preprocessing"),
        "{report}"
    );
    assert!(report.contains("unused"), "warning lost: {report}");
    assert_same(&project, &plain, "without preprocessing");

    // util.h changes: main.c and util.c include it, so neither may skip
    // the preprocessor; warn.c may.
    let header = fs::read_to_string(project.path("util.h")).expect("header");
    fs::write(
        project.path("util.h"),
        header.replace("FACTOR 2", "FACTOR 3"),
    )
    .expect("edit");
    project.make("clean");
    let report = project.fusion_build();
    assert!(
        report.contains("1 found in the cache without preprocessing"),
        "{report}"
    );
    assert_eq!(project.run_app(), "63\n");
}

/// A header created in an earlier include directory takes the place of the
/// one used before: the unit is preprocessed again, never answered with
/// the old object.
#[test]
fn a_new_header_that_shadows_the_old_one_is_seen() {
    let Some(project) = Project::new() else {
        return;
    };
    for dir in ["inc1", "inc2"] {
        fs::create_dir(project.path(dir)).expect("dir");
    }
    fs::write(project.path("inc2/value.h"), "#define VALUE 1\n").expect("header");
    fs::write(
        project.path("shadow.c"),
        "#include <value.h>\nint value(void) { return VALUE; }\n",
    )
    .expect("source");
    let command = "cc -O2 -Iinc1 -Iinc2 -c shadow.c -o shadow.o";
    let build = || -> String {
        let output = project
            .command(BINARY)
            .args(["build", "--local", "--", "sh", "-c", command])
            .output()
            .expect("fusion build");
        assert!(output.status.success(), "{}", text(&output.stderr));
        text(&output.stderr)
    };
    let reference = || -> Vec<u8> {
        let output = project
            .command("sh")
            .args(["-c", &command.replace("shadow.o", "reference.o")])
            .output()
            .expect("cc");
        assert!(output.status.success(), "{}", text(&output.stderr));
        project.read("reference.o")
    };
    // Files written moments ago may still be changing. Not asserted here:
    // on a fine clock that lasts 100 ms, less than a loaded machine may take
    // to start the build (the test failed now and then).
    build();
    build();
    settle();
    build();
    let report = build();
    assert!(
        report.contains("1 found in the cache without preprocessing"),
        "{report}"
    );
    assert!(project.read("shadow.o") == reference());

    fs::write(project.path("inc1/value.h"), "#define VALUE 2\n").expect("shadow");
    let report = build();
    assert!(!report.contains("without preprocessing"), "{report}");
    assert!(
        project.read("shadow.o") == reference(),
        "the object of the old header was used"
    );
}

/// A unit that uses __TIME__ (or __DATE__) changes with every compilation:
/// it never skips the preprocessor.
#[test]
fn units_with_time_macros_are_always_preprocessed() {
    let Some(project) = Project::new() else {
        return;
    };
    fs::write(
        project.path("stamp.c"),
        "const char *stamp(void) { return __TIME__; }\n",
    )
    .expect("source");
    let build = || -> String {
        let output = project
            .command(BINARY)
            .args([
                "build",
                "--local",
                "--",
                "sh",
                "-c",
                "cc -O2 -c stamp.c -o stamp.o",
            ])
            .output()
            .expect("fusion build");
        assert!(output.status.success(), "{}", text(&output.stderr));
        text(&output.stderr)
    };
    build();
    let report = build();
    assert!(!report.contains("without preprocessing"), "{report}");
}

/// Depend mode: a unit not in the cache is compiled once, without running
/// the preprocessor first, when its dependency file (the build's with
/// `-MD`, or Fusion's own when the build asks for none) can list every
/// file it read. Same files as without Fusion, results found afterwards
/// without preprocessing, and a changed header is never missed.
#[test]
fn units_not_in_the_cache_compile_without_preprocessing_first() {
    for flags in ["-O2 -g -Wall -MD -MP", "-O2 -g -Wall"] {
        let Some(project) = Project::new() else {
            return;
        };
        // A `cc` that writes down every call, ahead of the real one.
        let bin = project.path("bin");
        fs::create_dir(&bin).expect("bin");
        let real = String::from_utf8(
            Command::new("sh")
                .args(["-c", "command -v cc"])
                .output()
                .expect("cc path")
                .stdout,
        )
        .expect("utf-8");
        let calls = project.path("calls.log");
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> {}\nexec {} \"$@\"\n",
            calls.display(),
            real.trim()
        );
        fs::write(bin.join("cc"), script).expect("script");
        Command::new("chmod")
            .args(["755", &bin.join("cc").to_string_lossy()])
            .status()
            .expect("chmod");
        let path = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let cflags = format!("CFLAGS={flags}");
        let build = || -> String {
            let output = project
                .command(BINARY)
                .env("PATH", &path)
                .args(["build", "--local", "--", "make", "-s", "-j4", &cflags])
                .output()
                .expect("fusion build");
            assert!(output.status.success(), "{}", text(&output.stderr));
            text(&output.stderr)
        };
        let clean = || {
            let output = project
                .command("make")
                .args(["-s", "clean"])
                .output()
                .expect("clean");
            assert!(output.status.success());
        };
        let names: &[&str] = if flags.contains("-MD") {
            OUTPUTS
        } else {
            &OUTPUTS[..3]
        };
        let read_all = || -> Vec<Vec<u8>> { names.iter().map(|name| project.read(name)).collect() };

        let output = project
            .command("make")
            .args(["-s", "app", &cflags])
            .output()
            .expect("make");
        assert!(output.status.success(), "{}", text(&output.stderr));
        let plain = read_all();
        clean();
        settle();

        // 1. Empty cache: compiled once each, never preprocessed; the same
        //    files as without Fusion.
        let _ = fs::remove_file(&calls);
        let report = build();
        assert!(report.contains("3 compiled"), "{flags}: {report}");
        let log = fs::read_to_string(&calls).expect("calls");
        // (Asking the compiler about itself, `-E -v -`, is not a unit.)
        assert!(
            !log.lines()
                .any(|call| call.contains(" -E") && call.contains(".c")),
            "{flags}: preprocessed: {log}"
        );
        assert!(
            read_all() == plain,
            "{flags}: files differ from the build without Fusion"
        );
        assert!(
            !project.path("main.d").exists() || flags.contains("-MD"),
            "{flags}: Fusion's own dependency file was left in the project"
        );

        // 2. After make clean: all from the cache, without preprocessing.
        clean();
        let report = build();
        assert!(
            report.contains("3 found in the cache without preprocessing"),
            "{flags}: {report}"
        );
        assert!(report.contains("unused"), "{flags}: warning lost: {report}");
        assert!(read_all() == plain, "{flags}: cached files differ");

        // 3. A changed header: never the old object; warn.c still cached.
        let header = fs::read_to_string(project.path("util.h")).expect("header");
        fs::write(
            project.path("util.h"),
            header.replace("FACTOR 2", "FACTOR 3"),
        )
        .expect("edit");
        clean();
        let report = build();
        assert!(
            report.contains("1 found in the cache without preprocessing"),
            "{flags}: {report}"
        );
        assert_eq!(project.run_app(), "63\n", "{flags}");
    }
}
