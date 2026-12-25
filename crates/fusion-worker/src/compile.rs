//! Compilation units on the Worker (Phase 4b).
//!
//! A unit arrives preprocessed, with the id of the compiler package to use.
//! The package is downloaded from the Master once, checked against its id
//! and unpacked; the compiler then runs inside bubblewrap with the package
//! as its whole file system, no network and one writable directory, inside
//! the job's cgroup like any other job.

use std::{
    collections::HashMap,
    ffi::OsString,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};

use anyhow::Context;
use fusion_build::{remote, toolchain};
use fusion_proto::v1::{CompileSupport, CompileUnit, TreeResult};
use tokio::sync::Mutex;

/// Bounds that reject nonsense before using it.
const MAX_SOURCE_BYTES: u64 = 512 << 20;
/// Most compiler messages kept per unit.
pub const MAX_DIAGNOSTICS: usize = 1 << 20;

/// Downloads a compiler package (zstd-compressed) from the Master.
pub type Fetcher = Arc<
    dyn Fn(String) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<u8>>> + Send>> + Send + Sync,
>;

/// What the Worker needs to run units: the sandbox, where packages live
/// and how to get a missing one.
pub struct CompileContext {
    bwrap: PathBuf,
    store: PathBuf,
    fetch: Fetcher,
    /// One download at a time per package.
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Units the Master asked to keep: the next ones come compressed
    /// against them (protocol 5).
    bases: fusion_build::delta::Bases,
}

/// Decides at start-up whether this Worker accepts units and why not.
pub fn support(enabled: bool, data_dir: &Path) -> (CompileSupport, Option<PathBuf>) {
    let arch = std::env::consts::ARCH.to_owned();
    if !enabled {
        return (
            CompileSupport {
                available: false,
                unavailable_reason: "not enabled on this Worker (tick «Help compiling» \
                                     in its panel, or start it with fusion worker join --compile-units)"
                    .to_owned(),
                arch,
                machine: remote::machine_id(),
                // Set by the Worker from its CPU budget.
                slots: 0,
                trees: false,
            },
            None,
        );
    }
    let isolated = remote::probe_sandbox().and_then(|bwrap| {
        let binary = crate::net::shim_binary(data_dir).map_err(|error| error.to_string())?;
        // Units are not looked at one by one: a busy machine starting up
        // gets more than one chance.
        let look = || crate::isolation::check(&binary, &bwrap, data_dir, true);
        let result = look().or_else(|_| look()).or_else(|_| look());
        crate::isolation::verdict(result)?;
        Ok(bwrap)
    });
    match isolated {
        Ok(bwrap) => (
            CompileSupport {
                available: true,
                unavailable_reason: String::new(),
                arch,
                machine: remote::machine_id(),
                // Set by the Worker from its CPU budget.
                slots: 0,
                trees: true,
            },
            Some(bwrap),
        ),
        Err(reason) => (
            CompileSupport {
                available: false,
                unavailable_reason: reason,
                arch,
                machine: remote::machine_id(),
                // Set by the Worker from its CPU budget.
                slots: 0,
                trees: false,
            },
            None,
        ),
    }
}

impl CompileContext {
    pub fn new(bwrap: PathBuf, store: PathBuf, fetch: Fetcher) -> Self {
        Self {
            bwrap,
            store,
            fetch,
            locks: Mutex::new(HashMap::new()),
            bases: fusion_build::delta::Bases::default(),
        }
    }

    /// The installed package `id` (downloading it the first time).
    async fn package(&self, id: &str) -> anyhow::Result<(toolchain::Manifest, PathBuf)> {
        let target = self.store.join(id);
        if let Some(manifest) = toolchain::installed(&target)? {
            return Ok((manifest, target));
        }
        let lock = Arc::clone(
            self.locks
                .lock()
                .await
                .entry(id.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        );
        let _guard = lock.lock().await;
        if let Some(manifest) = toolchain::installed(&target)? {
            return Ok((manifest, target));
        }
        say!(
            "{}",
            fusion_i18n::t!(
                "Downloading compiler package {}…",
                "Descargando el paquete de compilador {}…",
                &id[..12]
            )
        );
        let compressed = (self.fetch)(id.to_owned()).await.with_context(|| {
            fusion_i18n::t!(
                "downloading the compiler package from the Master",
                "descargando el paquete del compilador desde el Master"
            )
        })?;
        let store = self.store.clone();
        let id_owned = id.to_owned();
        let installed =
            tokio::task::spawn_blocking(move || toolchain::install(&compressed, &id_owned, &store))
                .await
                .with_context(|| {
                    fusion_i18n::t!(
                        "installing the compiler package",
                        "instalando el paquete del compilador"
                    )
                })??;
        say!(
            "{}",
            fusion_i18n::t!(
                "Installed compiler package {} (GCC {}).",
                "Paquete del compilador {} instalado (GCC {}).",
                &id[..12],
                installed.0.version
            )
        );
        Ok(installed)
    }
}

/// Checks a unit before anything is created or run.
pub fn validate(unit: &CompileUnit) -> Result<(), String> {
    if unit.toolchain_id.len() != 64 || !unit.toolchain_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(fusion_i18n::t!(
            "invalid compiler package id",
            "id de paquete del compilador no válido"
        ));
    }
    if unit.source_size > MAX_SOURCE_BYTES {
        return Err(fusion_i18n::t!(
            "the preprocessed unit is too large",
            "la unidad preprocesada es demasiado grande"
        ));
    }
    if !unit.source_base.is_empty()
        && (unit.source_base.len() != 64
            || !unit.source_base.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(fusion_i18n::t!(
            "invalid reference unit id",
            "id de unidad de referencia no válido"
        ));
    }
    // Options: the same check (and bounds) as the machine that compiles.
    remote::check_remote_args(&unit.args)
}

/// What [`stage`] prepared.
pub enum Staged {
    /// The sandboxed compiler command, and the milliseconds a tree took
    /// to preprocess (counted in the unit's run time).
    Run(PathBuf, Vec<OsString>, u64),
    /// A tree that cannot be preprocessed here (part 4g): nothing to
    /// compile, the unit is preprocessed on its machine.
    Unusable(String),
}

/// Where [`stage`] leaves a tree's [`TreeResult`] for [`collect`].
const TREE_RESULT: &str = "tree-result";

/// Prepares `work` (package installed, unit written; a tree preprocessed)
/// and returns the sandboxed compiler command.
pub async fn stage(
    context: &Arc<CompileContext>,
    unit: &CompileUnit,
    work: &Path,
) -> Result<Staged, String> {
    let (manifest, installed) = context
        .package(&unit.toolchain_id)
        .await
        .map_err(|error| format!("{error:#}"))?;
    if manifest.arch != std::env::consts::ARCH {
        return Err(format!(
            "the compiler package is for {} and this Worker is {}",
            manifest.arch,
            std::env::consts::ARCH
        ));
    }
    // Alone or against a unit kept before; kept itself if asked. Off the
    // runtime: a large unit takes a moment.
    let source = {
        let unit = unit.clone();
        let context = Arc::clone(context);
        tokio::task::spawn_blocking(move || {
            context.bases.open(
                &unit.source_zstd,
                unit.source_size.min(MAX_SOURCE_BYTES),
                &unit.source_base,
                unit.keep_as_base,
            )
        })
        .await
        .map_err(|error| format!("decompressing the unit: {error}"))??
    };
    let preprocessing = std::time::Instant::now();
    let source = match &unit.tree {
        None => source,
        Some(tree) => {
            match preprocess_tree(
                context,
                &tree.preprocess_args,
                &source,
                &installed,
                &manifest,
                work,
            )
            .await
            {
                Ok(code) => code,
                Err(reason) => return Ok(Staged::Unusable(reason)),
            }
        }
    };
    tokio::fs::write(work.join(remote::input_name(unit.cxx)), source)
        .await
        .map_err(|error| format!("writing the unit: {error}"))?;
    let args = remote::compile_args(&unit.args, unit.cxx, remote::SANDBOX_WORK);
    let (program, args) = remote::sandbox_command(
        &context.bwrap,
        &installed.join("root"),
        &manifest,
        &args,
        work,
    )
    .map_err(|error| format!("preparing the sandbox: {error}"))?;
    let tree_millis = if unit.tree.is_some() {
        u64::try_from(preprocessing.elapsed().as_millis()).unwrap_or(u64::MAX)
    } else {
        0
    };
    Ok(Staged::Run(program, args, tree_millis))
}

/// Part 4g: unpacks a tree in `work` and preprocesses it with the
/// client's compiler, in the sandbox, at the client's paths. Returns the
/// preprocessed code, and leaves the [`TreeResult`] for [`collect`].
/// `Err`: why the client must preprocess it itself.
// shortcut: the preprocessor runs before the job's cgroup is joined
// (sandboxed and bounded by the stage timeout, not by the job's limits);
// run it through the job shim if a tree ever needs those limits.
async fn preprocess_tree(
    context: &Arc<CompileContext>,
    args: &[String],
    data: &[u8],
    installed: &Path,
    manifest: &toolchain::Manifest,
    work: &Path,
) -> Result<Vec<u8>, String> {
    remote::check_preprocess_args(args)?;
    let tree = fusion_build::tree::Tree::decode(data)?;
    let root = work.join("tree");
    {
        let root = root.clone();
        let tree_owned = fusion_build::tree::Tree {
            cwd: tree.cwd.clone(),
            dirs: tree.dirs.clone(),
            files: tree.files,
        };
        tokio::task::spawn_blocking(move || tree_owned.unpack(&root))
            .await
            .map_err(|error| format!("unpacking the tree: {error}"))??;
    }
    let (program, command) = remote::tree_command(
        &context.bwrap,
        &installed.join("root"),
        manifest,
        &root,
        &tree.cwd,
        args,
        work,
    )?;
    let output = tokio::process::Command::new(program)
        .args(command)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| format!("running the preprocessor: {error}"))?;
    let _ = tokio::fs::remove_dir_all(&root).await;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        let first = message
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("");
        return Err(format!(
            "preprocessing the tree failed: {}",
            first.chars().take(300).collect::<String>()
        ));
    }
    let code = output.stdout;
    let depfile_name = remote::TREE_DEPFILE
        .trim_start_matches(remote::SANDBOX_WORK)
        .trim_start_matches('/');
    let result = TreeResult {
        unusable: String::new(),
        code_sha256: {
            use sha2::Digest;
            sha2::Sha256::digest(&code).to_vec()
        },
        files: fusion_build::history::marked_files(&code),
        depfile: tokio::fs::read(work.join(depfile_name))
            .await
            .unwrap_or_default(),
    };
    tokio::fs::write(
        work.join(TREE_RESULT),
        prost::Message::encode_to_vec(&result),
    )
    .await
    .map_err(|error| format!("writing the tree result: {error}"))?;
    Ok(code)
}

/// The object file the compiler wrote, compressed, and for a tree what
/// its preprocessing found.
pub async fn collect(work: &Path) -> Result<(Vec<u8>, Option<TreeResult>), String> {
    let object = tokio::fs::read(work.join(remote::OUTPUT_NAME))
        .await
        .map_err(|error| format!("the compiler wrote no object file: {error}"))?;
    let tree = match tokio::fs::read(work.join(TREE_RESULT)).await {
        Ok(data) => Some(
            <TreeResult as prost::Message>::decode(&data[..])
                .map_err(|error| format!("reading the tree result: {error}"))?,
        ),
        Err(_) => None,
    };
    let object = zstd::encode_all(&object[..], 3)
        .map_err(|error| format!("compressing the object: {error}"))?;
    Ok((object, tree))
}
