# Security

*Español: [SECURITY.md](SECURITY.md)*

Fusion runs jobs on remote computers and must treat that as controlled remote
code execution. This document explains how to report a problem, what Fusion
protects and what it does not.

## Reporting a vulnerability

**Do not open a public issue for vulnerabilities.**

- Use GitHub's private advisories: the repository's **Security** tab →
  **Report a vulnerability**.
- If that option does not appear, write to the project maintainer at the
  email shown on their GitHub profile and wait for an answer before
  publishing anything.

Include:

- A description of the problem and its possible impact.
- Steps to reproduce it.
- The affected version or commit, and the protocol version the nodes
  negotiate (`Protocol version:` in the Worker's output).
- Distribution, kernel and configuration (for example, whether the Worker
  uses cgroups, `--allow-unlimited` or `--compile-units`).
- A test or log that helps confirm the bug.

After the report arrives, its receipt will be confirmed and a coordinated fix
agreed on before any details are published.

## Supported versions

Fusion is under development (0.x versions). Bugs are only fixed in the
latest release and on the `main` branch.

## Security model

Fusion is meant for a **local network** with computers that belong to one
owner or to people who trust each other (home, lab, classroom). It is not
meant to be exposed to the internet.

### What it protects

- **Each node's identity.** The Master has its own certificate authority.
  Master and Workers authenticate each other with mTLS, and a Worker only
  accepts the Master whose CA it saved when pairing. Discovering a Master
  over mDNS grants no permission.
- **Pairing.** The short code (`fusion master pair`) is protected with
  SPAKE2: the code never travels over the network, works only once, expires
  after 10 minutes and is invalidated after 3 failed attempts. The original
  flow requires checking the CA fingerprint and approving the Worker by hand.
- **Revocation.** `fusion master revoke` expels a Worker from every operation
  at once, and its identity stays blocked after `fusion master forget`.
- **What runs on a Worker.** The Master only names a job type; the Worker
  decides which program matches each type (`job-types.json`), without a
  shell, and refuses to run as root unless given `--allow-root`.
- **Limits.** Each job runs in its own cgroup v2 with memory, CPU and process
  limits, within a total budget for the Worker. If the limits cannot be
  applied, the Worker refuses jobs unless given `--allow-unlimited`.
- **Compiling for others.** Only if the Worker's owner turns it on
  (`--compile-units`). Each unit is compiled in a bubblewrap sandbox with no
  network, with the compiler package as its only file system, its own
  temporary directory and the cgroup's limits. The package is checked by its
  SHA-256 and only downloaded from the paired Master. The Worker refuses
  options that name files, load code (`-fplugin`, `-B`, `-specs`, `@file`) or
  write extra outputs.
- **The job sandbox.** A type with `"sandbox": true` runs in bubblewrap: no
  network (or only its service's private network), a read-only system and no
  view of home folders or the Worker's data.
- **Updates.** `fusion master auto-update` only installs releases signed
  with Fusion's release key, and checks the signature and each package's
  checksum before touching anything. `fusion master update-workers` sends the
  Workers a program signed by the Master's CA.
- **Copy of the Master on another machine.** `fusion master offsite` keeps
  the copy encrypted; the Worker that stores it cannot open it without the
  recovery key.
- **Compilation cache.** It is local, private to the user (`0700`), and only
  returns a result if its fingerprint matches exactly: compiler, options and
  preprocessed code.

### What it does not protect (known limits)

- **The Master is trusted by its Workers.** A compromised Master can ask its
  Workers for any registered job type, within their limits and the sandbox.
- **Confidentiality of code compiled on another computer.** A compilation
  unit carries the already preprocessed source code. The Worker that
  compiles it can read it. Turn on `--compile-units` only on trusted
  computers.
- **Workers without a sandbox or limits.** With `--allow-unlimited`, jobs
  have no limits. If the system does not allow user namespaces, the Worker
  does not accept compilation units.
- **mDNS reveals presence.** The `_fusion._tcp` announcement shows on the
  local network that there is a Master and the start of its CA fingerprint
  (not secret). It is turned off with `--no-mdns`.
- **The code pairing port does not use TLS.** The SPAKE2 exchange protects it
  by itself; an attacker on the network can only use up attempts of the code.
- **The CA's private key** is in the Master's data directory (`ca-key.pem`).
  Whoever can read it can impersonate the Master: protect that directory and
  its copies.
- **No encryption of the state on disk.** The Master's database and the job
  results are stored unencrypted (except the `offsite` copy).

## For contributors

Security changes follow the rules in [CONTRIBUTING.en.md](CONTRIBUTING.en.md):
do not weaken TLS validation or mutual authentication, do not accept
arbitrary certificates, and keep compatibility with nodes already paired.
