//! End-to-end Alfa 1a test of `fusion render` with a fake Blender: a shell
//! script that answers like Blender does. It checks the scene, renders in
//! the Worker's sandbox and reports from inside it what it can see, so the
//! test proves the command the Worker builds and the sandbox around it,
//! without Blender installed. Real Blender is tested on the machines.

mod common;

use std::{os::unix::fs::PermissionsExt, process::Command};

use common::{BINARY, fusion, start_master, start_named_worker};

const FAKE_BLENDER: &str = r#"#!/bin/sh
case " $* " in
*" --version "*) echo "Blender 9.9.9 Fake"; exit 0 ;;
*" --python-expr "*)
    echo "FUSION-VERSION:9.9.9 Fake"
    echo "FUSION-FRAMES:1-6"
    for arg; do case "$arg" in *.blend) grep -q UNPACKED "$arg" && echo "FUSION-PROBLEM:image not packed: //wood.png" ;; esac; done
    exit 0 ;;
esac
case " $* " in *" --disable-autoexec "*) ;; *) echo "no --disable-autoexec" >&2; exit 1 ;; esac
while [ $# -gt 0 ]; do
    case "$1" in
    --frame-start) first=$2; shift ;;
    --frame-end) last=$2; shift ;;
    --render-output) output=$2; shift ;;
    *.blend) scene=$1 ;;
    esac
    shift
done
dir=${output%/*}
writable=no
touch "${scene%/*}/x" 2>/dev/null && writable=yes
for frame in $(seq "$first" "$last"); do
    grep -q SKIPS "$scene" && [ $((frame % 2)) = 0 ] && continue
    {
        echo "frame $frame of $(cat "$scene")"
        echo "home: $(ls -A /home 2>/dev/null | wc -l)"
        echo "net: $(tail -n +3 /proc/net/dev | wc -l)"
        echo "input writable: $writable"
    } > "$(printf '%s/frame_%06d.png' "$dir" "$frame")"
done
"#;

#[test]
fn a_render_is_checked_shared_and_collected_and_runs_sandboxed() {
    if let Err(reason) = fusion_worker::sandbox::probe() {
        assert!(
            std::env::var_os("FUSION_REQUIRE_SANDBOX").is_none(),
            "FUSION_REQUIRE_SANDBOX is set but: {reason}"
        );
        eprintln!("skipped: {reason}");
        return;
    }
    let data_dir = tempfile::tempdir().expect("tempdir");
    let same = tempfile::tempdir().expect("tempdir");
    let other = tempfile::tempdir().expect("tempdir");
    let tools = tempfile::tempdir().expect("tempdir");
    let blender = tools.path().join("blender");
    std::fs::write(&blender, FAKE_BLENDER).expect("fake blender");
    std::fs::set_permissions(&blender, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let program = blender.to_str().expect("UTF-8");
    // One Worker with the launcher's Blender, one with another version.
    std::fs::write(
        same.path().join("job-types.json"),
        format!(r#"{{ "blender-render": {{ "program": "{program}", "adapter": "blender" }} }}"#),
    )
    .expect("job types");
    std::fs::write(
        other.path().join("job-types.json"),
        format!(
            r#"{{ "blender-render": {{ "program": "{program}", "adapter": "blender", "version": "3.6.0" }} }}"#
        ),
    )
    .expect("job types");
    let ports = common::free_ports();
    let (_master, _master_out, fingerprint) = start_master(data_dir.path(), ports);
    let flags = ["--allow-unlimited", "--no-systemd-scope"];
    let _same = start_named_worker(
        data_dir.path(),
        same.path(),
        ports,
        &fingerprint,
        "w-same",
        &flags,
    );
    let _other = start_named_worker(
        data_dir.path(),
        other.path(),
        ports,
        &fingerprint,
        "w-other",
        &flags,
    );

    let scene = tools.path().join("shot.blend");
    std::fs::write(&scene, "scene-1").expect("scene");
    let frames = data_dir.path().join("frames");
    let output = fusion(
        data_dir.path(),
        &[
            "render",
            scene.to_str().expect("UTF-8"),
            "--blender",
            program,
            "--per",
            "2",
            "--out",
            frames.to_str().expect("UTF-8"),
        ],
    );
    assert!(output.contains("frames 1-6"), "{output}");
    assert!(output.contains("6 result file(s)"), "{output}");
    for frame in 1..=6 {
        let text = std::fs::read_to_string(frames.join(format!("frame_{frame:06}.png")))
            .expect("every frame");
        assert!(
            text.contains(&format!("frame {frame} of scene-1")),
            "{text}"
        );
        // Inside the sandbox: none of the owner's homes, no network but
        // loopback, and the scene read-only.
        assert!(text.contains("home: 0"), "{text}");
        assert!(text.contains("net: 1"), "{text}");
        assert!(text.contains("input writable: no"), "{text}");
    }
    // Only the Worker with the same Blender rendered.
    let batch = output
        .lines()
        .find_map(|line| line.strip_prefix("Batch "))
        .and_then(|rest| rest.split_whitespace().next())
        .expect("batch ID");
    let show = fusion(data_dir.path(), &["batch", "show", batch]);
    assert!(show.contains("Done by: w-same 3"), "{show}");

    // No Worker has the Blender it asks for: it says why it waits.
    let mut waiting = Command::new(BINARY)
        .args(["render", "--data-dir"])
        .arg(data_dir.path())
        .arg(&scene)
        .args(["--blender", program, "--blender-version", "7.7"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("run fusion");
    let stdout = waiting.stdout.take().expect("stdout");
    let (lines, seen) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufRead::lines(std::io::BufReader::new(stdout)).map_while(Result::ok) {
            let _ = lines.send(line);
        }
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut told = Vec::new();
    while !told
        .iter()
        .any(|line: &String| line.contains("the job needs 7.7"))
    {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match seen.recv_timeout(left) {
            Ok(line) => told.push(line),
            Err(_) => panic!("it never said why it waits:\n{}", told.join("\n")),
        }
    }
    let _ = waiting.kill();
    let _ = waiting.wait();
    assert!(
        told.iter().any(|line| line.contains("version 3.6.0")),
        "{}",
        told.join("\n")
    );

    // A Blender that leaves a frame out and ends well: never a whole render.
    std::fs::write(&scene, "SKIPS").expect("scene");
    let holes = data_dir.path().join("holes");
    let refused = Command::new(BINARY)
        .args(["render", "--data-dir"])
        .arg(data_dir.path())
        .arg(&scene)
        .args([
            "--blender",
            program,
            "--frames",
            "1-4",
            "--per",
            "4",
            "--out",
        ])
        .arg(&holes)
        .output()
        .expect("run fusion");
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("frame_000002.png") && stderr.contains("frame_000004.png"),
        "{stderr}"
    );
    assert!(!holes.exists(), "an incomplete render was copied");

    // A scene that needs files from outside: nothing starts.
    std::fs::write(&scene, "UNPACKED").expect("scene");
    let refused = Command::new(BINARY)
        .args(["render", "--data-dir"])
        .arg(data_dir.path())
        .arg(&scene)
        .args(["--blender", program])
        .output()
        .expect("run fusion");
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("image not packed: //wood.png"), "{stderr}");
    assert!(
        !String::from_utf8_lossy(&refused.stdout).contains("queued"),
        "a batch was queued"
    );
}
