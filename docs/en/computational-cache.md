# Computational cache (Fusion Computational Cache, FCC)

*Español: [../cache-computacional.md](../cache-computacional.md)*

One store for the results of whole jobs: identify a computation, validate its result, keep it and reuse it when exactly the same computation is asked for again.

**Status (23-12-2026):** the minimal store is built and tested in the lab on the real machines, as phases 1a–1c of [predictive compute](predictive-compute.md): key K = H(R, E), confirmation by two runs, quarantine and qualification of each type (section 13). The PNG comparator `png-pixels-1` (section 4.4) is tested on the ASUS and the X280; each result's provenance in `fusion job show` and the dashboard, on the ASUS. The rest is missing: portable environment and closed root. It is part of the [computational architecture](computational-architecture.md), with the [core manager](core-manager.md) and [predictive compute](predictive-compute.md). No part counts as done without a test on the real machines.

**How to read this document:**

| Mark | Means |
| --- | --- |
| **[Fact]** | Checked in Fusion's code, measured on our machines or published |
| **[Hypothesis]** | Plausible, not measured |
| **[Proposal]** | What is planned to be built or decided |

## 1. What it is and is not

| It is | It is not |
| --- | --- |
| The result store shared by normal jobs and [predictive compute](predictive-compute.md) | A second store for predictive compute: predictive compute **produces** results; FCC **identifies, validates, keeps and serves** them |
| Reuse of **whole jobs** with the same identity | Memoizing operations inside a program without its source code (section 12) |
| Quorum validation before a result goes to another request | Sampling that leaves results unchecked (section 6) |
| Compatible with today's compilation cache | A replacement for that cache (section 10) |

## 2. What already exists

Everything in this table is **[Fact]**: it is in today's code.

| Piece | Where | What it gives FCC |
| --- | --- | --- |
| Key computed by the Master, never by the client: SHA-256, each field preceded by its length, a key version | [shared_cache.rs](../../crates/fusion-master/src/shared_cache.rs) | The key pattern |
| Store by key with atomic writes, trimming by last use (over the maximum, down to 90 %) and a lock while computing | [cache.rs](../../crates/fusion-build/src/cache.rs) | The local store |
| Job files by SHA-256: inputs are downloaded once, resumed if cut, and only used if their content matches their SHA-256 | [artifacts.rs](../../crates/fusion-worker/src/artifacts.rs) | Integrity of the bytes |
| Outputs uploaded to the Master by SHA-256 (`outputs_json`) and cleanup of files no job needs | `jobs.rs` | A result's bytes are already stored once |
| Sample check of compilation (1 in 32) and notice to the Master, which deletes the object | [cc.rs](../../crates/fusion-build/src/cc.rs), [placement.rs](../../crates/fusion-master/src/placement.rs) | A validation precedent. The notice is tested with a real machine made faulty on purpose (31-12-2026), but the normal sampling found only 3 of 76 bad objects. Since then, the first one leaves the machine out and everything it made is forgotten |
| Sandbox with bubblewrap, no network, clean environment, and `/home`, `/root`, `/run`, `/tmp`, `/var`, `/mnt`, `/media`, `/srv` and the energy counters hidden | [sandbox.rs](../../crates/fusion-worker/src/sandbox.rs) | The isolation identity relies on (with its limits, section 5) |
| `program_sha256`, the type's version and `idempotent` | `job-types.json`, `JobStart` | Part of the identity |
| Compiler package with a fingerprint (`toolchain_id`) that runs the same on any Worker | `toolchain.rs` | The precedent of a portable environment (section 4.3) |

**[Fact] Reuse across machines in compilation:** objects compiled on the ASUS and on the T410 have the same machine code. The known differences are one debug string (`DW_AT_producer` with `-fdirectives-only`) and one object with GCC 16.2 ([results](compilation-results.md)). Fusion gets this by taking **the same compiler** to every Worker, not by loosening the key.

## 3. Architecture

**[Proposal]**

```mermaid
flowchart TB
  subgraph prod [Producers]
    job["Normal job"]
    pc["Predictive compute<br/>(speculative)"]
    conf["Confirmation run"]
    audit["Audit"]
  end
  subgraph fcc [FCC, on the Master]
    key["Key K<br/>(recipe, environment, comparator)"]
    index["SQLite index<br/>results · executions · interests"]
    valid["Validator<br/>quorum and disputes"]
    serve["Serve<br/>when a job is submitted"]
    evict["Eviction"]
  end
  bytes["Master's file store<br/>by SHA-256 (exists)"]
  wcache["Worker's file cache<br/>by SHA-256 (exists)"]
  job --> key
  pc --> key
  conf --> valid
  audit --> valid
  key --> index
  index --> valid
  valid --> index
  serve --> index
  index -. manifest .-> bytes
  bytes -. download .-> wcache
  evict --> index
```

- **Index:** the `results`, `executions` and `interests` tables that [predictive compute](predictive-compute.md#5-data-and-transactions) already defines, with their invariants and transactions. They become FCC's; predictive compute uses them.
- **Bytes:** no new store. A result is a manifest of SHA-256 of files that the Master's store already keeps.
- **One authority:** the Master computes the key, decides the state and serves. Workers only run and hand over outputs.

## 4. Identity of a computation

### 4.1 Three concepts that are not mixed

| Concept | Question | How it is established |
| --- | --- | --- |
| **Input identity (I)** | Is it exactly the same computation asked for? | Exact, no tolerance: recipe R in section 4.2 |
| **Environment compatibility (E)** | Would two machines give the same? | Strict, portable or measured equivalence (section 4.3) |
| **Output equivalence** | Are two results the same? | Binary equality by default; semantic equivalence only with a declared comparator (section 4.4) |

### 4.2 Recipe R (input identity)

The same as in predictive compute: key version, type, declared type version, `fixed_args` and arguments in order, input manifest (path, SHA-256, size, executable; sorted by path) and a fixed environment (`PATH`, `LANG`, no `FUSION_JOB_ID`). Always computed by the Master.

**[Proposal]** R also gets the values the Worker sets that change the output: the number of threads FCM gives the program (section 4.5) and the time zone.

### 4.3 Environment E: three levels

| Level | What E is | Reuse across machines | Status |
| --- | --- | --- | --- |
| **Strict** | SHA-256 of the program, fingerprint of the libraries the loader resolves, architecture and, if the type declares `hardware_sensitive`, CPU model and flags | Only between Workers with exactly the same software | **[Proposal]** already designed in predictive compute; the rule of its phase 1 |
| **Portable** | The hash of a package (program, libraries and declared data) sent to each Worker, plus the architecture | Between all Workers that get the package | **[Proposal]**, following the compilation precedent (`toolchain_id`) and Nix's derivation model |
| **Measured equivalence** | Different environments the Master declares equivalent **for one type** after checking they give equal outputs | Between those environments, until a difference appears | Later **[Proposal]**. It contradicts rule 5 of predictive compute ("keys of different environments are never joined"), so it is only adopted if X5 justifies it and with an explicit decision changing that rule |

**[Fact]** What can change the output without showing in E:

- **CPU dispatch:** glibc (`ifunc`) and libraries such as OpenBLAS pick code by CPU, and in floating point they can give different bits.
- **Number of threads:** `xz` gives different bytes with one thread than with several; Guix and OpenEmbedded set `--threads=1` for that reason. **[Fact]** Measured on 19-12-2026 on the ASUS (X7): numpy with OpenBLAS gives the same bytes with the same number of threads and different bytes with another, and xz, gzip and ffmpeg also change with more than one thread or part ([architecture, §4.4](computational-architecture.md#44-results)).

**[Fact] Measured in X5 (19-12-2026, all three machines; details in the [computational architecture](computational-architecture.md#44-results)):**

- A strict E with **every** file the program reads never matches between machines: each machine generates its own `/etc/ld.so.cache` and `locale-archive`. They must be left out (with `__pycache__` and the machine's own files, such as `/etc/passwd`).
- Then the fingerprint matches between the ASUS and the X280 exactly where the output matches (xz, zstd and gcc) and **never** where the output differs. It is only wrong on the safe side (Python gives the same with another build of `python3`).
- The **portable environment** works: with the ASUS's files, the T410 (Manjaro, GCC 16) gives the same bytes as the ASUS (Pop!_OS, GCC 13) for xz, zstd, gcc and Python. It does not fix what depends on the CPU (Blender's pixels, X1).
- So **measured equivalence** is not needed for now: the strict "package" E and the portable one cover what was measured.

### 4.4 Output equivalence

- **By default, binary equality:** same SHA-256 for each output file.
- **[Proposal] Semantic equivalence** (for example gzip against pigz, or a PNG with a date in its metadata): only with a comparator declared by the type's owner. The comparator's version is part of the key.
- **Risk:** a buggy comparator accepts bad results. That is why it is never the default.
- **[Done, tested on the ASUS and the X280, 23-12-2026]** A first comparator, `png-pixels-1`: two PNG files are the same result when their decoded pixels are exactly equal, even if the compression, filters, interlacing, text or date differ. The Master computes it on its stored files, without changing them; a broken file is compared byte for byte. On the ASUS, two Blender renders that used to end in dispute are confirmed, and the fourth request comes from the cache in 0 s. Known and accepted limit: two different programs (for example, Blender and ImageMagick) writing the same pixels do not give the same digest, because each writes its own ancillary chunks (colour profile, `pHYs`...), which do count as a precaution; within one job type it does not matter, because both runs use the same program. The same day, with the X280 rendering: two frames, each rendered twice with different bytes, were confirmed, and the next request came from the cache in 0 s. Field `comparator` in [job types](job-types.md).

### 4.5 Key

**[Proposal]** K = H(key version, R, E, comparator), with predictive compute's canonical encoding: each field with its name and its length in front, in fixed order, in UTF-8.

Following *Build Systems à la Carte* (Mokhov, Mitchell and Peyton Jones), FCC uses two kinds of trace:

- **Constructive:** the key K to find a result already computed, as Bazel does.
- **Verifying** (optional, research): a manifest of what the program really read, to check it is unchanged (section 5.3).

## 5. When a type may be cacheable

### 5.1 What today's sandbox does not pin down

**[Fact]** Fusion's sandbox mounts all of `/` read-only and hides the folders in section 2. It is built for **security**, not **identity**: a job can read `/etc`, `/usr` or `/opt` without that being in any key. Sources of variation, from the code and from the taxonomy of DetTrace (Navarro Leija et al., ASPLOS 2020) and Hermit (Meta):

| Source | Does the sandbox pin it down today? |
| --- | --- |
| Files in `/etc`, `/usr`, `/opt` (configuration, locales, time zone, data) | **No**: readable, no hash |
| The type's `read_only` folders (Blender, Python, Ray) | No: no hash |
| Time (`clock_gettime`, vDSO) and the `rdtsc` counter | No |
| Randomness (`getrandom`, `/dev/urandom`), addresses (ASLR), hash seed (`PYTHONHASHSEED`) | No |
| CPUID and CPU extensions | No (bubblewrap cannot hide it) |
| Number of visible CPUs and affinity, and so the number of threads | Partly: since 19-12-2026 the Worker sets `OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS`, `FUSION_THREADS`, Blender's `--threads` and `{threads}` in arguments from the quota (A1). `nproc` still sees every CPU |
| `/proc` and `/sys` (memory, CPU) | Partly: its own `/proc`, but it shows the hardware |
| `readdir` order, inodes and dates of inputs | No |
| Thread scheduling (data races) | No |
| `FUSION_JOB_ID` | It **adds** it: different for every job |
| Network | **Yes** (`--unshare-all`) |
| Environment variables | **Yes** (`--clearenv` and fixed values), except `FUSION_JOB_ID` |

### 5.2 Conditions

**[Proposal]** A type is cacheable only if it meets all of them:

1. `cacheable: true` in `job-types.json`, an ELF program and the sandbox on.
2. **Closed root:** only the hashed package (program, libraries and declared data) and `in/` are mounted, instead of `/`. If the program does not work that way, it is not cacheable.
   - **[Fact] X4:** xz, zstd, gcc, ffmpeg, Python and Blender work that way on all three machines. But the root must be the **whole package**: one taken from a single run does not work for another input (gcc needs other headers and Python other modules).
   - **[Done, 31-12-2026]** Built as `"closed_root": true` ([job types](job-types.md#51-closed-root-closed_root-true)), optional for now: a `cacheable` type without it still sees all of `/`, and `fusion worker types` says so. The gap was real: on the X280, with the same key, changing a system font gave another image in ImageMagick and ffmpeg. With the closed root, Python, ImageMagick, ffmpeg and gcc are reused in 0.07 s, and when the font or a data table changes they are computed again without restarting the Worker.
   - **[Fact]** A missing file can hang the program with no error (Blender): running in a closed root needs a time limit.
3. No `FUSION_JOB_ID` in its environment; threads set by Fusion (and part of R); time zone, `SOURCE_DATE_EPOCH` and `PYTHONHASHSEED` fixed.
4. No `dlopen` of modules outside the package, and `read_only` folders only with a closed root (they join E).
5. **Qualification:** predictive compute's (10 runs with 3 different inputs on at least 2 Workers, all equal), varying threads, affinity and time on purpose.
6. Anything that does not meet all of this always runs: it is never served from the cache.

With the closed root, Python is in. Blender through its adapter and Ray stay out for now.

### 5.3 Read manifest (research)

**[Hypothesis]** During qualification, the files the program opens could be recorded (ptrace or seccomp), as compilation's direct mode does with `stat` ([direct.rs](../../crates/fusion-build/src/direct.rs)). **[Fact]** Intercepting system calls costs a lot for I/O-heavy programs: DetTrace measures 3.49× on average for builds and under 2 % for pure computation. So it would only be used to qualify a type, not on every run.

**[Fact] X4** did it with `strace -f`: it found reads outside the package (`/etc/localtime`, `/etc/passwd`, `/proc/meminfo`, the online CPUs) and lookups of files that do not exist, which are part of the environment too.

## 6. Validation

### 6.1 Why compilation's sampling is not enough

**[Fact]** Compilation's sample check ([cc.rs](../../crates/fusion-build/src/cc.rs)) compiles again on the client 1 in 32 units received, chosen with the key and the client's PID. The other 31 are used unchecked. A bad unit goes unseen with probability 31/32. A node that always fails is found with probability 1 − (31/32)ⁿ after n bad units (≈ 96 % with n = 100). **It detects broken machines; it does not guarantee each result.** FCC does not use it to serve results.

### 6.2 Three separate guarantees

**[Proposal]**

| Guarantee | Mechanism | Scope |
| --- | --- | --- |
| **Integrity** (bytes do not change) | SHA-256 end to end, checked on every read and download | Complete |
| **Correctness** (the result is the computation's) | **A single-run result is never handed to another request.** Only `confirmed` results: two independent runs with the same output, on different Workers if there are any (rule 4 of predictive compute). The first result does go to whoever asked for it: that is not reuse | Guarantees it **reproduces**, not that it is **correct** |
| **Trust** (who can write) | Only the Master writes, with outputs from Workers paired over mTLS. **Clients never write.** Each run records its Worker. Revoking a Worker evicts its results not confirmed by another Worker | Complete in the single-owner model |

- **Dispute:** if two outputs differ, the entry goes to `disputed`, the type is quarantined and the owner is told (as in predictive compute).
- **No adaptive replication:** BOINC uses it to cut cost by trusting hosts with a good record ([BOINC](https://github.com/BOINC/boinc/wiki/Job-replication)), but it lowers the guarantee per result. FCC does not use it.
- **Oracle per type** (optional): a check of its own, for example decompressing and comparing with the input.
- **Audit:** re-running results already served at random, with its own budget, to catch drift.

### 6.3 Limits

- **[Fact]** Two runs with the same E share the program's deterministic bugs: the quorum does not see them.
- **[Fact]** A fault that happens with probability q escapes in n results with probability (1 − q)ⁿ (with q = 1 %, 50 % after 69 results), as predictive compute already says.
- **[Fact]** In shared caches the main risk is who can write: Bazel advises that only trusted systems write, and the CREEP flaw (CVE-2025-36852) came from caches that untrusted builds could write to.

## 7. Storage and eviction

**[Proposal]**

- **Bytes:** in the Master's file store, without copies. Its cleanup keeps the files of every finished run of a key not evicted (invariant 6 of predictive compute).
- **Own quota** for confirmed results, separate from predictive compute's 1 GiB of unused speculative results. The value is set with X1 and X11.
- **Eviction:** by last use, by an E no Worker offers any more (rule 3 of predictive compute), by revoking the producer and by quarantining the type.
- **The owner's disk reserve:** the one that already exists for job files is always respected.
- **[Fact] Current file limits:** 2 GiB per file and 4 GiB per job ([collaborative](collaborative.md)).

## 8. Reuse

**[Proposal]**

1. When a job is submitted, the Master computes K.
2. If K is `confirmed` and a Worker with that E is connected where it could have run (rule 2 of predictive compute), the job ends at once with the result's manifest.
3. `fusion job show` and the dashboard say it came from the cache, as compilation already does ("the Master's cache").
4. If K is running, the request is noted as interested (predictive compute's deduplication).
5. If it does not exist, it is a normal job, and its result goes in as `unconfirmed`.
6. Outputs a Worker downloads also go into its file cache by SHA-256, so they are not fetched again over the network.

**Switch (01-01-2027; tested on the ASUS with the installed 0.1.9: the tick is kept and does what it says):** in the dashboard's «Choose», «Keep the results of your jobs» comes ticked. Unticked, the Master serves no kept result (everything is computed again) and computes nothing ahead; results already kept are not deleted and count again once it is ticked.

## 9. Security

| Risk | Measure |
| --- | --- |
| Poisoning the cache | Master's key, only the Master writes, quorum before serving |
| A broken or malicious Worker | Confirmation on different Workers and eviction when revoked |
| A client uploading a false result | Impossible: clients do not write results |
| Filling the disk | Own quotas and the owner's reserve |
| Learning what someone else computed (a hit is faster) | Does not apply today: one owner. With several users, one cache per user or per trust group |
| Data in the results | Same access as job outputs today |

## 10. Relation to the compilation cache

| | Compilation cache | FCC |
| --- | --- | --- |
| What it keeps | Objects of C/C++ units | Outputs of whole jobs |
| Key | Compiler package, options, language, preprocessed source | K from section 4.5 |
| Validation | 1/32 sampling on the client | Quorum of 2 before serving |
| Path | Very fast, inside the build | When a job is submitted |
| Status | **[Fact]** in use | **[Fact]** minimal store (section 13) |

**[Proposal]** They stay separate. FCC reuses the code (`Cache`, `write_atomically`, the key pattern) but does not migrate the compilation cache. Merging them would only be considered if FCC shows the same speed on compilation's path.

## 11. Hot cache

| Cache | What it keeps | Today | New RAM layer? |
| --- | --- | --- | --- |
| **Files** (bytes) | Inputs and outputs | **[Fact]** Kernel page cache, the Worker's cache on disk and the Master's store | **No**: it would duplicate the kernel's |
| **Results** (index) | K → manifest and state | Does not exist | No: a small SQLite with its own page cache |
| **Metadata** | E fingerprints, equivalences, read manifests | Partly, in the Master's hub | No |

**[Proposal]** No RAM layer is built unless X10 shows that lookup or transfer dominate the time of a hit. **[Fact, 20-12-2026]** X10 on the ASUS: finding and reading a hit costs about 5 ms, with the kernel's cache cold or warm; it does not dominate ([details](computational-architecture.md#44-results)).

## 12. What stays out

**Memoizing operations inside a program without its source code.** Everything the operation reads (memory, global state, files) would have to be hashed, which usually costs as much as the operation. Also, the identity of internal state cannot be seen from outside. The only variant worth studying is intercepting calls to libraries with a known, pure interface; it is treated as research in the [core manager](core-manager.md#level-b-experimental) (level B).

## 13. Planned changes in Fusion

Status on 23-12-2026. What is **[Fact]** is in the code, with automated tests, and tested in the lab with the Master on the ASUS and Workers on the X280 and the T410 (details in [predictive compute](predictive-compute.md)).

| Piece | Change | Status |
| --- | --- | --- |
| `jobs.rs` | Tables `results` and `executions`; the key K is computed when the job goes to a Worker where its type is cacheable, and a confirmed result completes it without sending it | **[Fact]** |
| `jobs.rs` | Equal requests at the same time wait for a single run (deduplication); the Master sends the request to the Worker that already has the result, also if it is paused | **[Fact]** |
| `jobs.rs` | Confirmation by two runs; if they differ, dispute and quarantine of the type until a new version; a type is only reused with 3 confirmed results (qualification) | **[Fact]** |
| `clean_files()` | Keeps the files of results used in the last 7 days; a result unused for that long is deleted | **[Fact]** (no quota of its own in bytes) |
| `job-types.json` | `cacheable` and `hardware_sensitive` | **[Fact]** |
| `job-types.json` | `comparator`: today `png-pixels-1` (section 4.4) | **[Done]**, tested on the ASUS and the X280 |
| `JobTypeInfo` | Each type's E fingerprint: the program's SHA-256, the program's name, the libraries the loader resolves, fixed arguments and architecture (plus the CPU if `hardware_sensitive`) | **[Fact]** |
| `closed_root.rs` | Closed root for cacheable types that ask for it | **[Done]**, tested on the X280 |
| Portable environment | A fingerprinted package that travels to each Worker (section 4.3) | **[Proposal]** |
| Dashboard and `fusion job show` | Where the result came from: computed here, confirmed (and whether on the same machine or on another: a broken one that always fails the same way agrees with itself), reused from which job and Worker, or disputed | **[Done]**, tested on the ASUS |

## 14. Experiments

Described in the [computational architecture](computational-architecture.md#4-experiments): X1 (repetition), X2 (determinism), X3 (key cost), X4 (leaks and closed root), X5 (environment equivalence), X10 (cache layers) and X11 (quorum cost).

**Measured on the ASUS (31-12-2026, 16 threads, plugged in, one Worker on the same machine, 5 rounds; `target/rm/tres/tres.py`).** A 0.9 s Python computation with a closed root. A single repeated request: from 0.93 to 0.07 s (14 times), **accepted** by the plan's rule. A repeated batch of 24 pieces: from 21.3 to 0.39 s, and with 1 new piece of 24, 1.35 s; both **accepted**, and the CPU from 19 s to nothing. Limit: that batch without limits runs one piece at a time, so the gain against computing it well spread would be smaller (measured at night: well spread with `auto`, from 2.65 to 0.31 s, 8.6 times, **accepted**; the repeated batch against the batch without limits, 104 times, came out **inconclusive** because 0.2 s varies a lot from round to round, RSD 66 %). Confirming costs the same as computing: the second time, 21.1 s. 231 keys and a single output per key.

**X1 measured (01-01-2027) on a backup copy of the database of a Fusion in use (320 jobs from 30-11 to 31-12-2026, almost all tests).** Where the real spending is is `blender-render`: 53 jobs and 5.15 CPU hours. 88 % of that CPU (4.5 h, 21 runs) repeated a recipe already done: the same scene by its hash and the same frames. Many were measurements made on purpose, so it is nobody's normal use, but it says what is there. No repetition gave the same bytes, so with binary equality nothing would have been reused. With the pixels (`png-pixels-1`, decoded separately on 264 of the 266 PNGs, still on disk): on the same machine, the 72 groups of recipe, frame and machine with two or more runs gave exactly the same pixels; between different machines, the 48 frames made on more than one gave slightly different pixels (at most 11 of 255). That is what the key asks: reuse only in the same environment (`hardware_sensitive` puts in the CPU model and flags). In that Fusion the type kept no results (0 of 53): the Blender ticked in the panel is added without `cacheable`, without a comparator and without isolation. Since 01-01-2027, if that Blender is a folder of its own like blender.org's, the checkbox adds it with Fusion's `blender-render` sheet: `cacheable`, `png-pixels-2`, `hardware_sensitive` and a closed root of its folder. Measured with an identical sheet on the ASUS (8 frames, 5 rounds): from 7.78 s rendering to 0.03 s from the cache, 251 times, accepted, no disputes. With the checkbox itself, also on the ASUS: from 7.89 to 0.03 s, 254 times, accepted. The system packages' Blender stays as before. Limitations: a single owner, one month, and repetitions mostly from tests. Scripts in `target/rm/x1`.

## References

- A. Mokhov, N. Mitchell, S. Peyton Jones. *Build Systems à la Carte*. ICFP 2018 ([PDF](https://www.microsoft.com/en-us/research/uploads/prod/2018/03/build-systems-a-la-carte.pdf)); extended version in JFP 2020 ([PDF](https://microsoft.com/en-us/research/uploads/prod/2020/04/build-systems-jfp.pdf)).
- O. S. Navarro Leija et al. *Reproducible Containers* (DetTrace). ASPLOS 2020 ([PDF](https://par.nsf.gov/servlets/purl/10175618), [code](https://github.com/dettrace/dettrace)).
- Meta. *Hermit: deterministic Linux for controlled testing* ([article](https://developers.facebook.com/blog/post/2022/11/22/hermit-deterministic-linux-testing/)).
- Bazel: [remote caching](https://bazel.build/remote/caching), [Remote Execution API v2](https://pkg.go.dev/github.com/bazelbuild/remote-apis/build/bazel/remote/execution/v2), [securing a shared cache](https://bazel.virtuslab.com/book/6~2~3/).
- CVE-2025-36852 (CREEP) ([Rapid7](https://www.rapid7.com/db/vulnerabilities/cve-2025-36852/), [nx.dev](https://nx.dev/blog/creep-vulnerability-build-cache-security)).
- Nix: [RFC 62, content-addressed paths](https://github.com/NixOS/rfcs/pull/62), [content-addressed derivations](https://wiki.nixos.org/wiki/Ca-derivations).
- D. P. Anderson. *BOINC: A Platform for Volunteer Computing* ([arXiv](https://arxiv.org/pdf/1903.01699)); [job replication](https://github.com/BOINC/boinc/wiki/Job-replication).
- xz and the number of threads: [Guix](https://yhetil.org/guix/87sh4fwovv.fsf@gnu.org), [OpenEmbedded](https://www.openembedded.org/pipermail/openembedded-commits/2020-March/259640.html).
