//! Registry of job types a Worker is willing to run.
//!
//! The Master only names a job type and passes arguments. The Worker decides
//! which program that type maps to, so a compromised or misconfigured Master
//! cannot run arbitrary commands. Programs are executed directly (no shell),
//! so arguments are never interpreted as shell syntax.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, bail};
use fusion_build::sheet::{self, Limit, Refused, Sheet};
use fusion_resources::CgroupManager;
use tokio::sync::watch;

use crate::{
    closed_root::ClosedRoot,
    isolation::{Enforceable, Finding},
};

pub const JOB_TYPES_FILE: &str = "job-types.json";
const MAX_ARGS: usize = 256;
/// A1: in a job's arguments, this becomes the threads it may use (e.g.
/// `-T{threads}` for xz), for programs that take them only by argument.
pub const THREADS_MARK: &str = "{threads}";
const MAX_ARG_BYTES: usize = 4096;
/// Phase 7.0: see [`JobRegistry::checked`].
const MAX_UNCHECKED: u32 = 3;
const UNCHECKED_OFF: std::time::Duration = std::time::Duration::from_secs(600);
/// Job types that went off, and why; None: private networks.
pub type Lost = BTreeMap<Option<String>, String>;

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct JobTypeSpec {
    /// Absolute path of the program to execute.
    pub program: PathBuf,
    /// Arguments always placed before the ones sent by the Master.
    #[serde(default)]
    pub fixed_args: Vec<String>,
    /// Whether the Master may append its own arguments.
    #[serde(default)]
    pub allow_args: bool,
    /// Upper bound for the job timeout requested by the Master.
    #[serde(default)]
    pub max_timeout_secs: Option<u64>,
    /// Version of the job type, recorded with every job it processes, to
    /// know later which results came from which version (D2).
    #[serde(default)]
    pub version: Option<String>,
    /// Whether running it again after a failure is safe (default: yes).
    /// If not, the Master never retries it by itself (Phase 5b).
    #[serde(default)]
    pub idempotent: Option<bool>,
    /// Alfa 1a: it takes input files (read-only in its in/ folder) and
    /// returns as results whatever it leaves in out/ (default: no).
    #[serde(default)]
    pub files: Option<bool>,
    /// Alfa 1a: `"blender"` makes it the Blender adapter: the Master sends
    /// only the scene and frames, the Worker builds the command and runs it
    /// in a sandbox without network (see fusion_build::blender).
    #[serde(default)]
    pub adapter: Option<String>,
    /// Alfa 1a: run it inside bubblewrap, for any program: no network, the
    /// system read-only, none of the owner's folders, in/ read-only and
    /// out/ writable (see crate::sandbox). Always on with an adapter.
    #[serde(default)]
    pub sandbox: Option<bool>,
    /// Alfa 1b: folders shown read-only inside its sandbox, at the same
    /// path (e.g. a Python environment in a home folder). Never one that
    /// holds the Worker's own data.
    #[serde(default)]
    pub read_only: Vec<PathBuf>,
    /// Predictive Compute 1a: its results may be reused for the same
    /// request on a Worker with the same environment. Only an ELF program
    /// with `"sandbox": true`, `"files": true`, no adapter and, without a
    /// closed root, no read_only.
    #[serde(default)]
    pub cacheable: Option<bool>,
    /// FCC: its sandbox shows only the program, its libraries and read_only,
    /// all of it in the environment (see crate::closed_root).
    #[serde(default)]
    pub closed_root: Option<bool>,
    /// Predictive Compute 2: the Master may compute ahead, in this machine's
    /// free room, what its history says will be asked for next.
    #[serde(default)]
    pub predict: Option<bool>,
    /// Its result depends on the CPU: the CPU model and flags join its
    /// environment, so only identical CPUs share results.
    #[serde(default)]
    pub hardware_sensitive: Option<bool>,
    /// FCC: how the Master compares its results ("png-pixels-1": PNG
    /// outputs equal when their decoded pixels are). None: byte for byte.
    #[serde(default)]
    pub comparator: Option<String>,
    /// FCM A1: threads for the libraries it uses (OpenMP, OpenBLAS, MKL),
    /// at most the job's threads. For a program that already starts one
    /// process per CPU (a multiprocessing Pool): with every library at the
    /// job's threads each process would start that many more (measured on
    /// the T410: 5x slower). FUSION_THREADS and {threads} keep the job's.
    #[serde(default)]
    pub inner_threads: Option<u32>,
    /// Block 5: keys this Fusion does not know (a newer one's, or a typo).
    /// Any turns the whole type off: a key it skipped could be a stricter
    /// rule, and the type would run with fewer guarantees.
    #[serde(flatten)]
    pub unknown: BTreeMap<String, serde_json::Value>,
    /// Phase 7a: the data sheet it comes from (see crate::types_d). Never
    /// from job-types.json, where "sheet" is one more unknown key.
    #[serde(skip)]
    pub sheet: Option<Arc<Sheet>>,
}

impl JobTypeSpec {
    /// What it depends on here is read and watched.
    fn surrounded(&self) -> bool {
        self.cacheable == Some(true) || self.closed_root == Some(true)
    }

    /// It runs inside bubblewrap.
    fn sandboxed(&self) -> bool {
        self.sandbox == Some(true) || self.adapter.is_some()
    }

    /// The version of its adapter's program, which it announces.
    fn adapter_version(&self) -> Result<String> {
        match self.adapter.as_deref() {
            Some("mpi") => crate::mpi::version(&self.program),
            _ => fusion_build::blender::version(&self.program),
        }
    }
}

#[derive(Clone, Debug)]
pub struct JobRegistry {
    types: BTreeMap<String, JobTypeSpec>,
    /// Of the cacheable types and those with a closed root.
    surroundings: Arc<Mutex<BTreeMap<String, Surroundings>>>,
    /// bubblewrap, for the types that run in a sandbox.
    bwrap: Option<PathBuf>,
    /// Block 5: types left out as they were read, and why (a key, a
    /// comparator or an adapter this Fusion does not know).
    off: BTreeMap<String, String>,
    /// Types of the owner's file that do not say whether they use the
    /// sandbox (see [`sandbox_unsaid`]).
    unsaid: BTreeSet<String>,
    /// Phase 7.0: what went off while the Worker runs (see `checked`).
    lost: watch::Sender<Lost>,
    /// Times in a row a sandbox could not be looked at.
    unchecked: Arc<Mutex<BTreeMap<Option<String>, u32>>>,
    /// The limits this Worker really applies (see `limits_checked`).
    enforceable: Arc<Mutex<Enforceable>>,
}

/// What a type's results depend on in this machine, as it was last read.
#[derive(Clone, Debug, Default)]
struct Surroundings {
    program_sha256: String,
    /// E, in hex. Empty: its results are not reused.
    environment: String,
    closed_root: Option<Arc<ClosedRoot>>,
    libraries: Vec<PathBuf>,
    /// How its files were on disk just before reading them.
    stamp: [u8; 32],
}

#[derive(Debug, PartialEq, Eq)]
pub struct ResolvedJob {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub timeout_secs: u64,
    pub version: Option<String>,
    /// Input files in in/ and results from out/ (Alfa 1a).
    pub files: bool,
    /// Run inside this bubblewrap, without network (see crate::sandbox).
    pub sandbox: Option<PathBuf>,
    /// The input files it cannot run without (the Blender adapter's scene,
    /// a sheet's inputs).
    pub required_inputs: Vec<String>,
    /// The files it must leave, no more and no fewer (a sheet's `outputs`).
    pub outputs: Option<u64>,
    /// Folders shown read-only in its sandbox.
    pub read_only: Vec<PathBuf>,
    /// The argument that gives it its thread count, put first (A1: an
    /// adapter whose program does not read OMP_NUM_THREADS).
    pub threads_arg: Option<&'static str>,
    /// The type's `inner_threads`.
    pub inner_threads: Option<u32>,
}

impl JobRegistry {
    /// Loads `job-types.json` from the Worker data directory, or the built-in
    /// harmless defaults when the file does not exist.
    pub fn load(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join(JOB_TYPES_FILE);
        let mut registry = match fs::read_to_string(&path) {
            Ok(contents) => Self::from_json(&contents)
                .with_context(|| format!("invalid job type registry {}", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::defaults(),
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", path.display()));
            }
        };
        // Phase 6: the dashboard's benchmark is Fusion's own test, always
        // there unless job-types.json names that type itself.
        if let Ok(program) = std::env::current_exe() {
            registry.add_benchmark(program);
        }
        if registry.ticked_shadowed(data_dir) {
            let text = ticked_shadowed_text();
            eprintln!("{}", fusion_i18n::t!("WARNING: {text}", "AVISO: {text}"));
        }
        registry.add_ticked(data_dir);
        for (name, spec) in &registry.types {
            if let Some(shown) = shows_data(data_dir, &spec.read_only) {
                bail!(fusion_i18n::t!(
                    "job type {name:?}: read_only {} shows this Worker's own data ({})",
                    "tipo de trabajo {name:?}: read_only {} deja ver los datos de este Worker ({})",
                    shown.display(),
                    data_dir.display()
                ));
            }
        }
        for name in registry.add_sheets(data_dir) {
            let text = sheet_not_used(&name);
            eprintln!("{}", fusion_i18n::t!("WARNING: {text}", "AVISO: {text}"));
        }
        for (name, why) in &registry.off {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "WARNING: job type {name:?} is off: {why}",
                    "AVISO: el tipo de trabajo {name:?} queda apagado: {why}"
                )
            );
        }
        for name in &registry.unsaid {
            let text = sandbox_unsaid(name, &path);
            eprintln!("{}", fusion_i18n::t!("WARNING: {text}", "AVISO: {text}"));
        }
        registry.prepare_sandbox(data_dir);
        registry.prepare_environments();
        Ok(registry)
    }

    /// Phase 7a: the sheets of `types.d/`, over the types already there. One
    /// that is wrong only turns itself off. The names that are in
    /// job-types.json too, on or off: that file wins.
    fn add_sheets(&mut self, data_dir: &Path) -> Vec<String> {
        let mut unused = Vec::new();
        for found in crate::types_d::found(data_dir) {
            if self.types.contains_key(&found.name)
                || self.off.contains_key(&found.name)
                || found.name == crate::benchmark::BENCHMARK_TYPE
            {
                unused.push(found.name);
                continue;
            }
            match found.spec {
                Ok(spec) => drop(self.types.insert(found.name, spec)),
                Err(refused) => drop(self.off.insert(found.name, refused.to_string())),
            }
        }
        unused
    }

    /// `why` a sandbox is not used, with a sheet's code (F12) for its type.
    pub fn coded(&self, job_type: &str, why: String) -> String {
        match self.types.get(job_type) {
            Some(JobTypeSpec { sheet: Some(_), .. }) => Refused::new("F12", why).to_string(),
            _ => why,
        }
    }

    /// The limit a sheet demands and this Worker does not apply (F15).
    pub fn missing_limit(&self, job_type: &str) -> Option<String> {
        let sheet = self.types.get(job_type)?.sheet.as_ref()?;
        let missing = missing_limits(sheet, self.enforceable());
        (!missing.is_empty()).then(|| limits_missing(&missing).to_string())
    }

    /// The Master counts on another sheet than the one here (F08): this one
    /// was changed after the Master last knew.
    pub fn other_sheet(&self, submit: &fusion_proto::v1::JobSubmit) -> Option<String> {
        let here = self.types.get(&submit.job_type)?.sheet.as_ref();
        let here = here.map_or("", |sheet| sheet.sha256.as_str());
        (!submit.sheet.is_empty() && submit.sheet != here).then(|| {
            format!(
                "F08: {}",
                fusion_i18n::t!(
                    "{:?} does not come here from the sheet this job was sent for",
                    "aquí {:?} no viene de la ficha para la que se envió este trabajo",
                    submit.job_type
                )
            )
        })
    }

    /// A type in a sandbox needs bubblewrap, and the Blender adapter and the
    /// sheets announce their program's version; a type that cannot have what
    /// it needs is left out, with a warning.
    fn prepare_sandbox(&mut self, data_dir: &Path) {
        let names: Vec<String> = self
            .types
            .iter()
            .filter(|(_, spec)| spec.sandboxed())
            .map(|(name, _)| name.clone())
            .collect();
        if names.is_empty() {
            return;
        }
        let sandbox = crate::sandbox::probe();
        for name in names {
            let usable = sandbox.clone().map_err(|why| self.coded(&name, why));
            let spec = self.types.get_mut(&name).expect("listed");
            let ready = usable
                .map_err(anyhow::Error::msg)
                .and_then(|bwrap| match &spec.version {
                    None if spec.sheet.is_some() => {
                        spec.version = Some(crate::types_d::version(&bwrap, data_dir, spec)?);
                        Ok(())
                    }
                    Some(_) => Ok(()),
                    None if spec.adapter.is_none() => Ok(()),
                    None => spec.adapter_version().map(|version| {
                        spec.version = Some(version);
                    }),
                });
            if let Err(error) = ready {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "WARNING: job type {name:?} is off: {error:#}",
                        "AVISO: el tipo de trabajo {name:?} queda apagado: {error:#}"
                    )
                );
                self.types.remove(&name);
            }
        }
        self.bwrap = sandbox.ok();
    }

    /// Phase 7.0: without a sandbox that really isolates, the types that
    /// need it are off (never run unprotected); the others go on.
    pub fn check_isolation(&mut self, data_dir: &Path) {
        let Some(bwrap) = self.bwrap.clone() else {
            return;
        };
        let result = crate::net::shim_binary(data_dir)
            .map_err(|error| error.to_string())
            .and_then(|binary| crate::isolation::check(&binary, &bwrap, data_dir, false));
        // Not looked at (a busy machine starting up) is not open: every job's
        // sandbox is looked at again before it runs.
        let looked = result.is_ok();
        match crate::isolation::verdict(result) {
            Err(why) if !looked => eprintln!(
                "{}",
                fusion_i18n::t!(
                    "WARNING: {why}. It is looked at again before each job, which does not run without it.",
                    "AVISO: {why}. Se vuelve a mirar antes de cada trabajo, que sin eso no se ejecuta."
                )
            ),
            Ok(notes) => {
                for note in notes {
                    eprintln!(
                        "{}",
                        fusion_i18n::t!(
                            "Sandbox, to know: {note}.",
                            "Caja, para que lo sepas: {note}."
                        )
                    );
                }
            }
            Err(why) => {
                self.bwrap = None;
                self.types.retain(|name, spec| {
                    let why = match spec.sheet {
                        Some(_) => Refused::new("F12", why.clone()).to_string(),
                        None => why.clone(),
                    };
                    if spec.sandboxed() {
                        eprintln!(
                            "{}",
                            fusion_i18n::t!(
                                "WARNING: job type {name:?} is off: {why}",
                                "AVISO: el tipo de trabajo {name:?} queda apagado: {why}"
                            )
                        );
                    }
                    !spec.sandboxed()
                });
            }
        }
    }

    /// Computes each cacheable type's environment; one that cannot have it
    /// runs, but its results are never reused, with a warning. One whose
    /// closed root cannot be made is off: it does not run with more in view.
    fn prepare_environments(&mut self) {
        let mut off = Vec::new();
        for (name, spec) in &self.types {
            if !spec.surrounded() {
                continue;
            }
            match surroundings(spec) {
                Ok(found) => {
                    self.surroundings
                        .lock()
                        .expect("surroundings lock")
                        .insert(name.clone(), found);
                }
                Err(error) if spec.closed_root == Some(true) => {
                    let why = fusion_i18n::t!(
                        "its closed root cannot be made: {error:#}",
                        "no se puede preparar su raíz cerrada: {error:#}"
                    );
                    eprintln!(
                        "{}",
                        fusion_i18n::t!(
                            "WARNING: job type {name:?} is off: {why}",
                            "AVISO: el tipo de trabajo {name:?} queda apagado: {why}"
                        )
                    );
                    off.push((name.clone(), why));
                }
                Err(error) => eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "WARNING: the results of job type {name:?} are not reused: {error:#}",
                        "AVISO: los resultados del tipo de trabajo {name:?} no se reutilizan: {error:#}"
                    )
                ),
            }
        }
        for (name, why) in off {
            self.types.remove(&name);
            self.off.insert(name, why);
        }
    }

    /// The closed root its sandbox shows, if it has one.
    pub fn closed_root(&self, job_type: &str) -> Option<Arc<ClosedRoot>> {
        self.surroundings
            .lock()
            .expect("surroundings lock")
            .get(job_type)?
            .closed_root
            .clone()
    }

    /// Looks whether something a type's results depend on changed on disk (a
    /// system update) and, if so, reads it again and has the Master told.
    /// Reads files: not from async code. An error: it cannot be read now.
    pub fn refresh(&self, job_type: &str) -> Result<bool> {
        let known = |all: &BTreeMap<String, Surroundings>| all.get(job_type).cloned();
        let Some(before) = known(&self.surroundings.lock().expect("surroundings lock")) else {
            return Ok(false);
        };
        let Some(spec) = self.types.get(job_type) else {
            return Ok(false);
        };
        let now = stamp(
            &spec.program,
            &before.libraries,
            before.closed_root.as_deref(),
        );
        if now.is_ok_and(|now| now == before.stamp) {
            return Ok(false);
        }
        let now = match surroundings(spec) {
            // As when the Worker starts: it runs, not reused.
            Err(_) if spec.closed_root != Some(true) => Surroundings::default(),
            now => now?,
        };
        let changed = now.environment != before.environment;
        self.surroundings
            .lock()
            .expect("surroundings lock")
            .insert(job_type.to_owned(), now);
        if changed {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "The program of job type {job_type:?} or something it uses changed on this machine: earlier results are not reused here.",
                    "El programa del tipo de trabajo {job_type:?} o algo que usa ha cambiado en este equipo: aquí no se reutilizan los resultados anteriores."
                )
            );
            self.lost.send_modify(|_| {});
        }
        Ok(changed)
    }

    /// [`refresh`](Self::refresh) for every type: the Master delivers a kept
    /// result without asking this Worker, so it has to know in time.
    pub fn refresh_all(&self) {
        let names: Vec<String> = {
            let all = self.surroundings.lock().expect("surroundings lock");
            all.keys().cloned().collect()
        };
        for name in names {
            if let Err(error) = self.refresh(&name) {
                self.checked(Some(&name), false, &Err(format!("{error:#}")));
            }
        }
    }

    /// The Master counts on another environment than the one here now (it
    /// changed after the Master last knew): the result would be kept as if
    /// the old one had made it. Reads files, as [`refresh`](Self::refresh).
    pub fn other_environment(&self, job_type: &str, counted_on: &str) -> Option<String> {
        if let Err(error) = self.refresh(job_type) {
            return Some(format!("{error:#}"));
        }
        let all = self.surroundings.lock().expect("surroundings lock");
        let here = all.get(job_type).map_or("", |one| one.environment.as_str());
        (!counted_on.is_empty() && counted_on != here).then(|| {
            fusion_i18n::t!(
                "the program of {job_type:?} or something it uses just changed on that Worker",
                "el programa de {job_type:?} o algo que usa acaba de cambiar en ese Worker"
            )
        })
    }

    /// The Blender its owner ticked in the panel, unless job-types.json has
    /// that type, on or off: that file wins.
    fn add_ticked(&mut self, data_dir: &Path) {
        let name = fusion_build::blender::RENDER_TYPE;
        if !crate::helps::ticked(data_dir).contains(crate::helps::BLENDER)
            || self.types.contains_key(name)
            || self.off.contains_key(name)
        {
            return;
        }
        match crate::helps::blender(&crate::apps::dirs()) {
            Ok(program) => {
                // Reused results when it can have them; if not, as before.
                let spec = match crate::types_d::ticked_blender(data_dir, &program) {
                    Some(Ok(spec)) => spec,
                    _ => {
                        let spec = serde_json::json!({ "program": program, "adapter": "blender" });
                        serde_json::from_value(spec).expect("a job type")
                    }
                };
                self.types.insert(name.to_owned(), spec);
            }
            Err(why) => drop(self.off.insert(name.to_owned(), why)),
        }
    }

    /// The panel's Blender box is ticked, but job-types.json has that type
    /// too: the file wins and the box changes nothing (its owner may expect
    /// results kept).
    fn ticked_shadowed(&self, data_dir: &Path) -> bool {
        let name = fusion_build::blender::RENDER_TYPE;
        crate::helps::ticked(data_dir).contains(crate::helps::BLENDER)
            && (self.types.contains_key(name) || self.off.contains_key(name))
    }

    /// Why a type of this Worker was left out as it was read.
    pub fn off_reason(&self, job_type: &str) -> Option<&str> {
        self.off.get(job_type).map(String::as_str)
    }

    /// The `benchmark` type: this same binary with the hidden argument.
    fn add_benchmark(&mut self, program: PathBuf) {
        self.types
            .entry(crate::benchmark::BENCHMARK_TYPE.to_owned())
            .or_insert(JobTypeSpec {
                program,
                fixed_args: vec![crate::benchmark::BENCHMARK_ARG.to_owned()],
                allow_args: false,
                max_timeout_secs: Some(120),
                version: Some(crate::benchmark::BENCHMARK_VERSION.to_string()),
                idempotent: Some(true),
                files: None,
                adapter: None,
                sandbox: None,
                read_only: Vec::new(),
                cacheable: None,
                closed_root: None,
                predict: None,
                hardware_sensitive: None,
                comparator: None,
                inner_threads: None,
                unknown: BTreeMap::new(),
                sheet: None,
            });
    }

    pub fn defaults() -> Self {
        let mut types = BTreeMap::new();
        for (name, program) in [("echo", "/bin/echo"), ("sleep", "/bin/sleep")] {
            types.insert(
                name.to_owned(),
                JobTypeSpec {
                    program: PathBuf::from(program),
                    fixed_args: Vec::new(),
                    allow_args: true,
                    max_timeout_secs: None,
                    version: None,
                    idempotent: None,
                    files: None,
                    adapter: None,
                    sandbox: None,
                    read_only: Vec::new(),
                    cacheable: None,
                    closed_root: None,
                    predict: None,
                    hardware_sensitive: None,
                    comparator: None,
                    inner_threads: None,
                    unknown: BTreeMap::new(),
                    sheet: None,
                },
            );
        }
        Self {
            types,
            surroundings: Arc::default(),
            bwrap: None,
            off: BTreeMap::new(),
            unsaid: BTreeSet::new(),
            lost: watch::Sender::default(),
            unchecked: Arc::default(),
            enforceable: Arc::default(),
        }
    }

    /// The default types and the sheets of `data_dir`, as if bubblewrap were
    /// here and their programs had said their version.
    #[cfg(test)]
    pub(crate) fn with_sheets(data_dir: &Path) -> Self {
        let mut registry = Self::defaults();
        registry.add_sheets(data_dir);
        registry.bwrap = Some("/bin/false".into());
        registry
    }

    pub fn from_json(contents: &str) -> Result<Self> {
        let mut types: BTreeMap<String, JobTypeSpec> = serde_json::from_str(contents)?;
        // Block 5: what this Fusion does not know turns that type off, not
        // the Worker: a newer Fusion's file still runs every other type.
        let mut off = BTreeMap::new();
        for (name, spec) in &types {
            let keys: Vec<String> = spec.unknown.keys().map(|key| format!("`{key}`")).collect();
            let why = if !keys.is_empty() {
                fusion_i18n::t!(
                    "unknown key(s) {} (from a newer Fusion, or a typo)",
                    "clave(s) desconocida(s) {} (de un Fusion más nuevo, o una errata)",
                    keys.join(", ")
                )
            } else if let Some(other) = spec
                .comparator
                .as_deref()
                .filter(|known| !["png-pixels-1", "png-pixels-2"].contains(known))
            {
                fusion_i18n::t!(
                    "unknown comparator {other:?} (known: \"png-pixels-1\", \"png-pixels-2\")",
                    "comparador desconocido {other:?} (conocidos: \"png-pixels-1\", \"png-pixels-2\")"
                )
            } else if let Some(other) = spec
                .adapter
                .as_deref()
                .filter(|known| !["blender", "mpi"].contains(known))
            {
                fusion_i18n::t!(
                    "unknown adapter {other:?} (known: \"blender\", \"mpi\")",
                    "adaptador desconocido {other:?} (conocidos: \"blender\", \"mpi\")"
                )
            } else {
                continue;
            };
            off.insert(name.clone(), why);
        }
        types.retain(|name, _| !off.contains_key(name));
        for name in off.keys() {
            validate_type_name(name)?;
        }
        for (name, spec) in &types {
            validate_type_name(name)?;
            if !spec.program.is_absolute() {
                bail!(fusion_i18n::t!(
                    "job type {name:?}: program must be an absolute path",
                    "tipo de trabajo {name:?}: program tiene que ser una ruta absoluta"
                ));
            }
            if spec.fixed_args.len() > MAX_ARGS {
                bail!(fusion_i18n::t!(
                    "job type {name:?}: too many fixed arguments",
                    "tipo de trabajo {name:?}: demasiados argumentos fijos"
                ));
            }
            if spec.read_only.len() > 16
                || spec
                    .read_only
                    .iter()
                    .any(|path| !path.is_absolute() || path.parent().is_none())
            {
                bail!(fusion_i18n::t!(
                    "job type {name:?}: read_only takes at most 16 absolute folders, not / itself",
                    "tipo de trabajo {name:?}: read_only admite como mucho 16 carpetas absolutas, y no / entera"
                ));
            }
            if spec.cacheable == Some(true)
                && (spec.sandbox != Some(true)
                    || spec.files != Some(true)
                    || spec.adapter.is_some()
                    || (!spec.read_only.is_empty() && spec.closed_root != Some(true)))
            {
                bail!(fusion_i18n::t!(
                    "job type {name:?}: \"cacheable\" needs \"sandbox\": true and \"files\": true, without adapter; read_only only with \"closed_root\": true",
                    "tipo de trabajo {name:?}: \"cacheable\" necesita \"sandbox\": true y \"files\": true, sin adapter; read_only, solo con \"closed_root\": true"
                ));
            }
            if spec.closed_root == Some(true)
                && (spec.sandbox != Some(true) || spec.adapter.is_some())
            {
                bail!(fusion_i18n::t!(
                    "job type {name:?}: \"closed_root\" needs \"sandbox\": true, without adapter",
                    "tipo de trabajo {name:?}: \"closed_root\" necesita \"sandbox\": true, sin adapter"
                ));
            }
            match spec.comparator.as_deref() {
                None => {}
                Some("png-pixels-1" | "png-pixels-2") if spec.cacheable == Some(true) => {}
                Some("png-pixels-1" | "png-pixels-2") => {
                    bail!(fusion_i18n::t!(
                        "job type {name:?}: \"comparator\" is for a \"cacheable\" type",
                        "tipo de trabajo {name:?}: \"comparator\" es para un tipo \"cacheable\""
                    ))
                }
                // Unknown ones were turned off above.
                Some(_) => {}
            }
            if spec.predict.is_some() && spec.cacheable != Some(true) {
                bail!(fusion_i18n::t!(
                    "job type {name:?}: \"predict\" is for a \"cacheable\" type",
                    "tipo de trabajo {name:?}: \"predict\" es para un tipo \"cacheable\""
                ));
            }
            if spec.hardware_sensitive.is_some() && spec.cacheable != Some(true) {
                bail!(fusion_i18n::t!(
                    "job type {name:?}: \"hardware_sensitive\" is for a \"cacheable\" type",
                    "tipo de trabajo {name:?}: \"hardware_sensitive\" es para un tipo \"cacheable\""
                ));
            }
            if spec.inner_threads == Some(0) {
                bail!(fusion_i18n::t!(
                    "job type {name:?}: \"inner_threads\" must be 1 or more",
                    "tipo de trabajo {name:?}: \"inner_threads\" tiene que ser 1 o más"
                ));
            }
            if !spec.read_only.is_empty() && !spec.sandboxed() {
                bail!(fusion_i18n::t!(
                    "job type {name:?}: read_only is for a type with \"sandbox\": true",
                    "tipo de trabajo {name:?}: read_only es para un tipo con \"sandbox\": true"
                ));
            }
            for argument in &spec.fixed_args {
                validate_argument(argument)
                    .with_context(|| format!("job type {name:?}: invalid fixed argument"))?;
            }
            if let Some(version) = &spec.version {
                if version.is_empty()
                    || version.len() > 128
                    || version.chars().any(char::is_control)
                {
                    bail!(fusion_i18n::t!(
                        "job type {name:?}: version must be 1-128 printable characters",
                        "tipo de trabajo {name:?}: version tiene que tener de 1 a 128 caracteres imprimibles"
                    ));
                }
            }
            match spec.adapter.as_deref() {
                None => {}
                Some("blender" | "mpi") => {
                    if !spec.fixed_args.is_empty() || spec.files == Some(false) {
                        bail!(
                            "{}",
                            fusion_i18n::t!(
                                "job type {name:?}: an adapter builds its own command and takes files (no fixed_args, no \"files\": false)",
                                "tipo de trabajo {name:?}: un adaptador prepara su propia orden y recibe archivos (sin fixed_args y sin \"files\": false)"
                            )
                        );
                    }
                }
                // Unknown ones were turned off above.
                Some(_) => {}
            }
        }
        let unsaid = types
            .iter()
            .filter(|(_, spec)| spec.sandbox.is_none() && spec.adapter.is_none())
            .map(|(name, _)| name.clone())
            .collect();
        Ok(Self {
            types,
            surroundings: Arc::default(),
            bwrap: None,
            off,
            unsaid,
            lost: watch::Sender::default(),
            unchecked: Arc::default(),
            enforceable: Arc::default(),
        })
    }

    /// How the sandbox of a job just was, looked at before running it. An
    /// open one turns its type off until the Worker restarts. One that could
    /// not be looked at [`MAX_UNCHECKED`] times in a row, for
    /// [`UNCHECKED_OFF`]: a `read_only` folder on a disk that is not there
    /// comes back. `job_type` None: a sandbox in a private network, which
    /// has more in it; then only those go off.
    pub fn checked(&self, job_type: Option<&str>, looked: bool, verdict: &Result<(), String>) {
        let part = job_type.map(str::to_owned);
        let mut unchecked = self.unchecked.lock().expect("unchecked lock");
        let Err(why) = verdict else {
            unchecked.remove(&part);
            return;
        };
        let why = &job_type.map_or_else(|| why.clone(), |name| self.coded(name, why.clone()));
        // Off already, maybe because it is open: a job that was starting
        // meanwhile and could not look does not make it for a while only.
        if !looked && self.lost.borrow().contains_key(&part) {
            return;
        }
        let times = unchecked.entry(part.clone()).or_default();
        *times += 1;
        if !looked && *times < MAX_UNCHECKED {
            return;
        }
        let until = if looked {
            fusion_i18n::t!(
                "until the Worker restarts",
                "hasta que se reinicie el Worker"
            )
        } else {
            let minutes = UNCHECKED_OFF.as_secs() / 60;
            fusion_i18n::t!("for {minutes} minutes", "durante {minutes} minutos")
        };
        match job_type {
            Some(name) => eprintln!(
                "{}",
                fusion_i18n::t!(
                    "WARNING: job type {name:?} is off {until}: {why}",
                    "AVISO: el tipo de trabajo {name:?} queda apagado {until}: {why}"
                )
            ),
            None => eprintln!(
                "{}",
                fusion_i18n::t!(
                    "WARNING: private networks are off {until}: {why}",
                    "AVISO: las redes privadas quedan apagadas {until}: {why}"
                )
            ),
        }
        self.lost
            .send_modify(|lost| drop(lost.insert(part.clone(), why.clone())));
        if !looked {
            // Offered again then; one more failure turns it off again.
            let (lost, why) = (self.lost.clone(), why.clone());
            tokio::spawn(async move {
                tokio::time::sleep(UNCHECKED_OFF).await;
                // Not if it was found open meanwhile.
                lost.send_if_modified(|lost| {
                    lost.get(&part) == Some(&why) && lost.remove(&part).is_some()
                });
            });
        }
    }

    /// [`checked`](Self::checked) for every type with a sandbox at once: the
    /// check that is repeated while the Worker runs.
    pub fn all_checked(&self, looked: bool, verdict: &Result<(), String>) {
        for (name, _) in self.types.iter().filter(|(_, spec)| spec.sandboxed()) {
            self.checked(Some(name), looked, verdict);
        }
    }

    /// bubblewrap, if a type here uses it.
    pub fn sandbox_program(&self) -> Option<&Path> {
        self.bwrap.as_deref()
    }

    /// The limits this Worker applies: a job that asks for another one goes
    /// elsewhere.
    pub fn enforceable(&self) -> Enforceable {
        *self.enforceable.lock().expect("enforceable lock")
    }

    /// Goes over the limits on purpose when the Worker starts, to know which
    /// ones it applies. Whether it could be tried.
    pub fn check_limits(&self, cgroups: Option<&CgroupManager>, data_dir: &Path) -> bool {
        let mut looked = true;
        if let Some(manager) = cgroups {
            let result = crate::net::shim_binary(data_dir)
                .map_err(|error| error.to_string())
                .and_then(|binary| crate::isolation::force_limits(manager, &binary, false));
            looked = result.is_ok();
            self.limits_checked(result, 1);
        }
        for name in self.types.keys() {
            if let Some(why) = self.missing_limit(name) {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "WARNING: job type {name:?} is not offered: {why}",
                        "AVISO: el tipo de trabajo {name:?} no se ofrece: {why}"
                    )
                );
            }
        }
        looked
    }

    /// How the limits just did. Those that could not be tried `times` in a
    /// row stay as they were, until [`MAX_UNCHECKED`].
    pub fn limits_checked(&self, result: Result<(Enforceable, Vec<Finding>), String>, times: u32) {
        let now = match result {
            Ok((now, found)) => {
                for one in found {
                    let why = one.explain();
                    eprintln!(
                        "{}",
                        fusion_i18n::t!(
                            "WARNING: {why}. Jobs that ask for that limit go to another Worker.",
                            "AVISO: {why}. Los trabajos que piden ese límite van a otro Worker."
                        )
                    );
                }
                now
            }
            Err(why) => {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "WARNING: the limits could not be tried: {why}. They are tried again in a few minutes; meanwhile, one never tried does not count as applied.",
                        "AVISO: no se pudieron probar los límites: {why}. Se vuelven a probar en unos minutos; mientras, uno que nunca se ha probado no cuenta como aplicado."
                    )
                );
                if times < MAX_UNCHECKED {
                    return;
                }
                Enforceable::default()
            }
        };
        let before = std::mem::replace(
            &mut *self.enforceable.lock().expect("enforceable lock"),
            now,
        );
        if before != now {
            // Nothing went off, but the Master has to be told too.
            self.lost.send_modify(|_| {});
        }
    }

    /// What went off while the Worker runs: the Master has to be told.
    pub fn lost(&self) -> watch::Receiver<Lost> {
        self.lost.subscribe()
    }

    /// Why this type is off for now, if it went off while the Worker runs.
    pub fn off_now(&self, job_type: &str) -> Option<String> {
        let lost = self.lost.borrow();
        let why = lost.get(&Some(job_type.to_owned()))?;
        Some(fusion_i18n::t!(
            "job type {job_type:?} is off on this Worker: {why}",
            "el tipo de trabajo {job_type:?} está apagado en este Worker: {why}"
        ))
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.types.keys().map(String::as_str)
    }

    /// Phase 5: the types and their longest timeout (0: no limit), for the
    /// Master to choose this Worker.
    pub fn announced(&self) -> Vec<fusion_proto::v1::JobTypeInfo> {
        let lost = self.lost.borrow();
        let surroundings = self.surroundings.lock().expect("surroundings lock");
        self.types
            .iter()
            .filter(|(name, _)| !lost.contains_key(&Some((*name).clone())))
            // Offered again as soon as the limit it demands is applied.
            .filter(|(name, _)| self.missing_limit(name).is_none())
            .map(|(name, spec)| {
                let Surroundings {
                    program_sha256,
                    environment,
                    ..
                } = surroundings.get(name).cloned().unwrap_or_default();
                fusion_proto::v1::JobTypeInfo {
                    name: name.clone(),
                    max_timeout_secs: spec.max_timeout_secs.unwrap_or(0),
                    not_idempotent: spec.idempotent == Some(false),
                    files: spec.files == Some(true) || spec.adapter.is_some(),
                    version: spec.version.clone().unwrap_or_default(),
                    cacheable: !environment.is_empty(),
                    predict: spec.predict == Some(true) && !environment.is_empty(),
                    program_sha256,
                    comparator: if environment.is_empty() {
                        String::new()
                    } else {
                        spec.comparator.clone().unwrap_or_default()
                    },
                    environment,
                    sandbox_unsaid: self.unsaid.contains(name),
                    sheet: spec
                        .sheet
                        .as_ref()
                        .map(|sheet| sheet.sha256.clone())
                        .unwrap_or_default(),
                }
            })
            .collect()
    }

    /// Checks a request from the Master against the registry.
    pub fn resolve(
        &self,
        job_type: &str,
        args: &[String],
        timeout_secs: u64,
        timeout_default: bool,
    ) -> Result<ResolvedJob> {
        let spec = self
            .types
            .get(job_type)
            .with_context(|| format!("job type {job_type:?} is not allowed on this Worker"))?;
        if let Some(why) = self.off_now(job_type) {
            bail!(why);
        }
        if !args.is_empty() && !spec.allow_args && spec.adapter.is_none() {
            bail!(fusion_i18n::t!(
                "job type {job_type:?} does not accept arguments",
                "el tipo de trabajo {job_type:?} no acepta argumentos"
            ));
        }
        if spec.fixed_args.len() + args.len() > MAX_ARGS {
            bail!(fusion_i18n::t!(
                "too many arguments (maximum {MAX_ARGS})",
                "demasiados argumentos (como mucho {MAX_ARGS})"
            ));
        }
        for argument in args {
            validate_argument(argument)?;
        }
        if timeout_secs == 0 {
            bail!(fusion_i18n::t!(
                "timeout must be greater than zero",
                "el tiempo límite tiene que ser mayor que cero"
            ));
        }
        // Nobody asked for the default: the type's maximum is what it allows.
        let timeout_secs = match spec.max_timeout_secs {
            Some(max) if timeout_default => timeout_secs.min(max),
            _ => timeout_secs,
        };
        if let Some(max) = spec.max_timeout_secs {
            if timeout_secs > max {
                bail!(
                    "{}",
                    fusion_i18n::t!(
                        "timeout {timeout_secs}s exceeds the {max}s allowed for {job_type:?} (submit it with --timeout {max} or less)",
                        "el tiempo límite de {timeout_secs} s pasa de los {max} s permitidos para {job_type:?} (envíalo con --timeout {max} o menos)"
                    )
                );
            }
        }
        if !spec.program.is_file() {
            bail!(fusion_i18n::t!(
                "program {} for job type {job_type:?} does not exist on this Worker",
                "el programa {} del tipo de trabajo {job_type:?} no existe en este Worker",
                spec.program.display()
            ));
        }
        let sandbox = if spec.sandboxed() {
            Some(
                self.bwrap
                    .clone()
                    .with_context(|| format!("job type {job_type:?} needs bubblewrap"))?,
            )
        } else {
            None
        };
        if let Some(sheet) = &spec.sheet {
            // The Master only sends values: each one is checked here.
            let built = sheet.build(args, crate::sandbox::INPUT, crate::sandbox::OUTPUT)?;
            return Ok(ResolvedJob {
                program: spec.program.clone(),
                args: built.args,
                timeout_secs,
                version: spec.version.clone(),
                files: true,
                sandbox,
                required_inputs: built.inputs,
                outputs: Some(built.outputs),
                read_only: spec.read_only.clone(),
                threads_arg: None,
                inner_threads: spec.inner_threads,
            });
        }
        if spec.adapter.as_deref() == Some("mpi") {
            // Fusion itself inside the sandbox (see crate::mpi).
            let (args, required_input) = crate::mpi::adapter_args(&spec.program, args)?;
            return Ok(ResolvedJob {
                program: PathBuf::from(crate::net::SHIM),
                args,
                timeout_secs,
                version: spec.version.clone(),
                files: true,
                sandbox,
                required_inputs: required_input.into_iter().collect(),
                outputs: None,
                read_only: spec.read_only.clone(),
                threads_arg: None,
                inner_threads: spec.inner_threads,
            });
        }
        if spec.adapter.is_some() {
            let (scene, first, last) = fusion_build::blender::check_args(args)?;
            return Ok(ResolvedJob {
                program: spec.program.clone(),
                args: fusion_build::blender::render_args(
                    scene,
                    first,
                    last,
                    crate::sandbox::INPUT,
                    crate::sandbox::OUTPUT,
                ),
                timeout_secs,
                version: spec.version.clone(),
                files: true,
                sandbox,
                required_inputs: vec![scene.to_owned()],
                outputs: None,
                read_only: Vec::new(),
                threads_arg: Some(fusion_build::blender::THREADS_ARG),
                inner_threads: spec.inner_threads,
            });
        }
        Ok(ResolvedJob {
            program: spec.program.clone(),
            args: spec.fixed_args.iter().chain(args).cloned().collect(),
            timeout_secs,
            version: spec.version.clone(),
            files: spec.files == Some(true),
            sandbox,
            required_inputs: Vec::new(),
            outputs: None,
            read_only: spec.read_only.clone(),
            threads_arg: None,
            inner_threads: spec.inner_threads,
        })
    }
}

/// A type without `"sandbox"` runs as always, open. A later version will turn
/// it off, so its owner is told now, with both ways out.
fn sandbox_unsaid(name: &str, file: &Path) -> String {
    let file = file.display();
    fusion_i18n::t!(
        "Job type {name:?} ({file}) does not say whether it uses the sandbox. Add one of these lines:\n  \"sandbox\": true    isolated: no network and none of your files. Try it with: fusion worker types\n  \"sandbox\": false   with access to everything your user has, as until now",
        "El tipo {name:?} ({file}) no dice si usa la caja. Añade una de estas líneas:\n  \"sandbox\": true    aislado: sin red y sin tus archivos. Pruébalo con: fusion worker types\n  \"sandbox\": false   con acceso a todo lo de tu usuario, como hasta ahora"
    )
}

fn ticked_shadowed_text() -> String {
    let name = fusion_build::blender::RENDER_TYPE;
    fusion_i18n::t!(
        "Blender is ticked in the panel, but job-types.json has its own {name:?}, which wins: the box changes nothing (with it, renders can keep their results). To use the box, remove {name:?} from job-types.json and restart the Worker",
        "Blender está marcado en el panel, pero job-types.json tiene su propio {name:?}, y manda ese: la casilla no cambia nada (con ella, los renders pueden guardar sus resultados). Para usar la casilla, quita {name:?} de job-types.json y reinicia el Worker"
    )
}

fn sheet_not_used(name: &str) -> String {
    fusion_i18n::t!(
        "the sheet {name:?} is not used: this Worker already has its own type with that name (job-types.json, or built in), which wins",
        "la ficha {name:?} no se usa: este Worker ya tiene su propio tipo con ese nombre (en job-types.json, o de fábrica), y manda ese"
    )
}

fn missing_limits(sheet: &Sheet, applied: Enforceable) -> Vec<Limit> {
    let applies = |limit: &Limit| match limit {
        Limit::Cpu => applied.cpu,
        Limit::Memory => applied.memory,
        Limit::Processes => applied.pids,
    };
    let demanded = sheet.requires_limits.iter().copied();
    demanded.filter(|limit| !applies(limit)).collect()
}

fn limits_missing(missing: &[Limit]) -> Refused {
    let what = crate::types_d::limit_names(missing);
    Refused::new(
        "F15",
        fusion_i18n::t!(
            "this sheet demands a limit that this Worker cannot apply: {what} (see fusion doctor)",
            "esta ficha exige un límite que este Worker no puede aplicar: {what} (mira fusion doctor)"
        ),
    )
}

/// The first of these folders that shows the data of the Worker in
/// `data_dir`, or is in it.
pub(crate) fn shows_data<'a>(data_dir: &Path, folders: &'a [PathBuf]) -> Option<&'a PathBuf> {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let data = real(data_dir);
    folders.iter().find(|shown| {
        let shown = real(shown);
        data.starts_with(&shown) || shown.starts_with(&data)
    })
}

/// The types of the Worker in `data_dir` that are not sheets, those that
/// are off too.
pub fn own_names(data_dir: &Path) -> Result<Vec<String>> {
    let (_, mut registry) = JobRegistry::own(data_dir)?;
    registry.add_benchmark(PathBuf::new());
    let names = registry.types.into_keys().chain(registry.off.into_keys());
    Ok(names.collect())
}

/// [`sandbox_unsaid`] for each type of the Worker in `data_dir` that needs
/// it (`fusion doctor`). An error is what is wrong with the file.
pub fn unsaid(data_dir: &Path) -> Result<Vec<String>> {
    let path = data_dir.join(JOB_TYPES_FILE);
    let contents = match fs::read_to_string(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        read => read.with_context(|| format!("reading {}", path.display()))?,
    };
    let registry = JobRegistry::from_json(&contents)
        .with_context(|| fusion_i18n::t!("{} is wrong", "{} está mal", path.display()))?;
    let told = registry.unsaid.iter();
    Ok(told.map(|name| sandbox_unsaid(name, &path)).collect())
}

/// What `fusion worker types` says of one job type.
#[derive(Debug)]
pub struct TypeReport {
    pub name: String,
    /// Why the Worker would turn it off (empty: ready).
    pub problems: Vec<String>,
    /// What it is: files, sandbox, version, limits.
    pub notes: Vec<String>,
    /// Allowed but risky, e.g. a shell the Master can give any command.
    pub warnings: Vec<String>,
}

/// Whether a program of this name runs whatever it is given.
pub(crate) fn interpreter(program: &str) -> bool {
    SHELLS.contains(&program)
        || ["python", "perl", "lua", "php", "tclsh"]
            .iter()
            .any(|name| program.starts_with(name))
}

const SHELLS: &[&str] = &[
    "sh", "bash", "dash", "zsh", "ksh", "fish", "ruby", "node", "env", "awk", "gawk", "mawk",
    "nawk", "Rscript",
];

impl JobRegistry {
    /// The owner's file, if there is one, and its types or the default ones.
    fn own(data_dir: &Path) -> Result<(Option<PathBuf>, Self)> {
        let path = data_dir.join(JOB_TYPES_FILE);
        match fs::read_to_string(&path) {
            Ok(contents) => {
                let registry = Self::from_json(&contents).with_context(|| {
                    fusion_i18n::t!("{} is wrong", "{} está mal", path.display())
                })?;
                Ok((Some(path), registry))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok((None, Self::defaults()))
            }
            Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Checks the job types of the Worker in `data_dir` as it would start
    /// them: the file itself (an error says where it is wrong), and per type
    /// its program, its sandbox and its version.
    pub fn report(data_dir: &Path) -> Result<(Option<PathBuf>, Vec<TypeReport>)> {
        let path = data_dir.join(JOB_TYPES_FILE);
        let (file, mut registry) = Self::own(data_dir)?;
        // As the Worker starts: also the Blender ticked in the panel.
        let shadowed = registry.ticked_shadowed(data_dir);
        registry.add_ticked(data_dir);
        let unused = registry.add_sheets(data_dir);
        let sandbox = registry
            .types
            .values()
            .any(JobTypeSpec::sandboxed)
            .then(|| crate::isolation::look(data_dir));
        // Only if a sheet demands one: it takes about a second.
        let demands = |spec: &JobTypeSpec| {
            let sheet = spec.sheet.as_ref();
            sheet.is_some_and(|sheet| !sheet.requires_limits.is_empty())
        };
        let limits = registry.types.values().any(demands).then(|| {
            std::env::current_exe()
                .map_err(|error| error.to_string())
                .and_then(|binary| crate::limits::look(&binary, false))
        });
        let mut reports: Vec<TypeReport> = registry
            .off
            .iter()
            .map(|(name, why)| TypeReport {
                name: name.clone(),
                problems: vec![why.clone()],
                notes: Vec::new(),
                warnings: Vec::new(),
            })
            .collect();
        for name in unused
            .iter()
            .filter(|name| !registry.types.contains_key(*name))
        {
            match reports.iter_mut().find(|one| one.name == *name) {
                Some(off) => off.warnings.push(sheet_not_used(name)),
                // The built-in benchmark, which is not listed.
                None => reports.push(TypeReport {
                    name: name.clone(),
                    problems: Vec::new(),
                    notes: Vec::new(),
                    warnings: vec![sheet_not_used(name)],
                }),
            }
        }
        for (name, spec) in &registry.types {
            let mut report = TypeReport {
                name: name.clone(),
                problems: Vec::new(),
                notes: Vec::new(),
                warnings: Vec::new(),
            };
            use std::os::unix::fs::PermissionsExt;
            match fs::metadata(&spec.program) {
                Ok(metadata)
                    if metadata.is_file() && metadata.permissions().mode() & 0o111 != 0 => {}
                Ok(_) => report.problems.push(fusion_i18n::t!(
                    "{} is not an executable file",
                    "{} no es un archivo ejecutable",
                    spec.program.display()
                )),
                Err(_) => report.problems.push(fusion_i18n::t!(
                    "{} does not exist",
                    "{} no existe",
                    spec.program.display()
                )),
            }
            if spec.sandboxed() {
                match &sandbox {
                    Some(Err(why)) => report.problems.push(registry.coded(
                        name,
                        fusion_i18n::t!(
                            "it runs in the sandbox, but {why}",
                            "va en la caja, pero {why}"
                        ),
                    )),
                    _ => report.notes.push(fusion_i18n::t!("sandbox", "caja")),
                }
            }
            let mut version = spec.version.clone();
            if spec.adapter.is_some() && version.is_none() && report.problems.is_empty() {
                match spec.adapter_version() {
                    Ok(found) => version = Some(found),
                    Err(error) => report.problems.push(format!("{error:#}")),
                }
            }
            if spec.surrounded() && report.problems.is_empty() {
                match surroundings(spec) {
                    Ok(_) if spec.closed_root == Some(true) => report
                        .notes
                        .push(fusion_i18n::t!("closed root", "raíz cerrada")),
                    Ok(_) => report.warnings.push(fusion_i18n::t!(
                        "it is cacheable and sees the whole system: a kept result does not notice a change in a font, a setting or a helper program (\"closed_root\": true does)",
                        "es cacheable y ve todo el sistema: un resultado guardado no se entera si cambia una letra, un ajuste o un programa auxiliar (con \"closed_root\": true, sí)"
                    )),
                    Err(error) if spec.closed_root == Some(true) => {
                        report.problems.push(fusion_i18n::t!(
                            "its closed root cannot be made: {error:#}",
                            "no se puede preparar su raíz cerrada: {error:#}"
                        ));
                    }
                    Err(error) => report.warnings.push(fusion_i18n::t!(
                        "its results are not reused: {error:#}",
                        "sus resultados no se reutilizan: {error:#}"
                    )),
                }
            }
            if let Some(sheet) = &spec.sheet {
                report
                    .notes
                    .push(fusion_i18n::t!("sheet {}", "ficha {}", &sheet.sha256[..12]));
                if report.problems.is_empty() {
                    let asked = crate::sandbox::probe()
                        .map_err(|why| Refused::new("F12", why))
                        .and_then(|bwrap| crate::types_d::version(&bwrap, data_dir, spec));
                    match asked {
                        Ok(found) => version = Some(found),
                        Err(refused) => report.problems.push(refused.to_string()),
                    }
                }
                match &limits {
                    Some(Ok((applied, _))) => {
                        let missing = missing_limits(sheet, *applied);
                        if !missing.is_empty() {
                            report.problems.push(limits_missing(&missing).to_string());
                        }
                    }
                    Some(Err(why)) if demands(spec) => {
                        report.warnings.push(fusion_i18n::t!(
                            "it demands limits, and they could not be tried here: {why}",
                            "exige límites, y aquí no se han podido probar: {why}"
                        ));
                    }
                    _ => {}
                }
            }
            if let Some(adapter) = &spec.adapter {
                report
                    .notes
                    .push(fusion_i18n::t!("adapter {adapter}", "adaptador {adapter}"));
            }
            if spec.files == Some(true) || spec.adapter.is_some() {
                report.notes.push(fusion_i18n::t!("files", "archivos"));
            }
            if let Some(version) = version {
                report
                    .notes
                    .push(fusion_i18n::t!("version {version}", "versión {version}"));
            }
            if let Some(max) = spec.max_timeout_secs {
                report
                    .notes
                    .push(fusion_i18n::t!("at most {max} s", "como mucho {max} s"));
            }
            if spec.idempotent == Some(false) {
                report
                    .notes
                    .push(fusion_i18n::t!("not retried", "no se reintenta"));
            }
            let program = spec
                .program
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            let shell = interpreter(program);
            // Open when the Master's first argument is the program to run: no fixed
            // arguments, or they end in an option such as `-c`.
            let open = spec
                .fixed_args
                .last()
                .is_none_or(|last| last.starts_with('-'));
            if shell && spec.allow_args && open && spec.adapter.is_none() {
                report.warnings.push(if spec.sandboxed() {
                    fusion_i18n::t!(
                        "the Master can give it any command (inside the sandbox)",
                        "el Master le puede dar cualquier orden (dentro de la caja)"
                    )
                } else {
                    fusion_i18n::t!(
                        "the Master can give it any command, with your user's access: write a fixed script in fixed_args, or add \"sandbox\": true",
                        "el Master le puede dar cualquier orden, con los permisos de tu usuario: escribe un script fijo en fixed_args, o añade \"sandbox\": true"
                    )
                });
            }
            if registry.unsaid.contains(name) {
                report.warnings.push(sandbox_unsaid(name, &path));
            }
            if unused.contains(name) {
                report.warnings.push(sheet_not_used(name));
            }
            reports.push(report);
        }
        let render = fusion_build::blender::RENDER_TYPE;
        if let Some(report) = reports
            .iter_mut()
            .find(|one| shadowed && one.name == render)
        {
            report.warnings.push(ticked_shadowed_text());
        }
        Ok((file, reports))
    }
}

/// `fusion worker types`: [`JobRegistry::report`], printed. An error if a
/// type would be off.
pub fn print_report(data_dir: &Path) -> Result<()> {
    let (file, reports) = JobRegistry::report(data_dir)?;
    match &file {
        Some(path) => println!(
            "{}",
            fusion_i18n::t!("Job types in {}", "Tipos de trabajo en {}", path.display())
        ),
        None => println!(
            "{}",
            fusion_i18n::t!(
                "No {} in {}: the default types (echo, sleep).",
                "No hay {} en {}: los tipos por defecto (echo, sleep).",
                JOB_TYPES_FILE,
                data_dir.display()
            )
        ),
    }
    let mut off = 0;
    for report in &reports {
        let notes = report.notes.join(", ");
        if report.problems.is_empty() {
            println!(
                "  {:<20} {}  {notes}",
                report.name,
                fusion_i18n::t!("ready", "listo")
            );
        } else {
            off += 1;
            println!(
                "  {:<20} {}  {}",
                report.name,
                fusion_i18n::t!("WON'T WORK", "NO FUNCIONA"),
                report.problems.join("; ")
            );
        }
        for warning in &report.warnings {
            println!(
                "  {:<20} {}: {warning}",
                "",
                fusion_i18n::t!("careful", "cuidado")
            );
        }
    }
    println!(
        "{}",
        fusion_i18n::t!(
            "The built-in type benchmark is always there too. The Worker reads its types when it starts: restart it after a change.",
            "El tipo propio benchmark también está siempre. El Worker lee sus tipos al arrancar: reinícialo tras un cambio."
        )
    );
    if off > 0 {
        bail!(
            "{}",
            fusion_i18n::t!(
                "{off} job type(s) would not work on this Worker",
                "{off} tipo(s) de trabajo no funcionarían en este Worker"
            )
        );
    }
    Ok(())
}

fn validate_type_name(name: &str) -> Result<()> {
    if !sheet::valid_type_name(name) {
        bail!(fusion_i18n::t!(
            "invalid job type name {name:?} (use 1-64 characters: a-z, 0-9, '-', '_', '.')",
            "nombre de tipo de trabajo no válido {name:?} (usa de 1 a 64 caracteres: a-z, 0-9, '-', '_', '.')"
        ));
    }
    Ok(())
}

fn validate_argument(argument: &str) -> Result<()> {
    if argument.len() > MAX_ARG_BYTES {
        bail!(fusion_i18n::t!(
            "argument exceeds {MAX_ARG_BYTES} bytes",
            "un argumento pasa de {MAX_ARG_BYTES} bytes"
        ));
    }
    if argument.contains('\0') {
        bail!(fusion_i18n::t!(
            "argument contains a NUL byte",
            "un argumento lleva un byte NUL"
        ));
    }
    Ok(())
}

/// Predictive Compute 1a: the program's SHA-256 and the environment E of a
/// cacheable type, both in hex. E covers the program, every library the
/// loader resolves for it, its fixed_args, the architecture and, if
/// `hardware_sensitive`, the CPU model and flags. With a closed root, also
/// everything else it shows.
fn environment(spec: &JobTypeSpec, root: Option<&ClosedRoot>) -> Result<(String, String)> {
    use sha2::{Digest, Sha256};
    if spec.sheet.is_some() && !spec.read_only.is_empty() && root.is_none() {
        bail!(fusion_i18n::t!(
            "its authorisation has read_only folders, which may change",
            "su autorización lleva carpetas read_only, que pueden cambiar"
        ));
    }
    let hex = fusion_build::compiler::hex;
    let program =
        fs::read(&spec.program).with_context(|| format!("reading {}", spec.program.display()))?;
    if !program.starts_with(b"\x7fELF") {
        bail!(fusion_i18n::t!(
            "{} is not an ELF program (a script's result also depends on its interpreter)",
            "{} no es un programa ELF (el resultado de un script depende también de su intérprete)",
            spec.program.display()
        ));
    }
    let program_sha256 = hex(&Sha256::digest(&program));
    let mut hash = Sha256::new();
    key_field(&mut hash, "key", b"fusion-environment-1");
    key_field(&mut hash, "program", program_sha256.as_bytes());
    // Multi-call programs (busybox on Alpine) act on the name they run as.
    key_field(
        &mut hash,
        "program_name",
        spec.program
            .file_name()
            .unwrap_or_default()
            .as_encoded_bytes(),
    );
    for library in libraries(&spec.program)? {
        let bytes = fs::read(&library).with_context(|| format!("reading {}", library.display()))?;
        key_field(&mut hash, "library", library.as_os_str().as_encoded_bytes());
        key_field(
            &mut hash,
            "library_sha256",
            hex(&Sha256::digest(&bytes)).as_bytes(),
        );
    }
    for argument in &spec.fixed_args {
        key_field(&mut hash, "fixed_arg", argument.as_bytes());
    }
    key_field(&mut hash, "arch", std::env::consts::ARCH.as_bytes());
    // Only when set, so every E from before stays the same.
    if let Some(inner) = spec.inner_threads {
        key_field(&mut hash, "inner_threads", inner.to_string().as_bytes());
    }
    // Two sheets may run the same program in different ways: without this
    // each would get the other's results.
    if let Some(sheet) = &spec.sheet {
        key_field(&mut hash, "sheet", sheet.sha256.as_bytes());
    }
    if spec.hardware_sensitive == Some(true) {
        let cpuinfo = fs::read_to_string("/proc/cpuinfo").context("reading /proc/cpuinfo")?;
        for wanted in ["model name", "flags"] {
            let line = cpuinfo
                .lines()
                .find(|line| line.split(':').next().map(str::trim) == Some(wanted))
                .unwrap_or_default();
            key_field(&mut hash, wanted, line.as_bytes());
        }
    }
    if let Some(root) = root {
        key_field(&mut hash, "closed_root", &root.fingerprint()?);
    }
    Ok((program_sha256, hex(&hash.finalize())))
}

fn surroundings(spec: &JobTypeSpec) -> Result<Surroundings> {
    let libraries = libraries(&spec.program)?;
    let closed_root = closed_root(spec)?;
    // Before reading them: a change meanwhile is noticed the next time.
    let stamp = stamp(&spec.program, &libraries, closed_root.as_ref())?;
    let (program_sha256, environment) = if spec.cacheable == Some(true) {
        environment(spec, closed_root.as_ref())?
    } else {
        Default::default()
    };
    Ok(Surroundings {
        program_sha256,
        environment,
        closed_root: closed_root.map(Arc::new),
        libraries,
        stamp,
    })
}

/// The closed root of a type that asks for it, made now.
pub fn closed_root(spec: &JobTypeSpec) -> Result<Option<ClosedRoot>> {
    if spec.closed_root != Some(true) {
        return Ok(None);
    }
    if !crate::closed_root::elf(&spec.program)? {
        bail!(fusion_i18n::t!(
            "{} is a script: put its interpreter as the program and the script in fixed_args",
            "{} es un script: pon su intérprete como programa y el script en fixed_args",
            spec.program.display()
        ));
    }
    ClosedRoot::new(&spec.program, &libraries(&spec.program)?, &spec.read_only).map(Some)
}

fn stamp(program: &Path, libraries: &[PathBuf], root: Option<&ClosedRoot>) -> Result<[u8; 32]> {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    // The loader's list too: a new library somewhere else changes only that.
    // Not there with musl.
    let loader = Path::new("/etc/ld.so.cache");
    let files = libraries.iter().map(PathBuf::as_path);
    for file in files
        .chain([program])
        .chain(loader.exists().then_some(loader))
    {
        let seen = fs::metadata(file).with_context(|| format!("looking at {}", file.display()))?;
        crate::closed_root::stamp(&mut hash, file, &seen);
    }
    if let Some(root) = root {
        root.stamp(&mut hash)?;
    }
    Ok(hash.finalize().into())
}

/// A field of a key: its name and value, each after its length.
fn key_field(hash: &mut sha2::Sha256, name: &str, value: &[u8]) {
    use sha2::Digest;
    for part in [name.as_bytes(), value] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
}

/// The libraries the loader resolves for a program (none if static).
pub(crate) fn libraries(program: &Path) -> Result<Vec<PathBuf>> {
    let output = std::process::Command::new("ldd")
        .arg(program)
        .env("LC_ALL", "C")
        .output()
        .context("running ldd")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // glibc says the first two; musl (Alpine) the third.
    if text.contains("not a dynamic executable")
        || text.contains("statically linked")
        || text.contains("Not a valid dynamic program")
    {
        return Ok(Vec::new());
    }
    if !output.status.success() || text.contains("not found") {
        bail!("ldd {}: {}", program.display(), text.trim());
    }
    Ok(resolved(&text))
}

/// The libraries of many files at once: programs and modules, whatever each
/// is. What the loader does not find is left out: a plugin may not need it.
pub(crate) fn libraries_of(files: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for some in files.chunks(200) {
        let output = std::process::Command::new("ldd")
            .args(some)
            .env("LC_ALL", "C")
            .output()
            .context("running ldd")?;
        found.extend(resolved(&String::from_utf8_lossy(&output.stdout)));
    }
    found.sort();
    found.dedup();
    Ok(found)
}

/// The paths in what ldd says.
fn resolved(text: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = text
        .lines()
        // Before the libraries of each file, its name and a colon.
        .filter(|line| line.starts_with(char::is_whitespace))
        .filter_map(|line| {
            let line = line.trim();
            let path = line
                .split_once("=>")
                .map_or(line, |(_, after)| after.trim());
            let path = path.split_whitespace().next()?;
            path.starts_with('/').then(|| PathBuf::from(path))
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cacheable(program: &str, fixed: &[&str]) -> JobTypeSpec {
        let mut spec = JobRegistry::defaults().types["echo"].clone();
        spec.program = PathBuf::from(program);
        spec.fixed_args = fixed.iter().map(|arg| (*arg).to_owned()).collect();
        spec.sandbox = Some(true);
        spec.files = Some(true);
        spec.cacheable = Some(true);
        spec
    }

    #[test]
    fn a_type_that_does_not_say_sandbox_is_warned_with_both_ways_out() {
        let dir = tempfile::tempdir().unwrap();
        let told = |json: &str| {
            fs::write(dir.path().join(JOB_TYPES_FILE), json).unwrap();
            let (_, reports) = JobRegistry::report(dir.path()).unwrap();
            let warned: Vec<String> = reports
                .into_iter()
                .filter(|one| {
                    let both = [r#""sandbox": true"#, r#""sandbox": false"#];
                    let warns = |text: &String| both.iter().all(|way| text.contains(way));
                    one.warnings.iter().any(warns)
                })
                .map(|one| one.name)
                .collect();
            assert_eq!(unsaid(dir.path()).unwrap().len(), warned.len());
            warned
        };
        assert_eq!(
            told(
                r#"{ "backup": { "program": "/bin/true" },
                     "aislado": { "program": "/bin/true", "sandbox": true },
                     "abierto": { "program": "/bin/true", "sandbox": false },
                     "render": { "program": "/no/blender", "adapter": "blender" } }"#
            ),
            ["backup"]
        );
        // It works as always, and the Master knows. Fusion's own types and a
        // Worker without the file have nothing to say.
        let registry = JobRegistry::load(dir.path()).unwrap();
        assert!(registry.resolve("backup", &[], 10, true).is_ok());
        let marked = |registry: &JobRegistry| {
            let types = registry.announced().into_iter();
            types
                .filter(|kind| kind.sandbox_unsaid)
                .map(|kind| kind.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(marked(&registry), ["backup"]);
        fs::remove_file(dir.path().join(JOB_TYPES_FILE)).unwrap();
        assert!(marked(&JobRegistry::load(dir.path()).unwrap()).is_empty());
        assert!(unsaid(dir.path()).unwrap().is_empty());
        // A file that is wrong is said, not taken as nothing to say.
        fs::write(dir.path().join(JOB_TYPES_FILE), "{").unwrap();
        assert!(unsaid(dir.path()).is_err());
    }

    #[test]
    fn limits_that_could_not_be_tried_stay_until_the_third_time() {
        let registry = JobRegistry::defaults();
        let mut lost = registry.lost();
        let all = Enforceable {
            memory: true,
            cpu: true,
            pids: true,
        };
        registry.limits_checked(Ok((all, Vec::new())), 0);
        // The Master is told of a change, and only of a change.
        assert!(lost.has_changed().unwrap());
        lost.mark_unchanged();
        registry.limits_checked(Ok((all, Vec::new())), 0);
        registry.limits_checked(Err("busy".into()), 1);
        registry.limits_checked(Err("busy".into()), 2);
        assert!(!lost.has_changed().unwrap());
        assert_eq!(registry.enforceable(), all);
        registry.limits_checked(Err("busy".into()), 3);
        assert_eq!(registry.enforceable(), Enforceable::default());
        assert!(lost.has_changed().unwrap() && lost.borrow().is_empty());
    }

    #[test]
    fn inner_threads_is_read_checked_and_joins_the_environment_only_when_set() {
        let registry =
            JobRegistry::from_json(r#"{"x": {"program": "/bin/sh", "inner_threads": 1}}"#).unwrap();
        assert_eq!(
            registry.resolve("x", &[], 10, true).unwrap().inner_threads,
            Some(1)
        );
        assert!(
            JobRegistry::from_json(r#"{"x": {"program": "/bin/sh", "inner_threads": 0}}"#).is_err()
        );
        let plain = environment(&cacheable("/bin/sh", &[]), None).unwrap().1;
        let mut inner = cacheable("/bin/sh", &[]);
        inner.inner_threads = Some(1);
        assert_ne!(environment(&inner, None).unwrap().1, plain);
    }

    #[test]
    fn a_cacheable_type_s_environment_covers_program_libraries_and_fixed_args() {
        let (program, plain) = environment(&cacheable("/bin/sh", &[]), None).unwrap();
        assert_eq!(program.len(), 64);
        assert_eq!(
            environment(&cacheable("/bin/sh", &[]), None).unwrap().1,
            plain
        );
        assert_ne!(
            environment(&cacheable("/bin/sh", &["-e"]), None).unwrap().1,
            plain
        );
        assert_ne!(
            environment(&cacheable("/bin/ls", &[]), None).unwrap().1,
            plain
        );
        // P4: what the loader resolves is part of it.
        assert!(!libraries(Path::new("/bin/sh")).unwrap().is_empty());
        let mut sensitive = cacheable("/bin/sh", &[]);
        sensitive.hardware_sensitive = Some(true);
        assert_ne!(environment(&sensitive, None).unwrap().1, plain);
    }

    /// Computed before sheets existed: the results a Master already keeps
    /// for a type without one must go on being found.
    #[cfg(all(target_arch = "x86_64", target_env = "gnu"))]
    #[test]
    fn the_environment_of_a_type_without_a_sheet_never_changes() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("prog");
        fs::write(&program, b"\x7fELF fusion").unwrap();
        let mut spec = cacheable(program.to_str().unwrap(), &["-x", "1"]);
        spec.inner_threads = Some(2);
        assert_eq!(
            environment(&spec, None).unwrap().1,
            "3c8cf1bbde0374d73e23afa33535f2fad021823baeaeffce6a53fea8cc707b21"
        );
    }

    /// What it shows is in its environment, which follows it while the
    /// Worker runs; without one, a type with folders is not cacheable.
    #[test]
    fn a_closed_root_s_folders_are_part_of_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        let folder = fs::canonicalize(dir.path()).unwrap();
        let data = folder.join("data");
        fs::write(&data, "1").unwrap();
        let with = |more: &str| {
            JobRegistry::from_json(&format!(
                r#"{{"x": {{"program": "/bin/sh", "sandbox": true, "files": true, {more}
                           "read_only": ["{}"]}}}}"#,
                folder.display()
            ))
        };
        assert!(with(r#""cacheable": true,"#).is_err());
        assert!(with(r#""adapter": "blender", "closed_root": true,"#).is_err());
        let mut registry = with(r#""cacheable": true, "closed_root": true,"#).unwrap();
        registry.prepare_environments();
        let now = || registry.announced().remove(0).environment;
        let first = now();
        assert_eq!(first.len(), 64);
        assert!(registry.closed_root("x").is_some());
        assert!(!registry.refresh("x").unwrap() && now() == first);
        assert_eq!(registry.other_environment("x", &first), None);
        let mut lost = registry.lost();
        lost.mark_unchanged();
        fs::write(&data, "2").unwrap();
        // The Master counted on what is gone: not run, and it is told.
        assert!(registry.other_environment("x", &first).is_some());
        assert!(lost.has_changed().unwrap() && lost.borrow().is_empty());
        let second = now();
        assert!(second.len() == 64 && second != first);
        assert_eq!(registry.other_environment("x", &second), None);
        // As before, and written again: the same environment.
        fs::write(&data, "1").unwrap();
        assert!(registry.refresh("x").unwrap() && now() == first);
        // Not there: it cannot run, however open the system is.
        fs::remove_dir_all(&folder).unwrap();
        assert!(registry.refresh("x").is_err());
        assert!(registry.other_environment("x", &first).is_some());
        let mut gone = with(r#""closed_root": true,"#).unwrap();
        gone.prepare_environments();
        assert!(gone.off.contains_key("x") && gone.announced().is_empty());
    }

    #[test]
    fn a_sheet_s_command_is_part_of_its_environment() {
        let data = tempfile::tempdir().unwrap();
        crate::types_d::tests::put(data.path(), "a", r#""cacheable": true,"#);
        crate::types_d::tests::put(
            data.path(),
            "b",
            r#""cacheable": true, "inner_threads": 1,"#,
        );
        let mut registry = JobRegistry::with_sheets(data.path());
        let e = |spec: &JobTypeSpec| environment(spec, None).unwrap().1;
        let (a, mut b) = (registry.types["a"].clone(), registry.types["b"].clone());
        // The same program and nothing else different but the sheet.
        b.inner_threads = None;
        let mut plain = a.clone();
        plain.sheet = None;
        assert!(e(&a) != e(&b) && e(&a) != e(&plain) && e(&a) == e(&a));
        // With folders that may change its results are not reused; it runs.
        let shown = &mut registry.types.get_mut("b").unwrap().read_only;
        shown.push("/opt".into());
        registry.prepare_environments();
        let types = registry.announced();
        let of = |name: &str| types.iter().find(|info| info.name == name).unwrap();
        assert!(of("a").cacheable && !of("b").cacheable);
    }

    /// T10: without `types.d/` nothing changes.
    #[test]
    fn a_worker_without_sheets_announces_what_it_always_did() {
        let data = tempfile::tempdir().unwrap();
        let json = r#"{ "x": { "program": "/bin/echo", "allow_args": true, "version": "3" } }"#;
        fs::write(data.path().join(JOB_TYPES_FILE), json).unwrap();
        let mut plain = JobRegistry::from_json(json).unwrap();
        plain.add_benchmark(std::env::current_exe().unwrap());
        let loaded = JobRegistry::load(data.path()).unwrap();
        assert_eq!(loaded.types, plain.types);
        assert_eq!(loaded.announced(), plain.announced());
        assert!(!data.path().join(crate::types_d::DIR).exists());
        // "sheet" there is one more key nobody knows.
        let json = r#"{ "x": { "program": "/bin/echo", "sheet": null } }"#;
        assert!(JobRegistry::from_json(json).unwrap().off["x"].contains("sheet"));
    }

    #[test]
    fn a_sheet_s_job_gets_the_whole_command() {
        let data = tempfile::tempdir().unwrap();
        crate::types_d::tests::put(data.path(), "copy", "");
        let registry = JobRegistry::with_sheets(data.path());
        let args = ["a.txt".to_owned(), "3".to_owned()];
        let job = registry.resolve("copy", &args, 10, true).unwrap();
        assert_eq!(job.program, Path::new("/bin/ls"));
        let wanted = [
            "-T{threads}",
            "-3",
            "/tmp/job/in/a.txt",
            "/tmp/job/out/a.txt.x",
        ];
        assert_eq!(job.args, wanted);
        assert_eq!(
            (job.required_inputs, job.outputs),
            (vec!["a.txt".to_owned()], Some(1))
        );
        assert!(job.files && job.sandbox.is_some());
        assert_eq!(registry.coded("copy", "I2".to_owned()), "F12: I2");
        assert_eq!(registry.coded("echo", "I2".to_owned()), "I2");
    }

    #[test]
    fn a_type_says_which_sheet_it_comes_from() {
        let data = tempfile::tempdir().unwrap();
        crate::types_d::tests::put(data.path(), "copy", "");
        let announced = JobRegistry::with_sheets(data.path()).announced();
        let sheet = |name: &str| {
            &announced
                .iter()
                .find(|info| info.name == name)
                .unwrap()
                .sheet
        };
        assert_eq!(sheet("copy").len(), 64);
        assert_eq!(sheet("echo"), "");
    }

    /// T11: demanded and not applied, it is not even offered.
    #[tokio::test]
    async fn a_sheet_s_demanded_limit_is_never_skipped() {
        let data = tempfile::tempdir().unwrap();
        let demands = r#""requires_limits": ["cpu", "memory", "processes"],"#;
        crate::types_d::tests::put(data.path(), "strict", demands);
        crate::types_d::tests::put(data.path(), "easy", "");
        let registry = JobRegistry::with_sheets(data.path());
        let offers = |name: &str| registry.announced().iter().any(|info| info.name == name);
        let all = Enforceable {
            memory: true,
            cpu: true,
            pids: true,
        };
        for (applied, missing) in [
            (Enforceable::default(), "CPU, memory, processes"),
            (Enforceable { cpu: false, ..all }, "CPU"),
            (
                Enforceable {
                    memory: false,
                    ..all
                },
                "memory",
            ),
            (Enforceable { pids: false, ..all }, "processes"),
        ] {
            registry.limits_checked(Ok((applied, Vec::new())), 1);
            let why = registry.missing_limit("strict").expect("refused");
            assert!(
                why.starts_with("F15: ") && why.contains(&format!(": {missing} (")),
                "{why}"
            );
            assert!(!offers("strict") && offers("easy"));
        }
        registry.limits_checked(Ok((all, Vec::new())), 1);
        assert!(registry.missing_limit("strict").is_none() && offers("strict"));
        assert!(registry.missing_limit("echo").is_none());
    }

    #[test]
    fn a_script_or_a_type_outside_the_sandbox_is_never_cacheable() {
        // P5: a script's result also depends on its interpreter.
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("run.sh");
        fs::write(&script, "#!/bin/sh\necho hi\n").unwrap();
        let error = environment(&cacheable(script.to_str().unwrap(), &[]), None).unwrap_err();
        assert!(format!("{error:#}").contains("not an ELF"));
        for json in [
            r#"{"x": {"program": "/bin/sh", "files": true, "cacheable": true}}"#,
            r#"{"x": {"program": "/bin/sh", "sandbox": true, "cacheable": true}}"#,
            r#"{"x": {"program": "/bin/sh", "hardware_sensitive": true}}"#,
            r#"{"x": {"program": "/bin/sh", "predict": true}}"#,
            r#"{"x": {"program": "/bin/sh", "comparator": "png-pixels-1"}}"#,
            r#"{"x": {"program": "/bin/sh", "comparator": "png-pixels-2"}}"#,
        ] {
            assert!(JobRegistry::from_json(json).is_err(), "{json}");
        }
        let mut registry = JobRegistry::from_json(
            r#"{"x": {"program": "/bin/sh", "sandbox": true, "files": true, "cacheable": true,
                      "comparator": "png-pixels-1"},
                "y": {"program": "/bin/sh", "sandbox": true, "files": true},
                "z": {"program": "/bin/sh", "sandbox": true, "files": true, "cacheable": true,
                      "predict": true, "comparator": "png-pixels-2"}}"#,
        )
        .unwrap();
        registry.prepare_environments();
        let announced = registry.announced();
        assert!(announced[0].cacheable && announced[0].environment.len() == 64);
        assert!(!announced[1].cacheable && announced[1].environment.is_empty());
        assert_eq!(announced[0].comparator, "png-pixels-1");
        assert_eq!(announced[1].comparator, "");
        assert_eq!(announced[2].comparator, "png-pixels-2");
        assert!(!announced[0].predict && announced[2].predict);
        // It is about when it runs, not what it gives: the same results.
        assert_eq!(announced[0].environment, announced[2].environment);
    }

    #[test]
    fn the_report_says_which_types_are_off_and_which_are_risky() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(
            dir.path().join(JOB_TYPES_FILE),
            r#"{
                "fine": { "program": "/bin/echo", "allow_args": true, "max_timeout_secs": 60 },
                "missing": { "program": "/no/such/program" },
                "open-shell": { "program": "/bin/sh", "allow_args": true },
                "fixed-shell": { "program": "/bin/sh", "fixed_args": ["-c", "echo $1", "x"], "allow_args": true, "sandbox": false },
                "dash-c": { "program": "/bin/sh", "fixed_args": ["-c"], "allow_args": true }
            }"#,
        )
        .expect("job types");
        let (file, reports) = JobRegistry::report(dir.path()).expect("report");
        assert!(file.is_some());
        let find = |name: &str| {
            reports
                .iter()
                .find(|report| report.name == name)
                .expect(name)
        };
        assert!(find("fine").problems.is_empty());
        assert!(find("fine").notes.contains(&"at most 60 s".to_owned()));
        assert!(find("missing").problems[0].contains("does not exist"));
        assert!(find("open-shell").warnings[0].contains("any command"));
        assert!(find("fixed-shell").warnings.is_empty());
        assert!(find("dash-c").warnings[0].contains("any command"));
        assert!(print_report(dir.path()).is_err(), "a type is off");
        // A broken file says where.
        fs::write(
            dir.path().join(JOB_TYPES_FILE),
            "{ \"x\": { \"program\": } }",
        )
        .expect("write");
        let error = format!("{:#}", JobRegistry::report(dir.path()).expect_err("broken"));
        assert!(error.contains("line 1"), "{error}");
        // No file: the defaults, all ready.
        fs::remove_file(dir.path().join(JOB_TYPES_FILE)).expect("remove");
        assert!(print_report(dir.path()).is_ok());
        // The Blender ticked in the panel is listed, ready or off, as the Worker would have it.
        fs::write(dir.path().join(crate::helps::HELPS_FILE), "blender\n").expect("tick");
        let (_, reports) = JobRegistry::report(dir.path()).expect("report");
        let name = fusion_build::blender::RENDER_TYPE;
        assert!(
            reports.iter().any(|report| report.name == name),
            "{reports:?}"
        );
        let said = |reports: &[TypeReport]| {
            let mut warnings = reports.iter().flat_map(|report| &report.warnings);
            warnings.any(|warning| warning.contains("job-types.json"))
        };
        assert!(!said(&reports), "{reports:?}");
        // With a blender-render of its own in job-types.json the box changes
        // nothing: said, so its owner does not expect results kept.
        fs::write(
            dir.path().join(JOB_TYPES_FILE),
            format!(r#"{{ "{name}": {{ "program": "/bin/echo", "adapter": "blender" }} }}"#),
        )
        .expect("job types");
        let (_, reports) = JobRegistry::report(dir.path()).expect("report");
        let own = reports
            .iter()
            .find(|report| report.name == name)
            .expect(name);
        assert!(
            own.warnings
                .iter()
                .any(|warning| warning.contains("job-types.json")),
            "{own:?}"
        );
        fs::remove_file(dir.path().join(crate::helps::HELPS_FILE)).expect("untick");
        let (_, reports) = JobRegistry::report(dir.path()).expect("report");
        assert!(!said(&reports), "{reports:?}");
    }

    /// A1: Blender does not read OMP_NUM_THREADS; its adapter is told by
    /// argument.
    #[test]
    fn the_blender_adapter_takes_its_threads_by_argument() -> Result<()> {
        let mut registry = JobRegistry::from_json(
            r#"{ "render": { "program": "/bin/echo", "adapter": "blender" } }"#,
        )?;
        registry.bwrap = Some(PathBuf::from("/usr/bin/bwrap"));
        let args = ["scene.blend".into(), "1".into(), "2".into()];
        let resolved = registry.resolve("render", &args, 10, false)?;
        assert_eq!(resolved.threads_arg, Some("--threads"));
        Ok(())
    }

    #[test]
    fn unknown_types_are_rejected() {
        let registry = JobRegistry::defaults();
        let error = registry
            .resolve("bash", &["-c".into(), "rm -rf ~".into()], 10, false)
            .expect_err("unregistered types must be rejected");
        assert!(error.to_string().contains("not allowed"));
    }

    #[test]
    fn fixed_arguments_come_first_and_args_can_be_forbidden() -> Result<()> {
        let registry = JobRegistry::from_json(
            r#"{
                "greet": { "program": "/bin/echo", "fixed_args": ["hello"], "allow_args": true },
                "fixed": { "program": "/bin/echo", "max_timeout_secs": 5 }
            }"#,
        )?;
        let resolved = registry.resolve("greet", &["world".into()], 10, false)?;
        assert_eq!(resolved.args, vec!["hello", "world"]);
        assert_eq!(resolved.threads_arg, None);
        assert!(registry.resolve("fixed", &["x".into()], 1, false).is_err());
        // Too long: the refusal says which timeout would do.
        let refusal = registry
            .resolve("fixed", &[], 6, false)
            .expect_err("too long");
        assert!(
            refusal.to_string().contains("--timeout 5 or less"),
            "{refusal}"
        );
        assert!(registry.resolve("fixed", &[], 5, false).is_ok());
        // Without --timeout the default fits in the type's maximum.
        assert_eq!(registry.resolve("fixed", &[], 3600, true)?.timeout_secs, 5);
        assert_eq!(
            registry
                .resolve("greet", &["x".into()], 3600, true)?
                .timeout_secs,
            3600
        );
        Ok(())
    }

    /// Phase 7.0: an open sandbox turns its type off at once; one that could
    /// not be looked at, only after a few in a row; one in a private
    /// network, the networks and not the type.
    #[tokio::test(start_paused = true)]
    async fn only_what_really_fails_goes_off_while_running() -> Result<()> {
        let registry = JobRegistry::from_json(
            r#"{ "open": { "program": "/bin/true" }, "slow": { "program": "/bin/true" } }"#,
        )?;
        let on = |name| {
            assert_eq!(
                registry.announced().iter().any(|info| info.name == name),
                registry.resolve(name, &[], 5, false).is_ok()
            );
            registry.resolve(name, &[], 5, false).is_ok()
        };
        let told = registry.lost();
        let bad = Err("why".to_owned());
        for _ in 0..3 {
            registry.checked(Some("slow"), false, &bad);
            registry.checked(Some("slow"), false, &bad);
            assert!(on("slow"));
            registry.checked(Some("slow"), true, &Ok(()));
        }
        assert!(!told.has_changed()?);
        registry.checked(None, true, &bad);
        assert!(told.borrow().contains_key(&None));
        assert!(on("open") && on("slow"));
        registry.checked(Some("open"), true, &bad);
        assert!(!on("open") && on("slow"));
        for _ in 0..3 {
            registry.checked(Some("slow"), false, &bad);
        }
        assert!(!on("slow") && registry.off_now("slow").is_some());
        // Not for ever: a disk comes back. The open one stays off.
        tokio::time::sleep(UNCHECKED_OFF + std::time::Duration::from_secs(1)).await;
        assert!(on("slow") && !on("open"));
        registry.checked(Some("slow"), false, &bad);
        assert!(!on("slow"));
        // Found open meanwhile: that stays.
        registry.checked(Some("slow"), true, &Err("open".to_owned()));
        for _ in 0..3 {
            registry.checked(Some("slow"), false, &bad);
        }
        tokio::time::sleep(UNCHECKED_OFF * 2).await;
        assert!(!on("slow"));
        Ok(())
    }

    #[test]
    fn a_declared_version_travels_with_the_job() -> Result<()> {
        let registry = JobRegistry::from_json(
            r#"{
                "primes": { "program": "/bin/echo", "allow_args": true, "version": "2.1" },
                "plain": { "program": "/bin/echo" }
            }"#,
        )?;
        assert_eq!(
            registry
                .resolve("primes", &[], 5, false)?
                .version
                .as_deref(),
            Some("2.1")
        );
        assert_eq!(registry.resolve("plain", &[], 5, false)?.version, None);
        for bad in ["\"\"", "\"a\\nb\"", &format!("\"{}\"", "v".repeat(129))] {
            let json = format!(r#"{{ "x": {{ "program": "/bin/echo", "version": {bad} }} }}"#);
            assert!(JobRegistry::from_json(&json).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn relative_programs_and_bad_names_are_invalid() {
        assert!(JobRegistry::from_json(r#"{ "x": { "program": "echo" } }"#).is_err());
        assert!(JobRegistry::from_json(r#"{ "Bad Name": { "program": "/bin/echo" } }"#).is_err());
    }

    /// Block 5: a key, comparator or adapter this Fusion does not know
    /// turns that type off (never runs it without the key), not the Worker.
    #[test]
    fn what_this_fusion_does_not_know_turns_only_that_type_off() {
        let registry = JobRegistry::from_json(
            r#"{ "ok": { "program": "/bin/echo" },
                 "typo": { "program": "/bin/sh", "sandbx": true, "allow_args": true },
                 "newer": { "program": "/bin/echo", "gpu": "any", "cacheable": true },
                 "cmp": { "program": "/bin/sh", "sandbox": true, "files": true,
                          "cacheable": true, "comparator": "png-close-enough" },
                 "adapt": { "program": "/bin/sh", "adapter": "maya" } }"#,
        )
        .expect("only those types are off");
        assert_eq!(registry.names().collect::<Vec<_>>(), ["ok"]);
        assert!(
            registry.resolve("typo", &[], 10, true).is_err(),
            "never run outside the sandbox"
        );
        assert!(registry.off["typo"].contains("`sandbx`"));
        assert!(registry.off["newer"].contains("`gpu`"));
        assert!(registry.off["cmp"].contains("png-close-enough"));
        assert!(registry.off["adapt"].contains("maya"));
        assert!(registry.announced().iter().all(|info| info.name != "typo"));
        // A wrong value of a known key, or a bad name, still stops it.
        assert!(
            JobRegistry::from_json(r#"{ "x": { "program": "/bin/echo", "files": 3 } }"#).is_err()
        );
        assert!(
            JobRegistry::from_json(r#"{ "Bad Name": { "program": "/bin/echo", "x": 1 } }"#)
                .is_err()
        );
        // `fusion worker types` shows them and says they would not work.
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(
            dir.path().join(JOB_TYPES_FILE),
            r#"{ "ok": { "program": "/bin/echo" }, "typo": { "program": "/bin/echo", "sandbx": true } }"#,
        )
        .unwrap();
        let (_, reports) = JobRegistry::report(dir.path()).expect("report");
        let typo = reports
            .iter()
            .find(|report| report.name == "typo")
            .expect("listed");
        assert!(typo.problems[0].contains("`sandbx`"));
        assert!(print_report(dir.path()).is_err());
        let loaded = JobRegistry::load(dir.path()).expect("the Worker starts");
        assert!(loaded.names().all(|name| name != "typo"));
    }

    #[test]
    fn read_only_takes_absolute_folders_and_needs_the_sandbox() {
        let with = |extra: &str| {
            JobRegistry::from_json(&format!(
                r#"{{ "x": {{ "program": "/bin/echo", {extra} }} }}"#
            ))
        };
        assert!(with(r#""sandbox": true, "read_only": ["/opt/venv"]"#).is_ok());
        assert!(with(r#""sandbox": true, "read_only": ["venv"]"#).is_err());
        assert!(with(r#""sandbox": true, "read_only": ["/"]"#).is_err());
        assert!(with(r#""read_only": ["/opt/venv"]"#).is_err());
    }

    #[test]
    fn every_worker_has_the_benchmark_unless_it_names_that_type_itself() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = JobRegistry::load(dir.path()).expect("defaults");
        let test = registry
            .resolve("benchmark", &[], 60, false)
            .expect("benchmark");
        assert_eq!(test.args, [crate::benchmark::BENCHMARK_ARG]);
        // The Master may not add arguments to it.
        assert!(
            registry
                .resolve("benchmark", &["x".into()], 60, false)
                .is_err()
        );
        std::fs::write(
            dir.path().join(JOB_TYPES_FILE),
            r#"{ "benchmark": { "program": "/bin/true" } }"#,
        )
        .expect("file");
        let own = JobRegistry::load(dir.path()).expect("own");
        assert_eq!(
            own.resolve("benchmark", &[], 60, false)
                .expect("own")
                .program,
            PathBuf::from("/bin/true")
        );
    }
}
