//! End-to-end Alfa 1c test: a group starts only when all its members fit
//! at once, and when one fails the whole group starts again.

mod common;

use std::process::Command;

use common::{BINARY, fusion, fusion_output, start_master, start_named_worker};

#[test]
fn a_group_starts_whole_or_not_at_all() {
    let bwrap = Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "true"])
        .output();
    let tun = std::path::Path::new("/dev/net/tun").exists();
    if !bwrap.is_ok_and(|output| output.status.success()) || !tun {
        assert!(
            std::env::var_os("FUSION_REQUIRE_SANDBOX").is_none(),
            "FUSION_REQUIRE_SANDBOX is set but there is no bubblewrap or /dev/net/tun"
        );
        eprintln!("skipped: no bubblewrap or /dev/net/tun");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let types =
        r#"{ "py": { "program": "/usr/bin/python3", "allow_args": true, "sandbox": true } }"#;
    let mut workers = Vec::new();
    for name in ["grp-a", "grp-b"] {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("job-types.json"), types).expect("job types");
        let worker = start_named_worker(
            data_dir.path(),
            dir.path(),
            ports,
            &fingerprint,
            name,
            &["--allow-unlimited", "--no-systemd-scope"],
        );
        workers.push((dir, worker));
    }
    let work = tempfile::tempdir().expect("tempdir");
    let template = work.path().join("group.json");
    let py = |code: &str| serde_json::json!({ "type": "py", "args": ["-c", code] });

    // Three members, each taking a whole Worker, and two Workers: none
    // starts, and each says why.
    let json = serde_json::json!({
        "name": "big", "group": true,
        "roles": { "rank": { "type": "py", "count": 3, "args": ["-c", "pass"] } },
    });
    std::fs::write(&template, json.to_string()).expect("template");
    let started = fusion(
        data_dir.path(),
        &["service", "start", template.to_str().expect("path")],
    );
    let id = started.split_whitespace().nth(1).expect("ID").to_owned();
    std::thread::sleep(std::time::Duration::from_secs(4));
    let show = fusion(data_dir.path(), &["service", "show", &id]);
    assert_eq!(show.matches("queued").count(), 3, "{show}");
    let rank = show
        .lines()
        .find(|line| line.contains("rank-0"))
        .and_then(|line| line.split_whitespace().last())
        .expect("rank-0")
        .to_owned();
    let job = fusion(data_dir.path(), &["job", "show", &rank]);
    assert!(
        job.contains("the group waits until all its 3 members fit at once"),
        "{job}"
    );
    fusion(data_dir.path(), &["service", "stop", &id]);

    // Two members: rank fails after 2 s, so the whole group starts again
    // once (main too), then the service ends.
    let json = serde_json::json!({
        "name": "again", "group": true, "restart": 1,
        "roles": { "rank": py("import time; time.sleep(2); raise SystemExit(3)") },
        "main": py("import time; print('main up', flush=True); time.sleep(600)"),
    });
    std::fs::write(&template, json.to_string()).expect("template");
    let output = Command::new(BINARY)
        .current_dir(work.path())
        .args(["service", "run", "--data-dir"])
        .arg(data_dir.path())
        .arg(&template)
        .output()
        .expect("service run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stdout}\n{stderr}");
    assert_eq!(stdout.matches("main up").count(), 2, "{stdout}\n{stderr}");
    assert!(stderr.contains("rank-0 ended failed"), "{stderr}");
    let id = stdout
        .lines()
        .find(|line| line.contains("queued"))
        .and_then(|line| line.split_whitespace().nth(1))
        .expect("service ID")
        .to_owned();
    let show = fusion(data_dir.path(), &["service", "show", &id]);
    let job_of = |name: &str| {
        show.lines()
            .find(|line| line.contains(name))
            .and_then(|line| line.split_whitespace().last())
            .unwrap_or_else(|| panic!("no {name} in:\n{show}"))
            .to_owned()
    };
    let rank_log = fusion_output(data_dir.path(), &["job", "logs", &job_of("rank-0")]).1;
    assert!(
        rank_log.contains("its whole group starts again"),
        "{rank_log}"
    );
    let main_log = fusion_output(data_dir.path(), &["job", "logs", &job_of("main-0")]).1;
    assert!(
        main_log.contains("another member of its group stopped"),
        "{main_log}"
    );
}
