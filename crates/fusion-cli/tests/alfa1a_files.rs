//! End-to-end Alfa 1a test: job files go from the Master to the Worker
//! read-only, results come back and are fetched, a cut download resumes,
//! a corrupt one is never used, and unsafe results or paths are refused.

mod common;

use std::{path::Path, process::Command};

use common::{BINARY, fusion, fusion_output, start_master, start_worker, submit, wait_for_state};

fn sha256(path: &Path) -> String {
    let output = Command::new("sha256sum")
        .arg(path)
        .output()
        .expect("sha256sum");
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .expect("hash")
        .to_owned()
}

#[test]
fn job_files_travel_resume_and_come_back() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let files = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    // `upper` reads in/ and writes out/; it also tries to change its input
    // (refused: read-only). `linker` leaves a link to a Worker file.
    std::fs::write(
        worker_dir.path().join("job-types.json"),
        r#"{
            "echo": { "program": "/bin/echo", "allow_args": true },
            "upper": {
                "program": "/bin/sh",
                "fixed_args": ["-c", "set -e; mkdir -p out/sub; tr a-z A-Z < in/a.txt > out/a.up; tr a-z A-Z < in/dir/b.txt > out/sub/b.up; ls in/big.bin > out/sub/seen.txt; if echo x >> in/a.txt 2>/dev/null; then echo writable; fi"],
                "files": true
            },
            "linker": {
                "program": "/bin/sh",
                "fixed_args": ["-c", "ln -s /etc/hostname out/stolen"],
                "files": true
            }
        }"#,
    )
    .expect("job types");
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (_worker, _worker_lines, _, _) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope"],
    );

    let a = files.path().join("a.txt");
    let b = files.path().join("b.txt");
    let big = files.path().join("big.bin");
    std::fs::write(&a, "hola fusion\n").expect("a");
    std::fs::write(&b, "segundo archivo\n").expect("b");
    // Not compressible, so its compressed copy is about as large.
    let noise: Vec<u8> = (0..3_000_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    std::fs::write(&big, &noise).expect("big");
    let file_args = [
        "--file".to_owned(),
        a.display().to_string(),
        "--file".to_owned(),
        format!("{}=dir/b.txt", b.display()),
        "--file".to_owned(),
        big.display().to_string(),
    ];
    let mut upper: Vec<&str> = file_args.iter().map(String::as_str).collect();
    upper.push("upper");

    // Inputs arrive, results come back whole and can be fetched.
    let first = submit(data_dir.path(), &upper);
    let show = wait_for_state(data_dir.path(), &first, "completed");
    assert!(show.contains("Input files: 3 "), "{show}");
    assert!(show.contains("Result files: 3 "), "{show}");
    let fetched = files.path().join("fetched");
    let message = fusion(
        data_dir.path(),
        &["job", "fetch", &first, fetched.to_str().expect("UTF-8")],
    );
    assert!(message.contains("3 result file(s)"), "{message}");
    assert_eq!(
        std::fs::read_to_string(fetched.join("a.up")).expect("a.up"),
        "HOLA FUSION\n"
    );
    assert_eq!(
        std::fs::read_to_string(fetched.join("sub/b.up")).expect("b.up"),
        "SEGUNDO ARCHIVO\n"
    );
    assert_eq!(
        std::fs::read_to_string(fetched.join("sub/seen.txt")).expect("seen"),
        "in/big.bin\n"
    );
    // The job could not change its input: nothing said "writable".
    assert!(!fusion(data_dir.path(), &["job", "logs", &first]).contains("writable"));

    // The Worker keeps what it downloaded: the same files do not travel again.
    let big_id = sha256(&big);
    let cached = worker_dir.path().join("artifacts").join(&big_id);
    // A new download would replace the file: same inode, same copy.
    let inode =
        || std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&cached).expect("cached"));
    let before = inode();
    let again = submit(data_dir.path(), &upper);
    wait_for_state(data_dir.path(), &again, "completed");
    assert_eq!(inode(), before);

    // A download cut halfway resumes from where it stopped: leave half of
    // the compressed file as if the connection had dropped.
    let stored = std::fs::read(
        data_dir
            .path()
            .join("artifacts")
            .join(format!("{big_id}.zst")),
    )
    .expect("stored");
    remove_cached(&cached);
    let part = worker_dir
        .path()
        .join("artifacts")
        .join(format!("{big_id}.zst.part"));
    std::fs::write(&part, &stored[..stored.len() / 2]).expect("part");
    let resumed = submit(data_dir.path(), &upper);
    let show = wait_for_state(data_dir.path(), &resumed, "completed");
    assert!(show.contains("Attempts: 1/1"), "{show}");
    assert_eq!(sha256(&cached), big_id);
    assert!(!part.exists());

    // A corrupt download is never used: the job fails and its retry
    // downloads the file again from the start. This also shows the Worker
    // resumed above: a fresh download would never see the corrupt part.
    remove_cached(&cached);
    let mut corrupt = stored.clone();
    corrupt.truncate(stored.len() - 10);
    for byte in &mut corrupt[1000..1100] {
        *byte ^= 0xff;
    }
    std::fs::write(&part, &corrupt).expect("part");
    let mut retried = vec!["--retries", "1", "--retry-on", "error"];
    retried.extend_from_slice(&upper);
    let recovered = submit(data_dir.path(), &retried);
    let show = wait_for_state(data_dir.path(), &recovered, "completed");
    assert!(show.contains("Attempts: 2/2"), "{show}");
    assert_eq!(sha256(&cached), big_id);

    // A result that is a link (here to a Worker file) is refused.
    let linked = submit(data_dir.path(), &["linker"]);
    let show = wait_for_state(data_dir.path(), &linked, "failed");
    assert!(show.contains("not a regular file"), "{show}");

    // Files only for a job type that takes them.
    let a_arg = a.display().to_string();
    let plain = submit(data_dir.path(), &["--file", &a_arg, "echo", "x"]);
    let show = wait_for_state(data_dir.path(), &plain, "rejected");
    assert!(show.contains("does not take files"), "{show}");

    // Unsafe names are refused before anything is stored.
    for bad in [format!("{a_arg}=../escape"), format!("{a_arg}=/etc/x")] {
        let output = Command::new(BINARY)
            .args(["job", "submit", "--data-dir"])
            .arg(data_dir.path())
            .args(["--node", "e2e-worker", "--file", &bad, "upper"])
            .output()
            .expect("run fusion");
        assert!(!output.status.success(), "{bad} accepted");
    }
}

/// The cache is read-only: its folder must allow removing.
fn remove_cached(cached: &Path) {
    std::fs::remove_file(cached).expect("remove cached copy");
}

/// The command lines that contain `marker`, from /proc (some distribution
/// containers have no pgrep).
fn processes_with(marker: &str) -> Vec<String> {
    std::fs::read_dir("/proc")
        .expect("/proc")
        .filter_map(|entry| std::fs::read(entry.ok()?.path().join("cmdline")).ok())
        .map(|bytes| String::from_utf8_lossy(&bytes).replace('\0', " "))
        .filter(|line| line.contains(marker))
        .collect()
}

#[test]
fn any_program_can_run_in_the_sandbox() {
    if let Err(reason) = fusion_worker::sandbox::probe() {
        assert!(
            std::env::var_os("FUSION_REQUIRE_SANDBOX").is_none(),
            "FUSION_REQUIRE_SANDBOX is set but: {reason}"
        );
        eprintln!("skipped: {reason}");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let files = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let marker = format!("fusion-box-sleep-{}", ports[1]);
    // A plain shell script, nothing of Blender: what it sees from inside.
    let report = "{ cat in/a.txt; echo \"home: $(ls -A /home 2>/dev/null | wc -l)\"; echo \"net: $(tail -n +3 /proc/net/dev | wc -l)\"; echo \"job: ${FUSION_JOB_ID:+set}\"; if echo x >> in/a.txt 2>/dev/null; then echo 'input writable'; fi; }";
    std::fs::write(
        worker_dir.path().join("job-types.json"),
        format!(
            r#"{{
                "boxed": {{
                    "program": "/bin/sh",
                    "fixed_args": ["-c", "{} > out/report.txt"],
                    "files": true,
                    "sandbox": true
                }},
                "boxed-sleep": {{
                    "program": "/bin/sh",
                    "fixed_args": ["-c", "sleep 300; echo done-$0", "{marker}"],
                    "sandbox": true
                }},
                "boxed-plain": {{
                    "program": "/bin/sh",
                    "fixed_args": ["-c", "echo home: $(ls -A /home 2>/dev/null | wc -l); ls -d out"],
                    "sandbox": true
                }}
            }}"#,
            report.replace('\\', "\\\\").replace('"', "\\\"")
        ),
    )
    .expect("job types");
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (_worker, _worker_lines, _, _) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope"],
    );
    let a = files.path().join("a.txt");
    std::fs::write(&a, "hola caja\n").expect("a");
    // Past its timeout, the program inside the sandbox dies too, not only
    // bubblewrap (it runs in another session).
    let sleeper = submit(data_dir.path(), &["--timeout", "5", "boxed-sleep"]);
    let running = |marker: &str| !processes_with(marker).is_empty();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while !running(&marker) {
        assert!(
            std::time::Instant::now() < deadline,
            "never started:\n{}\n{}",
            fusion(data_dir.path(), &["job", "show", &sleeper]),
            fusion_output(data_dir.path(), &["job", "logs", &sleeper]).1
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    wait_for_state(data_dir.path(), &sleeper, "timed_out");
    std::thread::sleep(std::time::Duration::from_secs(1));
    let left = processes_with(&marker);
    assert!(left.is_empty(), "still running: {left:?}");
    let job = submit(
        data_dir.path(),
        &["--file", a.to_str().expect("UTF-8"), "boxed"],
    );
    wait_for_state(data_dir.path(), &job, "completed");
    let out = data_dir.path().join("boxed");
    fusion(
        data_dir.path(),
        &["job", "fetch", &job, out.to_str().expect("UTF-8")],
    );
    let text = std::fs::read_to_string(out.join("report.txt")).expect("report");
    assert!(text.contains("hola caja"), "{text}");
    assert!(text.contains("home: 0"), "{text}");
    assert!(text.contains("net: 0") || text.contains("net: 1"), "{text}");
    assert!(text.contains("job: set"), "{text}");
    assert!(!text.contains("input writable"), "{text}");
    // Without files too: in/ and out/ are there, the homes are not.
    let plain = submit(data_dir.path(), &["boxed-plain"]);
    wait_for_state(data_dir.path(), &plain, "completed");
    let (logs, _) = common::fusion_output(data_dir.path(), &["job", "logs", &plain]);
    assert!(logs.contains("home: 0"), "{logs}");
}
