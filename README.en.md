# Fusion

*Español: [README.md](README.md)*

**Distributed computing and resource management for Linux computers.**
Open source · Rust · Linux · GPL-3.0 · Hardware independent

> One system. Many machines.

Fusion connects several Linux computers on a local network, knows their hardware, manages their resources and shares work among them from a single control system.

---

## 1. What Fusion is

Every computer is an island: if one is overloaded while another sits idle, nobody uses that difference. Fusion lets you manage several machines as one coordinated environment:

- See which machines are connected, what hardware they have and how much they use it.
- Set how many resources Fusion may use on each machine.
- Submit jobs, watch them, cancel them and collect their results.
- Share C/C++ builds, Blender renders, Ray clusters and MPI programs.

### What it does not do

- It does not add up the RAM or VRAM of several machines.
- It does not make a game use another computer's CPU or GPU. On its own machine it can give it priority and full speed while it is open ([how much it shows](docs/en/dashboard.md#410-applications)).
- It does not spread any application without adapting it: the task must be splittable.
- It does not promise that more machines are always faster.

It works well for tasks that split into independent parts (building, rendering frames, processing data) and badly for those that need constant, low-latency communication.

---

## 2. How it works

| Component | Role |
| --- | --- |
| **Master** | Coordinates the environment: pairs machines, receives jobs, chooses where to run them and keeps the state in SQLite. |
| **Worker** | Light agent on each machine: describes its hardware, receives authorised jobs, runs them with limits and returns the results. It is not remote access to the machine. |
| **Scheduler** | Part of the Master that decides which machine runs each job, by its resources, its network and the job's requirements. |

**Principles**
- **Hardware independent:** Intel, AMD and ARM64, assuming no particular model.
- **Any distribution:** tested on Debian, Ubuntu, Fedora, Arch, openSUSE and Alpine (glibc and musl).
- **Local network only:** no outside servers, no cloud.
- **Discovering is not authorising:** a machine that shows up on the network can do nothing without pairing.
- **Security first:** Workers only run job types registered by their owner.

**Technologies:** Rust, Tokio, gRPC (Tonic and Protocol Buffers), mTLS with its own CA, SPAKE2 to pair with a short code, SQLite, mDNS to find the Master, cgroups v2 for limits and bubblewrap to isolate jobs.

---

## 3. Status

| Phase | What | Status |
| --- | --- | --- |
| 1–3.5 | Secure network, hardware, remote jobs with limits, zero-configuration pairing | Done |
| 4 | Distributed compilation ([design](docs/en/distributed-compilation.md), [measurements](docs/en/compilation-results.md)) | Done |
| Alpha 1 | External applications: Blender, services with Ray and groups with MPI ([design](docs/en/collaborative.md)) | Done |
| 5 | Scheduler and budgets ([design](docs/en/scheduler.md)) | Done |
| 6 | Packages, services, dashboard, profiles | In progress |
| 7–8 | New job types; GPU, ARM64 and more distributions | Pending |

Tasks and criteria in the [ROADMAP](ROADMAP.md) (Spanish). Under research: [predictive compute](docs/en/predictive-compute.md), [computational cache](docs/en/computational-cache.md) and [core manager](docs/en/core-manager.md); how they fit, in the [computational architecture](docs/en/computational-architecture.md).

Some measurements: building Git from a ThinkPad T410 takes 58.5 s shared versus 138.5 s without Fusion; with a full cache, 4 to 16 times less. With no help from other machines and an empty cache, Fusion adds 4 to 7 % to the build time.

---

## 4. Security

Running jobs on another machine is remote code execution, so Fusion is designed with these rules:

| Measure | Description |
| --- | --- |
| Explicit pairing | A machine only joins with a one-time code made on the Master, or with manual approval. |
| SPAKE2 | Each connection tries one code and codes cannot be tried offline; 3 tries, 10 minutes and one use. |
| mTLS | Master and Workers authenticate with certificates from the Master's CA; everything is encrypted. |
| Revocation | `fusion master revoke` expels a Worker and cancels its jobs. |
| Registered types | The Worker only runs programs its owner registers, with no shell. |
| No privileges | The Worker refuses to run as root. |
| Limits | CPU, memory and processes bounded with cgroups v2; if they cannot be applied, the Worker rejects jobs. |
| Isolation | With `"sandbox": true`, the job runs in bubblewrap: no network, read-only system and no view of home folders. |

Report vulnerabilities privately: see [SECURITY.en.md](SECURITY.en.md).

---

## 5. Requirements

- Linux with cgroups v2 and a systemd user manager (for job limits).
- A local network between the machines (Ethernet recommended; Wi-Fi works).
- To build with Fusion: `gcc` or `clang` on the building machine. Workers that build for others need bubblewrap (`bwrap`), not a compiler.
- To build Fusion: Rust 1.85 or newer.

**Compatibility** (01-01-2027):

| Where | x86_64 | ARM64 | How it is checked |
|---|---|---|---|
| Debian stable, Ubuntu 24.04, Fedora, Arch, openSUSE Tumbleweed (glibc) | Yes | Debian trixie | CI builds and passes every test, the sandbox included, on every change |
| Alpine (musl) | Yes | Yes | The same, in CI |
| Pop!_OS, Ubuntu, Manjaro and Parrot on real machines (ASUS, X280, T410, IdeaPad) | Yes | — | By hand, with each phase's measurements |

The published packages (`.deb` and `.tar.gz`) are for x86_64 with glibc 2.34 or newer (Ubuntu 22.04, Debian 12, Fedora 35 or later). On ARM64 or with musl, Fusion must be built from source. Blender from Flatpak or Snap does not work for sandboxed jobs.

---

## 6. Install and start

**First time?** Follow the [quickstart](docs/en/quickstart.md): install, pair a second machine and check it in about 10 minutes. All options and their defaults: [settings](docs/en/configuration.md).

`sh packaging/build.sh` makes in `target/packages` a `.deb` and a `.tar.gz` with `fusion` and the `fusion-app` window:

```bash
sudo apt install ./fusion_0.1.9_amd64.deb                              # Debian, Ubuntu, Mint
tar xzf fusion-0.1.9-x86_64.tar.gz && fusion-0.1.9-x86_64/install.sh   # any distribution, in ~/.local
```

`install.sh --rollback` goes back to the previous version and `install.sh --uninstall` removes the programs (not your data).

Master and Workers as systemd user services:

```bash
fusion master install --dashboard          # on the coordinating machine
fusion master pair                         # shows a code, e.g. 482-913
fusion worker join                         # on the other machine: finds the Master and asks for the code
fusion worker install                      # then keep it as a service
loginctl enable-linger $USER               # optional: keep them running without a session
```

`fusion doctor` checks the machine without changing anything and says what fails and how to fix it.

**Updates.** `fusion master auto-update on` installs by itself the signed releases published on GitHub and hands them to the Workers one at a time. `fusion worker rollback` goes back on a Worker.

**Language.** The first time, `fusion` asks for the language (English or Spanish). `fusion language en|es` changes it and `FUSION_LANG=en` sets it for one command.

---

## 7. Usage

### Pair and manage machines

```bash
fusion master pair                         # one-time code (10 min, 3 tries)
fusion worker join                         # no IP: finds the Master by mDNS
fusion worker join 192.168.1.10            # or with its IP
fusion worker discover                     # which Masters are visible on the network
fusion nodes list
fusion nodes show <node> [--json]          # hardware and usage
fusion master revoke <node>                # expel (cannot be undone)
fusion master forget <node>                # delete a revoked Worker's records
```

A paired Worker remembers its Master and reconnects by itself, also when it changes network. The old fingerprint pairing still works: `fusion worker join <ip> --fingerprint <fingerprint>` and then `fusion master approve <id>`.

**Master ports:** TCP 50052 (Workers, always), TCP 50054 (code pairing), TCP 50051 and 50053 (fingerprint pairing) and UDP 5353 (mDNS, optional). Workers open no port. Open them to the local network only, for example: `sudo ufw allow from 192.168.1.0/24 to any port 50051:50054 proto tcp`.

**Direct cable without a router.** The `fe80::` addresses Linux gives each interface are enough. If NetworkManager turns the connection off for lack of DHCP: `nmcli connection modify "<connection>" ipv4.method link-local ipv6.method link-local`. Typed by hand, an `fe80::` address carries its interface: `fusion worker join fe80::67e6:…%enp0s25`.

**Master backups.** The Master keeps a daily copy of its database (the last 7) and another before each migration. `fusion master backup` makes one now; `fusion master restore <copy>` brings it back with the Master stopped; jobs that were waiting in that copy and are not safe to run twice are not sent by themselves, as they may have run already: they stay interrupted until you use `fusion job retry`. `fusion master offsite enable <worker>` also keeps an encrypted daily copy on a Worker. Backups do not include the CA: keep `ca.pem` and `ca-key.pem` apart, and keep the key private.

Worker certificates last one year and are renewed automatically.

### Jobs

```bash
fusion job submit echo hello world                 # the Master chooses the Worker
fusion job submit --node <node> echo hello         # or you choose it
fusion job list
fusion job logs <id> --follow
fusion job show <id>                               # limits, real usage and why that Worker was chosen
fusion job cancel <id>
fusion job retry <id>                              # again, if it did not complete
fusion job stats --minutes 60                      # finished, queue and usage against budget
```

Options go before the job type:

| Option | What for |
| --- | --- |
| `--memory 512M`, `--cpus 1.5`, `--pids 50` | Job limits. Without them, the job gets the Worker's whole budget. The program is told as many threads as CPUs it gets ([configuration](docs/en/configuration.md#environment-variables)) |
| `--min-cpus`, `--min-memory`, `--architectures x86_64,aarch64` | Requirements: where it can run |
| `--timeout <s>` | Maximum time (by default, the job type's or 3600 s) |
| `--priority low\|normal\|high` | Queue order. With no room, an urgent job freezes lower-priority ones |
| `--speculative --useful-for 10m` | Compute it ahead, in case it is asked for later. Only for `cacheable` types ([Predictive Compute](docs/en/predictive-compute.md)) |
| `--at 23:00` or `--at "2026-12-25 23:00"` | Do not start before that time, by the Master's clock. It waits in the queue without taking a Worker, also for a batch or with `fusion render`. If the Master is off at that time, it starts when it is back; Fusion does not wake sleeping machines |
| `--retries <n>` and `--retry-on disconnect,error,exit,timeout,oom,rejected` | Which failures are retried, with growing waits |
| `--file PATH[=NAME]` | Input files, read-only in `in/`. What the job leaves in `out/` is collected with `fusion job fetch <id>` |
| `--range 1-100 --per 5 <type> {first} {last}` | Batch: splits the job into pieces shared among the free Workers (`fusion batch show\|fetch\|retry\|cancel`) |

If the connection drops, the Worker keeps its running jobs up to 120 s, and the results of finished ones until it comes back, however long that takes. A job type with `"idempotent": false` is never retried by itself.

**Job types.** The Master only sends a type and its arguments; the Worker maps them to a program on its list. By default only `echo` and `sleep` exist. More are added in `job-types.json`, in the Worker's data folder:

```json
{
  "xz": { "program": "/usr/bin/xz", "allow_args": true, "files": true, "sandbox": true }
}
```

To split a big job and get its result already joined, without scripts, there are **sheets** (format on trial): `fusion type run <sheet> --input … --out …`. Full guide: [docs/en/job-types.md](docs/en/job-types.md). `fusion worker types` checks the file. Register only programs you trust: `/bin/sh` with arguments allowed amounts to arbitrary execution.

### Budget, pause and game mode

By default, a Worker's jobs may use together half the RAM, all threads but one and 1024 processes. A memory reserve is always left free for the owner.

```bash
fusion worker budget --cpus 2 --memory 4G   # without restarting the Worker
fusion worker budget --reset
fusion worker pause                         # freezes the jobs; resume goes on
fusion nodes drain <node>                   # on the Master: sends it nothing new (undrain gives it back)
fusion nodes allow-compile <node>           # lets back one left out for returning a wrong object
```

A machine can also step aside on its own while you use an application. It is set on that machine, here or in its panel, without restarting the Worker:

```bash
fusion worker apps                          # the applications of its menu; it opens none
fusion worker apps room blender             # while Blender is open, it takes no new jobs (unroom undoes it)
fusion worker apps see                      # lets the Master see the names (off at first; off turns it off)
fusion worker apps use                      # it may also open one, watch it and choose what speeds it up
```

What was already running goes on. Once the application is closed, it takes jobs again in about 20 seconds. Fusion's own jobs do not count as an open application.

With the package installed, the Fusion icon menu has "Game mode (pause this machine)". The Worker freezes its jobs while the owner uses the CPU and lets them go on a second later (`--share-cpu` turns it off), and runs with less CPU weight than the rest of the machine (`--cpu-weight`, 20 by default), and `--cpu-affinity 2-3` keeps it to some CPUs.

The Worker needs a delegated cgroup; without one, it relaunches itself with `systemd-run --user --scope`. The `memory` and `pids` controllers are needed; without `cpu`, CPU is not limited. On systemd older than 252, turn `cpu` on like this:

```bash
sudo mkdir -p /etc/systemd/system/user@.service.d
printf '[Service]\nDelegate=cpu cpuset io memory pids\n' | sudo tee /etc/systemd/system/user@.service.d/delegate.conf
sudo systemctl daemon-reload   # and log in again
```

### Build

```bash
fusion build -- make -j16      # content cache; shares the work if there is a Master with Workers
fusion watch                   # builds in the background what you touch while you edit
fusion cache stats
```

`fusion build` puts `cc`, `gcc`, `clang`… links first in `PATH` and works with make, autotools, Meson and Ninja. In CMake use `-DCMAKE_C_COMPILER_LAUNCHER="fusion;cc"`. Each file's fingerprint includes all its preprocessed code, the exact compiler and the options, so it never reuses a stale result. If anything fails, the compiler runs as is: the build never breaks.

To have VS Code's terminals compile this way without typing anything else, tick **Accelerate with Fusion** in the dashboard, under Applications → Library. Blender has the same checkbox.

To share, Workers must accept units (the «Help compiling» checkbox of their panel, or `fusion worker join --compile-units`; needs bubblewrap). They all use the building machine's compiler, packed and isolated. To start builds from another machine: `fusion nodes allow-build <node>` on the Master. More in [docs/en/distributed-compilation.md](docs/en/distributed-compilation.md).

### Blender, Ray and MPI

```bash
fusion render scene.blend --frames 1-250           # shares the render among the Workers with Blender
fusion ray run script.py --workers 2               # Ray cluster in a private network
fusion mpi run --ranks 2 ./program                 # MPI program on several machines at once
fusion service run template.json                   # service of several processes with a `main`
```

Blender always runs with `--disable-autoexec`, CPU only and isolated. Services get an encrypted private network just for them, which goes through the Master. Guides: [services](docs/en/services.md) and [design](docs/en/collaborative.md).

### Dashboard

```bash
fusion master install --dashboard     # http://127.0.0.1:50055/
fusion-app                            # the same page in its own window
```

Shows the machines, their usage, the jobs, the queue and the network, and lets you manage them. Each Worker has its own panel at `http://127.0.0.1:50056/`. For now they can only be seen on the machine itself. More in [docs/en/dashboard.md](docs/en/dashboard.md).

---

## 8. Repository layout

```text
crates/
├── fusion-proto/       # Protocol Buffers messages
├── fusion-i18n/        # message language
├── fusion-network/     # CA, certificates, mTLS and code pairing
├── fusion-discovery/   # hardware and mDNS
├── fusion-resources/   # cgroups v2 limits and budget
├── fusion-scheduler/   # placement of compilation units
├── fusion-build/       # fusion build, fusion cc, cache and sandbox
├── fusion-master/      # Master service
├── fusion-worker/      # Worker agent
└── fusion-cli/         # command line
docs/                   # guides and designs (English in docs/en)
bench/                  # measurement scripts
ci/                     # multi-distribution tests
packaging/              # packages
```

---

## 9. Contributing

Ideas, criticism and contributions are welcome. See the [ROADMAP](ROADMAP.md) and [CONTRIBUTING.en.md](CONTRIBUTING.en.md).

## 10. License

GNU General Public License v3.0 or later (GPL-3.0-or-later). Full text in [LICENSE](LICENSE).
