# Fusion

*Español: [README.md](README.md)*

**Distributed computing and resource management for Linux computers.**
Open source · Rust · Linux · GPL-3.0 · Hardware independent

> One system. Several machines.

Fusion connects several Linux computers, discovers what they can do, manages their resources and coordinates running jobs on them from a single point of control.

---

## 1. What Fusion is

Today every computer is an island: it has its own CPU, RAM, GPU and storage, and when one is overloaded while another sits idle, nobody makes use of the difference.

Fusion adds a software layer that lets you manage a set of machines as one coordinated environment. From a single place you will be able to:

- See which computers are connected and what hardware they have.
- Check their use and availability at any moment.
- Set how much of each computer Fusion may use.
- Create distributed jobs, watch them, cancel them, and see their results and logs.

It is not just a hardware monitor, a remote desktop or a shared file system: it is a distributed resource manager with a scheduler, job execution, its own network layer and room to grow.

### What Fusion does NOT do

Fusion does **not** turn several computers into one. In particular:

- It does not add up the RAM or VRAM of several machines.
- It does not let an ordinary game use another computer's CPU or GPU, and it does not raise FPS.
- It does not distribute any application without changes: each task must fit a distributed model.
- It does not promise that more machines are always faster.

That is the nature of distributed computing: it works well for tasks that split into independent parts (compiling, rendering frames, processing data) and badly for tasks that need constant, low-latency communication.

---

## 2. How it works

### Master-Worker architecture

| Component | Role |
| --- | --- |
| **Master** | Coordinates everything: discovers and registers nodes, handles pairing, creates jobs, chooses where they run and keeps the state in a local database. It can also work as a Worker. |
| **Worker** | A light background agent: detects its hardware, reports its capabilities, receives authorized jobs, applies resource limits, runs them and returns the results. It has limited permissions: it is not a remote administrator of the computer. |
| **Scheduler** | The part of the Master that decides which node runs each job, based on resources, network and requirements. |

### Subsystems

- **Hardware Discovery:** detects and describes CPU, GPU, RAM, storage and network in a common structure, without depending on a specific model.
- **Resource Manager:** enforces real usage policies (it does not just show percentages). It includes the CPU, GPU, Memory and Storage Managers. The limits are enforced with Linux cgroups v2.
- **fusion-network:** communication between machines, with identification, authentication and encryption.

### Technologies

| Technology | Role |
| --- | --- |
| Rust | Main language |
| Tokio | Asynchronous communication |
| Tonic + Protocol Buffers | gRPC and message definitions |
| TLS / mTLS | Encryption and mutual authentication |
| SPAKE2 | Pairing with a short code, without comparing fingerprints |
| SQLite | Master state (nodes, jobs, codes) |
| Serde | Internal serialization |
| mDNS / DNS-SD | Finding the Master on the local network, without any cloud (`mdns-sd` crate) |
| cgroups v2 | CPU, memory and process limits |

### Design principles

- **Hardware agnostic:** Intel, AMD and ARM64; NVIDIA, AMD and Intel GPUs through adapters. Nobody who cannot use CUDA is required to.
- **Linux, no particular distribution or desktop:** Ubuntu, Debian, Fedora, Arch, Mint, Pop!_OS, etc. The development machines are only test benches, not a dependency.
- **Local network only:** no external servers or third-party services.
- **Discovering is not authorizing:** a computer showing up on the network does not mean it may run jobs. Explicit pairing is required.
- **Security first:** running jobs remotely is remote code execution, so Workers only accept registered job types.

### Connections

Ethernet (the most reliable option), Wi-Fi (depends on the quality of the network) and USB-C/Thunderbolt links when the system offers an IP link. USB-C is a connector, not a network protocol, so Fusion must check that there is a usable IP link.

### Protocol services

Defined in [`fusion.proto`](crates/fusion-proto/proto/fusion.proto):

| Service | Port | Purpose |
| --- | --- | --- |
| `CodePairingService` | 50054 | Pairing with a one-time code (SPAKE2). |
| `PairingService` | 50051 (TLS) | Pairing with a fingerprint and manual approval (original flow). |
| CA download | 50053 (HTTP) | Only for the fingerprint flow. |
| `NodeService` | 50052 (mTLS) | `PeerLink` (Alpha 1b): the packets of services' private networks, between Workers of the same network and always through the Master. Registration (`NODE_REGISTER`), heartbeat (`NODE_STATUS`) and capabilities (`RESOURCE_UPDATE`). |
| `JobService` | 50052 (mTLS) | Job channel opened by the Worker: `JOB_SUBMIT`, `JOB_ACCEPT`, `JOB_START`, `JOB_PROGRESS`, `JOB_COMPLETE`, `JOB_FAILED`, `JOB_CANCEL`. |
| `RemoteBuildService` | 50052 (mTLS) | Builds launched from another node that is allowed to: upload its packed compiler, place units (`Place`) and ask how many can compile at once (`Capacity`). |
| `BuildService` | `build.sock` (Unix socket, `0600`) | Builds and `fusion unit compile` on the Master's machine. |

**Protocol version.** When it registers, the Worker says which protocol versions it speaks and the Master picks the highest one both speak (current version: 6; 3 adds compilation units, 4 keeps jobs through network cuts, 5 sends units compressed against an earlier one, and 6 resends job output after a cut without duplicating it). If there is no common version, the Worker stops with a message saying which machine to update, instead of retrying. Binaries from before this negotiation keep working in both directions.

---

## 3. Phases and status

Each phase leaves something working that can be shown, and is not closed until its completion criterion is met on real machines. Tasks, criteria and tests: [ROADMAP.md](ROADMAP.md) (in Spanish). Test machines: an ASUS TUF Gaming A16 with Pop!_OS (Master), a ThinkPad T410 with Manjaro and a ThinkPad X280 with Linux Mint (Workers).

| Phase | What | Status (2026-12-12) |
| --- | --- | --- |
| 1 | Network and secure pairing (own CA, mTLS) | Done |
| 2 | Basic Hardware Discovery | Done |
| 3 | Remote execution with limits (cgroups v2) | Criterion met; requirements on the T410 and a cable cut are missing |
| 3.5 | Zero-configuration discovery and pairing (mDNS, code with SPAKE2). Design: [docs/en/discovery-and-pairing.md](docs/en/discovery-and-pairing.md) | Done (2026-12-11, including connecting only over `fe80::`) |
| 4 | Distributed compilation. Design: [docs/en/distributed-compilation.md](docs/en/distributed-compilation.md) | Done (2026-12-11). Over a cable, Git launched from the T410 takes 58.5 s distributed against 138.5 s without Fusion (about 35 s when rebuilding with the previous build's manifests); AWS-LC, 75.8 s against 118.6 s ([results](docs/en/compilation-results.md)). From the fast machine it does not win yet: 5e deals with that |
| Alpha 1 | Collaborative computing: distributing the work of external applications (Blender, then Ray and MPI). Design: [docs/en/collaborative.md](docs/en/collaborative.md) | 1a done (2026-12-11): Blender distributed across the ASUS, the T410 and the X280; with two similar machines, 1.68 times faster. 1b (services, a private network between Workers and Ray) done and tested on 2026-12-16 on the ASUS, the X280 and the T410 with the unpublished program; it closes once repeated with the published version. 1c (MPI) not started |
| 5 | Scheduler and Resource Manager: the Master chooses where to run and respects budgets. Design: [docs/en/scheduler.md](docs/en/scheduler.md) | 5a–5d done and tested on the three machines (choosing a Worker, priorities and retries, draining and pausing, preemption, metrics, changing the budget without a restart, CPU affinity). 5e (removing the cases where Fusion slows things down) planned |
| 6 | User experience: packages, systemd service, dashboard, profiles | Pending |
| 7 | New job types: frame rendering, data, storage | Pending (frame rendering was moved forward to Alpha 1) |
| 8 | GPU, ARM64 and more distributions | Pending |

---

## 4. Life cycle of a job

```text
User ──► JOB_SUBMIT ──► Master
                           │ 1. Validates the job and its requirements
                           │ 2. The Scheduler chooses a node
                           ▼
                        JOB_ACCEPT ◄── Worker (checks that it can and is authorized)
                           │
                        JOB_START ──► the Worker runs it with limits (cgroups v2)
                           │
                        JOB_PROGRESS (periodic: state, logs)
                           │
            ┌──────────────┼──────────────┐
       JOB_COMPLETE    JOB_FAILED     JOB_CANCEL
       (results)    (error, retry)  (asked by the user)
```

Special cases:

- **The Worker rejects the job** (type not allowed, requirements not met, or limits it cannot apply): it ends as `rejected` with the reason, unless `--retry-on rejected` was given (see [Running remote jobs](#running-remote-jobs-phase-3)).
- **The connection drops** (a Wi-Fi cut, a Master restart): the Worker keeps its jobs running for up to 120 s while it reconnects, and keeps the result of those that end during the cut. When it is back it tells the Master which jobs it still has and hands over those results; the Master takes them back without counting it as another attempt. If it does not come back within 120 s, the Worker stops them, leaving no orphan processes, and the Master marks them as interrupted or queues them again according to `--retries`. The same happens if the Master restarts and the Worker does not come back: after 150 s, the Master marks as interrupted the jobs nobody took back. *(Protocol 4; with an older Worker or Master, the Worker stops its jobs when it loses the connection, as before.)*
- **Timeout:** each job has a maximum time; when it runs over, it is cancelled.

---

## 5. Security model

Fusion runs jobs on other computers, so it amounts to controlled remote code execution. It is designed with these rules:

| Measure | Description |
| --- | --- |
| **Explicit pairing** | A node only joins with a one-time code that the operator creates on the Master, or after being approved by hand. Discovering a computer gives no permission to use it. |
| **Code protected with SPAKE2** | Each connection can try only one code, and codes cannot be tried offline; 3 attempts, 10 minutes and a single use. |
| **mTLS** | Master and Worker authenticate each other with certificates from the Master's CA; all node traffic is encrypted. |
| **Revocation** | `fusion master revoke` expels a Worker: it is refused on every connection and its jobs are cancelled. |
| **Registered job types** | The Worker only runs allowed job types, without a shell; never arbitrary commands. |
| **Limited permissions** | The Worker runs without administrator privileges (it refuses to run as root) and is not full remote access to the computer. |
| **Resource limits** | CPU, memory and number of processes bounded with cgroups v2, so no job overloads the computer. If they cannot be applied, the Worker refuses jobs. |
| **Authorized storage** | Only the directories the user authorizes will be shared (planned, Phase 7). |
| **Local network** | No external servers or cloud. |

Vulnerabilities must be reported privately (see [SECURITY.en.md](SECURITY.en.md)).

---

## 6. What Hardware Discovery collects

| Resource | Data |
| --- | --- |
| **CPU** | Vendor, model, architecture, physical cores, logical threads, frequency, utilization, load and temperature (when available). |
| **GPU** | Vendor, model, memory, driver, available API, utilization, temperature, availability; integrated or dedicated; several per node. |
| **RAM** | Total, used, available, free, used by Fusion jobs and configured budget. |
| **Storage** | Disks, partitions, file systems, capacity, free space and authorized directories. |
| **Network** | Interfaces, local IP, connection type, link speed, latency and state. |

Data a computer does not provide is optional: Fusion must not fail because it cannot read a temperature.

The difference between **total memory**, **real availability** and **the budget allowed for Fusion** matters: a job always runs in the Worker's physical RAM; Fusion does not create extra memory for the Master.

---

## 7. Repository layout

```text
fusion/
├── Cargo.toml              # workspace
├── crates/
│   ├── fusion-proto/       # Protocol Buffers messages
│   ├── fusion-i18n/        # language of the messages (English or Spanish)
│   ├── fusion-network/     # CA, certificates, mTLS and code pairing (SPAKE2)
│   ├── fusion-discovery/   # Hardware Discovery (CPU, RAM, network)
│   ├── fusion-resources/   # cgroups v2 limits and the Worker budget
│   ├── fusion-scheduler/   # algorithm that places compilation units (Phase 4c)
│   ├── fusion-build/       # fusion build, fusion cc, cache, compiler packages and sandbox (Phase 4)
│   ├── fusion-master/      # Master service
│   ├── fusion-worker/      # Worker agent
│   └── fusion-cli/         # command-line tool
├── docs/                   # detailed designs (Spanish; English in docs/en/)
├── bench/                  # measuring scripts (Phase 4)
├── ci/                     # tests on several distributions (Docker)
├── README.md               # Spanish
├── README.en.md            # English
├── ROADMAP.md
├── CONTRIBUTING.md
├── SECURITY.md
└── LICENSE
```

The layout may change as the design moves on.

---

## 8. Expected requirements

- Linux with cgroups v2 mounted (most current distributions; kernel 5.10 or later recommended).
- Rust 1.85 or later to build.
- A local network between the computers (Ethernet recommended).
- To compile with Fusion (Phase 4): `gcc` or `clang` on the computer that compiles (and `ldd`, part of every distribution). Workers that compile for others need **bubblewrap** (`bwrap`) and a kernel that allows user namespaces; they do not need a compiler of their own.
- Tested automatically on Debian, Ubuntu, Fedora, Arch, openSUSE and Alpine (glibc and musl): see `ci/distro-test.sh`.
- For GPUs: the vendor's drivers and tools (only if you want to use the GPU).

---

## 9. Usage

**First time?** Follow the [quick start](docs/en/quickstart.md): install, pair a second machine and check it in about 10 minutes, with a table of common problems. Every option, its default and how to change it: [settings](docs/en/configuration.md).

### Installing (Phase 6)

`sh packaging/build.sh` makes two packages in `target/packages` with `fusion` and the `fusion-app` window (with its icon and menu entry):

```bash
sudo apt install ./fusion_0.1.4_amd64.deb      # Debian, Ubuntu, Pop!_OS, Mint
tar xzf fusion-0.1.4-x86_64.tar.gz && fusion-0.1.4-x86_64/install.sh   # any distribution, in ~/.local
```

`install.sh` keeps the version it replaces: `install.sh --rollback` goes back to it and `install.sh --uninstall` removes the programs (not your data). With the `.deb`, go back by installing the previous `.deb`. The programs need a glibc as new as the one of the machine that built them, or newer; `sh packaging/build-old.sh` builds them inside Debian 12 (with Docker), and then they run from glibc 2.34 on (Ubuntu 22.04, Debian 12, Fedora 35).

To have the Master or a Worker start with your session and restart if they stop (a systemd user service):

```bash
fusion master install --dashboard          # takes the options of `fusion master start`
fusion worker join 192.168.1.13            # pair the Worker once by hand, stop it with Ctrl+C
fusion worker install 192.168.1.13         # takes the options of `fusion worker join`
fusion worker install --print 192.168.1.13 # only shows the service file
loginctl enable-linger $USER               # optional: keep them running with nobody logged in
fusion worker uninstall                    # stops and removes it
```

A mistake in the options is reported before anything is installed. Updating with `install.sh` restarts the services on the new version. Logs: `journalctl --user -u fusion-worker`.

If something does not work, `fusion doctor` checks the machine without changing anything and says what is wrong and how to fix it: systemd user services, cgroups to limit jobs, bubblewrap, whether services keep running after you log out, whether the Worker is paired and reaches its Master, whether the Master answers, the firewall, and whether a service runs another `fusion` than the one you run. It reads the data folder of the installed services (`--data-dir` for another one). It ends with an error if anything is marked ✘.

`fusion master auto-update on` makes the Master install by itself the new versions published on GitHub with a tag (`git tag v0.1.2 && git push --tags`), signed, and then give them to the Workers. `fusion master update-workers` updates the Workers from the Master, one at a time and with the program signed by its CA (`fusion worker rollback` goes back on a Worker), and `fusion master offsite enable <worker>` keeps an encrypted copy of the Master on a Worker every day, to get it back with `fusion master offsite restore` if its machine breaks. Both are explained in the [quickstart guide](docs/en/quickstart.md).

### First steps

Build with `cargo build --release`, or use `cargo run -p fusion-cli -- <command>` as in the examples. Start the Master:

```bash
cargo run -p fusion-cli -- master start
```

#### Language

The first time you use `fusion` in a terminal, it asks for the language of its messages (English or Spanish) and saves it in `~/.config/fusion/language`. To change it:

```bash
fusion language en        # or es; without it, shows the current one
FUSION_LANG=es fusion job list   # for one command only
```

Without a terminal (a service, a script) it does not ask: it uses the saved language, or English if there is none. The help (`--help`), the messages of `master start`, pairing, `nodes`, `job`, `worker`, `build`, `watch` and `cache`, and the errors made on the computer itself are translated. Texts that come from another computer or are stored stay in English (for example, why the Master chose a Worker or why a Worker refused a job), as do technical errors that come with a system one and clap's errors about options. Tests and `cargo run` always use English (`.cargo/config.toml`).

#### Pairing with a code (recommended)

In another terminal on the Master, create a one-time code:

```bash
cargo run -p fusion-cli -- master pair          # shows e.g. "Pairing code: 482-913" and waits
```

On the new Worker, type the code when asked, with or without the dash (or pass it with `--code 482-913`, handy in scripts):

```bash
cargo run -p fusion-cli -- worker join                 # looks for the Master on the network (mDNS)
cargo run -p fusion-cli -- worker join 192.168.1.10    # or give its IP
```

Without an IP, the Worker listens to the Master's mDNS announcements (`_fusion._tcp`) for a few seconds and connects to the best address: Ethernet before Wi-Fi and IPv4 before IPv6, including link-local IPv6 addresses (`fe80::`), which exist even with no router or DHCP. If it sees several Masters, it names them and asks you to choose one with `--master <name>`. `fusion worker discover` shows what can be seen on the network.

There is no need to compare fingerprints: the SPAKE2 exchange proves to both sides that they know the same code and authenticates the Master's CA. The code is valid for 10 minutes (`--ttl`), for a single Worker and with 3 attempts; each attempt with a wrong code uses one, and after the third the code is invalidated. Creating another code invalidates the previous one. With `fusion master pair --require-approval`, the Worker also waits for `fusion master approve`.

#### Connecting again

A paired Worker keeps its identity, the Master's CA and the last addresses where it found it (`worker-identity.json` in its data directory). The next times this is enough:

```bash
cargo run -p fusion-cli -- worker join            # no IP, code or fingerprint
cargo run -p fusion-cli -- worker join 10.10.10.1 # or with a new address, tried first
```

On each connection attempt it tries the given IP and then the remembered ones; if none answers, it looks with mDNS for the Master with its CA. It keeps the first address that proves, over TLS, to be its Master: a fake announcement achieves nothing. If the Master cannot be reached (for example, when both computers restart), a paired Worker keeps retrying every 5 s until it is back; a new one stops at the first error, to point out a mistyped address.

The Master's TLS certificate is always valid for the fixed name `fusion-master` and for all its local IPs, and Workers check it against that name with the CA they saved. So a network change (for example from a direct cable `10.10.10.1` to Wi-Fi `192.168.1.13`) does not break the connection or require restarting the Master. `--advertise-host` is optional and adds an extra name or IP to the certificate; a mistyped address is refused at start. Update the Master before the Workers: a new Worker cannot verify an old Master.

#### Pairing with the fingerprint (original flow)

It still works the same, and Workers paired this way keep connecting with no changes. The CA fingerprint is shown when the Master starts. On another computer, compare it and request pairing:

```bash
cargo run -p fusion-cli -- worker join 192.168.1.10 --fingerprint <SHA256_FINGERPRINT>
```

The Worker waits for approval. In another terminal on the Master:

```bash
cargo run -p fusion-cli -- master pending
cargo run -p fusion-cli -- master approve <NODE_ID>
cargo run -p fusion-cli -- nodes list
```

A request can also be rejected with `fusion master reject <NODE_ID>`. In this flow the CA is downloaded over HTTP because the Worker has no root of trust yet: security depends on comparing the received fingerprint with the one the Master's console shows, through an independent channel, before going on. The Master accepts at most one request per second and 32 pending at a time.

#### Expelling a Worker

```bash
cargo run -p fusion-cli -- master revoke <NODE_ID or name>
```

From then on the Master refuses it on every connection, closes its job channel in less than a second (the Worker stops with a message explaining why), cancels its pending and running jobs, and `nodes list` shows it as `revoked`. Revocation cannot be undone: to use that computer again it must be paired again as a new Worker (moving its `worker-identity.json` and its `worker-<id>` directory aside first).

A revoked Worker still appears in `nodes list` as `revoked`. To delete it completely:

```bash
cargo run -p fusion-cli -- master forget <NODE_ID or name>
```

`forget` only accepts Workers that are already revoked (so an authorized one cannot be deleted by mistake) and refuses an ambiguous name: use the ID then. It deletes its record, its pairing request, and its jobs with their logs. Its identity stays blocked: if it ever tries to connect with it, the Master refuses it. Revoking blocks access; forgetting deletes the data.

#### Ports and firewall

| Port | Use |
| --- | --- |
| TCP 50052 | mTLS connection from the Workers (always needed). |
| TCP 50054 | Pairing with a code. |
| TCP 50051 and 50053 | Pairing with a fingerprint (original flow). |
| UDP 5353 | mDNS announcement and search (optional: without it, give the Master's IP). |

Workers open no ports: they always connect to the Master, so a Worker needs no inbound TCP rule.

By default the Master listens on `[::]`, which accepts IPv4 and IPv6 (if the computer has no IPv6, it uses `0.0.0.0` and says so). Open those ports to the local network only. For example, with ufw on the Master: `sudo ufw allow from 192.168.1.0/24 to any port 50051:50054 proto tcp`. They can be changed with `--pairing-bind`, `--node-bind`, `--ca-bind` and `--pairing-code-bind` on the Master, and with `--pairing-port`, `--node-port`, `--ca-port` and `--code-port` on the Worker. With ufw, mDNS is allowed with `sudo ufw allow from 192.168.1.0/24 to any port 5353 proto udp`; with firewalld, `sudo firewall-cmd --add-service=mdns --permanent`. Avahi can keep running: they share the port.

The Master announces itself on every interface except loopback, with the ports it really has open (if a service listens only on an address that is not announced, its port is not announced); `--mdns-interface <name>` (repeatable) limits it, for example so it is not announced on `docker0`, and `--no-mdns` turns it off. The Worker also accepts `--no-mdns`. Discovering a Master authorizes nothing: a new Worker still needs the code, and a paired one only accepts the Master that proves it has its CA.

**Direct cable with no router or DHCP.** Linux gives an `fe80::` address to each active Ethernet interface, and with it mDNS and Fusion work without setting up IPs. If NetworkManager turns off the wired connection because it gets no DHCP, check with `ip -6 addr` and leave the connection link-local only: `nmcli connection modify "<connection>" ipv4.method link-local ipv6.method link-local` (or set fixed IPs, for example `10.10.10.1/24` and `10.10.10.2/24`). To give an `fe80::` address by hand you must add its interface, as `ip -6 addr` does: `fusion worker join fe80::67e6:ee4b:c9d2:678d%enp0s25`. Without the interface it is refused, because the same `fe80::` can exist on every link.

Node certificates last one year and the CA ten; renewal is not implemented yet. Protect the Master's data directory (`~/.local/share/fusion/` by default): it holds the CA's private key and the database.

**Database backups.** The Master makes a copy every day in `backups/` inside its data directory and keeps the last 7; it also makes one before each change of the database schema. Copies are made live (with SQLite's backup API, consistent even while the Master writes) and checked before they are kept.

```bash
fusion master backup                       # now, in backups/
fusion master backup --output /media/usb/fusion.sqlite3
fusion master restore backups/manual-2026-12-06T10-20-30Z.sqlite3   # with the Master stopped
```

`restore` refuses to run while the Master is running (the Master holds a lock, `master.lock`, which also stops a second Master from starting with the same data directory), checks the copy, and keeps the database it replaces next to it (`fusion.sqlite3.before-restore-…`), without deleting it. The copies do not include the CA (`ca.pem`, `ca-key.pem`): keep them apart and keep `ca-key.pem` private, because it can be used to create nodes.

### Viewing a node's hardware

After the Worker is paired, its capabilities are sent when it registers and updated every 3 seconds:

```bash
cargo run -p fusion-cli -- nodes show <NODE_ID>
cargo run -p fusion-cli -- nodes show <NODE_ID> --json
```

Detection reads CPU and memory from `/proc`, link information from `/sys`, and interfaces and IPs from the system. Temperature, frequency, load and link speed are shown as unavailable when the computer or its permissions do not expose them. The latency to the Master is estimated from the heartbeat's response time. The values belong to the Worker; Fusion does not add memory across machines.

### Running remote jobs (Phase 3)

Each Worker opens an encrypted channel to the Master through which it receives jobs; the Master never connects to the Worker. The `fusion job` commands run on the Master:

```bash
cargo run -p fusion-cli -- job submit echo hello world      # the Master chooses the Worker
cargo run -p fusion-cli -- job submit --node <NODE_ID_OR_NAME> echo hello world
cargo run -p fusion-cli -- job list
cargo run -p fusion-cli -- job logs <JOB_ID> --follow
cargo run -p fusion-cli -- job show <JOB_ID>
cargo run -p fusion-cli -- job stats --minutes 60          # how many ended, queue and real use
cargo run -p fusion-cli -- job cancel <JOB_ID>
cargo run -p fusion-cli -- job retry <JOB_ID>                # again, if it ended without completing
```

**Without `--node`, the Master chooses the Worker (Phase 5a).** Among the connected Workers, it leaves out those that lack the job type, do not meet the requirements or have no room in their budget, and chooses the one with the most free CPU relative to its budget (on a tie, the one with the most available memory). A job that asks for neither `--cpus` nor `--memory` takes its Worker's whole budget, so no Worker goes over its limit: if it fits nowhere, it waits in the queue until one is free. For several jobs to fit at once on a Worker, ask for `--cpus` and `--memory`. `fusion job show` says why that Worker was chosen and not the others, or why the job waits. If the job is retried (`--retries`), the Worker is chosen again. A Worker from an earlier version does not say which types it accepts: it only receives jobs with `--node`. Design: [docs/en/scheduler.md](docs/en/scheduler.md).

`job submit` options (before the job type, because everything after it is passed as arguments): `--timeout <seconds>` (3600 by default, or the job type's maximum on that Worker if lower), `--retries <n>` (retries), `--retry-on <causes>` (which failures use those retries, see below), `--priority low|normal|high` (the queue goes by priority and, on a tie, by age; `normal` by default), `--memory <size>` (e.g. `512M`), `--cpus <cores>` (e.g. `1.5`) and `--pids <n>` (maximum number of processes, e.g. `50`). Hardware requirements, which the Worker checks before running anything, rejecting the job if they are not met: `--min-cpus <n>` (logical threads), `--min-memory <size>` (memory available at that moment) and `--architectures <list>` (e.g. `x86_64,aarch64`; aliases such as `amd64` or `arm64` are accepted). Requirements say where a job can run; limits (`--memory`, `--cpus`, `--pids`) say how much it can use. `fusion job show` shows both separately. Job IDs can be shortened to a unique prefix.

**Retries (Phase 5b).** `--retry-on` says which failures are retried, separated by commas: `disconnect` (the Worker went away midway; the default, as before), `error` (it could not start), `exit` (it ended with a code other than 0 or was killed by a signal), `timeout`, `oom` (it went over its memory limit) and `rejected` (the Worker rejected it). For example, `--retries 3 --retry-on exit,timeout`. After a failure of the job itself, the Master waits 1 s before the first retry, 2 s before the second, 4 s… (60 s at most); after a disconnection it retries at once. A cancellation is never retried. `fusion job logs` shows each retry and, if it is not retried, why; of the job's output it shows the last attempt's (`--all-attempts` also shows the earlier ones, which may have been cut short). A job type with `"idempotent": false` in `job-types.json` (running it twice is not safe, for example because it sends something) is never retried by itself: it stays ended and `fusion job retry <id>` queues it again when you decide. `fusion job retry` works for any job that ended without completing (`failed`, `timed_out`, `oom_killed`, `interrupted`, `rejected` or `cancelled`) and gives it one more attempt.

**The Worker decides what it can run.** The Master only sends a *job type* and arguments; the Worker turns it into a program according to its list of allowed types and runs it directly, without a shell. By default only `echo` and `sleep` exist. To add types, create `job-types.json` in the Worker's data directory (`~/.local/share/fusion/` by default):

```json
{
  "echo":  { "program": "/bin/echo",  "allow_args": true },
  "sleep": { "program": "/bin/sleep", "allow_args": true, "max_timeout_secs": 600 },
  "make-demo": { "program": "/usr/bin/make", "fixed_args": ["-C", "/home/me/demo"], "allow_args": false }
}
```

Full guide, with examples for any program: [docs/en/job-types.md](docs/en/job-types.md). `fusion worker types` checks the file before restarting the Worker.

`program` must be an absolute path; `fixed_args` always goes before the Master's arguments; with `allow_args: false` the Master cannot add arguments. `max_timeout_secs` is the longest time that type allows. `"idempotent": false` marks a type that must not be repeated by itself after a failure (by default a type is considered repeatable). `"files": true` (Alpha 1a) lets the type receive files: those of `fusion job submit --file PATH[=NAME]` arrive read-only in the job's `in/` folder, and whatever the job leaves in `out/` goes back to the Master as its result, copied with `fusion job fetch <id> [folder]`. Each file travels compressed and checked with its SHA-256; if the connection drops, the download goes on from where it stopped; the Worker keeps a copy so it is not asked for again, and a symbolic link in `out/` makes the job fail. A type without `"files"` rejects jobs with files. Limits: 2 GiB per file and 4 GiB per job; each machine always keeps 5 % of its disk (at least 1 GiB) free for its owner. The copies a Worker keeps take at most the lower of 5 GiB and 10 % of the free disk (`fusion worker join --files-cache 2G` changes it), and when it is full the least recently used go first. The Master keeps a job's files up to 7 days after it ends. `"sandbox": true` (Alpha 1a) puts any program in a bubblewrap sandbox: no network, the system read-only, and none of the home folders, `/run`, `/var`, `/tmp` or the Worker's data; `in/` read-only, `out/` writable, and the working directory holding both, as outside the sandbox. Without bubblewrap on the machine, the type is turned off with a warning. Use it for any program that is not fully trusted or that receives other people's files. Without `--timeout`, the job uses that maximum; with a larger `--timeout`, the Worker rejects it and says which value to use. (A Worker from before this also rejects the default value if its type allows less than 3600 s.) If the file exists, it replaces the default types. Register only programs you trust: a type such as `/bin/sh` with arguments allowed amounts to arbitrary execution.

**Batches (Alpha 1a).** `fusion job submit --range 1-100 --per 5 <type> {first} {last}` splits a big job into 20 normal jobs; in each, `{first}` and `{last}` become its piece (1 and 5, 6 and 10…). No `--node` is needed: each Worker that becomes free takes the next piece, so a fast one does more than a slow one. Each piece is retried 3 times by default (`--retries` changes it) and the `--file` files are stored once for all of them. `fusion batch show <batch>` says how many are done and where each ran; `fusion batch fetch <batch> [folder]` collects the results of all the pieces once they have finished, and refuses if two pieces wrote the same file with different contents.

**Rendering with Blender (Alpha 1a).** The owner of a Worker who wants to render adds the type `"blender-render": { "program": "/path/to/blender", "adapter": "blender" }` to its `job-types.json`. With `"adapter": "blender"`, the Master only sends the scene and the frames, and the Worker builds the Blender command itself: always with `--disable-autoexec` (it never runs the scene's scripts) and CPU only. Blender always runs in the `"sandbox": true` sandbox: the scene arrives read-only and it can only write to its results folder. The Worker announces its Blender version (or the one in `"version"`); On the Master, `fusion render scene.blend --frames 1-250 --per 5` first checks the scene with that machine's Blender (`--blender PATH`): if it needs anything from outside the file (unpacked images, fonts or sounds, linked libraries, caches), has unbaked simulations, scripts that run when it opens or Python drivers, or does not use Cycles, it does not start and says what it is. Otherwise it creates a batch of `blender-render` pieces that only go to Workers with the same Blender version (`--blender-version` changes it), waits and copies the frames (`frame_000001.png`…) to `NAME-frames` (`--out` changes it). Ctrl+C stops waiting, but the render goes on; with `--no-wait` it returns at once. `fusion batch cancel <batch>` stops all its pieces.

**Services and Ray (Alpha 1b).** A service starts several processes of a program on several Workers at once and joins them with a private network only for them: each has its name (`head-0`, `worker-1`) and its IP, and reaches neither your home network, nor the internet, nor other services. Everything is encrypted and goes through the Master, so the Workers open no port. It is described with a JSON template (roles, start order, restarts, critical members and an optional `main`) and used with `fusion service run | start | list | show | stop`. For Ray, `fusion ray run script.py --workers 2` starts the cluster and runs the script unchanged; if a machine goes off midway, the script finishes on the others. A service's types need `"sandbox": true`; `"read_only": ["/path"]` shows a folder inside the sandbox, for example a Python environment. `fusion doctor` says whether the machine can create private networks. Guide: [docs/en/services.md](docs/en/services.md).

Each job runs as the Worker's user (which refuses to run as root), in its own temporary directory that starts empty on each attempt (it never sees files from an earlier attempt), with a minimal environment and in its own process group. Cancelling or running past the timeout sends SIGTERM to the group and SIGKILL 5 s later. If the Worker loses its connection to the Master, it tries to reconnect every 5 s and keeps its jobs for up to 120 s (see [Life cycle of a job](#4-life-cycle-of-a-job)). The output of a retried job follows the earlier attempt's, separated by a `retrying (attempt N of M)` line.

**Preemption and metrics (Phase 5d).** If a job without `--node` fits on no Worker, the Master freezes lower-priority jobs on one that has cgroups (without losing their progress; their timeout does not count meanwhile) and thaws them when there is room again. It only frees CPU: a frozen job keeps its memory. `fusion job show` says whether a job is frozen and whom the urgent job froze. With cgroups, `fusion job show` also says what the job really used (CPU time and memory peak), and `fusion job stats` sums up the last minutes: how many jobs ended and how, jobs per minute, time in the queue and, per Worker, the CPU used against the CPU reserved.

**Crashes and a full disk (Phase 5d, R6).** If the Master or the connection goes down with jobs running, the Worker keeps its jobs' output (up to 1 MiB per stream) and sends it again when it reconnects; the Master only stores what it was missing (protocol 6). If the Master's disk fills up, it closes the Worker's channel instead of losing what it receives, and the Worker sends it again when it reconnects; when there is room again, everything finishes without restarting anything. `phase5_chaos` checks this.

**What processed each job.** `fusion job show` says which Fusion version the Worker processed it with, the job type's version and the SHA-256 of the program that ran, so you can later tell which results came from which version. The type's version is declared in `job-types.json` with `"version": "2.1"` (optional; without it, the program's SHA-256 already tells a changed program apart). An earlier Worker that does not know that field does not accept it.

### Resource limits (Phase 3b)

Each job runs in its own cgroup v2 with limits on memory (`memory.max`, no swap), CPU (`cpu.max`) and number of processes (`pids.max`). A job that goes over its memory is stopped by the kernel and ends as `oom_killed`; one that tries to use more CPU is slowed down without affecting the rest of the computer; and when it ends or is cancelled, everything in its cgroup is removed, including processes that escaped the process group (`setsid`).

The Worker's owner sets a **budget** for all jobs together; by default, half of the RAM, all threads but one, and 1024 processes:

```bash
fusion worker join --max-job-memory 4G --max-job-cpus 2 --max-job-pids 512
```

It can be changed **without restarting the Worker** (in another terminal on the same computer); it applies to the next jobs and to how many compilation units it takes at once, and the Master knows within a second:

```bash
fusion worker budget --cpus 1 --memory 2G   # changes only what you give
fusion worker budget                        # shows the saved change
fusion worker budget --reset                # back to the start options
```

If the running jobs already use more memory than the new limit, it is not changed (the kernel would kill them) and it says so. The change is saved in the `budget` file in the Worker's directory and also applies when the Worker starts again.

If you start the Worker with `--allow-master-budget`, it can also be changed from the Master's dashboard, by dragging that machine's white mark. Without that option, only the machine's owner changes it.

A job without `--memory`/`--cpus`/`--pids` gets the whole budget; one that asks for more than the budget is rejected (never silently reduced). `fusion job show <id>` shows the requested and the applied limits.

**Requirements.** The Worker needs a cgroup delegated to it alone. If it does not have one, it relaunches itself automatically with `systemd-run --user --scope -p Delegate=yes` (can be turned off with `--no-systemd-scope`). At start it prints `Resource limits: cgroups v2 at ...` if all is well. If the limits cannot be applied, **the Worker refuses jobs** unless it is started with `--allow-unlimited` (not recommended).

Check which controllers systemd delegates to your user:

```bash
cat /sys/fs/cgroup/user.slice/user-$(id -u).slice/user@$(id -u).service/cgroup.controllers
```

`memory` and `pids` are needed (without them the Worker applies no limits and refuses jobs). `cpu` is optional: without it CPU is not limited, the Worker says so at start, and it refuses jobs that ask for `--cpus` instead of accepting a limit it cannot enforce. With systemd older than version 252 (for example Ubuntu/Pop!_OS 22.04) `cpu` is not delegated by default. To turn it on, once and as administrator:

```bash
sudo mkdir -p /etc/systemd/system/user@.service.d
printf '[Service]\nDelegate=cpu cpuset io memory pids\n' | sudo tee /etc/systemd/system/user@.service.d/delegate.conf
sudo systemctl daemon-reload   # then log out and back in
```

**Draining and pausing (Phase 5c).** On the Master, `fusion nodes drain <node>` stops sending it jobs and compilation units and waits for it to finish what it has (to update it or turn it off); `fusion nodes undrain <node>` brings it back. On the Worker's computer, its owner can use `fusion worker pause`: it freezes the jobs (without killing them, and the paused time does not count toward the timeout) and the Master sends it nothing new until `fusion worker resume`. **Game mode:** with the package installed, right-clicking the Fusion icon offers "Game mode (pause this machine)" and "Resume this machine", which do the same and say so on the desktop (`--notify`). Without `--data-dir`, `pause`, `resume`, `budget` and `types` act on the Worker installed as a service. Also, the Worker runs with less CPU weight than the rest of the computer (`CPUWeight=20`, changeable with `--cpu-weight`), so the owner comes first when the CPU is full. With `--cpu-affinity 2-3`, the Worker and its jobs only use those CPUs.

The test with real cgroups cannot run inside sandboxes (for example, VS Code in Flatpak). From a normal terminal:

```bash
cargo test -p fusion-cli --test phase3b_limits -- --ignored --nocapture
```

### Compiling with Fusion's cache (Phase 4a)

`fusion build` runs your usual build and sends every compiler call through Fusion. It works without a Master or Workers, on a single computer:

```bash
fusion build -- make -j8
# fusion: 330 compilations: 312 from the cache, 18 compiled; 12 other compiler calls (linking, checks) ran as usual
```

- **How:** it puts links named `cc`, `gcc`, `g++`, `c++`, `clang` and `clang++` at the front of `PATH`, plus those in `PATH` with a version or platform in their name (`gcc-12`, `clang++-18`, `x86_64-linux-gnu-gcc`), so it works with make, autotools, Meson and Ninja, even if the Makefile sets `CC = gcc`. With CMake, which saves the compiler path when it configures, use the launcher: `cmake -DCMAKE_C_COMPILER_LAUNCHER="fusion;cc" -DCMAKE_CXX_COMPILER_LAUNCHER="fusion;cc" …`. It can also be called directly: `fusion cc gcc -O2 -c foo.c -o foo.o`.
- **When it helps:** when `make` thinks something must be recompiled that was already compiled the same way: after `make clean`, when switching branches and back, when undoing a change or going back to earlier options.
- **A safe result:** the fingerprint of each file includes its preprocessed code (all headers), the exact compiler (its binary) and the options, so a change in any header never reuses an old result. Only compilations without errors are stored; warnings are shown again.
- **With ccache, sccache, distcc or icecc installed:** if their links (`gcc`, `cc`…) are in `PATH`, Fusion skips them and uses the real compiler, so the fingerprint changes when the compiler is updated.
- **It never breaks the build:** linking, `-E`, options that create extra files (`--coverage`, `-gsplit-dwarf`, `-save-temps`…) or any problem in Fusion make the compiler run as is.
- **The cache:** it lives in `~/.cache/fusion/cc` (or in `FUSION_CACHE_DIR`), up to 5 GiB (`FUSION_CACHE_SIZE=10G`); what has gone unused longest is deleted first. `fusion cache stats` and `fusion cache clear`. With `FUSION_DISABLE=1` it is not used, and with `FUSION_DEBUG=1` you see what it does with each file.

### Compiling a unit on another computer (Phase 4b)

The Worker only accepts compilation units if its owner allows it:

```bash
fusion worker join --compile-units      # needs bubblewrap (bubblewrap package)
```

Units are compiled with **the compiler of the Master's computer**, which travels packed with its libraries and runs in a bubblewrap sandbox with no network, with that package as its only file system and within the Worker's limits. So every node uses exactly the same compiler, whatever its distribution.

On the Master's computer:

```bash
fusion toolchain pack gcc                 # once per compiler version
fusion unit compile --node <worker> --check -- gcc -O2 -g -c foo.c -o foo.o
# Compiled on <worker>: 22 ms in the compiler, 71 ms in total.
# Identical to a local compilation of the same unit (5336 bytes).
```

`--check` also compiles the same unit locally and compares the two objects byte by byte. If the Worker has no sandbox (bubblewrap not installed or user namespaces turned off), it says so at start and the Master explains it when asked for a unit. For now only GCC compiles on other computers; with Clang the local cache works.

To know how long a Worker takes against this computer with the same compiler (without assuming anything about its hardware):

```bash
fusion unit calibrate --node <worker>
# This machine: 0.44 s
# <worker>: 1.24 s
# <worker> takes 2.8× as long as this machine with the same compiler.
```

Both machines compile the same reference unit, generated by Fusion. The Master keeps the Worker's time for placing units.

### Spreading a build across computers (Phase 4c)

On the Master's computer, with Workers that accept units (`--compile-units`):

```bash
fusion build -- make -j24
# fusion build: the Master on this machine distributes the build (--local to compile only here).
# fusion: 36 compilations: 0 from the cache, 36 compiled (20 here, 16 on t410)
```

If a Master is running on the same computer, `fusion build` asks it where to compile each file. The first time it sees a compiler, the Master packs it and measures each computer with the reference unit, without assuming anything about its hardware. Then it places units with an algorithm that learns from the real times and remembers what it learned across Master restarts. At the end of the build, a free slot can compile a copy of the slowest unit (the first result wins). The objects are identical to those of a local compilation. If something fails (a Worker disconnects, the Master does not answer), that file is compiled here: the build never breaks. A `-j` around the sum of the threads of all computers is a good choice. `fusion build --local` compiles only on this computer.

**From another computer.** A computer with its Worker running can also launch builds, if the Master allows it:

```bash
fusion nodes allow-build x280          # on the Master (deny-build takes it away)
fusion build -- make -j16              # on the X280, with `fusion worker join` running
# fusion build: the Worker on this machine sends the build to its Master, which distributes it if this node may launch builds (--local to compile only here).
```

The Worker hands each unit to the Master over its usual mTLS connection (nothing new to open) and sends its packed compiler once. Its own share is compiled on that same computer and the rest goes to the other Workers that accept units; it never receives its own units as a Worker. Without permission, the whole build is compiled on that computer and the Worker says why. Packages from other computers are kept apart on the Master (`toolchains/received/`, 8 GB at most) and are never used for its own builds. Give this permission only to computers you trust as much as the Master's: the compiler they send runs in the other Workers' sandbox. `fusion build` must run as the same user as the Worker.

**Who compiles.** Units only go to **Workers connected with `--compile-units`**. The Master's computer does not compile other computers' units just for being the Master: for the ASUS to help the X280's builds, also start a Worker on the ASUS, with its own data directory, and pair it like any other:

```bash
fusion master pair                                                     # on the ASUS, in one terminal
fusion worker join --compile-units --data-dir ~/.local/share/fusion-worker   # on the ASUS, in another
```

That Worker gets no units from builds launched on the ASUS itself: it would share the same processors with them. Fusion recognizes it by the system's `machine-id`. If two cloned computers share a `machine-id`, `FUSION_MACHINE_ID` gives them different identities. Each Worker compiles as many units at once as it has processors, or fewer if its CPU limit for jobs is lower (`--max-job-cpus`).

If no other computer can help a build, the Master says so once in its output and the `fusion build` summary explains what to do. The units are compiled on the computer that launched the build without waiting for their turn. From another computer, for a few seconds the Master is not even asked, so as not to pay a network round trip per file.

**How many `-j`.** If there are Workers that can help, `fusion build` says how many units can compile at once and passes it to the build in `$FUSION_JOBS`: `fusion build -- sh -c 'make -j$FUSION_JOBS'` uses them all.

**On slow networks.**
- Units from another computer go to the Master over an mTLS connection separate from the heartbeat and job one.
- They travel compressed against an earlier unit of the same build. They repeat almost all headers: with Git they take a fifth of the size.
- The Master measures how fast they arrive. If a unit would take longer to arrive than to compile on the computer, it is compiled on the computer. On a very bad network, the build takes as long as without help, not several times longer.
- The Master keeps the Workers' results in its shared cache: what one computer already compiled is not compiled again for another.

**Hits without preprocessing.** After compiling a unit, Fusion remembers which files it used, as `stat` sees them. If none changed by the next build, it takes it from the cache without preprocessing it, with the same `.o` and the same `.d`. This does not apply to units that use `__DATE__`/`__TIME__` or that have files changed in the last few seconds. The summary says how many came out this way.

**New units without preprocessing (depend mode).** A unit never compiled on the computer is compiled directly, and the list of its files comes from the `.d` of that same compilation instead of preprocessing it first. Only locally. With `-MMD` (as in Git) the unit is compiled with `-MD` and Fusion writes the build's `.d` without the system headers, identical to the one the compiler would write; not with `-MG`.

**Preprocessing on the Worker (part 4g).** In a distributed build, a unit that was already compiled and has a changed file (after a `git pull`, for example) can travel as the files it comes from, and the Worker preprocesses it with the computer's compiler. So the slow computer does not have to preprocess it. It is only sent this way if the Worker cannot pick a different file from the one the computer would; if it lacks one, it fails and the unit is preprocessed on the computer. Headers travel only once: what is sent is compressed against the files already sent. Since the computer no longer preprocesses, `fusion build` gives it more units at once (`$FUSION_JOBS` 1.5 times the slots). The summary says how many were preprocessed on a Worker.

**Expensive units first.** `fusion build` remembers what each build compiled in that directory. In a distributed build, the expensive units that must be recompiled (at least twice the median and one second) start right away, even if `make` asks for them at the end; when `make` gets to them, it finds them in the cache or waits for them to finish. Nothing is ever compiled twice, and no result from other code is used: the result enters the cache with the fingerprint of what was really compiled.

The machine that builds compiles again 1 in 32 of the units that come from another machine and compares the objects byte by byte. If one differs, it says so and uses its own. `FUSION_VERIFY=0` turns it off and `FUSION_VERIFY=1` checks every unit.

With `FUSION_TIMINGS=1`, `fusion build` also says where the units' time went (preprocessing, looking up the cache, waiting for the Master, compiling here or on a Worker and, by difference, the network and the queue). `bench/bench.sh` measures a Git or AWS-LC build without Fusion, with an empty and a full cache, and distributed (single-computer cases with `-j` equal to their threads, `LOCAL_JOBS`, and the distributed one with `JOBS`). Measured results: [docs/en/compilation-results.md](docs/en/compilation-results.md).

### Compiling while you edit (Phase 4d)

```bash
fusion build -- make -j16     # once, so Fusion knows which files each unit comes from
fusion watch                  # in another terminal, in the same directory
# Watching 12 directories for the 412 units of the last build. Ctrl+C to stop.
# 3 unit(s) ready in the cache: builtin/log.c, revision.c, log-tree.c.
```

`fusion watch` watches the project's directories. When you stop saving for a second, it compiles in the background the units that use the changed files, the most expensive first, at the lowest priority (`nice 19`) and, if there is a Master, on its Workers too. The next `make` finds them in the cache. While a `fusion build` runs it starts nothing new, and on battery it stops (`--on-battery` to keep going). If you edit a file again while it compiles, that work is thrown away: the build never gets an object from an earlier version. If an edit adds an `#include`, `fusion watch` also watches that header from the moment it compiles the unit, even in a new directory. `--local` compiles only on this computer. If the system runs out of inotify watches, it says so and explains how to raise the limit.

**With Workers that preprocess (part 4g), they do the work.** After a `git pull`, `fusion watch` waits until the files have been still for 3 s and sends each unit as the files it comes from. The Workers preprocess and compile it, and the result is stored the way the build will ask for it (with its `.d`), so `make` finds it without preprocessing. This computer only gathers the files, and keeps as many units going at once as a build does.

### See the cluster in a browser (Phase 6)

```bash
fusion master start --dashboard          # or --dashboard 127.0.0.1:50055
# Dashboard: http://127.0.0.1:50055/
```

Open that address in a browser on the Master's machine. The Overview screen shows the machines and their state, CPU and memory (what each machine has, Fusion's budget and the machine's real use), running and queued jobs, the cluster topology with each link's activity, and the compilation units each Worker has done. It updates every 2 s. It is read-only and, for now, listens only on this machine (`127.0.0.1` or `[::1]`); viewing it from another machine comes with the VPN (B1). Whatever Fusion does not measure shows as "no data", never as zero. Charts and counters are kept in memory from when the Master starts (up to 2 h). The other sections are designed in [docs/en/dashboard.md](docs/en/dashboard.md) and come later.

Each Worker can also have its own panel, on the machine it runs on (it works on machines without a Master too):

```bash
fusion worker join …                     # Worker panel, always on: http://127.0.0.1:50056/ (--no-dashboard turns it off)
```

It shows its state and its Master, pauses or resumes it, changes its budget, lists its recent jobs with their output, empties its local cache and shows how it was started. At the bottom of the sidebar, the **Panel** selector switches between the Master's dashboard ("Administration") and the Worker's when both run on the same machine. More in [docs/en/dashboard.md](docs/en/dashboard.md#510-worker-panel).

## 10. Contributing

Contributions, ideas and criticism are welcome. Before starting, read [ROADMAP.md](ROADMAP.md) (in Spanish) to see which phase the project is in, and [CONTRIBUTING.en.md](CONTRIBUTING.en.md) for the rules.

## 11. License

GNU General Public License v3.0 or later (GPL-3.0-or-later). Full text in [LICENSE](LICENSE).
