//! The Worker's side of S2 (keeping the Master's encrypted copies) and D4
//! (replacing its own program with one its Master signed).

use std::{
    ffi::OsString,
    fs,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use fusion_i18n::t;
use fusion_proto::v1::ArtifactEntry;

use crate::artifacts::Transfer;

/// Copies of the Master kept here, newest first beyond this many deleted.
const KEEP_COPIES: usize = 3;
pub const COPIES_DIR: &str = "master-copies";

/// This program, as the Worker runs it.
fn program() -> Result<PathBuf> {
    Ok(fs::canonicalize(std::env::current_exe()?)?)
}

/// Where the program it replaces is kept: next to the one `install.sh`
/// keeps (`<prefix>/lib/fusion/previous/`), so either can go back.
fn previous_of(program: &Path) -> PathBuf {
    let name = program.file_name().unwrap_or_default();
    match program.parent() {
        Some(bin) if bin.file_name().is_some_and(|dir| dir == "bin") => bin
            .parent()
            .unwrap_or(bin)
            .join("lib/fusion/previous")
            .join(name),
        _ => program.with_extension("previous"),
    }
}

/// Why the Master cannot update this program ("" if it can), and its SHA-256.
pub fn program_state() -> (String, String) {
    let Ok(program) = program() else {
        return (
            t!("its program cannot be found", "no se encuentra su programa"),
            String::new(),
        );
    };
    let sha256 = fusion_build::artifact::hash_file(&program)
        .map(|(sha256, _)| sha256)
        .unwrap_or_default();
    let dir = program.parent().unwrap_or(Path::new("/"));
    let blocked = if nix::unistd::access(dir, nix::unistd::AccessFlags::W_OK).is_err() {
        t!(
            "its program is in {}, which this user cannot change (installed by a package: update it with the package manager)",
            "su programa está en {}, que este usuario no puede cambiar (instalado con un paquete: actualízalo con el gestor de paquetes)",
            dir.display()
        )
    } else {
        String::new()
    };
    (blocked, sha256)
}

/// Downloads a copy of the Master into `<data dir>/master-copies` and
/// keeps the newest [`KEEP_COPIES`]. Returns its SHA-256.
pub async fn keep_copy(files: &Transfer, data_dir: &Path, entry: &ArtifactEntry) -> Result<String> {
    let name = Path::new(&entry.path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| name.ends_with(".s2"))
        .with_context(|| fusion_i18n::t!("not a copy's name", "no es el nombre de una copia"))?
        .to_owned();
    let cached = files.fetch(entry).await?;
    let dir = data_dir.join(COPIES_DIR);
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let target = dir.join(&name);
    fs::copy(&cached, &target)?;
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600))?;
    let mut copies: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(&dir)?
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".s2"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    copies.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, old) in copies.into_iter().skip(KEEP_COPIES) {
        let _ = fs::remove_file(old);
    }
    Ok(entry.sha256.clone())
}

/// Checks a program the Master sent, puts it in place of this one (keeping
/// this one) and runs it with the same arguments. Returns only on failure.
pub async fn apply_update(
    files: &Transfer,
    ca_pem: &str,
    entry: &ArtifactEntry,
    signature: &[u8],
) -> Result<()> {
    // Before downloading anything: only its own Master's CA signs updates.
    fusion_network::seal::verify_update(ca_pem, &entry.sha256, signature)?;
    let (blocked, current) = program_state();
    ensure!(blocked.is_empty(), "{blocked}");
    ensure!(
        current != entry.sha256,
        "{}",
        fusion_i18n::t!("it already runs that program", "ya ejecuta ese programa")
    );
    let downloaded = files.fetch(entry).await?;
    let program = program()?;
    let new = program.with_extension("new");
    fs::copy(&downloaded, &new)?;
    fs::set_permissions(&new, fs::Permissions::from_mode(0o755))?;
    let runs = std::process::Command::new(&new)
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if !runs {
        let _ = fs::remove_file(&new);
        anyhow::bail!(t!(
            "the new program does not run on this machine",
            "el programa nuevo no funciona en este equipo"
        ));
    }
    let previous = previous_of(&program);
    fs::create_dir_all(
        previous
            .parent()
            .context("no folder for the previous program")?,
    )?;
    fs::copy(&program, &previous)?;
    fs::rename(&new, &program)?;
    say!(
        "{}",
        t!(
            "Updated by the Master ({}…); the previous program is kept in {}. Starting the new one.",
            "Actualizado por el Master ({}…); el programa anterior queda en {}. Arrancando el nuevo.",
            &entry.sha256[..12],
            previous.display()
        )
    );
    let error = start_again(&program);
    Err(error).with_context(|| {
        fusion_i18n::t!("starting the new program", "arrancando el programa nuevo")
    })
}

/// Starts this same program again in its place, with the same arguments.
/// Returns only on failure.
pub fn restart() -> anyhow::Error {
    match program() {
        Ok(program) => start_again(&program).into(),
        Err(error) => error,
    }
}

fn start_again(program: &Path) -> std::io::Error {
    crate::prefer::stop();
    let error = std::process::Command::new(program)
        .args(without_code(std::env::args_os().skip(1)))
        .exec();
    crate::prefer::go_on();
    error
}

/// The same arguments without the pairing code: once paired, `join --code`
/// refuses to start.
fn without_code(args: impl Iterator<Item = OsString>) -> Vec<OsString> {
    let mut out = Vec::new();
    let mut skip = false;
    for arg in args {
        if std::mem::take(&mut skip) {
            continue;
        }
        if arg == "--code" {
            skip = true;
        } else if !arg.to_string_lossy().starts_with("--code=") {
            out.push(arg);
        }
    }
    out
}

/// `fusion worker rollback`: puts back the program kept by the last update
/// (and keeps the current one in its place, to go forward again).
pub fn rollback() -> Result<()> {
    let program = program()?;
    let previous = previous_of(&program);
    ensure!(
        previous.is_file(),
        t!(
            "there is no previous program in {}",
            "no hay programa anterior en {}",
            previous.display()
        )
    );
    let swap = program.with_extension("swap");
    fs::copy(&previous, &swap)?;
    fs::copy(&program, &previous)?;
    fs::rename(&swap, &program)?;
    println!(
        "{}",
        t!(
            "Back to the previous program. Restart the Worker to use it: systemctl --user restart fusion-worker",
            "Vuelta al programa anterior. Reinicia el Worker para usarlo: systemctl --user restart fusion-worker"
        )
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_program_starts_without_the_pairing_code() {
        let args = [
            "worker", "join", "--code", "123-456", "--code=1", "--name", "x",
        ];
        let kept = without_code(args.iter().map(OsString::from));
        assert_eq!(kept, ["worker", "join", "--name", "x"]);
    }

    #[test]
    fn the_previous_program_goes_where_install_sh_keeps_it() {
        assert_eq!(
            previous_of(Path::new("/home/u/.local/bin/fusion")),
            Path::new("/home/u/.local/lib/fusion/previous/fusion")
        );
        assert_eq!(
            previous_of(Path::new("/opt/f/fusion")),
            Path::new("/opt/f/fusion.previous")
        );
    }
}
