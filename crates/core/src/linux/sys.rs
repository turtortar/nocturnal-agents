use super::bus::{Bus, Object};
use super::{desktop, read};
use crate::changes::{BALANCED, LIDACTION, STANDBYIDLE, PROCTHROTTLEMAX, PROCTHROTTLEMAX1, PERFBOOSTMODE, VIDEONORMALLEVEL, RUN_KEY};
use crate::store::{Store, Qos, xdg_dir};
use crate::sys::{RealSystem, System};
use crate::util::{Guid, Res, atomic_write, fnv1a64, new_run_id};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use zbus::zvariant::OwnedValue;

const PROFILES: [(Guid, &str, &str); 3] = [
    (Guid::parse_const("a1841308-3541-4fab-bc81-f71556f20b4a"), "power-saver", "Power saver"),
    (BALANCED, "balanced", "Balanced"),
    (Guid::parse_const("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c"), "performance", "Performance"),
];
/// Its newer name and its older one. TuneD answers to both.
const DAEMONS: [Object; 2] = [
    Object { bus: Bus::System, service: "org.freedesktop.UPower.PowerProfiles", path: "/org/freedesktop/UPower/PowerProfiles", interface: "org.freedesktop.UPower.PowerProfiles" },
    Object { bus: Bus::System, service: "net.hadess.PowerProfiles", path: "/net/hadess/PowerProfiles", interface: "net.hadess.PowerProfiles" },
];

/// The profile now, and the service that says so.
fn daemon() -> Option<(Object, String)> {
    DAEMONS.iter().find_map(|d| Some((*d, d.get("ActiveProfile").ok()?)))
}

fn profile() -> String {
    daemon().map_or_else(|| "balanced".into(), |d| d.1)
}

/// A PC without the daemon has no profiles to set.
fn set_profile(value: &str) -> Res<()> {
    match daemon() {
        Some((daemon, now)) if now != value => daemon.set("ActiveProfile", value),
        _ => Ok(()),
    }
}

fn base_plans() -> Vec<(Guid, String)> {
    let profiles = DAEMONS.iter().find_map(|d| d.get::<Vec<HashMap<String, OwnedValue>>>("Profiles").ok());
    PROFILES.iter().filter(|(_, p, _)| {
        profiles.as_ref().map_or(*p == "balanced", |list| list.iter().any(|v| v.get("Profile").and_then(|v| <&str>::try_from(v).ok()) == Some(*p)))
    }).map(|(g, _, n)| (*g, (*n).into())).collect()
}

fn profile_name(guid: Guid) -> Res<&'static str> {
    PROFILES.iter().find(|(g, _, _)| *g == guid).map(|(_, p, _)| *p).ok_or_else(|| format!("unknown plan {guid}"))
}

#[derive(Clone, Serialize, Deserialize)]
struct CopyPlan {
    guid: Guid,
    name: String,
    source: Guid,
    settings: BTreeMap<String, u32>,
}

#[derive(Default, Serialize, Deserialize)]
struct Plans {
    active: Option<Guid>,
    copies: Vec<CopyPlan>,
    saved: BTreeMap<String, (String, String)>,
}

static STATE_LOCK: Mutex<()> = Mutex::new(());

fn load_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Res<T> {
    match fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("read {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("read {}: {e}", path.display())),
    }
}

fn save_json<T: Serialize>(path: &Path, data: &T) -> Res<()> {
    atomic_write(path, &serde_json::to_vec(data).map_err(|e| e.to_string())?)
}

fn with_plans<T>(f: impl FnOnce(&mut Plans, &Path) -> Res<T>) -> Res<T> {
    let _lock = STATE_LOCK.lock().map_err(|e| e.to_string())?;
    let path = Store::default_location()?.dir("state")?.join("linux-plans.json");
    f(&mut load_json(&path)?, &path)
}

fn setting_key(subgroup: Guid, setting: Guid, ac: bool) -> String {
    format!("{subgroup}/{setting}/{ac}")
}

fn default_setting(setting: Guid) -> Res<u32> {
    match setting {
        LIDACTION => Ok(1),
        STANDBYIDLE => Ok(900),
        PROCTHROTTLEMAX | PROCTHROTTLEMAX1 | VIDEONORMALLEVEL => Ok(100),
        PERFBOOSTMODE => Ok(2),
        _ => Err(format!("unknown setting {setting}")),
    }
}

fn copy_mut(state: &mut Plans, guid: Guid) -> Res<&mut CopyPlan> {
    state.copies.iter_mut().find(|c| c.guid == guid).ok_or_else(|| format!("not a temporary plan: {guid}"))
}

/// What this desktop itself must be told (`desktop::settings`).
type DesktopSettings = fn(bool, bool, bool) -> Vec<(String, &'static str)>;

fn wanted(state: &Plans) -> Res<BTreeMap<String, String>> {
    wanted_with(state, desktop::usable_settings)
}

fn wanted_with(state: &Plans, settings: DesktopSettings) -> Res<BTreeMap<String, String>> {
    use crate::changes::{SUB_BUTTONS, SUB_SLEEP, SUB_PROCESSOR, SUB_VIDEO};
    let mut out = BTreeMap::new();
    let Some(active) = state.active else { return Ok(out) };
    let copy = state.copies.iter().find(|c| c.guid == active).ok_or("active copy is missing")?;
    let get = |sub, setting, ac| copy.settings.get(&setting_key(sub, setting, ac)).copied();
    out.insert("profile".into(), profile_name(copy.source)?.into());
    for ac in [true, false] {
        let (lid, sleep) = (get(SUB_BUTTONS, LIDACTION, ac) == Some(0), get(SUB_SLEEP, STANDBYIDLE, ac) == Some(0));
        out.extend(settings(ac, lid, sleep).into_iter().map(|(key, value)| (key, value.to_owned())));
    }
    if get(SUB_VIDEO, VIDEONORMALLEVEL, true) == Some(0) {
        for entry in fs::read_dir("/sys/class/backlight").into_iter().flatten().flatten() {
            out.insert(format!("backlight:{}", entry.file_name().to_string_lossy()), "0".into());
        }
    }
    if let Some(cap) = get(SUB_PROCESSOR, PROCTHROTTLEMAX, true).filter(|c| *c < 100) {
        let path = "/sys/devices/system/cpu/intel_pstate/max_perf_pct";
        if Path::new(path).exists() {
            out.insert(format!("file:{path}"), cap.to_string());
        } else if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu/cpufreq") {
            for entry in entries.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("policy")) {
                if let Some(max) = read(entry.path().join("cpuinfo_max_freq")).and_then(|s| s.parse::<u64>().ok()) {
                    out.insert(format!("file:{}/scaling_max_freq", entry.path().display()), (max.saturating_mul(u64::from(cap)) / 100).to_string());
                }
            }
        }
    }
    if get(SUB_PROCESSOR, PERFBOOSTMODE, true) == Some(0) {
        for (path, value) in [("/sys/devices/system/cpu/intel_pstate/no_turbo", "1"), ("/sys/devices/system/cpu/cpufreq/boost", "0")] {
            if Path::new(path).exists() {
                out.insert(format!("file:{path}"), value.into());
                break;
            }
        }
    }
    if out.keys().filter_map(|k| k.strip_prefix("file:")).any(|p| OpenOptions::new().write(true).open(p).is_err()) {
        out.retain(|k, _| !k.starts_with("file:"));
        // ponytail: an unprivileged cap uses the daemon's power-saving profile.
        out.insert("profile".into(), "power-saver".into());
    }
    Ok(out)
}

fn read_knob(key: &str) -> Res<String> {
    if key == "profile" { return Ok(profile()); }
    if desktop::is_setting(key) { return desktop::read_setting(key); }
    let path = if let Some(name) = key.strip_prefix("backlight:") {
        format!("/sys/class/backlight/{name}/brightness")
    } else {
        key.strip_prefix("file:").ok_or("invalid power setting")?.to_owned()
    };
    fs::read_to_string(&path).map(|s| s.trim().to_owned()).map_err(|e| format!("read {path}: {e}"))
}

fn write_knob(key: &str, value: &str) -> Res<()> {
    if key == "profile" { return set_profile(value); }
    if desktop::is_setting(key) { return desktop::write_setting(key, value); }
    if let Some(name) = key.strip_prefix("backlight:") {
        return desktop::set_brightness(name, value.parse().map_err(|_| "invalid brightness")?);
    }
    let path = key.strip_prefix("file:").ok_or("invalid power setting")?;
    fs::write(path, value).map_err(|e| format!("write {path}: {e}"))
}

fn restore_value<'a>(saved: &'a (String, String), live: &str) -> Option<&'a str> {
    (live == saved.1).then_some(saved.0.as_str())
}

fn realize(state: &mut Plans, path: &Path, previous: &BTreeMap<String, String>) -> Res<()> {
    let wanted = wanted(state)?;
    let mut written = None;
    let result = (|| {
        // Profile changes can reset CPU limits, so restore it before the other knobs.
        let mut removed: Vec<_> = state.saved.keys().filter(|k| !wanted.contains_key(*k)).cloned().collect();
        removed.sort_by_key(|k| k != "profile");
        for key in removed {
            let saved = state.saved.get(&key).ok_or("missing saved power setting")?;
            if let Some(original) = restore_value(saved, &read_knob(&key)?) {
                write_knob(&key, original)?;
                if desktop::is_setting(&key) { written = Some(key.clone()); }
            }
            state.saved.remove(&key);
            save_json(path, state)?;
        }
        let mut keys: Vec<_> = wanted.keys().collect();
        keys.sort_by_key(|k| k.as_str() != "profile");
        for key in keys {
            let value = &wanted[key];
            let live = read_knob(key)?;
            if let Some((_, last)) = state.saved.get(key)
                && previous.get(key) == Some(value)
                && (last == value || (key.starts_with("file:") && live == *last))
            {
                continue;
            }
            let original = state.saved.get(key).map(|(old, _)| old.clone()).unwrap_or(live);
            state.saved.insert(key.clone(), (original, value.clone()));
            save_json(path, state)?;
            write_knob(key, value)?;
            if desktop::is_setting(key) { written = Some(key.clone()); }
            let actual = read_knob(key)?;
            if let Some((_, last)) = state.saved.get_mut(key)
                && *last != actual
            {
                *last = actual;
                save_json(path, state)?;
            }
        }
        Ok(())
    })();
    if let Some(key) = written { desktop::settings_changed(&key); }
    result
}

fn registry_path() -> Res<PathBuf> {
    Ok(Store::default_location()?.dir("state")?.join("registry.json"))
}

fn autostart(name: &str) -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", ".config").join("autostart").join(format!("{name}.desktop"))
}

static APP_LOCK: OnceLock<File> = OnceLock::new();

fn app_lock_file() -> Res<File> {
    let dir = match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()) {
        Some(dir) => dir,
        None => Store::default_location()?.dir("state")?,
    };
    OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join("nocturnal-agents.lock")).map_err(|e| e.to_string())
}

pub fn claim_app_lock() -> bool {
    if APP_LOCK.get().is_some() { return true; }
    let Ok(file) = app_lock_file() else { return false };
    file.try_lock().is_ok() && APP_LOCK.set(file).is_ok()
}

pub fn real_process_alive(pid: u32, created: Option<u64>) -> bool {
    let Some(text) = super::read_proc(pid, "stat") else { return false };
    crate::procs::parse_stat(&text).is_some_and(|s| s.state != "Z" && s.state != "X")
        && created.is_none_or(|c| super::procs::created(pid) == Some(c))
}

fn nice(tid: u32) -> Res<i32> {
    unsafe { *libc::__errno_location() = 0 };
    let n = unsafe { libc::getpriority(libc::PRIO_PROCESS, tid) };
    if unsafe { *libc::__errno_location() } != 0 { return Err(std::io::Error::last_os_error().to_string()); }
    Ok(n)
}

fn priority_class(n: i32) -> u32 {
    if n < -7 { 0x80 } else if n < 0 { 0x8000 } else if n == 0 { 0x20 } else if n <= 10 { 0x4000 } else { 0x40 }
}

fn thread_qos(tid: u32) -> Res<(i32, i32)> {
    let n = nice(tid)?;
    let policy = unsafe { libc::sched_getscheduler(tid as libc::pid_t) };
    if policy < 0 { return Err(std::io::Error::last_os_error().to_string()); }
    Ok((n, policy))
}

impl System for RealSystem {
    fn active_scheme(&self) -> Res<Guid> {
        with_plans(|s, _| {
            if let Some(g) = s.active { return Ok(g); }
            let profile = profile();
            Ok(PROFILES.iter().find(|(_, p, _)| *p == profile).map(|(g, _, _)| *g).unwrap_or(BALANCED))
        })
    }

    fn schemes(&self) -> Res<Vec<(Guid, String)>> {
        with_plans(|s, _| {
            let mut result = base_plans();
            result.extend(s.copies.iter().map(|c| (c.guid, c.name.clone())));
            Ok(result)
        })
    }

    fn duplicate_scheme(&self, source: Guid) -> Res<Guid> {
        with_plans(|s, path| {
            let mut copy = if let Some(c) = s.copies.iter().find(|c| c.guid == source) {
                c.clone()
            } else {
                let (_, name) = base_plans().into_iter().find(|(g, _)| *g == source).ok_or_else(|| format!("unknown plan {source}"))?;
                CopyPlan { guid: source, source, name, settings: BTreeMap::new() }
            };
            let id = new_run_id();
            copy.guid = Guid((u128::from(fnv1a64(id.as_bytes())) << 64) | u128::from(fnv1a64(format!("{id}-copy").as_bytes())));
            let guid = copy.guid;
            s.copies.push(copy);
            save_json(path, s)?;
            Ok(guid)
        })
    }

    fn set_scheme_name(&self, scheme: Guid, name: &str) -> Res<()> {
        with_plans(|s, path| {
            copy_mut(s, scheme)?.name = name.into();
            save_json(path, s)
        })
    }

    fn read_setting(&self, scheme: Guid, subgroup: Guid, setting: Guid, ac: bool) -> Res<u32> {
        with_plans(|s, _| {
            if let Some(c) = s.copies.iter().find(|c| c.guid == scheme) {
                if let Some(v) = c.settings.get(&setting_key(subgroup, setting, ac)) { return Ok(*v); }
            } else if !base_plans().iter().any(|(g, _)| *g == scheme) {
                return Err(format!("unknown plan {scheme}"));
            }
            default_setting(setting)
        })
    }

    fn write_setting(&self, scheme: Guid, subgroup: Guid, setting: Guid, ac: bool, value: u32) -> Res<()> {
        with_plans(|s, path| {
            default_setting(setting)?;
            let previous = if s.active == Some(scheme) { wanted(s)? } else { BTreeMap::new() };
            copy_mut(s, scheme)?.settings.insert(setting_key(subgroup, setting, ac), value);
            save_json(path, s)?;
            if s.active == Some(scheme) { realize(s, path, &previous)?; }
            Ok(())
        })
    }

    fn set_active_scheme(&self, scheme: Guid) -> Res<()> {
        with_plans(|s, path| {
            let copy = s.copies.iter().any(|c| c.guid == scheme);
            if !copy && !base_plans().iter().any(|(g, _)| *g == scheme) {
                return Err(format!("unknown plan {scheme}"));
            }
            let previous = wanted(s).unwrap_or_default(); // a damaged state must not block the way back
            // Another profile chosen in the desktop while the copy was active stays, like on Windows.
            let chosen_elsewhere = !copy && s.saved.get("profile").is_some_and(|(_, last)| *last != profile());
            s.active = copy.then_some(scheme);
            save_json(path, s)?;
            realize(s, path, &previous)?;
            if !copy && !chosen_elsewhere { set_profile(profile_name(scheme)?)?; }
            Ok(())
        })
    }

    fn delete_scheme(&self, scheme: Guid) -> Res<()> {
        with_plans(|s, path| {
            if s.active == Some(scheme) { return Err("cannot delete the active plan".into()); }
            let index = s.copies.iter().position(|c| c.guid == scheme).ok_or_else(|| format!("unknown plan {scheme}"))?;
            // A crash while deactivating a copy can leave saved settings even with no active copy.
            if s.active.is_none() && !s.saved.is_empty() { realize(s, path, &BTreeMap::new())?; }
            s.copies.remove(index);
            save_json(path, s)
        })
    }

    fn reg_get(&self, key: &str, name: &str) -> Res<Option<String>> {
        let _lock = STATE_LOCK.lock().map_err(|e| e.to_string())?;
        if key == RUN_KEY {
            return match fs::read_to_string(autostart(name)) {
                Ok(s) => Ok(s.lines().find_map(|l| l.strip_prefix("Exec=").map(str::to_owned))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.to_string()),
            };
        }
        let registry: BTreeMap<String, String> = load_json(&registry_path()?)?;
        Ok(registry.get(&format!("{key}\\{name}")).cloned())
    }

    fn reg_set(&self, key: &str, name: &str, value: &str) -> Res<()> {
        let _lock = STATE_LOCK.lock().map_err(|e| e.to_string())?;
        if key == RUN_KEY {
            let path = autostart(name);
            fs::create_dir_all(path.parent().ok_or("missing autostart directory")?).map_err(|e| e.to_string())?;
            return atomic_write(&path, format!("[Desktop Entry]\nType=Application\nName=Nocturnal Agents\nExec={value}\n").as_bytes());
        }
        let path = registry_path()?;
        let mut registry: BTreeMap<String, String> = load_json(&path)?;
        registry.insert(format!("{key}\\{name}"), value.into());
        save_json(&path, &registry)
    }

    fn reg_delete(&self, key: &str, name: &str) -> Res<()> {
        let _lock = STATE_LOCK.lock().map_err(|e| e.to_string())?;
        if key == RUN_KEY {
            return match fs::remove_file(autostart(name)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        }
        let path = registry_path()?;
        let mut registry: BTreeMap<String, String> = load_json(&path)?;
        registry.remove(&format!("{key}\\{name}"));
        save_json(&path, &registry)
    }

    fn app_running(&self) -> bool {
        APP_LOCK.get().is_some() || app_lock_file().is_ok_and(|f| matches!(f.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)))
    }

    fn process_alive(&self, pid: u32, created: Option<u64>) -> bool {
        real_process_alive(pid, created)
    }

    fn process_qos(&self, pid: u32, created: u64) -> Res<Option<Qos>> {
        if !real_process_alive(pid, Some(created)) { return Ok(None); }
        let result = thread_qos(pid);
        if !real_process_alive(pid, Some(created)) { return Ok(None); }
        let (n, policy) = result?;
        let batch = u32::from(policy == libc::SCHED_BATCH);
        Ok(Some(Qos { class: priority_class(n), throttle_control: batch, throttle_state: batch }))
    }

    fn set_process_qos(&self, pid: u32, created: u64, q: Qos) -> Res<()> {
        if !real_process_alive(pid, Some(created)) { return Err(format!("process {pid} is gone")); }
        if !super::procs::same_user(pid) { return Err(format!("process {pid} belongs to another user")); }
        let target = match q.class { 0x80 => -10, 0x8000 => -5, 0x20 => 0, 0x4000 => 5, 0x40 => 19, _ => return Err("unknown priority class".into()) };
        let policy = if q.throttle_control & q.throttle_state & 1 != 0 { libc::SCHED_BATCH } else { libc::SCHED_OTHER };
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        let root = unsafe { libc::geteuid() } == 0;
        let min_nice = if unsafe { libc::prlimit(pid as libc::pid_t, libc::RLIMIT_NICE, std::ptr::null(), &mut limit) } == 0 { 20 - limit.rlim_cur.min(40) as i32 } else { 20 };
        let mut threads = Vec::new();
        for entry in fs::read_dir(format!("/proc/{pid}/task")).map_err(|e| e.to_string())?.flatten() {
            let Ok(tid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
            let Ok((old, old_policy)) = thread_qos(tid) else {
                if !Path::new(&format!("/proc/{pid}/task/{tid}")).exists() { continue; }
                return Err(format!("cannot read priority of thread {tid}"));
            };
            if target > old && !root && min_nice > old {
                return Err("Linux would not let this app raise the priority again. Run allow-cpu-limits.sh (it comes with the app) once to allow it".into());
            }
            if target < old && !root && min_nice > target {
                return Err(format!("cannot raise priority of thread {tid}"));
            }
            threads.push((tid, old, old_policy));
        }
        for (tid, old, old_policy) in threads {
            if !real_process_alive(pid, Some(created)) { return Err(format!("process {pid} is gone")); }
            if !Path::new(&format!("/proc/{pid}/task/{tid}")).exists() { continue; }
            let param = libc::sched_param { sched_priority: 0 };
            if (target != old && unsafe { libc::setpriority(libc::PRIO_PROCESS, tid, target) } != 0)
                || (policy != old_policy && unsafe { libc::sched_setscheduler(tid as libc::pid_t, policy, &param) } != 0) {
                let e = std::io::Error::last_os_error();
                if e.raw_os_error() == Some(libc::ESRCH) { continue; }
                return Err(format!("set priority of thread {tid}: {e}"));
            }
        }
        Ok(())
    }

    fn net_trace_exists(&self) -> bool { crate::elevated::session_exists() }
    fn stop_net_trace(&self) -> Res<bool> { crate::elevated::stop_session() }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::changes::{SUB_BUTTONS, SUB_SLEEP};

    #[test]
    fn wanted_lid_and_idle_settings_and_restore_rule() {
        let mut state = Plans::default();
        let wanted = |s: &Plans| wanted_with(s, |ac, lid, sleep| desktop::settings(desktop::Desktop::Kde6, ac, lid, sleep));
        assert!(wanted(&state).unwrap().is_empty());
        let guid = Guid(1);
        state.active = Some(guid);
        state.copies.push(CopyPlan { guid, name: "test".into(), source: BALANCED, settings: BTreeMap::from([
            (setting_key(SUB_BUTTONS, LIDACTION, true), 0),
            (setting_key(SUB_SLEEP, STANDBYIDLE, false), 0),
        ]) });
        assert_eq!(wanted(&state).unwrap(), BTreeMap::from([
            ("profile".into(), "balanced".into()),
            ("kde:AC:LidAction".into(), "0".into()),
            ("kde:Battery:AutoSuspendAction".into(), "0".into()),
            ("kde:LowBattery:AutoSuspendAction".into(), "0".into()),
        ]));
        let saved = ("1".to_owned(), "0".to_owned());
        assert_eq!(restore_value(&saved, "0"), Some("1"));
        assert_eq!(restore_value(&saved, "2"), None);
    }
}
