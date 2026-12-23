//! Resource monitor data, all read directly from Windows: the kernel
//! process table (procs.rs), PDH GPU/VRAM/disk counters, the TCP/UDP owner tables (IPv4 and
//! IPv6) and DXGI adapter names. Nothing comes from Task Manager, and no process is hidden.

#[cfg(target_os = "linux")]
use crate::linux::resources::{Pdh, adapters, disk_bus, memory, npus, space, virtual_adapter};
#[cfg(target_os = "linux")]
pub use crate::linux::resources::tcp;
#[cfg(all(windows, test))]
#[path = "linux/resources.rs"]
mod linux_parsers;
use crate::procs::{self, Proc};
use crate::util::Res;
use serde::Serialize;
use std::collections::HashMap;
use std::time::Instant;

#[derive(Debug, Clone, Serialize)]
pub struct Adapter {
    /// `0xHHHHHHHH_0xLLLLLLLL`, the form used in PDH instance names.
    pub luid: String,
    pub name: String,
    pub nvidia: bool,
    pub dedicated_total: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ProcRow {
    pub pid: u32,
    pub created: u64,
    pub name: String,
    pub cpu_pct: f64,
    pub private_bytes: u64,
    /// All file and device I/O per second (not only physical disk).
    pub io_bps: f64,
    /// Utilization on GPU 0 and GPU 1 (`in_order`), %.
    pub gpu_pct: [f64; 2],
    /// Dedicated GPU memory on both adapters.
    pub vram: u64,
    pub net_conns: u32,
    pub remote: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Totals {
    pub cpu_pct: f64,
    pub mem_used: u64,
    pub mem_total: u64,
    /// GPU 0 and GPU 1: name (or "off") and utilization; `None` = adapter not present.
    pub gpu: [Option<(String, f64)>; 2],
    /// Dedicated memory used / total per adapter.
    pub vram: [Option<(u64, u64)>; 2],
    pub disk_bps: f64,
    pub net_conns: u32,
    /// An NPU (hardware that runs AI but draws nothing): name and utilization; None = there is none.
    pub npu: Option<(String, f64)>,
    /// Each physical disk, as Task Manager lists them.
    pub disks: Vec<Disk>,
    /// Each network adapter that is up.
    pub nets: Vec<Net>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Disk {
    /// Windows' number for it (Disk 0, Disk 1, ...).
    pub number: u32,
    /// Its drive letters, "C: D:", or "".
    pub letters: String,
    /// How it is connected: "USB", "NVMe", "SATA", "SD card", ... ("" = unknown).
    pub bus: String,
    pub active_pct: f64,
    pub read_bps: f64,
    pub write_bps: f64,
    /// Size and free space of its drive letters (0 = none).
    pub total: u64,
    pub free: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Net {
    pub name: String,
    pub sent_bps: f64,
    pub received_bps: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Sample {
    pub totals: Totals,
    pub procs: Vec<ProcRow>,
}

/// Keeps the PDH query open between samples: GPU utilization is a rate and needs two.
pub struct Sampler {
    pdh: Option<Pdh>,
    prev: Option<(Instant, Vec<Proc>)>,
    adapters: Vec<Adapter>,
    /// NPUs found once: (luid, name).
    npus: Vec<(String, String)>,
    /// How each disk is connected, asked once per disk number.
    buses: HashMap<u32, String>,
    /// Size and free space by drive letters, and when they were asked.
    space: HashMap<String, (Instant, (u64, u64))>,
}

const C_ENGINE: usize = 0;
const C_PROC_MEM: usize = 1;
const C_ADAPTER_MEM: usize = 2;
const SPACE_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
const C_DISK_IDLE: usize = 3;
const C_DISK_READ: usize = 4;
const C_DISK_WRITE: usize = 5;
const C_NET_SENT: usize = 6;
const C_NET_RECEIVED: usize = 7;
const COUNTERS: [&str; 8] = [
    r"\GPU Engine(*)\Utilization Percentage",
    r"\GPU Process Memory(*)\Dedicated Usage",
    r"\GPU Adapter Memory(*)\Dedicated Usage",
    r"\PhysicalDisk(*)\% Idle Time",
    r"\PhysicalDisk(*)\Disk Read Bytes/sec",
    r"\PhysicalDisk(*)\Disk Write Bytes/sec",
    r"\Network Interface(*)\Bytes Sent/sec",
    r"\Network Interface(*)\Bytes Received/sec",
];

impl Sampler {
    pub fn new() -> Sampler {
        Sampler { pdh: Pdh::open(&COUNTERS).ok(), prev: None, adapters: in_order(adapters().unwrap_or_default()), npus: npus(), buses: HashMap::new(), space: HashMap::new() }
    }

    pub fn adapters(&self) -> &[Adapter] {
        &self.adapters
    }

    /// The process table the last sample was made from.
    pub fn procs(&self) -> &[Proc] {
        self.prev.as_ref().map_or(&[], |p| &p.1)
    }

    /// One sample. The first call has no CPU, GPU or disk rates yet (zero).
    pub fn sample(&mut self) -> Res<Sample> {
        let now = Instant::now();
        let procs_now = procs::snapshot_full()?;
        let pdh_ok = self.pdh.as_ref().is_some_and(|p| p.collect().is_ok());
        let get = |i: usize| if pdh_ok { self.pdh.as_ref().map(|p| p.array(i)).unwrap_or_default() } else { Vec::new() };
        let (engine, proc_mem, adapter_mem) = (get(C_ENGINE), get(C_PROC_MEM), get(C_ADAPTER_MEM));
        let slot = |luid: &str| self.adapters.iter().position(|a| a.luid.eq_ignore_ascii_case(luid)).map(|i| i.min(1));
        let gpu = gpu_utilization(&engine);
        let mut totals = Totals::default();
        for (n, a) in self.adapters.iter().enumerate() {
            let i = n.min(1);
            let util = gpu.adapter.get(&a.luid.to_ascii_lowercase()).copied().unwrap_or(0.0).min(100.0);
            let used: u64 = adapter_mem.iter().filter(|(n, _)| luid_of(n).eq_ignore_ascii_case(&a.luid)).map(|(_, v)| *v as u64).sum();
            match (&mut totals.gpu[i], &mut totals.vram[i]) {
                // A third GPU and more share the second place: the busiest one's load, and all their memory.
                (Some((name, busiest)), Some((all_used, all_total))) => {
                    name.push_str(&format!(", {}", a.name));
                    *busiest = busiest.max(util);
                    *all_used += used;
                    *all_total += a.dedicated_total;
                }
                (gpu, vram) => {
                    *gpu = Some((a.name.clone(), util));
                    *vram = Some((used, a.dedicated_total));
                }
            }
        }
        totals.npu = self.npus.first().map(|(luid, name)| (name.clone(), gpu.adapter.get(&luid.to_ascii_lowercase()).copied().unwrap_or(0.0).min(100.0)));
        let (idle, read, write) = (get(C_DISK_IDLE), get(C_DISK_READ), get(C_DISK_WRITE));
        let total = |v: &[(String, f64)]| v.iter().find(|(n, _)| n == "_Total").map_or(0.0, |(_, x)| *x);
        totals.disk_bps = total(&read) + total(&write);
        for (inst, idle_pct) in idle.iter().filter(|(n, _)| n != "_Total") {
            let Some((number, letters)) = disk_instance(inst) else { continue };
            let of = |v: &[(String, f64)]| v.iter().find(|(n, _)| n == inst).map_or(0.0, |(_, x)| *x);
            let bus = self.buses.entry(number).or_insert_with(|| disk_bus(number)).clone();
            // Sizes change slowly: asked once a minute, not every second.
            let (total, free) = match self.space.get(&letters) {
                Some((at, s)) if now.saturating_duration_since(*at) < SPACE_EVERY => *s,
                _ => {
                    let s = space(&letters);
                    self.space.insert(letters.clone(), (now, s));
                    s
                }
            };
            totals.disks.push(Disk { number, letters, bus, active_pct: if self.prev.is_some() { (100.0 - idle_pct).clamp(0.0, 100.0) } else { 0.0 }, read_bps: of(&read), write_bps: of(&write), total, free });
        }
        totals.disks.sort_by_key(|d| d.number);
        let received = get(C_NET_RECEIVED);
        for (inst, sent) in get(C_NET_SENT).iter().filter(|(n, _)| !virtual_adapter(n)) {
            let received_bps = received.iter().find(|(n, _)| n == inst).map_or(0.0, |(_, x)| *x);
            totals.nets.push(Net { name: inst.replace('[', "(").replace(']', ")"), sent_bps: *sent, received_bps });
        }
        let (mem_used, mem_total) = memory();
        totals.mem_used = mem_used;
        totals.mem_total = mem_total;
        #[cfg(windows)]
        let net = connections();
        #[cfg(target_os = "linux")]
        let net = self.pdh.as_ref().map(Pdh::connections).unwrap_or_default();

        let (cpu, io_before, secs) = match &self.prev {
            Some((t, before)) => {
                let el = now.saturating_duration_since(*t);
                let io: HashMap<(u32, u64), u64> = before.iter().map(|p| ((p.pid, p.created), io_total(p))).collect();
                (procs::cpu_percent(before, &procs_now, el), io, el.as_secs_f64())
            }
            None => (HashMap::new(), HashMap::new(), 0.0),
        };
        let mut vram_by_pid: HashMap<u32, u64> = HashMap::new();
        for (inst, v) in &proc_mem {
            if let Some(pid) = pid_of(inst) {
                *vram_by_pid.entry(pid).or_default() += *v as u64;
            }
        }
        let mut gpu_by_pid: HashMap<u32, [f64; 2]> = HashMap::new();
        for ((pid, luid), v) in &gpu.process {
            if let Some(i) = slot(luid) {
                let shown = &mut gpu_by_pid.entry(*pid).or_default()[i];
                *shown = shown.max(v.min(100.0));
            }
        }
        let mut rows = Vec::with_capacity(procs_now.len());
        for p in procs_now.iter().filter(|p| p.pid != 0) {
            let key = (p.pid, p.created);
            let io_now = io_total(p);
            let io_bps = if secs > 0.0 { io_now.saturating_sub(*io_before.get(&key).unwrap_or(&io_now)) as f64 / secs } else { 0.0 };
            let (conns, remote) = net.get(&p.pid).cloned().unwrap_or_default();
            rows.push(ProcRow {
                pid: p.pid,
                created: p.created,
                name: p.name.clone(),
                cpu_pct: cpu.get(&key).copied().unwrap_or(0.0),
                private_bytes: p.private_bytes,
                io_bps,
                gpu_pct: gpu_by_pid.get(&p.pid).copied().unwrap_or_default(),
                vram: vram_by_pid.get(&p.pid).copied().unwrap_or(0),
                net_conns: conns,
                remote,
            });
        }
        totals.cpu_pct = rows.iter().map(|r| r.cpu_pct).sum::<f64>().min(100.0);
        totals.net_conns = rows.iter().map(|r| r.net_conns).sum();
        self.prev = Some((now, procs_now));
        Ok(Sample { totals, procs: rows })
    }
}

/// Only the GPU engine counter: which programs use the NVIDIA GPU. Two calls a moment apart give
/// rates (the first primes the counter). Much cheaper than a whole `Sampler` sample.
pub struct GpuUsers(Option<Pdh>, Vec<Adapter>);

impl Default for GpuUsers {
    fn default() -> GpuUsers {
        GpuUsers(Pdh::open(&COUNTERS[..1]).ok(), adapters().unwrap_or_default())
    }
}

impl GpuUsers {
    /// (utilization %, pid) of each process on the NVIDIA GPU.
    pub fn nvidia(&self) -> Res<Vec<(f64, u32)>> {
        let p = self.0.as_ref().ok_or("the GPU counters cannot be read")?;
        p.collect()?;
        let nvidia = |luid: &str| self.1.iter().any(|a| a.nvidia && a.luid.eq_ignore_ascii_case(luid));
        Ok(gpu_utilization(&p.array(C_ENGINE)).process.into_iter().filter(|((_, luid), _)| nvidia(luid)).map(|((pid, _), v)| (v.min(100.0), pid)).collect())
    }
}

impl Default for Sampler {
    fn default() -> Self {
        Sampler::new()
    }
}

/// "1 D: E:" (a PhysicalDisk instance) → (1, "D: E:").
pub fn disk_instance(inst: &str) -> Option<(u32, String)> {
    let (n, rest) = inst.split_once(' ').unwrap_or((inst, ""));
    Some((n.parse().ok()?, rest.trim().to_string()))
}

/// Adapters Windows makes for its own tunnels and debugging, not hardware anyone plugged in.
#[cfg(windows)]
fn virtual_adapter(name: &str) -> bool {
    let n = name.to_lowercase();
    ["isatap", "teredo", "6to4", "loopback", "kernel debug", "wan miniport", "pseudo-interface"].iter().any(|v| n.contains(v))
}

/// Size and free space of drive letters such as "C: D:".
#[cfg(windows)]
fn space(letters: &str) -> (u64, u64) {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut sum = (0u64, 0u64);
    for l in letters.split_whitespace() {
        let (mut free, mut total) = (0u64, 0u64);
        let root = windows::core::HSTRING::from(format!("{l}\\"));
        if unsafe { GetDiskFreeSpaceExW(&root, Some(&mut free), Some(&mut total), None) }.is_ok() {
            sum = (sum.0 + total, sum.1 + free);
        }
    }
    sum
}

/// How a disk is connected, from its storage descriptor. Opened with no access rights: no admin needed.
#[cfg(windows)]
fn disk_bus(number: u32) -> String {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY, StorageDeviceProperty};
    let path = windows::core::HSTRING::from(format!(r"\\.\PhysicalDrive{number}"));
    let Ok(h) = (unsafe { CreateFileW(&path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }) else { return String::new() };
    let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, ..Default::default() };
    let mut d = STORAGE_DEVICE_DESCRIPTOR::default();
    let size = |n: usize| u32::try_from(n).unwrap_or(0);
    let ok = unsafe { DeviceIoControl(h, IOCTL_STORAGE_QUERY_PROPERTY, Some((&raw const q).cast()), size(std::mem::size_of_val(&q)), Some((&raw mut d).cast()), size(std::mem::size_of_val(&d)), None, None) }.is_ok();
    let _ = unsafe { CloseHandle(h) };
    // STORAGE_BUS_TYPE
    let bus = match d.BusType.0 {
        _ if !ok => "",
        7 => "USB",
        17 => "NVMe",
        11 => "SATA",
        12 => "SD card",
        13 => "MMC",
        8 => "RAID",
        1 => "SCSI",
        3 => "ATA",
        14 | 15 => "Virtual",
        _ => "",
    };
    bus.to_string()
}

/// NPUs: hardware that can run AI models but draws nothing, via DXCore: (luid, name). DXGI does not list them.
#[cfg(windows)]
fn npus() -> Vec<(String, String)> {
    use windows::Win32::Foundation::LUID;
    use windows::Win32::Graphics::DXCore::{DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS, DXCoreCreateAdapterFactory, DriverDescription, IDXCoreAdapter, IDXCoreAdapterFactory, IDXCoreAdapterList, InstanceLuid, IsHardware};
    // DXCORE_ADAPTER_ATTRIBUTE_D3D12_GENERIC_ML (newer than this crate's headers).
    const GENERIC_ML: windows::core::GUID = windows::core::GUID::from_u128(0xb71b0d41_1088_422f_a27c_0250b7d3a988);
    let Ok(f) = (unsafe { DXCoreCreateAdapterFactory::<IDXCoreAdapterFactory>() }) else { return Vec::new() };
    let Ok(list) = (unsafe { f.CreateAdapterList::<IDXCoreAdapterList>(&[GENERIC_ML]) }) else { return Vec::new() };
    (0..unsafe { list.GetAdapterCount() })
        .filter_map(|i| {
            let a: IDXCoreAdapter = unsafe { list.GetAdapter(i) }.ok()?;
            if unsafe { a.IsAttributeSupported(&DXCORE_ADAPTER_ATTRIBUTE_D3D12_GRAPHICS) } {
                return None; // a graphics card: DXGI lists it already
            }
            let mut hardware = 0u8;
            unsafe { a.GetProperty(IsHardware, 1, (&raw mut hardware).cast()) }.ok()?;
            let mut luid = LUID::default();
            unsafe { a.GetProperty(InstanceLuid, std::mem::size_of::<LUID>(), (&raw mut luid).cast()) }.ok()?;
            let n = unsafe { a.GetPropertySize(DriverDescription) }.ok()?;
            let mut name = vec![0u8; n];
            unsafe { a.GetProperty(DriverDescription, n, name.as_mut_ptr().cast()) }.ok()?;
            let name = String::from_utf8_lossy(&name).trim_end_matches('\0').to_string();
            (hardware != 0).then(|| (format!("0x{:08X}_0x{:08X}", luid.HighPart as u32, luid.LowPart), name))
        })
        .collect()
}

fn io_total(p: &Proc) -> u64 {
    p.io_read_bytes.saturating_add(p.io_write_bytes).saturating_add(p.io_other_bytes)
}

/// `pid_1234_luid_0x00000000_0x0000D1F2_phys_0_eng_3_engtype_3D` → 1234.
pub fn pid_of(instance: &str) -> Option<u32> {
    instance.strip_prefix("pid_")?.split('_').next()?.parse().ok()
}

/// The `0xHHHHHHHH_0xLLLLLLLL` part of a GPU counter instance name ("" if none).
pub fn luid_of(instance: &str) -> String {
    let Some(i) = instance.find("luid_") else { return String::new() };
    instance[i + 5..].split('_').take(2).collect::<Vec<_>>().join("_")
}

/// `..._eng_3_engtype_3D` → "3" (the engine index on its adapter).
fn engine_of(instance: &str) -> String {
    instance.find("_eng_").map(|i| instance[i + 5..].split('_').next().unwrap_or("").to_string()).unwrap_or_default()
}

pub struct GpuUtil {
    /// lower-case luid → utilization (the busiest engine, as Task Manager shows it).
    pub adapter: HashMap<String, f64>,
    /// (pid, luid as in the instance) → the process's busiest engine.
    pub process: HashMap<(u32, String), f64>,
}

/// Per engine: sum over processes; adapter = its busiest engine; process = its busiest engine.
pub fn gpu_utilization(engine: &[(String, f64)]) -> GpuUtil {
    let mut per_engine: HashMap<(String, String), f64> = HashMap::new();
    let mut process: HashMap<(u32, String), f64> = HashMap::new();
    for (inst, v) in engine {
        let luid = luid_of(inst);
        *per_engine.entry((luid.to_ascii_lowercase(), engine_of(inst))).or_default() += v;
        if let Some(pid) = pid_of(inst) {
            let e = process.entry((pid, luid)).or_default();
            *e = e.max(*v);
        }
    }
    let mut adapter: HashMap<String, f64> = HashMap::new();
    for ((luid, _), v) in per_engine {
        let e = adapter.entry(luid).or_default();
        *e = e.max(v);
    }
    GpuUtil { adapter, process }
}

/// GPU 0 is the one built into the processor, if there is one: it has little or no memory of its own. The next is GPU 1.
fn in_order(mut all: Vec<Adapter>) -> Vec<Adapter> {
    all.sort_by_key(|a| (a.nvidia, a.dedicated_total));
    all
}

/// Hardware adapters (no software renderer) with their LUIDs, via DXGI. No device is created.
#[cfg(windows)]
fn adapters() -> Res<Vec<Adapter>> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
    let f: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(|e| format!("DXGI: {e}"))?;
    let mut out = Vec::new();
    for i in 0..8 {
        let Ok(a) = (unsafe { f.EnumAdapters1(i) }) else { break };
        let Ok(d) = (unsafe { a.GetDesc1() }) else { continue };
        if d.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let end = d.Description.iter().position(|c| *c == 0).unwrap_or(d.Description.len());
        out.push(Adapter {
            luid: format!("0x{:08X}_0x{:08X}", d.AdapterLuid.HighPart as u32, d.AdapterLuid.LowPart),
            name: String::from_utf16_lossy(d.Description.get(..end).unwrap_or_default()),
            nvidia: d.VendorId == 0x10DE,
            dedicated_total: d.DedicatedVideoMemory as u64,
        });
    }
    Ok(out)
}

#[cfg(windows)]
fn memory() -> (u64, u64) {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_err() {
        return (0, 0);
    }
    (m.ullTotalPhys.saturating_sub(m.ullAvailPhys), m.ullTotalPhys)
}

/// One TCP endpoint from the owner tables (IPv4 and IPv6).
#[derive(Debug, Clone, PartialEq)]
pub struct Tcp {
    pub pid: u32,
    pub local_port: u16,
    /// Address and port of the other side; None while it only listens.
    pub remote: Option<(std::net::IpAddr, u16)>,
    pub established: bool,
}

/// Every TCP endpoint with its owner. Read-only tables; no admin needed.
#[cfg(windows)]
pub fn tcp() -> Vec<Tcp> {
    use windows::Win32::NetworkManagement::IpHelper::{MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID};
    const ESTABLISHED: u32 = 5; // MIB_TCP_STATE_ESTAB
    let port = |p: u32| u16::from_be((p & 0xFFFF) as u16);
    let mut out = Vec::new();
    for r in rows::<MIB_TCPROW_OWNER_PID>(&table(true, AF_INET)) {
        let ip = std::net::Ipv4Addr::from(u32::from_be(r.dwRemoteAddr));
        let remote = (r.dwRemoteAddr != 0).then(|| (ip.into(), port(r.dwRemotePort)));
        out.push(Tcp { pid: r.dwOwningPid, local_port: port(r.dwLocalPort), remote, established: r.dwState == ESTABLISHED });
    }
    for r in rows::<MIB_TCP6ROW_OWNER_PID>(&table(true, AF_INET6)) {
        let ip = std::net::Ipv6Addr::from(r.ucRemoteAddr);
        let remote = (!ip.is_unspecified()).then(|| (ip.into(), port(r.dwRemotePort)));
        out.push(Tcp { pid: r.dwOwningPid, local_port: port(r.dwLocalPort), remote, established: r.dwState == ESTABLISHED });
    }
    out
}

#[cfg(windows)]
const AF_INET: u32 = 2;
#[cfg(windows)]
const AF_INET6: u32 = 23;

#[cfg(windows)]
fn table(tcp: bool, af: u32) -> Vec<u8> {
    use windows::Win32::NetworkManagement::IpHelper::{GetExtendedTcpTable, GetExtendedUdpTable, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID};
    let mut size = 0u32;
    for _ in 0..4 {
        let mut buf = vec![0u8; size as usize];
        let p = if buf.is_empty() { None } else { Some(buf.as_mut_ptr().cast()) };
        let r = unsafe {
            if tcp {
                GetExtendedTcpTable(p, &mut size, false, af, TCP_TABLE_OWNER_PID_ALL, 0)
            } else {
                GetExtendedUdpTable(p, &mut size, false, af, UDP_TABLE_OWNER_PID, 0)
            }
        };
        if r == 0 && !buf.is_empty() {
            return buf;
        }
        if r != 122 && r != 0 {
            return Vec::new(); // ERROR_INSUFFICIENT_BUFFER = 122: grow and retry
        }
        size = size.saturating_add(4096);
    }
    Vec::new()
}

#[cfg(windows)]
fn rows<T: Copy>(buf: &[u8]) -> Vec<T> {
    if buf.len() < 4 {
        return Vec::new();
    }
    let n = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let sz = std::mem::size_of::<T>();
    (0..n)
        .filter_map(|i| {
            let off = 4 + i * sz;
            (off + sz <= buf.len()).then(|| unsafe { std::ptr::read_unaligned(buf.as_ptr().add(off).cast::<T>()) })
        })
        .collect()
}

/// pid → (TCP + UDP endpoints, up to 3 remote TCP endpoints), IPv4 and IPv6. Read-only tables;
/// bytes per process need elevated mode.
#[cfg(windows)]
fn connections() -> HashMap<u32, (u32, Vec<String>)> {
    use windows::Win32::NetworkManagement::IpHelper::{MIB_UDP6ROW_OWNER_PID, MIB_UDPROW_OWNER_PID};
    let mut out: HashMap<u32, (u32, Vec<String>)> = HashMap::new();
    let mut add = |pid: u32, remote: Option<String>| {
        let e = out.entry(pid).or_default();
        e.0 += 1;
        if let Some(r) = remote
            && e.1.len() < 3
            && !e.1.contains(&r)
        {
            e.1.push(r);
        }
    };
    for t in tcp() {
        add(t.pid, t.remote.map(|(ip, port)| std::net::SocketAddr::new(ip, port).to_string()));
    }
    for r in rows::<MIB_UDPROW_OWNER_PID>(&table(false, AF_INET)) {
        add(r.dwOwningPid, None);
    }
    for r in rows::<MIB_UDP6ROW_OWNER_PID>(&table(false, AF_INET6)) {
        add(r.dwOwningPid, None);
    }
    out
}

/// A PDH query that stays open (rate counters need two collections).
#[cfg(windows)]
struct Pdh {
    q: windows::Win32::System::Performance::PDH_HQUERY,
    counters: Vec<windows::Win32::System::Performance::PDH_HCOUNTER>,
}

#[cfg(windows)]
impl Pdh {
    fn open(paths: &[&str]) -> Res<Pdh> {
        use windows::Win32::System::Performance::*;
        use windows::core::{HSTRING, PCWSTR};
        let mut q = PDH_HQUERY::default();
        let r = unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut q) };
        if r != 0 {
            return Err(format!("PdhOpenQuery: 0x{r:08x}"));
        }
        let mut counters = Vec::new();
        for p in paths {
            let mut c = PDH_HCOUNTER::default();
            // A missing counter (e.g. no GPU counters) stays a null handle: that column is empty.
            let _ = unsafe { PdhAddEnglishCounterW(q, &HSTRING::from(*p), 0, &mut c) };
            counters.push(c);
        }
        let pdh = Pdh { q, counters };
        let _ = pdh.collect(); // first collection: rates need a second one
        Ok(pdh)
    }

    fn collect(&self) -> Res<()> {
        let r = unsafe { windows::Win32::System::Performance::PdhCollectQueryData(self.q) };
        if r == 0 { Ok(()) } else { Err(format!("PdhCollectQueryData: 0x{r:08x}")) }
    }

    fn array(&self, i: usize) -> Vec<(String, f64)> {
        use windows::Win32::System::Performance::*;
        let Some(c) = self.counters.get(i).copied().filter(|c| !c.is_invalid()) else { return Vec::new() };
        let (mut size, mut count) = (0u32, 0u32);
        if unsafe { PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, None) } != PDH_MORE_DATA {
            return Vec::new();
        }
        let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
        let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        if unsafe { PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) } != 0 {
            return Vec::new();
        }
        (0..count as usize)
            .filter_map(|k| {
                let it = unsafe { &*items.add(k) };
                (it.FmtValue.CStatus <= 1).then(|| (unsafe { it.szName.to_string() }.unwrap_or_default(), unsafe { it.FmtValue.Anonymous.doubleValue }))
            })
            .collect()
    }
}

#[cfg(windows)]
impl Drop for Pdh {
    fn drop(&mut self) {
        unsafe { windows::Win32::System::Performance::PdhCloseQuery(self.q) };
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_gpu_in_the_processor_comes_first() {
        let a = |name: &str, nvidia, dedicated_total| Adapter { luid: String::new(), name: name.into(), nvidia, dedicated_total };
        let names = |all: Vec<Adapter>| in_order(all).into_iter().map(|a| a.name).collect::<Vec<_>>();
        assert_eq!(names(vec![a("RTX", true, 8), a("UHD", false, 0)]), ["UHD", "RTX"]);
        assert_eq!(names(vec![a("RX", false, 16_000), a("Ryzen", false, 512)]), ["Ryzen", "RX"]);
        assert_eq!(names(vec![a("RTX", true, 0)]), ["RTX"], "alone it is GPU 0");
    }

    #[test]
    fn gpu_counter_instance_names() {
        let i = "pid_1234_luid_0x00000000_0x0000D1F2_phys_0_eng_3_engtype_3D";
        assert_eq!(pid_of(i), Some(1234));
        assert_eq!(luid_of(i), "0x00000000_0x0000D1F2");
        assert_eq!(engine_of(i), "3");
        assert_eq!(luid_of("luid_0x00000000_0x0000D1F2_phys_0"), "0x00000000_0x0000D1F2");
        assert_eq!(pid_of("luid_0x0_0x1_phys_0"), None);
    }

    #[test]
    fn adapter_load_is_the_busiest_engine_summed_over_processes() {
        let l = "luid_0x00000000_0x0000D1F2";
        let v = vec![
            (format!("pid_1_{l}_phys_0_eng_0_engtype_3D"), 20.0),
            (format!("pid_2_{l}_phys_0_eng_0_engtype_3D"), 30.0),
            (format!("pid_2_{l}_phys_0_eng_1_engtype_VideoDecode"), 40.0),
        ];
        let g = gpu_utilization(&v);
        assert_eq!(g.adapter["0x00000000_0x0000d1f2"], 50.0, "engine 0: 20 + 30; engine 1: 40");
        assert_eq!(g.process[&(2, "0x00000000_0x0000D1F2".to_string())], 40.0);
        assert_eq!(g.process[&(1, "0x00000000_0x0000D1F2".to_string())], 20.0);
    }

    #[test]
    fn disk_instances_and_tunnel_adapters() {
        assert_eq!(disk_instance("1 D: E:"), Some((1, "D: E:".to_string())));
        let root = if cfg!(windows) { "C:" } else { "/" };
        assert_eq!(disk_instance(&format!("0 {root}")), Some((0, root.to_string())));
        assert_eq!(disk_instance("2"), Some((2, String::new())), "a disk without a letter");
        assert_eq!(disk_instance("_Total"), None);
        assert!(virtual_adapter("isatap.{1234}") && !virtual_adapter("Intel[R] Wi-Fi 6 AX210 160MHz"));
    }

    #[test]
    fn a_live_sample_lists_every_process_and_this_one() {
        let mut s = Sampler::new();
        let a = s.sample().unwrap();
        let me = std::process::id();
        assert!(a.procs.iter().any(|p| p.pid == me));
        assert!(a.procs.iter().any(|p| p.pid == if cfg!(windows) { 4 } else { 1 }), "System is listed too (nothing hidden)");
        assert!(a.totals.mem_total > 0 && a.totals.mem_used > 0);
        assert!(a.totals.disks.iter().all(|d| d.active_pct == 0.0), "one reading alone says nothing about the load: {:?}", a.totals.disks);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let t = s.sample().unwrap().totals;
        // In a container the system may lie on no disk at all.
        let on_a_disk = cfg!(windows) || std::fs::read_to_string("/proc/self/mounts").unwrap().lines().any(|l| l.starts_with("/dev/") && l.split(' ').nth(1) == Some("/"));
        assert!(!on_a_disk || t.disks.iter().any(|d| d.letters.split_whitespace().any(|m| m == if cfg!(windows) { "C:" } else { "/" }) && d.total > 0), "the system disk with its size: {:?}", t.disks);
    }
}
