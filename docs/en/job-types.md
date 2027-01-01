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
| `sandbox` | `true`: it runs in a bubblewrap sandbox (section 5). `false`: no sandbox, with access to everything your user has. Always say it: see the warning in section 5. |
| `read_only` | With `sandbox`: folders shown inside the sandbox, read-only and at the same path (for example a Python environment in your home). Up to 16; never one that holds the Worker's data. |
| `cacheable` | `true`: the Master may reuse its result for the same request on a Worker with the same environment, once two runs gave the same output (see [Predictive Compute](predictive-compute.md)). Only for an ELF program with `sandbox` and `files` set to `true`, without adapter and, except with `closed_root`, without `read_only`. The files in `out/` are reused, not the console output. |
| `predict` | `true`: the Master may compute ahead, in this machine's free room, what the history says will be asked for ([predictive compute](predictive-compute.md#phase-2-history)). Only with `cacheable`. |
| `closed_root` | `true`: inside the sandbox it sees only its program, the libraries it uses and the `read_only` folders, not the rest of the system. With `cacheable`, all of that joins the result's key (section 5.1). Workers 0.1.8 and earlier do not know this field and turn off a type that has it. |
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

**Fusion checks the sandbox instead of trusting that it started.** When it starts, and before each sandboxed job, the Worker looks from inside at the namespaces, permissions, mounts, open files and network; when it starts, it also tries to get out. If something opens the sandbox, the job never runs unprotected: the type is turned off and it says why, and the job waits for another Worker without using its attempts. If it just could not be looked at (a very busy machine), the job waits too, and the third time in a row the type goes off for 10 minutes. Types without a sandbox go on. `fusion doctor` and `fusion worker types` show it. Passing the check means that the sandbox is set up as designed, not that it cannot be broken. While the Worker runs it is repeated, ways out included, if `bubblewrap` changes, after a suspension and once a day (every 10 minutes it looks at whether it is due).

**A type that does not say `"sandbox"`** works as always, without one, but the Worker warns when it starts, and so do `fusion worker types` and `fusion doctor`. Add one of these two lines:

- `"sandbox": true`: isolated, no network and none of your files. Try it first with `fusion worker types` and a job.
- `"sandbox": false`: with access to everything your user has, as until now.

**The next version will turn off the types that do not say it** (the Worker will start and the other types will go on). Fusion never changes your `job-types.json`. Types with an `adapter` already use the sandbox: nothing to add.

**Limits are tried too.** When it starts, and whenever the sandbox check is repeated, the Worker goes over the memory, process and CPU limits on purpose in a trial cgroup and looks at whether the kernel stops it. A limit counts as applied only if it was written, read back with the same value, and its test passed. While a job runs, it also checks that the job is inside its cgroup.

- A job that asks for `--memory`, `--cpus` or `--pids` only goes to Workers that apply that limit. The others send it back to the queue without using its attempts, **with `--allow-unlimited` too** (they used to run it without the limit).
- A job that asks for no limits runs where it always did.
- `fusion job show` says why it waits, and `fusion doctor`, which limits that machine applies.

Use it whenever the program receives other people's files or is not fully trusted. Do not use it if the program needs the network or files of the machine outside its install folder.

### 5.1 Closed root (`"closed_root": true`)

Without it, a job sees the whole system read-only. That is enough for security, but not for reusing results: a result's key counts the program and its libraries, not a font in `/usr/share/fonts` or a setting in `/etc`. If one of those changes, the kept result would still be delivered. With the closed root, what is not in the key is not in the sandbox.

```json
{
  "label": {
    "program": "/usr/bin/convert",
    "allow_args": true,
    "files": true, "sandbox": true, "cacheable": true, "closed_root": true,
    "read_only": ["/etc/ImageMagick-6", "/usr/lib/x86_64-linux-gnu/ImageMagick-6.9.12", "/usr/share/fonts/truetype/dejavu"]
  },
  "compute": {
    "program": "/usr/bin/python3",
    "fixed_args": ["/opt/compute/compute.py"], "allow_args": true,
    "files": true, "sandbox": true, "cacheable": true, "closed_root": true,
    "read_only": ["/usr/lib/python3.12", "/opt/compute"]
  }
}
```

- **What it sees:** the program, its libraries, what you put in `read_only` (folders or files), the libraries that the programs and modules in there need, and the `C.UTF-8` locale. Also `/proc` and `/dev`, which are still the machine's: if the result depends on the CPU, add `hardware_sensitive` too.
- **What it fixes:** `TZ=UTC0`, `PYTHONHASHSEED=0` and `SOURCE_DATE_EPOCH=315532800` (1-1-1980), and it removes `FUSION_JOB_ID`. So a program that did not repeat itself because of the date or chance can be reused.
- **If something it sees changes** (an update, a file of yours), the Worker notices before each job and every 20 seconds, computes the key again and tells the Master. Nothing has to be restarted. Until then, the Master may still deliver an earlier result.
- **If something is missing,** the program fails or, with some odd ones, hangs: always give a `--timeout`. To know which files it uses: `strace -f -e trace=file program …`, and put their folders in `read_only`.
- **Cost:** when it starts, the Worker reads everything the type sees in full. On the X280, 6.5 s for four types (Python, ImageMagick, ffmpeg and gcc). Each job takes as long as without it, except programs with hundreds of libraries (ffmpeg, +0.1 s). Do not add folders that change by themselves.
- **Program:** it must be ELF. For a script, put its interpreter in `program` and the script in `fixed_args`. It does not work with `adapter` or in a private network.
- **With a sheet,** it is chosen when authorising it: `fusion worker types add sheet.json --program … --read-only … --closed-root`.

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
- A piece without `--cpus` or without `--memory` gets `auto` for what is missing (from the version after 0.1.8): the first ones take the whole Worker and the rest only what those used, so several fit. With `--cpus all --memory all`, the whole Worker and one at a time, as before.
- With what a piece needs (for example `--cpus 1 --memory 256M`), each Worker does as many at once as fit. A Worker without cgroups (`--allow-unlimited`) does not take them, because it cannot apply those limits.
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

**Memory:** with `--memory all`, each job reserves the Worker's whole memory budget, so a Worker does only one piece at a time. If you do not know how much it needs, leave it out (it is `auto`) and Fusion measures it ([scheduler](scheduler.md#automatic-limits)). If you do, for small single-threaded pieces ask for `--cpus 1 --memory 256M` (or what the program needs): then several fit on each Worker at once.

## 8. Sheets: split and join without scripts (format on trial)

> The sheet format **is on trial**: it may change in the next version, and sheets would then have to be authorised again. For something that has to last, use `job-types.json`.

With `job-types.json`, splitting the work and joining the results is up to you. A **sheet** is a `.json` file that says that too. Fusion splits the work, sends each piece only its own files and leaves you the joined result. A sheet has no scripts and uses no shell: it is a command with gaps to fill in.

This one shrinks videos, one per piece. Save it as `video-shrink.json`:

```json
{
  "format": 1,
  "name": "video-shrink",
  "idempotent": true,
  "version": { "args": ["-version"], "line_starts": "ffmpeg version " },
  "params": [
    { "name": "video", "kind": "input", "ends_with": ".mp4" },
    { "name": "height", "kind": "choice", "of": ["480", "720", "1080"] }
  ],
  "command": [
    "-loglevel", "error", "-i", "{in}/{video}", "-vf", "scale=-2:{height}",
    "-c:v", "libx264", "-threads", "{threads}", "{out}/{video}"
  ],
  "outputs": { "files": 1 },
  "split": { "by": "files", "input": "video" },
  "collect": { "as": "folder" }
}
```

**On each Worker**, its owner authorises it and restarts the Worker:

```bash
fusion worker types add video-shrink.json --program /usr/bin/ffmpeg
```

It shows the exact command and asks before installing. It takes no shells or interpreters (`sh`, `python`, `awk`…): they would run whatever the Master sent. The program always runs in the sandbox. If one byte of the sheet changes later, that type is off the next time the Worker starts. `fusion worker types remove video-shrink` takes it away, also when it restarts.

**Without a terminal on that machine**, the same from its own panel (`http://127.0.0.1:50056/`), under **Job types**: it lists what that machine can do and, for every sheet in its `types.d` folder, whether it is authorised here or why it will not work. "Authorise…" asks for the program's path, the longest a job may take, the folders it may read and whether it sees nothing else of the system; then it shows the whole command and the fingerprint, as the terminal does, and installs only if you say yes. "Remove" takes the sheet and its authorisation away. The sheet's file has to be put in `types.d` from the machine itself: the panel uploads nothing.

**On the Master**, with that same file:

```bash
fusion type import video-shrink.json
fusion type list
fusion type run video-shrink --input "video=my videos/" --set height=720 --out small
```

Also from the page, in **Applications → Application library → Your data sheets** (there once one is kept): it shows which machines have each sheet, asks for the values, counts the pieces of each machine and saves the result. The paths are those of the Master's machine, and are typed. One sheet at a time, with [automatic limits](scheduler.md#automatic-limits); to set others, the terminal. If the Master restarts midway, the batch goes on and `fusion type collect` collects it.

- `--input NAME=FILE` can be repeated. A folder stands for the files right in it: hidden files, subfolders and files that do not end as the sheet asks do not count. Names may have letters, numbers, spaces and `. _ - ( ) & +`; with any other sign (a comma, for example) they have to be renamed.
- A name is always the last sheet imported with it. The file can be given too (`fusion type run video-shrink.json …`): that one is used, without changing what the name means.
- If the sheet asks for two files, the one that is not split goes whole to every piece. Only what the program leaves in `{out}` counts: what it prints stays in the log. In the sandbox every machine uses `LANG=C.UTF-8`, so decimals and sorting do not change from one to another.
- `--set NAME=VALUE` gives the other values. `fusion type list` says which ones each sheet asks for.
- `--out` has to be a new name: Fusion never writes over anything.
- `--per N`, only if the sheet splits by numbers (`range`): how many go in each piece. Without it Fusion chooses. `--cpus`, `--memory`, `--node`, `--at`, `--timeout` and `--retries` are as in `fusion job submit`.
- Ctrl+C stops waiting, but the batch goes on. With `--no-wait`, instead of `--out`, it does not wait at all. Then join it with `fusion type collect <batch> small`.
- **Many small files:** giving no limits is already `--cpus auto --memory auto`. `--cpus 1 --memory 512M` (what the program uses) also works if your machines apply limits (section 5): if none does, with fixed numbers the batch keeps waiting. With `--cpus all --memory all` each machine does only one piece at a time (with `--node` it is sent them all); giving nothing is already `auto`. Compressing 48 texts of 3 MB between two machines took 37 s instead of 59–77 s.
- Only a whole batch is joined. If a piece is missing, it says which one and writes nothing.

**The keys of a sheet:**

| Key | What it says |
|---|---|
| `format`, `name` | `1`, and the name of the type. |
| `idempotent` | `true` if repeating a piece is harmless. With `false` it is not retried on its own. |
| `version` | Which arguments make the program say its version, and how the line that has it starts. The pieces come from the same version of the program only if your machines have the same one: Fusion records it, it does not make it equal. |
| `params` | The values given when it is run. `kind`: `input` (a file; `ends_with` optional), `integer` (`min`, `max`, and `not_below` with the name of another), `choice` (`of`: the list) or `text` (`max` characters; only letters, numbers and `. _ -`). |
| `command` | The program's arguments. Gaps: `{in}`, `{out}`, `{threads}`, `{param}`, `{param+1}`, `{param:06}` (with leading zeros) and `{param:stem}` (without the extension). Also inside an argument: `-o={out}/{csv:stem}.txt`. A brace that is not a gap cannot be written. |
| `outputs` | `{"files": 1}`: how many files each piece leaves, or `{"files": "range"}`: one per number. If it leaves another amount, the piece fails. |
| `split` | `by`: `files` (one file per piece, with `input`), `blocks` (one file in blocks of `mib` MiB, with `input`), `range` (numbers, with `first` and `last`) or `none`. |
| `collect` | `as`: `folder` (every result in one folder) or `concat` (one after another in one file). `concat` only works if the format allows it: `zstd` and `gzip` do, an `.mp4` does not. |
| `requires_limits` | Optional: `cpu`, `memory`, `processes`. The Worker offers it only if it really enforces those limits. |
| `cacheable` | Optional: `true` if the program always gives the same bytes for the same input. Pieces that a machine already did twice with the same result are delivered without repeating them (and the type needs 3 confirmed results first). So adding one video to the folder computes only that one. Changing the sheet, the program or its libraries starts from zero. |

A batch uses one sheet only. `fusion type run` always uses the Master's: a machine with another one of the same name does not work on it, and `fusion job show` says why. With `fusion job submit --range`, the one most machines have does the work. If they tie (two machines, one each), the batch waits a few seconds before choosing, in case another machine connects and settles it; `fusion job show` says so meanwhile. After that, it picks one and goes on.

## 9. Limits to know

- `--file` and batches are launched on the Master's machine: the files are read there.
- **Every piece of a batch receives all its files.** With many large files, each Worker downloads all of them (once: then they are in its cache). To give each piece only its own, use a sheet (section 8).
- 2 GiB per file and 4 GiB per job; the Master keeps the files 7 days after the job ends.
- CPU only; GPUs come in Phase 8.

For programs that spread themselves over several machines (a server and its clients, Ray, Dask...), see [services](services.md).
