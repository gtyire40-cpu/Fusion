# Predictive compute

*Español: [../computo-predictivo.md](../computo-predictivo.md)*

Use the CPU nobody uses on the Workers to compute ahead of time what will probably be asked for, and serve it at once only if the request is exactly the same computation.

**Status:** Phase 0 (measuring the machines and the network) is closed (20-12-2026): the [four conditions](#conditions-to-start-phase-1) are met, with the watcher that freezes speculative work. The Phase 1 prototype and [Phase 2](#phase-2-history) are built and only partly measured. Tracking in the [ROADMAP](../../ROADMAP.md#investigación-cálculo-anticipado-predictive-compute) (Spanish).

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

W = seconds of a task on the fast machine; s = how many times slower the Worker is; T = what is added to the computation = F + 2 × RTT + input / down + output / up. F is Fusion's fixed cost per job (submitting, queue and dispatch, sandbox and start, learning that it ended): about 0.15 s on the X280. Down (towards the Worker) and up (the result) are measured separately: about 9 and 5.7 MiB/s on the plugged-in X280 over Wi-Fi. Until 24-12-2026, T was only 2 × RTT + bytes / bandwidth. **The new formula is not validated on the machines yet** (E1, [section 14](#the-e1-formula-changed-24-12-2026)).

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

**Accepted types:** ELF program with sandbox, marked `cacheable: true` and passing qualification (section 9). Examples: a synthetic load and single-binary tools like `xz` or `zstd`. Python and other programs that load modules at run time (`dlopen`) are in with the [closed root](job-types.md#51-closed-root-closed_root-true), which puts their folders (`read_only`) in the key; without it they are not accepted, because their key would not cover what really runs. Scripts, only as a file of their interpreter.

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

**Change decided on 20-12-2026, after phase 0:** the per-job idle scope does not protect the owner on its own (desktops outside the user manager, SMT, cache), and the Worker already freezes all its jobs while the owner uses the CPU ([`owner.rs`](../../crates/fusion-worker/src/owner.rs)). So, in phase 1, a speculative job is **a normal job with priority −2** inside the Worker's jobs cgroup: the same watcher protects it, and **promoting it means changing its priority on the Master**, without touching the Worker. Per-job scopes and promotion through `systemctl` are not needed, and tests P1, P2 and P20 go away. The rest of this section stays as the earlier design, in case measurements force a return to it; the memory partition and cancellation remain.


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

Repeated on 20-12-2026 with `target/rm/pc0/idle.sh` (10 s per case, loops pinned to core 0), on the ASUS and on the X280 (Linux 7.0, systemd 255):

| Machine | Idle scope against app / session / background | Promoted to `CPUWeight=20` | Same PID |
| --- | --- | --- | --- |
| ASUS | 0.5 / 0.4 / 0.9 % | 29 / 19 / 40 % | yes |
| X280 | 0.3 / 0.3 / 1.0 % | 17 / 17 / 40 % | yes |

Against `background.slice` the promoted scope takes more (40 %), because that branch weighs less.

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
| bubblewrap (sandbox) | New namespaces, read-only `/`, hidden `/home`, `/root`, `/run`, `/tmp`, `/var`, `/mnt`, `/media`, `/srv` and the energy counters (`/sys/devices/virtual/powercap`), clean environment, fixed working folder | No seccomp; same kernel; `/etc` and `/usr` readable |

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
| E1. Model (B1, 200 tasks, 5 runs, in a different session from E0) | Each run's mean within ±5 % of the formula (or 0.05 s, if that is more: short tasks). Not met with the former formula (24-12-2026); pending with the new one |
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

**Done in Phase 1a (20-12-2026, code and CI only):** `cacheable` and `hardware_sensitive` in `job-types.json`; the Worker computes E at start (program SHA-256, libraries `ldd` resolves, `fixed_args`, architecture) and announces it in `JobTypeInfo`; the Master computes K when it sends each job (R also includes the CPU limit) and, if a confirmed result with its files exists, completes the job without sending it. It is served only on the Worker the job was going to, so rule 2 holds. Tables `results` and `executions`, schema 5 (copied before the change). A dispute quarantines the type and its version. A result unused for 7 days is deleted. Known limits: E is computed once when the Worker starts (a library updated without a restart shows only as a dispute); the thread count without a CPU limit is not in K (it would also show as a dispute). No `interests` or qualification: they move to 1b.

**Done in Phase 1b (20-12-2026):** `fusion job submit --speculative --useful-for 10m`, with internal priority −2 (schema 6, copied before the change). A speculative job goes only to a Worker where its type is cacheable (at most one per Worker), uses only free room and never freezes or stops others. When its room is needed it is cancelled (which frees its memory too), and also when `--useful-for` ends. If it ends before anyone asked for it, it queues the confirmation run on the same Worker, so the real request gets the result at once. A request with the same key as one already running waits for that run, lends it its priority (that is promotion, without a restart) and gets its output. So several identical requests at once cost a single run. The Master sends each request to the Worker that already has or is computing its result, if it meets the requirements. No qualification (moved to 1c). Known limits: the speculative budget S is "one speculative job per Worker"; the confirmation goes to the same Worker even if another one has the same E.

**Phase 1c, in progress (20-12-2026, lab: Master ASUS, Workers X280 and T410, type `zst`, one run per test):** automatic qualification: a type (with its version) is reused only once it has 3 confirmed results and no dispute. Measured:
- E7 (never deliver a wrong result): 10/10 reused in the control; 1000 variants (794 with one byte changed, 200 with another argument, 6 with another CPU limit) all ran; 0 wrong deliveries.
- E8 (identical requests at once): 4000 jobs (4 clients × 50 keys × 20 rounds), 99 keys, one output per key, at most 2 runs per key (the first and the confirmation) and never at the same time.
- E6 (giving way): the real request starts at p50 0.07 s, p95 0.11 s, max 0.12 s after the speculative job is cancelled (limit 1 s).
- E2 (not disturbing the owner, ABBA blocks on the X280): −0.29 %, 95 % interval [−1.57, 0.95] % (limit 3 %).
- E3/E4 (lead 4 s, 200 requests): sequence T1 without hints 1.165 s mean wait; T1 with hints 0.105 s (−91 %), 197/200 reused, at the cost of 400 extra runs (378 CPU-s against 190); T2 without hints 1.008 s (23 repeats reused). T2 with hints only as a guide, with a Worker on the ASUS (the X280 and the T410 were off, 21-12-2026): 0.941 s without hints against 0.177 s with hints (−81 %), 156/200 reused.
Pending: T2 with hints on the laptops, E5 (energy: only the X280 has RAPL and most work went to the T410), E1, T3, several lead times and several runs.
Finding: the X280 Worker hung three times (no heartbeats, no reconnection, all its threads waiting). The first suspicion (a full event queue) was wrong. The core dump of the third hang (21-12-2026) showed the cause: the heartbeat read the pause state with `borrow()` inside the same statement that awaits the Master's answer, so it held the read lock during that wait; if the owner watcher changed the pause at that moment, its `send_replace` blocked a runtime thread and nothing moved. It happens mostly when the watcher switches often (the installed Fusion Worker also runs on the X280). Fixed by reading the value in a statement of its own. Separately, the Master sends commands in one loop for all Workers: a hung Worker can slow dispatch to the others (not fixed).

T2 with hints on the X280 only (21-12-2026): mean wait 3.554 s (median 0.989 s; 156/200 reused) against 1.036 s without hints. One 517 s wait spoils the mean: a Timeshift backup at 21:00 paused the Worker and an already confirmed result waited, because it was only served when sending jobs to that Worker and a paused Worker gets nothing. Without that wait, ≈ 0.97 s: on the X280 hints barely improve the wait. X280 energy (E5, orientation): 5379 J in 1514 s (3.55 W) with hints against 1396 J in 1008 s (1.39 W) without. Change: the Master serves stored results even when the Worker is paused, since serving them does not use the Worker; the other jobs go back to the queue without counting an attempt. Tested on the X280 (21-12-2026), with its Worker paused by CPU load outside Fusion: 3 stored results served in 0.11 s each (0.06–0.11 s without pause); a new job waited queued with 0 attempts and ran when the pause ended (1 attempt).

But the wait on the X280 stayed at ~1 s (100 requests: mean 1.246 s, reused median 0.77 s). Cause: a temperature applet on the X280's desktop runs `sensors` every 5 s, ~200 ms of CPU; the owner watcher paused after 100 ms of use, so the Worker was paused ~1 s in every 5, and the Master did not pick a paused Worker even to serve it a stored result. Fixes: the watcher pauses after 250 ms of steady use (`POLLS` 2 → 5), and the Master picks the paused Worker when the result is confirmed and its type qualified. With both (X280, 21-12-2026, 100 requests): mean wait 0.314 s (median 0.095 s; reused 0.085 s, as on the ASUS), against 1.036 s without hints: −70 %. Energy 934 J in 433 s (2.16 W). The owner, with the same batch of 128 `xzpart` pieces: 3.52–3.74 s per load against 3.45–3.60 s without the batch (batch 48.8 s); that day the X280 was slower than on 20-12 (2.87–3.04 s without the batch).

T3 (random requests among 200 files) on the ASUS lab Worker, 22-12-2026, orientation (one machine, the same as the Master): without hints, mean wait 0.309 s (181 ran, 19 reused; 31 CPU-s; 6456 J in 862 s, 7.49 W); with hints, 0.233 s (−24.5 %, 95 % CI [−29.7, −18.5]; 86 reused, because each hint leaves a confirmed result that is eventually asked for at random; 37 more CPU-s, 48 % of it on keys never asked; 7195 J in 850 s, 8.47 W). E4 in T3: the wait is not worse (passes), but the extra energy is +11.4 % against the 5 % allowed (fails), and the wasted CPU (48 %) is above E5's 40 %. With more than 200 possible files, random hits would drop.

**Hint brake (23-12-2026):** the Master stops running a type's hints when fewer than 60 % of its last 40 scored hints (at least 20) were used within their `--useful-for`; braked hints are still scored, so the brake lets go by itself once they hit again. T3 again on the same ASUS Worker, orientation: mean wait 0.300 s against 0.323 s without hints (−7.1 %); package energy 6978 J against 6756 J (**+3.3 %**, E4 asks ≤ 5 %); speculative CPU 8.8–9.9 CPU-s (37 before), 31–36 % of it on keys never asked (E5 asks ≤ 40 %). T1 right after: the brake left over from T3 stopped the first 24 hints and let go by itself; then 175 of 176 hints hit. To repeat with the X280 plugged in. T2 on the T410 (23-12-2026, only its lab Worker, with the brake and a type `zstb` equal to `zst` but without history): mean wait 0.654 s without hints against 0.258 s with them (**−60.6 %**, median from 0.710 to 0.136 s), 156 of 200 reused; the brake never engaged (0 hints braked); 124 speculative CPU-s, 16 % of it on keys never asked. No energy: the T410 has no RAPL. E3 in T2 (wait −15 %) holds on the slow machine too.

## 14. Plan

1. **Phase 0: measure, without touching the code.** E0, choose the real load, check the X280's requirements and RAPL, repeat the idle-CPU measurement there, compare the two machines' E, the E2 pilot and a literature search before claiming anything new.
2. **Phase 1: prototype.** Sections 3–10, with tests P1–P29 and experiments E1–E8.
3. **Phase 2: history** (built on 31-12-2026, see below). Predict what usually comes after each job, as `history.rs` already does for compilation.
4. **Phase 3: API from other machines** and a first adapter.
5. **Phase 4 (optional): context-based prediction**, only if phases 2 and 3 fall short.

Heterogeneous CPU/GPU computing is a separate line, with its own report.

### Phase 2: history

The Master makes by itself the hints that had to be sent by hand in phase 1 (`--speculative`), for the types whose owner sets `"predict": true` ([job types](job-types.md)). It lives in [foresee.rs](../../crates/fusion-master/src/jobs/foresee.rs). The cache already covers an identical request, except the first time (its result has to be confirmed); this computes **new** ones and that confirmation ahead, with four rules:

| Rule | When | What it computes ahead |
| --- | --- | --- |
| `step` | The last 3 requests of the same type and files differ only in numbers that advance by the same amount (3, 4, 5; `o/03.png`, `o/04.png`…) | The next 2 |
| `follow` | For each of the last 3 files, another job came after this one, on the same file or on its result | That other job, as soon as this one ends with a new file |
| `again` | Asked for 3 times or more in 7 days, and its result is no longer good (its program or files were updated) | The same, once more (up to 8 per type) |
| `frames` | A whole Blender render starts right where another of the same scene ended within the last day (1–50, then 51–100), and «Render frames ahead» is ticked in «Choose». Only the scene's last render: an old chain does not count | The next stretch (101–150), piece by piece as the last one was split, up to 4 at a time |
| `repeat` | A request just gave the first result of its recipe (unconfirmed: asking again would run it again), and at least 3 different requests of that type came again among its last 200 of the day | The same once more, which confirms it: the next time it is served at once. 15 minutes to be used. Batch pieces are not looked at |

- **They are hints like the others:** priority below low, one per Worker, only in free room; cancelled if the room is needed or their time ends (from 1 minute to 2 hours, depending on the pace of the requests; 24 hours in `again`, 15 minutes in `repeat`).
- **Nothing on battery:** on a machine running on battery nothing is computed ahead, not even what was sent with `--speculative`, and what was running stops when it is unplugged. Workers 0.1.8 and earlier do not tell.
- **A brake of its own:** each rule and type stops under 60 % of hits once 5 are scored (20 for the ones sent by hand), and lets go by itself if it hits again.
- **A wrong guess only costs free CPU:** a request uses a hint only if its key is exactly the same.
- **The cost of a right one:** each hint runs twice, because a result is delivered once two runs agree.
- **What it ignores:** the pieces of a batch (except renders, with `frames`), jobs in a private network, and services.
- **From the panel (01-01-2027; tested on the ASUS with the installed 0.1.9: the tick is kept and does what it says):** in «Choose», **Go ahead in your jobs** makes every type that keeps results count, not only those that say `"predict": true`; **Render frames ahead** switches on `frames`; and **Keep the results of your jobs**, off, stops the cache and with it everything computed ahead. They are kept in the Master's database (table `choices`) and go for all of Fusion.
- **`frames`, tested on the ASUS** (01-01-2027, Blender 4.5 from blender.org with the dashboard's tick, choice set in the lab Master's database; 4-frame renders, 5 alternating rounds, `target/rm/blender-ficha/crudo-20270101-114329.csv`): the third render in a row, from 3.86 s to 0.04 s, 20 of 20 frames already made, 0 disputes, **accepted**. Cost: the round's CPU went from 71 to 142–240 CPU-s. Part was a bug (it also went ahead on old chains of the same scene, now fixed); the rest is that every frame computed ahead is computed twice to confirm it, like the rest of predictive compute, and that the last stretch computed ahead is never asked for. **Repeated with the installed 0.1.9** (the same afternoon, `crudo-20270101-164408.csv`): from 3.88 to 0.03 s, 20 of 20 already made, 0 disputes, and the round's CPU steady at 142 CPU-s (71 without going ahead): the bug is gone. With the usual rule it came out inconclusive: with times of hundredths of a second, the relative noise asked for more than a 100 % improvement, which is impossible. For that case, and only that one, the rule has a second criterion: it is accepted if every new measurement is below the fastest one without it (here, all 20). **Accepted**.
- **Measured on the ASUS (31-12-2026, 16 threads, plugged in, Worker on the same machine), the `step` rule:** requests of 0.8 s of work advancing by 5, one every 3.5 s, 10 scored per mode. The median wait goes from 0.89 to 0.05 s, with 9 of 10 already done when asked for. The CPU spent goes from 12.8 to 28.2 s (2.2 times): two runs per hint, and the last two, which nobody asked for. With automatic limits, 6 per mode: from 0.91 to 0.05 s, all 6 already done (8.0 and 17.4 s of CPU).
- **`follow`, the same day:** a thumbnail after each photo, 6 per mode: median from 0.54 to 0.09 s, with 4 of 6 already done and the same thumbnails (6.9 and 13.1 s of CPU). The first two were not served because a type needs 3 confirmed results before any is reused.
- **At random,** 12 per mode: nothing is computed ahead, the wait is the same (0.91 and 0.90 s) and no CPU is spent on it.
- **`again`, a single time (a rough figure):** when a file the program used changed, Fusion computed the usual request again by itself after 100 s, and 50 s later it was served in 0.07 s instead of 0.94 s.
- **Again on 31-12-2026 in the afternoon, same machine, 5 alternating rounds** (`target/rm/tres/tres.py`, each round's values in `target/rm/tres/resumen-20261231-tarde.txt`), with the plan's rule (accepted if the median gain exceeds 2 times the largest RSD). `step`: from 0.93 to 0.05 s (19 times), 14 of 15 already done, RSD 1.0 % and 17.0 %: **accepted**. CPU from 25 to 55 s (2.2 times). `again`, 5 usual requests: after the first change, all 5 served in 0.03–0.07 s instead of 0.91–0.93 s; after a second change 4 minutes later, **none**, because the rule did not try the same request again within an hour. So, overall, **inconclusive**. Every answer used the new file.
- **Fixed the same day and measured that night** (below): `again` no longer skips a new change (only a hint of that same version counts as tried; one that fails is still not sent every minute); it sends up to 8 per type at once, as the table says (before, 4, and the fifth waited one more minute); and the Master looks as soon as a Worker says something changed, while the Worker looks every 20 s instead of every minute. In the measurement, Fusion took 120 s to notice the change. Measured on the night of 31-12-2026, same machine, 3 changes in a row: Fusion noticed them after 17, 25 and 6 s and had the usual requests recomputed after 26, 34 and 15 s; the usual request went from 0.93 to 0.05 s (20 times), **accepted**, and every answer came from the new file. Each round's values in `target/rm/tres/crudo-20261231-211100.csv`. Limit: a single machine; the previous block left the ASUS at 90 °C and this one started at 57 °C.
- **Still to be measured:** another machine.

### The E1 formula, changed (24-12-2026)

**Status: changed, not validated.** It needs a session with the X280 plugged in and the ASUS free.

- **Before:** `s·W + 2·RTT + (input + output) / down`. On the X280 it fell short by 19.0 to 23.5 % (5 runs of 200, 24-12-2026): E1 was not met, and that result stands.
- **Now:** `s·W + F + 2·RTT + input / down + output / up`, with a margin of ±5 %, never under 0.05 s.

Comparison with the data already there (`target/rm/x280/e1compare.py`; nothing new was run). F = 0.151 s is the mean of total − program of the 2 MiB `xzpartn` (E1-ext); RTT 0.050 s and down 9 MiB/s, from E0; up 5.73 MiB/s, measured before E1. Error = measured / formula − 1, with means:

| Data | Former formula | New formula | New, without 2·RTT |
| --- | --- | --- | --- |
| E1, 5 runs, W = 1.000 s (E0, 20-12) | +19.0 to +23.4 %: 0 of 5 | +1.8 to +5.7 %: **3 of 5** | +9.8 to +13.9 %: 0 of 5 |
| E1, 5 runs, W = 1.052 s (the same night) | +13.9 to +18.2 %: 0 of 5 | −1.9 to +1.8 %: 5 of 5 | +5.5 to +9.4 %: 0 of 5 |
| E1-ext, 0.5 MiB | +26.5 %: no | **−17.2 %: no** (0.08 s too long) | +4.9 %: yes |
| E1-ext, 2 MiB | +13.5 %: no | −2.3 %: yes | +5.1 %: no |
| E1-ext, 8 MiB | +6.4 %: no | +1.2 %: yes | +2.7 %: yes |
| E1-ext, 32 MiB | +4.9 %: yes | +1.9 %: yes | +2.2 %: yes |

**What this does not show, and the doubts:**

- **It is not a validation.** F comes from E1-ext, so against E1-ext the comparison is partly circular; E1 and E1-ext are from the same night, and E1 asks for a different session from E0.
- **F and 2·RTT overlap in part:** F already includes a job's messages. That is why the new formula is too long for 0.5 MiB pieces. But without 2·RTT the 2 MiB ones, which are E1's, get worse. With these data neither is right at every size.
- **The 0.050 s RTT is from 20-12** and ranged from 4.5 to 109 ms. It was not measured on the night of E1. If the real one was lower, part of the match is chance.
- **W weighs more than the rest:** going from 1.000 to 1.052 s turns 3 good runs into 5. E0 must be repeated, not reused.
- The formula uses means, because means add up and medians do not. Wi-Fi spikes raise the mean above the median.

**How it gets validated:** in one session, `target/rm/x280/e0net.py` measures W, F, RTT, down, up and the output size; in another, `target/rm/x280/e1.py` does the 5 runs of 200. Both refuse to start with the X280 on battery or the ASUS using more than 0.5 CPU. Only the new formula, fixed before measuring, decides; the other two are printed beside it to compare. The scripts have been tried only with made-up values.

### Conditions to start Phase 1

1. The X280 meets the requirements: systemd 252 or newer, Linux 5.15 or newer, the `cpu` controller delegated and RAPL readable.
2. On the X280, speculative work yields the CPU (≤ 2 % against the owner) and keeps its PID when promoted.
3. There is an accepted job type with positive expected benefit per section 2, with the values measured in E0.
4. The E2 pilot allows doing E2 with 60 pairs or fewer.

If 1 or 2 fail, only the ASUS speculates. If 3 fails, it does not go on.

### Phase 0: what was measured (20-12-2026)

- **Conditions 1 and 2: met** **[Fact]**. On the X280: systemd 255, Linux 7.0, `cpu` delegated, RAPL readable by the `rapl` group (udev rule), and the idle scope takes 0.3 to 1.0 % (table in section 6).
- **E0 with xz in pieces** **[Fact, provisional]**. The lab's `xzpart` job: a 2 MiB piece of a 64 MiB file, `xz -6 -T1`, about 0.75 MiB of output. Script `target/rm/pc0/e0.sh` (5 min rest, 10 pieces).

| Value | ASUS | X280 |
| --- | --- | --- |
| W, seconds per piece | 0.43–0.59 (median 0.46) idle (0.61–0.79 with a browser in use) | 0.98–1.02 plugged in (1.16–1.20 on battery) |
| Energy per piece, idle subtracted | 3.9–4.8 J idle (two readings of 7.1 and 11.4 J; idle 9.1 W) | 7.4–9.7 J plugged in, at 95 % (idle 1.5 W) |
| Same output bytes | yes (same hash, xz 5.4.5) | yes |

ASUS → X280 network over Wi-Fi: 8.9–9.3 MiB/s; RTT from 4.5 to 109 ms (mean 50). Both machines are now measured plugged in and idle (the ASUS with the browser closed: `e0-asus-idle.out`).

- **Condition 3, the calculation** **[Hypothesis, with those values]**. s ≈ 2.2 (1.0 / 0.46). With RTT = 50 ms and 9 MiB/s:

| Case | T, former formula | s·W + T, former | T, new formula | s·W + T, new (minimum lead time A) |
| --- | --- | --- | --- | --- |
| The X280 already has the 64 MiB file | 0.1 s + 0.75 MiB ≈ 0.2 s | ≈ 1.2 s | ≈ 0.4 s | ≈ 1.4 s |
| Only the 2 MiB piece is sent | ≈ 0.4 s | ≈ 1.4 s | ≈ 0.6 s | ≈ 1.6 s |
| The X280 lacks the file (first time) | ≈ 7.2 s | ≈ 8.2 s | ≈ 7.5 s | ≈ 8.5 s |

The new formula (F = 0.15 s, up at 5.7 MiB/s; 24-12-2026, not validated) asks for about 0.2–0.3 s more lead time. The conclusion below stands: where it says 1.2–1.4 s, read 1.4–1.6 s.

A hit saves L ≈ 0.46 s (what the ASUS would take when asked). A miss costs about 8–10 J on the X280 and, in owner time, whatever E2 measures (the yielded CPU already gives ≤ 1 %). If E2 confirms the owner does not notice, p·L − (1−p)·C > 0 for any hit rate p > 0 with at least 1.2–1.4 s of lead time: **positive expected benefit**, but small per hit (0.46 s), so it only counts in batches of many pieces. With the watcher, E2 gives 0.4 % (bound 1.3 %): condition 3 is met. **To watch in E5:** the X280 spends about 8.5 J per piece and the ASUS about 4.3 J; each second saved costs about 18 J on the X280, nearly the ASUS's power while computing (about 18 W), and misses make it worse. With the file not yet sent, it needs 8 s of lead time.
- **Condition 4, E2 pilot on the X280** **[Fact]**. Script `target/rm/pc0/e2pilot.sh`: a fixed owner load (`xz -6 -T0`, 2 MiB blocks, 16 MiB, about 2.9 s) alone (A) and beside one xz per CPU in the idle scope (B), ABBA pairs. Correction: in the first runs, the speculative xz got a relative path and did not find the file (a user service starts in the home folder): it was a loop starting processes nonstop. They were repeated with the full path (`e2pilot-x280-redo.out`); this table has only the repeats.

| Case (8 pairs) | Owner slowdown, mean (95 % upper bound) |
| --- | --- |
| 1. Owner in `app.slice` with xz on all 4 CPUs | 3.1 % (4.4) |
| 2. Owner on CPUs 0 and 1, speculative work on the same logical CPUs | 1.5 % (3.9) |
| 3. The same, but speculative work on their sibling threads (SMT) | 27.2 % (27.9) |
| 4. Sibling threads, with a core cookie (`PR_SCHED_CORE`, `target/rm/pc0/cookie.py`) | −0.3 % (0.6) |
| 5. Pause-free owner (one awk pinned per CPU) | 3.6 % (6.1) |
| 6. As 1, with the freezing watcher (`target/rm/pc0/watcher.py`) | 0.0 % (0.7) |
| 7. As 5, with the watcher | 9.3 % (14.4); with 20 pairs (`case7.sh`): 5.1 % (9.0), 16 pairs from −1.3 to +3.3 % and 4 from 14 to 25 % |

- **Facts:**
  - `CPUWeight=idle` only yields to what runs inside the user's systemd manager. On the X280 (Linux Mint, Cinnamon), the desktop and the programs the owner opens live in `session-c6.scope`, outside that manager; only GNOME Terminal and some services are in `app.slice`. So on Cinnamon the idle scope almost never protects the owner. (The SSH run, 71 %, was done with the wrong loop; it has not been repeated.)
  - It does not protect against SMT either: 27 % with xz on the sibling thread. Core scheduling (no administrator rights, Linux 5.14 or newer, enabled on both machines) brings it to 0.
  - Even on the same CPUs and inside `app.slice`, 1.5–3.6 % remains on average.
  - The watcher freezes speculative work (`cgroup.freeze`) when CPU used outside it exceeds 0.3 CPUs for two readings in a row (every 50 ms), and thaws it after 1 s of calm. It measures total use with the root cgroup's `cpu.stat` (counts in µs; `/proc/stat` counts in 10 ms ticks and gave false alarms). With the xz owner, 0.0 % (bound 0.7). Freezing takes 2 to 163 ms with all 4 CPUs full. Speculative work was thawed 12–37 % of each run, that is, only in the gaps between measurements.
  - With the awk owner, case 7 is inconclusive: over 20 pairs, 16 stay between −1.3 and +3.3 % and 4 jump to 14–25 %; in one of them a measurement without speculative work was slow too, and the X280's real Worker did nothing. Repeated with 20 more pairs, logging each measurement (`case7b.sh`, `probe.sh`): mean 1.4 % (upper bound 3.2 %). The spikes do not match speculative CPU (the slowest, 3.12 s, with 0 ms of speculative CPU; the 5 measurements with 31–62 ms are ordinary ones), nor frequency (2.33–2.51 GHz in all), nor heat (53–71 °C), nor thermal throttling (0). There are similar spikes without speculative work (A: deviation 108 ms; B: 160 ms). Cause unexplained. **With 60 pairs** (E2's maximum; `case7.sh 60`, `e2pilot-x280-case7-60.out`): mean 0.4 %, upper bound 1.3 %, no pair above 10 %. With the watcher, condition 4 is met. In almost every run the slowdown grows from one pair to the next, and the CPU reaches 85–87 °C.
- **Hypothesis, unchecked:** what remains without the watcher (1.5–3.6 %) is sharing the L3 cache and memory, plus heat; neither is shared out by CPU priorities.
- **Consequence:** without the watcher, condition 4 is not met (upper bounds from 3.9 to 27.9 %, against 3 %). With the watcher, it is: 0.7 % with the xz owner and 1.3 % with the awk owner (60 pairs). Speculative work must always run under the watcher.
- **Proposal (not implemented):** freeze speculative work as soon as the CPU is used outside it (this also covers Cinnamon and SSH), with its own core cookie. Before that, repeat case 7 with 20 pairs and measure how much speculative work gets done with normal laptop use.


- **Normal Fusion jobs** **[Fact, imitating the placement]** (`target/rm/pc0/jobs.sh`, 8 pairs each). The X280 Worker puts its jobs in `app.slice/fusion-worker.service` with `CPUWeight=20` and at most 3 CPUs. Imitated with `systemd-run --user -p Slice=app.slice -p CPUWeight=20 -p CPUQuota=300%` and one xz per CPU, without the Master. Against the same xz owner:

| Owner | Slowdown |
| --- | --- |
| In a session (`session-N.scope`, where the Cinnamon desktop and its programs live) | 119–127 % |
| In `app.slice` | 27–36 % |
| In a session, with the watcher freezing the job | −0.7 to +1.6 % |

  - **Facts:** against a session, weight 20 does not help: `user@1000.service` competes with `session-N.scope`, at the same weight (100), and the owner gets half. Inside `app.slice`, weight 20 leaves the owner a bit over 80 % of the contended CPU, and it is still 30 % slower. With the watcher, the owner does not notice.
  - **Limit:** it is an imitation with the same settings, not a job sent to the Master. The X280 Worker is version 0.1.0.
  - **On the ASUS** (GNOME: the owner's programs are in `app.slice`; `jobs-asus.sh`, `shrink-asus.sh`, 8 pairs, with a browser open): with the imitated job, the owner is 42–75 % slower; with the freezing watcher, −3.2 to +0.1 %, but the jobs were thawed only 3–20 % of the time (the browser goes over 0.3 CPUs). Shrinking the jobs' `cpu.max` to "CPUs − owner − 2" instead of freezing does not help: with about 9 of 16 CPUs for the jobs, the owner was still 42–60 % slower. **Hypothesis:** on the ASUS what weighs is shared cores (SMT), cache and turbo, not the CPU share.
  - **Implemented (20-12-2026, unreleased):** the Worker freezes its jobs while the CPU is used outside Fusion (`crates/fusion-worker/src/owner.rs`), like a pause: frozen time does not count towards the timeout, units go to another machine and the Master sends it nothing new. It carries a core cookie (`PR_SCHED_CORE`). `--share-cpu` turns it off; with the Master on the same machine it is already off.
  - **With a real batch on the X280** **[Fact]** (lab Master on the ASUS, only the X280 Worker with the new binary; 128 `xzpart` pieces; the owner, the fixed load 6 times from an SSH session):

| | Owner (s per load) | Batch |
| --- | --- | --- |
| No batch | 2.87–3.04 | — |
| Batch alone | — | 21.0 s |
| Batch and owner, with the watcher | 2.89–2.97 | 46.4 s |
| Batch and owner, with `--share-cpu` (as before) | 4.18–4.99 while the batch lasted | 25.1 s |

  - **The same on the T410** **[Fact]** (Manjaro, Linux 7.3, systemd 262; 128 pieces): no batch, the owner 6.93–7.22 s; with the batch and the watcher, 6.97–7.13 s (the batch, 82.5 s; alone, 38.6 s); with `--share-cpu`, 11.43–11.81 s while the batch lasted (57.6 s).

### Phase 0: literature search (20-12-2026)

Web search, not exhaustive. **[Fact]** = the sources say so; the rest is marked.

| What we did or measured | Already exists | Source |
| --- | --- | --- |
| Freezing jobs while the owner uses the machine and going on after | Yes, for decades. Condor suspends jobs when the owner returns (keyboard or load), resumes them if they leave and evicts them if they stay. BOINC has "suspend when non-BOINC CPU usage is above X %" (25 % by default) | [Condor, how to suspend](https://research.cs.wisc.edu/htcondor/wiki-archive/pages/HowToSuspendJobs/), [Condor, the owner returns](https://research.cs.wisc.edu/htcondor/tutorials/infn-admin/tsld070.htm), [BOINC forum](https://boinc.berkeley.edu/forum_thread.php?id=13095) |
| With a low threshold, a machine in use hardly works (the ASUS with a browser: 3–20 % thawed) | Yes: a known BOINC complaint with 25 % on small machines | [BOINC forum](https://boinc.berkeley.edu/forum_thread.php?id=13095) |
| `cpu.idle` shares CPU time, but not the cache, memory or the shared core | Yes: `cpu.idle` is SCHED_IDLE for cgroups (2021). The job colocation literature (Heracles, PerfIso, Holmes) already measures interference through L3 cache, bandwidth and SMT, and controls it with more mechanisms than priority | [cpu.idle patch](https://lore.kernel.org/lkml/20210608231132.32012-1-joshdon@google.com/), [Heracles](https://research.google/pubs/heracles-improving-resource-efficiency-at-scale/), [PerfIso](https://www.usenix.org/conference/atc18/presentation/iorgulescu), [Holmes](https://par.nsf.gov/servlets/purl/10337154) |
| Shrinking cores is not enough; free cores must be kept | PerfIso always keeps idle cores as headroom for the main service and says fixed core or cycle limits are not enough | [PerfIso](https://www.usenix.org/conference/atc18/presentation/iorgulescu) |
| Core scheduling so as not to share a core with the owner | It exists in Linux, meant for security; the documentation warns of its cost and asks to measure each workload | [Core scheduling](https://docs.kernel.org/next/admin-guide/hw-vuln/core-scheduling.html) |
| Keeping results identified by the program that makes them and reusing them | Nectar (OSDI 2010), besides build caches | [Nectar](https://www.usenix.org/conference/osdi10/nectar-automatic-management-data-and-computation-datacenters) |
| Computing ahead of time on idle machines | Speculative tasks the user declares and cancels (CMU, for Condor), speculative prefetching of the next job (MIT), patents on idle-time precomputation and "Information Batteries" (2021) | [CMU](https://www.pdl.cmu.edu/ftp/Scheduling/sc05.pdf), [MIT memo 442](https://csg.csail.mit.edu/pubs/memos/Memo-442/memo-442.pdf), [Information Batteries](https://arxiv.org/pdf/2108.01035) |

- **Consequence:** neither freezing, nor the measured interference, nor the result cache, nor computing ahead is a new idea, and none is presented as one. What is Fusion's own are the measurements on these machines and how the pieces are put together.
- **Not found (which does not mean it does not exist):** a system that predicts on its own the next jobs of arbitrary programs on home machines and hands out results through a content-confirmed cache. **[Hypothesis]** it may be the only distinct part; more searching is needed before saying so.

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
