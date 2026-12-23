#!/bin/bash
# Makes the .zip for Windows in dist/, on Windows (Git Bash) or on Linux:
#   packaging/package-windows.sh [folder with the two programs]      default: target/release
set -euo pipefail
cd "$(dirname "$0")/.."
programs=${1:-target/release}; python=$(command -v python3 || command -v python)
name=nocturnal-agents-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)-windows-x86_64
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
mkdir -p dist "$work/$name"
cp "$programs/nocturnal-agents.exe" "$programs/nocturnal-agents-ctl.exe" LICENSE README.md THIRD-PARTY.md docs/CLI-windows.md "$work/$name/"
PYTHONUTF8=1 "$python" packaging/licences.py x86_64-pc-windows-msvc > "$work/$name/THIRD-PARTY-LICENCES.txt"
rm -f "dist/$name.zip"
(cd "$work" && "$python" -m zipfile -c out.zip "$name") && mv "$work/out.zip" "dist/$name.zip"
echo "dist/$name.zip"
