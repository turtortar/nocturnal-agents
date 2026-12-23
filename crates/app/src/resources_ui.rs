//! The resource page: CPU, Memory, the GPUs, GPU memory, an NPU, each disk and each network
//! adapter in that order, only what this PC has;
//! a click sorts the process list by that resource. Sampled only while the page is visible, and
//! paused with the lid closed (sampling makes heat).

use crate::explorer;
use crate::later::Later;
use crate::style::{self, alert, faint};
use eframe::egui;
use nocturnal_core::agents::{AgentKind, AgentRow, Context, Role, agent_tree};
use nocturnal_core::log::{Level, log};
use nocturnal_core::procs::{Details, Proc};
use nocturnal_core::store::Store;
use nocturnal_core::task::{self, Care, Group, Member, Section, Target};
use nocturnal_core::util::{EXE, Res, now_unix, stem};
use nocturnal_core::resources::{ProcRow, Sample, Sampler};
use nocturnal_core::{power_events, procs, sensors};
use std::rc::Rc;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Elevated network mode: bytes per second per PID from the helper, and its on/off flag.
const SHELL: &str = if cfg!(windows) { "explorer" } else { "plasmashell" };

type NetRates = Arc<Mutex<BTreeMap<u32, (f64, f64)>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    Name,
    Cpu,
    Mem,
    Gpu0,
    Gpu1,
    Vram,
    Disk,
    Net,
}

type ListKey = (Option<Instant>, String, bool, bool, By, HashSet<String>, u64);

/// A line of the list.
#[derive(Clone)]
enum Item {
    /// Name, meaning, number of lines.
    Section(&'static str, &'static str, usize),
    /// A program; true = its processes are shown below it.
    Group(Group, bool),
    /// One process; true = below its program.
    One(u32, Section, bool),
}

/// The answer of a thread that writes a memory dump.
type Dumped = Arc<Mutex<Option<Result<String, String>>>>;

/// Path and access of each process, by (pid, start time).
type Files = HashMap<(u32, u64), (Option<String>, bool)>;

/// What makes the readings, and what it found the last time.
#[derive(Default)]
struct Meter {
    sampler: Option<Sampler>,
    /// Read once per process.
    files: Files,
}

/// One reading of the PC.
struct Reading {
    sample: Sample,
    /// The sample's own process table: one kernel query per reading.
    kernel: Vec<Proc>,
    tree: Vec<AgentRow>,
    files: Files,
    windows: HashSet<u32>,
    paused: Vec<(u32, u64, String)>,
}

impl Meter {
    fn read(&mut self, store: &Store) -> Res<Reading> {
        let sampler = self.sampler.get_or_insert_with(Sampler::new);
        let sample = sampler.sample()?;
        let kernel = sampler.procs().to_vec();
        let mut before = std::mem::take(&mut self.files);
        self.files = sample.procs.iter().map(|p| (p.pid, p.created)).map(|id| {
            let file = before.remove(&id).unwrap_or_else(|| {
                let d = procs::details(id.0, false, Some(id.1));
                (d.exe, d.limited_access)
            });
            (id, file)
        }).collect();
        let tree = agent_tree(&kernel, &Context::from_env());
        let windows = explorer::with_window(&kernel);
        Ok(Reading { sample, kernel, tree, files: self.files.clone(), windows, paused: task::paused(store) })
    }
}

pub struct ResourcesView {
    /// Away while the next reading is taken; it comes back with it.
    meter: Meter,
    #[cfg(target_os = "linux")]
    reading: Later<(Meter, Res<Reading>)>,
    sample: Option<Rc<Sample>>,
    /// When `sample` came.
    read_at: Option<Instant>,
    /// The meters as last made, and from which reading (its time, NVIDIA temperature).
    tiles: Option<(TilesKey, Rc<Vec<Tile>>)>,
    /// The list as last built, and what it was built from (readings, find, grouped, agents only, sort, open, network second).
    listed: Option<(ListKey, Rc<Vec<Item>>, usize, usize)>,
    last: Option<Instant>,
    tags: HashMap<u32, AgentKind>,
    lines: HashMap<u32, Line>,
    groups: Vec<Group>,
    /// The folder a Claude session works in, to tell the sessions apart.
    places: HashMap<u32, String>,
    kernel: Vec<Proc>,
    looks: explorer::Looks,
    by: By,
    agents_only: bool,
    grouped: bool,
    /// Only lines with this in their name.
    find: String,
    /// Programs whose processes are shown.
    open: HashSet<String>,
    percent: bool,
    paused: Vec<(u32, u64, String)>,
    /// What was right-clicked. The rows go on changing places below the open menu.
    menu_for: Option<(Line, Vec<Target>, Section)>,
    confirm: Option<Confirm>,
    details: Option<(Target, Details)>,
    dumped: Dumped,
    /// When the NVIDIA GPU was asked, its temperature, and the answer on its way.
    gpu_temp: (Option<Instant>, Option<f64>),
    gpu_asked: Later<Option<f64>>,
    ctx: egui::Context,
    note: Option<String>,
    error: Option<String>,
    elevated: Option<(NetRates, Arc<AtomicBool>)>,
}

impl Default for ResourcesView {
    fn default() -> Self {
        ResourcesView {
            meter: Meter::default(),
            #[cfg(target_os = "linux")]
            reading: Later::default(),
            sample: None,
            read_at: None,
            listed: None,
            tiles: None,
            last: None,
            tags: HashMap::new(),
            lines: HashMap::new(),
            groups: Vec::new(),
            places: HashMap::new(),
            kernel: Vec::new(),
            looks: explorer::Looks::default(),
            by: By::Cpu,
            agents_only: false,
            grouped: true,
            find: String::new(),
            open: HashSet::new(),
            percent: false,
            paused: Vec::new(),
            menu_for: None,
            confirm: None,
            details: None,
            dumped: Dumped::default(),
            gpu_temp: (None, None),
            gpu_asked: Later::default(),
            ctx: egui::Context::default(),
            note: None,
            error: None,
            elevated: None,
        }
    }
}

fn mb(b: u64) -> String {
    if b >= 1 << 30 { format!("{:.1} GB", b as f64 / f64::from(1u32 << 30)) } else { format!("{:.0} MB", b as f64 / f64::from(1u32 << 20)) }
}

/// "840 KB/s", "4.0 MB/s"; nothing if it is too little to matter.
fn rate(bytes_per_s: f64) -> String {
    match bytes_per_s {
        b if b < 512.0 => String::new(),
        b if b < 1_023_500.0 => format!("{:.0} KB/s", (b / 1024.0).max(1.0)),
        b => format!("{:.1} MB/s", b / 1_048_576.0),
    }
}

fn or_idle(rate: String) -> String {
    if rate.is_empty() { "Idle".into() } else { rate }
}

/// "Wi-Fi", "Ethernet": the kind of connection, as Task Manager names its tiles. Others keep their name.
fn adapter_name(description: &str) -> String {
    let d = description.to_lowercase();
    // Linux names its devices by kind: enp3s0, eth0, wlp2s0, wwan0.
    if cfg!(target_os = "linux") && let Some((_, name)) = [("en", "Ethernet"), ("eth", "Ethernet"), ("wl", "Wi-Fi"), ("ww", "Cellular")].iter().find(|(k, _)| d.starts_with(k)) {
        return (*name).into();
    }
    let kind = [("wi-fi", "Wi-Fi"), ("wireless", "Wi-Fi"), ("wlan", "Wi-Fi"), ("bluetooth", "Bluetooth"), ("tailscale", "Tailscale"), ("vethernet", "vEthernet"), ("ethernet", "Ethernet"), ("gbe", "Ethernet"), ("cellular", "Cellular"), ("mobile broadband", "Cellular")];
    kind.iter().find(|(k, _)| d.contains(k)).map_or_else(|| description.chars().take(22).collect(), |(_, name)| name.to_string())
}

/// The drive letters. On Linux one short name: paths are too long for a tile, its hint has them all.
fn disk_label(letters: &str) -> &str {
    if cfg!(windows) || letters.split(' ').any(|m| m == "/") {
        return if cfg!(windows) { letters } else { "/" };
    }
    letters.split(' ').next().and_then(|m| m.rsplit('/').next()).unwrap_or(letters)
}

/// "GPU 1 (NVIDIA)": the number Task Manager uses, and whose it is.
fn gpu_name(i: usize, adapter: Option<&str>) -> String {
    let maker = ["NVIDIA", "Intel", "AMD", "Radeon", "Qualcomm"].into_iter().find(|m| adapter.is_some_and(|a| a.contains(m)));
    maker.map_or_else(|| format!("GPU {i}"), |m| format!("GPU {i} ({m})"))
}

/// How an agent's mark looks in the list: at work, and it does not move.
const STILL: crate::mascot::Look = crate::mascot::Look { busy: true, pose: crate::mascot::Pose::Idle, age: 0.0, turned: 0.0 };

/// This app or its helper: no mystery, even where no package says so.
fn own_program(exe: &str) -> bool {
    static FOLDER: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let folder = FOLDER.get_or_init(|| std::env::current_exe().ok()?.parent().map(std::path::Path::to_path_buf));
    let exe = std::path::Path::new(exe);
    exe.parent() == folder.as_deref() && exe.file_name().is_some_and(|n| n.to_string_lossy().starts_with("nocturnal-agents"))
}

/// A tile of the page head: what it sorts by, its name, (reading, details on hover), how full.
type Tile = (Option<By>, String, (String, String), Option<f32>);
/// Time of the reading and NVIDIA temperature (bits) the tiles were made from.
type TilesKey = (Option<Instant>, Option<u64>);

/// A reading with a thin bar under it; the chosen one is lit.
fn meter(ui: &mut egui::Ui, name: &str, value: &str, full: Option<f32>, chosen: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 64.0), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, format!("{name} {value}")));
    let p = ui.painter().with_clip_rect(r);
    if resp.hovered() {
        style::own_light(ui.ctx(), resp.id);
    }
    let lit = chosen || resp.hovered() || resp.has_focus();
    p.text(r.left_top(), egui::Align2::LEFT_TOP, name, egui::FontId::proportional(13.0), if lit { style::accent() } else { faint() });
    // "12.0|of 16 GB": the part behind the line is small.
    let (big, of) = value.split_once('|').map_or((value, None), |(a, b)| (a, Some(b)));
    let end = p.text(r.left_top() + egui::vec2(0.0, 20.0), egui::Align2::LEFT_TOP, big, style::display(20.0), style::ink());
    if let Some(of) = of {
        p.text(end.right_bottom() + egui::vec2(5.0, -2.0), egui::Align2::LEFT_BOTTOM, of, egui::FontId::proportional(13.0), faint());
    }
    let bar = egui::Rect::from_min_size(egui::pos2(r.left(), r.bottom() - 10.0), egui::vec2(r.width(), 4.0));
    p.rect_filled(bar, 2.0, if lit { style::accent().gamma_multiply(0.28) } else { style::card() });
    if let Some(f) = full {
        let fill = egui::Rect::from_min_size(bar.min, egui::vec2(bar.width() * f.clamp(0.0, 1.0), 4.0));
        p.rect_filled(fill, 2.0, if lit { style::accent() } else { faint() });
    }
    resp
}

/// One process with everything the list shows.
#[derive(Clone)]
struct Line {
    row: ProcRow,
    exe: Option<String>,
    limited: bool,
}

/// What waits for the user's yes.
struct Confirm {
    what: Ask,
    targets: Vec<Target>,
    /// Set for parts of Windows.
    strong: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    End,
    Pause,
    Dump,
    RestartExplorer,
}

const GB: f64 = (1u64 << 30) as f64;
const ROW: f32 = 26.0;
/// PID, CPU, memory, GPU 0, GPU 1, VRAM, disk, network.
const WIDTHS: [f32; 8] = [58.0, 56.0, 78.0, 56.0, 56.0, 78.0, 84.0, 92.0];
/// nvidia-smi is asked at most this often, and only while the GPU is awake anyway.
const GPU_TEMP_EVERY: Duration = Duration::from_secs(15);

impl ResourcesView {
    /// Returns the agent process to show on the Agents page.
    pub fn ui(&mut self, ui: &mut egui::Ui, store: &Store, refresh: Duration, show_pid: &mut bool) -> Option<u32> {
        style::title(ui, style::icon::RESOURCES, "Resources");
        let lid_closed = power_events::lid_closed() == Some(true);
        self.ctx = ui.ctx().clone();
        if lid_closed {
            ui.label("Paused while the lid is closed: measuring makes heat too.");
        } else if self.last.is_none_or(|t| t.elapsed() >= refresh) {
            self.refresh(store);
        }
        #[cfg(target_os = "linux")]
        if let Some((meter, r)) = self.reading.take() {
            self.meter = meter;
            self.take_in(r);
        }
        self.looks.collect(ui.ctx());
        if let Some(r) = self.dumped.lock().ok().and_then(|mut d| d.take()) {
            self.tell(r);
        }
        ui.ctx().request_repaint_after(refresh);
        if let Some(e) = &self.error {
            ui.colored_label(alert(), e);
        }
        if let Some(n) = &self.note {
            ui.label(n);
        }
        let Some(s) = self.sample.clone() else {
            ui.weak("Measuring");
            return None;
        };
        self.meters(ui, &s);
        ui.add_space(8.0);
        // Read in place, not copied every frame; the helper waits at most one frame to write.
        let rates = self.elevated.as_ref().filter(|(_, a)| a.load(Ordering::Relaxed)).map(|(r, _)| r.clone());
        let net = rates.as_ref().and_then(|r| r.lock().ok());
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.find).hint_text("Find a program").margin(egui::Margin::symmetric(10, 6)).desired_width(150.0));
            ui.add_space(8.0);
            ui.checkbox(&mut self.grouped, "Group by kind").on_hover_text(if cfg!(windows) { "One line for each program, sorted into agents, apps, background, unknown and Windows" } else { "One line for each program, sorted into agents, apps, background, unknown and system" });
            ui.checkbox(&mut self.agents_only, "Only agents");
            ui.checkbox(show_pid, "Process IDs").on_hover_text(format!("The number {} gives every process (PID)", style::OS));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.elevated_ui(ui));
        });
        let show = self.table(ui, store, net.as_deref(), *show_pid);
        drop(net);
        self.confirm_ui(ui, store);
        self.details_ui(ui);
        show
    }

    /// One tile for each part this PC has, as Task Manager shows them: what it does not have is left out.
    /// The meters above the list: sorts by, name, (reading, details on hover), how full.
    fn build_tiles(&self, s: &Sample) -> Vec<Tile> {
        let t = &s.totals;
        let warm = self.gpu_temp.1.map(|c| format!("{c:.0} °C"));
        let part = |a: u64, b: u64| if b == 0 { 0.0 } else { a as f32 / b as f32 };
        // Sorts by, name, (reading, details on hover), how full (None: no known maximum). 
        let mut meters: Vec<Tile> = vec![
            (Some(By::Cpu), "Processor".into(), (format!("{:.0} %", t.cpu_pct), "All cores together".into()), Some(t.cpu_pct as f32 / 100.0)),
            (Some(By::Mem), "Memory".into(), (format!("{:.1}|of {:.0} GB", t.mem_used as f64 / GB, t.mem_total as f64 / GB), format!("{} of {}", mb(t.mem_used), mb(t.mem_total))), Some(part(t.mem_used, t.mem_total))),
        ];
        for (i, by) in [(0, By::Gpu0), (1, By::Gpu1)] {
            let Some((n, u)) = &t.gpu[i] else { continue };
            // The temperature comes from nvidia-smi, whichever number that card has here.
            let (value, more) = match warm.as_ref().filter(|_| n.contains("NVIDIA")) {
                Some(c) => (format!("{u:.0} %|{c}"), format!("{n}\nTemperature: {c}")),
                None => (format!("{u:.0} %"), n.clone()),
            };
            meters.push((Some(by), gpu_name(i, Some(n)), (value, more), Some(*u as f32 / 100.0)));
        }
        let vram: Vec<(usize, u64, u64)> = (0..2).filter_map(|i| t.vram[i].map(|(u, tot)| (i, u, tot))).filter(|v| v.2 > 0).collect();
        if !vram.is_empty() {
            let (used, total) = vram.iter().fold((0, 0), |a, v| (a.0 + v.1, a.1 + v.2));
            let more = vram.iter().map(|(i, u, tot)| format!("GPU {i}: {} of {}", mb(*u), mb(*tot))).collect::<Vec<_>>().join("\n");
            meters.push((Some(By::Vram), "GPU memory".into(), (mb(used), more), Some(part(used, total))));
        }
        if let Some((name, u)) = &t.npu {
            meters.push((None, "NPU".into(), (format!("{u:.0} %"), name.clone()), Some(*u as f32 / 100.0)));
        }
        for d in &t.disks {
            let name = if d.letters.is_empty() { format!("Disk {}", d.number) } else { format!("Disk {} ({})", d.number, disk_label(&d.letters)) };
            let size = if d.total > 0 { format!("\n{} free of {}", mb(d.free), mb(d.total)) } else { String::new() };
            let speed = format!("Read {}, written {}", or_idle(rate(d.read_bps)), or_idle(rate(d.write_bps)));
            let value = if d.bus.is_empty() { format!("{:.0} %", d.active_pct) } else { format!("{:.0} %|{}", d.active_pct, d.bus) };
            meters.push((Some(By::Disk), name, (value, format!("Busy {:.0} % of the time{size}\n{speed}{}", d.active_pct, if cfg!(windows) { String::new() } else { format!("\nMounted at {}", d.letters) })), Some(d.active_pct as f32 / 100.0)));
        }
        if t.disks.is_empty() {
            meters.push((Some(By::Disk), "Disk".into(), (or_idle(rate(t.disk_bps)).replacen(' ', "|", 1), "Read and written by all disks".into()), None));
        }
        for n in &t.nets {
            let both = rate(n.sent_bps + n.received_bps);
            meters.push((Some(By::Net), adapter_name(&n.name), (or_idle(both).replacen(' ', "|", 1), format!("{}\nSent {}, received {}", n.name, or_idle(rate(n.sent_bps)), or_idle(rate(n.received_bps)))), None));
        }
        meters.push((Some(By::Net), "Connections".into(), (format!("{}|links", t.net_conns), (if cfg!(windows) { "Open connections and listening programs. For the speed of each program, use \"Show network speed\"." } else { "Open connections and listening programs. For your own programs, use \"Show my TCP speed\"." }).into()), None));
        meters
    }

    fn meters(&mut self, ui: &mut egui::Ui, s: &Sample) {
        // The tiles are made once per reading, not every frame.
        let key = (self.read_at, self.gpu_temp.1.map(f64::to_bits));
        if self.tiles.as_ref().is_none_or(|t| t.0 != key) {
            self.tiles = Some((key, Rc::new(self.build_tiles(s))));
        }
        let Some(meters) = self.tiles.as_ref().map(|t| t.1.clone()) else { return };
        // As many tiles in a row as fit, each at least this wide; the network on a row of its own.
        let per_row = ((ui.available_width() / 118.0) as usize).max(1);
        let first_net = meters.iter().position(|m| m.0 == Some(By::Net)).unwrap_or(meters.len());
        let (parts, network) = meters.split_at(first_net);
        for (i, row) in parts.chunks(per_row).chain(network.chunks(per_row)).enumerate() {
            if i > 0 {
                ui.add_space(6.0);
            }
            ui.columns(per_row, |c| {
                for (col, (by, name, (value, more), full)) in c.iter_mut().zip(row) {
                    let chosen = by.is_some_and(|b| self.by == b);
                    let hint = if by.is_some() { "\nClick to sort the list by this" } else { "" };
                    if meter(col, name, value, *full, chosen).on_hover_text(format!("{more}{hint}")).clicked()
                        && let Some(b) = by
                    {
                        self.by = *b;
                    }
                }
            });
        }
    }

    fn table(&mut self, ui: &mut egui::Ui, store: &Store, net: Option<&BTreeMap<u32, (f64, f64)>>, show_pid: bool) -> Option<u32> {
        let mut show = None;
        let mut widths = WIDTHS;
        if !show_pid {
            widths[0] = 0.0; // its room goes to the names
        }
        // No column for a graphics card this PC does not have.
        if let Some(t) = self.sample.as_ref().map(|s| &s.totals) {
            for i in 0..2 {
                if t.gpu[i].is_none() {
                    widths[3 + i] = 0.0;
                }
            }
            if t.vram.iter().all(Option::is_none) {
                widths[5] = 0.0;
            }
        }
        // ---- the heads of the columns sort, like the meters
        let (head, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::hover());
        let mut x = head.right() - 14.0;
        let gpu = |i: usize| gpu_name(i, self.sample.as_ref().and_then(|s| s.totals.gpu[i].as_ref()).map(|g| g.0.as_str()));
        let about = ["", "Share of the whole processor", "Memory only this program uses", &gpu(0), &gpu(1), "Memory on the graphics card", "Everything it reads and writes, not only on disks", "Open connections, or the speed while network speed is shown"];
        let heads = [None, Some(By::Cpu), Some(By::Mem), Some(By::Gpu0), Some(By::Gpu1), Some(By::Vram), Some(By::Disk), Some(By::Net)];
        for (((w, by), name), about) in widths.iter().zip(heads).zip(["PID", "CPU", "Memory", "GPU 0", "GPU 1", "GPU mem.", "Disk", "Network"]).zip(about).rev() {
            if *w == 0.0 {
                continue;
            }
            let r = egui::Rect::from_min_max(egui::pos2(x - w, head.top()), egui::pos2(x, head.bottom()));
            let on = by == Some(self.by);
            // Only the words can be clicked, and only they light up: not the empty part of the column.
            let words = ui.painter().text(r.right_center(), egui::Align2::RIGHT_CENTER, if on { format!("▼ {name}") } else { name.to_string() }, egui::FontId::proportional(12.5), if on { style::accent() } else { faint() });
            if let Some(by) = by
                && ui.interact(words.expand2(egui::vec2(5.0, 3.0)), egui::Id::unique(("head", name)), egui::Sense::click()).on_hover_text(format!("{about}.\nClick to see the biggest first")).clicked()
            {
                self.by = by;
            }
            x -= w;
        }
        let on = self.by == By::Name;
        let at = ui.painter().text(head.left_center() + egui::vec2(30.0, 0.0), egui::Align2::LEFT_CENTER, if on { "Name ▲" } else { "Name" }, egui::FontId::proportional(12.5), if on { style::accent() } else { faint() });
        if ui.interact(at.expand2(egui::vec2(5.0, 3.0)), egui::Id::unique("head name"), egui::Sense::click()).on_hover_text("Sort from A to Z").clicked() {
            self.by = By::Name;
        }

        // ---- what to list
        let by = self.by;
        let find = self.find.trim().to_lowercase();
        // Rebuilt only when the readings, the sort or a filter change, not every frame.
        let stamp = if by == By::Net && net.is_some() { ui.input(|i| i.time) as u64 } else { 0 };
        let want = (self.read_at, find.clone(), self.grouped, self.agents_only, by, self.open.clone(), stamp);
        if self.listed.as_ref().is_none_or(|l| l.0 != want) {
            let key = |r: &ProcRow| match by {
                By::Name => 0.0, // all the same: the names decide below
                By::Cpu => r.cpu_pct,
                By::Mem => r.private_bytes as f64,
                By::Gpu0 => r.gpu_pct[0],
                By::Gpu1 => r.gpu_pct[1],
                By::Vram => r.vram as f64,
                By::Disk => r.io_bps,
                By::Net => net.map_or(f64::from(r.net_conns), |m| m.get(&r.pid).map_or(0.0, |(s, rx)| s + rx)),
            };
            let lines = &self.lines;
            let names: HashMap<u32, String> = lines.iter().map(|(pid, l)| (*pid, l.exe.as_deref().and_then(|e| self.looks.title(ui.ctx(), e)).unwrap_or_else(|| l.row.name.clone()).to_lowercase())).collect();
            let name = |pid: &u32| names.get(pid).map_or("", String::as_str);
            let found = |pid: &u32| find.is_empty() || name(pid).contains(&find) || pid.to_string() == find || lines.get(pid).is_some_and(|l| l.row.name.to_lowercase().contains(&find));
            let wanted = |pid: &u32| (!self.agents_only || self.tags.contains_key(pid)) && found(pid);
            let mut list: Vec<Item> = Vec::new();
            if self.grouped {
                for (section, title, means) in Section::ALL {
                    let mut gs: Vec<(f64, &Group)> = self
                        .groups
                        .iter()
                        .filter(|g| g.section == section && (!self.agents_only || section == Section::Agents) && g.pids.iter().any(found))
                        .map(|g| (g.pids.iter().filter_map(|p| lines.get(p)).map(|l| key(&l.row)).sum(), g))
                        .collect();
                    if gs.is_empty() {
                        continue;
                    }
                    gs.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| name(&a.1.pids[0]).cmp(name(&b.1.pids[0]))));
                    list.push(Item::Section(title, means, gs.len()));
                    for (_, g) in gs {
                        let open = g.pids.len() > 1 && self.open.contains(&g.key);
                        list.push(Item::Group(g.clone(), open));
                        if open {
                            let mut pids = g.pids.clone();
                            let name = |pid: &u32| lines.get(pid).map(|l| l.row.name.to_lowercase()); // below its program a process shows its file
                            pids.sort_by(|a, b| lines.get(b).map_or(0.0, |l| key(&l.row)).total_cmp(&lines.get(a).map_or(0.0, |l| key(&l.row))).then_with(|| name(a).cmp(&name(b))).then(a.cmp(b)));
                            list.extend(pids.into_iter().map(|p| Item::One(p, section, true)));
                        }
                    }
                }
            } else {
                let section = |pid: &u32| self.groups.iter().find(|g| g.pids.contains(pid)).map_or(Section::Background, |g| g.section);
                let mut pids: Vec<u32> = lines.keys().filter(|p| wanted(p)).copied().collect();
                pids.sort_by(|a, b| lines.get(b).map_or(0.0, |l| key(&l.row)).total_cmp(&lines.get(a).map_or(0.0, |l| key(&l.row))).then_with(|| name(a).cmp(name(b))).then(a.cmp(b)));
                list.extend(pids.into_iter().map(|p| (p, section(&p))).map(|(p, s)| Item::One(p, s, false)));
            }
            let (count, total) = (lines.keys().filter(|p| wanted(p)).count(), lines.len());
            self.listed = Some((want, Rc::new(list), count, total));
        }
        let Some((list, count, total)) = self.listed.as_ref().map(|l| (l.1.clone(), l.2, l.3)) else { return show };

        if list.is_empty() && !find.is_empty() {
            ui.add_space(12.0);
            ui.weak("No program has this in its name.");
        }

        // ---- draw only the rows in sight
        let height = (ui.available_height() - 30.0).max(120.0);
        let paused: Vec<u32> = self.paused.iter().map(|p| p.0).collect();
        ui.spacing_mut().item_spacing.y = 0.0; // the list counts its rows by their height alone
        egui::ScrollArea::vertical().id_salt("procs").auto_shrink(false).max_height(height).show_rows(ui, ROW, list.len(), |ui, range| {
            for item in list.get(range).unwrap_or_default() {
                if let Item::Section(name, means, n) = item {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::hover());
                    let end = ui.painter().text(r.left_bottom() + egui::vec2(6.0, -4.0), egui::Align2::LEFT_BOTTOM, format!("{name} ({n})"), style::strong(13.5), style::ink());
                    ui.painter().text(end.right_bottom() + egui::vec2(10.0, 0.0), egui::Align2::LEFT_BOTTOM, means, egui::FontId::proportional(12.5), faint());
                    continue;
                }
                let (pids, section, child) = match item {
                    Item::Group(g, _) => (g.pids.clone(), g.section, false),
                    Item::One(p, s, child) => (vec![*p], *s, *child),
                    Item::Section(..) => continue,
                };
                let all: Vec<&Line> = pids.iter().filter_map(|p| self.lines.get(p)).collect();
                let Some(first) = all.first().map(|l| (*l).clone()) else { continue };
                let tag = self.tags.get(&first.row.pid).copied();
                let color = match (tag, section) {
                    (Some(k), _) => crate::sky::color(k),
                    (_, Section::Apps) => style::accent(),
                    (_, Section::Windows) => egui::Color32::from_rgb(0x7A, 0xA7, 0xD9),
                    _ => faint(),
                };
                let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
                let p = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
                // Neutral rows, so a colour never reads as a warning; an agent gets a stripe of its own colour.
                let strength = if resp.hovered() || resp.context_menu_opened() { 0.10 } else { 0.035 };
                let row = r.shrink2(egui::vec2(0.0, 0.5));
                p.rect_filled(row, 5.0, style::ink().gamma_multiply(strength));
                if tag.is_some() {
                    p.rect_filled(egui::Rect::from_min_size(row.min + egui::vec2(if child { 26.0 } else { 0.0 }, 4.0), egui::vec2(3.0, row.height() - 8.0)), 1.5, color);
                }
                // ---- arrow, icon, name
                let mut left = r.left() + if child { 34.0 } else { 8.0 };
                if let Item::Group(g, open) = item {
                    if g.pids.len() > 1 {
                        let c = egui::pos2(left + 5.0, r.center().y);
                        let pts = if *open { [(-4.0, -2.0), (4.0, -2.0), (0.0, 3.0)] } else { [(-2.0, -4.0), (3.0, 0.0), (-2.0, 4.0)] };
                        p.add(egui::Shape::convex_polygon(pts.iter().map(|(x, y)| c + egui::vec2(*x, *y)).collect(), faint(), egui::Stroke::NONE));
                    }
                    left += 16.0;
                }
                let spot = egui::Rect::from_center_size(egui::pos2(left + 9.0, r.center().y), egui::vec2(18.0, 18.0));
                let (icon, title) = match &first.exe {
                    Some(e) => (self.looks.icon(ui.ctx(), e), self.looks.title(ui.ctx(), e)),
                    None => (None, None),
                };
                // These two bring no name and no picture of their own.
                let mine = tag.filter(|k| !child && matches!(k, AgentKind::Codex | AgentKind::OpenCode));
                match icon {
                    _ if let Some(k) = mine => crate::mascot::logo(&p, spot.center(), 16.0, crate::mascot::own_logo(k), color),
                    Some(t) => drop(p.image(t.id(), spot, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE)),
                    // An agent without a picture of its own shows its mark, as on the Agents page.
                    None => match tag.filter(|_| !child) {
                        Some(k) => crate::mascot::agent(&p, egui::pos2(spot.center().x, spot.bottom() - if k == AgentKind::ClaudeCode { 3.0 } else { 1.0 }), if k == AgentKind::ClaudeCode { 11.0 } else { 16.0 }, k, STILL, style::card()),
                        None => drop(p.rect_filled(spot.shrink(3.0), 3.0, color.gamma_multiply(0.45))),
                    },
                }
                let mut job = egui::text::LayoutJob::default();
                let plain = |size: f32, c: egui::Color32| egui::TextFormat::simple(egui::FontId::proportional(size), c);
                let main = mine.map(|k| k.label().to_string()).or(title.clone()).filter(|_| !child).unwrap_or_else(|| first.row.name.clone());
                job.append(&main, 0.0, plain(14.0, style::ink()));
                if pids.len() > 1 {
                    job.append(&format!("({})", pids.len()), 6.0, plain(13.0, faint()));
                }
                if let Some(name) = self.places.get(&first.row.pid).filter(|_| !child) {
                    job.append(name, 8.0, plain(12.5, faint()));
                }
                if pids.iter().any(|p| paused.contains(p)) {
                    job.append("Paused", 8.0, plain(12.5, style::warn()));
                }
                if first.limited && pids.len() == 1 {
                    job.append("protected", 8.0, plain(12.0, faint()));
                }
                let columns = widths.iter().sum::<f32>();
                job.wrap = egui::text::TextWrapping::truncate_at_width((r.right() - 14.0 - columns - left - 30.0).max(40.0));
                let g = p.layout_job(job);
                p.galley(egui::pos2(left + 26.0, r.center().y - g.size().y / 2.0), g, style::ink());
                // ---- readings: a program's line shows the sum
                let sum = |f: fn(&ProcRow) -> f64| all.iter().map(|l| f(&l.row)).sum::<f64>();
                let memory_total = self.sample.as_ref().map_or(0, |s| s.totals.mem_total);
                let memory = sum(|r| r.private_bytes as f64);
                let net_text = {
                    let conns: u32 = all.iter().map(|l| l.row.net_conns).sum();
                    match net {
                        Some(m) => {
                            let (up, down) = pids.iter().filter_map(|p| m.get(p)).fold((0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
                            // Both ways in one number: there is no room for two units.
                            rate(up + down)
                        }
                        None if conns == 0 => String::new(),
                        None => format!("{conns} link{}", if conns == 1 { "" } else { "s" }),
                    }
                };
                let some = |v: f64, text: String| if v > 0.0 { text } else { String::new() };
                let texts = [
                    if matches!(item, Item::Group(g, _) if g.pids.len() > 1) { String::new() } else { first.row.pid.to_string() },
                    format!("{:.1} %", sum(|r| r.cpu_pct).min(100.0)),
                    if self.percent && memory_total > 0 { format!("{:.1} %", memory * 100.0 / memory_total as f64) } else { mb(memory as u64) },
                    some(sum(|r| r.gpu_pct[0]), format!("{:.0} %", sum(|r| r.gpu_pct[0]).min(100.0))),
                    some(sum(|r| r.gpu_pct[1]), format!("{:.0} %", sum(|r| r.gpu_pct[1]).min(100.0))),
                    some(sum(|r| r.vram as f64), mb(sum(|r| r.vram as f64) as u64)),
                    rate(sum(|r| r.io_bps)),
                    net_text,
                ];
                let mut x = r.right() - 14.0;
                for (i, (w, text)) in widths.iter().zip(&texts).enumerate().rev().filter(|(_, (w, _))| **w > 0.0) {
                    let sorted = i > 0 && heads[i] == Some(self.by);
                    if sorted {
                        // The column the list is sorted by, as a quiet band down the rows.
                        p.rect_filled(egui::Rect::from_min_max(egui::pos2(x - w + 6.0, row.top()), egui::pos2(x + 6.0, row.bottom())), 0.0, style::accent().gamma_multiply(0.07));
                    }
                    let c = if sorted { style::ink() } else { faint() };
                    p.text(egui::pos2(x, r.center().y), egui::Align2::RIGHT_CENTER, text, egui::FontId::proportional(13.0), c);
                    x -= w;
                }
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{main}, {} of CPU, {} memory", texts[1], texts[2])));
                // ---- click and right-click
                if resp.clicked()
                    && let Item::Group(g, open) = item
                    && g.pids.len() > 1
                {
                    if *open { self.open.remove(&g.key) } else { self.open.insert(g.key.clone()) };
                }
                let targets: Vec<Target> = all.iter().map(|l| Target { pid: l.row.pid, created: l.row.created, name: l.row.name.clone() }).collect();
                if resp.secondary_clicked() {
                    self.menu_for = Some((first.clone(), targets, section));
                }
                resp.context_menu(|ui| {
                    if let Some((first, targets, section)) = self.menu_for.clone() {
                        show = self.menu(ui, store, &first, &targets, section).or(show);
                    }
                });
                if !resp.context_menu_opened() {
                    resp.on_hover_ui(|ui| {
                        ui.label(first.exe.as_deref().map_or_else(|| format!("{} does not let normal apps read more about this process.", style::OS), str::to_owned));
                        if first.limited {
                            ui.weak(if cfg!(windows) { "Protected: it belongs to Windows or an administrator, so this app cannot change it." } else { "Protected: it belongs to the system or another user, so this app cannot change it." });
                        }
                        if !first.row.remote.is_empty() {
                            ui.weak(format!("Connected to {}", first.row.remote.join(", ")));
                        }
                        ui.weak("Right-click for more.");
                    });
                }
            }
        });
        ui.add_space(6.0);
        ui.weak(format!("{count} of {total} processes")).on_hover_text(
            if cfg!(windows) { "Nothing is left out: the list comes from the Windows kernel's own process table, not from Task Manager. \"Disk\" counts all file and device I/O, not only physical disk. A process that deliberately hides from the Windows kernel (for example a rootkit) cannot be seen by any normal app, including this one." } else { "The list comes from the Linux process table. Disk counts file and device I/O. Processes hidden from the kernel cannot be seen by normal apps." },
        );
        show
    }

    /// Task Manager's menu, and a little more. Returns an agent to show on the Agents page.
    fn menu(&mut self, ui: &mut egui::Ui, store: &Store, first: &Line, targets: &[Target], section: Section) -> Option<u32> {
        // As small as Task Manager's own menu.
        ui.set_width(190.0);
        let sp = ui.spacing_mut();
        (sp.item_spacing.y, sp.interact_size.y, sp.button_padding) = (0.0, 22.0, egui::vec2(8.0, 2.0));
        ui.style_mut().text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(13.0));
        let mut show = None;
        let t = Target { pid: first.row.pid, created: first.row.created, name: first.row.name.clone() };
        let care = task::care(t.pid, &t.name, first.exe.as_deref());
        let strong = if let Care::Strong(why) = care { Some(why) } else { None };
        let never = if let Care::Never(why) = care { Some(why) } else { None };
        // Many separate Windows processes share one line: those are chosen one by one.
        let many = targets.len() > 1;
        let may = never.is_none() && !first.limited && !(many && section == Section::Windows);
        let why_not = never.map(|w| format!("Not possible: {w}.")).unwrap_or_else(|| if many { "Open this line and choose one process.".into() } else { (if cfg!(windows) { "It belongs to Windows or an administrator. This app runs without admin rights." } else { "It belongs to the system or another user. This app runs as your user." }).into() });
        let item = |ui: &mut egui::Ui, on: bool, text: &str| {
            let r = ui.add_enabled(on, egui::Button::new(text).frame_when_inactive(false).min_size(egui::vec2(ui.available_width(), 22.0))).on_disabled_hover_text(&why_not);
            let hit = r.clicked();
            if hit {
                ui.close();
            }
            hit
        };
        if item(ui, may, "End task") {
            self.confirm = Some(Confirm { what: Ask::End, targets: targets.to_vec(), strong });
        }
        if !many && item(ui, may, "End process tree") {
            let all = procs::snapshot().unwrap_or_default();
            self.confirm = Some(Confirm { what: Ask::End, targets: task::tree(&all, &t), strong });
        }
        if stem(&t.name).eq_ignore_ascii_case(SHELL) && item(ui, true, "Restart") {
            self.confirm = Some(Confirm { what: Ask::RestartExplorer, targets: targets.to_vec(), strong: None });
        }
        let paused = self.paused.iter().any(|p| (p.0, p.1) == (t.pid, t.created));
        if !many {
            if paused {
                if item(ui, true, "Resume") {
                    let r = task::resume(store, &t).map(|()| format!("{} goes on.", t.name));
                    self.tell(r);
                }
            } else if item(ui, may, "Pause…") {
                self.confirm = Some(Confirm { what: Ask::Pause, targets: vec![t.clone()], strong });
            }
        }
        ui.separator();
        ui.menu_button("Resource values", |ui| {
            for (percent, name) in [(false, "Memory in MB"), (true, "Memory in percent")] {
                if ui.radio(self.percent == percent, name).clicked() {
                    self.percent = percent;
                    ui.close();
                }
            }
        });
        if item(ui, may && !many, "Create memory dump file…") {
            self.confirm = Some(Confirm { what: Ask::Dump, targets: vec![t.clone()], strong: None });
        }
        ui.separator();
        if self.tags.get(&t.pid).is_some_and(|k| *k != AgentKind::Colab) && item(ui, true, "Show in Agents") {
            show = Some(t.pid);
        }
        if item(ui, true, "Go to details") {
            self.details = Some((t.clone(), procs::details(t.pid, true, Some(t.created))));
        }
        let path = first.exe.clone();
        let mut shell = None;
        if item(ui, path.is_some(), "Open file location") {
            shell = path.as_deref().map(explorer::reveal);
        }
        if item(ui, true, "Search online") {
            shell = Some(explorer::search(&t.name));
        }
        if item(ui, path.is_some(), "Properties") {
            shell = path.as_deref().map(explorer::properties);
        }
        if let Some(Err(e)) = shell {
            self.error = Some(e);
        }
        ui.menu_button("Copy", |ui| {
            for (name, text) in [("Name", Some(t.name.clone())), ("Process ID", Some(t.pid.to_string())), ("File path", path.clone())] {
                if ui.add_enabled(text.is_some(), egui::Button::new(name).frame(false)).clicked() {
                    ui.ctx().copy_text(text.unwrap_or_default());
                    ui.close();
                }
            }
        });
        show
    }

    fn tell(&mut self, r: Result<String, String>) {
        match r {
            Ok(n) => (self.note, self.error) = (Some(n), None),
            Err(e) => (self.note, self.error) = (None, Some(e)),
        }
        self.last = None; // look again at once
    }

    fn confirm_ui(&mut self, ui: &mut egui::Ui, store: &Store) {
        let Some(c) = &self.confirm else { return };
        let n = c.targets.len();
        let name = c.targets.first().map(|t| t.name.clone()).unwrap_or_default();
        let what = if n > 1 { format!("{name} and {} more", n - 1) } else { name.clone() };
        let (title, text, yes) = match c.what {
            Ask::End => ("End task?", format!("End {what}? Anything it has not saved is lost."), "End"),
            Ask::Pause => ("Pause this process?", format!("{what} stands still until you choose Resume. Its window will not react. Exiting this app resumes it."), "Pause"),
            Ask::Dump => ("Create a memory dump?", format!("This writes everything {what} has in memory into a file. The file can hold passwords, messages and other private things, and can be very large. Do not send it to anyone you do not trust."), "Create file"),
            Ask::RestartExplorer => if cfg!(windows) { ("Restart Windows Explorer?", "The taskbar disappears for a moment and open folder windows close. Your programs stay open.".to_string(), "Restart") } else { ("Restart Plasma?", "The desktop and panels disappear for a moment. Your programs stay open.".to_string(), "Restart") },
        };
        let (strong, list) = (c.strong, c.targets.clone());
        let harmful = yes == "End" || strong.is_some();
        let answer = style::confirm(ui.ctx(), "resources", title, Some((yes, harmful)), |ui| {
            if let Some(why) = strong {
                ui.add(egui::Label::new(egui::RichText::new(format!("Careful, this is an important part of {}. {why}", style::OS)).color(alert())).wrap());
            }
            ui.add(egui::Label::new(text).wrap());
            if n > 1 {
                ui.collapsing(format!("All {n} processes"), |ui| {
                    egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                        for t in &list {
                            ui.weak(format!("{} ({})", t.name, t.pid));
                        }
                    });
                });
            }
        });
        match answer {
            Some(true) => {
                if let Some(c) = self.confirm.take() {
                    self.act(store, c);
                }
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    fn act(&mut self, store: &Store, c: Confirm) {
        let Some(first) = c.targets.first().cloned() else { return };
        let name = first.name.clone();
        #[cfg(target_os = "linux")]
        if c.what == Ask::RestartExplorer {
            self.tell(explorer::start_explorer().map(|()| "Restarted Plasma.".into()));
            return;
        }
        let r = match c.what {
            Ask::End | Ask::RestartExplorer => {
                let failed: Vec<String> = c.targets.iter().filter_map(|t| task::end(t).err()).collect();
                log(store, Level::Audit, "process_ended", &format!("{name} pid {} and {} more (user's request)", first.pid, c.targets.len() - 1));
                #[cfg(windows)]
                if c.what == Ask::RestartExplorer {
                    // Windows starts it again by itself; this is for when it does not.
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_secs(3));
                        if !procs::snapshot().unwrap_or_default().iter().any(|p| stem(&p.name).eq_ignore_ascii_case(SHELL)) {
                            let _ = explorer::start_explorer();
                        }
                    });
                }
                // Children often end with their parent: only what still runs is a failure.
                let left = c.targets.iter().filter(|t| nocturnal_core::sys::real_process_alive(t.pid, Some(t.created))).count();
                match failed.first() {
                    Some(e) if left > 0 => Err(format!("{left} of {} still run: {e}", c.targets.len())),
                    _ => Ok(format!("Ended {name}.")),
                }
            }
            Ask::Pause => {
                log(store, Level::Audit, "process_paused", &format!("{name} pid {}", first.pid));
                task::pause(store, &first).map(|()| format!("{name} is paused. Right-click it to resume."))
            }
            Ask::Dump => {
                let file = std::env::temp_dir().join(format!("{}-{}.{}", stem(&name), now_unix(), if cfg!(windows) { "dmp" } else { "core" }));
                let (done, ctx) = (Arc::clone(&self.dumped), self.ctx.clone());
                std::thread::spawn(move || {
                    let r = task::dump(&first, &file).map(|()| {
                        let path = file.to_string_lossy().to_string();
                        let _ = explorer::reveal(&path);
                        format!("The memory dump is here: {path}")
                    });
                    if let Ok(mut d) = done.lock() {
                        *d = Some(r);
                    }
                    ctx.request_repaint();
                });
                Ok(format!("Writing the memory of {name}…"))
            }
        };
        self.tell(r);
    }

    fn details_ui(&mut self, ui: &mut egui::Ui) {
        let Some((t, d)) = &self.details else { return };
        let mut open = true;
        let all = &self.kernel;
        let now = all.iter().find(|p| p.pid == t.pid && p.created == t.created);
        egui::Window::new(format!("{} ({})", t.name, t.pid)).id(egui::Id::unique("details")).collapsible(false).default_width(520.0).open(&mut open).show(ui.ctx(), |ui| {
            let Some(p) = now else {
                ui.weak("This process has ended.");
                return;
            };
            let fact = |ui: &mut egui::Ui, k: &str, v: String| style::row(ui, k, "", |ui| drop(ui.weak(v)));
            if let Some(title) = d.exe.as_deref().and_then(|e| self.looks.title(ui.ctx(), e)) {
                fact(ui, "Description", title);
            }
            let parent = all.iter().find(|q| q.pid == p.ppid && q.created <= p.created).map_or("has ended".into(), |q| format!("{} ({})", q.name, q.pid));
            fact(ui, "Started by", parent);
            // FILETIME counts from 1601; the clock of the app from 1970.
            let since = (p.created / 10_000_000).checked_sub(11_644_473_600).map(|t| style::age(now_unix().saturating_sub(t)));
            fact(ui, "Started", since.unwrap_or_else(|| format!("With {}", style::OS)));
            fact(ui, "Processor time", format!("{:.0} s", p.cpu_time as f64 / 1e7));
            fact(ui, "Memory", mb(p.private_bytes));
            fact(ui, "Threads and handles", format!("{} and {}", p.threads, procs::handles(p)));
            if let Some(q) = task::qos_of(t) {
                let name = task::PRIORITIES.iter().find(|x| x.1 == q.class).map_or("Other", |x| x.0);
                fact(ui, "Priority", if task::is_efficient(&q) { format!("{name}, efficiency mode") } else { name.into() });
            }
            ui.add_space(6.0);
            for (k, v) in [("File", d.exe.clone()), ("Command line (prompts and secrets hidden)", d.cmdline.as_deref().map(nocturnal_core::agents::redact_cmdline))] {
                ui.weak(k);
                ui.add(egui::Label::new(egui::RichText::new(v.unwrap_or_else(|| format!("{} does not let normal apps read this.", style::OS))).monospace().size(12.0)).wrap());
            }
        });
        if !open {
            self.details = None;
        }
    }

    fn elevated_ui(&mut self, ui: &mut egui::Ui) {
        let running = self.elevated.as_ref().is_some_and(|(_, a)| a.load(Ordering::Relaxed));
        ui.horizontal(|ui| {
            if running {
                if ui.button(if cfg!(windows) { "Stop showing network speed" } else { "Stop showing TCP speed" }).on_hover_text(if cfg!(windows) { "Ends the small helper that has administrator rights" } else { "Stops reading TCP byte totals for your programs" }).clicked()
                    && let Some((_, alive)) = self.elevated.take()
                {
                    alive.store(false, Ordering::Relaxed); // the helper stops when the pipe closes
                }
            } else {
                if self.elevated.take().is_some() {
                    self.error = Some((if cfg!(windows) { "The network speed is not shown any more: the helper stopped, or Windows did not get your permission." } else { "The network speed is not shown any more: reading the TCP counters stopped." }).into());
                }
                if ui
                    .button(if cfg!(windows) { "Show network speed…" } else { "Show my TCP speed…" })
                    .on_hover_text(if cfg!(windows) { "Shows how much every program sends and receives. Windows asks for administrator permission; a small helper then reads the kernel's network counters and sends only byte totals to this app. It stops when you stop it, when the app exits, or after 8 hours." } else { "Shows how much your own programs send and receive over TCP. No administrator permission is needed." })
                    .clicked()
                {
                    self.start_elevated();
                }
            }
        });
    }

    fn start_elevated(&mut self) {
        let pid = std::process::id();
        let created = match nocturnal_core::watchdog::process_created(pid) {
            Ok(c) => c,
            Err(e) => {
                self.error = Some(format!("The network speed cannot be shown: {e}"));
                return;
            }
        };
        let Some(ctl) = std::env::current_exe().ok().map(|me| me.with_file_name(format!("nocturnal-agents-ctl{EXE}"))) else { return };
        let rates: NetRates = Arc::new(Mutex::new(BTreeMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let (r2, a2) = (rates.clone(), alive.clone());
        std::thread::spawn(move || {
            // UAC prompt; a refusal just ends the mode (the reader gives up after 90 s).
            if nocturnal_core::elevated::launch_helper(&ctl, pid, created).is_err() {
                a2.store(false, Ordering::Relaxed);
                return;
            }
            nocturnal_core::elevated::read_pipe(pid, r2, a2);
        });
        self.error = None;
        self.elevated = Some((rates, alive));
    }

    fn refresh(&mut self, store: &Store) {
        // Linux has no kernel call for all of this: reading /proc takes long enough to be seen, so on a thread.
        #[cfg(target_os = "linux")]
        if !self.reading.busy() {
            self.last = Some(Instant::now());
            let (mut meter, store) = (std::mem::take(&mut self.meter), store.clone());
            self.reading.start(&self.ctx, move || {
                let r = meter.read(&store);
                (meter, r)
            });
        }
        #[cfg(windows)]
        {
            self.last = Some(Instant::now());
            let r = self.meter.read(store);
            self.take_in(r);
        }
    }

    fn take_in(&mut self, r: Res<Reading>) {
        let Reading { sample, kernel, tree, mut files, windows, paused } = match r {
            Ok(r) => r,
            Err(e) => {
                self.error = Some(format!("Could not read the process table: {e}"));
                return;
            }
        };
        (self.kernel, self.paused) = (kernel, paused);
        self.tags = tree.iter().map(|r| (r.pid, r.kind)).collect();
        self.places = tree.iter().filter_map(|r| Some((r.pid, crate::agents_ui::folder_of(r)?))).collect();
        self.lines = sample
            .procs
            .iter()
            .map(|p| {
                let (exe, limited) = files.remove(&(p.pid, p.created)).unwrap_or_default();
                (p.pid, Line { row: p.clone(), exe, limited })
            })
            .collect();
        let sessions: HashSet<u32> = tree.iter().filter(|r| r.role == Role::Agent).map(|r| r.pid).collect();
        // Only what the sample has: the totals and the groups then show the same processes.
        let members: Vec<Member> = self
            .kernel
            .iter()
            .filter(|p| self.lines.contains_key(&p.pid))
            .map(|p| (p, self.lines.get(&p.pid).and_then(|l| l.exe.as_deref())))
            .map(|(p, exe)| Member { proc: p, exe, nameless: exe.is_some_and(|e| !own_program(e) && self.looks.nameless(&self.ctx, e)), agent: self.tags.contains_key(&p.pid), session: sessions.contains(&p.pid), window: windows.contains(&p.pid) })
            .collect();
        self.groups = task::group(&members);
        (self.sample, self.read_at) = (Some(Rc::new(sample)), Some(Instant::now()));
        self.ask_gpu();
    }

    /// The NVIDIA temperature: only while that GPU is awake, so asking never wakes it.
    fn ask_gpu(&mut self) {
        if let Some(r) = self.gpu_asked.take() {
            self.gpu_temp.1 = r;
        }
        if self.gpu_asked.busy() || self.gpu_temp.0.is_some_and(|t| t.elapsed() < GPU_TEMP_EVERY) {
            return;
        }
        self.gpu_temp.0 = Some(Instant::now());
        self.gpu_asked.start(&self.ctx, || sensors::display_adapters().ok().filter(|a| a.nvidia_awake == Some(true)).and_then(|a| sensors::nvidia_celsius(&a)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_have_units_people_know() {
        assert_eq!([0.0, 600.0, 10_240.0, 1_023_999.0, 4_194_304.0].map(rate), ["", "1 KB/s", "10 KB/s", "1.0 MB/s", "4.0 MB/s"]);
        assert_eq!((mb(5 << 20), mb(3 << 30)), ("5 MB".to_string(), "3.0 GB".to_string()));
        assert_eq!(gpu_name(1, Some("NVIDIA GeForce RTX 4060")), "GPU 1 (NVIDIA)");
        assert_eq!(gpu_name(0, None), "GPU 0");
        #[cfg(target_os = "linux")]
        assert_eq!([disk_label("/run/media/a/Data"), disk_label("/run/media/a/Data / /boot")], ["Data", "/"]);
        assert_eq!([adapter_name("Intel[R] Wi-Fi 6 AX210 160MHz"), adapter_name("Generic GbE Controller"), adapter_name("Some Modem")], ["Wi-Fi", "Ethernet", "Some Modem"]);
    }
}
