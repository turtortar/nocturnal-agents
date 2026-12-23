#!/bin/bash
# Starts a TEST copy of the built app on an invisible desktop, beside the user's running one:
#   bash scripts/dev/try-linux.sh <new or old folder> <folder with the two programs> [<width>x<height>]
# It runs until this script is stopped (Ctrl+C) or the app ends. <folder>/env then sets TRY_DISPLAY for tools that look
# at that desktop. The copy cannot reach the real PC's switches: the disk and /sys are read-only for it, there is
# no system bus (power profile, brightness, sleep), and its session bus, settings, data and runtime folder are its own. It
# does see the real processes and transcripts. Needs kwin_wayland, Xwayland, dbus-run-session and bubblewrap.
set -e
D=$(mkdir -p "$1" && realpath "$1"); P=$(realpath "$2"); SIZE=${3:-1280x860}; RUN=/run/user/$(id -u); X=${TRY_X:-77}
rm -f "$D/env"; mkdir -p "$D"/{run,data,config/nocturnal-agents,cache}; chmod 700 "$D/run"
# Everything that acts on the PC is off, whatever the sandbox would still let through.
[ -e "$D/config/nocturnal-agents/settings.json" ] || echo '{"keep_awake":"off","thermal_throttling":false,"heat_action":"off","dark_sound":"unchanged","minimize_to_tray":false}' > "$D/config/nocturnal-agents/settings.json"
cat > "$D/start.sh" <<END
#!/bin/bash
# An X server of its own with a root window: no window manager, so the app's window stays where and as large as it is.
Xwayland :$X -ac -geometry $SIZE > "$D/x.log" 2>&1 & XPID=\$!
for _ in {1..50}; do [ -e /tmp/.X11-unix/X$X ] && break; sleep 0.1; done
echo "export TRY_DISPLAY=:$X" > "$D/env"
# Without the real screens in /sys: they may be off, and then the app draws nothing.
DISPLAY=:$X WAYLAND_DISPLAY= bwrap --dev-bind / / --tmpfs /sys/class/drm "$P/nocturnal-agents" > "$D/out.log" 2>&1
kill \$XPID
END
chmod +x "$D/start.sh"
# One GPU only, and not the NVIDIA one: the desktop and the app must use the same, and that one may be asleep.
GPU=(--tmpfs /dev/dri); for r in /sys/class/drm/renderD*; do
    [ "$(cat "$r/device/vendor")" = 0x10de ] && continue
    for n in "$r"/device/drm/*; do n=/dev/dri/${n##*/}; [ -e "$n" ] && GPU+=(--dev-bind "$n" "$n"); done; break
done
exec bwrap --ro-bind / / --dev-bind /dev /dev "${GPU[@]}" --setenv VK_LOADER_DRIVERS_DISABLE "*nvidia*" --setenv __EGL_VENDOR_LIBRARY_FILENAMES /usr/share/glvnd/egl_vendor.d/50_mesa.json --proc /proc --bind /tmp /tmp --bind "$D" "$D" --bind "$D/run" "$RUN" \
    --tmpfs /run/dbus --die-with-parent \
    --unsetenv DBUS_SESSION_BUS_ADDRESS --unsetenv DISPLAY --unsetenv WAYLAND_DISPLAY --unsetenv XAUTHORITY \
    --setenv XDG_RUNTIME_DIR "$RUN" --setenv XDG_DATA_HOME "$D/data" --setenv XDG_CONFIG_HOME "$D/config" --setenv XDG_CACHE_HOME "$D/cache" \
    dbus-run-session -- kwin_wayland --virtual --no-lockscreen --width "${SIZE%x*}" --height "${SIZE#*x}" --exit-with-session "$D/start.sh"
