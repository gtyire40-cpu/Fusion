//! `fusion build -- <command>`: runs a build with every compiler call going
//! through `fusion cc` (design section 2).

use std::{ffi::OsString, fs, path::PathBuf, process::ExitStatus};

use anyhow::{Context, Result, bail};

use crate::{
    LOG_ENV, MASQUERADE_ENV, MASTER_ENV, ahead,
    cache::Cache,
    compiler::{self, MASQUERADE_NAMES},
    history::{self, History},
};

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
    /// Units the Master said no other machine could take.
    pub alone: u64,
    /// From the Master's cache (compiled before, for any node).
    pub shared: u64,
    /// Hits found without preprocessing (their files were unchanged).
    pub direct: u64,
    /// Part 4g: sent as file trees and preprocessed on a Worker; and
    /// trees a Worker could not preprocess (preprocessed here instead).
    pub trees: u64,
    pub trees_unusable: u64,
    /// Sample check: units from other nodes compiled here too and compared;
    /// and those whose objects differed, per node.
    pub verified: u64,
    pub mismatches: std::collections::BTreeMap<String, u64>,
    /// Units each node compiled, also those from the Master's cache, that
    /// were not checked (its checks take from here).
    pub unchecked: std::collections::BTreeMap<String, i64>,
}

impl Summary {
    pub fn parse(log: &str) -> Self {
        let mut summary = Self::default();
        for line in log.lines() {
            let (kind, detail) = line.split_once('\t').unwrap_or((line, ""));
            let (node, change) = match kind {
                "remote" => (detail.split('\t').next(), 1),
                "shared" => (detail.split('\t').nth(1), 1),
                "verified" | "mismatch" => (detail.split('\t').next(), -1),
                _ => (None, 0),
            };
            if let Some(node) = node {
                *summary.unchecked.entry(node.to_owned()).or_default() += change;
            }
            match kind {
                "hit" => summary.hits += 1,
                "miss" => summary.misses += 1,
                "remote" => {
                    let node = detail.split('\t').next().unwrap_or_default();
                    *summary.remote.entry(node.to_owned()).or_default() += 1;
                }
                "error" => summary.errors += 1,
                "alone" => summary.alone += 1,
                "shared" => summary.shared += 1,
                "direct" => summary.direct += 1,
                "tree" => summary.trees += 1,
                "tree-unusable" => summary.trees_unusable += 1,
                "verified" => summary.verified += 1,
                "mismatch" => {
                    summary.verified += 1;
                    let node = detail.split('\t').next().unwrap_or_default();
                    *summary.mismatches.entry(node.to_owned()).or_default() += 1;
                }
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
        let units = self.hits + self.shared + self.misses + remote + self.errors + self.fallbacks;
        if units == 0 {
            return None;
        }
        let mut text = fusion_i18n::t!(
            "fusion: {units} compilations: {} from the cache",
            "fusion: compilaciones: {units}; de la caché: {}",
            self.hits
        );
        if self.shared > 0 {
            text.push_str(&fusion_i18n::t!(
                ", {} from the Master's cache",
                ", de la caché del Master: {}",
                self.shared
            ));
        }
        text.push_str(&fusion_i18n::t!(
            ", {} compiled",
            ", compiladas: {}",
            self.misses + remote
        ));
        if remote > 0 {
            let nodes: Vec<String> = self
                .remote
                .iter()
                .map(|(node, count)| fusion_i18n::t!("{count} on {node}", "{count} en {node}"))
                .collect();
            text.push_str(&fusion_i18n::t!(
                " ({} here, {})",
                " ({} aquí, {})",
                self.misses,
                nodes.join(", ")
            ));
        }
        if self.errors > 0 {
            text.push_str(&fusion_i18n::t!(
                ", {} with errors",
                ", con errores: {}",
                self.errors
            ));
        }
        if self.fallbacks > 0 {
            text.push_str(&fusion_i18n::t!(
                ", {} without the cache (first reason: {})",
                ", sin la caché: {} (primer motivo: {})",
                self.fallbacks,
                self.first_fallback
                    .clone()
                    .unwrap_or_else(|| fusion_i18n::t!("unknown", "desconocido"))
            ));
        }
        if self.direct > 0 {
            text.push_str(&fusion_i18n::t!(
                "; {} found in the cache without preprocessing",
                "; encontradas en la caché sin preprocesar: {}",
                self.direct
            ));
        }
        if self.trees > 0 || self.trees_unusable > 0 {
            text.push_str(&fusion_i18n::t!(
                "; {} preprocessed on a Worker from their files",
                "; preprocesadas en un Worker a partir de sus ficheros: {}",
                self.trees
            ));
            if self.trees_unusable > 0 {
                text.push_str(&fusion_i18n::t!(
                    " ({} could not be there and were preprocessed here)",
                    " (no se pudo allí y se preprocesaron aquí: {})",
                    self.trees_unusable
                ));
            }
        }
        if self.verified > 0 {
            text.push_str(&fusion_i18n::t!(
                "; {} checked by compiling them here too",
                "; comprobadas compilándolas también aquí: {}",
                self.verified
            ));
            if !self.mismatches.is_empty() {
                let nodes: Vec<String> = self
                    .mismatches
                    .iter()
                    .map(|(node, count)| {
                        fusion_i18n::t!("{count} from {node}", "{count} de {node}")
                    })
                    .collect();
                text.push_str(&fusion_i18n::t!(
                    ", DIFFERENT objects: {} (replaced by this machine's)",
                    ", objetos DISTINTOS: {} (sustituidos por los de este equipo)",
                    nodes.join(", ")
                ));
            }
        }
        if self.passthrough > 0 {
            text.push_str(&fusion_i18n::t!(
                "; {} other compiler calls (linking, checks) ran as usual",
                "; otras llamadas al compilador hechas como siempre (enlazado, comprobaciones): {}",
                self.passthrough
            ));
        }
        for node in self.mismatches.keys() {
            text.push_str(&fusion_i18n::t!(
                "\nfusion: {node} returned a wrong object. The Master gives it no more units to compile until \
                 you let it back: \"Manage machines\" in the dashboard, or `fusion nodes allow-compile {node}` there.",
                "\nfusion: {node} devolvió un objeto malo. El Master no le da más unidades que compilar hasta \
                 que lo readmitas: «Administrar equipos» en el panel, o allí `fusion nodes allow-compile {node}`."
            ));
            let unchecked = self.unchecked.get(node).copied().unwrap_or(0);
            if unchecked > 0 {
                text.push_str(&fusion_i18n::t!(
                    "\nfusion: this build also has {unchecked} object(s) of {node} that nobody checked: delete what \
                     it compiled (for example, `make clean`) and build again.",
                    "\nfusion: este build lleva además {unchecked} objeto(s) de {node} sin comprobar: borra lo \
                     compilado (por ejemplo, `make clean`) y repite el build."
                ));
            }
        }
        if self.alone > 0 && remote == 0 {
            text.push_str(&fusion_i18n::t!(
                "\nfusion: no other machine could take units of this build, so it compiled here \
                 (the Master's output says why). To share it, tick «Help compiling» in \
                 the panel of other machines (or start `fusion worker join --compile-units` there).",
                "\nfusion: ningún otro equipo podía tomar unidades de este build, así que se compiló aquí \
                 (la salida del Master dice por qué). Para repartirlo, marca «Ayudar a compilar» en \
                 el panel de otros equipos (o arranca allí `fusion worker join --compile-units`)."
            ));
        }
        Some(text)
    }
}

/// Where the time of the units went (E1), from the `timing` lines of the
/// build log: per phase, the median and the sum in milliseconds.
#[derive(Debug, Default, PartialEq)]
pub struct Timings {
    units: Vec<UnitTiming>,
}

/// Outcome, then milliseconds: total, preprocess, lookup, place, compile,
/// remote run.
type UnitTiming = (String, [u64; 6]);

impl Timings {
    pub fn parse(log: &str) -> Self {
        let units = log
            .lines()
            .filter_map(|line| line.strip_prefix("timing\t"))
            .filter_map(|rest| {
                let mut fields = rest.split('\t');
                let outcome = fields.next()?.to_owned();
                let mut values = [0_u64; 6];
                for value in &mut values {
                    *value = fields.next()?.parse().ok()?;
                }
                Some((outcome, values))
            })
            .collect();
        Self { units }
    }

    pub fn report(&self) -> Option<String> {
        if self.units.is_empty() {
            return None;
        }
        let phase = |label: &str, select: &dyn Fn(&UnitTiming) -> Option<u64>| {
            let mut values: Vec<u64> = self.units.iter().filter_map(select).collect();
            if values.is_empty() {
                return None;
            }
            values.sort_unstable();
            let total: u64 = values.iter().sum();
            Some(fusion_i18n::t!(
                "  {label}: median {} ms, total {:.1} s ({} units)",
                "  {label}: mediana {} ms, total {:.1} s ({} unidades)",
                values[values.len() / 2],
                total as f64 / 1000.0,
                values.len()
            ))
        };
        let remote = |unit: &UnitTiming| unit.0 == "remote";
        let lines: Vec<String> = [
            phase(&fusion_i18n::t!("whole unit", "unidad completa"), &|unit| {
                Some(unit.1[0])
            }),
            phase(
                &fusion_i18n::t!(
                    "preprocessing and fingerprint",
                    "preprocesar y calcular la huella"
                ),
                &|unit| Some(unit.1[1]),
            ),
            phase(
                &fusion_i18n::t!("cache lookup", "buscar en la caché"),
                &|unit| Some(unit.1[2]),
            ),
            phase(
                &fusion_i18n::t!("compiling here", "compilar aquí"),
                &|unit| matches!(unit.0.as_str(), "here" | "local").then_some(unit.1[4]),
            ),
            phase(
                &fusion_i18n::t!(
                    "waiting for the Master's answer",
                    "esperar la respuesta del Master"
                ),
                &|unit| (unit.0 != "hit" && unit.0 != "local").then_some(unit.1[3]),
            ),
            phase(
                &fusion_i18n::t!("compiling on a Worker", "compilar en un Worker"),
                &|unit| remote(unit).then_some(unit.1[5]),
            ),
            phase(
                &fusion_i18n::t!(
                    "transfer and queue (answer minus compiling there)",
                    "transferencia y cola (respuesta menos compilar allí)"
                ),
                &|unit| remote(unit).then(|| unit.1[3].saturating_sub(unit.1[5])),
            ),
        ]
        .into_iter()
        .flatten()
        .collect();
        Some(fusion_i18n::t!(
            "fusion: where the time went (E1):\n{}",
            "fusion: en qué se fue el tiempo (E1):\n{}",
            lines.join("\n")
        ))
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
/// What `make -j$FUSION_JOBS` reads: units that can compile at once.
pub const JOBS_ENV: &str = "FUSION_JOBS";

/// Runs `command` with its compiler calls through Fusion; `jobs` (units
/// that can compile at once, for `-j`) is given to it as [`JOBS_ENV`];
/// `trees`, whether a Worker takes units as file trees, as
/// [`crate::TREES_ENV`].
pub async fn run(
    command: Vec<OsString>,
    master: Option<PathBuf>,
    jobs: usize,
    trees: bool,
) -> Result<i32> {
    let Some(program) = command.first() else {
        bail!(
            "{}",
            fusion_i18n::t!(
                "nothing to run: fusion build -- <command> (for example: fusion build -- make -j8)",
                "nada que ejecutar: fusion build -- <comando> (por ejemplo: fusion build -- make -j8)"
            )
        );
    };
    let exe = std::env::current_exe().with_context(|| {
        fusion_i18n::t!(
            "finding the Fusion executable",
            "buscando el ejecutable de Fusion"
        )
    })?;
    let masquerade = tempfile::Builder::new()
        .prefix("fusion-build-")
        .tempdir()
        .with_context(|| {
            fusion_i18n::t!(
                "creating a temporary directory",
                "creando una carpeta temporal"
            )
        })?;
    let dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    // Also the compilers with a version or a target in their name that
    // PATH has (`gcc-12`, `x86_64-linux-gnu-gcc`): `make CC=gcc-12`.
    let mut names: std::collections::BTreeSet<String> = MASQUERADE_NAMES
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    for dir in &dirs {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if let Some(name) = entry.file_name().to_str() {
                if compiler::is_compiler_name(name) {
                    names.insert(name.to_owned());
                }
            }
        }
    }
    for name in &names {
        std::os::unix::fs::symlink(&exe, masquerade.path().join(name))
            .with_context(|| format!("creating the {name} link"))?;
    }
    let log = masquerade.path().join("compilations.log");
    fs::write(&log, b"").with_context(|| {
        fusion_i18n::t!(
            "creating the build log",
            "creando el registro de la compilación"
        )
    })?;
    let path = std::env::join_paths(std::iter::once(masquerade.path().to_path_buf()).chain(dirs))
        .with_context(|| fusion_i18n::t!("building PATH", "preparando el PATH"))?;

    // What the last builds here compiled: the expensive units the build
    // will ask for again start now (distributed builds only: the other
    // nodes take them while this machine starts the build).
    // Without a cache directory (no HOME) the build runs as it is.
    let cache_root = Cache::default_root();
    let history_path = match (&cache_root, std::env::current_dir()) {
        (Ok(root), Ok(project)) => Some(history::path(root, &project)),
        _ => None,
    };
    let _running = cache_root
        .as_deref()
        .ok()
        .and_then(ahead::hold_build_marker);
    let mut started_ahead = Vec::new();
    if let (Some(history_path), Some(_)) = (&history_path, &master) {
        let slots = std::thread::available_parallelism().map_or(1, usize::from);
        let options = ahead::Options {
            exe: exe.clone(),
            master: master.clone(),
            color: std::io::IsTerminal::is_terminal(&std::io::stderr()),
            idle: false,
            trees,
        };
        let expensive = History::load(history_path).expensive_out_of_date(slots);
        for unit in &expensive {
            match ahead::spawn(unit, &options) {
                Ok(running) => started_ahead.push(running),
                Err(error) => eprintln!(
                    "{}",
                    fusion_i18n::t!("fusion build: {error:#}", "fusion build: {error:#}")
                ),
            }
        }
        if !started_ahead.is_empty() {
            let units: Vec<_> = started_ahead
                .iter()
                .map(|running| running.unit.clone())
                .collect();
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "fusion build: {} expensive unit(s) out of date since the last build start now: {}.",
                    "fusion build: {} unidad(es) costosas desfasadas desde la última compilación empiezan ahora: {}.",
                    units.len(),
                    ahead::describe(&units)
                )
            );
        }
    }

    let mut child = tokio::process::Command::new(program);
    child
        .args(&command[1..])
        .env("PATH", path)
        .env(MASQUERADE_ENV, masquerade.path())
        .env(LOG_ENV, &log)
        .env(JOBS_ENV, jobs.max(1).to_string());
    match &master {
        Some(socket) => child.env(MASTER_ENV, socket),
        None => child.env_remove(MASTER_ENV),
    };
    if trees && master.is_some() {
        child.env(crate::TREES_ENV, "1");
    } else {
        child.env_remove(crate::TREES_ENV);
    }
    let mut child = child
        .spawn()
        .with_context(|| format!("running {}", program.to_string_lossy()))?;
    // Ctrl+C reaches the build itself (same terminal): wait for it to stop
    // instead of leaving it running without its compiler links.
    let status = loop {
        tokio::select! {
            status = child.wait() => break status.with_context(|| fusion_i18n::t!("waiting for the build", "esperando a la compilación"))?,
            _ = tokio::signal::ctrl_c() => {}
        }
    };

    // What the build did not ask for is not needed.
    drop(started_ahead);
    let log = fs::read_to_string(&log).unwrap_or_default();
    let summary = Summary::parse(&log);
    if let Some(report) = summary.report() {
        eprintln!("{report}");
    }
    if std::env::var_os("FUSION_TIMINGS").is_some_and(|value| !value.is_empty() && value != "0") {
        if let Some(report) = Timings::parse(&log).report() {
            eprintln!("{report}");
        }
    }
    let units = ahead::units_in_log(&log);
    if let (Some(history_path), false) = (&history_path, units.is_empty()) {
        let mut history = History::load(history_path);
        history.merge(units);
        if let Err(error) = history.save(history_path) {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "fusion: could not save the build history: {error:#}",
                    "fusion: no se pudo guardar el historial del build: {error:#}"
                )
            );
        }
    }
    // The build's own result is what counts: problems trimming the cache
    // are reported, never turned into a failed build.
    match (cache_root, max_cache_bytes()) {
        (Ok(root), Ok(max)) => {
            // Again now that every compiler ended: what these nodes sent
            // after they were caught.
            for node in summary.mismatches.keys() {
                let _ = Cache::open(root.clone()).forget_received(node);
            }
            if let Err(error) = Cache::open(root).trim(max) {
                eprintln!(
                    "{}",
                    fusion_i18n::t!(
                        "fusion: could not trim the cache: {error:#}",
                        "fusion: no se pudo recortar la caché: {error:#}"
                    )
                );
            }
        }
        (_, Err(error)) | (Err(error), _) => {
            eprintln!(
                "{}",
                fusion_i18n::t!(
                    "fusion: the cache was not trimmed: {error:#}",
                    "fusion: la caché no se recortó: {error:#}"
                )
            );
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
    fn where_the_time_went_is_summarised() {
        let timings = Timings::parse(
            "timing\thit\t12\t10\t2\t0\t0\t0\n\
             timing\tremote\t900\t40\t1\t850\t0\t700\n\
             timing\there\t600\t30\t1\t20\t540\t0\n\
             timing\tbroken\t1\n",
        );
        assert_eq!(timings.units.len(), 3);
        let report = timings.report().expect("report");
        assert!(
            report.contains("whole unit: median 600 ms, total 1.5 s (3 units)"),
            "{report}"
        );
        assert!(report.contains("compiling here: median 540 ms"), "{report}");
        assert!(
            report
                .contains("waiting for the Master's answer: median 850 ms, total 0.9 s (2 units)"),
            "{report}"
        );
        assert!(
            report.contains("compiling on a Worker: median 700 ms"),
            "{report}"
        );
        assert!(
            report.contains("transfer and queue (answer minus compiling there): median 150 ms"),
            "{report}"
        );
        assert_eq!(Timings::parse("hit\ta.c\n").report(), None);
    }

    #[test]
    fn the_log_is_summarised() {
        let summary = Summary::parse(
            "hit\ta.c\ndirect\nhit\tb.c\nmiss\t120\tc.c\npassthrough\tnot a compilation\n\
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
                alone: 0,
                shared: 0,
                direct: 1,
                trees: 0,
                trees_unusable: 0,
                verified: 0,
                mismatches: Default::default(),
                unchecked: Default::default(),
            }
        );
        let report = summary.report().expect("report");
        assert!(
            report.contains("; 1 found in the cache without preprocessing"),
            "{report}"
        );
        assert!(
            report.contains("6 compilations: 2 from the cache, 1 compiled"),
            "{report}"
        );
        assert!(report.contains("1 with errors"), "{report}");
        assert!(report.contains("2 without the cache"), "{report}");
        assert_eq!(Summary::parse("passthrough\tx\n").report(), None);
        // From the Master's cache: counted, and said apart from this
        // machine's cache.
        let report = Summary::parse("hit\ta.c\nshared\tb.c\nshared\tc.c\nmiss\t5\td.c\n")
            .report()
            .expect("report");
        assert!(
            report.contains(
                "4 compilations: 1 from the cache, 2 from the Master's cache, 1 compiled"
            ),
            "{report}"
        );
        // The Master said nobody could help: said once, with what to do.
        let report = Summary::parse("alone\ta.c\nmiss\t5\ta.c\nalone\tb.c\nmiss\t5\tb.c\n")
            .report()
            .expect("report");
        assert_eq!(
            report.matches("no other machine could take units").count(),
            1
        );
        assert!(
            report.contains("fusion worker join --compile-units"),
            "{report}"
        );
        // Not when some units did go elsewhere (the others were busy).
        let report = Summary::parse("alone\ta.c\nmiss\t5\ta.c\nremote\tt410\tb.c\n")
            .report()
            .expect("report");
        assert!(!report.contains("no other machine"), "{report}");
        let report = Summary::parse(
            "remote\tt410\ta.c\nverified\tt410\ta.c\nremote\tx\tb.c\nmismatch\tx\tb.c\n",
        )
        .report()
        .expect("report");
        assert!(
            report.contains("; 2 checked by compiling them here too, DIFFERENT objects: 1 from x"),
            "{report}"
        );
        // Everything of the node that failed was checked: nothing to repeat.
        assert!(report.contains("x returned a wrong object"), "{report}");
        assert!(!report.contains("build again"), "{report}");
        // Not here: one of its objects came straight, another from the
        // Master's cache; those of the other nodes do not count.
        let report = Summary::parse(
            "remote\tx\ta.c\nmismatch\tx\ta.c\nremote\tx\tb.c\nshared\tc.c\tx\nremote\tt410\td.c\n",
        )
        .report()
        .expect("report");
        assert!(
            report.contains("2 object(s) of x that nobody checked"),
            "{report}"
        );
        let report = Summary::parse("miss\t5\ta.c\nremote\tt410\tb.c\nremote\tt410\tc.c\n")
            .report()
            .expect("report");
        assert!(
            report.contains("3 compilations: 0 from the cache, 3 compiled (1 here, 2 on t410)"),
            "{report}"
        );
    }
}
