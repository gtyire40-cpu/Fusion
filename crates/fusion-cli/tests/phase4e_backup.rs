//! S1: copies of the Master's database, made while it runs, and a restore
//! that brings back the Workers it knew.

mod common;

use common::{fusion, start_master, start_worker};

#[test]
fn a_copy_made_while_running_restores_the_workers() {
    let data_dir = tempfile::tempdir().expect("tempdir");
    let worker_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let (worker, _lines, node_id, _) = start_worker(
        data_dir.path(),
        worker_dir.path(),
        ports,
        &fingerprint,
        &["--allow-unlimited", "--no-systemd-scope"],
    );

    // While the Master runs.
    let copy = data_dir.path().join("copy.sqlite3");
    let output = fusion(
        data_dir.path(),
        &[
            "master",
            "backup",
            "--output",
            copy.to_str().expect("UTF-8"),
        ],
    );
    assert!(output.contains("(checked)"), "{output}");
    assert!(output.contains("ca-key.pem"), "{output}");
    // The daily copy was made when the Master started.
    let daily = std::fs::read_dir(data_dir.path().join("backups"))
        .expect("backups")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("fusion-"))
        .count();
    assert_eq!(daily, 1);

    // A restore is refused while the Master runs.
    let refused = std::process::Command::new(common::BINARY)
        .args(["master", "restore", "--data-dir"])
        .arg(data_dir.path())
        .arg(&copy)
        .output()
        .expect("restore");
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("stop it first"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // The Worker is forgotten (revoked and its records deleted), then the
    // copy brings it back.
    drop(worker);
    fusion(data_dir.path(), &["master", "revoke", &node_id]);
    fusion(data_dir.path(), &["master", "forget", &node_id]);
    assert!(!fusion(data_dir.path(), &["master", "nodes"]).contains(&node_id));
    drop(master);
    let output = fusion(
        data_dir.path(),
        &["master", "restore", copy.to_str().expect("UTF-8")],
    );
    assert!(output.contains("is kept as"), "{output}");
    let nodes = fusion(data_dir.path(), &["master", "nodes"]);
    assert!(nodes.contains(&node_id), "{nodes}");
    assert!(!nodes.contains("revoked"), "{nodes}");
    // The Master starts on the restored database.
    let (_master, _out, again) = start_master(data_dir.path(), ports);
    assert_eq!(again, fingerprint);
}
