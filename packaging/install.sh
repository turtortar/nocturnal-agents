#!/bin/sh
# Installs Nocturnal Agents from this folder:
#   ./install.sh                  for you, into ~/.local
#   sudo ./install.sh --system    for everyone, into /usr/local
#   ./install.sh --remove         takes it away again (with --system: the one for everyone)
# PREFIX=<folder> chooses another place. Your settings (~/.config/nocturnal-agents) are never touched.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
system= remove=
for a in "$@"; do case $a in
    --system) system=1 ;;
    --remove) remove=1 ;;
    *) sed -n '2,6s/^# \{0,1\}//p' "$0"; [ "$a" = --help ] || [ "$a" = -h ] && exit 0; exit 2 ;;
esac; done
if [ -n "$system" ]; then prefix=${PREFIX:-/usr/local}; else
    [ "$(id -u)" != 0 ] || { echo "As root, please say --system (for everyone), or run it without sudo (only for you)." >&2; exit 1; }
    prefix=${PREFIX:-$HOME/.local}
fi
bin=$prefix/bin share=$prefix/share
sizes="32 48 64 128 256"

running() {
    for p in /proc/[0-9]*/exe; do
        case $(readlink "$p" 2>/dev/null) in "$bin/nocturnal-agents"|"$bin/nocturnal-agents (deleted)") return 0 ;; esac
    done
    return 1
}
menus() { # the menus of some desktops only notice it this way
    if command -v update-desktop-database >/dev/null 2>&1; then update-desktop-database -q "$share/applications" 2>/dev/null || true; fi
    if [ -d "$share/icons/hicolor" ]; then touch "$share/icons/hicolor" 2>/dev/null || true; fi
}

if [ -n "$remove" ]; then
    if running; then echo "Nocturnal Agents is running. Exit it first (tray icon, Exit), so that it can put your settings back." >&2; exit 1; fi
    if [ -z "$system" ] && [ -x "$bin/nocturnal-agents-ctl" ]; then
        "$bin/nocturnal-agents-ctl" restore --yes --quiet || { echo "Your settings could not be put back; nothing was removed. See: $bin/nocturnal-agents-ctl doctor" >&2; exit 1; }
        rm -f "${XDG_CONFIG_HOME:-$HOME/.config}"/autostart/NocturnalAgents.desktop
    fi
    rm -f "$bin/nocturnal-agents" "$bin/nocturnal-agents-ctl" "$share/applications/nocturnal-agents.desktop"
    for s in $sizes; do rm -f "$share/icons/hicolor/${s}x$s/apps/nocturnal-agents.png"; done
    rm -rf "$share/doc/nocturnal-agents"
    menus
    echo "Removed. If you had run allow-cpu-limits.sh: sudo sh allow-cpu-limits.sh --undo takes that back."
    exit 0
fi

[ -x "$here/nocturnal-agents" ] || { echo "The programs are not in $here. Unpack the whole .tar.gz, or build a package with packaging/package.sh." >&2; exit 1; }
"$here/nocturnal-agents-ctl" version >/dev/null || { echo "The programs do not run on this system (they need glibc $(cat "$here/glibc" 2>/dev/null || echo 2.35) or newer, x86_64). You can build them yourself, see README.md." >&2; exit 1; }
was_running=; if running; then was_running=1; fi
install -Dm755 "$here/nocturnal-agents" "$bin/nocturnal-agents"
install -Dm755 "$here/nocturnal-agents-ctl" "$bin/nocturnal-agents-ctl"
for s in $sizes; do install -Dm644 "$here/icons/$s.png" "$share/icons/hicolor/${s}x$s/apps/nocturnal-agents.png"; done
mkdir -p "$share/applications" "$share/doc/nocturnal-agents"
# With the whole path: the menu does not always know ~/.local/bin.
sed "s|^Exec=.*|Exec=\"$bin/nocturnal-agents\"|" "$here/nocturnal-agents.desktop" > "$share/applications/nocturnal-agents.desktop"
for f in LICENSE README.md THIRD-PARTY.md THIRD-PARTY-LICENCES.txt CLI.md allow-cpu-limits.sh; do install -m644 "$here/$f" "$share/doc/nocturnal-agents/$f"; done
menus
echo "Installed into $prefix. Start it from the menu: Nocturnal Agents."
[ -z "$was_running" ] || echo "The old version still runs: exit it (tray icon, Exit) and start it again."
case ":$PATH:" in *":$bin:"*) ;; *) echo "For the command line: $bin is not on your PATH, so call $bin/nocturnal-agents-ctl." ;; esac
