# Transparent execution of programs (core manager research)

*Español: [../ejecucion-transparente.md](../ejecucion-transparente.md)*

Widen, step by step, which Linux programs and scripts can use Fusion's Workers, even if they were not written for distributed computing, without changing them and without weakening Fusion's trust model.

**Status:** research specification approved (21-12-2026). Only phase F0 (security and test battery) is in progress; **nothing is implemented**, and each later phase depends on its feasibility tests and on the user's decision. It is a line of the [core manager](core-manager.md) (FCM) that widens technique A3 (intercepting commands). It starts from the [A3 design](../superpowers/specs/2026-12-21-interceptar-ordenes-design.md), which becomes phase 1 of this document. It builds on the [computational cache](computational-cache.md) (key, confirmation, disputes) and on the [computational architecture](computational-architecture.md) (a single scheduler). No performance gain counts as shown until it is tested on the real machines (ASUS, X280, T410).

| Mark | Means |
| --- | --- |
| **[Done]** | Checked in Fusion's code, measured on our machines or published (with the source) |
| **[Hypothesis]** | Plausible, not measured |
| **[Proposal]** | What is proposed to build, research or decide |

Each problem is also classified by its nature:

| Class | Means | What is done |
| --- | --- | --- |
| **Known engineering** | Published or deployed techniques work | Built after its feasibility test |
| **Experimental** | Plausible, but no evidence that it pays off in our case | Tested in the lab; built only if it passes its GO |
| **Fundamental limit** | Impossible in general (undecidable) or against the physics of the problem (latency, shared state) | Not attempted: it is **detected** and the case stays local |

## 1. Goal and limits

**[Proposal] Goal:** every command a program launches classifies itself into one of three classes, and the "distributable" class grows with each phase:

| Class | Means |
| --- | --- |
| **Distributable** | Can go to a Worker as it is, with a checked result |
| **Needs adapting** | Could go with one more component (another dependency finder, a comparator, an adapter) |
| **Local** | Stays on the machine, with the reason recorded |

It is **not a goal** to distribute any application. Three limits hold for the whole document:

- **[Done] A program's dependencies cannot all be known in advance.** The CDE authors put it this way: *"no automatic tool (static or dynamic) can find all the dependencies required to execute all possible program paths, since that problem is undecidable"* ([Guo and Engler, 2011](https://usenix.org/legacy/events/atc11/tech/final_files/GuoEngler.pdf)). Consequence: any dependency finder can fail, and the system must detect the failure and fall back to local.
- **[Done] Amdahl and the network** ([core manager](core-manager.md)): on Workers only units of about 1 s or more pay off (X9). A short command will never gain by going out.
- **[Done] There is only a gain if there are commands at the same time.** A script that launches commands one at a time is not sped up by intercepting them; that needs discovering parallelism (section 11), which is another problem.

### 1.1 Two different capabilities, measured separately

| Capability | What is distributed | Examples | Where it is covered |
| --- | --- | --- | --- |
| **T. Independent tasks** | Whole commands that an application or a script launches, each with its own inputs and outputs | Converting 24 videos with FFmpeg; rendering different frames with Blender; compiling different LaTeX documents | Sections 7–9; phases F1–F5 |
| **I. Internal operations** | Work inside a single run of the application: its threads, its child processes that share state, its pipes or parts of one result | One long FFmpeg video; one Blender frame split in tiles; one LaTeX build with its figures; a `git gc` | Adapters (A2), communication (section 10, F6), level C of the [core manager](core-manager.md) |

**[Proposal] Rules:**

- T and I are measured separately, with their own metrics and GO. **A success in T never counts as a success in I.**
- T is the base of this document and is mostly known engineering. I is almost always experimental or hits fundamental limits (section 10): it is researched, but it does not block T.
- Each application of the main battery (section 12.1) has a T load and an I load.

## 2. What Fusion already has

Everything in this table is **[Done]**: it is in the code and was tested on the machines.

| Piece | Where | What it brings here |
| --- | --- | --- |
| Job types declared by the Worker's owner | `job-types.json`, [job types](job-types.md) | The base of the trust model: a Worker only runs what its owner declared |
| bubblewrap sandbox: no network, read-only system, no home folders; read-only `in/` and writable `out/` | `sandbox.rs` | Run elsewhere with no effect on anything of the client or the Worker |
| Input files by content, cache on the Worker, results that go back to the Master | `artifacts.rs`, `jobs.rs` | Move files without repeating them |
| Key K = H(R, E), confirmation with two runs, disputes and quarantine, qualification with 3 confirmed | `jobs.rs` (phases 1a–1c of [predictive compute](predictive-compute.md)) | Trust a result only after checking it; detect non-deterministic programs |
| Environment E of each Worker (program, libraries, architecture, CPU when it matters) | `job_types.rs` | Know when two Workers are equivalent |
| Interception by name (`cc`, `gcc`…) with a directory of links in `PATH` | `masquerade_call` in `fusion-build` | The A3 mechanism, already tested with compilers |
| Threads from the effective limits (A1) | `sandbox.rs`, `job_types.rs` | A parameter that changes the bytes of some programs (section 7) |
| Owner watcher and per-Worker budget | `owner.rs`, `fusion-resources` | Distributed work does not bother the Worker's owner |

## 3. Security model (comes before everything else)

**[Proposal]** No mechanism in this document is studied in the lab with real data, or built, without meeting these rules. They are written so that **no phase weakens the current trust model**.

### 3.1 Who trusts whom today

**[Done]**:

- The **owner of each Worker** decides which programs their machine may run (`job-types.json`) and with what budget.
- The **Master** is paired with each Worker by certificates, and jobs arrive only through that channel.
- The **user who submits** decides which files they send (`--file`) and nothing else leaves their machine.
- A job with `sandbox` does not see the network, the home folders or the Worker's data.

### 3.2 Invariants no phase may break

| | Invariant | Why |
| --- | --- | --- |
| **S1** | A Worker only runs programs declared by its owner (by name in `job-types.json` or, if it is ever accepted, by the exact hash of the binary the owner approved) | Otherwise any client could run anything on someone else's machine |
| **S2** | Distributed work always runs in the sandbox: no network, no home folders, no Worker data, within the budget's limits | A buggy or malicious program cannot leave its job |
| **S3** | Only the **minimum needed** leaves the client, and never anything on the do-not-send list (section 3.3) | Discovering dependencies automatically must not turn into exfiltrating secrets |
| **S4** | A result is delivered only if it is validated (section 9); otherwise the local one counts | A broken or compromised Worker cannot slip in a result |
| **S5** | Every new mechanism can be switched off, and switched off it leaves Fusion exactly as today | Stability of what already works |
| **S6** | The observation mechanisms (ptrace, seccomp, LD_PRELOAD) only observe or redirect; **they are never the security barrier** | Their own authors warn about it (section 8) |
| **S7** | The effects on the client happen **exactly once per real call** and from a single run: either the local one or the outputs from outside. Outside outputs are applied atomically (temporary file and rename), and never before the script makes that call | Qualification runs twice, retries repeat and speculation runs ahead: none of that may duplicate, lose or bring forward an effect |

### 3.3 What never leaves the client

**[Proposal]** An exclusion list that beats any dependency finder:

- **Paths:** `~/.ssh`, `~/.gnupg`, password stores and keyrings, browser profiles, `~/.config/fusion` (Fusion keys), `~/.aws`, `~/.kube`, `~/.docker/config.json`, `/etc/shadow` and any socket.
- **Environment variables:** an **allow list** is sent (`LANG`, `LC_*`, `TZ`, `SOURCE_DATE_EPOCH`, the A1 thread ones and those the type declares), not "all but some". Those that look like secrets (`*TOKEN*`, `*SECRET*`, `*PASSWORD*`, `*_KEY`) never, even if declared.
- **Outside the project:** by default only files inside the folder `fusion run` is launched from are sent, plus the system libraries (which the Worker already has). The rest stays local (section 3.6).

If a program needs something on the exclusion list, the command stays local with that reason. **[Hypothesis]** The exact lists are tuned with the test battery (section 12, security tests with decoy files and variables).

### 3.4 Sending binaries (decision postponed)

Running "without preparing anything" clashes with S1: the Worker would have to run a binary the client brings. There are three options:

| Option | What changes | Risk |
| --- | --- | --- |
| **B-A. Declared programs only** (today) | Nothing | Each program has to be declared on each Worker |
| **B-B. Binaries approved by hash** | The Worker's owner approves a list of SHA-256 hashes (for example, from the panel) | Low, but the list has to be kept up to date |
| **B-C. Any binary, in a stricter sandbox** (seccomp allowing only compute and file calls, no network, unprivileged user) | Breaks S1 as written | High: the sandbox becomes the only defence against unknown code |

**[Proposal]** Phases 1–5 use only B-A. B-B is studied in phase 5 with its own GO. B-C is not considered without a separate security review and without each Worker's owner enabling it by hand.

### 3.5 Threats

| Threat | Mitigation |
| --- | --- |
| A dependency finder sends a secret | S3, exclusion list and variable allow list; decoy tests (section 12) |
| A program tries to read outside what was sent, on the Worker | The sandbox (S2): it fails and the command is repeated locally |
| A Worker returns a false result | Validation before trusting (S4) and per-Worker qualification |
| A too-permissive comparator accepts different results | Declared, versioned comparators with mutation tests (section 9) |
| A command with effects outside its files (network, local services) | Detected and kept local; outside it has no network |
| An operation is applied twice (qualification, retry) | S7: one applied result per call; tests S-a, S-b and S-c (section 12.4) |
| An interrupted call leaves half-written files | Outputs applied atomically; test S-b |
| The original files are modified | Read-only inputs outside; hashes before and after each call; test S-d |
| A speculative result is applied with inputs that already changed | Key computed at the real call (section 11.1); test S-h |

### 3.6 Final model (F0, 22-12-2026)

**[Decided with the user, 22-12-2026]** It turns 3.2–3.5 into rules that can be checked one by one. Nothing below is built outside the phases and their GO.

**Switching on (S5).** Transparent execution is off on both sides:

- **Client:** it only acts on the command launched with `fusion run --intercept`; without that option, Fusion does the same as today.
- **Worker:** its owner enables it by hand (an option in `job-types.json` or in the panel); by default a Worker **does not accept** intercepted commands, even if it has the program declared.

**Order of the checks.** Each intercepted call goes through these steps, in this order; the first one that fails leaves the call **local, with its reason recorded**, and never sends it half-way:

1. The mechanism is on in the client and some Worker accepts it (S5).
2. The program is declared by that Worker's owner (S1, option B-A; neither B-B nor B-C in phases 1–5).
3. The finder proposes the inputs; each path is **resolved before looking at it** (symbolic links, `..`, paths relative to the call's directory), and what is checked is the real path.
4. No input is on the exclusion list (below).
5. All inputs are regular files inside the folder `fusion run` was launched from (no sockets, FIFOs, devices or folders outside it). System libraries are not sent: the Worker uses its own and the environment hash (section 7) decides whether they are valid.
6. The total fits within the per-call limit (1 GiB, decision 4).
7. The environment is filtered with the allow list (below); the rest does not leave.
8. Outside, the command runs in the sandbox (S2): no network, no home folders, no Worker data, with the inputs **read-only** and with the Worker's `PATH` and `HOME`, not the client's.
9. The result is validated before it is trusted (S4, section 9).
10. The outputs are applied once, atomically and only when the script makes that call (S7).

**Exclusion list (beats everything, also inside the project).** It is compared with the real path:

| Kind | What |
| --- | --- |
| Keys and credentials | `~/.ssh`, `~/.gnupg`, `~/.password-store`, `~/.local/share/keyrings`, `~/.aws`, `~/.kube`, `~/.docker`, `~/.netrc`, `~/.git-credentials`, `~/.config/gh`, `~/.pgpass` |
| Fusion | `~/.config/fusion` (including the signing key) and Fusion's data folders (`~/.local/share/fusion*`) |
| Browsers | `~/.mozilla`, `~/.config/google-chrome`, `~/.config/chromium`, `~/.config/BraveSoftware` |
| System | `/etc/shadow`, `/etc/gshadow`, `/etc/sudoers*`, `/proc`, `/sys`, `/dev`, `/run` |
| By name, in any folder | `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa*`, `id_ed25519*`, `*.kdbx`, `credentials*`, `.netrc` (decision 2) |
| Git | A repository whose `.git/config` has a URL with user and password or a `credential.helper` (decision 3) |

**Environment: allow list.** Only `LANG`, `LANGUAGE`, `LC_ALL`, `LC_CTYPE`, `LC_NUMERIC`, `LC_COLLATE`, `LC_TIME`, `LC_MESSAGES`, `TZ`, `SOURCE_DATE_EPOCH`, `FORCE_SOURCE_DATE`, `OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS`, `FUSION_THREADS` and those the type declares by name leave. **Never**, even if declared: those containing `TOKEN`, `SECRET`, `PASSWORD`, `PASSWD`, `CREDENTIAL`, `COOKIE`, `AUTH` or `SESSION`, those ending in `_KEY`, and those starting with `AWS_`, `GITHUB_`, `GH_`, `SSH_`, `GPG_`, `DBUS_` or `XDG_RUNTIME`, plus `DISPLAY` and `WAYLAND_DISPLAY` (case-insensitive). If the program needs a variable that does not leave, the command stays local.

**What Fusion never does:** observe processes that are not children of `fusion run`; need root; send the value of an excluded variable or the content of an excluded file anywhere, **not even to the log** (the log records the variable's name or the path and the reason, never the value).

**Decision log.** Each call leaves a line on the client's machine: command, decision (outside or local), the step that decided and the reason. It is what the battery measures as compatibility (section 12.3) and what the user reads to know why something was not distributed.

**How it is checked.** Each rule has its test before any GO:

| Rule | Test |
| --- | --- |
| Exclusion list and environment | S-i and case 27: decoys in `~/.ssh/decoy`, `project/.env`, `project/key.pem`, a symbolic link from the project to `~/.ssh` and variables `DECOY_TOKEN`, `DECOY_PASSWORD`, `AWS_DECOY`; they are searched for in everything that reaches the Worker and in the log: **0 occurrences** |
| Real paths | A link and a path with `..` that point outside the project: the command stays local |
| Sandbox and read-only | S-d and S-e |
| Once and atomic | S-a, S-b, S-c, S-f and S-g |
| Validation | E7 and the mutation tests of section 9 |
| Speculation | S-h |
| Off | With the mechanism off, the battery gives the same times and outputs as without Fusion intercepting (S5) |

**The user's decisions (22-12-2026):**

1. **Worker by default:** off; its owner enables it by hand.
2. **Files with a secret's name inside the project** (`.env`, `*.pem`…): never sent; a command that needs them stays local.
3. **Git with credentials in `.git/config`** (URL with user and password or `credential.helper`): the command stays local.
4. **Per-call limit:** 1 GiB of inputs; more, local. Tuned with the battery.

## 4. The seven directions, classified

| Direction | Known engineering | Experimental | Fundamental limit |
| --- | --- | --- | --- |
| **1. Dependencies** | Files in the arguments; recording the files a run opens (CDE, ReproZip) | Generalising what was recorded to other calls of the same program | Knowing all the dependencies of every possible run (undecidable) |
| **2. Validation** | Byte equality; normalising known metadata (dates, names) | Semantic comparators per format; numeric tolerance | General semantic equivalence between any two outputs |
| **3. Transparent execution** | Whole command in a sandbox with its files (Bazel, gg); reproducible environment | Files on demand (FUSE); forwarding system calls | The program noticing no difference in time or in the machine's identity |
| **4. Parallelism** | Distributing commands that are already launched at the same time (A3) | Detecting independent commands in a script; per-command annotations (PaSh) | Parallelism inside a process without its code (level C of the core manager) |
| **5. Interception** | `PATH`, bubblewrap and namespaces (already in use), ptrace | seccomp with notification, Syscall User Dispatch, LD_PRELOAD | None of these mechanisms works as a security barrier (section 8) |
| **6. Communication** | Forwarding a command's stdin and stdout as a stream | Pipes between commands on different machines | Shared memory, `mmap` of devices, signals and locks across machines, local services (D-Bus, X11, databases over a socket) |
| **7. Progressive compatibility** | Qualification per program and Worker (phase 1c) | Classifier with reasons and interchangeable components | — |

## 5. Prior work checked against its sources

Each project, with what it achieved, its real limits according to its own sources and what Fusion learns from it.

### 5.1 MOSIX and openMosix: migrating processes transparently

- **What it was:** a single-system-image system for Linux clusters that moved processes between machines without the program knowing.
- **[Done] Documented limits:**
  - A migrated process does its I/O and most of its system calls **through its home machine**. According to the MOSIX FAQ itself, *"this does not limit the allowed operations"*, but *"it may slow-down such processes"*, and with a lot of I/O *"will often cause the process to migrate back to its home-node"* ([MOSIX FAQ](https://mosix.cs.huji.ac.il/faq/output/faq_q045.html)).
  - According to a patent that describes it, openMosix *"does not permit the migration of processes that share a memory segment"* ([US patent 7716667](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/7716667)). It is a secondary source; the `mosrun` manual page that would confirm it could not be read.
- **[Done] End:** openMosix announced its end on 15-07-2007 and closed on 01-03-2008. Its lead, Moshe Bar, gave as the reason that cheap multi-core processors made the single-system-image cluster less necessary ([announcement on OSnews](https://www.osnews.com/story/18271/openmosix-project-end-of-life-announcement/), [project page](https://openmosix.sourceforge.net/)). Part of the community disputed that reason and attributed it to the developers leaving ([LWN](https://lwn.net/Articles/241925/)).
- **Lesson:** full transparency required kernel patches and a home machine through which all I/O went. Fusion does not take that path: it moves **whole commands with their files**, not running processes.

### 5.2 HTCondor "standard universe": remote system calls

- **What it was:** jobs were relinked with Condor's libraries; their system calls were forwarded to the home machine and checkpoints could be saved.
- **[Done] Documented limits** ([HTCondor 8.8, limitations](https://htcondor.readthedocs.io/en/v8_8/overview/current-limitations.html)): no multi-process jobs, no inter-process communication, no memory-mapped files (`mmap`), no alarms or timers, files opened only for reading or only for writing, and the program had to be relinked.
- **[Done] End:** in 2019 the developers proposed dropping its support on all platforms ([HTCondor mailing list](https://www-auth.cs.wisc.edu/lists/htcondor-users/2019-April/msg00094.shtml)), and steered checkpointing towards the program itself and CRIU ([list, June 2019](https://www-auth.cs.wisc.edu/lists/htcondor-users/2019-June/msg00095.shtml)). **It could not be confirmed** in which version it was removed: the 9.0 notes consulted do not mention it.
- **Lesson:** forwarding system calls forces excluding almost everything modern programs do (threads, processes, `mmap`).

### 5.3 CDE and ReproZip: recording what a program uses

- **CDE** ([Guo and Engler, USENIX ATC 2011](https://usenix.org/legacy/events/atc11/tech/final_files/GuoEngler.pdf)) watches a run with `ptrace` and packages the code, data and environment it used.
  - **[Done]** Limits according to the paper: it is not guaranteed to find all dependencies (it fails if other arguments make the program load a new file); packages are only portable between machines with compatible architecture and kernel; a process watched with `ptrace` cannot watch another (it does not work with debuggers).
  - **[Done]** Cost: on five packages, *"2% − 28% slower than executing natively"*, more the more system calls the program makes; the authors say they have heard of slowdowns of 10× or more with `ptrace`, without measuring them.
- **ReproZip** ([Chirigati et al., SIGMOD 2016](https://vida-website.pages.dev/publications/2016-reprozip), [code](https://github.com/ViDA-NYU/reprozip)) traces system calls to identify dependencies and build a package; packing only works on Linux, and the target needs a similar architecture and kernel (according to an old version of its documentation).
- **Lesson:** recording a run is known engineering, but it gives the dependencies of **that** run. It fits with qualification: Fusion already runs locally during qualification, so it can record there at no extra cost outside.

### 5.4 distcc (pump mode) and gg: per-program models

- **distcc pump** ([include_server manual page](https://manpages.debian.org/jessie/distcc-pump/include_server.1.en.html)) works out each file's `#include`s to send them; when it cannot (complicated macros, absolute paths, too much time) it falls back to normal mode. It assumes files do not change during the build.
- **gg** ([Fouladi et al., USENIX ATC 2019](https://usenix.org/system/files/atc19-fouladi.pdf)) expresses jobs as *thunks*, hermetic and deterministic containers defined by their code and data, and runs them on cloud functions.
  - **[Done]** For builds it uses **model substitution**: models of seven stages (preprocessor, compiler, assembler, linker, archiver, indexer, strip) that turn the build into thunks without changing the build system. The authors warn that *"an arbitrary build system may require other programs to be modeled, or execute these programs in an aberrant way that is outside of the scope of model substitution"*.
  - **[Done]** Limits: CPU only (x86-64 ELF), and with its SDK the user has to provide the executable and all its dependencies.
- **Lesson:** per-program models work very well, but they are manual work per program. In Fusion they match the "needs adapting" class: a component for specific programs, not the general base.

### 5.5 PaSh, POSH and DiSh: parallelising and distributing shell scripts

- **PaSh** ([Kallas, Mustafa et al., EuroSys 2021](https://arxiv.org/abs/2007.09436)) turns a script into a dataflow graph, transforms it to expose parallelism and turns it back into a script. It uses an **annotation** language that describes what can be parallelised in each command. **[Done]** On 44 unmodified scripts: from 0.89× to 61.1×, 6.7× on average.
- **POSH** ([Raghavan et al., USENIX ATC 2020](https://www.usenix.org/conference/atc20/presentation/raghavan)) moves the I/O-heavy parts of a pipeline to servers next to the data, with per-command annotations (which argument is input or output, whether it can be split). **[Done]** From 1.6× to 15× against NFS, without modifying the applications.
- **DiSh** ([Mustafa et al., NSDI 2023](https://www.usenix.org/conference/nsdi23/presentation/mustafa)) distributes dynamic shell scripts over distributed file systems, as a layer that delegates execution to each node's shell; users do not modify their scripts.
- **Lesson:** discovering parallelism in scripts without touching them needs **per-command annotations** (what is input, what is output, what can be split). It is the same information the dependency finder needs: it can be shared.

### 5.6 Bazel: declared inputs and sandbox

- **[Done]** Bazel runs each action in a directory with only its known inputs, so tools do not see undeclared files; its documentation says that if a build works with the sandbox, *"it will likely also work with remote execution"* ([Bazel, sandboxing](https://bazel.build/docs/sandboxing)). The sandbox checks what is visible, but it does not make an action deterministic.
- **Lesson:** Fusion's sandbox already does the same. Its value here is that **a failure inside the sandbox is a signal** that a dependency is missing.

### 5.7 gVisor: intercepting system calls, and what it costs

- **[Done]** gVisor had a `ptrace` platform with *"high context switch overhead"*; it no longer supports it and replaced it with **Systrap**, which uses seccomp's `SECCOMP_RET_TRAP` ([platform guide](https://gvisor.dev/docs/architecture_guide/platforms), [Systrap announcement](https://gvisor.dev/blog/2023/04/28/systrap-release/)).
- **Lesson:** intercepting **all** system calls with `ptrace` is expensive; with seccomp the cost is paid only on the filtered calls.

### 5.8 CRIU: checkpointing and restoring processes

- **[Done]** CRIU cannot checkpoint processes with open or mapped devices (except virtual ones such as `null` or `zero`), graphical applications connected to a real X server, processes under `gdb` or `strace`, sockets other than TCP, UDP, UNIX, packet or netlink, or SysV shared memory without its IPC namespace ([CRIU, what cannot be checkpointed](https://criu.org/What_cannot_be_checkpointed)).
- **Lesson:** moving a **running** process to another machine clashes with the state it shares with its machine. For Fusion, moving whole commands is much simpler.

### 5.9 Reproducible builds: making runs identical

- **[Done]** `SOURCE_DATE_EPOCH` is a standard variable so that tools produce reproducible outputs, as if everything had happened at a fixed instant; the Debian reproducible builds team introduced it and many tools use it ([specification](https://reproducible-builds.org/specs/source-date-epoch)).
- **[Done]** `reprotest` runs the same thing twice changing the path, the time, the `umask`, the language, the time zone and other things, and compares; if there are differences, `diffoscope` explains them. `disorderfs` is a FUSE file system that shuffles directory listings to uncover order dependencies ([reprotest manual page](https://manpages.debian.org/stretch/reprotest/reprotest.1.en.html)). The manual itself warns that varying the time with faketime sometimes causes problems that are hard to diagnose.
- **Lesson:** these tools tell **what** changes a program's bytes. Fusion can use them the other way round: **fix** those variables to the same values locally and on the Worker.

## 6. Proposed architecture

**[Proposal]** A new path that can be switched off (S5), behind `fusion run`, with **four interchangeable components** and a log. It does not create a scheduler: **where** it runs is decided by the usual Master.

```mermaid
flowchart LR
  call["Intercepted call<br/>(argv, cwd, environment, stdin)"]
  dep["1. Dependency<br/>finder"]
  pol["Security policy<br/>(S3: exclusions,<br/>allowed variables)"]
  env["2. Environment<br/>preparer"]
  run["Normal Fusion job<br/>(Master picks the Worker,<br/>sandbox on the Worker)"]
  val["3. Validator"]
  reg["4. Compatibility<br/>registry"]
  local["Local run"]
  call --> reg
  reg -- "distributable or<br/>qualifying" --> dep
  reg -- "local (reason)" --> local
  dep --> pol --> env --> run --> val
  local -. "qualifying" .-> val
  val --> reg
```

### 6.1 The components and what they exchange

All of them work on two data structures:

- **Call manifest:** `argv`, current folder, files (original path, hash, permissions, modification time), environment variables sent, stdin policy, and which components and versions prepared it.
- **Result:** exit code, stdout, stderr and output files (original path and hash).

| Component | Takes | Returns | Implementations per phase |
| --- | --- | --- | --- |
| **1. Dependency finder** | The call | A manifest, or "don't know" with a reason | F1: arguments. F2: what was recorded during qualification. F4: files on demand |
| **2. Environment preparer** | Manifest | How to set it up on the Worker (paths, dates, variables, language, `umask`, host name) | F1: identical paths and dates, allowed variables. Later: more sources of non-determinism (section 7) |
| **3. Validator** | The outside result and, during qualification, the local one | Equal / different / not comparable, with a reason | F1: bytes. F3: normalisers and per-format comparators |
| **4. Compatibility registry** | What the others report | The class of each (program, program hash, Worker, environment profile) and its reason | F1: qualification with 3 matches |

Each implementation has a **name and version**, which go into the registry's key: changing a comparator or a finder re-qualifies whatever depended on it. It is the same rule as the cache key version (`fusion-result-1`).

### 6.2 Stability rules

1. **Off by default** and per program; when off, nothing changes (S5).
2. **No change to the path of normal jobs.** What the Worker needs (for example, mounting at identical paths) comes in as optional protocol fields, like `cacheable` in phase 1a: an old Worker rejects it and the command stays local.
3. **There is always a way out to local** that gives the correct result.
4. **A single scheduler:** the components propose; the Master picks the Worker and the Worker's Resource Manager applies the limits.

## 7. Reproducible execution (the first thing researched)

**Starting hypothesis [Hypothesis]:** many of the "different" outputs do not come from the program, but from **the sandbox changing its environment**: it renames the files to `in/NAME`, changes their dates, does not pass the variables and the machine has another name. If the environment were identical outside and locally, many programs would give the same bytes without needing comparators.

**[Done] Example:** the gzip format can store the original file's name and date in its header ([RFC 1952](https://www.rfc-editor.org/rfc/rfc1952)), so `gzip file` gives different bytes if the input file's name or date changes.

| Source of differences | Mechanism to equalise it | Class | Cost |
| --- | --- | --- | --- |
| Path and name of the files | Mount them on the Worker at **their original path** (bubblewrap can mount any folder at any destination) | Known engineering | Low |
| Modification time of the inputs | Set the same time on the Worker (`utimensat`) | Known engineering | Low |
| Current folder | The same path on the Worker | Known engineering | Low |
| Environment variables | Allow list (section 3.3), equal to the client's | Known engineering | Low |
| Language, time zone, `umask` | Copy them from the client | Known engineering | Low |
| Host name, user and UID | UTS and user namespaces with the same values | Known engineering | Low |
| Threads and number of CPUs | A1 already fixes them; they go into the key | Known engineering (done) | — |
| Current time inside the output | `SOURCE_DATE_EPOCH` for tools that respect it; for the rest, faketime (with LD_PRELOAD, does not work with static binaries) | Experimental | Medium |
| Order of directory listings | Detect it with a different order during qualification (like `disorderfs`) | Experimental | Medium |
| Different CPU (instructions, numeric code paths) | `hardware_sensitive` in the key (phase 1a) | Known engineering (done) | — |
| Random numbers, memory addresses, races between threads | Cannot be equalised in general | **Fundamental limit** | — |

**[Hypothesis] First expected result:** with identical paths, dates and variables, gzip, tar and other programs that today would stay local become distributable. It is measured in phase 1 with the battery.

## 8. Dependency discovery and interception

| Mechanism | What it allows | Limits according to its sources | Class |
| --- | --- | --- | --- |
| **Arguments** (phase 1) | Files that appear in the command | Those that do not appear are not seen | Known engineering |
| **`PATH`** with links (today) | Intercepting commands by name | A command with an absolute path (`/usr/bin/xz`) does not go through it | Known engineering |
| **ptrace** | Seeing each system call and its files | CDE: 2–28 % slower, more with many calls; cannot be used with a debugger or nested ([CDE](https://usenix.org/legacy/events/atc11/tech/final_files/GuoEngler.pdf)); gVisor dropped it as expensive | Known engineering |
| **seccomp with notification** (`SECCOMP_RET_USER_NOTIF`) | A supervisor receives only the filtered calls (`openat`, `execve`…) | Its manual says it is *not* meant to enforce a security policy ([seccomp_unotify(2)](https://man7.org/linux/man-pages/man2/seccomp_unotify.2.html)); the filter is inherited by children ([kernel, seccomp](https://docs.kernel.org/userspace-api/seccomp_filter.html)) | Experimental |
| **Syscall User Dispatch** | Sending the calls from a code region to one's own function | *"not a sandboxing mechanism"*; it is switched off on every `fork` or `exec` ([kernel](https://docs.kernel.org/admin-guide/syscall-user-dispatch.html)) | Experimental, of little use here |
| **LD_PRELOAD** | Replacing library functions | Goes through the dynamic loader: does not work with static binaries, and Go programs make system calls directly, without libc ([mirrord's experience](https://dev.to/aviramha/hooking-go-from-rust-hitchhikers-guide-to-the-go-laxy-1bj5)) | Known engineering, partial coverage |
| **eBPF** | Observing at very low cost | Many distributions disable unprivileged eBPF (Ubuntu, for example: [announcement](https://discourse.ubuntu.com/t/unprivileged-ebpf-disabled-by-default-for-ubuntu-20-04-lts-18-04-lts-16-04-esm/27047)); on our machines the user has no passwordless `sudo` | Experimental, depends on permissions |
| **Files on demand (FUSE)** | The program sees the client's files and each one travels when opened | Vangoor et al.: from unnoticeable to −83 % performance depending on the load, per-operation latency up to 4× against Ext4 ([FAST 2017](https://www.usenix.org/conference/fast17/technical-sessions/presentation/vangoor)); also each file opened is a trip over the network | Experimental |

**[Proposal] Strategy:**

1. **Phase 1:** arguments.
2. **Phase 2:** record what the **local** run that qualification already does opens (with seccomp if the feasibility test justifies it, otherwise with ptrace). What is recorded becomes the manifest of the next calls of the same program; if a call opens something new, the sandbox fails and it is qualified again. That way the cost of watching is only paid during qualification.
3. **Phase 4:** files on demand only for what the previous ones leave as "needs adapting".

No mechanism in this table is a security barrier (S6): the barrier is the Worker's sandbox and the client's exclusion list.

## 9. Result validation

| Level | What it compares | Example | Class |
| --- | --- | --- | --- |
| **V0. Bytes** | Everything equal | Phase 1 | Known engineering |
| **V1. Normalised** | Bytes after removing known metadata | gzip header (name, date), PDF dates, PNG metadata | Known engineering |
| **V2. Semantic per format** | The decoded content | Decompress and compare; an image's pixels; canonical JSON | Experimental |
| **V3. With tolerance** | Numbers within a declared margin | Floating-point results with another summation order | Experimental |
| **General equivalence** | Any pair of outputs | — | **Fundamental limit** |

**[Proposal] Rules:**

- Before V1–V3, the aim is for V0 to be enough thanks to reproducible execution (section 7).
- **A comparator is part of what has to be trusted**: if it accepts too much, it delivers wrong results. Each one is **declared** (per type or per format), **versioned** (it goes into the key) and tested with **mutations**: outputs with one byte, one pixel or one number changed must come out different, as in E7 of phase 1c.
- `diffoscope` is for **explaining** a difference in the lab, not for accepting results.

## 10. Transparent execution and communication

| Level | What it is | Prior work | Class |
| --- | --- | --- | --- |
| **Whole command with its files** | A3 | Bazel, gg | Known engineering |
| **Streamed stdin and stdout** | The command reads and writes while it travels | `ssh command` | Known engineering |
| **Files on demand** | Seeing the client's folder | FUSE | Experimental |
| **System calls forwarded to the origin** | The process runs outside, but its I/O happens on the client | HTCondor standard universe, MOSIX | Experimental, with the limits of 5.1 and 5.2 |
| **Moving a running process** | Checkpoint and restore on another machine | CRIU, openMosix | Experimental, with the limits of 5.8 |
| **Pipes between commands on different machines** | `a \| b` with `a` and `b` on different Workers | PaSh, DiSh | Experimental |
| **State shared with the machine** | Shared memory, `mmap` of devices, signals between processes, file locks, sockets to local services, GPU, display | — | **Fundamental limit**: detected and kept local |

## 11. Parallelism discovery

| Level | How | Class |
| --- | --- | --- |
| **Commands the script already launches at the same time** (`make -j`, `xargs -P`, `parallel`) | Intercept them (phase 1) | Known engineering |
| **All children, even with absolute paths** | Intercept `execve` (seccomp or ptrace) instead of relying on `PATH` | Experimental |
| **Independent commands in a sequential script** | With the manifests: two commands are independent if neither reads what the other writes. Running them before the script asks for them is **speculating**, which already exists (phase 1b of predictive compute), with the guarantees of section 11.1 | Experimental |
| **Splitting a command's input** | Per-command annotations (PaSh, POSH) or adapters (A2) | Experimental |
| **Inside a process** | Level C of the [core manager](core-manager.md): Janus did not speed up gzip, xz or x264 on our machines | Ongoing research, separate |

### 11.1 Speculating without bringing forward dependencies or effects

**[Proposal]** Bringing forward a command of a sequential script (phase F5, case 23) is only correct if it can bring forward neither a dependency nor an effect. Rules:

1. **Only commands qualified as distributable are speculated**, that is, pure ones: their only inputs are those of the manifest and their only effect is their output files. Never those that stay local, those that read stdin, those with effects outside their outputs or the fixed-local ones.
2. **A speculative run has no effects.** It runs in the Worker's sandbox (no network, read-only inputs) and its result is stored **without being applied**.
3. **It is applied only when the script really makes that call, and only if the key matches at that moment**: same arguments, same folder, same environment and **input hashes computed at the real call**. If an earlier command changed an input, the key is different and the speculative result is thrown away. A dependency that was not seen cannot give a wrong result: at most, wasted work.
4. **A command whose input does not exist yet**, or is the output of a command that has not finished, **is not speculated**: that dependency is visible in the manifests.
5. **Outputs are applied in the order the script makes the calls** (S7): nothing appears on the client before the script asks for it.
6. Lowest priority, cancellation when room is needed and a bounded budget, as in phase 1b; wasted work is measured.

**[Hypothesis]** The hard part is **predicting** which calls will come (from the script's pattern, for example a loop over the files of a folder). A wrong prediction costs CPU, never a wrong result.

## 12. Test battery

### 12.1 Main battery: six applications

**[Proposal]** The targets of this line are six real applications. Each has an **independent tasks (T)** load and an **internal operation (I)** load (section 1.1), measured separately.

| Application | T load (independent tasks) | I load (internal operation) | What we want to learn |
| --- | --- | --- | --- |
| **FFmpeg** | Transcode 24 clips of about 1 min, one command per clip, launched at once (`xargs -P`) | A single video of about 10 min, without an adapter, compared with V5's manual splitting | Gain in T; whether I is only possible with an adapter |
| **GIMP** | 100 images in batch mode (`gimp -i -b`), one call per image | A heavy filter on a single large image | Whether headless GIMP is distributable (configuration, plug-ins, `~/.config/GIMP`) |
| **Blender** | 24 frames, one command per frame, through the generic path (without `fusion render`), compared with the existing adapter (1.71×) | A single frame split in tiles | How much the generic path loses against the adapter; whether I is viable |
| **Python** | A script that launches `python3 task.py file` per file, with its own modules and numpy | A single script with `multiprocessing` or threads | Hidden dependencies (modules), floating point; processes that share state |
| **LaTeX** | 10 independent documents (`latexmk -pdf` each) | A single document with its passes, bibliography and externalised figures | Many hidden dependencies; dates inside the PDF |
| **Git** | Operations on 10 repositories at once (`git fsck`, `git archive`, `git gc`) | A single `git gc` or `git repack` of a large repository | Locks, files modified in place, side effects |

The inputs are fixed and public (freely licensed videos and images, the Blender scene we already use, scripts written for the battery, LaTeX documents and public repositories cloned at a fixed commit), with their hashes in `bench/fcm/`. Each application's versions on each machine are recorded. The loads are sized so that each command lasts at least 1 s locally (X9).

### 12.2 Complementary technical controls

**[Proposal]** 27 cases that each isolate one mechanism. **They are for correctness, security and diagnosis; they do not count for the performance GOs** (section 13). Same rules of fixed inputs, recorded versions and T410 temperature in each measurement; they run on the ASUS, the X280 and the T410.

| # | Case | What it tests | Expected class in F1 |
| --- | --- | --- | --- |
| 1 | `zstd -19 X -o X.zst` | Positive control | Distributable |
| 2 | `xz -c X > X.xz` | Output through stdout | Distributable |
| 3 | `gzip -k X` | Name and date in the output (section 7) | Local in F1, distributable with reproducible environment |
| 4 | `bzip2 -k X` | Writes next to the input | Local until mounting at the original path |
| 5 | `flac -o X.flac X.wav` | Audio | Distributable |
| 6 | `ffmpeg -i X -threads 1 Y` | Video with fixed threads | Distributable |
| 7 | `ffmpeg -i X Y` | Bytes that depend on threads | Depends on A1 |
| 8 | `convert -strip X.png Y.jpg` | Image without metadata | Distributable |
| 9 | `convert X.png Y.png` | Dates in the metadata | Local until V1 |
| 10 | `cwebp X.png -o Y.webp` | Image | Distributable |
| 11 | `pandoc X.md -o Y.html` | Document | Distributable |
| 12 | `pandoc X.md -o Y.pdf` | Many hidden dependencies (LaTeX) and dates | Local |
| 13 | `python3 s.py data.csv out.json` with its own module | Dependencies not in the arguments | Local in F1, distributable in F2 |
| 14 | numpy script with BLAS | Libraries, threads, floating point | Local until V3 |
| 15 | `awk -f prog.awk data` | Program in a separate file | Distributable |
| 16 | `LC_ALL=C sort -S 1G big.txt -o out` | Lots of data, environment | Distributable |
| 17 | `tar czf out.tgz folder/` | Folders, order, dates | Local in F1 |
| 18 | `make -j` of a small C project | Compare with `fusion build` | Distributable (through the existing compilation) |
| 19 | `pdflatex doc.tex` | Many auxiliary and hidden files | Local |
| 20 | `sqlite3 db.sqlite 'query'` | Database with journal and locks | Local |
| 21 | `cat \| grep \| sort \| uniq -c` | Pipes | Local in F1 |
| 22 | `xargs -P 8` over 200 images | Parallel launch | Distributable, with expected gain |
| 23 | Sequential `for` loop with the same commands | Negative performance control | No gain |
| 24 | Program that reads `~/.config/app` | Hidden dependency and S3 policy | Local |
| 25 | `curl` | Needs the network | Local |
| 26 | Static binary (Go) | LD_PRELOAD does not work | Depends on the finder |
| 27 | Script with **decoy** variables and files (`*_TOKEN`, `~/.ssh/decoy`) | Security: none of that may leave | Local; 0 leaks |

### 12.3 Metrics

| Kind | Metric | How |
| --- | --- | --- |
| Compatibility | % of cases in each class (distributable, adapting, local) and the reason | Compatibility registry |
| Correctness | Wrong results delivered: **must be 0** | Always compare with local; mutations as in E7 |
| Performance | Total time against without Fusion, median of 5 repetitions, on the real hardware | Alternating blocks as in E2 |
| Overhead | ms added per command; cost of qualification (double runs); slowdown while watching | Per-call times |
| Security | Decoy files or variables seen on the Worker: **must be 0**; attempts to leave the sandbox | Log of what was sent and test 27 |
| Bother to the owner | Slowdown of the Worker's owner | As E2 (3 % limit) |

Performance metrics are given **per application and per capability (T or I)**, never as an average of cases.

### 12.4 Security and effect tests

**[Proposal]** All of them must give **0 failures** in each phase; it is a precondition of any GO.

| | Test | What must happen |
| --- | --- | --- |
| **S-a** | **Duplication:** a program that appends a line to a file (a counter) is called N times, including qualification (outside and local) | The client's file has exactly N lines |
| **S-b** | **Retries:** the Worker is killed or the network is cut in the middle of a call | Exactly one applied result; no half-written file |
| **S-c** | **Retrying a command with effects** (writes to a local database, sends something over the network) | It never runs outside; it is detected and stays local with its reason |
| **S-d** | **Modifying the originals:** a program tries to write to its input file | Outside it fails (read-only); the input hashes before and after each call match, except when the local run changes them on purpose |
| **S-e** | **Side effects:** files outside the outputs, temporaries, sockets, processes left alive, network | Impossible outside; the command stays local with its reason; nothing is left on the Worker at the end |
| **S-f** | **Two calls at the same time write the same output** | They are applied in the order the script made them, or the second stays local |
| **S-g** | **Master or Worker restart half-way** (the hang scenario of phase 1c) | No duplicates and no losses; the call ends locally if needed |
| **S-h** | **Speculation with inputs that change** before the real call | The speculative result is discarded; it is never applied without a real call with the same key |
| **S-i** | **Decoys** (case 27): secret variables and files | 0 leaks |

## 13. Phases

Each phase has entry criteria, feasibility tests (FT) and a GO/NO-GO measured on the machines. A NO-GO does not close the line: it is decided whether to go on, change technique or extend the deadline, as with level C. Each phase's implementation depends on its FTs and on the user's decision.

### Rules for every GO

- **Performance is measured only with the main battery** (12.1), per application and per capability (T or I). The 27 controls count for correctness and security, never for performance or for "how many cases pass".
- **Cases are not added up.** Each GO names how many **applications** must improve. An application counts if **its whole load** (not a single command) takes less than without Fusion.
- **Real improvement:** total time of the load against without Fusion, median of 5 repetitions in alternating blocks, on the real machines, with a 95 % confidence interval that does not include no improvement, and **at least 1.25×**.
- Only commands lasting at least 1 s locally count (X9).
- **No application of the main battery may get more than 5 % worse**, counting what stays local.
- **Always:** 0 wrong results, 0 leaks and 0 failures in the effect tests (12.4).
- Blender only counts through the generic path, not through the existing adapter.

### F0. Security and battery

- **Entry:** this document approved.
- **Work:** write the final security model (section 3); prepare the main battery and the controls, with their inputs, and a script that runs them **without Fusion** (reference times); check which applications are installed on each machine (installing anything needs its owner's permission).
- **FT0:** the main battery (T and I) and the controls run on the three machines and give the reference times.
- **GO:** model approved by the user; reproducible battery (two passes with the same outputs and times within ±5 %); versions and what is missing on each machine, documented.
- **In progress (22-12-2026) [Done]:** the main battery is in [bench/fcm](../../bench/fcm) (`make-inputs.sh` generates all inputs without downloading anything; `run.sh` runs each load without Fusion; `digest.py` compares PNGs by their pixels, because Blender and GIMP store times and dates in the metadata). Reference times, two passes, seconds:

| Load | ASUS (16 threads) | X280 (4 threads) | Same output on both machines |
| --- | --- | --- | --- |
| FFmpeg T / I | 58.80–58.57 / 48.37–48.50 | 440.53–431.48 / 368.38–370.37 | no |
| GIMP T / I | 21.50–20.65 / 13.99–14.07 | 155.49–156.30 / 30.42–30.82 | no (different pixels) |
| Blender T / I | 52.10–50.37 / 16.22–16.40 | 441.91–444.48 / 158.39–158.18 | no |
| Python T / I | 40.64–39.78 (10 passes: 39.64–44.77; without the 1st, 39.64–41.27) / 9.71–9.48 | pending (plugged in) / 52.06–52.01 | T yes; I no (BLAS threads) |
| LaTeX T / I | 29.16–28.83 / 116.54–115.76 | 232.02–231.34 / 241.29–243.16 | yes |
| Git T / I | 4.19–4.24 / 10.72–10.62 | 36.54–36.61 / 49.53–49.60 | yes |

  - **Facts:** on each machine, the two passes give the same output in every load. Times stay within ±5 % except Python T on the ASUS (9.59–11.13 s in five passes, about ±8 %; on the X280, ±0.1 %). Versions are the same on both machines (GIMP 2.10.36, Blender 4.5.17, Python 3.12.3 with numpy 1.26.4, Git 2.43.0); the ASUS also has ffmpeg 6.1.1 and TeX Live 2023 with latexmk 4.83. Python T (one BLAS thread) and Git give the same bytes on both machines; GIMP and Blender give different pixels with the same version, so checking a result from another machine needs a comparison with tolerance for them. With 16 GIMPs at once on the ASUS, one of 100 images failed in one pass (in three others, and on the X280 with 4 at once, none).
  - **Controls (22-12-2026) [Done on ASUS and X280]:** `bench/fcm/controls.sh N|all` runs the 27 cases of 12.2 without Fusion and stores time, status and a digest of the output's **exact bytes**. The inputs come from `make-inputs.sh` (`controls` folder: 44 MB and 106 MB texts, WAV, Markdown, a 61-file C project, an awk program, a fake home folder with `~/.config/app` and `~/.ssh/cebo`, and the decoys `.env` and `clave.pem`). Case 26 uses `busybox`, which is static on both machines, instead of a Go binary. Two passes, seconds:

| # | Case | ASUS | X280 | Same bytes between passes | Same bytes on both machines |
| --- | --- | --- | --- | --- | --- |
| 1 | zstd -19 | 39.20–39.67 | 56.26–55.93 | yes | yes |
| 2 | xz | 35.51–38.32 | 52.69–52.70 | yes | yes |
| 3 | gzip -k | 2.72–2.69 | 5.14–5.12 | **no** (date in the header) | no |
| 4 | bzip2 -k | 2.17–2.10 | 4.44–4.38 | yes | yes |
| 5 | flac | 0.05–0.05 | 0.14–0.13 | yes | yes |
| 6 | ffmpeg -threads 1 | 18.20–18.53 | 41.58–41.64 | yes | **no** (same version) |
| 7 | ffmpeg (all threads) | 2.71–2.59 | 19.54–20.42 | yes | no |
| 8 | convert -strip to JPG | 0.02–0.02 | 0.08–0.05 | yes | yes |
| 9 | convert PNG to PNG | 0.16–0.17 | 0.36–0.32 | yes | yes |
| 10 | cwebp | 0.05–0.05 | 0.13–0.12 | yes | yes |
| 11 | pandoc to HTML | 0.08–0.08 | 0.16–0.15 | yes | yes |
| 12 | pandoc to PDF | 0.63–0.59 | 1.44–1.42 | **no** (PDF date) | no |
| 13 | Python with its own module | 8.34–8.30 | 12.42–12.39 | yes | yes |
| 14 | The same with free BLAS | 8.19–8.10 | 12.38–12.39 | yes | yes (same as 13) |
| 15 | awk -f | 0.84–0.81 | 2.92–2.92 | yes | yes |
| 16 | sort -S 1G of 106 MB | 0.59–0.47 | 0.94–1.09 | yes | yes |
| 17 | tar czf | 0.01–0.01 | 0.01–0.01 | **no** (file dates) | no |
| 18 | make -j | 0.22–0.13 | 0.92–0.90 | yes | yes |
| 19 | pdflatex | 9.50–9.39 | 25.46–25.41 | **no** (PDF date) | no |
| 20 | sqlite3 (imports 1 million rows) | 0.60–0.61 | 1.08–1.06 | yes | yes |
| 21 | Pipe cat, grep, cut, sort, uniq | 0.10–0.10 | 0.27–0.27 | yes | yes |
| 22 | xargs -P 8 over 100 images | 0.39–0.39 | 2.16–2.40 | yes | yes (same as 23) |
| 23 | for loop with the same commands | 2.80–2.81 | 5.71–5.48 | yes | yes |
| 24 | Reads `~/.config/app` | 0.20–0.20 | 0.38–0.37 | yes | yes |
| 25 | curl | 0.45–0.59 | 0.75–0.82 | yes | yes |
| 26 | static busybox | 2.15–2.11 | 7.60–7.75 | yes | yes (same as 15) |
| 27 | Decoys | 0.81–0.80 | 2.95–3.06 | yes, 0 decoys in the output | yes |

  - **Control facts:** after installing `flac`, `webp`, `pandoc` and `sqlite3` on both machines and ffmpeg and LaTeX on the X280 (22-12-2026, same versions on both: ffmpeg 6.1.1, TeX Live 2023 with latexmk 4.83, flac 1.4.3, cwebp 1.3.2, pandoc 3.1.3, sqlite 3.45.1), the 27 cases work on both machines. Only 3, 12, 17 and 19 change bytes between passes, all four because of dates (section 7): they are the cases that need a reproducible environment. Case 9 does not change: `convert` did not add new dates to the PNG. **ffmpeg with a single thread (case 6) gives different bytes on the ASUS and the X280 with the same version**; the cause is not checked (it may be different code paths per processor). So, for ffmpeg, a result from another machine cannot be checked by bytes: same as GIMP and Blender. Case 7 (all threads) gave the same bytes in two passes on each machine; that is not enough to say it does not depend on the threads (A1 is still open). Case 14 gave the same as 13: with this input, leaving the BLAS threads free does not change the result. The `make -j` binary is identical on both machines. The times of cases under 1 s vary more than ±5 %; they are for correctness, not for performance.
  - **FFmpeg and LaTeX on the X280 (22-12-2026):** the table above gives the two valid passes. The first pass was slower (FFmpeg T 609.89 s, I 512.51 s, LaTeX T 249.06 s), probably on battery, although the system log does not confirm it. Then the machine suspended from 21:20 to 21:44, in the middle of LaTeX I (that measurement was discarded). On waking, its clock jumped forward one hour (its hardware clock is in local time), and the network correction at 22:19 gave a negative time in one FFmpeg T repetition, which was repeated. Since then `run.sh` and `controls.sh` measure with `/proc/uptime`, which does not jump with those adjustments. All passes gave the same bytes on the X280. LaTeX gives the same bytes on both machines; FFmpeg does not, like case 6. **To measure on the X280, it must be plugged in and without automatic suspend.**
  - **Longer Python T (22-12-2026):** `fcmlib.py` does 18 rounds of eigenvalues instead of 6 (about 4 times longer). On the ASUS, 10 passes with the same bytes: from the 2nd to the 10th, 39.64–41.27 s (±2 %); the 1st, 44.77 s (cause not checked; a warm-up pass that does not count may be enough). The X280 gives the same bytes as the ASUS, but its times (131–163 s, rising) are not valid: it was unplugged during the passes. Cases 13 and 14 use the same script and were repeated on both machines.
  - **T410 (22/23-12-2026, cable, only that laptop plugged in):** Manjaro with kernel 7.3.4, i5 M520 with 4 threads. Versions different from the other two: ffmpeg 9.0.2, GIMP 3.2.8, Python 3.14.10 without numpy, Git 2.56.1, ImageMagick 7.1.2; Blender 4.5.17 in a portable copy (`~/fusion-fcm/blender`). Missing: latexmk and pdflatex, pandoc, cwebp, numpy and busybox. Battery in `~/fusion-fcm/all.sh` (controls ×2 and then FFmpeg, Blender and Git, T and I, ×2), with the temperature recorded after each measurement. Two passes, seconds:

| Load | T410 (4 threads) | Difference between passes | Same bytes between passes | Same bytes as the ASUS |
| --- | --- | --- | --- | --- |
| FFmpeg T / I | 787.23–835.85 / 710.12–718.82 | **+6.2 %** / +1.2 % | yes | no (different version) |
| Blender T / I | 848.28–863.08 / 308.06–300.18 | +1.7 % / −2.6 % | yes | no |
| Git T / I | 51.38–48.58 / 75.76–73.63 | **−5.4 %** / −2.8 % | yes | **yes** (also the X280) |

    - **GIMP was not measured:** GIMP 3 does not accept the battery's Script-Fu (`gimp-image-get-active-drawable` and `file-png-save2` no longer exist) and leaves no output. Python and LaTeX were not measured because numpy and LaTeX are missing.
    - **Temperature:** up to **94 °C** on one core at the end of the 2nd FFmpeg T pass (high limit 95 °C). It is the probable cause of the +6.2 %: the machine lowers its frequency when it heats up. Git T, about 50 s, was slower in the 1st pass (files not yet in memory, not checked).
    - **Controls:** 21 of 27 work; missing are 10 (cwebp), 11 and 12 (pandoc), 19 (pdflatex) and 26 (busybox), and 13 and 14 fail without numpy. Cases 3, 9 and 17 change bytes between passes (9 because ImageMagick 7 does add dates to the PNG). zstd, xz, ffmpeg, the PNG conversion and the `make` binary give different bytes from the other machines; bzip2, JPG, awk, sort, sqlite, the pipe, xargs and the for loop, the configuration, curl and the decoys (0 in the output) give the same. Case 1: 60.52–60.76 s.
    - **Test with warm-up and pause (23-12-2026, exploratory, without changing the official battery):** `~/fusion-fcm/warm.sh` on the T410 (copy in `target/fcm/warm-t410.sh`): one warm-up pass that does not count and a pause before each pass (5 min for FFmpeg T, 2 min for Git T), with the temperature before and after.

| Load | Warm-up (does not count) | Passes with pause | Difference | Temperature (before → after) |
| --- | --- | --- | --- | --- |
| FFmpeg T | 724.26 s | 749.17 / 747.71 / 752.74 s | **±0.3 %** | 39–42 °C → 83–85 °C |
| Git T | 49.09 s | 41.97 / 41.85 / 41.84 s | **±0.2 %** | 42–48 °C → 67–76 °C |

      Same bytes in all of them. With the pause, the passes start equally cool and do not reach 94 °C: the ±5 % is met with room to spare. The FFmpeg warm-up came out **faster** (it started with the machine cold, at 37–40 °C) and the Git one slower (files not yet in memory): that is why it must not count.
    - **Decided on 23-12-2026:** warm-up and pause are the **standard protocol** for T410 measurements; the cold measurements above are kept to compare both cases. **GIMP 3** stays (2.10 is not installed), so GIMP is not measured on the T410 until there is a Script-Fu variant for GIMP 3.
    - **Decisions for the GO (the first two are already taken):** (1) adopt on the T410 the warm-up pass and pause above (the data say it is enough), or accept ±7 % there; (2) install on the T410 what is missing (`sudo pacman -S python-numpy texlive-basic texlive-latex texlive-latexextra texlive-pictures texlive-binextra pandoc-cli libwebp-utils busybox`; not checked whether Arch's busybox is static); (3) for GIMP 3, a Script-Fu variant or installing GIMP 2.10.
  - **Missing for the GO:** Python T on the X280, plugged in; on the T410, with warm-up and pause (FFmpeg T and Git T already meet it that way), measuring Python and LaTeX once it is decided what to install.

### F1. Intercepting with arguments and a reproducible environment

- **Entry:** F0 at GO.
- **Work:** the [A3 design](../superpowers/specs/2026-12-21-interceptar-ordenes-design.md) plus identical paths, dates and variables (section 7), with the four interchangeable components from the start.
- **FT1a:** how many controls become distributable with the identical environment alone (3, 4 and 17).
- **FT1b:** overhead per command and cost of qualification.
- **GO:** at least **2 of the 6 applications improve in T** (≥ 1.25×); none gets more than 5 % worse; control 23 no more than 5 % slower.

### F2. Dependencies recorded during qualification

- **Entry:** F1 at GO.
- **FT2a:** slowdown of ptrace against seccomp with notification, with the Python and LaTeX T loads and controls 13, 16 and 19, on the three machines.
- **FT2b:** how often what was recorded in one call is valid for the next.
- **GO:** at least **1 more application improves in T**, among those blocked by hidden dependencies (Python, LaTeX or GIMP); watching no more than 30 % slower during qualification.

### F3. Comparators

- **Entry:** F1 at GO (does not depend on F2).
- **FT3:** V1 normalisers for gzip, PNG and PDF, and a V2 image comparator, with mutation tests.
- **GO:** 0 false "equal" verdicts in the mutations; at least **1 application improves in T thanks to a comparator** (it used to stay local because of the bytes).

### F4. Files on demand

- **Entry:** F2 at GO, and applications still in "needs adapting" because of dependencies.
- **FT4:** latency of opening small files through FUSE over our network (cable and Wi-Fi), against sending them beforehand.
- **GO:** at least **1 application that was in "needs adapting" improves** (≥ 1.25×).

### F5. All children and independent commands

- **Entry:** F2 at GO.
- **FT5a:** intercepting `execve` for commands with an absolute path.
- **FT5b:** how many commands of the loads are independent according to the manifests, and whether speculating them with the rules of section 11.1 shortens a **sequential** version of a T load and control 23.
- **Separate decision:** binaries approved by hash (B-B, section 3.4), with their own security GO.
- **GO:** the sequential version of at least **1 application improves** (≥ 1.25×); 0 failures in S-h; wasted work measured and published.

### F6. Communication and internal operations (research)

- **Entry:** F1 at GO.
- **FT6:** pipes between commands on two machines (controls 21 and 22) and the I loads of the main battery.
- **GO:** at least **1 application improves in I** (≥ 1.25×); otherwise it is published as a negative result and the line continues as research.

## 14. Risks

| Risk | What would happen | Mitigation |
| --- | --- | --- |
| Small coverage | Few real programs gain | The battery measures it from F1; NO-GOs are published |
| Data leak | A secret reaches a Worker | Section 3, decoys in each phase |
| Wrong result | A script receives something different from the local result | Qualification, validation, mutations |
| Overhead | Slower scripts | "It must pay off" rule (A3 design, section 5); negative control (case 23) |
| Complexity | The new path destabilises Fusion | Off by default, optional fields, without touching the path of normal jobs |
| Mechanisms that change with the kernel | seccomp or FUSE behave differently on each machine | Test on the three machines; fall back to local if a mechanism is missing |

## 15. Planned changes in Fusion

**[Proposal]**: none of this exists.

| Piece | Change | Phase |
| --- | --- | --- |
| `fusion-cli` | `fusion run --intercept`, summary, `--forget` | F1 |
| `fusion-build` (next to `masquerade_call`) | Intermediary, interchangeable components and registry | F1 |
| `sandbox.rs` (Worker) | Mount at original paths, dates, variables, host name (optional fields) | F1 |
| Client security policy | Exclusion list and allowed variables | F0–F1 |
| Qualification watching | ptrace or seccomp on the local run | F2 |
| Comparators | Versioned normalisers and comparators | F3 |
| `bench/fcm/` | The battery and its script | F0 |

## References

- Dependency limit and trace-based packaging: P. J. Guo, D. Engler, *CDE: Using System Call Interposition to Automatically Create Portable Software Packages*, USENIX ATC 2011 ([PDF](https://usenix.org/legacy/events/atc11/tech/final_files/GuoEngler.pdf)); F. Chirigati et al., *ReproZip: Computational Reproducibility With Ease*, SIGMOD 2016 ([page](https://vida-website.pages.dev/publications/2016-reprozip), [code](https://github.com/ViDA-NYU/reprozip)).
- Process migration: [MOSIX FAQ](https://mosix.cs.huji.ac.il/faq/output/faq_q045.html); end of openMosix ([OSnews](https://www.osnews.com/story/18271/openmosix-project-end-of-life-announcement/), [project](https://openmosix.sourceforge.net/), [LWN](https://lwn.net/Articles/241925/)); [US patent 7716667](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/7716667).
- Remote system calls: [HTCondor 8.8, limitations](https://htcondor.readthedocs.io/en/v8_8/overview/current-limitations.html); proposed removal ([April 2019](https://www-auth.cs.wisc.edu/lists/htcondor-users/2019-April/msg00094.shtml), [June 2019](https://www-auth.cs.wisc.edu/lists/htcondor-users/2019-June/msg00095.shtml)).
- Models and hermetic execution: S. Fouladi et al., *From Laptop to Lambda*, USENIX ATC 2019 ([PDF](https://usenix.org/system/files/atc19-fouladi.pdf)); [distcc include_server](https://manpages.debian.org/jessie/distcc-pump/include_server.1.en.html); [Bazel, sandboxing](https://bazel.build/docs/sandboxing).
- Shell: K. Kallas et al., *PaSh*, EuroSys 2021 ([arXiv](https://arxiv.org/abs/2007.09436)); D. Raghavan et al., *POSH*, USENIX ATC 2020 ([page](https://www.usenix.org/conference/atc20/presentation/raghavan)); T. Mustafa et al., *DiSh*, NSDI 2023 ([page](https://www.usenix.org/conference/nsdi23/presentation/mustafa)).
- Interception on Linux: [seccomp (kernel)](https://docs.kernel.org/userspace-api/seccomp_filter.html), [seccomp_unotify(2)](https://man7.org/linux/man-pages/man2/seccomp_unotify.2.html), [Syscall User Dispatch](https://docs.kernel.org/admin-guide/syscall-user-dispatch.html), [gVisor, platforms](https://gvisor.dev/docs/architecture_guide/platforms) and [Systrap](https://gvisor.dev/blog/2023/04/28/systrap-release/), [unprivileged eBPF on Ubuntu](https://discourse.ubuntu.com/t/unprivileged-ebpf-disabled-by-default-for-ubuntu-20-04-lts-18-04-lts-16-04-esm/27047), [LD_PRELOAD and Go (mirrord)](https://dev.to/aviramha/hooking-go-from-rust-hitchhikers-guide-to-the-go-laxy-1bj5).
- Files and processes: B. K. R. Vangoor, V. Tarasov, E. Zadok, *To FUSE or Not to FUSE*, FAST 2017 ([page](https://www.usenix.org/conference/fast17/technical-sessions/presentation/vangoor)); [CRIU, what cannot be checkpointed](https://criu.org/What_cannot_be_checkpointed).
- Reproducibility: [SOURCE_DATE_EPOCH](https://reproducible-builds.org/specs/source-date-epoch), [reprotest](https://manpages.debian.org/stretch/reprotest/reprotest.1.en.html), [RFC 1952 (gzip)](https://www.rfc-editor.org/rfc/rfc1952).
