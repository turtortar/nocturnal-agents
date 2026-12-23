//! The sound while the screen is dark or the lid is shut. Only the output device's own volume changes:
//! programs keep playing, and what records the PC's sound still hears it where the device does the
//! volume itself (`recordings_hear_it`). The old volume is written down first, so the next start, the
//! watchdog and `restore` put it back after a crash.

use crate::config::{DarkSound, Settings};
use crate::log::{Level, log};
use crate::store::Store;
use crate::util::{Res, atomic_write};
use serde::{Deserialize, Serialize};

/// Volume 0..=1 and muted.
type Level01 = (f32, bool);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Saved {
    device: String,
    old: Level01,
    set: Level01,
}

fn read(store: &Store) -> Vec<Saved> {
    std::fs::read(store.path("state", "sound.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn write(store: &Store, list: &[Saved]) -> Res<()> {
    atomic_write(&store.dir("state")?.join("sound.json"), &serde_json::to_vec(list).map_err(|e| e.to_string())?)
}

/// Devices round the volume a little.
fn same(a: Level01, b: Level01) -> bool {
    a.1 == b.1 && (a.0 - b.0).abs() < 0.015
}

/// What the device gets: muting leaves its volume alone.
fn target(s: &Settings, old: Level01) -> Option<Level01> {
    match s.dark_sound {
        DarkSound::Unchanged => None,
        DarkSound::Muted => Some((old.0, true)),
        DarkSound::Volume => Some((s.dark_volume as f32 / 100.0, old.1)),
    }
}

/// The volume from before. One the user has changed meanwhile stays. A device that is unplugged now
/// is remembered for the next time.
pub fn undo(store: &Store) {
    let list = read(store);
    if list.is_empty() {
        return;
    }
    let left: Vec<Saved> = list.into_iter().filter(|s| !get(&s.device).is_ok_and(|now| !same(now, s.set) || set(&s.device, s.old).is_ok())).collect();
    if let Err(e) = write(store, &left) {
        log(store, Level::Warn, "sound_state_not_written", &e);
    }
}

fn change(store: &Store, s: &Settings) -> Res<()> {
    let device = default_device()?;
    let old = get(&device)?;
    let Some(new) = target(s, old).filter(|n| !same(*n, old)) else { return Ok(()) };
    let mut list = read(store);
    list.retain(|x| x.device != device);
    list.push(Saved { device: device.clone(), old, set: new });
    write(store, &list)?; // on record before it happens
    set(&device, new)
}

/// Follows the dark and the settings; acts only when something changes.
#[derive(Default)]
pub struct Sound {
    done: Option<(DarkSound, u32)>,
}

impl Sound {
    pub fn tick(&mut self, store: &Store, s: &Settings, dark: bool) {
        let want = (dark && s.dark_sound != DarkSound::Unchanged).then_some((s.dark_sound, s.dark_volume));
        if want == self.done {
            return;
        }
        undo(store);
        if want.is_some()
            && let Err(e) = change(store, s)
        {
            log(store, Level::Warn, "dark_sound_failed", &e);
        }
        self.done = want;
    }
}

/// On its own thread: COM must not be set up on the window's thread, which needs another kind of it.
#[cfg(windows)]
fn endpoint<T: Send>(device: Option<&str>, f: impl FnOnce(&windows::Win32::Media::Audio::IMMDevice, &windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume) -> windows::core::Result<T> + Send) -> Res<T> {
    use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    std::thread::scope(|scope| {
        let work = move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let d = match device {
                Some(id) => all.GetDevice(&windows::core::HSTRING::from(id))?,
                None => all.GetDefaultAudioEndpoint(eRender, eConsole)?,
            };
            f(&d, &d.Activate(CLSCTX_ALL, None)?)
        };
        scope.spawn(work).join().map_err(|_| "sound device: stopped".to_string())?.map_err(|e| format!("sound device: {e}"))
    })
}

#[cfg(windows)]
fn default_device() -> Res<String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    endpoint(None, |d, _| unsafe {
        let id = d.GetId()?;
        let text = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0.cast()));
        Ok(text)
    })
}

#[cfg(windows)]
fn get(device: &str) -> Res<Level01> {
    endpoint(Some(device), |_, v| unsafe { Ok((v.GetMasterVolumeLevelScalar()?, v.GetMute()?.as_bool())) })
}

#[cfg(windows)]
fn set(device: &str, to: Level01) -> Res<()> {
    endpoint(Some(device), |_, v| unsafe {
        v.SetMasterVolumeLevelScalar(to.0, std::ptr::null())?;
        v.SetMute(to.1, std::ptr::null())
    })
}

/// The device does volume and mute itself, behind the point where recordings listen.
#[cfg(windows)]
pub fn recordings_hear_it() -> bool {
    endpoint(None, |_, v| unsafe { v.QueryHardwareSupport() }).is_ok_and(|bits| bits & 3 == 3)
}

/// ponytail: whatever output is the default one now; another one chosen meanwhile is left alone by `undo`.
/// PipeWire's name for it, and PulseAudio's.
#[cfg(target_os = "linux")]
const PIPEWIRE: &str = "@DEFAULT_AUDIO_SINK@";
#[cfg(target_os = "linux")]
const PULSE: &str = "@DEFAULT_SINK@";

#[cfg(target_os = "linux")]
fn default_device() -> Res<String> {
    let pipewire = get(PIPEWIRE);
    if pipewire.is_ok() { return Ok(PIPEWIRE.into()); }
    // Without either, the message names the one most systems have.
    get(PULSE).or(pipewire).map(|_| PULSE.into())
}

#[cfg(target_os = "linux")]
fn get(device: &str) -> Res<Level01> {
    if device == PULSE {
        let ask = |what| crate::linux::run("pactl", &[what, device]);
        return parse_pactl(&ask("get-sink-volume")?, &ask("get-sink-mute")?).ok_or_else(|| "pactl: unexpected answer".into());
    }
    parse_wpctl(&crate::linux::run("wpctl", &["get-volume", device])?).ok_or_else(|| "wpctl: unexpected answer".into())
}

#[cfg(target_os = "linux")]
fn set(device: &str, to: Level01) -> Res<()> {
    if device == PULSE {
        crate::linux::run("pactl", &["set-sink-volume", device, &format!("{:.0}%", to.0 * 100.0)])?;
        return crate::linux::run("pactl", &["set-sink-mute", device, if to.1 { "1" } else { "0" }]).map(drop);
    }
    crate::linux::run("wpctl", &["set-volume", device, &format!("{:.2}", to.0)])?;
    crate::linux::run("wpctl", &["set-mute", device, if to.1 { "1" } else { "0" }]).map(drop)
}

/// PipeWire's recordings of an output come from before its volume. PulseAudio's may come from after it.
#[cfg(target_os = "linux")]
pub fn recordings_hear_it() -> bool {
    default_device().is_ok_and(|d| d == PIPEWIRE)
}

/// "Volume: 0.40 [MUTED]"
#[cfg(any(test, target_os = "linux"))]
fn parse_wpctl(text: &str) -> Option<Level01> {
    Some((text.trim().strip_prefix("Volume:")?.split_whitespace().next()?.parse().ok()?, text.contains("[MUTED]")))
}

/// "Volume: front-left: 26214 /  40% / -23.88 dB,   front-right: ..." and "Mute: no"
#[cfg(any(test, target_os = "linux"))]
fn parse_pactl(volume: &str, mute: &str) -> Option<Level01> {
    let percent: f32 = volume.split('/').nth(1)?.trim().strip_suffix('%')?.parse().ok()?;
    Some((percent / 100.0, mute.trim().strip_prefix("Mute:")?.trim() == "yes"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn muting_keeps_the_volume_and_a_volume_keeps_the_mute() {
        let s = |dark_sound| Settings { dark_sound, dark_volume: 30, ..Settings::default() };
        assert_eq!(target(&s(DarkSound::Unchanged), (0.5, false)), None);
        assert_eq!(target(&s(DarkSound::Muted), (0.5, false)), Some((0.5, true)));
        assert_eq!(target(&s(DarkSound::Volume), (0.5, true)), Some((0.3, true)));
        assert!(same((0.30, false), (0.31, false)) && !same((0.3, false), (0.3, true)) && !same((0.3, false), (0.4, false)));
        assert_eq!(parse_wpctl("Volume: 0.40 [MUTED]\n"), Some((0.4, true)));
        assert_eq!(parse_wpctl("Volume: 1.00"), Some((1.0, false)));
        assert_eq!(parse_pactl("Volume: front-left: 26214 /  40% / -23.88 dB,   front-right: 26214 /  40% / -23.88 dB\n        balance 0.00", "Mute: yes"), Some((0.4, true)));
        assert_eq!(parse_pactl("Volume: mono: 65536 / 100% / 0.00 dB", "Mute: no\n"), Some((1.0, false)));
    }

    /// Changes the real volume for a moment: run by hand (`--ignored`).
    #[test]
    #[ignore]
    fn live_the_volume_goes_down_and_comes_back() {
        let store = crate::store::temp_store("sound_live");
        let before = get(&default_device().unwrap()).unwrap();
        let mut sound = Sound::default();
        for s in [Settings { dark_sound: DarkSound::Muted, ..Settings::default() }, Settings { dark_sound: DarkSound::Volume, dark_volume: 0, ..Settings::default() }] {
            sound.tick(&store, &s, true);
            assert!(same(get(&default_device().unwrap()).unwrap(), target(&s, before).unwrap()));
        }
        undo(&store); // as after a crash
        assert!(same(get(&default_device().unwrap()).unwrap(), before) && read(&store).is_empty());
    }
}
