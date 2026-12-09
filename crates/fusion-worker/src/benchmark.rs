//! Phase 6: the `benchmark` job type, the same short tests on every machine
//! so the dashboard can compare them. It runs inside the job's limits, so
//! it measures what Fusion can get from the machine, not the whole machine.

use std::{
    hint::black_box,
    io::Write,
    time::{Duration, Instant},
};

/// The job type the dashboard launches.
pub const BENCHMARK_TYPE: &str = "benchmark";
/// The hidden argument that makes the Fusion binary run the tests.
pub const BENCHMARK_ARG: &str = "__fusion-benchmark";
/// Changes when a test changes. Version 2 added the tests after memory
/// copy; the ones of version 1 measure the same as before.
pub const BENCHMARK_VERSION: u32 = 2;
/// The line the Master reads the result from.
pub const RESULT_PREFIX: &str = "FUSION_BENCHMARK ";

/// How long each test runs.
const TEST_TIME: Duration = Duration::from_secs(2);
const MEMORY_BLOCK: usize = 64 * 1024 * 1024;
/// Bigger than any cache, so each step of the chase goes to memory.
const LATENCY_SLOTS: usize = 4 * 1024 * 1024;
const DISK_FILE_BYTES: usize = 128 * 1024 * 1024;
const DISK_CHUNK: usize = 4 * 1024 * 1024;
const ROUNDS: u64 = 1 << 20;

/// Runs the tests and exits when this process was started for them. Each
/// test first prints `[key] what…`: the page shows which one is running.
pub fn maybe_run_benchmark() {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(BENCHMARK_ARG)) {
        return;
    }
    let threads = std::thread::available_parallelism().map_or(1, |count| count.get());
    let step = |key: &str, what: &str| {
        println!("[{key}] {what}…");
        let _ = std::io::stdout().flush();
    };
    step("int1", "Integers, 1 thread");
    let int1 = parallel(1, integer_work);
    step("intn", &format!("Integers, {threads} threads"));
    let intn = parallel(threads, integer_work);
    step("float1", "Floating point, 1 thread");
    let float1 = parallel(1, float_work);
    step("floatn", &format!("Floating point, {threads} threads"));
    let floatn = parallel(threads, float_work);
    step("memory", "Memory copy");
    let memory = memory_copy();
    step("latency", "Memory latency");
    let latency = memory_latency();
    step("sha256", "SHA-256");
    let sha256 = sha256();
    step("zstd", "zstd compression");
    let zstd = zstd();
    step("disk", "Disk write");
    let disk = disk_write().ok();
    let result = serde_json::json!({
        "v": BENCHMARK_VERSION,
        "single_mops": round(int1),
        "multi_mops": round(intn),
        "threads": threads,
        "float_mops": round(float1),
        "float_multi_mops": round(floatn),
        "memory_gbs": round(memory),
        "latency_ns": round(latency),
        "sha256_mbs": round(sha256),
        "zstd_mbs": round(zstd),
        // None when the work directory cannot take the file.
        "disk_write_mbs": disk.map(round),
        // A debug binary is several times slower: not comparable with a release one.
        "build": if cfg!(debug_assertions) { "debug" } else { "release" },
    });
    println!("{RESULT_PREFIX}{result}");
    std::process::exit(0);
}

fn round(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Integer work (xorshift) that fits in cache: the cores, not the memory.
fn integer_work(rounds: u64, seed: u64) -> u64 {
    let (mut x, mut sum) = (seed | 1, 0u64);
    for i in 0..rounds {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        sum = sum.wrapping_add(x.rotate_left((i & 63) as u32));
    }
    sum
}

/// Floating-point work: multiply-adds and a square root per round.
fn float_work(rounds: u64, seed: u64) -> u64 {
    let (mut x, mut y) = (1.0 + seed as f64 * 1e-3, 0.5f64);
    for _ in 0..rounds {
        x = x * 1.000_000_1 + 1e-9;
        y = (y * x + 0.25).sqrt();
    }
    (x + y).to_bits()
}

/// Millions of rounds per second of `work` over `threads` threads together.
fn parallel(threads: usize, work: fn(u64, u64) -> u64) -> f64 {
    let start = Instant::now();
    let done: u64 = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|n| {
                scope.spawn(move || {
                    let mut rounds = 0;
                    while start.elapsed() < TEST_TIME {
                        black_box(work(black_box(ROUNDS), n as u64));
                        rounds += ROUNDS;
                    }
                    rounds
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap_or(0))
            .sum()
    });
    done as f64 / start.elapsed().as_secs_f64() / 1e6
}

/// Runs `step` until the test time is over; returns the times it ran and
/// the seconds taken.
fn timed(mut step: impl FnMut()) -> (u64, f64) {
    let start = Instant::now();
    let mut times = 0;
    while start.elapsed() < TEST_TIME {
        step();
        times += 1;
    }
    (times, start.elapsed().as_secs_f64())
}

/// GB copied per second between two blocks bigger than any cache.
fn memory_copy() -> f64 {
    let source = vec![1u8; MEMORY_BLOCK];
    let mut target = vec![0u8; MEMORY_BLOCK];
    let (times, seconds) = timed(|| {
        target.copy_from_slice(black_box(&source));
        black_box(&mut target);
    });
    (times * MEMORY_BLOCK as u64) as f64 / seconds / 1e9
}

/// Nanoseconds per read when each read needs the previous one (a random
/// cycle through a block bigger than any cache): how far memory is.
fn memory_latency() -> f64 {
    let next = cycle(LATENCY_SLOTS);
    const CHASE: u64 = 1 << 16;
    let mut at = 0u32;
    let (times, seconds) = timed(|| {
        for _ in 0..CHASE {
            at = next[at as usize];
        }
        black_box(at);
    });
    seconds * 1e9 / (times * CHASE) as f64
}

/// Where to go from each slot: one random cycle through all of them
/// (Sattolo's shuffle), so no read can be guessed.
fn cycle(slots: usize) -> Vec<u32> {
    let mut next: Vec<u32> = (0..slots as u32).collect();
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    for i in (1..slots).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        next.swap(i, (x % i as u64) as usize);
    }
    next
}

/// A block of bytes that do not compress to nothing.
fn varied(bytes: usize) -> Vec<u8> {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    (0..bytes)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            // Half text-like, half noise, like build outputs.
            if i % 2 == 0 {
                b'a' + (x % 16) as u8
            } else {
                x as u8
            }
        })
        .collect()
}

/// MB hashed per second on one thread.
fn sha256() -> f64 {
    use sha2::Digest;
    let block = varied(1024 * 1024);
    let (times, seconds) = timed(|| {
        black_box(sha2::Sha256::digest(black_box(&block)));
    });
    (times * block.len() as u64) as f64 / seconds / 1e6
}

/// MB compressed per second on one thread (level 3, as Fusion's cache).
fn zstd() -> f64 {
    let block = varied(1024 * 1024);
    let (times, seconds) = timed(|| {
        black_box(zstd::bulk::compress(black_box(&block), 3).ok());
    });
    (times * block.len() as u64) as f64 / seconds / 1e6
}

/// MB written per second to the job's work directory, synced to the disk.
fn disk_write() -> std::io::Result<f64> {
    let path = std::path::Path::new("fusion-benchmark.tmp");
    let chunk = varied(DISK_CHUNK);
    let start = Instant::now();
    let written = (|| {
        let mut file = std::fs::File::create(path)?;
        for _ in 0..DISK_FILE_BYTES / DISK_CHUNK {
            file.write_all(&chunk)?;
        }
        file.sync_all()
    })();
    let seconds = start.elapsed().as_secs_f64();
    let _ = std::fs::remove_file(path);
    written?;
    Ok(DISK_FILE_BYTES as f64 / seconds / 1e6)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_work_is_not_optimised_away_and_depends_on_its_input() {
        assert_ne!(super::integer_work(1000, 1), super::integer_work(1000, 2));
        assert_ne!(super::float_work(1000, 1), super::float_work(1000, 2));
    }

    #[test]
    fn the_latency_chain_visits_every_slot() {
        let slots = 1000usize;
        let next = super::cycle(slots);
        let (mut at, mut seen) = (0u32, 0);
        loop {
            at = next[at as usize];
            seen += 1;
            if at == 0 {
                break;
            }
        }
        assert_eq!(seen, slots);
    }
}
