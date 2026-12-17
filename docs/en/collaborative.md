# Alpha 1: collaborative computing with external applications

*Español: [../colaborativo.md](../colaborativo.md)*

**Status (2026-12-11): 1a done; 1b and 1c not started.** 1a (job files, batches, the Blender adapter and `fusion render`) passed 5.2 on the ASUS and the T410 with real Blender (results in section 5.2: across very different machines it is no longer slower than the fastest alone, and across two similar ones, the T410 and the X280, it was 1.68 times faster). On a single machine, in Phase 5e (2026-12-13) rendering ended within +2 % of Blender alone.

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

## 6. Part 1b: services and a private network between Workers

*Design of 15-12-2026, second version after that day's review: 1b is a **generic capability** of Fusion for any program that already knows how to work across several machines, in any language. Ray is only the first test case (as Blender was in 1a) and MPI the next one (1c); neither is a dependency of the architecture. The open questions are in 6.9.*

### 6.1 What it is for

Up to 1a, Fusion distributes work that is split beforehand into independent pieces. Many programs already know how to spread themselves across several machines: MPI (C, Fortran), Ray and Dask (Python), Spark (Java), distributed databases, game servers… They all need two things Fusion did not give yet:

- **Services:** processes that keep running on several machines at once, with a lifecycle of their own.
- **A network between them:** those processes talk to each other directly, without opening the machines to anyone else.

Fusion does not rewrite or replace those programs: it starts them, watches them, connects them safely, limits them and stops them.

### 6.2 Which programs work, and how

| Kind of program | Examples | With Fusion |
|---|---|---|
| Runs many times with different data | `ffmpeg`, simulations with parameters | **Already works** (jobs and batches, 1a) |
| Its processes find each other through an address given at start | Dask, Redis, a server and its clients, your own programs with sockets | **Directly**: only a template (6.4) with its roles and commands, no new code |
| Needs a start order or its own way to launch its processes | Ray (head first, then the rest), MPI (`mpirun` launches the remote processes over ssh) | **With an adapter**: a template plus the little that is needed (for MPI, a launcher that replaces ssh) |
| Needs broadcast on the local network, GPUs across machines or RDMA | Discovery by broadcast, InfiniBand | **Not** in 1b |
| A single process that cannot split itself | A game, Word | **Not possible** with any system: it can be sent whole to another free machine, not split |

### 6.3 Each run's private network

Each run of a service has **its own private network**, like a small virtual local network only for it:

- Each process of the run lives in its own network space (a Linux *network namespace*, as rootless containers use) with **its own IP** on that network (for example `10.77.0.2`) and a name (`head-0`, `worker-1`).
- The Worker carries that network's packets to the Workers of the other members over an **mTLS connection with Fusion's certificates**.
- Inside the private network each process has **all the ports to itself**. Ray and MPI open whichever they want and tell each other their IPs, and it works, because those are the private network's IPs. Fusion does not manage the programs' ports.
- TCP and UDP work. There is no broadcast or multicast: members find each other by name or by the IP Fusion gives them.

**Isolation and permissions:**
- A process of a run **only sees the members of its run**. It does not see the home network, the Master, the machine's other services, other runs or the internet (unless allowed, 6.9).
- Packets of a run are only accepted from Workers the Master knows are members, with their certificate checked. A machine that is not Fusion's, or is Fusion's but not in that run, cannot get anything in.
- Each service also runs in 1a's sandbox (no home folders, no Worker data) and within the owner's budget.
- The owner decides which service types their machine allows (`job-types.json`), as with jobs.

**The only thing opened on each machine** would be a Fusion port for direct connections between Workers (for example 50057), checked by `fusion doctor`. For now every packet goes through the Master, which opens nothing new (6.10, step 2).

**Why not port forwarding:** a tunnel that forwards fixed ports (`localhost:6379` → another machine) does not work for Ray or MPI, which open ports on the fly and announce their own IP. It does not isolate either. **Why not B1's VPN for this:** WireGuard needs root on each machine and joins machines, not runs; it would not isolate runs from each other.

**Main risk (checked first, 6.8):** the private network needs rootless user namespaces and the `/dev/net/tun` device. On Ubuntu 24.04, AppArmor limits those namespaces to the programs that are allowed. If a machine cannot do it, plan B is that its owner turns on B1's VPN once, with root, on that machine only.

### 6.4 Templates: describing an application

An application is described with a **template**: its roles, how many processes of each, in what order they start and what happens if one fails. Example for Ray (simplified):

```json
{
  "name": "ray",
  "roles": {
    "head":   { "type": "ray", "count": 1, "critical": true,
                "args": ["start", "--head", "--block", "--port=6379"],
                "ready": { "port": 6379 } },
    "worker": { "type": "ray", "count": "1-3", "after": "head",
                "args": ["start", "--address=head-0:6379", "--block"] }
  },
  "main": { "role": "head", "args": ["{script}"] }
}
```

- `type` is a type the owner of each Worker allows in their `job-types.json`.
- `after` sets the order: the `worker`s start when `head` is ready.
- `ready` says when a process is ready: a port that answers, or a command that ends well. Without `ready`, once the process has been alive a few seconds.
- `count` can be a range: with fewer free machines it starts with fewer.
- `main` (optional) is the user's program. When it ends, the run ends and everything stops; without `main`, it keeps going until `fusion service stop`.
- Fusion gives each process its data in environment variables: its name, its IP, the list of members (`FUSION_PEERS`…), and the names resolve inside the private network.

An **adapter** is a template plus its checks (that all machines have the same version, as with Blender) and, if needed, a little code, such as MPI's launcher.

*What was built (6.10) is simpler in places: `count` is a fixed number, `ready` is only a port, and `main` is a member of its own. The user guide, [services.md](services.md), has the real format.*

### 6.5 A service's lifecycle

**States:** queued → starting → ready → running → stopping → stopped or failed.

| Moment | What Fusion does |
|---|---|
| **Create** | The Master chooses Workers for each role with the usual scheduler (requirements, budget, type version), creates the private network and gives each Worker the list of members |
| **Start** | In `after` order; each role waits until the earlier ones are ready (`ready`), with a time limit |
| **Watch** | The Worker watches the process and reports it in its heartbeat; the Master always knows which members are alive |
| **Restart** | As the template says: never, or on failure (up to N times, with growing waits). A non-critical member that is lost is replaced on another Worker if `count` asks for it; if a `critical` one is lost, the whole run stops and is retried or marked failed |
| **Owner's pause** | Its process **is stopped** (a warning and 30 s, then it is killed), not frozen: the others would take it for dead anyway. If it is not critical, the Master replaces it on another Worker or the run goes on with fewer |
| **Draining the machine** | Like the pause, but the Master replaces it first if it can |
| **Master cut** | As with jobs: they keep going up to 120 s; then the Worker stops them |
| **Stop** | `main` ends, `fusion service stop`, or a failure with no fix: a warning to all, 30 s, and whatever is left is killed. The run's private network and certificates are deleted |

At the end no process or network of the run is left on any Worker. Every test checks it.

### 6.6 How it is used

```bash
fusion service run template.json --file data.csv -- analysis.py   # with main: waits and collects out/
fusion service start template.json                                # without main: keeps running
fusion service list | show <id> | stop <id>
fusion ray run analysis.py --workers 3                            # adapter: Ray's template ready-made
```

To connect from outside to a long-running run (Ray's dashboard, a Jupyter), a port will have to be **published** only towards the machine that started it; that comes after the basics (6.9).

### 6.7 What is reused

Queue, scheduler, budget, limits and cgroups, the bubblewrap sandbox, the `in/` and `out/` files, heartbeat, draining and pausing, Fusion's certificates and mTLS. What is new is the service lifecycle, templates, the private network and the connections between Workers.

### 6.8 Test plan

**1. Proof of concept, first, with no Fusion code:** on the ASUS (Pop!_OS), the T410 (Manjaro) and the X280, as a normal user: create a network space with a `tun` interface inside, give it an IP and pass packets between two machines over a TLS connection made by hand. If it fails on one, plan B (6.3) is decided before going on.

   **Result (15-12-2026): passed.** On the three machines, without root, the network space is created with `tun`, an IP and the link up (the X280 is Linux Mint 22.3 and does not have the AppArmor limit: plan B is not needed). Between the ASUS and the T410, with a Python prototype: a certificate from another authority is refused; with the right certificate ping works (0.9 ms); from inside the home network cannot be reached; 50 MiB go through in 1.7 s (about 240 Mbit/s, against 0.47 s without the private network on the same path). The slowness is the Python prototype's. Two warnings: the ASUS, the T410 and the X280 have an active firewall and accept no new connections, so the test went through an ssh tunnel: a direct 1b port will have to be opened and `fusion doctor` must say so. And the newest Python (3.14) requires complete certificates (key usage, authority identifiers); Fusion's must comply.

**2. Generic infrastructure, with simple programs** (`nc`, `iperf3`, a test server and clients), with automatic tests:
- Three members on two Workers talk by name and by IP, over TCP and UDP.
- Isolation: a member does not reach the home network, the Master, another run or the internet. A Worker that is not a member cannot get packets in. One run's certificates do not work in another.
- Lifecycle: start order with `ready`, restart with waits, replacing a lost member, stopping everything if a critical one falls, pause and draining, Master cut.
- At the end no process or network is left.
- Performance: the private network against the direct network, on the same pair of machines.

**3. Ray, the first real application** (adapter): an unchanged Ray program on the machines, compared with the ASUS alone; a worker node that falls midway and game mode on another, and the program finishes; with a network capture, the traffic between machines is encrypted.

**4. MPI, second case** (1c).

**1b's completion criterion:** on at least two physical machines, (a) simple programs talk over the private network and reach nothing outside their run, and (b) an unchanged Ray program runs distributed with `fusion ray run`, survives losing a worker node, its traffic is encrypted and at the end nothing is left running.

### 6.9 Open questions

1. **Connection between Workers:** direct Worker to Worker (faster; opens a port on each machine), or everything through the Master (opens nothing, but the Master carries all the traffic)? The Master could be used only when the direct one does not work. *Started through the Master (6.10).*
2. **Internet from a service:** closed by default (like 1a's sandbox). Allow it if the owner marks it in their type?
3. **Publishing a port towards the user** (Ray's dashboard, Jupyter): in 1b or later? Proposal: later.
4. **Installing the programs** (Ray, MPI): each machine's owner installs them (as with Blender), and Fusion checks the versions match.
5. **Packets over TCP:** carrying network packets inside a TCP connection works well on a local network, but can go badly if the network loses many packets. Proposal: start like that and measure; if needed, change the transport later (for example to QUIC) without changing anything else.

### 6.10 Work plan for 1b

1. Proof of concept of the private network on the three machines (6.8, point 1). *Done, 15-12-2026.*
2. Connections between Workers with mTLS and the list of members the Master gives.
   *15-12-2026: first through the Master (the three machines have firewalls and accept no new connections; the Workers already reach the Master). The Master's relay is done (`PeerLink`, `crates/fusion-master/src/relay.rs`): it only passes packets between Workers of the same run, with tests. The direct connection comes when `fusion doctor` checks its port.*
3. Private network: network space, IP and name for each member, packets over step 2's connections.
   *15-12-2026: done. `fusion job submit --network NAME` puts the job in network NAME with its IP (10.77.0.x, in `FUSION_NET_ADDRESS`); its type must have `"sandbox": true`. Inside the sandbox, Fusion's own binary creates `fusion0` and hands it to the Worker (`crates/fusion-worker/src/net.rs`); the Worker carries the packets to the Master, which only lets them through between jobs of the same network and with their own source IP. Protocol 8.*
4. Services: lifecycle, restarts, pause and draining, a clean stop.
   *15-12-2026, done (`crates/fusion-master/src/service.rs`): `fusion service start | run | list | show | stop`. A template has `name` and `roles`; each role `type`, `count`, `args`, `nodes`, `timeout_secs` (30 days by default), `after`, `ready { port }`, `restart` (up to 10) and `critical`. Each member has its name (`head-0`) in its sandbox's `/etc/hosts` and in `FUSION_NAME`, and everyone's in `FUSION_PEERS`. `after` holds a role in the queue until the other role's members have run 3 s, and with `ready` the program does not start until that port answers (300 s at most); if the awaited role ends first, the waiting members are cancelled with the reason. `restart` starts a failed member again with the same name and IP (waits of 1, 2, 4… s); when a `critical` member ends for good the whole service stops. `main` is one more member, `main-0`, always critical: `fusion service run` shows its output live, copies its `out/` to a folder named after the service, stops everything when it ends and exits with its code; Ctrl+C stops the service. A member on a paused or drained Worker is stopped and queued for another Worker without using a restart; with a pause it is already frozen, so it gets no warning and the Worker kills it after 5 s (the design said 30).*
5. Templates, `fusion service`, environment variables and `fusion doctor` for the port.
   *15-12-2026: done, except the port (it comes with the direct connection). The Worker checks at start whether it can create private networks and announces it (`JobSupport.networks`); the Master only chooses for a member the Workers that can, and says why if none can. `fusion doctor` shows it. User guide: [services.md](services.md).*
6. Tests of the generic infrastructure (6.8, point 2), in the lab and on the machines. *Done, see step 7.*
7. Ray adapter and `fusion ray run` (6.8, point 3).
   *15-12-2026, in the lab (Ray 2.61 in a venv): the Worker declares a `ray` type (the venv's Python) and shows it the venv with the new `read_only` field (read-only folders inside the sandbox; never the Worker's data). `fusion ray run script.py --workers N` builds the template: `main` starts Ray's head on its IP and runs the script, whose `ray.init()` joins by itself; the `worker`s wait until `main-0`'s port 6379 answers. Ray's token is turned off: the private network already lets in only the members. Each member takes a whole Worker (a job with no limits reserves the whole Worker), which is why the head is `main` and not a role of its own: `--workers N` needs N+1 Workers.*
   *16-12-2026, in the lab: the private network through the Master gives 142 MiB/s on one TCP connection and 0.28 ms round trips (release build, test `alfa1b_speed`): no packet batching needed. When a node's Worker dies midway, the script still ends well. Two things were needed: `fusion ray run` asks Ray to check its connections every 10 s (by default 5 min: tasks waited forever for a dead node), and the relay answers for a member that is gone (its Worker has had no link for 10 s) with a TCP reset or an ICMP "unreachable", so Ray marks it dead in about 17 s instead of 65. Nothing of Ray is left running at the end.*
   *16-12-2026, **on the machines** (ASUS + X280 over Wi-Fi; throwaway Master and Workers with the unpublished program, not the installed version): the X280's `fusion doctor` says ✔ private networks. A service with a member on each machine finds itself by name; from inside, neither the internet, nor the router, nor the ASUS over the home network can be reached. Speed: 6.5-9.6 MiB/s and 5-10 ms round trips, against about 12 MiB/s over the same Wi-Fi without Fusion (ssh). Ray 2.61 (a venv on each machine): `fusion ray run --workers 1` spreads 64 tasks over both and fetches the result. **The X280's Wi-Fi turned off for about 1 min** in the middle of a 3000-task script: Ray stalls about 35 s, marks the node dead and goes on with the ASUS alone; when the Wi-Fi comes back, Fusion starts the member again (attempt 2/3) and the node joins again; the script ends with the right result and no Ray process is left on either machine. Encryption: with `tcpdump` (in a container with the ASUS's network) everything between the ASUS and the X280 except ssh is recorded while a member on the X280 sends the phrase "FUSION-SECRETO-1b" 50000 times to the one on the ASUS: the phrase does not appear in the recording; all of Fusion's traffic is TLS records; the control, the same phrase sent unencrypted to another port, does appear. To be repeated with the published version.* *17-12-2026, **repeated with the published version 0.1.4** (the release binary, ASUS + X280 over Wi-Fi): by name yes; the internet, the router and the ASUS over the home network no ("Network is unreachable"); Ray spreads 200 tasks over both (with 0.2 s tasks the ASUS does them all before the X280 gets any); X280 Wi-Fi off for 61 s in the middle of 3000 tasks: the node falls and comes back, the script finishes with the right sum (this time the Worker came back within the 150 s and the member went on without a restart); the marked phrase is not in 2.1 MB of captured traffic and the plain control is; nothing of Ray is left running. **1b closed.***
   *16-12-2026, **the three machines**: Ray 2.61 on the T410 with Python 3.12.3 installed by uv (a venv in `~/fusion-ray`; the `ray` type also has `~/.local/share/uv/python` in `read_only`, where uv's Python lives). At first the T410's node did not join: Ray could not use the name `main-0` (from the sandbox, `/etc/hosts` and TCP worked); now each node looks up `main-0`'s IP and gives it to Ray. `fusion ray run --workers 2` spreads 96 tasks over the ASUS, the X280 and the T410, with the right result and nothing left running. Another bug found: rebuilding (or updating Fusion) while a Worker runs made network jobs fail, because the sandbox mounted the program's path, which no longer exists; now the Worker copies the running program into its data folder (`net-shim`). Also, `service run` says once about each member that fails or has waited 30 s for a Worker (for example, more members than free Workers, or a Ray node that cannot join), and each Ray node starts by printing its Ray and Python versions.*

## Part 1c: groups and MPI

*Design of 16-12-2026, to review before programming anything. It builds on what 1b already does: services, the private network and adapters. The open questions are in 1c.6.*

### 1c.1 What it is for

MPI programs (C, C++, Fortran, `mpi4py` in Python) are the classic way to spread a computation over several machines. They differ from Ray in three ways:

- **All or nothing:** an MPI program is launched with N processes (*ranks*) and needs all N at once from the start. With one fewer it does not start.
- **If one falls, all fall:** MPI does not survive losing a process. It starts again from the beginning, or the program saves checkpoints.
- **`mpirun` launches the processes:** from one machine, usually over ssh to the others.

Fusion does not rewrite MPI: it gives it the N machines at once, the private network and a way to launch the processes without ssh.

### 1c.2 Groups: reserving N machines at once

A template with `"group": true` is a **group**: the Master sends no member until it can place them **all at once**. If they do not fit (for example, 4 members and 3 free Workers), none starts and `service run` says how many are missing and why, instead of leaving some running while they wait for the others.

- **Placement:** the Master makes a trial placement of every member with the usual scheduler (requirements, budget, type version) and only applies it if all fit. If not, the group stays queued and is tried again when something changes.
- **Failures:** in a group every member is critical. If one ends badly, the whole group stops. With `"restart": N` in the template, **the whole group** is launched again, at most N times with growing waits, not a single member.
- **Pause and draining:** if an owner pauses a machine of the group, the whole group stops and goes back to the queue without using a restart. MPI cannot go on with a frozen process.
- **Maximum time in the queue** (`"group_wait_secs"`, no limit by default): after that time without room, the group is marked failed with the reason.

Groups are for any program that needs all its processes at once, not only MPI.

### 1c.3 Launching the processes without ssh

`mpirun` launches the remote processes with a program that can be changed: in Open MPI, `--mca plm_rsh_agent`; in MPICH, `-launcher-exec`. Usually it is `ssh`. Fusion puts its own:

- Each member that is not `main` runs a Fusion **agent** inside its sandbox and in the private network. It is the same binary that already sets up the network in the sandbox (`/run/fusion/fusion`), with another hidden command. It listens on a port of the private network and waits for commands.
- In `main`, `mpirun` uses `/run/fusion/fusion __mpi-launch` as its agent. Instead of opening ssh, it connects to the agent of the given member (`rank-1`…), passes it the command and variables, and carries its input, output and exit code.
- **Security:** only the group's members reach that port (1b's isolation), and the agent runs inside the same sandbox and with the same job type as that member. It gives `main` nothing it could not already do in the private network.
- **Network:** MPI uses TCP over the `fusion0` interface. The adapter passes `--mca btl_tcp_if_include fusion0 --mca oob_tcp_if_include fusion0`, or MPICH's equivalent options.

### 1c.4 How it is used

Each Worker's owner installs Open MPI (the same version on all of them) and adds a type with the adapter:

```json
"mpi": { "program": "/usr/bin/mpirun", "adapter": "mpi", "sandbox": true, "files": true }
```

With `"adapter": "mpi"`, the Worker builds each member's command itself: the agent on the ranks and `mpirun` with Fusion's agent on `main`, as the Blender adapter does. The Worker announces its Open MPI version, and the Master only puts together Workers with the same one.

```bash
fusion mpi run ./simulation --ranks 4 --file input.dat -- --steps 1000
```

- Each member takes a whole Worker, as in `fusion ray run`. `--ranks 4` needs 4 free Workers: `main` (rank 0) and 3 more.
- The program (`./simulation` or an `mpi4py` script) travels as an input file to every member. The rest is like `service run`: live output, `main`'s `out/` to a folder named after the service, Ctrl+C stops everything.

### 1c.5 Performance: what to expect

Today all traffic between Workers goes through the Master: about 10 MiB/s over Wi-Fi and about 140 MiB/s between Workers on the same machine. MPI is very sensitive to latency, so only programs that compute a lot and communicate little will gain (parameter sweeps, Monte Carlo, simulations with few exchanges). For those that communicate a lot, the **direct connection between Workers** (6.9, question 1) becomes important. It has to be measured with a known MPI program before deciding whether 1c needs it.

### 1c.6 Open questions

1. **MPI versions:** Open MPI requires the same version on every machine. Manjaro (T410) and Mint (X280) ship different versions. Does each owner install it on their own (proposal, as with Ray and Blender, with a version check), or does Fusion recommend a common way (conda, Spack, uv with `mpi4py` and its MPI)?
2. **Open MPI and MPICH:** both from the start, or only Open MPI? Proposal: only Open MPI; MPICH later if someone asks.
3. **Checkpoints:** does Fusion help resume a program that saves its state (giving it back its last `out/` when the group is launched again)? Proposal: later.
4. **Direct connection between Workers:** part of 1c? Proposal: measure first (1c.5).

### 1c.7 Test plan

1. **Lab:** an MPI "hello world" and an `allreduce` between two throwaway Workers. A group of 3 members with 2 Workers does not start and says why. Killing a rank stops the whole group and, with `restart`, launches it again whole. At the end no process is left.
2. **On the machines** (ASUS, X280, T410): a known MPI program spread over the three, timed against the ASUS alone. Turning one's Wi-Fi off: the group stops and starts again. The traffic is still encrypted.

**1c's completion criterion:** on at least two physical machines, an unchanged MPI program runs distributed with `fusion mpi run`; a group that does not fit does not start halfway; losing a machine stops the group and launches it again; and at the end nothing is left running.

### 1c.8 Work plan

1. Groups in the Master: placing all at once, failures and restarts of the whole group, and pause (1c.2), with lab tests using simple programs. *16-12-2026: done and tested in the lab (tests `a_group_starts_only_whole_and_starts_again_whole`, `a_group_that_finds_no_room_in_time_fails` and `alfa1c_groups`); how to use it, in [services.md](services.md).*
2. The agent and `__mpi-launch` (1c.3), tested with Open MPI in the lab. *16-12-2026: done and tested in the lab with Open MPI 4.1.6 (test `alfa1c_mpi`: 3 processes on 3 Workers add up with `MPI_Allreduce`, without ssh). The hidden commands are `__fusion-mpi-agent` (port 7077 of the private network) and `__fusion-mpi-launch`. Two lessons: inside the sandbox the member is root of its own namespace, which Open MPI refuses unless told; and each Open MPI process looked for GPUs and displays at start (about 5.7 s each in the sandbox). Without that search, the test went from 23 to 11 s.*
3. The `mpi` adapter (each member's command and the Open MPI version) and `fusion mpi run`. *16-12-2026: done and tested in the lab (`alfa1c_mpi`: `fusion mpi run --ranks 3` with a Python script on 3 Workers; and with a version nobody has, nothing starts and it says why). How to use it, in [services.md](services.md).*
4. Tests on the machines and measurements (1c.7). Depending on the results, the direct connection between Workers. *16-12-2026, ASUS + X280 over Wi-Fi, with the unpublished program (a1397b4df67b) and Open MPI 4.1.6 on both: `fusion mpi run --ranks 2` works (11 s in all). Measured 5.3 ms per round trip and 9.0 MiB/s, as in 1b. If the X280's Worker stops midway, MPI keeps waiting and Fusion stops the group after 150 s (how long it waits for a Worker to come back) and says which member fell. The T410 has Open MPI 5.0.11: conda's 4.1.6 was installed in `~/fusion-mpi`, but it does not work with Ubuntu's 4.1.6 (internal PMIx 3 against the system's PMIx 5: "ORTE has lost communication with a remote daemon"). Fusion now announces who built it ("Open MPI 4.1.6 (Debian OpenMPI)") and never mixes them; each agent uses its own machine's Open MPI (`--noprefix`); a group member is given up after 15 s. With conda's also on the ASUS (`target/rm/fusion-mpi`), the ASUS and the T410 are grouped correctly (the X280 is left out, with the reason) and a non-MPI program runs in 6.5 s; but an MPI program hangs in the T410's `MPI_Init`, right after "PMIx_client init", waiting on a lock. Outside Fusion, on the T410 alone, it works. `PMIX_MCA_gds=hash` changes nothing. With conda's on the ASUS and the X280 it hangs the same, so it is conda's Open MPI inside Fusion, not the T410. The ssh test without Fusion was no comparison: Ubuntu's hung too, most likely a firewall on direct connections. For now only the Ubuntu/Debian packages' Open MPI works; the T410 stays out of MPI.* *17-12-2026, **with the published version 0.1.4** (ASUS + X280 over Wi-Fi, Ubuntu/Debian Open MPI 4.1.6): `fusion mpi run` with one process on each machine, 11 s; 4.95 ms and 6.0 MiB/s. With 3 processes and 2 machines none starts, and they say why. With the X280's Worker stopped midway, the group stops after 15 s and says which member fell. A group with `"restart": 1` starts again whole on both machines when the Worker comes back ("its whole group starts again in 1 s") and finishes. No MPI process is left. `fusion mpi run` stops the group but does not relaunch it: without checkpoints the program would start from zero. **1c closed.***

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
