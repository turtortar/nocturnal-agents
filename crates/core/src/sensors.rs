//! Read-only sensors: ACPI thermal zone via PDH, AC/battery, dGPU presence,
//! elevation. No admin, no drivers, nothing that changes state.

use crate::util::Res;
use serde::Serialize;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
pub use crate::linux::sensors::{THERMAL_SOURCE, thermal_zones, power_status, display_adapters, is_elevated, nvidia_smi_if_present};

#[derive(Debug, Clone, Serialize)]
pub struct ThermalZone {
    pub name: String,
    pub celsius: f64,
    /// 100 = firmware is not throttling.
    pub passive_limit_percent: Option<f64>,
    pub throttle_reasons: Option<f64>,
}

#[cfg(windows)]
pub const THERMAL_SOURCE: &str = r"ACPI thermal zone via PDH (\Thermal Zone Information(*)\High Precision Temperature)";

/// One read of every PDH instance of `counter` (English path, so it works on any Windows language).
#[cfg(windows)]
fn pdh_read(counter: &str) -> Res<Vec<(String, f64)>> {
    use windows::Win32::System::Performance::*;
    use windows::core::{HSTRING, PCWSTR};
    let mut q = PDH_HQUERY::default();
    let r = unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut q) };
    if r != 0 {
        return Err(format!("PdhOpenQuery: 0x{r:08x}"));
    }
    let out = (|| {
        let mut c = PDH_HCOUNTER::default();
        let r = unsafe { PdhAddEnglishCounterW(q, &HSTRING::from(counter), 0, &mut c) };
        if r != 0 {
            return Err(format!("counter {counter} unavailable: 0x{r:08x}"));
        }
        let r = unsafe { PdhCollectQueryData(q) };
        if r != 0 {
            return Err(format!("PdhCollectQueryData: 0x{r:08x}"));
        }
        let (mut size, mut count) = (0u32, 0u32);
        let r = unsafe { PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, None) };
        if r != PDH_MORE_DATA {
            return if r == 0 { Ok(Vec::new()) } else { Err(format!("PdhGetFormattedCounterArray: 0x{r:08x}")) };
        }
        // u64 storage keeps the item array 8-byte aligned.
        let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
        let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        let r = unsafe { PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) };
        if r != 0 {
            return Err(format!("PdhGetFormattedCounterArray: 0x{r:08x}"));
        }
        let mut v = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let it = unsafe { &*items.add(i) };
            if it.FmtValue.CStatus > 1 {
                continue; // PDH_CSTATUS_VALID_DATA = 0, NEW_DATA = 1; anything else is unusable
            }
            let name = unsafe { it.szName.to_string() }.unwrap_or_default();
            v.push((name, unsafe { it.FmtValue.Anonymous.doubleValue }));
        }
        Ok(v)
    })();
    unsafe { PdhCloseQuery(q) };
    out
}

#[cfg(windows)]
pub fn thermal_zones() -> Res<Vec<ThermalZone>> {
    let temps = pdh_read(r"\Thermal Zone Information(*)\High Precision Temperature")?;
    let passive = pdh_read(r"\Thermal Zone Information(*)\% Passive Limit").unwrap_or_default();
    let throttle = pdh_read(r"\Thermal Zone Information(*)\Throttle Reasons").unwrap_or_default();
    let find = |v: &[(String, f64)], n: &str| v.iter().find(|(k, _)| k == n).map(|(_, x)| *x);
    Ok(temps
        .into_iter()
        // tenths of a kelvin; reject impossible values instead of reporting them
        .map(|(name, t)| (name, t / 10.0 - 273.15))
        .filter(|(_, c)| (10.0..=110.0).contains(c))
        .map(|(name, celsius)| ThermalZone {
            passive_limit_percent: find(&passive, &name),
            throttle_reasons: find(&throttle, &name),
            celsius: (celsius * 10.0).round() / 10.0,
            name,
        })
        .collect())
}

/// Hottest zone, or None if no usable sensor.
pub fn cpu_temperature() -> Option<ThermalZone> {
    thermal_zones().ok()?.into_iter().max_by(|a, b| a.celsius.total_cmp(&b.celsius))
}

#[derive(Debug, Clone, Serialize)]
pub struct PowerStatus {
    /// None = unknown.
    pub ac_online: Option<bool>,
    pub battery_percent: Option<u8>,
    pub battery_saver: bool,
}

#[cfg(windows)]
pub fn power_status() -> Res<PowerStatus> {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.map_err(|e| format!("GetSystemPowerStatus: {e}"))?;
    Ok(PowerStatus {
        ac_online: match s.ACLineStatus {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
        battery_percent: (s.BatteryLifePercent <= 100).then_some(s.BatteryLifePercent),
        battery_saver: s.SystemStatusFlag == 1,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct DisplayAdapters {
    /// Instance IDs of display adapters currently present on the bus.
    pub present: Vec<String>,
    pub nvidia_present: bool,
    /// Windows' own record of the NVIDIA GPU's power state: D0 = awake, D1-D3 = asleep. None = not
    /// present or not recorded. Reading it does not touch the GPU.
    pub nvidia_awake: Option<bool>,
}

/// Present display adapters (SetupAPI with DIGCF_PRESENT). A switched-off dGPU is not listed.
#[cfg(windows)]
pub fn display_adapters() -> Res<DisplayAdapters> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::*;
    use windows::core::PCWSTR;
    let set = unsafe { SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_DISPLAY), PCWSTR::null(), None, DIGCF_PRESENT) }
        .map_err(|e| format!("SetupDiGetClassDevs: {e}"))?;
    let mut present = Vec::new();
    let mut nvidia_awake = None;
    for i in 0..64 {
        let mut d = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        if unsafe { SetupDiEnumDeviceInfo(set, i, &mut d) }.is_err() {
            break;
        }
        let mut buf = [0u16; 512];
        let mut need = 0u32;
        if unsafe { SetupDiGetDeviceInstanceIdW(set, &d, Some(&mut buf), Some(&mut need)) }.is_ok() {
            let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
            let id = String::from_utf16_lossy(&buf[..end]);
            if is_nvidia(&id) {
                // CM_POWER_DATA: its size, then the most recent DEVICE_POWER_STATE (1 = D0 … 4 = D3).
                let mut data = [0u8; 64];
                let ok = unsafe { SetupDiGetDeviceRegistryPropertyW(set, &d, SPDRP_DEVICE_POWER_DATA, None, Some(&mut data), None) }.is_ok();
                let state = u32::from_ne_bytes([data[4], data[5], data[6], data[7]]);
                if ok && (1..=4).contains(&state) {
                    nvidia_awake = Some(state == 1);
                }
            }
            present.push(id);
        }
    }
    let _ = unsafe { SetupDiDestroyDeviceInfoList(set) };
    let nvidia_present = present.iter().any(|id| is_nvidia(id));
    Ok(DisplayAdapters { present, nvidia_present, nvidia_awake })
}

pub(crate) fn is_nvidia(instance_id: &str) -> bool {
    instance_id.to_ascii_uppercase().contains("VEN_10DE")
}

#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut tok = HANDLE::default();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) }.is_err() {
        return false;
    }
    let mut e = TOKEN_ELEVATION::default();
    let mut len = 0u32;
    let ok = unsafe {
        GetTokenInformation(tok, TokenElevation, Some((&mut e as *mut TOKEN_ELEVATION).cast()), size_of::<TOKEN_ELEVATION>() as u32, &mut len)
    }
    .is_ok();
    let _ = unsafe { CloseHandle(tok) };
    ok && e.TokenIsElevated != 0
}

/// Run a read-only command with a hard timeout; the child is killed if it hangs. Its output is
/// drained while it runs (a full pipe would otherwise block it) and capped at 64 KiB per stream.
pub fn run_with_timeout(exe: &str, args: &[&str], timeout: Duration) -> Res<String> {
    use std::io::Read;
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    #[cfg(windows)]
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CAP: u64 = 64 * 1024;
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    #[cfg(target_os = "linux")]
    cmd.env("LC_ALL", "C");
    let mut child = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("start {exe}: {e}"))?;
    // Each stream is drained on its own thread into a shared buffer (what has arrived so far is
    // always readable); the channel says when the pipe closed.
    type Drained = (std::sync::Arc<std::sync::Mutex<Vec<u8>>>, std::sync::mpsc::Receiver<()>);
    let drain = |s: Option<Box<dyn Read + Send>>| -> Drained {
        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = buf.clone();
        std::thread::spawn(move || {
            if let Some(mut s) = s {
                let mut chunk = [0u8; 4096];
                while let Ok(n @ 1..) = s.read(&mut chunk) {
                    if let Ok(mut b) = shared.lock()
                        && (b.len() as u64) < CAP
                    {
                        b.extend_from_slice(chunk.get(..n).unwrap_or_default()); // past CAP: keep draining, drop
                    }
                }
            }
            let _ = tx.send(());
        });
        (buf, rx)
    };
    let text_of = |(buf, done): Drained, grace: Duration| {
        let _ = done.recv_timeout(grace);
        buf.lock().map(|b| String::from_utf8_lossy(&b).trim().to_string()).unwrap_or_default()
    };
    let out = drain(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(if cfg!(windows) { 50 } else { 5 })), // Linux asks small programs often
            Ok(None) => break Err(format!("{exe} timed out after {} s", timeout.as_secs())),
            Err(e) => break Err(format!("wait {exe}: {e}")),
        }
    };
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    // A grandchild that inherited the pipe can hold it open long after `exe` exited: wait for
    // the rest of the output only briefly, never for the grandchild.
    const GRACE: Duration = Duration::from_secs(2);
    let (text, errtext) = (text_of(out, GRACE), text_of(err, GRACE));
    match status {
        Ok(st) if st.success() => Ok(text),
        Ok(_) => Err(format!("{exe} failed: {}", if errtext.is_empty() { text } else { errtext })),
        Err(e) => Err(e),
    }
}

/// The temperature out of `nvidia-smi`'s line "name, 49, 43 %, P8".
pub fn nvidia_celsius(adapters: &DisplayAdapters) -> Option<f64> {
    nvidia_smi_if_present(adapters)?.ok()?.split(',').nth(1)?.trim().parse().ok().filter(|c| (0.0..130.0).contains(c))
}

/// dGPU temperature/usage, but only if the dGPU is present (never wakes a switched-off GPU).
#[cfg(windows)]
pub fn nvidia_smi_if_present(adapters: &DisplayAdapters) -> Option<Res<String>> {
    adapters.nvidia_present.then(|| {
        run_with_timeout(
            r"C:\Windows\System32\nvidia-smi.exe",
            &["--query-gpu=name,temperature.gpu,utilization.gpu,pstate", "--format=csv,noheader"],
            Duration::from_secs(5),
        )
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Found in the live app test: a grandchild that inherits the stdout pipe keeps it open after
    /// the command itself exits. The caller must not wait for that grandchild.
    #[test]
    fn a_grandchild_holding_the_pipe_does_not_block_the_caller() {
        let start = Instant::now();
        #[cfg(windows)]
        let args = ["/c", "echo", "hello&", "start", "/b", "powershell", "-NoProfile", "-Command", "Start-Sleep 15"];
        #[cfg(windows)]
        let r = run_with_timeout("cmd", &args, Duration::from_secs(30));
        #[cfg(target_os = "linux")]
        let r = run_with_timeout("sh", &["-c", "echo hello; sleep 15 &"], Duration::from_secs(30));
        assert_eq!(r.as_deref(), Ok("hello"), "output written before exit must still arrive");
        assert!(start.elapsed() < Duration::from_secs(8), "blocked for {:?}", start.elapsed());
    }
}
