# Fusion dashboard: design

*Draft of 2026-12-08, for review before any code is written. Spanish version: [docs/dashboard.md](../dashboard.md).*

## 1. What it is and what it is not

The dashboard is Fusion's visual window. Opening it shows how the cluster is doing, what each machine contributes, how jobs and builds are spread and how well the whole performs.

- **It is** a local web page served by the Master itself, with the same data the CLI already uses.
- **It is not** a separate project: no database of its own, no copy of the Master's logic, no decisions.
- **First version: read-only.** Pausing, draining or cancelling stay in the CLI; they come later through the same functions.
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

The page asks every 2 s for what is on screen (`/api/v1/overview` on Overview, `/api/v1/jobs` on Jobs…). Logs are fetched incrementally (`?after=<seq>`), like `fusion job logs --follow`. A hidden tab stops asking. Server-Sent Events come later if polling turns out to be costly (it will not with a few machines).

### 2.3 What the Master is missing (not much)

| Data | Today | What is needed |
|---|---|---|
| CPU, memory, temperature and load of each machine | The Worker sends it every 10 s (older ones every 30 s); the Master keeps **only the latest** | An **in-memory** history: the last 2 h per machine (240 points). Lost when the Master restarts, and the page says so |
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

A fixed sidebar on desktop, with the Master's name on top and its status (green dot and "2 s ago"). The two proposals merge into **seven sections**: resources are grouped, and so are builds, because they share data; each has inner tabs.

1. **Overview**, the start screen
2. **Nodes**
3. **Resources** (tabs CPU · Memory · GPU · Disk)
4. **Jobs** (tabs Running · Queue · History · Scheduler)
5. **Builds & Cache** (tabs Builds · Cache)
6. **Logs**
7. **Settings**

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
   - clicking a machine opens its page.
3. **Recent activity** (right): the latest real events with time, coloured dot and text (job finished, Worker connected or paused, unit failed), with a scrollbar.
4. **Resource distribution** (bottom left): a table with one row per machine and two columns, CPU and memory, each with "budget / machine use" and its three-layer bar.
5. **Cluster performance** (bottom right): CPU and memory of the whole cluster over the last 15 min (from the in-memory history).
6. **Builds & cache** (below, full width; taken from the second draft): shared-cache hits as a ring, total units, units from the cache and compiled, and units per Worker as columns. All since the Master started, and the window says so.

Source: `/api/v1/overview`, `/api/v1/history` and `/api/v1/builds`. **v1: yes.** Events come from jobs and from node state changes seen by the Master.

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

### 5.5 Builds & Cache

- **Builds** (a flow visual):
  - on the left, the machines that launch builds;
  - in the middle, the Master;
  - on the right, the Workers that compile;
  - the bands between them are as thick as the units that went through (since the Master started), and next to each Worker how many were ok, failed or handed back, and their mean time;
  - below, the units in flight now and each machine's learned speed (with its calibration).
- **Cache:**
  - the Master's shared cache: entries, size and hits since start;
  - each machine's local cache is not visible to the Master, and the page says so.

Source: in-memory counters (2.3), planner, shared cache. **v1: yes, since the Master started.** A history of past builds does not exist (each build's report is written by the machine that launches it) and comes later.

### 5.6 Logs

- Job output (stdout and stderr) filtered by machine, job and stream, with a "follow" mode that updates itself.
- **v1: job logs.**
- Master and Worker logs need storing first. They come later; most likely read from the systemd journal, which arrives with the `.deb`.

### 5.7 Settings

Done. Four windows:

- **Master:** name, version, protocol, uptime, data directory, mDNS, the ports it really listens on and the CA fingerprint.
- **Database and backups:** size, schema version, the last 10 copies and the `fusion master backup` command. It warns when the last copy is more than a day old.
- **Security and access:** where the dashboard listens, the host names it accepts, paired and revoked machines, pending requests (with the command to approve them) and machines allowed to launch builds.
- **This page:** language (the Master's, Spanish or English), refresh rate (2, 5 or 10 s, or paused), 24 or 12 hour clock, sounds (all, alerts only or off) and a button to unfold every window. Stored in the browser (`localStorage`).

**View only:** nothing on this screen changes the cluster. Changes (pairing, approving, budgets) come with remote access (B1), with CSRF protection and confirmation.

## 6. API

All `GET`, all JSON. Missing data is `null` (the page says "no data"), never `0`.

| Route | Content |
|---|---|
| `/api/v1/overview` | Cluster figures, machines with state and the three resource layers, activity in flight, latest events |
| `/api/v1/nodes` | Machine list |
| `/api/v1/nodes/{id}` | One machine’s 2 h chart (the rest of its sheet comes from `/api/v1/overview`) |
| `/api/v1/history` | The last 2 h of each machine, one value per sample (`null` where it sent nothing): cores, memory, Fusion's use, budget, temperature and load |
| `/api/v1/jobs?state=&type=&node=&limit=` | Jobs (running, queued, history) |
| `/api/v1/jobs/{id}` | Detail and attempts |
| `/api/v1/jobs/{id}/logs?after=` | Incremental logs |
| `/api/v1/stats?minutes=60` | E2 metrics (what `fusion job stats` prints) |
| `/api/v1/builds` | Per-machine counters, units in flight, speeds and calibrations |
| `/api/v1/cache` | Shared cache |
| `/api/v1/settings` | Settings data |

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
- **`GET` only** in v1: there is nothing to change, so there is no CSRF to protect against. When actions come, they will use `POST` and a separate token.
- **No secrets in the API:** no keys, no certificates, no pairing requests with their CSR.

## 8. Mobile

- Below 60rem (960 px) wide: the sidebar becomes a **top bar** with every section, scrolling sideways.
- Cards go to one column and tables to stacked rows (label and value).
- The topology stays but without long names (shown on tap); the build flow becomes a list per Worker with bars.
- Everything is finger-sized (at least 44 px) and keyboard-usable (visible focus, AA contrast).

## 9. Scope

**First version (read-only, real data):**
- `hyper` server in the Master, off by default, local, with the headers and the `Host` check;
- the seven sections, with GPU, Disk and system logs as "no data";
- 2 h in-memory history and in-memory unit counters;
- English and Spanish;
- mobile;
- tests:
  - the API returns `null` and not `0` when there is no data;
  - a request with another `Host` is refused;
  - no route changes anything.

**Later, in likely order:**
1. Remote access with a token and the VPN guide (B1).
2. Actions: pause, drain, cancel, retry (the same functions as the CLI).
3. Master and Worker logs (systemd journal, after the `.deb`).
4. GPU, disk, battery and IdleHint in the telemetry (Fusion Pulso part 3, Phase 8 for GPU).
5. Stored build history (each build sends its report to the Master).
6. Longer history stored on disk, if needed.
7. Light theme and Server-Sent Events.

## 10. Work plan

1. Review this document.
2. Server and API with tests.
3. Overview and Nodes.
4. Jobs, Resources, Builds & Cache, Logs, Settings.
5. Try it with the ASUS and the X280 really connected, on desktop and on a phone.
