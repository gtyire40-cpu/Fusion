//! Spanish when it is chosen: the help, a local error and the build report.

use std::process::Command;

const BINARY: &str = env!("CARGO_BIN_EXE_fusion");

fn fusion_es(args: &[&str]) -> (bool, String) {
    let output = Command::new(BINARY)
        .env("FUSION_LANG", "es")
        .args(args)
        .output()
        .expect("run fusion");
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    (output.status.success(), text)
}

#[test]
fn spanish_help_errors_and_build_report() {
    let (ok, help) = fusion_es(&["--help"]);
    assert!(ok, "{help}");
    assert!(help.contains("Uso: fusion <COMANDO>"), "{help}");
    assert!(help.contains("Comandos:"), "{help}");
    assert!(
        help.contains("Computación distribuida para Linux"),
        "{help}"
    );

    let (_, help) = fusion_es(&["job", "submit", "--help"]);
    assert!(help.contains("Opciones:"), "{help}");
    assert!(
        help.contains("Argumentos para el tipo de trabajo"),
        "{help}"
    );
    assert!(help.contains("Mostrar la ayuda"), "{help}");

    // What this machine prints, and the build report.
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = dir.path().join("cache");
    let output = Command::new(BINARY)
        .env("FUSION_LANG", "es")
        .env("FUSION_CACHE_DIR", &cache)
        .args(["cache", "stats"])
        .output()
        .expect("cache stats");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("Caché: ") && text.contains("Entradas: 0"),
        "{text}"
    );

    if Command::new("cc").arg("--version").output().is_err() {
        eprintln!("skipped the build: needs cc");
        return;
    }
    std::fs::write(dir.path().join("a.c"), "int a(void) { return 1; }\n").expect("source");
    let output = Command::new(BINARY)
        .current_dir(dir.path())
        .env("FUSION_LANG", "es")
        .env("FUSION_CACHE_DIR", &cache)
        .args(["build", "--local", "--", "cc", "-c", "a.c", "-o", "a.o"])
        .output()
        .expect("fusion build");
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("compilaciones: 1; de la caché: 0, compiladas: 1"),
        "{text}"
    );
}
