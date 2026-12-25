# Collaborative computing with external applications

*Español: [../colaborativo.md](../colaborativo.md)*

How Fusion shares the work of programs that are not its own: Blender (batches), Ray (services) and MPI (groups). How to use it: [job types](job-types.md) and [services](services.md).

## 1. What it is

Fusion does not rewrite those programs. It starts them, gives them the files they need, connects them to each other safely, collects what they produce and uses for all of it what it already has: identity, mTLS, scheduler, limits and pause. Blender is only the first adapter: files, batches, services and groups work for any program.

**What it is not:**
- **It does not speed up any program.** A game, the browser or Word cannot be split without changing them. Fusion only shares what the program already knows how to do in pieces: frames, Ray tasks or MPI processes.
- **It is not a universal runtime** (another Ray, Legion or HPX). If a program needs one, Fusion starts it; it does not replace it.
- **It does not touch other programs unless their owner asks.** If the owner ticks it, Fusion can give one priority and watch it from outside ([dashboard.md](dashboard.md), section 4.10). It never changes it nor moves it to another machine.

| Kind of program | Examples | With Fusion |
|---|---|---|
| Runs many times with different data | `ffmpeg`, Blender, parameter sweeps | Jobs and batches |
| Its processes find each other by an address they are given | Dask, Redis, a server and its clients | A service with its template, no new code |
| Needs a start order or its own launcher | Ray, MPI | Service or group, with an adapter (`fusion ray run`, `fusion mpi run`) |
| Needs network broadcast, GPU across machines or RDMA | Broadcast discovery, InfiniBand | No |
| A single process that cannot split itself | A game, Word | No, with any system |

## 2. Three layers

### 2.1 Files (artifacts)

An **artifact** is a file that goes into a job or comes out of it. All integrations use the same layer.

- **Content store on the Master:** each file is kept once, named after its SHA-256.
- **Manifest:** each job carries the list of its files (relative path, SHA-256, size and permissions). Files travel through separate calls, never inside job messages.
- **Worker cache:** the Worker asks only for what it lacks. A file already received does not travel again.
- **1 MiB chunks:** after a cut, the download goes on from where it stopped. The whole file is checked at the end.
- **Isolated folder:** inputs in `in/`, read-only, results in `out/`; the folder is deleted at the end.
- **Safe paths:** only relative paths, no `..`, no absolute paths and no links that leave the folder. Checked on the Master and on the Worker.
- **Results:** the Worker uploads each file in `out/` as soon as it stops changing, without waiting for the end; at the end it only uploads what is missing or changed. The Master checks its SHA-256 and it only counts if the job ended well.
- **Default limits:** 2 GiB per file, 4 GiB per job, a Worker cache of the smaller of 5 GiB and 10 % of free disk (`--files-cache`), and always a disk reserve for the owner (5 %, at least 1 GiB).
- **Cleanup:** every hour the Master deletes the files of jobs finished more than 7 days ago and the leftovers of cut uploads.

SHA-256 ensures the file arrived the same; it says nothing about whether it is safe to open. The sandbox (bubblewrap) covers that.

### 2.2 Lifecycles

| Form | What it is |
|---|---|
| **Job** | Starts and ends on one Worker |
| **Batch** | A big job split into normal jobs (`--range --per`). Each piece has its retries; the batch does not accept a repeated result |
| **Service** | Processes that stay on across several Workers, with a private network for them |
| **Group** | A service whose members all start at once or none does |

### 2.3 Adapters

What is specific to each program, and nothing more:

- **Blender:** `"adapter": "blender"` and `fusion render`.
- **Ray:** `fusion ray run`, which builds a service template.
- **MPI:** `"adapter": "mpi"` and `fusion mpi run`, which builds a group with a launcher that replaces ssh.

## 3. Blender

```bash
fusion render scene.blend --frames 1-250
```

The Master splits the batch and each free Worker takes the next piece, so a fast one does more pieces than a slow one. Without `--per`, it makes two pieces per helping Worker (just one if only one helps). A Worker so slow its piece would not end in time (per its last benchmark) gets none, and `fusion render` says so; with `--per` it does. At the end, the frames are downloaded to a folder on the machine that started the render. If that machine goes off, the batch goes on.

### 3.1 Dependencies

Only a `.blend` with packed resources is accepted (*File → External Data → Pack Resources*). Before starting, the starting machine's Blender checks the scene: unpacked resources, linked libraries, caches, unbaked simulations, Python scripts and drivers, and an engine that is not Cycles. If it finds anything, **the render does not start** and says what it is (a missing texture is no error in Blender: it comes out pink).

### 3.2 Security

A `.blend` can carry Python scripts. So:

- Blender always runs with `--disable-autoexec` and `--factory-startup`, CPU only. It cannot be removed.
- Scenes that need scripts are not accepted.
- It runs in bubblewrap **with no network**, without seeing home folders, `/run`, `/var` or the Worker's data, with the input read-only.
- With the Worker's CPU, memory and process limits, as an unprivileged user.
- The owner decides whether their machine renders: the type only exists if they tick «Help with Blender» in their Worker's panel or add it to their `job-types.json`.

### 3.3 Compatibility

Each Worker announces its Blender version and the batch requires the same for all its pieces. A Worker that does not match gets no pieces, and `fusion job show` says why.

**What is compared:** transferred files, by exact SHA-256. Frames need not be byte-for-byte identical across different processors: there are small numerical differences. Tolerance set: **PSNR ≥ 60 dB**.

### 3.4 Measured results

Test scene `orbita.blend` (Cycles on CPU, 64 samples, 640×360, 24 frames), Blender 4.5 LTS.

- **Quality:** the frames the ASUS made through Fusion are pixel-identical to the local render. Between the ASUS and the T410, PSNR 83-86 dB (max 7 of 255); between the ASUS and the X280, 97-98 dB.
- **One machine:** `fusion render` takes 2-3 % more than Blender alone (43.2 s against 42.3 s; on 18-12-2026, about 1.3 s more over 45.6 s). That second or so is checking the scene, starting Blender in the sandbox and downloading the frames.
- **Very different machines** (ASUS and X280, 7-8 times slower): the X280 gets no pieces and the render takes 5 % more than Blender alone (44.4 s against 42.3 s), instead of the 9.6 % when it got some. The theoretical best with the two would be 12 % better.
- **Two similar machines** (T410 with 4 CPUs and X280 with 3): **1.71 times faster** than the X280 alone (354 s against 606 s; the T410 alone, 725 s), 93 % of the best possible. Before counting the piece the fast Worker is already on, the T410 sat idle and it took 460 s.
- **Worker budget:** with 1.2 CPUs, the T410 took 2147 s instead of 725 s, and together they only gained 14 %. If a machine helps little, check its budget (`fusion worker budget`).
- **A Worker dying midway:** its piece is repeated on another, without waiting the 150 s, and the batch ends with all 24 frames, none repeated.

## 4. Services and private network

### 4.1 The private network

Each service gets **its own private network**, like a virtual local network just for it:

- Each member runs in its own network namespace (without root) with its own IP (`10.77.0.x`) and a name (`head-0`, `worker-1`) that resolves inside the network.
- Inside, each member has all ports to itself: Ray and MPI open the ones they want and give each other their IPs.
- TCP and UDP. No broadcast or multicast.
- The Worker carries the packets to the Master over its mTLS connection, and the Master only lets them through between members of the same service and with their source IP.

**Isolation:** a member only reaches the members of its service. It does not see the home network, the Master, other services or the internet. It also runs in the bubblewrap sandbox and within the owner's budget. The owner decides which types they allow (`"sandbox": true` in `job-types.json`).

**Why not port forwarding:** Ray and MPI open ports on the fly and announce their own IP, and a fixed-port tunnel does not isolate. **Why not a VPN:** it needs root on every machine and joins machines, not services.

**Requirement:** user namespaces without root and `/dev/net/tun`. `fusion doctor` says whether the machine can ("private networks for services"); the Master only places members on Workers that can.

**Measured speed:** between two Workers on the same machine, 142 MiB/s and 0.28 ms round trip; between the ASUS and the X280 over Wi-Fi, 6-10 MiB/s and 5-10 ms (the Wi-Fi without Fusion gives about 12 MiB/s). All traffic is encrypted: with a network capture, a text sent between members does not show up.

### 4.2 Templates

A service is described with a template: its roles, how many members each has, in what order they start (`after`, `ready`), how many times they restart (`restart`), which are critical (`critical`) and, optionally, a `main`, the user's program. Full format and environment variables: [services.md](services.md).

### 4.3 Lifecycle

| Moment | What Fusion does |
|---|---|
| **Create** | The Master picks Workers for each role with the usual scheduler and creates the private network |
| **Start** | In `after` order; each role waits for the earlier ones to run 3 s and, with `ready`, for their port to answer |
| **Restart** | A failing member starts again with the same name and IP, if it has restarts left. If a critical member ends for good, everything stops |
| **Pause or drain** | The member is stopped (after 5 s) and goes back to the queue for another Worker, without using restarts |
| **Member gone** | After 10 s without news from its Worker, the Master cuts the connections to it (TCP reset or ICMP), so the others do not wait |
| **Stop** | `main` ends, `fusion service stop`, Ctrl+C or a failure with no fix. No process or network is left |

### 4.4 Ray

`fusion ray run script.py --workers N` builds the template: `main` starts the Ray head and runs the script, whose `ray.init()` joins by itself; the other nodes wait for the head's port 6379. Each node takes a whole Worker (`--workers N` needs N+1 Workers). Ray's token is turned off: the private network already lets only members in. Ray checks its connections every 10 s, so a dead node is noticed soon.

**Measured on the three machines** (Ray 2.61): an unchanged script shares its tasks among the ASUS, the X280 and the T410 with the right result. With the X280's Wi-Fi off for a minute in the middle of 3000 tasks, Ray goes on on the ASUS, the node rejoins when the Wi-Fi is back and the script ends well. At the end nothing of Ray is left running.

## 5. Groups and MPI

### 5.1 Groups

An MPI program needs all its processes at once from the start and does not survive losing one. With `"group": true` in the template:

- **All or none:** the Master does a trial placement of all members and only applies it if they all fit. If not, none starts and it says why.
- **Failures:** every member is critical. If one fails, the whole group stops and, with `"restart": N`, starts again whole. A member whose Worker disconnects is given up after 15 s.
- **Pause or drain:** the whole group stops and goes back to the queue without using a restart.
- **`group_wait_secs`:** if the group goes that long without room, it fails with the reason.

Groups serve any program that needs all its processes at once.

### 5.2 Starting the processes without ssh

`mpirun` starts the remote processes with a program that can be changed (usually ssh). Fusion puts its own:

- Each member that is not `main` runs, inside its sandbox, a Fusion **agent** listening on port 7077 of the private network.
- In `main`, `mpirun` uses as its launcher a Fusion command that, instead of opening ssh, connects to the given member's agent and carries its command, input, output and exit code.
- Only group members reach that port, and the agent runs in the same sandbox and with the same type as its member: it gives `main` nothing it could not already do.
- MPI uses TCP over the private network's `fusion0` interface.

With `"adapter": "mpi"`, the Worker builds each member's command and announces its Open MPI version **and who built it** ("Open MPI 4.1.6 (Debian OpenMPI)"). The Master only puts together Workers with the same one: two 4.1.6 of different origin (Ubuntu and conda) do not understand each other.

**Measured** (ASUS and X280 over Wi-Fi, Open MPI 4.1.6 from Ubuntu/Debian): `fusion mpi run` with one process on each machine works (11 s in total; 5 ms round trip and 6-9 MiB/s). With 3 processes and 2 machines none starts and it says why. If a Worker is stopped midway, the group stops after 15 s and says which member fell; with `restart`, it starts again whole and ends.

## 6. Limits

- All traffic between members goes through the Master. It is fine on a home network; for MPI programs that communicate a lot, a direct connection between Workers would be needed (pending).
- No internet from members, no broadcast and no GPU.
- `fusion mpi run` stops the group if a process falls, but does not restart it by itself: without checkpoints, the program would start from zero.
- `fusion render`, `fusion job submit --file` and services are started on the Master's machine.
- Connecting from outside to a service (Ray's dashboard, a Jupyter) would need publishing a port: not available.
