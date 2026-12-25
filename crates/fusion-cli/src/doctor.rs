//! `fusion doctor`: checks this machine and says in plain words what stops
//! Fusion from working here and how to fix it. Reads the installed services
//! to check what really runs; changes nothing.

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::Result;
use fusion_i18n::t;

use crate::service::{self, Role, option};

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Ok,
    Warn,
    Fail,
}

#[derive(Default)]
struct Report {
    failures: usize,
}

impl Report {
    fn line(&mut self, mark: Mark, text: String, fix: Option<String>) {
        let sign = match mark {
            Mark::Ok => "  ✔",
            Mark::Warn => "  !",
            Mark::Fail => "  ✘",
        };
        println!("{sign} {text}");
        if let Some(fix) = fix {
            println!("      → {fix}");
        }
        if mark == Mark::Fail {
            self.failures += 1;
        }
    }
}

pub fn run(data_dir: Option<PathBuf>) -> Result<()> {
    let exe = std::env::current_exe().and_then(std::fs::canonicalize).ok();
    println!(
        "Fusion doctor: fusion {} ({})",
        env!("CARGO_PKG_VERSION"),
        exe.as_deref()
            .map_or_else(|| "?".into(), |p| p.display().to_string())
    );
    let mut report = Report::default();
    let worker_service = service::installed(Role::Worker);
    let master_service = service::installed(Role::Master);
    let default_dir = match data_dir {
        Some(dir) => dir,
        None => fusion_master::resolve_data_dir(None)?,
    };
    let worker_dir = worker_service
        .as_deref()
        .and_then(data_dir_of)
        .unwrap_or_else(|| default_dir.clone());
    let master_dir = master_service
        .as_deref()
        .and_then(data_dir_of)
        .unwrap_or(default_dir);
    let worker_here = worker_service.is_some() || fusion_worker::is_paired(&worker_dir);
    let master_here =
        master_service.is_some() || fusion_master::backup::database_path(&master_dir).is_file();

    println!("\n{}", t!("This machine", "Este equipo"));
    machine(&mut report, worker_here, &worker_dir, exe.as_deref());

    println!("\nWorker ({})", worker_dir.display());
    if worker_here {
        worker(
            &mut report,
            &worker_dir,
            worker_service.as_deref(),
            exe.as_deref(),
        )?;
    } else {
        report.line(
            Mark::Ok,
            t!("no Worker set up here", "aquí no hay ningún Worker"),
            Some(t!(
                "to lend this machine: fusion master pair on the Master, fusion worker join here, then fusion worker install",
                "para prestar este equipo: fusion master pair en el Master, fusion worker join aquí y luego fusion worker install"
            )),
        );
    }

    println!("\nMaster ({})", master_dir.display());
    if master_here {
        master(&mut report, master_service.as_deref(), exe.as_deref());
    } else {
        report.line(Mark::Ok, t!("no Master here", "aquí no hay Master"), None);
    }

    println!();
    if report.failures == 0 {
        println!(
            "{}",
            t!(
                "Nothing stops Fusion here.",
                "Nada impide que Fusion funcione aquí."
            )
        );
        Ok(())
    } else {
        anyhow::bail!(t!(
            "{} problem(s) to fix (✘ above)",
            "{} problema(s) que arreglar (✘ arriba)",
            report.failures
        ))
    }
}

/// Whether the limits hold when gone over on purpose, as a Worker tries them.
fn limits(report: &mut Report, exe: Option<&Path>) {
    let look = exe
        .ok_or_else(|| "?".to_owned())
        .and_then(|exe| fusion_worker::limits::look(exe, false));
    match look {
        Ok((now, found)) => {
            let works: Vec<String> = [
                (now.memory, t!("memory", "memoria")),
                (now.cpu, "CPU".to_owned()),
                (now.pids, t!("processes", "procesos")),
            ]
            .into_iter()
            .filter_map(|(works, name)| works.then_some(name))
            .collect();
            if !works.is_empty() {
                report.line(
                    Mark::Ok,
                    t!(
                        "limits applied (gone over on purpose): {}",
                        "límites que se aplican (probado a pasarlos): {}",
                        works.join(", ")
                    ),
                    None,
                );
            }
            for one in found {
                report.line(
                    Mark::Warn,
                    one.explain(),
                    Some(t!(
                        "jobs that ask for that limit go to another Worker; the others work",
                        "los trabajos que piden ese límite van a otro Worker; los demás funcionan"
                    )),
                );
            }
        }
        Err(why) => report.line(
            Mark::Warn,
            t!(
                "the limits could not be tried: {}",
                "no se pudieron probar los límites: {}",
                why
            ),
            None,
        ),
    }
}

fn machine(report: &mut Report, worker_here: bool, worker_dir: &Path, exe: Option<&Path>) {
    let systemd = output("systemctl", &["--user", "is-system-running"]);
    match systemd.as_deref() {
        Some("running" | "degraded") => report.line(
            Mark::Ok,
            t!("systemd user services", "servicios de usuario de systemd"),
            None,
        ),
        _ => report.line(
            Mark::Warn,
            t!(
                "no systemd user services: fusion worker|master install will not work",
                "no hay servicios de usuario de systemd: fusion worker|master install no funcionará"
            ),
            Some(t!(
                "start Fusion by hand in a terminal",
                "arranca Fusion a mano en una terminal"
            )),
        ),
    }

    let controllers = delegated_controllers();
    let missing: Vec<&str> = ["memory", "pids", "cpu"]
        .into_iter()
        .filter(|c| {
            !controllers
                .as_deref()
                .unwrap_or_default()
                .split_whitespace()
                .any(|have| have == *c)
        })
        .collect();
    if controllers.is_none() {
        let mark = if worker_here { Mark::Fail } else { Mark::Warn };
        report.line(
            mark,
            t!("no cgroups v2: a Worker here cannot limit its jobs and refuses them", "no hay cgroups v2: un Worker aquí no puede limitar sus trabajos y los rechaza"),
            Some(t!("use a distribution with cgroups v2 (any recent one), or fusion worker join --allow-unlimited", "usa una distribución con cgroups v2 (cualquiera reciente) o fusion worker join --allow-unlimited")),
        );
    } else if missing.iter().any(|c| *c != "cpu") {
        let mark = if worker_here { Mark::Fail } else { Mark::Warn };
        report.line(
            mark,
            t!(
                "cgroups v2 without {} for your user: a Worker refuses jobs",
                "cgroups v2 sin {} para tu usuario: un Worker rechaza los trabajos",
                missing.join(", ")
            ),
            Some(t!(
                "see the README, cgroup delegation (systemd Delegate=)",
                "mira el README, delegación de cgroups (Delegate= de systemd)"
            )),
        );
    } else if missing.contains(&"cpu") {
        report.line(
            Mark::Warn,
            t!(
                "cgroups v2 without cpu for your user: the CPU of jobs is not limited",
                "cgroups v2 sin cpu para tu usuario: la CPU de los trabajos no se limita"
            ),
            Some(t!(
                "see the README, cgroup delegation (systemd Delegate=)",
                "mira el README, delegación de cgroups (Delegate= de systemd)"
            )),
        );
    } else {
        report.line(
            Mark::Ok,
            t!(
                "cgroups v2 with cpu, memory and pids for your user",
                "cgroups v2 con cpu, memory y pids para tu usuario"
            ),
            None,
        );
    }
    if ["memory", "pids"]
        .iter()
        .all(|need| !missing.contains(need))
    {
        limits(report, exe);
    }

    match (fusion_build::remote::probe_sandbox(), fusion_worker::sandbox::probe()) {
        (Ok(bwrap), Ok(_)) => {
            report.line(Mark::Ok, format!("bubblewrap ({})", bwrap.display()), None);
            match fusion_worker::isolation::look(worker_dir) {
                Ok(notes) => {
                    report.line(
                        Mark::Ok,
                        t!(
                            "the sandbox is set up as designed (checked from inside)",
                            "la caja está puesta como se diseñó (comprobado desde dentro)"
                        ),
                        None,
                    );
                    for note in notes {
                        report.line(Mark::Warn, note, None);
                    }
                }
                Err(why) => report.line(
                    Mark::Fail,
                    why,
                    Some(t!(
                        "sandboxed job types stay off until this is fixed; the others work",
                        "los tipos con caja quedan apagados hasta que se arregle; los demás funcionan"
                    )),
                ),
            }
        }
        (Err(why), _) | (_, Err(why)) => report.line(
            Mark::Warn,
            // The probe's reasons are in English (they also go to the Master); the usual one is translated here.
            if why.contains("not installed") {
                t!("bubblewrap is not installed", "bubblewrap no está instalado")
            } else {
                t!("no sandbox: {}", "sin sandbox: {}", why)
            },
            Some(t!(
                "only needed to compile for others and for sandboxed job types: install the bubblewrap package",
                "solo hace falta para compilar para otros y para tipos con sandbox: instala el paquete bubblewrap"
            )),
        ),
    }

    match fusion_worker::net::probe() {
        Ok(()) => report.line(
            Mark::Ok,
            t!(
                "private networks for services",
                "redes privadas para servicios"
            ),
            None,
        ),
        Err(why) => report.line(
            Mark::Warn,
            t!(
                "no private networks: {}",
                "sin redes privadas: {}",
                why
            ),
            Some(t!(
                "only needed for services (fusion service): they need bubblewrap, /dev/net/tun and user namespaces without root (on Ubuntu 24.04, AppArmor may block them)",
                "solo hace falta para servicios (fusion service): necesitan bubblewrap, /dev/net/tun y espacios de usuario sin root (en Ubuntu 24.04, AppArmor puede bloquearlos)"
            )),
        ),
    }

    match linger() {
        Some(true) => report.line(
            Mark::Ok,
            t!(
                "services keep running after you log out (linger)",
                "los servicios siguen al cerrar la sesión (linger)"
            ),
            None,
        ),
        _ => report.line(
            Mark::Warn,
            t!(
                "Fusion services stop when you log out and start when you log in",
                "los servicios de Fusion se paran al cerrar la sesión y arrancan al abrirla"
            ),
            Some(t!(
                "to keep them on: loginctl enable-linger $USER",
                "para que sigan: loginctl enable-linger $USER"
            )),
        ),
    }
}

fn worker(
    report: &mut Report,
    data_dir: &Path,
    service: Option<&[String]>,
    exe: Option<&Path>,
) -> Result<()> {
    let paired = fusion_worker::paired_master(data_dir)?;
    match &paired {
        Some((name, _, _)) => report.line(
            Mark::Ok,
            t!("paired as \"{}\"", "emparejado como «{}»", name),
            None,
        ),
        None => report.line(
            Mark::Fail,
            t!(
                "not paired with a Master",
                "no está emparejado con ningún Master"
            ),
            Some(t!(
                "run fusion worker join once and approve it on the Master",
                "ejecuta una vez fusion worker join y apruébalo en el Master"
            )),
        ),
    }
    match fusion_worker::job_types::unsaid(data_dir) {
        Ok(told) => told
            .into_iter()
            .for_each(|text| report.line(Mark::Warn, text, None)),
        // The Worker does not start with it.
        Err(error) => report.line(Mark::Fail, format!("{error:#}"), None),
    }
    service_state(report, Role::Worker, service, exe);
    let Some((_, addresses, port)) = paired else {
        return Ok(());
    };
    if addresses.is_empty() {
        report.line(
            Mark::Warn,
            t!(
                "it has not reached its Master yet",
                "todavía no ha llegado a su Master"
            ),
            None,
        );
        return Ok(());
    }
    let reached = addresses
        .iter()
        .map(|ip| SocketAddr::new(*ip, port))
        .find(|address| TcpStream::connect_timeout(address, Duration::from_secs(3)).is_ok());
    match reached {
        Some(address) => report.line(Mark::Ok, t!("reaches its Master at {}", "llega a su Master en {}", address), None),
        None => report.line(
            Mark::Fail,
            t!(
                "cannot reach its Master ({} port {})",
                "no llega a su Master ({} puerto {})",
                addresses.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "),
                port
            ),
            Some(t!(
                "check that the Master is on (fusion doctor there), that both machines are on the same network, and that the Master's firewall lets TCP 50051-50054 through",
                "comprueba que el Master está encendido (fusion doctor allí), que los dos equipos están en la misma red y que el cortafuegos del Master deja pasar TCP 50051-50054"
            )),
        ),
    }
    Ok(())
}

fn master(report: &mut Report, service: Option<&[String]>, exe: Option<&Path>) {
    service_state(report, Role::Master, service, exe);
    let port = service
        .and_then(|words| option(words, "--node-bind"))
        .and_then(|bind| bind.parse::<SocketAddr>().ok())
        .map_or(50052, |bind| bind.port());
    let local = SocketAddr::from(([127, 0, 0, 1], port));
    if TcpStream::connect_timeout(&local, Duration::from_secs(2)).is_ok() {
        report.line(
            Mark::Ok,
            t!("answers on port {}", "contesta en el puerto {}", port),
            None,
        );
    } else {
        // Only a stopped service is a failure: a bare database may be left over from a test.
        report.line(
            if service.is_some() { Mark::Fail } else { Mark::Warn },
            t!(
                "nothing answers on port {}: the Master is not running",
                "nada contesta en el puerto {}: el Master no está en marcha",
                port
            ),
            Some(if service.is_some() {
                t!("see the service lines above", "mira las líneas del servicio, arriba")
            } else {
                t!(
                    "there is a Master's data here, maybe from a test; if this machine is your Master: fusion master install",
                    "aquí hay datos de un Master, quizá de una prueba; si este equipo es tu Master: fusion master install"
                )
            }),
        );
    }
    let firewalls: Vec<&str> = ["ufw", "firewalld"]
        .into_iter()
        .filter(|unit| output("systemctl", &["is-active", unit]).as_deref() == Some("active"))
        .collect();
    if !firewalls.is_empty() {
        report.line(
            Mark::Warn,
            t!("a firewall is on ({}): if Workers cannot connect, it may be blocking them", "hay un cortafuegos activo ({}): si los Workers no consiguen conectar, puede que los bloquee", firewalls.join(", ")),
            Some(t!(
                "let TCP 50051-50054 and UDP 5353 (mDNS) through, e.g. sudo ufw allow 50051:50054/tcp",
                "deja pasar TCP 50051-50054 y UDP 5353 (mDNS), por ejemplo sudo ufw allow 50051:50054/tcp"
            )),
        );
    }
}

/// The service's state, and a warning if it runs another fusion than this one.
fn service_state(report: &mut Report, role: Role, service: Option<&[String]>, exe: Option<&Path>) {
    let unit = role.unit();
    let Some(words) = service else {
        let install = match role {
            Role::Master => "fusion master install",
            Role::Worker => "fusion worker install",
        };
        report.line(
            Mark::Warn,
            t!(
                "not installed as a service: it runs only while you start it by hand",
                "no está instalado como servicio: solo funciona mientras lo arrancas a mano"
            ),
            Some(t!(
                "{} (same options as by hand)",
                "{} (mismas opciones que a mano)",
                install
            )),
        );
        return;
    };
    match output("systemctl", &["--user", "is-active", unit]).as_deref() {
        Some("active") => report.line(
            Mark::Ok,
            t!("service {} running", "servicio {} en marcha", unit),
            None,
        ),
        state => report.line(
            Mark::Fail,
            t!(
                "service {} is {}",
                "el servicio {} está {}",
                unit,
                state.unwrap_or("?")
            ),
            Some(t!(
                "see why: journalctl --user -u {} -n 30; start it: systemctl --user start {}",
                "mira por qué: journalctl --user -u {} -n 30; arráncalo: systemctl --user start {}",
                unit,
                unit
            )),
        ),
    }
    let runs = words.first().map(PathBuf::from);
    if let (Some(runs), Some(exe)) = (runs, exe) {
        if runs == exe {
            return;
        }
        let version =
            output(&runs.display().to_string(), &["--version"]).unwrap_or_else(|| "?".into());
        report.line(
            Mark::Warn,
            t!(
                "the service runs {} ({}), not this fusion",
                "el servicio usa {} ({}), no este fusion",
                runs.display(),
                version
            ),
            Some(t!(
                "after an update, install the service again with the fusion you want to keep",
                "tras actualizar, vuelve a instalar el servicio con el fusion que quieras conservar"
            )),
        );
    }
}

fn data_dir_of(words: &[String]) -> Option<PathBuf> {
    option(words, "--data-dir").map(PathBuf::from)
}

/// The controllers systemd gives this user's services, or None without cgroups v2.
fn delegated_controllers() -> Option<String> {
    std::fs::read_to_string("/sys/fs/cgroup/cgroup.controllers").ok()?;
    let uid = uid()?;
    let user =
        format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/cgroup.controllers");
    Some(std::fs::read_to_string(user).unwrap_or_default())
}

fn uid() -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status.lines().find_map(|line| {
        line.strip_prefix("Uid:")?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

/// The trimmed standard output of a command, whatever its exit code.
fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Whether this user's services keep running without a session (None: unknown).
pub(crate) fn linger() -> Option<bool> {
    let uid = uid()?;
    let value = output(
        "loginctl",
        &["show-user", &uid.to_string(), "-p", "Linger", "--value"],
    )?;
    Some(value == "yes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_found_in_both_spellings() {
        let words: Vec<String> = [
            "/f",
            "worker",
            "join",
            "--data-dir",
            "/a b",
            "--node-bind=[::]:51052",
        ]
        .map(String::from)
        .into();
        assert_eq!(option(&words, "--data-dir").as_deref(), Some("/a b"));
        assert_eq!(option(&words, "--node-bind").as_deref(), Some("[::]:51052"));
        assert_eq!(option(&words, "--name"), None);
        assert_eq!(data_dir_of(&words), Some(PathBuf::from("/a b")));
    }

    #[test]
    fn this_machine_has_a_user_id() {
        assert!(uid().is_some());
    }
}
