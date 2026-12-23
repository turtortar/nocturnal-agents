#!/bin/sh
# Lets you (not only root) limit the processor, so that Nocturnal Agents can keep a laptop cooler with its lid closed.
#   sudo sh allow-cpu-limits.sh          allow it, now and after every start of the PC
#   sudo sh allow-cpu-limits.sh --undo   take it back
# What it does: gives you the files of the processor's highest speed and turbo boost under /sys/devices/system/cpu, and
# lets your programs raise a priority back to normal after lowering it. Without it the app uses the power-saver profile.
set -eu

RULES=/etc/tmpfiles.d/nocturnal-agents.conf
LIMITS=/etc/security/limits.d/nocturnal-agents.conf
CPU=/sys/devices/system/cpu

[ "$(id -u)" = 0 ] || { echo "Run it as root:  sudo sh $0 $*" >&2; exit 1; }

files() {
    for f in "$CPU"/intel_pstate/max_perf_pct "$CPU"/intel_pstate/no_turbo "$CPU"/cpufreq/boost "$CPU"/cpufreq/policy*/scaling_max_freq; do
        [ -e "$f" ] && echo "$f"
    done
    return 0
}

if [ "${1:-}" = --undo ]; then
    files | while read -r f; do chown root:root "$f"; done
    rm -f "$RULES" "$LIMITS"
    echo "Only root can limit the processor again."
    exit 0
fi
[ $# = 0 ] || { echo "Unknown option: $1" >&2; exit 2; }

who=${SUDO_USER:-${DOAS_USER:-}}
[ -n "$who" ] || [ -z "${PKEXEC_UID:-}" ] || who=$(id -un "$PKEXEC_UID")
if [ -z "$who" ] || [ "$who" = root ]; then
    echo "Run it from your own account with sudo, doas or pkexec, so that it knows who you are." >&2
    exit 1
fi
if [ -z "$(files)" ]; then
    echo "This processor offers no limits that Linux can set. Nothing was changed." >&2
    exit 1
fi

files | while read -r f; do chown "$who" "$f"; done
if [ -d /etc/tmpfiles.d ] || command -v systemd-tmpfiles >/dev/null 2>&1; then
    mkdir -p "${RULES%/*}"
    { echo "# Made by Nocturnal Agents (allow-cpu-limits.sh). Undo: sudo sh allow-cpu-limits.sh --undo"
      files | while read -r f; do echo "z $f 0644 $who root - -"; done; } > "$RULES"
    echo "$who may limit the processor, now and after every start."
else
    echo "$who may limit the processor until the next start. (This system has no tmpfiles.d; run this again after a start.)"
fi
if [ -d "${LIMITS%/*}" ]; then
    { echo "# Made by Nocturnal Agents (allow-cpu-limits.sh): a lowered priority may go back to normal."
      echo "$who - nice 0"; } > "$LIMITS"
    echo "Priorities: from your next login."
fi
