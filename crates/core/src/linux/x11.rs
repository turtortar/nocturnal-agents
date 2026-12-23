//! What only an X server knows: the power state of the monitors and the open windows with their processes. On a Wayland
//! desktop it knows the windows of the programs that still use X, and nothing about the monitors.

use crate::util::Res;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use x11rb::connection::Connection;
use x11rb::protocol::dpms::{ConnectionExt as _, DPMSMode};
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

/// The whole desktop is X11, not only some of its programs.
pub fn session() -> bool {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    set("DISPLAY") && !set("WAYLAND_DISPLAY") && std::env::var("XDG_SESSION_TYPE").as_deref() != Ok("wayland")
}

struct Server {
    connection: RustConnection,
    root: Window,
    atoms: [Atom; ATOMS.len()],
}

const ATOMS: [&str; 6] = ["_NET_CLIENT_LIST", "_NET_WM_PID", "_NET_WM_NAME", "UTF8_STRING", "_NET_WM_STATE", "_NET_WM_STATE_SKIP_TASKBAR"];

type Broken = Box<dyn std::error::Error>;

impl Server {
    fn open() -> Result<Server, Broken> {
        let (connection, screen) = x11rb::connect(None)?;
        let root = connection.setup().roots.get(screen).ok_or("no screen")?.root;
        let asked: Vec<_> = ATOMS.iter().map(|a| connection.intern_atom(false, a.as_bytes())).collect::<Result<_, _>>()?;
        let mut atoms = [0; ATOMS.len()];
        for (atom, answer) in atoms.iter_mut().zip(asked) { *atom = answer.reply()?.atom; }
        Ok(Server { connection, root, atoms })
    }
}

/// One connection, kept open, and opened again when the server went away.
fn ask<T>(what: impl Fn(&Server) -> Result<T, Broken>) -> Res<T> {
    static OPEN: Mutex<Option<Server>> = Mutex::new(None);
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) { return Err("there is no X server".into()); }
    let mut open = OPEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(answer) = open.as_ref().and_then(|s| what(s).ok()) { return Ok(answer); }
    let server = open.insert(Server::open().map_err(|e| format!("X server: {e}"))?);
    let answer = what(server).map_err(|e| format!("X server: {e}"));
    if answer.is_err() { *open = None; }
    answer
}

/// The monitors are off, in standby or suspended. `None`: this server cannot say.
pub fn monitors_off() -> Option<bool> {
    ask(|s| {
        let now = s.connection.dpms_info()?.reply()?;
        Ok(now.state && now.power_level != DPMSMode::ON)
    }).ok()
}

/// Turns the monitors off until the next input. True: the server's power saving was switched off, and `saving_off`
/// has to put that back afterwards.
pub fn turn_off() -> Res<bool> {
    ask(|s| {
        if !s.connection.dpms_capable()?.reply()?.capable { return Err("the monitors cannot be turned off".into()); }
        let was_off = !s.connection.dpms_info()?.reply()?.state;
        s.connection.dpms_enable()?.check()?;
        s.connection.dpms_force_level(DPMSMode::OFF)?.check()?;
        Ok(was_off)
    })
}

pub fn saving_off() {
    let _ = ask(|s| Ok(s.connection.dpms_disable()?.check()?));
}

/// The windows a taskbar would list: (process, title).
pub fn windows() -> Vec<(u32, String)> {
    ask(|s| {
        let [list, pid, name, utf8, state, skip] = s.atoms;
        let get = |window, property, kind: Atom, words| s.connection.get_property(false, window, property, kind, 0, words);
        let windows: Vec<Window> = get(s.root, list, AtomEnum::WINDOW.into(), 4096)?.reply()?.value32().map(Iterator::collect).unwrap_or_default();
        // All questions first, then all answers: one trip to the server instead of four for every window.
        let asked: Vec<_> = windows.into_iter().map(|w| {
            Ok::<_, x11rb::errors::ConnectionError>((get(w, pid, AtomEnum::CARDINAL.into(), 1)?, get(w, name, utf8, 128)?, get(w, AtomEnum::WM_NAME.into(), AtomEnum::ANY.into(), 128)?, get(w, state, AtomEnum::ATOM.into(), 32)?))
        }).collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for (pid, name, old_name, state) in asked {
            // A window that closed meanwhile has no answers.
            let (Ok(pid), Ok(name), Ok(old_name), Ok(state)) = (pid.reply(), name.reply(), old_name.reply(), state.reply()) else { continue };
            if state.value32().is_some_and(|mut all| all.any(|a| a == skip)) { continue; }
            let title = if name.value.is_empty() { old_name.value } else { name.value };
            out.push((pid.value32().and_then(|mut v| v.next()).unwrap_or(0), String::from_utf8_lossy(&title).into_owned()));
        }
        Ok(out)
    }).unwrap_or_default()
}

/// The processes that have such a window.
pub fn window_owners() -> HashSet<u32> {
    windows().into_iter().map(|w| w.0).filter(|p| *p != 0).collect()
}

/// An X server that can turn the monitors off. Asked once: it does not change while the desktop runs.
pub fn can_turn_off() -> bool {
    static CAN: OnceLock<bool> = OnceLock::new();
    *CAN.get_or_init(|| session() && ask(|s| Ok(s.connection.dpms_capable()?.reply()?.capable)).unwrap_or(false))
}
