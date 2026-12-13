# Alpha 1: collaborative computing with external applications

*Español: [../colaborativo.md](../colaborativo.md)*

**Status (11-12-2026): 1a done.** Steps 1 to 4 of section 8 are done, with automated tests covering the cases of 5.1, and 5.2 passed on the ASUS and the T410 with real Blender (results in section 5.2: across very different machines it is no longer slower than the fastest alone, and across two similar ones, the T410 and the X280, it was 1.68 times faster). It starts once 4c is closed (see the ROADMAP, in Spanish). Part 1a can be started early in the Docker lab, but no part counts as done until it is tested on the real machines.

## 1. What it is

So far Fusion distributes two things: jobs someone sends with `fusion job submit`, and the compilation units of `fusion build`. Alpha 1 teaches it to distribute **the work of applications that are not Fusion's**: first Blender, then Ray and finally MPI.

The rule is that Fusion does not rewrite those applications. It starts them, gives them the files they need, collects what they produce, and does all of it with the infrastructure it already has: identity, mTLS, scheduler, limits and pause.

### What it is not

- **It does not speed up any program.** A game, the browser or Word cannot be split across machines without changing them, and the network is far too slow to do it underneath. Fusion only distributes what the application already knows how to do in pieces: frames, Ray tasks or MPI processes.
- **It is not a universal runtime**, nor another Ray, Legion or HPX. If an application needs one of those, Fusion starts it; it does not replace it.
- **It does not migrate other processes.** Fusion never moves or touches a program it did not start.

Origin: a debate on 09-12-2026 about whether Fusion could speed up any application. The conclusion was: not transparently, but yes through integrations, and the first proof has to be a real Blender project on real hardware.

## 2. What already exists and is reused

| Piece | Where it is today | What it does in Alpha 1 |
|---|---|---|
| Pairing, identity and mTLS | `fusion-network`, Phases 1 and 3.5 | All communication, files included |
| Job types the owner allows | `fusion-worker/src/job_types.rs` | Each adapter is a type the owner turns on in their Worker; without it, their machine takes no part |
| Declared version of a type (D2) | `job_types.rs` | Knowing which Blender version each Worker has |
| Scheduler, requirements, priority, retries | `fusion-master/src/assign.rs`, Phase 5 | Distributing a batch's pieces and retrying those that fail |
| cgroups, budget, pause, freeze | `fusion-resources`, Phases 3 and 5c | As for any job |
| bubblewrap sandbox without network | `fusion-worker/src/compile.rs`, 4b | Running Blender without network, seeing only its files |
| Compressed transfer with sha256 and a content-addressed cache | Compilation units (4b, 4g), shared cache | Basis of the artifact store |
| Heartbeat with telemetry | `fusion-discovery`, Phase 2 | Announcing what each Worker can render |

## 3. Architecture in three layers

### 3.1 Common layer: artifacts

An **artifact** is a file that goes into a job or comes out of it. It is built once and every integration uses it; no adapter carries its own way of moving files.

- **Content-addressed store on the Master.** Each file is stored once, named by its sha256 and compressed with zstd, like the shared cache and the compiler packages.
- **Manifest.** Each job carries the list of its input files: relative path, sha256, size and permissions. For Blender it includes the `.blend`'s dependencies (see 4.2).
- **Worker cache.** The Worker asks only for the files it lacks. A file already received for another piece of the same batch does not travel again.
- **Transfer in chunks.** A large file travels in chunks, each with its own sha256; after a cut only the missing chunk is sent again. The whole file is checked at the end.
- **Isolated folder.** Each job gets its files in its own folder, deleted when it ends, as today.
- **Safe paths.** Only relative paths: no `..`, no absolute paths and no symbolic links leading out of the folder. Checked on the Master when it receives the manifest, and again on the Worker when it places the files.
- **Results.** The job type declares which files are its result (for example `out/*.png`). At the end, the Worker uploads them to the store and the job keeps its output manifest.
- **Limits.** Maximum size per job, per file, and of each Worker's cache. A job over them is refused before anything moves.
- **Cleanup.** What no job has used for a while is deleted from the store and the caches.

**Integrity is not harmlessness.** The sha256 ensures the file arrived as it left. It says nothing about whether it is safe to open: that is the sandbox's job (4.3).

### 3.2 Lifecycle layer

All four forms use the same scheduler and the same queue:

| Form | What it is | Part |
|---|---|---|
| **Job** | Starts and ends on one Worker | Exists |
| **Batch** | A big job split into normal jobs (frames 1–5, 6–10…). The Master keeps count and gathers the results | 1a |
| **Service** | A process that stays on until stopped. Stopped by the owner's pause and by draining the machine | 1b |
| **Group** | N machines reserved at once; all start or none does | 1c |

A batch is not a new scheduler: each piece is a normal job with its retries. If a Worker goes down, its pieces are retried on another. The batch ends when all pieces are in, and it refuses a repeated result for a piece that already arrived.

### 3.3 Adapter layer

What is specific to each application, and nothing more:

- **Blender (1a):** a `blender-render` job type and a command that creates the batch.
- **Ray (1b):** a "head" service and "worker" services that join it.
- **MPI (1c):** a group with each process's list of peers.

## 4. Part 1a: artifacts, batches and Blender

### 4.1 How it is used

```bash
fusion render scene.blend --frames 1-100 --per 5
```

`fusion render` gathers the `.blend` and its dependencies, uploads them to the store, and creates a batch of 20 jobs of 5 frames each. At the end, the frames are in a folder on the machine that started the render. Name and options to be reviewed.

On each Worker, the adapter runs something like:

```bash
blender --background --disable-autoexec scene.blend -o //out/frame_#### -F PNG -s 1 -e 5 -a
```

### 4.2 The `.blend`'s dependencies

A `.blend` does not always carry everything inside. It can depend on external textures, linked libraries (other `.blend` files), fonts, simulation caches and other resources. Sending only the main file would give frames without textures, or a failure, on every Worker.

**Decided (10-12-2026):** 1a accepts only a `.blend` with its resources packed (*File → External Data → Pack Resources*).

- Packing does not take everything: images, fonts and sounds yes, but not simulation caches, and linked libraries depending on the version. So **the Blender of the machine that starts the render** (where the file is the user's own and trusted) lists whatever is left outside: unpacked images, linked libraries, caches and other external resources.
- If anything is left outside, **the render does not start** and says what it is. Nothing is ever half-rendered without a warning (a missing texture is not an error in Blender: it comes out pink).
- Scenes with sequential evaluation are left out of the first test.
- Listing and sending loose dependencies, later.

### 4.3 Security

A `.blend` can carry Python scripts. Rendering someone else's `.blend` means running their code unless something prevents it. So the adapter combines:

- `--disable-autoexec` always. Blender's documentation says it is the default, but it is passed anyway and cannot be removed.
- **It is not enough on its own.** Blender documents other ways scripts run (for example, some uses of Freestyle). Policy for 1a: scenes that need scripts are not supported.
- bubblewrap **without network**, without seeing the owner's personal folders: only the input files **read-only**, a separate output folder, its own temporary folder and Blender's files read-only.
- The Worker's CPU, memory and process limits (cgroups).
- Blender as an unprivileged user, like any job.
- The Worker's owner decides whether their machine renders: the `blender-render` type exists only if they turn it on and say which Blender to use.

### 4.4 Compatibility, before assigning

The adapter checks before sending a piece, not after 50 frames fail:

- **Blender version.** The Worker announces it as its job type's version (D2), and a batch requires the same one on all its Workers.
- **Render engine** (Cycles, EEVEE) and **device**: CPU only in 1a.
- **Architecture and minimum memory:** with the requirements that already exist.
- **Dependencies:** all of them are in the manifest (4.2).

A Worker that does not qualify gets no pieces, and `fusion job show` says why, as it does today with requirements.

### 4.5 What is compared

Two different things that must not be mixed up:

- **Integrity of transferred files:** exact sha256, always.
- **Reproducibility of the render:** an image is not required to be byte-identical across different processors. There can be small numerical differences between CPUs, more with a GPU or with denoising. The Blender project itself has a report of differences between two Cycles renders on the same machine.

For the first test: a simple scene, CPU on every machine, the same Blender version, the same settings and a fixed seed.

## 5. Test plan for 1a

### 5.1 Docker lab

It covers the logic. It does not replace bubblewrap, real cgroups or performance on different machines.

| Case | What must happen |
|---|---|
| Worker disconnected during a transfer | The transfer resumes from the missing chunk on reconnecting, or the job goes to another Worker |
| Worker stopped in the middle of a render | Its frames are retried on another; the batch ends complete |
| Corrupt file or wrong hash | Refused; never rendered with |
| Cache reused | The batch's second piece does not ask for the `.blend` again |
| Repeated result | A piece arriving twice does not duplicate frames |
| Retries | No frame already received is lost when retrying another |
| Storage limits | A batch that does not fit is refused before anything moves |
| Malicious paths in the manifest | `../`, absolute paths and links leading out: refused on the Master and on the Worker |
| Missing dependency | The render does not start and says which one is missing |
| Worker without Blender or with another version | Gets no pieces, and says why |

Each case with an automated test that fails without the piece covering it, as in earlier phases.

### 5.2 On the machines (ASUS, T410 and X280)

| Test | Criterion |
|---|---|
| Local frame versus distributed, on the same machine | Pixel comparison |
| ASUS versus T410 | Visual comparison and a numerical tolerance, set at review |
| Output files | Format, size, and that they open correctly |
| Interrupted render (stop a Worker or cut its network mid-way) | Its frames end up on another Worker |
| Final result | Every frame present, none repeated |
| Time | Distributed versus a single machine, documented whether good or bad |

**Completion criterion for 1a:** a real Blender project is distributed across at least two physical machines and passes this table.

**Results (11-12-2026).** Blender 4.5.17 LTS on the ASUS and the T410; later also on the X280 (over Wi-Fi). A test scene made for this (`orbita.blend`, 728 KB: a gold monkey with 3 spheres and the camera orbiting it; Cycles on CPU, 64 samples, no denoising, 640×360, frames 1-24). Compared with a test script that uses Blender's own Python and numpy (maximum and mean difference on the 0-255 scale, and PSNR).

| Test | Result |
|---|---|
| Local versus distributed, on the ASUS | The 22 frames the ASUS made through Fusion are identical pixel for pixel to the local render (difference 0). The PNG bytes differ (metadata), the pixels do not |
| ASUS versus T410 | Max 5-7 of 255, mean 0.0001-0.0002, PSNR 83-86 dB (frame 1 made separately on each machine, and the T410's frames 3-4 through Fusion). They cannot be told apart by eye. X280 versus ASUS: max 2 of 255, PSNR 97-98 dB. Tolerance set: PSNR ≥ 60 dB |
| Output files | 8-bit RGBA PNG 640×360, 308-335 KB; Blender opens all 24 |
| Interrupted render | `kill -9` of the T410 Worker mid-piece (its Blender died with it). Piece 3-4 was run again on the ASUS ("2x"), with no frames from the cut piece; the batch ended 12/12 and the 24 frames are identical to the local render |
| Final result | 24 of 24 in all five runs, none repeated or lost |
| Time | See below: **distributing was slower** |

Wall time for the 24 frames:

| How | Time |
|---|---|
| Blender on the ASUS, without Fusion | 47.1 s |
| Fusion, the ASUS alone (`--per 2`) | 56.4 s |
| Fusion, ASUS + T410 (`--per 2`) | 76.5 s (the ASUS did 11 pieces of 4.3 s; the T410, 1 of 74.3 s) |
| Fusion, ASUS + T410 (`--per 1`) | 80.6 s (ASUS 22, T410 2 of 37.1 s) |
| Fusion, ASUS + T410 + X280 (`--per 2`) | 78.4 s (ASUS 10, T410 1 of 74.7 s, X280 1 of 57.0 s) |
| With the T410 cut (`--per 2`) | 176.5 s (the 150 s wait before the piece is run again) |

Why: the T410 and the X280 render a frame of this scene about 12 times slower than the ASUS (T410: 29 s against 2.4 s without Fusion, 37 s inside Fusion; X280: 28.5 s inside Fusion), so their last piece ends long after the ASUS's. Fusion also adds about 0.4 s per frame, 9 s in 24 (starting Blender for each piece, sending and fetching files). With machines this different, distributing only pays if the slow ones get pieces that end in time; running the last piece twice (section 7, point 2) is what would fix it. With two similar machines a gain is expected, but that has not been measured.

**After the improvement (11-12-2026):** the Master no longer gives pieces to a Worker that would end them late, and it copies the slow piece at the end (see the scheduler, step 4b). Same machines and scene:

| How | Before | After |
|---|---|---|
| The ASUS alone through Fusion (`--per 2`) | 56.4 s | 50.5 s |
| ASUS + T410 + X280 (`--per 2`), 3 times | 78.4 s | 51.0 / 50.5 / 50.0 s (a copy on the ASUS ended the T410's and X280's pieces first) |
| ASUS + T410 + X280 (`--per 1`) | 80.6 s (ASUS + T410 only) | 51.5 s (the T410 and the X280 gave 1 frame each) |
| `kill -9` of the T410 Worker mid-piece (`--per 2`) | 176.5 s | 50.0 s (the copy does not wait the 150 s) |

Two more changes: the Master hands out the next piece as soon as one ends, instead of at its next half-second round (about 0.5 s was lost per piece), and `fusion render` checks every 0.5 s whether the batch ended, instead of every 2 s. With that, what Fusion adds fell from 9 s to 3.4 s over 24 frames (Blender alone, 47.1 s).

Every run, 24 of 24 frames, and the ASUS's identical to the local render. Distributing is no longer slower than the ASUS alone through Fusion, but not faster either: with machines 12 times slower, the most the three together could gain is 12 % (about 45 s).

**Piece size (5e.5, 13-12-2026).** Each piece starts Blender and loads the scene again. On the ASUS alone (24 frames, Blender alone 44.2 s): one frame per piece 56 s (+26 %), 4 per piece 48.5 s, 12 per piece 47.0 s, one single piece 46.5 s (+5 %). What remains with one piece is the owner's reserve (the job uses 15 of the 16 threads, about +2.3 %), handing out and collecting (0.8 s) and checking the scene (0.3 s). So `fusion render` without `--per` now makes **two pieces per connected Worker**: ASUS alone 49.6 s against 47.9 s for Blender (**+3.5 %**); with the three machines 51.7-52.2 s against 54.4-54.6 s with `--per 2` in the same run (Blender alone 47.6 s). `fusion render` also checks every 0.2 s whether the batch finished. *Updated in 5e.7 (13-12-2026):* with one Worker it makes **one single piece** (nobody can copy a slow piece, and two cost one more Blender start: +8.6 % against +6.4 %), and a Worker on the Master's machine uses all CPUs by default (see [scheduler](scheduler.md)). On the ASUS alone: Blender 42.3 s, `fusion render` 43.2 s (**+2.0 to +2.4 %**).

**With two similar machines (2026-12-11): distributing does speed it up.** The T410 and the X280 take a similar time (38.0 and 27.8 s per frame inside Fusion). With the ASUS drained and `--per 1`:

| How | Time |
|---|---|
| The X280 alone (the faster of the two), through Fusion | 681.8 s |
| T410 + X280 | 406.5 s (X280 14 frames, T410 10; no copies) |

**1.68 times faster**, 95 % of the most possible with those two machines (385 s, adding what each one does). All 24 frames, none repeated; against the ASUS's local render, PSNR 81 dB or more.

## 6. Parts 1b and 1c, in outline

Designed in detail once 1a is tested on the machines.

- **1b: services, Worker-to-Worker network and Ray.**
  - A service has a different lifecycle from a job: no maximum time, stopped by pause or draining, and the Master knows it is alive through the heartbeat.
  - Ray needs Workers to talk to each other directly. That traffic never goes open on the network: either through B1's VPN or protected with Fusion's certificates.
  - Ray does not need every machine reserved at once: its workers join and leave.
- **1c: groups and MPI.**
  - N machines reserved at once; if not all are available, none starts.
  - The Master gives each process its list of peers.
  - Uses 1b's network.

## 7. Review decisions (10-12-2026)

1. **Dependencies:** a packed `.blend`, checked before starting with the Blender of the machine that starts the render (4.2).
2. **Who splits the batch:** the Master. `fusion render` only says which frames and how many per piece. If the starting machine shuts down, the batch goes on. Distribution is dynamic with no new code: the batch is many small pieces and each Worker that becomes free gets the next one, so a fast one does more pieces than a slow one. Since 11-12-2026 a slow Worker gets no piece it would end late, and the last slow piece is copied to another Worker (the scheduler, step 4b).
3. **Where results end up:** in the Master's store; the starting machine downloads them (`fusion render` waits and fetches them; if it was cut off, they are fetched later). The Worker uploads them to a temporary place, the Master checks their sha256 and they count only once the piece finished well: a frame from a piece that failed or was cut off never counts.
4. **Default limits**, which the owner can change: 2 GiB per file, 4 GiB per job, each Worker's cache the lower of 5 GiB and 10 % of free disk (least recently used is deleted first), and always a minimum of free disk kept for the owner.
5. **1 MiB chunks**, like the compiler packages. Not adapted to the network: the connection already paces itself; revisited if measurements call for it.
6. **Protocol:** files travel over separate calls (like `GetToolchain`), never inside job messages; `JobSubmit` carries only the manifest. A new protocol version. An older Worker keeps working: it does not announce `blender-render` and never receives these jobs.
7. **Tolerance between machines: measured on 11-12-2026 (section 5.2), with the T410 instead of the X280: PSNR 83-86 dB, max 7 of 255; set to PSNR ≥ 60 dB.** Original plan: The same frame with the same scene and settings is rendered on the ASUS (twice) and on the X280, and the maximum difference, the mean and the PSNR are measured with a test script (no new libraries in Fusion). The tolerance comes from those measurements. Blender has to be installed on both machines.

Fusion does not depend on Blender: files, batches, retries and results belong to the common layer (section 3) and Blender is the first adapter.

## 8. Work plan for 1a

1. **Generic artifacts.** *Done on 10-12-2026, tested on the ASUS and the T410 on 11-12-2026 with Blender (section 5.2): test `alfa1a_files` (round trip, cache, resuming a half download, corrupt download, links in `out/`, types without files and dangerous paths).* Content-addressed store on the Master; manifest in `JobSubmit` (protocol 7); download resumable by offset (`GetArtifact`) and result upload (`PutArtifact`); on the Worker, inputs in `in/` read-only and results in `out/`; `fusion job submit --file` and `fusion job fetch`. Tested with any job type, without Blender.
2. **Limits and cleanup.** *Done on 10-12-2026 (not tested on the machines yet): disk reserve for the owner (5 %, at least 1 GiB) on the Master and the Worker; Worker cache with a limit (`--files-cache`) that deletes the least recently used first; every hour the Master's store deletes what no job needs (files of jobs that ended over 7 days ago) and the leftovers of cut uploads.* Before: per-file and per-job limits, the Worker cache (least recently used deleted first) and store cleanup.
3. **Batches.** *Done on 10-12-2026, tested on the ASUS and the T410 on 11-12-2026 with Blender (section 5.2): `job submit --range --per` with `{first}` and `{last}`, `fusion batch show` and `fusion batch fetch`; test `alfa1a_batch` with two Workers.* Before: a big job split into pieces, collected, with no duplicate pieces.
4. **Blender adapter.** *Done on 10-12-2026 (not tested with real Blender yet): `"adapter": "blender"` in `job-types.json` (the Worker builds the command: `--disable-autoexec`, `--factory-startup`, CPU only); bubblewrap without network that hides the home folders, `/run`, `/var` and the Worker's data, with the input read-only; the Worker announces its Blender version and the batch requires it of all of them (`req_type_version`); `fusion render` checks the scene with the local Blender (unpacked resources, libraries, caches, unbaked simulations, Python scripts and drivers, an engine other than Cycles) and waits, collects, or is cancelled with `fusion batch cancel`. Test `alfa1a_render` with a fake Blender that checks the sandbox from inside. The sandbox is not only for Blender: `"sandbox": true` gives it to any job type (test `alfa1a_files` with a plain script).* Before: bubblewrap without network, `--disable-autoexec`, the packing check and `fusion render`.
5. **Tests:** lab (5.1) and machines (5.2). *10-12-2026: the cases of 5.1 have automated tests with local processes (not Docker): a download cut and resumed, a Worker that dies mid-batch and comes back (`alfa1a_batch`), a corrupt file, cache reuse, unsafe paths (`alfa1a_files`), a missing dependency and a Worker with another version (`alfa1a_render`); limits and a repeated result, with unit tests. 5.2 done on 11-12-2026 on the ASUS and the T410 (section 5.2).*

First version: `fusion job submit --file` and `fusion render` run on the Master's machine, like `fusion job submit` today. Starting them from another machine (the same way as `fusion build` with permission) comes later.
