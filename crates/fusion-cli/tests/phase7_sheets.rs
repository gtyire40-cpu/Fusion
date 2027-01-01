//! End-to-end Phase 7a: a program becomes a job type with a data sheet, in
//! the real sandbox, and a Worker runs only what its owner authorised.

mod common;

use std::{
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use common::{BINARY, fusion, restart_worker_on, start_master, start_named_worker, wait_for_state};

/// Leaves out/N.txt for each number of its range: N and the input's text.
/// Or a copy of a file with the last bit of each byte changed.
const TOOL: &str = r#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "--version")) { puts("hello\ntool 7.1 (test)"); return 0; }
    if (argc == 4 && !strcmp(argv[1], "flip")) {
        FILE *in = fopen(argv[2], "r"), *out = fopen(argv[3], "w");
        if (!in || !out) return 3;
        for (int c; (c = getc(in)) != EOF;) putc(c ^ 1, out);
        return fclose(out) ? 4 : 0;
    }
    if (argc != 6) return 2;
    char text[100] = "", name[4096];
    FILE *in = fopen(argv[1], "r");
    if (!in || !fgets(text, sizeof text, in)) return 3;
    int first = atoi(argv[2]), last = atoi(argv[3]);
    if (!strcmp(argv[5], "less")) last--;
    if (!strcmp(argv[5], "more")) last++;
    for (int n = first; n <= last; n++) {
        snprintf(name, sizeof name, "%s/%d.txt", argv[4], n);
        FILE *out = fopen(name, "w");
        if (!out) return 4;
        fprintf(out, "%d %s", n, text);
        fclose(out);
    }
    usleep(300000);
    return 0;
}
"#;

const SHEET: &str = r#"{
  "format": 1,
  "name": "numbers",
  "idempotent": true,
  "version": { "args": ["--version"], "line_starts": "tool " },
  "params": [
    { "name": "data", "kind": "input", "ends_with": ".dat" },
    { "name": "first", "kind": "integer", "min": 0, "max": 1000 },
    { "name": "last", "kind": "integer", "min": 0, "max": 1000, "not_below": "first" },
    { "name": "leaves", "kind": "choice", "of": ["right", "less", "more"] }
  ],
  "command": ["{in}/{data}", "{first}", "{last}", "{out}", "{leaves}"],
  "outputs": { "files": "range" },
  "split": { "by": "range", "first": "first", "last": "last" },
  "collect": { "as": "folder" }
}"#;

fn types(data_dir: &Path, args: &[&str]) -> Output {
    Command::new(BINARY)
        .args(["worker", "types"])
        .args(args)
        .arg("--data-dir")
        .arg(data_dir)
        .stdin(Stdio::null())
        .output()
        .expect("fusion worker types")
}

fn said(output: &Output) -> String {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    text(&output.stdout) + &text(&output.stderr)
}

/// What needs no sandbox: nothing is installed by accident.
#[test]
fn nothing_is_installed_without_an_answer_or_with_a_wrong_sheet() {
    let data = tempfile::tempdir().expect("tempdir");
    let file = data.path().join("numbers.json");
    std::fs::write(&file, SHEET).expect("sheet");
    let sheet = file.to_str().expect("UTF-8");
    let add = ["add", sheet, "--program", "/bin/ls"];
    // By ssh or in a script: it neither waits nor takes silence for a yes.
    let output = types(data.path(), &add);
    assert!(!output.status.success());
    assert!(said(&output).contains("--yes"), "{}", said(&output));
    for (from, to, program, code) in [
        ("{leaves}", "{levels}", "/bin/ls", "F05: "),
        ("{leaves}", "{leaves}", "/bin/sh", "F07: "),
        ("{leaves}", "{leaves}", "/no/such/program", "F10: "),
        ("\"numbers\"", "\"echo\"", "/bin/ls", "F08: "),
    ] {
        std::fs::write(&file, SHEET.replace(from, to)).expect("sheet");
        let output = types(data.path(), &["add", sheet, "--program", program, "--yes"]);
        assert!(!output.status.success());
        assert!(said(&output).contains(code), "{code}{}", said(&output));
    }
    assert!(!data.path().join("types.d").exists());
    let output = types(data.path(), &["remove", "echo"]);
    assert!(!output.status.success());
    assert!(said(&output).contains("not a sheet"), "{}", said(&output));
    assert!(!types(data.path(), &["remove", "numbers"]).status.success());
    // And without sheets the command says what it always did, wherever
    // --data-dir goes.
    let output = types(data.path(), &[]);
    assert!(output.status.success(), "{}", said(&output));
    assert_eq!(
        said(&output).matches("ready").count(),
        2,
        "{}",
        said(&output)
    );
}

/// Compiled here: a real program on every distribution. None: skipped.
fn tool(dir: &Path) -> Option<PathBuf> {
    if let Err(reason) = fusion_worker::sandbox::probe() {
        assert!(
            std::env::var_os("FUSION_REQUIRE_SANDBOX").is_none(),
            "FUSION_REQUIRE_SANDBOX is set but: {reason}"
        );
        eprintln!("skipped: {reason}");
        return None;
    }
    std::fs::write(dir.join("tool.c"), TOOL).expect("source");
    let built = Command::new("cc")
        .current_dir(dir)
        .args(["tool.c", "-o", "tool"])
        .status()
        .expect("a C compiler");
    assert!(built.success());
    Some(dir.join("tool"))
}

const FLAGS: [&str; 2] = ["--allow-unlimited", "--no-systemd-scope"];

/// Each Worker keeps a copy of this big test program in /tmp: the tests that
/// start several take turns.
static TURN: Mutex<()> = Mutex::new(());

#[test]
fn a_type_added_with_a_sheet_runs_a_batch_on_two_workers() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let place = tempfile::tempdir().expect("tempdir");
    let Some(tool) = tool(place.path()) else {
        return;
    };
    let tool = tool.to_str().expect("UTF-8");
    let sheet = place.path().join("numbers.json");
    std::fs::write(&sheet, SHEET).expect("sheet");
    let other = place.path().join("other.json");
    std::fs::write(&other, SHEET.replace("\"numbers\"", "\"other\"")).expect("sheet");
    let input = place.path().join("a.dat");
    std::fs::write(&input, "hola").expect("input");
    let input = input.to_str().expect("UTF-8");

    let master = tempfile::tempdir().expect("tempdir");
    let workers = [(); 2].map(|()| tempfile::tempdir().expect("tempdir"));
    for worker in &workers {
        for file in [&sheet, &other] {
            let file = file.to_str().expect("UTF-8");
            let output = types(worker.path(), &["add", file, "--program", tool, "--yes"]);
            let said = said(&output);
            assert!(output.status.success(), "{said}");
            // The owner sees what they allow.
            assert!(
                said.contains("7.1 (test)") && said.contains("{in}/{data}"),
                "{said}"
            );
        }
        let output = types(worker.path(), &[]);
        assert!(output.status.success(), "{}", said(&output));
        assert_eq!(said(&output).matches("version 7.1 (test)").count(), 2);
    }
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(master.path(), ports);
    let start = |at: usize, name: &str| {
        start_named_worker(
            master.path(),
            workers[at].path(),
            ports,
            &fingerprint,
            name,
            &FLAGS,
        )
    };
    let first = start(0, "e2e-worker");
    let _second = start(1, "w-two");

    let output = fusion(
        master.path(),
        &[
            "job", "submit", "--range", "1-20", "--per", "3", "--file", input, "numbers", "a.dat",
            "{first}", "{last}", "right",
        ],
    );
    let batch = output
        .split_whitespace()
        .nth(1)
        .expect("batch ID")
        .to_owned();
    let deadline = Instant::now() + Duration::from_secs(90);
    let show = loop {
        let show = fusion(master.path(), &["batch", "show", &batch]);
        if show.contains("Done: 7/7 ") {
            break show;
        }
        assert!(Instant::now() < deadline, "batch never finished:\n{show}");
        std::thread::sleep(Duration::from_millis(300));
    };
    assert!(
        show.contains("e2e-worker") && show.contains("w-two"),
        "{show}"
    );
    let folder = place.path().join("results");
    let to = folder.to_str().expect("UTF-8");
    fusion(master.path(), &["batch", "fetch", &batch, to]);
    for number in 1..=20 {
        let text = std::fs::read_to_string(folder.join(format!("{number}.txt"))).expect("result");
        assert_eq!(text, format!("{number} hola"));
    }

    // Its program ends well and leaves something else: the job fails.
    let one = |job_type: &str, values: &[&str]| {
        let mut args = vec!["--file", input, job_type];
        args.extend(values);
        common::submit(master.path(), &args)
    };
    for leaves in ["less", "more"] {
        let job = one("numbers", &["a.dat", "1", "2", leaves]);
        let show = wait_for_state(master.path(), &job, "failed");
        assert!(show.contains("F13: "), "{show}");
    }
    // The Worker checks the values, whatever the Master sends.
    let job = one("numbers", &["a.dat", "2", "1", "right"]);
    let show = wait_for_state(master.path(), &job, "rejected");
    assert!(show.contains("F11: "), "{show}");

    // One byte changed: after a restart that type is off, the rest goes on.
    drop(first);
    let installed = workers[0].path().join("types.d/numbers.json");
    std::fs::write(&installed, format!("{SHEET}\n")).expect("change it");
    let output = types(workers[0].path(), &[]);
    assert!(!output.status.success());
    assert!(said(&output).contains("F08: "), "{}", said(&output));
    let machine = format!("e2e-e2e-worker-{}", ports[1]);
    let _again = restart_worker_on(
        master.path(),
        workers[0].path(),
        ports,
        &fingerprint,
        "e2e-worker",
        &FLAGS,
        &machine,
    );
    let job = one("other", &["a.dat", "5", "5", "right"]);
    wait_for_state(master.path(), &job, "completed");
    let refused = Command::new(BINARY)
        .args(["job", "submit", "--data-dir"])
        .arg(master.path())
        .args([
            "--node",
            "e2e-worker",
            "--file",
            input,
            "numbers",
            "a.dat",
            "1",
            "1",
            "right",
        ])
        .output()
        .expect("job submit");
    if refused.status.success() {
        let job = said(&refused)
            .split_whitespace()
            .nth(1)
            .expect("job ID")
            .to_owned();
        let show = fusion(master.path(), &["job", "show", &job]);
        assert!(!show.contains("State: completed"), "{show}");
    }
    assert!(
        types(workers[0].path(), &["remove", "numbers"])
            .status
            .success()
    );
    assert!(types(workers[0].path(), &[]).status.success());
}

/// Phase 7b: the same name from another sheet is another type. A batch uses
/// the one most Workers have, and says why the other Worker gets nothing.
#[test]
fn a_batch_never_mixes_two_sheets_with_the_same_name() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let place = tempfile::tempdir().expect("tempdir");
    let Some(tool) = tool(place.path()) else {
        return;
    };
    let tool = tool.to_str().expect("UTF-8");
    let input = place.path().join("a.dat");
    std::fs::write(&input, "hola").expect("input");
    let input = input.to_str().expect("UTF-8");
    let master = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(master.path(), ports);
    let names = ["w-odd", "w-two", "w-three"];
    let workers = names.map(|_| tempfile::tempdir().expect("tempdir"));
    let mut running = Vec::new();
    for (name, worker) in names.iter().zip(&workers) {
        // One more line: the same work, another fingerprint.
        let sheet = place.path().join("numbers.json");
        let end = if *name == "w-odd" { "\n" } else { "" };
        std::fs::write(&sheet, format!("{SHEET}{end}")).expect("sheet");
        let sheet = sheet.to_str().expect("UTF-8");
        let output = types(worker.path(), &["add", sheet, "--program", tool, "--yes"]);
        assert!(output.status.success(), "{}", said(&output));
        running.push(start_named_worker(
            master.path(),
            worker.path(),
            ports,
            &fingerprint,
            name,
            &FLAGS,
        ));
    }
    // Every Worker runs one of its own first: a batch is tied to a sheet with
    // the Workers the Master has at that moment, and with only two of these
    // three there is no majority (one each), so which sheet wins would be
    // whichever fingerprint sorts last. Single jobs are tied to no sheet.
    for name in names {
        let output = fusion(
            master.path(),
            &[
                "job", "submit", "--node", name, "--file", input, "numbers", "a.dat", "1", "1",
                "right",
            ],
        );
        let job = output
            .split_whitespace()
            .find(|word| word.len() == 36 && word.matches('-').count() == 4)
            .unwrap_or_else(|| panic!("a job ID in {output}"));
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let show = fusion(master.path(), &["job", "show", job]);
            if show.contains("State: completed") {
                break;
            }
            assert!(Instant::now() < deadline, "{name} never ran it:\n{show}");
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    let batch = |extra: &[&str]| {
        let mut args = vec!["job", "submit", "--range", "1-12", "--per", "1"];
        args.extend(extra);
        args.extend([
            "--file", input, "numbers", "a.dat", "{first}", "{last}", "right",
        ]);
        let output = fusion(master.path(), &args);
        let batch = output.split_whitespace().nth(1).expect("batch ID");
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let show = fusion(master.path(), &["batch", "show", batch]);
            if show.contains("Done: 12/12 ") {
                break show;
            }
            assert!(Instant::now() < deadline, "batch never finished:\n{show}");
            std::thread::sleep(Duration::from_millis(300));
        }
    };
    let done = batch(&[]);
    // A piece of this batch: Fusion may have queued the next one ahead of
    // time (predictive compute), and that one has no Worker yet.
    assert!(!done.contains("w-odd"), "{done}");
    // With why it got nothing.
    let jobs = fusion(master.path(), &["job", "list"]);
    let show = jobs
        .split_whitespace()
        .filter(|word| word.len() == 36 && word.matches('-').count() == 4)
        .map(|job| fusion(master.path(), &["job", "show", job]))
        .find(|show| show.contains("w-odd: F14: "))
        .unwrap_or_else(|| panic!("no piece says why w-odd got nothing:\n{jobs}"));
    assert!(show.contains("Requirements: sheet "), "{show}");
    // Asked for by name, it does the whole batch with its own.
    let show = batch(&["--node", "w-odd"]);
    assert!(
        !show.contains("w-two") && !show.contains("w-three"),
        "{show}"
    );
}

/// Phase 7c: each piece gets only its own file, and the results come back
/// joined: blocks of one file, and one file per piece.
#[test]
fn a_file_is_split_and_joined_as_its_sheet_says() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let place = tempfile::tempdir().expect("tempdir");
    let Some(tool) = tool(place.path()) else {
        return;
    };
    let tool = tool.to_str().expect("UTF-8");
    let sheet = |name: &str, split: &str, collect: &str| {
        format!(
            r#"{{ "format": 1, "name": "{name}", "idempotent": true,
              "version": {{ "args": ["--version"], "line_starts": "tool " }},
              "params": [{{ "name": "data", "kind": "input" }}],
              "command": ["flip", "{{in}}/{{data}}", "{{out}}/{{data}}"],
              "outputs": {{ "files": 1 }},
              "split": {{ {split} }}, "collect": {{ "as": "{collect}" }} }}"#
        )
    };
    let blocks = sheet(
        "flip-blocks",
        r#""by": "blocks", "input": "data", "mib": 1"#,
        "concat",
    );
    let files = sheet("flip-files", r#""by": "files", "input": "data""#, "folder");
    let master = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(master.path(), ports);
    let names = ["w-one", "w-two"];
    let workers = names.map(|_| tempfile::tempdir().expect("tempdir"));
    let mut running = Vec::new();
    for (name, worker) in names.iter().zip(&workers) {
        for text in [&blocks, &files] {
            let file = place.path().join("sheet.json");
            std::fs::write(&file, text).expect("sheet");
            let file = file.to_str().expect("UTF-8");
            let output = types(worker.path(), &["add", file, "--program", tool, "--yes"]);
            assert!(output.status.success(), "{}", said(&output));
        }
        running.push(start_named_worker(
            master.path(),
            worker.path(),
            ports,
            &fingerprint,
            name,
            &FLAGS,
        ));
    }
    // As a person does it: by the sheet's name, or with its file.
    for (name, text) in [("blocks.json", &blocks), ("files.json", &files)] {
        std::fs::write(place.path().join(name), text).expect("sheet");
    }
    let path = |name: &str| {
        let path = place.path().join(name);
        path.to_str().expect("UTF-8").to_owned()
    };
    fusion(master.path(), &["type", "import", &path("blocks.json")]);
    let list = fusion(master.path(), &["type", "list"]);
    assert!(
        list.contains("flip-blocks") && list.contains("data: "),
        "{list}"
    );
    let run = |sheet: &str, input: &str, pieces: u64, out: &str| {
        let input = format!("data={}", path(input));
        let said = fusion(
            master.path(),
            &["type", "run", sheet, "--input", &input, "--out", &path(out)],
        );
        assert!(said.contains(&format!("in {pieces} piece(s)")), "{said}");
    };
    let flipped = |bytes: &[u8]| bytes.iter().map(|byte| byte ^ 1).collect::<Vec<u8>>();

    // A length that is no whole number of blocks, and no two alike.
    let bytes: Vec<u8> = (0..5_500_000u32)
        .map(|at| (at.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    let whole = place.path().join("mi copia.tar");
    std::fs::write(&whole, &bytes).expect("data");
    run("flip-blocks", "mi copia.tar", 6, "joined");
    let joined = std::fs::read(path("joined")).expect("joined");
    assert!(joined == flipped(&bytes));

    // The folder's files, but not a hidden one.
    std::fs::create_dir_all(path("videos/.hidden")).expect("folder");
    std::fs::write(path("videos/.nomedia"), "").expect("hidden");
    let data: Vec<PathBuf> = (0..5)
        .map(|at| {
            let file = place
                .path()
                .join("videos")
                .join(format!("mi vídeo ({at}) & más.mp4"));
            std::fs::write(&file, format!("vídeo {at}")).expect("data");
            file
        })
        .collect();
    run(&path("files.json"), "videos", 5, "folder");
    let out = place.path().join("folder");
    assert_eq!(std::fs::read_dir(&out).expect("folder").count(), 5);
    for file in &data {
        let result = std::fs::read(out.join(file.file_name().expect("name"))).expect("result");
        assert_eq!(result, flipped(&std::fs::read(file).expect("data")));
    }
}
