# Predictive compute

*Español: [../computo-predictivo.md](../computo-predictivo.md)*

Use the CPU nobody uses on the Workers to compute ahead of time what will probably be asked for, and serve it at once only if the request is exactly the same computation.

**Status:** in design; nothing is implemented. Phase 0 (measuring the machines and the network) is approved. Phase 1 (prototype) starts when Phase 0 meets the [four conditions](#conditions-to-start-phase-1). Tracking in the [ROADMAP](../../ROADMAP.md#investigación-cálculo-anticipado-predictive-compute) (Spanish).

**Result store:** the store this document describes (key, tables, confirmation and disputes) is the same as the [computational cache](computational-cache.md) (FCC): it is built once and shared. This document produces results; FCC identifies, validates, keeps and serves them. See [section 15](#15-integration-with-the-unified-store-fcc) and the [computational architecture](computational-architecture.md).

**Prototype scope:** CPU only, single-process jobs with files, between the ASUS and the X280. Left out: GPU, groups (MPI, Ray), services, compilation (it already has its own cache), Blender, Python and context-based prediction.

## 1. The idea

Three things must be told apart:

| Level | What Fusion knows | Example | If it fails |
| --- | --- | --- | --- |
| Share | The exact task, already asked for | `fusion job submit`, a batch | Nothing: the job was needed |
| Bring known dependencies forward | What will be needed, from history or because a file changed | `fusion watch` compiles what an edit touches | Extra work |
| Predict | Only a probability | The next frame, the next filter | Work, network and energy wasted |

Fusion already does the first two. This line adds the third for generic jobs.

**Safety rule:** the result is stored under the key of what was really computed, and only handed over if the request has exactly that key. A bad prediction can waste work, but never give a wrong result.

**What it reuses:** the queue, priorities, preemption and cancellation (`jobs.rs`, `assign.rs`), the SHA-256 store, the shared cache's key pattern (`shared_cache.rs`), the Worker's cgroups and `ahead::on_battery()`. There is no second scheduler and no second cache: the result store is the [computational cache](computational-cache.md)'s.

**What is missing:** the result key, the results table, a cancellable speculative priority with its own budget and a minimal API.

```mermaid
flowchart TB
  app["App or adapter<br/>hint: «compute R just in case»<br/>request: «give me R's result»"]
  hist["Master history (phase 2)"]
  subgraph master [Master]
    key["Result key<br/>K = H(recipe, environment)"]
    store["Content store<br/>key → result"]
    queue["Queue and priorities<br/>cancellable speculative level"]
  end
  slow["Idle Worker<br/>computes speculative work"]
  fast["Fast Worker<br/>real work"]
  app -- "hint or request" --> key
  hist -- hints --> queue
  key -- "if it exists" --> store
  key -- "if not, launch" --> queue
  store -- "hit: at once" --> app
  queue -- speculative --> slow
  queue -- real --> fast
  slow -- result --> store
  fast -- result --> store
```

## 2. When it pays off

W = seconds of a task on the fast machine; s = how many times slower the Worker is; T = transfer = 2 × RTT + bytes / bandwidth (over Wi-Fi, RTT ≈ 5 ms and 6–9 MiB/s).

- **Competing for the same tasks**, a slow Worker adds little: the speed-up is at most 1 + 1/s (with s = 12, 8.3 %).
- **While the fast machine is busy** with its owner, everything the slow Worker does is a gain.
- **Ahead of time**, with L = wait saved, p = hit probability, C = cost of a miss and A = available lead time:

```latex
s\,W + T \le A \qquad\text{and}\qquad p \cdot L - (1-p) \cdot C > 0
```

With idle machines C is small, so it pays off even with a moderate hit rate. The hard condition is lead time: with s = 12, a 5 s task needs about 60 s of notice.

| Use | Verdict | Reason |
| --- | --- | --- |
| Compiling | Already exists | `fusion watch` |
| Science and simulation (sweeps, Monte Carlo) | Yes | Small results; batches and retries already exist |
| Procedural generation from a seed | Yes, if deterministic | Tiny input, heavy computation |
| Asset processing (textures, thumbnails) | With conditions | If the result is large, the network needs a lot of lead time |
| Data (aggregates, indexes) | With conditions | Inputs can be large |
| AI on CPU | Limited | Slow on small machines |
| Real-time help for a game | No | 16.7 ms per frame against Wi-Fi latency and spikes |

## 3. Identity of a computation

Two requests share a result only if they have the same key. The Master always computes it, never the client.

| Concept | What it includes | Who computes it |
| --- | --- | --- |
| Recipe R | Key version, type, the type's declared version, `fixed_args` and arguments in order, input manifest (path, SHA-256, size, executable; sorted by path), fixed environment (`PATH`, `LANG`, without `FUSION_JOB_ID`) | The Master, from the request |
| Environment E | Program SHA-256, library fingerprint (SHA-256 of each library the loader resolves), architecture and, if the type declares `hardware_sensitive`, CPU model and flags | Each Worker, per type, when registering |
| Key K = H(R, E) | The identity of a result | The Master |
| Capability | Has the type, is connected, can speculate and has room in its budget | The Master, on each placement |

Canonical encoding: each field with its name and length in front, in a fixed order, in UTF-8.

Rules:

1. Two Workers with a different E never share K.
2. A request only gets a confirmed result of K = (R, E) if a Worker with that E is connected on which the Master could have run it (respecting `--node` and the requirements).
3. If no Worker offers an E any more, its results are evicted.
4. The two runs of a confirmation have the same E: on another Worker with that E or, if there is none, on the same Worker later. Which of the two it was is recorded.
5. Keys from different environments are never merged, even if they give the same output.

**Accepted types:** ELF program with sandbox, without `read_only` folders, marked `cacheable: true` and passing qualification (section 9). Examples: a synthetic load and single-binary tools like `xz` or `zstd`. Scripts, Python, Blender and programs that load modules at run time (`dlopen`) are not accepted, because their key would not cover what really runs.

## 4. States and flows

```mermaid
stateDiagram-v2
  direction LR
  state "No result" as none
  state "Queued (speculative)" as sq
  state "Computing (speculative)" as sr
  state "Queued (real)" as rq
  state "Computing (real)" as rr
  state "Done" as done
  state "Failed" as failed
  none --> sq: hint
  none --> rq: request
  sq --> sr
  rq --> rr
  sq --> rq: promote
  sr --> rr: promote
  sq --> none: cancel
  sr --> none: cancel or fails
  sr --> done
  rr --> done
  rr --> failed: fails after retries
  done --> none: evicted
```

**Rule:** what someone waits for is never cancelled; speculative work is cancelled when a real job needs its place or when it expires.

- **Hint** ("compute R just in case"): if it is already done, its last use is updated; if it is running, the interest is noted; if it does not exist, the type is cacheable and budget is left, it is launched with an expiry date; if not, it is dropped and the reason noted.
- **Real request** ("give me R"): if done, it is handed over at once; if speculative queued or running, it is **promoted** without restarting it; if it does not exist, it is a normal job.
- **Duplicate:** if what is left of the promoted job (r) is more than what a free fast Worker would take from scratch plus the transfer, it is also launched there and the first wins. Without history to estimate r, it is duplicated if the Worker is at least 3 times slower. Never duplicated on the same Worker.
- **Another real job needs the place:** the speculative one is cancelled (not frozen, to free its memory).
- **Deduplication:** at most one computation per key (two if duplicated on purpose). Other requests for that key are noted as interested and get the same output. Cancelling from a client only removes its interest.

## 5. Data and transactions

New tables in the Master's database:

- `results`: key (unique) and state ∈ {open, unconfirmed, confirmed, disputed}.
- `executions`: one row per run, with key, `job_id` (unique), role ∈ {speculative, real, duplicate, confirmation}, outcome ∈ {active, done, failed, abandoned}, output SHA-256 and manifest.
- `interests`: key, client and kind (real or hint).

"Queued", "computing", "speculative" and "promoted" are not stored: they are read from the job in `jobs`, so they cannot contradict each other.

Each read-decide-write sequence goes inside `BEGIN IMMEDIATE`. SQLite allows only one write transaction at a time and its transactions are serializable ([transactions](https://www.sqlite.org/lang_transaction.html), [isolation](https://www.sqlite.org/isolation.html)). Orders to the Worker (promote, cancel) are sent after the COMMIT. They are idempotent, and on reconnection the Master sends again what the database says.

Invariants, checked in the tests and at start-up:

1. At most one `results` row per key.
2. At most one active speculative or real run per key, and one duplicate.
3. If there is a real interest, no active run of that key is speculative: promotion goes in the same transaction as the interest.
4. Confirmed ⇔ at least two done runs with the same output and none different. Disputed ⇔ at least two with different outputs.
5. Every active run has its active job in `jobs`.
6. `clean_files()` keeps the files of every done run of a key not evicted.

| Case | What happens |
| --- | --- |
| Two real requests at once | The first creates the row, the run and the job. The second sees the active run and only adds its interest |
| Real request while a speculative one is being cancelled | If the request came first, the cancellation is undone and it is promoted. If it came after, a new real run is created. The abandoned one, if it ends, is stored as done, but is not active again |
| Two duplicates ending almost at once | The first hands over the output. If the second gives the same, it is confirmed; if another, disputed |
| Worker that finishes and loses the connection | Sends the result again when it reconnects, however long it takes (fixed on 19-12-2026). If it does not come back, the Master interrupts the job: retried if someone waits for it and dropped if not. A late report changes nothing |
| Master restart during a promotion | Before the COMMIT nothing changed. After, on reconnection the Worker reports each job's mode and the Master resends the promotion |

**When the Master starts**, before accepting requests and again at the end of the grace period: an entry without an active job goes to `No result` (or `unconfirmed` if it left outputs); a done entry without its files goes to `No result`; an expired speculative one with no interested parties is cancelled; hints are dropped; disputes and quarantines are kept.

## 6. CPU, memory and promotion on the Worker

**Idle CPU.** Each speculative job runs in its own systemd scope, at the root of the user manager, with `CPUWeight=idle`:

```sh
systemd-run --user --scope -p Slice=-.slice -p CPUWeight=idle \
  -p MemoryMax=… -p MemorySwapMax=0 -p TasksMax=… -p Delegate=yes …
```

The usual sandbox goes inside. `CPUWeight=idle` is the same as `cpu.idle` ([systemd.resource-control](https://www.freedesktop.org/software/systemd/man/latest/systemd.resource-control.html)), and an idle group only yields with a guarantee to its siblings. At the root of the user manager, its siblings are `app.slice`, `session.slice` and `background.slice`, that is, all the user's programs. Measured on the ASUS (Linux 7.2, systemd 255), with an owner CPU loop on the same core:

| Placement | CPU the speculative job takes |
| --- | --- |
| `cpu.idle=1` inside the Worker's tree | 16–55 % depending on the owner's branch: **does not yield** |
| Scope at the root with `CPUWeight=idle` | 0 % against all three branches |
| The same scope, promoted to `CPUWeight=20` | 17–24 %, with the same PID |

**Requirements:** a systemd user manager, systemd 252 or newer, Linux 5.15 or newer and the `cpu` controller delegated to the user. If any is missing, the Worker does not speculate (for example on Alpine or Ubuntu 22.04). Yielding the CPU to system services or other users is not guaranteed.

**Memory: fixed partition.** With a budget B and a speculative share S (25 % of B by default):

- at start-up, the Worker sets `jobs/memory.max = B − S` (and the same with `pids.max`);
- each scope carries its `MemoryMax`, and a new one is only admitted if the sum of those limits fits in S;
- so the kernel guarantees the total never exceeds B;
- cost: with speculation on, real jobs have at most B − S.

**Promotion:** `systemctl --user set-property --runtime <scope> CPUWeight=<Worker weight> CPUQuota=<job limit>`. The job stays in its scope, within S, until it ends. If the command fails, it goes on at idle priority and the Master launches a duplicate on another Worker.

**Cancellation:** write to the scope's `cgroup.kill`. It must leave, within 2 s at most: no cgroup, no processes (including those that did `fork` + `setsid`), memory freed, CPU at rest, the folder deleted and the entry in `No result`. If the connection to the Master is lost, speculative work stops at once; real work waits 120 s as today.

## 7. Speculative budget

Speculative work lives inside the quotas the Worker already has ([configuration](configuration.md)) and only if its owner turns it on.

| Resource | Default limit |
| --- | --- |
| Turning on | Off; turned on with `--speculative idle` |
| CPU | 50 % of `--max-job-cpus`, and only what nobody uses |
| Memory | S = 25 % of `--max-job-memory` |
| Energy | Nothing on battery |
| Network | 500 MiB per hour |
| Storage on the Master | 1 GiB of unused speculative results; they are deleted first |
| Jobs at once | One per Worker; if another comes, the oldest is cancelled |

## 8. Minimal API

It uses the Master's local socket, with permissions for its user only, and in a later phase the Worker's socket, which forwards to the Master over the existing mTLS channel. Inputs are uploaded by content with `PutArtifact`.

| Operation | Input | Answer |
| --- | --- | --- |
| `Submit` | type, arguments, input manifest, mode (`speculative` or `real`), priority, `useful_until`, maximum time | key, state |
| `Status` | key | state, Worker, whether it came from the cache |
| `Wait` | key, maximum time | done (output manifest), failed (cause) or "not yet" |
| `Release` | key | removes the interest; cancels if it was the last and is speculative |
| `GetArtifact` | SHA-256 | the file |

On the command line: `fusion job submit --speculative --useful-for 10m`, `fusion job get <key> [--wait]` and `fusion job release <key>`.

## 9. Determinism

Only a **confirmed** result is handed to another client: two independent runs with the same output.

1. **Type admission:** `cacheable: true`, sandbox, ELF with a library fingerprint, and a qualification of 10 runs with 3 different inputs on at least 2 Workers, all with the same output.
2. **Confirmation:** each result starts `unconfirmed` and becomes `confirmed` when a second run gives the same output. The second deliberately changes what should not matter: another CPU affinity, another core count, another `FUSION_JOB_ID`, another moment and, if there is one, another Worker with the same E.
3. **Real request on something unconfirmed:** the copy is not handed over; it runs, and that run counts as the second.
4. **Mismatch:** the entry becomes `disputed`, the type goes into quarantine, its results are deleted and the owner is told. Leaving quarantine needs a new version of the type or qualifying it again.

This **detects mismatches; it does not guarantee the program is deterministic**. It does not catch errors both runs share (same E and same hidden dependency), nor rare failures: if a run differs with probability q, the chance of not seeing it in n results is (1 − q)ⁿ (with q = 1 %, 50 % after 69 results). It is enough for the prototype because it only admits the closed list of types, on machines with a single owner. With Workers of several owners it would not be.

## 10. Isolation

| Layer | What it gives | What it does not |
| --- | --- | --- |
| cgroups v2 | CPU, memory and process limits; killing the whole group | Nothing about files or network |
| bubblewrap (sandbox) | New namespaces, read-only `/`, hidden `/home`, `/root`, `/run`, `/tmp`, `/var`, `/mnt`, `/media` and `/srv`, clean environment, fixed working folder | No seccomp; same kernel; `/etc` and `/usr` readable |

That is why only sandboxed types can be cacheable. None of this protects against a compromised kernel.

## 11. Validation

**Configurations:** B0 the fast machine alone, without Fusion; B1 Fusion shares without speculating; B2 perfect hints; B3 "next in the sequence"; B4 random predictor; B5 B3 without the slow Worker.

**Sequences:** 200 requests; T1 regular, T2 with 30 % deviations and T3 random; lead time of 2 s, 10 s and 60 s.

**Metrics**, always separately and never summed into one figure:

| Metric | Definition |
| --- | --- |
| Wait saved | Wait with B1 − wait with the configuration, per request (median and p95) |
| CPU used | `usage_usec` of all runs, per useful result |
| Wasted work | CPU of runs whose result was never used, as % of the speculative CPU |
| Extra energy | ΔE of each machine against B1 via RAPL, minus idle; absolute values are never compared across machines |
| Impact on the owner | Slowdown of a fixed load and p99 delay of a 10 ms task that wakes every 100 ms |
| Net benefit | Wait saved − time lost by the owner |

Hit = result ready when asked for. Intervals are 95 %, with a block bootstrap over sequences, and each run must pass on its own.

| Experiment | Criterion |
| --- | --- |
| E0. Calibrate s, RTT, MiB/s and joules per task | Data only |
| E1. Model (B1, 200 tasks, 5 runs, in a different session from E0) | Within ±5 % of the formula |
| E2. Protect the owner (fixed load with and without B3; ABBA pairs, as many as a pilot of 10 says, 60 at most) | Slowdown ≤ 3 % (upper bound) |
| E3. Hits and wait | T1 with B3: hit rate ≥ 50 % and wait −30 %. T2: wait −15 %; if not, the result only holds for regular patterns |
| E4. Net benefit | > 0 on T1 and T2; on T3, not worse than B1 by more than 1 %, wasted CPU ≤ speculative budget and extra energy ≤ 5 % of B1 |
| E5. Energy | Wasted energy ≤ 40 % of the speculative energy; energy per second saved ≤ the fast machine's average power in use |
| E6. Cancel in time (100 times) | p95 ≤ 1 s until the real job starts |
| E7. Key safety (1000 minimal changes) | 0 results handed over by mistake |
| E8. Concurrency (4 clients, 50 keys, 20 rounds) | One computation per key; all get the same SHA-256 |

If E2, E3 or E4 fail, the predictive part does not go on.

**Energy:** package RAPL (`/sys/class/powercap/intel-rapl:0/energy_uj`), read every 10 s and correcting counter wrap-around; with the machines plugged in and the battery full, the same power profile and 5 min of rest before measuring.

## 12. Tests

"CI" = automated; "Machines" = on the ASUS and the X280, because CI has no systemd user manager or delegated cgroups.

| No. | Test | Must show | Where |
| --- | --- | --- | --- |
| P1 | Hot promotion | Same PID; CPU against the owner goes from ≤ 2 % to ≥ 10 % | Machines |
| P2 | Promotion that fails | Goes on at idle priority; the Master launches a duplicate and the first wins | Machines |
| P3 | Memory on promotion | Real and speculative together never exceed the budget | Machines |
| P4 | Library fingerprint | Changing a library gives another key | CI |
| P5 | Program that is a script | Not accepted as cacheable | CI |
| P6 | Qualification | A program that writes the time fails; a deterministic one passes | CI |
| P7 | Hidden dependency (a different `/etc` file on each Worker) | Disputed and quarantined; nothing handed over | Machines |
| P8 | Real request on something unconfirmed | It runs; if it matches, it becomes confirmed | CI |
| P9 | Cancel midway (program with `fork` + `setsid` that ignores `SIGTERM`) | Everything freed in 2 s or less | Machines |
| P10 | Cancel during a 500 MiB upload | No result recorded; leftovers deleted | Machines |
| P11 | Cancel while downloading inputs | Nothing starts; CPU and memory at rest | Machines |
| P12 | Master–Worker link cut | Speculative stops; real goes on for 120 s | Machines |
| P13 | Master restart with jobs running | Invariants hold; real jobs are recovered | Machines |
| P14 | Restart with files deleted from the store | The entry goes to `No result` | CI |
| P15 | Worker that does not meet the requirements | Does not speculate | CI |
| P16 | Isolation: read `/home`, open the network, see processes | All fail | CI |
| P17 | Worker that returns altered output | Detected if the pair ran on different Workers | CI |
| P18 | RAPL counter wrapping around | The computed energy is right | CI |
| P19 | Global memory: B = 2 GiB, S = 512 MiB, 20 speculative jobs of 200 MiB and 50 promotion rounds | The sum never exceeds B and the account never exceeds S | Machines |
| P20 | Idle CPU against the owner in the three branches | ≤ 2 %; after promotion, same PID and ≥ 10 % | Machines |
| P21 | Two Workers with a different E | Different keys; a result of one E is not handed over if only Workers with another are present | CI |
| P22 | `--node` pinned to a Worker with another E | The first one's result is never handed over | CI |
| P23 | Request against cancellation, 1000 random rounds | No invariant fails | CI |
| P24 | Duplicates ending 1 ms apart | No invariant fails | CI |
| P25 | Late report after retrying on another Worker | Changes nothing | CI |
| P26 | Failures injected right after the COMMIT and after sending | After restart, no invariant fails | CI |
| P27 | 8 hours of random sequences | No invariant ever fails | Machines |
| P28 | Speculation off | Same performance as without this feature | Machines |
| P29 | Program that changes its output 1 time in 10 | The real detection rate is measured and published | CI |

## 13. Changes in Fusion

| Piece | Change |
| --- | --- |
| `jobs.rs` | `result_key` column and `results`, `executions` and `interests` tables; schema migration with the automatic backup |
| Priorities | Internal level −2 (`speculative`); the CLI keeps `low`, `normal` and `high` |
| `assign.rs` (`preempt`) | A speculative victim is cancelled instead of frozen |
| `clean_files()` | Keeps the files `results` refers to |
| `job-types.json` | Optional `cacheable` and `hardware_sensitive` fields. An old Worker rejects the file with those fields (`deny_unknown_fields`), but Workers update themselves |
| `JobTypeInfo` | Program SHA-256 and library fingerprint when registering; an old Worker leaves them empty and its types are not cacheable |
| `limits.rs` | One scope per speculative job and `jobs/` at B − S |

## 14. Plan

1. **Phase 0: measure, without touching the code.** E0, choose the real load, check the X280's requirements and RAPL, repeat the idle-CPU measurement there, compare the two machines' E, the E2 pilot and a literature search before claiming anything new.
2. **Phase 1: prototype.** Sections 3–10, with tests P1–P29 and experiments E1–E8.
3. **Phase 2: history.** Predict what usually comes after each job, as `history.rs` already does for compilation.
4. **Phase 3: API from other machines** and a first adapter.
5. **Phase 4 (optional): context-based prediction**, only if phases 2 and 3 fall short.

Heterogeneous CPU/GPU computing is a separate line, with its own report.

### Conditions to start Phase 1

1. The X280 meets the requirements: systemd 252 or newer, Linux 5.15 or newer, the `cpu` controller delegated and RAPL readable.
2. On the X280, speculative work yields the CPU (≤ 2 % against the owner) and keeps its PID when promoted.
3. There is an accepted job type with positive expected benefit per section 2, with the values measured in E0.
4. The E2 pilot allows doing E2 with 60 pairs or fewer.

If 1 or 2 fail, only the ASUS speculates. If 3 fails, it does not go on.

## 15. Integration with the unified store (FCC)

**[Proposal]**, added on 19-12-2026. It changes no earlier decision in this document: it only says which part belongs to each component.

| Becomes FCC's (both use it) | Stays with predictive compute |
| --- | --- |
| The key K = H(R, E) and its encoding (section 3) | Hints, history and prediction (sections 1, 2 and 14) |
| Identity rules 1–5 (section 3) | Speculative states, promotion and duplicates (section 4) |
| The `results`, `executions` and `interests` tables, their transactions and invariants (section 5) | Idle CPU, memory partition and systemd scopes (section 6) |
| Confirmation, dispute and quarantine (section 9) | Speculative budget (section 7) |
| Keeping the results' files (`clean_files()`) and eviction | API with `speculative` and `real` modes (section 8) |
| Admission of cacheable types (`cacheable`, `hardware_sensitive`) | Experiments E0–E8 and tests P1–P29 |

What stays the same:

- Phase 1's scope (CPU only, single-process jobs with files, ASUS and X280) and the four conditions to start it.
- Rule 5: keys of different environments are never joined. FCC studies a measured equivalence between environments, but it would only be adopted with an explicit decision changing this rule, after experiment X5.
- An unconfirmed result is not handed to another request.

What FCC adds, as a proposal and outside Phase 1:

- A **closed root** for cacheable types (instead of `/` read-only), because `/etc` and `/usr` are readable and have no hash (section 10 and test P7).
- The number of threads and the time zone inside recipe R.
- Results of normal jobs also go into the store, not only speculative ones.

Order: FCC's minimal store **is** the data part of this document's Phase 1; it is built once. Joint experiments and phases in the [computational architecture](computational-architecture.md#7-dependencies-between-phases).

## References

- Content keys: [Bazel, remote cache](https://bazel.build/remote/caching), [Remote Execution API](https://github.com/bazelbuild/remote-apis/blob/main/build/bazel/remote/execution/v2/remote_execution.proto), [Nix, derivations](https://nix.dev/manual/nix/stable/store/derivation/), [sccache](https://github.com/mozilla/sccache).
- Deduplication by key: [Dask](https://distributed.dask.org/en/stable/client.html). Ray does not memoize ([tasks](https://docs.ray.io/en/latest/ray-core/tasks.html)).
- Shared caches and preloading: [Unreal Derived Data Cache](https://dev.epicgames.com/documentation/en-us/unreal-engine/using-derived-data-cache-in-unreal-engine), [Fossilize](https://github.com/ValveSoftware/Fossilize), [Godot, background loading](https://docs.godotengine.org/en/stable/tutorials/io/background_loading.html).
- Speculation: [Chrome speculation rules](https://developer.chrome.com/docs/web-platform/prerender-pages) (fixed limits and cancelling the oldest), [Outatime](https://www.cs.princeton.edu/courses/archive/fall15/cos518/papers/outatime.pdf), [Sprint](https://liberty.princeton.edu/Publications/oopsla11_sprint.pdf).
- Remote GPU (separate line): [rCUDA](https://network.nvidia.com/pdf/whitepapers/rCUDA_Middleware_and_Applications.pdf).
- Linux: [systemd.resource-control](https://www.freedesktop.org/software/systemd/man/latest/systemd.resource-control.html), [powercap (RAPL)](https://www.kernel.org/doc/html/latest/power/powercap/powercap.html).
