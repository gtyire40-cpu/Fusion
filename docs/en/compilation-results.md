# Compilation results with Fusion

*Español: [../resultados-compilacion.md](../resultados-compilacion.md)*

Real measurements with `bench/bench.sh`, published as they come out, good or bad. Each case is the median of 3 runs, always after `make clean`, unless stated otherwise. Measured in December 2026.

**Machines:**

| Machine | CPU | Memory | System | Compiler |
|---|---|---|---|---|
| ASUS TUF A16 | AMD Ryzen 7 260 (16 threads) | 30.6 GiB | Pop!_OS 24.04 | GCC 13.3.0 |
| ThinkPad X280 | Intel Core i3-8130U (4 threads) | 7.5 GiB | Linux Mint 22.3 | GCC 13.3.0 |
| ThinkPad T410 | Intel Core i5 M 520 (4 threads, from 2010) | 5.6 GiB | Manjaro | GCC 16.2.1 |

The X280 is on Wi-Fi (4-40 ms ping); the T410, on a direct 1 Gb/s cable. In every shared case, the ASUS is Master and Worker.

## Summary

Final measurements, with the current version (shared = with the other machines helping):

| Case | Without Fusion | Empty cache | Full cache | Shared |
|---|---|---|---|---|
| Git, ASUS | 10.46 s | 11.00 s (+5.2 %) | 2.34 s | 11.02 s (+5.4 %) |
| Git, T410 | 143.8 s | 154.3 s (+7.3 %) | 10.0 s | 51.5 s |
| Git, X280 | 86.1 s | 89.3 s (+3.7 %) | 7.0 s | 53.1 s |
| AWS-LC, X280 | 67.5 s | 70.3 s (+4.1 %) | 4.2 s | 37.2 s |

- **Sharing speeds up the slow machine:** the T410 builds Git 2.8 times faster and the X280 1.6 times (up to 4 times with better Wi-Fi; see below). The ASUS compiles almost all its units.
- **From the fast machine, sharing does not help:** the Master sends no units to a helper 3 times slower per thread and with 4 slots against 16. That is the right decision; what is lost is Fusion's own cost.
- **The cache** pays off from the second build of the same code (switching branch and back, `make clean`): 4 to 16 times faster.
- **With an empty cache and no sharing,** Fusion costs 4 to 7 % more, for preprocessing each unit to compute its fingerprint.

The following sections are earlier, more detailed measurements. They come from versions before depend mode and show higher empty-cache costs (16-50 %).

## Git on one machine (ASUS)

`make -j16 NO_CURL=1 NO_OPENSSL=1 NO_EXPAT=1 NO_TCLTK=1 NO_GETTEXT=1`, with no Master running.

| Case | Time | Machine CPU |
|---|---|---|
| Without Fusion | 10.95 s | 128.2 s |
| Fusion, empty cache | 12.72 s | 149.2 s |
| Fusion, full cache | 3.47 s | 28.0 s |

With a full cache, all 518 units come from the cache; the time left is preprocessing, linking and the `make` steps that do not compile.

## Git from the X280, over Wi-Fi

`-j4` unshared and `-j20` shared.

| Case | Time | X280 CPU |
|---|---|---|
| Without Fusion | 97.46 s | 385.5 s |
| Fusion on the X280, empty cache | 146.45 s | 580.4 s |
| Fusion on the X280, full cache | 8.74 s | 31.1 s |
| **Fusion shared, empty cache** | **24.22 s** | — |

- Shared, all 518 units were compiled on the ASUS. What is left is mostly preprocessing on the X280 (535 ms per unit) and asking the Master where to compile (127 ms, in parallel).
- **A 10 s Wi-Fi cut in the middle of a build:** the build ends well (46.6 s) and the next one is fully shared again (22.4 s).
- **Network change in the middle of a build** (18-12-2026): Git launched on the T410 over the cable; after 19 s the cable goes down and the T410's Worker goes on over Wi-Fi. The build ends well in 88 s (488 units on the ASUS, 29 on the T410) and the objects have the same machine code as without Fusion.

## Git from the ASUS, with the X280 as helper

`-j16` unshared and `-j19` shared.

| Case | Time | ASUS CPU |
|---|---|---|
| Without Fusion | 11.10 s | 127.1 s |
| Fusion, empty cache | 12.23 s | 152.6 s |
| Fusion, full cache | 5.35 s | 9.9 s |
| Fusion shared, empty cache | 14.12 s | 150.2 s |

The Master sent no unit to the X280. What is lost against not using Fusion is preprocessing for the fingerprint (50 ms per unit) and asking the Master (9 ms).

## Git and AWS-LC over a cable with the T410

Calibration (`fusion unit calibrate`, same GCC): the T410 takes 3.3 times longer than the ASUS per unit. GCC 16 uses C23 by default and Git 2.47.1 does not build that way: on the T410, `CFLAGS += -std=gnu17` was added to `config.mak`, the same for all cases.

**Git from the T410** (`-j4` alone, `-j28` shared):

| Case | Time | T410 CPU |
|---|---|---|
| Without Fusion | 138.52 s | 538.6 s |
| Fusion on the T410, empty cache | 177.30 s | 693.9 s |
| Fusion on the T410, full cache | 11.52 s | 36.9 s |
| Fusion shared, empty caches | 58.53 s | 222.6 s |

The ASUS compiled 517 of 518 units. What is left on the T410 is preprocessing (731 ms per unit) and waiting for the Master's answer (279 ms).

**Git from the ASUS** (`-j16` alone, `-j28` shared; X280 drained):

| Case | Time | ASUS CPU |
|---|---|---|
| Without Fusion | 12.34 s | 149.8 s |
| Fusion, empty cache | 14.92 s | 192.0 s |
| Fusion, full cache | 3.16 s | 19.5 s |
| Fusion shared, empty caches | 16.07 s | 218.3 s |

The Master sent 3 of 518 units to the T410: right for such a slow helper.

**AWS-LC 1.41.1 from the T410** (1 run per case; built with `CFLAGS=-Wno-error=discarded-qualifiers` and `CMAKE_POLICY_VERSION_MINIMUM=3.5` because of GCC 16 and CMake 4):

| Case | Time | T410 CPU |
|---|---|---|
| Without Fusion | 118.58 s | 413.5 s |
| Fusion on the T410, empty cache | 132.49 s | 469.4 s |
| Fusion on the T410, full cache | 6.40 s | 21.8 s |
| Fusion shared, empty caches | 75.77 s | 242.7 s |

1.6 times faster shared. It gains less than with Git: AWS-LC's units are shorter and the T410 still preprocesses each one.

## Preprocessing on the Worker (trees)

Instead of preprocessing on the machine that starts the build, the unit's files are sent and the Worker preprocesses. Measured by changing a header that almost every unit includes, so no cache helps.

| Case | Without trees | With trees |
|---|---|---|
| Git from the X280 (Wi-Fi) | 19.6–21.9 s | **17.6 s** (458 of 517 units preprocessed on the Worker) |
| Git from the T410 (cable) | 33.9–35.5 s | 34.8–35.9 s (147-158 of 513) |
| AWS-LC from the X280 (Wi-Fi) | 14.6–17.2 s | 16.9–19.1 s |

- **They win on a machine at its limit preprocessing** (X280 with Git): 10-20 % faster.
- **They change nothing** when the machine only preprocesses what changed (T410 with the previous build's manifests).
- **They lose 10-15 % with very short units** (AWS-LC, ~90 ms): preprocessing on the Worker almost doubles the time per unit. With the current version, from the X280 they now tie on AWS-LC (20.3 s against 20.4 s) and win on Git (24.1 s against 28.1 s), so they are sent whenever possible.
- A unit is not sent as a tree if the Worker could pick another header with the same name (for example libmd's `sha1.h` on the T410). That is correct.
- **Correct results:** the objects are byte-for-byte identical to those of a build without trees (with GCC 16, except the option list kept in the debug info, caused by GCC itself with `-fdirectives-only`).

**In the background (`fusion watch`)**, trees always win:

| Case | Without trees | With trees |
|---|---|---|
| Git: `fusion watch` ends | 41.8–44.3 s | 17.7 s |
| Git: build afterwards | 15.5 s | 6.6–6.9 s |
| AWS-LC: `fusion watch` ends | 31.8 s | 21.7 s |
| AWS-LC: build afterwards | 8.5 s | 5.5 s |

## Depend mode

Depend mode compiles units never compiled before without preprocessing them first. Git on the X280 alone, `make -j4`, empty cache, two rounds:

| Case | Round 1 | Round 2 |
|---|---|---|
| Without Fusion | 63.5 s | 79.3 s |
| Fusion without depend mode | 94.8 s | 95.4 s |
| Fusion with depend mode | 82.1 s | 82.7 s |

It saves about 13 s (14 %). With later improvements (also with `-MMD`), the cost went down to the 4-7 % of the final measurements in the summary.

## How to repeat it

```bash
RUNS=3 bench/bench.sh git        # or aws-lc
```

The error output describes the machine (CPU, memory, compiler and distribution) and the normal output is the table. If the machine has a Master (or a Worker allowed to start builds), the script adds the shared case and the units' time breakdown (`FUSION_TIMINGS=1`). For a shared build, set `JOBS` to the sum of the threads of all machines.
