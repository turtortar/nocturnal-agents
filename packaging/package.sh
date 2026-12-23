#!/bin/bash
# Makes the .tar.gz and the .deb in dist/:
#   packaging/package.sh [folder with the two programs]      default: target/release, after cargo build --release
# Programs built on a new system do not run on older ones (glibc). The releases are built on Ubuntu 22.04 for that reason,
# see .github/workflows/release.yml. Needs python3, cargo and binutils.
set -euo pipefail
cd "$(dirname "$0")/.."
programs=$(realpath "${1:-target/release}"); version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || date +%s)}
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
mkdir -p dist
pack() { tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH" "$@"; }

glibc=$(cat "$programs"/nocturnal-agents{,-ctl} | grep -aoE 'GLIBC_2\.[0-9]+' | sort -uV | tail -1); glibc=${glibc#GLIBC_}
python3 packaging/licences.py > "$work/THIRD-PARTY-LICENCES.txt"

# ---------------------------------------------------------------- .tar.gz
name=nocturnal-agents-$version-linux-x86_64; d=$work/$name
install -Dm755 -t "$d" "$programs/nocturnal-agents" "$programs/nocturnal-agents-ctl" packaging/install.sh
install -Dm644 -t "$d" packaging/nocturnal-agents.desktop LICENSE README.md THIRD-PARTY.md docs/CLI.md scripts/allow-cpu-limits.sh "$work/THIRD-PARTY-LICENCES.txt"
install -Dm644 -t "$d/icons" packaging/icons/*.png
echo "$glibc" > "$d/glibc"
pack -C "$work" -cf - "$name" | gzip -n9 > "dist/$name.tar.gz" & targz=$!

# ---------------------------------------------------------------- .deb (an ar archive with two tar files)
r=$work/deb
install -Dm755 -t "$r/usr/bin" "$programs/nocturnal-agents" "$programs/nocturnal-agents-ctl"
install -Dm644 -t "$r/usr/share/applications" packaging/nocturnal-agents.desktop
for i in packaging/icons/*.png; do s=$(basename "$i" .png); install -Dm644 "$i" "$r/usr/share/icons/hicolor/${s}x$s/apps/nocturnal-agents.png"; done
install -Dm644 -t "$r/usr/share/doc/nocturnal-agents" README.md THIRD-PARTY.md docs/CLI.md "$work/THIRD-PARTY-LICENCES.txt"
install -Dm644 -t "$r/usr/share/nocturnal-agents" scripts/allow-cpu-limits.sh # not in doc: small systems leave that folder out
install -m644 LICENSE "$r/usr/share/doc/nocturnal-agents/copyright"
mkdir "$work/control"
cat > "$work/control/control" <<END
Package: nocturnal-agents
Version: $version
Architecture: amd64
Maintainer: ${MAINTAINER:-Nocturnal Agents contributors <nobody@localhost>}
Installed-Size: $(du -sk "$r" | cut -f1)
Depends: libc6 (>= $glibc), libgcc-s1, libx11-6, libx11-xcb1, libxcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0
Recommends: libvulkan1, mesa-vulkan-drivers, libegl1, libwayland-client0, iproute2, power-profiles-daemon
Section: utils
Priority: optional
Description: keeps the PC awake while AI coding agents work
 Keeps a laptop awake, also with the lid closed, for as long as Claude Code,
 Codex, OpenCode and other agents work, shows what they do, and puts every
 setting back afterwards.
END
(cd "$r" && find . -type f -printf '%P\0' | sort -z | xargs -0 md5sum > "$work/control/md5sums")
echo 2.0 > "$work/debian-binary"
pack -C "$work/control" -cJf "$work/control.tar.xz" .
pack -C "$r" -cJf "$work/data.tar.xz" .
wait $targz
deb=nocturnal-agents_${version}_amd64.deb
(cd "$work" && ar rcD "$deb" debian-binary control.tar.xz data.tar.xz) && mv -f "$work/$deb" "dist/$deb"

(cd dist && sha256sum "$name.tar.gz" "$deb" | tee SHA256SUMS)
echo "needs glibc $glibc or newer"
