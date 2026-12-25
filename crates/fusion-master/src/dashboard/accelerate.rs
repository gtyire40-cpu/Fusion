//! «Accelerate with Fusion» in the Application library: one checkbox that
//! puts Fusion inside a program of this machine's owner, and takes it out
//! again. Blender gets a button of its own (F12 does not change) and VS
//! Code's new terminals compile through Fusion. Everything written is marked,
//! so unticking takes away exactly that and nothing else.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use fusion_i18n::t;
use serde_json::{Value, json};

const ADDON: &str = include_str!("fusion_render.py");
const ADDON_FILE: &str = "scripts/startup/fusion_render.py";
const ADDON_MARK: &str = "# Written by Fusion:";
const TERMINAL: &str = "\"terminal.integrated.env.linux\"";
/// After the value it adds: tells its own from the owner's.
const MARK: &str = "/* Fusion: accelerate */";
/// Where the compilers' names lead to Fusion, in the Master's data folder.
const SHIMS: &str = "compilers";
/// While it is there, those compilers note what they do and what an edit
/// touches is compiled ahead (Predictive Compute, see `terminals`).
const AHEAD: &str = "ahead";
const EDITORS: [&str; 5] = [
    ".config/Code/User",
    ".config/Code - OSS/User",
    ".config/VSCodium/User",
    ".var/app/com.visualstudio.code/config/Code/User",
    ".var/app/com.vscodium.codium/config/VSCodium/User",
];

fn home() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    Ok(PathBuf::from(home.context("e_acc_home")?))
}

/// Blender's settings folders, one per version (`4.5`).
fn blenders(home: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(home.join(".config/blender"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.split_once('.').is_some_and(|(major, minor)| {
                let number = |text: &str| text.parse::<u32>().is_ok();
                number(major) && number(minor)
            }) && entry.path().is_dir()
        })
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

fn editors(home: &Path) -> Vec<PathBuf> {
    EDITORS
        .iter()
        .map(|dir| home.join(dir))
        .filter(|dir| dir.is_dir())
        .collect()
}

/// Whole or not at all, through a link to the file it leads to.
fn replace(path: &Path, text: &str) -> Result<()> {
    let real = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let writing = || format!("writing {}", real.display());
    let mut new = tempfile::NamedTempFile::new_in(real.parent().context("no folder")?)
        .with_context(writing)?;
    std::io::Write::write_all(&mut new, text.as_bytes()).with_context(writing)?;
    if let Ok(meta) = fs::metadata(&real) {
        fs::set_permissions(new.path(), meta.permissions()).with_context(writing)?;
    }
    new.persist(&real).with_context(writing)?;
    Ok(())
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

// ---- Blender ----

fn addon(data_dir: &Path) -> Result<String> {
    let say = json!({
        "button": t!("Render Animation with Fusion", "Renderizar animación con Fusion"),
        "about": t!(
            "Shares out this scene's frames among the machines that help. The file must be saved",
            "Reparte los fotogramas de esta escena entre los equipos que ayudan. El archivo tiene que estar guardado"
        ),
        "save": t!("Save the file first: Fusion sends what is on disk", "Guarda antes el archivo: Fusion envía lo que hay en el disco"),
        "step": t!("Fusion renders every frame: set the frame step to 1", "Fusion hace todos los fotogramas: pon el paso de fotograma a 1"),
        "busy": t!("A render with Fusion is already under way", "Ya hay un render con Fusion en marcha"),
        "started": t!("Sent to Fusion. Its progress shows in the bar below", "Enviado a Fusion. Su avance sale en la barra de abajo"),
        "done": t!("Finished. The frames are in:", "Terminado. Los fotogramas están en:"),
        "failed": t!("Fusion could not finish the render:", "Fusion no ha podido terminar el render:"),
    });
    // JSON strings are Python strings; a path that is not UTF-8 is refused.
    let text = |path: &Path| -> Result<String> {
        Ok(serde_json::to_string(path.to_str().context("e_acc_home")?)?)
    };
    Ok(ADDON
        .replace(
            "\"@FUSION@\"",
            &text(&std::env::current_exe()?.canonicalize()?)?,
        )
        .replace("\"@DATA_DIR@\"", &text(&std::path::absolute(data_dir)?)?)
        .replace("{\"@SAY@\": \"\"}", &say.to_string()))
}

fn blender(home: &Path, data_dir: &Path, on: bool) -> Result<()> {
    let folders = blenders(home);
    if on && folders.is_empty() {
        bail!("e_acc_blender");
    }
    let files: Vec<PathBuf> = folders.iter().map(|dir| dir.join(ADDON_FILE)).collect();
    // Before touching any: one with that name that is not Fusion's stays.
    for file in &files {
        if read(file)?.is_some_and(|text| !text.starts_with(ADDON_MARK)) {
            bail!(t!(
                "{} is not Fusion's: it is left as it is",
                "{} no es de Fusion: se deja como está",
                file.display()
            ));
        }
    }
    let text = addon(data_dir)?;
    for file in &files {
        if on {
            fs::create_dir_all(file.parent().expect("a folder"))?;
            replace(file, &text)?;
        } else if file.exists() {
            fs::remove_file(file).with_context(|| format!("removing {}", file.display()))?;
        }
    }
    Ok(())
}

// ---- VS Code ----

/// Past spaces and comments, from `at`.
fn skip(text: &str, mut at: usize) -> usize {
    loop {
        let rest = &text[at..];
        let trimmed = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        at += rest.len() - trimmed.len();
        let end = if trimmed.starts_with("//") {
            trimmed.find('\n')
        } else if trimmed.starts_with("/*") {
            trimmed.find("*/").map(|end| end + 2)
        } else {
            return at;
        };
        match end {
            Some(end) => at += end,
            None => return text.len(),
        }
    }
}

/// The settings with Fusion's line right after the first brace; the rest is
/// left byte by byte (they may have comments, which JSON tools would lose).
fn with_line(text: &str, value: &Value) -> Result<String> {
    if text.contains(TERMINAL) {
        bail!("e_acc_terminal");
    }
    let text = if text.trim().is_empty() {
        "{\n}\n"
    } else {
        text
    };
    let brace = skip(text, 0);
    if !text[brace..].starts_with('{') {
        bail!("e_acc_settings");
    }
    let (before, after) = text.split_at(brace + 1);
    let comma = if after[skip(after, 0)..].starts_with('}') {
        ""
    } else {
        ","
    };
    let line = format!("\n    {TERMINAL}: {value} {MARK}{comma}");
    Ok(format!("{before}{line}{after}"))
}

/// The settings without Fusion's line. An editor may have written it again
/// in its own way: from its name to its mark, whatever is between.
fn without_line(text: &str) -> Result<String> {
    let Some(mark) = text.find(MARK) else {
        return Ok(text.to_owned());
    };
    let start = text[..mark].rfind(TERMINAL).context("e_acc_changed")?;
    // Nothing of the owner's between them.
    if !text[start..mark].contains(SHIMS_KEY) || text[start..mark].contains("\n\n") {
        bail!("e_acc_changed");
    }
    let start = text[..start].trim_end().len();
    let mut end = mark + MARK.len();
    if text[end..].trim_start().starts_with(',') {
        end += text[end..].find(',').expect("seen") + 1;
    }
    Ok(format!("{}{}", &text[..start], &text[end..]))
}

/// A variable only Fusion sets.
const SHIMS_KEY: &str = "FUSION_MASQUERADE_DIR";

/// The GCC names of this machine, as links to Fusion.
fn shims(dir: &Path) -> Result<()> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut names = BTreeSet::new();
    for dir in std::env::split_paths(&path) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if let Some(name) = entry.file_name().to_str() {
                // Clang gains nothing yet, and a link to one that a
                // sandboxed editor lacks would look like it is there.
                if fusion_build::compiler::is_compiler_name(name) && !name.contains("clang") {
                    names.insert(name.to_owned());
                }
            }
        }
    }
    if names.is_empty() {
        bail!("e_acc_gcc");
    }
    remove_shims(dir)?;
    fs::create_dir_all(dir)?;
    for name in names {
        std::os::unix::fs::symlink(&exe, dir.join(&name))
            .with_context(|| format!("creating the {name} link"))?;
    }
    Ok(())
}

/// Only the links it made.
fn remove_shims(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type()?.is_symlink() {
            fs::remove_file(entry.path())?;
        }
    }
    let _ = fs::remove_dir(dir);
    Ok(())
}

fn vscode(home: &Path, data_dir: &Path, on: bool) -> Result<()> {
    let folders = editors(home);
    if on && folders.is_empty() {
        bail!("e_acc_vscode");
    }
    let data_dir = std::path::absolute(data_dir)?;
    let dir = data_dir.join(SHIMS);
    let cache = fusion_build::cache::Cache::default_root()?;
    let value = json!({
        "PATH": format!("{}:${{env:PATH}}", dir.display()),
        SHIMS_KEY: dir,
        fusion_build::MASTER_ENV: crate::build::socket_path(&data_dir),
        // The same one from inside a Flatpak, so the Master can trim it.
        "FUSION_CACHE_DIR": cache,
        fusion_build::terminals::DIR_ENV: data_dir.join(AHEAD),
    });
    let mut changes = Vec::new();
    for folder in &folders {
        let file = folder.join("settings.json");
        let old = read(&file)?;
        let text = without_line(old.as_deref().unwrap_or_default())?;
        let new = if on { with_line(&text, &value)? } else { text };
        if old.as_deref().unwrap_or_default() != new {
            changes.push((file, old, new));
        }
    }
    if on {
        shims(&dir)?;
    }
    for (file, old, new) in changes {
        // The owner's settings as they were, kept the first time.
        let copy = file.with_extension("json.before-fusion");
        if let (true, Some(old), false) = (on, old, copy.exists()) {
            replace(&copy, &old)?;
        }
        replace(&file, &new)?;
    }
    if !on {
        remove_shims(&dir)?;
        ahead(&data_dir, false)?;
    }
    Ok(())
}

fn ahead(data_dir: &Path, on: bool) -> Result<()> {
    let dir = data_dir.join(AHEAD);
    if on {
        return Ok(fs::create_dir_all(dir)?);
    }
    // Moved first: a compiler running now cannot put a file back in it.
    let gone = data_dir.join("ahead-off");
    let missing = |error: &std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    let done = match fs::rename(&dir, &gone) {
        Err(error) if missing(&error) => return Ok(()),
        // One left halfway the last time.
        Err(_) => fs::remove_dir_all(&gone).and_then(|()| fs::rename(&dir, &gone)),
        done => done,
    };
    done.and_then(|()| fs::remove_dir_all(&gone))
        .with_context(|| format!("removing {}", dir.display()))
}

// ---- Both ----

fn is_on(id: &str, home: &Path) -> bool {
    if id == "blender" {
        return blenders(home).iter().any(|dir| {
            fs::read_to_string(dir.join(ADDON_FILE)).is_ok_and(|text| text.starts_with(ADDON_MARK))
        });
    }
    editors(home).iter().any(|dir| {
        fs::read_to_string(dir.join("settings.json")).is_ok_and(|text| text.contains(MARK))
    })
}

pub(super) fn set(data_dir: &Path, id: &str, on: bool) -> Result<Value> {
    let home = home()?;
    match id {
        "blender" => blender(&home, data_dir, on)?,
        "vscode" => vscode(&home, data_dir, on)?,
        // What is done ahead is kept where the terminals' compilers look.
        AHEAD if on && !is_on("vscode", &home) => bail!("e_acc_first"),
        AHEAD => ahead(data_dir, on)?,
        _ => bail!("e_request"),
    }
    Ok(json!({ "ok": true }))
}

/// Which are ticked, for the library's cards and the switches of a
/// diagnosis, and what was done ahead.
pub(super) fn view(data_dir: &Path) -> Value {
    let Ok(home) = home() else {
        return json!({});
    };
    let dir = data_dir.join(AHEAD);
    json!({
        "blender": is_on("blender", &home),
        "vscode": is_on("vscode", &home),
        "ahead": dir.is_dir(),
        "counts": fusion_build::terminals::counts(&dir),
    })
}

/// `fusion build` trims the compilers' cache as it ends; VS Code's terminals
/// have no such end, so the Master does it for them, once an hour.
pub(crate) fn trim_cache() -> Result<()> {
    if home().is_ok_and(|home| is_on("vscode", &home)) {
        let root = fusion_build::cache::Cache::default_root()?;
        fusion_build::cache::Cache::open(root).trim(fusion_build::build::max_cache_bytes()?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_editors_settings_come_back_byte_by_byte() {
        let value = json!({ "PATH": "/x:${env:PATH}", SHIMS_KEY: "/x" });
        for text in [
            "{\n    \"a\": 1,\n    // mine }\n    \"b\": {}\n}",
            "// first { line\n/* { */ {\r\n\t\"a\": true\r\n}\r\n",
            "{\n}\n",
            "{ // nothing yet\n}",
            "{\"a\":1}",
        ] {
            let on = with_line(text, &value).unwrap();
            assert!(on.contains(MARK), "{on}");
            assert_eq!(without_line(&on).unwrap(), text, "{on}");
            // Without comments, it is JSON with both the old and the new.
            let plain: String = on
                .replace(MARK, "")
                .lines()
                .map(|line| line.split("//").next().unwrap().to_owned() + "\n")
                .collect();
            let plain = plain.replace("/* { */", "");
            let read: Value = serde_json::from_str(&plain).expect(&plain);
            assert_eq!(read["terminal.integrated.env.linux"], value);
        }
        let on = with_line("", &value).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&without_line(&on).unwrap()).unwrap(),
            json!({})
        );
        // The owner's own is never touched, nor what is not settings.
        assert!(with_line("{ \"terminal.integrated.env.linux\": {} }", &value).is_err());
        assert!(with_line("[1]", &value).is_err());
        assert!(without_line(&format!("{{ {TERMINAL}: {{}} {MARK} }}")).is_err());
    }

    #[test]
    fn ticking_and_unticking_leaves_the_home_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let (home, data) = (dir.path().join("home"), dir.path().join("data"));
        fs::create_dir_all(&data).unwrap();
        assert!(blender(&home, &data, true).is_err(), "no Blender");
        assert!(vscode(&home, &data, true).is_err(), "no VS Code");
        let user = home.join(EDITORS[3]);
        fs::create_dir_all(&user).unwrap();
        fs::create_dir_all(home.join(".config/blender/4.5")).unwrap();
        fs::create_dir_all(home.join(".config/blender/cache")).unwrap();
        // The settings are a link, as with a folder of dotfiles.
        let real = dir.path().join("mine.json");
        fs::write(&real, "{\n    \"a\": 1\n}").unwrap();
        std::os::unix::fs::symlink(&real, user.join("settings.json")).unwrap();

        blender(&home, &data, true).unwrap();
        assert!(is_on("blender", &home) && !is_on("vscode", &home));
        let file = home.join(".config/blender/4.5").join(ADDON_FILE);
        let text = fs::read_to_string(&file).unwrap();
        assert!(
            !text.contains('@') && text.contains("\"--data-dir\""),
            "{text}"
        );
        blender(&home, &data, false).unwrap();
        assert!(!file.exists() && !is_on("blender", &home));
        fs::write(&file, "mine = 1\n").unwrap();
        assert!(blender(&home, &data, true).is_err(), "not Fusion's");
        assert!(blender(&home, &data, false).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "mine = 1\n");

        if vscode(&home, &data, true).is_err() {
            return; // a machine without GCC
        }
        assert!(is_on("vscode", &home));
        assert!(fs::read_dir(data.join(SHIMS)).unwrap().count() > 0);
        vscode(&home, &data, true).unwrap(); // twice: still one line
        assert_eq!(fs::read_to_string(&real).unwrap().matches(MARK).count(), 1);
        ahead(&data, false).unwrap();
        for _ in 0..2 {
            fs::create_dir_all(data.join("ahead-off/left")).unwrap();
            ahead(&data, true).unwrap();
            fs::write(data.join("ahead/w.log"), "x").unwrap();
            ahead(&data, false).unwrap();
            assert!(!data.join(AHEAD).exists() && !data.join("ahead-off").exists());
        }
        ahead(&data, true).unwrap();
        vscode(&home, &data, false).unwrap();
        assert!(!data.join(AHEAD).exists(), "it goes with the terminals");
        assert_eq!(fs::read_to_string(&real).unwrap(), "{\n    \"a\": 1\n}");
        assert!(user.join("settings.json").is_symlink());
        assert!(!data.join(SHIMS).exists() && !is_on("vscode", &home));
    }
}
