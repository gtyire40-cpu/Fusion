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
    //    come from the cache; util.c must be compiled again.
    let header = fs::read_to_string(project.path("util.h")).expect("header");
    fs::write(
        project.path("util.h"),
        header.replace("FACTOR 2", "FACTOR 3"),
    )
    .expect("edit");
    let report = project.fusion_build();
    assert!(report.contains("1 compiled"), "{report}");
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
