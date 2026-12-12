# Results of compiling with Fusion

*Español: [../resultados-compilacion.md](../resultados-compilacion.md)*

Real measurements with `bench/bench.sh` (part 4f). They are published as they come out, good or bad. Each case is the median of 3 runs, always after `make clean`.

## Git 2.47.1 on a single computer (2026-12-06)

- **Computer:** ASUS TUF A16, AMD Ryzen 7 260 (16 threads), 30.6 GiB of memory, Pop!_OS 24.04 LTS, GCC 13.3.0.
- **Build:** `make -j16 NO_CURL=1 NO_OPENSSL=1 NO_EXPAT=1 NO_TCLTK=1 NO_GETTEXT=1`, with 518 compilation units.
- **Fusion:** release binary of this repository, with no Master running.

| Case | Time (median) | Computer's CPU (median) |
|---|---|---|
| Without Fusion | 10.95 s | 128.2 s |
| Fusion on this computer, empty cache | 12.72 s | 149.2 s |
| Fusion on this computer, full cache | 3.47 s | 28.0 s |

**What these numbers say:**

- **Empty cache:** with the cache empty, Fusion costs 16 % more time and CPU. To compute each unit's fingerprint it preprocesses it once, and then stores it in the cache.
- **Full cache:** with the cache full, the build takes 3.2 times less time and uses 4.6 times less CPU. All 518 units come from the cache; the time left is preprocessing, linking and the `make` steps that do not compile.
- **When it pays off:** the cache pays off from the second build of the same code, for example when switching branches and back or after `make clean`.

**The distributed cases** are in the next sections, over Wi-Fi (X280) and over cable (T410).

## First test distributed between two computers, over Wi-Fi (2026-12-06)

- **Computers:** the ASUS (Master) and a ThinkPad X280 with Linux Mint 22.3 (Worker), over Wi-Fi: 200 ms average ping and 6.7 % loss.
- **Version:** commit `544c5c3`. **Build:** Git 2.47.1, 518 units.

| Case | Without Fusion | Distributed |
|---|---|---|
| Build launched from the ASUS | 14.4 s | 15.2 s |
| Build launched from the X280 | 90.2 s | 189.5 s |

**What these numbers say:**

- **From the ASUS:** the X280 only received 4 units, and copies on the ASUS won 2 of them. With that network, the X280 could not help.
- **From the X280:** the ASUS had no Worker, so it compiled nothing. All 518 units were compiled on the X280, but first each one asked the Master over Wi-Fi (840 ms median). That is why it took twice as long.
- **No improvement was shown.** The changes that came afterwards (not asking the Master if nobody can help, a Worker on the Master's machine, the measured network and compressed units) were measured in the lab in a later section. It was repeated on 2026-12-07 with a Worker on the ASUS and a stable network (next section).

## Git distributed from the X280, over Wi-Fi (2026-12-07)

- **Computers:**
  - ASUS: Master and a Worker (`asus-worker`, 15 units at once).
  - X280: Intel Core i3-8130U (4 threads), 7.5 GiB of memory, Linux Mint 22.3, GCC 13.3.0. Launches the builds with `fusion nodes allow-build`.
- **Network:** Wi-Fi, with the X280 pinned to one mesh node and power saving off; 4-40 ms ping.
- **Version:** commit `7fd779e`, plus the fix to the network measurement in the last table.
- **Build:** Git 2.47.1, 518 units. `bench/bench.sh` with `RUNS=3`, `-j4` not distributed and `-j20` distributed.

| Case (from the X280) | Time (median) | X280's CPU (median) |
|---|---|---|
| Without Fusion | 97.46 s | 385.5 s |
| Fusion on this computer, empty cache | 146.45 s | 580.4 s |
| Fusion on this computer, full cache | 8.74 s | 31.1 s |
| **Fusion distributed, empty cache** | **24.22 s** | — |

**The distributed case** is the median of 3 clean rounds (23.20, 25.35 and 24.22 s). In each round the Master and the Workers were restarted, with the shared cache empty. All 518 units were compiled on the ASUS. The resulting program works. The test bench first gave 132.0 s; the explanation is further down.

**What these numbers say:**

- **Distributed:** 4 times faster than without Fusion. It is the first time distribution speeds up a build between two real computers.
- **What is left:** mostly preprocessing on the X280 (535 ms median per unit) and asking the Master where to compile each unit (127 ms median, in parallel). Preprocessing on another computer (part 4g) is what would lower it further.
- **Full cache:** 11 times faster; 511 of the 518 units come from the cache without preprocessing.
- **Empty cache, not distributed:** Fusion costs 50 % more time on the X280 (16 % on the ASUS). Preprocessing each unit to compute its fingerprint weighs more on a slow computer.

**The first attempt (132.0 s).** The test bench was launched with a Master that had been running all morning, during which the X280 had jumped between two Wi-Fi networks. In the first three distributed builds the ASUS compiled nothing, and in the one with the breakdown only 343 of 518 units. After restarting the Master, an A/B test gave about 24 s both with the earlier version and with a change being tried (dropped). The most likely cause is the network speed measured during the jumps, which the Master kept even when the node reconnected. It now forgets it on reconnection, but that cause has not been reproduced on the machines.

**Wi-Fi cut in the middle of a build** (the X280's Wi-Fi turned off for 10 s, 10 s into build A; the Master is not restarted between builds):

| Build | Earlier version | With the fix |
|---|---|---|
| A, with the cut | 43.11 s (45 units on the X280) | 46.64 s (22 on the X280) |
| B, right after | 22.81 s (0 on the X280) | 22.38 s (0 on the X280) |
| C | 24.25 s | 23.07 s |

- **Result:** the build with the cut finishes well and the next one is fully distributed again, with both versions. Builds B and C take almost everything from the Master's shared cache.
- **Why this cut does not reproduce the 132 s:** when the radio is turned off, the connection breaks at once and the units do not get stuck.

## Git distributed from the ASUS, over Wi-Fi (2026-12-07)

- **Same computers and version** as in the previous section. This time the ASUS launches the build. The ASUS's Worker gets no units from builds on its own computer, so only the X280 can help (3 units at once).
- `bench/bench.sh` with `RUNS=3`, `-j16` not distributed and `-j19` distributed.

| Case (from the ASUS) | Time (median) | ASUS's CPU (median) |
|---|---|---|
| Without Fusion | 11.10 s | 127.1 s |
| Fusion on this computer, empty cache | 12.23 s | 152.6 s |
| Fusion on this computer, full cache | 5.35 s | 9.9 s |
| Fusion distributed, empty cache | 14.12 s | 150.2 s |

**What these numbers say:**

- **Distributing does not help from the fast computer.** The Master sent no unit to the X280. Each unit takes 177 ms on the ASUS (median), and the X280 is 2.8 times slower per thread, with 3 slots against 16, plus the network. The decision is the right one.
- **What is lost** against compiling without Fusion is its own cost: preprocessing for the fingerprint (50 ms median per unit) and asking the Master where to compile (9 ms).
- **In short:** distribution speeds up the slow computer (X280: from 97.5 s to 24.2 s) and cannot speed up the fast one with a much slower helper. This matches the work-conservation argument in section 1 of the design.

## Depend mode on the X280 (2026-12-07)

What Fusion costs when it compiles alone, with the cache empty. Depend mode (see [3.3](distributed-compilation.md)) compiles units that were never compiled without preprocessing them first, if the build does not use `-MMD`. Git uses `-MMD`, so to measure it Git was compiled with `COMPUTE_HEADER_DEPENDENCIES=no` (no `.d`). Each case with `make clean` and the cache empty, `make -j4`, on the X280 alone (`--local`):

| Case | Round 1 | Round 2 |
|---|---|---|
| Without Fusion | 63.5 s | 79.3 s |
| Fusion before the change | 94.8 s | 95.4 s |
| Fusion with depend mode | 82.1 s | 82.7 s |

- Depend mode saves about 13 s (14 %) in both rounds.
- The case without Fusion varied a lot between rounds (63.5 and 79.3 s), probably because of the X280's temperature. With the average, Fusion goes from costing 34 % more to 16 % more.
- The next build after `make clean`: 7.1 s, 511 of 518 units from the cache without preprocessing.
- On the ASUS (16 threads), what Fusion adds outside the compiler is ~10 ms per unit (5.3 s adding up the 518, `FUSION_TIMINGS=1`); with depend mode the build stays within the noise of the case without Fusion (11.2–12.6 s against 10.6–13.2 s).
- With `-MMD` (Git as is), nothing changed: those units were still preprocessed. *Since 5e.2 (12-12-2026) depend mode also works with `-MMD`: see the 5e section.*

## Preprocessing on the Worker (4g) from the X280 (2026-12-07)

Git 2.47.1 launched from the X280 (Wi-Fi), with the Master and a Worker on the ASUS. Before each build a different comment is added to `git-compat-util.h`, which almost every unit includes, and `make clean` is run. So neither the X280's cache nor the Master's helps. 4g (the X280 sends each unit's files and the Worker preprocesses) is compared with the earlier binary (the X280 preprocesses and sends the result). Each case uses the `-j` that `fusion build` suggests (`$FUSION_JOBS`). There were two rounds.

| Case | Round 1 | Round 2 | Units preprocessed on the Worker |
|---|---|---|---|
| With 4g (`-j28`) | 17.6 s | 17.6 s | 458 of 517 |
| Without 4g (`-j19`) | 19.6 s | 21.9 s | 0 |

**What these numbers say:**

- **It is faster:** by 10 to 20 %.
- **The results are correct.** In both rounds, the 518 objects are byte-for-byte identical to those of the build without 4g, and `./git --version` works.
- **Why it wins:** the X280 stops preprocessing (per unit, 114 ms instead of 247 ms with the machine loaded) and can keep more units going. Without 4g, raising `-j` does not help: with `-j32` and `-j40` it takes the same or longer (19.2 and 20.4 s), because the X280 is already at its limit preprocessing.

**How it got here (the first version was slower: 24 s against 21-23 s):**

1. **Paths with `./` and `dir/../`:** the `.d` writes them that way and they were refused, so only 172-204 units went as a tree. Now they are sent with their plain path if it is the same file (test `dot_paths_are_sent_plain_unless_a_symlink_makes_them_another_file`).
2. **Bytes per unit:** each tree uploaded 173 KB median, against 11 KB of preprocessed code, because the compression reference was that of the preprocessed units, which does not look like a tree. Now trees have their own reference, and when a unit brings many new headers (more than 32 KB compressed), the reference grows with all the files already sent, in a part the Worker does not unpack. Result: 3.6-5 KB per unit (test `a_tree_grows_the_reference_only_with_many_new_files`).
3. **The Worker's time:** the time the Worker takes to preprocess now counts in the unit's time, so the Master knows its real speed.
4. **Units in flight:** with trees, `fusion build` suggests 1.5 times the slots (`-j28` instead of `-j19`).

**Measurements that ruled out other causes:** the Master opens each unit in 3 ms and forwards it in about 6 ms; the Worker prepares it (unpacking and preprocessing) in about 40 ms; compressing the returned objects at a higher level would only save 10 %.

**Over cable and with the T410:** see the 2026-12-11 section below.

## `fusion watch` with preprocessing on the Worker, from the X280 (2026-12-07)

Same setup (Git on the X280, Master and Worker on the ASUS). With `fusion watch` running, a comment is added to `git-compat-util.h` and the time is measured until it says the units are ready; then the build. Two rounds.

| Case | `fusion watch` finishes | X280's CPU | Build afterwards |
|---|---|---|---|
| With trees | 17.7 s | 42 s | 6.6-6.9 s |
| Without trees | 41.8-44.3 s | 54-59 s | 15.5 s |

The 518 objects are byte-for-byte identical to those of the case without trees and Git works. For this to hold, the early result is stored with the arguments the build will use (its `.d` included), and `fusion watch` waits for 3.25 s of calm (the most recent files are not sent as a tree).

## AWS-LC 1.41.1 from the X280, over Wi-Fi (2026-12-07)

Same setup, with AWS-LC (CMake, 383 objects, many small C units). A comment is added to `include/openssl/base.h`. Without Fusion, `-j4`: 49.0 s.

| Case | Without trees | With trees |
|---|---|---|
| Build after the change (11 builds without trees, 13 with) | 14.6-17.2 s | 16.9-19.1 s |
| `fusion watch` finishes | 31.8 s | 21.7 s |
| Build after `fusion watch` | 8.5 s | 5.5 s |

In every case, 0 of 383 objects differ.

- **At first almost no trees went** (55 of 305 units): AWS-LC uses `#include "../x.h"`, and those names were discarded. Now they are looked up with the normalized path if it is the same file, and 240 go. What is left out is mostly C++ units with a `__has_include` of a libstdc++ header (`pstl_config.h`) the Worker does not have: discarding them is right.
- **In the build, trees lose 10-15 %:** the units compile in about 90 ms, and preprocessing them on the Worker almost doubles its time per unit (168 ms median against 90 ms). With units this short, that latency weighs more than what the X280 saves (34 s of CPU against 39 s), and the X280 was not at its limit either. The Worker was not full (see below). With Git it is the other way round, and that is why trees win there.
- **An intermediate rule was tried** (preprocess on the computer while it has a free core, and send trees only when it does not): AWS-LC 15.5-18.5 s, Git 20.7-21.0 s (against 18.7-19.8 s with trees and 22.2-22.5 s without). It wins in neither and was removed.
- **Nor because of the Worker's load:** having the Master send back to the computer the trees that would have to wait for a slot was tried. It sent back 24-31 of 240 in AWS-LC and 67-84 in Git: the Worker is almost never full, so the rule acts more where trees win. It was removed. On the Worker, a tree costs about 40 ms (4 ms unpacking, 30 ms preprocessing in the sandbox, 3 ms cleaning up). That batch was done with worse Wi-Fi (without trees, 22-26 s instead of 15 s), so its times are not comparable with the ones above.
- **In the background they do win:** `fusion watch` finishes earlier and the next build finds everything without preprocessing.
- **The first build** (empty cache, no manifests, so no trees): 45.6 s against 49.0 s without Fusion. Not investigated further.

## Git over cable with the T410 (2026-12-11)

- **Computers:**
  - ASUS: the one above (16 threads, GCC 13.3.0). Master and Worker.
  - ThinkPad T410: Intel Core i5 M 520 (4 threads, from 2010), 5.6 GiB of memory, Manjaro, GCC 16.2.1. Worker; it launches builds with `fusion nodes allow-build`.
- **Network:** direct cable between the two, at 1 Gb/s (10.10.10.1 and 10.10.10.2).
- **Calibration** (`fusion unit calibrate`, the same GCC on both): the T410 takes 1.43 s and the ASUS 0.44 s, 3.3 times as long.
- **Build:** Git 2.47.1 as above. GCC 16 defaults to C23, and Git 2.47.1 does not build that way (`unreachable` is now a macro): on the T410, `CFLAGS += -std=gnu17` was added in `config.mak`, the same for every case.

**From the T410** (`make -j4` alone; `-j28` distributed):

| Case | Time (median) | CPU of the T410 (median) |
|---|---|---|
| Without Fusion | 138.52 s | 538.6 s |
| Fusion on the T410, empty cache | 177.30 s | 693.9 s |
| Fusion on the T410, full cache | 11.52 s | 36.9 s |
| Fusion distributed, empty caches | 58.53 s | 222.6 s |

**From the ASUS** (`make -j16` alone; `-j28` distributed; the X280 drained):

| Case | Time (median) | CPU of the ASUS (median) |
|---|---|---|
| Without Fusion | 12.34 s | 149.8 s |
| Fusion on the ASUS, empty cache | 14.92 s | 192.0 s |
| Fusion on the ASUS, full cache | 3.16 s | 19.5 s |
| Fusion distributed, empty caches | 16.07 s | 218.3 s |

**What these numbers say:**

- **The T410 builds Git 2.4 times faster** with the ASUS helping over the cable (58.5 s against 138.5 s), and uses 2.4 times less CPU. The ASUS compiled 517 of the 518 units.
- **What is left on the T410 is preprocessing:** 731 ms median per unit (820 s of CPU in all), plus 279 ms waiting for the Master's answer. Compiling on the ASUS takes 139 ms, and the trip over the cable 125 ms with the queue.
- **From the ASUS, distributing does not help:** the Master sent 3 of 518 units to the T410, as with the X280. That is the right choice for a helper 3.3 times slower with 4 slots.
- **Empty cache without distributing:** Fusion costs 28 % more on the T410, 21 % on the ASUS.
- **Full cache on the T410:** from 138.5 s to 11.5 s, 12 times less.

**AWS-LC 1.41.1 from the T410** (1 run per case, not 3; `make -j4` alone and `-j28` distributed). AWS-LC 1.41.1 does not build as it is with GCC 16 either: a new warning (`discarded-qualifiers`) is an error with its `-Werror`, so it was built with `CFLAGS=-Wno-error=discarded-qualifiers` in every case, and with `CMAKE_POLICY_VERSION_MINIMUM=3.5`, because CMake 4 no longer accepts its `cmake_minimum_required(VERSION 3.0)`.

| Case | Time | CPU of the T410 |
|---|---|---|
| Without Fusion | 118.58 s | 413.5 s |
| Fusion on the T410, empty cache | 132.49 s | 469.4 s |
| Fusion on the T410, full cache | 6.40 s | 21.8 s |
| Fusion distributed, empty caches | 75.77 s | 242.7 s |

- **The T410 builds AWS-LC 1.6 times faster** with the ASUS helping (306 of 315 units on the ASUS). It gains less than with Git: AWS-LC's units are shorter, and the T410 still preprocesses each of them.
- The time breakdown (E1) of this round is not valid: `bench.sh` appended a `#define` to the header on every run without removing the earlier one, and with `-Werror` the redefinition broke preprocessing. It is fixed now.

## Preprocessing on the Worker (4g) from the T410, over cable (2026-12-11)

Git 2.47.1 launched from the T410 (1 Gb/s cable), with the Master and a Worker on the ASUS. It is the same method as with the X280: before each build `git-compat-util.h` is changed and `make clean` is run, with the `-j` that `fusion build` proposes (`-j28`). This time there are 5 s between the change and the build, as happens while programming. Without trees means the same with `env -u FUSION_TREES make`. Two series of two rounds each:

| Case | Series 1 | Series 2 | Units preprocessed on the Worker |
|---|---|---|---|
| Without trees | 35.5 and 34.4 s | 35.0 and 33.9 s | 0 |
| With trees | 35.0 and 35.3 s | 34.8 and 35.9 s | 147-158 of 513 |

The same build without Fusion (`make -j4` on the T410): 139.4 and 154.8 s.

- **Here 4g does not change the time:** the difference is within the noise. The distributed build already takes 35 s against 139 s without Fusion, because with the manifests of the earlier build the T410 only preprocesses what changed.
- **Only about 30 % of the units go as trees,** and that is right. The T410 has `/usr/include/sha1.h` (from the libmd package), which has the same name as a Git header. Fusion does not send a unit as a tree when the Worker could take another file with that name (306 units because of `sha1.h`, a few more because of `archive.h` and `tar.h`). Those units are preprocessed on the T410 as before.
- **The results are correct.** They were compared with a normal `make` on the T410, with the same header:
  - **Machine code:** the same in all 518 units (objects compared without their debug information).
  - **Debug information:** equal in 517, except the list of options GCC records (`-fdirectives-only`, already known). In `read-cache.o` some variable location lists change too. Compiling that file by hand on the T410 with `-E -fdirectives-only` and then `-fpreprocessed -fdirectives-only`, without Fusion or a network, gives exactly the same, so GCC 16 with that option causes it, not the network or the Worker. Git works (`./git --version`).
- **A trap when measuring:** switching scripts between rounds changes the key of the manifests, and the first round with the new script finds none. It is not a Fusion bug: only compare rounds launched the same way.

## Distributed lab in Docker (2026-12-07, simulated)

**This is not a validation:** the two "computers" are containers on the ASUS and the networks are simulated with `tc netem`. It is for comparing versions under the same conditions, not for saying how much Fusion speeds things up on real computers.

- **"ASUS":** Master and Worker, 12 threads. **"X280":** Worker that launches the build, 4 threads limited to the X280's measured power (2.8 times slower per thread).
- **Networks:** cable (1 ms); Wi-Fi (60 ms average, peaks up to 230 ms); bad Wi-Fi (190 ms average, peaks of 1.2 s, 6.7 % loss), copied from real pings.
- **Build:** Git 2.47.1, `make -j16`, 518 units. Without Fusion, on the X280: 54.7 s.
- **Versions:** the "earlier" one is commit 544c5c3; the "current" one includes direct mode, the network measurement on the Master, the decision to send or compile on the computer, and a speed estimate that drops quickly.

| Case (from the X280) | Earlier | Current |
|---|---|---|
| Cable, empty cache (median of 10, alternating A/B) | 19.5 s | 19.4 s |
| Cable, Master's cache full (median of 5) | 16.4 s | 16.4 s |
| Cable, X280's cache full | — | 4.7 s (511 of 518 without preprocessing) |
| Wi-Fi, first build after the cable | 43 s | 23.2 s |
| Wi-Fi, following ones | 43 s | 20.3–20.9 s |
| Bad Wi-Fi, first build after the cable | 860 s | 64.5 s |
| Bad Wi-Fi, following ones | 860 s | 67.5–70.3 s |
| Bad Wi-Fi, X280's cache full | — | 5.1 s |
| Nobody helps (the ASUS's Worker stopped) | ~67 s | 67.2–69.3 s |
| Lost connections | many | 0 |

**What these numbers say:**

- **Cable:** the same as before. The A/B test (earlier and current alternating, 5 rounds) shows no difference above the noise.
- **Bad Wi-Fi:** from 860 s to about 67 s. Now the X280 itself compiles what would take longer to reach the Master than to compile, and only sends what pays off. It stays close to the "nobody helps" case: with that network, helping barely pays off.
- **Network change:** the first build after moving from the cable to a worse network no longer waits for the measurement to catch up (before, 34 s on Wi-Fi and 84 s on bad Wi-Fi).
- **X280's cache full:** about 5 s on any network, because 511 of the 518 units come from the cache without preprocessing.
- **What does not improve:** on bad Wi-Fi, a full Master cache does not help (66 s), because the units are compiled on the X280 before it gets to ask.

**Still missing:** with normal Wi-Fi, it was repeated on the real computers on 2026-12-07 (previous section: 24.2 s, against the lab's 20-21 s). The cable was measured with the T410 on 2026-12-11 (earlier sections). Bad Wi-Fi on real computers is still missing.

## How to repeat it

```bash
RUNS=3 bench/bench.sh git        # or aws-lc
```

The script's error output describes the computer (CPU, memory, compiler and distribution) and the normal output is the table. If there is a Master on the computer (or a Worker allowed to launch builds), the script adds the distributed case and says where the units' time went (`FUSION_TIMINGS=1`). In a distributed build, set `JOBS` to the sum of the threads of all computers.
