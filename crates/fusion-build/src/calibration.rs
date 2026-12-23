//! Calibration (design section 3.4): every node compiles the same unit
//! with the same compiler, and the time it takes is its speed factor.
//! Nothing about the hardware is assumed or looked up in a table.
//!
//! The unit is C code generated here, deterministic and without any
//! `#include`, so it is already "preprocessed" and identical on every
//! distribution and C library. It is compiled exactly like a remote unit
//! (`-fpreprocessed -fdirectives-only`), locally or in a Worker's sandbox.

use std::{
    fmt::Write as _,
    fs,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};

use crate::{
    cache::{Cache, write_atomically},
    remote,
};

/// Compiler options of the calibration unit (besides the ones every remote
/// unit gets).
pub const ARGS: &[&str] = &["-O2"];
/// At most this many runs; the fastest counts. Measuring stops early once
/// two runs agree within [`AGREEMENT`]: the first runs may pay for reading
/// the compiler from disk or catch the CPU at a low frequency.
pub const MAX_RUNS: usize = 5;
pub const AGREEMENT: f64 = 0.10;
/// No new run once this much time was spent, so a slow node is not kept
/// busy for long.
pub const TIME_BUDGET: Duration = Duration::from_secs(5);
/// Number of generated functions: enough work to measure well above the
/// noise of starting the compiler, little enough for slow machines (about
/// 0.5 s with GCC 13 on a 2025 laptop; the time grows linearly with it).
const FUNCTIONS: usize = 100;
/// Bumped whenever the generated code changes: old measurements of
/// another unit must not be mixed with new ones.
pub const VERSION: u32 = 1;

/// The calibration unit's source.
pub fn source() -> String {
    let mut out = String::with_capacity(400 << 10);
    let _ = writeln!(
        out,
        "/* Fusion calibration unit v{VERSION}. Generated; do not edit. */"
    );
    out.push_str("typedef unsigned long u64;\ntypedef unsigned int u32;\n");
    // A cheap deterministic generator, so the code varies without being
    // random from one Fusion build to another.
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move |bound: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % bound
    };
    for i in 0..FUNCTIONS {
        let fields = 3 + next(5);
        let _ = writeln!(out, "struct s{i} {{");
        for f in 0..fields {
            let _ = writeln!(out, "  u64 f{f};");
        }
        let _ = writeln!(out, "  u32 v[{}];\n}};", 8 + next(24));
        let _ = writeln!(
            out,
            // Not static: GCC would inline every function called once into
            // the last one, and one giant function makes the time jump
            // around with the size and the GCC version (measured).
            "u64 h{i}(struct s{i} *p, u64 x) {{\n  u64 acc = x ^ {}u;",
            next(1 << 30)
        );
        let _ = writeln!(
            out,
            "  for (u32 k = 0; k < sizeof p->v / sizeof p->v[0]; k++) {{\n    \
             acc = acc * {}u + p->v[k];\n    if (acc & {}u) acc ^= acc >> {};\n    \
             else acc += p->f{} << {};\n  }}",
            2 * next(1 << 20) + 1,
            1 + next(255),
            1 + next(31),
            next(fields),
            next(17)
        );
        let _ = writeln!(out, "  switch (acc % {}) {{", 4 + next(6));
        for case in 0..4 {
            let _ = writeln!(
                out,
                "  case {case}: acc = (acc << {}) | (acc >> {}); p->f{} += acc; break;",
                1 + next(20),
                1 + next(20),
                next(fields)
            );
        }
        let _ = writeln!(out, "  default: acc -= p->f0; break;\n  }}");
        let _ = writeln!(out, "  return acc;\n}}");
    }
    out.push_str("u64 fusion_calibration(u64 x) {\n  u64 total = 0;\n");
    for i in 0..FUNCTIONS {
        let _ = writeln!(
            out,
            "  {{ struct s{i} p = {{0}}; p.f1 = x + {i}; total += h{i}(&p, total ^ x); }}"
        );
    }
    out.push_str("  return total;\n}\n");
    out
}

/// Whether a unit is the calibration unit (the Master uses this to record
/// a node's speed from an ordinary unit result).
pub fn is_calibration(args: &[String], cxx: bool, source: &[u8]) -> bool {
    !cxx && args.iter().map(String::as_str).eq(ARGS.iter().copied()) && {
        let expected = self::source();
        source.len() == expected.len() && source == expected.as_bytes()
    }
}

/// Times the calibration unit with `compiler` on this machine: the fastest
/// of up to [`MAX_RUNS`] runs within [`TIME_BUDGET`], in seconds.
pub fn measure_local(compiler: &Path) -> Result<f64> {
    let work = tempfile::tempdir()?;
    fs::write(work.path().join(remote::input_name(false)), source())?;
    let work_text = work.path().to_str().with_context(|| {
        fusion_i18n::t!(
            "temporary path is not UTF-8",
            "la ruta temporal no es UTF-8"
        )
    })?;
    let args: Vec<String> = ARGS.iter().map(|arg| (*arg).to_owned()).collect();
    let args = remote::compile_args(&args, false, work_text);
    let budget = Instant::now();
    let mut times: Vec<Duration> = Vec::new();
    for _ in 0..MAX_RUNS {
        let started = Instant::now();
        let output = Command::new(compiler)
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("running {}", compiler.display()))?;
        let took = started.elapsed();
        ensure!(
            output.status.success(),
            "{}",
            fusion_i18n::t!(
                "the calibration unit did not compile with {}: {}",
                "la unidad de calibración no compiló con {}: {}",
                compiler.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            )
        );
        times.push(took);
        if stable(&times) || budget.elapsed() >= TIME_BUDGET {
            break;
        }
    }
    Ok(times.iter().min().expect("at least one run").as_secs_f64())
}

/// Whether the fastest two runs agree within [`AGREEMENT`].
pub fn stable(times: &[Duration]) -> bool {
    let mut sorted: Vec<f64> = times.iter().map(Duration::as_secs_f64).collect();
    sorted.sort_by(f64::total_cmp);
    matches!(sorted.as_slice(), [first, second, ..] if second - first <= first * AGREEMENT)
}

/// [`measure_local`], remembered per compiler identity in the cache, so it
/// runs once per compiler version (`fusion cache clear` forgets it).
pub fn local(cache: &Cache, compiler: &Path, identity: &str) -> Result<f64> {
    let dir = cache.root().join("calibration");
    let memo = dir.join(format!("v{VERSION}-{identity}"));
    if let Some(seconds) = fs::read_to_string(&memo)
        .ok()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
    {
        return Ok(seconds);
    }
    let seconds = measure_local(compiler)?;
    if Cache::create_private_dir(&dir).is_ok() {
        let _ = write_atomically(&memo, format!("{seconds}\n").as_bytes(), Some(0o600));
    }
    Ok(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unit_is_deterministic_and_plain() {
        let first = source();
        assert_eq!(first, source());
        // Already preprocessed: no directives, no headers.
        assert!(!first.lines().any(|line| line.trim_start().starts_with('#')));
        assert!(first.len() > 30_000, "{}", first.len());
        let args: Vec<String> = ARGS.iter().map(|arg| (*arg).to_owned()).collect();
        assert!(is_calibration(&args, false, first.as_bytes()));
        assert!(!is_calibration(&args, true, first.as_bytes()));
        assert!(!is_calibration(
            &["-O3".to_owned()],
            false,
            first.as_bytes()
        ));
        let mut other = first.into_bytes();
        other[100] ^= 1;
        assert!(!is_calibration(&args, false, &other));
        // The options pass the Worker's checks.
        assert!(remote::check_remote_args(&args).is_ok());
    }

    #[test]
    fn measuring_stops_when_two_runs_agree() {
        let ms = |values: &[u64]| -> Vec<Duration> {
            values.iter().map(|v| Duration::from_millis(*v)).collect()
        };
        assert!(!stable(&ms(&[1600])));
        assert!(!stable(&ms(&[1600, 900])));
        assert!(stable(&ms(&[1600, 900, 950])));
        assert!(stable(&ms(&[500, 520])));
    }

    #[test]
    fn the_local_compiler_is_timed_and_remembered() {
        let Ok(gcc) = crate::compiler::resolve(std::ffi::OsStr::new("gcc")) else {
            eprintln!("skipped: no gcc");
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = Cache::open(dir.path().join("cache"));
        let seconds = local(&cache, &gcc, "test-identity").expect("calibrate");
        eprintln!("calibration unit with {}: {seconds:.3} s", gcc.display());
        assert!(seconds > 0.0 && seconds < 120.0);
        // Remembered: the same value without compiling again.
        assert_eq!(
            local(&cache, &gcc, "test-identity").expect("again"),
            seconds
        );
    }
}
