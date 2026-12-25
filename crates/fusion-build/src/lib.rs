//! Phase 4: compiling through Fusion.
//!
//! Part 4a: `fusion cc` with a local cache keyed by content, and
//! `fusion build`. Design and algorithms: `docs/compilacion-distribuida.md`.

pub mod ahead;
pub mod artifact;
pub mod blender;
pub mod build;
pub mod cache;
pub mod calibration;
pub mod cc;
pub mod compiler;
pub mod delta;
pub mod direct;
pub mod history;
pub mod invocation;
pub mod remote;
pub mod sheet;
pub mod socket;
pub mod terminals;
pub mod toolchain;
pub mod tree;
pub mod watch;

use std::{ffi::OsString, path::Path};

/// The masquerade directory of the running `fusion build`, skipped when
/// looking for the real compiler.
pub const MASQUERADE_ENV: &str = "FUSION_MASQUERADE_DIR";
/// Where `fusion cc` reports what each compiler call did, for the summary.
pub const LOG_ENV: &str = "FUSION_BUILD_LOG";
/// The Master's build socket, when `fusion build` distributes the build.
pub const MASTER_ENV: &str = "FUSION_MASTER_SOCKET";
/// For a unit compiled ahead: whether the build's compiler messages will go
/// to a terminal (`1` or `0`), which changes the cache key.
pub const AHEAD_COLOR_ENV: &str = "FUSION_AHEAD_COLOR";
/// Set (`1`) by `fusion build` when a Worker takes units as file trees
/// (part 4g): the compiler calls may send them.
pub const TREES_ENV: &str = "FUSION_TREES";
/// For a unit compiled ahead: the build's own arguments (JSON), so that a
/// tree goes, and is filed, as the build will ask for it (its direct key
/// and dependency file), without writing the build's outputs.
pub const AHEAD_OF_ENV: &str = "FUSION_AHEAD_OF";

/// If this process was started through one of the compiler names of the
/// masquerade directory (`cc`, `gcc`, `gcc-12`…), the compiler call to run.
pub fn masquerade_call(mut args: Vec<OsString>) -> Option<Vec<OsString>> {
    let name = Path::new(args.first()?).file_name()?.to_str()?.to_owned();
    if !compiler::is_compiler_name(&name) {
        return None;
    }
    args[0] = OsString::from(name);
    Some(args)
}

const MIB: f64 = 1024.0 * 1024.0;

/// `fusion cache stats`.
pub fn cache_stats() -> anyhow::Result<()> {
    let root = cache::Cache::default_root()?;
    let usage = cache::Cache::open(root.clone()).usage()?;
    println!(
        "{}",
        fusion_i18n::t!("Cache: {}", "Caché: {}", root.display())
    );
    println!(
        "{}",
        fusion_i18n::t!("Entries: {}", "Entradas: {}", usage.entries)
    );
    println!(
        "{}",
        fusion_i18n::t!(
            "Size: {:.1} MiB",
            "Tamaño: {:.1} MiB",
            usage.bytes as f64 / MIB
        )
    );
    println!(
        "Maximum: {:.1} GiB (FUSION_CACHE_SIZE)",
        build::max_cache_bytes()? as f64 / (MIB * 1024.0)
    );
    Ok(())
}

/// `fusion cache clear`.
pub fn cache_clear() -> anyhow::Result<()> {
    let root = cache::Cache::default_root()?;
    cache::Cache::open(root.clone()).clear()?;
    println!(
        "{}",
        fusion_i18n::t!(
            "Cleared the cache in {}",
            "Caché vaciada en {}",
            root.display()
        )
    );
    Ok(())
}
