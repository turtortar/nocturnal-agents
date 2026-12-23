#!/usr/bin/env python3
"""Invented agents, sessions, servers and hardware, for pictures of the app that show nobody's work and nobody's PC.

scripts/try-in-sandbox.sh --demo runs this inside its sandbox, where no real process or file can be seen. It writes the
files the agents would write into the empty $HOME, starts programs with the agents' names that do nothing, and waits.
"demo.py hardware <folder> <partition>" writes the files of an invented PC, which the script lays over the real ones.
Needs the Python modules dbus and gi.
"""
import json, os, pathlib, shutil, sqlite3, subprocess, sys, time

# ---------------------------------------------------------------- The PC: 32 GB of memory, one AMD GPU, one NVMe disk, a battery


def diskstats(file, second):
    """The counters of the disk after so many seconds. Written into the same file: it is mounted over the real one."""
    read, write, busy = 5_000_000 + 9000 * second, 9_000_000 + 21_000 * second, 400_000 + 70 * second
    with open(file, "r+" if file.exists() else "w") as f:
        f.write(f" 259 0 nvme0n1 90000 0 {read:010} 0 80000 0 {write:010} 0 0 {busy:010} 0\n")


def hardware(folder, partition):
    files = {
        "meminfo": "MemTotal: 32768000 kB\nMemFree: 9000000 kB\nMemAvailable: 22300000 kB\n",
        "block/nvme0n1/size": "2000409264", f"block/nvme0n1/{partition}/partition": "2",
        "pci/0000:03:00.0/class": "0x030000", "pci/0000:03:00.0/vendor": "0x1002", "pci/0000:03:00.0/device": "0x7480",
        "pci/0000:03:00.0/gpu_busy_percent": "7", "pci/0000:03:00.0/power/runtime_status": "active",
        "pci/0000:03:00.0/mem_info_vram_total": str(8 << 30), "pci/0000:03:00.0/mem_info_vram_used": str(1200 << 20),
        "power/AC/type": "Mains", "power/AC/online": "1",
        "power/BAT0/type": "Battery", "power/BAT0/capacity": "76", "power/BAT0/status": "Not charging",
        "thermal/thermal_zone0/type": "x86_pkg_temp", "thermal/thermal_zone0/temp": "58000",
    }
    for name, text in files.items():
        (folder / name).parent.mkdir(parents=True, exist_ok=True)
        (folder / name).write_text(text + "\n")
    diskstats(folder / "diskstats", 0)


if sys.argv[1:2] == ["hardware"]:
    hardware(pathlib.Path(sys.argv[2]), sys.argv[3])
    sys.exit()

HOME = pathlib.Path(os.environ["HOME"])
assert str(HOME) == "/home/demo", "only inside the sandbox: this writes into $HOME"
NOW = time.time()
BIN = HOME / "bin"
BIN.mkdir(exist_ok=True)


def iso(ago):
    return time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(NOW - ago))


os.mkfifo(HOME / "never")


def loop(busy, mb):
    """Bash code that holds some memory and waits without starting anything. Busy: it also uses the processor a little."""
    work = "for i in {1..9000}; do :; done; read -t 0.05 -u 3" if busy else "read -t 60 -u 3"
    return f"exec 3<>/home/demo/never; printf -v x %{mb * 1000000}s; while :; do {work}; done"


def program(name, busy=False, mb=60, children=(), folder=BIN):
    """A copy of bash under another name."""
    folder.mkdir(parents=True, exist_ok=True)
    exe = folder / name
    if not exe.exists():
        shutil.copy("/usr/bin/bash", exe)
    work = "".join(f'"{BIN / c}" -c \'{loop(b, m)}\' {c} & ' for c, b, m in children)
    return subprocess.Popen([exe, "-c", work + loop(busy, mb), name], cwd=HOME).pid


def lines(path, rows, ago=0):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(json.dumps(r) + "\n" for r in rows))
    os.utime(path, (NOW - ago, NOW - ago))


for helper in ("node", "cargo", "rustc"):
    shutil.copy("/usr/bin/bash", BIN / helper)

# ---------------------------------------------------------------- Claude Code


def claude(title, folder, busy, ago, talk, tokens, children=()):
    pid = program("claude", mb=280, children=children)
    session = f"demo-{pid}"
    cwd = str(HOME / "projects" / folder)
    lines(HOME / ".claude/sessions" / f"{pid}.json", [{"pid": pid, "sessionId": session, "cwd": cwd, "name": title, "status": "busy" if busy else "idle", "kind": "interactive", "entrypoint": "cli", "version": "2.1.0", "statusUpdatedAt": int((NOW - ago) * 1000)}])
    rows = []
    for n, (who, what) in enumerate(talk):
        at = iso(ago * (len(talk) - n) / len(talk))
        said = lambda part: {"type": "assistant", "timestamp": at, "message": {"model": "claude-opus-5-6", "content": [part], "usage": {"input_tokens": 12, "cache_read_input_tokens": tokens, "cache_creation_input_tokens": 900, "output_tokens": 210}}}
        if who == "you":
            rows.append({"type": "user", "timestamp": at, "message": {"content": [{"type": "text", "text": what}]}})
        elif who == "claude":
            rows.append(said({"type": "text", "text": what}))
        else:
            rows.append(said({"type": "tool_use", "id": f"t{n}", "name": who, "input": what}))
            if not (busy and n == len(talk) - 1):
                rows.append({"type": "user", "timestamp": at, "message": {"content": [{"type": "tool_result", "tool_use_id": f"t{n}", "content": "ok"}]}})
    lines(HOME / ".claude/projects" / cwd.replace("/", "-") / f"{session}.jsonl", rows, 2 if busy else ago)


claude("Build the weather page", "weather-app", True, 260, [
    ("you", "Add a seven day forecast to the weather page and test it."),
    ("claude", "I will add the forecast as a component of its own, so the page can show it for any city."),
    ("Read", {"file_path": "/home/demo/projects/weather-app/src/page.tsx"}),
    ("Write", {"file_path": "/home/demo/projects/weather-app/src/forecast.tsx"}),
    ("Edit", {"file_path": "/home/demo/projects/weather-app/src/page.tsx"}),
    ("claude", "The forecast is in place. Now the tests:\n\n- seven days, starting **today**\n- a city without data shows a short note"),
    ("Bash", {"command": "npm test", "description": "Run the tests"}),
], 184_000, children=[("node", True, 190)])
claude("Tidy up the recipe search", "recipe-book", True, 95, [
    ("you", "The search is slow with many recipes. Make it quick."),
    ("Grep", {"pattern": "fn search"}),
    ("claude", "Every key press reads all recipes again. I will keep an index."),
    ("Bash", {"command": "cargo build --release", "description": "Build it"}),
], 61_000, children=[("cargo", False, 40), ("rustc", True, 420)])
claude("Space game: enemy waves", "space-game", False, 420, [
    ("you", "The enemies should get harder every minute."),
    ("Edit", {"file_path": "/home/demo/projects/space-game/waves.py"}),
    ("claude", "The waves now get harder every minute."),
], 38_000)

# ---------------------------------------------------------------- Codex and OpenCode

program("codex", mb=230, folder=HOME / ".codex/bin")
rollout = HOME / ".codex/rollout.jsonl"
lines(rollout, [
    {"timestamp": iso(180), "payload": {"type": "task_started", "started_at": int(NOW - 180)}},
    {"timestamp": iso(180), "type": "turn_context", "payload": {"model": "gpt-6"}},
    {"timestamp": iso(170), "type": "event_msg", "payload": {"type": "item_completed", "item": {"type": "UserMessage", "content": [{"type": "text", "text": "Write the import script"}]}}},
    {"timestamp": iso(60), "type": "event_msg", "payload": {"type": "item_completed", "item": {"type": "CommandExecution", "command": ["bash", "-c", "python3 import.py"], "exit_code": 0}}},
    {"timestamp": iso(5), "type": "event_msg", "payload": {"type": "item_completed", "item": {"type": "AgentMessage", "content": [{"type": "Text", "text": "The first thousand rows are in. Checking the dates."}]}}},
])
db = sqlite3.connect(HOME / ".codex/state_5.sqlite")
db.execute("CREATE TABLE threads (id, rollout_path, cwd, name, title, model, source, created_at INTEGER, updated_at INTEGER, archived INTEGER, first_user_message)")
db.execute("INSERT INTO threads VALUES ('c1', ?, '/home/demo/projects/import', '', 'Write the import script', 'gpt-6', 'cli', ?, ?, 0, 'x')", (str(rollout), int(NOW - 180), int(NOW)))
db.commit()

program("opencode", mb=350, folder=HOME / ".opencode/bin")
folder = HOME / ".local/share/opencode"
folder.mkdir(parents=True, exist_ok=True)
db = sqlite3.connect(folder / "opencode.db")
db.execute("CREATE TABLE session_v2 (id, directory, title, model, time_busy INTEGER, time_idle INTEGER, time_updated INTEGER, time_created INTEGER, parent_id, time_archived INTEGER)")
db.execute("CREATE TABLE session_message (id, session_id, type, seq INTEGER, time_created INTEGER, time_updated INTEGER, data)")
db.execute("CREATE TABLE session_part (message_id, session_id, ordinal INTEGER, type, time_created INTEGER, time_updated INTEGER, data)")
ms = lambda ago: int((NOW - ago) * 1000)
db.execute("INSERT INTO session_v2 VALUES ('o1', '/home/demo/projects/menu', 'Translate the menu', '{\"id\":\"qwen4-coder\"}', ?, ?, ?, ?, NULL, NULL)", (ms(900), ms(600), ms(600), ms(900)))
db.execute("INSERT INTO session_message VALUES ('m1', 'o1', 'user', 1, ?, ?, ?)", (ms(900), ms(900), json.dumps({"text": "Translate the menu into Spanish."})))
db.execute("INSERT INTO session_message VALUES ('m2', 'o1', 'assistant', 2, ?, ?, ?)", (ms(620), ms(600), json.dumps({"model": {"id": "qwen4-coder"}, "tokens": {"input": 10, "output": 5, "reasoning": 1, "cache": {"read": 21000, "write": 0}}})))
db.execute("INSERT INTO session_part VALUES ('m2', 'o1', 0, 'text', ?, ?, ?)", (ms(600), ms(600), json.dumps({"type": "text", "text": "The menu is translated."})))
db.commit()

# ---------------------------------------------------------------- Others, and ordinary programs

program("gemini")
program("aider", busy=True, mb=130)
program("goose")
for name, mb in (("firefox", 640), ("code", 380), ("postgres", 30)):
    program(name, mb=mb)

# ---------------------------------------------------------------- Servers: Colab and Tailscale

colab = HOME / ".config/colab-cli"
colab.mkdir(parents=True, exist_ok=True)
later = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(NOW + 3000))
(colab / "sessions.json").write_text(json.dumps({
    "train-birds": {"variant": "GPU", "accelerator": "A100", "machine_shape": "HIGHMEM", "token_expires_at": later, "last_execution": ["train.py", None, iso(120)], "running": {"job": 1}},
    "notes": {"variant": "DEFAULT", "accelerator": "NONE", "machine_shape": "STANDARD", "token_expires_at": later, "last_execution": ["notes.py", None, iso(4000)], "running": None},
}))
out = lambda text: [{"output_type": "stream", "name": "stdout", "text": text}]
lines(colab / "history/train-birds.jsonl", [
    {"timestamp": iso(900), "event_type": "session_created", "variant": "GPU", "accelerator": "A100"},
    {"timestamp": iso(800), "event_type": "execution", "code": "!nvidia-smi --query-gpu=name,memory.total --format=csv", "outputs": out("name, memory.total [MiB]\nNVIDIA A100-SXM4-40GB, 40960 MiB\n")},
    {"timestamp": iso(700), "event_type": "execution", "code": "from birds import Model, load\n\nmodel = Model().cuda()\ndata = load(\"birds\", split=\"train\")\nprint(len(data), \"pictures\")", "outputs": out("48210 pictures\n")},
    {"timestamp": iso(120), "event_type": "execution", "code": "for epoch in range(3):\n    loss = model.fit(data)\n    print(f\"epoch {epoch}: loss {loss:.3f}\")", "outputs": out("epoch 0: loss 1.942\nepoch 1: loss 1.107\n")},
], 60)
lines(colab / "history/t4-test.jsonl", [{"timestamp": iso(18000), "event_type": "session_created", "variant": "GPU", "accelerator": "T4"}, {"timestamp": iso(17000), "event_type": "session_terminated"}], 17000)
peer = lambda name, system, online, active, direct: {"HostName": name, "DNSName": f"{name}.tail0000.ts.net.", "OS": system, "TailscaleIPs": ["100.64.0.7"], "Online": online, "Active": active, "CurAddr": direct, "Relay": "fra", "RxBytes": 48_000_000 * active, "TxBytes": 9_000_000 * active, "LastSeen": iso(86400)}
status = {"BackendState": "Running", "MagicDNSSuffix": "tail0000.ts.net", "Self": peer("laptop", "linux", True, False, ""),
          "Peer": {"a": peer("gpu-box", "linux", True, True, "192.168.1.20:41641"), "b": peer("nas", "linux", True, False, ""), "c": peer("phone", "android", False, False, "")}}
(BIN / "tailscale").write_text("#!/bin/sh\ncat <<'END'\n" + json.dumps(status) + "\nEND\n")
(BIN / "tailscale").chmod(0o755)

# ---------------------------------------------------------------- A login service that agrees to everything and does nothing

import dbus, dbus.mainloop.glib, dbus.service
from gi.repository import GLib

dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
system = dbus.SystemBus()
name = dbus.service.BusName("org.freedesktop.login1", system)


class Login(dbus.service.Object):
    @dbus.service.method("org.freedesktop.login1.Manager", in_signature="ssss", out_signature="h")
    def Inhibit(self, what, who, why, mode):
        read, write = os.pipe()
        os.close(read)
        return dbus.types.UnixFd(write)

    @dbus.service.method("org.freedesktop.login1.Manager", out_signature="a(ssssuu)")
    def ListInhibitors(self):
        return dbus.Array([], signature="(ssssuu)")


login = Login(system, "/org/freedesktop/login1")
(HOME / "ready").touch()


def write():
    """A real agent keeps writing: a session that is silent for long no longer counts as busy."""
    os.utime(rollout)
    return True


def work():
    """The disk of the invented PC has something to do."""
    diskstats(pathlib.Path(__file__).with_name("pc") / "diskstats", int(time.time() - NOW))
    return True


GLib.timeout_add_seconds(5, write)
GLib.timeout_add(500, work)
GLib.MainLoop().run()
