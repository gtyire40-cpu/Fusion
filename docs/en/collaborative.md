# Alpha 1: collaborative computing with external applications

*Español: [../colaborativo.md](../colaborativo.md)*

**Status (09-12-2026): design, pending review.** Nothing is implemented. It starts once 4c is closed (see the ROADMAP, in Spanish). Part 1a can be started early in the Docker lab, but no part counts as done until it is tested on the real machines.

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

Proposal for 1a:

- **List the dependencies on the machine that starts the render**, which is the one that has them. Its own Blender can do it, because there the file is the user's own and trusted. All of them go into the manifest with relative paths.
- A dependency with an absolute path, or that cannot be found, **stops the render before it starts** and says which one is missing. Nothing is ever half-rendered without a warning.
- Simpler alternative: require in 1a a `.blend` with its resources packed (*File → External Data → Pack Resources*) and refuse the rest. To be decided at review.
- Simulation caches and scenes with sequential evaluation are left out of the first test.

### 4.3 Security

A `.blend` can carry Python scripts. Rendering someone else's `.blend` means running their code unless something prevents it. So the adapter combines:

- `--disable-autoexec` always. Blender's documentation says it is the default, but it is passed anyway and cannot be removed.
- **It is not enough on its own.** Blender documents other ways scripts run (for example, some uses of Freestyle). Policy for 1a: scenes that need scripts are not supported.
- bubblewrap **without network**, seeing only the job's folder, its own temporary folder and Blender's files read-only.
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

## 7. Questions for the review

Before starting 1a, decide:

1. **Dependencies:** list them with the Blender of the machine that starts the render, or require a packed `.blend` in 1a?
2. **Who splits the batch:** `fusion render` on the starting machine, or the Master?
3. **Where results end up:** in the Master's store to be downloaded, or sent straight to the machine that started the render?
4. **Default limits:** size per job, per file, and of each Worker's cache.
5. **Chunk size** for transfers.
6. **Protocol message:** new fields in `JobSubmit` (with their protocol version) or a separate message for artifacts? It has to keep working with already-paired Workers.
7. **Tolerance** for comparing images between different machines.
