//! Which graphics the window is drawn with on Linux, where that differs from PC to PC. The choices are tried in order.
//! The window library can only start once in a process, so the next try is this same program started anew in its place:
//! same process, same place in the taskbar, only a moment later.

use nocturnal_core::sensors;
use std::os::unix::process::CommandExt;
use std::sync::atomic::{AtomicU32, Ordering};

const CHOICE: &str = "NOCTURNAL_AGENTS_GRAPHICS";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Graphics {
    /// Vulkan without the NVIDIA driver: on a laptop with two GPUs even looking at the NVIDIA one keeps it awake.
    Saving,
    Vulkan,
    /// For PCs without Vulkan, and for X servers that cannot show what it draws.
    OpenGl,
}

const ALL: [(Graphics, &str); 3] = [(Graphics::Saving, "saving"), (Graphics::Vulkan, "vulkan"), (Graphics::OpenGl, "opengl")];

fn parse(name: &str) -> Option<Graphics> {
    ALL.iter().find(|(_, n)| *n == name).map(|(g, _)| *g)
}

/// What this process uses. The user can set the variable too.
pub fn now() -> Graphics {
    std::env::var(CHOICE).ok().and_then(|v| parse(&v)).unwrap_or(Graphics::Vulkan)
}

/// The NVIDIA GPU can stay asleep: there is another one, and no monitor hangs on the NVIDIA one.
fn can_save() -> bool {
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).unwrap_or_default().trim().to_owned();
    let shows = std::fs::read_dir("/sys/class/drm").into_iter().flatten().flatten().map(|e| e.path())
        .any(|p| read(p.join("status")) == "connected" && read(p.join("device/device/vendor")) == "0x10de");
    !shows && sensors::display_adapters().is_ok_and(|a| a.nvidia_present && a.present.iter().any(|id| !id.to_ascii_uppercase().contains("VEN_10DE")))
}

/// Call first thing: starts this program anew with the first choice for this PC, unless one is made already.
pub fn choose() {
    if std::env::var(CHOICE).ok().and_then(|v| parse(&v)).is_none() && can_save() {
        start(Graphics::Saving);
    }
}

/// Returns only if it could not be started.
fn start(g: Graphics) {
    let Ok(me) = std::env::current_exe() else { return };
    let name = ALL.iter().find(|a| a.0 == g).map_or("", |a| a.1);
    let mut again = std::process::Command::new(me);
    again.args(std::env::args_os().skip(1)).env(CHOICE, name);
    if g == Graphics::Saving { again.env("VK_LOADER_DRIVERS_DISABLE", "*nvidia*"); } else { again.env_remove("VK_LOADER_DRIVERS_DISABLE"); }
    let _ = again.exec();
}

/// Frames drawn. Graphics that managed a few are good; what fails after that is something else.
static DRAWN: AtomicU32 = AtomicU32::new(0);

pub fn drawn() {
    DRAWN.fetch_add(1, Ordering::Relaxed);
}

/// The window could not be made or drawn: on to the next choice. Returns if there is none left, or if it had worked.
pub fn try_next() {
    if DRAWN.load(Ordering::Relaxed) > 3 { return; }
    if let Some((g, _)) = ALL.iter().skip_while(|a| a.0 != now()).nth(1) {
        start(*g);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_are_known_by_their_name() {
        assert_eq!([parse("saving"), parse("vulkan"), parse("opengl"), parse("x")], [Some(Graphics::Saving), Some(Graphics::Vulkan), Some(Graphics::OpenGl), None]);
    }
}
