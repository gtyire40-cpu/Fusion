//! Opens an application of this machine's menu, as its owner would by
//! clicking it: only one that is there, by its id. It belongs to the
//! owner's session, not to the Worker.

use std::{
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
};

use crate::apps::{self, Entry, Starts};

/// Where programs may be that a service's PATH does not have.
const ALSO: &str = "/usr/local/bin:/usr/bin:/bin:/usr/games:/usr/local/games:/snap/bin:/var/lib/flatpak/exports/bin";

/// The words of an Exec= line, without its %-codes; none if it is not one
/// (see the Desktop Entry Specification).
fn words(exec: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut letters = exec.chars();
    while let Some(letter) = letters.next() {
        match letter {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' => word.get_or_insert_default().push(letters.next()?),
            ' ' | '\t' if !quoted => words.extend(word.take()),
            // «%%» is a percent; the others are files and links to open,
            // its icon or its name: none.
            '%' => match letters.next()? {
                '%' => word.get_or_insert_default().push('%'),
                _ => continue,
            },
            letter => word.get_or_insert_default().push(letter),
        }
    }
    words.extend(word);
    // Flatpak's marks around a file it is not given.
    words.retain(|word| word != "@@" && word != "@@u");
    (!quoted && !words.is_empty()).then_some(words)
}

fn find(program: &str) -> Option<PathBuf> {
    let runs = |path: &Path| {
        path.metadata()
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return Some(PathBuf::from(program)).filter(|path| path.is_absolute() && runs(path));
    }
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':')
        .chain(ALSO.split(':'))
        .filter(|dir| dir.starts_with('/'))
        .map(|dir| Path::new(dir).join(program))
        .find(|path| runs(path))
}

/// What to run for it, and the name its group gets.
fn order(entry: &Entry, exec: Option<&str>) -> Option<(Vec<String>, String)> {
    let through = |launcher: &str, flatpak: &str, link: String| {
        let words = match find(launcher) {
            Some(program) => vec![program.to_str()?.to_owned(), link],
            None => vec![
                find("flatpak")?.to_str()?.to_owned(),
                "run".into(),
                flatpak.into(),
                link,
            ],
        };
        // What opens may be the launcher itself, with every other game.
        Some((words, launcher.to_owned()))
    };
    match &entry.starts {
        Some(Starts::SteamGame(game)) => through(
            "steam",
            "com.valvesoftware.Steam",
            format!("steam://rungameid/{game}"),
        ),
        Some(Starts::LutrisGame { slug, .. }) => through(
            "lutris",
            "net.lutris.Lutris",
            format!("lutris:rungame/{slug}"),
        ),
        _ => {
            let mut words = words(exec?)?;
            words[0] = find(&words[0])?.to_str()?.to_owned();
            Some((words, entry.id.clone()))
        }
    }
}

/// Opens it. False: it could not (no program, no session, or one for the
/// terminal, that needs somebody there).
pub fn open(dirs: &[PathBuf], entry: &Entry) -> bool {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    if entry.category == "terminal" {
        return false;
    }
    let exec = apps::exec(dirs, &entry.id);
    let Some((words, name)) = order(entry, exec.as_deref()) else {
        return false;
    };
    let unit = format!(
        "app-fusion-{}@{}x{}.service",
        apps::escaped(&name),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    // The owner's systemd starts it, with the session's screen. Many
    // programs leave another one behind and end: it is open while any is.
    Command::new("systemd-run")
        .args(["--user", "--quiet", "--collect", "--unit", &unit])
        .args(["-p", "ExitType=cgroup"])
        .args(["-p", "WorkingDirectory=~"])
        .arg("--")
        .args(&words)
        .output()
        .is_ok_and(|done| done.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_order_is_read_as_a_desktop_does() {
        let read = |exec: &str| words(exec).unwrap_or_default().join("|");
        assert_eq!(read("firefox %u"), "firefox");
        assert_eq!(
            read(r#"env A=b "/opt/mi juego/x" --name=%c "a\"b" 100%%"#),
            r#"env|A=b|/opt/mi juego/x|--name=|a"b|100%"#
        );
        assert_eq!(
            read("/usr/bin/flatpak run --file-forwarding org.x.Y @@u %U @@"),
            "/usr/bin/flatpak|run|--file-forwarding|org.x.Y"
        );
        assert!(words("\"sin cerrar").is_none() && words(" %U").is_none());
    }

    #[test]
    fn only_a_program_that_is_there_is_started() {
        let entry = |id: &str, category| Entry {
            id: id.into(),
            name: id.into(),
            category,
            starts: None,
            folder: None,
        };
        let there = order(&entry("x", "other"), Some("sh -c %f")).unwrap();
        assert!(there.0[0].ends_with("/sh") && there.0[0].starts_with('/'));
        assert_eq!(there.1, "x");
        assert!(order(&entry("x", "other"), Some("no-such-program-here")).is_none());
        assert!(order(&entry("x", "other"), Some("./sh")).is_none());
        assert!(!open(&[], &entry("htop", "terminal")));
        assert!(!open(&[], &entry("not-in-the-menu", "other")));
    }
}
