//! Everything restore needs from Windows, behind one trait so the crash tests can run against an
//! in-memory fake instead of the real power plans and registry.

use crate::store::Qos;
use crate::util::{Guid, Res};

pub trait System {
    fn active_scheme(&self) -> Res<Guid>;
    /// All power plans with their friendly names.
    fn schemes(&self) -> Res<Vec<(Guid, String)>>;
    fn duplicate_scheme(&self, source: Guid) -> Res<Guid>;
    fn set_scheme_name(&self, scheme: Guid, name: &str) -> Res<()>;
    fn read_setting(&self, scheme: Guid, subgroup: Guid, setting: Guid, ac: bool) -> Res<u32>;
    fn write_setting(&self, scheme: Guid, subgroup: Guid, setting: Guid, ac: bool, value: u32) -> Res<()>;
    fn set_active_scheme(&self, scheme: Guid) -> Res<()>;
    fn delete_scheme(&self, scheme: Guid) -> Res<()>;
    /// HKCU string value; `None` when absent.
    fn reg_get(&self, key: &str, name: &str) -> Res<Option<String>>;
    fn reg_set(&self, key: &str, name: &str, value: &str) -> Res<()>;
    /// Succeeds when the value is already absent.
    fn reg_delete(&self, key: &str, name: &str) -> Res<()>;
    /// Is the Nocturnal Agents app (GUI) running? (single-instance mutex)
    fn app_running(&self) -> bool;
    /// Is this process still running? With `created`, it must also be the same process (a reused
    /// PID belongs to a different process with a different start time).
    fn process_alive(&self, pid: u32, created: Option<u64>) -> bool;
    /// Priority and efficiency mode of the process `pid` started at `created`. `None` = that
    /// process is gone (or the PID now belongs to another one). Access denied is an error.
    fn process_qos(&self, pid: u32, created: u64) -> Res<Option<Qos>>;
    fn set_process_qos(&self, pid: u32, created: u64, q: Qos) -> Res<()>;
    /// The elevated-mode ETW session `NocturnalAgentsNet` exists.
    fn net_trace_exists(&self) -> bool;
    /// Stop it; `Ok(false)` = there was none. Needs admin if an elevated helper started it.
    fn stop_net_trace(&self) -> Res<bool>;
}

pub const APP_MUTEX: &str = r"Local\NocturnalAgents_SingleInstance";
/// Name reported for a plan whose friendly name cannot be read (never equal to ours).
pub const UNREADABLE_NAME: &str = "<unreadable name>";

/// The real machine: powrprof.dll, the HKCU registry, kernel objects.
pub struct RealSystem;

#[cfg(windows)]
fn win(e: windows::Win32::Foundation::WIN32_ERROR, what: &str) -> Res<()> {
    if e.0 == 0 { Ok(()) } else { Err(format!("{what} failed: Windows error {}", e.0)) }
}

#[cfg(windows)]
const ERROR_FILE_NOT_FOUND: u32 = 2;
#[cfg(windows)]
const ERROR_MORE_DATA: u32 = 234;
#[cfg(windows)]
const ERROR_NO_MORE_ITEMS: u32 = 259;

#[cfg(windows)]
impl System for RealSystem {
    fn active_scheme(&self) -> Res<Guid> {
        use windows::Win32::Foundation::{HLOCAL, LocalFree};
        use windows::Win32::System::Power::PowerGetActiveScheme;
        let mut p: *mut windows::core::GUID = std::ptr::null_mut();
        win(unsafe { PowerGetActiveScheme(None, &mut p) }, "PowerGetActiveScheme")?;
        if p.is_null() {
            return Err("PowerGetActiveScheme returned nothing".into());
        }
        let g = Guid::from_win(unsafe { &*p });
        unsafe { LocalFree(Some(HLOCAL(p.cast()))) };
        Ok(g)
    }

    fn schemes(&self) -> Res<Vec<(Guid, String)>> {
        use windows::Win32::System::Power::{ACCESS_SCHEME, PowerEnumerate};
        let mut out = Vec::new();
        for index in 0..1000u32 {
            let mut g = windows::core::GUID::zeroed();
            let mut size = std::mem::size_of::<windows::core::GUID>() as u32;
            let r = unsafe { PowerEnumerate(None, None, None, ACCESS_SCHEME, index, Some((&mut g as *mut windows::core::GUID).cast()), &mut size) };
            if r.0 == ERROR_NO_MORE_ITEMS {
                return Ok(out);
            }
            win(r, "PowerEnumerate")?;
            let guid = Guid::from_win(&g);
            // One unreadable or vanished plan must never block restore: it gets a marker name
            // (never equal to ours, so it is neither swept nor treated as a copy).
            out.push((guid, read_friendly_name(guid).unwrap_or_else(|_| UNREADABLE_NAME.to_string())));
        }
        Err("PowerEnumerate: too many plans".into())
    }

    fn duplicate_scheme(&self, source: Guid) -> Res<Guid> {
        use windows::Win32::Foundation::{HLOCAL, LocalFree};
        use windows::Win32::System::Power::PowerDuplicateScheme;
        let src = source.to_win();
        let mut p: *mut windows::core::GUID = std::ptr::null_mut();
        win(unsafe { PowerDuplicateScheme(None, &src, &mut p) }, "PowerDuplicateScheme")?;
        if p.is_null() {
            return Err("PowerDuplicateScheme returned nothing".into());
        }
        let g = Guid::from_win(unsafe { &*p });
        unsafe { LocalFree(Some(HLOCAL(p.cast()))) };
        Ok(g)
    }

    fn set_scheme_name(&self, scheme: Guid, name: &str) -> Res<()> {
        use windows::Win32::System::Power::PowerWriteFriendlyName;
        let bytes: Vec<u8> = name.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect();
        let g = scheme.to_win();
        win(unsafe { PowerWriteFriendlyName(None, &g, None, None, &bytes) }, "PowerWriteFriendlyName")
    }

    fn read_setting(&self, scheme: Guid, subgroup: Guid, setting: Guid, ac: bool) -> Res<u32> {
        use windows::Win32::System::Power::{PowerReadACValueIndex, PowerReadDCValueIndex};
        let (g, sg, s) = (scheme.to_win(), subgroup.to_win(), setting.to_win());
        let mut v = 0u32;
        let r = unsafe {
            if ac {
                PowerReadACValueIndex(None, Some(&g), Some(&sg), Some(&s), &mut v).0
            } else {
                PowerReadDCValueIndex(None, Some(&g), Some(&sg), Some(&s), &mut v)
            }
        };
        if r == 0 { Ok(v) } else { Err(format!("read setting {setting}: Windows error {r}")) }
    }

    fn write_setting(&self, scheme: Guid, subgroup: Guid, setting: Guid, ac: bool, value: u32) -> Res<()> {
        use windows::Win32::System::Power::{PowerWriteACValueIndex, PowerWriteDCValueIndex};
        let (g, sg, s) = (scheme.to_win(), subgroup.to_win(), setting.to_win());
        let r = unsafe {
            if ac {
                PowerWriteACValueIndex(None, &g, Some(&sg), Some(&s), value).0
            } else {
                PowerWriteDCValueIndex(None, &g, Some(&sg), Some(&s), value)
            }
        };
        if r == 0 { Ok(()) } else { Err(format!("write setting {setting}: Windows error {r}")) }
    }

    fn set_active_scheme(&self, scheme: Guid) -> Res<()> {
        use windows::Win32::System::Power::PowerSetActiveScheme;
        let g = scheme.to_win();
        win(unsafe { PowerSetActiveScheme(None, Some(&g)) }, "PowerSetActiveScheme")
    }

    fn delete_scheme(&self, scheme: Guid) -> Res<()> {
        use windows::Win32::System::Power::PowerDeleteScheme;
        let g = scheme.to_win();
        win(unsafe { PowerDeleteScheme(None, &g) }, "PowerDeleteScheme")
    }

    fn reg_get(&self, key: &str, name: &str) -> Res<Option<String>> {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
        use windows::core::HSTRING;
        let (k, n) = (HSTRING::from(key), HSTRING::from(name));
        let mut buf = vec![0u16; 512];
        for _ in 0..4 {
            let mut bytes = (buf.len() * 2) as u32;
            let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, &k, &n, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut bytes)) };
            match r.0 {
                0 => {
                    let len = (bytes as usize / 2).min(buf.len());
                    let s = &buf[..len];
                    let s = s.strip_suffix(&[0]).unwrap_or(s);
                    return Ok(Some(String::from_utf16_lossy(s)));
                }
                ERROR_FILE_NOT_FOUND => return Ok(None),
                ERROR_MORE_DATA if bytes <= 1 << 17 => buf.resize(bytes as usize / 2 + 1, 0),
                e => return Err(format!(r"read HKCU\{key}\{name}: Windows error {e}")),
            }
        }
        Err(format!(r"read HKCU\{key}\{name}: value kept changing size"))
    }

    fn reg_set(&self, key: &str, name: &str, value: &str) -> Res<()> {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
        use windows::core::HSTRING;
        let (k, n) = (HSTRING::from(key), HSTRING::from(name));
        let data: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
        let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &k, &n, REG_SZ.0, Some(data.as_ptr().cast()), (data.len() * 2) as u32) };
        win(r, &format!(r"write HKCU\{key}\{name}"))
    }

    fn reg_delete(&self, key: &str, name: &str) -> Res<()> {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyValueW};
        use windows::core::HSTRING;
        let (k, n) = (HSTRING::from(key), HSTRING::from(name));
        let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &k, &n) };
        if r.0 == ERROR_FILE_NOT_FOUND { Ok(()) } else { win(r, &format!(r"delete HKCU\{key}\{name}")) }
    }

    fn process_alive(&self, pid: u32, created: Option<u64>) -> bool {
        real_process_alive(pid, created)
    }

    fn net_trace_exists(&self) -> bool {
        crate::elevated::session_exists()
    }

    fn stop_net_trace(&self) -> Res<bool> {
        crate::elevated::stop_session()
    }

    fn process_qos(&self, pid: u32, created: u64) -> Res<Option<Qos>> {
        with_process(pid, created, |h| {
            use windows::Win32::System::Threading::{GetPriorityClass, GetProcessInformation, PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling};
            let class = unsafe { GetPriorityClass(h) };
            if class == 0 {
                return Err(format!("GetPriorityClass({pid}) failed"));
            }
            let mut st = PROCESS_POWER_THROTTLING_STATE { Version: 1, ..Default::default() };
            let size = std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32;
            // Older Windows cannot report it: then it was the default (system decides).
            let ok = unsafe { GetProcessInformation(h, ProcessPowerThrottling, (&mut st as *mut PROCESS_POWER_THROTTLING_STATE).cast(), size) }.is_ok();
            Ok(Qos { class, throttle_control: if ok { st.ControlMask } else { 0 }, throttle_state: if ok { st.StateMask } else { 0 } })
        })
    }

    fn set_process_qos(&self, pid: u32, created: u64, q: Qos) -> Res<()> {
        let r = with_process(pid, created, |h| {
            use windows::Win32::System::Threading::{PROCESS_CREATION_FLAGS, PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation};
            unsafe { SetPriorityClass(h, PROCESS_CREATION_FLAGS(q.class)) }.map_err(|e| format!("SetPriorityClass({pid}): {e}"))?;
            let st = PROCESS_POWER_THROTTLING_STATE { Version: 1, ControlMask: q.throttle_control, StateMask: q.throttle_state };
            let size = std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32;
            unsafe { SetProcessInformation(h, ProcessPowerThrottling, (&st as *const PROCESS_POWER_THROTTLING_STATE).cast(), size) }
                .map_err(|e| format!("SetProcessInformation({pid}): {e}"))
        })?;
        r.map(|_| ()).ok_or_else(|| format!("process {pid} is gone"))
    }

    fn app_running(&self) -> bool {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
        use windows::core::HSTRING;
        match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(APP_MUTEX)) } {
            Ok(h) => {
                let _ = unsafe { CloseHandle(h) };
                true
            }
            // Access denied still means the mutex exists, i.e. the app is running (e.g. elevated).
            Err(e) => e.code() == windows::Win32::Foundation::ERROR_ACCESS_DENIED.to_hresult(),
        }
    }
}

/// Friendly name of a plan. Errors are reported, never turned into "" (an empty name would hide a
/// "Nocturnal Agents" plan from the sweep and the doctor).
#[cfg(windows)]
fn read_friendly_name(scheme: Guid) -> Res<String> {
    use windows::Win32::System::Power::PowerReadFriendlyName;
    let g = scheme.to_win();
    for _ in 0..3 {
        let mut size = 0u32;
        win(unsafe { PowerReadFriendlyName(None, Some(&g), None, None, None, &mut size) }, "PowerReadFriendlyName")?;
        if size > 1 << 16 {
            return Err(format!("plan {scheme}: name too long"));
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2).max(1)];
        let mut got = (buf.len() * 2) as u32;
        let r = unsafe { PowerReadFriendlyName(None, Some(&g), None, None, Some(buf.as_mut_ptr().cast()), &mut got) };
        if r.0 == ERROR_MORE_DATA {
            continue; // the name changed between the two calls
        }
        win(r, "PowerReadFriendlyName")?;
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        return Ok(String::from_utf16_lossy(buf.get(..end).unwrap_or(&buf)));
    }
    Err(format!("plan {scheme}: name kept changing while being read"))
}

/// Open `pid` for query + set, check it is the process started at `created`, run `f`.
/// `Ok(None)`: the process is gone or the PID was reused.
#[cfg(windows)]
fn with_process<T>(pid: u32, created: u64, f: impl FnOnce(windows::Win32::Foundation::HANDLE) -> Res<T>) -> Res<Option<T>> {
    use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION};
    let h = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, false, pid) } {
        Ok(h) => h,
        Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(None),
        Err(e) => return Err(format!("open process {pid}: {e}")),
    };
    let out = match handle_created(h) {
        Ok(c) if c == created => f(h).map(Some),
        Ok(_) => Ok(None),
        Err(e) => Err(e),
    };
    let _ = unsafe { CloseHandle(h) };
    out
}

/// Start time (FILETIME) of an open process handle.
#[cfg(windows)]
pub fn handle_created(h: windows::Win32::Foundation::HANDLE) -> Res<u64> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetProcessTimes;
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) }.map_err(|e| format!("GetProcessTimes: {e}"))?;
    Ok((u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime))
}

/// Running = the process object is not signalled (exit codes can't be trusted: a process may
/// legitimately exit with code 259 = STILL_ACTIVE).
#[cfg(windows)]
pub fn real_process_alive(pid: u32, created: Option<u64>) -> bool {
    use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid) }) else { return false };
    let running = unsafe { WaitForSingleObject(h, 0) } == WAIT_TIMEOUT;
    let same = created.is_none_or(|c| handle_created(h).is_ok_and(|hc| hc == c));
    let _ = unsafe { CloseHandle(h) };
    running && same
}

/// Make this process's stdin/stdout/stderr non-inheritable. Rust spawns children with handle
/// inheritance on, so without this a long-lived child (the watchdog) would keep our caller's
/// output pipe open and the caller would wait for it forever (found in the live app test).
#[cfg(windows)]
pub fn stop_inheriting_std_handles() {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation};
    for h in [std::io::stdin().as_raw_handle(), std::io::stdout().as_raw_handle(), std::io::stderr().as_raw_handle()] {
        if !h.is_null() {
            // Best effort: a console handle or a missing stream is fine to leave as it is.
            let _ = unsafe { SetHandleInformation(HANDLE(h), HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) };
        }
    }
}

#[cfg(target_os = "linux")]
pub use crate::linux::sys::{claim_app_lock, real_process_alive};

#[cfg(target_os = "linux")]
pub fn stop_inheriting_std_handles() {}
