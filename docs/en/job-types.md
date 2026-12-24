# How to create a job type

*[Español](../tipos-de-trabajo.md)*

Fusion does not run whatever the Master asks: it runs only the **job types** that the owner of each Worker has written in its `job-types.json` file. A job type is a program already installed on that machine, plus the rules Fusion follows to start it. This is how Fusion works with any command-line program, without changing it.

## 1. Which programs fit

Fusion spreads a program's work well if:

1. **The work splits into independent pieces:** frames, files, stretches of a video, ranges of numbers… Each piece is done without waiting for the others.
2. **It runs without a window:** it reads files, writes results and exits.
3. **It is installed on every Worker** that will run it.

It does not speed up a single program that cannot be split (a game, the browser) nor interactive programs. If the pieces must talk to each other while they work (MPI, Ray), see [services](services.md).

## 2. Where it goes

On the Worker, in `job-types.json`, in its data folder (by default `~/.local/share/fusion/`). Each entry is one type:

```json
{
  "compress": {
    "program": "/bin/sh",
    "fixed_args": ["-c", "xz -9 -c \"in/$1\" > \"out/$1.xz\"", "compress"],
    "allow_args": true,
    "files": true,
    "sandbox": true
  }
}
```

The Worker reads the file when it starts: restart it after changing it. First, check it with `fusion worker types`: it says whether the file is well written (and if not, at which line), and for each type whether it is ready or would be off and why (the program does not exist, the sandbox does not work on this machine…), whether it runs in the sandbox, which version it announces and whether it is risky (for example, a shell the Master can give any command). If a type would be off, it ends with an error. If the file exists, it replaces the default types (`echo` and `sleep`).

**Keys this version does not know.** A type with an unknown key, or with a `comparator` or `adapter` this version does not know, is turned off: the Worker starts with the other types, warns when it starts ("job type … is off: unknown key(s) …") and does not announce it to the Master, which never sends it jobs of that type. That covers a typo (`"sandbx"`) and a file written for a newer Fusion. The key alone is never ignored: it could be a stricter rule, like the sandbox, and the type would run with fewer guarantees. A wrong value in a known key (`"files": 3`) is still an error of the whole file. Workers 0.1.6 and earlier do not do this: with an unknown key they do not start.

## 3. The fields

| Field | What it does |
|---|---|
| `program` | Absolute path of the program. Required. |
| `fixed_args` | Arguments always placed before the Master's. |
| `allow_args` | `true`: the Master may add arguments. Default: no. |
| `max_timeout_secs` | Longest time this type allows. |
| `version` | The program's version, recorded with every job. |
| `idempotent` | `false` if repeating it after a failure is not safe: the Master does not retry it by itself. |
| `files` | `true`: it receives files in `in/` (read-only) and returns what it leaves in `out/`. |
| `sandbox` | `true`: it runs in a bubblewrap sandbox (section 5). |
| `read_only` | With `sandbox`: folders shown inside the sandbox, read-only and at the same path (for example a Python environment in your home). Up to 16; never one that holds the Worker's data. |
| `cacheable` | `true`: the Master may reuse its result for the same request on a Worker with the same environment, once two runs gave the same output (see [Predictive Compute](predictive-compute.md)). Only for an ELF program with `sandbox` and `files` set to `true`, without adapter or `read_only`. The files in `out/` are reused, not the console output. |
| `hardware_sensitive` | With `cacheable`: its result depends on the CPU; only Workers with the same CPU model and flags share results. |
| `inner_threads` | Threads for the libraries the program uses (`OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS`), at most the job's; 1 or more. For a program that already starts one process per CPU (a Python `multiprocessing.Pool`): without it, each process would start as many threads as the job has CPUs (on the T410, 5 times slower). `FUSION_THREADS` and `{threads}` keep the job's; `nproc` reads `OMP_NUM_THREADS`, so inside the job it says that number. With `cacheable`, it is part of its environment. Workers of 0.1.6 and earlier do not start with this key. |
| `comparator` | With `cacheable`: how the Master compares two results. `"png-pixels-1"`: two PNG files count as equal when their decoded pixels are exactly equal, even if the compression, filters, interlacing, text (`tEXt`, `zTXt`, `iTXt`) or date (`tIME`) differ; for example, the date and render time Blender writes into each PNG. The PNG's other chunks (gamma, colour profile, physical size...) do count, so two different programs writing the same pixels do not give the same result (each writes its own chunks). No tolerance: one different value is another result. A file that is not a correct PNG, and any other file, is compared byte for byte. The Master always decides, and the stored files are never changed. `"png-pixels-2"`: the same, but text counts too, except a closed list of keys that change on every run (Blender's `Date`, `RenderTime` and Cycles times, the standard `Creation Time`, ImageMagick's `date:*`); `tIME` still does not count. Text that may mean something (XMP, generator parameters, Blender's `Frame` or `Camera`) is compared; compressed text (`zTXt`, or compressed `iTXt`) by its compressed bytes, never inflated (the same program and libraries give the same bytes). The delivered file is one run's, with that run's dates, which nobody confirmed. `png-pixels-1` keeps its rules, because stored results depend on them. Workers of 0.1.6 and earlier do not know `png-pixels-2` and refuse a type that asks for it. Without `comparator`: byte for byte. |
| `adapter` | A Fusion adapter for one program. Today, `"blender"` (see the README) and `"mpi"` (see [services.md](services.md)). |

## 4. How arguments arrive

Fusion never uses a shell on its own: it starts `program` with `fixed_args` and then the Master's arguments, as they are. If you need pipes or redirections, use `/bin/sh -c "script"` as in the example. The last element of `fixed_args` (`"compress"`) is then the script's `$0`, and the Master's arguments are `$1`, `$2`… Always quote them (`"$1"`).

**Threads:** `{threads}`, in any argument (fixed or from the Master), becomes the threads the job can use: its CPUs within its CPU limit (`--cpus` or the budget), at least 1. It is for programs that take it only as an argument: `"fixed_args": ["-T{threads}"]` for xz, or `-threads {threads}` before the output file in ffmpeg. Those that read `OMP_NUM_THREADS` or `OPENBLAS_NUM_THREADS` already get them ([configuration](configuration.md)). If the program already splits its work into processes, set `"inner_threads": 1` so the threads do not multiply. Fusion tells you: every 2 s the Worker counts how many of the job's threads want a CPU at once (running or waiting for one), and if the median is more than twice its CPUs, the job's log (`fusion job logs`) says "WARNING: N threads of this job wanted a CPU at once…" and suggests `inner_threads`. Workers of 0.1.6 and earlier do not count them.

**Careful:** a type with `/bin/sh`, `allow_args: true` and no `fixed_args` lets the Master run anything on your machine. Write a fixed script and let the Master pass only data (names, numbers). With `"sandbox": true`, even if something goes wrong, the program sees none of your home folders and has no network.

## 5. The sandbox (`"sandbox": true`)

The program runs with bubblewrap:

- no network;
- the system read-only;
- none of the home folders, `/root`, `/run`, `/var`, `/tmp`, `/mnt`, `/media`, `/srv`, the energy counters (`/sys/devices/virtual/powercap`, which leak other programs' data) or the Worker's data;
- `in/` read-only and `out/` writable, in its working directory, as outside the sandbox.

Its install folder is visible read-only (only the file, if the program sits loose in a home folder, in `~/.config`, in `~/.local` or in `~/.local/share`, where your data and Fusion's keys are). Give each program a folder of its own: the job can read everything in it. The Worker's CPU, memory and process limits still apply inside. Without bubblewrap on the machine, the type is turned off and the Worker warns when it starts.

**Fusion checks the sandbox instead of trusting that it started.** When it starts, and before each sandboxed job, the Worker looks from inside at the namespaces, permissions, mounts, open files and network; when it starts, it also tries to get out. If something opens the sandbox, the job never runs unprotected: the type is turned off and it says why, and the job waits for another Worker without using its attempts. If it just could not be looked at (a very busy machine), the job waits too, and the third time in a row the type goes off for 10 minutes. Types without a sandbox go on. `fusion doctor` and `fusion worker types` show it. Passing the check means that the sandbox is set up as designed, not that it cannot be broken.

Use it whenever the program receives other people's files or is not fully trusted. Do not use it if the program needs the network or files of the machine outside its install folder.

## 6. Sending jobs (on the Master)

One job:

```bash
fusion job submit --file data.txt compress data.txt
fusion job show <id>
fusion job fetch <id> results/
```

`--file PATH` puts it in `in/` under its own name; `--file PATH=NAME`, under another. Without `--node`, the Master picks a Worker that has that type.

A batch, split into pieces (`{first}` and `{last}` become each piece's range):

```bash
fusion job submit --range 0-119 --per 30 --file video.mp4 video {first} {last}
fusion batch show <batch>
fusion batch fetch <batch> parts/
fusion batch retry <batch>
fusion batch cancel <batch>
```

Each free Worker takes the next piece, and a piece whose Worker goes away is retried (3 times by default).

**`batch fetch` only delivers complete batches:** every piece finished and every file whole. If something is missing it says what, and copies nothing.
- `fusion batch retry <batch>` queues again the pieces that failed, were cancelled or lost their files. With `--check` it also reads every file whole and repeats the pieces with a damaged one.
- `fusion batch fetch <batch> --partial` copies what there is and says what is missing.
- Files are kept for 7 days from the end of the batch's **last** piece.
- `fusion master forget` keeps the pieces that Worker did: without them the batch would lose results.
- A batch from before this version, sent before some Worker was revoked and forgotten, may have lost pieces without a trace. Its size is shown as unknown and it is only copied with `--partial`.
- Fusion checks that each file is the one the Worker sent, not that the Worker computed it right.

**Several pieces at once on a Worker:**
- A piece without `--cpus` or `--memory` takes the Worker's whole budget, so each Worker does one at a time.
- With what a piece needs (for example `--cpus 1 --memory 256M`), each Worker does as many at once as fit.
- With `"sandbox": true`, input files are not copied for each piece: the piece sees the cached one, read-only. Without the sandbox they are copied, and with many pieces and big files the copies can hold the disk back for seconds.

Declare `"version"` in the type: it is recorded with every job (`fusion job show` says which version did it). `fusion render` already requires the same Blender version of every piece; for other programs `fusion job submit` has no such option yet, so make sure all the Workers have the same version.

## 7. Full example: converting a video by stretches with ffmpeg

On each Worker with ffmpeg:

```json
"video": {
  "program": "/bin/sh",
  "fixed_args": ["-c", "ffmpeg -loglevel error -ss \"$1\" -t $(( $2 - $1 + 1 )) -i in/video.mp4 -vf scale=320:-2 -c:v libx264 -preset veryfast \"out/part_$(printf %05d \"$1\").mp4\"", "video"],
  "allow_args": true,
  "files": true,
  "sandbox": true
}
```

On the Master, a 120 s video in 4 stretches of 30 s, then joined:

```bash
fusion job submit --range 0-119 --per 30 --file video.mp4 video {first} {last}
fusion batch fetch <batch> parts/
cd parts
for f in part_*.mp4; do echo "file '$f'"; done > list.txt
ffmpeg -f concat -safe 0 -i list.txt -c copy joined.mp4
```

**`--per auto`:** if you do not know how many numbers to put in each piece, Fusion chooses: pieces of about 3 s going by how long the last batches of the same type took, but never fewer than 4 pieces per thread of the connected Workers. The first time, without history, it goes one at a time. It always says what it chose and why. With units of 10 ms, on the ASUS and the T410, a batch of 2000 took 2.3 s instead of 35 s. If each number takes seconds, it chooses 1, as without `--per`.

**Memory:** without `--memory`, each job reserves the Worker's whole memory budget, so a Worker does only one piece at a time. For small single-threaded pieces, ask for `--cpus 1 --memory 256M` (or what the program needs): then several fit on each Worker at once.

## 8. Limits to know

- `--file` and batches are launched on the Master's machine: the files are read there.
- **Every piece of a batch receives all its files.** With many large files, each Worker downloads all of them (once: then they are in its cache). Sending each piece only its own files comes later.
- 2 GiB per file and 4 GiB per job; the Master keeps the files 7 days after the job ends.
- CPU only; GPUs come in Phase 8.

For programs that spread themselves over several machines (a server and its clients, Ray, Dask...), see [services](services.md).
