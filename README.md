<p align="center"><img src="packaging/icons/256.png" width="128" alt=""></p>
<h1 align="center">Nocturnal Agents</h1>
<p align="center">Keeps your laptop awake, also with the lid closed, for as long as your AI coding agents work.<br>
When they are done, your own sleep settings count again.</p>
<p align="center">
<b><a href="#download">Download</a></b> ·
<b><a href="#-linux">🐧 Linux</a></b> ·
<b><a href="#-windows">🪟 Windows</a></b> ·
<a href="#first-steps">First steps</a> ·
<a href="#if-something-goes-wrong">Help</a> ·
<a href="#the-command-line-tool">Command line</a>
</p>

> [!NOTE]
> **Experimental:** this is an early version, and not everything has been checked yet. On Windows it has been tried on only one PC so far,
> with Windows 11. For Linux, see [how well each desktop is tested](#which-linux-desktops). There is no version for macOS.

![The Home page. It says "Keeping the PC awake" because a Claude Code session is working. Below: the switch Off, Auto, Always On, the running agents, processor temperature, battery and screen.](docs/pictures/home.png)

## What it does

- **Keeps the PC awake.** *Auto* does it only while an agent, a Colab job, an SSH or a Remote Desktop session works, and for two
  minutes after that. *Always On* does it all the time, *Off* never.
- **Shows your agents.** What each one is doing now, for how long, its last messages and steps. You can pause or end one.
- **Shows your servers.** Google Colab sessions with their code and output, SSH and Remote Desktop connections, and the devices of
  your Tailscale network.
- **Shows what uses the PC.** Processor, memory, graphics card, disk and network of every program, and which agent started it.
- **Keeps it cooler with the lid closed.** Slows the processor step by step as it gets warmer, and puts the PC to sleep if it stays
  too hot. You can change or turn off both.
- **Turns the screen off** without stopping anything, and can mute the PC while it is dark.
- **Undoes everything.** Each change is written down before it is made. If the app crashes, a small helper puts everything back;
  after a power cut the next login does.
- **Stays private.** No account, no telemetry, no network code. The app reads the agents' own files on your PC, and nothing leaves
  it. (One setting, off at first, lets Google's own `colab` tool ask Google whether your sessions still run.)

**Agents it knows well** (what they do now, messages, working or resting): Claude Code, Codex, OpenCode and Antigravity.<br>
**Agents it sees running:** Gemini CLI, Copilot CLI, Cursor Agent, Aider, Qwen Code, Amp, Goose and others.

| Agents and Servers | Resources and Settings |
| --- | --- |
| ![The Agents page: a list of working and resting agents, and the conversation and steps of the chosen one](docs/pictures/agents.png) | ![The Resources page: meters for processor, memory, graphics card and disk, and a list of programs sorted by agent](docs/pictures/resources.png) |
| ![The Servers page: Colab sessions and Tailscale devices, and the code and output of the chosen session](docs/pictures/servers.png) | ![The Settings page: switches for the app and for keep-awake](docs/pictures/settings.png) |

The pictures show invented agents, servers and hardware.

## Download

Take the file for your system from the [Releases](../../releases) page. Linux and Windows have a release each.

| Your system | File | How to install it |
| --- | --- | --- |
| 🐧 Debian, Ubuntu, Mint | `nocturnal-agents_…_amd64.deb` | [Linux](#-linux) |
| 🐧 Every other Linux | `nocturnal-agents-…-linux-x86_64.tar.gz` | [Linux](#-linux) |
| 🪟 Windows 10 and 11 | `nocturnal-agents-…-windows-x86_64.zip` | [Windows](#-windows) |

All need a 64-bit Intel or AMD processor (x86_64). `SHA256SUMS` beside the files is for checking a download.

The app never looks for updates by itself, so check the [Releases](../../releases) page now and then.

---

## 🐧 Linux

### Install on Linux

You need glibc 2.35 or newer: Ubuntu 22.04, Debian 12 or Fedora 36 (or a later version of them), Arch or openSUSE Tumbleweed.

**Debian, Ubuntu, Mint:** open a terminal in the folder with the `.deb`, then

```sh
sudo apt install ./nocturnal-agents_*_amd64.deb
```

**Every other distribution:** open a terminal in the folder with the `.tar.gz`, then

```sh
tar xf nocturnal-agents-*-linux-x86_64.tar.gz
cd nocturnal-agents-*-linux-x86_64
./install.sh                  # for you, into ~/.local; no root needed
```

(`sudo ./install.sh --system` installs it for everyone, into `/usr/local`.)

Now start **Nocturnal Agents** from your menu and go on with the [first steps](#first-steps).

<details>
<summary><b>Optional: let the app limit the processor</b></summary>

On Linux only root may limit the processor. Until you allow it for your account, the app uses the power-saver profile instead. To
allow it:

```sh
sudo sh /usr/share/nocturnal-agents/allow-cpu-limits.sh             # from the .deb
sudo sh ~/.local/share/doc/nocturnal-agents/allow-cpu-limits.sh     # from the .tar.gz
```

The same with `--undo` at the end takes it back.
</details>

<details>
<summary><b>Build it from the source</b></summary>

Install [Rust](https://rustup.rs) and a C compiler, then

```sh
cargo build --release
packaging/package.sh      # makes the .tar.gz and the .deb in dist/
```
</details>

### Which Linux desktops

| Desktop | Awake with the lid closed | Screen off | How well tested |
| --- | --- | --- | --- |
| KDE Plasma 6 | yes, the app changes the lid setting for that time | the desktop's own switch | an earlier version was used daily |
| KDE Plasma 5 | yes, in the same way | the desktop's own switch | only the settings ¹ |
| Cinnamon, MATE, XFCE | yes, in the same way | X11's switch | only the settings ¹ |
| GNOME, Ubuntu, Budgie | yes, through systemd | the desktop's own switch | not yet |
| Sway, Hyprland, i3 and others | yes, through systemd | X11's switch, or a black window with low brightness | not yet |

¹ Tested: the app changes this desktop's settings and puts them back. Not tested yet: a real laptop with this desktop.

The app runs on X11 and on Wayland, with Vulkan or with OpenGL. Without systemd it should work with elogind, but
that is not tested yet. `nocturnal-agents-ctl help linux` says how each part works.

### Update or remove it on Linux

**Update:** choose *Exit* in the tray menu, then install the new version like the first time. Your settings stay.

**Remove:** turn off *Start when I sign in to Linux* in the settings if it is on, choose *Exit*, then

```sh
sudo apt remove nocturnal-agents    # if you installed the .deb
./install.sh --remove               # if you used the .tar.gz, in the unpacked folder
```

Your settings and logs stay in `~/.config/nocturnal-agents` and `~/.local/share/nocturnal-agents` until you delete them.

### Problems on Linux

**The window does not open or stays black.** Start the app in a terminal with `NOCTURNAL_AGENTS_GRAPHICS=opengl nocturnal-agents`.
It then draws with OpenGL instead of Vulkan. (The app tries that by itself if Vulkan fails.)

**There is no tray icon on GNOME.** GNOME needs the extension *AppIndicator* for that. Without it, closing the window ends the app.

---

## 🪟 Windows

### Install on Windows

1. Unpack the `.zip` into a folder where the app can stay, not a temporary one. Keep both programs together.
2. Start `nocturnal-agents.exe`.
3. Windows may say that it protected your PC, because the program is not signed. If you downloaded it from the Releases page here,
   choose *More info*, then *Run anyway*.

Go on with the [first steps](#first-steps).

<details>
<summary><b>Build it from the source</b></summary>

Install [Rust](https://rustup.rs) with the Visual Studio Build Tools it asks for, then run `cargo build --release`. The two programs are
in `target\release`.
</details>

### Update or remove it on Windows

**Update:** choose *Exit* in the menu of the icon next to the clock, then replace the files in the folder with the new ones. Your
settings stay.

**Remove:** turn off *Start when I sign in to Windows* in the settings if it is on, choose *Exit*, then delete the folder. Your settings
and logs stay in `%LOCALAPPDATA%\Nocturnal Agents` until you delete that too.

### The command line on Windows

Open a terminal in the app's folder and write `.\nocturnal-agents-ctl.exe` where this page says `nocturnal-agents-ctl`.

---

## First steps

The same on Linux and Windows:

1. On *Home*, choose **Auto**. After the installation it is *Off*, and the laptop still sleeps when you close the lid.
2. On a laptop a note about cooling appears. *OK* keeps the processor limits for the closed lid.
3. Start your agent as always, in a terminal or in its own app. It appears on *Home* by itself.
4. When *Home* says **Keeping the PC awake**, you can close the lid and walk away.

Closing the window does not end the app: it stays in the system tray, on Windows next to the clock. Right-click its icon and choose
*Exit* to end it. That puts all your settings back.

> [!WARNING]
> A laptop that works with the lid closed gets warm. Do not put it into a bag while the app keeps it awake.

## If something goes wrong

**The laptop still sleeps with the lid closed.** Look at *Home*: is it on *Auto* or *Always On*? *Auto* needs an agent that is working,
not one that waits for you; *Count waiting agents* in the settings changes that. The app has to be running.

**My power or lid settings are not as before.** `nocturnal-agents-ctl restore` puts everything back. `restore --force` does it even if
the app's own record of its changes is damaged.

**Only on Linux:** the window stays black, or GNOME shows no tray icon? See [Problems on Linux](#problems-on-linux).

**Something else?** Please [open an issue](../../issues) with your system and the output of `nocturnal-agents-ctl self-test` and
`nocturnal-agents-ctl status`. `nocturnal-agents-ctl diagnostics bundle` collects more in one folder. Look through it before you share
it.

## The command line tool

`nocturnal-agents-ctl` shows and repairs everything without the window, also for scripts and for agents (`--json`):

```sh
nocturnal-agents-ctl status        # is everything normal?
nocturnal-agents-ctl doctor        # what is wrong, and the command that repairs it
nocturnal-agents-ctl restore       # undo everything the app changed
nocturnal-agents-ctl agents list
```

On Windows it is [written a little differently](#the-command-line-on-windows).

On the Linux desktops that are kept awake *through systemd* (see [the table](#which-linux-desktops)),
`nocturnal-agents-ctl power keep-awake on` needs the running app.

All commands: [Linux](docs/CLI.md), [Windows](docs/CLI-windows.md).

## Help and licence

You can help by [telling us](../../issues) how the app works on your PC, also when everything is fine. Reports from
[desktops that are not well tested yet](#which-linux-desktops) help most. [CONTRIBUTING.md](CONTRIBUTING.md) says how to build, test and
change the app.

[MIT licence](LICENSE). Work of others in this app: [THIRD-PARTY.md](THIRD-PARTY.md). Names and marks of the agents belong to their
owners; this app is not made or supported by any of them.

This app was made using [Claude](https://claude.com), an AI model by Anthropic.
