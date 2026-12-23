use super::read;
use crate::sensors::{DisplayAdapters, PowerStatus, ThermalZone, run_with_timeout};
use crate::util::Res;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const THERMAL_SOURCE: &str = "the processor's own sensor through the kernel, or the ACPI zone where there is none";

/// The kernel only counts how often the processor slowed itself down.
struct Throttling {
    count: u64,
    rose: Option<Instant>,
}

impl Throttling {
    /// It did a moment ago. Said for a few seconds: the heat watch and the governor both ask, and each must hear it.
    fn now(&mut self, count: u64, now: Instant) -> bool {
        if count > std::mem::replace(&mut self.count, count) { self.rose = Some(now); }
        self.rose.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(3))
    }
}

pub fn thermal_zones() -> Res<Vec<ThermalZone>> {
    static COUNT: Mutex<Throttling> = Mutex::new(Throttling { count: u64::MAX, rose: None });
    let throttled = read("/sys/devices/system/cpu/cpu0/thermal_throttle/package_throttle_count")
        .and_then(|s| s.parse::<u64>().ok())
        .is_some_and(|n| COUNT.lock().is_ok_and(|mut c| c.now(n, Instant::now())));
    let zone = |name: String, path: &Path| {
        let celsius = read(path)?.parse::<f64>().ok()? / 1000.0;
        (10.0..=110.0).contains(&celsius).then_some(ThermalZone {
            name, celsius: (celsius * 10.0).round() / 10.0, passive_limit_percent: Some(if throttled { 99.0 } else { 100.0 }), throttle_reasons: None,
        })
    };
    // The processor's own sensor first. ACPI's zone comes last: on many PCs it stands still, or measures the case.
    let (mut package, mut board, mut acpi) = (Vec::new(), Vec::new(), Vec::new());
    for e in std::fs::read_dir("/sys/class/thermal").into_iter().flatten().flatten() {
        if !e.file_name().to_string_lossy().starts_with("thermal_zone") { continue; }
        let p = e.path();
        let Some(kind) = read(p.join("type")) else { continue };
        let list = match kind.as_str() {
            "x86_pkg_temp" => &mut package,
            "acpitz" => &mut acpi,
            // ARM boards: "cpu-thermal", "cpu0-thermal", "soc_thermal", "big-core-thermal".
            k if ["cpu", "soc", "core"].iter().any(|w| k.contains(w)) => &mut board,
            _ => continue,
        };
        if let Some(z) = zone(format!("{kind} {}", e.file_name().to_string_lossy()), &p.join("temp")) { list.push(z); }
    }
    if !package.is_empty() { return Ok(package); }
    for e in std::fs::read_dir("/sys/class/hwmon").into_iter().flatten().flatten() {
        let p = e.path();
        if let Some(name) = read(p.join("name")).filter(|n| matches!(n.as_str(), "coretemp" | "k10temp" | "zenpower" | "cpu_thermal"))
            // AMD: "Tctl" is a number for the fan and up to 27 degrees too high on some processors, "Tdie" the real one.
            && let Some(z) = zone(name, &p.join(if read(p.join("temp2_label")).as_deref() == Some("Tdie") { "temp2_input" } else { "temp1_input" }))
        { package.push(z); }
    }
    Ok([package, board, acpi].into_iter().find(|l| !l.is_empty()).unwrap_or_default())
}

pub fn power_status() -> Res<PowerStatus> {
    let (mut mains, mut battery, mut battery_percent) = (None, None, None);
    let mut has_mains = false;
    for e in std::fs::read_dir("/sys/class/power_supply").into_iter().flatten().flatten() {
        let p = e.path();
        match read(p.join("type")).as_deref() {
            Some("Mains") => {
                has_mains = true;
                if let Some(online) = read(p.join("online")).and_then(|s| s.parse::<u8>().ok()) {
                    mains = Some(mains.unwrap_or(false) || online == 1);
                }
            }
            Some("Battery") if read(p.join("scope")).as_deref() != Some("Device") => {
                let online = read(p.join("status")).as_deref() != Some("Discharging");
                if battery.is_none() {
                    battery_percent = read(p.join("capacity")).and_then(|s| s.parse::<u8>().ok()).filter(|n| *n <= 100);
                }
                battery = Some(battery.unwrap_or(true) && online);
            }
            _ => {}
        }
    }
    let battery_saver = matches!(read("/sys/firmware/acpi/platform_profile").as_deref(), Some("low-power" | "quiet"));
    Ok(PowerStatus { ac_online: if has_mains { mains } else { battery }, battery_percent, battery_saver })
}

pub(crate) fn graphics_devices() -> Vec<PathBuf> {
    let mut devices: Vec<_> = std::fs::read_dir("/sys/bus/pci/devices").into_iter().flatten().flatten()
        .map(|e| e.path()).filter(|p| read(p.join("class")).is_some_and(|s| s.starts_with("0x03"))).collect();
    devices.sort();
    devices
}

/// Reading most things of a sleeping device wakes it. One that cannot sleep has no such file, or says "unsupported".
pub(crate) fn awake(device: &Path) -> bool {
    !matches!(read(device.join("power/runtime_status")).as_deref(), Some("suspended" | "suspending"))
}

pub fn display_adapters() -> Res<DisplayAdapters> {
    let mut present = Vec::new();
    let mut nvidia_awake = None;
    for p in graphics_devices() {
        let Some(vendor) = read(p.join("vendor")).and_then(|s| u16::from_str_radix(s.trim_start_matches("0x"), 16).ok()) else { continue };
        let Some(device) = read(p.join("device")).and_then(|s| u16::from_str_radix(s.trim_start_matches("0x"), 16).ok()) else { continue };
        let id = format!(r"PCI\VEN_{vendor:04X}&DEV_{device:04X}");
        if crate::sensors::is_nvidia(&id) {
            nvidia_awake = Some(nvidia_awake == Some(true) || awake(&p));
        }
        present.push(id);
    }
    let nvidia_present = present.iter().any(|s| crate::sensors::is_nvidia(s));
    Ok(DisplayAdapters { present, nvidia_present, nvidia_awake })
}

pub fn is_elevated() -> bool { unsafe { libc::geteuid() == 0 } }

pub fn nvidia_smi_if_present(adapters: &DisplayAdapters) -> Option<Res<String>> {
    (adapters.nvidia_awake == Some(true)).then(|| run_with_timeout("nvidia-smi",
        &["--query-gpu=name,temperature.gpu,utilization.gpu,pstate", "--format=csv,noheader"], Duration::from_secs(5)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everyone_who_asks_hears_of_a_slowdown() {
        let at = Instant::now();
        let s = |n| at + Duration::from_secs(n);
        let mut t = Throttling { count: u64::MAX, rose: None };
        assert!(!t.now(7, at), "what was counted before the app started is no news");
        assert!(!t.now(7, s(1)));
        assert_eq!([t.now(8, s(2)), t.now(8, s(4)), t.now(8, s(5))], [true, true, false]);
    }
}
