//! Phase 7.0 on this machine's real bubblewrap: a good sandbox passes, and
//! each barrier taken away on purpose is noticed. A check never seen failing
//! proves nothing.

mod common;

use std::{ffi::OsString, path::Path, process::Command};

use common::{BINARY, start_master, submit, wait_for_state};
use fusion_worker::{isolation, sandbox};

/// bubblewrap, or None (a failure where it is required).
fn bwrap() -> Option<std::path::PathBuf> {
    // As the Worker does: what started the tests may have left files open.
    isolation::keep_open_files_here();
    match sandbox::probe() {
        Ok(bwrap) => Some(bwrap),
        Err(reason) => {
            assert!(
                std::env::var_os("FUSION_REQUIRE_SANDBOX").is_none(),
                "FUSION_REQUIRE_SANDBOX is set but: {reason}"
            );
            eprintln!("skipped: {reason}");
            None
        }
    }
}

/// The limits, gone over in a real cgroup: each one holds, and the same test
/// with no limit set notices that none does.
#[test]
fn the_real_limits_are_enforced() {
    let look = |broken| fusion_worker::limits::look(Path::new(BINARY), broken);
    let (works, found) = match look(false) {
        Ok(seen) => seen,
        Err(reason) => {
            assert!(
                std::env::var_os("FUSION_REQUIRE_CGROUPS").is_none(),
                "FUSION_REQUIRE_CGROUPS is set but: {reason}"
            );
            eprintln!("skipped: {reason}");
            return;
        }
    };
    println!("{works:?} {found:?}");
    assert_eq!(found, Vec::new());
    assert!(works.memory && works.pids, "{works:?}");
    // The cpu controller is the only one a machine may not delegate.
    if !works.cpu {
        eprintln!("the cpu controller is not delegated here");
    }
    let (works, found) = look(true).expect("tried");
    println!("{works:?} {found:?}");
    assert_eq!(works, Default::default());
    let codes: Vec<&str> = found.iter().map(|one| one.code.as_str()).collect();
    assert!(codes.starts_with(&["L1", "L2"]), "{codes:?}");
}

#[test]
fn the_real_sandboxes_isolate() {
    let Some(bwrap) = bwrap() else { return };
    let data = tempfile::tempdir().expect("tempdir");
    for units in [false, true] {
        let found = isolation::check(Path::new(BINARY), &bwrap, data.path(), units);
        println!("units {units}: {found:?}");
        isolation::verdict(found).expect("isolates");
    }
    // Nothing is left behind.
    let left = std::fs::read_dir(data.path().join("jobs")).expect("jobs");
    assert_eq!(left.count(), 0);
}

#[test]
fn a_sandbox_opened_on_purpose_is_noticed() {
    let Some(bwrap) = bwrap() else { return };
    let data = tempfile::tempdir().expect("tempdir");
    let job = data.path().join("jobs/1");
    for dir in ["in", "out"] {
        std::fs::create_dir_all(job.join(dir)).expect("dirs");
    }
    let good = sandbox::sandbox_args(Path::new("/"), &job, "1", "1", "1", &[], None);
    let codes = |args: &[OsString]| -> Vec<String> {
        // One that cannot even be looked at is not used either.
        let found = isolation::inspect(Path::new(BINARY), &bwrap, args);
        println!("{found:?}");
        found.map_or_else(
            |_| vec!["unchecked".to_owned()],
            |found| found.into_iter().map(|one| one.code).collect(),
        )
    };
    assert_eq!(codes(&good), Vec::<String>::new());
    // The same sandbox with one thing changed.
    let text: Vec<String> = good
        .iter()
        .map(|arg| arg.to_str().expect("UTF-8").to_owned())
        .collect();
    let with = |from: &[&str], to: &[&str]| -> Vec<OsString> {
        let at = text
            .windows(from.len())
            .position(|part| part == from)
            .unwrap_or_else(|| panic!("{from:?} is not in {text:?}"));
        let mut out = text.clone();
        out.splice(at..at + from.len(), to.iter().map(|arg| (*arg).to_owned()));
        out.into_iter().map(OsString::from).collect()
    };
    let without = |name: &str| -> Vec<OsString> {
        let kept: Vec<&str> = ["mnt", "pid", "net", "ipc", "uts"]
            .into_iter()
            .filter(|other| *other != name)
            .map(|other| match other {
                "pid" => "--unshare-pid",
                "net" => "--unshare-net",
                "ipc" => "--unshare-ipc",
                "uts" => "--unshare-uts",
                _ => "--unshare-user",
            })
            .collect();
        with(&["--unshare-all"], &kept)
    };
    for name in ["pid", "net", "ipc", "uts"] {
        let found = codes(&without(name));
        assert!(
            found.iter().any(|code| code == "I1" || code == "unchecked"),
            "{name}: {found:?}"
        );
    }
    let share = data.path().join("share");
    std::fs::create_dir(&share).expect("share");
    let share = share.to_str().expect("UTF-8");
    for (code, args) in [
        // The system writable, the homes shown, one folder more to write to.
        ("I2", with(&["--ro-bind", "/", "/"], &["--bind", "/", "/"])),
        ("I4", with(&["--tmpfs", "/srv"], &[])),
        (
            "I2",
            with(
                &["--dev", "/dev"],
                &["--bind", share, "/opt", "--dev", "/dev"],
            ),
        ),
        (
            "I3",
            with(&["--chdir"], &["--cap-add", "CAP_SYS_ADMIN", "--chdir"]),
        ),
    ] {
        let found = codes(&args);
        assert!(found.contains(&code.to_owned()), "{code}: {found:?}");
    }
    // One that does not even start says so, and is not "good".
    assert!(
        isolation::inspect(
            Path::new(BINARY),
            &bwrap,
            &with(&["--chdir", "/tmp/job"], &["--chdir", "/no/such"])
        )
        .is_err()
    );
}

/// A file left open by whoever started the Worker must not reach a job.
#[test]
fn a_job_does_not_inherit_what_the_worker_had_open() {
    if bwrap().is_none() {
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let secret = worker_dir.path().join("secret");
    std::fs::write(&secret, "secreto").expect("secret");
    // Nor, in a sandbox, the keys of its session.
    let keys = isolation::keyring_question().unwrap_or_default();
    std::fs::write(
        worker_dir.path().join("job-types.json"),
        r#"{ "keys": { "program": BINARY, "sandbox": true, "fixed_args": KEYS },
             "keys-open": { "program": BINARY, "fixed_args": KEYS },
             "look": { "program": "/bin/sh", "sandbox": true,
             "fixed_args": ["-c", "ls -l /proc/self/fd; cat /proc/self/fd/9 && echo LEAKED; true"] },
             "open": { "program": "/bin/sh",
             "fixed_args": ["-c", "cat /proc/self/fd/9 && echo LEAKED; true"] } }"#
            .replace("KEYS", &format!("{keys:?}"))
            .replace("BINARY", &format!("{BINARY:?}")),
    )
    .expect("job types");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    // A Worker started by a shell that had the file open at 9.
    let mut shell = Command::new("sh");
    shell
        .args(["-c", "exec 9<\"$0\"; exec \"$@\""])
        .arg(&secret)
        .arg(BINARY);
    let (_worker, _lines, _, _) = common::start_worker_in(
        shell,
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        "e2e-worker",
        &["--allow-unlimited", "--no-systemd-scope"],
        &format!("e2e-open-{}", ports[1]),
        true,
    );
    for kind in ["look", "open"] {
        let job = submit(data_dir.path(), &[kind]);
        wait_for_state(data_dir.path(), &job, "completed");
        let (logs, _) = common::fusion_output(data_dir.path(), &["job", "logs", &job]);
        assert!(!logs.contains("LEAKED"), "{kind}: {logs}");
    }
    if keys[0].is_empty() {
        eprintln!("no keyring here");
        return;
    }
    // The job without a sandbox keeps them, and shows that this can fail.
    for (kind, sees) in [("keys", false), ("keys-open", true)] {
        let job = submit(data_dir.path(), &[kind]);
        wait_for_state(data_dir.path(), &job, "completed");
        let (logs, _) = common::fusion_output(data_dir.path(), &["job", "logs", &job]);
        assert!(logs.contains("[{"), "{kind}: {logs}");
        assert_eq!(logs.contains(r#""I6""#), sees, "{kind}: {logs}");
    }
}

/// `worker types` in a terminal that left a file open: not a problem of the
/// type, the Worker itself closes them.
#[test]
fn a_file_the_terminal_left_open_is_not_told() {
    if bwrap().is_none() {
        return;
    }
    let data = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        data.path().join("job-types.json"),
        r#"{ "look": { "program": "/bin/true", "sandbox": true } }"#,
    )
    .expect("job types");
    let output = Command::new("sh")
        .args(["-c", "exec 9</etc/passwd; exec \"$@\"", "sh", BINARY])
        .args(["worker", "types", "--data-dir"])
        .arg(data.path())
        .output()
        .expect("worker types");
    assert!(output.status.success(), "{output:?}");
}

/// Where a new /proc cannot be mounted (a Docker container), the compiler's
/// sandbox works, and so must its check.
#[test]
fn the_compilers_sandbox_is_checked_without_a_new_proc() {
    const INSIDE: &str = "FUSION_TEST_NO_NEW_PROC";
    if std::env::var_os(INSIDE).is_some() {
        // Not bwrap(): the jobs' sandbox does need a /proc.
        let bwrap = fusion_build::remote::probe_sandbox().expect("the compiler's sandbox");
        let data = tempfile::tempdir().expect("tempdir");
        let found = isolation::check(Path::new(BINARY), &bwrap, data.path(), true);
        isolation::verdict(found).expect("isolates");
        return;
    }
    let Some(bwrap) = bwrap() else { return };
    // As Docker does: a /proc partly covered, so the kernel allows no other.
    let outside = |command: &[&str]| {
        Command::new(&bwrap)
            .args(["--dev-bind", "/", "/", "--unshare-user", "--unshare-pid"])
            .args(["--proc", "/proc", "--ro-bind", "/dev/null", "/proc/kcore"])
            .args(command)
            .env(INSIDE, "1")
            .output()
            .expect("bubblewrap")
    };
    let inner = |extra: &[&str]| {
        let mut command = vec![
            "/usr/bin/env",
            "bwrap",
            "--unshare-all",
            "--ro-bind",
            "/",
            "/",
        ];
        command.extend(extra);
        command.push("/bin/true");
        outside(&command).status.success()
    };
    if !inner(&[]) || inner(&["--proc", "/proc"]) {
        eprintln!("skipped: this system cannot imitate it");
        return;
    }
    let test = std::env::current_exe().expect("this test");
    let output = outside(&[
        test.to_str().expect("UTF-8"),
        "--exact",
        "the_compilers_sandbox_is_checked_without_a_new_proc",
        "--nocapture",
    ]);
    assert!(output.status.success(), "{output:?}");
}

/// A sandbox that fails on one Worker is not the job's failure: it waits
/// without using its attempts, that Worker stops offering the type, and
/// another one runs it.
#[test]
fn a_job_whose_sandbox_fails_goes_to_another_worker() {
    if bwrap().is_none() {
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let worker = |name: &str| {
        let dir = tempfile::tempdir().expect("tempdir");
        let shown = tempfile::tempdir_in("/var/tmp").expect("shown");
        std::fs::write(
            dir.path().join("job-types.json"),
            format!(
                r#"{{ "look": {{ "program": "/bin/true", "sandbox": true, "read_only": [{:?}] }} }}"#,
                shown.path()
            ),
        )
        .expect("job types");
        let running = common::start_worker_on(
            data_dir.path(),
            dir.path(),
            ports,
            &fingerprint,
            name,
            &["--allow-unlimited", "--no-systemd-scope"],
            &format!("e2e-{name}-{}", ports[1]),
        );
        (dir, shown, running)
    };
    let (_dir, shown, _broken) = worker("broken");
    // Its sandbox cannot be made any more.
    shown.close().expect("deleted");
    let output = common::fusion(data_dir.path(), &["job", "submit", "look"]);
    let job = output.split_whitespace().nth(1).expect("job ID").to_owned();
    // It goes off at the third time in a row, after waiting 1 s and 2 s.
    let started = std::time::Instant::now();
    loop {
        let (out, err) = common::fusion_output(data_dir.path(), &["job", "logs", &job]);
        if (out + &err).matches("not started:").count() == 3 {
            break;
        }
        assert!(started.elapsed().as_secs() < 40, "never sent back 3 times");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let _healthy = worker("healthy");
    let show = wait_for_state(data_dir.path(), &job, "completed");
    assert!(show.contains("healthy"), "{show}");
}

/// A program installed beside the Worker's data (~/.local/share), or right in
/// it: its folder shows, the Worker's key does not. The check notices one
/// that shows.
#[test]
fn a_program_beside_the_workers_data_does_not_see_it() {
    let Some(bwrap) = bwrap() else { return };
    let share = tempfile::tempdir_in("/var/tmp").expect("tempdir");
    let share = std::fs::canonicalize(share.path()).expect("real");
    let data = share.join("fusion");
    let job = data.join("jobs/1");
    for dir in ["in", "out"] {
        std::fs::create_dir_all(job.join(dir)).expect("dirs");
    }
    let key = data.join("node.key");
    std::fs::write(&key, "CLAVE").expect("key");
    std::fs::write(share.join("beside.txt"), "SUYO").expect("beside");
    // Not renamed: where `cat` is one program with many names (Alpine, new
    // Ubuntu), it does what its own name says.
    for program in [share.join("cat"), data.join("cat")] {
        std::fs::copy("/bin/cat", &program).expect("program");
        let args = sandbox::sandbox_args(&program, &job, "1", "1", "1", &[], None);
        let reads = |path: &Path| {
            let output = Command::new(&bwrap)
                .args(&args)
                .args([&program, path])
                .output()
                .expect("bubblewrap");
            println!("{output:?}");
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        assert!(reads(&program).len() > 1000, "it does not start");
        assert_eq!(reads(&key), "", "{}", program.display());
        let found = isolation::inspect(Path::new(BINARY), &bwrap, &args);
        assert_eq!(found, Ok(Vec::new()), "{}", program.display());
        // As it was: the data not hidden again.
        let last = args
            .windows(2)
            .rposition(|part| part == ["--tmpfs".into(), OsString::from(&data)]);
        if program.starts_with(&data) {
            assert_eq!(reads(&share.join("beside.txt")), "");
        } else {
            assert_eq!(reads(&share.join("beside.txt")), "SUYO");
            let mut open = args.clone();
            open.drain(last.expect("hidden")..last.expect("hidden") + 2);
            let found = isolation::inspect(Path::new(BINARY), &bwrap, &open).expect("looked");
            assert!(found.iter().any(|one| one.code == "I4"), "{found:?}");
        }
    }
}

/// FCC, the closed root for real: the job sees its folder and nothing else
/// of the system, its result is reused, and changing the folder is enough
/// for the next one to be computed again, without restarting anything.
#[test]
fn a_closed_root_shows_only_what_the_result_depends_on() {
    if bwrap().is_none() {
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let shown = tempfile::tempdir_in("/var/tmp").expect("shown");
    let table = shown.path().join("table");
    std::fs::write(&table, "one\n").expect("table");
    // Only what the shell does by itself: there is no `cat` in there.
    let script = format!(
        r#"read -r seen < {table:?}; echo "$1 $seen" > out/result
           echo "id=$FUSION_JOB_ID zone=$TZ"
           for path in /etc /usr/bin/env /usr/share /home /run/fusion; do
               [ -e "$path" ] && echo "SEES $path"; done; true"#
    );
    std::fs::write(
        worker_dir.path().join("job-types.json"),
        serde_json::json!({ "closed": {
            "program": "/bin/sh", "fixed_args": ["-c", script, "closed"], "allow_args": true,
            "sandbox": true, "files": true, "cacheable": true, "closed_root": true,
            "read_only": [shown.path()],
        } })
        .to_string(),
    )
    .expect("job types");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let _worker = common::start_worker_on(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        "e2e-worker",
        &["--allow-unlimited", "--no-systemd-scope"],
        &format!("e2e-closed-{}", ports[1]),
    );
    let files = tempfile::tempdir().expect("tempdir");
    let run = |argument: &str| {
        let job = submit(data_dir.path(), &["closed", "--", argument]);
        wait_for_state(data_dir.path(), &job, "completed");
        let to = files.path().join(&job);
        let to = to.to_str().expect("UTF-8");
        common::fusion(data_dir.path(), &["job", "fetch", &job, to]);
        let result = std::fs::read_to_string(Path::new(to).join("result")).expect("result");
        let (logs, _) = common::fusion_output(data_dir.path(), &["job", "logs", &job]);
        (result, logs)
    };
    // Three confirmed results of the type, two runs each, and then reused.
    for argument in ["a", "b", "c", "a", "b", "c"] {
        let (result, logs) = run(argument);
        assert_eq!(result, format!("{argument} one\n"));
        assert!(logs.contains("id= zone=UTC0"), "{logs}");
        assert!(!logs.contains("SEES"), "{logs}");
    }
    let (result, logs) = run("a");
    assert_eq!(result, "a one\n");
    assert!(!logs.contains("zone="), "it ran again: {logs}");
    // As an update of the system would: the Worker looks every minute, and
    // before each job it runs. Another request makes it look now.
    std::fs::write(&table, "two\n").expect("table");
    assert_eq!(run("new").0, "new two\n");
    let (result, logs) = run("a");
    assert_eq!(result, "a two\n");
    assert!(
        logs.contains("zone="),
        "an old result was delivered: {logs}"
    );
}
