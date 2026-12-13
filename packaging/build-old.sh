#!/bin/sh
# Builds the packages inside Debian 12, so they also run on older
# distributions: they then need glibc 2.34 (Ubuntu 22.04, Debian 12, Fedora
# 35 or newer). Needs Docker. Same output as build.sh, in
# target/packages.
#
#   sh packaging/build-old.sh
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$root/target/old/host" "$root/target/old/host-app" "$root/target/old/cargo"
# Own target folders: cargo would reuse programs built for the newer glibc.
docker run --rm \
    -v "$root":/src \
    -v "$root/target/old/host":/src/target/host \
    -v "$root/target/old/host-app":/src/target/host-app \
    -v "$root/target/old/cargo":/cargo \
    -e CARGO_HOME=/cargo -e RUSTUP_HOME=/cargo/rustup -e OWNER="$(id -u):$(id -g)" \
    debian:12 sh -eu -c '
        export DEBIAN_FRONTEND=noninteractive PATH=/cargo/bin:$PATH
        apt-get update -q >/dev/null
        apt-get install -y -q --no-install-recommends gcc g++ make cmake perl curl ca-certificates \
            pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev dpkg-dev >/dev/null
        command -v rustup >/dev/null || curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain none
        cd /src && sh packaging/build.sh
        chown -R "$OWNER" /src/target/packages /src/target/old /cargo'
