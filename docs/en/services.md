# Services: several processes that talk to each other

[Español](../servicios.md)

A normal job runs alone, on one Worker. Many programs, though, spread themselves over several machines: a main process and others that connect to it (Ray, Dask, a server and its clients, your own programs with sockets). A Fusion **service** starts those processes on several Workers at once and joins them with a **private network** of their own.

- Each process (a **member**) has its name (`head-0`, `worker-1`...) and its IP (`10.77.0.x`). The names work as addresses inside the network.
- A member only reaches the members of its service: not your home network, not the internet, not other services.
- All traffic is encrypted and goes through the Master. Workers do not open any port.

## 1. What each Worker needs

- `fusion doctor` says **"✔ private networks for services"**. If not, it says why (bubblewrap is missing, or the system does not allow user namespaces without root; on Ubuntu 24.04 AppArmor may block them).
- A job type with `"sandbox": true` in its `job-types.json` (see [job types](job-types.md)). Only types the owner marks so can join a network. To receive files, also `"files": true`.

```json
"py": { "program": "/usr/bin/python3", "allow_args": true, "sandbox": true, "files": true }
```

Inside the sandbox the program does not see home folders: if it is installed in yours (for example a Python environment), show it that folder with `"read_only": ["/home/ana/my-env"]`.

## 2. The template

A JSON file with the service's name and its **roles**. Each role is a group of identical members.

```json
{
  "name": "demo",
  "roles": {
    "head":   { "type": "py", "args": ["-m", "my_server"], "ready": { "port": 9000 } },
    "worker": { "type": "py", "count": 2, "args": ["-m", "my_client", "head-0"],
                "after": "head", "restart": 3 }
  },
  "main": { "type": "py", "args": ["-m", "my_analysis"], "after": "worker" }
}
```

| Field | What it does |
|---|---|
| `type` | The job type it runs (on the Worker, with `"sandbox": true`) |
| `count` | How many members the role has (1 by default, up to 64) |
| `args` | Its arguments |
| `nodes` | Which Workers its members go to, in turn. Without it, the Master chooses |
| `after` | It does not start until every member of that role has run for 3 s |
| `ready` | `{ "port": N }`: the roles `after` this one also wait until that port answers (up to 5 min) |
| `restart` | How many times a member that fails is started again (0 by default, up to 10). It keeps its name and IP |
| `critical` | `true`: if a member of this role ends for good, the whole service stops |
| `timeout_secs` | Longest run time of each member (30 days by default) |

**`main`** (optional) is your program: one more member, `main-0`, always critical. When it ends, the whole service stops.

Each member gets these variables:

| Variable | Example |
|---|---|
| `FUSION_NAME` | `worker-1` |
| `FUSION_PEERS` | `head-0 main-0 worker-0 worker-1` |
| `FUSION_NET_ADDRESS` | `10.77.0.3/24` |

## 3. The commands (on the Master)

```bash
fusion service run demo.json --file data.csv -- --fast   # with main: waits, shows its output, fetches its results
fusion service start demo.json                           # without main: keeps running until you stop it
fusion service list
fusion service show demo-1a2b      # each member: name, IP, Worker and state
fusion service stop demo-1a2b
fusion job logs <a member's ID>
```

- **`service run`:** `--file` and what follows `--` are for `main`. When it ends, `main`'s results (its `out/`) are left in a folder named after the service, and it exits with `main`'s exit code. Ctrl+C stops the whole service. Meanwhile it says (once) when another member fails, or has waited over 30 s for a Worker, and why: for example, because there are more members than free Workers.
- **A network without a service:** for a single job in a network, `fusion job submit --network NAME ...` puts it in network `NAME` with the other jobs sent with that name, without member names.

## 4. What happens if...

- **A member fails:** it is started again if its role has `restart`, waiting 1, 2, 4... s. With no starts left, if it is `critical` everything stops; if not, the service goes on with the others.
- **A role ends before it is ready:** the members waiting for it (`after`) are cancelled and `service show` says why.
- **A Worker's owner pauses it, or you drain it:** its members are stopped and placed on another free Worker, without using starts. The others still find them: they keep their names and IPs.
- **A Worker shuts down:** as with any job; with `restart`, the member starts again.
- **A member ends right after sending something:** its network stays up to 5 s longer, until the other side confirms the last bytes arrived; so it gets them whole and sees the connection close.

### Groups: all at once or none

With `"group": true` in the template, the service is a **group**, for programs that need all their processes at once (MPI, for example):

```json
{ "name": "calc", "group": true, "restart": 2, "group_wait_secs": 600,
  "roles": { "rank": { "type": "py", "count": 3, "args": ["calc.py"] } } }
```

- **Start:** the Master sends no member until **all** of them fit at once. If they don't (3 members that each take a whole Worker, and 2 free Workers), none starts, and `service run` and `fusion job show` say why.
- **Failures:** every member is critical. If a member's Worker disconnects, it is waited for 15 s (not the 150 s of a plain job), as the group cannot go on without it. If one fails, the others are stopped and **the whole group** starts again, at most `restart` times (on the template, not on the roles), waiting 1, 2, 4... s.
- **Pause or drain:** the whole group stops and goes back to the queue without using a restart.
- **`group_wait_secs`** (optional): if the group waits that long without room, it fails with the reason. Without it, it waits for ever.
- `fusion job retry` does not work on a member of a group: start the service again.

## 5. Ray: `fusion ray run`

For a [Ray](https://www.ray.io/) script, Fusion starts the cluster for you. On each Worker that will take part, install Ray in an environment (the same Python and Ray versions on all of them):

```bash
python3 -m venv ~/fusion-ray && ~/fusion-ray/bin/pip install ray
```

(if the system Python is not the same version as on the others, create the environment with [uv](https://docs.astral.sh/uv/): `uv venv --python 3.12.3 ~/fusion-ray`, and add uv's Python folder, `~/.local/share/uv/python`, to `read_only`) then add this type to its `job-types.json` (with your path) and restart the Worker:

```json
"ray": { "program": "/home/ana/fusion-ray/bin/python", "allow_args": true, "sandbox": true,
         "files": true, "read_only": ["/home/ana/fusion-ray"] }
```

Then, on the Master:

```bash
fusion ray run my_script.py --workers 2 --file data.csv -- --fast
```

- Your script is `main`, and also the cluster's head. Its `ray.init()` joins by itself, with no address.
- `--workers N` adds N more nodes. Each node takes a whole Worker: N+1 free Workers are needed.
- Every machine needs the same Ray and Python versions. If a node cannot join (for example, another version), `fusion ray run` says so; its output starts with its versions.
- The rest is like `service run`: you see its output, what it leaves in `out/` comes down to a folder named after the service, and Ctrl+C stops everything.
- No Ray dashboard (there is no network to the outside).
- If a node's machine goes off midway, Ray runs its tasks again on the others and the script ends (in the lab, about 20 s later).

## 5b. MPI: `fusion mpi run`

For an [MPI](https://www.open-mpi.org/) program, Fusion starts a **group**, and `mpirun` starts the processes on the other Workers through Fusion, without ssh. On each Worker that will run it, install Open MPI (the same version on all; on Ubuntu, `sudo apt install openmpi-bin`), add this type to its `job-types.json` and restart the Worker:

```json
"mpi": { "program": "/usr/bin/mpirun", "adapter": "mpi" }
```

The Worker finds its Open MPI version by itself (`fusion worker types` shows it). Then, on the Master:

```bash
fusion mpi run simulation --ranks 4 --file input.dat -- in/input.dat --steps 1000
```

- `--ranks N`: N processes, one per Worker, each taking a whole Worker. N free Workers are needed at once; if there are not, none starts and it says why.
- The program can be an executable built with Open MPI or a `.py` script (for example, with mpi4py). It and the `--file`s reach every process, in `in/`.
- Every Worker needs the same Open MPI as this machine, **built by the same people** (or the one you give with `--mpi-version "Open MPI 4.1.6 (Debian OpenMPI)"`). A 4.1.6 from Ubuntu and one from conda do not work together (they carry different PMIx and hwloc inside): Fusion announces them differently and never mixes them. One with another is not used, and the reason shows while it waits. If a machine has another version in its system, install the others' one in a folder of yours (for example with conda) and add that folder to the type's `read_only`. **Warning:** conda's Open MPI hangs when the MPI processes start (tested on 16-12-2026); for now use the Ubuntu/Debian packages' one.
- If a process fails, the whole group stops. The rest is like `service run`: you see the output, what process 0 leaves in `out/` comes down to a folder named after the service, and Ctrl+C stops everything.
- MPI goes over the private network (TCP), through the Master. No shared memory and no GPUs (CUDA).

If a member disappears (its machine goes off), Fusion ends the connections to it at once, after 10 s without news from its Worker, so the others do not wait for it.

## 6. Current limits

- All traffic goes through the Master. It is meant for a home network; direct links between Workers come later.
- IPv4, TCP and UDP only. No broadcast: members find each other by name.
- No internet from members.
- When paused, a member gets no warning: the Worker stops it after 5 s.
- A group never freezes or stops lower-priority jobs to make room: it waits for room.
- `group_wait_secs` counts from when the group was started, also after a restart.

*Tested in the lab and, on 16-12-2026, on three real machines (ASUS, X280 over Wi-Fi and T410 over a cable) with Ray 2.61, with the unpublished program: private network, isolation, turning a node's Wi-Fi off midway and encrypted traffic.*
