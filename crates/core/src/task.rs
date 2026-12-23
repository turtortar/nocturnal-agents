//! What the user can do to a process from the Resources page, as in Task Manager, and how the
//! processes are grouped there. Every action checks again that the PID is still the same process of
//! the same user. How careful it is depends on `care`.

use crate::changes::{PRIORITY_BELOW_NORMAL, PRIORITY_IDLE};
use crate::procs::{self, Proc};
use crate::store::{Qos, Store};
use crate::sys::{RealSystem, System};
use crate::util::{Res, atomic_write, stem};
use std::collections::{HashMap, HashSet};
use std::path::Path;
#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows::Win32::System::Threading::{OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_DUP_HANDLE, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Care {
    Normal,
    /// Part of Windows: allowed after a strong warning that says this.
    Strong(&'static str),
    /// Never ended, paused, slowed down or dumped.
    Never(&'static str),
}

/// Ending one of these stops or restarts the PC at once, or takes away its protection. `lsass`
/// also holds passwords, so it is never dumped either.
#[cfg(windows)]
const NEVER: &[&str] = &[
    "system", "system idle process", "secure system", "registry", "memory compression", "smss", "csrss", "wininit", "winlogon",
    "services", "lsass", "lsaiso", "msmpeng", "mpdefendercoreservice", "nissrv", "securityhealthservice",
];

#[cfg(windows)]
const STRONG: &[(&str, &str)] = &[
    ("explorer", "This is the desktop itself: the taskbar, the Start menu and all folder windows close. \"Restart\" is usually what you want."),
    ("svchost", "It runs Windows services. Sound, network or other parts of Windows can stop working until you restart the PC."),
    ("dwm", "It draws everything on the screen. The screen goes black for a moment, and programs can close."),
    ("sihost", "The taskbar and the Start menu depend on it."),
    ("fontdrvhost", "Windows needs it to show text."),
    ("ctfmon", "Typing can stop working in some programs."),
    ("audiodg", "Sound stops until Windows starts it again."),
    ("spoolsv", "Printing stops until you restart the PC."),
];

#[cfg(target_os = "linux")]
const NEVER: &[&str] = &["systemd", "init", "kthreadd", "systemd-logind", "systemd-journald", "systemd-udevd", "dbus-daemon", "dbus-broker", "dbus-broker-launch", "polkitd"];

#[cfg(target_os = "linux")]
const STRONG: &[(&str, &str)] = &[
    ("plasmashell", "This is the desktop itself: the panel and the desktop background disappear. \"Restart\" is usually what you want."),
    ("kwin_wayland", "It draws everything on the screen. All programs close with it."),
    ("kwin_wayland_wrapper", "It draws everything on the screen. All programs close with it."),
    ("startplasma-wayland", "Your whole session ends."),
    ("ksmserver", "Your whole session ends."),
    ("sddm", "Your whole session ends."),
    ("xwayland", "Older programs, and this app itself, close with it."),
    ("pipewire", "Sound stops for a moment."),
    ("pipewire-pulse", "Sound stops for a moment."),
    ("wireplumber", "Sound stops for a moment."),
    ("networkmanager", "The network connection drops."),
];

const FIRST_PID: u32 = if cfg!(windows) { 4 } else { 2 };

fn system_never(pid: u32, name: &str) -> bool {
    pid <= FIRST_PID || NEVER.contains(&name) || cfg!(target_os = "linux") && name.starts_with('[') && name.ends_with(']')
}

pub fn care(pid: u32, name: &str, exe: Option<&str>) -> Care {
    let n = stem(name).to_lowercase();
    if system_never(pid, &n) {
        return Care::Never(if cfg!(windows) { "Windows cannot run without it: the PC would crash, restart or lose its protection" } else { "Linux cannot run without it: the PC would crash or restart, or your session would end" });
    }
    if pid == std::process::id() || n == "nocturnal-agents" || n == "nocturnal-agents-ctl" {
        return Care::Never("this is Nocturnal Agents itself. Use Exit in its icon next to the clock");
    }
    if let Some((_, why)) = STRONG.iter().find(|s| s.0 == n) {
        return Care::Strong(why);
    }
    if exe.is_some_and(is_system_path) {
        return Care::Strong(if cfg!(windows) { "It is part of Windows. Something in Windows may stop working until you restart the PC." } else { "It is part of Linux or the desktop. Something may stop working until you restart the PC." });
    }
    Care::Normal
}

#[cfg(windows)]
fn is_system_path(exe: &str) -> bool {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()).to_lowercase();
    exe.to_lowercase().strip_prefix(&root).is_some_and(|r| r.starts_with('\\'))
}

#[cfg(target_os = "linux")]
fn is_system_path(exe: &str) -> bool {
    ["/usr/lib/systemd/", "/usr/lib/polkit-1/", "/usr/lib/kf6/", "/usr/lib/libexec/", "/usr/libexec/", "/usr/lib/plasma", "/usr/bin/kwin", "/usr/bin/plasma",
        "/usr/bin/gnome-shell", "/usr/bin/gnome-session", "/usr/lib/gnome-", "/usr/lib/gsd-", "/usr/lib/gvfs", "/usr/bin/cinnamon", "/usr/bin/csd-", "/usr/bin/mate-", "/usr/bin/marco", "/usr/bin/xfce4-", "/usr/bin/xfwm4", "/usr/bin/xfdesktop", "/usr/bin/xfsettingsd",
        "/usr/bin/lxqt-", "/usr/bin/sway", "/usr/bin/Hyprland", "/usr/bin/Xwayland", "/usr/bin/cosmic-", "/usr/lib/xorg/", "/usr/lib/Xorg"].iter().any(|p| exe.starts_with(p))
}

/// One process, as the list showed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub pid: u32,
    pub created: u64,
    pub name: String,
}

#[cfg(windows)]
struct Open(HANDLE);

#[cfg(windows)]
impl Drop for Open {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Opens the process if it is still the same one, belongs to this user, and may be touched at all.
#[cfg(windows)]
fn open(t: &Target, rights: PROCESS_ACCESS_RIGHTS) -> Res<Open> {
    let exe = procs::details(t.pid, false, Some(t.created)).exe;
    if let Care::Never(why) = care(t.pid, &t.name, exe.as_deref()) {
        return Err(format!("{}: {why}", t.name));
    }
    let h = unsafe { OpenProcess(rights | PROCESS_QUERY_LIMITED_INFORMATION, false, t.pid) }
        .map(Open)
        .map_err(|_| format!("Windows does not let this app touch {} ({}): it has ended, or it belongs to Windows or an administrator", t.name, t.pid))?;
    if crate::sys::handle_created(h.0)? != t.created {
        return Err(format!("{} ({}) has already ended", t.name, t.pid));
    }
    if !procs::same_user(h.0)? {
        return Err(format!("{} ({}) belongs to another user", t.name, t.pid));
    }
    Ok(h)
}

#[cfg(target_os = "linux")]
fn check(t: &Target) -> Res<()> {
    let exe = procs::details(t.pid, false, Some(t.created)).exe;
    if let Care::Never(why) = care(t.pid, &t.name, exe.as_deref()) {
        return Err(format!("{}: {why}", t.name));
    }
    if crate::linux::procs::created(t.pid) != Some(t.created) {
        return Err(format!("{} ({}) has already ended", t.name, t.pid));
    }
    if !crate::linux::procs::same_user(t.pid) {
        return Err(format!("{} ({}) belongs to another user", t.name, t.pid));
    }
    Ok(())
}

#[cfg(windows)]
pub fn end(t: &Target) -> Res<()> {
    use windows::Win32::System::Threading::{PROCESS_TERMINATE, TerminateProcess};
    let h = open(t, PROCESS_TERMINATE)?;
    unsafe { TerminateProcess(h.0, 1) }.map_err(|e| format!("{} was not ended: {e}", t.name))
}

#[cfg(target_os = "linux")]
pub fn end(t: &Target) -> Res<()> {
    check(t)?;
    crate::linux::procs::signal(t.pid, t.created, libc::SIGKILL)
}

/// The process and everything it started, itself first. A child must be younger than its parent,
/// otherwise the parent's number was used before by another program.
pub fn tree(all: &[Proc], root: &Target) -> Vec<Target> {
    let mut out = vec![root.clone()];
    let mut i = 0;
    while let Some(up) = out.get(i).cloned() {
        for p in all.iter().filter(|p| p.ppid == up.pid && p.created >= up.created && p.pid != up.pid) {
            if !out.iter().any(|t| t.pid == p.pid) {
                out.push(Target { pid: p.pid, created: p.created, name: p.name.clone() });
            }
        }
        i += 1;
    }
    out
}

/// Windows' own levels; "realtime" is left out, it can freeze the PC.
pub const PRIORITIES: [(&str, u32); 5] = [("High", 0x80), ("Above normal", 0x8000), ("Normal", 0x20), ("Below normal", PRIORITY_BELOW_NORMAL), ("Low", PRIORITY_IDLE)];

pub fn qos_of(t: &Target) -> Option<Qos> {
    RealSystem.process_qos(t.pid, t.created).ok().flatten()
}

/// As in Task Manager: the lowest priority and Windows' power saving for this process.
pub fn is_efficient(q: &Qos) -> bool {
    q.throttle_state & 1 == 1
}

// ------------------------------------------------------------------ pause

/// Every thread of the process, once down or once up.
#[cfg(windows)]
fn threads(t: &Target, pause: bool) -> Res<()> {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next};
    use windows::Win32::System::Threading::{OpenThread, ResumeThread, SuspendThread, THREAD_SUSPEND_RESUME};
    let _same = open(t, PROCESS_QUERY_LIMITED_INFORMATION)?; // held: the PID cannot be reused meanwhile
    let mut e = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
    let mut done = 0;
    unsafe {
        let snap = Open(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).map_err(|e| e.to_string())?);
        let mut more = Thread32First(snap.0, &mut e).is_ok();
        while more {
            if e.th32OwnerProcessID == t.pid
                && let Ok(h) = OpenThread(THREAD_SUSPEND_RESUME, false, e.th32ThreadID).map(Open)
                && (if pause { SuspendThread(h.0) } else { ResumeThread(h.0) }) != u32::MAX
            {
                done += 1;
            }
            more = Thread32Next(snap.0, &mut e).is_ok();
        }
    }
    if done > 0 { Ok(()) } else { Err(format!("Windows did not let this app {} {}", if pause { "pause" } else { "resume" }, t.name)) }
}

#[cfg(target_os = "linux")]
fn threads(t: &Target, pause: bool) -> Res<()> {
    check(t)?;
    crate::linux::procs::signal(t.pid, t.created, if pause { libc::SIGSTOP } else { libc::SIGCONT })
}

fn paused_file(store: &Store) -> std::path::PathBuf {
    store.path("state", "paused.json")
}

/// Paused by the user through this app and not resumed yet.
pub fn paused(store: &Store) -> Vec<(u32, u64, String)> {
    std::fs::read(paused_file(store)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn write_paused(store: &Store, list: &[(u32, u64, String)]) -> Res<()> {
    let bytes = serde_json::to_vec(list).map_err(|e| e.to_string())?;
    atomic_write(&store.dir("state")?.join("paused.json"), &bytes)
}

/// Written down before it happens, so a crash cannot leave a program frozen without a trace.
pub fn pause(store: &Store, t: &Target) -> Res<()> {
    let mut list = paused(store);
    if list.iter().any(|p| (p.0, p.1) == (t.pid, t.created)) {
        return Ok(());
    }
    list.push((t.pid, t.created, t.name.clone()));
    write_paused(store, &list)?;
    threads(t, true).inspect_err(|_| {
        list.pop();
        let _ = write_paused(store, &list);
    })
}

pub fn resume(store: &Store, t: &Target) -> Res<()> {
    let mut list = paused(store);
    let Some(i) = list.iter().position(|p| (p.0, p.1) == (t.pid, t.created)) else { return Err(format!("{} was not paused by this app", t.name)) };
    if crate::sys::real_process_alive(t.pid, Some(t.created)) {
        threads(t, false)?;
    }
    list.remove(i);
    write_paused(store, &list)
}

/// Everything goes on again: at exit, at the next start, and by the watchdog after a crash. Returns
/// how many were resumed. The sound from before the dark comes back too.
pub fn resume_all(store: &Store) -> usize {
    crate::sound::undo(store);
    let all = paused(store);
    all.into_iter().filter(|(pid, created, name)| resume(store, &Target { pid: *pid, created: *created, name: name.clone() }).is_ok()).count()
}

// ------------------------------------------------------------------ memory dump

/// Writes the whole memory of the process to `to`, as Task Manager does. It can hold passwords.
#[cfg(windows)]
pub fn dump(t: &Target, to: &Path) -> Res<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::System::Diagnostics::Debug::{MINIDUMP_TYPE, MiniDumpWithFullMemory, MiniDumpWithHandleData, MiniDumpWithThreadInfo, MiniDumpWithUnloadedModules, MiniDumpWriteDump};
    let h = open(t, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_DUP_HANDLE)?;
    let f = std::fs::File::create_new(to).map_err(|e| format!("cannot write {}: {e}", to.display()))?;
    let kind = MINIDUMP_TYPE(MiniDumpWithFullMemory.0 | MiniDumpWithHandleData.0 | MiniDumpWithThreadInfo.0 | MiniDumpWithUnloadedModules.0);
    unsafe { MiniDumpWriteDump(h.0, t.pid, HANDLE(f.as_raw_handle()), kind, None, None, None) }.map_err(|e| {
        drop(f);
        let _ = std::fs::remove_file(to);
        format!("no memory dump of {}: {e}", t.name)
    })
}

#[cfg(target_os = "linux")]
pub fn dump(t: &Target, to: &Path) -> Res<()> {
    check(t)?;
    if !Path::new("/usr/bin/gcore").is_file() {
        return Err("gdb is not installed".into());
    }
    let to = std::path::absolute(to).map_err(|e| e.to_string())?;
    match to.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(format!("cannot write {}: the file already exists or cannot be checked", to.display())),
    }
    let to = to.to_str().ok_or("the dump path is not valid text")?;
    let pid = t.pid.to_string();
    let uid = unsafe { libc::getuid() }.to_string();
    // ponytail: the process may end while the password window is open.
    crate::sensors::run_with_timeout("pkexec", &["sh", "-c", r#"umask 077; gcore -o "$1" "$2" && mv "$1.$2" "$1" && chown "$3" "$1""#, "sh", to, &pid, &uid], std::time::Duration::from_secs(600)).map(|_| ())
}

// ------------------------------------------------------------------ groups

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Section {
    Agents,
    Apps,
    Background,
    /// Windows does not say which file it runs, or the file does not say what it is.
    Unknown,
    Windows,
}

impl Section {
    /// With a name and what it means, in the order of the page.
    pub const ALL: [(Section, &'static str, &'static str); 5] = [
        (Section::Agents, "Agents", "your AI sessions and the apps they run in"),
        (Section::Apps, "Apps", "programs with a window"),
        (Section::Background, "Background", "programs without a window"),
        (Section::Unknown, "Unknown", "nothing says what these are. Right-click one to search for it online"),
        (Section::Windows, if cfg!(windows) { "Windows" } else { "System" }, if cfg!(windows) { "parts of Windows itself" } else { "parts of Linux and the desktop itself" }),
    ];
}

/// What grouping needs to know about a process.
pub struct Member<'a> {
    pub proc: &'a Proc,
    pub exe: Option<&'a str>,
    /// Belongs to an agent (Claude Code, Antigravity, Colab) or its app.
    pub agent: bool,
    /// An agent session itself: it gets its own line, not one inside the app or terminal it runs in.
    pub session: bool,
    /// Has a window the user can see.
    pub window: bool,
    /// Its file does not name the product.
    pub nameless: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub section: Section,
    /// Stays the same from one sample to the next.
    pub key: String,
    /// The process the group is named after, first; then the others.
    pub pids: Vec<u32>,
}

/// These start programs for the user or for Windows; what they start stands on its own.
#[cfg(windows)]
const LAUNCHERS: &[&str] = &["explorer", "services", "svchost", "wininit", "winlogon", "userinit", "sihost", "smss", "csrss", "taskhostw", "system", "runtimebroker"];
#[cfg(target_os = "linux")]
const LAUNCHERS: &[&str] = &["systemd", "init", "plasmashell", "krunner", "kded6", "dbus-daemon", "dbus-broker", "dbus-broker-launch", "kwin_wayland", "ksmserver", "kthreadd", "sddm-helper", "startplasma-wayland", "startplasma-x11",
    "gnome-shell", "gnome-session-binary", "gnome-session-service", "gdm-session-worker", "cinnamon", "cinnamon-session", "mate-session", "mate-panel", "xfce4-session", "xfce4-panel", "xfdesktop",
    "lxqt-session", "lxqt-panel", "budgie-panel", "cosmic-session", "cosmic-comp", "cosmic-panel", "sway", "hyprland", "niri", "river", "labwc", "wayfire", "i3", "openbox", "lightdm", "ly", "greetd"];

/// Each program with everything it started. An agent stands on its own, not under the terminal it
/// runs in. Programs of the same name become one line, agents do not.
pub fn group(members: &[Member]) -> Vec<Group> {
    let by_pid: HashMap<u32, &Member> = members.iter().map(|m| (m.proc.pid, m)).collect();
    let up = |m: &Member| -> Option<u32> {
        if m.session {
            return None;
        }
        let p = by_pid.get(&m.proc.ppid)?;
        let older = p.proc.created <= m.proc.created && p.proc.pid != m.proc.pid;
        // A start script (systemd > bash > brave) is no home for the program it starts; a shell in a terminal is.
        #[cfg(target_os = "linux")]
        if matches!(p.proc.name.as_str(), "bash" | "sh") && by_pid.get(&p.proc.ppid).is_none_or(|g| LAUNCHERS.contains(&g.proc.name.as_str())) {
            return None;
        }
        (older && p.agent == m.agent && p.proc.pid > FIRST_PID && !LAUNCHERS.contains(&stem(&p.proc.name).to_lowercase().as_str())).then_some(p.proc.pid)
    };
    let mut groups: Vec<(u32, Vec<u32>)> = Vec::new();
    let mut place: HashMap<u32, usize> = HashMap::new();
    for m in members {
        let mut root = m;
        let mut seen = HashSet::from([m.proc.pid]);
        while let Some(p) = up(root).filter(|p| seen.insert(*p)).and_then(|p| by_pid.get(&p)) {
            root = p;
        }
        let root = root.proc.pid;
        let i = *place.entry(root).or_insert_with(|| {
            groups.push((root, vec![root]));
            groups.len() - 1
        });
        if m.proc.pid != root {
            groups[i].1.push(m.proc.pid);
        }
    }
    let mut out: Vec<Group> = Vec::new();
    for (root, pids) in groups {
        let Some(r) = by_pid.get(&root) else { continue };
        let any = |f: fn(&Member) -> bool| pids.iter().filter_map(|p| by_pid.get(p)).any(|m| f(m));
        let section = if r.agent {
            Section::Agents
        } else if any(|m| m.window) {
            Section::Apps
        } else if r.exe.is_some_and(is_system_path) || r.exe.is_none() && system_never(r.proc.pid, &stem(&r.proc.name).to_lowercase()) {
            Section::Windows
        } else if r.exe.is_none() || r.nameless {
            Section::Unknown
        } else {
            Section::Background
        };
        let name = r.proc.name.to_lowercase();
        let key = if section == Section::Agents { format!("{root}-{}", r.proc.created) } else { format!("{section:?}-{name}") };
        match out.iter_mut().find(|g| g.key == key) {
            Some(g) => g.pids.extend(pids),
            None => out.push(Group { section, key, pids }),
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::store::temp_store;

    fn p(pid: u32, ppid: u32, name: &str, created: u64) -> Proc {
        let mut x = procs::snapshot().unwrap().remove(0);
        (x.pid, x.ppid, x.name, x.created, x.session) = (pid, ppid, name.into(), created, 1);
        x
    }

    #[test]
    #[cfg(windows)]
    fn what_windows_needs_is_never_touched_and_the_rest_of_windows_warns() {
        for n in ["csrss.exe", "LSASS.EXE", "MsMpEng.exe", "nocturnal-agents-ctl.exe"] {
            assert!(matches!(care(900, n, None), Care::Never(_)), "{n}");
            let t = Target { pid: 900, created: 1, name: n.into() };
            assert!(end(&t).is_err() && dump(&t, Path::new("x")).is_err());
        }
        assert!(matches!(care(std::process::id(), "x.exe", None), Care::Never(_)));
        assert!(matches!(care(900, "explorer.exe", None), Care::Strong(_)));
        assert!(matches!(care(900, "anything.exe", Some(r"c:\WINDOWS\System32\anything.exe")), Care::Strong(_)));
        assert_eq!(care(900, "notepad++.exe", Some(r"C:\WindowsApps\notepad++.exe")), Care::Normal);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_process_warnings() {
        for n in ["systemd", "systemd-logind", "dbus-broker", "[kworker/0:1]", "nocturnal-agents-ctl"] {
            assert!(matches!(care(900, n, None), Care::Never(_)), "{n}");
        }
        assert!(matches!(care(2, "x", None), Care::Never(_)));
        assert!(matches!(care(900, "kwin_wayland", None), Care::Strong(_)));
        assert!(matches!(care(900, "anything", Some("/usr/lib/systemd/anything")), Care::Strong(_)));
        assert_eq!(care(900, "kate", Some("/usr/bin/kate")), Care::Normal);
    }

    #[test]
    fn a_tree_leaves_out_processes_older_than_their_parent() {
        let all = [p(10, 1, "a", 100), p(11, 10, "b", 110), p(12, 11, "c", 120), p(13, 10, "old", 50), p(14, 2, "other", 130)];
        let pids: Vec<u32> = tree(&all, &Target { pid: 10, created: 100, name: "a".into() }).into_iter().map(|t| t.pid).collect();
        assert_eq!(pids, [10, 11, 12]);
    }

    #[test]
    #[cfg(windows)]
    fn programs_stand_with_what_they_started_and_agents_on_their_own() {
        let list = [
            p(50, 4, "explorer.exe", 10),
            p(60, 50, "chrome.exe", 20),
            p(61, 60, "chrome.exe", 21),
            p(70, 50, "WindowsTerminal.exe", 30),
            p(71, 70, "powershell.exe", 31),
            p(72, 71, "claude.exe", 32),
            p(73, 72, "node.exe", 33),
            p(80, 9, "svchost.exe", 5),
            p(81, 9, "svchost.exe", 6),
            p(90, 50, "updater.exe", 40),
            p(95, 50, "x7.exe", 41),
            p(96, 9, "hidden.exe", 42),
            p(97, 9, "lsass.exe", 43),
            p(100, 50, "Claude.exe", 50),
            p(101, 100, "claude.exe", 51),
            p(102, 101, "cargo.exe", 52),
        ];
        let members: Vec<Member> = list
            .iter()
            .map(|proc| Member {
                proc,
                exe: (proc.pid != 96 && proc.pid != 97).then_some(if ["svchost.exe", "explorer.exe"].contains(&proc.name.as_str()) { r"C:\Windows\x.exe" } else { r"C:\Apps\x.exe" }),
                agent: [72, 73, 100, 101, 102].contains(&proc.pid),
                session: proc.pid == 72 || proc.pid == 101,
                window: proc.pid == 61 || proc.pid == 70,
                nameless: proc.pid == 95,
            })
            .collect();
        let g = group(&members);
        let find = |pid: u32| g.iter().find(|g| g.pids[0] == pid).map(|g| (g.section, g.pids.clone()));
        assert_eq!(find(60), Some((Section::Apps, vec![60, 61])));
        assert_eq!(find(70), Some((Section::Apps, vec![70, 71])));
        assert_eq!(find(72), Some((Section::Agents, vec![72, 73])));
        assert_eq!((find(100), find(101)), (Some((Section::Agents, vec![100])), Some((Section::Agents, vec![101, 102]))), "a session is not hidden in its app");
        assert_eq!(find(80), Some((Section::Windows, vec![80, 81])), "same name: one line");
        assert_eq!(find(90), Some((Section::Background, vec![90])));
        assert_eq!((find(95), find(96)), (Some((Section::Unknown, vec![95])), Some((Section::Unknown, vec![96]))), "nothing says what they are");
        assert_eq!(find(97), Some((Section::Windows, vec![97])), "known by its name, though its file is secret");
        assert_eq!(g.iter().map(|g| g.pids.len()).sum::<usize>(), list.len(), "nothing is hidden");
    }

    /// With real processes of our own: paused stands still, is written down, and goes on.
    #[test]
    fn pause_resume_and_end_work_on_a_real_process() {
        let store = temp_store("pause");
        #[cfg(windows)]
        let mut child = std::process::Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        #[cfg(target_os = "linux")]
        let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let find = || procs::snapshot().unwrap().into_iter().find(|p| p.pid == child.id()).unwrap();
        let t = Target { pid: child.id(), created: find().created, name: find().name };
        pause(&store, &t).unwrap();
        assert_eq!(paused(&store).len(), 1);
        assert!(resume(&store, &Target { created: 1, ..t.clone() }).is_err(), "another process with this number");
        assert_eq!(resume_all(&store), 1);
        assert!(paused(&store).is_empty() && resume(&store, &t).is_err());
        assert!(qos_of(&t).is_some(), "its priority can be read");
        #[cfg(windows)]
        {
            let file = store.dir("state").unwrap().join("x.dmp");
            dump(&t, &file).unwrap();
            assert!(std::fs::metadata(&file).unwrap().len() > 10_000);
        }
        assert!(end(&Target { created: 1, ..t.clone() }).is_err());
        end(&t).unwrap();
        #[cfg(windows)]
        assert_eq!(child.wait().unwrap().code(), Some(1));
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
        }
        let _ = std::fs::remove_dir_all(&store.root);
    }
}
