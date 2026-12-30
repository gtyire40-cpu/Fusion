//! Part 6a: `fusion worker install` and `fusion master install`: a systemd
//! user service (no root) that starts with the user's session and restarts
//! the Worker or the Master if it stops.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::Parser;
use fusion_i18n::t;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Master,
    Worker,
}

impl Role {
    pub(crate) fn unit(self) -> &'static str {
        match self {
            Role::Master => "fusion-master.service",
            Role::Worker => "fusion-worker.service",
        }
    }

    fn subcommand(self) -> [&'static str; 2] {
        match self {
            Role::Master => ["master", "start"],
            Role::Worker => ["worker", "join"],
        }
    }
}

/// Default of `fusion worker join --cpu-weight`.
const DEFAULT_CPU_WEIGHT: u16 = 20;

pub fn install(role: Role, options: Vec<String>, print: bool) -> Result<()> {
    let options = checked(role, options)?;
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .with_context(|| {
            t!(
                "finding this fusion program",
                "buscando este programa fusion"
            )
        })?;
    let text = unit_text(role, &exe, &options.args, options.cpu_weight);
    if print {
        print!("{text}");
        return Ok(());
    }
    let unpaired = match (role, &options.data_dir) {
        (Role::Worker, Some(data_dir)) if !fusion_worker::is_paired(data_dir) => Some(data_dir),
        _ => None,
    };
    if let Some(data_dir) = unpaired {
        bail!(t!(
            "this Worker has not paired yet ({}): run `{}` once, type the code that `fusion master pair` shows on the Master, stop it with Ctrl+C and then install it",
            "este Worker aún no está emparejado ({}): ejecuta una vez `{}`, escribe el código que muestra `fusion master pair` en el Master, páralo con Ctrl+C y luego instálalo",
            data_dir.display(),
            ["fusion", "worker", "join"]
                .into_iter()
                .chain(options.args.iter().map(String::as_str))
                .filter(|a| *a != "--no-systemd-scope")
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    let path = unit_dir()?.join(role.unit());
    std::fs::create_dir_all(path.parent().expect("unit dir"))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, &text)?;
    std::fs::rename(&tmp, &path)?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", "--now", role.unit()])?;
    // A restart picks up a new binary or new options of an installed one.
    systemctl(&["restart", role.unit()])?;
    println!(
        "{}",
        t!(
            "Installed {} ({}): it starts with your session and restarts if it stops.\n  State and messages: systemctl --user status {} / journalctl --user -u {} -f\n  To remove it: fusion {} uninstall",
            "Instalado {} ({}): arranca con tu sesión y se reinicia si se para.\n  Estado y mensajes: systemctl --user status {} / journalctl --user -u {} -f\n  Para quitarlo: fusion {} uninstall",
            role.unit(),
            path.display(),
            role.unit(),
            role.unit(),
            role.subcommand()[0]
        )
    );
    if crate::doctor::linger() != Some(true) {
        println!(
            "{}",
            t!(
                "  To start it at boot without logging in: loginctl enable-linger $USER",
                "  Para que arranque al encender sin iniciar sesión: loginctl enable-linger $USER"
            )
        );
    }
    Ok(())
}

pub fn uninstall(role: Role) -> Result<()> {
    let path = unit_dir()?.join(role.unit());
    if !path.exists() {
        println!(
            "{}",
            t!("{} is not installed.", "{} no está instalado.", role.unit())
        );
        return Ok(());
    }
    systemctl(&["disable", "--now", role.unit()])?;
    std::fs::remove_file(&path)?;
    systemctl(&["daemon-reload"])?;
    if role == Role::Worker {
        // It outlives the Worker on purpose, so nothing else would take it away.
        if let Err(error) = fusion_worker::shaders::keep(false) {
            eprintln!("{error:#}");
        }
    }
    println!(
        "{}",
        t!(
            "Removed {}: stopped and no longer started.",
            "Quitado {}: parado y ya no arranca.",
            role.unit()
        )
    );
    Ok(())
}

/// The options as given, with what the unit needs from them.
struct Checked {
    args: Vec<String>,
    data_dir: Option<PathBuf>,
    cpu_weight: u16,
}

/// Parses the options as `fusion worker join` or `fusion master start`
/// would, so a typo fails now and not in the service.
fn checked(role: Role, mut args: Vec<String>) -> Result<Checked> {
    // Inside the service the Worker's cgroup is delegated already
    // (Delegate=yes); it must not start a scope of its own outside it.
    if role == Role::Worker && !args.iter().any(|arg| arg == "--no-systemd-scope") {
        args.push("--no-systemd-scope".to_owned());
    }
    let mut full = vec!["fusion".to_owned()];
    full.extend(role.subcommand().map(str::to_owned));
    full.extend(args.iter().cloned());
    let parsed = crate::Cli::try_parse_from(&full)
        .map_err(|error| anyhow::anyhow!("{}", crate::help_es::text(error)))?;
    let (data_dir, cpu_weight) = match parsed.command {
        crate::Command::Worker {
            command:
                fusion_worker::WorkerCommand::Join {
                    data_dir, limits, ..
                },
        } => (
            // The same default as the Worker's (fusion-network's).
            Some(fusion_master::resolve_data_dir(data_dir)?),
            limits.cpu_weight,
        ),
        _ => (None, DEFAULT_CPU_WEIGHT),
    };
    Ok(Checked {
        args,
        data_dir,
        cpu_weight,
    })
}

pub(crate) fn unit_dir() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(
            std::env::var_os("HOME")
                .with_context(|| t!("HOME is not set", "HOME no está definida"))?,
        )
        .join(".config"),
    };
    Ok(base.join("systemd").join("user"))
}

fn systemctl(args: &[&str]) -> Result<()> {
    let status = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .status()
        .with_context(|| {
            t!(
                "running systemctl --user (this needs systemd; without it, start `fusion` with your system's own service manager, see `--print`)",
                "ejecutando systemctl --user (hace falta systemd; sin él, arranca `fusion` con el gestor de servicios de tu sistema, mira `--print`)"
            )
        })?;
    if !status.success() {
        bail!(
            "{}",
            t!(
                "systemctl --user {} failed ({status})",
                "systemctl --user {} falló ({status})",
                args.join(" ")
            )
        );
    }
    Ok(())
}

/// The service file.
fn unit_text(role: Role, exe: &Path, args: &[String], cpu_weight: u16) -> String {
    let (description, after, extra) = match role {
        Role::Master => ("Fusion Master", "network-online.target", String::new()),
        Role::Worker => (
            "Fusion Worker",
            "network-online.target fusion-master.service",
            // Its jobs' limits need the cgroup delegated; the owner's
            // programs come first (`--cpu-weight`). Mixed: only the Worker
            // gets the signal, and stops its jobs itself; those that got it
            // too seemed to have ended on their own.
            format!("KillMode=mixed\nDelegate=yes\nCPUWeight={cpu_weight}\n"),
        ),
    };
    let mut command = vec![quote(&exe.to_string_lossy())];
    command.extend(role.subcommand().map(str::to_owned));
    command.extend(args.iter().map(|arg| quote(arg)));
    format!(
        "# Written by `fusion {sub} install`; `fusion {sub} uninstall` removes it.\n\
         [Unit]\n\
         Description={description}\n\
         Wants=network-online.target\n\
         After={after}\n\
         \n\
         [Service]\n\
         ExecStart={exec}\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         # Ctrl+C: the Worker keeps its jobs' state, the Master closes cleanly.\n\
         KillSignal=SIGINT\n\
         TimeoutStopSec=30\n\
         {extra}\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        sub = role.subcommand()[0],
        exec = command.join(" "),
    )
}

/// One ExecStart word: quoted, with what systemd would expand escaped.
/// The words of the installed service's ExecStart (program first), as
/// [`unit_text`] wrote them. None if it is not installed.
pub(crate) fn installed(role: Role) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(unit_dir().ok()?.join(role.unit())).ok()?;
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix("ExecStart="))?;
    Some(words(line))
}

/// The value of `--name VALUE` or `--name=VALUE` among the words.
pub(crate) fn option(words: &[String], name: &str) -> Option<String> {
    words.iter().enumerate().find_map(|(i, word)| {
        if word == name {
            words.get(i + 1).cloned()
        } else {
            word.strip_prefix(name)?
                .strip_prefix('=')
                .map(str::to_owned)
        }
    })
}

/// `fusion worker pause|resume|budget|types` without --data-dir act on the
/// installed Worker service, whose folder may not be the default one (the
/// Worker beside its Master has its own).
pub(crate) fn default_worker_dir(command: &mut fusion_worker::WorkerCommand) {
    use fusion_worker::WorkerCommand::{Budget, Pause, Resume, Types};
    if let Pause { data_dir, .. }
    | Resume { data_dir, .. }
    | Types { data_dir, .. }
    | Budget { data_dir, .. } = command
    {
        if data_dir.is_none() {
            *data_dir = installed(Role::Worker)
                .and_then(|words| option(&words, "--data-dir"))
                .map(PathBuf::from);
        }
    }
}

/// Undoes [`quote`]; bare words are taken as they are.
fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c == ' ' {
            chars.next();
            continue;
        }
        let mut word = String::new();
        if c == '"' {
            chars.next();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => word.extend(chars.next()),
                    _ => word.push(c),
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ' ' {
                    break;
                }
                word.push(c);
                chars.next();
            }
        }
        words.push(word.replace("%%", "%").replace("$$", "$"));
    }
    words
}

fn quote(word: &str) -> String {
    let escaped = word
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    format!("\"{escaped}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_apps_takes_every_word_its_help_tells() {
        for words in ["off", "see", "use", "room x", "unroom x"] {
            let line = format!("fusion worker apps {words}");
            assert!(
                crate::Cli::try_parse_from(line.split(' ')).is_ok(),
                "{line}"
            );
        }
    }

    #[test]
    fn the_worker_unit_runs_join_with_its_options_and_a_delegated_cgroup() {
        let checked = checked(
            Role::Worker,
            vec![
                "--no-mdns".into(),
                "192.168.1.13".into(),
                "--cpu-weight".into(),
                "50".into(),
                "--data-dir".into(),
                "/tmp/w 1".into(),
            ],
        )
        .expect("valid join options");
        assert_eq!(checked.cpu_weight, 50);
        assert_eq!(checked.data_dir.as_deref(), Some(Path::new("/tmp/w 1")));
        assert!(checked.args.contains(&"--no-systemd-scope".to_owned()));
        let text = unit_text(
            Role::Worker,
            Path::new("/usr/bin/fusion"),
            &checked.args,
            50,
        );
        assert!(
            text.contains(
                "ExecStart=\"/usr/bin/fusion\" worker join \"--no-mdns\" \"192.168.1.13\""
            )
        );
        assert!(text.contains("\"/tmp/w 1\""));
        assert!(text.contains("KillMode=mixed\nDelegate=yes\nCPUWeight=50\n"));
        assert!(text.contains("WantedBy=default.target"));
    }

    #[test]
    fn the_master_unit_runs_start_and_a_typo_is_refused_before_installing() {
        let good = checked(Role::Master, vec!["--dashboard".into()]).expect("valid");
        assert_eq!(good.data_dir, None);
        let text = unit_text(Role::Master, Path::new("/opt/f"), &good.args, 20);
        assert!(text.contains("ExecStart=\"/opt/f\" master start \"--dashboard\""));
        assert!(!text.contains("Delegate"));
        assert!(checked(Role::Master, vec!["--dashbord".into()]).is_err());
        assert!(checked(Role::Worker, vec!["--max-job-cpus".into()]).is_err());
    }

    #[test]
    fn the_installed_words_come_back_as_they_were_written() {
        let args = vec!["--data-dir".to_owned(), "/tmp/a \"b\" 50% $x\\y".to_owned()];
        let text = unit_text(Role::Worker, Path::new("/opt/f"), &args, 20);
        let line = text
            .lines()
            .find_map(|l| l.strip_prefix("ExecStart="))
            .expect("line");
        let mut expected = vec!["/opt/f".to_owned(), "worker".into(), "join".into()];
        expected.extend(args);
        assert_eq!(words(line), expected);
    }

    #[test]
    fn systemd_specials_are_escaped() {
        assert_eq!(quote(r#"a"b\c%d$e"#), r#""a\"b\\c%%d$$e""#);
    }
}
