//! Elevated network mode: bytes per process need a kernel-network ETW
//! session, which needs admin. The app starts `nocturnal-agents-ctl elevated-net` through UAC
//! only when the user switches the mode on. The helper:
//! - creates an **outbound-only** named pipe that only the user (and SYSTEM/Administrators) can
//!   open, rejecting remote clients, before anything else (a squatted name makes it stop);
//! - runs the real-time session `NocturnalAgentsNet` (stopping a stale one of that name first);
//! - writes one line of per-process byte totals per second, and **never reads** from the pipe;
//! - stops its session and exits when the app exits, the pipe closes, or after 8 hours.
//!
//! It writes no files. `doctor` reports a session left behind; `restore --force` stops it.

use crate::util::Res;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const SESSION: &str = "NocturnalAgentsNet";
pub const MAX_LIFETIME: Duration = Duration::from_secs(8 * 3600);
/// Microsoft-Windows-Kernel-Network.
#[cfg(windows)]
const PROVIDER: windows::core::GUID = windows::core::GUID::from_u128(0x7dd42a49_5329_4832_8dfd_43d979153a88);
/// IPv4 + IPv6 keywords.
#[cfg(windows)]
const KEYWORDS: u64 = 0x10 | 0x20;
#[cfg(windows)]
const ERROR_WMI_INSTANCE_NOT_FOUND: u32 = 4201;
#[cfg(windows)]
const ERROR_ACCESS_DENIED: u32 = 5;
#[cfg(windows)]
const ERROR_ALREADY_EXISTS: u32 = 183;

pub fn pipe_name(parent_pid: u32) -> String {
    format!(r"\\.\pipe\NocturnalAgentsNet-{parent_pid}")
}

/// A user SID in its string form, nothing else (it goes into a security descriptor).
pub fn valid_sid(s: &str) -> bool {
    s.len() < 200 && s.starts_with("S-1-") && s[4..].split('-').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// EVENT_TRACE_PROPERTIES followed by room for the session name, 8-byte aligned.
#[cfg(windows)]
fn props() -> Vec<u64> {
    use windows::Win32::System::Diagnostics::Etw::{EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, WNODE_FLAG_TRACED_GUID};
    let base = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
    let total = base + (SESSION.len() + 1) * 2 + 64;
    let mut buf = vec![0u64; total.div_ceil(8)];
    let p = buf.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>();
    unsafe {
        (*p).Wnode.BufferSize = total as u32;
        (*p).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        (*p).Wnode.ClientContext = 1; // QPC timestamps
        (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        (*p).BufferSize = 64; // KB
        (*p).FlushTimer = 1;
        (*p).LoggerNameOffset = base as u32;
    }
    buf
}

#[cfg(windows)]
fn control(code: windows::Win32::System::Diagnostics::Etw::EVENT_TRACE_CONTROL) -> u32 {
    use windows::Win32::System::Diagnostics::Etw::{CONTROLTRACE_HANDLE, ControlTraceW, EVENT_TRACE_PROPERTIES};
    use windows::core::HSTRING;
    let mut buf = props();
    unsafe { ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, &HSTRING::from(SESSION), buf.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>(), code) }.0
}

/// Is a session with our name running? Works without admin: "access denied" also means it exists.
#[cfg(windows)]
pub fn session_exists() -> bool {
    control(windows::Win32::System::Diagnostics::Etw::EVENT_TRACE_CONTROL_QUERY) != ERROR_WMI_INSTANCE_NOT_FOUND
}

/// Stop our session. `Ok(true)` stopped, `Ok(false)` there was none.
#[cfg(windows)]
pub fn stop_session() -> Res<bool> {
    match control(windows::Win32::System::Diagnostics::Etw::EVENT_TRACE_CONTROL_STOP) {
        0 => Ok(true),
        ERROR_WMI_INSTANCE_NOT_FOUND => Ok(false),
        ERROR_ACCESS_DENIED => Err(format!("stopping the {SESSION} trace needs admin: run `logman stop {SESSION} -ets` in an elevated terminal, or restart Windows")),
        e => Err(format!("ControlTrace stop: error {e}")),
    }
}

/// pid -> (bytes sent, bytes received) since the session started.
type Totals = BTreeMap<u32, (u64, u64)>;
#[cfg(windows)]
static TOTALS: Mutex<Totals> = Mutex::new(BTreeMap::new());

#[cfg(windows)]
unsafe extern "system" fn on_event(rec: *mut windows::Win32::System::Diagnostics::Etw::EVENT_RECORD) {
    let Some(r) = (unsafe { rec.as_ref() }) else { return };
    if r.EventHeader.ProviderId != PROVIDER || r.UserDataLength < 8 || r.UserData.is_null() {
        return;
    }
    // TCP/UDP over IPv4/IPv6: even ids send, odd ids receive; payload starts with PID, size.
    let send = match r.EventHeader.EventDescriptor.Id {
        10 | 26 | 42 | 58 => true,
        11 | 27 | 43 | 59 => false,
        _ => return,
    };
    let (pid, size) = unsafe { (std::ptr::read_unaligned(r.UserData.cast::<u32>()), std::ptr::read_unaligned(r.UserData.cast::<u8>().add(4).cast::<u32>())) };
    if let Ok(mut m) = TOTALS.lock() {
        let e = m.entry(pid).or_default();
        if send {
            e.0 = e.0.saturating_add(u64::from(size));
        } else {
            e.1 = e.1.saturating_add(u64::from(size));
        }
    }
}

/// Stops the session when dropped, whatever way the helper ends.
#[cfg(windows)]
struct Session;
#[cfg(windows)]
impl Drop for Session {
    fn drop(&mut self) {
        let _ = stop_session();
    }
}

#[cfg(windows)]
fn start_session() -> Res<Session> {
    use windows::Win32::System::Diagnostics::Etw::{CONTROLTRACE_HANDLE, EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_TRACE_PROPERTIES, EnableTraceEx2, StartTraceW};
    use windows::core::HSTRING;
    let _ = stop_session(); // a stale session of our name (earlier crash)
    let mut buf = props();
    let mut h = CONTROLTRACE_HANDLE::default();
    let rc = unsafe { StartTraceW(&mut h, &HSTRING::from(SESSION), buf.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>()) }.0;
    if rc == ERROR_ALREADY_EXISTS {
        return Err(format!("a {SESSION} trace is already running and could not be stopped"));
    }
    if rc != 0 {
        return Err(format!("StartTrace: error {rc}"));
    }
    let guard = Session;
    let rc = unsafe { EnableTraceEx2(h, &PROVIDER, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, 4, KEYWORDS, 0, 0, None) }.0;
    if rc != 0 {
        return Err(format!("EnableTraceEx2: error {rc}"));
    }
    Ok(guard)
}

/// Consume the session on its own thread (ProcessTrace blocks until the session stops).
#[cfg(windows)]
fn consume() -> Res<()> {
    use windows::Win32::System::Diagnostics::Etw::{EVENT_TRACE_LOGFILEW, OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, ProcessTrace};
    let mut name: Vec<u16> = SESSION.encode_utf16().chain([0]).collect();
    let mut lf = EVENT_TRACE_LOGFILEW { LoggerName: windows::core::PWSTR(name.as_mut_ptr()), ..Default::default() };
    lf.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    lf.Anonymous2.EventRecordCallback = Some(on_event);
    let h = unsafe { OpenTraceW(&mut lf) };
    if h.Value == u64::MAX {
        return Err("OpenTrace failed".into());
    }
    std::thread::spawn(move || {
        let _keep = name; // the name buffer must outlive the trace
        let _ = unsafe { ProcessTrace(&[h], None, None) };
    });
    Ok(())
}

/// The outbound-only pipe: SYSTEM and Administrators full, the user read-only. No remote clients.
#[cfg(windows)]
fn create_pipe(parent_pid: u32, user_sid: &str) -> Res<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_OUTBOUND};
    use windows::Win32::System::Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT};
    use windows::core::HSTRING;
    let sddl = format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;{user_sid})");
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), 1, &mut sd, None) }.map_err(|e| format!("security descriptor: {e}"))?;
    let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
    let h = unsafe {
        CreateNamedPipeW(&HSTRING::from(pipe_name(parent_pid)), PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, 65536, 0, 0, Some(&sa))
    };
    unsafe {
        let _ = LocalFree(Some(HLOCAL(sd.0)));
    }
    if h.is_invalid() {
        return Err("the pipe name is taken (another instance or a squatter); stopping".into());
    }
    Ok(h)
}

/// `nocturnal-agents-ctl elevated-net`. Returns when the app is gone, the pipe closed, or 8 h.
#[cfg(windows)]
pub fn run_helper(parent_pid: u32, parent_created: u64, user_sid: &str) -> Res<&'static str> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::WriteFile;
    use windows::Win32::System::Pipes::ConnectNamedPipe;
    if !valid_sid(user_sid) {
        return Err("invalid --user-sid".into());
    }
    if !crate::sensors::is_elevated() {
        return Err("elevated-net must run as administrator (the app starts it through UAC)".into());
    }
    if !crate::sys::real_process_alive(parent_pid, Some(parent_created)) {
        return Err("the app that asked for elevated mode is not running".into());
    }
    let pipe = create_pipe(parent_pid, user_sid)?;
    let session = start_session()?;
    consume()?;
    // Wait for the app to connect (it reads only); give up after 60 s.
    let raw = pipe.0 as usize;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let h = windows::Win32::Foundation::HANDLE(raw as *mut core::ffi::c_void);
        let r = unsafe { ConnectNamedPipe(h, None) };
        // ERROR_PIPE_CONNECTED (535): the client connected between create and connect.
        let _ = tx.send(r.is_ok() || r.as_ref().err().is_some_and(|e| e.code() == windows::Win32::Foundation::ERROR_PIPE_CONNECTED.to_hresult()));
    });
    let connected = rx.recv_timeout(Duration::from_secs(60)).unwrap_or(false);
    let why = if !connected {
        "the app did not connect"
    } else {
        let start = Instant::now();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if !crate::sys::real_process_alive(parent_pid, Some(parent_created)) {
                break "the app exited";
            }
            if start.elapsed() >= MAX_LIFETIME {
                break "8-hour limit reached";
            }
            let line = TOTALS.lock().map(|m| serde_json::to_string(&*m).unwrap_or_default()).unwrap_or_default() + "\n";
            if unsafe { WriteFile(pipe, Some(line.as_bytes()), None, None) }.is_err() {
                break "the app closed the pipe";
            }
        }
    };
    drop(session); // stops the trace
    let _ = unsafe { CloseHandle(pipe) };
    Ok(why)
}

/// The user's SID as a string (the helper allows exactly this user to read the pipe).
#[cfg(windows)]
pub fn own_user_sid() -> Res<String> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::TOKEN_USER;
    let buf = crate::procs::token_user(unsafe { windows::Win32::System::Threading::GetCurrentProcess() })?;
    let user = unsafe { &*buf.as_ptr().cast::<TOKEN_USER>() };
    let mut s = windows::core::PWSTR::null();
    unsafe { ConvertSidToStringSidW(user.User.Sid, &mut s) }.map_err(|e| format!("SID: {e}"))?;
    let out = unsafe { s.to_string() }.map_err(|e| e.to_string());
    unsafe {
        let _ = LocalFree(Some(HLOCAL(s.0.cast())));
    }
    out
}

/// Start the helper through UAC (`runas`). The user sees the Windows prompt and may say no.
#[cfg(windows)]
pub fn launch_helper(ctl: &std::path::Path, parent_pid: u32, parent_created: u64) -> Res<()> {
    use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::{HSTRING, w};
    let sid = own_user_sid()?;
    let params = HSTRING::from(format!("elevated-net --parent {parent_pid} --parent-created {parent_created} --user-sid {sid}"));
    let file = HSTRING::from(ctl.as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: windows::core::PCWSTR(file.as_ptr()),
        lpParameters: windows::core::PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| format!("elevation was not granted or failed: {e}"))
}

/// The app side: reads the helper's lines and turns totals into bytes per second per PID.
#[cfg(windows)]
pub fn read_pipe(parent_pid: u32, out: std::sync::Arc<Mutex<BTreeMap<u32, (f64, f64)>>>, alive: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::io::BufRead;
    use std::sync::atomic::Ordering;
    let deadline = Instant::now() + Duration::from_secs(90); // the user may take a while with UAC
    let file = loop {
        match std::fs::File::open(pipe_name(parent_pid)) {
            Ok(f) => break Some(f),
            Err(_) if Instant::now() < deadline && alive.load(Ordering::Relaxed) => std::thread::sleep(Duration::from_millis(500)),
            Err(_) => break None,
        }
    };
    let Some(file) = file else {
        alive.store(false, Ordering::Relaxed);
        return;
    };
    let mut prev: Option<(Instant, Totals)> = None;
    for line in std::io::BufReader::new(file).lines() {
        if !alive.load(Ordering::Relaxed) {
            break; // dropping the file closes the pipe: the helper stops
        }
        let Ok(line) = line else { break };
        let Ok(now): Result<Totals, _> = serde_json::from_str(&line) else { continue };
        update_rates(&mut prev, now, &out);
    }
    alive.store(false, Ordering::Relaxed);
}

fn update_rates(prev: &mut Option<(Instant, Totals)>, now: Totals, out: &Mutex<BTreeMap<u32, (f64, f64)>>) {
    let t = Instant::now();
    if let Some((t0, before)) = &*prev {
        let secs = t.saturating_duration_since(*t0).as_secs_f64().max(0.001);
        let rates = now
            .iter()
            .map(|(pid, (s, r))| {
                let (s0, r0) = before.get(pid).copied().unwrap_or((0, 0));
                (*pid, (s.saturating_sub(s0) as f64 / secs, r.saturating_sub(r0) as f64 / secs))
            })
            .collect();
        if let Ok(mut o) = out.lock() {
            *o = rates;
        }
    }
    *prev = Some((t, now));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_sids_reach_the_security_descriptor() {
        assert!(valid_sid("S-1-5-21-1004336348-1177238915-682003330-1001"));
        for bad in ["", "S-1-", "S-1-5-21)(A;;GA;;;WD", "S-1-5-x", "D:P(A;;GA;;;WD)", "S-1-5--1"] {
            assert!(!valid_sid(bad), "{bad}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn our_own_sid_is_valid() {
        let s = own_user_sid().unwrap_or_default();
        assert!(valid_sid(&s), "{s}");
    }
}

#[cfg(target_os = "linux")]
pub fn session_exists() -> bool { false }

#[cfg(target_os = "linux")]
pub fn stop_session() -> Res<bool> { Ok(false) }

#[cfg(target_os = "linux")]
pub fn launch_helper(_ctl: &std::path::Path, _parent_pid: u32, _parent_created: u64) -> Res<()> { Ok(()) }

#[cfg(target_os = "linux")]
pub fn run_helper(_parent_pid: u32, _parent_created: u64, _user_sid: &str) -> Res<&'static str> { Err("not needed on Linux".into()) }

#[cfg(any(test, target_os = "linux"))]
fn parse_ss(text: &str) -> Totals {
    let mut totals = Totals::new();
    for line in text.lines() {
        let value = |key: &str| line.split_whitespace().find_map(|s| s.strip_prefix(key)?.parse::<u64>().ok()).unwrap_or(0);
        let (sent, received) = (value("bytes_sent:"), value("bytes_received:"));
        let pids: std::collections::BTreeSet<u32> = line.match_indices("pid=").filter_map(|(i, _)| {
            let tail = &line[i + 4..];
            let end = tail.find(|c: char| !c.is_ascii_digit()).unwrap_or(tail.len());
            tail[..end].parse().ok()
        }).collect();
        for pid in pids {
            let e = totals.entry(pid).or_default();
            e.0 = e.0.saturating_add(sent);
            e.1 = e.1.saturating_add(received);
        }
    }
    totals
}

#[cfg(target_os = "linux")]
pub fn read_pipe(_parent_pid: u32, out: std::sync::Arc<Mutex<BTreeMap<u32, (f64, f64)>>>, alive: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::Ordering;
    let mut prev = None;
    while alive.load(Ordering::Relaxed) {
        let Ok(o) = std::process::Command::new("ss").env("LC_ALL", "C").arg("-tinpHO").output() else { break };
        if !o.status.success() { break; }
        update_rates(&mut prev, parse_ss(&String::from_utf8_lossy(&o.stdout)), &out);
        std::thread::sleep(Duration::from_secs(1));
    }
    alive.store(false, Ordering::Relaxed);
}

#[cfg(test)]
#[test]
fn ss_counts_each_socket_once_per_pid() {
    let t = parse_ss("ESTAB users:(\"x\",pid=12,fd=1),(\"x\",pid=12,fd=2),(\"x\",pid=13,fd=4) bytes_sent:100 bytes_received:50\nESTAB users:(\"x\",pid=12,fd=3) bytes_sent:30");
    assert_eq!(t.get(&12), Some(&(130, 50)));
    assert_eq!(t.get(&13), Some(&(100, 50)));
}