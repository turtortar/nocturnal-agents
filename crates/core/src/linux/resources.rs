//! Linux resource counters, with the same instance names as the shared sampler.
use crate::resources::Tcp;
use std::collections::BTreeMap;

#[derive(Default)]
struct FdInfo {
    pdev: String,
    client: String,
    engines: BTreeMap<String, (u64, Option<u64>)>,
    vram: u64,
}

fn parse_fdinfo(text: &str) -> Option<FdInfo> {
    let mut info = FdInfo::default();
    let mut cycles = BTreeMap::<String, u64>::new();
    let mut totals = BTreeMap::<String, u64>::new();
    let mut driver = "";
    let mut vram_total = None;
    let mut vram_old = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match key {
            "drm-driver" => driver = value,
            "drm-pdev" => info.pdev = value.to_owned(),
            "drm-client-id" => info.client = value.to_owned(),
            _ => {
                let mut fields = value.split_whitespace();
                let Some(n) = fields.next().and_then(|s| s.parse::<u64>().ok()) else { continue };
                if let Some(name) = key.strip_prefix("drm-engine-").filter(|_| fields.next() == Some("ns")) {
                    info.engines.insert(name.to_owned(), (n, None));
                } else if let Some(name) = key.strip_prefix("drm-cycles-") {
                    cycles.insert(name.to_owned(), n);
                } else if let Some(name) = key.strip_prefix("drm-total-cycles-") {
                    totals.insert(name.to_owned(), n);
                } else if matches!(key, "drm-total-vram0" | "drm-memory-vram") {
                    let bytes = match fields.next() { Some("KiB") => n.saturating_mul(1024), Some("MiB") => n.saturating_mul(1048576), Some("B") => n, _ => continue };
                    if key == "drm-total-vram0" { vram_total = Some(bytes); } else { vram_old = Some(bytes); }
                }
            }
        }
    }
    if !matches!(driver, "i915" | "xe" | "amdgpu") || info.pdev.is_empty() || info.client.is_empty() { return None; }
    for (name, busy) in cycles {
        if let Some(total) = totals.get(&name) { info.engines.insert(name, (busy, Some(*total))); }
    }
    info.vram = vram_total.or(vram_old).unwrap_or(0);
    Some(info)
}

#[derive(Debug, PartialEq)]
struct Pmon {
    gpu: usize,
    pid: u32,
    engine: [f64; 4],
    vram: f64,
}

fn parse_pmon(text: &str) -> Vec<Pmon> {
    let mut columns = Vec::new();
    let mut rows = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(header) = line.strip_prefix('#') {
            let fields: Vec<_> = header.split_whitespace().collect();
            if fields.contains(&"gpu") && fields.contains(&"pid") { columns = fields; }
            continue;
        }
        let fields: Vec<_> = line.split_whitespace().collect();
        let get = |key: &str| columns.iter().position(|s| *s == key).and_then(|i| fields.get(i)).copied();
        let (Some(gpu), Some(pid)) = (get("gpu").and_then(|s| s.parse().ok()), get("pid").and_then(|s| s.parse().ok())) else { continue };
        let num = |key: &str| get(key).and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite() && *n >= 0.0).unwrap_or(0.0);
        rows.push(Pmon { gpu, pid, engine: [num("sm"), num("mem"), num("enc"), num("dec")], vram: num("fb") * 1048576.0 });
    }
    rows
}

/// "GeForce RTX 4060" from the system's list of PCI devices.
fn pci_name(ids: &str, vendor: &str, device: &str) -> Option<String> {
    let devices = ids.lines().skip_while(|l| l.split(' ').next() != Some(vendor)).skip(1).take_while(|l| l.starts_with(['\t', '#']));
    let name = devices.filter_map(|l| l.strip_prefix('\t')).find_map(|l| l.strip_prefix(device)?.strip_prefix("  "))?;
    Some(name.split_once('[').and_then(|(_, n)| n.split_once(']')).map_or(name, |(n, _)| n).to_owned())
}

fn parse_mounts(text: &str) -> BTreeMap<String, String> {
    let mut mounts = BTreeMap::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        if let (Some(dev), Some(mount)) = (fields.next(), fields.next())
            && !mount.contains(r"\040")
        { mounts.entry(dev.to_owned()).or_insert_with(|| mount.to_owned()); }
    }
    mounts
}

fn parse_endpoint(text: &str) -> Option<(std::net::IpAddr, u16)> {
    use std::net::{Ipv4Addr, Ipv6Addr};
    let (addr, port) = text.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let ip = match addr.len() {
        8 => Ipv4Addr::from(u32::from_str_radix(addr, 16).ok()?.to_le_bytes()).into(),
        32 => {
            let mut bytes = [0u8; 16];
            for (i, dst) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                dst.copy_from_slice(&u32::from_str_radix(addr.get(i * 8..i * 8 + 8)?, 16).ok()?.to_le_bytes());
            }
            let v = Ipv6Addr::from(bytes);
            v.to_ipv4_mapped().map_or_else(|| v.into(), |ip| ip.into())
        }
        _ => return None,
    };
    Some((ip, port))
}

fn parse_tcp(text: &str) -> Option<(u64, Tcp)> {
    let fields: Vec<_> = text.split_whitespace().collect();
    let (_, local_port) = parse_endpoint(fields.get(1)?)?;
    let (ip, port) = parse_endpoint(fields.get(2)?)?;
    let established = *fields.get(3)? == "01";
    let inode = fields.get(9)?.parse().ok()?;
    Some((inode, Tcp { pid: 0, local_port, remote: (!ip.is_unspecified()).then_some((ip, port)), established }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fdinfo_busy_cycles_and_vram() {
        let i = parse_fdinfo("drm-driver: i915\ndrm-pdev: 0000:00:02.0\ndrm-client-id: 42\ndrm-engine-render: 123 ns\ndrm-memory-vram: 12 KiB").unwrap_or_default();
        assert_eq!((i.pdev.as_str(), i.client.as_str(), i.engines.get("render"), i.vram), ("0000:00:02.0", "42", Some(&(123, None)), 12288));
        let x = parse_fdinfo("drm-driver: xe\ndrm-pdev: 0000:00:02.0\ndrm-client-id: 1\ndrm-cycles-rcs: 100\ndrm-total-cycles-rcs: 200\ndrm-total-vram0: 2 MiB").unwrap_or_default();
        assert_eq!((x.engines.get("rcs"), x.vram), (Some(&(100, Some(200))), 2097152));
    }

    #[test]
    fn pci_names_without_asking_the_device() {
        let ids = "8086  Intel\n\t28a0  Wrong one\n10de  NVIDIA\n\t28e0  AD107M [Other]\n\t\t28a0 1  Sub\n\t28a0  AD107M [GeForce RTX 4060 Max-Q]\nffff  End";
        assert_eq!(pci_name(ids, "10de", "28a0").as_deref(), Some("GeForce RTX 4060 Max-Q"));
        assert_eq!(pci_name(ids, "8086", "28a0").as_deref(), Some("Wrong one"));
        assert_eq!(pci_name(ids, "ffff", "28a0"), None);
    }

    #[test]
    fn pmon_uses_columns_and_skips_empty_rows() {
        let rows = parse_pmon("# gpu pid type sm mem enc dec jpg ofa fb command\n# Idx # C/G % % % % % % MB name\n0 42 G 12 3 - 4 - - 20 app\n0 - - - - - - - - - -");
        assert_eq!(rows, vec![Pmon { gpu: 0, pid: 42, engine: [12.0, 3.0, 0.0, 4.0], vram: 20971520.0 }]);
    }

    #[test]
    fn tcp_addresses_and_inode() {
        let row = "0: 0100007F:0016 0200007F:ABCD 01 00000000:00000000 00:00000000 00000000 1000 0 1234";
        let t = parse_tcp(row);
        assert_eq!(t, Some((1234, Tcp { pid: 0, local_port: 22, remote: Some((std::net::Ipv4Addr::new(127, 0, 0, 2).into(), 0xabcd)), established: true })));
        assert_eq!(parse_endpoint("0000000000000000FFFF00000100007F:0016"), Some((std::net::Ipv4Addr::LOCALHOST.into(), 22)));
        assert!(parse_tcp("0: broken").is_none());
    }

    #[test]
    fn mounts_keep_first_and_skip_spaces() {
        let m = parse_mounts("/dev/nvme0n1p2 / btrfs rw 0 0\n/dev/nvme0n1p2 /home btrfs rw 0 0\n/dev/sdb1 /a\\040b ext4 rw 0 0\n/dev/sdc1 /boot ext4 rw 0 0");
        assert_eq!(m.get("/dev/nvme0n1p2").map(String::as_str), Some("/"));
        assert_eq!(m.get("/dev/sdc1").map(String::as_str), Some("/boot"));
        assert!(!m.contains_key("/dev/sdb1"));
    }
}

#[cfg(target_os = "linux")]
mod live {
    use super::*;
    use crate::linux::{desktop::ssh_ports, read, read_proc, run, sensors::{awake, graphics_devices}};
    use crate::procs::parse_stat;
    use crate::resources::Adapter;
    use crate::util::Res;
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    fn luid(addr: &str) -> Option<String> {
        let (domain, rest) = addr.split_once(':')?;
        let (bus, rest) = rest.split_once(':')?;
        let (dev, func) = rest.split_once('.')?;
        let hex = |s: &str| u32::from_str_radix(s, 16).ok();
        Some(format!("0x{:08X}_0x{:08X}", hex(domain)?, hex(bus)? << 8 | hex(dev)? << 3 | hex(func)?))
    }

    fn pci_luid(p: &Path) -> Option<String> { luid(p.file_name()?.to_str()?) }
    fn vendor(p: &Path) -> String { read(p.join("vendor")).unwrap_or_default() }
    fn number(p: impl AsRef<Path>) -> Option<u64> { read(p)?.parse().ok() }

    pub(crate) fn adapters() -> Res<Vec<Adapter>> {
        let mut out = Vec::new();
        let ids = ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids"].iter().find_map(|p| std::fs::read(p).ok()).unwrap_or_default();
        let ids = String::from_utf8_lossy(&ids);
        for p in graphics_devices() {
            let Some(addr) = p.file_name().and_then(|s| s.to_str()) else { continue };
            let Some(luid) = luid(addr) else { continue };
            let v = vendor(&p);
            let nvidia = v == "0x10de";
            let maker = match v.as_str() { "0x8086" => "Intel", "0x10de" => "NVIDIA", "0x1002" => "AMD", _ => "" };
            // Not lspci: it reads the device itself, which wakes a sleeping GPU.
            let device = read(p.join("device")).unwrap_or_default();
            let name = pci_name(&ids, v.trim_start_matches("0x"), device.trim_start_matches("0x")).unwrap_or_else(|| "graphics".to_owned());
            let name = if name.starts_with(maker) { name } else { format!("{maker} {name}") };
            let dedicated_total = if nvidia && awake(&p) {
                run("nvidia-smi", &["--query-gpu=memory.total", "--format=csv,noheader,nounits"]).ok()
                    .and_then(|s| s.lines().next()?.trim().parse::<u64>().ok()).unwrap_or(0).saturating_mul(1048576)
            } else if v == "0x1002" { number(p.join("mem_info_vram_total")).unwrap_or(0) } else { 0 };
            out.push(Adapter { luid, name, nvidia, dedicated_total });
        }
        Ok(out)
    }

    fn npu_devices() -> Vec<(String, PathBuf)> {
        std::fs::read_dir("/sys/class/accel").into_iter().flatten().flatten().filter_map(|e| {
            let p = e.path().join("device").canonicalize().ok()?;
            Some((pci_luid(&p)?, p))
        }).collect()
    }

    pub(crate) fn npus() -> Vec<(String, String)> {
        npu_devices().into_iter().map(|(l, _)| (l, "NPU".into())).collect()
    }

    fn disks() -> Vec<PathBuf> {
        let mut out: Vec<_> = std::fs::read_dir("/sys/block").into_iter().flatten().flatten().map(|e| e.path())
            .filter(|p| {
                let n = p.file_name().unwrap_or_default().to_string_lossy();
                !["loop", "zram", "ram", "dm-", "md", "sr"].iter().any(|s| n.starts_with(s)) && number(p.join("size")).is_some_and(|n| n > 0)
            }).collect();
        out.sort();
        out
    }

    /// Where each disk is mounted ("/ /boot"), by its name.
    fn mount_points(disks: &[PathBuf], mounts: &str) -> HashMap<String, String> {
        let mounts: BTreeMap<_, _> = parse_mounts(mounts).into_iter().filter(|(dev, _)| dev.starts_with('/'))
            .map(|(dev, at)| (own_name(&dev, &at).unwrap_or_else(|| dev.into()), at)).collect();
        let get = |dev: &Path| mounts.get(&Path::new("/dev").join(dev.file_name()?)).cloned();
        let entries = |p: &Path| {
            let mut v: Vec<_> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect();
            v.sort();
            v
        };
        disks.iter().map(|p| {
            let mut found: Vec<_> = entries(p).iter().filter(|p| p.join("partition").exists())
                .filter_map(|part| get(part).or_else(|| entries(&part.join("holders")).iter().find_map(|h| get(h)))).collect();
            if found.is_empty() { found.extend(get(p)); }
            (p.file_name().unwrap_or_default().to_string_lossy().into_owned(), found.join(" "))
        }).collect()
    }

    /// The kernel's own name of a mounted device ("/dev/dm-0", "/dev/sda1"), found by its number. The list of mounts can have
    /// another: a link ("/dev/mapper/root"), or "/dev/root" on a PC started without an initial ramdisk.
    fn own_name(dev: &str, at: &str) -> Option<PathBuf> {
        use std::os::unix::fs::MetadataExt;
        let number = std::fs::metadata(dev).map(|m| m.rdev()).or_else(|_| std::fs::metadata(at).map(|m| m.dev())).ok()?;
        let sys = Path::new("/sys/dev/block").join(format!("{}:{}", libc::major(number), libc::minor(number))).canonicalize().ok()?;
        Some(Path::new("/dev").join(sys.file_name()?))
    }

    pub(crate) fn disk_bus(number: u32) -> String {
        let d = disks();
        let Some(p) = d.get(number as usize) else { return String::new() };
        let n = p.file_name().unwrap_or_default().to_string_lossy();
        let path = p.canonicalize().unwrap_or_default();
        let path = path.to_string_lossy();
        if n.starts_with("nvme") { "NVMe" }
        else if n.starts_with("mmcblk") {
            match read(p.join("device/type")).as_deref() { Some("SD") => "SD card", Some("MMC") => "MMC", _ => "" }
        } else if path.contains("/usb") { "USB" }
        else if path.contains("/ata") { "SATA" }
        else if path.contains("/virtio") { "Virtual" }
        else { "" }.to_owned()
    }

    pub(crate) fn space(mounts: &str) -> (u64, u64) {
        let mut sum = (0u64, 0u64);
        for mount in mounts.split_whitespace() {
            let Ok(p) = std::ffi::CString::new(mount) else { continue };
            let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(p.as_ptr(), &mut s) } == 0 {
                sum.0 = sum.0.saturating_add(s.f_blocks.saturating_mul(s.f_frsize));
                sum.1 = sum.1.saturating_add(s.f_bavail.saturating_mul(s.f_frsize));
            }
        }
        sum
    }

    pub(crate) fn virtual_adapter(name: &str) -> bool {
        ["isatap", "teredo", "6to4", "loopback", "kernel debug", "wan miniport", "pseudo-interface"].iter().any(|v| name.to_lowercase().contains(v))
            || ["docker", "veth", "virbr", "br-", "tun", "wg", "tailscale"].iter().any(|v| name.starts_with(v))
    }

    pub(crate) fn memory() -> (u64, u64) {
        let s = read("/proc/meminfo").unwrap_or_default();
        let value = |key: &str| s.lines().find_map(|line| line.strip_prefix(key)?.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0).saturating_mul(1024);
        let total = value("MemTotal:");
        (total.saturating_sub(value("MemAvailable:")), total)
    }

    fn processes() -> Vec<u32> {
        let mut out: Vec<_> = std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect();
        out.sort_unstable();
        out
    }

    /// What the open files of processes tell, all from one walk. The files of other users' processes cannot be read.
    #[derive(Default)]
    struct Files {
        /// Sockets: number → process. One that several share belongs to the first.
        sockets: HashMap<u64, u32>,
        /// Open graphics devices: (process, what the driver says about it).
        graphics: Vec<(u32, PathBuf)>,
    }

    fn open_files(pids: impl IntoIterator<Item = u32>) -> Files {
        let mut out = Files::default();
        for pid in pids {
            for e in std::fs::read_dir(format!("/proc/{pid}/fd")).into_iter().flatten().flatten() {
                let Ok(target) = e.path().read_link() else { continue };
                let Some(target) = target.to_str() else { continue };
                if let Some(inode) = target.strip_prefix("socket:[").and_then(|s| s.strip_suffix(']')?.parse().ok()) {
                    out.sockets.entry(inode).or_insert(pid);
                } else if target.starts_with("/dev/dri/") {
                    out.graphics.push((pid, Path::new("/proc").join(pid.to_string()).join("fdinfo").join(e.file_name())));
                }
            }
        }
        out
    }

    /// The network connections, each with the number of its socket.
    fn table(tcp: bool) -> Vec<(u64, Tcp)> {
        let paths = if tcp { ["/proc/net/tcp", "/proc/net/tcp6"] } else { ["/proc/net/udp", "/proc/net/udp6"] };
        paths.iter().filter_map(read).flat_map(|s| s.lines().skip(1).filter_map(parse_tcp).collect::<Vec<_>>()).collect()
    }

    fn own(rows: &mut [(u64, Tcp)], sockets: &HashMap<u64, u32>) {
        for (inode, t) in rows.iter_mut().filter(|(inode, t)| *inode != 0 && t.pid == 0) {
            t.pid = sockets.get(inode).copied().unwrap_or(0);
        }
    }

    fn unknown_ssh(t: &Tcp) -> bool {
        t.pid == 0 && t.established && ssh_ports().contains(&t.local_port)
    }

    /// The processes of SSH's server that stand for one connection each. One connection has two, the second started by the
    /// first: only the first counts. They are "sshd-session" since OpenSSH 9.8 and were "sshd" before, like the listener.
    fn ssh_sessions(sshd: &[(u32, u32, bool)]) -> Vec<u32> {
        let named = |pid: u32| sshd.iter().find(|p| p.0 == pid);
        sshd.iter().filter(|(_, parent, session)| match (session, named(*parent)) {
            (true, parent) => parent.is_none_or(|p| !p.2),
            (false, Some(listener)) => !listener.2 && named(listener.1).is_none(),
            (false, None) => false, // the listener itself
        }).map(|p| p.0).collect()
    }

    #[cfg(test)]
    #[test]
    fn one_ssh_process_for_each_connection() {
        assert_eq!(ssh_sessions(&[(10, 1, false), (11, 10, true), (12, 11, true), (13, 10, true), (14, 13, true)]), [11, 13], "OpenSSH 9.8 and later");
        assert_eq!(ssh_sessions(&[(10, 1, false), (11, 10, false), (12, 11, false), (13, 10, false)]), [11, 13], "before");
    }

    /// ponytail: a session without a readable fd table is matched by port and unused PID.
    fn own_ssh(rows: &mut [(u64, Tcp)]) {
        if !rows.iter().any(|(_, t)| unknown_ssh(t)) { return; }
        let used: HashSet<_> = rows.iter().map(|(_, t)| t.pid).collect();
        let mut sshd = Vec::new();
        for pid in processes() {
            let Some(stat) = read_proc(pid, "stat") else { continue };
            if let Some(s) = parse_stat(&stat) && ["sshd", "sshd-session"].contains(&s.comm) { sshd.push((pid, s.ppid, s.comm != "sshd")); }
        }
        let mut available = ssh_sessions(&sshd).into_iter().filter(|p| !used.contains(p));
        for (_, t) in rows.iter_mut().filter(|(_, t)| unknown_ssh(t)) {
            t.pid = available.next().unwrap_or(0);
        }
    }

    pub fn tcp() -> Vec<Tcp> {
        let mut rows = table(true);
        own(&mut rows, &open_files(processes()).sockets);
        own_ssh(&mut rows);
        rows.into_iter().map(|(_, t)| t).collect()
    }

    /// Only the connections with another computer, and `pid` = 0 unless one of `likely` has it or it comes in at one of
    /// `ports`: looking through the open files of every process is what costs.
    pub(crate) fn tcp_outside(likely: &[u32], ports: &[u16]) -> Vec<Tcp> {
        let mut rows = table(true);
        rows.retain(|(_, t)| t.established && t.remote.is_some_and(|(ip, _)| !ip.is_loopback()));
        if !rows.is_empty() {
            own(&mut rows, &open_files(likely.iter().copied()).sockets);
            own_ssh(&mut rows);
            if rows.iter().any(|(_, t)| t.pid == 0 && ports.contains(&t.local_port)) {
                own(&mut rows, &open_files(processes()).sockets);
            }
        }
        rows.into_iter().map(|(_, t)| t).collect()
    }

    /// How many connections each process has, and with whom.
    fn connections(sockets: &HashMap<u64, u32>) -> HashMap<u32, (u32, Vec<String>)> {
        let mut rows = table(true);
        own(&mut rows, sockets);
        own_ssh(&mut rows);
        let mut out: HashMap<u32, (u32, Vec<String>)> = HashMap::new();
        for (_, t) in rows {
            let e = out.entry(t.pid).or_default();
            e.0 += 1;
            if let Some((ip, port)) = t.remote
                && e.1.len() < 3
            {
                let r = std::net::SocketAddr::new(ip, port).to_string();
                if !e.1.contains(&r) { e.1.push(r); }
            }
        }
        for (inode, _) in table(false) { out.entry(sockets.get(&inode).copied().unwrap_or(0)).or_default().0 += 1; }
        out
    }
    type Array = Vec<(String, f64)>;
    type Arrays = [Array; 8];

    #[derive(Default)]
    struct NvidiaCache {
        started: Option<Instant>,
        running: bool,
        arrays: [Array; 3],
    }

    static NVIDIA: Mutex<NvidiaCache> = Mutex::new(NvidiaCache { started: None, running: false, arrays: [Vec::new(), Vec::new(), Vec::new()] });

    fn nvidia_sample() -> [Array; 3] {
        let devices: Vec<_> = graphics_devices().into_iter().filter(|p| vendor(p) == "0x10de").collect();
        if devices.is_empty() || !devices.iter().all(|p| awake(p)) {
            return Default::default();
        }
        let Ok(mut cache) = NVIDIA.lock() else { return Default::default() };
        // Asking keeps an awake GPU from going to sleep: while nobody uses it, only every 30 s.
        let every = Duration::from_secs(if cache.arrays[1].is_empty() { 30 } else { 3 });
        if !cache.running && cache.started.is_none_or(|t| t.elapsed() >= every) {
            cache.started = Some(Instant::now());
            cache.running = true;
            std::thread::spawn(move || {
                let mut out: [Array; 3] = Default::default();
                if devices.iter().all(|p| awake(p)) {
                    // ponytail: pmon numbers the GPUs in PCI order, as nvidia-smi does unless told otherwise.
                    let rows = run("nvidia-smi", &["pmon", "-c", "1", "-s", "um"]).map(|s| parse_pmon(&s)).unwrap_or_default();
                    for row in &rows {
                        let Some(l) = devices.get(row.gpu).and_then(|p| pci_luid(p)) else { continue };
                        let inst = format!("pid_{}_luid_{l}_phys_0", row.pid);
                        for (i, (name, value)) in ["3D", "Memory", "VideoEncode", "VideoDecode"].into_iter().zip(row.engine).enumerate() {
                            out[0].push((format!("{inst}_eng_{i}_engtype_{name}"), value));
                        }
                        out[1].push((inst, row.vram));
                    }
                    if devices.iter().all(|p| awake(p))
                        && let Ok(s) = run("nvidia-smi", &["--query-gpu=utilization.gpu,memory.used", "--format=csv,noheader,nounits"])
                    {
                        for (i, line) in s.lines().enumerate() {
                            let Some(l) = devices.get(i).and_then(|p| pci_luid(p)) else { continue };
                            let Some((usage, mem)) = line.split_once(',') else { continue };
                            let inst = format!("luid_{l}_phys_0");
                            if !rows.iter().any(|r| r.gpu == i)
                                && let Ok(v) = usage.trim().parse::<f64>() { out[0].push((format!("{inst}_eng_0_engtype_3D"), v)); }
                            if let Ok(v) = mem.trim().parse::<f64>() { out[2].push((inst, v * 1048576.0)); }
                        }
                    }
                }
                if let Ok(mut c) = NVIDIA.lock() {
                    c.arrays = out;
                    c.running = false;
                }
            });
        }
        cache.arrays.clone()
    }

    #[derive(Default)]
    struct State {
        last: Option<Instant>,
        raw: HashMap<String, (u64, u64)>,
        arrays: Arrays,
        connections: HashMap<u32, (u32, Vec<String>)>,
        /// The mounts, and by disk where it is mounted: only worked out again when they change.
        mounts: (String, HashMap<String, String>),
    }

    pub(crate) struct Pdh {
        indices: Vec<usize>,
        state: Mutex<State>,
    }

    impl Pdh {
        pub(crate) fn open(paths: &[&str]) -> Res<Pdh> {
            let indices = paths.iter().map(|p| match p.rsplit('\\').next().unwrap_or("") {
                "Utilization Percentage" => 0,
                "Dedicated Usage" if p.contains("Process") => 1,
                "Dedicated Usage" => 2,
                "% Idle Time" => 3,
                "Disk Read Bytes/sec" => 4,
                "Disk Write Bytes/sec" => 5,
                "Bytes Sent/sec" => 6,
                "Bytes Received/sec" => 7,
                _ => 8,
            }).collect();
            let pdh = Pdh { indices, state: Mutex::new(State::default()) };
            pdh.collect()?;
            Ok(pdh)
        }

        pub(crate) fn collect(&self) -> Res<()> {
            let mut s = self.state.lock().map_err(|_| "resource counters unavailable")?;
            let s = &mut *s;
            let now = Instant::now();
            let secs = s.last.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64());
            let mut raw = HashMap::new();
            let mut delta = |key: String, a: u64, b: u64| {
                let d = s.raw.get(&key).map_or((0, 0), |&(x, y)| (a.saturating_sub(x), b.saturating_sub(y)));
                raw.insert(key, (a, b));
                d
            };
            let mut arrays: Arrays = Default::default();
            let need = |i| self.indices.contains(&i);
            let (graphics, network) = (need(0) || need(1), need(6) || need(7));
            let files = if graphics || network { open_files(processes()) } else { Files::default() };
            if graphics {
                let mut clients = HashSet::new();
                let mut engines = BTreeMap::<(String, String, u32), f64>::new();
                let mut mem = BTreeMap::<String, u64>::new();
                for (pid, info) in files.graphics {
                    let Some(f) = read(info).and_then(|s| parse_fdinfo(&s)) else { continue };
                    let Some(l) = luid(&f.pdev) else { continue };
                    if !clients.insert((f.pdev.clone(), f.client.clone())) { continue; }
                    if need(1) && f.vram > 0 {
                        let total = mem.entry(format!("pid_{pid}_luid_{l}_phys_0")).or_default();
                        *total = total.saturating_add(f.vram);
                    }
                    if need(0) {
                        for (engine, (busy, total)) in f.engines {
                            let (d, t) = delta(format!("drm:{}:{}:{engine}", f.pdev, f.client), busy, total.unwrap_or(0));
                            let denom = if total.is_some() { t as f64 } else { secs * 1e9 };
                            let pct = if denom > 0.0 { 100.0 * d as f64 / denom } else { 0.0 };
                            *engines.entry((l.clone(), engine, pid)).or_default() += pct.clamp(0.0, 100.0);
                        }
                    }
                }
                let mut indices = BTreeMap::new();
                for ((l, e, pid), pct) in engines {
                    let next = indices.len();
                    let i = indices.entry((l.clone(), e.clone())).or_insert(next);
                    arrays[0].push((format!("pid_{pid}_luid_{l}_phys_0_eng_{i}_engtype_{e}"), pct));
                }
                arrays[1].extend(mem.into_iter().map(|(n, v)| (n, v as f64)));
                if need(0) {
                    for (l, p) in npu_devices() {
                        if let Some(busy) = number(p.join("npu_busy_time_us")) {
                            let (d, _) = delta(format!("npu:{l}"), busy, 0);
                            let pct = if secs > 0.0 { 100.0 * d as f64 / (secs * 1e6) } else { 0.0 };
                            arrays[0].push((format!("luid_{l}_phys_0_eng_0_engtype_Compute"), pct.clamp(0.0, 100.0)));
                        }
                    }
                }
            }
            if need(2) {
                for p in graphics_devices() {
                    if vendor(&p) == "0x1002" && awake(&p)
                        && let (Some(l), Some(bytes)) = (pci_luid(&p), number(p.join("mem_info_vram_used")))
                    { arrays[2].push((format!("luid_{l}_phys_0"), bytes as f64)); }
                }
            }
            if need(0) {
                // AMD's driver knows the load of the whole GPU, also from programs of other users.
                for p in graphics_devices() {
                    if vendor(&p) == "0x1002" && awake(&p)
                        && let (Some(l), Some(busy)) = (pci_luid(&p), number(p.join("gpu_busy_percent")))
                    { arrays[0].push((format!("luid_{l}_phys_0_eng_999_engtype_3D"), busy as f64)); }
                }
            }
            if need(0) || need(1) || need(2) {
                for (i, a) in nvidia_sample().into_iter().enumerate() {
                    if need(i) { arrays[i].extend(a); }
                }
            }
            if need(3) || need(4) || need(5) {
                let disks = disks();
                let mounts = read("/proc/self/mounts").unwrap_or_default();
                if mounts != s.mounts.0 || disks.len() != s.mounts.1.len() {
                    let points = mount_points(&disks, &mounts);
                    s.mounts = (mounts, points);
                }
                let diskstats = read("/proc/diskstats").unwrap_or_default();
                let diskstats: Vec<Vec<_>> = diskstats.lines().map(|l| l.split_whitespace().collect()).collect();
                for (i, p) in disks.iter().enumerate() {
                    let name = p.file_name().unwrap_or_default().to_string_lossy();
                    let Some(fields) = diskstats.iter().find(|f| f.get(2) == Some(&name.as_ref())) else { continue };
                    let value = |i: usize| fields.get(i)?.parse::<u64>().ok();
                    let (Some(r), Some(w), Some(busy)) = (value(5), value(9), value(12)) else { continue };
                    let (dr, dw) = delta(format!("disk:{name}"), r, w);
                    let (db, _) = delta(format!("busy:{name}"), busy, 0);
                    let inst = format!("{i} {}", s.mounts.1.get(name.as_ref()).map_or("", String::as_str));
                    let rate = |v| if secs > 0.0 { v as f64 * 512.0 / secs } else { 0.0 };
                    let idle = if secs > 0.0 { (100.0 - 0.1 * db as f64 / secs).clamp(0.0, 100.0) } else { 100.0 };
                    arrays[3].push((inst.clone(), idle));
                    arrays[4].push((inst.clone(), rate(dr)));
                    arrays[5].push((inst, rate(dw)));
                }
                for i in [4, 5] {
                    let total = arrays[i].iter().map(|(_, v)| v).sum();
                    arrays[i].push(("_Total".into(), total));
                }
            }
            if network {
                s.connections = connections(&files.sockets);
                let net = read("/proc/net/dev").unwrap_or_default();
                for line in net.lines().skip(2) {
                    let Some((name, counters)) = line.split_once(':') else { continue };
                    let name = name.trim();
                    let p = Path::new("/sys/class/net").join(name);
                    if !p.join("device").exists() || !matches!(read(p.join("operstate")).as_deref(), Some("up" | "unknown")) { continue; }
                    let mut v = counters.split_whitespace();
                    let (Some(r), Some(t)) = (v.next().and_then(|s| s.parse().ok()), v.nth(7).and_then(|s| s.parse().ok())) else { continue };
                    let (dt, dr) = delta(format!("net:{name}"), t, r);
                    let rate = |v| if secs > 0.0 { v as f64 / secs } else { 0.0 };
                    arrays[6].push((name.to_owned(), rate(dt)));
                    arrays[7].push((name.to_owned(), rate(dr)));
                }
            }
            s.last = Some(now);
            s.raw = raw;
            s.arrays = arrays;
            Ok(())
        }

        /// Of the last `collect`, by process: how many connections, and with whom.
        pub(crate) fn connections(&self) -> HashMap<u32, (u32, Vec<String>)> {
            self.state.lock().map(|s| s.connections.clone()).unwrap_or_default()
        }

        pub(crate) fn array(&self, i: usize) -> Array {
            self.state.lock().ok().and_then(|s| s.arrays.get(*self.indices.get(i)?).cloned()).unwrap_or_default()
        }
    }
}

#[cfg(target_os = "linux")]
pub use live::tcp;
#[cfg(target_os = "linux")]
pub(crate) use live::{Pdh, adapters, disk_bus, memory, npus, space, tcp_outside, virtual_adapter};