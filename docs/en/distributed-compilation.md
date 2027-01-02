# Distributed compilation: design and algorithms

*Español: [../compilacion-distribuida.md](../compilacion-distribuida.md)*

How Fusion builds C and C++ with a cache, sharing among machines and ahead-of-time compilation. Measured results: [compilation-results.md](compilation-results.md).

## 0. Principles

1. **Assume nothing about the hardware.** Fusion has no CPU tables or fixed speeds: it measures each machine with its own compiler and adjusts while it works.
2. **Any Linux distribution.** It only uses kernel interfaces (`inotify`, cgroups v2, namespaces) and the compiler's (`gcc` or `clang`). What is missing is detected and explained.
3. **Never break a build.** On any Fusion failure, the compiler runs as is.
4. **Never give a wrong result.** A result stored or made on another machine is only used if its fingerprint matches exactly.
5. **The owner of each machine notices nothing.** All work for others runs in a cgroup with limits and in a sandbox.

## 1. Why this approach

Measured on the ASUS (Ryzen 7 260, 16 threads) building 330 AWS-LC files with `-O2 -g`:

| Measure | Value |
|---|---|
| Build with 16 processes | 16.9 s |
| Total CPU | 48.5 s |
| Median per file | 81 ms |
| Slowest file (`bcm.c`) | **15.3 s** |
| Preprocess everything, in parallel | 0.73 s (4.3 %) |
| Preprocessed code → compressed (zstd -1) | 143 MB → 19.6 MB |
| Files affected by editing a header | median 1; 90th percentile: 21; max 326 |

- **A build from scratch has two limits no sharing avoids:** the machines' total power and the critical path (a file cannot be split; here `bcm.c` sets 15.3 of the 16.9 s). Sharing helps when the building machine is slow compared to the others, or when there are many similar files.
- **Waiting can be removed:** by not repeating work (content cache) and doing it before it is asked for (ahead-of-time compilation).

So Fusion combines a **cache**, **sharing**, **ahead-of-time compilation** and **preprocessing on other machines**.

## 2. Architecture

```text
 BUILDING MACHINE (any paired node)                      MASTER                 WORKERS
 ┌──────────────────────────────────────────┐          ┌──────────────┐       ┌───────────────┐
 │ fusion build -- make -j N                │          │ unit         │ mTLS  │ compile_unit  │
 │   PATH with cc, gcc, g++… → fusion cc    │  local   │ scheduler    │──────►│ sandbox +     │
 │   fusion cc: decides, preprocesses, hash │◄────────►│ (section 3.5)│◄──────│ cgroup        │
 │   local content cache                    │  or mTLS │ toolchain    │       │ cached        │
 │ fusion watch: ahead-of-time compilation  │          │ store        │       │ toolchain     │
 └──────────────────────────────────────────┘          └──────────────┘       └───────────────┘
```

- **`fusion build -- <command>`** puts first in `PATH` links named `cc`, `gcc`, `g++`, `c++`, `clang` and `clang++` (and compilers with a version in the name, like `gcc-12`) pointing to Fusion. So it works even if the Makefile fixes `CC = gcc`. In CMake its launcher is used: `-DCMAKE_C_COMPILER_LAUNCHER="fusion;cc"`. `--local` does not share.
- **`fusion cc <compiler> <options>`** runs once per compiler call: decides what to do (3.1), checks the cache and asks the Master where to compile.
- **Any paired node can start builds**, not only the Master, if the Master allows it (`fusion nodes allow-build <node>`).
- **The Master** is the only owner of the Workers' slots: with several builds at once, nobody hands out the same slot twice.

## 3. Algorithms

### 3.1 What to do with each compiler call

| Case | Examples | What it does |
|---|---|---|
| **Does not compile an object** | linking, `-E`, `-S`, `-M`, `--version`, `configure` checks without `-c` | Runs the compiler as is |
| **Produces extra files** | `--coverage`, `-fprofile-*`, `-fstack-usage`, `-gsplit-dwarf`, `-save-temps`, `-fdump-*` | As is |
| **Loads outside code or files** | `-fplugin`, `-B`, `-specs`, `-wrapper`, `@file` | As is |
| **Several sources, standard input, unknown language** | `gcc -c a.c b.c`, `-` | As is |
| **Normal compilation**: `-c`, one C/C++ source | `gcc -O2 -c foo.c -o foo.o` | Cache and sharing |

The dependencies the build asks for (`-MD`, `-MMD`, `-MF`, `-MT`, `-MQ`, `-MP`) are always made on the machine, with the same name and content the compiler would make.

### 3.2 A unit's fingerprint

It is the SHA-256 of:

1. Fusion's format version.
2. **The compiler:** the executable's content (and `cc1`, `cc1plus` and the assembler `as` for GCC: systems update `as` on its own, and another version writes other objects). Computed once and remembered by path, size, date and inode.
3. **The options**, in order, except those that do not change the `.o` (`-o`, the source, the dependency ones).
4. **The preprocessed code:** it includes every expanded header, so any change in any header changes the fingerprint. `__DATE__` and `__TIME__` are expanded.
5. **The working directory**, if there is debug info (`-g`).
6. The variables that change compiler messages (`LANG`, `LC_ALL`, `LC_MESSAGES`) and whether they are coloured.

### 3.3 The cache

- In `~/.cache/fusion/cc` (or `FUSION_CACHE_DIR`). One entry per fingerprint: the `.o` and the compiler messages. Only correct compilations are kept.
- Atomic writes (temporary file and rename): several processes can write at once and a cut leaves no half entries.
- 5 GB at most (`FUSION_CACHE_SIZE`); the least recently used goes first.
- `fusion cache stats` and `fusion cache clear`.

**Hits without preprocessing (direct mode).** Preprocessing to compute the fingerprint is almost all a hit costs. So, after preprocessing a unit, Fusion keeps its *manifest*: which files it read, how `stat` saw them (device, inode, size, date and *ctime*), their SHA-256, the resulting fingerprint and the `.d`. Next time, if the same command finds those files the same (same date or same content), the fingerprint is known without preprocessing.

- No program can set *ctime*, which changes on any write: the same state is the same content.
- It also keeps which names exist in each search directory, to notice a new header that shadows another.
- Each key keeps up to 4 manifests, so switching branch and back finds the earlier results.
- The compiler's headers (`/usr/include`…) count only by date and inode.
- **No manifest** if the unit uses `__DATE__`, `__TIME__` or `__TIMESTAMP__`; if a file changed just before preprocessing (100 ms on local file systems with nanosecond dates; 3 s on FAT, NFS, SMB, FUSE…); or with options not modelled (`--sysroot`, `-isysroot`, `-iprefix`, `-nostdinc`, `-I-`, `-Wp,…`, `-Xpreprocessor`).
- **Limit** (like ccache's direct mode): it does not notice a header that a `__has_include` only looked for and that appears later.

**Depend mode: new units without preprocessing.** A unit never compiled on the machine is compiled directly, and its file list comes from that same compilation's `.d`.

- Without a `.d` in the command, Fusion adds its own that the build does not see.
- With `-MMD`, it compiles with `-MD` (the object is identical) and writes the build's `.d` without the system headers, in GCC's own format. If it cannot remake it byte for byte, the preprocessor writes the `.d`. Not used with `-MG`, `-nostdinc`, `--sysroot`, `-isysroot` or `-iprefix`.
- Only for units with no manifest. If the unit was compiled before and something changed, it is preprocessed, to find results stored by fingerprint (like `fusion watch`'s).

### 3.4 Measuring speed without assumptions

1. **Calibration:** each node compiles a reference unit that Fusion generates (C code without `#include`, the same on any distribution) and its time is noted. It is the fastest of up to 5 runs. `fusion unit calibrate --node N` measures both sides and compares them.
2. **Continuous adjustment:** each compiled unit gives a measurement. Each node has a **speed factor** (seconds per reference unit) adjusted with each measurement, weighting recent ones more. If the owner starts using the machine, its factor rises by itself. Calibration is only a starting point.
3. **Cost of each unit:** if the file was compiled before (same path and options), its earlier time; if not, estimated by size with what was learned in the project. Size misleads: `bcm.c` is 5 times bigger than others but takes 190 times longer.
4. **Network:** latency and speed per node, measured on each send.

### 3.5 Placement: estimated finish time

For each unit `u` and each node `n` with the compiler (the own machine included):

```text
free(n)     = when n's first slot is free
send(n,u)   = compressed size(u) ÷ speed(n) + latency(n)          (0 locally)
compile     = cost(u) × f(n)
back(n,u)   = estimated .o size ÷ speed(n)                        (0 locally)

finish(n) = max(now, free(n)) + send(n,u) + compile + back(n,u)
```

The unit goes to the node with the lowest `finish(n)`, **even if it must wait for a slot**: waiting for a fast machine is often better than starting on a slow one. It is the classic criterion for online scheduling on machines of different speeds (optimal placement is NP-hard and `make` hands out units one at a time).

Details (crate `fusion-scheduler`, no network or clock, tested with a simulation):

- **One queue per node**, ordered from the longest unit to the shortest: an expensive unit arriving late does not wait behind cheap ones.
- **A unit goes where the last thing it touches ends soonest:** itself and the shorter units it overtakes.
- **Second build, units ahead of time:** from the second build the units and their cost are known. At the start, the expensive ones that need recompiling are launched at once; when `make` asks for one, it **adopts** it instead of compiling it again (a lock per key prevents compiling twice).
- **Exploration:** a node with few measurements is evaluated as if it could be up to 2 times faster, and that margin shrinks with each measurement. So a bad calibration gets corrected.
- **Robust learning:** each measurement counts at most as double or half of what was expected; a badly estimated unit barely moves the factor.
- **Measured network:** a least-squares regression separates latency and time per byte.
- **Ties:** the building machine wins, then the node name.
- **Copy of the straggler:** at the end of the build, with a free slot, if a running unit would finish sooner in that slot (with a 20 % margin), a copy is started; the first wins. At most one copy per unit.
- **Failures:** if a Worker fails or disconnects, the unit is placed again; if it fails on two, it is compiled on the machine. A Worker that fails its calibration or 3 units in a row is left out for 60 s. If a unit takes more than three times the estimate plus 10 s (plus 1 s if the estimate comes from an earlier build of that unit: in 2585 measured units, the latest was 0.19 s over), a copy is started on the machine. An error in the code itself is returned as is.
- **Several builds at once:** units someone waits for first, ahead-of-time ones after.

In the simulation, from the second build the result is within 0.5 % of the lower bound no algorithm can beat.

**How a unit goes through the Master:**

1. `fusion cc` preprocesses the unit with `-fdirectives-only` and looks in the cache. In a shared build **every** unit goes this way, also those compiled on the machine, so the result does not depend on where it was compiled.
2. A unit never compiled before is asked about **before** preprocessing (`ask`): if it should compile on the machine, it compiles in depend mode without preprocessing; if it goes to a Worker, the code is requested (`send`).
3. If it is not in the cache, it opens a channel with the Master. If `fusion cc` goes away (Ctrl+C), the Master cancels the unit and frees its slot.
4. The first time the Master sees a compiler, it packs it and calibrates it on the machine and on the Workers that accept units (30 s wait at most).
5. The Master places the unit. If the machine itself gets it, it answers `CompileHere`; if a Worker does, it sends it the unit and returns the result, which is stored in the cache.

None of this breaks the build: a compiler that is not GCC, options a Worker would refuse or a Master that does not answer in 5 s make the unit compile on the machine. `fusion build` suggests the `-j` in `$FUSION_JOBS` (the sum of the slots).

**Time breakdown:** with `FUSION_TIMINGS=1`, `fusion build` splits the units' time into preprocessing, cache, waiting for the Master, compiling on the machine, compiling on a Worker and the rest (network and queue).

### 3.6 Ahead-of-time compilation (`fusion watch`)

1. **Watches** the project directories (from the last build) with `inotify`.
2. **Waits** until changes stop arriving (1 s without events; 3.25 s when sending trees).
3. **Works out the affected units** with the "header → units that use it" index.
4. **Compiles them, longest first**, on the machine with `nice 19` and on the Workers with their usual limits.
5. **When the build starts**, a unit being compiled in the background is not repeated: the build waits for that result. If the file changes meanwhile, the task is cancelled and queued again.
6. **Stops** on battery (unless told otherwise) and while a `fusion build` runs.

It is always correct: an ahead-of-time result enters the cache with its fingerprint and is only used if it matches. At worst, background CPU is wasted. If the system runs out of inotify watches, it says so and explains how to raise the limit.

**From VS Code's terminals (experimental).** With **Compile ahead** switched on in the dashboard ([dashboard.md](dashboard.md), section 4.10), nobody has to start `fusion watch`: the first compiler run in one of those terminals leaves one running, which learns from what `make` compiles. It uses one core, watches the last 4 projects and ends after 4 h without compiling or when switched off. Measured on the ASUS (25-12-2026) with a file that takes 5 s: saving, waiting 7 s and running `make` goes from 5.0 s to 0.04 s, with objects identical to `gcc`'s. If `make` is run right after saving, almost nothing is gained.

### 3.7 Preprocessing on another machine (trees)

When the building machine is slow at preprocessing, the unit's file tree is sent and the Worker preprocesses.

- **When:** in a shared build, a unit that was compiled before (has a manifest) and has some changed file, for example after a `git pull`. Only if some Worker accepts trees.
- **What travels:** the files its manifest lists, with their current content, compressed against a reference (a project's units share almost all their headers), so each header travels once. With Git, about 4-5 KB per unit.
- **On the Worker:** it unpacks the tree and runs the building machine's preprocessor (the same package) in the sandbox, at the same paths. It returns the `.o`, the SHA-256 of the compiled code, the files used and the `.d`.
- **Same result or none:** the Worker only sees the files sent and the compiler package, so it can find fewer files, never others. Fusion checks that finding fewer cannot change which file each `#include` picks or what each `__has_include` answers; if it could, the unit is not sent this way. If the Worker used a file that was not sent, the result is discarded.
- **More units in flight:** with trees, `fusion build` suggests 1.5 times the slots.
- **With `fusion watch`:** after a `git pull`, the affected units are sent as trees and stored with the build's key, so the build finds them without preprocessing.
- **It does not:** the Master's shared cache does not keep these units and no copies of them are made.

## 4. Protocol

Nodes negotiate the protocol version; an old one never receives what it does not understand.

- **`compile_unit`:** compiler package, options, compressed code (zstd) and priority (foreground or ahead of time). Result: compressed `.o`, compiler messages, exit code and compile time.
- **Large data:** in chunks, without gRPC's 4 MB per message limit.
- **From the Master's machine**, builds talk to it through a Unix socket (`build.sock`, permissions `0600`). **From another node**, through its Worker's socket (`worker-build.sock`), which forwards over mTLS. The Master identifies the node by its certificate and checks it is allowed (`fusion nodes allow-build` / `deny-build`).
- **Another node's compiler package:** uploaded once, in the background (1 GiB per package and 8 GiB in total at most). Until it arrives, units compile on the machine.
- **Its own connection for builds:** the Worker opens a second mTLS connection to the Master only for units, so heartbeats and jobs do not wait behind megabytes on a slow network.
- **Units compressed against an earlier one:** the sender marks a unit as reference (up to 8 per sender) and compresses the next ones against it. With Git, 640 KB become 128 KB per unit. If the receiver lost the reference, the unit is sent again by itself.
- **Network speed:** measured by the Master when receiving units. It **drops fast and rises slowly**, to notice a network getting worse at once.
- **Send or compile here:** before sending, the building machine's Worker estimates when the unit would arrive. If it would take longer than compiling on the machine, it compiles there (and every 5 s sends one anyway to keep measuring). A window limits units in flight (64 to 256). What compiles on the machine waits for a turn: as many as threads (one fewer on the Master's machine).
- **Who can help:** a Worker on the Master's machine does not receive units from the Master's own builds. Each Worker announces how many units it compiles at once.
- **Shared cache on the Master** (`shared-cache/`, 2 GiB): keeps Workers' results with a fingerprint it computes itself, so no client can poison it. A unit any machine already compiled comes back at once.
- **Sample check:** 1 in 32 units that come from another machine or from the Master's cache is also compiled on the building machine and the objects are compared (`FUSION_VERIFY=N` changes the ratio; `0`, never; `1`, all). If they differ, this machine's is used and the Master **leaves out of compiling** the one that returned the wrong one: it gets no more units (it still gets jobs), those it was compiling are refused, and everything it made is deleted from the shared cache; this machine deletes from its own what it received from it unchecked.
  - **Before it gets work:** the object of each Worker's calibration unit is compared with the Master's, once since the Master starts and again when it is let back. A machine that always fails is out without having received a single unit of a build. Only for the Master's own builds: it has nothing to compare another machine's compiler with. Tested on 31-12-2026 with the X280 broken on purpose: left out at its calibration, 0 units for it and Git built right the first time, two builds in a row. Still to be repeated with a healthy X280, to see that it is not left out.
  - **What to do:** the build summary says so and counts how many objects of that machine went in unchecked. If there are any, delete what was compiled (`make clean`) and build again. To let the machine back, "Manage machines" in the dashboard or `fusion nodes allow-compile <node>` on the Master; it is saved and survives restarts.
  - **So a healthy machine is not blamed:** before saying anything, the unit is compiled here again. If this machine does not repeat its own object (with `-flto`, GCC writes random names), nobody is blamed. With `-mtune=native` nothing is compared, because each machine orders the code for its CPU.
  - **Limit:** it finds faulty machines; it does not guarantee each object. A machine that fails sometimes, or always but in a build launched from another machine, gets objects in before the first notice (about 31 on average if it always fails), and with `-flto` or `-mtune=native` it is not found. A machine allowed to launch builds can also get another one left out.
- **`Capacity`:** how many units the machine and its helpers can compile at once; `fusion build` passes it in `$FUSION_JOBS`.

## 5. The same compiler on every node

- **`fusion toolchain pack`** packs the building machine's compiler: the driver, `cc1`/`cc1plus`, `as` (GCC) or `clang`, its libraries, **the dynamic loader and glibc**. No headers: the code arrives preprocessed.
- **On the Worker** it runs with that package as its root, so it works even if the Worker has another glibc or musl. Only the kernel is shared.
- **Sandbox:** bubblewrap with no network, read-only root, a single temporary directory, no `/proc`, inside the job's cgroup. On start, the Worker tries a sandbox just like a real unit's.
- **Without user namespaces** (hardened kernels, some containers): the Worker explains it and accepts no units.
- **Architecture:** a Worker of another architecture rejects the package with a clear message.
- **Turning it on:** the Worker's owner turns it on by ticking «Help compiling» in its panel, or with `fusion worker join --compile-units`.
- **Preprocessing for another machine:** with `-E -fdirectives-only` (resolves `#include` but does not expand macros) and compiling with `-fpreprocessed -fdirectives-only`, the machine code and debug info are the same as compiling the source. With `-g`, GCC notes `-fdirectives-only` among the options used (GCC 12 and older also in `DW_AT_producer`).
- **Always on the machine:** units with `-g3` and those asking for code for the machine's CPU (`-march=native`, `-mcpu=native`), because another machine would compile for its own.

## 6. Requirements per distribution

| Requirement | What for | If missing |
|---|---|---|
| `gcc` or `clang` | Compiling | Nothing to compile |
| `inotify` | Ahead-of-time compilation | No ahead of time; cache and sharing work |
| cgroups v2 and systemd | Limits on Workers | The Worker warns; no limits only with `--allow-unlimited` |
| bubblewrap and user namespaces | Sandbox | That Worker gets no units |
| Same architecture as the package | Remote units | That Worker gets no units of that package |

CI builds Fusion and runs all tests, sandbox included, on Debian, Ubuntu, Fedora, Arch, openSUSE and Alpine.

## 7. Security

- Compilation units are **optional** (`--compile-units`). The Worker checks each unit: only compiler options, none that name files, load code (`-fplugin`, `-B`, `-specs`, `@file`) or write extra outputs.
- **Starting builds from a node that is not the Master** needs permission on the Master (`fusion nodes allow-build <node>`).
- **Remote units:** sandbox with no network, cgroup with limits and an unprivileged user.
- **Compiler packages:** checked by SHA-256 and only accepted from the paired Master.
- **The local cache** belongs to the user (`0700`) and an entry is only used if its fingerprint matches.
- **Confidentiality:** the Worker that compiles a unit can read its code. Turn on `--compile-units` only on trusted machines.

## 8. Benchmark

`bench/bench.sh` measures Git (many similar files) and AWS-LC (dominated by one huge file) from scratch and after `make clean`, with and without cache, and shared if there is a Master, with the `FUSION_TIMINGS=1` breakdown. Each shared run changes a common header so the shared cache does not hide the measurement. `bench/net-battery.sh` compares Wi-Fi and cable between two machines. Replaying a project's real history (commit by commit) is still missing.

## 9. Risks

| Risk | What prevents it |
|---|---|
| Reusing a wrong `.o` | Fingerprint with the preprocessed code, the compiler and the options; "header change" tests |
| Ahead-of-time compilation bothers the user | `nice 19`, pause on battery and while a build runs |
| Projects with one huge file | Only the cache and ahead-of-time compilation help; the benchmark shows it |
| A system without a sandbox | Detected and explained; that Worker gets no units |
| Many watched files | The `inotify` limit is detected and how to raise it is explained |
