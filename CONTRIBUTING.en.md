# Contributing to Fusion

*Español: [CONTRIBUTING.md](CONTRIBUTING.md)*

Thank you for helping build Fusion. This repository is a Cargo workspace and
follows the phases described in [ROADMAP.md](ROADMAP.md) (in Spanish).

## Before you start

- Read [README.en.md](README.en.md) and [ROADMAP.md](ROADMAP.md). The detailed
  designs are in [docs/en/](docs/en/) (and in Spanish in [docs/](docs/)).
- Work on the current phase. A phase is not closed until its completion
  criterion is met **on real machines**.
- Describe the problem and the approach before making large changes.
- Do not add cloud dependencies or external services.

## Principles that are not negotiable

- **Security.** Do not weaken TLS validation, do not accept any certificate
  and do not remove mutual authentication. Read
  [SECURITY.en.md](SECURITY.en.md).
- **Compatibility with nodes already paired.** A Worker paired with an
  earlier version must keep working without pairing again.
- **Any Linux distribution.** No distribution-specific code. Use kernel
  interfaces and detect what is missing, explaining it with a clear message.
  Do not hard-code paths such as `/usr/bin/…` in the code or the tests unless
  they exist on every distribution (`/bin/sh` and `/bin/true` do).
- **Assume nothing about the hardware.** Measure instead of assuming: speeds,
  cores or memory are read or learned, never fixed in tables.
- **Do not hide limits.** If the system cannot enforce something (limits,
  sandbox), Fusion says so and refuses what depends on it. It never silently
  accepts a guarantee it cannot keep.
- **No `unsafe`.** The workspace forbids it (`unsafe_code = "deny"`).

## Local development

Fusion needs Rust 1.85 or later and a C compiler (for dependencies such as
SQLite and zstd).

```bash
cargo fmt --all
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## Tests

- **Unit tests:** in each crate, with simulated data when they depend on the
  system.
- **End-to-end tests:** in `crates/fusion-cli/tests/`, with real Master and
  Worker processes. They use `--no-mdns` and free ports so they do not depend
  on the network.
- **Tests that need something from the system:**
  - Those that need real cgroups or multicast are marked `#[ignore]` and run
    from a normal terminal (not in sandboxes such as Flatpak):
    ```bash
    cargo test -p fusion-cli --test phase3b_limits -- --ignored --nocapture
    cargo test -p fusion-cli --test phase35_mdns -- --ignored --nocapture
    ```
  - Those that need `gcc`, `make`, an `fe80::` address or bubblewrap skip
    themselves, with a message, when these are missing. The compilation
    sandbox (`phase4_remote` and the `fusion-build` tests) is only really
    tested where bubblewrap can create sandboxes; elsewhere the tests check
    that the error message explains why.
- **Several distributions:** `ci/distro-test.sh` builds and runs the tests
  inside a container. GitHub Actions does it on Debian, Ubuntu, Fedora, Arch,
  openSUSE and Alpine. To try one by hand:
  ```bash
  docker run --rm --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
      -e FUSION_REQUIRE_SANDBOX=1 -v "$PWD":/src:ro fedora:latest sh /src/ci/distro-test.sh
  ```
  The two `--security-opt` options let bubblewrap create its sandbox inside
  the container, and `FUSION_REQUIRE_SANDBOX=1` makes the sandbox tests fail
  instead of skipping when it cannot.
  Run the distributions one at a time: with several at once on the same
  machine, tests with time limits can fail for lack of CPU.
- **A test must fail if the bug it covers comes back.** To check it, put the
  bug back on purpose, see the test fail, and undo it. **Build again
  afterwards**, before measuring or accepting anything.

## Protocol

- Changes to `crates/fusion-proto/proto/fusion.proto` only **add** fields,
  with new numbers; they never reuse or change existing ones.
- If a change needs both sides to understand it, raise `MAX_PROTOCOL` in
  `crates/fusion-network/src/protocol.rs`, note the version in its history,
  and do not send the new feature to nodes that negotiated an earlier
  version.
- Add a test that messages from the earlier version are still understood.

## Changes

- Keep each change small and focused.
- Add tests for new behavior or fixed bugs.
- Run format, build, tests and clippy before opening a pull request.
- Document visible changes in `README.md`, `ROADMAP.md` or the matching
  design document.
- Documentation is written in Spanish, with its English version
  (`README.en.md`, `CONTRIBUTING.en.md`, `SECURITY.en.md` and `docs/en/`):
  if you change one, change the other. Code and its comments are in English.
- Messages the user sees are written in both languages with
  `fusion_i18n::t!("English", "Español")`. Texts stored in the database or
  sent to another computer stay in English (a computer does not know the
  other's language). Tests read the English messages (`.cargo/config.toml`
  sets `FUSION_LANG=en`). The help of a new option or command is translated
  in `crates/fusion-cli/src/help_es.rs` (a test fails if it is missing). Do not
  check an error by its text: in Spanish it is different.

## Tests with hardware

- When a test depends on hardware or on the distribution, keep detection
  apart from simulated data. Tests must not fail because a computer has no
  GPU, thermal sensors or particular interfaces.
- In `ROADMAP.md` a task is only marked done with a real test; what is
  automated and what is validated on machines are noted separately. Give the
  date, the commit and the machines used.

## Commits and pull requests

- Write clear commit messages in the present tense.
- Include the scope, for example: `network: validate mTLS configuration`.
- Explain what was tested and on which machines and distributions, if it
  applies.
