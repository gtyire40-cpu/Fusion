#!/bin/sh
# Builds Fusion and runs its tests inside a container of one Linux
# distribution (ROADMAP 4a.2). Used by .github/workflows/ci.yml, and runnable
# by hand:
#
#   docker run --rm --init -v "$PWD":/src:ro fedora:latest sh /src/ci/distro-test.sh
#
# It runs as root only to install packages; Fusion is built and tested by an
# unprivileged user, because the Worker refuses to run jobs as root.
# Tests that need multicast, cgroups or IPv6 skip themselves (or are
# #[ignore]) when the container does not provide them. The compilation
# sandbox (bubblewrap) needs user namespaces, which Docker's default
# seccomp profile blocks; run the container with
# --security-opt seccomp=unconfined --security-opt apparmor=unconfined
# --security-opt systempaths=unconfined (the job sandbox mounts its own
# /proc) and FUSION_REQUIRE_SANDBOX=1 to make those tests fail instead of
# skipping.
set -eu

RUST_VERSION="${RUST_VERSION:-1.85.0}"

if command -v apt-get >/dev/null 2>&1; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -q
    apt-get install -y -q --no-install-recommends \
        gcc g++ make cmake curl ca-certificates git passwd login bubblewrap
elif command -v dnf >/dev/null 2>&1; then
    dnf install -y -q gcc gcc-c++ make cmake curl git shadow-utils util-linux bubblewrap
elif command -v pacman >/dev/null 2>&1; then
    pacman -Syu --noconfirm --needed gcc make cmake curl git bubblewrap
elif command -v zypper >/dev/null 2>&1; then
    zypper --non-interactive install gcc gcc-c++ make cmake curl git shadow util-linux \
        gzip tar bubblewrap
elif command -v apk >/dev/null 2>&1; then
    apk add --no-cache gcc g++ make cmake curl git musl-dev linux-headers perl bubblewrap \
        util-linux-misc
else
    echo "unknown distribution: no supported package manager" >&2
    exit 1
fi

if command -v useradd >/dev/null 2>&1; then
    useradd -m fusion-ci
else
    adduser -D fusion-ci
fi

# The checkout is read-only and owned by someone else: work on a copy
# (without a local target/ directory, when run by hand).
mkdir -p /home/fusion-ci/src
for entry in /src/* /src/.[!.]*; do
    [ -e "$entry" ] || continue
    [ "$(basename "$entry")" = target ] && continue
    cp -r "$entry" /home/fusion-ci/src/
done
chown -R fusion-ci /home/fusion-ci/src

cat > /home/fusion-ci/run.sh <<EOF
set -eu
${FUSION_REQUIRE_SANDBOX:+export FUSION_REQUIRE_SANDBOX=1}
cd "\$HOME"
curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal \
    --default-toolchain "$RUST_VERSION"
. "\$HOME/.cargo/env"
cd "\$HOME/src"
echo "== \$(. /etc/os-release && echo "\$PRETTY_NAME"), \$(cc --version | head -n 1)"
cargo build --workspace --locked
cargo test --workspace --locked
EOF
chown fusion-ci /home/fusion-ci/run.sh
exec su fusion-ci -s /bin/sh -c "sh /home/fusion-ci/run.sh"
