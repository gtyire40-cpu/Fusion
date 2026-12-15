//! Language of Fusion's messages: English (the default) or Spanish.
//!
//! The choice comes from `FUSION_LANG`, else from the file written the first
//! time `fusion` runs in a terminal (`~/.config/fusion/language`), else
//! English. Unattended runs (services, scripts) never ask.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Es,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Es => "es",
        }
    }

    /// `en`, `es`, `english`, `español`, or a locale such as `es_ES.UTF-8`.
    pub fn parse(text: &str) -> Option<Lang> {
        let text = text.trim().to_lowercase();
        let base = text.split(['_', '.', '-']).next().unwrap_or("");
        match base {
            "en" | "english" | "inglés" | "ingles" => Some(Lang::En),
            "es" | "español" | "espanol" | "spanish" => Some(Lang::Es),
            _ => None,
        }
    }
}

/// Environment variable that overrides the saved language for one command.
pub const ENV: &str = "FUSION_LANG";

static LANG: OnceLock<Lang> = OnceLock::new();

/// Where the chosen language is saved.
pub fn config_path() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME")?).join(".config"),
    };
    Some(base.join("fusion").join("language"))
}

/// The saved language, if any.
pub fn saved() -> Option<Lang> {
    Lang::parse(&std::fs::read_to_string(config_path()?).ok()?)
}

/// Saves the language for the next commands (atomically).
pub fn save(lang: Lang) -> std::io::Result<PathBuf> {
    let path = config_path()
        .ok_or_else(|| std::io::Error::other("neither XDG_CONFIG_HOME nor HOME is set"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, format!("{}\n", lang.code()))?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Where `fusion-app` opens the dashboard when that was chosen for good:
/// `window` or `browser`. Without the file it asks each time.
pub fn open_in_path() -> Option<PathBuf> {
    Some(config_path()?.with_file_name("open-in"))
}

pub fn open_in() -> Option<&'static str> {
    choice(&std::fs::read_to_string(open_in_path()?).ok()?)
}

fn choice(text: &str) -> Option<&'static str> {
    match text.trim() {
        "window" => Some("window"),
        "browser" => Some("browser"),
        _ => None,
    }
}

/// Saves where `fusion-app` opens (`window` or `browser`); anything else
/// (`ask`) removes the choice, so it asks again.
pub fn set_open_in(value: &str) -> std::io::Result<()> {
    let path = open_in_path()
        .ok_or_else(|| std::io::Error::other("neither XDG_CONFIG_HOME nor HOME is set"))?;
    let Some(value) = choice(value) else {
        return match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, format!("{value}\n"))?;
    std::fs::rename(&tmp, &path)
}

fn from_env() -> Option<Lang> {
    Lang::parse(&std::env::var(ENV).ok()?)
}

/// The language of this process.
pub fn lang() -> Lang {
    *LANG.get_or_init(|| from_env().or_else(saved).unwrap_or(Lang::En))
}

pub fn is_es() -> bool {
    lang() == Lang::Es
}

/// The first time `fusion` runs in a terminal, asks for the language and
/// saves it. Does nothing if it is already chosen or nobody can answer.
pub fn ask_if_first_run() {
    if from_env().is_some() || saved().is_some() || LANG.get().is_some() {
        return;
    }
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return;
    }
    let mut stderr = std::io::stderr();
    let mut line = String::new();
    let lang = loop {
        let _ = write!(
            stderr,
            "Language / Idioma:\n  1) English\n  2) Español\nChoose / Elige [1]: "
        );
        let _ = stderr.flush();
        line.clear();
        match std::io::stdin().lock().read_line(&mut line) {
            Ok(0) | Err(_) => return, // no answer: English, ask again next time
            Ok(_) => {}
        }
        match line.trim() {
            "" | "1" => break Lang::En,
            "2" => break Lang::Es,
            other => {
                if let Some(lang) = Lang::parse(other) {
                    break lang;
                }
            }
        }
    };
    let _ = LANG.set(lang);
    match save(lang) {
        Ok(_) => eprintln!(
            "{}",
            t!(
                "Language saved. Change it with: fusion language es|en",
                "Idioma guardado. Para cambiarlo: fusion language es|en"
            )
        ),
        Err(error) => eprintln!(
            "{}",
            t!(
                "Could not save the language ({error}); asking again next time.",
                "No se pudo guardar el idioma ({error}); se preguntará otra vez."
            )
        ),
    }
}

/// A message in the user's language: `t!("English {x}", "Español {x}")`
/// takes the same format arguments as `format!` and gives a `String`.
#[macro_export]
macro_rules! t {
    ($en:literal, $es:literal $(, $($arg:tt)*)?) => {
        if $crate::is_es() {
            format!($es $(, $($arg)*)?)
        } else {
            format!($en $(, $($arg)*)?)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_window_and_browser_are_kept_choices() {
        assert_eq!(choice("window\n"), Some("window"));
        assert_eq!(choice("browser"), Some("browser"));
        assert_eq!(choice("ask"), None);
        assert_eq!(choice(""), None);
    }

    #[test]
    fn parses_codes_names_and_locales() {
        assert_eq!(Lang::parse("es"), Some(Lang::Es));
        assert_eq!(Lang::parse(" Español\n"), Some(Lang::Es));
        assert_eq!(Lang::parse("es_ES.UTF-8"), Some(Lang::Es));
        assert_eq!(Lang::parse("en_US.UTF-8"), Some(Lang::En));
        assert_eq!(Lang::parse("EN"), Some(Lang::En));
        assert_eq!(Lang::parse("fr"), None);
        assert_eq!(Lang::parse(""), None);
    }

    #[test]
    fn the_macro_picks_the_text_and_formats_it() {
        let n = 3;
        let text = if is_es() { "3 trabajos" } else { "3 jobs" };
        assert_eq!(t!("{n} jobs", "{n} trabajos"), text);
    }
}
