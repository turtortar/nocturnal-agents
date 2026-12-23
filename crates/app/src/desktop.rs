//! Windows clipboard text. The UI library's own clipboard support would
//! add new crates; these are a few plain Windows calls. Clipboard text is never logged.

use eframe::egui;
#[cfg(windows)]
mod win {
use super::*;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};

const CF_UNICODETEXT: u32 = 13;

/// Closes the clipboard when dropped, so no path leaves it locked for other programs.
struct Open;

impl Open {
    fn new() -> Option<Open> {
        // Another program may hold it for a moment.
        (0..5).find_map(|i| {
            if i > 0 {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            unsafe { OpenClipboard(None) }.ok().map(|()| Open)
        })
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

fn read_text() -> Option<String> {
    let _open = Open::new()?;
    unsafe {
        let h = HGLOBAL(GetClipboardData(CF_UNICODETEXT).ok()?.0);
        let p = GlobalLock(h).cast::<u16>();
        if p.is_null() {
            return None;
        }
        // Never read past the block, even if the text is not terminated.
        let all = std::slice::from_raw_parts(p, GlobalSize(h) / 2);
        let text = String::from_utf16_lossy(all.split(|c| *c == 0).next().unwrap_or_default());
        let _ = GlobalUnlock(h);
        Some(text)
    }
}

fn write_text(text: &str) -> Option<()> {
    let wide: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain([0]).collect();
    let _open = Open::new()?;
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).ok()?;
        let p = GlobalLock(h).cast::<u16>();
        if p.is_null() {
            let _ = GlobalFree(Some(h));
            return None;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
        let _ = GlobalUnlock(h);
        if EmptyClipboard().and_then(|()| SetClipboardData(CF_UNICODETEXT, Some(HANDLE(h.0)))).is_err() {
            let _ = GlobalFree(Some(h));
            return None;
        }
    }
    Some(()) // Windows owns the block now
}

/// Keeps the UI library's in-app clipboard equal to the Windows one.
#[derive(Default)]
pub struct Clipboard {
    seq: Option<u32>,
    synced: Option<String>,
}

impl Clipboard {
    /// Call in every frame: text copied in another program becomes pasteable here.
    pub fn pull(&mut self, ctx: &egui::Context) {
        let seq = unsafe { GetClipboardSequenceNumber() };
        if self.seq == Some(seq) || !ctx.input(|i| i.focused) {
            return;
        }
        self.seq = Some(seq);
        // Empty when the clipboard holds no text, so an old text is not pasted instead.
        let text = read_text().unwrap_or_default();
        self.synced = Some(text.clone());
        ctx.copy_text(text);
    }

    /// Call with every frame's output: text copied here goes to Windows.
    pub fn push(&mut self, out: &egui::PlatformOutput) {
        for c in &out.commands {
            if let egui::OutputCommand::CopyText(t) = c
                && self.synced.as_ref() != Some(t)
                && write_text(t).is_some()
            {
                self.synced = Some(t.clone());
                self.seq = Some(unsafe { GetClipboardSequenceNumber() });
            }
        }
    }
}


}
#[cfg(windows)]
pub use win::Clipboard;

#[cfg(target_os = "linux")]
#[derive(Default)]
pub struct Clipboard;

#[cfg(target_os = "linux")]
impl Clipboard {
    pub fn pull(&mut self, _: &egui::Context) {}
    pub fn push(&mut self, _: &egui::PlatformOutput) {}
}
