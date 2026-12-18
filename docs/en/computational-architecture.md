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
| Compilation's sample check verifies 1 in 32 units; the notice to the Master is only tested locally | [cc.rs](../../crates/fusion-build/src/cc.rs), [ROADMAP](../../ROADMAP.md) |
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

## 5. Technical risks

| Risk | Impact | Mitigation | Status |
| --- | --- | --- | --- |
| A hidden input that is not in the key | A wrong result served | Closed root, qualification and quorum | **[Proposal]** |
| A deterministic bug shared by two runs | The quorum accepts it | Oracle per type and audit | **[Proposal]**; acknowledged limit |
| Sampling mistaken for a guarantee | Unchecked results | FCC does not use sampling to serve | **[Proposal]** |
| A buggy semantic comparator | A bad result accepted | Binary equality by default; comparator versioned and in the key | **[Proposal]** |
| Little repeated work | FCC adds nothing | X1 before building | Pending |
| Closed root too strict | Almost nothing is cacheable | X4 measures it | Pending |
| Two schedulers competing | Extra CPU and memory, owner hurt | One authority per level; sub-cgroups inside the job | **[Proposal]** |
| Too many threads inside a quota | Severe slowdown (≈ 90× in the XGBoost case) | A1 from the effective limits | **[Proposal]** |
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
