//! What this machine's owner ticked in its panel to help with: Blender's job
//! type and compilation units, without job-types.json or start options. Read
//! when the Worker starts. A change starts it again once nothing runs (see
//! `follow_owner`), so it goes through every check of a start.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use fusion_i18n::t;

/// The ticked ones, one per line. Absent: none.
pub const HELPS_FILE: &str = "helps";
pub const BLENDER: &str = "blender";
pub const COMPILE: &str = "compile";
pub const ALL: [&str; 2] = [BLENDER, COMPILE];

pub fn ticked(data_dir: &Path) -> BTreeSet<&'static str> {
    let text = fs::read_to_string(data_dir.join(HELPS_FILE)).unwrap_or_default();
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    ALL.into_iter().filter(|id| lines.contains(id)).collect()
}

/// Ticks or unticks one. Ticking checks first that it can work here: a box
/// that stays ticked without helping would be a lie.
pub fn set(data_dir: &Path, id: &str, on: bool) -> Result<()> {
    let Some(id) = ALL.into_iter().find(|known| *known == id) else {
        bail!("e_request");
    };
    if on {
        check(id, data_dir).map_err(anyhow::Error::msg)?;
    }
    let mut ids = ticked(data_dir);
    if on {
        ids.insert(id);
    } else {
        ids.remove(id);
    }
    let path = data_dir.join(HELPS_FILE);
    let text: String = ids.into_iter().flat_map(|id| [id, "\n"]).collect();
    // Whole or not at all: read again every second.
    let new = path.with_extension("new");
    fs::write(&new, text)
        .and_then(|()| fs::rename(&new, &path))
        .with_context(|| format!("writing {}", path.display()))
}

/// Why it cannot work here, looked at as a start does.
pub fn check(id: &str, data_dir: &Path) -> Result<(), String> {
    if id == COMPILE {
        let (support, bwrap) = crate::compile::support(true, data_dir);
        return match bwrap {
            Some(_) => Ok(()),
            None => Err(support.unavailable_reason),
        };
    }
    let program = blender(&crate::apps::dirs())?;
    fusion_build::blender::version(&program).map_err(|error| format!("{error:#}"))?;
    let bwrap = crate::sandbox::probe()?;
    let binary = crate::net::shim_binary(data_dir).map_err(|error| error.to_string())?;
    let looked = crate::isolation::check(&binary, &bwrap, data_dir, false);
    crate::isolation::verdict(looked).map(drop)
}

fn is_blender(name: &str) -> bool {
    let rest = name.strip_prefix("blender");
    rest.is_some_and(|rest| !rest.contains(char::is_alphabetic))
}

/// This machine's Blender: the one in the PATH, or the menu's.
pub fn blender(dirs: &[PathBuf]) -> Result<PathBuf, String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("blender"))
        .chain(crate::apps::menu_programs(dirs, "blender"));
    let mut boxed = false;
    for program in found {
        let name = |path: &Path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        };
        // By the name it is called or the one its link leads to.
        let called = name(&program).is_some_and(|name| is_blender(&name));
        let Ok(program) = program
            .canonicalize()
            .and_then(|real| real.metadata().map(|meta| meta.is_file().then_some(real)))
        else {
            continue;
        };
        let Some(program) = program else { continue };
        // Snap's and Flatpak's need their own launcher, outside the sandbox.
        // Only Blender itself, maybe with its version: not «Blender Launcher».
        match program.file_name().and_then(|name| name.to_str()) {
            Some("snap" | "flatpak") => boxed = true,
            Some(name) if called || is_blender(name) => return Ok(program),
            _ => {}
        }
    }
    Err(if boxed {
        t!(
            "this machine's Blender is a Flatpak or Snap one, which cannot run in Fusion's sandbox; use the one from blender.org or from the system's packages",
            "el Blender de este equipo es de Flatpak o Snap, y ese no puede ejecutarse en la caja de Fusion; usa el de blender.org o el de los paquetes del sistema"
        )
    } else {
        t!(
            "Blender was not found on this machine, neither among its programs nor in its menu",
            "no se encuentra Blender en este equipo, ni entre sus programas ni en su menú"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_ones_are_ticked_and_unticking_never_checks() {
        let dir = tempfile::tempdir().unwrap();
        assert!(ticked(dir.path()).is_empty());
        fs::write(dir.path().join(HELPS_FILE), "compile\nmining\n blender \n").unwrap();
        assert_eq!(ticked(dir.path()), BTreeSet::from([BLENDER, COMPILE]));
        assert!(set(dir.path(), "mining", true).is_err());
        set(dir.path(), BLENDER, false).unwrap();
        assert_eq!(ticked(dir.path()), BTreeSet::from([COMPILE]));
    }

    #[test]
    fn only_blender_itself_is_blender() {
        assert!(is_blender("blender") && is_blender("blender-4.5"));
        for name in [
            "blender-launcher",
            "blender-thumbnailer",
            "Blender Launcher",
            "x",
        ] {
            assert!(!is_blender(name), "{name}");
        }
    }

    #[test]
    fn the_menus_blender_is_found_unless_it_has_its_own_launcher() {
        let dir = tempfile::tempdir().unwrap();
        let entry = |exec: &str| {
            fs::write(
                dir.path().join("blender.desktop"),
                format!("[Desktop Entry]\nType=Application\nName=Blender\nExec={exec}\n[Other]\nExec=/bin/false\n"),
            )
            .unwrap()
        };
        let home = dir.path().join("mi blender");
        fs::create_dir(&home).unwrap();
        for name in ["blender", "flatpak"] {
            fs::write(home.join(name), "").unwrap();
        }
        let menu = |dirs: &Path| crate::apps::menu_programs(&[dirs.to_owned()], "blender");
        entry(&format!("env A=b \"{}/blender\" %f", home.display()));
        assert_eq!(menu(dir.path()), [home.join("blender")]);
        entry("blender %f");
        assert!(menu(dir.path()).is_empty(), "not a path: the PATH has it");
        entry(&format!(
            "\"{}/flatpak\" run org.blender.Blender",
            home.display()
        ));
        assert_eq!(menu(dir.path()), [home.join("flatpak")]);
        // Only where the PATH has none of its own.
        if std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .all(|path| !path.join("blender").exists())
        {
            assert!(blender(&[dir.path().to_owned()]).is_err());
            entry(&format!("\"{}/blender\"", home.display()));
            let real = home.join("blender").canonicalize().unwrap();
            assert_eq!(blender(&[dir.path().to_owned()]), Ok(real));
        }
    }
}
