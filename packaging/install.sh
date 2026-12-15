#!/bin/sh
# Installs Fusion from this folder (the .tar.gz), for any distribution.
#
#   ./install.sh              install or update (keeps the version it replaces)
#   ./install.sh --rollback   go back to the version kept by the last update
#   ./install.sh --uninstall  remove the programs (not your data)
#
# As a normal user it installs in ~/.local; as root in /usr/local.
# PREFIX=/some/dir ./install.sh chooses another place.
# Services installed with `fusion worker|master install` are restarted on
# the new version.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
if [ "$(id -u)" = 0 ]; then prefix=${PREFIX:-/usr/local}; else prefix=${PREFIX:-$HOME/.local}; fi
bin=$prefix/bin
keep=$prefix/lib/fusion/previous
apps=$prefix/share/applications
icons=$prefix/share/icons/hicolor/scalable/apps
programs="fusion fusion-app"

restart_services() {
    [ "$(id -u)" = 0 ] && return 0
    command -v systemctl >/dev/null 2>&1 || return 0
    for unit in fusion-master.service fusion-worker.service; do
        systemctl --user try-restart "$unit" 2>/dev/null || true
    done
}

# Copy then rename: a running fusion keeps its old file until it restarts.
put() { cp "$1" "$2.new" && chmod 755 "$2.new" && mv -f "$2.new" "$2"; }

case "${1:-}" in
--rollback)
    [ -e "$keep/fusion" ] || { echo "there is no previous version in $keep / no hay versión anterior en $keep" >&2; exit 1; }
    for p in $programs; do
        [ -e "$keep/$p" ] || continue
        [ -e "$bin/$p" ] && mv -f "$bin/$p" "$keep/$p.swap"
        mv -f "$keep/$p" "$bin/$p"
        [ -e "$keep/$p.swap" ] && mv -f "$keep/$p.swap" "$keep/$p"
    done
    restart_services
    echo "Back to / vuelta a: $("$bin/fusion" --version)"
    ;;
--uninstall)
    for p in $programs; do rm -f "$bin/$p"; done
    rm -rf "$prefix/lib/fusion"
    rm -f "$apps/fusion.desktop" "$icons/fusion.svg"
    echo "Fusion removed; your data stays in ~/.local/share/fusion. Remove services first with fusion worker|master uninstall."
    echo "Fusion quitado; tus datos siguen en ~/.local/share/fusion. Los servicios se quitan antes con fusion worker|master uninstall."
    ;;
"")
    mkdir -p "$bin" "$keep" "$apps" "$icons"
    for p in $programs; do
        [ -e "$here/bin/$p" ] || continue
        if [ -e "$bin/$p" ] && ! cmp -s "$here/bin/$p" "$bin/$p"; then
            cp -f "$bin/$p" "$keep/$p"
        fi
        put "$here/bin/$p" "$bin/$p"
    done
    # Absolute path: the menu does not always see ~/.local/bin in PATH.
    sed -e "s|^Exec=fusion-app|Exec=$bin/fusion-app|" -e "s|^Exec=fusion worker|Exec=$bin/fusion worker|" "$here/share/applications/fusion.desktop" >"$apps/fusion.desktop"
    cp -f "$here/share/icons/hicolor/scalable/apps/fusion.svg" "$icons/fusion.svg"
    # A stale icon cache (left by another program) would hide the new icon.
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q -f -t "$prefix/share/icons/hicolor" 2>/dev/null || true
    fi
    restart_services
    echo "Installed / instalado: $("$bin/fusion" --version) in / en $bin"
    case ":$PATH:" in *":$bin:"*) ;; *) echo "Add $bin to PATH / Añade $bin al PATH" ;; esac
    ;;
*)
    echo "usage: $0 [--rollback | --uninstall]" >&2
    exit 2
    ;;
esac
