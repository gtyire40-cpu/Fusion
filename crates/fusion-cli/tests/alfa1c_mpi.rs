//! End-to-end Alfa 1c test: `fusion mpi run` starts a group whose main runs
//! `mpirun` (the Workers' `mpi` adapter), which starts the MPI program on
//! the other members through Fusion's agents (no ssh); the processes talk
//! over the private network and each has the program and its files. Needs Open MPI (`mpirun`).

mod common;

use std::process::Command;

use common::{BINARY, start_master, start_named_worker};

/// Each process adds its rank + 1 with the others' (MPI_Allreduce), with
/// the Open MPI library through ctypes: no compiler or mpi4py needed.
const PROGRAM: &str = r#"
import ctypes, socket, sys
mpi = ctypes.CDLL("libmpi.so.40", mode=ctypes.RTLD_GLOBAL)
symbol = lambda name: ctypes.c_void_p(ctypes.addressof(ctypes.c_int.in_dll(mpi, name)))
world = symbol("ompi_mpi_comm_world")
mpi.MPI_Init(None, None)
rank, size, total = ctypes.c_int(), ctypes.c_int(), ctypes.c_int()
mpi.MPI_Comm_rank(world, ctypes.byref(rank))
mpi.MPI_Comm_size(world, ctypes.byref(size))
mine = ctypes.c_int(rank.value + 1)
mpi.MPI_Allreduce(ctypes.byref(mine), ctypes.byref(total), 1, symbol("ompi_mpi_int"),
                  symbol("ompi_mpi_op_sum"), world)
print("rank %d of %d on %s: sum %d" % (rank.value, size.value, socket.gethostname(), total.value),
      flush=True)
assert open(sys.argv[1]).read() == "every rank has it"
mpi.MPI_Finalize()
"#;

#[test]
fn mpirun_starts_ranks_through_fusion_without_ssh() {
    let tools = ["mpirun", "bwrap"].iter().all(|tool| {
        Command::new("sh")
            .args(["-c", &format!("command -v {tool}")])
            .output()
            .is_ok_and(|output| output.status.success())
    });
    let reason = common::no_private_network();
    if !tools || reason.is_some() {
        assert!(
            std::env::var_os("FUSION_REQUIRE_MPI").is_none(),
            "FUSION_REQUIRE_MPI is set but there is no Open MPI or private network: {reason:?}"
        );
        eprintln!("skipped: no Open MPI or private network: {reason:?}");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    // FUSION_TEST_MPIRUN: another Open MPI (say conda's), with its folder.
    let types = match std::env::var("FUSION_TEST_MPIRUN") {
        Ok(mpirun) => {
            let prefix = std::path::Path::new(&mpirun)
                .parent()
                .and_then(std::path::Path::parent)
                .expect("mpirun in a bin folder")
                .to_owned();
            serde_json::json!({
                "mpi": { "program": mpirun, "adapter": "mpi", "read_only": [prefix] }
            })
        }
        Err(_) => serde_json::json!({ "mpi": { "program": "/usr/bin/mpirun", "adapter": "mpi" } }),
    }
    .to_string();
    let mut workers = Vec::new();
    for name in ["mpi-a", "mpi-b", "mpi-c"] {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("job-types.json"), &types).expect("job types");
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
    std::fs::write(work.path().join("sum.py"), PROGRAM).expect("program");
    std::fs::write(work.path().join("extra.txt"), "every rank has it").expect("file");
    // `fusion mpi run` asks for the Open MPI of the `mpirun` on its PATH.
    let path = match std::env::var("FUSION_TEST_MPIRUN") {
        Ok(mpirun) => format!(
            "{}:{}",
            std::path::Path::new(&mpirun)
                .parent()
                .expect("bin")
                .display(),
            std::env::var("PATH").unwrap_or_default()
        ),
        Err(_) => std::env::var("PATH").unwrap_or_default(),
    };
    let output = Command::new(BINARY)
        .current_dir(work.path())
        .env("PATH", &path)
        .args(["mpi", "run", "--data-dir"])
        .arg(data_dir.path())
        .args([
            "--ranks",
            "3",
            "--file",
            "extra.txt",
            "sum.py",
            "in/extra.txt",
        ])
        .output()
        .expect("mpi run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    for (rank, host) in [(0, "main-0"), (1, "rank-0"), (2, "rank-1")] {
        let line = format!("rank {rank} of 3 on {host}: sum 6");
        assert!(
            stdout.contains(&line),
            "no {line:?} in:\n{stdout}\n{stderr}"
        );
    }

    // An Open MPI the Workers do not have: nothing starts, and it says why.
    let child = Command::new(BINARY)
        .current_dir(work.path())
        .args(["mpi", "run", "--data-dir"])
        .arg(data_dir.path())
        .args(["--ranks", "2", "--mpi-version", "Open MPI 0.0", "sum.py"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("mpi run");
    std::thread::sleep(std::time::Duration::from_secs(35));
    let sent = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(sent.success());
    let output = child.wait_with_output().expect("wait");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(130), "{stderr}");
    assert!(
        stderr.contains("the group waits until all its 2 members fit at once")
            && stderr.contains("the job needs Open MPI 0.0"),
        "{stderr}"
    );
}
