# Fusion settings

[Español](../configuracion.md)

Fusion has no general configuration file. Its settings live in three places:

1. **The options of `fusion master start` and `fusion worker join`.** When you install the service, `fusion master install` and `fusion worker install` keep them in the systemd service.
2. **A few files**: the programs each Worker accepts (`job-types.json`), the language and a budget changed while running.
3. **`FUSION_*` environment variables**, mostly for `fusion build`.

The defaults suit most cases. If something is missing, `fusion doctor` says what and how to fix it.

## Changing a setting on an installed machine

Install the service again with **all** the options you want; the old ones are replaced and the service restarts by itself:

```sh
fusion worker install --print            # the options it has now (ExecStart line)
fusion worker install --max-job-memory 4G --cpu-affinity 2-3
fusion master install --dashboard
```

Without restarting anything:

| What | Command |
|---|---|
| Job budget (CPU, memory, processes) | `fusion worker budget --cpus 2 --memory 4G` (`--reset` goes back to the service's options) |
| Pause the machine because you need it | `fusion worker pause` / `fusion worker resume` |
| Programs the Worker accepts | edit `job-types.json` and check with `fusion worker types` |
| Language | `fusion language en` or `fusion language es` |
| The Master's automatic updates | `fusion master auto-update on` / `off` |

## Where Fusion keeps its things

| Path | What is there |
|---|---|
| `~/.local/share/fusion` | Data folder (`--data-dir`) of the Master or the Worker: identity, certificates, database, job files. With `XDG_DATA_HOME` set, `$XDG_DATA_HOME/fusion`. |
| `~/.local/share/fusion-worker` | The usual folder of a Worker on the Master's machine: a Worker cannot use the Master's folder. |
| `<Worker folder>/job-types.json` | Which programs the Worker may run. See [job types](job-types.md). Without it, the Worker only compiles (with `--compile-units`). |
| `<Worker folder>/budget` | The budget changed with `fusion worker budget` (`cpus=`, `memory=`, `pids=` lines). It stays after a restart. |
| `~/.config/fusion/language` | The chosen language. |
| `~/.cache/fusion/cc` | The compilation cache of `fusion build` (or `FUSION_CACHE_DIR`). |
| `~/.config/systemd/user/fusion-*.service` | The installed services, with their options. |

## Worker options (`fusion worker join`, `fusion worker install`)

| Option | Default | What it does |
|---|---|---|
| `MASTER_IP` | finds the Master | The Master's address. Without it: where it found it last time, then mDNS. An `fe80::` needs its interface (`fe80::1%eth0`). |
| `--name` | the machine's name | The Worker's name at the Master. |
| `--data-dir` | `~/.local/share/fusion` | Data folder. |
| `--max-job-cpus` | all but one | CPUs all jobs may use together (`2.5`). |
| `--max-job-memory` | half the RAM | Memory of all jobs together (`4G`). The Worker also always leaves the owner 5 % of the RAM (at least 512 MiB). |
| `--max-job-pids` | 1024 | Processes of all jobs together. |
| `--cpu-affinity` | any CPU | Only these CPUs (`2-3`, `0,2,4`); the others stay with the owner. |
| `--share-cpu` | no (yes with the Master on this machine) | Lets jobs run while your programs use the CPU. Without it, the Worker freezes its jobs as soon as your programs use the CPU, and they go on a second later; frozen time does not count. |
| `--cpu-weight` | 20 | CPU weight against your programs (which have 100): with the CPU full, your programs get 100 parts for every 20 of Fusion. |
| `--files-cache` | the lower of 5 GiB and 10 % of the free disk | Disk for the copies of job files. |
| `--compile-units` | no | Takes compilation units from other machines (needs bubblewrap). Also with the «Help compiling» checkbox of its panel. |
| `--allow-master-budget` | no | Lets the Master change this machine's budget from its dashboard. |
| `--dashboard[=ADDRESS]` / `--no-dashboard` | on at `127.0.0.1:50056` | The Worker's web panel, on this machine only. |
| `--no-mdns` | looks with mDNS | Does not look for the Master on the local network. |
| `--code`, `--fingerprint`, `--master` | — | Only to pair the first time (see [discovery and pairing](discovery-and-pairing.md)). |
| `--approval-timeout-secs` | 300 | How long it waits for the Master's manual approval when pairing with `--fingerprint`. |
| `--pairing-port`, `--node-port`, `--ca-port`, `--code-port` | 50051, 50052, 50053, 50054 | The Master's ports. Only if the Master uses others. |
| `--no-systemd-scope` | goes into its own scope | Does not restart inside a systemd scope (no `--cpu-weight` without one). |
| `--allow-unlimited` | no | Runs jobs without limits when there are no cgroups v2. Not recommended. A job that asks for `--memory`, `--cpus` or `--pids` does not run there: it waits for a Worker that applies that limit. |
| `--allow-root` | no | Lets the Worker run as root. Not recommended: jobs would run as root. |
| `--recover-node-id` | — | Picks an identity when several are saved (very old Workers). |

## Master options (`fusion master start`, `fusion master install`)

| Option | Default | What it does |
|---|---|---|
| `--dashboard [ADDRESS]` | off | The Master's web panel; without an address, `127.0.0.1:50055`. |
| `--no-mdns` | announces with mDNS | Does not announce itself on the local network; Workers need its IP. |
| `--mdns-interface` | all | Announces only on this interface (repeatable), e.g. to skip `docker0`. |
| `--advertise-host` | — | Another name or address for the TLS certificate. It is already valid for `fusion-master` and every IP of the machine. |
| `--pairing-bind`, `--node-bind`, `--ca-bind`, `--pairing-code-bind` | `[::]:50051` to `[::]:50054` | Where each service listens. The firewall must let 50051-50054/TCP in from the Workers, and 5353/UDP for mDNS. |
| `--data-dir` | `~/.local/share/fusion` | Data folder. |

## Environment variables

For normal use:

| Variable | What it does |
|---|---|
| `FUSION_LANG=en` or `es` | Language for this command only. |
| `FUSION_CACHE_DIR` | Folder of the `fusion build` cache (default `~/.cache/fusion/cc`). |
| `FUSION_CACHE_SIZE` | Largest size of that cache (default 5G). |
| `FUSION_DISABLE=1` | `fusion build` does nothing special: it compiles as without Fusion. |
| `FUSION_TIMINGS=1` | `fusion build` says where the units' time went. |
| `FUSION_DEBUG=1` | `fusion build` says what it does with each compiler call. |

Fusion sets others for the build or the jobs (`FUSION_JOBS`, `FUSION_JOB_ID`, `FUSION_PEERS`…): they are read, not set by hand.

**Threads of each job:** the Worker sets `OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS` and `FUSION_THREADS` to the threads the job can really use: the Worker's CPUs (its affinity) within the job's CPU limit (`--cpus` or the budget), rounded down and at least 1. The Blender adapter gets `--threads` with that number. Inside a quota, `nproc` still counts every CPU of the machine, and more threads than the quota allows make the job slower. A type whose program takes another argument (`-threads`, `-T`, `-j`) puts `{threads}` in its arguments (for example `-T{threads}`), and the Worker replaces it with that number ([job types](job-types.md#4-how-arguments-arrive)). The test ones (`FUSION_REQUIRE_*`, `FUSION_RAY`, `FUSION_SPEED`) are described in each test.
