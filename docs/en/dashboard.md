# Fusion dashboard

*Español: [../dashboard.md](../dashboard.md)*

## 1. What it is

The dashboard is Fusion's visual window: how the cluster is doing, what each machine gives, how jobs and builds are shared and what performance the whole gets.

- It is a local web page served by the Master itself, with the same data the CLI uses.
- It has no database of its own, does not repeat the Master's logic and decides nothing.
- **It shows and, from "Manage machines", manages:** change a machine's budget, run the benchmarks, pair, drain, revoke, queue jobs… Each action calls the same function as the CLI.
- **Real data only.** What Fusion does not measure shows as "no data", never as zero or made-up values.

Turn it on with `fusion master start --dashboard` (or `fusion master install --dashboard`) and open it at `http://127.0.0.1:50055` or with the **Fusion** app (section 9).

## 2. Architecture

```
Browser ──HTTP──▶ Master (fusion master start --dashboard)
                   ├─ GET /            page (HTML, CSS and JS inside the binary)
                   └─ /api/v1/...      JSON read from:
                        ├─ the Master's database (nodes, jobs, logs)
                        ├─ in-memory state (heartbeats, units in flight, speeds)
                        └─ a short in-memory history (2 h per machine)
```

- `hyper` server (already brought in by `tonic`), no framework. The code is in `crates/fusion-master/src/dashboard.rs` and the page in `crates/fusion-master/src/dashboard/` (`index.html`, `app.css`, `app.js`), built into the binary with `include_str!`. No npm and no build step.
- The page asks every 2 s for what is on screen. If the tab is hidden, it stops asking.
- **Data in the Master's memory** (lost when it restarts, and the page says so): the CPU, memory, temperature and load history of each machine (2 h, one point every 30 s) and the per-machine compilation unit counters.
- **Not measured:** GPU, disk, battery or whether the owner is using the machine. Those parts say "Fusion does not measure this yet".

## 3. Style

A clean retro style, like 90s workstation consoles, ordered like a modern interface:

- Each block is a **window** with a raised border, a title bar and a button to fold it (the browser remembers which are folded). No fake close buttons.
- **VT323** pixel font (OFL licence, `vt323-OFL.txt`) inside the binary; if it does not load, the system monospace.
- **Sounds** made in the browser (Web Audio): click, job done or failed, machine connecting or leaving, Master not answering. In Settings: all, alerts only or off.
- No CRT effects. Soft animations, only with real data; `prefers-reduced-motion` is respected.

| Role | Colour | Use |
|---|---|---|
| Background | `#0B1220` | Page and windows |
| Surface | `#131F32` | Sidebar, title bars |
| Primary | `#2563EB` | Active navigation, **Fusion budget** |
| Accent | `#22D3EE` | Connections, activity, **real usage** |
| Good | `#34D399` | Connected, done, links with traffic |
| Warning | `#FBBF24` | Paused, drained, retrying |
| Error | `#F87171` | Disconnected, failed |
| Muted | `#94A3B8` | Secondary text, **no data** (hatched) |
| Text | `#E2E8F0` | Main text |

**Resource bars, the same across the page:** the grey track is the whole machine; the fill is what the machine uses (bright what Fusion uses, dim the owner's programs); the **white mark** is Fusion's budget. "Machine usage" includes the owner's programs, so it can exceed the budget. A Worker without cgroups does not send what Fusion uses: the bar stays one colour and says "no data".

**Changing the budget:** if the Worker was started with `--allow-master-budget`, its white mark can be dragged (or moved with the arrow keys). On release, the Worker saves it like `fusion worker budget` and applies it within a second; never above the machine, below 0.01 CPU and 64 MiB, or below what its jobs already use. Without that permission, the mark explains why it does not move.

**Language:** English or Spanish, per the Master's `fusion language`, with a selector in Settings.

## 4. Sections

A sidebar with the Master's name and status, and nine sections. Each view has its own address (`#/nodes/<id>`, `#/jobs/<id>`), so links and the Back button work.

### 4.1 Overview

1. **Six figures:** machines connected / paired; CPU and memory (in use / total, with the budget as a mark); running jobs; queued; compilation units in flight. Those without a bar carry a 2 h sparkline.
2. **Topology:** the Master in the centre and the Workers around it. Links light up with real traffic; grey when idle, dashed when the machine is disconnected, amber when paused. Hovering shows details; clicking opens its page. Machines can be dragged and sorted.
3. **Recent activity:** finished jobs, Workers connecting or pausing, failed units.
4. **Resource split:** one row per machine with CPU and memory.
5. **Cluster performance:** CPU and memory of the whole cluster in the last 15 min.
6. **Builds and cache:** shared cache hits and units per Worker, since the Master started.

### 4.2 Machines

- **List:** one card per machine (revoked ones too) with status, last heartbeat, CPU, memory, temperature, whether it compiles units and its bars.
- **Machine page:** hardware (also the instruction level, from `x86-64-v1` to `x86-64-v4`, and each graphics card with its maker, model, driver and, on AMD, its memory; with the words «Fusion does not use it yet»), work and budget, units compiled and average time per unit, network (latency, interfaces, speeds) and a 2 h CPU and memory chart.

### 4.3 Resources

A 15 min, 1 h or 2 h window. CPU and memory charts (one line per machine: solid the whole machine, dotted what Fusion uses, dashed the budget), temperature and load. A machine that sent nothing leaves a gap, never a zero. GPU and Disk: "Fusion does not measure this yet".

**What each job type uses:** the cores and memory that the jobs of the last 30 days really used, and advice. A job sent without `--memory` holds a whole machine however little it uses; when a type leaves more than half of the CPU free, the panel proposes `--cpus` and `--memory` and how many would fit at once. It is only advice: Fusion changes nothing by itself, except for jobs sent with `--cpus auto --memory auto` or, from the command line, without one of them ([scheduler](scheduler.md#automatic-limits)). Jobs under 0.2 s and those on machines without limits are not measured.

### 4.4 Jobs

- **Running:** type, machine, priority, time against the maximum, applied CPU and memory, and whether it is frozen.
- **Queue:** in the real order they leave, with how long each has waited and why.
- **Who ran what:** one lane per machine with its jobs over time (30 min).
- **Last 30 minutes:** what `fusion job stats` gives.
- **History:** the last 100, with filters.
- **Job page:** what `fusion job show` gives and the last 64 KB of its output (stderr in yellow, system messages in cyan).

### 4.5 Builds and cache

Since the Master started: which machines sent units and which Worker or the shared cache answered them (bands thicker with more units); per Worker, compiled, errors, failed, average time, in flight and its calibration; and the shared cache (entries, size, answers). The Master does not see each machine's local cache.

**Work already done:** per `cacheable` job type, the results kept, the jobs delivered without running them again, the time that saved (the average of the runs that gave that result) and how many of the last guesses computed ahead were used. It warns when two runs do not match, or when guessing has stopped because little of it was used.

### 4.6 Benchmarks

- **Run the benchmark:** sends each connected, free Worker a `benchmark` job (about 20 s, within Fusion's budget): integer and floating point on one thread and on all, memory copy and latency, SHA-256, zstd compression and disk writes.
- **Each machine now:** waiting and why, running with its progress, done or failed.
- **Compare the machines:** each one's last result. Warns when debug and release binaries are mixed.
- **All benchmarks:** the last 100, kept like any job.

Every Worker has the benchmark, unless its `job-types.json` defines a `benchmark` type itself.

### 4.7 Logs

The latest output of all jobs (up to 64 KiB; at most 2 KiB per job), grouped by job, with filters by machine, job and stream, and "Follow the end". The Master's and Workers' own logs are not shown: they are in `journalctl --user -u fusion-master` / `fusion-worker`.

### 4.8 Settings

- **Master:** name, version, protocol, uptime, data folder, mDNS, ports and CA fingerprint.
- **Database and backups:** size, schema version and latest backups. Warns if the latest is more than a day old.
- **Security and access:** where the dashboard listens, paired and revoked machines, pending requests and machines allowed to start builds.
- **This page:** language, refresh rate, 24 or 12 h clock, sounds, and where to open the app (section 9). Saved in the browser.

This screen only shows: changes are in "Manage machines".

### 4.9 Manage machines

Six tabs (`#/admin/<tab>`) and a line at the top with the result of the last action.

- **Machines:** one row per machine with nickname and note, status, version against the Master's and what it can do (compile, freeze jobs, change its budget, benchmark, start builds). If a machine returned a wrong object while compiling, its status says so and a button to let it compile again appears. Actions: drain or let work, allow or remove builds, benchmark it, nickname and note, revoke. At the top: drain all, let all work and back up the database.
- **Pair:** make a code (1 to 60 min, with "I approve it afterwards" if wanted), with the commands for the new machine ready to copy; pending requests with Approve and Reject; recent codes; and **Masters on the network** (like `fusion worker discover`).
- **Jobs:** queue a job with the same as `fusion job submit`, and the running, queued and recent jobs with Cancel and Retry. The "Fusion sets the limits" box is `--cpus auto --memory auto` and comes ticked, as on the command line without limits (from 0.1.9 on); it also works with a machine chosen by hand. Unticked, the limits are typed or the job gets the whole Worker.
- **Compilation and cache:** shared and local cache with Empty it; compiler packages with Remove and Pack it (`fusion toolchain pack`); which machines can start builds.
- **Backups:** make a backup now and see them all. Restoring is not done from the page (the Master must be stopped): it shows the exact `fusion master restore` command.
- **Log:** what was done from the page (the last 60 actions; 500 are kept). The CLI does not write here.

**Revoke and forget** ask you to type the machine's real name and back up the database first (box ticked by default). Revoking cannot be undone; forgetting deletes its jobs and their output, but its identity stays refused.

**Nickname and note:** the nickname (up to 64 characters) replaces the name across the page; the note (up to 500) is only shown here. They are kept on the Master (table `node_notes`) and not sent to the Worker.

### 4.10 Applications

Two tabs (`#/apps/library` and `#/apps/detected`).

**Library.** At the top, what Fusion already knows how to share out among real machines (Blender, Ray, MPI, C and C++, FFmpeg and zstd), with what each needs and its limits: this is information, it does not say whether you have them. Below, what was checked on your machines. Your data sheets show here only if you have any.

**Accelerate with Fusion on this machine.** A checkbox on the Blender and the C and C++ cards. It is for the machine the Master runs on, and unticking it undoes it.

- **Blender:** adds **Render Animation with Fusion** to its Render menu. F12 stays as it is.
- **VS Code:** new terminals compile C and C++ with Fusion; you go on typing `make`. It adds one line to its settings and, once removed, the file is byte for byte as it was.
- **Limits:** GCC only. Flatpak's or Snap's Blender does not work. `XDG_CONFIG_HOME` is not looked at. If this machine is much faster than the others, the first build takes longer (they are sent the compiler) and the next ones about the same; what shows is compiling again what was already compiled.

**Detected.** Every application of the machines whose owner shares them: those of its menu, the games installed with Steam and Lutris, and the terminal programs with a menu entry. They can be searched and filtered by machine and by kind. The same application on several machines is one row. Heroic's games and programs without a menu entry do not show.

| Column | What it says |
|---|---|
| **What Fusion does** | Whether it shares it out among machines or only helps it on its own, and what is switched on |
| **Machines** | Where it is installed, which ones help with it already and which could |
| **Try and choose** | The two buttons |

**Try it.** If its owner chose **See and use them** (section 5), Fusion opens it; terminal ones, and those of a machine that only lets **See their names** if they are ticked to have the machine free, are opened by whoever is there. It watches it from outside, as a system monitor does, for 10 minutes at most or until **Enough, show me the diagnosis** is pressed. Better not in online matches: an anti-cheat may not like it. It looks every 100 ms, or slower so as not to spend more than 1 % of a core, so very short programs can be missed. The graphics card's time only shows if its driver tells it (Intel and AMD do; NVIDIA and nouveau do not).

**Choose.** What can be used for that application on that machine. Everything can be ticked and applies at once; beside it, **Recommended**, **Not recommended** or **Try it to know**, and why. Unticking it leaves everything as it was. It comes in three groups, always in this order: **Among your machines** (only if the application can be shared out: Blender and VS Code), **On this machine** (while it is open) and **For all your jobs** (goes for all of Fusion, shown in every one). In Blender, **Keep the frames already made** says how many machines that render keep them; it is not ticked here but in each machine's panel («Help with Blender»). **Render frames ahead**, after two renders of a scene that follow each other, renders the next stretch. In the last group: **Automatic limits** (off, a job without limits of its own takes a whole machine), **Keep the results of your jobs** (off, everything is computed again and nothing ahead) and **Go ahead in your jobs** (every type that keeps results, not only those that ask for it). The last three and «Render frames ahead» are kept in the Master's database.

| | What it does | When it is noticed |
|---|---|---|
| **Go first, at full speed (FCM)** | The other programs give way to it on the processor and, if the machine is plugged in, its power setting goes to maximum performance while it is open | The machine was not at full speed, or other programs are working |
| **Load ahead (Predictive Compute)** | Learns which files it reads and has them in memory before it is opened | The machine stands still for 2 s or more waiting for the disk. Hardly ever on an SSD |
| **Keep the drawing already prepared (FCC)** | Mesa's shader cache, and NVIDIA's, goes from 1 to 10 GB. It is for the whole machine, from the next session | It is nearly full |
| **Leave the machine free for it** | While it is open, that machine takes no new jobs | It is a game or uses quite a few cores |
| **Blender, VS Code** | The checkboxes of the library, and compiling ahead ([distributed-compilation.md](distributed-compilation.md), section 3.6) | Some machine helps, or C or C++ is compiled |

A game cannot be shared out among machines: each frame depends on the one before. Measured on 2026-12-25 by switching the checkbox on and off, with SuperTuxKart 1.5 (racing) and Xonotic 0.8.6 (shooter); each case twice on the IdeaPad and once on the T410:

| Machine | Game | Situation | Without | With «Go first» |
|---|---|---|---|---|
| IdeaPad | SuperTuxKart | Power saver | 64–65 FPS | 168–169 FPS |
| IdeaPad | SuperTuxKart, high graphics | Power saver | 48–49 FPS | 77 FPS |
| IdeaPad | Xonotic | Power saver | 170–171 FPS | 410–411 FPS |
| IdeaPad | SuperTuxKart | Balanced | 148 FPS | 166–168 FPS |
| IdeaPad | Xonotic | Balanced | 384 FPS | 410–412 FPS |
| IdeaPad | SuperTuxKart | Balanced and another program on every core | 118 FPS; worst 1 %, 73 | 119–122 FPS; worst 1 %, 80–83 |
| IdeaPad | Xonotic | Balanced and another program on every core | 293–305 FPS | 302–303 FPS: not noticed |
| T410 | SuperTuxKart | Another program on every core | 25 FPS and 187 stutters | 33 FPS and 13 stutters |
| T410 | Xonotic | Another program on every core | 63 FPS | 69 FPS |
| T410 | Both | Nothing else running | 35 and 68 FPS | The same: the graphics card sets the pace |
| ASUS (01-01-2027, 0.1.9) | SCP: Secret Laboratory (Steam, RTX 5050) | Balanced, match with other players | 69 FPS; worst 1 %, 18; 19 stutters over 100 ms | 62 FPS; worst 1 %, 12; 34 stutters: **inconclusive**, one match each (MangoHud, 60 s) |

A stutter is a frame that takes over 50 ms; those counts are of a 38 s race. At full speed the machine gets hotter: the IdeaPad goes from 41–56 to 61–68 °C. The T410, with every core busy, reached 100 °C with and without Fusion. On the ASUS (Pop!_OS, system76-power) the tick does put the processor in performance when the game opens and back to balanced when it closes (when it opened it went back to balanced for 4 s, because Steam's first launcher ends before the game begins: since then full speed is kept 15 s after the game is gone, not yet tested on the ASUS); there the game was not limited by the graphics card (42–46 % load), and one match each way showed no gain: the FPS of a match with other players change more than the difference.

With the drawing already prepared and without it, the FPS are the same on the IdeaPad (SuperTuxKart, 164–168; Xonotic, 409–412): keeping more can only help when the cache is nearly full, and that has not been measured. Loading ahead did not make a Steam game open sooner on the T410's SSD (13.5 and 14.1 s without; 13.5 and 15.3 s with it). The power setting is asked through the standard interface `net.hadess.PowerProfiles`: tested with power-profiles-daemon; not tested with Pop!_OS's `system76-power`. Where there is none (the T410), only the processor is given way.

Trying it again with something on shows a table with before and now; it only counts if the same was done both times. Fusion cannot see from outside whether an application works badly: if something looks odd, switch it off.

## 5. Worker panel

Each Worker serves its own small panel, for its machine only, on by default at `127.0.0.1:50056`:

```bash
fusion worker join … --dashboard=127.0.0.1:8080   # another address (goes after =)
fusion worker join … --no-dashboard               # off
```

Its windows, in the same style:

- **Status:** name, ID, which Master it is connected to and since when, whether it is paused and the version. **Pause** and **Resume** buttons (like `fusion worker pause|resume`).
- **Budget for jobs:** the current one, its options', what was set and the machine's size. Changed here (like `fusion worker budget`). Says whether the Master can also change it.
- **Its latest jobs:** the last 20 since it started, with the end of their output. Lost when the Worker restarts.
- **Job types:** what this machine can do, as `fusion worker types` reports it: each type with "ready" or "WON'T WORK" and why. For every sheet in its `types.d` folder, **Authorise…** asks for the program's path, the longest a job may take, the folders it may read and whether it sees nothing else of the system; it shows the whole command and the fingerprint before installing it, as the terminal does. **Remove** takes the sheet and its authorisation away. The Worker has to be restarted to offer what is new. The panel uploads no files: a sheet is put in `types.d` from the machine itself.
- **Local compilation cache:** where it is, how much it holds, and Empty it.
- **What this machine helps with:** two checkboxes, **Help with Blender** and **Help compiling** (C and C++). When one is ticked, Fusion first checks that it can work here (the program and the sandbox); if not, it says why and does not tick it. The Worker ends what it is doing, taking no new jobs, and starts again by itself to apply it. Unticking undoes it. Only the owner ticks it, on their machine: the Master sees who helps but cannot switch it on. What is already in `job-types.json` or in the start options wins, and is taken away there; if Blender is ticked and `job-types.json` has its own `blender-render`, the Worker says so when it starts and in `fusion worker types` (from 01-01-2027), since then the checkbox keeps no results. Flatpak's and Snap's Blender do not work: they cannot run in the sandbox. If Blender is a folder of its own, like blender.org's, the checkbox also keeps its results: a frame already made from the same scene comes from the cache at once. For that, Blender runs in a box that sees only its folder, and the Worker takes a few seconds longer to start, since it takes that folder's fingerprint.
- **Applications:** what the Master may do with them: **Off: see nothing** (to begin with), **See their names** or **See and use them**. With the last one, whoever runs the Master can open one of the list, watch it and choose what is ticked here; they cannot start anything else nor see windows or files. Below, the same four things of section 4.10 are chosen for each application, and **On** says which are really in place. To go first, Fusion moves the application and what it opened to a systemd group of its own if it has none (Steam's games, what a terminal starts) and gives it ten times the processor share (`CPUWeight`). It all ends when it closes, when unticked or when the Worker stops. If the Worker is killed outright, the power setting comes back by itself and the processor share lasts until the application closes.
- **How it was started:** the command (without the pairing code), the data folder and whether it accepts compilation units.

At the bottom of both panels' sidebars, the **Panel** selector switches between the Master's and the Worker's when both run on this machine.

## 6. API

Returns JSON. A value that does not exist is `null`, never `0`.

| Route | Content |
|---|---|
| `GET /api/v1/overview` | Overall figures, machines with status and resources, activity in flight, latest events |
| `GET /api/v1/nodes/{id}` | 2 h chart of a machine |
| `GET /api/v1/history` | The last 2 h of each machine |
| `GET /api/v1/jobs` | Jobs (running, queue, last 100) and last half hour's metrics |
| `GET /api/v1/jobs/{id}` | Detail and attempts |
| `GET /api/v1/logs` | The latest output of all jobs |
| `GET /api/v1/settings` | Settings data |
| `GET /api/v1/benchmarks` | Benchmarks and which machines have them |
| `POST /api/v1/benchmarks` | Runs the benchmark on the free Workers |
| `GET /api/v1/admin` | Manage machines data |
| `GET /api/v1/admin/caches` | What the shared and local caches hold |
| `POST /api/v1/admin/{action}` | `code`, `code-cancel`, `approve`, `reject`, `drain`, `build`, `compile-in`, `drain-all`, `revoke`, `forget`, `note`, `backup`, `benchmark`, `job-submit`, `job-cancel`, `job-retry`, `cache-clear`, `toolchain-pack`, `toolchain-remove`, `discover`, `app-check`, `app-check-stop`, `app-check-enough`, `app-look`, `app-use`, `accelerate`, `app-render`, `app-render-stop`, `app-sheet`, `app-sheet-stop` |
| `POST /api/v1/nodes/{id}/budget` | New budget for a Worker that allows it |
| `GET /api/v1/apps` | Application library, detected applications and data sheets |
| `GET /api/v1/apps/check` | The check of an application under way, or the last one: each machine, how it goes and whether the frames match |
| `GET /api/v1/apps/check/{job id}` | The frame (PNG) that machine drew |
| `GET /api/v1/apps/render` | The animation launched from the page, under way or the last one: frames done, what each machine does and where they are saved |
| `GET /api/v1/apps/render/{SHA-256}` | A machine's last frame, only those the page shows |
| `GET /api/v1/apps/scenes` | The `.blend` files of the home folder (no hidden folders), to choose one |
| `GET /api/v1/apps/sheet-run` | The sheet launched from the page, under way or the last one: pieces done, which machine did each and where it is saved |
| `GET /api/v1/apps/sheet/{SHA-256}` | The file of a kept sheet, for an owner to authorise it on their machine |
| `GET /api/v1/usage` | CPU and memory used per job type (30 days) and the limits advised |
| `GET /api/v1/reuse` | Results reused and guesses computed ahead, per job type |
| `GET /api/v1/panels` | Whether this machine's Worker panel is running |

The Worker panel serves `GET /api/v1/worker`, `GET /api/v1/worker/cache`, `GET /api/v1/worker/types`, `GET /api/v1/panels` and `POST /api/v1/worker/{action}` (`pause`, `resume`, `budget`, `budget-reset`, `cache-clear`, `type-look`, `type-allow`, `type-remove`, `help`, `unhelp`, `apps-off`, `apps-see`, `apps-use`, and `room`, `prefer`, `ahead`, `shaders` with their opposites `unroom`, `unprefer`, `unahead`, `unshaders`).

## 7. Security

- **Off by default** on the Master; with `--dashboard`, at `127.0.0.1:50055`. The Worker panel only listens on `127.0.0.1` or `[::1]`.
- **Local only.** There is no access from another machine yet (it will come with a token and a VPN guide; never open to the internet).
- **Against *DNS rebinding*:** any request whose `Host` is not the address it listens on is refused.
- **Headers:** `Content-Security-Policy: default-src 'self'`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, `Cache-Control: no-store` on the API.
- **`POST`** only on the action routes, with a small body (16 KiB on the Master, 4 KiB on the Worker). Against CSRF: only `Content-Type: application/json`, and `Origin` / `Sec-Fetch-Site` must be this same page.
- **No secrets in the API:** no keys, no certificates. The exception is the active pairing code, shown on purpose (it lasts minutes and is used once).
- **Careful on a machine with several users:** without a token, any user of the machine can open `127.0.0.1:50055` and make codes, approve, drain or revoke, or pause the Worker from its panel. They can also see the names of your `.blend` files, send one to be rendered, and run a kept sheet on any file of yours and save its result in your folders; switch on or off what speeds Blender and VS Code up, which is written in their settings; and open applications on the machines whose owner chose **See and use them**. On a shared machine, do not turn on `--dashboard`.

## 8. Mobile

Below 960 px wide, the sidebar moves to the top, cards go to one column and tables to stacked rows. Everything can be tapped with a finger (44 px minimum) and used with a keyboard (visible focus, AA contrast). Tried on 2026-12-31 on an Android phone with Chrome (392 px wide, upright and turned), including dragging the budget. An iPhone is still to be tried. The page only listens on its own machine: that trial used a temporary door that is not part of Fusion.

## 9. Desktop app (`fusion-app`)

`fusion-app` ([apps/fusion-app](../../apps/fusion-app)) opens a "Fusion" window with this same page inside (WebKitGTK, with `wry` and `tao`). It is installed with the package, with its icon and menu entry.

- On opening it asks where to show the panel: in the window (about 500 MB of memory, because of WebKit) or in the usual browser (one more tab). The choice can be saved (`~/.config/fusion/open-in`) and is changed in Settings.
- It looks for this machine's Master dashboard (`127.0.0.1:50055`) and, if there is none, the Worker panel (`127.0.0.1:50056`). `fusion-app URL` opens another address. If neither answers, it says how to turn one on and keeps looking.
- While it waits, it lists the Masters it sees on the local network (mDNS). With the code from `fusion master pair` and the **Join** button, it joins this machine as a Worker (`fusion worker join --code`) and installs it as a service (`fusion worker install`), without a terminal. Done on 22-12-2026; still to be tested on a clean machine.
- To build it separately: `cd apps/fusion-app && cargo build --release` (needs `libwebkit2gtk-4.1-dev`). `fusion` and Workers without a desktop do not need it.

## 10. Pending

1. Remote access with a token and a VPN guide.
2. The Master's and Workers' logs on the page (from the systemd journal).
3. GPU, disk, battery and owner activity in the telemetry (GPU in Phase 8).
4. Saved build history and the scheduler's learned speed.
5. Asking only for new job output, instead of all of it each time.
6. Light theme.
