# Phase 5: scheduler and budgets

*Español: [../planificador.md](../planificador.md)*

**Status (2026-12-13): Phase 5 done** and tested on the three machines (5a-5d on 2026-12-11, 5e on 2026-12-13; details in the [ROADMAP](../../ROADMAP.md#fase-5-scheduler-y-resource-manager), in Spanish).

Goal of the phase (see the [ROADMAP](../../ROADMAP.md#fase-5-scheduler-y-resource-manager), in Spanish): the Master decides where each job runs and nobody goes over a Worker's budget. Deliverable: `fusion job submit` no longer needs `--node`. Completion criterion: with several jobs at once, placement respects the budgets and no Worker goes over its limit.

This document covers **jobs** (`fusion job`). Phase 4's compilation units have their own scheduler (`fusion-scheduler`, see [distributed-compilation.md](distributed-compilation.md)).

## Parts

| Part | What | Status |
|---|---|---|
| **5a** | Choosing a Worker: `job submit` without `--node`; filtering by type, requirements and budget; scoring; recording the decision; choosing again on retry | Implemented and tested on the ASUS and the X280 (2026-12-07) and with the T410 (2026-12-11) |
| **5b** | Queue with priorities (P1) and retries by failure type, with repeatable or non-repeatable types (R1, R2) | Implemented and tested on the ASUS and the X280 (2026-12-07) and with the T410 (2026-12-11) |
| **5c** | Drain mode (D3), pausing when the user needs their computer, and low CPU priority for jobs | Implemented and tested on the ASUS and the X280 (2026-12-08) and with the T410 (2026-12-11) |
| **5d** | Preemption (P2), metrics (E2) and chaos tests (R6) | Implemented and tested on the ASUS and the X280 (2026-12-08) and with the T410 (2026-12-11): P2, E2 and R6 |

## 5a: choosing a Worker

### What the Master knows about each Worker

- **When it registers** (new field `NodeRegister.jobs`, without changing the protocol version): the job types it accepts, with each one's maximum time, and its budget for jobs (CPU and memory). An earlier Worker does not send it: it is not chosen automatically, but `--node` still works with it.
- **From telemetry** (every 3 s): architecture, logical threads and available memory.
- **From the database:** the jobs it is running and what each one asked for.

### When the choice is made

On the Master, in the dispatcher that sends connected Workers their jobs every 500 ms. A job sent without `--node` waits in the queue with no node; on each round, the dispatcher tries to give it one. Choosing on the Master, rather than when the job is sent, makes it possible to:

- wait until there is a Worker that can take the job, instead of failing;
- choose again if the Worker goes down and the job is retried (`--retries`).

### How the choice is made

1. **Only connected Workers** (with the job channel open) that are not revoked.
2. **Leaves out** those that:
   - do not say which types they accept (earlier version);
   - do not accept the type;
   - allow less time than asked with `--timeout` (without `--timeout`, the Worker uses the type's maximum, see Phase 3);
   - have a budget smaller than what `--cpus` or `--memory` ask for;
   - do not meet the requirements (`--architectures`, `--min-cpus`, `--min-memory` against the available memory of the last telemetry). The Worker checks them again when it receives the job, with current data.
3. **Budget:** each running job takes what it asked for (`--cpus`, `--memory`) or, if it asked for nothing, the Worker's whole budget, which is its real limit. A Worker without free CPU or memory for the job is not chosen: the job waits. So no Worker goes over its budget with the jobs the Master places. For several jobs to fit on a Worker at once, ask for `--cpus` and `--memory`.
3b. **The owner's memory** (2026-12-11): the budget is a share of the RAM, whatever the owner uses. So the owner keeps a reserve (5 % of the RAM, at least 512 MiB). A job with `--memory` only goes to a Worker where that limit fits in the memory free in its last telemetry, less the reserve and what was promised to jobs not started yet; otherwise it waits ("only N of memory is free there now"). One without `--memory` is started by the Worker with what is free at that moment as its limit (not the whole budget), so if it goes over, the job dies and not the owner's programs. Jobs already running may grow up to their limit: that is not watched.
4. **Score:** among those left, the one with the most free CPU relative to its budget; on a tie, the one with the most available memory, and then by name (so it is reproducible). **Before all that, if the job has files** (2026-12-11): the Worker where they arrive sooner, in whole seconds (the round trip to the Master plus their size at the measured speed), if that speed is known for all the possible ones. The Master measures it when it sends each Worker a file of 16 MiB or more, leaving out the last 4 MiB, still queued when the clock stops (averaged with the previous measure, column `nodes.download_bps`). `fusion job show` says it: "its files arrive there in about N s".
4b. **Batches on Workers of different speed** (11-12-2026). For each batch, the Master works out how long each Worker takes for a piece *of that batch*: the mean of its completed pieces or, if none has completed yet, at least how long the running one has taken. It does not give a piece to a Worker that would end it after the faster ones end all the pieces left ("a piece of this batch takes it about N s; the faster Workers should end the M piece(s) left in about K s"). A Worker with no measure does get pieces: that is how it is measured. It is measured per batch, not per type or with the compile calibration, because each scene takes a different time.
   **Copy of the slow piece:** when no piece of the batch is left in the queue and one has been running for more than twice the mean of the batch's completed pieces, the Master queues a copy that cannot go to the same Worker. The first of the two to complete counts. The other is cancelled ("not needed: another run of this piece completed first") and uses no retry. So a slow Worker, or one that dropped and is still in its 150 s grace, does not hold the batch back. `fusion batch show` marks it "(its copy, done first)". Jobs of non-idempotent types (`"idempotent": false`) and batches sent with `--node` are never copied; each piece has at most one copy, and a copy never freezes or stops other jobs to make room. A piece that failed does not count for the measure: a Worker whose program fails at once must not look like the fastest.
5. **Record:** the job keeps why that Worker was chosen and why not the others, or why it waits. `fusion job show` shows it.

### What it does not do yet

- Jobs sent with `--node` count toward the budget, but the Master does not hold them back if they do not fit (as before).
- Compilation units do not count toward the job budget (they have their own slots).
- A job a Worker rejects (for example, because at that moment it does not have the requested memory) is not retried on another: that is 5b.
- Network latency and speed do not count toward the score: a Phase 3 job sends very little data. They will be added with the jobs that transfer files (Phase 7).

## 5b: priorities and retries

### Priorities (P1)

- `fusion job submit --priority low|normal|high` (`normal` by default), stored as -1, 0 or 1 (column `priority`; earlier jobs count as `normal`).
- The Master chooses a Worker for jobs without `--node`, and sends each Worker its jobs, by priority and, on a tie, by age.
- **Limit:** a waiting high-priority job does not reserve the Worker it will need. If small jobs (with `--cpus` and `--memory`) come behind it and fit in the gap one leaves when it ends, they can keep taking it before there is room for the big one. With jobs without limits (those that take the whole Worker) this does not happen: when the Worker is free, the highest-priority job takes it. If needed, a reservation will be added; removing running jobs to make room is preemption (P2, in 5d).

### Retries by failure type (R1)

- `--retries <n>` is still the maximum number of retries. `--retry-on` says which causes use them:

  | Cause | When |
  |---|---|
  | `disconnect` | The Worker disconnects and does not take the job back (the default, the earlier behavior) |
  | `error` | The Worker could not start it |
  | `exit` | It ends with a code other than 0 or is killed by a signal |
  | `timeout` | It runs past its maximum time |
  | `oom` | It goes over its memory limit |
  | `rejected` | The Worker rejects it (requirements, limits it cannot apply, unknown type) |

- A cancellation by the user is never retried.
- **Wait:** after a failure of the job itself, it is not sent again before 1 s, 2 s, 4 s… (doubling on each attempt, 60 s at most; column `not_before_ms`). After a disconnection there is no wait, because the failure is the link's and not the job's.
- If the Master chose the Worker, it chooses again on retry (it may be the same one, if it is still the best).
- **Record:** each retry and each give-up is written to the job's system log (`fusion job logs`, `[fusion]` lines), with the cause: "retrying in 2 s (attempt 3 of 3)", "not retried: --retry-on does not include exit", "not retried: no attempts left (3 of 3)". Give-ups are only logged if the job had retries.

### Repeatable and non-repeatable types (R2)

- Each type in `job-types.json` can carry `"idempotent": false`. The Worker announces it when registering (new field `JobTypeInfo.not_idempotent`; an earlier Worker does not send it and its types count as repeatable, as before).
- When sending a job, the Master notes whether its type is non-repeatable **on that Worker** (column `not_idempotent`). If it fails for any cause, including a disconnection, it is not retried by itself: it stays ended and the log says how to repeat it.
- `fusion job retry <id>` queues again a job that ended without completing (`failed`, `timed_out`, `oom_killed`, `interrupted`, `rejected` or `cancelled`) with one more attempt. A `completed` or still active job cannot be retried.

### Tests

- Tests with the database: order by priority; retry only of the causes asked for, with a wait; giving up when attempts run out; cancellation never retried; a non-repeatable type that waits for `job retry`. They were checked to fail if the priority order, the wait or the idempotence check is removed.
- End to end (`phase5_assign`): a type that exits with code 1 is retried and ends `failed` with 2/2 attempts; a non-repeatable type is not retried and `job retry` runs it again.
- On the machines (2026-12-07, ASUS as Master and Worker, X280 over Wi-Fi):
  - a type that exits with code 3, with `--retries 2 --retry-on exit`, ran three times (waiting 1 s and 2 s) and ended saying "no attempts left (3 of 3)";
  - the same with `--retries 2` and no `--retry-on` was not retried ("--retry-on does not include exit");
  - a non-repeatable type on the X280 was not retried and `fusion job retry` ran it again;
  - with both Workers busy, a low-, a normal- and a high-priority job were sent, in that order: they started high, normal, low.

## 5c: draining, pausing and yielding the CPU

### Draining (D3)

- `fusion nodes drain <node>`, on the Master: within a second the node stops receiving jobs and compilation units; the ones it has finish. `fusion nodes list` says "draining (N job(s) left)" and then "drained (no jobs left)": it can then be updated or turned off without interrupting anything. `fusion nodes undrain <node>` brings it back.
- It is stored in the Master's database (column `nodes.drained`), so it survives restarts of the Master and the Worker. A job sent with `--node` to a drained node waits; one without `--node` goes to another Worker, and `fusion job show` says why not that one ("drained").

### Pausing

- `fusion worker pause`, on the Worker's computer (used by its owner, without going through the Master): within a second it freezes its jobs (`cgroup.freeze`, it does not kill them), stops the compilation units it has and tells the Master, which sends it nothing new. `fusion worker resume` thaws them.
- The paused time does not count toward a job's `--timeout`.
- The pause is a `paused` file in the Worker's directory, so it survives restarting it. It works even if the Worker is not running. The Master sees it in the heartbeat (new field `HeartbeatRequest.paused`; an earlier Worker does not send it and never counts as paused) and `fusion nodes list` says "paused by its owner".
- Without cgroups (`--allow-unlimited`), pausing cannot freeze the jobs already running, and it says so.

### Yielding the CPU

- The Worker relaunches itself in its systemd scope with `CPUWeight=20` (the default is 100): with the CPU full, the computer's owner comes before the jobs, which share what is left. It is changed with `--cpu-weight <1-10000>`. If systemd does not accept the weight, the Worker starts without it and says so.
- **Affinity:** `fusion worker join --cpu-affinity 2-3` (or `0,2,4`) pins the Worker, all its threads, its jobs and its compilation units to those CPUs; the others are left to the owner. Without `--max-job-cpus`, the budget becomes those CPUs (not "all but one"). It works with and without cgroups (it is `sched_setaffinity`, which child processes inherit).
- **Worker on the Master's machine (5e.7, 13-12-2026):** if the Master address given to `fusion worker join` belongs to this same machine (`127.0.0.1` or one of its addresses), the default budget is **all** the CPUs, not "all but one": jobs are only submitted on the Master, so there they are always launched by that machine's owner, as if they ran the program themselves (a 24-frame render: +6.4 % over Blender alone with the reserve, +2.2 % without it). Compilation units of other nodes' builds still leave the owner a thread (15 of 16). `--max-job-cpus`, `--cpu-affinity` and `fusion worker budget` take precedence. *Shortcut:* a Master found through mDNS is not checked; that Worker keeps the reserve.

### Changing the budget without a restart

- `fusion worker budget --cpus/--memory/--pids` writes the `budget` file in the Worker's directory (only what is given; `--reset` deletes it). The Worker reads it every second, like the pause mark, so only whoever uses the computer changes it. It also applies when the Worker starts again.
- The Worker changes the limits of its jobs cgroup (`memory.max`, `cpu.max`, `pids.max`) and the next jobs get the new budget. If the running jobs already use more memory than the new limit, it does not change it and says so: lowering it would kill them.
- The heartbeat carries the budget (new field `HeartbeatRequest.budget`) and is sent the moment it changes, so the Master places jobs with the new budget right away. An earlier Worker does not send it and the Master keeps the one from registration.
- Tests: unit tests (the file only changes what it says; a smaller budget applies to the next job), end to end in `phase5_assign` (with 0.5 CPUs a 1-CPU job waits and says why; with `--reset` it finishes; checked to fail without the change) and with real cgroups in `phase3b_limits` (refuses to lower memory below what is used; applies `memory.max` and `cpu.max` with a job running).

### What it does not do yet

- Pausing by itself on battery or in "game mode": those are Phase 6 profiles.
- Pinning jobs to particular cores (affinity).

### Tests

- Tests with the database: a drained node gets no jobs and the reason is given; neither does a paused one. They were checked to fail if the filter is removed.
- End to end (`phase5_assign`): a job waits while its Worker is drained or paused and finishes when it is back.
- With real cgroups (`phase3b_limits`, ignored by default): the scope has `cpu.weight` 20; when paused, the job stays frozen for 6 s without progress and with `--timeout 5` it does not time out; when resumed, it finishes.
- On the ASUS (2026-12-08), with a test Master and a Worker that counts as another computer, a 48-unit build: normal, 29 to the Worker; drained, 0; back, 33; paused, 0, without the Worker rejecting any; resumed, 47.
- On the machines (2026-12-08, ASUS as Master and Worker, X280 over Wi-Fi):
  - the X280's Worker runs with `cpu.weight` 20;
  - with the X280 drained, a job without `--node` went to the ASUS and `job show` said why not the X280; one with `--node` waited ("Waiting: … is drained") and finished when the drain was lifted;
  - with the X280 paused, a `ticker` running and `--timeout 20`: 10 s frozen without progress (6 of 15 lines), a new job with `--node` waited, and on resume both finished (the `ticker` with its 15 lines in 28.7 s, without timing out);
  - 48-unit builds launched from the X280: normal, 48 to the ASUS; with the ASUS's Worker drained, 0; back, 36; paused, 0, with no rejection; resumed, 48.
  - **Bug found and fixed:** a job with `--node` to a paused Worker was still sent (and stayed frozen). Now it waits as with a drained one; a test with the database and in `phase5_assign`, checked to fail without the fix.

## 5d: preemption, metrics and chaos

### Preemption (P2)

- If a job without `--node` fits on no Worker, the Master looks for one where **freezing lower-priority jobs** makes room for it: lowest priority first and, among equals, the newest. It chooses the Worker that needs the fewest jobs frozen (on a tie, by name).
- Freezing is `cgroup.freeze` on the job's cgroup: nothing is lost and its maximum time does not count while it is frozen. It is only done on Workers that announce it when registering (new field `JobSupport.can_freeze`, true with cgroups). An earlier Worker or one without cgroups never gets the order (new message `JobFreeze`, without changing the protocol version).
- **It only frees CPU:** a frozen job still takes its memory. If memory is what is missing, nothing is frozen and the job waits.
- A frozen job **still counts as taking its place** for jobs of its priority or lower: nobody who is not above it can take its place. Higher-priority jobs can use it (without freezing anyone else).
- **Thawing:** on each dispatcher round (every 500 ms), before placing new jobs, the jobs that fit again are thawed, from highest to lowest priority; if one does not fit, those behind it wait, so they do not overtake it.
- The Master keeps what it wants and what it already sent (columns `freeze_wanted` and `freeze_sent`, as with cancellation), so the order is sent once. When a job is retried, it starts unfrozen.
- **It can be seen:** `fusion job show` says "running (frozen for a higher-priority job)"; the urgent job says in `Placement` whom it froze; the frozen job's log (`fusion job logs`) has "frozen to make room for higher-priority job …" and "thawed: there is room for it again". Cancelling a frozen job thaws it first, so it receives the signal.

### On a Worker that cannot freeze

Without cgroups (for example, with `--allow-unlimited`) nothing can be frozen. The Master then **stops** lower-priority jobs and queues them again:

- only those that can be repeated (their type is idempotent) and whose Worker the Master chose: one sent with `--node` would go back to the same Worker;
- stopping frees their memory too, not only CPU;
- the stopped job goes back to the queue without using an attempt (its maximum grows by one), and its Worker is chosen again;
- the urgent job waits ("is stopping lower-priority job(s)") until the stopped ones end; meanwhile, no more are stopped;
- if the user cancels one that was being stopped, it stays cancelled;
- with two equally good Workers, the one that freezes (nothing is lost) is preferred to the one that stops.

### What P2 does not do yet

- Compilation units do not freeze jobs, nor the other way round (they have their own slots).
- A job sent with `--node` freezes nobody: it waits as before.
- If the Worker fails to freeze (for example, because writing to the cgroup fails), it only notes it in its log, and both jobs share the CPU.

### P2 tests

- With simulated jobs (`assign.rs`): the minimum is frozen and never a job of equal or higher priority; the Worker that needs the fewest frozen wins; with full memory or on a Worker that cannot freeze, nothing is frozen; a frozen job is not thawed while the urgent one runs, and afterwards they are thawed from highest to lowest priority without overtaking.
- With the database (`jobs.rs`): the full cycle with the orders sent only once; a job of the same priority as the frozen one does not take its place. The tests were checked to fail if nothing is thawed or if any priority is frozen.
- With real cgroups (`phase3b_limits`, ignored by default): the low job stays frozen (`frozen 1`), the high one finishes, and the low one finishes well even though it took longer than its `--timeout 5`.
- On the machines (2026-12-08, ASUS as Master, the ASUS's Worker drained, X280 over Wi-Fi): a low-priority `ticker` (`--timeout 20`) on the X280, and 3 s later a high-priority one with `--cpus 1`. The low one was frozen (`frozen 1` in its cgroup on the X280), the high one ran (15.2 s), and the low one was thawed and finished with its 15 lines in 30.6 s, without timing out.

### Metrics (E2)

- **Real use:** when each job ends, the Worker reads from its cgroup the CPU time (`usage_usec` from `cpu.stat`) and the memory peak (`memory.peak`) and sends them with the final event (new fields in `JobComplete` and `JobFailed`; 0 = unknown, as without cgroups or with an earlier Worker). The Master stores them (`used_cpu_usec`, `used_memory_peak_bytes`) and `fusion job show` says "Used: CPU 4.270 s (1.01 CPUs on average), memory peak 3.2 MiB".
- **`fusion job stats [--minutes 60]`:** how many jobs ended in that time and how, jobs per minute, how many run and wait now, the time in the queue (from when it was sent until it started, retries included: median, 95th percentile and maximum) and, per Worker, the CPU its jobs used against the CPU reserved for them (mean weighted by duration) and the largest memory peak.
- **Limits:** frozen or paused time counts as running time, so it lowers the usage percentage; compilation units are not included (they are not stored as jobs); the dashboard is Phase 6.

### E2 tests

- With the database: the usage is stored, and a 0 stays as "unknown". Nearest-rank percentiles.
- End to end (`phase5_assign`): `job stats` counts the ended jobs and the queue, and says real use is unknown with Workers without cgroups. With real cgroups (`phase3b_limits`): `job show` has "Used:" and `job stats` the reserved CPU.
- On the machines (2026-12-08): three `primos` jobs with `--cpus 1` on the X280 used 1.00–1.01 CPUs (4.3–6.9 s of CPU, peak of 3.2–3.5 MiB); two `sleep 2` on the ASUS, 0.001 s of CPU. `job stats`: 5 ended, 1.25 per minute, a median queue time of 0.4 s, the X280 at 100 % of what was reserved and the ASUS at 0 %.

### Chaos tests (R6)

**What is checked** (`crates/fusion-cli/tests/phase5_chaos.rs`, in the normal suite, about 15 s):

- `kills_and_cuts_lose_no_job`: a Master and two Workers with 24 jobs that print 40 numbered lines. While they run, one Worker is killed with SIGKILL and comes back; the Master is killed with SIGKILL and comes back; another Worker's network is silently cut and, while cut, it is killed, and it comes back. At the end: all `completed`, within their attempts, each one's output is exactly one whole run (no pieces or duplicates), no job process is left, and `PRAGMA integrity_check` gives `ok` with the 24 jobs.
- `a_full_disk_on_the_master_corrupts_and_loses_nothing`: the Master runs with a file size limit (`prlimit --fsize`), so its writes fail as with a full disk; six jobs produce 1.4 MB of output in total. The database stays intact; when the limit is lifted, with the Master running, the six finish with their whole output, without gaps.

**Bugs it found, now fixed:**

1. **Output lost if the Master went down:** what the Worker was sending when the Master died was lost, and the job ended `completed` with half its output. Now each piece carries its position (`JobProgress.offset`), the Worker keeps its jobs' output (up to 1 MiB per stream) and, when it reconnects, sends it again before the final events; the Master only stores what it is missing, and notes in the log if a piece is missing. Since an earlier Master would store the resend twice, it is only done with protocol 6 (`OUTPUT_OFFSETS`, negotiated: with earlier nodes, everything as before).
2. **Output mixed across retries:** the output of a cut attempt was joined to the next one's. Now each piece keeps its attempt (column `job_logs.attempt`) and `fusion job logs` shows the last one; `--all-attempts`, all of them.
3. **Events lost with a full disk:** the Master dropped the event it could not store (a job could stay `running` forever). Now, if the failure is a storage one, it closes that Worker's channel, and the Worker sends everything again as it reconnects every 5 s until there is room. The same if it fails while taking back the jobs of a Worker that comes back.
4. **Rejections lost:** the Worker did not keep a rejection to resend it; if it was lost, the job ended `interrupted` instead of `rejected`. Now it keeps it as a final event.

Each fix has a test that fails without it (checked by removing it): without the resend it fails 3 times out of 3; without closing the channel, the jobs stay `running`.

**On the machines** (2026-12-08, ASUS as Master, the ASUS's Worker drained, X280 over Wi-Fi; `target/ab/r6-hw.sh` and `r6-disk.sh`):

- six `ticker` jobs with `--retries 5` on the X280: `kill -9` of the X280's Worker after 4 s and back; `kill -9` of the Master 8 s later and back. All six finished on the second attempt, each with exactly its 15 lines.
- full disk on the Master (with a copy of the database first): six 160 KB `echo` jobs to the X280. The Master closed the channel ("Could not store a job event … closing its job channel"), the database stayed intact and, when the limit was lifted without restarting, the six finished on the first attempt with their 160,040 bytes, without gaps. The first time, with arguments over 4 KB, bugs 3 (when taking jobs back) and 4 showed up.

**What it does not cover:**

- A network cut on the machines was already tested earlier (T410, 2026-11-29; silent cut in `phase4e_disconnections`); over a cable, the week of 2026-12-14.
- A Worker that dies and does not come back keeps its jobs for 150 s before they are retried (so as not to repeat work if it comes back); the test does not wait that long.
- Full disk on the Worker: what it writes is each job's directory; a job that cannot write fails and is retried according to `--retry-on`.
- More than 1 MiB of output per stream lost in a cut: it is noted in the log ("bytes … were lost"), not recovered.

## Fusion's overhead (E1, 2026-12-11)

What Fusion itself costs, not counting the work. Measured with `bench/overhead.sh` on the ASUS, with the Master and its Worker on the same machine and the other Workers drained: 60 s idle, 200 short jobs (`echo`) in a row and 10 jobs that print 8 MiB each.

| Measure | Result | Target |
|---|---|---|
| CPU at rest | Master 0.4-0.5 %, Worker 0.1 % | Master < 1 %, Worker < 0.5 % |
| Memory (RSS) | Master 21-35 MiB, Worker 15-47 MiB | < 64 MiB each |
| A short job, end to end | 10-11 ms (200 in 2.0-2.3 s) | < 50 ms |
| CPU per short job | Master 2-3 ms, Worker 2 ms | < 5 ms each |
| Wait of a job just sent with the queue empty | 0.4-0.5 s | < 0.6 s (one dispatcher round) |
| Output sent to the Master | 8 MiB in 0.3 s (about 25 MB/s); Master 61 ms of CPU | > 10 MB/s; < 10 ms of CPU per MB |

**What was fixed while measuring.** At first a job printing 8 MiB took 3.1 s, while the program itself takes under 0.1 s, and the Master spent 602 ms of CPU. The program writes 4 KiB at a time and the Worker sent each read as an event (about 900 per job); the Master stored each one with two commits to disk. Now:

- the Worker puts in one event what is already in the pipe, up to 64 KiB, without waiting for more (128 events for 8 MiB);
- the Master stores each event in a single commit, with `BEGIN IMMEDIATE`. The first version used a plain transaction: it starts by reading, and if another connection writes before it does, SQLite answers "database is locked" without waiting. The Master then closed the Worker's channel and output was lost. It showed in the measurement, before it was taken as good.

Result: from 3.1 to 0.3 s per job, and from 602 to 61 ms of Master CPU.

**Repeated on 13-12-2026** (after 5e, binary 51cb7690a724): idle, Master 0.67 % CPU and Worker 0.12 %; memory Master 28-39 MiB and Worker 26-48 MiB; 200 short jobs in 2.09 s (10 ms each, 2 ms of CPU on the Master and 2 on the Worker); 8 MiB of output in 0.37 s per job (about 22 MB/s), with 57 ms of Master CPU (7 ms per MB). All within the targets. Repeating it found a bug in `overhead.sh` itself: it put `--data-dir` after the job's arguments, which swallowed it, so the batches went to the default Master; now it goes first and the script stops if the batch was not queued.

**Not measured here:** the network. With a remote Worker its latency to the Master adds up; the breakdown of compilation units over Wi-Fi and cable is in 4f (`FUSION_TIMINGS=1`).

## With the T410 (2026-12-11)

All the 5a to 5d tests were repeated on the machines with the T410 as a Worker, connected by cable. There was a throwaway Master on the ASUS (not the real database), the ASUS Worker, and the X280 drained. Scripts: `target/rm/p5-t410.sh` and `r6-t410.sh`. The types `flaky` (exits with code 3), `once` (the same, but not repeatable) and `primos` (uses CPU) were only on the T410.

- **5a:**
  - `flaky` went to the T410 ("asus: does not run flaky");
  - with `--min-cpus 8`, the job went to the ASUS ("t410: has 4 logical CPUs");
  - with `--architectures aarch64`, it waited, giving each Worker's architecture.
- **5b:**
  - `flaky` with `--retries 2 --retry-on exit` ran 3 times (waits of 1 s and 2 s) and ended with "no attempts left (3 of 3)";
  - without `--retry-on` it was not retried;
  - `once` was not retried by itself, and `fusion job retry` ran it again;
  - with the T410 full (three `sleep 8`), high, normal and low started in that order, 0.5 s apart.
- **5c:**
  - the Worker runs with `cpu.weight` 20 (on its scope);
  - with the T410 drained, a job with `--node` waited ("t410 is drained") and one without `--node` went to the ASUS, saying why not the T410;
  - paused with a `ticker` running, it did not move in 10 s (6 of 15 lines), and a new job waited ("paused by its owner"); after resuming, the `ticker` ended with its 15 lines in 29.1 s, without timing out on its `--timeout 20`;
  - with `fusion worker budget --cpus 1`, a `primos --cpus 2` waited ("its budget is 1 CPUs"), and after `--reset` it ran on the T410.
- **5d:**
  - **P2:** a low `ticker` with `--cpus 3` was frozen (`frozen 1`) when a high one arrived. The high one took 15.05 s, and the low one was thawed and ended with its 15 lines in 30.5 s.
  - **E2:** three `primos` used 0.99 CPUs each. `job stats` showed 22 jobs in 10 min (2.2 per minute), a median of 0.3 s in the queue, and each Worker's use.
  - **R6:** with six `ticker` on the T410, its Worker got `kill -9` at 4 s and was started again, and 8 s later the Master got `kill -9` and was started again too. All six ended on their second attempt, each with exactly its 15 lines. No job process was left and `integrity_check` gave `ok`. The full-disk test is about the Master and was not repeated.
