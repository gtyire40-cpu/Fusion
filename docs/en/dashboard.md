# Fusion dashboard: design

*Status (2026-12-14): done and in use.* The nine sections, Manage machines, the panel of each Worker and the `fusion-app` desktop application (section 8b), installed with the package. Still to do: test it on a phone, remote access (B1) and more tests. This document started as a design (2026-12-08); the sections describe what exists. Spanish version: [docs/dashboard.md](../dashboard.md).*

## 1. What it is and what it is not

The dashboard is Fusion's visual window. Opening it shows how the cluster is doing, what each machine contributes, how jobs and builds are spread and how well the whole performs.

- **It is** a local web page served by the Master itself, with the same data the CLI already uses.
- **It is not** a separate project: no database of its own, no copy of the Master's logic, no decisions.
- **It shows, and «Manage machines» manages.** The actions are changing a machine's Fusion budget by dragging its white mark (only on Workers that allow it), running the benchmarks and managing the machines (section 5.9). Each action calls the same function as the CLI. Cancelling jobs and remote pause stay in the CLI.
- **Real data only.** Whatever Fusion does not measure is shown as "no data", never as zero or as made-up values.

Style references (inspiration, not copies): the organisation of **Nomad** and **Proxmox** (nodes, jobs, allocations, everything from one panel), the live charts of **Netdata** and the order of **Linear** (hierarchy and structure), dressed in a retro style of its own (section 3).

## 2. Architecture

```
Browser ──HTTP──▶ Master (fusion master start --dashboard)
                   ├─ GET /            the page (HTML, CSS and JS inside the binary)
                   └─ GET /api/v1/...  JSON read from:
                        ├─ the Master's database (nodes, jobs, logs)
                        ├─ the in-memory state (heartbeats, units in flight, speeds)
                        └─ a short in-memory history (new, see 2.3)
```

### 2.1 Server: `hyper`, no `axum`

Checked on 2026-12-08: `hyper` 1.x is already compiled into Fusion (pulled in by `tonic`) with the `server`, `http1` and `http2` features, and `hyper-util` with `server-auto` and `tokio`. Serving the page and the API only needs two crates that are **already in `Cargo.lock`** declared as direct dependencies of `fusion-master`: `hyper` and `http-body-util`. No new crate comes in. `axum` is not needed: about 12 fixed GET routes fit in a `match` on the path.

The code goes in `crates/fusion-master/src/dashboard.rs` and the page files in `crates/fusion-master/src/dashboard/` (`index.html`, `app.css`, `app.js`), embedded with `include_str!`. No framework, no npm, no build step: the `.deb` stays a single binary.

### 2.2 Updates

The page asks every 2 s for what is on screen (`/api/v1/overview` on Overview, `/api/v1/jobs` on Jobs…). Logs are fetched whole each time (the newest, up to 64 KiB); asking only for what is new is pending. A hidden tab stops asking. Server-Sent Events come later if polling turns out to be costly (it will not with a few machines).

### 2.3 What the Master is missing (not much)

| Data | Today | What is needed |
|---|---|---|
| CPU, memory, temperature and load of each machine | The Worker sends it every 3 s (older ones every 10 or 30 s); the Master keeps **only the latest** | An **in-memory** history: the last 2 h per machine (240 points). Lost when the Master restarts, and the page says so |
| Compilation units per machine | The Master places them but does not count them | In-memory counters per machine since the Master started: sent, ok, failed, handed back, total time |
| Units in flight and learned speed | In the planner (`placement.rs`) | Just read them |
| The Master's shared cache | In `shared-cache/` | Read entries and size (like `fusion cache stats`) |
| Jobs, queue, history, logs, E2 metrics | In the database | Just read them (the same queries as `fusion job list/show/logs/stats`) |

None of this changes the protocol or the database, so already paired Workers are unaffected.

### 2.4 What Fusion does not measure today

GPU, disk, battery and owner idleness (IdleHint) are **not measured**. Sections that need them show a clear notice ("Fusion does not measure the machines' GPU yet") and are in the later list (section 9). Master and Worker logs are not stored either: today they go to the terminal or the journal. In the first version, Logs shows job logs.

## 3. Visual identity: retro style

**One style only, retro** (decided on 2026-12-08 from three drafts made with ChatGPT). It recalls 90s workstation consoles: panels as windows with a marked border, monospace text and bright colours on a dark background. It is "clean retro": it has the feel of a classic terminal, but information is laid out with the hierarchy and spacing of a modern interface.

**Taken from retro:**
- Every block is a **window**: a 2 px border with a light edge on top and left and a dark edge on bottom and right for relief, and a **title bar** with an icon and a name. **No fake** minimise, maximise or close buttons: inside a browser they would do nothing.
- Square corners (0–2 px radius), no blurred shadows.
- **VT323 pixel font** (OFL licence, shipped as `vt323-OFL.txt`), a 16 KB Latin subset embedded in the binary; nothing is downloaded. If it fails to load, the system monospace is used.
- **Sounds:** square-wave beeps made in the browser (Web Audio, no files): a click on press, another on fold, a chord when a job ends well, a low buzz when one fails, two notes when a machine connects or leaves, and a falling or rising run when the Master stops answering or comes back. In Settings: all, alerts only, or off. The browser plays nothing until the page is touched.
- **Folding windows:** each window has a button to fold it; the browser remembers which are folded.
- **Share bars:** the whole bar is the machine; the fill is what the machine uses: bright is what Fusion uses (Worker, jobs and units, measured in its cgroup and sent with every heartbeat), dim is the owner's other programs; the white mark is Fusion's budget. Below it reads "Of that, Fusion X, your programs Y". An older Worker, or one without cgroups, does not send it: the bar stays one colour and says "no data".
- **Changing the budget:** on each machine's bars (Machines, its sheet and "Resource distribution") the white mark can be dragged, or moved with the arrow keys, if its Worker was started with `--allow-master-budget`. On release the Master sends it to the Worker, which writes it to its `budget` file (like `fusion worker budget`, so it stays after a restart) and applies it within a second; never above the machine nor below 0.01 CPU and 64 MiB, and not if the running jobs already use more memory. Without that leave the mark does not move and, with the pointer on it, says why. The marks of the Overview tiles are the sum of all and are only for looking.
- Large figures are drawn in their data's colour (green when all is well, blue or cyan for resources).
- Bars are solid over a grey track; card sparklines are stepped columns instead of curves.
- A faint background grid in the topology and the charts.

**Not taken:** CRT effects (scanlines, flicker, curvature), which tire the eyes and hurt contrast.

| Role | Colour | Use |
|---|---|---|
| Background | `#0B1220` | Page and window background |
| Surface | `#131F32` | Sidebar, title bars |
| Light edge | `#2B3F5C` | Top and left window border |
| Dark edge | `#060A12` | Bottom and right border |
| Primary | `#2563EB` | Electric blue: active navigation, **Fusion budget** |
| Accent | `#22D3EE` | Cyan: connections, activity, **real use** |
| Success | `#34D399` | Connected, finished, topology links with traffic |
| Warning | `#FBBF24` | Paused, drained, retrying |
| Error | `#F87171` | Disconnected, failed |
| Muted | `#94A3B8` | Secondary text, **no data** (hatched) |
| Text | `#E2E8F0` | Main text |

- **Subtle animations, driven by real data only:** a topology link lights up when real units or jobs travel through it; bars move between values in 300 ms. `prefers-reduced-motion` is respected.
- **The three resource layers, always drawn the same way:**
  - **physical capacity:** the grey track (what the machine has);
  - **Fusion budget:** blue (what Fusion may use);
  - **machine's real use:** cyan;
  - **no data:** diagonal grey hatching with the text "no data".
- **"Real use" is the whole machine's**, the owner's programs included, because that is what the telemetry measures. So it can exceed Fusion's budget. The page calls it "machine use", never "Fusion use". What Fusion's jobs use (E2 metrics) is shown separately, in Jobs.
- **Consistency:** a machine's status dot, node colour and text always agree. A paused machine is amber everywhere.
- **Language:** the page's texts in English and Spanish, following the Master's saved language (`fusion language`), with a selector in Settings.

## 4. Navigation

A fixed sidebar on desktop, with the Master's name on top and its status (green dot and "2 s ago"). The two proposals merge into **nine sections**: resources are grouped, and so are builds, because they share data; each has inner tabs.

1. **Overview**, the start screen
2. **Nodes**
3. **Manage machines**
4. **Resources** (tabs CPU · Memory · GPU · Disk)
5. **Jobs** (tabs Running · Queue · History · Scheduler)
6. **Builds & Cache** (tabs Builds · Cache)
7. **Benchmarks**
8. **Logs**
9. **Settings**

Each view has its own address (`#/nodes/<id>`, `#/jobs/<id>`), so a link can be bookmarked or shared and Back works.

## 5. Screens

For each screen: **what it shows**, **where it comes from** and whether it is in **v1**.

### 5.1 Overview

The cluster at a glance. Layout of the chosen retro draft, top to bottom:

1. **A row of six figures**, each in its own small window:
   - machines connected / paired;
   - CPU (cores in use / cores of the whole machines), with a bar and Fusion’s budget as a white mark, stated apart;
   - memory (in use / total), the same way;
   - running jobs;
   - queued jobs;
   - compilation units in flight.

   Figures without a bar carry a stepped sparkline of the last 2 h, when there is history. A trend ("+1", "−12 %") is shown only if it comes from that history.
2. **Cluster topology** (left, the largest window):
   - the Master at the top centre and the Workers around it, over a faint grid;
   - each machine is a framed icon with its name, its status dot and "CPU 62 %";
   - the links to the Master show real activity: green and thick with traffic, with a soft glow (as in the first draft); grey and thin when idle; dashed when the machine is disconnected; amber when it is paused;
   - clicking a machine opens its page;
   - with the pointer on it (or the keyboard focus) a box shows its details: state, last heartbeat, CPU, memory, what Fusion uses, temperature, units and jobs, and whether it compiles units;
   - the machines and the Master can be dragged (or moved with the arrow keys); the browser remembers where they were left;
   - "Order" lays them out as paired, by name or by state, and "Put back in place" undoes the dragging.
3. **Recent activity** (right): the latest real events with time, coloured dot and text (job finished, Worker connected or paused, unit failed), with a scrollbar.
4. **Resource distribution** (bottom left): a table with one row per machine and two columns, CPU and memory, each with "budget / machine use" and its three-layer bar.
5. **Cluster performance** (bottom right): CPU and memory of the whole cluster over the last 15 min (from the in-memory history).
6. **Builds & cache** (below, full width; taken from the second draft): shared-cache hits as a ring, total units, units from the cache and compiled, and units per Worker as columns. All since the Master started, and the window says so.

Source: `/api/v1/overview`. **v1: yes.** Events come from jobs and from node state changes seen by the Master.

### 5.2 Nodes

Done.

- **List:** one card per machine (revoked ones too), with state (connected, disconnected, paused, drained, revoked), last heartbeat, architecture, CPU, cores and threads, memory, temperature, whether it compiles units and how many at once, and the use and budget bars. The "Open its sheet" button goes to `#/nodes/<id>`.
- **A machine's sheet:**
  - Hardware: maker, model, architecture, cores and threads, max frequency, total, used and available memory, temperature and the age of that data.
  - Work and budget: state, protocol, jobs and units now, units compiled, errors, mean time per unit, ID and the bars.
  - Network: latency to the Master, main IP and each interface (type, speed, addresses, whether it is down).
  - CPU and memory chart for the last 2 h (kept in the Master's memory, lost when it restarts).

Source: the `nodes` table (last telemetry), heartbeats, the Master's unit counters and `/api/v1/nodes/{id}` for the chart.

*Still to do:* the speed the scheduler learned. It depends on the compiler and lives inside the scheduler; for now the mean time per unit is shown.

### 5.3 Resources

Done.

- **Window:** 15 min, 1 h or 2 h (the page remembers it). One point every 30 s, kept 2 h in the Master's memory; lost when it restarts, and the page says so.
- **CPU (cores in use)** and **Memory (GiB in use):** one line per machine, each in its own colour. Solid: what the whole machine uses. Dotted: what Fusion uses (when the Worker reports it). Dashed: Fusion's budget. The axis reaches the biggest machine, and the legend gives each one's latest value.
- **Temperature (°C)** and **Load average (1 min):** one line per machine. When no machine sends it, the chart says so.
- **GPU** and **Disk:** "Fusion does not measure this yet", with one line on why.
- A machine that sent nothing leaves a gap in its line, never a zero.

Source: `/api/v1/history` (the in-memory history, 2.3) and `/api/v1/overview` for names, threads and total memory.

### 5.4 Jobs

Done (`/api/v1/jobs` and `/api/v1/jobs/{id}`).

- **Running:** one row per job with type, machine, priority, time running against the limit (with a bar), applied CPU and memory, and state ("frozen" when a higher-priority job took its place, "cancel requested").
- **Queue:** in the real order it leaves (priority, then age), with how long each has waited and why: the Master's own text, the machine paused or drained, or when the next attempt is.
- **Who ran what:** one lane per machine with its jobs as blocks over time (last 30 min). Blue running, green fine, red failed, violet frozen.
- **Last 30 minutes:** the E2 figures of `fusion job stats`: ended and how, per minute, time in the queue (median, 95 %, longest) and per Worker the CPU used against the CPU reserved.
- **History:** the last 100 finished jobs, filtered by state, type and machine.
- **A job's sheet** (`#/jobs/<id>`): what `fusion job show` gives (arguments, attempts, retry on, times, exit code, message, why that machine, resources asked, applied and used, requirements) and the last 64 KB of its output, stderr in yellow and system messages in cyan. When the output is longer, it gives the command to see all of it.

*Still to do:* the Master stores the "why it waits" text in English; the page shows it as is.

### 5.5 Builds & cache

Done, since the Master started (the counters live in its memory).

- **Where the units went:** on the left, the machines that launch builds (the Master itself included) with the units they asked for; in the centre, the Master; on the right, each Worker with the units it answered (compiled and failed) and the shared cache with the ones it answered. Bands are thicker the more units went through them. What is missing on the right was compiled on the machine that launched the build.
- **Each Worker:** compiled, code errors, failed, mean time, in flight now and its calibration (the seconds of the test unit with the fastest compiler seen, and the package's short ID).
- **Shared cache:** entries, size, answers since the start, when the entries were counted (once a minute) and units asked in total. Each machine's local cache is not seen by the Master, and the page says so.

Source: `/api/v1/overview` (`launchers`, and each machine's `units`, `calibrations` and `cache`). *Pending:* which Worker got which machine's units (counted separately today), the speed learned by the scheduler, and the history of past builds.

### 5.6 Benchmarks

Done.

- **Run the test on every machine:** sends each connected Worker that has it (and is not running it already) a normal job of type `benchmark`. They are tests inside the Fusion binary itself, about 20 s, 2 s each: integers and floating point on one thread and on all (M op/s), memory copy in 64 MiB blocks (GB/s), memory latency following a random cycle of 16 MiB (ns; lower is better), SHA-256 and level-3 zstd compression on one thread (MB/s, loads like those of the build cache) and writing 128 MiB to the job's directory, synced to the disk (MB/s; reading is not measured because it would come from the system's cache). Version 2 added all but the first three; version 1 results lack them and the page says so. It runs inside the job's limits (Fusion's budget), so it measures what Fusion gets from the machine. Every Worker has it unless its `job-types.json` defines a `benchmark` type itself; older Workers do not, and the page says which.
- **Each machine now:** where the test is on each machine, live: waiting and why (paused, drained, another job running, its turn), sent, running with the test it is on (for example "SHA-256 (7/9)") and a progress bar, finished (time and duration) or failed with the reason; also the disconnected ones and those without the test.
- **Compare the machines:** the latest result of each, with a bar per measure (millions of operations per second and GB/s). It warns when debug and release results are mixed, since debug is several times slower.
- **Every run:** the last 100, with time, machine, state, results and a link to its job. They are kept like any job, so a machine getting slower than before shows.

Source: `/api/v1/benchmarks` (the `benchmark` jobs and the `FUSION_BENCHMARK {...}` line of their output) and `POST /api/v1/benchmarks`.

### 5.7 Logs

Done.

- **Job output:** the newest output of all jobs (up to 64 KiB and 500 pieces; at most 2 KiB of each job, so a loud one does not hide the rest, with a note that the rest is on its sheet), grouped by job even when several write at once, with one header per job (link to its sheet, type, machine and the time of its last output); the one that wrote last goes at the end. Filters by machine, job and stream (normal, errors, Fusion's) and "Follow the end", which scrolls to the end on each refresh.
- **Master and Worker logs:** not kept yet; the page says so. They will be read from the systemd journal once the `.deb` arrives.

Source: `/api/v1/logs`. *Pending:* asking only for what is new (`?after=`) instead of everything each time, and filtering on the Master to see older jobs that no longer fit.

### 5.8 Settings

Done. Four windows:

- **Master:** name, version, protocol, uptime, data directory, mDNS, the ports it really listens on and the CA fingerprint.
- **Database and backups:** size, schema version, the last 10 copies and the `fusion master backup` command. It warns when the last copy is more than a day old.
- **Security and access:** where the dashboard listens, the host names it accepts, paired and revoked machines, pending requests (with the command to approve them) and machines allowed to launch builds.
- **This page:** language (the Master's, Spanish or English), refresh rate (2, 5 or 10 s, or paused), 24 or 12 hour clock, sounds (all, alerts only or off) and a button to unfold every window. Stored in the browser (`localStorage`).

**View only:** nothing on this screen changes the cluster; changes live in «Manage machines» (5.9).

### 5.9 Manage machines

Done. Six tabs (`#/admin/<tab>`, so Back and bookmarks work) and a line on top that says what the last action did; it clears itself after 15 s. The Pairing and Jobs tabs show how many requests are pending and how many jobs are unfinished.

- **Machines:** the machines table and the revoked ones (below).
- **Pairing:** code, pending requests, recent codes and **Masters on the network**, which listens 3 s for Masters announced by mDNS (as `fusion worker discover` does) and marks this one.
- **Jobs:** **Queue a job** with what `fusion job submit` takes: type (those the connected Workers announce, with their time limit and whether repeating it is unsafe), machine or «let the Master choose», arguments (one per line, through no shell), time limit, priority, retries and their causes, and, folded, CPU and memory limits and minimum requirements. Beside it, running, queued and recent jobs (60) with **Cancel** (`fusion job cancel`) or **Retry** (`fusion job retry`) and a link to their sheet.
- **Compiling & cache:** the Master's shared cache and the local cache of this machine's user (where, units, size; counted when the tab opens and at most every 30 s), each with **Empty it** (asks first); the compiler packages (`fusion toolchain list`) with **Remove**, and **Package it** for the compiler you type (`fusion toolchain pack`, gcc by default); and which machines may launch builds, with a button to take that away.
- **Backups:** back up now, and every copy with date and size. **Restore…** does not restore from the page (the Master must be stopped): it shows the steps and the exact `fusion master restore` command, with its `--data-dir`, to copy.
- **Log:** what was done from the page, filtered by tab and by machine.

The windows:

- **Add a machine:** creates a pairing code (valid 1, 5, 10, 30 or 60 minutes; an «I approve it afterwards» box makes the machine wait for approval). It shows the code large with a copy button, the countdown and the attempts left, and the commands for the new machine with copy buttons: `fusion worker join --code X` (finds the Master by mDNS, if it announces) and `fusion worker join <IP> --code X` with each address of this Master (without IPv6 link-local ones). When the code port is not the usual one it adds `--code-port`. A button cancels the code. It is the same as `fusion master pair`: one code at a time, one use, 3 attempts.
- **Waiting for approval:** pending requests with their full ID (the one the Worker shows when it joins), with Approve and Reject (reject asks first).
- **Paired machines:** one row per machine with its nickname and note, state (connected or seen … ago, paused, drained, jobs running), Fusion version against the Master's, and what it can do: compile and how many units at once (or why not), freeze jobs (cgroups), have its budget changed from the page, whether it has the benchmark and whether it may launch builds. Per machine: drain or let it work, allow or deny builds, test its speed (that machine only), nickname and note, and revoke. On top: drain every machine (asks first), let every machine work, and back up the database now (`panel-<time>.sqlite3` in the backups directory).
- **Revoked:** each revoked machine with its date and a Forget button; forgotten ones read «forgotten, still refused».
- **Recent codes:** the last 10, with when, until when they were valid and how they ended (used by whom, expired, out of attempts, replaced, cancelled).
- **What was done from this page:** the last 60 actions (500 are kept) with time, icon and machine. The CLI does not write here.

**Revoke and forget** open a dialog: the machine's real name (not its nickname) must be typed before the button works, and the «Make a backup of the database first» box comes ticked (`panel-revoke-…` or `panel-forget-…`). Revoking cannot be undone; forgetting deletes its jobs and their output, but the revocation stays so its identity is still refused.

**Nickname and note:** the nickname (up to 64 characters) replaces the name across the page; the note (up to 500) is shown only here. They are kept in the Master's `node_notes` table and never sent to the Worker. Forgetting a machine deletes them.

Source: `/api/v1/admin`, `/api/v1/admin/caches` and `POST /api/v1/admin/{action}`. Queueing, cancelling and retrying jobs call the same functions as the CLI, without writing to the Master's terminal.

### 5.10 Worker panel

Done. Each Worker can serve its own small panel, for the machine it runs on (also the ones without a Master):

```bash
fusion worker join …                          # at 127.0.0.1:50056, always (--no-dashboard turns it off)
fusion worker join … --dashboard=127.0.0.1:8080
```

Another address goes after `=`, so it is not mistaken for the Master's IP. Same fonts, colours and windows as the Master's dashboard, with five windows:

- **State:** name, ID, which Master it is connected to and since when (or "not connected"), whether it is paused, and the version. **Pause** and **Resume** buttons (the same as `fusion worker pause|resume`: the Worker follows within a second and stays paused after a restart).
- **Budget for jobs:** the current one, the one from its options (`--max-job-*`), what was set here and the machine's size, in CPUs, memory and processes. Change it by writing one or more values (`2.5`, `4G`, `512`) and **Apply**, or **Back to its options** (the same as `fusion worker budget`, with the same checks). It says whether the Master may change it too (`--allow-master-budget`).
- **Its recent jobs:** the last 20 since it started (not compilation units), with type, time, duration, result and, with **Show**, the end of their output and errors (8 KiB of each). Kept in memory: lost when the Worker restarts.
- **Local build cache:** where it is and how much it holds (counted every 30 s at most), with **Empty it** (asks first).
- **How it was started:** the full command (without the pairing code, shown as `…`), the data folder and whether it accepts compilation units. Changing these needs a restart in its terminal.

**Switching panels:** at the bottom of the sidebar of both pages, a **Panel** selector offers "Administration" (the Master's dashboard) and "Worker". Each page checks whether the other one runs on this machine, on its default port (50055 or 50056); if not, that option is disabled.

Source: `/api/v1/worker`, `/api/v1/worker/cache` and `POST /api/v1/worker/{action}`, served by the Worker.

## 6. API

All `GET`, all JSON. Missing data is `null` (the page says "no data"), never `0`.

| Route | Content |
|---|---|
| `/api/v1/overview` | Cluster figures, machines with state and the three resource layers, activity in flight, latest events |
| `/api/v1/nodes/{id}` | One machine’s 2 h chart (the rest of its sheet comes from `/api/v1/overview`) |
| `/api/v1/history` | The last 2 h of each machine, one value per sample (`null` where it sent nothing): cores, memory, Fusion's use, budget, temperature and load |
| `/api/v1/jobs` | Jobs (running, queued, last 100) and the last half hour's metrics (what `fusion job stats` prints) |
| `/api/v1/jobs/{id}` | Detail and attempts |
| `/api/v1/logs` | The newest output of all jobs (up to 64 KiB), with job, type, machine, stream and time |
| `/api/v1/settings` | Settings data |
| `/api/v1/benchmarks` | The benchmark runs (last 100, with their result) and which connected machines have the test or are running it |
| `/api/v1/admin` | Manage machines: the Master's version and addresses, the last 10 codes (only the active one's text), pending requests, machines with nickname, note, version and what they can do, revoked ones and the last 60 actions |
| `/api/v1/admin/caches` | What the shared and the local cache hold (walks every entry: the page asks at most every 30 s) |
| `POST /api/v1/admin/{action}` | `code` (`ttl_secs`, `approval`), `code-cancel`, `approve` and `reject` (`node`), `drain` and `build` (`node`, `on`), `drain-all` (`on`), `revoke` and `forget` (`node`, `confirm` with the exact name, `backup`), `note` (`node`, `alias`, `note`), `backup`, `benchmark` (`node`), `job-submit` (`type`, `node`, `args`, `timeout_secs`, `priority`, `retries`, `retry_on`, `cpu_millicores`, `memory_mib`, `min_cpus`, `min_memory_mib`), `job-cancel` and `job-retry` (`job`), `cache-clear` (`which`: `shared` or `local`), `toolchain-pack` (`compiler`), `toolchain-remove` (`id`) and `discover`. 200 with what was done; 400 with the error key (`e_confirm`, `e_alias`…) or the CLI's text |
| `POST /api/v1/benchmarks` | Runs the test on each connected Worker that has it and is free (202 with the jobs created) |
| `POST /api/v1/nodes/{id}/budget` | New budget `{"cpu_millicores", "memory_bytes"}` for a connected Worker that allows it (202; otherwise 403, 409 or 400 with the error key) |

`/api/v1/panels` says whether this machine's Worker panel is running (`{"here": "master", "worker": url or null}`).

The Worker panel serves its own:

| Route | Content |
|---|---|
| `/api/v1/worker` | Name, ID, Master and since when, pause, budget (now, options, set, machine), last 20 jobs with the end of their output, start command |
| `/api/v1/worker/cache` | What the local build cache holds |
| `/api/v1/panels` | Whether the Master's dashboard runs on this machine |
| `POST /api/v1/worker/{action}` | `pause`, `resume`, `budget` (`cpus`, `memory`, `pids`, as text), `budget-reset` and `cache-clear`. 200, or 400 with the error key or the CLI's text |

The version number (`v1`) lets the API change without breaking an open page from an older version.

## 7. Security and access

- **Off by default.** `fusion master start --dashboard` turns it on at `127.0.0.1:50055` (next to the Master's ports, 50051–50054).
- **Local only by default.** To view it from another machine:
  - `--dashboard-listen <ip:port>` on a local network or VPN address (B1);
  - listening anywhere other than `127.0.0.1` requires a **token**: the Master creates it, stores it in its data directory (mode 600) and `fusion master dashboard` prints the address with the token;
  - the first visit swaps it for an `HttpOnly; SameSite=Strict` cookie.
  - Never to the internet; the B1 guide covers WireGuard or Tailscale.
- **Against DNS rebinding** (a malicious site making the browser talk to `127.0.0.1`): any request whose `Host` is not the dashboard's listen address is refused. This applies locally too.
- **Headers:**
  - `Content-Security-Policy: default-src 'self'` (nothing external, nothing inline);
  - `X-Frame-Options: DENY`;
  - `Referrer-Policy: no-referrer`;
  - `Cache-Control: no-store` on the API.
- **`GET`, and `POST` on three routes only** (the budget, running the benchmarks and Manage machines; the body at most 16 KiB). Against CSRF: it only accepts `Content-Type: application/json` (another site would need a preflight this server never answers) and, if the browser sends `Origin` or `Sec-Fetch-Site`, they must be this same page. Any user of this machine can call it; the token comes with remote access (B1).
- **No secrets in the API:** no keys, no certificates, no pairing requests with their CSR. The exception is the active pairing code, which Manage machines shows on purpose (it lasts minutes and works once).
- **Careful on a machine with several users:** until the token arrives (B1), any user of the Master's machine who opens `127.0.0.1:50055` can create codes, approve, drain or revoke. On a one-person laptop that does not matter; on a shared machine, do not turn on `--dashboard`.
- **The Worker panel** follows the same rules (only `127.0.0.1` or `[::1]`, a `Host` allow-list, the same headers, `POST` only as same-origin JSON, a body of at most 4 KiB) and has the same risk on a shared machine: any user could pause it or change its budget.

## 8. Mobile

- Below 60rem (960 px) wide: the sidebar becomes a **top bar** with every section, scrolling sideways.
- Cards go to one column and tables to stacked rows (label and value).
- The topology stays but without long names (shown on tap); the build flow becomes a list per Worker with bars.
- Everything is finger-sized (at least 44 px) and keyboard-usable (visible focus, AA contrast).

## 8b. Desktop application (`fusion-app`, 13-12-2026)

The owner preferred an application to a browser tab. `fusion-app` is a separate program ([apps/fusion-app](../../apps/fusion-app)) that opens a «Fusion» window with this same page inside (WebKitGTK, through `wry` and `tao`), so everything in this document applies as is. It is outside the workspace: building it needs `libwebkit2gtk-4.1-dev` (on Debian/Ubuntu/Pop!_OS), and `fusion` and Workers without a desktop do not need it.

- When it opens it asks where to show it: in the window (about 500 MB of memory, for the WebKit it carries) or in the usual browser (one more tab, about 50 MB; it opens the panel with `xdg-open` and the window closes), just this time or for good. The choice for good is saved in `~/.config/fusion/open-in` and changed in the Settings of the Master's dashboard («This page») or the Worker's panel; «Ask each time» removes it. Measured on the ASUS on 2026-12-15: window ~500 MB, Master 33 MB, Worker 8 MB.
- `fusion-app` looks for this machine's Master dashboard (`127.0.0.1:50055`) and, without one, the Worker's panel (`127.0.0.1:50056`); `fusion-app URL` opens another address.
- If none answers, it says how to turn one on and keeps looking every 2 s.
- The title bar is dark (`GTK_THEME=Adwaita:dark`, unless the user set another theme): on COSMIC, GTK ignored the dark theme preference.
- Build: `cd apps/fusion-app && cargo build --release`. Tested on the ASUS (Pop!_OS, COSMIC) with the test Master and the three machines.
- Missing (with the installer, 6a): its own icon and an entry in the applications menu. A link going out would open inside the window (not checked).

## 9. Scope

**First version (read-only, real data):**
- `hyper` server in the Master, off by default, local, with the headers and the `Host` check;
- the nine sections, with GPU, Disk and system logs as "no data";
- 2 h in-memory history and in-memory unit counters;
- English and Spanish;
- mobile;
- tests:
  - the API returns `null` and not `0` when there is no data;
  - a request with another `Host` is refused;
  - no route changes anything.

**Later, in likely order:**
1. Remote access with a token and the VPN guide (B1).
2. A «Terminal commands» tab: those that can only run on each machine (`worker join`, `pause`, `resume`, `budget`, `build`…), with a form that gives the exact line to copy.
3. Master and Worker logs (systemd journal, after the `.deb`).
4. GPU, disk, battery and IdleHint in the telemetry (GPU in Phase 8).
5. Stored build history (each build sends its report to the Master).
6. Longer history stored on disk, if needed.
7. Light theme and Server-Sent Events.

## 10. Work plan

1. Review this document.
2. Server and API with tests.
3. Overview and Nodes.
4. Jobs, Resources, Builds & Cache, Logs, Settings.
5. Try it with the ASUS and the X280 really connected, on desktop and on a phone.
