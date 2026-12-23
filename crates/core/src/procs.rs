//! Process table straight from the kernel (NtQuerySystemInformation), not from Task Manager.
//! Every process the kernel lists is returned, including ones this user cannot open.

#[cfg(windows)]
use crate::util::Res;
use serde::Serialize;
use std::collections::HashMap;
use std::time::Duration;

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

/// Full x64 SYSTEM_PROCESS_INFORMATION. The public header version stops before the I/O counters,
/// so the whole record is declared here (layout checked by a test).
#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct SystemProcessInformation {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
    read_operation_count: i64,
    write_operation_count: i64,
    other_operation_count: i64,
    read_transfer_count: i64,
    write_transfer_count: i64,
    other_transfer_count: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    /// FILETIME of process start; (pid, created) identifies a process even if the PID is reused.
    pub created: u64,
    pub threads: u32,
    /// Open handles; on Linux 0, ask `handles` instead.
    pub handles: u32,
    /// Kernel + user CPU time, 100 ns units.
    pub cpu_time: u64,
    pub working_set: u64,
    pub private_working_set: u64,
    /// Private committed memory (what "memory" usually means for a process).
    pub private_bytes: u64,
    /// All file and device I/O, not only physical disk.
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
    pub io_other_bytes: u64,
    pub session: u32,
}

#[cfg(windows)]
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
#[cfg(windows)]
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023_u32 as i32;
#[cfg(windows)]
const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005_u32 as i32;

#[cfg(windows)]
fn too_small(st: i32) -> bool {
    matches!(st, STATUS_INFO_LENGTH_MISMATCH | STATUS_BUFFER_TOO_SMALL | STATUS_BUFFER_OVERFLOW)
}

/// Pointer `p` with `n` bytes lies fully inside `[base, base+len)` and is u16-aligned.
#[cfg(windows)]
fn utf16_in(base: usize, len: usize, p: usize, n: usize) -> bool {
    p >= base && p.is_multiple_of(2) && p.checked_add(n).is_some_and(|end| end <= base + len)
}

#[cfg(windows)]
pub fn snapshot() -> Res<Vec<Proc>> {
    use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation as CLASS};
    const MAX_WORDS: usize = 1 << 23; // 64 MiB
    let mut buf: Vec<u64> = vec![0; 1 << 17]; // 1 MiB, 8-byte aligned
    for _ in 0..8 {
        let mut needed = 0u32;
        let bytes = (buf.len() * 8) as u32;
        let st = unsafe { NtQuerySystemInformation(CLASS, buf.as_mut_ptr().cast(), bytes, &mut needed) };
        if too_small(st.0) {
            // Never shrink; grow at least 2x so a bogus `needed` cannot loop forever.
            let want = (needed as usize + 65_536).div_ceil(8).max(buf.len() * 2).min(MAX_WORDS);
            if want <= buf.len() {
                return Err("process table too large".into()); // already at the cap
            }
            buf.resize(want, 0);
            continue;
        }
        if st.is_err() {
            return Err(format!("NtQuerySystemInformation: 0x{:08x}", st.0));
        }
        return Ok(parse(&buf, (needed as usize).min(bytes as usize)));
    }
    Err("process table kept growing while being read".into())
}

#[cfg(windows)]
fn parse(buf: &[u64], len: usize) -> Vec<Proc> {
    let base = buf.as_ptr().cast::<u8>();
    let rec = std::mem::size_of::<SystemProcessInformation>();
    let mut out = Vec::new();
    let mut off = 0usize;
    while off.checked_add(rec).is_some_and(|end| end <= len) {
        let s: SystemProcessInformation = unsafe { std::ptr::read_unaligned(base.add(off).cast()) };
        let pid = s.unique_process_id as u32;
        let mut name = String::new();
        let (p, n) = (s.image_name.buffer as usize, s.image_name.length as usize);
        // The name must lie inside the returned buffer and be aligned; anything else is ignored.
        if n > 0 && utf16_in(base as usize, len, p, n) {
            let slice = unsafe { std::slice::from_raw_parts(s.image_name.buffer, n / 2) };
            name = String::from_utf16_lossy(slice);
        }
        if name.is_empty() {
            name = match pid {
                0 => "System Idle Process".into(),
                4 => "System".into(),
                _ => format!("<unnamed {pid}>"),
            };
        }
        let u = |v: i64| v.max(0) as u64;
        out.push(Proc {
            pid,
            ppid: s.inherited_from_unique_process_id as u32,
            name,
            created: u(s.create_time),
            threads: s.number_of_threads,
            handles: s.handle_count,
            cpu_time: u(s.kernel_time).saturating_add(u(s.user_time)),
            working_set: s.working_set_size as u64,
            private_working_set: u(s.working_set_private_size),
            private_bytes: s.pagefile_usage as u64,
            io_read_bytes: u(s.read_transfer_count),
            io_write_bytes: u(s.write_transfer_count),
            io_other_bytes: u(s.other_transfer_count),
            session: s.session_id,
        });
        if s.next_entry_offset == 0 {
            break;
        }
        off += s.next_entry_offset as usize;
    }
    out
}

/// Windows answers everything at once: `snapshot` leaves nothing out there.
#[cfg(windows)]
pub fn snapshot_full() -> Res<Vec<Proc>> {
    snapshot()
}

/// The private memory of a process from `snapshot`.
#[cfg(windows)]
pub fn private_bytes(p: &Proc) -> u64 {
    p.private_bytes
}

#[cfg(windows)]
pub fn handles(p: &Proc) -> u32 {
    p.handles
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Details {
    pub exe: Option<String>,
    pub cmdline: Option<String>,
    /// The process could not be opened (another user, protected, system): CPU/memory/I/O are
    /// still known from the kernel table, only path and command line are missing.
    pub limited_access: bool,
}

/// Path and (optionally) command line, read with the lowest access right Windows offers.
/// With `created`, details are only returned if the PID still belongs to that same process.
#[cfg(windows)]
pub fn details(pid: u32, want_cmdline: bool, created: Option<u64>) -> Details {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    if pid == 0 || pid == 4 {
        return Details { limited_access: true, ..Default::default() };
    }
    let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return Details { limited_access: true, exe: path_by_pid(pid), ..Default::default() };
    };
    if let Some(c) = created
        && crate::sys::handle_created(h).ok() != Some(c)
    {
        let _ = unsafe { CloseHandle(h) };
        return Details::default(); // the process exited and its PID was reused
    }
    let mut buf = [0u16; 1024];
    let mut size = buf.len() as u32;
    let exe = unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut size) }
        .ok()
        .map(|_| String::from_utf16_lossy(buf.get(..size as usize).unwrap_or(&buf)));
    let cmdline = if want_cmdline { command_line(h) } else { None };
    let _ = unsafe { CloseHandle(h) };
    Details { exe, cmdline, limited_access: false }
}

/// The program file of a process that cannot be opened: the kernel tells it to everyone.
#[cfg(windows)]
fn path_by_pid(pid: u32) -> Option<String> {
    use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS};
    #[repr(C)]
    struct Query {
        pid: usize,
        path: UnicodeString,
    }
    let mut buf = [0u16; 1024];
    let mut q = Query { pid: pid as usize, path: UnicodeString { length: 0, maximum_length: (buf.len() * 2) as u16, buffer: buf.as_mut_ptr() } };
    // 88 = SystemProcessIdInformation.
    let st = unsafe { NtQuerySystemInformation(SYSTEM_INFORMATION_CLASS(88), (&raw mut q).cast(), size_of::<Query>() as u32, std::ptr::null_mut()) };
    let path = String::from_utf16_lossy(buf.get(..usize::from(q.path.length) / 2).filter(|_| st.is_ok())?);
    drives().iter().find_map(|(device, drive)| Some(format!("{drive}{}", path.strip_prefix(device.as_str())?)))
}

/// "\Device\HarddiskVolume3" and the drive letter it has ("C:").
#[cfg(windows)]
fn drives() -> &'static [(String, String)] {
    use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
    static DRIVES: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
    DRIVES.get_or_init(|| {
        let device = |letter: char| {
            let mut buf = [0u16; 512];
            let n = unsafe { QueryDosDeviceW(&windows::core::HSTRING::from(format!("{letter}:")), Some(&mut buf)) };
            let name = String::from_utf16_lossy(buf.get(..n as usize)?.split(|c| *c == 0).next()?);
            // With the backslash, or Volume1 would also fit Volume10.
            (!name.is_empty()).then(|| (format!("{name}\\"), format!("{letter}:\\")))
        };
        ('A'..='Z').filter_map(device).collect()
    })
}

#[cfg(windows)]
fn command_line(h: windows::Win32::Foundation::HANDLE) -> Option<String> {
    use windows::Wdk::System::Threading::{NtQueryInformationProcess, PROCESSINFOCLASS};
    const PROCESS_COMMAND_LINE_INFORMATION: PROCESSINFOCLASS = PROCESSINFOCLASS(60);
    let header = std::mem::size_of::<UnicodeString>();
    let mut buf: Vec<u64> = vec![0; 512];
    for _ in 0..4 {
        let mut needed = 0u32;
        let bytes = (buf.len() * 8) as u32;
        let st = unsafe { NtQueryInformationProcess(h, PROCESS_COMMAND_LINE_INFORMATION, buf.as_mut_ptr().cast(), bytes, &mut needed) };
        if too_small(st.0) {
            if needed as usize > 1 << 20 {
                return None;
            }
            // Never shrink: the buffer always holds at least the UNICODE_STRING header.
            buf.resize(((needed as usize).max(header)).div_ceil(8).max(buf.len() * 2).min((1 << 20) / 8 + 1), 0);
            continue;
        }
        if st.is_err() {
            return None;
        }
        let written = if needed == 0 { bytes as usize } else { (needed as usize).min(bytes as usize) };
        if written < header {
            return None;
        }
        let base = buf.as_ptr() as usize;
        let us: UnicodeString = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
        let (p, n) = (us.buffer as usize, us.length as usize);
        if n == 0 || !utf16_in(base, written, p, n) {
            return None;
        }
        return Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(us.buffer, n / 2) }));
    }
    None
}

/// CPU % per (pid, created) between two snapshots, of all logical processors (100 = whole machine).
pub fn cpu_percent(before: &[Proc], after: &[Proc], elapsed: Duration) -> HashMap<(u32, u64), f64> {
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
    let wall = elapsed.as_nanos() as f64 / 100.0 * cpus;
    let prev: HashMap<(u32, u64), u64> = before.iter().map(|p| ((p.pid, p.created), p.cpu_time)).collect();
    after
        .iter()
        .filter(|p| p.pid != 0) // the idle process is not a consumer
        .map(|p| {
            let d = p.cpu_time.saturating_sub(*prev.get(&(p.pid, p.created)).unwrap_or(&p.cpu_time));
            ((p.pid, p.created), if wall > 0.0 { d as f64 / wall * 100.0 } else { 0.0 })
        })
        .collect()
}

/// Processes the kill button never ends, whoever asks.
#[cfg(windows)]
const CRITICAL: &[&str] = &[
    "system", "secure system", "registry", "memory compression", "smss", "csrss", "wininit", "winlogon", "services",
    "lsass", "lsaiso", "svchost", "dwm", "fontdrvhost", "msmpeng", "nissrv", "securityhealthservice",
    "explorer", "nocturnal-agents", "nocturnal-agents-ctl",
];

#[cfg(target_os = "linux")]
const CRITICAL: &[&str] = &["systemd", "init", "systemd-logind", "systemd-journald", "systemd-udevd", "dbus-daemon", "dbus-broker", "dbus-broker-launch", "systemd-userdbd", "elogind", "runit", "openrc-init", "s6-svscan", "polkitd", "Xorg", "Xwayland",
    // The desktop itself: without it every program with a window ends too. Names are cut to 15 letters by the kernel.
    "kwin_wayland", "kwin_wayland_wr", "kwin_wayland_wrapper", "kwin_x11", "plasmashell", "startplasma-wayland", "startplasma-way", "startplasma-x11", "ksmserver",
    "gnome-shell", "gnome-session-b", "gnome-session-binary", "gnome-session-s", "cinnamon", "cinnamon-sessio", "cinnamon-session", "mate-session", "marco", "xfce4-session", "xfwm4",
    "lxqt-session", "lxsession", "budgie-wm", "budgie-session", "cosmic-comp", "cosmic-session", "gala", "sway", "Hyprland", "niri", "river", "wayfire", "labwc", "i3", "openbox", "awesome", "bspwm", "dwm",
    // The sign-in screens.
    "sddm", "sddm-helper", "gdm", "gdm3", "gdm-session-wor", "gdm-session-worker", "gdm-wayland-ses", "gdm-x-session", "lightdm", "lxdm", "greetd", "ly",
    "nocturnal-agents", "nocturnal-agents-ctl"];

#[cfg(target_os = "linux")]
pub use crate::linux::procs::{snapshot, snapshot_full, private_bytes, handles, details, kill};

/// Why a process must not be killed, if it must not.
pub fn kill_refusal(pid: u32, name: &str) -> Option<String> {
    let max = if cfg!(windows) { 4 } else { 2 };
    if pid <= max {
        return Some(format!("system processes (PID 0-{max}) are never ended"));
    }
    if pid == std::process::id() {
        return Some("this is Nocturnal Agents itself".into());
    }
    let n = name.to_lowercase();
    let system = if cfg!(windows) { "Windows" } else { "system" };
    CRITICAL.contains(&crate::util::stem(&n)).then(|| format!("{name} is a critical {system} or Nocturnal Agents process; it is never ended"))
}

/// End one process after checking it is still the same process (PID + start time), not on the
/// refusal list, and owned by the same user as this app. Nothing else is touched.
#[cfg(windows)]
pub fn kill(pid: u32, created: u64, name: &str) -> Res<()> {
    use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, TerminateProcess};
    if let Some(why) = kill_refusal(pid, name) {
        return Err(why);
    }
    let h = match unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(h) => h,
        Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Err(format!("process {pid} has already exited")),
        Err(e) => return Err(format!("cannot end process {pid}: {e}")),
    };
    let r = (|| {
        if crate::sys::handle_created(h)? != created {
            return Err(format!("PID {pid} now belongs to a different process; nothing was ended"));
        }
        if !same_user(h)? {
            return Err(format!("process {pid} belongs to another user; it is never ended"));
        }
        unsafe { TerminateProcess(h, 1) }.map_err(|e| format!("TerminateProcess({pid}): {e}"))
    })();
    let _ = unsafe { CloseHandle(h) };
    r
}

/// The TOKEN_USER of a process; its SID lies in the same buffer.
#[cfg(windows)]
pub(crate) fn token_user(process: windows::Win32::Foundation::HANDLE) -> Res<Vec<u64>> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TokenUser};
    use windows::Win32::System::Threading::OpenProcessToken;
    let mut tok = HANDLE::default();
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut tok) }.map_err(|e| format!("cannot confirm the owner ({e})"))?;
    let mut buf = vec![0u64; 64];
    let mut len = 0u32;
    let r = unsafe { GetTokenInformation(tok, TokenUser, Some(buf.as_mut_ptr().cast()), (buf.len() * 8) as u32, &mut len) };
    let _ = unsafe { CloseHandle(tok) };
    r.map_err(|e| format!("cannot confirm the owner ({e})"))?;
    Ok(buf)
}

/// Does the process behind `h` run as the same user as this app?
#[cfg(windows)]
pub(crate) fn same_user(h: windows::Win32::Foundation::HANDLE) -> Res<bool> {
    use windows::Win32::Security::{EqualSid, TOKEN_USER};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let (a, b) = (token_user(h)?, token_user(unsafe { GetCurrentProcess() })?);
    let (ua, ub) = unsafe { (&*a.as_ptr().cast::<TOKEN_USER>(), &*b.as_ptr().cast::<TOKEN_USER>()) };
    Ok(unsafe { EqualSid(ua.User.Sid, ub.User.Sid) }.is_ok())
}

#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn the_kernel_names_the_file_of_any_process() {
        let me = std::env::current_exe().unwrap().to_string_lossy().to_lowercase();
        assert_eq!(path_by_pid(std::process::id()).unwrap().to_lowercase(), me);
        let lsass = snapshot().unwrap().into_iter().find(|p| p.name.eq_ignore_ascii_case("lsass.exe")).unwrap();
        assert!(details(lsass.pid, false, Some(lsass.created)).exe.unwrap().to_lowercase().ends_with(r"\system32\lsass.exe"));
    }

    #[test]
    fn record_layout_matches_x64_kernel() {
        assert_eq!(size_of::<SystemProcessInformation>(), 256);
        assert_eq!(offset_of!(SystemProcessInformation, image_name), 56);
        assert_eq!(offset_of!(SystemProcessInformation, unique_process_id), 80);
        assert_eq!(offset_of!(SystemProcessInformation, pagefile_usage), 184);
        assert_eq!(offset_of!(SystemProcessInformation, read_transfer_count), 232);
    }

    #[test]
    fn snapshot_sees_this_process_and_system() {
        let all = snapshot().unwrap();
        let me = all.iter().find(|p| p.pid == std::process::id()).unwrap();
        assert!(me.name.to_lowercase().contains("nocturnal_core"), "{}", me.name);
        assert!(private_bytes(me) > 0 && me.threads > 0);
        assert!(all.iter().any(|p| p.pid == 4), "System must be listed");
        assert!(all.len() > 20);
        let d = details(std::process::id(), true, Some(me.created));
        assert!(!d.limited_access && d.exe.is_some() && d.cmdline.is_some());
        assert!(details(4, true, None).limited_access);
        assert!(details(std::process::id(), true, Some(me.created + 1)).exe.is_none(), "wrong identity: no details");
    }
}

#[cfg(all(test, windows))]
#[allow(clippy::unwrap_used)]
mod kill_tests {
    use super::*;

    #[test]
    fn critical_and_own_processes_are_refused() {
        assert!(kill_refusal(4, "System").is_some());
        assert!(kill_refusal(0, "Idle").is_some());
        assert!(kill_refusal(std::process::id(), "x.exe").is_some());
        for n in ["lsass.exe", "CSRSS.EXE", "winlogon.exe", "MsMpEng.exe", "nocturnal-agents-ctl.exe"] {
            assert!(kill_refusal(5000, n).is_some(), "{n}");
        }
        assert!(kill_refusal(5000, "node.exe").is_none());
    }

    #[test]
    fn kills_only_the_same_process_of_the_same_user() {
        let mut child = std::process::Command::new("powershell").args(["-NoProfile", "-Command", "Start-Sleep 30"]).spawn().unwrap();
        let pid = child.id();
        let created = crate::watchdog::process_created(pid).unwrap();
        assert!(kill(pid, created + 1, "powershell.exe").unwrap_err().contains("different process"), "wrong start time: refused");
        kill(pid, created, "powershell.exe").unwrap();
        assert!(child.wait().is_ok());
        assert!(kill(pid, created, "powershell.exe").is_err(), "already gone");
    }
}

#[cfg(any(test, target_os = "linux"))]
pub(crate) struct Stat<'a> {
    pub comm: &'a str,
    pub state: &'a str,
    pub ppid: u32,
    pub session: u32,
    pub cpu: u64,
    pub threads: u32,
    pub start: u64,
    pub rss: u64,
    /// A thread of the kernel: no program, no memory of its own.
    pub kernel: bool,
}

#[cfg(any(test, target_os = "linux"))]
pub(crate) fn parse_stat(text: &str) -> Option<Stat<'_>> {
    let (_, rest) = text.split_once('(')?;
    let (comm, fields) = rest.rsplit_once(')')?;
    let f: Vec<_> = fields.split_whitespace().collect();
    Some(Stat {
        comm, state: f.first()?, ppid: f.get(1)?.parse().ok()?, session: f.get(3)?.parse().ok()?,
        cpu: f.get(11)?.parse::<u64>().ok()?.saturating_add(f.get(12)?.parse().ok()?),
        threads: f.get(17)?.parse().ok()?, start: f.get(19)?.parse().ok()?,
        rss: f.get(21)?.parse::<i64>().ok()?.max(0) as u64,
        kernel: f.get(6)?.parse::<u32>().ok()? & 0x0020_0000 != 0, // PF_KTHREAD
    })
}

#[cfg(any(test, target_os = "linux"))]
pub(crate) fn parse_value(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| line.strip_prefix(key)?.split_whitespace().next()?.parse().ok())
}

#[cfg(any(test, target_os = "linux"))]
pub(crate) fn parse_cmdline(bytes: &[u8]) -> String {
    if bytes.is_empty() { return String::new(); }
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    bytes.split(|b| *b == 0).map(|arg| {
        let arg = String::from_utf8_lossy(arg);
        if arg.is_empty() || arg.contains(|c: char| c.is_whitespace() || c == '"') {
            format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
        } else {
            arg.into_owned()
        }
    }).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod linux_parse_tests {
    use super::*;

    #[test]
    fn proc_stat_and_status() {
        let stat = parse_stat("42 (a ) b) S 2 42 42 0 -1 0 0 0 0 0 12 13 0 0 20 0 4 0 100 500 3").unwrap();
        assert_eq!((stat.comm, stat.state, stat.ppid, stat.session, stat.cpu, stat.threads, stat.start, stat.rss), ("a ) b", "S", 2, 42, 25, 4, 100, 3));
        assert!(!stat.kernel && parse_stat("9 (kworker/0:1) I 2 0 0 0 -1 69238880 0 0 0 0 0 12 0 0 20 0 1 0 100 0 0").unwrap().kernel);
        assert!(parse_stat("42 (odd) S").is_none());
        assert_eq!(parse_cmdline(b"prog\0a b\0\0"), "prog \"a b\" \"\"");
        assert_eq!(parse_value("VmRSS: 12 kB\nRssAnon: 7 kB", "RssAnon:"), Some(7));
    }
}
