#!/bin/bash
# Starts a TEST copy of the app on an invisible desktop, beside one that may be running:
#   scripts/try-in-sandbox.sh [--demo] <new or old folder> <folder with the two programs> [<width>x<height>]
# It runs until this script is stopped (Ctrl+C) or the app ends. The copy cannot reach the PC's switches: the disk and /sys
# are read-only for it, there is no system bus (power profile, brightness, sleep), and its session bus, settings, data and
# runtime folder are its own.
#   --demo   invented agents, servers and hardware (scripts/demo.py) in a world of their own: no real process, file or network
#            can be seen, and the readings are those of an invented PC. For pictures; give it a new folder. Without it the copy
#            sees the real processes, transcripts and readings.
# The desktop is the X display :77 (TRY_X=<number> for another one), for example:
#   import -display :77 -window root page.png        DISPLAY=:77 xdotool mousemove 83 67 click 1
# Needs kwin_wayland, Xwayland, dbus-run-session and bubblewrap.
set -e
DEMO=; if [ "$1" = --demo ]; then DEMO=1; shift; fi
[ $# -ge 2 ] || { sed -n '2,12p' "$0" >&2; exit 2; }
HERE=$(dirname "$(realpath "$0")"); D=$(mkdir -p "$1" && realpath "$1"); P=$(realpath "$2"); SIZE=${3:-1280x860}; RUN=/run/user/$(id -u); X=${TRY_X:-77}
pgrep -f "^Xwayland :$X " > /dev/null && { echo "display :$X is in use (TRY_X=<number> takes another one)" >&2; exit 1; }
rm -f "/tmp/.X$X-lock" "/tmp/.X11-unix/X$X" # left behind by a copy that was killed
mkdir -p "$D"/{run,data,config/nocturnal-agents,cache}; chmod 700 "$D/run"
# Everything that acts on the PC is off, whatever the sandbox would still let through.
[ -e "$D/config/nocturnal-agents/settings.json" ] || echo '{"keep_awake":"off","thermal_throttling":false,"heat_action":"off","dark_sound":"unchanged","minimize_to_tray":false}' > "$D/config/nocturnal-agents/settings.json"
APP="\"$P/nocturnal-agents\""; world=(); pc=(--tmpfs /sys/class/drm)
if [ -n "$DEMO" ]; then
    mkdir "$D/home" || { echo "--demo needs a new folder" >&2; exit 2; }
    cp "$HERE/demo.py" "$D/demo.py"
    world=(--unshare-pid --unshare-net --unshare-uts --hostname laptop --tmpfs /home --bind "$D/home" /home/demo --tmpfs /opt --ro-bind "$P" /opt/nocturnal-agents
        --setenv HOME /home/demo --setenv USER demo --setenv PATH /home/demo/bin:/usr/bin --chdir /home/demo)
    root=$(findmnt -nvo SOURCE /); python3 "$D/demo.py" hardware "$D/pc" "${root##*/}"
    while read -r file place; do
        if [ -e "$place" ]; then pc+=(--bind "$D/pc/$file" "$place"); fi
    done <<< "meminfo /proc/meminfo
diskstats /proc/diskstats
block /sys/block
pci /sys/bus/pci/devices
power /sys/class/power_supply
thermal /sys/class/thermal"
    for place in /sys/class/accel /sys/class/hwmon; do if [ -e $place ]; then pc+=(--tmpfs $place); fi; done
    # Together with the app: it can only look into programs of its own world.
    # The system bus is one of its own too, with an invented login service.
    echo "dbus-daemon --config-file=/usr/share/dbus-1/session.conf --address=unix:path=/run/dbus/system_bus_socket --nopidfile --fork
python3 '$D/demo.py' > '$D/demo.log' 2>&1 & for _ in {1..80}; do [ -e /home/demo/ready ] && break; sleep 0.1; done; exec /opt/nocturnal-agents/nocturnal-agents" > "$D/app.sh"
    APP="bash \"$D/app.sh\""
fi
cat > "$D/start.sh" <<END
#!/bin/bash
# An X server of its own with a root window: no window manager, so the app's window stays where and as large as it is.
Xwayland :$X -ac -geometry $SIZE > "$D/x.log" 2>&1 & XPID=\$!
for _ in {1..50}; do [ -e /tmp/.X11-unix/X$X ] && break; sleep 0.1; done
# Without the real screens in /sys: they may be off, and then the app draws nothing.
DISPLAY=:$X WAYLAND_DISPLAY= bwrap --dev-bind / / ${pc[*]@Q} $APP > "$D/out.log" 2>&1
kill \$XPID
END
chmod +x "$D/start.sh"
# One GPU only, and never an NVIDIA one: the desktop and the app must use the same, and that one may be asleep.
GPU=(--tmpfs /dev/dri); for r in /sys/class/drm/renderD*; do
    [ -e "$r" ] && [ "$(cat "$r/device/vendor")" != 0x10de ] || continue
    for n in "$r"/device/drm/*; do n=/dev/dri/${n##*/}; [ -e "$n" ] && GPU+=(--dev-bind "$n" "$n"); done; break
done
exec bwrap --ro-bind / / --dev-bind /dev /dev "${GPU[@]}" --setenv VK_LOADER_DRIVERS_DISABLE "*nvidia*" --setenv __EGL_VENDOR_LIBRARY_FILENAMES /usr/share/glvnd/egl_vendor.d/50_mesa.json --bind /tmp /tmp --bind "$D" "$D" --bind "$D/run" "$RUN" \
    --tmpfs /run/dbus --die-with-parent "${world[@]}" --proc /proc \
    --unsetenv DBUS_SESSION_BUS_ADDRESS --unsetenv DISPLAY --unsetenv WAYLAND_DISPLAY --unsetenv XAUTHORITY \
    --setenv XDG_RUNTIME_DIR "$RUN" --setenv XDG_DATA_HOME "$D/data" --setenv XDG_CONFIG_HOME "$D/config" --setenv XDG_CACHE_HOME "$D/cache" \
    dbus-run-session -- kwin_wayland --virtual --no-lockscreen --width "${SIZE%x*}" --height "${SIZE#*x}" --exit-with-session "$D/start.sh"
