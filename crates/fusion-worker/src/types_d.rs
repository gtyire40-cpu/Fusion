//! Phase 7a: the job types this machine's owner added as data sheets.
//! `types.d/<name>.json` is the sheet, the same on every machine;
//! `<name>.local.json` is this machine's authorisation, valid only for
//! those exact bytes. Without it nothing runs and nothing is announced.
//! Whatever is in that folder, only its own type goes off: never the Worker.

use std::{
    fs,
    io::{IsTerminal as _, Read as _, Write as _},
    os::unix::fs::{
        DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context as _, Result, bail};
use fusion_build::sheet::{self, MAX_BYTES, Refused, Sheet, present};
use fusion_i18n::t;

use crate::job_types::{JobTypeSpec, shows_data};

pub const DIR: &str = "types.d";
const LOCAL: &str = ".local.json";

/// What the owner of this machine allows a sheet.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    /// SHA-256 of the sheet's bytes.
    pub approves: String,
    pub program: PathBuf,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_only: Vec<PathBuf>,
    /// It sees only its program, its libraries and `read_only` (see
    /// crate::closed_root).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closed_root: bool,
}

/// A sheet of `types.d/`: its job type, or why it is off.
pub struct Found {
    pub name: String,
    pub spec: Result<JobTypeSpec, Refused>,
}

/// The sheets of the Worker in `data_dir`; none without the folder.
pub fn found(data_dir: &Path) -> Vec<Found> {
    let dir = data_dir.join(DIR);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            return vec![Found {
                name: DIR.to_owned(),
                spec: Err(Refused::new("F01", format!("{}: {error}", dir.display()))),
            }];
        }
    };
    let names = sheet_names(entries);
    let folder = own_folder(&dir);
    names
        .into_iter()
        .map(|name| Found {
            spec: folder.clone().and_then(|()| load(data_dir, &dir, &name)),
            name,
        })
        .collect()
}

/// The names of the sheets in `types.d/`, in order: a file `<name>.json`
/// that is not hidden and is not an authorisation.
fn sheet_names(entries: fs::ReadDir) -> Vec<String> {
    let mut names: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.') && !name.ends_with(LOCAL))
        .filter_map(|name| name.strip_suffix(".json").map(str::to_owned))
        .collect();
    names.sort();
    names
}

/// A sheet of `types.d/` as the owner's panel shows it.
pub struct OnFile {
    pub name: String,
    /// This machine authorised these exact bytes.
    pub authorised: bool,
    /// Its command, as the sheet writes it. A sheet never says which
    /// program runs it: that is what its owner authorises here.
    pub command: Vec<String>,
    /// Why it cannot be read at all.
    pub unreadable: Option<String>,
}

/// The sheets in `types.d/` for the panel, authorised or not ([`found`]
/// gives nothing about one it cannot use yet).
pub fn on_file(data_dir: &Path) -> Vec<OnFile> {
    let dir = data_dir.join(DIR);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    sheet_names(entries)
        .into_iter()
        .map(|name| {
            let read = read_own(&dir.join(format!("{name}.json")))
                .and_then(|bytes| sheet::read(&bytes))
                .map_err(|why| why.to_string());
            let authorised = fs::symlink_metadata(dir.join(format!("{name}{LOCAL}"))).is_ok();
            match read {
                Ok(sheet) => OnFile {
                    command: sheet.command,
                    name,
                    authorised,
                    unreadable: None,
                },
                Err(why) => OnFile {
                    name,
                    authorised,
                    command: Vec::new(),
                    unreadable: Some(why),
                },
            }
        })
        .collect()
}

/// A sheet of `types.d/` checked with what the owner allows it, to show
/// ([`Ready::describe`]) and then install. `name`: as [`on_file`] gives it.
pub fn ready_on_file(
    data_dir: &Path,
    name: &str,
    program: PathBuf,
    max_timeout_secs: Option<u64>,
    read_only: Vec<PathBuf>,
    closed_root: bool,
) -> Result<Ready> {
    if !on_file(data_dir).iter().any(|one| one.name == name) {
        bail!("e_request");
    }
    let bytes = read_own(&data_dir.join(DIR).join(format!("{name}.json")))
        .map_err(|why| anyhow::anyhow!("{why}"))?;
    let taken = crate::job_types::own_names(data_dir)?;
    Ready::check(
        data_dir,
        &taken,
        bytes,
        program,
        max_timeout_secs,
        read_only,
        closed_root,
    )
    .map_err(|why| anyhow::anyhow!("{why}"))
}

fn load(data_dir: &Path, dir: &Path, name: &str) -> Result<JobTypeSpec, Refused> {
    let sheet = sheet::read(&read_own(&dir.join(format!("{name}.json")))?)?;
    if sheet.name != name {
        return Err(Refused::new(
            "F02",
            t!(
                "the file is {name}.json but its \"name\" is {:?}",
                "el archivo es {name}.json, pero su \"name\" es {:?}",
                sheet.name
            ),
        ));
    }
    let local = dir.join(format!("{name}{LOCAL}"));
    if fs::symlink_metadata(&local).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Err(Refused::new(
            "F08",
            t!(
                "not authorised on this machine: look at it and use fusion worker types add",
                "sin autorizar en este equipo: mírala y usa fusion worker types add"
            ),
        ));
    }
    spec(data_dir, sheet, &approval(&read_own(&local)?)?)
}

fn approval(bytes: &[u8]) -> Result<Approval, Refused> {
    if bytes.len() > MAX_BYTES {
        return Err(Refused::new(
            "F01",
            t!(
                "the authorisation is too large",
                "la autorización es demasiado grande"
            ),
        ));
    }
    serde_json::from_slice(bytes).map_err(|error| {
        let mut refused = sheet::unreadable(&error);
        // P1 (provisional): the marks {in} and {out} are folders that exist
        // only in the sandbox, so a sheet cannot run without it.
        refused.why = if refused.why.starts_with("unknown field `sandbox`") {
            t!(
                "a sheet always runs in the sandbox: \"sandbox\" cannot be changed (without it, use job-types.json)",
                "una ficha corre siempre en la caja: \"sandbox\" no se puede cambiar (sin ella, usa job-types.json)"
            )
        } else {
            t!("authorisation: {}", "autorización: {}", refused.why)
        };
        refused
    })
}

/// The sheet the panel's Blender box gives, when Blender is a folder of its
/// own: results reused, in a closed root of that folder.
const TICKED_BLENDER: &str = include_str!("blender-render.json");

/// The panel's Blender from [`TICKED_BLENDER`], checked like any sheet, as
/// if its owner had authorised it with its folder and `--closed-root`: the
/// box is that authorisation. `None` when Blender is not a folder of its own
/// like blender.org's (`blender` beside `4.5/scripts`): a system package
/// spreads it over /usr, and a closed root of one folder would miss parts.
pub fn ticked_blender(data_dir: &Path, program: &Path) -> Option<Result<JobTypeSpec, Refused>> {
    let folder = program.parent()?;
    let numbered = |name: &str| {
        name.split_once('.').is_some_and(|(major, minor)| {
            [major, minor]
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        })
    };
    let own = fs::read_dir(folder).ok()?.flatten().any(|entry| {
        entry.file_name().to_str().is_some_and(numbered) && entry.path().join("scripts").is_dir()
    });
    if !own {
        return None;
    }
    Some(sheet::read(TICKED_BLENDER.as_bytes()).and_then(|sheet| {
        let approval = Approval {
            approves: sheet.sha256.clone(),
            program: program.to_owned(),
            max_timeout_secs: None,
            read_only: vec![folder.to_owned()],
            closed_root: true,
        };
        spec(data_dir, sheet, &approval)
    }))
}

/// The job type of `sheet` as `approval` allows it, all of it checked but
/// the program's version.
fn spec(data_dir: &Path, sheet: Sheet, approval: &Approval) -> Result<JobTypeSpec, Refused> {
    if approval.approves != sheet.sha256 {
        return Err(Refused::new(
            "F08",
            t!(
                "it is not the sheet that was authorised (it changed): look at it and use fusion worker types add",
                "no es la ficha que se autorizó (ha cambiado): mírala y usa fusion worker types add"
            ),
        ));
    }
    if approval.max_timeout_secs == Some(0) {
        return Err(Refused::new(
            "F02",
            t!(
                "\"max_timeout_secs\" must be greater than zero",
                "\"max_timeout_secs\" tiene que ser mayor que cero"
            ),
        ));
    }
    let shown = &approval.read_only;
    if shown.len() > 16
        || shown
            .iter()
            .any(|path| !path.is_absolute() || path.parent().is_none())
    {
        return Err(Refused::new(
            "F02",
            t!(
                "read_only takes at most 16 absolute folders, not / itself",
                "read_only admite como mucho 16 carpetas absolutas, y no / entera"
            ),
        ));
    }
    if let Some(shown) = shows_data(data_dir, shown) {
        return Err(Refused::new(
            "F08",
            t!(
                "read_only {} shows this Worker's own data",
                "read_only {} deja ver los datos de este Worker",
                shown.display()
            ),
        ));
    }
    check_program(&approval.program)?;
    Ok(JobTypeSpec {
        program: approval.program.clone(),
        fixed_args: Vec::new(),
        allow_args: true,
        max_timeout_secs: approval.max_timeout_secs,
        version: None,
        idempotent: Some(sheet.idempotent),
        files: Some(true),
        adapter: None,
        sandbox: Some(true),
        read_only: approval.read_only.clone(),
        cacheable: sheet.cacheable,
        closed_root: Some(approval.closed_root).filter(|closed| *closed),
        predict: None,
        hardware_sensitive: sheet.hardware_sensitive,
        comparator: sheet.comparator.clone(),
        inner_threads: sheet.inner_threads,
        unknown: std::collections::BTreeMap::new(),
        sheet: Some(Arc::new(sheet)),
    })
}

fn check_program(program: &Path) -> Result<(), Refused> {
    let name = |path: &Path| {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
    };
    let given = name(program).unwrap_or_default();
    // A link's own name too: /usr/local/bin/tool may be python.
    let real = fs::canonicalize(program).ok().and_then(|real| name(&real));
    // These run what their first argument says under any name that starts
    // with theirs (busybox.static), but as /usr/bin/cp they are just cp.
    if crate::job_types::interpreter(&given)
        || real.is_some_and(|real| crate::job_types::interpreter(&real))
        || ["busybox", "toybox"]
            .iter()
            .any(|name| given.starts_with(name))
    {
        return Err(Refused::new(
            "F07",
            t!(
                "{} is an interpreter: a sheet describes a command, it does not run code (a script goes in job-types.json)",
                "{} es un intérprete: una ficha describe una orden, no ejecuta código (un script va en job-types.json)",
                program.display()
            ),
        ));
    }
    if !program.is_absolute()
        || !fs::metadata(program)
            .is_ok_and(|seen| seen.is_file() && seen.permissions().mode() & 0o111 != 0)
    {
        return Err(Refused::new(
            "F10",
            t!(
                "{} is not the absolute path of a program here",
                "{} no es la ruta absoluta de un programa de este equipo",
                program.display()
            ),
        ));
    }
    Ok(())
}

/// The version the program says, asked inside the sandbox.
pub fn version(bwrap: &Path, data_dir: &Path, spec: &JobTypeSpec) -> Result<String, Refused> {
    let Some(sheet) = &spec.sheet else {
        return Err(Refused::new("F10", "no sheet"));
    };
    let ask = || -> Result<String> {
        let jobs = data_dir.join("jobs");
        fs::create_dir_all(&jobs)?;
        let job = tempfile::Builder::new()
            .prefix("version-")
            .tempdir_in(&jobs)?;
        for dir in ["in", "out"] {
            fs::create_dir(job.path().join(dir))?;
        }
        let (mut args, called) = crate::sandbox::wrap(
            &spec.program,
            job.path(),
            "version",
            "1",
            "1",
            &spec.read_only,
            crate::job_types::closed_root(spec)?.as_ref(),
        );
        args.push(called.into_os_string());
        args.extend(sheet.version.args.iter().map(Into::into));
        fusion_build::blender::run(bwrap, &args, Duration::from_secs(60))
    };
    let said = ask().map_err(|error| Refused::new("F10", format!("{error:#}")))?;
    sheet.version_in(&said).ok_or_else(|| {
        Refused::new(
            "F10",
            t!(
                "{} did not say its version in a line that starts with {:?}",
                "{} no dijo su versión en una línea que empiece por {:?}",
                spec.program.display(),
                sheet.version.line_starts
            ),
        )
    })
}

/// Only the Worker's user may have written what is run here.
fn owned(path: &Path, seen: &fs::Metadata) -> Result<(), Refused> {
    if seen.uid() != nix::unistd::geteuid().as_raw() {
        return Err(Refused::new(
            "F09",
            t!(
                "{} belongs to another user",
                "{} es de otro usuario",
                path.display()
            ),
        ));
    }
    if seen.mode() & 0o022 != 0 {
        return Err(Refused::new(
            "F09",
            t!(
                "other users can write {0}: chmod go-w {0}",
                "otros usuarios pueden escribir en {0}: chmod go-w {0}",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn own_folder(dir: &Path) -> Result<(), Refused> {
    let seen = fs::symlink_metadata(dir).map_err(|error| Refused::new("F01", error.to_string()))?;
    if !seen.is_dir() {
        return Err(not_plain(dir));
    }
    owned(dir, &seen)
}

fn not_plain(path: &Path) -> Refused {
    Refused::new(
        "F09",
        t!(
            "{} is a link or not a plain file or folder",
            "{} es un enlace, o no es un archivo o carpeta normal",
            path.display()
        ),
    )
}

/// The bytes of a file only this user can write. Looked at once it is open,
/// so it cannot be swapped in between; a pipe does not leave it waiting.
fn read_own(path: &Path) -> Result<Vec<u8>, Refused> {
    use nix::libc::{ELOOP, O_NOFOLLOW, O_NONBLOCK};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)
        .map_err(|error| match error.raw_os_error() {
            Some(ELOOP) => not_plain(path),
            _ => Refused::new("F01", format!("{}: {error}", path.display())),
        })?;
    let unreadable = |error: std::io::Error| Refused::new("F01", error.to_string());
    let seen = file.metadata().map_err(unreadable)?;
    if !seen.is_file() {
        return Err(not_plain(path));
    }
    owned(path, &seen)?;
    read_some(file).map_err(unreadable)
}

/// One byte more than a sheet may have, so `sheet::read` says it is too big.
fn read_some(file: fs::File) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// A sheet checked whole on this machine, its program's version included.
/// Only this can be installed.
pub struct Ready {
    pub sheet: Arc<Sheet>,
    pub version: String,
    bytes: Vec<u8>,
    approval: Approval,
}

impl Ready {
    /// `taken`: the names of job-types.json, which win over a sheet's.
    pub fn check(
        data_dir: &Path,
        taken: &[String],
        bytes: Vec<u8>,
        program: PathBuf,
        max_timeout_secs: Option<u64>,
        read_only: Vec<PathBuf>,
        closed_root: bool,
    ) -> Result<Self, Refused> {
        let sheet = sheet::read(&bytes)?;
        if taken.contains(&sheet.name) {
            return Err(Refused::new(
                "F08",
                t!(
                    "this Worker already has its own type {:?} (job-types.json, or built in), which wins",
                    "este Worker ya tiene su propio tipo {:?} (en job-types.json, o de fábrica), y manda ese",
                    sheet.name
                ),
            ));
        }
        let approval = Approval {
            approves: sheet.sha256.clone(),
            program,
            max_timeout_secs,
            read_only,
            closed_root,
        };
        let spec = spec(data_dir, sheet, &approval)?;
        let bwrap = crate::sandbox::probe().map_err(|why| Refused::new("F12", why))?;
        let version = version(&bwrap, data_dir, &spec)?;
        Ok(Self {
            sheet: spec.sheet.expect("just put there"),
            version,
            bytes,
            approval,
        })
    }

    /// Leaves it in `types.d/`. It asks nothing: whoever calls has asked.
    pub fn install(&self, data_dir: &Path) -> Result<()> {
        let dir = data_dir.join(DIR);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .with_context(|| format!("creating {}", dir.display()))?;
        own_folder(&dir)?;
        let approval = serde_json::to_vec_pretty(&self.approval)?;
        // The sheet first: cut short in between, the old authorisation is
        // not for it and the type is off.
        for (end, bytes) in [(".json", &self.bytes), (LOCAL, &approval)] {
            // Created with mode 0600, whatever the umask.
            let mut file = tempfile::Builder::new().prefix(".new-").tempfile_in(&dir)?;
            file.write_all(bytes)?;
            file.as_file().sync_all()?;
            file.persist(dir.join(format!("{}{end}", self.sheet.name)))?;
        }
        Ok(())
    }

    /// Everything the owner is about to allow. Escaped: a sheet may come
    /// from anyone, and must not draw something else on the terminal.
    pub fn describe(&self) -> String {
        let sheet = &self.sheet;
        let mut text = vec![
            t!("Job type   {}", "Tipo de trabajo   {}", sheet.name),
            t!(
                "Program    {} (version {:?})",
                "Programa          {} (versión {:?})",
                self.approval.program.display(),
                self.version
            ),
            t!("Command:", "Orden:"),
        ];
        let command: Vec<String> = sheet.command.iter().map(|arg| format!("{arg:?}")).collect();
        text.push(format!("  {}", command.join(" ")));
        text.push(t!(
            "Whoever sends the job chooses:",
            "Quien envía el trabajo elige:"
        ));
        for param in &sheet.params {
            text.push(format!("  {{{}}}  {}", param.name, param.kind.describe()));
        }
        if !sheet.requires_limits.is_empty() {
            text.push(t!(
                "It does not run without these limits: {}",
                "No corre sin estos límites: {}",
                limit_names(&sheet.requires_limits)
            ));
        }
        for shown in &self.approval.read_only {
            text.push(t!("It can read {}", "Puede leer {}", shown.display()));
        }
        if self.approval.closed_root {
            text.push(t!(
                "It sees nothing else of the system: only its program and the libraries it uses.",
                "No ve nada más del sistema: solo su programa y las bibliotecas que usa."
            ));
        }
        text.push(t!(
            "It runs in the sandbox: no network and none of your files.",
            "Corre en la caja: sin red y sin tus archivos."
        ));
        text.push(t!("Fingerprint {}", "Huella {}", sheet.sha256));
        text.join("\n")
    }
}

pub fn limit_names(limits: &[sheet::Limit]) -> String {
    let names: Vec<String> = limits
        .iter()
        .map(|limit| match limit {
            sheet::Limit::Cpu => "CPU".to_owned(),
            sheet::Limit::Memory => t!("memory", "memoria"),
            sheet::Limit::Processes => t!("processes", "procesos"),
        })
        .collect();
    names.join(", ")
}

/// Takes `name`'s sheet and its authorisation away. False: there is none.
pub fn remove(data_dir: &Path, name: &str) -> Result<bool> {
    // It becomes a path: nothing but a type's name.
    if !sheet::valid_type_name(name) || name.starts_with('.') || name.ends_with(".local") {
        return Ok(false);
    }
    let dir = data_dir.join(DIR);
    let mut any = false;
    // The authorisation first: cut short in between, it is off.
    for end in [LOCAL, ".json"] {
        match fs::remove_file(dir.join(format!("{name}{end}"))) {
            Ok(()) => any = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("{}", dir.display())),
        }
    }
    Ok(any)
}

/// `fusion worker types add`.
pub fn add_command(
    data_dir: &Path,
    file: &Path,
    program: PathBuf,
    max_timeout_secs: Option<u64>,
    read_only: Vec<PathBuf>,
    closed_root: bool,
    yes: bool,
) -> Result<()> {
    if !yes && !std::io::stdin().is_terminal() {
        bail!(t!(
            "not installed: there is no terminal to ask on (--yes authorises it without asking)",
            "no se ha instalado: no hay terminal donde preguntar (--yes la autoriza sin preguntar)"
        ));
    }
    let bytes = fs::File::open(file)
        .and_then(read_some)
        .with_context(|| format!("{}", file.display()))?;
    let taken = crate::job_types::own_names(data_dir)?;
    let ready = Ready::check(
        data_dir,
        &taken,
        bytes,
        program,
        max_timeout_secs,
        read_only,
        closed_root,
    )?;
    println!("{}", ready.describe());
    let name = &ready.sheet.name;
    if data_dir.join(DIR).join(format!("{name}.json")).exists() {
        println!(
            "{}",
            t!(
                "It replaces the sheet {name} that is there now.",
                "Sustituye a la ficha {name} que hay ahora."
            )
        );
    }
    // P2 (provisional): format 1 is not final until its lab tests pass.
    println!(
        "{}",
        t!(
            "This format is being tried out: it may change in a later version.",
            "Este formato está en pruebas: puede cambiar en otra versión."
        )
    );
    if !yes {
        print!(
            "{} ",
            t!(
                "Authorise it on this machine? [y/N]",
                "¿La autorizas en este equipo? [s/N]"
            )
        );
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !["y", "yes", "s", "si", "sí"].contains(&answer.trim().to_lowercase().as_str()) {
            println!("{}", t!("Not installed.", "No se ha instalado."));
            return Ok(());
        }
    }
    ready.install(data_dir)?;
    println!(
        "{}",
        t!(
            "Installed. Restart the Worker to offer it.",
            "Instalada. Reinicia el Worker para que la ofrezca."
        )
    );
    Ok(())
}

/// `fusion worker types remove`.
pub fn remove_command(data_dir: &Path, name: &str) -> Result<()> {
    if remove(data_dir, name)? {
        println!(
            "{}",
            t!(
                "Removed. Restart the Worker to stop offering it.",
                "Quitada. Reinicia el Worker para que deje de ofrecerla."
            )
        );
        return Ok(());
    }
    if crate::job_types::own_names(data_dir)?
        .iter()
        .any(|own| own == name)
    {
        bail!(t!(
            "{name:?} is not a sheet: it is in job-types.json (edit that file) or built in",
            "{name:?} no es una ficha: está en job-types.json (edita ese archivo) o viene de fábrica"
        ));
    }
    bail!(t!(
        "there is no sheet {name:?} on this Worker",
        "no hay ninguna ficha {name:?} en este Worker"
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::job_types::{JOB_TYPES_FILE, JobRegistry};

    const SHEET: &str = r#"{
        "format": 1, "name": "copy", "idempotent": true,
        "version": { "args": ["--version"], "line_starts": "tool " },
        "params": [
            { "name": "file", "kind": "input" },
            { "name": "level", "kind": "integer", "min": 1, "max": 9 }
        ],
        "command": ["-T{threads}", "-{level}", "{in}/{file}", "{out}/{file}.x"],
        "outputs": { "files": 1 }, "split": { "by": "none" }, "collect": { "as": "folder" }
    }"#;

    fn write(path: &Path, text: &str) {
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn the_panels_blender_reuses_results_only_when_it_is_a_folder_of_its_own() {
        let data = tempfile::tempdir().unwrap();
        let apps = tempfile::tempdir().unwrap();
        let folder = apps.path().join("blender-4.5.17-linux-x64");
        fs::create_dir(&folder).unwrap();
        let program = folder.join("blender");
        fs::write(&program, "").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        // Like a system package: nothing of its own beside it.
        assert!(ticked_blender(data.path(), &program).is_none());
        fs::create_dir_all(folder.join("4.5/scripts")).unwrap();
        let spec = ticked_blender(data.path(), &program)
            .expect("blender.org's")
            .expect("a valid sheet");
        assert_eq!(spec.program, program);
        assert_eq!(spec.read_only, vec![folder]);
        assert_eq!(spec.closed_root, Some(true));
        assert_eq!(spec.sandbox, Some(true));
        assert_eq!(spec.cacheable, Some(true));
        assert_eq!(spec.hardware_sensitive, Some(true));
        assert_eq!(spec.comparator.as_deref(), Some("png-pixels-2"));
        assert!(spec.adapter.is_none());
        // The same arguments as `fusion render` sends to the adapter.
        let sheet = spec.sheet.expect("from a sheet");
        assert_eq!(sheet.name, fusion_build::blender::RENDER_TYPE);
        let values = ["scene.blend".to_owned(), "3".to_owned(), "5".to_owned()];
        assert!(sheet.build(&values, "in", "out").is_ok());
    }

    /// The sheet `name`, authorised to run /bin/ls; `also` goes into it.
    pub(crate) fn put(data_dir: &Path, name: &str, also: &str) {
        let text = SHEET
            .replace("\"copy\"", &format!("{name:?}"))
            .replace("\"format\": 1,", &format!("\"format\": 1, {also}"));
        put_text(data_dir, name, &text);
    }

    pub(crate) fn put_text(data_dir: &Path, name: &str, text: &str) {
        let dir = data_dir.join(DIR);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        write(&dir.join(format!("{name}.json")), text);
        let sheet = sheet::read(text.as_bytes()).unwrap();
        authorise(data_dir, name, &sheet.sha256, "/bin/ls", "");
    }

    fn authorise(data_dir: &Path, name: &str, sha256: &str, program: &str, also: &str) {
        let local = data_dir.join(DIR).join(format!("{name}{LOCAL}"));
        let text = format!(r#"{{ "approves": "{sha256}", "program": "{program}"{also} }}"#);
        write(&local, &text);
    }

    fn codes(data_dir: &Path) -> Vec<(String, &'static str)> {
        found(data_dir)
            .into_iter()
            .map(|one| {
                (
                    one.name,
                    one.spec.map_or_else(|refused| refused.code, |_| "on"),
                )
            })
            .collect()
    }

    fn code(data_dir: &Path) -> &'static str {
        let all = codes(data_dir);
        assert_eq!(all.len(), 1, "{all:?}");
        all[0].1
    }

    /// T7.
    #[test]
    fn only_the_changed_type_goes_off() {
        let data = tempfile::tempdir().unwrap();
        assert!(found(data.path()).is_empty(), "no folder, no sheets");
        for name in ["a", "b", "c", "d"] {
            put(data.path(), name, "");
        }
        let dir = data.path().join(DIR);
        // One byte more, a copy with Ubuntu's usual mode, and no approval.
        let changed = fs::read_to_string(dir.join("a.json")).unwrap() + " ";
        write(&dir.join("a.json"), &changed);
        fs::set_permissions(dir.join("b.json"), fs::Permissions::from_mode(0o664)).unwrap();
        fs::remove_file(dir.join("d.local.json")).unwrap();
        let wanted = [("a", "F08"), ("b", "F09"), ("c", "on"), ("d", "F08")];
        assert_eq!(
            codes(data.path()),
            wanted.map(|(name, code)| (name.to_owned(), code))
        );
        let why = found(data.path()).remove(1).spec.unwrap_err().to_string();
        assert!(
            why.starts_with("F09: ") && why.contains("chmod go-w"),
            "{why}"
        );
        // The registry keeps the good one and says why of the others.
        let registry = JobRegistry::with_sheets(data.path());
        assert_eq!(registry.names().collect::<Vec<_>>(), ["c", "echo", "sleep"]);
        // A folder others can write turns off every sheet, not the Worker.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o770)).unwrap();
        assert!(codes(data.path()).iter().all(|(_, code)| *code == "F09"));
    }

    #[test]
    fn an_authorisation_is_as_strict_as_a_sheet() {
        let data = tempfile::tempdir().unwrap();
        put(data.path(), "copy", "");
        let sha256 = sheet::read(SHEET.as_bytes()).unwrap().sha256;
        // `put` adds a space after "format": its own fingerprint.
        let bytes = fs::read(data.path().join(DIR).join("copy.json")).unwrap();
        let own = sheet::read(&bytes).unwrap().sha256;
        assert_ne!(sha256, own);
        assert_eq!(code(data.path()), "on");
        let shell = data.path().join("tool");
        // Not /bin/sh: on Alpine it is busybox, which as "tool" runs nothing.
        fs::write(data.path().join("bash"), "").unwrap();
        symlink(data.path().join("bash"), &shell).unwrap();
        let shell = shell.to_str().unwrap();
        let shows = format!(r#", "read_only": ["{}"]"#, data.path().display());
        for (sha256, program, also, wanted) in [
            (own.as_str(), "/bin/ls", "", "on"),
            (
                &own,
                "/bin/ls",
                r#", "max_timeout_secs": 60, "read_only": ["/opt"]"#,
                "on",
            ),
            (&sha256, "/bin/ls", "", "F08"),
            ("", "/bin/ls", "", "F08"),
            (&own, "/bin/ls", r#", "extra": 1"#, "F02"),
            (&own, "/bin/ls", r#", "sandbox": "off""#, "F02"),
            (&own, "/bin/ls", r#", "max_timeout_secs": null"#, "F02"),
            (&own, "/bin/ls", r#", "max_timeout_secs": 0"#, "F02"),
            (&own, "/bin/ls", r#", "program": "/bin/cat""#, "F02"),
            (&own, "/bin/ls", r#", "read_only": ["/"]"#, "F02"),
            (&own, "/bin/ls", r#", "read_only": ["opt"]"#, "F02"),
            (&own, "/bin/ls", shows.as_str(), "F08"),
            (&own, "/bin/ls", "}", "F01"),
            (&own, "ls", "", "F10"),
            (&own, "/bin/no-such-program", "", "F10"),
            (&own, "/etc/passwd", "", "F10"),
            (&own, "/bin/sh", "", "F07"),
            (&own, "/usr/bin/python3.13", "", "F07"),
            (&own, "/bin/busybox", "", "F07"),
            (&own, "/bin/busybox.static", "", "F07"),
            (&own, "/usr/bin/gawk", "", "F07"),
            (&own, "/usr/bin/lua5.4", "", "F07"),
            (&own, shell, "", "F07"),
        ] {
            authorise(data.path(), "copy", sha256, program, also);
            assert_eq!(code(data.path()), wanted, "{program}{also}");
        }
        authorise(
            data.path(),
            "copy",
            &own,
            "/bin/ls",
            r#", "sandbox": "off""#,
        );
        let why = found(data.path()).remove(0).spec.unwrap_err().to_string();
        assert!(why.contains("job-types.json"), "{why}");
    }

    /// The one that matters most: whatever is there, the Worker starts.
    #[test]
    fn nothing_in_types_d_stops_the_worker() {
        use std::os::unix::ffi::OsStrExt;
        let data = tempfile::tempdir().unwrap();
        let dir = data.path().join(DIR);
        put(data.path(), "other-name", "");
        fs::rename(dir.join("other-name.json"), dir.join("moved.json")).unwrap();
        fs::create_dir(dir.join("folder.json")).unwrap();
        symlink("/etc/passwd", dir.join("link.json")).unwrap();
        symlink("nowhere", dir.join("broken.json")).unwrap();
        // A pipe would leave it waiting for ever.
        let mode = nix::sys::stat::Mode::S_IRUSR;
        nix::unistd::mkfifo(&dir.join("pipe.json"), mode).unwrap();
        write(&dir.join("big.json"), &"x".repeat(MAX_BYTES + 1));
        write(&dir.join("deep.json"), &"[".repeat(60_000));
        write(&dir.join("empty.json"), "");
        write(&dir.join("x.local.json"), "{}");
        write(&dir.join("notes.txt"), "not a sheet");
        write(&dir.join(".hidden.json"), "{}");
        write(&dir.join(std::ffi::OsStr::from_bytes(b"\xff.json")), "{}");
        let all = codes(data.path());
        let wanted = [
            ("big", "F01"),
            ("broken", "F09"),
            ("deep", "F01"),
            ("empty", "F01"),
            ("folder", "F09"),
            ("link", "F09"),
            ("moved", "F02"),
            ("pipe", "F09"),
        ];
        assert_eq!(all[..8], wanted.map(|(name, code)| (name.to_owned(), code)));
        assert_eq!(all.len(), 9, "{all:?}");
        let registry = JobRegistry::load(data.path()).expect("it starts");
        assert_eq!(
            registry.names().collect::<Vec<_>>(),
            ["benchmark", "echo", "sleep"]
        );
        fs::remove_dir_all(&dir).unwrap();
        fs::write(&dir, "a file").unwrap();
        assert_eq!(codes(data.path()), [(DIR.to_owned(), "F01")]);
        assert!(JobRegistry::load(data.path()).is_ok());
    }

    #[test]
    fn job_types_json_wins_also_when_its_type_is_off() {
        let data = tempfile::tempdir().unwrap();
        for name in ["mine", "typo", "benchmark", "new"] {
            put(data.path(), name, "");
        }
        let file = data.path().join(JOB_TYPES_FILE);
        write(
            &file,
            r#"{ "mine": { "program": "/bin/echo", "sandbox": false },
                 "typo": { "program": "/bin/echo", "sandbx": true } }"#,
        );
        let mut own = crate::job_types::own_names(data.path()).unwrap();
        own.sort();
        assert_eq!(own, ["benchmark", "mine", "typo"]);
        let (_, reports) = JobRegistry::report(data.path()).unwrap();
        let of = |name: &str| reports.iter().find(|one| one.name == name).unwrap();
        assert!(of("mine").problems.is_empty());
        assert!(
            of("mine").warnings[0].contains("is not used"),
            "{:?}",
            of("mine")
        );
        assert!(
            of("typo").problems[0].contains("sandbx"),
            "{:?}",
            of("typo")
        );
        // Off, and not back on through the sheet of the same name.
        assert_eq!(reports.iter().filter(|one| one.name == "typo").count(), 1);
        assert!(of("typo").warnings[0].contains("is not used"));
        assert!(of("benchmark").warnings[0].contains("is not used"));
        assert!(of("benchmark").notes.is_empty());
        // Here without bubblewrap it cannot be ready, but it is the sheet.
        assert!(
            of("new")
                .notes
                .iter()
                .any(|note| note.starts_with("sheet "))
        );
        let registry = JobRegistry::load(data.path()).unwrap();
        let mine = registry.resolve("mine", &[], 10, true).unwrap();
        assert_eq!((mine.outputs, mine.sandbox), (None, None));
        assert!(registry.resolve("typo", &[], 10, true).is_err());
    }

    /// The program's own answer, through a stand-in for bubblewrap that
    /// only skips its arguments (the real one is in phase7_sheets).
    #[test]
    fn the_version_is_what_follows_the_sheet_s_words() {
        let data = tempfile::tempdir().unwrap();
        let bwrap = data.path().join("bwrap");
        let script = "#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done; shift; exec \"$@\"\n";
        write(&bwrap, script);
        fs::set_permissions(&bwrap, fs::Permissions::from_mode(0o700)).unwrap();
        put(data.path(), "copy", "");
        let mut spec = found(data.path()).remove(0).spec.unwrap();
        let tool = data.path().join("tool");
        let mut says = |text: &str| {
            write(&tool, &format!("#!/bin/sh\n{text}\n"));
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
            spec.program = tool.clone();
            version(&bwrap, data.path(), &spec).map_err(|refused| refused.code)
        };
        let good = says("[ \"$1\" = --version ] && echo Hello && echo '  tool 1.2 (x)'");
        assert_eq!(good.unwrap(), "1.2 (x)");
        assert_eq!(says("echo other 1.2"), Err("F10"));
        assert_eq!(says("echo tool 1.2; exit 3"), Err("F10"));
        // Nothing of it is left behind.
        assert_eq!(fs::read_dir(data.path().join("jobs")).unwrap().count(), 0);
    }

    fn ready(text: &str) -> Ready {
        let sheet = Arc::new(sheet::read(text.as_bytes()).unwrap());
        Ready {
            approval: Approval {
                approves: sheet.sha256.clone(),
                program: "/bin/ls".into(),
                max_timeout_secs: Some(60),
                read_only: Vec::new(),
                closed_root: false,
            },
            version: "1".to_owned(),
            bytes: text.as_bytes().to_vec(),
            sheet,
        }
    }

    #[test]
    fn what_is_installed_is_accepted_and_remove_takes_only_that_sheet() {
        let top = tempfile::tempdir().unwrap();
        let data = top.path().join("not/there/yet");
        ready(SHEET).install(&data).unwrap();
        let other = SHEET.replace("\"copy\"", "\"other\"");
        ready(&other).install(&data).unwrap();
        let both = [("copy".to_owned(), "on"), ("other".to_owned(), "on")];
        assert_eq!(codes(&data), both);
        // Whatever the umask, nobody else writes there.
        let mode = |path: PathBuf| fs::metadata(path).unwrap().mode() & 0o777;
        let dir = data.join(DIR);
        assert_eq!(mode(dir.clone()), 0o700);
        assert_eq!(mode(dir.join("copy.json")), 0o600);
        assert_eq!(mode(dir.join("copy.local.json")), 0o600);
        // Again, changed: the new one replaces the old one.
        ready(&SHEET.replace("\"max\": 9", "\"max\": 8"))
            .install(&data)
            .unwrap();
        assert_eq!(codes(&data), both);
        // Cut short after the sheet: off, never half authorised.
        write(&dir.join("copy.json"), SHEET);
        assert_eq!(codes(&data)[0].1, "F08");
        for name in ["none", "../copy", "copy.local", "", ".copy"] {
            assert!(!remove(&data, name).unwrap(), "{name}");
        }
        assert!(remove(&data, "copy").unwrap());
        assert_eq!(codes(&data), both[1..]);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[test]
    fn the_owner_sees_the_whole_command_and_no_terminal_codes() {
        let text = SHEET.replace("\"-T{threads}\"", "\"-T{threads}\", \"\\u001b[2Jx\\u202e\"");
        let shown = ready(&text).describe();
        assert!(!shown.contains(['\u{1b}', '\u{202e}']), "{shown}");
        for part in [
            "{in}/{file}",
            "/bin/ls",
            "1-9",
            &sheet::read(text.as_bytes()).unwrap().sha256,
        ] {
            assert!(shown.contains(part), "{part}\n{shown}");
        }
    }
}
