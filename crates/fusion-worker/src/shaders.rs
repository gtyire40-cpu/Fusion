//! FCC for what draws: the graphics driver compiles each game's drawing
//! programs (shaders) the first time and keeps them, but throws the oldest
//! ones away at a limit (1 GB in Mesa and NVIDIA), and then they are compiled again
//! while playing. While its owner chose it for any application, the limit is
//! raised for this user. What starts from then on takes it; what was already
//! open, the desktop included, when the session starts again.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result};

/// The drivers' own limit, and the one set here.
const USUAL_MAX: u64 = 1 << 30;
const RAISED_MAX: u64 = 10 << 30;
const SETTINGS: [(&str, &str); 2] = [
    ("MESA_SHADER_CACHE_MAX_SIZE", "10G"),
    ("__GL_SHADER_DISK_CACHE_SIZE", "10737418240"),
];
const FILE: &str = "environment.d/60-fusion-shaders.conf";

fn folder(variable: &str, usual: &str) -> PathBuf {
    let home = std::env::var_os("HOME").unwrap_or_default();
    std::env::var_os(variable)
        .filter(|path| Path::new(path).is_absolute())
        .map_or_else(|| Path::new(&home).join(usual), PathBuf::from)
}

/// Puts the setting, or takes it away; nothing if it already is so.
pub fn keep(on: bool) -> Result<()> {
    let path = folder("XDG_CONFIG_HOME", ".config").join(FILE);
    let changed = write(&path, on).with_context(|| format!("writing {}", path.display()))?;
    if changed {
        // For what starts from now on: without it, only the next session.
        let mut ask = Command::new("systemctl");
        ask.arg("--user");
        if on {
            let all = SETTINGS.map(|(name, value)| format!("{name}={value}"));
            ask.arg("set-environment").args(all);
        } else {
            ask.arg("unset-environment")
                .args(SETTINGS.map(|(name, _)| name));
        }
        let _ = ask.output();
    }
    Ok(())
}

fn write(path: &Path, on: bool) -> std::io::Result<bool> {
    if !on {
        let there = path.exists();
        if there {
            fs::remove_file(path)?;
        }
        return Ok(there);
    }
    let mut text = "# Written by Fusion while «keep what was compiled» is chosen for an application; it removes it.\n".to_owned();
    for (name, value) in SETTINGS {
        text.push_str(&format!("{name}={value}\n"));
    }
    if fs::read_to_string(path).is_ok_and(|there| there == text) {
        return Ok(false);
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::write(path, text)?;
    Ok(true)
}

/// What the drivers keep on this machine and the most they keep.
pub fn kept() -> (u64, u64) {
    let cache = folder("XDG_CACHE_HOME", ".cache");
    let bytes = [
        "mesa_shader_cache",
        "mesa_shader_cache_db",
        "nvidia/GLCache",
    ]
    .map(|name| size(&cache.join(name), 0))
    .into_iter()
    .sum();
    let raised = folder("XDG_CONFIG_HOME", ".config").join(FILE).exists();
    (bytes, if raised { RAISED_MAX } else { USUAL_MAX })
}

fn size(folder: &Path, depth: usize) -> u64 {
    let items = fs::read_dir(folder).into_iter().flatten().flatten();
    items
        .filter_map(|item| {
            let meta = item.metadata().ok()?;
            Some(if meta.is_dir() && depth < 4 {
                size(&item.path(), depth + 1)
            } else {
                meta.len()
            })
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_is_written_once_and_taken_away() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert!(!write(&path, false).unwrap());
        assert!(write(&path, true).unwrap());
        assert!(!write(&path, true).unwrap());
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\nMESA_SHADER_CACHE_MAX_SIZE=10G\n"));
        assert_eq!(size(dir.path(), 0), text.len() as u64);
        assert!(write(&path, false).unwrap());
        assert!(!path.exists());
    }
}
