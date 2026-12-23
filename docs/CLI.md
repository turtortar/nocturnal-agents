# nocturnal-agents-ctl on Linux

Made by `nocturnal-agents-ctl help --markdown`. Do not edit it by hand: the text is in `crates/ctl/src/help.rs`.

Data, journal and logs live in `~/.local/share/nocturnal-agents`. Never edit those files by hand.

```text
nocturnal-agents-ctl - inspect, check and repair Nocturnal Agents (local only)

USAGE
    nocturnal-agents-ctl [--json] <command> [options]
    nocturnal-agents-ctl help <command>

This tool never uses the network, never listens on a port and works even when the
Nocturnal Agents app is not running or has crashed. It reads the app's own files
(~/.local/share/nocturnal-agents, settings in ~/.config/nocturnal-agents; the XDG
folders are respected) and asks the system directly. It runs without root.

COMMANDS
    status        Overall health. Exit 1 if anything is not normal.
    doctor        Every check, with a plain explanation and the exact fix command.
    restore       Undo everything the app changed, using the journal. --dry-run first.
    journal show  Print the change journal (what was changed, original values).
    self-test     Non-destructive checks of sensors, power APIs and permissions.
    power keep-awake off|auto|on  Keep the PC awake with the lid closed, or undo it.
    power screen-off  Turn the monitors off until any input.
    thermal status  CPU temperature and what the app's thermal governor is doing.
    config        Settings: list, get, set (validated, --unsafe), reset.
    logs          tail (by level, since) and prune (retention).
    diagnostics bundle  A folder for troubleshooting; nothing is sent anywhere.
    agents list   Detected agents (Claude Code, Codex, OpenCode, ...), as a tree.
    agents show   One agent's recent activity from its transcript (no prompts).
    agents kill   End one agent process (checked, refusals, --yes).
    resources top Process list by cpu, mem, gpu0, gpu1, vram, disk or net. Nothing hidden.
    colab sessions Known Colab sessions and whether they count as activity. Read-only.
    version       App, CLI and schema versions.
    watchdog      Internal: started by the app to restore after a crash.
    linux         How each part works on Linux and what each desktop supports.

GLOBAL OPTIONS
    --json        Machine-readable output. Envelope:
                  {"schema_version":1,"command":"...","ok":true|false,
                   "exit_code":N,"error_code":null|"...","data":{...}}
    -h, --help    Help for the command.

EXIT CODES
    0  ok
    1  problem found (also: another change is running, error_code "LOCKED_RETRY": retry)
    2  invalid usage
    3  needs confirmation (add --yes)

WORKFLOW FOR AGENTS
    1. Run `nocturnal-agents-ctl status --json`. If the exit code is 0, stop.
    2. Run `nocturnal-agents-ctl doctor --json` and read data.problems[].fix.
    3. Run the fix with --dry-run, check data.actions, then run it with --yes.
    4. If the PC is in a bad state (lid override stuck, wrong power plan), run
       `restore`; if that fails, `restore --force`.
    5. Run `status` again to confirm everything is back to normal.
    6. If still broken, run `nocturnal-agents-ctl diagnostics bundle` and report
       the folder path it prints to the user (nothing is sent anywhere).

SAFETY RULES
    - Always run a change with --dry-run first, then with --yes.
    - Never edit the journal or config files by hand.
    - Never pass skip-permission flags to any agent CLI.
    - Output never contains prompt contents or secrets.
```

## status

```text
nocturnal-agents-ctl status [--json]

Overall health, read-only:
  - whether the app is running, and whether its crash watchdog is alive
  - journal: clean / dirty (changes active or left over) / corrupt
  - active power profile, the one recorded as original, leftover "Nocturnal
    Agents" plans, lid-close action of the active plan
  - restore entry (~/.config/autostart), desktop, and who decides about the lid
  - AC/battery, CPU temperature and which sensor it came from, second GPU
Exit 0 when everything is normal, 1 when `doctor` would report a problem.
```

## doctor

```text
nocturnal-agents-ctl doctor [--json]

Runs every check and lists each problem with a plain explanation and the exact
command that fixes it (data.problems[]: id, explanation, fix). Detects: dirty
journal, corrupt journal, leftover "Nocturnal Agents" plan, temporary plan still
active with the app closed, lid action still overridden with the app closed,
active plan different from the recorded original, orphaned restore entry, dead
watchdog. Read-only.
Exit 1 if any problem is found.
```

## restore

```text
nocturnal-agents-ctl restore [--dry-run] [--yes] [--force] [--quiet]

Undoes everything the app changed, newest change first, using the journal:
puts the desktop's lid and sleep settings, the power profile, the CPU limits and
the brightness back, deletes the temporary "Nocturnal Agents" plan and finally
removes the restore entry. Every step checks the live state first, so running it
twice is safe. A value that someone else changed after the app stays.

    --dry-run   Show exactly what would change; change nothing.
    --yes       Do it without asking (required when not run interactively;
                without it, exit code 3).
    --force     For a missing or corrupt journal: switch away from any active
                "Nocturnal Agents" plan (to the last recorded original or
                Balanced), delete all "Nocturnal Agents" plans and the restore
                entry, and move the unreadable journal aside. Prints what it did.
    --quiet     Print nothing on success.

Refuses while the Nocturnal Agents app is running (it owns its changes and
restores them on exit), except with --dry-run or --force: exit 1,
error_code APP_RUNNING.

Waits up to 30 s if another change is in progress, then exits 1 with
error_code LOCKED_RETRY.
```

## journal

```text
nocturnal-agents-ctl journal show [--json]

Prints the current change journal, or the last completed one if no change is
active: each step (saved value, plan copy, setting, plan activation), its
original value and its state (planned / done / reverted). Read-only.
```

## self-test

```text
nocturnal-agents-ctl self-test [--with-load --yes] [--json]

Non-destructive checks on this machine; changes no settings:
  - temperature: reads the CPU sensor 5 times, 1 s apart, and reports
    whether it updates (the sensor the app uses)
  - power profiles, the lid action, and whether the CPU limits can be written
  - AC/battery status, display adapters (dGPU present or switched off),
    nvidia-smi only if the dGPU is present (never wakes a switched-off GPU)
  - the desktop, screen off, and the app's data folder
    --with-load  Also run a 10-second CPU load and watch the temperature react.
                 Changes nothing but makes heat, so it needs --yes.
Exit 1 if a check the app depends on fails.
```

## power

```text
nocturnal-agents-ctl power keep-awake off|auto|on [--dry-run] [--yes] [--json]
nocturnal-agents-ctl power screen-off [--dry-run] [--json]

screen-off turns the monitors off after half a second (so the Enter key's
release does not wake them); any key or mouse movement turns them back on.
Nothing is stored, so there is nothing to undo and no --yes is needed. The dim
mode (display stays on, brightness 0) is only in the app: it needs a window
that waits for input. Where the desktop has no switch for the monitors (see
`help linux`) this command refuses and the app darkens the screen instead.

keep-awake:

While the Nocturnal Agents app runs, this only sets its keep-awake mode; the app
applies it (journaled) within a few seconds. Otherwise:
  on    Tell the desktop: lid close = do nothing, sleep after = never (plugged in
        and on battery), and add the restore entry so the next login undoes it.
        Journaled like every change, so `restore` undoes it. Starting the app
        undoes it, then follows the app's own mode. Desktops without such settings
        (see `help linux`) need the app itself.
  off   The same as `restore`, and the saved mode becomes Off.
  auto  Saves the mode. Auto needs the app: it keeps the PC awake only while an
        agent is busy, an agent's sub-process is working, a Codex or
        OpenCode session works, an Antigravity conversation is active, a Colab job runs
        or an SSH or Remote Desktop session (either way) is active, plus a grace period.

--dry-run shows exactly what would change. A change needs --yes when not run
interactively (exit 3 without it). While the lid override is on and the app is
closed, `doctor` reports it as left over; that is expected, and
`power keep-awake off --yes` undoes it.
```

## agents

```text
nocturnal-agents-ctl agents list [--json]

Detected agent processes and all their sub-processes as a tree: Claude Code
(standalone CLI and the builds run by the Claude desktop app), Codex and OpenCode
(CLI and desktop app; one line per session, from their own lists), Antigravity (agy
CLI, IDE, language server), Colab CLI processes and other agent CLIs (Gemini CLI,
Copilot CLI, Cursor Agent, Aider, Qwen Code, Amp, Goose ...). Shows PID, name, CPU time,
memory, command line (when readable) and, for Claude Code, the session status
(busy/idle) and working folder from its own session file. Never reads secret
files (*.key, tokens, credentials). Read-only.

nocturnal-agents-ctl agents show <pid|session-id> [--json]
  One agent: command line (prompts and secrets hidden), session and the last 20
  steps of its transcript (time, step, tool, status, a short description).
  Prompts and tool outputs are never shown; secret-looking text shows as
  <hidden>. Antigravity processes without a conversation id on their command
  line are matched to the newest transcript and marked "probable". Also the
  context size from the token counts the CLI wrote (Claude: exact usage;
  Antigravity and after a compaction: an estimate), as a % only when
  context_windows knows the model's window. Read-only.

nocturnal-agents-ctl agents kill <pid> [--dry-run] [--yes] [--json]
  End one agent process or sub-process. Checks it is still the same process
  (PID + start time) and owned by you; never ends PID 0-2, critical system or
  desktop processes (systemd, dbus, the desktop's window manager, sound ...) or
  Nocturnal Agents itself. Needs --yes when not interactive. Audit-logged.
```

## resources

```text
nocturnal-agents-ctl resources top [--by cpu|mem|gpu0|gpu1|vram|disk|net] [--limit N] [--json]

Every process from /proc, sampled twice 1 s apart, sorted by CPU, private memory,
GPU 0 (the built-in one) or GPU 1 (the other one) utilization, dedicated GPU
memory, I/O or network endpoints. GPU numbers come from the graphics drivers'
own counters, connections from /proc/net (IPv4 and IPv6). Processes of other users
are listed and marked "limited access". The disk column counts all file and device
I/O, not only physical disk. A process that hides from the kernel (for example a
rootkit) cannot be seen by any normal app. Default --limit 25.
```

## colab

```text
nocturnal-agents-ctl colab sessions [--json]

Known Google Colab sessions from the Colab CLI's local state file (only name,
hardware, last execution, running flag and token expiry are read; tokens, URLs
and IDs are skipped and never stored or shown), local colab processes, and
whether each session counts as activity for Auto keep-awake. Makes no network
calls and never runs the colab CLI. The app does so only with the setting
colab_live_check (off by default): in Auto mode it runs `colab status` every
colab_check_s seconds. That CLI then contacts Google, removes ended sessions from
its own list and renews the access of the others.
```

## thermal

```text
nocturnal-agents-ctl thermal status [--json]

The CPU temperature now and, while the app runs, its governor: level 0-3, the
CPU cap and why, and notes (paused, errors, NVIDIA GPU on). Read-only. The governor works
only while the app runs and thermal_throttling is on; it never touches an agent:
  - lid closed: cap 75 %, 60 % from 80 C, 50 % from 87 C, 40 % at 93 C for 30 s
    or when the firmware throttles; best effort, the PC's own throttling stays;
  - turbo boost off with the lid closed;
  - unplugged: nothing by default; unplugged_cap below 100 % limits it there too;
  - all values are settings; caps live only in the app's temporary plan copy.
```

## config

```text
nocturnal-agents-ctl config list|get <key> [--json]
nocturnal-agents-ctl config set <key> <value> [--unsafe] [--dry-run] [--yes] [--json]
nocturnal-agents-ctl config reset <key> [--dry-run] [--yes] [--json]

The app's settings (settings.json): keep_awake (off|auto|always_on),
power_plan and dark_plan (power saver a1841308-3541-4fab-bc81-f71556f20b4a, balanced
381b4222-f694-41f0-9685-ff5bb260df2e, performance 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c;
dark_plan while the screen is off or the lid is shut; empty = the app does not choose),
count_idle_agents, grace_s, screen_off_dim (screen off as brightness 0 behind a
black window, so apps that render or capture keep drawing; always so where the
desktop has no switch), lock_screen_off (the Lock button also turns the screen off),
dark_sound (unchanged|volume|muted: the sound while the screen is dark or the lid is
shut) and dark_volume (0-100 %),
heat_action (off|sleep|hibernate|shut_down), heat_limit_c (60-100) and
heat_limit_s (2-300): with the lid closed, that hot for that long in a row,
thermal_throttling (CPU caps on or off), ask_throttling (warn about it when
keep-awake is turned on), lid_cap, unplugged_cap, boost_off, temp_levels
([l1,l2,l3] °C), level_caps ([c1,c2,c3] %), hysteresis_c, resource_refresh_s, show_pid,
log_retention_days (1-90), minimize_to_tray, start_with_windows, context_windows
({"claude-opus-5":1000000}: window sizes by model-name prefix; empty by default,
nothing is guessed), colab_live_check, colab_check_s (15-3600), count_idle_servers
(idle SSH, Remote Desktop and Colab sessions count too; see `help colab`), potato (least possible use of this PC: slower checks), theme
(night, black, aurora, sunset, graphite, daylight, overcast or an own theme),
own_themes. Values are JSON (75, true, [70,80,90]); text settings take the text
as is. Every value is checked like in the app: hard limits are always refused
(cap 0 or above 100, temperatures outside 40-100 C, levels not rising); a cap
below 20 % or a threshold above 95 C need --unsafe (exit 3 without it). A running app picks changes up within seconds. `reset` puts the
default back. Changes are audit-logged (the key only).
```

## logs

```text
nocturnal-agents-ctl logs tail [--level warn|error|danger] [--since 1h] [--limit N] [--json]
nocturnal-agents-ctl logs prune [--dry-run] [--json]

The app's logs (logs/YYYY-MM-DD.log): only warnings, errors, dangers and audit
lines of changes; never prompts or secrets. `tail` shows the newest
lines (default 50; --level keeps that level and worse; --since takes s, m, h or
d). `prune` deletes log files older than log_retention_days (default 7) from
their creation, as the app does at start and daily; nothing else is touched.
```

## diagnostics

```text
nocturnal-agents-ctl diagnostics bundle [--json]

Writes a folder diagnostics/<time> in the app's data folder with status and
doctor output, versions, the settings, the journal, the
governor and run state, and the logs. Nothing is sent anywhere: give the folder
path to whoever is helping (an agent or a person).
```

## version

```text
nocturnal-agents-ctl version [--json]

App, CLI, journal schema and JSON output schema versions.
```

## watchdog

```text
nocturnal-agents-ctl watchdog [--detach] --parent <pid> --parent-created <filetime> --run-id <id>

Internal. The app starts it to watch itself. When the app exits without marking
its run clean while changes are still journaled, the watchdog restores them.
    --detach  Start the watchdog as a separate process (no console, own process
              group, outside the app's process tree), print its pid and start
              time as JSON, and exit at once.
Do not run it by hand.
```

## linux

```text
nocturnal-agents-ctl help linux

How each part works on Linux. Every change is journaled and undone.

KEEPING AWAKE
  While the app runs it holds the sleep, idle and lid locks of systemd-logind (elogind works
  too), and the session's own lock on GNOME, Cinnamon, MATE and others. Desktops that decide
  about the lid or idle sleep themselves get their setting changed for that time: Plasma
  (powerdevilrc; powermanagementprofilesrc on Plasma 5), Cinnamon, MATE and XFCE. With only this
  tool there is no lock, just these settings; GNOME, Sway, Hyprland and others need the app.

SCREEN OFF
  Plasma: the desktop's own switch. GNOME on Wayland: the switch GNOME uses for its own idle
  screen. Any desktop on X11: DPMS. Elsewhere the app covers the screens with black and lowers
  the brightness.

POWER PLANS
  The profiles of power-profiles-daemon (or TuneD), plus the app's temporary plan. Without such
  a service there is one plan and nothing is switched.

CPU LIMITS
  Files under /sys/devices/system/cpu. Only root may write them: allow-cpu-limits.sh (it comes
  with the app) lets you do it too, and undoes that with --undo. Without it the app uses the
  power-saver profile instead.

TEMPERATURE
  The processor's own sensor (coretemp, k10temp, ...), else an ACPI zone.

PROCESSES, NETWORK, GPUS
  From /proc and /sys. Network rates cover TCP connections of your own programs (from ss). GPU 0
  is the built-in one. A second graphics card is read only while it is awake; nvidia-smi is
  never called for a sleeping one.

STARTING AT LOGIN
  Files in ~/.config/autostart. The restore entry exists only while something is changed.
```
