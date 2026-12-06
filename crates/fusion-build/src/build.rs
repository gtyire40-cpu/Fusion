//! `fusion build -- <command>`: runs a build with every compiler call going
//! through `fusion cc` (design section 2).

use std::{ffi::OsString, fs, path::PathBuf, process::ExitStatus};

use anyhow::{Context, Result, bail};

use crate::{LOG_ENV, MASQUERADE_ENV, MASTER_ENV, cache::Cache, compiler::MASQUERADE_NAMES};

/// What the compiler calls of one build did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub hits: u64,
    /// Compiled here.
    pub misses: u64,
    /// Compiled on other nodes, per node.
    pub remote: std::collections::BTreeMap<String, u64>,
    pub errors: u64,
    pub passthrough: u64,
    pub fallbacks: u64,
    /// The first reason the cache could not be used, if any.
    pub first_fallback: Option<String>,
}

impl Summary {
    pub fn parse(log: &str) -> Self {
        let mut summary = Self::default();
        for line in log.lines() {
            let (kind, detail) = line.split_once('\t').unwrap_or((line, ""));
            match kind {
                "hit" => summary.hits += 1,
                "miss" => summary.misses += 1,
                "remote" => {
                    let node = detail.split('\t').next().unwrap_or_default();
                    *summary.remote.entry(node.to_owned()).or_default() += 1;
                }
                "error" => summary.errors += 1,
                "passthrough" => summary.passthrough += 1,
                "fallback" => {
                    summary.fallbacks += 1;
                    summary
                        .first_fallback
                        .get_or_insert_with(|| detail.to_owned());
                }
                _ => {}
            }
        }
        summary
    }

    pub fn report(&self) -> Option<String> {
        let remote: u64 = self.remote.values().sum();
        let units = self.hits + self.misses + remote + self.errors + self.fallbacks;
        if units == 0 {
            return None;
        }
        let mut text = format!(
            "fusion: {units} compilations: {} from the cache, {} compiled",
            self.hits,
            self.misses + remote
        );
        if remote > 0 {
            let nodes: Vec<String> = self
                .remote
                .iter()
                .map(|(node, count)| format!("{count} on {node}"))
                .collect();
            text.push_str(&format!(" ({} here, {})", self.misses, nodes.join(", ")));
        }
        if self.errors > 0 {
            text.push_str(&format!(", {} with errors", self.errors));
        }
        if self.fallbacks > 0 {
            text.push_str(&format!(
                ", {} without the cache (first reason: {})",
                self.fallbacks,
                self.first_fallback.as_deref().unwrap_or("unknown")
            ));
        }
        if self.passthrough > 0 {
            text.push_str(&format!(
                "; {} other compiler calls (linking, checks) ran as usual",
                self.passthrough
            ));
        }
        Some(text)
    }
}

/// Maximum cache size: `FUSION_CACHE_SIZE` (e.g. `10G`) or 5 GiB.
pub fn max_cache_bytes() -> Result<u64> {
    match std::env::var("FUSION_CACHE_SIZE") {
        Ok(text) if !text.trim().is_empty() => {
            fusion_resources::parse_size(&text).context("FUSION_CACHE_SIZE")
        }
        _ => Ok(crate::cache::DEFAULT_MAX_BYTES),
    }
}

/// Runs `command` with Fusion's compiler names first in `PATH` and returns
/// the exit code to use. With `master`, the Master's build socket, units
/// are distributed (they compile here whenever it cannot help).
pub async fn run(command: Vec<OsString>, master: Option<PathBuf>) -> Result<i32> {
    let Some(program) = command.first() else {
        bail!("nothing to run: fusion build -- <command> (for example: fusion build -- make -j8)");
    };
    let exe = std::env::current_exe().context("finding the Fusion executable")?;
    let masquerade = tempfile::Builder::new()
        .prefix("fusion-build-")
        .tempdir()
        .context("creating a temporary directory")?;
    for name in MASQUERADE_NAMES {
        std::os::unix::fs::symlink(&exe, masquerade.path().join(name))
            .with_context(|| format!("creating the {name} link"))?;
    }
    let log = masquerade.path().join("compilations.log");
    fs::write(&log, b"").context("creating the build log")?;
    let path = std::env::join_paths(
        std::iter::once(masquerade.path().to_path_buf()).chain(
            std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect::<Vec<PathBuf>>())
                .unwrap_or_default(),
        ),
    )
    .context("building PATH")?;

    let mut child = tokio::process::Command::new(program);
    child
        .args(&command[1..])
        .env("PATH", path)
        .env(MASQUERADE_ENV, masquerade.path())
        .env(LOG_ENV, &log);
    match &master {
        Some(socket) => child.env(MASTER_ENV, socket),
        None => child.env_remove(MASTER_ENV),
    };
    let mut child = child
        .spawn()
        .with_context(|| format!("running {}", program.to_string_lossy()))?;
    // Ctrl+C reaches the build itself (same terminal): wait for it to stop
    // instead of leaving it running without its compiler links.
    let status = loop {
        tokio::select! {
            status = child.wait() => break status.context("waiting for the build")?,
            _ = tokio::signal::ctrl_c() => {}
        }
    };

    let summary = Summary::parse(&fs::read_to_string(&log).unwrap_or_default());
    if let Some(report) = summary.report() {
        eprintln!("{report}");
    }
    // The build's own result is what counts: problems trimming the cache
    // are reported, never turned into a failed build.
    match (Cache::default_root(), max_cache_bytes()) {
        (Ok(root), Ok(max)) => {
            if let Err(error) = Cache::open(root).trim(max) {
                eprintln!("fusion: could not trim the cache: {error:#}");
            }
        }
        (_, Err(error)) | (Err(error), _) => {
            eprintln!("fusion: the cache was not trimmed: {error:#}");
        }
    }
    Ok(exit_code(status))
}

fn exit_code(status: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_is_summarised() {
        let summary = Summary::parse(
            "hit\ta.c\nhit\tb.c\nmiss\t120\tc.c\npassthrough\tnot a compilation\n\
             fallback\tthe preprocessor failed for d.c\nfallback\tother\nerror\te.c\n",
        );
        assert_eq!(
            summary,
            Summary {
                hits: 2,
                misses: 1,
                remote: Default::default(),
                errors: 1,
                passthrough: 1,
                fallbacks: 2,
                first_fallback: Some("the preprocessor failed for d.c".to_owned()),
            }
        );
        let report = summary.report().expect("report");
        assert!(
            report.contains("6 compilations: 2 from the cache, 1 compiled"),
            "{report}"
        );
        assert!(report.contains("1 with errors"), "{report}");
        assert!(report.contains("2 without the cache"), "{report}");
        assert_eq!(Summary::parse("passthrough\tx\n").report(), None);
        let report = Summary::parse("miss\t5\ta.c\nremote\tt410\tb.c\nremote\tt410\tc.c\n")
            .report()
            .expect("report");
        assert!(
            report.contains("3 compilations: 0 from the cache, 3 compiled (1 here, 2 on t410)"),
            "{report}"
        );
    }
}
