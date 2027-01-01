# Computational architecture: cache, cores and predictive compute

*Español: [../arquitectura-computacional.md](../arquitectura-computacional.md)*

How three of Fusion's lines of work fit together, which experiments decide them, what risks they carry and in what order they would be done.

**Status:** in design and research; nothing is implemented. Predictive compute already had its own design and its Phase 0 is approved; this document does not replace it, it integrates it. No part counts as done without a test on the real machines.

| Mark | Means |
| --- | --- |
| **[Fact]** | Checked in Fusion's code, measured on our machines or published |
| **[Hypothesis]** | Plausible, not measured |
| **[Proposal]** | What is planned to be built, researched or decided |

| Component | Document | Role |
| --- | --- | --- |
| **Computational cache (FCC)** | [computational-cache.md](computational-cache.md) | Identify, validate, keep and reuse results of whole jobs |
| **Predictive compute** | [predictive-compute.md](predictive-compute.md) | Produce results before they are asked for, with idle CPU |
| **Core manager (FCM)** | [core-manager.md](core-manager.md) | Make better use of cores: threads, partitioning, interception and research |

## 1. Principles

1. **One result store.** FCC. Predictive compute fills it; it has no other.
2. **One scheduler.** The Master's between machines and the Worker's Resource Manager inside each machine. FCM and predictive compute propose; they do not schedule.
3. **Never a wrong result.** Only a confirmed result with the same key is reused. A bad prediction or a bad adapter can waste work, never hand over something wrong.
4. **Measure before building.** Each part has an experiment that can stop it.
5. **Real hardware.** Nothing counts as done without a test on the ASUS, the X280 or the T410.

## 2. Joint architecture

**[Proposal]**

```mermaid
flowchart TB
  client["Client or adapter<br/>fusion job submit · batches · interceptor"]
  subgraph master [Master]
    key["Key K (FCC)"]
    store["Result store (FCC)<br/>results · executions · interests"]
    pc["Predictive compute<br/>hints, history, budget"]
    sched["Usual scheduler<br/>assign · batches · priorities"]
    cost["Cost model (FCM)"]
  end
  subgraph worker [Worker]
    rm["Resource Manager<br/>cgroups · owner's reserve"]
    run["Sandbox<br/>(closed root if cacheable)"]
    threads["Threads (FCM A1)"]
  end
  files["File store<br/>by SHA-256 (exists)"]
  client --> key
  key -- "confirmed" --> client
  key -- "does not exist" --> sched
  pc -- "speculative job" --> sched
  cost --> sched
  sched --> rm
  rm --> threads --> run
  run -- "outputs" --> files
  run -- "result" --> store
  store -. manifest .-> files
```

**Who decides what:**

| Decision | Who |
| --- | --- |
| A computation's identity and whether a result may be reused | FCC (Master) |
| What to compute ahead of time | Predictive compute (Master) |
| Where and when each job runs | Master's scheduler |
| In how many pieces or threads, and where (inline, cores or Workers) | FCM proposes; the scheduler decides |
| How much CPU and memory is used on a machine | Worker's Resource Manager |

**Path of a request:**

1. The Master computes K.
2. If K is confirmed and servable, the result is handed over at once.
3. If K is running (speculative too), the request is noted as interested and, if it was speculative, promoted.
4. If it does not exist, the scheduler runs it. FCM proposes how to split it and with how many threads.
5. The result goes into FCC as `unconfirmed`. It only becomes `confirmed` with a second equal run.

## 3. Starting facts

| Fact | Source |
| --- | --- |
| Compilation's shared cache uses a Master key and already serves objects across machines | [shared_cache.rs](../../crates/fusion-master/src/shared_cache.rs) |
| Objects from the ASUS and the T410 have the same machine code; the known differences are one debug string and one object with GCC 16.2 | [results](compilation-results.md) |
| Compilation's sample check verifies 1 in 32 units; the notice to the Master is tested with a real machine made faulty on purpose, which is now left out at the first bad object | [cc.rs](../../crates/fusion-build/src/cc.rs), [ROADMAP](../../ROADMAP.md) |
| The sandbox mounts `/` read-only: `/etc`, `/usr` and `/opt` are readable and have no hash | [sandbox.rs](../../crates/fusion-worker/src/sandbox.rs) |
| 24-frame render: X280 alone, 606 s; X280 + T410, 354 s (1.71×) | Tests of 18-12-2026 |
| A normal job costs ≈ 1.35 s more than starting it directly (≈ 3 %) | Streaming render test |
| Calibration: T410 1.43 s, ASUS 0.44 s | Tests of 11-12-2026 |
| On the ASUS, a systemd scope with `CPUWeight=idle` at the root of the user manager gives all the CPU to the owner | [predictive compute](predictive-compute.md#6-cpu-memory-and-promotion-on-the-worker) |
| Phase 5: a job that does not fit in the Worker's memory goes back to wait without using an attempt | T410 test of 19-12-2026 ([scheduler](scheduler.md)) |

## 4. Experiments

Predictive compute's experiments E0–E8 stay as they are ([section 11](predictive-compute.md#11-validation)). These are the new ones, X1–X12.

### 4.1 Measurement conditions

- At least 5 repetitions; the median and the spread are published.
- The same binaries on the three machines; the version of each program and of the system is recorded.
- On the ASUS, Brave and games closed.
- CPU frequency and temperature are recorded (the T410 reaches 86 °C).
- Results are kept with the script that produced them, so they can be repeated.
- **State of the machines:** experiments that need installing programs, administrator rights or network changes are asked of their owner first. None touches the real Masters and Workers: a test Master and test Workers with separate data are used.

### 4.2 Telling tool substitution from real parallelization

For each application in experiment X7, seven variants are measured:

| Variant | What it is | What it isolates |
| --- | --- | --- |
| **V0** | Original binary with 1 thread forced | Baseline |
| **V1** | Same binary with its threads sized to the budget | Parallelism it already had and did not use |
| **V2** | Same binary, backend swapped (FlexiBLAS or `LD_PRELOAD`), 1 thread | Implementation gain, without parallelism |
| **V3** | Like V2, with N threads | V3/V2 = the backend's parallel factor |
| **V4** | Another tool (pigz for gzip, `xz -T0` for `xz`) | Tool substitution |
| **V5** | V0's original binary split by Fusion, on N cores and on Workers | Real parallelization of the application without changing it |
| **V6** | V0 under Janus/DynamoRIO | Dynamic binary parallelization (research) |

- Total speedup = implementation factor (V2/V0) × parallel factor (V3/V2).
- Each variant states whether its output is **equal in bytes** to V0's or only **equivalent**, and with which comparator.
- Only V1, V5 and V6 count as parallelizing an existing application. V2 and V4 are reported separately.

### 4.3 List

| No. | Experiment | Goal | How it is measured | Criterion | Machines |
| --- | --- | --- | --- | --- | --- |
| **X1** | Repetition | Is the same computation asked for several times? | On a **copy** of the real database: jobs with the same type, version, arguments and input SHA-256. Part of predictive compute's Phase 0 | If almost nothing repeats, FCC is shelved | ASUS (reads the copy only) |
| **X2** | Determinism | Which types give the same output? | Same job ×10 per machine and across machines, varying threads, affinity and time: xz, zstd, ffmpeg, gcc, one Blender frame and one Python script. SHA-256 of each output | List of qualifying types | All three |
| **X3** | Key cost | When does computing K pay off? | Hashing time of 1 MB, 100 MB and 1 GB inputs against the job's duration | Minimum cacheable job size | T410 and ASUS |
| **X4** | Leaks and closed root | What does each program really read, and does it work with a closed root? | `strace -f` (files, time, randomness) and a run with only the package mounted | How many types meet FCC's condition 2 | ASUS |
| **X5** | Environment equivalence | Do Pop!_OS, Mint and Manjaro give the same? | Same type and inputs on the three; compare outputs | Whether the portable environment or the measured equivalence fits better | All three |
| **X6** | Amdahl profile | What is the most that can be gained? | Real time against user time; `perf record` for the fraction inside libz, libblas or libm | Ceiling of V1–V3 per application | ASUS and X280 |
| **X7** | Variants V0–V6 | Where does each speedup come from? | The variants in section 4.2 on 3 or 4 applications (numpy in the Python environment that already exists, gzip, xz, ffmpeg) | If V1, V2 and V5 give under 1.3× on real applications, FCM stays at A1 and A2 | All three |
| **X8** | Oversubscription | What does not sizing threads cost? | OpenMP application in a job with `--cpus 2`: threads = `nproc` against threads = quota | Value of A1 | ASUS and T410 |
| **X9** | Granularity | Where is the crossover between inline, cores and Workers? | Synthetic job with units from 10 ms to 60 s and variable data, in the three places | Cost model thresholds | All three |
| **X10** | Cache layers | Is a hot cache needed? | Looking up and reading results with the kernel's cache cold and warm. Emptying it needs administrator rights: the owner is asked | If lookup or transfer do not dominate, it is not built | ASUS |
| **X11** | Quorum cost | Does confirming pay off? | With X1's data: hits per entry against the extra run. An entry pays for itself with 1 hit and gives a gain with 2 or more | FCC's quota and whether it is worth it | — (calculation) |
| **X12** | Dynamic binary parallelization | What does Janus achieve today on our machines? | Build Janus on DynamoRIO on the ASUS; a simple C loop, then a real tool; speedup and output | Review after 2 weeks: go on, change technique or extend the time. A negative result is published too | ASUS |

### 4.4 Results

**X1, first measurement (19-12-2026)** **[Fact]**. Scripts and outputs in `target/rm/x1/` (`x1.py`, `pngdiff.py`), on read-only copies of the real database and of three test databases.

| Database | Jobs | Distinct recipes | With an earlier completed run of the same recipe | CPU of those repeats |
| --- | --- | --- | --- | --- |
| Real Master | 305 | 250 | 50 (16.4 %) | 15,978 s |
| Tests (`target/rm`) | 1613 | 544 | 1036 (64.2 %) | 37,813 s |

- **The repetition measured does not represent real use.** Almost all of it is tests and benchmarks repeated on purpose (render, `benchmark`, `sleep`, `echo`). With this data, X1 **does not decide** whether FCC pays off with real workloads: a history of real use is needed.
- **With binary equality, FCC would have served nothing.** In the real database, no recipe with two or more completed runs gave the same bytes (0 of 5). In the test ones, 1 of 44.
- **Why Blender renders differ** (an early look at X2, 5 recipes, same `.blend` and Blender 4.5.17):

| Comparison | Pixels different | Largest difference per channel | Metadata |
| --- | --- | --- | --- |
| Same machine (ASUS with ASUS, T410 with T410) | **0** | 0 | `Date` and render times change |
| ASUS against X280 | 3–9 of 230,400 (≤ 0.004 %) | 2 of 255 | Same |
| ASUS against T410 | 42–62 of 230,400 (≤ 0.027 %) | 7 of 255 | Same |

- **What it means for FCC:**
  - On the same machine, Blender is deterministic in pixels: bytes only change because of the PNG metadata. A comparator that ignores those fields (or a render without them) would be enough.
  - Across different CPUs (AMD Ryzen, 8th-gen Intel and 1st-gen Intel) the pixels change slightly. With binary equality, Blender needs an E that includes the CPU class (`hardware_sensitive`). Reuse across CPUs would need a comparator with a tolerance, which is exactly the risk in FCC's section 4.4.
  - Blender stays out of the prototype, as planned (it uses `read_only` folders).

**X1 with a comparator (20-12-2026)** **[Fact]**. Script `target/rm/x1/x1b.py`, on read-only copies of the real database (307 jobs) and of these days' lab database (6558). For every request with an earlier completed run of the same recipe (what a cache would serve), the earlier output is compared with its own at three levels:
- **L0, binary:** the same SHA-256 (what FCC does by default).
- **L1, no metadata:** PNG with the same pixels, even if the date and times change; anything else, binary.
- **L2, tolerance:** PNG with at most 0.05 % of pixels different and no sample off by more than 8/255 (X1 measured 0.027 % and 7/255 across CPUs); `.xz`, `.gz` and `.zst`, the same bytes once decompressed; `.mp4`, the `vq-1` comparator against the recipe's input video.

| Database and type | Comparable repeats | L0 binary | L1 no metadata | L2 tolerance |
| --- | --- | --- | --- | --- |
| Real, Blender | 19 | 0 (0 % of their CPU) | 4 (17 %) | 11 (38 %) |
| Lab, xz in pieces | 3010 | 3010 | 3010 | 3010 |
| Lab, video in segments | 580 | 571 | 571 | 580 |
| Lab, Blender | 61 (304 more whose files are gone) | 0 | 49 | 61 |
| Lab, xz with `{threads}` | 8 | 2 | 2 | 8 |
| Lab, total | 3660 | 3584 (18 % of their CPU) | 3633 (89 %) | 3660 (100 %) |

- **Facts:**
  - Deterministic types (xz with 1 thread) are already served in binary; the comparator adds nothing.
  - Blender is where it changes most: in binary nothing is served; without metadata, what ran on the same machine; with tolerance, across CPUs too. As Blender is the expensive work, the comparator takes the servable CPU from 18 % to 89–100 % in the lab.
  - In the real database, 8 of the 19 Blender repeats do not pass with tolerance. Script `target/rm/x1/x1c.py` (20-12-2026): all 8 are across different machines (ASUS against X280 or T410), and they fail only on the 8/255 limit, in 1 to 3 isolated pixels per image (9, 11 and 19/255). The share of differing pixels never exceeds 0.033 %. Between runs on the same machine, the pixels are equal.
  - **Hypothesis:** they are isolated Cycles noise pixels that come out different on another CPU. A rule allowing a few pixels above 8/255 would accept all 19. The threshold is not changed, because it would be chosen looking at these same data; it needs measuring with other scenes.
- **Limits:** both databases are mostly tests repeated on purpose, and the L2 thresholds were chosen looking at X1's data. A tolerance comparator accepting different pixels is exactly the risk in section 4.4 of FCC.

**X11, cost of the quorum (20-12-2026)** **[Fact, as a calculation]**. Script `target/rm/x1/x11.py`, with the data above. A result is served to another request only once two runs agree (FCC, section 6.2). Two ways to get the second one:
- **Eager:** an extra run right after the first, for every recipe (repeated or not). From the second request on, everything is a hit.
- **Natural:** no extra run. The second request runs anyway and confirms; hits start at the third.

| Database | Level | Recipes with 0 / 1 / 2 / 3+ hits | Eager (net) | Natural (net) |
| --- | --- | --- | --- | --- |
| Real (29 recipes) | L0 | 29 / 0 / 0 / 0 | −2455 s | 0 s |
| Real | L1 | 27 / 1 / 0 / 1 | +221 s | +1356 s |
| Real | L2 | 25 / 1 / 0 / 3 | +3398 s | +3616 s |
| Lab (230 recipes) | L0 | 16 / 1 / 33 / 180 | +2434 s | +4575 s |
| Lab | L1 | 8 / 1 / 37 / 184 | +21,120 s | +21,460 s |
| Lab | L2 | 8 / 1 / 36 / 185 | +23,980 s | +24,313 s |

- **Facts:** with these data, natural confirmation never loses and always gains more than eager. Eager loses on the real database with binary equality (−2455 s): it pays an extra run for every recipe, and almost none repeats.
- **Proposal (not implemented):** confirm with the second natural request, not with an extra run. An eager confirmation would only pay for types known to repeat a lot.
- **Limit:** the same as above. With real usage history, the calculation is repeated with the same script.

**X10, warm cache (20-12-2026)** **[Fact]**. Script `target/rm/x10/x10.py`, on the ASUS (NVMe), over the lab Master (7326 jobs, a 415 MB database), read-only. For the 60 most recent repeated recipes: find the latest run by its recipe in SQLite (no index for it: it scans the table) and read and decompress its files (11.7 MiB in all). First pass right after dropping the kernel's cache (`echo 3 > /proc/sys/vm/drop_caches`, by hand), second at once:

| | Lookup | Read |
| --- | --- | --- |
| Cold cache | 2.3 ms (p95 3.1) | 2.6 ms (p95 3.3) |
| Warm cache | 2.2 ms (p95 2.8) | 2.0 ms (p95 2.5) |

- **Fact:** a hit costs about 5 ms, against about 700 ms to compute an xz piece on the ASUS. Neither the lookup nor the read dominates, so no RAM layer is built.
- **Limits:** mostly small outputs (xz pieces, about 0.2 MiB per hit); no large renders in the sample. It leaves out sending the result over the network, which over Wi-Fi (about 9 MiB/s) would cost more than finding and reading it.

**X2, determinism (19-12-2026)** **[Fact]**. Scripts and data in `target/rm/x2/` (`x2.sh`, `x2b.sh`, `x2_report.py`). The same inputs (checked by SHA-256), 3 repetitions per configuration. The ASUS and the X280 have the same versions of xz 5.4.5, zstd 1.5.5, GCC 13.3 and Python 3.12, with different CPUs (AMD and Intel). The T410 (xz 5.8, zstd 1.5.7, GCC 16.2, ffmpeg 9.0, Python 3.14) switched off halfway; its xz and zstd part was repeated on 19-12-2026.

| Tool | Same machine and configuration | By threads | Across machines |
| --- | --- | --- | --- |
| xz `-6` | Always equal | `-T1` differs from multithreaded. `-T4`, `-T0` and `-T0` with 1 CPU only are equal: it depends on the mode, not the number | ASUS = X280 = T410, **also with another version** (5.8) |
| zstd `-19` | Always equal | `-T1`, `-T4` and `-T0` equal; only `--single-thread` changes | ASUS = X280; T410 (1.5.7) different |
| gcc `-O2` | Always equal | — | ASUS = X280; T410 (another version) different |
| gcc `-O2 -g` | Always equal | — | **All three different**: the working path goes into the debug info |
| gcc `-O2 -g -ffile-prefix-map` | Always equal | — | ASUS = X280 |
| ffmpeg libx264 | Always equal | `threads` 1, 4 and automatic give three different outputs (also with `bitexact`) | ASUS (6.1) ≠ T410 (9.0) |
| Python (order of a `set`) | **Changes on every run** | — | With `PYTHONHASHSEED=0`, equal on the three, also with Python 3.14 |

- **What it means for FCC:**
  - With the **same software**, xz, zstd and gcc give the same bytes on different CPUs. For them a strict E by software is enough, without the CPU class. Blender (floating point, X1) is the opposite case.
  - The **number of threads** (x264) or the **mode** (xz) change the output: they have to be in the recipe, as FCC's section 4.2 proposed.
  - The **working path** changes objects with `-g`: the sandbox's fixed folder (`/tmp/job`) already avoids it inside Fusion.
  - Python's **hash seed** changes the output on every run: it must be fixed, as FCC's condition 3 says.

**X8, too many threads inside a quota (19-12-2026)** **[Fact]**. Script in `target/rm/x2/x8.sh`: an OpenMP program in a transient systemd scope with `CPUQuota=200%` (the same `cpu.max` that `--cpus 2` sets), with as many threads as `nproc` says against 2. 5 repetitions, median.

- **Inside the quota, `nproc` still says 16 (ASUS) and 4 (X280).** A program guided by it makes too many threads. On the T410 (Manjaro, a newer system) it does say 2. **[Hypothesis]** Libraries such as libgomp, which do not use `nproc`, may still ignore the quota: not checked.

| Machine | Load | Threads = `nproc` | Threads = quota (2) | Loss | `nproc` with `OMP_WAIT_POLICY=passive` |
| --- | --- | --- | --- | --- | --- |
| ASUS (8 cores / 16 threads) | Fine-grained (a barrier per step) | 7.53 s (up to 11.40) | 3.96 s | 1.9× (up to 2.9×) | 5.04 s |
| ASUS | Coarse-grained | 4.31 s | 4.00 s | 8 % | 4.30 s |
| X280 (2 cores / 4 threads) | Fine-grained | 5.90 s | 3.73 s | 1.58× | 6.06 s |
| X280 | Coarse-grained | 5.53 s | 3.69 s | 1.50× | 5.49 s |
| T410 (2 cores / 4 threads) | Fine-grained | 4.83 s | 3.85 s | 1.25× | 5.07 s |
| T410 | Coarse-grained | 4.62 s | 3.84 s | 1.20× | 4.61 s |

- **What it means for FCM:**
  - Sizing threads (A1) avoids measured losses from 8 % to 90 %, and up to 2.9× in the worst case, in programs that do not change. Far from the ≈ 90× of the XGBoost case (1 core and many threads), but real with the quotas Fusion already sets.
  - On the X280 and the T410, both with 2 physical cores, even the coarse load loses. **[Hypothesis]** With hyperthreading, 4 threads on 2 physical cores do less work per CPU second, and the quota counts CPU seconds.
  - OpenMP's passive wait only helps with fine grain and on the ASUS: it does not replace setting the threads.
  - With `--cpu-affinity`, `nproc` does see the allowed CPUs; the problem is only with a quota.

**X3, key cost (19-12-2026)** **[Fact]**. Scripts and data in `target/rm/x3/`. SHA-256 with the same library Fusion uses (`sha2` 0.10.9), median of 3 runs.

| Measure | ASUS (Ryzen 7 260, SHA-NI) | X280 (i3-8130U) | T410 (i5 M520) |
| --- | --- | --- | --- |
| SHA-256 in memory | ≈ 2.3 GB/s | ≈ 165 MB/s | ≈ 139 MB/s |
| SHA-256 of a file (in the OS cache) | ≈ 1.6 GB/s | ≈ 150 MB/s | ≈ 136 MB/s |
| 1 GiB file | 0.65 s | 6.8 s | 7.5 s |
| Direct disk read | 2.4 GB/s | 2.3 GB/s | 264 MB/s |

Fingerprint of a whole package (all its files; warm, and cold in brackets where measured):

| Package | ASUS | X280 | T410 |
| --- | --- | --- | --- |
| xz, zstd (3–4 MB) | ≈ 2 ms | ≈ 20–40 ms | ≈ 20–40 ms |
| gcc (66–200 MB) | 0.06 s | 0.43 s | 1.4–1.8 s |
| ffmpeg (215–250 MB) | 0.15 s | — (not installed) | 1.5 s |
| Python standard library (1248–6086 files) | 0.04 s (0.2 s) | 0.9 s (1.8 s) | 1.2 s (4.8 s) |
| Blender (1.27 GB, 5584 files) | 0.75 s (2.1 s) | 8.2 s (10 s) | 8.9 s (12.7 s) |

- **What it means for FCC:**
  - Inputs are **already hashed** at submit (`artifact::hash_file`): the key adds no cost there.
  - The new cost is the package fingerprint on each Worker. It is computed once per type and can be kept while file sizes and dates do not change. Even Blender on the T410 (12.7 s cold) is paid once, not per job.
  - On the laptops, SHA-256 runs at about 140–165 MB/s without SHA instructions: a 1 GiB input costs about 7 s. A cacheable job should take well over that to pay off.
  - The key cost is **not an obstacle** for FCC.

**X4, what each program reads, and a closed root (19-12-2026)** **[Fact]**, ASUS only. Script in `target/rm/x4/x4.py`. Each program runs once under `strace -f` inside a Fusion-like sandbox (read-only root, `/home` and `/tmp` hidden, the same environment). It then runs again in a **closed root**: only the files it opened or checked in that trace (plus their ELF loader), the folders it looked at, and fresh `/tmp`, `/dev` and `/proc`. Outputs are compared (SHA-256; pixels for PNG).

| Program | Paths found | Failed lookups | Closed root | Output |
| --- | --- | --- | --- | --- |
| xz `-6` | 26 | 13 | 21 files, 19 MB | **Equal** |
| zstd `-19` | 9 | 2 | 7 files, 4 MB | **Equal** |
| gcc `-O2 -g -c` | 71 | 145 | 44 files, 59 MB | **Equal** |
| ffmpeg libx264 | 225 | 15 | 217 files, 250 MB | **Equal** |
| Python (`set`, `PYTHONHASHSEED=0`) | 62 | 33 | 51 files, 29 MB | **Equal** |
| Blender (1-frame render) | 674 | 273 | 591 files, 788 MB | **Equal** |

- **Hidden inputs found** (outside the inputs and the package):
  - `/etc/localtime` (Python, Blender); `/etc/passwd`, `/etc/nsswitch.conf` and `/etc/mtab` (Blender); `/etc/gnutls/config` (ffmpeg).
  - `/proc/meminfo`, `/proc/self/status`, `/sys/devices/system/cpu/online` (ffmpeg, Blender): they can change threads or memory per machine.
  - `uname` (Blender) and `getrandom` in all of them (1–4 calls). **[Hypothesis]** They come from library start-up and do not change the output: outputs were equal here, but this is not checked with other inputs.
- **What is used is much less than the package:** Blender opened 788 MB of 1.27 GB, and Python 51 files out of thousands.
- **What it means for FCC:**
  - All six types work with a closed root built from their own trace. FCC's condition 2 is **reachable**.
  - **Limit:** the root came from a single run with a single input. Other inputs can open other files (other Python modules, Blender textures). The root must be the whole declared package, or a list the type declares, not the trace of one run.
  - **A missing file can hang the program, not only make it fail.** In a first attempt, because of a bug in my script, files that are only checked with `stat` were left out. Python failed with a clear error, but Blender sat idle with no CPU use until it was stopped by hand. A closed root needs a time limit.
  - Failed lookups (up to 273 for Blender) are part of the environment too: if a file appears that did not exist before, the result can change.
  - **X280 (19-12-2026):** the same result; the five installed programs (it has no ffmpeg) give the same output in the closed root. On the T410 (with an uninstalled `strace`, taken from Manjaro's signed package), the same with all six.
  - **Another input in the same root (all three machines):** xz, zstd, ffmpeg and Blender (another frame) work and match. **gcc** fails with a `.c` that includes other headers (`stdio.h: No such file or directory`) and **Python** with another script (`No module named 'json'`). This confirms the limit: the root must be the whole declared package, not the trace of one run.
  - Blender's JPEGs change in every render (4 bytes of metadata), like the PNGs: compare pixels.

**X5, environment equivalence (19-12-2026)** **[Fact]**, on all three machines. Scripts in `target/rm/x5/` (`fp.py`, `bundle.py`, `portable.py`); the lists come from X4's closed root, with each file's SHA-256.

*A. Does the environment fingerprint match where the output matches?* "Package" fingerprint: every file of the closed root, without what each machine generates or owns (`/etc/ld.so.cache`, `locale-archive`, `__pycache__`, `/etc/passwd`, `/etc/mtab`, `/etc/nsswitch.conf`, `/etc/localtime`), and a portable program's folder (Blender) written relative.

| Program | Fingerprint ASUS = X280 | Output ASUS = X280 (X2) | T410 |
| --- | --- | --- | --- |
| xz, zstd, gcc | **Equal** | Equal | Different fingerprint; output equal for xz, different for zstd and gcc |
| Python | Different (another `python3` and `libexpat`, same 3.12) | Equal | Different fingerprint; output equal |
| Blender | Its 430 files equal; 3 system libraries different | Different (pixels, from the CPU) | Different fingerprint |

- With every file, removing nothing, no fingerprint matches: `/etc/ld.so.cache` and `locale-archive` change on each machine even with the same software.
- **The fingerprint never matches where the output differs.** Where it is wrong, it errs on the safe side: Python and xz on the T410 would give the same, but the fingerprint does not know it and nothing would be reused.

*B. Portable environment:* the ASUS's closed-root files, packed (from 4 MB for zstd to 59 MB for gcc), copied to the other machines and run in bwrap with nothing of the system but the kernel.

| Program | T410, its own system | T410 and X280, the ASUS's environment | ASUS |
| --- | --- | --- | --- |
| xz | `90a8fa…` | `90a8fa…` | `90a8fa…` |
| zstd | `916e4a…` | `9cd02b…` | `9cd02b…` |
| gcc `-O2 -g` | `a9fb52…` | `68dede…` | `68dede…` |
| Python | `566406…` | `566406…` | `566406…` |

- **With the portable environment, the T410 (Manjaro, GCC 16) gives the same bytes as the ASUS (Pop!_OS, GCC 13)**, also for zstd and gcc, which differ on its own system.
- **What it means for FCC:**
  - A "package" E works as a strict key: safe in everything measured, at the cost of not reusing some cases that would be equal.
  - A portable environment (the same files on every Worker) makes different machines equivalent for programs that do not depend on the CPU: it is the way to reuse across distributions.
  - **Limit:** the bundles came from one input's trace (X4): with other inputs, gcc and Python need the whole package. And it does not fix what depends on the CPU (Blender, X1).

**A1 prototype, threads from the quota (19-12-2026)** **[Fact]**, on all three machines. The Worker gives each job `OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS` and `FUSION_THREADS`, set to the threads it may use: its CPUs (affinity) within the job's CPU limit, rounded down and at least 1 (the same count as for compilation units). With and without the sandbox. Test with a lab Master and lab Workers (`target/rm/a1/a1-hw.sh`): the X8 OpenMP program with `--cpus 2`, 3 runs, median. "Before" is the same job without the variable.

| Machine | Load | With A1 | With A1 and sandbox | Before (threads = `nproc`) | Gain |
| --- | --- | --- | --- | --- | --- |
| ASUS | Fine-grained | 4.06 s (2 threads) | 4.05 s | 6.70 s (16 threads; once 78 s) | 1.65× |
| ASUS | Coarse | 4.05 s | 4.01 s | 4.31 s | 6 % |
| X280 | Fine-grained | 4.67 s (2 threads) | 4.69 s | 6.00 s (4 threads) | 1.28× |
| X280 | Coarse | 4.55 s | 4.55 s | 5.56 s | 1.22× |
| T410 | Fine-grained | 3.86 s (2 threads) | 3.85 s | 4.70 s (4 threads) | 1.22× |
| T410 | Coarse | 3.84 s | 3.84 s | 4.59 s | 1.19× |

- Checksums are the same with and without A1: here the output does not change.
- With A1, the time is X8's good case on all three machines, and the sandbox changes nothing.
- Without A1, the ASUS had one 78 s fine-grained run: the worst case of too many threads.
- **Blender (19-12-2026)** **[Fact]**: Blender does not read those variables and on its own uses every CPU, quota or not. Its adapter now gets `--threads N` before its arguments. A 3-frame render of `orbita.blend` with `--cpus 2`, 3 runs, median (`target/rm/a1/blender-hw.sh`). "Before" is the same lab Worker with the 0.1.4 binary.

| Machine | With A1 (`--threads 2`) | Before (every CPU) | Gain |
| --- | --- | --- | --- |
| ASUS (16 threads) | 28.6 s | 42.9 s | 1.50× |
| X280 (4 threads) | 67.0 s | 123.2 s | 1.84× |
| T410 (4 threads) | 110.3 s | 164.5 s | 1.49× |

  - In both cases Blender uses 1.98–1.99 CPUs on average: the quota is the same, and what changes is the useful work per CPU second.
  - Pixels are **the same** with 2 threads and with every CPU, on each of the three machines (frame 1, 2 renders of each, `target/rm/a1/pxcmp.py`). Between machines the same small differences as in X1 remain (6 and 62 pixels). A1 does not change the image.
- **Other types' arguments (19-12-2026)** **[Fact]**: `{threads}`, in any argument, becomes that number. Tested on all three machines with an `sh -c` type that calls `xz -T{threads} -vv`: with `--cpus 1`, `2` and `3`, the job sees `threads=1`, `2` and `3`, and xz says "Using up to 2 threads" and "3 threads" (with 1, xz does not say it).
- **Still missing:** programs that count CPUs on their own.

**X7, variants on real programs (19-12-2026)** **[Fact]**, on all three machines. Script in `target/rm/x7/x7.sh`, summary with `target/rm/x7/report.py`.
- **Inputs:**
  - gzip and xz compress a 64 MiB text made with a fixed seed (`make_data.py`).
  - ffmpeg re-encodes a 37 MB video with libx264 (`-preset medium`). The X280 has no ffmpeg.
- **How it was measured:** 3 runs, median. The ASUS's first round overlapped with Rust tests, so it was discarded and run again. It was later found that 19 processes from those tests were still alive during the rerun, almost idle (about 1 % CPU each, some 0.2 CPUs in all): they may take a little from n=16.
- **Variants:**
  - gzip: V4 = pigz; V5 = the file cut in n parts, one gzip per part at once, giving a multi-member gzip.
  - xz: V1 = `-Tn`; V5 = n parts, one `xz -T1` per part.
  - ffmpeg: V1 = `-threads n`; V5 = n time segments at once, joined without re-encoding.
- **Not measured here:** V5 spread over Workers and V6 (both further below). V2 and V3 only with numpy and only on the ASUS (below).

Best speedup over V0, with the number of threads or parts (n) where it happens:

| Program | Variant | ASUS (16 threads) | X280 (4 threads) | T410 (4 threads) |
| --- | --- | --- | --- | --- |
| gzip (V0: 1.30 / 2.89 / 2.60 s) | V4 pigz | 9.01× (n=16) | 2.52× | 1.86× |
| gzip | V5 parts | 5.82× (n=16) | 2.38× | 1.74× |
| xz (V0: 51.2 / 60.6 / 65.6 s) | V1 `-Tn` | 3.17× (n=16) | 2.36× | 2.09× |
| xz | V5 parts | 16.47× (n=16) | 3.17× | 2.78× |
| ffmpeg (V0: 19.0 / — / 53.0 s) | V1 `-threads n` | 5.97× (n=16) | — | 1.67× |
| ffmpeg | V5 segments | 6.21× (n=8) | — | 1.69× |

- **Facts:**
  - The criterion in table 4.3 is met: V1 and V5 give more than 1.3× in all three programs on all three machines.
  - With n > 1, the bytes **differ** from V0 in every variant.
    - gzip and xz: decompressing gives back the exact original (**equivalent** output).
    - ffmpeg: the video is a different one. With the `vq-1` comparator (below) it is **equivalent** in V1, V5, the Fusion batch and V1 made on the T410.
    - With n=1, gzip's V5 differs only by the file name stored in the header.
  - xz V1 levels off at about 2.6–3.2× on the ASUS. With `-6`, xz cuts the input in 24 MiB blocks, and 64 MiB gives only 3 blocks: the limit is the input size.
  - xz V5's 16.47× on the ASUS is not only parallelism. Total CPU drops to 0.86× of V0: each small part costs less to compress. **Not measured:** whether the final file is larger.
  - On the laptops, the ceiling is between 1.7× and 3.2×.
- **Hypotheses (not checked):**
  - The serial fraction from the Amdahl fit (0.00–0.41) mixes real serial code with hyper-threads, which are not full cores.
  - On the T410, ffmpeg gives 0.38–0.41: this may come more from the CPU than from the program.

**X7 with numpy, swapping the BLAS without touching the program (19-12-2026)** **[Fact]**, on the ASUS only. Script in `target/rm/x7/blas/np_bench.py`: the product of two 1500×1500 matrices and a `linalg.solve` of the same size, with fixed-seed inputs, 3 runs, median.
- **Variants:**
  - V0 = the system numpy (1.26.4) with the reference BLAS, which uses one thread.
  - V2 and V3 = the same numpy and the same Python, with OpenBLAS 0.3.26 put first through `LD_LIBRARY_PATH` and `OPENBLAS_NUM_THREADS=n`.
  - OpenBLAS comes from the Ubuntu package, downloaded with apt (signature checked) and extracted to a test folder, not installed in the system.

| Variant | Product | `solve` | Against V0 (product / `solve`) |
| --- | --- | --- | --- |
| V0, reference BLAS | 1.460 s | 2.475 s | 1× |
| V2, OpenBLAS with 1 thread | 0.099 s | 0.199 s | 14.7× / 12.4× |
| V3, n=2 | 0.052 s | 0.118 s | 28× / 21× |
| V3, n=4 | 0.028 s | 0.072 s | 52× / 34× |
| V3, n=8 | 0.027 s | 0.060 s | 54× / 41× |
| V3, n=16 | 0.051 s | 0.176 s | 29× / 14× |

- **Facts:**
  - Almost all the speedup comes from the change of implementation (V2/V0, 12× to 15×). The parallel factor (V3/V2) is 3.5× for the product and 2.8× for `solve` with 4 threads.
  - 16 threads are worse than 8: with matrices of this size, more threads do not pay off.
  - The bytes are **not** the same as V0. The largest relative difference is between 1.3·10⁻¹² and 3.3·10⁻¹¹ (output **equivalent** within a tolerance, not equal).
  - With the same number of threads, the result repeats byte for byte (2 runs each with 1, 4 and 8 threads). With a different number of threads, the bytes change.
- **What it means for FCC [Fact]:** with OpenBLAS, the bytes depend on the number of threads. With A1 that number comes from `--cpus`, so the same numpy job gives different bytes depending on its CPU limit. For a strict key, E must include the threads A1 gives.
- **Not measured:** other sizes, the laptops, and whether the difference matters to a real program.

**X6, Amdahl profile (19-12-2026)** **[Fact]**, with a sampler instead of `perf`. `perf` is not on the ASUS or the T410, and on the X280 it is blocked (`perf_event_paranoid=4`); changing that needs sudo.
- **How it was measured:** `target/rm/x7/sample.py` starts the program under gdb and stops it every 10 ms to record the library and function it is in. Each program runs with one thread (V0). With xz, sampling makes the run about 10 % longer (67.0 s against a median of 60.6 s in X7).
- **Limit of the method:** it only sees the thread that receives the signal. In ffmpeg, decoding in other threads may not show.

| Program | Machine | Samples | Where the time is |
| --- | --- | --- | --- |
| xz `-6 -T1` | X280 | 6568 | 99.8 % liblzma |
| gzip `-6` | X280 | 282 | 96.1 % gzip itself (the compressor is built in), 3.2 % libc |
| ffmpeg libx264 | ASUS | 2210 | 98.9 % libx264 (58.9 % in `x264_8_trellis_coefn` alone) |

- **Fact:** in all three programs almost all the time is in a single library or in the binary itself. So the ceiling for swapping the library (V2/V3) is practically the whole run time.
- **Hypotheses:**
  - That ceiling only helps if a faster or threaded version of the library exists that gives equivalent output. For liblzma and libx264, the programs already have their own threads (V1).
  - V2/V3 makes most sense where the library can be swapped without touching the program, like numpy's BLAS. That is not measured yet.

**V5 across Workers: a Fusion batch spread out (19-12-2026)** **[Fact]**. Normal batches (`--range`, no new code), with a sandboxed type per piece, in the lab on all three machines (`target/rm/v5/`). Each piece with `--cpus 1 --memory 256M`. Time from sending the batch until it is seen finished (`v5.sh`).
- **Types:**
  - `xzpart I N`: compresses piece I of N of the file with `xz -T{threads}`. The pieces together are a multi-stream xz.
  - `vpart A B`: encodes seconds A to B of the video with libx264. Only on the ASUS and the T410, because the X280 has no ffmpeg.

| Work | One piece, 1 thread (V0) | Batch on the ASUS only | Batch on the Workers | Result |
| --- | --- | --- | --- | --- |
| xz, 64 MiB in 32 pieces | 51.2 s | 3.2 s (16×) | 2.8 s (18×; the laptops do 6) | Decompresses the same; 2.7 % larger |
| xz, 256 MiB in 128 pieces | not measured | 13.6–13.9 s | 11.0–11.5 s (the laptops do 28–30) | Decompresses the same |
| ffmpeg, 40 s in 20 segments of 2 s | 16.9 s | 3.0–3.4 s (5.0–5.6×) | 5.6–6.3 s (ASUS + T410) | 1200 frames, PSNR 44.18 dB (V0: 44.25 dB) |

- **Facts:**
  - The batch on the ASUS matches cutting the file by hand (3.1 s in X7): Fusion adds almost no cost.
  - The laptops add 12 % with 64 MiB and 20–25 % with 256 MiB.
  - With the video they make it slower. The ASUS ends its 17 segments at about 2.3 s, and the T410's 3 take 4–5 s. Copies of a slow piece start once it has run twice the batch's mean, so they came late (at 4.4 s).
- **Two bugs found and fixed (tested on the ASUS):**
  - Each piece copied its input files: 32 pieces of 64 MiB are 2 GiB of writes. While the disk flushed them, a Master fsync took up to 6.7 s, and a batch of 32 one-second pieces took 3.2 to 16.7 s. Now, in a sandboxed type, the piece sees the cached file (a hard link, mounted read-only): 2.7–2.8 s, and the worst fsync, 7 ms.
  - With `--node`, from 64 jobs at once the Worker rejected the rest for good, and the batch never ended. Now they wait again.
- **Slow Worker, fixed (19-12-2026, on all three machines):** the Master now counts how many pieces each Worker runs at once (its budget divided by what a piece asks for). A Worker that has not done any piece of the batch yet is estimated from its benchmark (`single_mops`), so a slow Worker gets no piece in the first round either. Without a benchmark it gets pieces, as before.
  - ffmpeg, 20 segments: 3.7 s, all on the ASUS (before 5.6–6.3 s; ASUS only with `--node`: 3.0 s).
  - xz, 32 pieces: 3.4 s, all on the ASUS (before 2.8 s with the laptops; ASUS only: 3.4–3.5 s today). That 12 % is lost: the estimate expects the laptops to end later.
  - xz, 128 pieces: 10.8–11.0 s, the laptops still do 23–24. Decompresses the same.
- **Last round and estimate from history (19-12-2026, on all three machines):**
  - The extra 0.7 s with the video was not the Master (about 65 ms pass between a piece ending and the next being given). It was the rounds: 20 segments on 16 slots leave 4 for a second round, with 12 cores idle. With `--node` all 20 ran at once.
  - Now, when the pieces left do not fill a Worker's CPU budget, they run beside the ones it already has, over that budget. The Worker's `jobs` group still caps the total at the budget, and memory is checked the same way. Copies of slow pieces do not use this.
  - Video: 3.1–3.2 s (once 3.6 s); with `--node`, 3.0 s. The last 4 segments start at 0.2 s instead of 2.1 s. 1200 frames, PSNR 44.18 dB.
  - To estimate a Worker without a measurement, the Master first looks at how long it took in earlier batches of the same type, next to the other Workers of that batch. Without history it uses the benchmark. With xz the benchmark says the T410 is 2.7 times slower; in reality, 1.6.
  - xz, 32 pieces: the T410 now does 2–3 pieces and ends before the ASUS, but the batch stays at 3.2–3.3 s (2.8 s in the database, the same as the ASUS alone). The X280 got none: the lab history had old, different test batches where it looked slower.
  - After deleting those batches (copy in `target/rm/master/fusion.sqlite3.bak-history`), both laptops got pieces: 3.0–3.1 s. But once it took 4.2 s. At the start of the batch, the Master measured each Worker by how long its piece had been running, so the last to start (the X280) looked the fastest, kept the last 3 pieces and ended at 3.8 s. Fixed: until a Worker completes a piece of the batch, its estimate counts, and how long its piece has run only as a minimum.
  - With the fix, after turning the machines on again: xz in 32 pieces in 3.2–3.4 s over 6 runs, no spikes; the T410 does 3. The X280 gets none: the Master thinks it must send it 64 MiB over Wi‑Fi (about 7 s) and prefers the Workers where files arrive first. In fact the X280 already had the input cached (see below). Video: 3.2–3.3 s, PSNR 44.18 dB. xz in 128 pieces: 11.4 s.
- **File arrival in placement (19-12-2026, on all three machines):**
  - The X280 did have the input in its cache. The Master did not know: it always counted 7 s to send it 64 MiB over Wi‑Fi, so it put it last, and when its turn came it was already "too slow".
  - Now the Master assumes a Worker has a file if it completed a job with it. Then it does not count sending it. If the Worker has already removed it from its cache (it keeps 5 GiB at most), it downloads it again: it is only slower.
  - A Worker that has not started any piece of the batch gets the time to receive the input added. Only once a piece has completed, because before that how long a piece takes in seconds is unknown.
  - xz, 32 pieces: 3.0–3.3 s over 6 runs (before 3.2–3.4 s); the T410 does 2–3 pieces and the X280, 2–3. Video: 3.1–3.6 s (with `--node`, 3.16 s the same day: noise). xz, 128 pieces: 11.0 s. Decompresses the same.
- **`vq-1` comparator for video (19-12-2026)** **[Fact]**. Script `target/rm/x7/vcompare.sh`. A lossy video is equivalent to V0 if it has the same resolution, frame rate and frame count, and against the original its PSNR drops by at most 0.5 dB and its SSIM by at most 0.005.

| Output (720p, 40 s, 1200 frames) | PSNR / SSIM against the original | Against V0 | vq-1 |
| --- | --- | --- | --- |
| V0, 1 thread (ASUS) | 44.25 dB / 0.9946 | — | reference |
| V1, 16 threads (ASUS) | 44.28 / 0.9946 | 43.20 / 0.9943 | equivalent |
| V5, 8 segments (ASUS) | 44.21 / 0.9945 | 43.87 / 0.9952 | equivalent |
| Fusion batch, 20 segments | 44.18 / 0.9945 | 43.32 / 0.9945 | equivalent |
| V1, 4 threads (T410) | 44.25 / 0.9946 | 44.83 / 0.9961 | equivalent |
| crf 35 (control) | — | 36.80 / 0.9787 | not equivalent |
| 30 s instead of 40 (control) | — | — | not equivalent |

  - **Limit:** the video is synthetic (`testsrc2`). The thresholds are our choice, not a standard.
- **First round and file arrival (19-12-2026, on all three machines):** before a piece completes, how long one takes in seconds is unknown. A Worker whose files take over 1 s longer to arrive than on the soonest one waits for that first piece; after that, sending to it is weighed with the rest. If all take about as long, none waits.
  - With 64 MiB new to both laptops: the X280 waits ("its files take about 7 s to arrive there") and gets no piece; the T410, on cable, does 5–6. The batch takes 4.0–4.9 s. **Estimated, not measured:** if the X280 got pieces, it would end at about 9 s.
  - The ASUS gets 26–27 pieces and no more because of memory: each piece reserves its `--memory` (256 MiB) in the free RAM, less the owner's reserve.
- **Still missing:**
  - Measuring with the laptops as the main Workers.
  - Measuring with the laptops as the main Workers.

**V6, dynamic binary parallelisation with Janus (19/20-12-2026)** **[Fact]**, on all three machines. Scripts in `target/rm/v6/`.
- **Setup:**
  - Janus (University of Cambridge, 2022 version) with the DynamoRIO 7.0 RC1 it bundles. That DynamoRIO crashes with Pop!_OS's glibc 2.39, and does not understand AVX-512 (the ASUS has it), which glibc uses in functions such as `memset`.
  - So the programs are built from source with musl, static, non-PIE and with symbols: gzip 1.13, xz 5.4.6 (with liblzma inside) and x264 (stable branch, no assembly). Janus does not analyse stripped PIE binaries either, like the distributions' ones.
  - Janus' analysis and plan run in an Ubuntu 18.04 container (`target/rm/v6/docker`). To measure, the `target/rm/v6/pkg` package (18 MB: DynamoRIO, Janus with Ubuntu 18.04's libraries next to it, the binaries and their plans) runs the same on all three machines, without a container.
  - x264 instead of ffmpeg: by X6, ffmpeg spends 98.9 % of its time in libx264. Input: the first 10 seconds of the test video (300 720p frames, y4m), `--preset medium`.
- **Janus works on its own tests (Polybench, loops already chosen, ASUS):** `jacobi-2d` goes from 1.40 s to 0.43 s with 8 threads (3.3×); `2mm`, from 1.39 to 0.97 s with 4 (1.4×). Their output was not checked (those binaries do not print it).
- **Which loops it picks:**
  - Quick mode (static analysis only): every loop it thinks parallel (58 in gzip). gzip hangs even with 1 MB; xz gives a **wrong** output with 1 thread and hangs with 4. This mode is not safe.
  - Full path (`jpar_all`: coverage, a plan with real dependences on a small input, parallelisation):
    - gzip and xz: **0 loops**. The ones doing the work have memory dependences across iterations: `deflate` in gzip (96 % of the time) and `coder_run` in xz (99 %).
    - x264: **14 loops**, short ones (16 iterations: `sad` block comparisons, `hpel_filter`). The frame loop (98 %) and `slice_write` (79 %) have dependences.

| Program | Machine | V0 | V6, 1 thread | V6, 4 threads | Bytes |
| --- | --- | --- | --- | --- | --- |
| gzip, 64 MiB | ASUS | 1.26 s | 1.44 s (0.88×) | 1.44 s (0.88×) | same |
| gzip | X280 | 2.63 s | 2.93 s (0.90×) | 2.95 s (0.89×) | same |
| gzip | T410 | 2.73 s | 3.21 s (0.85×) | 3.30 s (0.83×) | same |
| xz, 64 MiB | ASUS | 52.2 s | 52.6 s (0.99×) | 49.0 s (1.07×, noise) | same |
| xz | X280 | 60.2 s | 63.5 s (0.95×) | 63.5 s (0.95×) | same |
| xz | T410 | 67.6 s | 70.8 s (0.95×) | 70.9 s (0.95×) | same |
| x264, 300 frames | ASUS | 23.8 s | 28.4 s (0.84×) | 28.6 s (0.83×) | same |
| x264 | X280 | 59.7 s | 75.9 s (0.79×) | 72.4 s (0.82×) | same |
| x264 | T410 | 60.1 s | 77.3 s (0.78×) | 77.3 s (0.78×) | same |

- **Facts:**
  - V6 speeds up none of the three programs: from 0.78× to 1.0×, with the same bytes. Only DynamoRIO's cost remains (0–22 %).
  - With 4 threads CPU stays at 100 %: x264's loops are too short to spread with a gain.
  - It matches X6: the work is in loops with state (compression, frames that depend on earlier ones).
  - xz with 4 threads on the ASUS (1.07×) is noise: there is no parallel loop.
- **Hypothesis (not checked):** programs with large independent numeric loops (like Polybench) would gain; gzip, xz and x264 would not, without speculation.
- **Not measured:** the whole of ffmpeg (its encoder was measured), x264 with its assembly (DynamoRIO 7.0 does not support it on the ASUS) and Janus' speculation (JITSTM, which the project itself says is not finished).
- **Next, without dropping this line:** DOACROSS or speculative loops, a modern DynamoRIO (Janus would have to be ported) and real numeric binaries.

**X9, granularity (19-12-2026)** **[Fact]**, on all three machines. Scripts in `target/rm/x9/`.
- **Unit of work:** `spin.c` spends D ms of CPU time (after reading its input files). D goes from 10 ms to 10 s; 60 s was not measured, because the added cost does not depend on D.
- **Ways to run it:**
  - Inline: the K units in one process.
  - On cores: one process per unit, n at once (`x9-cores.sh`).
  - On Workers: one Fusion job per unit, with the lab Master on the ASUS and `--cpus 1` (`x9-workers.sh`).
- **How it was measured:** 3 runs, median. A job's time goes from sending it until the client sees it end, checking every 10 ms (`job show` takes about 5 ms).

On cores (n = 4; on the ASUS also n = 16):

| Machine | D = 10 ms | D = 100 ms | D = 1 s | D = 10 s | Starting a process |
| --- | --- | --- | --- | --- | --- |
| ASUS, n=4 | 3.50× | 3.92× | 3.99× | 4.00× | 0.8–1.4 ms |
| ASUS, n=16 | 10.9× | 12.4× | 13.2× | 14.0× | |
| X280, n=4 | 3.43× | 3.90× | 3.90× | 3.90× | 0.7 ms |
| T410, n=4 | 3.18× | 3.89× | 3.98× | 3.99× | 1.0–1.1 ms |

On Workers, one job at a time (median of the time Fusion adds):

| Worker | No data (D = 10 ms … 10 s) | 1 MiB | 16 MiB | 64 MiB |
| --- | --- | --- | --- | --- |
| ASUS (local) | 36–58 ms | 78 ms | 107 ms | 182 ms |
| X280 (Wi-Fi) | 79–137 ms | 92 ms | 105 ms | 367 ms |
| T410 (cable) | 70–108 ms | 82 ms | 152 ms | 421 ms |

In bursts (16 jobs sent at once to one Worker), units run at the same time on average:
- ASUS: 0.8 with D = 10 ms, 5.9 with D = 100 ms and 12.1 with D = 1 s.
- Laptops: 0.7–0.8, 2.3–2.5 and 2.9. Their budget is 3 CPUs, so with D = 1 s they almost reach the maximum.
- With D = 10 ms, the limit is sending the jobs: each `fusion job submit` costs about 12 ms.

- **Facts:**
  - On cores it pays off from 10 ms units: starting a process costs about 1 ms, and with D = 100 ms efficiency is already 97–98 %.
  - A Fusion job adds 36 to 137 ms. With D = 1 s that is 5–9 %, and with D = 100 ms, 50–80 %.
  - Data adds to that cost: 64 MiB adds 130 ms on the ASUS and 290–340 ms on the laptops.
  - On the ASUS, n = 16 stays at 11–14×: 16 processes fill the 16 threads and compete with the rest of the machine.
- **Thresholds for the cost model (proposal, taken from these data):**
  - Inline below ~1 ms per unit.
  - On cores from ~1–10 ms.
  - On Workers from ~1 s per unit, plus 1–2 s more for each 64 MiB of input, so that sending it weighs less than 10 %.
- **Limits of the method:**
  - `spin` measures CPU time, not work done, so it does not see that two threads of the same core do less than two cores. That is why the T410, with 2 cores and 4 threads, comes out at almost 4×.
  - The Workers were on the same local network as the Master. Over the Internet, the cost would be higher.
- **Finding:** the first round of bursts uncovered a bug in 0.1.5. A job without `--memory` kept all of the Worker's memory, and 16 jobs of 100 ms took about 8 minutes. It is fixed (see the [scheduler](scheduler.md)), and these figures are with the fix.

## 5. Technical risks

| Risk | Impact | Mitigation | Status |
| --- | --- | --- | --- |
| A hidden input that is not in the key | A wrong result served | Closed root, qualification and quorum | **[Done]**, the closed root only in types that ask for it (`closed_root`) |
| A deterministic bug shared by two runs | The quorum accepts it | Oracle per type and audit | **[Proposal]**; acknowledged limit |
| Sampling mistaken for a guarantee | Unchecked results | FCC does not use sampling to serve | **[Proposal]** |
| A buggy semantic comparator | A bad result accepted | Binary equality by default; comparator versioned and in the key | **[Proposal]** |
| Little repeated work | FCC adds nothing | X1 before building | Pending |
| Closed root too strict | Almost nothing is cacheable | X4 measures it | X4: 6 of 6 programs work on the ASUS with a closed root taken from their trace |
| Two schedulers competing | Extra CPU and memory, owner hurt | One authority per level; sub-cgroups inside the job | **[Proposal]** |
| Too many threads inside a quota | Severe slowdown (≈ 90× in the XGBoost case) | A1 from the effective limits | A1 tested on all three machines (variables and Blender) |
| Parallel variants that change the bytes | Different keys or false comparisons | Threads inside the recipe; declared comparator | **[Proposal]** |
| Wrong granularity | Slower with Fusion than without | Measured cost model and hysteresis | **[Proposal]** |
| Level C techniques do not work on real programs | Research time without a product | Separate lab; regular reviews; negative results published | **[Proposal]** |
| Disk full of results | The owner loses space | Quotas and the owner's reserve | **[Proposal]** |
| The T410 lowers its frequency from heat | False measurements | Record temperature and frequency | **[Proposal]** |

## 6. Security conditions

No part reaches production unless it meets all of them:

1. Clients never write results; only the Master, with outputs from Workers paired over mTLS.
2. No single-run result is handed to another request.
3. SHA-256 integrity on every read and download.
4. Only types that meet all of FCC's conditions are cacheable (sandbox, closed root, qualification).
5. Revoking a Worker evicts its results without independent confirmation.
6. Everything speculative and everything from FCM runs inside the Worker's budget and respects the owner's reserve.
7. The level C lab never runs on production Workers.
8. With several users, the cache is split per user or per trust group before it is shared.

## 7. Dependencies between phases

```mermaid
flowchart LR
  pc0["Predictive compute<br/>Phase 0 (approved)"]
  x1["X1 repetition"]
  x2["X2–X5<br/>determinism, cost, leaks, environments"]
  x6["X6–X9<br/>Amdahl, variants, threads, granularity"]
  x10["X10–X11<br/>hot cache, quorum"]
  x12["X12 and level C<br/>(ongoing)"]
  d1{{"FCC decision"}}
  d2{{"FCM decision"}}
  fccp["FCC prototype<br/>= minimal store of<br/>predictive compute Phase 1"]
  pc1["Predictive compute<br/>Phase 1"]
  fcma["FCM level A prototype"]
  prod["Production"]
  pc0 --> x1
  x1 --> d1
  x2 --> d1
  x10 --> d1
  x6 --> d2
  d1 --> fccp
  fccp --> pc1
  d2 --> fcma
  fcma --> prod
  pc1 --> prod
  x12 -. "only if it gives results" .-> d2
```

- **FCC before predictive compute Phase 1:** predictive compute's prototype already includes the result tables; they are built once, as FCC, and predictive compute uses them.
- **FCM level A does not depend on FCC.** Thread sizing and adapters can go first.
- **Level C blocks nothing and depends on nothing.**

## 8. Roadmap

Three separate tracks. An item only moves to the next track with its criteria met on real hardware.

### Research (measure and learn)

| Step | Content | Output |
| --- | --- | --- |
| R0 | Predictive compute Phase 0 + X1 | Repetition data and machine data |
| R1 | X2–X5 | Qualifying types and environment model |
| R2 | X6–X9 | Gain ceiling per application and granularity thresholds |
| R3 | X10–X11 | Decision on hot cache and quota |
| R4 (ongoing) | X12 and level C lines | Reports, negative ones too, at each review |

### Prototypes (on the test machines)

| Step | Content | Enters if | Exits if |
| --- | --- | --- | --- |
| P1 | FCM A1: size threads | X8 shows losses from oversubscription | Same result and better time in X7 and X8 |
| P2 | Minimal FCC, shared with predictive compute | X1 and X2 favourable | Predictive compute's tests P1–P29 that touch the store, and X11 |
| P3 | Predictive compute, Phase 1 | The four conditions of its Phase 0, and P2 | Its experiments E1–E8 |
| P4 | FCM A2 and A3: more adapters and intercepted commands | X7 shows a gain with V5 | Measured speedup with equal output |
| P5 | FCM level B | X6 and X7 justify it | It improves a real adapter or placement decision |

### Production

Only when a prototype meets its criteria on real hardware, passes the automatic tests and the security conditions of section 6. Expected order, if the experiments allow: A1 → FCC → predictive compute → A2/A3 → level B. Level C has no date: it enters by the same path if it ever gives results.

## References

Those of each document: [computational cache](computational-cache.md#references), [core manager](core-manager.md#references) and [predictive compute](predictive-compute.md#references).
