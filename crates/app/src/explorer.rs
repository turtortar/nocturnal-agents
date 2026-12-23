//! What Windows knows about a program file (icon, product name), which processes have a window, and
//! the few shell actions of the right-click menu. Nothing here changes anything.

use eframe::egui::{self, ColorImage, TextureHandle};
use nocturnal_core::procs::Proc;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
#[cfg(windows)]
use windows::Win32::Foundation::{HWND, LPARAM};
#[cfg(windows)]
use windows::core::{HSTRING, PCWSTR};

struct Look {
    icon: Option<TextureHandle>,
    title: Option<String>,
}

type Found = (String, Option<ColorImage>, Option<String>);

/// Icons and product names by path, read once each on a thread: some are slow to open.
#[derive(Default)]
pub struct Looks {
    known: HashMap<String, Option<Look>>,
    link: Option<(Sender<String>, Receiver<Found>)>,
}

impl Looks {
    /// Take in what the thread has found; call once per frame.
    pub fn collect(&mut self, ctx: &egui::Context) {
        let Some((_, rx)) = &self.link else { return };
        for (path, icon, title) in rx.try_iter() {
            let icon = icon.map(|i| ctx.load_texture(&path, i, egui::TextureOptions::LINEAR));
            self.known.insert(path, Some(Look { icon, title }));
        }
    }

    fn ask(&mut self, ctx: &egui::Context, path: &str) -> Option<&Look> {
        if !self.known.contains_key(path) {
            let (tx, _) = self.link.get_or_insert_with(|| {
                let (tx, asked) = channel::<String>();
                let (found, rx) = channel();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    #[cfg(windows)]
                    {
                        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
                        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                    }
                    for path in asked {
                        let (icon, title) = (icon_of(&path), title_of(&path));
                        if found.send((path, icon, title)).is_err() {
                            return;
                        }
                        ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    }
                });
                (tx, rx)
            });
            let _ = tx.send(path.to_string());
            self.known.insert(path.to_string(), None);
        }
        self.known.get(path).and_then(Option::as_ref)
    }

    pub fn icon(&mut self, ctx: &egui::Context, path: &str) -> Option<TextureHandle> {
        self.ask(ctx, path).and_then(|l| l.icon.clone())
    }

    /// The file was read and does not say which product it is.
    pub fn nameless(&mut self, ctx: &egui::Context, path: &str) -> bool {
        self.ask(ctx, path).is_some_and(|l| l.title.is_none())
    }

    /// "Google Chrome" for chrome.exe.
    pub fn title(&mut self, ctx: &egui::Context, path: &str) -> Option<String> {
        self.ask(ctx, path).and_then(|l| l.title.clone())
    }
}

/// The program's large icon.
#[cfg(windows)]
fn icon_of(path: &str) -> Option<ColorImage> {
    use windows::Win32::Graphics::Gdi::{BITMAP, GetObjectW, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, ReleaseDC};
    use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
    use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};
    let mut f = SHFILEINFOW::default();
    let ok = unsafe { SHGetFileInfoW(&HSTRING::from(path), FILE_FLAGS_AND_ATTRIBUTES(0), Some(&mut f), size_of::<SHFILEINFOW>() as u32, SHGFI_ICON | SHGFI_LARGEICON) };
    if ok == 0 || f.hIcon.is_invalid() {
        return None;
    }
    let mut info = ICONINFO::default();
    let (mut px, mut n) = (Vec::new(), 0);
    let read = unsafe { GetIconInfo(f.hIcon, &mut info) }.is_ok() && {
        // 32 pixels at 100 % scaling, more on a finer screen.
        let mut size = BITMAP::default();
        unsafe { GetObjectW(info.hbmColor.into(), size_of::<BITMAP>() as i32, Some((&raw mut size).cast())) };
        n = usize::try_from(size.bmWidth).unwrap_or(0).min(96); // list icons: never larger than 96 x 96
        px = vec![0u8; n * n * 4];
        let mut b = BITMAPINFO {
            // A negative height: the first row is the top one.
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: n as i32, biHeight: -(n as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        unsafe {
            let dc = GetDC(None);
            let lines = GetDIBits(dc, info.hbmColor, 0, n as u32, Some(px.as_mut_ptr().cast()), &mut b, DIB_RGB_COLORS);
            ReleaseDC(None, dc);
            let _ = DeleteObject(info.hbmColor.into());
            let _ = DeleteObject(info.hbmMask.into());
            n > 0 && lines == n as i32
        }
    };
    let _ = unsafe { DestroyIcon(f.hIcon) };
    if !read {
        return None;
    }
    let plain = px.iter().skip(3).step_by(4).all(|a| *a == 0); // an old icon without transparency
    for p in px.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        if plain {
            p[3] = 255;
        }
    }
    Some(ColorImage::from_rgba_unmultiplied([n, n], &px))
}

/// The file's description, as Task Manager shows it.
#[cfg(windows)]
fn title_of(path: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    let file = HSTRING::from(path);
    let size = unsafe { GetFileVersionInfoSizeW(&file, None) };
    if size == 0 || size > 1 << 20 {
        return None;
    }
    let mut data = vec![0u64; (size as usize).div_ceil(8)];
    unsafe { GetFileVersionInfoW(&file, None, size, data.as_mut_ptr().cast()) }.ok()?;
    let ask = |key: &str| -> Option<(*const u16, usize)> {
        let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
        let ok = unsafe { VerQueryValueW(data.as_ptr().cast(), &HSTRING::from(key), &mut p, &mut len) }.as_bool();
        let (from, end) = (data.as_ptr() as usize, data.as_ptr() as usize + size as usize);
        // Only what lies inside the block we own.
        (ok && len > 0 && p as usize >= from && (p as usize).is_multiple_of(2) && (p as usize) < end).then(|| (p.cast_const().cast::<u16>(), (end - p as usize) / 2))
    };
    let (p, room) = ask(r"\VarFileInfo\Translation")?;
    if room < 2 {
        return None;
    }
    let (lang, page) = unsafe { (*p, *p.add(1)) };
    let (p, room) = ask(&format!(r"\StringFileInfo\{lang:04x}{page:04x}\FileDescription"))?;
    let text = unsafe { std::slice::from_raw_parts(p, room.min(200)) };
    let text = String::from_utf16_lossy(text.split(|c| *c == 0).next().unwrap_or_default());
    Some(text.trim().to_string()).filter(|t| !t.is_empty())
}

/// Processes with a window the user can see (as the taskbar would list it).
#[cfg(windows)]
pub fn with_window(_: &[Proc]) -> HashSet<u32> {
    windows(false).into_iter().map(|w| w.0).collect()
}

/// A title that says its document has changes that are not saved: "*notes.txt - Notepad",
/// "● main.rs - Visual Studio Code", "Blender* [a.blend]", "Untitled (Unsaved)".
/// ponytail: by the title alone, so an app that marks changes nowhere in it (Word) is not seen.
pub fn looks_unsaved(title: &str) -> bool {
    let t = title.trim();
    let lower = t.to_lowercase();
    t.starts_with(['*', '●', '•']) || t.split_whitespace().any(|w| w.strip_suffix('*').and_then(|s| s.chars().last()).is_some_and(|c| c.is_alphanumeric() || ")]".contains(c))) || lower.contains("unsaved") || lower.contains("(modified)")
}

/// The windows the taskbar would list: (process, title; "" unless `titles`).
#[cfg(windows)]
pub fn windows(titles: bool) -> Vec<(u32, String)> {
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongW, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, WS_EX_TOOLWINDOW};
    struct Found {
        titles: bool,
        out: Vec<(u32, String)>,
    }
    unsafe extern "system" fn each(h: HWND, found: LPARAM) -> windows::core::BOOL {
        unsafe {
            // The cheap checks first: most windows are hidden.
            if !IsWindowVisible(h).as_bool() || GetWindowTextLengthW(h) == 0 || GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) || GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
                return true.into();
            }
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
            if cloaked == 0 {
                let f = &mut *(found.0 as *mut Found);
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let title = if f.titles {
                    let mut buf = [0u16; 512];
                    let n = usize::try_from(GetWindowTextW(h, &mut buf)).unwrap_or(0).min(buf.len());
                    String::from_utf16_lossy(&buf[..n])
                } else {
                    String::new()
                };
                f.out.push((pid, title));
            }
        }
        true.into()
    }
    let mut found = Found { titles, out: Vec::new() };
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut found as isize)) };
    found.out
}

#[cfg(windows)]
fn open(verb: &str, file: &str, args: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let (verb, file, args) = (HSTRING::from(verb), HSTRING::from(file), HSTRING::from(args));
    let r = unsafe { ShellExecuteW(None, &verb, &file, &args, PCWSTR::null(), SW_SHOWNORMAL) };
    if r.0 as usize > 32 { Ok(()) } else { Err("Windows could not open it".into()) }
}

/// The folder, with the file marked. A path cannot hold quotation marks, so this is one argument.
#[cfg(windows)]
pub fn reveal(path: &str) -> Result<(), String> {
    open("open", "explorer.exe", &format!("/select,\"{path}\""))
}

/// The browser searches for the program's name; nothing else leaves the PC.
#[cfg(windows)]
pub fn search(name: &str) -> Result<(), String> {
    open("open", &search_url(name), "")
}

fn search_url(name: &str) -> String {
    let safe: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b == b'.' || b == b'-' { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
    format!("https://www.google.com/search?q={safe}")
}

#[cfg(windows)]
pub fn start_explorer() -> Result<(), String> {
    open("open", "explorer.exe", "")
}

/// Windows' own properties window of the file.
#[cfg(windows)]
pub fn properties(path: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::{SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW};
    let (verb, file) = (HSTRING::from("properties"), HSTRING::from(path));
    let mut i = SHELLEXECUTEINFOW { cbSize: size_of::<SHELLEXECUTEINFOW>() as u32, fMask: SEE_MASK_INVOKEIDLIST, lpVerb: PCWSTR(verb.as_ptr()), lpFile: PCWSTR(file.as_ptr()), nShow: 1, ..Default::default() };
    unsafe { ShellExecuteExW(&mut i) }.map_err(|e| format!("Windows could not show the properties: {e}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    #[test]
    #[cfg(windows)]
    fn windows_programs_have_an_icon_and_a_name() {
        let path = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("explorer.exe").to_string_lossy().to_string();
        let icon = super::icon_of(&path).unwrap();
        assert!(icon.pixels().iter().any(|p| p.a() == 255) && icon.pixels().iter().any(|p| p.a() == 0), "a picture with transparent corners");
        assert!(super::title_of(&path).is_some());
        assert!(super::icon_of(r"C:\none\x.exe").is_none() && super::title_of(r"C:\none\x.exe").is_none());
    }

    #[test]
    fn titles_that_say_their_changes_are_not_saved() {
        for t in ["*notes.txt - Notepad", "● main.rs - app - Visual Studio Code", "Blender* [C:\\a.blend]", "scene.rbxl* - Roblox Studio", "Untitled (Unsaved) - Paint", "report (Modified)"] {
            assert!(super::looks_unsaved(t), "{t}");
        }
        for t in ["notes.txt - Notepad", "3 * 4 = 12 - Calculator", "Inbox - Mail", "C:\\Windows\\*"] {
            assert!(!super::looks_unsaved(t), "{t}");
        }
    }

    #[test]
    fn a_search_holds_only_the_name() {
        assert_eq!(super::search_url("my app&x=1.exe"), "https://www.google.com/search?q=my%20app%26x%3D1.exe");
    }
}

#[cfg(any(test, target_os = "linux"))]
#[derive(Debug, PartialEq, Eq)]
struct DesktopEntry {
    exe: String,
    name: String,
    icon: String,
    class: String,
}

/// NoDisplay entries still describe programs running in the background.
#[cfg(any(test, target_os = "linux"))]
fn parse_desktop(text: &str) -> Option<DesktopEntry> {
    let mut in_entry = false;
    let (mut name, mut icon, mut exec, mut class) = ("", "", "", "");
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
        } else if in_entry {
            if let Some(s) = line.strip_prefix("Name=") { name = s; }
            if let Some(s) = line.strip_prefix("Icon=") { icon = s; }
            if let Some(s) = line.strip_prefix("Exec=") { exec = s; }
            if let Some(s) = line.strip_prefix("StartupWMClass=") { class = s; }
        }
    }
    // ponytail: simple Exec quoting, without field code or escape expansion.
    let mut words = Vec::new();
    let (mut word, mut quoted) = (String::new(), false);
    for c in exec.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => { if !word.is_empty() { words.push(std::mem::take(&mut word)); } }
            c => word.push(c),
        }
    }
    if quoted { return None; }
    if !word.is_empty() { words.push(word); }
    let mut words = words.iter();
    let first = words.next()?;
    let file = if first.rsplit('/').next() == Some("env") { words.find(|w| !w.contains('='))? } else { first };
    let exe = file.rsplit('/').next()?.to_owned();
    Some(DesktopEntry { exe, name: name.into(), icon: icon.into(), class: class.into() })
}

#[cfg(target_os = "linux")]
fn entry_for(path: &str) -> Option<&'static DesktopEntry> {
    static ENTRIES: std::sync::OnceLock<Vec<DesktopEntry>> = std::sync::OnceLock::new();
    let entries = ENTRIES.get_or_init(|| {
        let home = std::env::var_os("XDG_DATA_HOME").filter(|p| !p.is_empty()).map(std::path::PathBuf::from).unwrap_or_else(|| nocturnal_core::util::home().join(".local/share"));
        let dirs = data_dirs(home).into_iter().map(|d| d.join("applications"));
        dirs.filter_map(|p| std::fs::read_dir(p).ok()).flatten().flatten().filter_map(|e| {
            let p = e.path();
            if p.extension()?.to_str()? != "desktop" { return None; }
            parse_desktop(&std::fs::read_to_string(p).ok()?)
        }).collect()
    });
    best_entry(entries, path)
}

/// Where programs keep their entries and icons, the user's own first.
#[cfg(target_os = "linux")]
fn data_dirs(home: std::path::PathBuf) -> Vec<std::path::PathBuf> {
    let system = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut dirs = vec![home.clone(), home.join("flatpak/exports/share")];
    dirs.extend(std::env::split_paths(&system).filter(|p| p.is_absolute()));
    // Not every session names these.
    for more in ["/usr/share", "/var/lib/flatpak/exports/share", "/var/lib/snapd/desktop"] {
        if !dirs.iter().any(|d| d.as_os_str() == more) { dirs.push(more.into()); }
    }
    dirs
}

/// By the program file; else by the window class ("com.t3tools.T3Code" for t3code); else by the folder it is in, when a
/// start script has another name ("brave-origin" for /opt/brave-origin-bin/brave).
#[cfg(any(test, target_os = "linux"))]
fn best_entry<'a>(entries: &'a [DesktopEntry], path: &str) -> Option<&'a DesktopEntry> {
    let (folders, exe) = path.rsplit_once('/')?;
    entries.iter().find(|e| e.exe == exe)
        .or_else(|| entries.iter().find(|e| e.class.rsplit('.').next().is_some_and(|c| c.eq_ignore_ascii_case(exe))))
        .or_else(|| folders.rsplit('/').find_map(|f| entries.iter().find(|e| e.exe.len() > 3 && f.strip_prefix(e.exe.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('-')))))
}

#[cfg(target_os = "linux")]
fn title_of(path: &str) -> Option<String> {
    let e = entry_for(path)?;
    (!e.name.is_empty()).then(|| e.name.clone())
}

#[cfg(target_os = "linux")]
fn icon_of(path: &str) -> Option<ColorImage> {
    use std::path::{Path, PathBuf};
    let icon = &entry_for(path)?.icon;
    if icon.is_empty() { return None; }
    let mut paths = Vec::new();
    if Path::new(icon).is_absolute() {
        paths.push(PathBuf::from(icon));
    } else {
        let roots: Vec<PathBuf> = data_dirs(nocturnal_core::util::home().join(".local/share")).into_iter().map(|d| d.join("icons/hicolor")).collect();
        for root in &roots {
            for size in [64, 48, 96, 128, 256, 32] {
                paths.push(root.join(format!("{size}x{size}/apps/{icon}.png")));
            }
        }
        paths.push(PathBuf::from(format!("/usr/share/pixmaps/{icon}.png")));
        for root in &roots { paths.push(root.join(format!("scalable/apps/{icon}.svg"))); }
        // The icons of the desktops' own programs are in their themes.
        paths.push(PathBuf::from(format!("/usr/share/icons/breeze/apps/48/{icon}.svg")));
        for theme in ["Adwaita", "Yaru", "Papirus", "Mint-Y", "mate", "elementary"] {
            for place in ["48x48/apps", "scalable/apps", "apps/48"] {
                for kind in ["png", "svg"] { paths.push(PathBuf::from(format!("/usr/share/icons/{theme}/{place}/{icon}.{kind}"))); }
            }
        }
    }
    for path in paths.into_iter().filter(|p| p.is_file()) {
        let img = if path.extension().and_then(|s| s.to_str()) == Some("svg") {
            let Ok(out) = std::process::Command::new("rsvg-convert").args(["-w", "64", "-h", "64"]).arg(&path).output() else { continue };
            if !out.status.success() { continue; }
            image::load_from_memory(&out.stdout)
        } else {
            image::open(&path)
        };
        let Ok(img) = img else { continue };
        let (w, h) = (img.width(), img.height());
        let pixels = if w.max(h) > 96 {
            image::imageops::thumbnail(&img, (u64::from(w) * 96 / u64::from(w.max(h))).max(1) as u32, (u64::from(h) * 96 / u64::from(w.max(h))).max(1) as u32)
        } else {
            img.to_rgba8()
        };
        return Some(ColorImage::from_rgba_unmultiplied([pixels.width() as usize, pixels.height() as usize], pixels.as_raw()));
    }
    None
}

#[cfg(any(test, target_os = "linux"))]
fn parse_app_cgroup(text: &str) -> bool {
    text.lines().any(|line| {
        let Some(path) = line.splitn(3, ':').nth(2) else { return false };
        let unit = path.rsplit('/').next().unwrap_or_default();
        path.contains("/app.slice/") && unit.starts_with("app-") && (unit.ends_with(".scope") || unit.ends_with(".service")) && !unit.contains("@autostart")
    })
}

#[cfg(target_os = "linux")]
pub fn with_window(all: &[Proc]) -> HashSet<u32> {
    // A program keeps its unit: asked once, and again only while it is so new that the desktop may still be moving it there.
    static KNOWN: std::sync::Mutex<Option<HashMap<(u32, u64), bool>>> = std::sync::Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let before = known.take().unwrap_or_default();
    let newest = all.iter().map(|p| p.created).max().unwrap_or_default();
    let now: HashMap<_, _> = all.iter().map(|p| {
        let id = (p.pid, p.created);
        let old = newest.saturating_sub(p.created) > 100_000_000; // 10 s
        (id, before.get(&id).copied().filter(|_| old).unwrap_or_else(|| in_app_unit(p.pid)))
    }).collect();
    let mut out: HashSet<u32> = now.iter().filter(|(_, w)| **w).map(|(id, _)| id.0).collect();
    *known = Some(now);
    out.extend(nocturnal_core::x11::window_owners());
    out
}

/// ponytail: an app unit can also contain processes with no visible window. Desktops that do not sort their programs into
/// units are asked through the X server instead.
#[cfg(target_os = "linux")]
fn in_app_unit(pid: u32) -> bool {
    // Start scripts and crash helpers live in the app's unit too, but never show anything.
    let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) else { return false };
    let helper = exe.file_name().and_then(|n| n.to_str()).is_none_or(|n| matches!(n, "bash" | "cat" | "chrome_crashpad_handler"));
    !helper && std::fs::read_to_string(format!("/proc/{pid}/cgroup")).is_ok_and(|c| parse_app_cgroup(&c))
}

#[cfg(target_os = "linux")]
use nocturnal_core::bus::{Bus, Object, OwnedStructure, Value};
/// KWin's window search, the one behind KDE's own search box.
#[cfg(target_os = "linux")]
const KWIN: Object = Object { bus: Bus::Session, service: "org.kde.KWin", path: "/WindowsRunner", interface: "org.kde.krunner1" };

#[cfg(target_os = "linux")]
pub fn windows(_titles: bool) -> Vec<(u32, String)> {
    // ponytail: other Wayland desktops tell no program about the windows, so only those that still use X are seen there.
    if !KWIN.exists() { return nocturnal_core::x11::windows(); }
    let mut found = HashSet::new();
    for query in ["*", "●", "•", "unsaved", "modified"] {
        let Ok(answer) = KWIN.call::<OwnedStructure>("Match", &(query,)) else { return Vec::new() };
        // A list of (id, title, ...).
        let Some(Value::Array(rows)) = answer.0.fields().first() else { return Vec::new() };
        found.extend(rows.iter().filter_map(|row| match row {
            Value::Structure(row) => <&str>::try_from(row.fields().get(1)?).ok().map(str::to_owned),
            _ => None,
        }));
    }
    found.into_iter().map(|t| (0, t)).collect()
}

#[cfg(target_os = "linux")]
fn file_action(method: &str, path: &str) -> Result<(), String> {
    let safe: String = path.bytes().map(|b| if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
    let uri = format!("file://{safe}");
    Object { bus: Bus::Session, service: "org.freedesktop.FileManager1", path: "/org/freedesktop/FileManager1", interface: "org.freedesktop.FileManager1" }.call(method, &(&[uri][..], ""))
}

#[cfg(target_os = "linux")]
pub fn reveal(path: &str) -> Result<(), String> { file_action("ShowItems", path) }

#[cfg(target_os = "linux")]
pub fn properties(path: &str) -> Result<(), String> { file_action("ShowItemProperties", path) }

#[cfg(target_os = "linux")]
pub fn search(name: &str) -> Result<(), String> {
    // The browser may use the NVIDIA GPU: only this app hides it from itself (graphics.rs).
    let mut child = std::process::Command::new("xdg-open").arg(search_url(name)).env_remove("VK_LOADER_DRIVERS_DISABLE").spawn().map_err(|e| e.to_string())?;
    std::thread::spawn(move || { let _ = child.wait(); });
    Ok(())
}

/// Only Plasma is started again: nothing else has a name of its own for that.
#[cfg(target_os = "linux")]
pub fn start_explorer() -> Result<(), String> {
    nocturnal_core::sensors::run_with_timeout("systemctl", &["--user", "restart", "plasma-plasmashell.service"], std::time::Duration::from_secs(5)).map(drop)
}

#[cfg(test)]
mod linux_parser_tests {
    use super::*;

    #[test]
    fn desktop_entry_uses_first_program_and_keeps_hidden_entries() {
        let entry = parse_desktop("[Desktop Entry]\nName=Editor\nIcon=edit\nNoDisplay=true\nExec=env FOO=bar \"/opt/My App/editor\" %U\n[Desktop Action New]\nName=Other\nExec=other");
        assert_eq!(entry, Some(DesktopEntry { exe: "editor".into(), name: "Editor".into(), icon: "edit".into(), class: String::new() }));
        assert!(parse_desktop("[Desktop Action New]\nExec=other").is_none());
    }

    #[test]
    fn a_program_behind_a_start_script_still_has_its_name() {
        let e = |exe: &str, class: &str| DesktopEntry { exe: exe.into(), name: String::new(), icon: String::new(), class: class.into() };
        let all = [e("kate", ""), e("brave-origin", ""), e("T3.AppImage", "com.t3tools.T3Code")];
        let find = |p: &str| best_entry(&all, p).map(|e| e.exe.as_str());
        assert_eq!([find("/usr/bin/kate"), find("/opt/brave-origin-bin/brave"), find("/tmp/.mount_x/t3code"), find("/usr/bin/other")], [Some("kate"), Some("brave-origin"), Some("T3.AppImage"), None]);
    }

    #[test]
    fn kde_app_cgroup() {
        assert!(parse_app_cgroup("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.kde.dolphin-123.scope"));
        assert!(parse_app_cgroup("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.kde.kate.service"));
        assert!(!parse_app_cgroup("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.foo@autostart.service"));
        assert!(!parse_app_cgroup("0::/user.slice/app-foo.scope"));
        assert!(parse_app_cgroup("0::/user.slice/app.slice/app-foo:bar.scope"));
    }
}
