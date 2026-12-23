# nocturnal-agents-ctl on Windows

Made by `nocturnal-agents-ctl help --markdown`. Do not edit it by hand: the text is in `crates/ctl/src/help.rs`.

Data, journal and logs live in `%LOCALAPPDATA%\Nocturnal Agents`. Never edit those files by hand.

```text
nocturnal-agents-ctl - inspect, check and repair Nocturnal Agents (local only)

USAGE
    nocturnal-agents-ctl [--json] <command> [options]
    nocturnal-agents-ctl help <command>

This tool never uses the network, never listens on a port and works even when the
Nocturnal Agents app is not running or has crashed. It reads the app's own files
(%LOCALAPPDATA%\Nocturnal Agents) and calls Windows APIs directly. It runs without
admin rights.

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
    elevated-net  Internal: the elevated network helper (admin, started via UAC).

GLOBAL OPTIONS
    --json        Machine-readable output. Envelope:
                  {"schema_version":1,"command":"...","ok":true|false,
                   "exit_code":N,"error_code":null|"...","data":{...}}
    -h, --help    Help for the command.

EXIT CODES
    0  ok
    1  problem found (also: another change is running, error_code "LOCKED_RETRY": retry)
    2  invalid usage
    3  needs confirmation (add --yes) or admin rights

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
  - active power plan, the plan recorded as original, leftover
    "Nocturnal Agents" plans, lid-close action of the active plan
  - logon restore entry, GPU preferences of the app's executables
  - AC/battery, CPU temperature and which sensor it came from, dGPU presence
Exit 0 when everything is normal, 1 when `doctor` would report a problem.
```

## doctor

```text
nocturnal-agents-ctl doctor [--json]

Runs every check and lists each problem with a plain explanation and the exact
command that fixes it (data.problems[]: id, explanation, fix). Detects: dirty
journal, corrupt journal, leftover "Nocturnal Agents" plan, temporary plan still
active with the app closed, lid action still overridden with the app closed,
active plan different from the recorded original, orphaned logon restore entry,
stuck GPU preference, dead watchdog, leftover elevated network trace. Read-only.
Exit 1 if any problem is found.
```

## restore

```text
nocturnal-agents-ctl restore [--dry-run] [--yes] [--force] [--quiet]

Undoes everything the app changed, newest change first, using the journal:
reactivates the original power plan (or Windows Balanced if it no longer
exists), deletes the temporary "Nocturnal Agents" plan, removes GPU preferences
it set and finally removes the logon restore entry. Every step checks the live
state first, so running it twice is safe. A power plan that someone else
switched to after the app is left active.

    --dry-run   Show exactly what would change; change nothing.
    --yes       Do it without asking (required when not run interactively;
                without it, exit code 3).
    --force     For a missing or corrupt journal: switch away from any active
                "Nocturnal Agents" plan (to the last recorded original or
                Balanced), delete all "Nocturnal Agents" plans and the logon
                entry, remove GPU preferences that exactly match the app's
                value (for other programs only if the journal is unreadable),
                and move the unreadable journal aside. Prints what it did.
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
active: each step (registry value, plan copy, setting, plan activation), its
original value and its state (planned / done / reverted). Read-only.
```

## self-test

```text
nocturnal-agents-ctl self-test [--with-load --yes] [--json]

Non-destructive checks on this machine; changes no settings:
  - temperature: reads the ACPI thermal zone 5 times, 1 s apart, and reports
    whether it updates (the sensor the app uses)
  - power APIs: reads the active plan, its lid action, CPU caps and boost mode
  - AC/battery status, display adapters (dGPU present or switched off),
    nvidia-smi only if the dGPU is present (never wakes a switched-off GPU)
  - elevation and the app's data folder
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
that waits for input. On a Modern Standby PC a monitor that is really off can
let Windows pause apps and drop their connections; the app darkens the screen
there instead.

keep-awake:

While the Nocturnal Agents app runs, this only sets its keep-awake mode; the app
applies it (journaled) within a few seconds. Otherwise:
  on    Copy the active power plan as "Nocturnal Agents"; in the copy only, set
        lid close = do nothing and sleep after = never (AC and battery); activate
        the copy; add the logon restore entry so a reboot undoes it. Your own
        plan is never edited. Journaled like every change, so `restore` undoes it.
        Starting the app undoes it, then follows the app's own mode.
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
  (PID + start time) and owned by you; never ends PID 0-4, critical Windows
  processes (lsass, csrss, winlogon, services, svchost, dwm, explorer, Defender)
  or Nocturnal Agents itself. Needs --yes when not interactive. Audit-logged.
```

## resources

```text
nocturnal-agents-ctl resources top [--by cpu|mem|gpu0|gpu1|vram|disk|net] [--limit N] [--json]

Every process from the kernel process table (NtQuerySystemInformation), sampled
twice 1 s apart, sorted by CPU, private memory, GPU 0 (built in) or GPU 1 (other)
utilization, dedicated GPU memory, I/O or network endpoints. GPU numbers come from
Windows' GPU performance counters, connections from the TCP/UDP owner tables
(IPv4 and IPv6); bytes per process need the app's elevated mode. Processes whose
details cannot be opened are still listed and marked "limited access". The disk
column counts all file and device I/O, not only physical disk. A process that
deliberately hides from the Windows kernel (for example a rootkit) cannot be
seen by any normal app. Default --limit 25.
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

The CPU temperature now (ACPI thermal zone, and whether the firmware is
throttling) and, while the app runs, its governor: level 0-3, the CPU cap and
why, and notes (paused, errors, NVIDIA GPU on). Read-only. The governor works
only while the app runs and thermal_throttling is on; it never touches an agent:
  - lid closed: cap 75 %, 60 % from 70 C, 50 % from 73 C, 40 % at 76 C for 30 s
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
power_plan and dark_plan (numbers from `powercfg /list`; dark_plan while the screen
is off or the lid is shut; empty = the app does not choose),
count_idle_agents, grace_s, screen_off_dim (screen off as brightness 0 behind a
black window, so apps that render or capture keep drawing; always so on Modern
Standby PCs), lock_screen_off (the Lock button also turns the screen off),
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
below 20 % or a threshold above 85 C need --unsafe (exit 3 without it). A running app picks changes up within seconds. `reset` puts the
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

## elevated-net

```text
nocturnal-agents-ctl elevated-net --parent <pid> --parent-created <filetime> --user-sid <sid>

Internal. The app starts it through UAC (run as administrator) when the user
turns on elevated network mode. It runs the kernel-network ETW session
"NocturnalAgentsNet" and writes per-process byte totals once a second to the
outbound-only pipe \\.\pipe\NocturnalAgentsNet-<app pid>, which only that user
(and SYSTEM/Administrators) can open; it never reads from it and writes no
files. It stops its session and exits when the app exits, the pipe closes, or
after 8 hours. A session left behind is reported by `doctor`.
Do not run it by hand.
```
