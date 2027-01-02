# Scheduler and budgets

*Español: [../planificador.md](../planificador.md)*

How the Master decides where each job (`fusion job`) runs without any Worker going over its budget. Compilation units have their own scheduler: see [distributed-compilation.md](distributed-compilation.md).

## 1. Choosing a Worker

### What the Master knows about each Worker

- **When it registers:** the job types it accepts, with each one's maximum time and whether it can be repeated, and its budget for jobs (CPU and memory).
- **From telemetry** (every 3 s): architecture, threads, available memory, current budget and whether it is paused.
- **From the database:** the jobs it is running and what each asked for.

### When it is chosen

On the Master, in the dispatcher that sends the Workers their jobs: every 500 ms, and at once when a new job arrives or one ends. A job without `--node` waits in the queue until a Worker can take it. So it waits instead of failing, and if it is retried a Worker is chosen again.

### Automatic limits

`--cpus auto` and `--memory auto`, in `fusion job submit` and `fusion type run`: for each job Fusion asks for what jobs of its type really use, so that several fit at once.

- **By default** (from 0.1.9 on): a limit not given is `auto`, and the submission says so in one line. `all` gives the whole Worker, as nothing did before (`--cpus all --memory all`). Before, with only `--cpus`, memory held the whole Worker and the jobs ran one at a time however small they were. Measured on the ASUS on the night of 31-12-2026, 5 alternating rounds, with the machine below 60 °C at the start: giving nothing, 2.24 s (RSD 1.9 %) against 13.34 s (0.3 %) with `--cpus all --memory all`, 6.0 times, **accepted**, with the same limits as `auto` (1 CPU and 128 MiB per piece). In the panel, the "Fusion sets the limits" box comes ticked; the programs that call Fusion (render, build, applications) do not change. The `auto` explanations go to stderr: the first line of stdout is still the job's.

- **With `--node`:** they work too. As nobody chooses its machine, the numbers go in when it is queued, with what was known then, and do not change later (the ones the Master places get them when it hands them out, with what is measured by then). If it runs out of memory, it goes back to the queue without that limit **on the same machine**: that one was asked for.
- **Where it comes from:** the jobs measured in the last 30 days, from 3 on. In a batch, its own pieces as soon as 3 are measured. If nobody measured that type before, the first piece of the batch is enough: it runs with a whole Worker and the rest get what it used, with twice the room in memory until there are 3. Jobs under 0.2 s are not measured.
- **CPU:** the most cores it used with the whole Worker. If that is more than half of the Worker, there is no limit: two would not fit. If a limited one had more threads waiting for a CPU than cores, that counts.
- **Memory:** the most seen and half more, up to the next power of two (at least 64 MiB).
- **No job is lost because of this:** one that runs out of memory under a limit of Fusion's is repeated without it and without using an attempt, and meanwhile the others of its type do not get one either. A type that is not safe to repeat (`idempotent: false`) never gets a memory limit. Where the limits do not fit, or the Worker cannot apply them, the job runs as without `auto`; so does one sent with `--node` to a Worker that refuses them: it goes back to the queue without them.
- **Limits:** single jobs share one figure per type. If a type does very different things, a job with more threads than usual will be slower: give a number. In a `cacheable` type the cores are part of the result's key: with `auto` the one made with the whole Worker is as good, and what Fusion computes ahead (`predict`) runs with the same cores its request will get. If what the type uses changes, results made with another number of cores are computed again.
- **Switch (01-01-2027; tested on the ASUS with the installed 0.1.9: the tick is kept and does what it says):** in the dashboard's «Choose», «Automatic limits» comes ticked. Unticked, no job gets automatic limits, not even with `--cpus auto` or `--memory auto`: one without numbers of its own takes the whole Worker, as before. It is kept in the Master's database.
- `fusion job show` tells the limits it set.
- **Measured on the ASUS (31-12-2026, 16 threads, plugged in, a single Worker on the same machine).** 16 `zstd` compressions, 5 alternating rounds, median (RSD): without limits 16.2 s (13.2 %), because they run one at a time; with the limits set by hand 2.3 s (11.6 %); with `auto` 2.5 s (6.7 %). With a type nobody had measured, 4.9 s (8.2 %) when it waited for 3 pieces and 2.9 s (1.3 %) since the first one is enough, measured an hour and a half later on the same machine. One 700 MB piece among others of 40: from 15.0 to 3.1 s, none lost and the big one run again once (a single round, a rough figure). The results were the same in every case. Still to be measured on a laptop and with several Workers. There is nothing to gain for whoever already sets good limits by hand, or for a job that fills the Worker alone.
- **Again the same day in the afternoon, with the machine cool and idle** (`target/rm/tres/tres.py`, 5 alternating rounds, each round's values in `target/rm/tres/resumen-20261231-tarde.txt`). No limits 12.80 s (RSD 0.8 %); by hand 2.21 s (1.1 %); `auto` 2.21 s (2.0 %); a new type 2.93 s (0.2 %); `auto` with `--node` 2.19 s (1.9 %). All four **accepted** against setting nothing (5.8 times, and 4.4 with the new type); `auto` against by hand, **inconclusive**: they give the same. `auto` chose 1 core and 128 MiB, half the memory set by hand. A 700 MB piece among 40 MB ones: from 15.1 to 3.2 s, none lost, the big one repeated once.

### How it is chosen

1. **Only Workers that are connected**, not revoked, not drained and not paused.
2. **Drops** those that do not accept the type, allow less time than asked with `--timeout`, have less budget than asked with `--cpus` or `--memory`, or do not meet the requirements (`--architectures`, `--min-cpus`, `--min-memory`). The Worker checks them again on receipt.
3. **Budget:** each running job takes what it asked for or, if it asked nothing, the Worker's whole budget. With no room, the job waits. For several to fit on one Worker at once, ask for `--cpus` and `--memory`, with an amount or `auto`.
4. **The owner's memory:** the Worker always keeps a reserve (5 % of RAM, at least 512 MiB). A job with `--memory` only goes where that limit fits in the memory free now, minus the reserve, what is promised to jobs not yet started and what running jobs may still grow by up to their limits. One without `--memory` starts with that room as its limit: if it goes over, the job dies, not the owner's programs. The Worker repeats the check for every job it receives, `--node` ones too: if it does not fit, it sends it back and the Master queues it again without using an attempt.
5. **Score:**
   - If the job carries files, first the Worker where they arrive soonest (latency plus size over the measured network speed).
   - Then, the most free CPU in proportion to its budget; then, the most available memory; last, by name.
6. **Batches on machines of different speeds:** for each batch, the Master measures how long each Worker takes on a piece of that batch. It does not give a piece to a Worker that would finish it after the fast ones finish all those left, counting what they still have of the piece they are on and how many pieces each runs at once. A Worker that has not completed a piece of the batch yet is estimated from how long it took in earlier batches of the same type (against the other Workers of those batches) or, without that, from its benchmark; without either it gets pieces (that is how it is measured). If it has not started any piece yet and one has completed, the time to receive the input is added. The Master assumes a Worker has a file if it completed a job with it, and then does not count sending it. Before the first piece completes, a Worker whose files take over 1 s longer to arrive than on the soonest one waits for that piece. When the pieces left do not fill a Worker's CPU, they run beside the ones it already has, over its budget: the Worker's `jobs` group caps the total, so no last round is left with idle cores (not for copies).
7. **Copy of the slow piece:** when no pieces are left in the queue and one has run for more than twice the average of those with as many cores (if none like it has finished yet, over five times that of the others), the Master starts a copy on another Worker. The first to finish counts; the other is cancelled without using up retries. Non-repeatable types and batches with `--node` are not copied. A piece sent to a Worker that went away before telling that it started is copied too, after 15 s without connection. Tried on 31-12-2026 on the ASUS with lab Workers, killing one at that moment: the batch ends after 14 s; before, after 151.
8. **Record:** the job keeps why that Worker was chosen and why not the others, or why it waits. `fusion job show` shows it.

### Worker on the Master's machine

If the Master is on the same machine (`fusion worker join 127.0.0.1`), the default budget is **all** CPUs, not all but one: there the jobs are started by the owner. Compilation units from other machines still leave it one thread. `--max-job-cpus`, `--cpu-affinity` and `fusion worker budget` override this. A Master found by mDNS is not checked: that Worker keeps the reserve.

## 2. Priorities and retries

### Priorities

`fusion job submit --priority low|normal|high` (default `normal`). Jobs leave by priority and, when equal, by age.

**Speculative** (`--speculative --useful-for 10m`, [Predictive Compute](predictive-compute.md)): an internal priority below `low`. They go only to a Worker where their type is `cacheable`, at most one per Worker, use only free room and never freeze others. When another job needs their room they are cancelled instead of frozen, and also when `--useful-for` ends. The same request submitted later waits for the one already running, lends it its priority and gets its output.

**Limit:** a waiting high-priority job does not reserve the Worker. Small jobs (with `--cpus` and `--memory`) that fit a gap can take it first. That is what preemption is for (section 4).

### Retries by cause

`--retries <n>` is the maximum number of retries (0 by default; 3 for each piece of a batch). `--retry-on` says which causes use them:

| Cause | When |
|---|---|
| `disconnect` | The Worker disconnects and does not recover the job (default) |
| `error` | The Worker could not start it |
| `exit` | It ends with a code other than 0 or is killed by a signal |
| `timeout` | It goes over its maximum time |
| `oom` | It goes over its memory limit |
| `rejected` | The Worker rejects it (requirements, limits it cannot apply, unknown type). If it only lacks memory right now, it does not count: it waits again |

- A user cancellation is never retried.
- After a failure of the job, it waits 1 s, 2 s, 4 s… (60 s at most). After a disconnection it does not wait.
- If the Master chose the Worker, it chooses again on retry.
- Each retry and each give-up is in `fusion job logs` (`[fusion]` lines) with the cause.

### Non-repeatable types

A type with `"idempotent": false` in `job-types.json` is never retried by itself, for any cause. `fusion job retry <id>` queues again a job that ended without success (`failed`, `timed_out`, `oom_killed`, `interrupted`, `rejected` or `cancelled`) with one more attempt.

## 3. Drain, pause and yield the CPU

### Drain

`fusion nodes drain <node>` (on the Master): within a second the node stops receiving jobs and compilation units; those it has finish. `fusion nodes list` says "draining (N job(s) left)" and then "drained": it can be updated or switched off without cutting anything. `fusion nodes undrain <node>` gives it back. It is kept on the Master and survives restarts.

### Pause

`fusion worker pause` (on the Worker, used by its owner): freezes its jobs without losing anything (`cgroup.freeze`), sends its compilation units to other machines and tells the Master, which sends it nothing new. `fusion worker resume` thaws them.

- Time paused does not count towards the job's `--timeout`.
- The pause is a `paused` file in the Worker's folder: it survives restarts and works even with the Worker stopped.
- The Fusion icon menu has "Game mode", which does the same.
- Without cgroups (`--allow-unlimited`), it cannot freeze jobs already running, and says so.

### Yield the CPU

- **Freeze while the owner uses the CPU** (default): every 50 ms the Worker reads the CPU use of the whole machine (the root cgroup's `cpu.stat`) and of Fusion (its cgroup). If more than 0.3 CPUs are used outside Fusion in two readings in a row, it freezes all its jobs as in a pause, silently: frozen time does not count towards their timeout, compilation units go to another machine and the Master sends it nothing new. A second after the owner leaves the CPU, they go on. The Worker and its jobs also carry a core-scheduling cookie (`PR_SCHED_CORE`, Linux 5.14 or newer): they never share a core with an owner's program, though they do among themselves. `--share-cpu` turns it off (dedicated machines); with the Master on the same machine it is already off, as the jobs are its owner's. Why, measured on 20-12-2026: with the weight alone, a job made the owner 27–127 % slower on the X280 and 42–75 % on the ASUS; frozen, nothing ([predictive compute, phase 0](predictive-compute.md#phase-0-what-was-measured-20-12-2026)).
- **Weight:** the Worker runs in its systemd scope with `CPUWeight=20` (the owner's programs have 100): with the CPU full, the owner goes first. Change it with `--cpu-weight`.
- **Affinity:** `--cpu-affinity 2-3` (or `0,2,4`) pins the Worker, its jobs and its compilation units to those CPUs. Without `--max-job-cpus`, the budget becomes those CPUs.

### Change the budget without restarting

`fusion worker budget --cpus/--memory/--pids` writes the `budget` file in the Worker's folder (`--reset` deletes it). The Worker reads it every second, changes its cgroup limits and tells the Master in the next heartbeat. If running jobs already use more memory than the new limit, it does not change it and says so. It can also be changed from the dashboard if the Worker was started with `--allow-master-budget`.

## 4. Preemption

If a job without `--node` fits on no Worker, the Master looks for one where **freezing lower-priority jobs** makes room: lowest priority first and, among equals, the newest. It chooses the Worker that needs the fewest frozen.

- Freezing loses nothing, and frozen time does not count towards `--timeout`.
- **It only frees CPU:** a frozen job still holds its memory. If memory is short, nothing is frozen and the job waits.
- A frozen job still counts as taken for jobs of its priority or lower.
- On every dispatcher round, jobs that fit again are thawed, from higher to lower priority.
- `fusion job show` says "running (frozen for a higher-priority job)", and the frozen job's `fusion job logs` says when it was frozen and thawed.

**On a Worker that cannot freeze** (no cgroups), the Master **stops** lower-priority jobs and queues them again, without using up attempts. Only repeatable ones that the Master chose. With two equally good Workers, it prefers the one that freezes.

**It does not:** compilation units do not freeze jobs or the other way round (they have their own slots); a job with `--node` freezes nobody.

## 5. Metrics

- **Real usage:** when each job ends, the Worker reads its CPU time and memory peak from its cgroup. `fusion job show` says, for example, "Used: CPU 4.270 s (1.01 CPUs on average), memory peak 3.2 MiB". Without cgroups, "unknown".
- **`fusion job stats [--minutes 60]`:** finished jobs and how, jobs per minute, how many run and wait, queue time (median, 95th percentile and maximum) and, per Worker, CPU used against reserved and the highest memory peak.
- Frozen or paused time counts as running time, so it lowers the usage percentage. Compilation units are not included.

## 6. Failures and crashes

- **A Worker goes down:** its jobs are kept 150 s (in case it comes back and recovers them) and then retried per `--retry-on`.
- **Network cut with a job running:** the job goes on in the Worker. Measured on 18-12-2026 with 45 s without the cable between the ASUS and the T410: when it is back, the Worker reconnects, says it kept the job and the job ends whole at the first attempt, with no lines lost or repeated.
- **A Worker without free memory:** the job waits again and starts when there is room. Measured on 19-12-2026 on the T410: with the owner holding 3 GiB and a 1 GiB job running, a 512 MiB job sent with `--node` waited again 6 times and started when the first one ended; both finished fine. Only jobs that ask for memory with `--memory` keep it. One without `--memory` does not keep the others out: 16 such jobs on the same Worker finish in under 1 s (19-12-2026, on all three machines). In 0.1.5 each one blocked the others.
- **A job that ends during a long outage:** the Worker keeps its result until it reconnects, even after more than 120 s, and hands it over when it is back. Measured on 19-12-2026 on the ASUS and the T410, with the Master stopped for 4 minutes just as a 10 s job ended: both ended `completed`. Before, it was lost (`Worker reconnected without it`).
- **A job sent that the Worker never received:** if the connection closes before the job starts, when the Worker reconnects it goes back to the queue without using up an attempt (except jobs marked as not repeatable, which stay `interrupted`). Checked with an automated test and with the full-disk chaos test, which failed on this in the Fedora CI; not on the test machines.
- **A full Worker:** with `--node`, the Master sends it everything asked. A job that arrives when the Worker already runs 64 waits again without using an attempt; before, it stayed `rejected`. Tested on 19-12-2026 on the ASUS: a 128-piece batch with `--node` finished whole.
- **The Master goes down:** the Worker keeps its jobs' output (up to 1 MiB per stream) and, on reconnecting, sends it again with its position; the Master only keeps what it is missing. If a piece is missing, it notes it in the log.
- **Retries:** each piece of output keeps its attempt; `fusion job logs` shows the last, `--all-attempts` all of them.
- **Full disk on the Master:** if it cannot store an event, it closes that Worker's channel, which sends everything again on reconnecting every 5 s until there is room. Nothing is lost and the database stays intact.
- The chaos test (`crates/fusion-cli/tests/phase5_chaos.rs`, in the normal suite) kills the Master and the Workers, cuts the network and fills the disk with 24 jobs running, and checks that all end with their exact output, without duplicates.

## 7. Fusion's overhead

What Fusion itself costs, not counting the job. Measured with `bench/overhead.sh` on the ASUS (Master and Worker on the same machine):

| Measure | Result | Target |
|---|---|---|
| Idle CPU | Master 0.7 %, Worker 0.1 % | Master < 1 %, Worker < 0.5 % |
| Memory (RSS) | Master 28-39 MiB, Worker 26-48 MiB | < 64 MiB each |
| Short job, end to end | 10 ms (200 in 2.1 s) | < 50 ms |
| CPU per short job | Master 2 ms, Worker 2 ms | < 5 ms each |
| Wait of a job with an empty queue | 0.4-0.5 s | < 0.6 s (one dispatcher round) |
| Output sent to the Master | 8 MiB in 0.37 s (about 22 MB/s); 7 ms of Master CPU per MB | > 10 MB/s; < 10 ms per MB |

It does not include the network: with a remote Worker, its latency to the Master is added.

## 8. Limits

- Jobs sent with `--node` count for the budget, but the Master does not hold them if they do not fit. The Worker checks their memory when it receives them (step 4).
- A job sent back for lack of memory shows both attempt numbers going up (`7/7`), though it uses none. One sent with `--node` and more `--memory` than that machine has in all is refused when it is sent (from 01-01-2027); if how much it has is not known yet, or if it fits in the total but not in what its owner leaves to Fusion, it waits until it is cancelled.
- Compilation units do not count for the jobs' budget (they have their own slots).
- More than 1 MiB of output lost in a cut is not recovered; the log warns about it.
