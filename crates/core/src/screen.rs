//! Screen off and the dim mode's black window. No hooks,
//! no input injection: "any input" is read from `GetLastInputInfo`.

use crate::util::Res;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Input that is part of the click (button release, a jiggle) must not end the dark screen.
pub const SETTLE: Duration = Duration::from_millis(500);
/// From "Lock" or "Turn off" to the dark: time to let go of the mouse, and for the lock screen to appear.
pub const DELAY: Duration = Duration::from_secs(1);

/// Tick of the last keyboard/mouse input anywhere in this session.
#[cfg(windows)]
pub fn last_input() -> Option<u32> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe { GetLastInputInfo(&mut li) }.as_bool().then_some(li.dwTime)
}

/// Called when the screen is about to go dark (`DELAY`): returns at the first input after that.
pub fn wait_for_input() {
    std::thread::sleep(DELAY + SETTLE + Duration::from_millis(30));
    let before = last_input();
    while before.is_some() && last_input() == before {
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Turn the monitors off (`SC_MONITORPOWER`, 2), sent to a hidden window of our own (never
/// broadcast). Any input turns them back on. Call it after `SETTLE`.
#[cfg(windows)]
pub fn monitor_off() -> Res<Option<std::thread::JoinHandle<()>>> {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, SC_MONITORPOWER, SendMessageW, WINDOW_EX_STYLE, WM_SYSCOMMAND, WS_POPUP};
    use windows::core::w;
    let hwnd = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, None, None) }
        .map_err(|e| format!("CreateWindowExW: {e}"))?;
    unsafe {
        SendMessageW(hwnd, WM_SYSCOMMAND, Some(WPARAM(SC_MONITORPOWER as usize)), Some(LPARAM(2)));
        let _ = DestroyWindow(hwnd);
    }
    Ok(None)
}

/// Lock the PC, as Win+L does.
#[cfg(windows)]
pub fn lock() -> Res<()> {
    unsafe { windows::Win32::System::Shutdown::LockWorkStation() }.map_err(|e| format!("LockWorkStation: {e}"))
}

/// Too hot with the lid closed: sleep, hibernate or shut down now. A shutdown closes apps without
/// asking (`/f`): nobody is there to answer, and an app that asks would keep the PC on and hot.
#[cfg(windows)]
pub fn heat_act(a: crate::config::HeatAction) -> Res<()> {
    use crate::config::HeatAction;
    match a {
        HeatAction::Off => Ok(()),
        HeatAction::ShutDown => {
            // By its full path: a shutdown.exe in the working folder must not run instead.
            let exe = format!("{}\\System32\\shutdown.exe", std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()));
            crate::sensors::run_with_timeout(&exe, &["/s", "/f", "/t", "0"], Duration::from_secs(10)).map(drop)
        }
        HeatAction::Sleep | HeatAction::Hibernate => {
            enable_shutdown_privilege()?;
            let hibernate = a == HeatAction::Hibernate;
            if unsafe { windows::Win32::System::Power::SetSuspendState(u8::from(hibernate), 0, 0) } != 0 { Ok(()) } else { Err(format!("SetSuspendState: {}", windows::core::Error::from_thread())) }
        }
    }
}

/// SetSuspendState needs SE_SHUTDOWN_NAME, which every user holds but no process has switched on.
#[cfg(windows)]
fn enable_shutdown_privilege() -> Res<()> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
    use windows::Win32::Security::{AdjustTokenPrivileges, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) }.map_err(|e| format!("OpenProcessToken: {e}"))?;
    let mut luid = LUID::default();
    let r = unsafe { LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut luid) }.and_then(|()| {
        let mut tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
        tp.Privileges[0].Luid = luid;
        tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        unsafe { AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None) }
    });
    let _ = unsafe { CloseHandle(token) };
    r.map_err(|e| format!("shutdown privilege: {e}"))
}

/// Modern Standby ("S0 low power idle"): there a display that is really off lets Windows head for
/// standby and pause desktop apps, which drops their connections. Such PCs darken the screen instead of turning it off.
#[cfg(windows)]
pub fn only_darkens() -> bool {
    static AOAC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AOAC.get_or_init(|| power_capabilities().is_some_and(|c| c.AoAc != 0))
}

/// What the PC's power hardware can do, as Windows knows it.
#[cfg(windows)]
pub(crate) fn power_capabilities() -> Option<windows::Win32::System::Power::SYSTEM_POWER_CAPABILITIES> {
    use windows::Win32::System::Power::{CallNtPowerInformation, SYSTEM_POWER_CAPABILITIES, SystemPowerCapabilities};
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    let size = std::mem::size_of::<SYSTEM_POWER_CAPABILITIES>() as u32;
    unsafe { CallNtPowerInformation(SystemPowerCapabilities, None, 0, Some((&raw mut caps).cast()), size) }.is_ok().then_some(caps)
}

#[cfg(windows)]
/// Everything on the screens black and no mouse pointer, also where the black window cannot be: over the
/// lock screen. Best effort. Windows undoes it when this process ends, also after a crash.
struct Blackout;

#[cfg(windows)]
impl Blackout {
    fn new() -> Blackout {
        use windows::Win32::UI::Magnification::{MAGCOLOREFFECT, MagInitialize, MagSetFullscreenColorEffect, MagShowSystemCursor};
        let mut black = MAGCOLOREFFECT { transform: [0.0; 25] };
        black.transform[18] = 1.0; // alpha stays
        black.transform[24] = 1.0;
        unsafe {
            let _ = MagInitialize();
            let _ = MagSetFullscreenColorEffect(&black);
            let _ = MagShowSystemCursor(false);
        }
        Blackout
    }
}

#[cfg(windows)]
impl Drop for Blackout {
    fn drop(&mut self) {
        use windows::Win32::UI::Magnification::{MAGCOLOREFFECT, MagSetFullscreenColorEffect, MagShowSystemCursor, MagUninitialize};
        let mut plain = MAGCOLOREFFECT { transform: [0.0; 25] };
        for i in [0, 6, 12, 18, 24] {
            plain.transform[i] = 1.0;
        }
        unsafe {
            let _ = MagShowSystemCursor(true);
            let _ = MagSetFullscreenColorEffect(&plain);
            let _ = MagUninitialize();
        }
    }
}

/// A black, topmost window over every screen until the next keyboard or mouse input after
/// `SETTLE`, or until `stop` is set. Blocks the calling thread (it pumps its own messages).
/// The display stays on meanwhile (Windows' own timer cannot turn it off), so nothing heads for
/// standby. The window is all but opaque (alpha 254): browsers and Electron apps then do not count
/// themselves as hidden behind it and keep their connections going.
#[cfg(windows)]
pub fn black_until_input(stop: &AtomicBool) -> Res<()> {
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetSystemMetrics, LWA_ALPHA, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SM_CXVIRTUALSCREEN,
        SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SetCursor, SetLayeredWindowAttributes, TranslateMessage, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WM_SETCURSOR, WS_POPUP, WS_VISIBLE,
    };
    use windows::core::w;
    extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_SETCURSOR {
            unsafe { SetCursor(None) }; // no pointer over the black
            return LRESULT(1);
        }
        unsafe { DefWindowProcW(h, m, w, l) }
    }
    // Its own class with a black brush: STATIC's SS_BLACKRECT uses the "window frame" colour,
    // which is grey (100, 100, 100) on Windows 10 and 11. A second registration fails harmlessly.
    let class = w!("NocturnalAgentsDim");
    let wc = WNDCLASSW { lpfnWndProc: Some(proc), hbrBackground: HBRUSH(unsafe { GetStockObject(BLACK_BRUSH) }.0), lpszClassName: class, ..Default::default() };
    unsafe { RegisterClassW(&wc) };
    // Without it Windows may turn the display off after all, and a Modern Standby PC then pauses apps.
    let _awake = crate::keepawake::AwakeRequest::with(true, "Nocturnal Agents: the screen is dark, apps keep running")?;
    let (x, y, cx, cy) = unsafe {
        (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN))
    };
    let hwnd = unsafe {
        CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED, class, w!("Nocturnal Agents: dim"), WS_POPUP | WS_VISIBLE, x, y, cx, cy, None, None, None, None)
    }
    .map_err(|e| format!("CreateWindowExW: {e}"))?;
    let _ = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 254, LWA_ALPHA) };
    let _black = Blackout::new();
    let start = Instant::now();
    let mut baseline = last_input();
    loop {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let now = last_input();
        if start.elapsed() < SETTLE {
            baseline = now;
        } else if now != baseline {
            break;
        }
        std::thread::sleep(Duration::from_millis(200)); // 5 looks a second: quick enough for a key press
    }
    let _ = unsafe { DestroyWindow(hwnd) };
    Ok(())
}

#[cfg(target_os = "linux")]
static WAKES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[cfg(target_os = "linux")]
pub fn last_input() -> Option<u32> { Some(WAKES.load(Ordering::Relaxed)) }

#[cfg(target_os = "linux")]
fn wake_after(start: Instant) {
    std::thread::sleep(Duration::from_millis(1200).saturating_sub(start.elapsed()));
    WAKES.fetch_add(1, Ordering::Relaxed);
}

/// GNOME's own switch for the monitors, and how long nobody has touched the keyboard or mouse. It does not turn them on
/// again by itself, so the app watches for the first input.
#[cfg(target_os = "linux")]
mod mutter {
    use crate::bus::{Bus, Object};
    use crate::util::Res;
    use std::time::Duration;

    const DISPLAY: Object = Object { bus: Bus::Session, service: "org.gnome.Mutter.DisplayConfig", path: "/org/gnome/Mutter/DisplayConfig", interface: "org.gnome.Mutter.DisplayConfig" };
    const IDLE: Object = Object { bus: Bus::Session, service: "org.gnome.Mutter.IdleMonitor", path: "/org/gnome/Mutter/IdleMonitor/Core", interface: "org.gnome.Mutter.IdleMonitor" };
    const ON: i32 = 0;
    const OFF: i32 = 3;

    fn idle() -> Res<u64> {
        IDLE.call("GetIdletime", &())
    }

    /// Both are there: without the second nothing would light the screen up again.
    pub fn usable() -> bool {
        DISPLAY.exists() && IDLE.exists() && DISPLAY.get::<i32>("PowerSaveMode").is_ok_and(|m| m >= 0) && idle().is_ok()
    }

    pub fn off() -> Res<()> {
        DISPLAY.set("PowerSaveMode", OFF)
    }

    pub fn is_off() -> bool {
        DISPLAY.exists() && DISPLAY.get::<i32>("PowerSaveMode").is_ok_and(|m| m > ON)
    }

    pub fn on() {
        for _ in 0..5 {
            if DISPLAY.set("PowerSaveMode", ON).is_ok() { return; }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Until the first input, or until something else turned the monitors on.
    pub fn wait() {
        let mut before = idle().unwrap_or(0);
        while let Ok(now) = idle() {
            if now < before || !is_off() { return; }
            before = now;
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

/// How the monitors of this desktop are turned off so that any key or mouse movement brings them back.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, PartialEq)]
enum Switch {
    Kde,
    Mutter,
    X11,
}

#[cfg(target_os = "linux")]
fn switch() -> Option<Switch> {
    use crate::linux::{desktop::{Desktop, installed, now}, x11};
    static SWITCH: std::sync::OnceLock<Option<Switch>> = std::sync::OnceLock::new();
    *SWITCH.get_or_init(|| {
        if matches!(now(), Desktop::Kde6 | Desktop::Kde5) && installed("kscreen-doctor") { return Some(Switch::Kde); }
        if mutter::usable() { return Some(Switch::Mutter); }
        x11::can_turn_off().then_some(Switch::X11)
    })
}

/// Turns the monitors off. `Some`: the calling program has to live until this thread ends, because it is what turns them
/// on again (GNOME), or puts back a setting of the X server.
#[cfg(target_os = "linux")]
pub fn monitor_off() -> Res<Option<std::thread::JoinHandle<()>>> {
    use crate::linux::x11;
    let mut saving_was_off = false;
    let switch = switch();
    let done = match switch {
        Some(Switch::Kde) => crate::linux::run("kscreen-doctor", &["--dpms", "off"]).map(drop),
        Some(Switch::Mutter) => mutter::off(),
        Some(Switch::X11) => x11::turn_off().map(|was_off| saving_was_off = was_off),
        None => Err("this desktop has no switch for the monitors that a key press would undo; the app darkens the screen instead".into()),
    };
    let start = Instant::now();
    if let Err(e) = done {
        std::thread::spawn(move || wake_after(start));
        return Err(e);
    }
    let needed = switch == Some(Switch::Mutter) || saving_was_off;
    let watch = std::thread::spawn(move || {
        if switch == Some(Switch::Mutter) {
            mutter::wait();
            mutter::on();
        } else {
            while !crate::power_events::read_display_off() && start.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(500));
            }
            while crate::power_events::read_display_off() {
                std::thread::sleep(Duration::from_millis(500));
            }
            if saving_was_off { x11::saving_off(); }
        }
        wake_after(start);
    });
    Ok(needed.then_some(watch))
}

/// After a crash while GNOME's monitors were off: nothing else would turn them on.
#[cfg(target_os = "linux")]
pub fn light_up() {
    if mutter::is_off() { mutter::on(); }
}

#[cfg(target_os = "linux")]
pub use crate::linux::desktop::lock;

#[cfg(target_os = "linux")]
pub fn heat_act(a: crate::config::HeatAction) -> Res<()> {
    use crate::config::HeatAction;
    let action = match a {
        HeatAction::Off => return Ok(()),
        HeatAction::Sleep => "Suspend",
        HeatAction::Hibernate => "Hibernate",
        HeatAction::ShutDown => "PowerOff",
    };
    // false: nobody is there to answer a question.
    crate::bus::LOGIN.call(action, &(false,))
}

/// A desktop whose monitors cannot be turned off so that a key press brings them back (Sway, Hyprland and others):
/// they get the black window instead.
#[cfg(target_os = "linux")]
pub fn only_darkens() -> bool { switch().is_none() }

/// How the screen goes off here, for people to read.
#[cfg(target_os = "linux")]
pub fn way() -> &'static str {
    match switch() {
        Some(Switch::Kde) => "through Plasma",
        Some(Switch::Mutter) => "through GNOME",
        Some(Switch::X11) => "through the X server",
        None => "no switch for the monitors: the app covers them with black and lowers the brightness",
    }
}

/// The monitors that show something, as the kernel lists them.
#[cfg(target_os = "linux")]
fn monitors() -> usize {
    use crate::linux::read;
    std::fs::read_dir("/sys/class/drm").into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| read(p.join("status")).as_deref() == Some("connected") && read(p.join("enabled")).as_deref() == Some("enabled")).count().max(1)
}

#[cfg(target_os = "linux")]
pub fn black_until_input(stop: &AtomicBool) -> Res<()> {
    let start = Instant::now();
    let _awake = match crate::keepawake::AwakeRequest::with(true, "Nocturnal Agents: the screen is dark, apps keep running") {
        Ok(r) => r,
        Err(e) => { wake_after(start); return Err(e); }
    };
    let mut children = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for monitor in 0..monitors() {
            if let Ok(c) = std::process::Command::new(&exe).args(["--black", &monitor.to_string()]).spawn() {
                children.push(c);
            }
        }
    }
    if children.is_empty() {
        wake_after(start);
        return Err("could not start a black screen".into());
    }
    let mut looks = 0u32;
    while !stop.load(Ordering::Relaxed) && children.iter_mut().all(|c| matches!(c.try_wait(), Ok(None))) {
        std::thread::sleep(Duration::from_millis(200));
        looks += 1;
        // Locked meanwhile: the lock screen gets all input and the black window none, so it would stay dark for ever.
        if looks.is_multiple_of(10) && crate::linux::desktop::locked() { break; }
    }
    for mut c in children {
        let _ = c.kill();
        let _ = c.wait();
    }
    wake_after(start);
    Ok(())
}
