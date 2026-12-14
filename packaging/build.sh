#!/bin/sh
# Builds the release packages in target/packages:
#   fusion-<version>-<arch>.tar.gz   any distribution (./install.sh inside)
#   fusion_<version>_<debarch>.deb   Debian, Ubuntu, Pop!_OS, Mint...
#
#   sh packaging/build.sh
#
# Needs cargo, dpkg-deb and, for fusion-app, libwebkit2gtk-4.1-dev.
# The programs need at least the glibc of the machine that builds them.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/fusion-cli/Cargo.toml | head -1)
arch=$(uname -m)
case "$arch" in x86_64) debarch=amd64 ;; aarch64) debarch=arm64 ;; *) debarch=$arch ;; esac
out=$root/target/packages
# The build time in the .deb's version: apt only updates to a newer one,
# and the program's own version changes less often than the packages.
stamp=$(date -u +%Y%m%d%H%M)

CARGO_TARGET_DIR=target/host cargo build --release -p fusion-cli
(cd apps/fusion-app && CARGO_TARGET_DIR=../../target/host-app cargo build --release)

rm -rf "$out/stage"
# Same tree for both packages: bin/ and share/ under a prefix.
tree() {
    mkdir -p "$1/bin" "$1/share/applications" "$1/share/icons/hicolor/scalable/apps" "$1/share/doc/fusion"
    install -m 755 target/host/release/fusion target/host-app/release/fusion-app "$1/bin/"
    install -m 644 packaging/fusion.desktop "$1/share/applications/"
    install -m 644 packaging/fusion.svg "$1/share/icons/hicolor/scalable/apps/"
    install -m 644 LICENSE "$1/share/doc/fusion/copyright"
}

name=fusion-$version-$arch
tree "$out/stage/$name"
install -m 755 packaging/install.sh "$out/stage/$name/"
tar -C "$out/stage" -czf "$out/$name.tar.gz" "$name"

deb=$out/stage/deb
tree "$deb/usr"
mkdir -p "$deb/DEBIAN"
cat >"$deb/DEBIAN/control" <<CONTROL
Package: fusion
Version: $version+$stamp
Architecture: $debarch
Maintainer: Fusion <noreply@localhost>
Depends: libc6
Recommends: bubblewrap, libwebkit2gtk-4.1-0, libgtk-3-0
Section: devel
Priority: optional
Description: Distributed computing for your own machines
 Fusion shares jobs, compilations and renders among the computers of one
 home or lab. fusion-app (the dashboard window) needs the recommended
 WebKitGTK; a Worker that compiles for others needs bubblewrap.
CONTROL
dpkg-deb --root-owner-group --build "$deb" "$out/fusion_${version}_$debarch.deb" >/dev/null
rm -rf "$out/stage"
ls -l "$out"
