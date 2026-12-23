//! Tray icon: right-click menu Screen off / Lock / Restore everything /
//! Open / Exit; a left click opens the window. Its own thread and hidden window; commands go to the app
//! through a channel. A second app launch asks this window to open the first one.

use std::sync::OnceLock;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
#[cfg(windows)]
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCmd {
    ScreenOff,
    Lock,
    ToggleLockScreenOff,
    RestoreAll,
    Open,
    Exit,
}

#[cfg(windows)]
pub const CLASS: &str = "NocturnalAgentsTray";
/// Tray callback, and the "open the window" request from a second instance.
#[cfg(windows)]
const WM_TRAY: u32 = 0x8000 + 1; // WM_APP + 1
#[cfg(windows)]
pub const WM_OPEN: u32 = 0x8000 + 2;
/// A notification was clicked (WM_USER + 5).
#[cfg(windows)]
const NIN_BALLOONUSERCLICK: u32 = 0x0400 + 5;

type Wake = Arc<dyn Fn() + Send + Sync>;
static TO_APP: OnceLock<Mutex<(Sender<TrayCmd>, Wake)>> = OnceLock::new();
#[cfg(windows)]
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();
#[cfg(windows)]
static TRAY_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
/// The "Turn the screen off when locking" setting, for the tick in the menu.
static LOCK_SCREEN_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn show_lock_screen_off(on: bool) {
    #[cfg(windows)]
    LOCK_SCREEN_OFF.store(on, std::sync::atomic::Ordering::Relaxed);
    #[cfg(target_os = "linux")]
    if LOCK_SCREEN_OFF.swap(on, std::sync::atomic::Ordering::Relaxed) != on
        && let Some(handle) = HANDLE.get()
    {
        let _ = handle.update(|tray| tray.lock_screen_off = on);
    }
}

fn send(c: TrayCmd) {
    if let Some(m) = TO_APP.get()
        && let Ok(g) = m.lock()
    {
        let _ = g.0.send(c);
        (g.1)(); // wake the app, also while its window is hidden
    }
}

/// Start the tray thread. `wake` makes the app process the command (it may be hidden).
#[cfg(windows)]
pub fn start(tx: Sender<TrayCmd>, wake: Wake) -> Result<(), String> {
    TO_APP.set(Mutex::new((tx, wake))).map_err(|_| "tray already started".to_string())?;
    let (ok_tx, ok_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("tray".into())
        .spawn(move || {
            let r = unsafe { create() };
            let failed = r.is_err();
            let _ = ok_tx.send(r);
            if !failed {
                nocturnal_core::power_events::pump();
            }
        })
        .map_err(|e| e.to_string())?;
    ok_rx.recv().map_err(|_| "tray thread stopped".to_string())?
}

/// Remove the icon now (at exit), so no ghost icon stays in the tray.
#[cfg(windows)]
pub fn remove() {
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    let h = TRAY_HWND.load(std::sync::atomic::Ordering::Relaxed);
    if h != 0 {
        let _ = unsafe { PostMessageW(Some(HWND(h as *mut core::ffi::c_void)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// A Windows notification from the tray icon; a click opens the app. Never put a prompt, a command
/// or a path in it: it can show on the lock screen.
#[cfg(windows)]
pub fn notify(title: &str, text: &str) {
    use windows::Win32::UI::Shell::{NIF_INFO, NIIF_INFO, NIM_MODIFY, Shell_NotifyIconW};
    let h = TRAY_HWND.load(std::sync::atomic::Ordering::Relaxed);
    if h == 0 {
        return;
    }
    let mut d = icon_data(HWND(h as *mut core::ffi::c_void));
    d.uFlags |= NIF_INFO;
    d.dwInfoFlags = NIIF_INFO;
    // Windows' limits, with room for the closing zero.
    for (i, c) in title.encode_utf16().take(63).enumerate() {
        d.szInfoTitle[i] = c;
    }
    for (i, c) in text.encode_utf16().take(255).enumerate() {
        d.szInfo[i] = c;
    }
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
}

/// A second launch: ask the running instance (through its tray window) to show itself.
#[cfg(windows)]
pub fn ask_running_instance_to_open() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
    use windows::core::{HSTRING, PCWSTR};
    match unsafe { FindWindowW(&HSTRING::from(CLASS), PCWSTR::null()) } {
        Ok(h) => unsafe { PostMessageW(Some(h), WM_OPEN, WPARAM(0), LPARAM(0)) }.is_ok(),
        Err(_) => false,
    }
}

#[cfg(windows)]
unsafe fn create() -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, RegisterClassW, RegisterWindowMessageW, WINDOW_EX_STYLE, WNDCLASSW, WS_POPUP};
    use windows::core::{HSTRING, PCWSTR, w};
    let class = HSTRING::from(CLASS);
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), lpszClassName: PCWSTR(class.as_ptr()), ..Default::default() };
    if unsafe { RegisterClassW(&wc) } == 0 {
        return Err("RegisterClassW failed".into());
    }
    let _ = TASKBAR_CREATED.set(unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
    let hwnd = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), PCWSTR(class.as_ptr()), w!("Nocturnal Agents tray"), WS_POPUP, 0, 0, 0, 0, None, None, None, None) }
        .map_err(|e| format!("tray window: {e}"))?;
    TRAY_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
    unsafe { add_icon(hwnd) }
}

#[cfg(windows)]
fn icon_data(hwnd: HWND) -> windows::Win32::UI::Shell::NOTIFYICONDATAW {
    use windows::Win32::UI::Shell::{NIF_ICON, NIF_MESSAGE, NIF_TIP, NOTIFYICONDATAW};
    use windows::Win32::UI::WindowsAndMessaging::{IDI_APPLICATION, LoadIconW};
    use windows::core::PCWSTR;
    // The app's own icon (resource 1) if embedded, else the standard application icon.
    let module = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(PCWSTR::null()) }.ok();
    let icon = unsafe { LoadIconW(module.map(|m| m.into()), PCWSTR(std::ptr::without_provenance::<u16>(1)) /* MAKEINTRESOURCE(1) */) }.or_else(|_| unsafe { LoadIconW(None, IDI_APPLICATION) }).unwrap_or_default();
    let mut d = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..Default::default()
    };
    for (i, c) in "Nocturnal Agents".encode_utf16().enumerate() {
        d.szTip[i] = c;
    }
    d
}

#[cfg(windows)]
unsafe fn add_icon(hwnd: HWND) -> Result<(), String> {
    use windows::Win32::UI::Shell::{NIM_ADD, Shell_NotifyIconW};
    let d = icon_data(hwnd);
    if unsafe { Shell_NotifyIconW(NIM_ADD, &d) }.as_bool() { Ok(()) } else { Err("Shell_NotifyIcon failed".into()) }
}

#[cfg(windows)]
fn menu(hwnd: HWND) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, MF_CHECKED, MF_SEPARATOR, MF_STRING, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    };
    use windows::core::w;
    let Ok(m) = (unsafe { CreatePopupMenu() }) else { return };
    unsafe {
        let _ = AppendMenuW(m, MF_STRING, 1, w!("Screen off"));
        let _ = AppendMenuW(m, MF_STRING, 5, w!("Lock"));
        let tick = if LOCK_SCREEN_OFF.load(std::sync::atomic::Ordering::Relaxed) { MF_CHECKED } else { MF_STRING };
        let _ = AppendMenuW(m, MF_STRING | tick, 6, w!("Turn the screen off when locking"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(m, MF_STRING, 2, w!("Restore everything"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(m, MF_STRING, 3, w!("Open"));
        let _ = AppendMenuW(m, MF_STRING, 4, w!("Exit"));
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(hwnd); // so the menu closes when clicking elsewhere
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None).0;
        let _ = DestroyMenu(m);
        match cmd {
            1 => send(TrayCmd::ScreenOff),
            2 => send(TrayCmd::RestoreAll),
            3 => send(TrayCmd::Open),
            4 => send(TrayCmd::Exit),
            5 => send(TrayCmd::Lock),
            6 => send(TrayCmd::ToggleLockScreenOff),
            _ => {}
        }
    }
}

#[cfg(windows)]
extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use windows::Win32::UI::Shell::{NIM_DELETE, Shell_NotifyIconW};
    use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, PostQuitMessage, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP};
    if msg == WM_TRAY {
        match (lp.0 & 0xFFFF) as u32 {
            WM_LBUTTONUP | NIN_BALLOONUSERCLICK => send(TrayCmd::Open),
            WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd),
            _ => {}
        }
        return LRESULT(0);
    }
    if msg == WM_OPEN {
        send(TrayCmd::Open);
        return LRESULT(0);
    }
    if TASKBAR_CREATED.get() == Some(&msg) {
        let _ = unsafe { add_icon(hwnd) }; // Explorer restarted: put the icon back
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        let d = icon_data(hwnd);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &d);
            PostQuitMessage(0);
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

#[cfg(target_os = "linux")]
struct LinuxTray {
    lock_screen_off: bool,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for LinuxTray {
    fn id(&self) -> String { "nocturnal-agents".into() }
    fn title(&self) -> String { "Nocturnal Agents".into() }
    fn icon_name(&self) -> String { self.id() }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let data = include_bytes!("../assets/icon-64.rgba").chunks_exact(4).flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
        vec![ksni::Icon { width: 64, height: 64, data }]
    }
    fn activate(&mut self, _: i32, _: i32) { send(TrayCmd::Open); }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{CheckmarkItem, StandardItem};
        let item = |label: &str, cmd| StandardItem { label: label.into(), activate: Box::new(move |_: &mut Self| send(cmd)), ..Default::default() }.into();
        vec![
            item("Screen off", TrayCmd::ScreenOff),
            item("Lock", TrayCmd::Lock),
            CheckmarkItem { label: "Turn the screen off when locking".into(), checked: self.lock_screen_off, activate: Box::new(|_| send(TrayCmd::ToggleLockScreenOff)), ..Default::default() }.into(),
            ksni::MenuItem::Separator,
            item("Restore everything", TrayCmd::RestoreAll),
            ksni::MenuItem::Separator,
            item("Open", TrayCmd::Open),
            item("Exit", TrayCmd::Exit),
        ]
    }
}

#[cfg(target_os = "linux")]
static HANDLE: OnceLock<ksni::blocking::Handle<LinuxTray>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn socket_path() -> Result<std::path::PathBuf, String> {
    std::env::var_os("XDG_RUNTIME_DIR").map(|p| std::path::PathBuf::from(p).join("nocturnal-agents.sock")).ok_or("XDG_RUNTIME_DIR is not set".into())
}

#[cfg(target_os = "linux")]
pub fn start(tx: Sender<TrayCmd>, wake: Wake) -> Result<(), String> {
    use ksni::blocking::TrayMethods;
    TO_APP.set(Mutex::new((tx, wake))).map_err(|_| "tray already started".to_string())?;
    let path = socket_path()?;
    let _ = std::fs::remove_file(&path); // this process holds the app lock
    let listener = std::os::unix::net::UnixListener::bind(path).map_err(|e| e.to_string())?;
    std::thread::Builder::new().name("tray-socket".into()).spawn(move || {
        for connection in listener.incoming() {
            if connection.is_ok() { send(TrayCmd::Open); }
        }
    }).map_err(|e| e.to_string())?;
    let handle = LinuxTray { lock_screen_off: LOCK_SCREEN_OFF.load(std::sync::atomic::Ordering::Relaxed) }.assume_sni_available(true).spawn().map_err(|e| e.to_string())?;
    HANDLE.set(handle).map_err(|_| "tray already started".into())
}

#[cfg(target_os = "linux")]
pub fn remove() {
    if let Some(handle) = HANDLE.get() {
        handle.shutdown().wait();
    }
}

#[cfg(target_os = "linux")]
pub fn ask_running_instance_to_open() -> bool {
    socket_path().is_ok_and(|path| std::os::unix::net::UnixStream::connect(path).is_ok())
}

#[cfg(target_os = "linux")]
pub fn notify(title: &str, text: &str) {
    let (title, text) = (title.to_owned(), text.to_owned());
    std::thread::spawn(move || {
        let mut cmd = std::process::Command::new("notify-send");
        cmd.args(["--app-name=Nocturnal Agents", "--icon=nocturnal-agents", "--action=default=Open", "--", &title, &text]);
        nocturnal_core::tied::end_with_app(&mut cmd); // it waits for the click as long as the notification is listed
        match cmd.output() {
            Ok(out) if out.status.success() => if String::from_utf8_lossy(&out.stdout).trim() == "default" { send(TrayCmd::Open) },
            _ => show(&title, &text), // not installed, or older than 0.8: no actions
        }
    });
}

/// A notification without a click.
#[cfg(target_os = "linux")]
pub fn show(title: &str, text: &str) {
    use nocturnal_core::bus::{Bus, Object, Value};
    const DESKTOP: Object = Object { bus: Bus::Session, service: "org.freedesktop.Notifications", path: "/org/freedesktop/Notifications", interface: "org.freedesktop.Notifications" };
    let hints = std::collections::HashMap::<&str, Value>::new();
    let _: Result<u32, _> = DESKTOP.call("Notify", &("Nocturnal Agents", 0_u32, "nocturnal-agents", title, text, Vec::<&str>::new(), hints, -1_i32));
}
