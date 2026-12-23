<p align="center"><img src="packaging/icons/256.png" width="128" alt=""></p>
<h1 align="center">Nocturnal Agents</h1>
<p align="center">Keeps your laptop awake, also with the lid closed, for as long as your AI coding agents work.<br>
When they are done, your own sleep settings count again.</p>

![Home: a Claude Code session is working, so the PC stays awake](docs/pictures/home.png)

## What it does

- **Keep awake.** *Auto* keeps the PC awake only while an agent, a Colab job, an SSH or a Remote Desktop session works, and for
  two minutes after that. *Always On* and *Off* do what they say. Close the lid and walk away.
- **Agents.** One list of all agents on this PC: what each one is doing now, for how long, its last messages and steps. You can
  pause or end one.
- **Servers.** Your Google Colab sessions with their code and output, SSH and Remote Desktop connections, and the devices of
  your Tailscale network.
- **Resources.** Processor, memory, graphics card, disk and network of every program, and which agent started it.
- **Cooler with the lid closed.** Limits the processor step by step as it gets warmer, and can put the PC to sleep if it gets
  too hot.
- **Screen off, lock, sound.** Turn the screen off without stopping anything, and mute the PC while it is dark.
- **Undo, always.** Each change is written down before it is made. If the app crashes, a small helper puts everything back; after
  a power cut the next login does.
- **Private.** No account, no telemetry, no network code. The app reads the agents' own files on your PC, and nothing leaves it.
  (One setting, off at first, lets Google's own `colab` tool ask Google whether your sessions still run.)

| | |
| --- | --- |
| ![Agents](docs/pictures/agents.png) | ![Servers](docs/pictures/servers.png) |
| ![Resources](docs/pictures/resources.png) | ![Settings](docs/pictures/settings.png) |

The pictures show invented agents, servers and hardware.

**Agents it knows well** (what they do now, messages, working or resting): Claude Code, Codex, OpenCode and Antigravity.
**Agents it sees running:** Gemini CLI, Copilot CLI, Cursor Agent, Aider, Qwen Code, Amp, Goose and others.

## Download

Linux and Windows each have a release of their own on the [Releases](../../releases) page, with the source code beside it. Both are
built from the same source, the one in this repository.

| | Take this file |
| --- | --- |
| Debian, Ubuntu, Mint | `nocturnal-agents_…_amd64.deb` |
| Every other Linux | `nocturnal-agents-…-linux-x86_64.tar.gz` |
| Windows 10 and 11 | `nocturnal-agents-…-windows-x86_64.zip` |
| Source code | `Source code (zip)` or `Source code (tar.gz)`, at the end of each release |

## Install on Linux

You need a 64-bit PC (x86_64) with glibc 2.35 or newer: Ubuntu 22.04, Debian 12, Fedora 36, Arch, openSUSE Tumbleweed or later.

**Debian, Ubuntu, Mint:** download the `.deb`, then

```sh
sudo apt install ./nocturnal-agents_*_amd64.deb
```

**Every other distribution:** download the `linux-x86_64.tar.gz`, then

```sh
tar xf nocturnal-agents-*-linux-x86_64.tar.gz
cd nocturnal-agents-*-linux-x86_64
./install.sh              # for you, into ~/.local; no root needed
sudo ./install.sh --system    # or for everyone, into /usr/local
```

`./install.sh --remove` takes it away again. Your settings stay in `~/.config/nocturnal-agents` until you delete them.

**From the source:** install [Rust](https://rustup.rs) and a C compiler, then

```sh
cargo build --release
packaging/package.sh      # makes the .tar.gz and the .deb in dist/
```

### Cooler with the lid closed (optional)

Only root may limit the processor on Linux. Without that the app uses the power-saver profile. To let your account do it:

```sh
sudo sh /usr/share/nocturnal-agents/allow-cpu-limits.sh             # from the .deb
sudo sh ~/.local/share/doc/nocturnal-agents/allow-cpu-limits.sh     # from the .tar.gz
```

The same with `--undo` at the end takes it back.

## Which desktops

| Desktop | Awake with the lid closed | Screen off | How well tested |
| --- | --- | --- | --- |
| KDE Plasma 6 | yes, the app changes the lid setting for that time | the desktop's own switch | used daily, in an earlier version |
| KDE Plasma 5 | yes, in the same way | the desktop's own switch | its settings ¹ |
| Cinnamon, MATE, XFCE | yes, in the same way | X11's switch | their settings ¹ |
| GNOME, Ubuntu, Budgie | yes, through systemd | the desktop's own switch | not yet |
| Sway, Hyprland, i3 and others | yes, through systemd | X11's switch, or a black window with low brightness | not yet |

¹ Changed and put back with the real programs of Ubuntu 22.04, but not yet used on a real laptop with this desktop.

The app itself runs on X11 and on Wayland, with Vulkan or with OpenGL.

Without systemd it should work with elogind (not tried). If something does not work on your desktop, please open an issue with the output of
`nocturnal-agents-ctl self-test` and `nocturnal-agents-ctl status`. `nocturnal-agents-ctl help linux` says how each part works.

Some limits of Linux itself:

- GNOME shows no tray icons without the extension *AppIndicator*. Without it, closing the window ends the app.
- Where only systemd keeps the PC awake, the command line tool alone cannot do it; the app has to run.
- With the lid closed a laptop gets warmer. The app measures that and reacts, but do not put a working laptop into a bag.

## Install on Windows

Download the `windows-x86_64.zip`, unpack it anywhere and start `nocturnal-agents.exe` (Windows 10 or 11, 64-bit).
Windows warns about it because the program is not signed. Keep both programs in the same folder.

Its tests run on a real Windows after every change. The window itself has so far only been tried under Wine, not on a real Windows PC:
if something looks wrong there, please open an issue.

**From the source:** install [Rust](https://rustup.rs) with the Visual Studio Build Tools it asks for, then `cargo build --release`. The two programs are
in `target\release`.

## The command line tool

`nocturnal-agents-ctl` shows and repairs everything without the window, also for scripts and for agents (`--json`):

```sh
nocturnal-agents-ctl status        # is everything normal?
nocturnal-agents-ctl doctor        # what is wrong, and the command that repairs it
nocturnal-agents-ctl restore       # undo everything the app changed
nocturnal-agents-ctl agents list
```

All commands: [Linux](docs/CLI.md), [Windows](docs/CLI-windows.md).

## If something went wrong

1. `nocturnal-agents-ctl restore` puts everything back. `restore --force` does it even if the app's notes are unreadable.
2. The window does not open or stays black: `NOCTURNAL_AGENTS_GRAPHICS=opengl nocturnal-agents` draws without Vulkan. (The app
   tries that by itself if Vulkan fails.)
3. `nocturnal-agents-ctl diagnostics bundle` collects what is needed for a report in one folder. Look through it before you
   share it.

## Licence

[MIT](LICENSE). Work of others in this app: [THIRD-PARTY.md](THIRD-PARTY.md). Names and marks of the agents belong to their owners;
this app is not made or supported by any of them.

This app was made using [Claude](https://claude.com), an AI model by Anthropic.

Want to help? See [CONTRIBUTING.md](CONTRIBUTING.md).
