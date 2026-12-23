use super::{read, read_proc};
use crate::procs::{Details, Proc, kill_refusal, parse_stat, parse_value};
use crate::util::{Res, atomic_write};
use std::fs;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::OnceLock;

fn boot_time() -> Option<u64> {
    static BOOT: OnceLock<Option<u64>> = OnceLock::new();
    *BOOT.get_or_init(|| {
        let live = parse_value(&read("/proc/stat")?, "btime ")?;
        let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).filter(|p| p.is_absolute()) else { return Some(live) };
        let Some(id) = read("/proc/sys/kernel/random/boot_id") else { return Some(live) };
        let path = dir.join("nocturnal-agents.btime");
        let Ok(_lock) = crate::store::lock_file(&path.with_extension("btime.lock"), std::time::Duration::from_secs(5)) else { return Some(live) };
        let value = format!("{live} {id}");
        if let Ok(mut f) = fs::File::create_new(&path)
            && f.write_all(value.as_bytes()).and_then(|_| f.sync_all()).is_ok()
        {
            return Some(live);
        }
        if let Some(text) = read(&path)
            && let Some((time, boot)) = text.split_once(' ')
            && boot == id
            && let Ok(n) = time.parse()
        {
            return Some(n);
        }
        let _ = atomic_write(&path, value.as_bytes());
        Some(live)
    })
}

fn ticks(ticks: u64) -> u64 {
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    (u128::from(ticks) * 10_000_000 / u128::from(hz)).min(u128::from(u64::MAX)) as u64
}

fn filetime(start: u64) -> Option<u64> {
    boot_time()?.checked_mul(10_000_000)?.checked_add(ticks(start))?.checked_add(116_444_736_000_000_000)
}

pub(crate) fn created(pid: u32) -> Option<u64> {
    filetime(parse_stat(&read_proc(pid, "stat")?)?.start)
}

fn exe(pid: u32) -> std::io::Result<String> {
    fs::read_link(format!("/proc/{pid}/exe")).map(|p| {
        let s = p.to_string_lossy();
        s.strip_suffix(" (deleted)").unwrap_or(&s).to_owned()
    })
}

fn args(pid: u32) -> Option<Vec<u8>> {
    fs::read(format!("/proc/{pid}/cmdline")).ok()
}

/// Every process, without what costs more than all the rest together: its memory (`private_bytes`), what it has read and
/// written, and its open files. Those are 0 here.
pub fn snapshot() -> Res<Vec<Proc>> {
    scan(false)
}

/// With memory and input/output, for the resource page.
pub fn snapshot_full() -> Res<Vec<Proc>> {
    scan(true)
}

fn scan(full: bool) -> Res<Vec<Proc>> {
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
    let mut out = Vec::new();
    for entry in fs::read_dir("/proc").map_err(|e| format!("read /proc: {e}"))?.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Some(text) = read_proc(pid, "stat") else { continue };
        let Some(s) = parse_stat(&text) else { continue };
        let Some(created) = filetime(s.start) else { continue };
        let name = match exe(pid) {
            _ if s.kernel => format!("[{}]", s.comm),
            Ok(path) => std::path::Path::new(&path).file_name().and_then(|n| n.to_str())
                .filter(|n| !n.starts_with(|c: char| c.is_ascii_digit())).unwrap_or(s.comm).to_owned(),
            Err(_) => s.comm.to_owned(),
        };
        let mut p = Proc { pid, ppid: s.ppid, name: crate::util::stem(&name).to_owned(), created, threads: s.threads, cpu_time: ticks(s.cpu),
            working_set: s.rss.saturating_mul(page_size), session: s.session, ..Proc::default() };
        if full && !s.kernel {
            (p.private_working_set, p.private_bytes) = memory(pid);
            let io = read_proc(pid, "io").unwrap_or_default();
            p.io_read_bytes = parse_value(&io, "rchar:").unwrap_or(0);
            p.io_write_bytes = parse_value(&io, "wchar:").unwrap_or(0);
        }
        out.push(p);
    }
    Ok(out)
}

/// The memory only this process uses: what is in RAM, and that with what was moved to swap.
fn memory(pid: u32) -> (u64, u64) {
    let status = read_proc(pid, "status").unwrap_or_default();
    let kib = |key| parse_value(&status, key).unwrap_or(0).saturating_mul(1024);
    let ram = kib("RssAnon:");
    (ram, ram.saturating_add(kib("VmSwap:")))
}

/// `Proc::private_bytes`, also for a process from the short `snapshot`.
pub fn private_bytes(p: &Proc) -> u64 {
    if p.private_bytes > 0 { p.private_bytes } else { memory(p.pid).1 }
}

/// How many files, sockets and the like a process has open (0 = unknown: another user's).
pub fn handles(p: &Proc) -> u32 {
    fs::read_dir(format!("/proc/{}/fd", p.pid)).map(|rd| rd.flatten().count() as u32).unwrap_or(0)
}

pub fn details(pid: u32, want_cmdline: bool, identity: Option<u64>) -> Details {
    if identity.is_some_and(|c| created(pid) != Some(c)) { return Details::default(); }
    let exe = exe(pid);
    let limited_access = exe.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
        || (exe.is_err() && read_proc(pid, "stat").as_deref().and_then(parse_stat).is_some_and(|s| s.kernel));
    let cmdline = if want_cmdline { args(pid).map(|a| crate::procs::parse_cmdline(&a)) } else { None };
    if identity.is_some_and(|c| created(pid) != Some(c)) { return Details::default(); }
    Details { exe: exe.ok(), cmdline, limited_access }
}

pub(crate) fn same_user(pid: u32) -> bool {
    read_proc(pid, "status").and_then(|s| s.lines().find_map(|l| l.strip_prefix("Uid:")?.split_whitespace().nth(1)?.parse::<u32>().ok()))
        == Some(unsafe { libc::geteuid() })
}

pub(crate) fn signal(pid: u32, identity: u64, sig: i32) -> Res<()> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) };
    if fd < 0 {
        let e = std::io::Error::last_os_error();
        return Err(if e.raw_os_error() == Some(libc::ESRCH) { format!("process {pid} has already exited") } else { format!("cannot end process {pid}: {e}") });
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    if created(pid) != Some(identity) {
        return Err(format!("PID {pid} now belongs to a different process; nothing was ended"));
    }
    if !same_user(pid) { return Err(format!("process {pid} belongs to another user; it is never ended")); }
    if unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), sig, std::ptr::null::<libc::siginfo_t>(), 0u32) } < 0 {
        return Err(format!("cannot signal process {pid}: {}", std::io::Error::last_os_error()));
    }
    Ok(())
}

pub fn kill(pid: u32, created: u64, name: &str) -> Res<()> {
    if let Some(why) = kill_refusal(pid, name) { return Err(why); }
    signal(pid, created, libc::SIGKILL)
}
