# Core manager (Fusion Core Manager, FCM)

*Español: [../gestor-de-nucleos.md](../gestor-de-nucleos.md)*

Make better use of the available cores, on one machine and across Workers, also with Linux applications that use one or few threads, without changing their source code where possible.

**Status:** in design and research. The A1 prototype (threads from the job's limits) is done and tested, and so are `--per auto` in batches and the [automatic limits](scheduler.md#automatic-limits) (`--cpus auto`, `--memory auto`); the rest is not implemented. It is part of the [computational architecture](computational-architecture.md), with the [computational cache](computational-cache.md) and [predictive compute](predictive-compute.md). No part counts as done without a test on the real machines.

| Mark | Means |
| --- | --- |
| **[Fact]** | Checked in Fusion's code, measured on our machines or published |
| **[Hypothesis]** | Plausible, not measured |
| **[Proposal]** | What is planned to be built, researched or decided |

## 1. Goal and limits

Transparently parallelizing any binary is not a realistic short-term goal. FCM is organized in three levels:

| Level | Nature | Built |
| --- | --- | --- |
| **A** | Engineering with known techniques | Yes, after its experiments |
| **B** | Experimental, plausible | Only what the experiments show to be useful |
| **C** | Research | An ongoing lab line, kept apart from production |

Two physical limits apply to all three levels:

- **[Fact] Amdahl's law:** if a fraction f of the time is sequential, the speedup with N cores is at most 1 / (f + (1 − f) / N). With f = 0.3 it never goes past 3.33×, and with 16 threads it reaches 2.91×.
- **[Fact] Network:** across machines only long units of work pay off. A normal Fusion job costs about 1.35 s more than starting it directly (render test, ≈ 3 %). Fine-grained work can only be spread across the cores of the same machine.

## 2. What already exists

Everything in this table is **[Fact]**.

| Piece | Where | Measured result |
| --- | --- | --- |
| Batches: a job split into pieces that are normal jobs | [batch.rs](../../crates/fusion-master/src/batch.rs) | — |
| Partition adapter for Blender (`fusion render`) | [render.rs](../../crates/fusion-master/src/render.rs) | 24 frames: X280 alone, 606 s; X280 + T410, 354 s (1.71×) |
| Pace per Worker and `too_slow`: do not give a piece to a Worker that would finish it later than another | `assign.rs`, `jobs.rs` | The `too_slow` fix took the render from 460 s to 354 s |
| Command interception by name (`cc`, `gcc`…) without changing the project | [lib.rs](../../crates/fusion-build/src/lib.rs) (`masquerade_call`) | Distributed compilation of Git and AWS-LC ([results](compilation-results.md)) |
| CPU, memory and process budget per Worker, affinity and priority | [fusion-resources](../../crates/fusion-resources/src/lib.rs), [scheduler](scheduler.md) | — |
| Speed calibration of each machine | `calibration.rs` | T410: 1.43 s; ASUS: 0.44 s |
| Download speed measured per Worker (`download_bps`) | `jobs.rs` | — |
| A1: each job's threads from its effective limits (`OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS`, `FUSION_THREADS`, `{threads}` in the arguments, `--threads` for Blender) | [sandbox.rs](../../crates/fusion-worker/src/sandbox.rs), [job_types.rs](../../crates/fusion-worker/src/job_types.rs) | With `--cpus 2`: OpenMP 1.19× to 1.65×; Blender 1.5× to 1.8× (three machines, 19-12-2026) |

## 3. The three levels

### Level A: viable engineering

| Technique | What it does | Evidence | Limit |
| --- | --- | --- | --- |
| **A1. Size the threads of runtimes that are already parallel** | Give OpenMP, OpenBLAS, MKL, TBB, `ffmpeg -threads`, `xz -T`, `zstd -T` or `make -j` the number of threads the job really has | **[Fact]** In an XGBoost case, OpenMP made as many threads as the machine had CPUs, not as the container's quota allowed, and with 1 core it ran about 90 times slower | Only helps programs that are already parallel. May change the output (section 7) |
| **A2. Partition adapters** | Split the input (ranges, frames, files) and run the original program on each piece | **[Fact]** Render with two laptops, 1.71×. xz of 64 MiB in 32 pieces with normal batches: from 51.2 s to 2.8 s (18×) on the three machines (V5, 19-12-2026) | One adapter per program; the pieces must be joined |
| **A3. Intercept commands** | Generalize the `cc` interception to other commands a program starts many times independently | **[Fact]** Works with compilers | Only for programs that start many child processes |
| **A4. Swap a library's backend** | Use a parallel or optimized version of the same interface | **[Fact]** numpy on the ASUS with OpenBLAS through `LD_LIBRARY_PATH`, without installing: 12× to 15× just by changing the BLAS, and up to 54× with 8 threads (19-12-2026). FlexiBLAS switches BLAS/LAPACK without recompiling, if the program links against FlexiBLAS. Its authors warn that `LD_PRELOAD` and `LD_LIBRARY_PATH` only work with single-file implementations with an identical interface (not MKL or ATLAS) | Does not work with static binaries (many Go or Rust programs) or setuid. Only speeds up the part inside that library |

**A1 variables**: the Worker already gives each job `OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS` and `FUSION_THREADS`, with and without the sandbox (**[Fact]**, tested on all three machines on 19-12-2026). The Blender adapter gets `--threads` (**[Fact]**, 1.5× to 1.8× faster with `--cpus 2`). Other types put `{threads}` where their program expects it (`-T{threads}`, `-threads {threads}`) (**[Fact]**, tested with xz on all three machines on 19-12-2026). The number comes from the job's effective limits (`cpu.max` quota and affinity), **never from `nproc`**.

### Level B: experimental

| Technique | What it would give | Evidence | Main doubt |
| --- | --- | --- | --- |
| **B1. Parallelism profiles** | Knowing **where** there is parallelism and whether an adapter is worth it | **[Fact]** Kremlin (Garcia et al., PLDI 2011) estimates each region's parallelism with a hierarchical critical path analysis. `perf` and DynamoRIO give profiles without source code | **[Hypothesis]** That profiles without source code are enough to decide |
| **B2. Cacheable pure calls in workflows** | Deterministic commands repeated inside a script or pipeline are not run again | Depends on the [computational cache](computational-cache.md) | **[Hypothesis]** How much work repeats (X1) |
| **B3. Intercept library calls** | Replace specific functions (compression, transforms, algebra) with parallel versions, with `LD_PRELOAD` or the loader's audit interface | **[Fact]** The mechanism exists | **[Fact]** Real programs spend almost all their time there: xz 99.8 % in liblzma, ffmpeg 98.9 % in libx264 (X6, 19-12-2026). **[Hypothesis]** That a parallel version of that library exists with equivalent output |

### Level C: research

| Technique | What it is | Published evidence |
| --- | --- | --- |
| **C1. Dynamic binary parallelization** | Modify the binary while it runs to spread loops across threads | **[Fact]** Janus (Zhou and Jones, CGO 2019) is a same-ISA dynamic binary modifier, on DynamoRIO, driven by static analysis, with software speculation and runtime checks. Today it only parallelizes DoAll loops. Its sibling paper (VEE 2019) gives 1.2× on average from prefetching alone, 2.7× vectorizing the TSVC loops and 3.8× on one representative loop combining prefetching, vectorization and parallelism. It is open source |
| **C2. Thread-level speculation** | Run iterations in parallel and roll back on conflict | **[Fact]** HELIX (Campanoni et al., CGO 2012): 2.25× on average and 4.12× at most on 13 SPEC CPU2000 programs with 6 cores, **from the compiler**, not the binary. HELIX-RC (ISCA 2014): 6.85× **in simulation**, with hardware help |
| **C3. Speculative process copies** | Clone a process (`fork` or CRIU) and try paths in parallel | **[Hypothesis]** Costly in memory and fragile with sockets or GPUs |

**Stance on level C** **[Proposal]**:

- It is an **ongoing research line**; it is not dropped because the first techniques give no results.
- Time limits are **review points**, not automatic stops. At each review the choice is to go on, change technique or extend the time, based on what was learned.
- Negative results are published too: which programs, which technique, why it did not work.
- It runs in the lab, never on production Workers, and nothing from level C reaches production without passing the same criteria as level A.
- **Signal to invest more:** a reproducible speedup on a real program, with output identical to the original program's, on our machines.

**[Fact] First C1 review (V6, 19/20-12-2026, on the three machines):** Janus builds and works (in an Ubuntu 18.04 container for the analysis). It reaches 3.3× on Polybench but does not speed up gzip, xz or x264 (0.78× to 1.0×, same bytes): in gzip and xz it finds no safe loops and in x264 only 16-iteration loops. Its fast mode gives wrong outputs or hangs. Next review (X12): DOACROSS or speculative loops, or porting Janus to a modern DynamoRIO.

## 4. Architecture

**[Proposal]** FCM is **not a scheduler**. It is a set of pieces that propose pieces of work and size threads; the usual Master and Worker make the decisions.

```mermaid
flowchart TB
  subgraph master [Master]
    sched["Usual scheduler<br/>(assign, batches, too_slow)"]
    cost["Cost model per type<br/>(history, calibration, network)"]
    catalog["Catalog of adapters<br/>and runtime profiles"]
  end
  subgraph worker [Worker]
    rm["Resource Manager<br/>(cgroups, budget)"]
    threads["Thread sizer<br/>(from effective limits)"]
    intercept["Command interceptor<br/>(generalizes cc)"]
    job["Job<br/>(sub-cgroups if split locally)"]
  end
  lab["Lab (level C)<br/>outside production"]
  prof["Profiler (level B)"]
  catalog --> sched
  cost --> sched
  sched -- "pieces and jobs" --> rm
  rm --> threads
  threads --> job
  intercept -- "commands as units" --> sched
  prof -. "data for adapters" .-> catalog
  lab -. "published results only" .-> catalog
```

| Piece | Level | Where |
| --- | --- | --- |
| Catalog of adapters and runtime profiles | A | Master (with the job types) |
| Thread sizer | A | Worker, when preparing the job |
| Command interceptor | A | Client and Worker, as compilation does today |
| Cost model per type | A | Master |
| Profiler | B | Separate tool |
| Lab | C | Test machines |

## 5. Integration with the scheduler and the Resource Manager

**[Proposal] One authority per level:**

| Level | Authority | Decides |
| --- | --- | --- |
| Between machines | **Master** (assign, batches) | Which Worker, when and in how many pieces |
| Inside the machine | **Worker's Resource Manager** (cgroups) | CPU, memory and process limits |
| Inside the job | **The program's runtime** | Its threads, with the number Fusion gives it |

Rules:

1. FCM only proposes pieces (as batches do) and sets threads. It has no queue and hands out no resources of its own.
2. What FCM spreads across local cores runs in sub-cgroups **inside the job's cgroup**: even if it gets it wrong, the kernel does not let it go past the budget.
3. **[Fact] A precedent not to repeat:** compilation units have their own slots, outside the jobs' budget (a limit documented in the [scheduler](scheduler.md)). FCM does not create a third share.
4. More threads usually use more memory: sizing takes into account the job's memory limit and the owner's reserve.
5. Predictive compute's speculative work keeps its lowest priority. FCM does not speed it up at the cost of real work.

## 6. Adaptive granularity

**[Fact] Measured data:**

- A normal job costs ≈ 1.35 s more than starting it directly.
- Compilation uses a specialized channel (`Place`) that is much lighter. **[Hypothesis]** Tens of milliseconds per unit: not measured on its own.
- The T410 is ≈ 3.3 times slower than the ASUS in the calibration.

**[Proposal] Three places to run**, decided per type:

| Where | When | Mechanism |
| --- | --- | --- |
| **Inline** (not split) | Short units, or a lot of data for little computation | Nothing |
| **Local cores** | Medium units, or data not worth moving | Runtime threads (A1) or sub-cgroups |
| **Workers** | Long units and a low data-to-computation ratio | Batches or the units channel |

Work runs on another Worker only if:

```latex
\frac{W}{N_{\text{local}}} \;>\; s \cdot W_{\text{piece}} + T + O
```

with W = total work on the local machine, N = free cores, s = how many times slower the Worker is, T = transfer (with the measured `download_bps`), O = fixed cost per job.

- The Master decides with each type's history, as it already does with batch pace, and with hysteresis so it does not jump between places.
- **[Fact] X9, on the three machines (19-12-2026):** on local cores it pays off from 10 ms units (starting a process costs 0.7–1.4 ms). A Fusion job adds 36–137 ms end to end, and 64 MiB of data another 130–340 ms, so on Workers it pays off from units of about 1 s.
- **[Hypothesis]** The exact thresholds per type and the hysteresis: the cost model is missing.

## 7. Correctness

- The output of a parallel variant is compared with the original program's with 1 thread: **equal in bytes**, or equivalent by a declared comparator.
- **[Fact]** Some tools change their bytes with the number of threads (`xz`, parallel `gzip`, numpy with OpenBLAS; ffmpeg gives an equivalent output with the `vq-1` comparator). In that case the number of threads goes into the [computational cache](computational-cache.md#42-recipe-r-input-identity) recipe.
- In floating point, adding in another order changes the bits. A parallel variant of a numerical program is only accepted with a declared, documented comparator.

## 8. Known limitations

- Amdahl: the sequential part limits any technique.
- `LD_PRELOAD` does not work with static binaries or setuid.
- Adapters are manual work, one per program.
- Parallelism across machines only pays off with long units.
- The T410 heats up (86 °C with 4 CPUs) and may lower its frequency: measurements must record the temperature.
- Level C techniques only exist as research prototypes and are not tested on our machines.

## 9. Research lines

1. Profiles without source code to choose adapters (B1).
2. Intercepting library calls (B3).
3. Transparent execution of programs and scripts (widened A3): security, reproducible environment, dependencies, validation, communication and parallelism, in [transparent-execution.md](transparent-execution.md).
4. Dynamic binary parallelization with Janus and DynamoRIO (C1), first with simple loops and then with a real tool.
5. Thread-level speculation without hardware help (C2): check whether usable implementations exist.
6. Speculative process copies (C3), together with predictive compute.

## 10. Planned changes in Fusion

The first two rows are **[Fact]** (A1); the rest is **[Proposal]** and does not exist.

| Piece | Change |
| --- | --- |
| `job-types.json` | **[Fact]** `{threads}` in the arguments of any type |
| `executor.rs` and `sandbox.rs` | **[Fact]** Threads computed from the effective limits (`cpu.max` quota and affinity, never `nproc`) and passed to the program |
| `fusion-resources` | Sub-cgroups inside a job's cgroup |
| `fusion-build` | Generalized command interceptor |
| `assign.rs` and batches | Cost model per type to choose where to run |

## References

- R. Zhou, T. M. Jones. *Janus: Statically-Driven and Profile-Guided Automatic Dynamic Binary Parallelisation*. CGO 2019 ([PDF](https://www.cl.cam.ac.uk/~tmj32/papers/docs/zhou19-cgo.pdf), [project](https://www.cl.cam.ac.uk/research/comparch/research/janus.html), [code](https://github.com/CompArchCam/Janus)).
- R. Zhou, T. M. Jones. *The Janus Triad*. VEE 2019 ([PDF](https://www.cl.cam.ac.uk/~tmj32/papers/docs/zhou19-vee.pdf)).
- S. Campanoni et al. *HELIX: Automatic Parallelization of Irregular Programs for Chip Multiprocessing*. CGO 2012 ([summary](https://vlsiarch.eecs.harvard.edu/publications/helix-automatic-parallelization-irregular-programs-chip-multiprocessing)).
- S. Campanoni et al. *HELIX-RC*. ISCA 2014 ([PDF](https://classes.engineering.wustl.edu/cse560m/papers/p88-campanoni.pdf)).
- S. Garcia, D. Jeon, C. Louie, M. B. Taylor. *Kremlin: Rethinking and Rebooting gprof for the Multicore Age*. PLDI 2011 ([DOI](https://www.doi.org/10.1145/2048066.2048108)).
- FlexiBLAS ([project](https://www.mpi-magdeburg.mpg.de/projects/flexiblas), [LD_PRELOAD limits](https://cscproxy.mpi-magdeburg.mpg.de/mpcsc/koehlerm/talks/2018_FIN_Flexiblas.pdf)).
- XGBoost: threads against CPU quota ([issue 7653](https://github.com/dmlc/xgboost/issues/7653)); [CFS bandwidth control](https://docs.kernel.org/6.11/scheduler/sched-bwc.html).
- [DynamoRIO](https://dynamorio.org/).
