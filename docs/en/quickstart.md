# Quick start

*[Español](../inicio-rapido.md)*

From nothing to two machines working together, in about 10 minutes. If
something fails, see [If something does not work](#if-something-does-not-work)
at the end.

## What you will set up

- **A Master**: the machine that hands out the work and keeps the state.
  Pick one that is often on.
- **One or more Workers**: the machines that lend their CPU. The Master can
  be a Worker too.

Each machine needs 64-bit Linux (x86_64) with glibc 2.34 or newer: Ubuntu
22.04, Debian 12, Fedora 35 or anything more recent.

## 1. Install Fusion on each machine

With the `.deb` (Debian, Ubuntu, Pop!_OS, Mint):

```bash
sudo apt install ./fusion_0.1.8_amd64.deb
```

On any other distribution, with the `.tar.gz` (installs in `~/.local`, no
`sudo`):

```bash
tar xzf fusion-0.1.8-x86_64.tar.gz
fusion-0.1.8-x86_64/install.sh
```

If it ends by asking you to add `~/.local/bin` to `PATH`, do it (or open a
new terminal) so that plain `fusion` works.

Check the machine:

```bash
fusion doctor
```

Lines marked `✘` must be fixed before going on; lines marked `!` are
warnings, and under each one it says what to do.

## 2. Start the Master

On the machine that will be the Master:

```bash
fusion master install --dashboard
```

It becomes a service: it starts with your session and restarts by itself if
it stops. `--dashboard` turns on the dashboard; open it with the **Fusion**
application in the menu (or in a browser, at `http://127.0.0.1:50055`).

If the machine has a firewall (`fusion doctor` says so), let the Workers of
your network through. With ufw, for example:

```bash
sudo ufw allow from 192.168.1.0/24 to any port 50051:50054 proto tcp
sudo ufw allow from 192.168.1.0/24 to any port 5353 proto udp
```

(Replace `192.168.1.0/24` with your network.)

## 3. Add a Worker

**On the Master**, ask for a one-time code:

```bash
fusion master pair
```

It shows something like `Pairing code: 482-913` and waits. The code is valid
for 10 minutes.

**On the Worker**, pair and type the code when asked:

```bash
fusion worker join
```

It finds the Master by itself on the local network. If it does not (some
Wi-Fi networks block that), give it the Master's IP:
`fusion worker join 192.168.1.13`.

When it says it is connected and waiting for jobs, stop it with `Ctrl+C` and
make it a service:

```bash
fusion worker install                   # or: fusion worker install 192.168.1.13
```

Use the same options you gave `worker join` (the IP, if you gave one).
Repeat this step on each Worker. Each one is named after its machine;
`--name` gives it another name (only when pairing).

For the Master to work too, do the same on the Master itself, with a
separate data folder (the Master's one is refused, so that no Master files
get deleted):

```bash
fusion worker join 127.0.0.1 --data-dir ~/.local/share/fusion-worker
fusion worker install 127.0.0.1 --data-dir ~/.local/share/fusion-worker
```

## 4. Check that it works

On the Master:

```bash
fusion nodes list                       # each Worker, "online"
fusion job submit echo hello            # the Master picks a Worker
fusion job list                         # the job, "completed"
fusion job logs <job ID>                # "hello"
```

The dashboard shows the machines, what each one lends and the jobs.

## 5. Keep it running without logging in

By default, services stop when you log out and come back when you log in. To
keep them running always, also after a restart with nobody logged in, on
each machine:

```bash
loginctl enable-linger $USER
```

That's it. Next: compile with Fusion (`fusion build -- make`), render with
Blender (`fusion render`) or register your own programs. It is all in the
[README](../../README.en.md#7-usage).

To change an option later (memory, CPUs, panel…), see the [settings](configuration.md).

## Updating, going back and uninstalling

- **Update:** install the new package like the first one. With
  `install.sh`, services restart on the new version by themselves; with the
  `.deb`, restart them: `systemctl --user restart fusion-master fusion-worker`.
  Update the Master first, then the Workers.
- **Update the Workers from the Master:** with the Master already updated,
  `fusion master update-workers` gives them its program, signed with the
  Master's CA, one at a time: it stops sending work to one, waits for its jobs
  to finish, updates it, checks it comes back and goes on with the next. If
  one fails, it stops there. It only works for Workers installed with
  `install.sh` (the `.deb` lives in `/usr/bin`, which the user cannot change:
  it says so and skips them). On a Worker, `fusion worker rollback` goes back
  to the previous program.
- **Go back:** `install.sh --rollback` returns to the version you had before
  the last update. With the `.deb`, install the previous `.deb`.
- **Uninstall:** first the services (`fusion worker uninstall`,
  `fusion master uninstall`), then the programs (`install.sh --uninstall` or
  `sudo apt remove fusion`). Your data stays in `~/.local/share/fusion`;
  delete it by hand if you no longer want it.

## Letting the Master update itself

If the Master is installed with `install.sh` (in `~/.local`, not with the
`.deb`) and as a service, it can install every new version published on
GitHub by itself:

```bash
fusion master auto-update on      # off turns it off; alone it says how it is
```

It looks 2 minutes after it starts and then every 3 hours. It only installs a
version signed with Fusion's release key: it checks the signature and each
package's sum before touching anything. It installs it with its `install.sh`
(which keeps the previous one for `install.sh --rollback`) and restarts. Every
5 minutes it gives its version, one at a time like `fusion master
update-workers`, to the connected Workers with an older one; one that was off
is updated when it comes back.

To publish a version: raise the number in all the `Cargo.toml` files, commit and
`git tag vX.Y.Z && git push --tags`. GitHub builds the packages and the release.

## A copy of the Master on another machine

If the Master's machine breaks, its database and its CA are lost (without the
CA, every Worker has to be paired again). To keep an encrypted copy on a
Worker, once a day:

```bash
fusion master offsite enable t410    # the Worker's name or ID
```

The first time it shows the **recovery key**: write it down away from the
Master (in a password manager, for example). Without it nobody can open the
copies, not even the Worker that keeps them. `fusion master offsite status`
says when the last one was kept; `fusion master offsite key` shows the key
again. The Worker keeps the last three in
`~/.local/share/fusion/master-copies` (or in its `--data-dir`).

To get the Master back on a new machine: install Fusion, copy the latest copy
there and, with the Master stopped:

```bash
fusion master offsite restore fusion-master-….s2 --key THE-KEY
```

Then start the Master: the Workers connect to it as before. Jobs that were
waiting in the copy and are not safe to run twice stay interrupted, as they
may have run already: `fusion job retry` sends them.

## If something does not work

Always start with `fusion doctor`, on the Worker and on the Master: it checks
the machine without changing anything and says what to do. A service's logs:

```bash
journalctl --user -u fusion-worker -n 50       # or fusion-master
```

| What you see | What is wrong and what to do |
| --- | --- |
| `worker join` does not find the Master | The network does not let mDNS through (common on guest Wi-Fi or with firewalls). Give it the Master's IP: `fusion worker join 192.168.1.13`. If it still does not connect, open the ports on the Master (step 2). |
| The code is not accepted | It expires after 10 minutes, works for one Worker only and is voided after the third wrong attempt or when you ask for another. Get a new one with `fusion master pair`. |
| `fusion worker install` says it is not paired | First `fusion worker join` until it connects, then `Ctrl+C` and `install` (step 3). |
| `install` refuses an option | It has a typo; the message suggests the right one. Nothing was installed. |
| The Worker is not `online` in `nodes list` | The Worker is stopped or does not reach the Master. On the Worker: `fusion doctor`; see whether the service is running and whether it reaches its Master. |
| The Worker refuses every job | It cannot limit what jobs use (cgroups). `fusion doctor` on that Worker says what is missing. |
| A job stays in the queue | No connected Worker has that job type or room in its budget. `fusion job show <ID>` says why. |
| Workers disappear when you log out | Step 5 is missing (`loginctl enable-linger $USER`). |
| The Fusion window says "Looking for Fusion on this machine…" | No dashboard is on on that machine. On the Master: `fusion master install --dashboard`. On a machine with only a Worker, the panel turns on by itself; if not, remove `--no-dashboard` from its options or check whether another program uses port 50056 (`journalctl --user -u fusion-worker`). |
| `fusion doctor` says the service runs another `fusion` | There are two installs (for example, the `.deb` and the `.tar.gz`). Run `fusion worker install` (or `master install`) again with the `fusion` you want to keep and uninstall the other. |
| After an update, a Worker does not connect | Update the Master first: a new Worker does not understand an old Master. |
| `revoked` | The Master expelled that Worker. To use it again, pair it as a new one ([README](../../README.en.md#pair-and-manage-machines)). |
| It does not compile for others | It needs bubblewrap (`sudo apt install bubblewrap`); `fusion doctor` checks it. |

If none of this solves it, open an issue with the output of `fusion doctor`
and the last lines of `journalctl`.
