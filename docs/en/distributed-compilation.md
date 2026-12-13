# Phase 4: distributed compilation — design and algorithms

*Español: [../compilacion-distribuida.md](../compilacion-distribuida.md)*

Status (2026-12-07): **all parts (4a–4g) implemented and tested automatically**, also on six distributions; protocol 5 (version 6, from Phase 5d, only changes job output). On the machines, over Wi-Fi, Git launched from the X280 takes 24.2 s distributed against 97.5 s without Fusion ([results](compilation-results.md)). Nothing is considered closed until it is tested over a cable and with the T410.

Goal of the phase (see the [ROADMAP](../../ROADMAP.md#fase-4-compilación-distribuida), in Spanish): show with a real case that Fusion speeds up a task, or document with data why not and what to change.

---

## 0. Principles

1. **Assume nothing about the hardware.** Fusion has no tables of CPUs or fixed speeds: it measures each computer's real speed with its own compiler and adjusts it while it works. It works the same with two laptops, a classroom of old computers or a server.
2. **Work on any Linux distribution.** Only kernel interfaces (`inotify`, cgroups v2, namespaces) and compiler interfaces (`gcc` or `clang`) are used. What is missing is detected at start and explained; what is optional has an alternative.
3. **Never break a build.** On any Fusion failure, the compiler runs as is, as if Fusion were not there.
4. **Never give a wrong result.** A result stored or computed on another computer is only used if its fingerprint matches exactly what is asked for.
5. **Each computer's owner notices nothing.** All work for others runs inside a cgroup with limits and in a sandbox.

---

## 1. Why this approach: what was measured

Measured on the ASUS (Ryzen 7 260, 16 threads) compiling 330 real AWS-LC files with `-O2 -g`:

| Measurement | Value |
|---|---|
| Build with 16 processes | 16.9 s |
| Total CPU | 48.5 s |
| Median per file | 81 ms |
| Slowest file (`bcm.c`) | **15.3 s** |
| Preprocessing everything, in parallel | 0.73 s (4.3 %) |
| Preprocessing against compiling, per file | 17 % |
| Preprocessed code → compressed (zstd -1) | 143 MB → 19.6 MB |
| Checking the cache for the whole project | ~1 s |
| Files affected when editing a header | median 1; 90th percentile: 21; maximum 326 |

Conclusions:

- **A build from scratch is bound by two laws no distribution avoids:** work conservation (the total power of the computers) and the critical path (a file is not split across computers; here `bcm.c` sets 15.3 of the 16.9 s). Distribution only helps when the computer that compiles is slow compared to the others or when there are many similar files.
- **The user's wait can be removed:** by not repeating work (content-addressed cache) and by doing the work before it is asked for (ahead-of-time compilation), on this computer and on the others.

That is why Fusion combines four mechanisms: **cache**, **distribution**, **ahead-of-time compilation** and, at the end of the phase, **work by other computers in their free time**.

---

## 2. Architecture

```text
 COMPUTER THAT COMPILES (any paired node)               MASTER                 WORKERS
 ┌──────────────────────────────────────────┐          ┌──────────────┐       ┌───────────────┐
 │ fusion build -- make -j N                │          │ unit         │ mTLS  │ compile_unit  │
 │   PATH with cc, gcc, g++… → fusion cc    │  local   │ scheduler    │──────►│ sandbox +     │
 │   fusion cc: decides, preprocesses, key  │◄────────►│ (algorithm   │◄──────│ cgroup        │
 │   local content-addressed cache          │  or mTLS │  3.5)        │       │ cached        │
 │ fusion watch: ahead-of-time compilation  │          │ toolchain    │       │ toolchain     │
 └──────────────────────────────────────────┘          │ store        │       └───────────────┘
                                                       └──────────────┘
```

- **`fusion build -- <command>`** runs the build with a "disguise" directory at the front of `PATH`: links named `cc`, `gcc`, `g++`, `c++`, `clang` and `clang++` that point to Fusion, plus the compilers in `PATH` with a version or platform in their name (`gcc-12`, `x86_64-linux-gnu-gcc-13`; not their tools, such as `gcc-ar`). So it works even if the Makefile sets `CC = gcc`, as Git does. For CMake, which saves the compiler's absolute path, its launcher is used: `-DCMAKE_C_COMPILER_LAUNCHER="fusion;cc"`.
- **`fusion cc <compiler> <options>`** runs once per compiler invocation. It decides what to do (section 3.1), checks the cache and, from part 4c, asks the Master where to compile.
- **Any paired node can launch builds**, not just the Master: a Worker uses its certificate to ask. So the slow computer can ask for help without swapping roles. For security, the Master allows it node by node (section 7).
- **The Master** is the only owner of the Workers' slots: with several builds at once, nobody hands out the same slot twice.

---

## 3. Algorithms

### 3.1 What to do with each compiler invocation

`fusion cc` classifies the invocation without running anything:

| Case | Examples | What it does |
|---|---|---|
| **Does not compile an object** | linking, `-E`, `-S`, `-M`, `-MM`, `--version`, `configure` checks without `-c` | Runs the compiler as is |
| **Produces extra files the cache does not keep** | `--coverage`, `-ftest-coverage`, `-fprofile-*`, `-fstack-usage`, `-gsplit-dwarf`, `-save-temps`, `-fdump-*`, `-fcallgraph-info`, `-aux-info` | As is |
| **Options that load external code or files** | `-fplugin`, `-B`, `-specs`, `-wrapper`, `@file` | As is (the cache cannot see that code) |
| **More than one source, source from standard input, unknown language** | `gcc -c a.c b.c`, `-` | As is |
| **Normal compilation**: `-c`, one C/C++ source | `gcc -O2 -c foo.c -o foo.o` | Cache; from 4c, also distribution |

The dependencies the build asks for (`-MD`, `-MMD`, `-MF`, `-MT`, `-MQ`, `-MP`, `-Wp,-MD,…`) are always generated locally, when preprocessing, with the same name and content the compiler would generate. So `make` still knows what to recompile.

### 3.2 A unit's fingerprint

It is the SHA-256 of:

1. Fusion's format version.
2. **The compiler's identity:** the content of the executable (and of `cc1`/`cc1plus` with GCC). It is computed once and remembered by path, size, date and inode.
3. **The options**, in order, except those that do not change the `.o`: the output name (`-o`), the source and the dependency options.
4. **The preprocessed code** (`-E`): it includes all headers already expanded, so any change to any header changes the fingerprint. `__DATE__` and `__TIME__` are expanded too, so a file that uses them changes fingerprint when it should.
5. **The working directory**, if there is debug information (`-g`), because it ends up inside the `.o`.
6. The variables that change the compiler's messages (`LANG`, `LC_ALL`, `LC_MESSAGES`) and whether messages are in color.

It is ccache's "preprocessor mode": the safest, because it does not depend on guessing which headers each file uses. It costs preprocessing every time, which was measured at 4 % of the build in parallel.

### 3.3 The cache

- By default in `$XDG_CACHE_HOME/fusion/cc` (usually `~/.cache/fusion/cc`); changed with `FUSION_CACHE_DIR`.
- One entry per fingerprint: the `.o` and the compiler's messages (warnings are repeated the same on each hit). Only correct compilations are stored.
- Atomic writes (temporary file + rename): several processes of the build can write at once without corrupting anything, and a cut midway leaves no half-written entries. The project's `.o` is also written this way (R3).
- Maximum size (5 GB by default, `FUSION_CACHE_SIZE`). When it is exceeded, what has gone unused longest is deleted first.
- `fusion cache stats` and `fusion cache clear`.
- **Hits without preprocessing (direct mode, `fusion-build/src/direct.rs`).**
  - **Why:** preprocessing each unit to compute its fingerprint is almost all that a hit costs. On a slow computer, it is almost a whole build with the cache full.
  - **How it works:** after preprocessing a unit, Fusion stores its *manifest*: which files the preprocessor read, how `stat` saw them (device, inode, size, modification time and *ctime*), which fingerprint it gave, and the `.d` the build asked for. Next time, if the same command finds all those files unchanged, the fingerprint is known without preprocessing. The `.d` is written exactly as the compiler wrote it.
  - **Why `stat` is enough:** no program can set a file's ctime, which changes with any write, rename or replacement. So the same state means the same content, without reading the file.
  - **What the direct fingerprint covers:** command, compiler, working directory and the variables that change preprocessing (`CPATH`, `C_INCLUDE_PATH`, `CPLUS_INCLUDE_PATH`, `OBJC_INCLUDE_PATH`, `SOURCE_DATE_EPOCH`).
  - **New headers that hide others.** In each directory that had one of the unit's files, in the `-I`, `-iquote`, `-isystem` and `-idirafter` directories, and in the compiler's, the manifest keeps which of the names in the unit's paths exist (for example `value.h` or `sys`). The other files in the directory, such as the `.o` files the build writes, do not count. A directory unchanged for more than 10 minutes (the system's) is checked by its modification time, which changes when an entry is created, deleted or renamed.
  - **When there is no manifest** (the unit is preprocessed as usual):
    - if the unit uses `__DATE__`, `__TIME__` or `__TIMESTAMP__`;
    - if any file changed in the 3 s before preprocessing (it may have changed while being read). *Since 5e.3b (12-12-2026):* 100 ms on a local file system with times to the nanosecond (ext4, btrfs, xfs, tmpfs, overlayfs, f2fs, zfs, bcachefs), where a change made while compiling is always dated after the start; the 3 s remain for the others (FAT, NFS, SMB, FUSE…) and when both times of the file are whole seconds;
    - with options the module does not model: `--sysroot`, `-isysroot`, `-iprefix`, `-nostdinc`, `-I-`, `-Wp,…`, `-Xpreprocessor`, or `DEPENDENCIES_OUTPUT`/`SUNPRO_DEPENDENCIES`.
  - **Same content, another date (5e.3b, 12-12-2026).** The manifest also keeps the SHA-256 of each file (computed when it is read to look for the time macros) and holds if the dates **or** the content match; each key keeps up to 4 manifests, newest first, and the project's directories keep their date and also the hash of their names. So switching branches and back finds the earlier results, also those of units compiled in depend mode, which are only found through their manifest. The compiler's own headers (`/usr/include`…, 235 of the 264 files of a Git unit) are not read: they count only by their date and inode, since none uses time macros and a changed system header changes its state. Reading them cost 5.5 ms a unit.
  - **Limit (as in ccache's direct mode):** it does not detect a header that was only looked up by a `__has_include` and appears later.
  - **Depend mode: new units without preprocessing (2026-12-07, local only).** A unit never compiled on the computer is compiled directly, without preprocessing it first, and its list of files comes from the `.d` of that same compilation (like ccache's *depend* mode). Preprocessing each unit separately cost, on the X280, half of what the build itself takes.
    - Without a `.d` in the command, Fusion adds its own (`-MD -MF` to a temporary file in the cache), which the build does not see. With `-MD`, the build's is used, which already lists everything.
    - **With `-MMD` (as in Git) it also applies since 5e.2** (12-12-2026): that `.d` leaves out the system headers, and Fusion needs all of them. So the unit is compiled with `-MD` (the object is identical), Fusion keeps the full list and writes the build's `.d` without the headers in the compiler's system directories (those of `cc -E -v`, plus `-isystem` and `-idirafter`), in the same layout as GCC. First it checks that this layout rebuilds, byte for byte, the full `.d` the compiler wrote; if not (another compiler or version), the preprocessor writes the build's `.d` again. With `-nostdinc`, `--sysroot`, `-isysroot` or `-iprefix` it is not rewritten either. In Git, the 518 `.d` files and objects come out identical to those of a build without Fusion, with an empty and a full cache. It does not apply with `-MG`.
    - Only for units without a manifest (neither current nor old). If the unit was already compiled and something changed, it is preprocessed as usual: that way stored results are found by their fingerprint, such as those `fusion watch` compiles right after a header is edited.
    - If any file changed in the previous 3 s (there is no manifest), the unit is preprocessed after compiling it and stored by its fingerprint, but only if no file changed since the compilation started; it is marked to be preprocessed next time.
    - The lock that stops the same unit from being compiled twice (with `fusion watch`) is taken on the direct fingerprint.
    - Units that `fusion build` or `fusion watch` compile ahead do not use depend mode: they carry other arguments than the build's call, which finds them only by the fingerprint of their preprocessed code.
  - **Cache misses in distributed builds are still preprocessed** (the preprocessed code is what travels), except with part 4g (3.7). The `fusion build` summary says how many hits were without preprocessing.
  - **What is gained (lab, simulated):** with the "X280" cache full, Git takes 5.1 s and 511 of 518 units come out without preprocessing.

### 3.4 Measuring speed without assuming anything about the hardware

Each computer is measured with the same compiler it is going to use:

1. **Calibration:** when a toolchain is installed, each node compiles a reference unit built into the Fusion binary and notes the time. The ratio between computers comes from the measurement, not from any table.
2. **Continuous adjustment:** each compiled unit gives a real measurement. For each node a **speed factor** `f(n) = time on n ÷ reference time` is kept, with an average that weighs recent values more (weight 0.3). If the owner of a computer starts using it, its factor rises by itself.
3. **Cost of each unit:** if the file was compiled before (same path and options), its earlier time in reference units is used. This is key: size is misleading. `bcm.c` is 5 times larger than others, but takes 190 times longer. For a new file it is estimated by size, with a ratio learned in that same project.
4. **Network:** latency and bandwidth per node, measured on each send.

### 3.5 Placement: estimated finish time

When a unit `u` arrives, for each node `n` with the compiler installed (including the computer itself):

```text
free(n)     = when n's first slot becomes free (according to what it is running)
send(n,u)   = compressed size(u) ÷ bandwidth(n) + latency(n)      (0 locally)
compile     = cost(u) × f(n)
return(n,u) = estimated size of the .o ÷ bandwidth(n)             (0 locally)

finish(n) = max(now, free(n)) + send(n,u) + compile + return(n,u)
```

It is assigned to the node with the lowest `finish(n)`, **even if it has to wait for a slot to become free**: waiting for a fast computer is often better than starting now on a slow one.

**Duplicate execution at the end of the build.** When no units are waiting and a slot is free, the running unit that will take longest to finish is looked for. If it would finish earlier in that slot, with a 20 % margin, a copy is launched; the first result wins and the other is cancelled. At most one copy per unit. It is safe because compiling the same thing always gives the same result.

**Failures.** If a Worker fails or disconnects, the unit is reassigned once and, if it fails again, compiled locally. If a unit takes more than three times its estimate plus 10 s, a local copy is launched. An error in the code itself (the compiler returns an error) is not a Fusion failure: it is returned as is.

**Several builds at once.** The Master shares its slots among all builds. First go the units someone is waiting for, and then the ahead-of-time ones (section 3.6).

**Why this algorithm.** Optimal placement is NP-hard, and with `make` units arrive one at a time, without being known in advance. "Estimated finish time" is the classic criterion for online scheduling on machines of different speeds, and duplicate execution is MapReduce's answer to straggler tasks. Each decision is recorded and can be explained ("foo.c → n2: 2.1 s estimated against 14 s on n1").

**Implementation (`fusion-scheduler` crate).** It is the pure algorithm, without network or clock: it receives the time and what happened, decides and learns. A simulation with fictitious nodes of different speeds tests it. What was added or made concrete while implementing it:

- **Unit of measure:** the calibration unit costs exactly 1. A node's factor is the seconds it took to compile it. While there is no history, a new unit's cost comes from its size against the calibration unit's, and later from what was learned in the project itself. An uncalibrated node gets no units.
- **One queue per node, shared by its slots**, like a Worker's job pool: any slot that becomes free takes the first waiting unit.
- **Queues go from longest to shortest** (LPT): an expensive unit that arrives late does not wait behind the cheap ones to finish last in the build.
- **Criterion:** the unit goes to the node where **the last thing it touches** finishes earliest: itself and the shorter units it overtakes in the queue, which it delays. Those already compiling do not count, because it does not affect them. With nobody to overtake, it is exactly "estimated finish time". The first version chose only by the new unit's finish, and the simulation showed that a slow node then piled up units that jumped ahead of each other.
- **Second builds, units in advance:** `make` asks for units in its own order, so an expensive unit it asks for at the end finishes last, and no placement fixes that. But from the second build the units and their cost are known. At the start, all are placed, from most to least expensive, and when `make` asks for one, placement **adopts** it instead of compiling it again. If it already finished, `fusion cc` finds it in the cache and does not even ask. It is safe by construction: the same thing the build would compile is compiled (same fingerprint), and what the build never asks for is cancelled at the end. It is the "adopting running units" idea of section 3.6, applied at the start of each build.
- **Cost of the algorithm:** each node keeps its queue already played over its slots (when each slot becomes free and when each unit starts), so adding at the end costs one step, and the position in the queue is found by bisection. Placing 20,000 units in advance and adopting them takes about 0.2 s; before, 22 s.
- **Exploration:** a node with a free slot and few measurements is evaluated as if it could be up to 2 times faster than believed, and that margin drops with each measurement (2, 1.5, 1.33…). Without it, a node whose calibration came out too slow would never get units and never be corrected. The price is bounded: at most, a unit goes to a node somewhat slower than the best.
- **Robust learning:** the speed factor is adjusted multiplicatively, and each measurement counts at most as double or half of what was expected. It weighs 0.3 if the unit's cost was known and 0.2 if it had only been estimated from its size. That estimate's error is the same on every node, so comparing them stays fair, and a bad calibration is corrected during the first build. A single badly estimated unit (such as `bcm.c`) barely moves the factor.
- **The network is measured, not assumed:** each send gives its overhead (total time minus compile time and waiting time), and a least-squares regression, weighing recent sends more, splits it into latency and time per byte with any mix of sizes. The first version took the first send as the latency and, if it was large, underestimated the bandwidth. While there are no measurements they count as zero, so the first units serve to measure it.
- **Ties:** the computer that compiles wins (no send and no risk), and then the node's name, so the decision is repeatable.

**Simulation** (real times equal to estimated ones; lower bound = the larger of "the most expensive unit on the fastest node" and "all the work spread over all the capacity"):

| Nodes (seconds per reference unit × slots) | All at once | First build with `make -j` | Second build with `make -j` (in advance) | Lower bound |
|---|---|---|---|---|
| 1 s × 16 + 10 s × 2 | 60.5 s | 96.3 s | 60.0 s | 60.0 s |
| 1 s × 4 + 1 s × 4 | 90.1 s | 133.8 s | 82.9 s | 82.5 s |
| 1 s × 2 + 2 s × 2 + 4 s × 2 | 201.4 s | 276.5 s | 189.0 s | 188.6 s |
| 3 s × 1 + 1 s × 8 | 80.0 s | 133.6 s | 79.4 s | 79.2 s |

With 300 units of different sizes plus a giant file that arrives last. If all are known at once, the result is between 1 % and 9 % above the bound no algorithm can beat. In the first build with `make -j`, the giant arrives when it can no longer be moved ahead and sets the time, as measured with AWS-LC. From the second build, with units in advance, the result is within 0.5 % of the bound. With equal units, placement is optimal: two equal nodes take 50 % of what one takes. With a local calibration 3 times worse than the real one, the first build takes 50.7 s against a bound of 50 s; without exploration or learning during the build it took twice as long.

**Calibration (implemented).** The reference unit is C code generated by Fusion: deterministic and without `#include`, so it is already "preprocessed" and identical on any distribution and C library. It is compiled exactly like a remote unit. On a Worker it is sent as a normal unit and the Master recognizes it by its content and stores the time per node and compiler package (the fastest seen). On the computer that compiles it is measured locally and remembered by compiler identity. Each measurement is the fastest of up to 5 runs: it stops when two agree within 10 %, or after 5 s. `fusion unit calibrate --node N` measures both sides and compares them. What was learned while measuring:

- The functions cannot be `static`: GCC inlines all the ones called only once into the last one, and a giant function makes the time jump unpredictably with size and with the GCC version (3.25 s with 200 functions and 2.3 s with 400). Without `static`, the time grows linearly and steadily. With 100 functions it is about 0.5 s on the ASUS with GCC 13.
- On battery with the power-saving profile, the ASUS takes about 6 s of sustained load to reach its speed: each compilation takes 1.6 s until it suddenly drops to 0.5 s. No measuring rule tells that plateau from a steady speed without waiting a long time. That is why calibration is only a starting point and the algorithm corrects it with the real times, also during the first build.

**Placement on the Master (implemented).** `fusion build` checks whether a Master is running on the same computer (its `build.sock` socket in the data directory) and, if so, passes it to each compiler call. `--local` turns it off.

1. `fusion cc` prepares the unit as in 4b (preprocessed with `-fdirectives-only`) and looks it up in the cache with its own fingerprint (`fusion-cc-key-1-directives-only`). With `-g`, GCC notes in the debug information the options it compiled with, so that object is not identical to the 4a direct compilation's, and they never share an entry. In a distributed build **all** units go this way, also those compiled here, so the result does not depend on where it was compiled. *Exception since 5e.3 (12-12-2026):* on the Master's machine, a unit never compiled here is asked about **before** it is preprocessed (an `ask` message, without code). If the Master answers that it compiles here, it compiles in depend mode, without preprocessing, and is filed under the distributed build's direct key; if it goes to a Worker, the Master asks for the code (`send`) and the unit goes on as always. While the Master does not know the typical size of a unit, it asks for the code before deciding. An older Master refuses `ask` and the unit is asked about as before. *Since 5e.6 (13-12-2026)* units are also asked about this way from another machine: its own Worker answers, without asking the Master, and says to compile here if the compiler package has not reached the Master yet or if the link would take longer to carry the unit than compiling it here (using the last unit's size, as this one is not preprocessed yet). Otherwise it asks for the code and relays it as always. On a bad Wi-Fi, preprocessing only to compile here cost 295 s of CPU in a Git build (30 % more); now 0.1 s. An older Worker refuses `ask` and the unit is preprocessed and sent as before. Units compiled ahead are not asked about this way either.
2. If it is not in the cache, it opens a `Place` channel with the Master and sends it the unit. The channel stays open while the unit lasts. If `fusion cc` goes away (Ctrl+C, make dies), the Master cancels the unit and frees its slot.
3. The first time the Master sees a compiler (by its identity), it packs it if it did not have it, measures this computer with the calibration unit and calibrates the connected Workers that accept units with that architecture. It waits for those calibrations for 30 s at most: a slower Worker joins the placement when it finishes. Those that connect later are calibrated in the background.
4. The Master places the unit with `fusion-scheduler`. If it has to wait for a slot, it waits. If the chosen one is this computer, it answers `CompileHere` and `fusion cc` compiles and returns the time it took, from which placement learns. If it is a Worker, the Master sends it the unit and returns the result, which `fusion cc` stores in the cache.
5. A Worker that fails or disconnects is excluded for that unit, which is placed again. If it fails on two, it is compiled here. A Worker that fails its calibration, or 3 units in a row, is left out of placement for 60 s and then tried again: otherwise each unit would waste a trip with it. A code error is the compiler's answer and is returned as is.

None of this can break the build. A compiler that is not GCC, options a Worker would refuse, a Master that does not answer within 5 s or a socket left behind by a Master that closed badly make the unit compile here. This computer's slots are its logical threads; a Worker's, those it announced when registering (`cpu.logical_threads`). `make -j` limits how many units ask for a place at once, so a `-j` around the sum of the slots is a good choice.

*Tested end to end (`phase4c_distributed`) with Master and Worker on the ASUS and 36 units launched at once: about 16-20 were compiled here and the rest on the Worker, the 36 objects and their `.d` files are identical to those of a build without Fusion, and the second build comes entirely from the cache. Checked that the test fails if the compiler calls do not reach the Master. Validated over Wi-Fi between the ASUS and the X280; a cable is missing.*

**Implemented on 2026-12-06:**
- **In advance in the second build:** `fusion build` keeps, per project directory, the list of units with their cost and files (`history/<sha256 of the directory>.json` in the cache, from the lines each `fusion cc` writes). In a distributed build, the expensive units that must be recompiled (at least twice the median and 1 s, with some file newer than their object) are launched right at the start as `fusion cc` with the same arguments. Each unit being compiled has a lock (`flock`) per cache key: when `make` gets to it, it waits for it to finish and uses the result. Nothing is ever compiled twice.
- **The stragglers' copies** and what was learned about each node, saved on disk, were already in the Master. A node that disconnects stops receiving units and copies at once.
- **Builds from other nodes:** see section 4.
- **E1:** with `FUSION_TIMINGS=1`, `fusion build` splits the units' time into preprocessing, cache, waiting for the Master, compiling here, compiling on a Worker and the rest (network and queue).

### 3.6 Ahead-of-time compilation

**Inputs.** From the last build, Fusion keeps each unit: directory, command, source, headers it depends on (from preprocessing) and its cost.

1. **Watch** with `inotify` the project's directories where the sources and headers are.
2. **Wait until changes stop arriving** (1 s without events), so as not to compile half-saved files.
3. **Compute the affected units** with the reverse index "header → units that use it".
4. **Preprocess each one** at the kernel's lowest priority and check the cache.
5. **Request the missing ones, longest first** (LPT rule): the long ones are the ones that would make you wait. They are compiled on the computer itself at the lowest priority and on the Workers with their usual limits. *Implemented with `nice 19` (any unprivileged user can do it, on any distribution); `SCHED_IDLE` and the minimum cgroup weight remain as an improvement if needed.*
6. **When the build is launched**, a unit already being compiled in the background is not repeated: the build waits for that result. If the file changes meanwhile, the fingerprint no longer matches and the task is cancelled.
7. **It stops on battery**, unless configured otherwise, and when a foreground build needs the slots.

**Why it is always correct:** an ahead-of-time result enters the cache with its fingerprint and is only used if it matches exactly. In the worst case, background CPU is wasted.

*Implemented (2026-12-06) as `fusion watch`, from the 3.5 history. If the system runs out of inotify watches, it says so and explains how to raise the limit. While a `fusion build` runs (which holds its own lock) nothing new starts. If a file is edited while its unit is compiling, that task is discarded and queued again. Each unit compiled ahead of time reports the files it now uses, so an added `#include` is watched without waiting for the next build. End-to-end test `phase4d_watch`: after a header changes, the next build comes from the cache; editing and compiling right away several times, the objects are always those of the current code.*

### 3.7 Work by other computers in their free time (part 4g)

What a slow computer lacks in speed it has in time: in 8 hours, a computer with 10 % of the power does the work of 48 minutes of the fast one.

So that it can **preprocess** by itself, with results identical to those of the computer that compiles, it is sent the tree of headers and sources by content: each file is identified by its hash and only what it does not have yet is sent, as in Bazel's remote execution. This makes it possible to:

- compile new branches and versions of the project in the background, on other computers;
- remove the preprocessing bottleneck when the computer that compiles is the slow one.

**Implemented (2026-12-07): remote preprocessing** (`fusion-build/src/tree.rs`) **and background work on other computers** (with `fusion watch`, below).

- **When:** in a distributed build, a unit already compiled on the computer (it has a manifest, 3.3) that has some file changed since then, for example after a `git pull`. A unit never compiled is not sent this way: it is not yet known which files it uses. Only if the Master has some Worker that accepts trees (`CompileSupport.trees`, `CapacityReply.trees`).
- **What travels:** instead of the preprocessed code, the files its manifest lists, with their current content, the search directories that exist on the computer and the working directory. Everything is packed as if it were the unit's code, so it is compressed against a reference (protocol 5): the units of a project share almost all their headers. Trees have their own reference, separate from that of the preprocessed code, which does not look like it. When a unit, compressed against it, exceeds 32 KB (it brings many new headers), what is sent is the tree followed by the files of the earlier reference it does not bring (`tree::grow`, up to 8 MiB). The Worker does not unpack that part and it only serves as a reference, so each header travels once. It is done on both hops. No content store or round trip to ask what is missing is needed. With Git from the X280, each unit uploads 3.6-5 KB.
- **More units in flight:** since the computer no longer preprocesses, `fusion build` suggests `$FUSION_JOBS` = 1.5 times the slots when there are Workers that accept trees. Measured on the X280 (4 threads, Wi-Fi): 17.6 s with 1.4-1.6 times against 21.7 s with 1 time. Without trees, more units do not help.
- **When it pays off:** when the computer that launches the build is the one going slowly preprocessing. With Git from the X280 it is, and trees win. With AWS-LC from the X280, the units are small (they compile in about 90 ms) and preprocessing on the Worker almost doubles each one's time (168 ms against 90 ms median), so it is 10-15 % slower than without trees. A rule that only sends trees when all the computer's cores are preprocessing was tried: it ended up in the middle in both projects (worse than always trees in Git, worse than no trees in AWS-LC) and was removed. Having the Master send back to the computer the trees that would have to wait for a slot on a Worker was also tried: the Worker is almost never full (in AWS-LC it sent back 24-31 of 240, and more in Git, where trees win), so it did not stay either. What AWS-LC loses is each unit's latency (about 40 ms more on the Worker: 4 ms unpacking, 30 ms `gcc -E` in the sandbox, 3 ms cleaning up), not the load. *Updated 13-12-2026 (5e.4):* after the 5e.3 improvements, from the X280 trees now tie in AWS-LC (20.3 s against 20.4 s without trees) and win in Git (24.1 s against 28.1 s). A third rule, a tree only if the unit took more than 150 ms last time, lost in both (22.4 and 27.5 s) and was removed: trees go whenever they can.
- **On the Worker:** it unpacks the tree and runs the preprocessor of the computer that compiles (the same compiler package) in the sandbox, with the package and the tree mounted as a single file system, at the same paths and in the same directory. Then it compiles the result like any unit. The preprocessing time counts in the unit's time, which is what the Master learns about each Worker. It returns the `.o`, the SHA-256 of the compiled code, the files of its line markers and the `.d`.
- **Why the result is the same as on the computer, or none at all:**
  - The Worker only sees the files sent and the compiler package. It can find fewer files than the computer, never different ones. If the unit now needs one that was not sent, preprocessing fails there and is done on the computer.
  - Finding fewer cannot change which file an `#include` takes or what `__has_include` answers. Every `#include` that runs is in the text of a sent file (whoever includes it was used, so it is sent), so its name is known. That name is looked up in the command's and compiler's directories and, if it is in quotes, also next to the file that includes it.
    - An `#include`: a file with that name on the computer that was not sent only gets in the way if another with that name was also sent. If none was sent, the Worker finds nothing and fails. If it gets in the way, the unit is not sent this way.
    - A `__has_include`: no unsent file with that name may exist on the computer, because its mere existence changes the answer.
    - An `#include` with the name in a macro (Git has one in `sha1dc/sha1.h`) counts as every name the sent files have from where its file is looked up.
    - A `__has_include` with the name in a macro, `#embed` or the time macros rule out the unit.
    - A name with `.` or `..` (`#include "../x.h"`, common in AWS-LC) is looked up in each directory with the normalized path. If, written as is, it is not the same file (a symbolic link in between), the unit is not sent this way (test `dot_paths_are_sent_plain_unless_a_symlink_makes_them_another_file`). They used to be discarded: in AWS-LC only 55 of 305 units went as a tree, now 240.
    - Known limit: a macro that expands to a name with `..` is not modeled (just as direct mode does not see a header that was only looked up by a `__has_include`).
    - In Git, the first versions of the check discarded every unit. They counted each file's folder as a search directory for any name (`bits/byteswap.h` against `/usr/include/byteswap.h`), the `#include`s inside an inactive `#if`, and the macro include of `sha1dc/sha1.h`. Refining it has not relaxed safety: each case it lets through is one in which the Worker either finds the same file or fails.
  - The Worker can only have used sent files. If it used another (for example a header of the compiler package), the result is discarded.
  - Each file is read between two equal `stat`s and with its last modification at least 3 s earlier. The manifest stored afterwards requires those same states, so the `.o` is never stored with a content it did not come from.
- **Cache key:** the one for distributed builds now uses the SHA-256 of the code (version `fusion-cc-key-2-directives-only-sha256`), so it can be computed from what the Worker returns. The earlier distributed entries stop being used once.
- **What it does not do:** the Master's shared cache does not keep these units (their result carries data it does not keep), no copies of them are made, and they do not go to Workers that do not accept trees. An earlier Master, relay or Worker does not say it accepts trees and never receives them.
- **In the background (`fusion watch`):** after a `git pull`, `fusion watch` (3.6) sends the affected units as trees, so the Workers do all the work and this computer only gathers the files. Three details make it useful:
  - **Stored the way the build will ask for it.** An ahead-of-time unit is compiled with another output and without a `.d`, so its direct key is not the build's. That is why `fusion watch` passes the build's options to `fusion cc` (`FUSION_AHEAD_OF`): the tree is sent with them, and the object and the manifest (with the `.d` the Worker returns) are stored with the build's key, without writing anything in the build directory. The build finds them without preprocessing.
  - **It waits until the files are still** for 3.25 s (instead of 1 s): a file changed less than 3 s ago does not travel in a tree.
  - **As many units at once as a build** (`$FUSION_JOBS`), not this computer's threads.
  - If the Master says to compile a unit here, it is compiled with its own options and the build sends it again as a tree (shortcut noted in the code).
- **Shortcut:** on the Worker, preprocessing runs before entering the job's cgroup (in the sandbox and with the preparation time limit, not the job's limits).
- *End-to-end test `units_with_a_changed_header_are_preprocessed_on_the_worker`: after a header changes, the units are preprocessed on the Worker with the same `.o` and `.d` as without Fusion. With a new header that hides the earlier one nothing is sent, and with an `#include` of an unsent file the Worker cannot and it is preprocessed on the computer. Without the check for headers that hide others, the test fails.*

---

## 4. Protocol (version 5)

Thanks to D1, nodes that speak version 2 keep working and never receive units. Version 3 adds compilation units. Version 4 adds keeping jobs during a cut (R5): the Worker keeps them for up to 120 s and, when it reconnects, says which ones it kept and hands over the results of those that finished. Version 5 adds units compressed against an earlier one.

- **`compile_unit`:** toolchain identifier, options, compressed preprocessed code (zstd) and priority (foreground or ahead of time). Result: compressed `.o`, compiler messages, exit code and compile time (feeds algorithm 3.4).
- **Large data:** in chunks, without gRPC's 4 MB per message limit.
- **Toolchains:** the computer that compiles uploads its toolchain to the Master by content, and each Worker downloads it the first time and checks it with SHA-256.
- **Compilation requests:** on the Master's computer, `BuildService` on a Unix socket (`build.sock` in its data directory, mode `0600`), which serves `fusion unit compile` and builds. **From another node**, `fusion build` uses its Worker's local socket (`worker-build.sock`, `0600`), and the Worker passes the requests to `RemoteBuildService`, on the Master's node port, over its mTLS connection. The Master identifies the node by its certificate and checks the `build_permissions` table (`fusion nodes allow-build` / `deny-build`). The node's compiler package is uploaded once (`ToolchainPresence` and then `ToolchainUpload`, 1 GiB per package and 8 GiB in total at most). *Since 5e.6 (13-12-2026)* it is uploaded in the background: units wait for it at most 5 s from its start and then compile on the computer. Before, every unit waited for the upload: on a bad Wi-Fi (31 MB that kept breaking and starting over) a Git build stood still for 27 minutes and kept in `toolchains/received/`, which is never used for the Master's own builds. Each client node has its own scheduler (key `package@node`) and never receives its own units as a Worker. No new protocol version is needed: an earlier Master answers `Unimplemented` and the build is compiled on the computer.
- **Units are not stored in the jobs database:** they are short and many, and someone is waiting for their result. They travel over the same channel as jobs, with their own identifier, and if the Worker disconnects, whoever was waiting gets the error at once.
- **Who can help** (fields added without changing the version; earlier binaries ignore them):
  - `CompileSupport.machine`: hash of the Worker's `machine-id`. A Worker on the Master's machine gets no units from the Master's own builds.
  - `CompileSupport.slots`: how many units it compiles at once within its CPU limit.
  - `CompileHere.alone`: nobody else can help that build. From another node it does not ask again for 10 s. *Since 5e.6 (13-12-2026)*, what that node's Worker sends to compile on the computer (nobody helps, the link is slow or full, the package has not arrived) waits for one of that Worker's turns: as many as threads it may use, counted as `nproc` does (Rust's standard library rounds a CPU quota down: 1 in a 1.4-CPU container). Without turns, `make -j16` on a bad link ran 16 compilers on a 4-thread machine. On the Master's computer it still waits its turn (5e.3): its `make -j` also counts the Workers, and without turns it would run twice as many compilers as threads. A unit gives its turn back when the compiler finishes, before storing its manifest and cache entry. The Master's computer takes one turn fewer than threads (15 of 16): that thread is left to Fusion's work outside the turns (starting each call, the bookkeeping, preprocessing what goes out, the Master); with every thread compiling, that work slowed the compilers by 8 %.
- **Version 5: units compressed against an earlier one** (`CompileUnit.source_base` and `keep_as_base`). A project's units repeat almost all their content (the same headers). The sender marks a unit for the receiver to keep (up to 8 per sender, 8 MiB at most). When it knows it arrived, it compresses the following ones with zstd using that one as a reference (`ref_prefix` and *long distance matching*). With real Git units, 640 KB become 128 KB per unit, for about 10 ms. It is used on both hops, from the computer that compiles to the Master and from the Master to the Worker. If the receiver no longer has the reference (it restarted), it answers `unknown reference unit` and the unit is resent on its own. Nodes of version 4 or earlier receive units as always.
- **Its own connection for builds:** the Worker's relay opens a second mTLS connection to the Master (same certificate and same CA) only for units, so heartbeats and the job channel do not wait behind megabytes of units on a slow network. In the lab, that queue cut the connection. If it cannot open it, it uses the usual one and says so.
- **The Master measures the network speed:** it counts only how long it takes to *receive* each node's units, not how long it takes afterwards to open them (on a busy machine that would look like a slow network). Since many units share the network at once, it divides the bytes received by the time with some unit arriving, not each unit's bytes by its own time. Over a cable, that gave 1–12 MB/s instead of the real GB/s. It reports it in the `fusion-link-bytes-per-second` header of each answer. The speed **drops fast and rises slowly**: two samples in a row below half are taken as they are (the better of the two), because a network that gets worse (cable unplugged, worse Wi-Fi) must be noticed before units pile up on it; a single slow sample is a delay spike, of which Wi-Fi has many, and only counts in the average. A network that improves is believed little by little. In the lab (simulated), the first build after switching to bad Wi-Fi dropped from 84 s to 67 s.
- **Send or compile here** (the Worker's relay):
  - With that speed, before sending a unit the relay estimates when it would arrive, behind the bytes already ahead of it.
  - If it would take longer than compiling it on the computer (calibration time), it is compiled on the computer. Every 5 s one is sent anyway, alone on the network, to keep measuring.
  - Also, an AIMD window limits the units in flight (starts at 64, 256 at most): it grows with each fast result and halves, at most once per second, when a trip takes more than twice what compiling on the computer would cost.
  - With that same speed and the cost of compressing, the relay decides whether to compress against another unit. Over a cable it only compresses one in 16, to keep measuring.
  - In the lab, with bad Wi-Fi, the window alone let dozens of units pile up: 15 s of waiting per unit and 411–514 s per build. With the estimate it is 60–66 s, the same as the computer alone.
- **No compression for a Worker on the Master's machine:** there is no network to save, only CPU to spend (in the lab, ~0.3 s per Git build).
- **Shared cache on the Master:** the Master keeps the correct results the Workers return (`shared-cache/`, 2 GiB at most) with a fingerprint it computes itself (Fusion version, toolchain, compiler, options and code), so no client can poison it. A unit any computer already compiled comes back at once without taking any Worker. The `fusion build` summary says how many came from there.
- **`Capacity`** (in `BuildService` and `RemoteBuildService`): how many units the computer that launches the build and the Workers that can help it can compile at once. `fusion build` says so and passes it to the build in `$FUSION_JOBS` (`make -j$FUSION_JOBS`). An earlier Master answers `Unimplemented` and the computer's threads are used.
- **Measured and discarded:**
  - With nobody helping, using the local path (`--local`) instead of the distributed one is slower: 71.4–71.8 s against 67.1–67.5 s in the lab.
  - Asking the Master's cache for the fingerprint before sending the unit does not pay off. On a network slow enough for it to be worth it, downloading the object (~100 KB) already takes longer than compiling it. On a good network, the Master already checks its cache before compiling.
  - Compressing the returned objects against an earlier one gains nothing with real Git objects (729.8 KB against 730.6 KB per 2.2 MB): the machine code and debug information differ in each file. Going from zstd level 1 to 3 saves 5 % and costs 33 % more time.
- **D2:** each job's start carries the Worker's Fusion version, the declared version of the job type and the program's SHA-256; the Master stores them with the job.
- **S1:** the Master copies its database with SQLite's backup API every day (keeping 7) and before each schema change (`PRAGMA user_version`); `fusion master backup` and `restore`.

---

## 5. The same compiler on every node

- **`fusion toolchain pack`** packs the compiler of the computer that compiles: the driver, `cc1`/`cc1plus`, `as` (GCC) or the `clang` binary, their libraries according to `ldd`, **the dynamic loader and glibc**. It includes no headers: the code arrives preprocessed.
- **On the Worker** it runs with that package as its root, so it works even if the Worker has another glibc or musl. Only the Linux kernel is shared.
- **Sandbox:** bubblewrap without network (`--unshare-all`), a read-only root and a single temporary directory, inside the job's cgroup. Without `/proc`: the compiler does not need it, it would show the Worker's processes, and containers (Docker, Podman, LXC) often forbid mounting it. At start, the Worker tries a sandbox with the same namespaces and mounts as a real unit, so as not to offer a sandbox that then fails on every unit.
- **Package paths:** GCC can give paths with `..` (`/usr/bin/../libexec/…/cc1`) if it is outside its prefix, or an absolute path for `as` if it was configured with `--with-as`. The package keeps the normalized paths, and `as` both at `/usr/bin/as` and at its absolute path.
- **Dynamic loader:** kept at the exact path each binary asks for in its ELF header (`PT_INTERP`), which is the one the kernel uses. `ldd` can show another path for the same file: on Arch, `/lib64/ld-linux-x86-64.so.2 => /usr/lib64/…`, and `/lib64` is a link the sandbox does not have.
- **Without user namespaces** (hardened kernels, some old or restricted distributions): the Worker explains it at start and to the Master, and accepts no units. *An alternative without a sandbox (`--allow-unsandboxed-compile`) remains pending: the sent compiler needs its own dynamic loader and libraries at their absolute paths, and that is exactly what the sandbox provides. Doing it without one requires rewriting the binaries' paths; it will be studied if needed.*
- **Architecture:** the package keeps its architecture; a Worker of another one refuses it with a clear message.
- **Activation:** the Worker's owner turns it on with `fusion worker join --compile-units`, following the `--allow-unlimited` model.
- **How code is preprocessed for another computer (measured with GCC 13 and 16):** with plain `-E`, the debug information changes, because the columns of expanded macros shift. That is why `-E -fdirectives-only` is used, which resolves the `#include`s but leaves macros unexpanded, and it is compiled with `-fpreprocessed -fdirectives-only`:
  - the machine code and debug information are the same as when compiling the source;
  - with `-g`, the only difference is that GCC notes `-fdirectives-only` among the options used (none with `-gno-record-gcc-switches`);
  - in a distributed build, all units, local ones included, use this same method, so the result does not depend on where it is compiled;
  - units with macros in the debug information (`-g3`) are always compiled locally;
  - so are those that ask for code for the computer's own CPU (`-march=native`, `-mcpu=native`): another node would compile for its own. Checked on 2026-12-08: without this rule, a build on the X280 received from the ASUS objects with AVX-512 instructions (24 of 25, also from the Master's cache) and the program crashed with `Illegal instruction`; with it, the 25 units are compiled on the X280 and the program works. `-mtune=native` does not change which instructions are used and is still distributed.
- **Checked on Pop!_OS 24.04:** the system's GCC 13.3 (15 files, 74 MB, 31 MB compressed) runs in bubblewrap with only its package as the file system and gives **byte-for-byte identical objects** to those of a local compilation of the same unit, also with `-g`.
- **With GCC 12 or earlier and `-g`** (checked on 2026-12-08 with the X280's gcc-12 compiling on the ASUS): the code is identical, but the debug information is not, because those versions note in `DW_AT_producer` the compilation options, including `-fdirectives-only`, which the distributed unit needs. GCC 13 no longer notes it.

---

## 6. Distribution compatibility

| Requirement | What for | If missing |
|---|---|---|
| `gcc` or `clang` | Compiling | Without it there is nothing to compile |
| `inotify` (all Linux) | Ahead-of-time compilation | No ahead-of-time work; cache and distribution work |
| cgroups v2 + systemd | Limits on Workers (Phase 3b) | The Worker warns; without limits only with `--allow-unlimited` |
| bubblewrap + user namespaces | Sandbox | No remote units on that Worker, unless `--allow-unsandboxed-compile` |
| Same architecture as the toolchain | Remote units | That Worker gets no units for that toolchain |

- **CI:** a matrix of containers (Debian, Ubuntu, Fedora, Arch, openSUSE and Alpine) builds Fusion and runs all tests with each distribution's compiler, **sandbox included**: the containers are launched with permission to create namespaces, and `FUSION_REQUIRE_SANDBOX=1` makes the sandbox tests fail instead of skipping.
- **Releases:** a static binary (musl) on GitHub Releases, with no dependencies.
- The documentation will have a "tested on" table updated with each real test.

---

## 7. Security

- Compilation units are **optional**: the Worker's owner turns them on with `--compile-units`. The Worker also checks each unit: only compiler options, none that name files, load code (`-fplugin`, `-B`, `-specs`, `@file`) or write extra outputs.
- **Launching builds from a node that is not the Master** requires explicit permission on the Master (`fusion nodes allow-build <node>`). Without it, only the Master's computer launches builds.
- **Remote units:** sandbox without network, cgroup with limits, unprivileged user and a list of forbidden options (section 3.1).
- **Toolchains:** checked by hash and only accepted from the paired Master (mTLS).
- **The local cache** belongs to the user (mode `0700`). An entry is only used if its fingerprint matches: even if someone wrote to it, it would only affect that user.

---

## 8. Plan by parts

Each part ends with automatic tests, documentation and a validation on real machines before moving to the next.

| Part | Content | Automatic tests | Validation on machines |
|---|---|---|---|
| **4a** | `fusion cc` (classification 3.1, fingerprint 3.2), local cache 3.3, `fusion build` with the `PATH` disguise, `fusion cache stats/clear`. Works without a Master | Classification; fingerprint; concurrent cache and size limit; end to end with a C project: identical objects with and without Fusion, hits after `make clean`, changing a header **never** reuses an old `.o`, identical `-MD` dependencies, errors and warnings | Compile Git with `fusion build`, `make clean` and compile again; measure the times |
| **4a.2** | CI matrix across distributions | The matrix itself | — |
| **4b** | Compiler package (`fusion toolchain pack`), store on the Master and `GetToolchain`, sandbox on the Worker (`--compile-units`), protocol 3 with compilation units, and `fusion unit compile --check` | Deterministic packing; installation checked by hash; paths that do not escape; sandbox with the same `.o` as locally; end to end with Master and Worker (with a sandbox, or checking the explanation without one) | One computer's unit compiled on the other, with a different GCC version installed |
| **4c** | Calibration of each node (3.4), placement 3.5 on the Master (`fusion-scheduler` crate), build sessions from any node with permission, failures and reassignment | Simulation of the algorithm with fictitious nodes of different speeds; end to end with 2 local Workers | Git and AWS-LC from each of the two computers, over a cable and over Wi-Fi |
| **4d** | `fusion watch`: ahead-of-time compilation 3.6 | Edit a header → the next build hits the cache; edit midway → never an old result | A real edit-compile cycle |
| **4e** | Robustness: cuts in the middle of a build, D2 (Fusion and toolchain version in each unit), S1 (copy of the Master's database) | Kill a Worker in the middle of the build: it finishes well | Cut the cable in the middle of the build |
| **4f** | Test bench (section 9) and results document | — | The measurements |
| **4g** | File tree by content: remote preprocessing and work in other computers' free time (3.7) | Remote preprocessing identical to local | Build after `git pull` with earlier work by another computer |

---

## 9. Test bench

- **Two reference projects**, at a fixed version:
  - **Git**: many similar files;
  - **AWS-LC**: dominated by one giant file.
- **Situations:**
  1. From scratch.
  2. After `make clean`.
  3. **Replaying the real history:** go commit by commit, wait a fixed time (0, 5 and 30 s) and compile. That measures real edits, not invented ones.
- **Measurements:** the user's waiting time (median of 3), CPU used on each computer, cache hits and, per unit, the E1 breakdown: preprocessing, fingerprint, send, wait, compile and return.
- **On whatever computers there are**, without depending on a particular model. The script prints each node's CPU and memory next to the results.
- The results are published as they are in `docs/`, good or bad.

*Implemented in `bench/bench.sh` (2026-12-06): situations 1 and 2 with and without cache, and distributed if there is a Master; the E1 breakdown, with `FUSION_TIMINGS=1`. Replaying the real history (situation 3) is not in the script yet. Results in [compilation-results.md](compilation-results.md). Since 2026-12-08 each distributed run adds a `#define` with a new value to a common header (and restores it at the end): before, from the second run on, the units came from the Master's shared cache and the median did not measure compilations. The published results were not affected, because that cache was emptied by hand in each round.*

*`bench/net-battery.sh` (2026-12-08), to compare Wi-Fi and cable: from the Master's computer, it runs on the other computer the link check (route, ping, Wi-Fi data), `bench.sh git`, distributed builds with the Master's Worker busy halfway through (alternating with quiet builds, with medians), the bytes through the interface and, if asked, an access point change in the middle of a build; meanwhile it records the radio statistics of both computers every second.*

---

## 10. Risks

| Risk | Mitigation |
|---|---|
| Reusing a wrong `.o` | Fingerprint with the preprocessed code, the compiler and all options; specific "header change" tests |
| Ahead-of-time work bothers the user | `SCHED_IDLE`, minimum cgroup weight, pause on battery and when a build needs it |
| Projects with one giant file | Only the cache and ahead-of-time work solve it; the test bench shows it honestly |
| A system without a sandbox | Detection and a clear message; an explicit alternative |
| Many watched files | The `inotify` limit is detected and how to raise it is explained |
| Different warnings when compiling `.i` remotely | Documented; the generated code does not change |

---

## 11. Expected gains

AWS-LC values measured or computed from measurements on the ASUS. To be confirmed in 4f.

| Situation | Without Fusion | With Fusion |
|---|---|---|
| First build from scratch on the fast computer | 16.9 s | 16.9 s (0 %: physical limit) |
| After `make clean`, a branch switch, an undo… | 16.9 s | ~1 s (−94 %) |
| Edit and compile once ahead-of-time work has finished | up to 16.9 s | ~0.5–1 s (−94 % to −97 %) |
| Slow computer helped by a fast one, from scratch | limit: its own power | 4 to 5 times faster depending on the measured power ratio; more with 4g |
| Projects with many similar files and more computers | one computer's power | grows with the total power, until preprocessing becomes the limit (about 6 times that of the computer that compiles, without 4g) |
