//! Which desktop this session runs, and what each one calls the things the app needs: what the lid does, when the PC
//! falls asleep by itself, how to lock it. Desktops without an entry here leave the lid to systemd-logind, where the
//! app's awake request (`keepawake::AwakeRequest`) is enough.

use super::{bus::{Bus, LOGIN, Object, OwnedObjectPath}, read, run};
use crate::util::Res;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    Kde6,
    Kde5,
    Gnome,
    Cinnamon,
    Mate,
    Xfce,
    Other,
}

fn parse(current: &str, kde: &str) -> Desktop {
    current.split(':').find_map(|name| match name.to_ascii_lowercase().as_str() {
        "kde" => Some(if kde == "5" { Desktop::Kde5 } else { Desktop::Kde6 }),
        "gnome" | "gnome-classic" | "ubuntu" | "unity" | "budgie" | "pantheon" => Some(Desktop::Gnome),
        "x-cinnamon" | "cinnamon" => Some(Desktop::Cinnamon),
        "mate" => Some(Desktop::Mate),
        "xfce" => Some(Desktop::Xfce),
        _ => None,
    }).unwrap_or(Desktop::Other)
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

pub fn now() -> Desktop {
    static NOW: OnceLock<Desktop> = OnceLock::new();
    *NOW.get_or_init(|| parse(&env("XDG_CURRENT_DESKTOP"), &env("KDE_SESSION_VERSION")))
}

/// As the desktop calls itself, for people to read.
pub fn name() -> String {
    Some(env("XDG_CURRENT_DESKTOP")).filter(|s| !s.is_empty()).unwrap_or_else(|| "unknown".into())
}

/// The program is on the PATH.
pub fn installed(program: &str) -> bool {
    find(program).is_some()
}

pub fn find(program: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(program)).find(|p| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

// ------------------------------------------------------------------ Lid and sleep

/// The desktop's own settings that must change so that closing the lid (`lid`) does nothing and it does not fall asleep
/// by itself (`sleep`), plugged in (`ac`) or not: key and value for `read_setting` and `write_setting`.
pub fn settings(desktop: Desktop, ac: bool, lid: bool, sleep: bool) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    let mut add = |wanted: bool, key: String, value| if wanted { out.push((key, value)) };
    match desktop {
        Desktop::Kde6 | Desktop::Kde5 => for group in if ac { &["AC"][..] } else { &["Battery", "LowBattery"] } {
            if desktop == Desktop::Kde6 {
                add(lid, format!("kde:{group}:LidAction"), "0");
                add(sleep, format!("kde:{group}:AutoSuspendAction"), "0");
            } else {
                add(lid, format!("kde5:{group}:lidAction"), "0"); // sleep: the awake request
            }
        },
        Desktop::Cinnamon => add(lid, format!("gsettings:org.cinnamon.settings-daemon.plugins.power:lid-close-{}-action", if ac { "ac" } else { "battery" }), "'nothing'"),
        Desktop::Mate => add(lid, format!("gsettings:org.mate.power-manager:button-lid-{}", if ac { "ac" } else { "battery" }), "'nothing'"),
        Desktop::Xfce => {
            let source = if ac { "ac" } else { "battery" };
            // 0 turns the screen off (up to 4.18 it does nothing at all): the PC stays awake with all of them.
            add(lid, format!("xfconf:lid-action-on-{source}"), "0");
            // Minutes. "Never" is 14 up to version 4.18 and 0 since: a week is far away in all of them.
            add(sleep, format!("xfconf:inactivity-on-{source}"), "10080");
        }
        // GNOME leaves the lid to systemd-logind and listens to the awake request.
        Desktop::Gnome | Desktop::Other => {}
    }
    out
}

/// The program behind a setting: without it nothing can be read or changed.
fn tool(key: &str) -> Option<&'static str> {
    Some(match key.split(':').next()? {
        "kde" => "kreadconfig6",
        "kde5" => "kreadconfig5",
        "gsettings" => "gsettings",
        "xfconf" => "xfconf-query",
        _ => return None,
    })
}

/// `settings` of this desktop that this PC can really change.
pub fn usable_settings(ac: bool, lid: bool, sleep: bool) -> Vec<(String, &'static str)> {
    settings(now(), ac, lid, sleep).into_iter().filter(|(key, _)| tool(key).is_some_and(installed) && known(key)).collect()
}

/// MATE without its power manager has the program that changes settings, but not these settings. One look is enough: a
/// desktop has all of them or none.
fn known(key: &str) -> bool {
    static KNOWN: OnceLock<bool> = OnceLock::new();
    !key.starts_with("gsettings:") || *KNOWN.get_or_init(|| read_setting(key).is_ok())
}

pub fn is_setting(key: &str) -> bool {
    tool(key).is_some()
}

fn kde_args(key: &str) -> Res<(&'static str, Vec<&str>)> {
    let mut parts = key.split(':');
    let (Some(kind), Some(group), Some(name)) = (parts.next(), parts.next(), parts.next()) else { return Err("invalid power setting".into()) };
    Ok(if kind == "kde" {
        ("6", vec!["--file", "powerdevilrc", "--group", group, "--group", "SuspendAndShutdown", "--key", name])
    } else {
        ("5", vec!["--file", "powermanagementprofilesrc", "--group", group, "--group", "HandleButtonEvents", "--key", name])
    })
}

/// "" = not set, the desktop's own default counts.
pub fn read_setting(key: &str) -> Res<String> {
    if key.starts_with("kde") {
        let (version, args) = kde_args(key)?;
        return run(&format!("kreadconfig{version}"), &args);
    }
    if let Some((schema, name)) = key.strip_prefix("gsettings:").and_then(|k| k.split_once(':')) {
        return run("gsettings", &["get", schema, name]);
    }
    let name = key.strip_prefix("xfconf:").ok_or("invalid power setting")?;
    // It fails for a setting nobody has changed yet.
    Ok(run("xfconf-query", &["-c", "xfce4-power-manager", "-p", &format!("/xfce4-power-manager/{name}")]).unwrap_or_default())
}

pub fn write_setting(key: &str, value: &str) -> Res<()> {
    if key.starts_with("kde") {
        let (version, mut args) = kde_args(key)?;
        args.push(if value.is_empty() { "--delete" } else { value });
        return run(&format!("kwriteconfig{version}"), &args).map(drop);
    }
    if let Some((schema, name)) = key.strip_prefix("gsettings:").and_then(|k| k.split_once(':')) {
        return run("gsettings", &["set", schema, name, value]).map(drop);
    }
    let name = format!("/xfce4-power-manager/{}", key.strip_prefix("xfconf:").ok_or("invalid power setting")?);
    let mut args = vec!["-c", "xfce4-power-manager", "-p", &name];
    args.extend(if value.is_empty() { vec!["-r"] } else { vec!["-n", "-t", "uint", "-s", value] });
    run("xfconf-query", &args).map(drop)
}

/// KDE reads its file again only when asked.
pub fn settings_changed(key: &str) {
    if key.starts_with("kde") {
        let powerdevil = Object { bus: Bus::Session, service: "org.kde.Solid.PowerManagement", path: "/org/kde/Solid/PowerManagement", interface: "org.kde.Solid.PowerManagement" };
        for method in ["reparseConfiguration", "refreshStatus"] {
            let _ = powerdevil.call::<()>(method, &());
        }
    }
}

/// Who decides what the lid does although the app asked for nothing to happen, if this desktop has no entry above.
/// The user has to choose "do nothing" there.
pub fn lid_decided_by() -> Option<String> {
    type Inhibitor = (String, String, String, String, u32, u32);
    if !crate::power_events::has_lid() { return None; }
    let own = settings(now(), true, true, false);
    if let Some((key, _)) = own.first() {
        if let Some(t) = tool(key).filter(|t| !installed(t)) { return Some(format!("{} (the program {t} is missing)", name())); }
        if known(key) { return None; }
        // Its power manager is not installed: whoever else is there decides.
    }
    if now() == Desktop::Gnome { return None; } // it only holds the lid while another monitor is connected
    LOGIN.call::<Vec<Inhibitor>>("ListInhibitors", &()).ok()?.into_iter()
        .find(|(what, who, _, mode, ..)| mode == "block" && who != "Nocturnal Agents" && what.split(':').any(|w| w == "handle-lid-switch")).map(|i| i.1)
}

/// This PC is a laptop with a lid the system knows of.
pub(crate) fn has_lid() -> bool {
    std::fs::read_dir("/proc/acpi/button/lid").is_ok_and(|mut d| d.next().is_some())
        || read("/proc/bus/input/devices").is_some_and(|s| s.contains("Lid Switch"))
}

// ------------------------------------------------------------------ Lock

/// The desktops' own lock screens, all asked in the same way. KDE and many others have the first one.
const LOCK_SCREENS: [(&str, &str); 5] = [
    ("org.freedesktop.ScreenSaver", "/ScreenSaver"),
    ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
    ("org.cinnamon.ScreenSaver", "/org/cinnamon/ScreenSaver"),
    ("org.mate.ScreenSaver", "/org/mate/ScreenSaver"),
    ("org.xfce.ScreenSaver", "/org/xfce/ScreenSaver"),
];

/// This login session. `/session/auto` would be simpler, but not every version of logind has it.
fn session() -> Res<OwnedObjectPath> {
    LOGIN.call("GetSessionByPID", &(std::process::id(),)).or_else(|e| match std::env::var("XDG_SESSION_ID") {
        Ok(id) => LOGIN.call("GetSession", &(id,)),
        Err(_) => LOGIN.get_at::<(String, OwnedObjectPath)>(&format!("/org/freedesktop/login1/user/_{}", unsafe { libc::getuid() }), "org.freedesktop.login1.User", "Display").map(|d| d.1).map_err(|_| e),
    })
}

pub fn set_brightness(device: &str, value: u32) -> Res<()> {
    LOGIN.call_at(session()?.as_str(), "org.freedesktop.login1.Session", "SetBrightness", &("backlight", device, value))
}

pub fn locked() -> bool {
    LOCK_SCREENS.iter().any(|&(service, path)| {
        let screen = Object { bus: Bus::Session, service, path, interface: service };
        screen.exists() && screen.call("GetActive", &()).unwrap_or(false)
    }) || session().is_ok_and(|s| LOGIN.get_at(s.as_str(), "org.freedesktop.login1.Session", "LockedHint").unwrap_or(false))
        || running(|name| LOCKERS.iter().any(|(command, stays)| *stays && command[0] == name))
}

/// Programs that lock the screen, in the order they are tried; true = it runs for as long as the screen is locked.
const LOCKERS: [(&[&str], bool); 14] = [
    (&["cinnamon-screensaver-command", "--lock"], false),
    (&["mate-screensaver-command", "--lock"], false),
    (&["xfce4-screensaver-command", "--lock"], false),
    (&["light-locker-command", "--lock"], false),
    (&["lxqt-leave", "--lockscreen"], false),
    (&["swaylock", "-f"], true),
    (&["hyprlock"], true),
    (&["gtklock", "-d"], true),
    (&["waylock", "-fork-on-lock"], true),
    (&["i3lock"], true),
    (&["xsecurelock"], true),
    (&["slock"], true),
    (&["xflock4"], false),
    (&["xdg-screensaver", "lock"], false),
];

fn running(program: impl Fn(&str) -> bool) -> bool {
    std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok())
        .any(|pid| super::read_proc(pid, "comm").is_some_and(|name| program(&name)))
}

/// Lock the PC. The login service passes it on to the desktop, but it cannot say whether anyone listened: so look, and
/// then try the lock programs that are installed. "Locked" must never be a guess.
pub fn lock() -> Res<()> {
    let is_locked = |tries: u32| (0..tries).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(150));
        locked()
    });
    let asked = session().and_then(|s| LOGIN.call_at::<()>(s.as_str(), "org.freedesktop.login1.Session", "Lock", &()));
    if asked.is_ok() && is_locked(10) { return Ok(()); }
    for (command, stays) in LOCKERS.iter().filter(|(c, _)| installed(c[0])) {
        let mut program = std::process::Command::new(command[0]);
        program.args(&command[1..]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        let Ok(mut child) = program.spawn() else { continue };
        std::thread::spawn(move || { let _ = child.wait(); });
        if is_locked(10) { return Ok(()); }
        // Nothing says so, but a lock program is on the screen.
        if *stays && running(|name| name == command[0]) { return Ok(()); }
    }
    Err(asked.err().unwrap_or_else(|| "no lock screen answered. Install one for your desktop, for example swaylock or i3lock".into()))
}

// ------------------------------------------------------------------ Remote logins

/// The ports an SSH server listens on, from its settings: they are only readable, not asked, so no rights are needed.
pub fn ssh_ports() -> &'static [u16] {
    static PORTS: OnceLock<Vec<u16>> = OnceLock::new();
    PORTS.get_or_init(|| {
        let extra = std::fs::read_dir("/etc/ssh/sshd_config.d").into_iter().flatten().flatten().map(|e| e.path());
        let mut ports: Vec<u16> = std::iter::once(Path::new("/etc/ssh/sshd_config").to_path_buf()).chain(extra).filter_map(read).flat_map(|s| parse_ports(&s)).collect();
        ports.push(22);
        ports.sort_unstable();
        ports.dedup();
        ports
    })
}

fn parse_ports(config: &str) -> Vec<u16> {
    config.lines().filter_map(|l| {
        let (key, value) = l.trim().split_once(char::is_whitespace)?;
        key.eq_ignore_ascii_case("port").then(|| value.trim().parse().ok())?
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktops_are_known_by_their_name() {
        let d = |s: &str| parse(s, "");
        assert_eq!([d("KDE"), d("ubuntu:GNOME"), d("X-Cinnamon"), d("MATE"), d("XFCE"), d("sway"), d("")], [Desktop::Kde6, Desktop::Gnome, Desktop::Cinnamon, Desktop::Mate, Desktop::Xfce, Desktop::Other, Desktop::Other]);
        assert_eq!([parse("KDE", "5"), parse("KDE", "6")], [Desktop::Kde5, Desktop::Kde6]);
        assert_eq!([d("Budgie:GNOME"), d("Hyprland"), d("COSMIC"), d("LXQt")], [Desktop::Gnome, Desktop::Other, Desktop::Other, Desktop::Other]);
    }

    #[test]
    fn each_desktop_gets_its_own_settings() {
        let keys = |d, ac, lid, sleep| settings(d, ac, lid, sleep).into_iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>();
        assert_eq!(keys(Desktop::Kde6, true, true, true), ["kde:AC:LidAction=0", "kde:AC:AutoSuspendAction=0"]);
        assert_eq!(keys(Desktop::Kde6, false, false, true), ["kde:Battery:AutoSuspendAction=0", "kde:LowBattery:AutoSuspendAction=0"]);
        assert_eq!(keys(Desktop::Kde5, true, true, true), ["kde5:AC:lidAction=0"]);
        assert_eq!(keys(Desktop::Cinnamon, false, true, true), ["gsettings:org.cinnamon.settings-daemon.plugins.power:lid-close-battery-action='nothing'"]);
        assert_eq!(keys(Desktop::Mate, true, true, false), ["gsettings:org.mate.power-manager:button-lid-ac='nothing'"]);
        assert_eq!(keys(Desktop::Xfce, true, true, true), ["xfconf:lid-action-on-ac=0", "xfconf:inactivity-on-ac=10080"]);
        for d in [Desktop::Gnome, Desktop::Other] { assert!(keys(d, true, true, true).is_empty()); }
        for d in [Desktop::Kde6, Desktop::Kde5, Desktop::Cinnamon, Desktop::Mate, Desktop::Xfce] {
            assert!(settings(d, true, true, true).iter().chain(&settings(d, false, true, true)).all(|(k, _)| is_setting(k)), "{d:?}: every setting has a program");
        }
        assert!(!is_setting("profile") && !is_setting("file:/sys/x") && !is_setting("backlight:x"));
    }

    #[test]
    fn ssh_servers_can_listen_elsewhere() {
        assert_eq!(parse_ports("# Port 99\nPort 2222\n  port\t2200\nPermitRootLogin no\nPort x\nListenAddress 0.0.0.0"), [2222, 2200]);
    }

    #[test]
    fn programs_are_found_on_the_path() {
        assert!(installed("sh") && !installed("no-such-program-anywhere"));
    }
}
