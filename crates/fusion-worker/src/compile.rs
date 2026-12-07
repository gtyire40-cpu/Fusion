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
use fusion_proto::v1::{CompileSupport, CompileUnit};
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
pub fn support(enabled: bool) -> (CompileSupport, Option<PathBuf>) {
    let arch = std::env::consts::ARCH.to_owned();
    if !enabled {
        return (
            CompileSupport {
                available: false,
                unavailable_reason: "not enabled on this Worker (start it with \
                                     fusion worker join --compile-units)"
                    .to_owned(),
                arch,
                machine: remote::machine_id(),
                // Set by the Worker from its CPU budget.
                slots: 0,
            },
            None,
        );
    }
    match remote::probe_sandbox() {
        Ok(bwrap) => (
            CompileSupport {
                available: true,
                unavailable_reason: String::new(),
                arch,
                machine: remote::machine_id(),
                // Set by the Worker from its CPU budget.
                slots: 0,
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
        say!("Downloading compiler package {}…", &id[..12]);
        let compressed = (self.fetch)(id.to_owned())
            .await
            .context("downloading the compiler package from the Master")?;
        let store = self.store.clone();
        let id_owned = id.to_owned();
        let installed =
            tokio::task::spawn_blocking(move || toolchain::install(&compressed, &id_owned, &store))
                .await
                .context("installing the compiler package")??;
        say!(
            "Installed compiler package {} (GCC {}).",
            &id[..12],
            installed.0.version
        );
        Ok(installed)
    }
}

/// Checks a unit before anything is created or run.
pub fn validate(unit: &CompileUnit) -> Result<(), String> {
    if unit.toolchain_id.len() != 64 || !unit.toolchain_id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid compiler package id".to_owned());
    }
    if unit.source_size > MAX_SOURCE_BYTES {
        return Err("the preprocessed unit is too large".to_owned());
    }
    if !unit.source_base.is_empty()
        && (unit.source_base.len() != 64
            || !unit.source_base.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("invalid reference unit id".to_owned());
    }
    // Options: the same check (and bounds) as the machine that compiles.
    remote::check_remote_args(&unit.args)
}

/// Prepares `work` (package installed, unit written) and returns the
/// sandboxed compiler command.
pub async fn stage(
    context: &Arc<CompileContext>,
    unit: &CompileUnit,
    work: &Path,
) -> Result<(PathBuf, Vec<OsString>), String> {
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
    tokio::fs::write(work.join(remote::input_name(unit.cxx)), source)
        .await
        .map_err(|error| format!("writing the unit: {error}"))?;
    let args = remote::compile_args(&unit.args, unit.cxx, remote::SANDBOX_WORK);
    remote::sandbox_command(
        &context.bwrap,
        &installed.join("root"),
        &manifest,
        &args,
        work,
    )
    .map_err(|error| format!("preparing the sandbox: {error}"))
}

/// The object file the compiler wrote, compressed.
pub async fn collect(work: &Path) -> Result<Vec<u8>, String> {
    let object = tokio::fs::read(work.join(remote::OUTPUT_NAME))
        .await
        .map_err(|error| format!("the compiler wrote no object file: {error}"))?;
    zstd::encode_all(&object[..], 3).map_err(|error| format!("compressing the object: {error}"))
}
