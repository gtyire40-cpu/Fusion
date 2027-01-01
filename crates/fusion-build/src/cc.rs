//! `fusion cc <compiler> <arguments>`: one compiler invocation, through the
//! cache when it is an ordinary compilation (design sections 3.1–3.3).
//!
//! Rules: any problem of Fusion's own before the compiler runs falls back to
//! running the compiler untouched (never break a build), and a cached result
//! is only used when its key matches exactly (never a wrong result).

use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{IsTerminal, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    time::Instant,
};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::{
    AHEAD_COLOR_ENV, LOG_ENV,
    cache::{self, Cache, Entry},
    compiler, direct, history,
    invocation::{self, Compilation, Language, Passthrough},
    remote, toolchain,
};

/// Version of the key format: changing what goes into the key changes it.
const KEY_VERSION: &str = "fusion-cc-key-1";
/// Key format of distributed builds: the unit is compiled from its
/// directives-only preprocessed form, wherever it compiles, and with -g that
/// object differs from a direct compilation (GCC records the option). The
/// key takes the SHA-256 of that code (see [`distributed_key`]): a Worker
/// that preprocessed a tree (part 4g) sends only that.
const KEY_VERSION_DISTRIBUTED: &str = "fusion-cc-key-2-directives-only-sha256";

/// One unit of a distributed build, for the [`Placer`].
pub struct PlaceRequest<'a> {
    pub compiler: &'a Path,
    pub identity: &'a str,
    /// Stable name across builds: directory, source and options.
    pub unit_key: String,
    /// The options that travel ([`remote::remote_args`]).
    pub args: Vec<String>,
    pub cxx: bool,
    /// Preprocessed with `-fdirectives-only`; with `tree`, a file tree.
    pub source: &'a [u8],
    /// The source file as the build named it, for messages.
    pub name: &'a str,
    /// Part 4g: `source` is a [`crate::tree::Tree`], to preprocess with
    /// these arguments on a Worker that takes trees.
    pub tree: Option<Vec<String>>,
    /// Part 5e.3: asked before preprocessing (`source` is empty): the
    /// answer is [`Placement::Here`] or [`Placement::Send`].
    pub ask_first: bool,
}

/// What a Worker found preprocessing a tree (part 4g).
#[derive(Debug, Default)]
pub struct TreeReply {
    /// Not empty: it could not; nothing was compiled.
    pub unusable: String,
    /// SHA-256 of the code it compiled.
    pub code_sha256: Vec<u8>,
    /// The files in the code's line markers.
    pub files: Vec<String>,
    /// The dependency file, if the command asked for one.
    pub depfile: Vec<u8>,
}

/// Where a unit compiled, according to the [`Placer`].
pub enum Placement {
    /// On another node: the compiler's verdict, object and messages.
    Compiled {
        node: String,
        exit_code: i32,
        object: Vec<u8>,
        diagnostics: Vec<u8>,
        /// How long the compiler ran there (the rest of the wait is the
        /// transfer and the queue).
        run_millis: u64,
        /// From the Master's cache: compiled before, for any node.
        shared: bool,
        /// Sent as a tree: what its preprocessing found.
        tree: Option<TreeReply>,
        /// To tell the Master if the sample check gets another object.
        report: Option<Box<dyn Report>>,
    },
    /// Here: compile it and report how it went to `turn`.
    Here {
        reason: String,
        turn: Box<dyn LocalTurn>,
        /// No other machine can take units of this build: said once in
        /// the build's summary.
        alone: bool,
    },
    /// Part 5e.3: on a Worker; send it the unit's code.
    Send(Box<dyn PendingUnit>),
}

/// A unit asked about before preprocessing that goes to a Worker.
pub trait PendingUnit {
    /// Sends the unit, now with its code; the answer as for a unit sent
    /// at once.
    fn send(self: Box<Self>, request: PlaceRequest<'_>) -> Result<Placement>;
}

/// The call a unit compiled elsewhere came back on.
pub trait Report {
    /// The object compiled here differs from the one that came back.
    fn mismatch(self: Box<Self>);
}

/// A unit the placer asked this machine to compile.
pub trait LocalTurn {
    /// Reports the local compilation: compiler time and success.
    fn done(self: Box<Self>, run_millis: u64, ok: bool);
}

/// Decides where the units of a distributed build compile (the Master).
pub trait Placer {
    /// `Err`: the placer is not available; the unit compiles here.
    fn place(&self, request: PlaceRequest<'_>) -> Result<Placement>;
    /// Part 5e.3: whether to ask before preprocessing.
    fn asks_first(&self) -> bool {
        false
    }
}
/// Environment variables that change the compiler's messages, or which
/// programs GCC runs (and so the object it produces).
pub(crate) const MESSAGE_ENV: &[&str] = &[
    "LANG",
    "LC_ALL",
    "LC_MESSAGES",
    "GCC_EXEC_PREFIX",
    "COMPILER_PATH",
];
const COLOR_OPTION: &str = "-fdiagnostics-color=always";

fn debug(message: impl FnOnce() -> String) {
    if std::env::var_os("FUSION_DEBUG").is_some_and(|value| !value.is_empty() && value != "0") {
        eprintln!("fusion: {}", message());
    }
}

/// The log of `fusion build`, or the one of an editor's terminals.
fn log_path() -> Option<std::path::PathBuf> {
    std::env::var_os(LOG_ENV)
        .map(Into::into)
        .or_else(crate::terminals::log_file)
}

/// Appends one line to the build log of `fusion build`, if there is one.
/// One `write` per line: concurrent compilers do not mix their lines.
fn log(line: &str) {
    let Some(path) = log_path() else {
        return;
    };
    if let Ok(mut file) = fs::OpenOptions::new().append(true).open(path) {
        let _ = file.write_all(format!("{line}\n").as_bytes());
    }
}

/// Runs one compiler invocation. `args` starts with the compiler. Returns
/// the exit code to use (unless the process is replaced by the compiler).
pub fn run(args: Vec<OsString>) -> i32 {
    run_with(args, None)
}

/// [`run`], with a placer for distributed builds (`fusion build` with a
/// Master on this machine).
pub fn run_with(mut args: Vec<OsString>, placer: Option<&dyn Placer>) -> i32 {
    // `fusion cc fusion cc gcc …` (a launcher on top of the masquerade).
    while args.len() >= 2 && args[1] == "cc" && compiler::resolve(&args[0]).is_err() {
        args.drain(..2);
    }
    let Some(name) = args.first().cloned() else {
        eprintln!(
            "{}",
            fusion_i18n::t!(
                "usage: fusion cc <compiler> [arguments...]",
                "uso: fusion cc <compilador> [argumentos...]"
            )
        );
        return 2;
    };
    let compiler = match compiler::resolve(&name) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("fusion: {error:#}");
            return 127;
        }
    };
    let rest = args[1..].to_vec();
    if std::env::var_os("FUSION_DISABLE").is_some_and(|value| !value.is_empty() && value != "0") {
        return exec(&compiler, &rest);
    }
    // ccache, distcc… named as the compiler (CC="ccache gcc", or a path to
    // one of their links): not a compiler, so its identity would not change
    // with the real compiler. Run it as it is; it calls the compiler by
    // name, which comes back through Fusion with the real one.
    if compiler::is_wrapper(&compiler) {
        log("passthrough\tcompiler wrapper");
        return exec(&compiler, &rest);
    }
    let unit = match invocation::classify(&rest) {
        Ok(unit) => unit,
        Err(reason) => {
            let reason = describe(&reason);
            debug(|| format!("running the compiler untouched: {reason}"));
            log(&format!("passthrough\t{reason}"));
            return exec(&compiler, &rest);
        }
    };
    // Some units always compile here (-g3…).
    let distributed = placer.filter(|_| remote::local_only_reason(&unit).is_none());
    let result = match distributed {
        Some(placer) => compile_distributed(&name, &compiler, &unit, placer),
        None => compile(&name, &compiler, &unit),
    };
    match result {
        Ok(code) => code,
        Err(error) => {
            // Nothing has run yet: the compiler, untouched, does the job.
            debug(|| format!("cache not used: {error:#}"));
            log(&format!("fallback\t{error:#}"));
            exec(&compiler, &rest)
        }
    }
}

fn describe(reason: &Passthrough) -> String {
    match reason {
        Passthrough::NotCompiling => fusion_i18n::t!(
            "not a compilation to an object file",
            "no es una compilación a un archivo objeto"
        ),
        Passthrough::Unsupported(option) => format!("option {option}"),
        Passthrough::Sources(detail) => detail.clone(),
        Passthrough::NotUtf8 => {
            fusion_i18n::t!("arguments are not UTF-8", "los argumentos no son UTF-8")
        }
    }
}

/// Replaces this process with the compiler; returns only if that fails.
fn exec(compiler: &Path, args: &[OsString]) -> i32 {
    let error = Command::new(compiler).args(args).exec();
    eprintln!(
        "{}",
        fusion_i18n::t!(
            "fusion: could not run {}: {error}",
            "fusion: no se pudo ejecutar {}: {error}",
            compiler.display()
        )
    );
    127
}

/// The cache path. An `Err` means nothing has run and the caller must run
/// the compiler itself; once the compiler has run, its exit code is
/// returned whatever happens to the cache.
fn compile(name: &OsStr, compiler: &Path, unit: &Compilation) -> Result<i32> {
    let mut timing = Timing::start();
    let cache = Cache::open(Cache::default_root()?);
    let identity = compiler::identity(&cache, compiler)?;
    let color = stderr_is_terminal() && !unit.sets_color();
    let source = &unit.args[unit.source_index];
    let cwd = std::env::current_dir().with_context(|| {
        fusion_i18n::t!(
            "reading the working directory",
            "leyendo la carpeta de trabajo"
        )
    })?;
    let direct_key = direct::key("local", &identity, name, unit, color, &cwd, MESSAGE_ENV);
    if let Some(entry) = direct_hit(&cache, direct_key.as_deref(), name, unit)? {
        timing.preprocessed();
        timing.looked_up();
        timing.log("hit");
        return serve(unit, &entry, source);
    }
    // A unit compiled ahead is there for the build's own call, which finds
    // it only under the key of its preprocessed code (its arguments, and so
    // its direct key, are not the build's).
    let ahead = std::env::var_os(crate::AHEAD_COLOR_ENV).is_some();
    if let (Some(direct_key), false) = (&direct_key, ahead) {
        let depend = compile_depend(
            name,
            compiler,
            unit,
            &cache,
            &identity,
            direct_key,
            color,
            &cwd,
            &mut timing,
            false,
            &mut None,
        )?;
        if let Some(code) = depend {
            return Ok(code);
        }
    }

    let preprocess_started = std::time::SystemTime::now();
    let preprocessed = Command::new(compiler)
        .args(unit.preprocess_args())
        .stdin(Stdio::null())
        .output()
        .with_context(|| {
            fusion_i18n::t!("running the preprocessor", "ejecutando el preprocesador")
        })?;
    if !preprocessed.status.success() {
        // The compiler, run normally, reports the error as the build expects.
        bail!(fusion_i18n::t!(
            "the preprocessor failed for {source}",
            "el preprocesador falló con {source}"
        ));
    }
    let key = key(name, &identity, unit, color, &preprocessed.stdout)?;
    let preprocessed = preprocessed.stdout;
    if let Some(direct_key) = &direct_key {
        direct::remember(
            cache.root(),
            direct_key,
            &key,
            &direct::Preprocessed {
                code: &preprocessed,
                started: preprocess_started,
                macros_kept: false,
            },
            unit,
            &cwd,
            compiler,
            &identity,
        );
    }
    timing.preprocessed();
    let (hit, _compiling) = lookup(&cache, &key);
    timing.looked_up();
    if let Some(entry) = hit {
        record(name, unit, &preprocessed, None);
        timing.log("hit");
        return serve(unit, &entry, source);
    }

    // Miss: the original command, exactly as the build wrote it, so the
    // object is the one the build would get without Fusion.
    let started = Instant::now();
    let mut command = Command::new(compiler);
    command.args(&unit.args).stdin(Stdio::inherit());
    if color {
        command.arg(COLOR_OPTION);
    }
    let output = command
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .output();
    let output = match output {
        Ok(output) => output,
        Err(error) => bail!(fusion_i18n::t!(
            "running the compiler: {error}",
            "ejecutando el compilador: {error}"
        )),
    };
    let millis = started.elapsed().as_millis();
    let _ = std::io::stderr().write_all(&output.stderr);
    let code = output.status.code().unwrap_or(1);
    if output.status.success() {
        match fs::read(&unit.output) {
            Ok(object) => {
                let entry = Entry {
                    stderr: output.stderr,
                    object,
                };
                if let Err(error) = cache.put(&key, &entry) {
                    debug(|| format!("could not store the result: {error:#}"));
                }
            }
            Err(error) => debug(|| format!("could not read {}: {error}", unit.output.display())),
        }
        log(&format!("miss\t{millis}\t{source}"));
        record(name, unit, &preprocessed, Some(started));
        timing.compile = millis as u64;
        timing.log("local");
    } else {
        log(&format!("error\t{source}"));
    }
    Ok(code)
}

/// Depend mode (see [`direct::from_depfile`]): a unit never compiled here
/// is compiled straight away, without preprocessing it first, and its
/// dependency file says what it was made from. Preprocessing every unit
/// costs a slow machine half as much again as the build itself, and on a
/// miss the key it gives is only used to store the result. `Ok(None)`:
/// the unit's dependency options do not allow it; nothing has run.
#[allow(clippy::too_many_arguments)]
fn compile_depend(
    name: &OsStr,
    compiler: &Path,
    unit: &Compilation,
    cache: &Cache,
    identity: &str,
    direct_key: &str,
    color: bool,
    cwd: &Path,
    timing: &mut Timing,
    distributed: bool,
    turn: &mut Option<Box<dyn LocalTurn>>,
) -> Result<Option<i32>> {
    // Compiled here before, and something changed since: preprocessing
    // may still find it (an edit undone, a unit compiled ahead moments
    // after its header changed, too recently for a manifest).
    if direct::known(cache.root(), direct_key) {
        return Ok(None);
    }
    let scratch = cache.root().join("tmp");
    let own_depfile = scratch.join(format!("{}.d", std::process::id()));
    let Some((args, depfile, only_own_headers)) = depend_command(unit, &own_depfile) else {
        return Ok(None);
    };
    if depfile == own_depfile {
        Cache::create_private_dir(&scratch).with_context(|| {
            fusion_i18n::t!(
                "creating the cache's tmp directory",
                "creando la carpeta tmp de la caché"
            )
        })?;
    }
    let source = &unit.args[unit.source_index];
    // Held while it compiles: a unit compiled ahead is waited for, not
    // compiled twice.
    let _lock = cache
        .compiling(direct_key)
        .map_err(|error| debug(|| format!("compiling without a lock: {error:#}")))
        .ok();
    if let Some(entry) = direct_hit(cache, Some(direct_key), name, unit)? {
        timing.preprocessed();
        timing.looked_up();
        timing.log("hit");
        return serve(unit, &entry, source).map(Some);
    }
    timing.preprocessed();
    timing.looked_up();

    let started_at = std::time::SystemTime::now();
    let started = Instant::now();
    let mut command = Command::new(compiler);
    command.args(&args).stdin(Stdio::inherit());
    if color {
        command.arg(COLOR_OPTION);
    }
    let output = command
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .output();
    let output = match output {
        Ok(output) => output,
        Err(error) => bail!(fusion_i18n::t!(
            "running the compiler: {error}",
            "ejecutando el compilador: {error}"
        )),
    };
    let millis = started.elapsed().as_millis();
    // Part 5e.3: the turn goes back before the bookkeeping below (some
    // 11 ms a unit), so the next unit compiles meanwhile.
    if let Some(turn) = turn.take() {
        turn.done(millis as u64, output.status.success());
    }
    let _ = std::io::stderr().write_all(&output.stderr);
    let code = output.status.code().unwrap_or(1);
    let dependencies = fs::read(&depfile).ok();
    if depfile == own_depfile {
        let _ = fs::remove_file(&own_depfile);
    }
    if only_own_headers {
        // The build asked for -MMD: its file as the compiler writes it,
        // rebuilt from the full list or, failing that, by the preprocessor.
        let rewritten = dependencies.as_deref().and_then(|full| {
            direct::without_system_headers(cache.root(), compiler, identity, unit, full)
        });
        let written = rewritten
            .is_some_and(|content| cache::write_atomically(&depfile, &content, None).is_ok());
        if !written {
            let _ = Command::new(compiler)
                .args(unit.preprocess_args())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    if !output.status.success() {
        log(&format!("error\t{source}"));
        return Ok(Some(code));
    }
    let manifest = dependencies.as_deref().and_then(|content| {
        direct::from_depfile(
            cache.root(),
            direct_key,
            content,
            started_at,
            unit,
            cwd,
            compiler,
            identity,
        )
    });
    match (&manifest, fs::read(&unit.output)) {
        (Some(manifest), Ok(object)) => {
            let entry = Entry {
                stderr: output.stderr,
                object,
            };
            match cache.put(&manifest.result, &entry) {
                Ok(()) => {
                    direct::store(cache.root(), direct_key, manifest);
                }
                Err(error) => debug(|| format!("could not store the result: {error:#}")),
            }
        }
        (None, Ok(object)) => {
            direct::mark_known(cache.root(), direct_key);
            let entry = Entry {
                stderr: output.stderr,
                object,
            };
            let names = dependencies
                .as_deref()
                .and_then(direct::depfile_prerequisites)
                .unwrap_or_default();
            store_preprocessed(
                name,
                compiler,
                unit,
                cache,
                identity,
                color,
                &entry,
                &names,
                started_at,
                distributed,
            );
        }
        (_, Err(error)) => {
            debug(|| format!("could not read {}: {error}", unit.output.display()));
        }
    }
    log(&format!("miss\t{millis}\t{source}"));
    let deps = dependencies
        .as_deref()
        .and_then(direct::depfile_prerequisites)
        .unwrap_or_default()
        .iter()
        .map(|name| history::normalize(&cwd.join(name)))
        .collect();
    record_deps(name, unit, cwd.to_path_buf(), deps, Some(started));
    timing.compile = millis as u64;
    timing.log("local");
    Ok(Some(code))
}

/// Depend mode without a manifest (a file changed too recently): the
/// result is stored under the key of the unit's preprocessed code, as
/// without depend mode, if none of its files (`names`) changed since its
/// compilation started, so the key is that of the code it compiled. With
/// `distributed` (asked first in a distributed build, part 5e.3), under the
/// key the distributed path looks for: that of its `-fdirectives-only` form.
#[allow(clippy::too_many_arguments)]
fn store_preprocessed(
    name: &OsStr,
    compiler: &Path,
    unit: &Compilation,
    cache: &Cache,
    identity: &str,
    color: bool,
    entry: &Entry,
    names: &[String],
    started: std::time::SystemTime,
    distributed: bool,
) {
    let Ok(cwd) = std::env::current_dir() else {
        return;
    };
    let preprocess_args = if distributed {
        remote::preprocess_args(unit)
    } else {
        unit.preprocess_args()
    };
    let preprocessed = Command::new(compiler)
        .args(preprocess_args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(preprocessed) = preprocessed else {
        return;
    };
    if !preprocessed.status.success()
        || names.is_empty()
        || !direct::unchanged_since(names, &cwd, started)
    {
        return;
    }
    let key = if distributed {
        distributed_key(
            name,
            identity,
            unit,
            color,
            compiler::sha256(&preprocessed.stdout).as_ref(),
        )
    } else {
        key(name, identity, unit, color, &preprocessed.stdout)
    };
    let Ok(key) = key else {
        return;
    };
    if let Err(error) = cache.put(&key, entry) {
        debug(|| format!("could not store the result: {error:#}"));
    }
}

/// The command of depend mode and the dependency file it writes, which
/// must list every file the unit read: the build's own when it asks for
/// one with `-MD`, `own` (added) when it asks for none. With `-MMD`,
/// which leaves the system headers out, the command says `-MD` (the
/// object is the same) and `true` asks to write the build's file without
/// them afterwards. `None` with `-MG`.
fn depend_command(
    unit: &Compilation,
    own: &Path,
) -> Option<(Vec<String>, std::path::PathBuf, bool)> {
    if unit.args.iter().any(|arg| arg == "-MG") {
        return None;
    }
    if unit.dependencies.is_some() {
        let only_own_headers = unit.args.iter().any(|arg| arg == "-MMD");
        let args = unit
            .args
            .iter()
            .map(|arg| {
                if arg == "-MMD" {
                    "-MD".to_owned()
                } else {
                    arg.clone()
                }
            })
            .collect();
        return Some((args, direct::depfile_path(unit)?, only_own_headers));
    }
    let mut args = unit.args.clone();
    args.extend(["-MD".to_owned(), "-MF".to_owned()]);
    args.push(own.to_string_lossy().into_owned());
    Some((args, own.to_path_buf(), false))
}

/// The distributed path: the unit is preprocessed with `-fdirectives-only`,
/// looked up in the cache and, on a miss, compiled where the placer says
/// (here when it is not available). Every unit of a distributed build is
/// compiled from that form, so its object does not depend on where it
/// compiled.
fn compile_distributed(
    name: &OsStr,
    compiler: &Path,
    unit: &Compilation,
    placer: &dyn Placer,
) -> Result<i32> {
    let mut timing = Timing::start();
    let cache = Cache::open(Cache::default_root()?);
    let identity = compiler::identity(&cache, compiler)?;
    if !is_gcc(&cache, compiler, &identity) {
        // Only GCC compiles on other nodes (and has -fdirectives-only).
        return compile(name, compiler, unit);
    }
    let color = stderr_is_terminal() && !unit.sets_color();
    let source = unit.args[unit.source_index].clone();
    let cwd = std::env::current_dir().with_context(|| {
        fusion_i18n::t!(
            "reading the working directory",
            "leyendo la carpeta de trabajo"
        )
    })?;
    let direct_key = direct::key(
        "distributed",
        &identity,
        name,
        unit,
        color,
        &cwd,
        MESSAGE_ENV,
    );
    if let Some(entry) = direct_hit(&cache, direct_key.as_deref(), name, unit)? {
        timing.preprocessed();
        timing.looked_up();
        timing.log("hit");
        return serve(unit, &entry, &source);
    }
    // Part 4g: a unit compiled here before, with a file changed since,
    // may go as a tree. The Master may answer that it compiles here: it
    // does, preprocessed here, with that turn.
    let mut turn_given = None;
    let trees = std::env::var_os(crate::TREES_ENV).is_some_and(|value| value == "1");
    debug(|| {
        format!(
            "{source}: trees {trees}, direct key {}",
            direct_key.is_some()
        )
    });
    // Compiled ahead: as the build will ask for it (its manifest, never its
    // outputs). Its own arguments write elsewhere and leave out the
    // dependency file, so their manifest would never serve the build.
    // shortcut: when the Master answers that it compiles here, it does
    // with its own arguments, and the build sends that unit again as a
    // tree; file it under the build's key too if that shows up often.
    let ahead_of = std::env::var(crate::AHEAD_OF_ENV)
        .ok()
        .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
        .and_then(|args| invocation::classify_str(args).ok());
    let (tree_unit, tree_key, outputs) = match &ahead_of {
        Some(build_unit) => (
            build_unit,
            direct::key(
                "distributed",
                &identity,
                name,
                build_unit,
                color,
                &cwd,
                MESSAGE_ENV,
            ),
            false,
        ),
        None => (unit, direct_key.clone(), true),
    };
    if let (true, Some(tree_key)) = (trees, &tree_key) {
        let sent = send_tree(
            name,
            compiler,
            tree_unit,
            placer,
            &cache,
            &identity,
            tree_key,
            color,
            &cwd,
            outputs,
            &mut timing,
        )?;
        match sent {
            TreeOutcome::Done(code) => return Ok(code),
            TreeOutcome::Here(turn, reason) => turn_given = Some((turn, reason)),
            TreeOutcome::NotSent => {}
        }
    }

    // Part 5e.3: asked before preprocessing. A unit this machine compiles
    // then compiles from its source, as without the Master (depend mode),
    // and is filed under the distributed direct key for the next build.
    // Only a unit never compiled here (depend mode would not take any
    // other), and never one compiled ahead: its twin in the build finds it
    // under the key of its preprocessed code.
    // shortcut: with the history kept and the cache emptied, a unit
    // compiled ahead is compiled again by the build; fine until it shows.
    let mut pending = None;
    let ahead = std::env::var_os(crate::AHEAD_COLOR_ENV).is_some();
    if let (None, Some(direct_key), true, false) =
        (&turn_given, &direct_key, placer.asks_first(), ahead)
    {
        let args = remote::remote_args(unit);
        if !direct::known(cache.root(), direct_key) && remote::check_remote_args(&args).is_ok() {
            let asked = placer.place(PlaceRequest {
                compiler,
                identity: &identity,
                unit_key: unit_key(&identity, unit)?,
                args,
                cxx: remote::is_cxx(unit),
                source: &[],
                name: &source,
                tree: None,
                ask_first: true,
            });
            timing.placed();
            match asked {
                Ok(Placement::Here {
                    reason,
                    turn,
                    alone,
                }) => {
                    if alone {
                        log(&format!("alone\t{source}"));
                    }
                    let started = Instant::now();
                    let mut turn = Some(turn);
                    let compiled = compile_depend(
                        name,
                        compiler,
                        unit,
                        &cache,
                        &identity,
                        direct_key,
                        color,
                        &cwd,
                        &mut timing,
                        true,
                        &mut turn,
                    )?;
                    match (compiled, turn) {
                        // Found in the cache: the turn is still held.
                        (Some(code), Some(turn)) => {
                            turn.done(started.elapsed().as_millis() as u64, code == 0);
                            return Ok(code);
                        }
                        (Some(code), None) => return Ok(code),
                        // Compiled here before: preprocessed below.
                        (None, Some(turn)) => turn_given = Some((turn, reason)),
                        (None, None) => unreachable!("the turn goes only with a compilation"),
                    }
                }
                Ok(Placement::Send(next)) => pending = Some(next),
                Ok(Placement::Compiled { .. }) => {
                    debug(|| format!("{source}: a result for a unit without code; asking again"))
                }
                Err(error) => debug(|| format!("{source}: asking first: {error:#}")),
            }
        }
    }

    let preprocess_started = std::time::SystemTime::now();
    let preprocessed = Command::new(compiler)
        .args(remote::preprocess_args(unit))
        .stdin(Stdio::null())
        .output()
        .with_context(|| {
            fusion_i18n::t!("running the preprocessor", "ejecutando el preprocesador")
        })?;
    if !preprocessed.status.success() {
        bail!(fusion_i18n::t!(
            "the preprocessor failed for {source}",
            "el preprocesador falló con {source}"
        ));
    }
    let code = preprocessed.stdout;
    let key = distributed_key(
        name,
        &identity,
        unit,
        color,
        compiler::sha256(&code).as_ref(),
    )?;
    if let Some(direct_key) = &direct_key {
        direct::remember(
            cache.root(),
            direct_key,
            &key,
            &direct::Preprocessed {
                code: &code,
                started: preprocess_started,
                macros_kept: true,
            },
            unit,
            &cwd,
            compiler,
            &identity,
        );
    }
    let started = Instant::now();
    timing.preprocessed();
    let (hit, _compiling) = lookup(&cache, &key);
    timing.looked_up();
    if let Some(entry) = hit {
        if let Some((turn, _)) = turn_given {
            // Nothing compiled: the Master forgets the turn (no time).
            turn.done(0, true);
        }
        record(name, unit, &code, None);
        timing.log("hit");
        return serve(unit, &entry, &source);
    }

    let args = remote::remote_args(unit);
    if let Err(reason) = remote::check_remote_args(&args) {
        // A Worker would refuse it: no point in asking.
        debug(|| format!("{source}: compiling here ({reason})"));
        return compile(name, compiler, unit);
    }
    let cxx = remote::is_cxx(unit);
    let request = PlaceRequest {
        compiler,
        identity: &identity,
        unit_key: unit_key(&identity, unit)?,
        args: args.clone(),
        cxx,
        source: &code,
        name: &source,
        tree: None,
        ask_first: false,
    };
    let placed = match (turn_given, pending) {
        (Some((turn, reason)), _) => Ok(Placement::Here {
            reason,
            turn,
            alone: false,
        }),
        (None, Some(pending)) => pending.send(request),
        (None, None) => placer.place(request),
    };
    timing.placed();
    let (turn, reason) = match placed {
        Ok(Placement::Compiled {
            node,
            exit_code,
            object,
            diagnostics,
            run_millis,
            shared,
            tree: _,
            report,
        }) => {
            timing.remote_run = run_millis;
            let _ = std::io::stderr().write_all(&diagnostics);
            if exit_code != 0 {
                // As GCC does: no old object left behind to look current.
                let _ = fs::remove_file(&unit.output);
                log(&format!("error\t{source}"));
                return Ok(exit_code);
            }
            let (object, checked) = if !node.is_empty() && comparable(&args) && sampled(&key) {
                verify(
                    &cache, compiler, &args, cxx, &code, object, &node, &source, report,
                )
            } else {
                (object, false)
            };
            cache::write_atomically(&unit.output, &object, None)
                .with_context(|| format!("writing {}", unit.output.display()))?;
            let entry = Entry {
                stderr: diagnostics,
                object,
            };
            keep(&cache, &key, &entry, &node, checked);
            // An empty node: the Master compiled a copy on this machine.
            if shared {
                log(&format!("shared\t{source}\t{node}"));
            } else if node.is_empty() {
                log(&format!("miss\t0\t{source}"));
            } else {
                log(&format!("remote\t{node}\t{source}"));
            }
            record(name, unit, &code, Some(started));
            timing.log(if shared {
                "shared"
            } else if node.is_empty() {
                "here"
            } else {
                "remote"
            });
            return Ok(0);
        }
        Ok(Placement::Here {
            reason,
            turn,
            alone,
        }) => {
            if alone {
                log(&format!("alone\t{source}"));
            }
            (Some(turn), reason)
        }
        Ok(Placement::Send(_)) => (
            None,
            fusion_i18n::t!("asked for the code twice", "pidió el código dos veces"),
        ),
        Err(error) => (None, format!("{error:#}")),
    };
    debug(|| format!("{source}: compiling here ({reason})"));

    // Here, from the same preprocessed form.
    let work = tempfile::tempdir().with_context(|| {
        fusion_i18n::t!(
            "creating a temporary directory",
            "creando una carpeta temporal"
        )
    })?;
    let work_text = work.path().to_str().with_context(|| {
        fusion_i18n::t!(
            "temporary path is not UTF-8",
            "la ruta temporal no es UTF-8"
        )
    })?;
    fs::write(work.path().join(remote::input_name(cxx)), &code)?;
    let mut command = Command::new(compiler);
    command
        .args(remote::compile_args(&args, cxx, work_text))
        .stdin(Stdio::null());
    if color {
        command.arg(COLOR_OPTION);
    }
    let started = Instant::now();
    let output = command
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .output();
    let millis = started.elapsed().as_millis() as u64;
    let output = match output {
        Ok(output) => output,
        Err(error) => {
            if let Some(turn) = turn {
                turn.done(millis, false);
            }
            bail!(fusion_i18n::t!(
                "running the compiler: {error}",
                "ejecutando el compilador: {error}"
            ));
        }
    };
    if let Some(turn) = turn {
        turn.done(millis, output.status.success());
    }
    let _ = std::io::stderr().write_all(&output.stderr);
    if !output.status.success() {
        let _ = fs::remove_file(&unit.output);
        log(&format!("error\t{source}"));
        return Ok(output.status.code().unwrap_or(1));
    }
    let object = fs::read(work.path().join(remote::OUTPUT_NAME)).with_context(|| {
        fusion_i18n::t!("reading the compiled object", "leyendo el objeto compilado")
    })?;
    cache::write_atomically(&unit.output, &object, None)
        .with_context(|| format!("writing {}", unit.output.display()))?;
    let entry = Entry {
        stderr: output.stderr,
        object,
    };
    if let Err(error) = cache.put(&key, &entry) {
        debug(|| format!("could not store the result: {error:#}"));
    }
    log(&format!("miss\t{millis}\t{source}"));
    record(name, unit, &code, Some(started));
    timing.compile = millis;
    timing.log("here");
    Ok(0)
}

/// Sample check: one in this many units compiled on another node (or taken
/// from the Master's cache) is compiled here too and the objects compared;
/// `FUSION_VERIFY` changes it (0: never, 1: every unit).
const VERIFY_ENV: &str = "FUSION_VERIFY";
const VERIFY_EVERY: u64 = 32;

/// Whether to check the unit of `key`: a different sample on each run.
fn sampled(key: &str) -> bool {
    let every = std::env::var(VERIFY_ENV)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(VERIFY_EVERY);
    if every == 0 {
        return false;
    }
    let mut hasher = Sha256::new();
    hasher.update(key);
    hasher.update(std::process::id().to_le_bytes());
    let digest = hasher.finalize();
    let mut first = [0_u8; 8];
    first.copy_from_slice(&digest[..8]);
    u64::from_le_bytes(first) % every == 0
}

/// Whether two machines give the same object with these options:
/// `-mtune=native` orders the instructions for the CPU it runs on.
fn comparable(args: &[String]) -> bool {
    !args.iter().any(|arg| arg == "-mtune=native")
}

/// Stores an object another machine sent (`node`; empty: compiled here),
/// noting who if nobody checked it. Noted after storing it: one stored
/// while the objects of `node` are being forgotten is still on the new
/// list, which the build goes through again at its end.
fn keep(cache: &Cache, key: &str, entry: &Entry, node: &str, checked: bool) {
    let stored = cache.put(key, entry).and_then(|()| {
        if checked || node.is_empty() {
            return Ok(());
        }
        cache.received(node, key)
    });
    if let Err(error) = stored {
        debug(|| format!("could not store the result: {error:#}"));
    }
}

/// Compiles `code` (preprocessed) here and compares the object with the
/// one `from` sent. Returns the object to use and whether it is known to
/// be good: this machine's if they differ, said on the error output
/// (objects are identical byte by byte between nodes, so a difference
/// means a broken or dishonest node). Before blaming anyone it compiles
/// again: where this machine does not repeat its own object (`-flto`
/// writes random names; or it is the one failing) nothing is said.
/// The Master is told through `report`: it leaves that node out.
#[allow(clippy::too_many_arguments)]
fn verify(
    cache: &Cache,
    compiler: &Path,
    args: &[String],
    cxx: bool,
    code: &[u8],
    object: Vec<u8>,
    from: &str,
    source: &str,
    report: Option<Box<dyn Report>>,
) -> (Vec<u8>, bool) {
    let compile_here = || -> Result<Vec<u8>> {
        let work = tempfile::tempdir()?;
        let text = work.path().to_str().with_context(|| {
            fusion_i18n::t!(
                "temporary path is not UTF-8",
                "la ruta temporal no es UTF-8"
            )
        })?;
        fs::write(work.path().join(remote::input_name(cxx)), code)?;
        let status = Command::new(compiler)
            .args(remote::compile_args(args, cxx, text))
            // As on a Worker: with -g, a translated GCC writes translated
            // names in the object ("<interno>" for "<built-in>").
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if !status.success() {
            bail!(fusion_i18n::t!(
                "it does not compile here",
                "no compila aquí"
            ));
        }
        Ok(fs::read(work.path().join(remote::OUTPUT_NAME))?)
    };
    match compile_here() {
        Ok(here) if here == object => {
            log(&format!("verified\t{from}\t{source}"));
            (object, true)
        }
        Ok(here) if !compile_here().is_ok_and(|again| again == here) => {
            debug(|| format!("{source}: not checked: this machine does not repeat its object"));
            (object, false)
        }
        Ok(here) => {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "fusion: {source}: the object from {from} differs from the one compiled here; using this one.",
                    "fusion: {source}: el objeto de {from} es distinto del compilado aquí; se usa este."
                )
            );
            log(&format!("mismatch\t{from}\t{source}"));
            if let Some(report) = report {
                report.mismatch();
            }
            if let Err(error) = cache.forget_received(from) {
                debug(|| format!("could not forget the objects of {from}: {error:#}"));
            }
            (here, true)
        }
        Err(error) => {
            debug(|| format!("{source}: not checked: {error:#}"));
            (object, false)
        }
    }
}

/// The files the command includes itself (`-include`, `-imacros`).
fn command_includes(unit: &Compilation) -> Vec<String> {
    let mut out = Vec::new();
    let mut args = unit.args.iter();
    while let Some(arg) = args.next() {
        for option in ["-include", "-imacros"] {
            if arg == option {
                out.extend(args.next().cloned());
            } else if let Some(value) = arg.strip_prefix(option).filter(|value| !value.is_empty()) {
                out.push(value.to_owned());
            }
        }
    }
    out
}

/// What became of a unit offered as a tree.
enum TreeOutcome {
    /// Compiled on a Worker (or failed there with the compiler's
    /// verdict): the exit code.
    Done(i32),
    /// The Master says this machine compiles it, with this turn.
    Here(Box<dyn LocalTurn>, String),
    /// Not sent, or its result not usable: preprocessed here as before.
    NotSent,
}

/// Part 4g: sends the unit as the tree of the files its manifest lists
/// (see [`crate::tree`]), if it can go as one, and files the result
/// exactly as a unit preprocessed here: under the key of the code the
/// Worker compiled, with a manifest of the files it came from in the
/// state they were read in.
#[allow(clippy::too_many_arguments)]
fn send_tree(
    name: &OsStr,
    compiler: &Path,
    unit: &Compilation,
    placer: &dyn Placer,
    cache: &Cache,
    identity: &str,
    direct_key: &str,
    color: bool,
    cwd: &Path,
    outputs: bool,
    timing: &mut Timing,
) -> Result<TreeOutcome> {
    let source = &unit.args[unit.source_index];
    let started_at = std::time::SystemTime::now();
    let not_sent = |why: String| {
        debug(|| format!("{source}: not sent as a tree: {why}"));
        Ok(TreeOutcome::NotSent)
    };
    let Some(files) = direct::files_of(cache.root(), direct_key) else {
        return not_sent("no manifest from an earlier build".to_owned());
    };
    let args = remote::remote_args(unit);
    if let Err(why) = remote::check_remote_args(&args) {
        return not_sent(why);
    }
    let Some(dirs) = direct::search_dirs(cache.root(), compiler, identity, unit, cwd) else {
        return not_sent(fusion_i18n::t!(
            "the compiler's include directories are unknown",
            "no se conocen las carpetas de cabeceras del compilador"
        ));
    };
    let Some(settled) = direct::settled_before(started_at) else {
        return not_sent(fusion_i18n::t!(
            "the clock is before 1970",
            "el reloj está antes de 1970"
        ));
    };
    let gathered = match crate::tree::gather(&files, &dirs, &command_includes(unit), cwd, settled) {
        Ok(gathered) => gathered,
        Err(why) => return not_sent(why),
    };
    let bundle = gathered.tree.encode();
    timing.preprocessed();
    let started = Instant::now();
    let placed = placer.place(PlaceRequest {
        ask_first: false,
        compiler,
        identity,
        unit_key: unit_key(identity, unit)?,
        args: args.clone(),
        cxx: remote::is_cxx(unit),
        source: &bundle,
        name: source,
        tree: Some(remote::tree_preprocess_args(unit)),
    });
    timing.placed();
    let (node, exit_code, object, diagnostics, run_millis, reply, report) = match placed {
        Ok(Placement::Here { turn, reason, .. }) => return Ok(TreeOutcome::Here(turn, reason)),
        Err(error) => return not_sent(format!("{error:#}")),
        Ok(Placement::Send(_)) => {
            return not_sent(fusion_i18n::t!(
                "asked for the code of a tree",
                "pidió el código de un árbol"
            ));
        }
        // Answered without a tree's result: never trusted.
        Ok(Placement::Compiled { tree: None, .. }) => {
            return not_sent(fusion_i18n::t!(
                "answered without what its preprocessing found",
                "respondió sin lo que encontró su preprocesado"
            ));
        }
        Ok(Placement::Compiled {
            node,
            exit_code,
            object,
            diagnostics,
            run_millis,
            tree: Some(reply),
            report,
            ..
        }) => (
            node,
            exit_code,
            object,
            diagnostics,
            run_millis,
            reply,
            report,
        ),
    };
    if !reply.unusable.is_empty() {
        log(&format!("tree-unusable\t{source}"));
        return not_sent(reply.unusable);
    }
    // The Worker may only have used files sent from here (not, say, a
    // header of the compiler package that one here would have hidden).
    let sent = &gathered.states;
    if let Some(other) = reply
        .files
        .iter()
        .find(|file| !sent.contains_key(&history::normalize(&cwd.join(file))))
    {
        log(&format!("tree-unusable\t{source}"));
        return not_sent(format!("the Worker used {other}, which was not sent"));
    }
    timing.remote_run = run_millis;
    let _ = std::io::stderr().write_all(&diagnostics);
    if exit_code != 0 {
        if outputs {
            let _ = fs::remove_file(&unit.output);
        }
        log(&format!("error\t{source}"));
        return Ok(TreeOutcome::Done(exit_code));
    }
    let (object, checked) = if comparable(&args) && sampled(direct_key) {
        // Preprocessed here only for the check, as a unit not sent as a tree.
        match Command::new(compiler)
            .args(remote::preprocess_args(unit))
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        {
            Ok(code) if code.status.success() => verify(
                cache,
                compiler,
                &args,
                remote::is_cxx(unit),
                &code.stdout,
                object,
                &node,
                source,
                report,
            ),
            _ => (object, false),
        }
    } else {
        (object, false)
    };
    if outputs && unit.dependencies.is_some() {
        if let Some(path) = direct::depfile_path(unit) {
            cache::write_atomically(&cwd.join(path), &reply.depfile, None).with_context(|| {
                fusion_i18n::t!(
                    "writing the dependency file",
                    "escribiendo el archivo de dependencias"
                )
            })?;
        }
    }
    if outputs {
        cache::write_atomically(&unit.output, &object, None)
            .with_context(|| format!("writing {}", unit.output.display()))?;
    }
    let key = distributed_key(name, identity, unit, color, &reply.code_sha256)?;
    let entry = Entry {
        stderr: diagnostics,
        object,
    };
    keep(cache, &key, &entry, &node, checked);
    let manifest = direct::from_states(
        cache.root(),
        &key,
        reply.files.clone(),
        sent,
        started_at,
        Some(&reply.depfile),
        unit,
        cwd,
        compiler,
        identity,
    );
    if let Some(manifest) = &manifest {
        direct::store(cache.root(), direct_key, manifest);
    }
    log(&format!("tree\t{source}"));
    log(&format!("remote\t{node}\t{source}"));
    let deps = reply
        .files
        .iter()
        .map(|file| history::normalize(&cwd.join(file)))
        .collect();
    record_deps(name, unit, cwd.to_path_buf(), deps, Some(started));
    timing.log("remote");
    Ok(TreeOutcome::Done(0))
}

/// Where the time of one unit went (E1), for `FUSION_TIMINGS=1 fusion
/// build`: one log line per unit compiled or found in the cache.
struct Timing {
    started: Instant,
    mark: Instant,
    preprocess: u64,
    lookup: u64,
    place: u64,
    compile: u64,
    remote_run: u64,
}

impl Timing {
    fn start() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            mark: now,
            preprocess: 0,
            lookup: 0,
            place: 0,
            compile: 0,
            remote_run: 0,
        }
    }

    fn lap(&mut self) -> u64 {
        let now = Instant::now();
        let millis = now.duration_since(self.mark).as_millis() as u64;
        self.mark = now;
        millis
    }

    /// Preprocessing and the fingerprint.
    fn preprocessed(&mut self) {
        self.preprocess = self.lap();
    }

    /// The cache lookup, including the wait for a unit compiled ahead.
    fn looked_up(&mut self) {
        self.lookup = self.lap();
    }

    /// The Master's answer: the remote compilation included.
    fn placed(&mut self) {
        self.place = self.lap();
    }

    fn log(&self, outcome: &str) {
        log(&format!(
            "timing\t{outcome}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.started.elapsed().as_millis(),
            self.preprocess,
            self.lookup,
            self.place,
            self.compile,
            self.remote_run
        ));
    }
}

/// The cached result of a unit whose files are all as when it was last
/// preprocessed (direct mode), with its dependency file written. `Ok(None)`
/// when it must be preprocessed.
fn direct_hit(
    cache: &Cache,
    direct_key: Option<&str>,
    name: &OsStr,
    unit: &Compilation,
) -> Result<Option<Entry>> {
    let Some(manifest) = direct_key.and_then(|key| direct::check(cache.root(), key)) else {
        return Ok(None);
    };
    let Some(entry) = cache.get(&manifest.result).ok().flatten() else {
        return Ok(None);
    };
    manifest.write_depfile().with_context(|| {
        fusion_i18n::t!(
            "writing the dependency file",
            "escribiendo el archivo de dependencias"
        )
    })?;
    if let Ok(cwd) = std::env::current_dir() {
        record_deps(name, unit, cwd, manifest.deps(), None);
    }
    log("direct");
    Ok(Some(entry))
}

/// Looks `key` up in the cache. On a miss, also returns the lock held
/// while this unit compiles: if another compilation of it was running (one
/// compiled ahead), this waits for it and looks again.
fn lookup(cache: &Cache, key: &str) -> (Option<Entry>, Option<nix::fcntl::Flock<fs::File>>) {
    let get = || {
        cache.get(key).unwrap_or_else(|error| {
            debug(|| format!("ignoring unreadable cache entry: {error:#}"));
            None
        })
    };
    if let Some(entry) = get() {
        return (Some(entry), None);
    }
    let lock = cache
        .compiling(key)
        .map_err(|error| debug(|| format!("compiling without a lock: {error:#}")))
        .ok();
    match get() {
        Some(entry) => (Some(entry), None),
        None => (None, lock),
    }
}

/// Gives the build a result from the cache.
fn serve(unit: &Compilation, entry: &Entry, source: &str) -> Result<i32> {
    cache::write_atomically(&unit.output, &entry.object, None)
        .with_context(|| format!("writing {}", unit.output.display()))?;
    let _ = std::io::stderr().write_all(&entry.stderr);
    debug(|| format!("{source}: from the cache"));
    log(&format!("hit\t{source}"));
    Ok(0)
}

/// Tells `fusion build` what this unit was, for its history: its
/// command, the files it was made from (from the line markers of `code`)
/// and how long the build waited for it (`None`: from the cache).
fn record(name: &OsStr, unit: &Compilation, code: &[u8], started: Option<Instant>) {
    if log_path().is_none() {
        return;
    }
    let Ok(cwd) = std::env::current_dir() else {
        return;
    };
    let deps = history::deps_from_preprocessed(code, &cwd);
    record_deps(name, unit, cwd, deps, started);
}

/// [`record`] with the files already known.
fn record_deps(
    name: &OsStr,
    unit: &Compilation,
    cwd: std::path::PathBuf,
    deps: Vec<std::path::PathBuf>,
    started: Option<Instant>,
) {
    if log_path().is_none() {
        return;
    }
    if deps.is_empty() || deps.len() > history::MAX_DEPS {
        return;
    }
    let entry = history::Unit {
        output: cwd.join(&unit.output),
        cwd,
        compiler: name.to_string_lossy().into_owned(),
        args: unit.args.clone(),
        deps,
        seconds: started.map_or(0.0, |started| started.elapsed().as_secs_f64()),
    };
    if let Ok(json) = serde_json::to_string(&entry) {
        log(&format!("unit\t{json}"));
    }
}

/// Whether the compiler's messages go to a terminal (then GCC colours
/// them, which changes the cache key). A unit compiled ahead is told what
/// the build will have.
fn stderr_is_terminal() -> bool {
    match std::env::var(AHEAD_COLOR_ENV) {
        Ok(value) => value == "1",
        Err(_) => std::io::stderr().is_terminal(),
    }
}

/// Whether the compiler with `identity` is GCC, remembered in the cache
/// next to its identity (asking it costs a process per unit otherwise).
fn is_gcc(cache: &Cache, compiler: &Path, identity: &str) -> bool {
    let dir = cache.root().join("compilers");
    let memo = dir.join(format!("{identity}.kind"));
    if let Ok(kind) = fs::read_to_string(&memo) {
        return kind.trim() == "gcc";
    }
    let gcc = fs::canonicalize(compiler).is_ok_and(|real| toolchain::is_gcc(&real));
    if Cache::create_private_dir(&dir).is_ok() {
        let kind: &[u8] = if gcc { b"gcc\n" } else { b"other\n" };
        let _ = cache::write_atomically(&memo, kind, Some(0o600));
    }
    gcc
}

/// Stable name of a unit across builds: compiler, directory, source and
/// options. Its cost last time predicts its cost next time.
fn unit_key(identity: &str, unit: &Compilation) -> Result<String> {
    let mut hash = Sha256::new();
    let mut field = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    field(identity.as_bytes());
    let cwd = std::env::current_dir().with_context(|| {
        fusion_i18n::t!(
            "reading the working directory",
            "leyendo la carpeta de trabajo"
        )
    })?;
    field(cwd.as_os_str().as_encoded_bytes());
    field(unit.args[unit.source_index].as_bytes());
    for arg in unit.key_args() {
        field(arg.as_bytes());
    }
    Ok(compiler::hex(&hash.finalize()))
}

/// The cache key (design section 3.2).
fn key(
    name: &OsStr,
    identity: &str,
    unit: &Compilation,
    color: bool,
    preprocessed: &[u8],
) -> Result<String> {
    key_with(KEY_VERSION, name, identity, unit, color, preprocessed)
}

/// The key of a distributed unit whose directives-only code has SHA-256
/// `code_sha256`.
fn distributed_key(
    name: &OsStr,
    identity: &str,
    unit: &Compilation,
    color: bool,
    code_sha256: &[u8],
) -> Result<String> {
    key_with(
        KEY_VERSION_DISTRIBUTED,
        name,
        identity,
        unit,
        color,
        code_sha256,
    )
}

fn key_with(
    version: &str,
    name: &OsStr,
    identity: &str,
    unit: &Compilation,
    color: bool,
    preprocessed: &[u8],
) -> Result<String> {
    let mut hash = Sha256::new();
    let mut field = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    field(version.as_bytes());
    field(identity.as_bytes());
    // The same binary can behave differently by name (clang and clang++).
    let invoked = Path::new(name)
        .file_name()
        .map_or_else(Vec::new, |name| name.as_encoded_bytes().to_vec());
    field(&invoked);
    field(match unit.language {
        Language::C => b"c",
        Language::Cxx => b"c++",
    });
    let args = unit.key_args();
    field(&(args.len() as u64).to_le_bytes());
    for arg in args {
        field(arg.as_bytes());
    }
    field(if color { b"color" } else { b"plain" });
    if unit.has_debug_info() {
        let cwd = std::env::current_dir().with_context(|| {
            fusion_i18n::t!(
                "reading the working directory",
                "leyendo la carpeta de trabajo"
            )
        })?;
        field(cwd.as_os_str().as_encoded_bytes());
    } else {
        field(b"");
    }
    for variable in MESSAGE_ENV {
        field(
            std::env::var_os(variable)
                .unwrap_or_default()
                .as_encoded_bytes(),
        );
    }
    field(preprocessed);
    Ok(compiler::hex(&hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(text: &str) -> Compilation {
        invocation::classify_str(text.split_whitespace().map(str::to_owned).collect())
            .expect("compilation")
    }

    fn key_of(name: &str, text: &str, code: &[u8]) -> String {
        key(OsStr::new(name), "id", &unit(text), false, code).expect("key")
    }

    struct Told(std::sync::Arc<std::sync::atomic::AtomicBool>);

    impl Report for Told {
        fn mismatch(self: Box<Self>) {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Preprocessed: it says its file and directory, as real units do.
    const CODE: &[u8] = b"# 0 \"a.c\"\n# 1 \"/src//\"\n# 1 \"a.c\"\nint f(char *a, const char *b) { __builtin_strcpy(a, b); return __builtin_printf(\"%s\", a); }\n";

    /// Nobody is blamed for a difference this machine has with itself.
    #[test]
    fn a_node_is_blamed_only_for_an_object_this_machine_repeats() {
        let gcc = Path::new("/usr/bin/gcc");
        if !gcc.exists() {
            eprintln!("skipped: needs gcc");
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::open(dir.path().to_path_buf());
        let key = "a".repeat(64);
        let entry = Entry {
            stderr: Vec::new(),
            object: b"x".to_vec(),
        };
        let check = |args: &[&str], object: &[u8]| {
            keep(&cache, &key, &entry, "w", false);
            let told = std::sync::Arc::default();
            let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            let report = Some(Box::new(Told(std::sync::Arc::clone(&told))) as Box<dyn Report>);
            let (used, good) = verify(
                &cache,
                gcc,
                &args,
                false,
                CODE,
                object.to_vec(),
                "w",
                "a.c",
                report,
            );
            let told = told.load(std::sync::atomic::Ordering::Relaxed);
            // Blamed, and only then, its other objects are forgotten.
            assert_eq!(cache.get(&key).expect("get").is_none(), told);
            (used, good, told)
        };
        let (right, good, told) = check(&["-O2"], b"wrong");
        assert!(good && told && right != b"wrong");
        assert_eq!(check(&["-O2"], &right), (right.clone(), true, false));
        // As a Worker compiles it: in C, whatever the language here is.
        let work = tempfile::tempdir().expect("tempdir");
        let text = work.path().to_str().expect("UTF-8");
        fs::write(work.path().join(remote::input_name(false)), CODE).expect("source");
        let debug = ["-O2".to_owned(), "-g".to_owned()];
        let status = Command::new(gcc)
            .args(remote::compile_args(&debug, false, text))
            .env("LC_ALL", "C")
            .status();
        assert!(status.expect("gcc").success());
        let object = fs::read(work.path().join(remote::OUTPUT_NAME)).expect("object");
        assert_eq!(check(&["-O2", "-g"], &object), (object, true, false));
        // GCC gives LTO objects random names: never the same twice.
        let (_, good, told) = check(&["-O2", "-flto"], b"not the same");
        assert!(!good && !told);
        // Tuned for the CPU of each machine: not compared.
        assert!(!comparable(&["-O2".into(), "-mtune=native".into()]));
        assert!(comparable(&["-O2".into(), "-mtune=generic".into()]));
    }

    #[test]
    fn the_key_depends_on_what_changes_the_object_only() {
        let base = key_of("gcc", "-O2 -c a.c -o a.o", b"int x;");
        // Output name, source path and dependency options: same object.
        assert_eq!(base, key_of("gcc", "-O2 -MMD -c b.c -o out/b.o", b"int x;"));
        // Code, options, compiler name and identity: different object.
        assert_ne!(base, key_of("gcc", "-O2 -c a.c -o a.o", b"int y;"));
        assert_ne!(base, key_of("gcc", "-O3 -c a.c -o a.o", b"int x;"));
        assert_ne!(base, key_of("clang++", "-O2 -c a.c -o a.o", b"int x;"));
        assert_ne!(
            base,
            key(
                OsStr::new("gcc"),
                "other",
                &unit("-O2 -c a.c -o a.o"),
                false,
                b"int x;"
            )
            .expect("key")
        );
        assert_ne!(
            base,
            key(
                OsStr::new("gcc"),
                "id",
                &unit("-O2 -c a.c -o a.o"),
                true,
                b"int x;"
            )
            .expect("key")
        );
        // Language comes from the extension.
        assert_ne!(base, key_of("gcc", "-O2 -c a.cpp -o a.o", b"int x;"));
    }

    #[test]
    fn fields_cannot_run_into_each_other() {
        // "-O2" + "x" must not equal "-O" + "2x".
        assert_ne!(
            key_of("gcc", "-DA -c a.c", b"B"),
            key_of("gcc", "-DAB -c a.c", b"")
        );
    }
}
