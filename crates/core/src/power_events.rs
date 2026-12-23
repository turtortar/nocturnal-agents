//! Lid and display state from Windows' own notification: `RegisterPowerSettingNotification`
//! on a hidden window. No polling and no admin. Windows sends the current state right after
//! registering, so the value is known within moments of starting. AC/battery are read with
//! `GetSystemPowerStatus` (sensors.rs) on each governor tick; they need no window.

use crate::util::Res;
use std::sync::atomic::{AtomicI8, Ordering};

/// -1 unknown, 0 open, 1 closed. One per process (the window procedure cannot capture state).
static LID: AtomicI8 = AtomicI8::new(-1);
/// The same for the display: 1 = off.
static DISPLAY_OFF: AtomicI8 = AtomicI8::new(-1);

/// `GUID_CONSOLE_DISPLAY_STATE`: 0 off, 1 on, 2 dimmed.
#[cfg(windows)]
const DISPLAY_GUID: windows::core::GUID = windows::core::GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);

/// `GUID_LIDSWITCH_STATE_CHANGE` (its feature module is not enabled; the value is fixed by Windows).
#[cfg(windows)]
const LID_GUID: windows::core::GUID = windows::core::GUID::from_u128(0xba3e0f4d_b817_4094_a2d1_d56379e6a0f3);

/// `Some(true)` = closed. `None` until Windows has reported it (or if the watcher failed).
pub fn lid_closed() -> Option<bool> {
    match LID.load(Ordering::Relaxed) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// The PC has a lid that can be closed. It never changes.
pub fn has_lid() -> bool {
    static LID: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LID.get_or_init(|| {
        #[cfg(target_os = "linux")]
        return crate::linux::desktop::has_lid();
        #[cfg(windows)]
        crate::screen::power_capabilities().is_some_and(|c| c.LidPresent != 0)
    })
}

/// Windows has switched the display off. Unknown = no.
pub fn display_off() -> bool {
    DISPLAY_OFF.load(Ordering::Relaxed) == 1
}

/// Start the watcher thread (once per process). It lives as long as the process.
#[cfg(windows)]
pub fn start_lid_watcher() -> Res<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("lid-watcher".into())
        .spawn(move || {
            let r = watcher_window();
            let failed = r.is_err();
            let _ = tx.send(r.map(|_| ()));
            if !failed {
                pump();
            }
        })
        .map_err(|e| format!("lid watcher thread: {e}"))?;
    rx.recv().map_err(|_| "lid watcher stopped".to_string())?
}

#[cfg(windows)]
fn watcher_window() -> Res<windows::Win32::Foundation::HWND> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Power::RegisterPowerSettingNotification;
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, RegisterClassW, WINDOW_EX_STYLE, WNDCLASSW, WS_POPUP};
    use windows::core::w;
    let class = w!("NocturnalAgentsPowerEvents");
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), lpszClassName: class, ..Default::default() };
    if unsafe { RegisterClassW(&wc) } == 0 {
        return Err("RegisterClassW failed".into());
    }
    let hwnd = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, None, None) }
        .map_err(|e| format!("CreateWindowExW: {e}"))?;
    for what in [&LID_GUID, &DISPLAY_GUID] {
        unsafe { RegisterPowerSettingNotification(HANDLE(hwnd.0), what, DEVICE_NOTIFY_WINDOW_HANDLE) }.map_err(|e| format!("RegisterPowerSettingNotification: {e}"))?;
    }
    Ok(hwnd)
}

/// Handles the messages of this thread's windows until one of them quits.
#[cfg(windows)]
pub fn pump() {
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, TranslateMessage};
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(windows)]
extern "system" fn wndproc(hwnd: windows::Win32::Foundation::HWND, msg: u32, wp: windows::Win32::Foundation::WPARAM, lp: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::System::Power::POWERBROADCAST_SETTING;
    use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, PBT_POWERSETTINGCHANGE, WM_POWERBROADCAST};
    if msg == WM_POWERBROADCAST && wp.0 == PBT_POWERSETTINGCHANGE as usize && lp.0 != 0 {
        // Windows owns the buffer for the duration of the call; read the GUID and the first DWORD.
        let s = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
        let which = if s.PowerSetting == LID_GUID { Some(&LID) } else if s.PowerSetting == DISPLAY_GUID { Some(&DISPLAY_OFF) } else { None };
        if let Some(which) = which.filter(|_| s.DataLength >= 4) {
            let state = unsafe { std::ptr::read_unaligned(s.Data.as_ptr().cast::<u32>()) };
            which.store(if state == 0 { 1 } else { 0 }, Ordering::Relaxed); // 0 = closed, or off
        }
        return LRESULT(1);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Total CPU load (0–100) between two calls, from `GetSystemTimes` (kernel time includes idle).
#[derive(Default)]
pub struct CpuLoad {
    last: Option<(u64, u64)>,
}

impl CpuLoad {
    #[cfg(windows)]
    pub fn sample(&mut self) -> Option<f64> {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::GetSystemTimes;
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        let ft = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
        let (idle, total) = (ft(idle), ft(kernel) + ft(user));
        self.calculate(idle, total)
    }

    #[cfg(target_os = "linux")]
    pub fn sample(&mut self) -> Option<f64> {
        let (idle, total) = parse_cpu(&crate::linux::read("/proc/stat")?)?;
        self.calculate(idle, total)
    }

    fn calculate(&mut self, idle: u64, total: u64) -> Option<f64> {
        let prev = self.last.replace((idle, total));
        let (pi, pt) = prev?;
        let dt = total.checked_sub(pt).filter(|d| *d > 0)?;
        let di = idle.saturating_sub(pi).min(dt);
        Some(100.0 * (dt - di) as f64 / dt as f64)
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn read_display_off() -> bool {
    use crate::linux::read;
    let mut connected = false;
    for e in std::fs::read_dir("/sys/class/drm").into_iter().flatten().flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("card") || !name.contains('-') { continue; }
        let p = e.path();
        if read(p.join("status")).as_deref() == Some("connected") {
            connected = true;
            if read(p.join("dpms")).as_deref() != Some("Off") {
                return crate::linux::x11::session() && crate::linux::x11::monitors_off() == Some(true);
            }
        }
    }
    // Some drivers never tell the kernel (NVIDIA's own): an X server knows. Without one the screen counts as on.
    connected || (crate::linux::x11::session() && crate::linux::x11::monitors_off() == Some(true))
}

#[cfg(target_os = "linux")]
pub fn start_lid_watcher() -> Res<()> {
    fn update() {
        use crate::linux::read;
        let lid = std::fs::read_dir("/proc/acpi/button/lid").into_iter().flatten().flatten()
            .find_map(|e| match read(e.path().join("state"))?.split_whitespace().last()? {
                "closed" => Some(true), "open" => Some(false), _ => None,
            })
            .or_else(|| crate::bus::LOGIN.get("LidClosed").ok());
        LID.store(lid.map_or(-1, i8::from), Ordering::Relaxed);
        DISPLAY_OFF.store(i8::from(read_display_off()), Ordering::Relaxed);
    }
    update();
    std::thread::Builder::new().name("lid-watcher".into()).spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        update();
    }).map_err(|e| format!("lid watcher thread: {e}"))?;
    Ok(())
}

#[cfg(any(test, target_os = "linux"))]
fn parse_cpu(text: &str) -> Option<(u64, u64)> {
    let mut fields = text.lines().next()?.split_whitespace();
    if fields.next()? != "cpu" { return None; }
    let values: Vec<u64> = fields.take(8).map(str::parse).collect::<Result<_, _>>().ok()?;
    if values.len() != 8 { return None; }
    let idle = values[3].checked_add(values[4])?;
    let total = values.into_iter().try_fold(0u64, u64::checked_add)?;
    Some((idle, total))
}

#[cfg(test)]
#[test]
fn cpu_stat_ignores_guest_time() {
    assert_eq!(parse_cpu("cpu 1 2 3 40 5 6 7 8 9 10\ncpu0 0"), Some((45, 72)));
    assert_eq!(parse_cpu("cpu 1 x"), None);
}