//! Servers: Google Colab sessions (live ones, and earlier ones with the code that ran in them, as a
//! notebook), SSH and Remote Desktop sessions both ways, and the devices of this PC's Tailscale
//! network. Read-only, except ending this PC's own Colab command. The tailnet and the history are
//! looked at only while the page is open; the live sessions also for the count in the sidebar. Nothing here talks to the network: the Colab tool's files are read, and
//! Tailscale's own tool asks the local tailscaled.

use crate::agents_ui::{Stage, card};
use crate::later::Later;
use crate::mascot;
use crate::style::{self, faint};
use eframe::egui::{self, RichText};
use nocturnal_core::activity::{CpuSample, remote_busy};
use nocturnal_core::colab::{self, Cell, ColabSession};
use nocturnal_core::remote::Remote;
use nocturnal_core::tailnet::{self, Device, Tailnet};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

const REFRESH: Duration = Duration::from_secs(5);
/// Earlier sessions listed before "Show all".
const EARLIER: usize = 6;
/// Cells and output lines shown before the user asks for more.
const CELLS: usize = 30;
const OUTPUT_LINES: usize = 12;

#[derive(Clone, PartialEq)]
enum Pick {
    Colab(String),
    Device(String),
    Remote(u32),
}

/// A process as (pid, start time, name): enough to end the right one.
type ProcId = (u32, u64, String);

type Notebook = (String, SystemTime, Result<Vec<Cell>, String>);

/// What one look found: when, Colab's sessions, the remote ones, every process.
type Seen = (Instant, Vec<ColabSession>, Vec<Remote>, Vec<ProcId>);

/// The live sessions: Colab's and the remote ones. `confirmed`, `count_idle`: as the keep-awake
/// logic sees Colab (see `colab::sessions`).
fn look(confirmed: bool, count_idle: bool) -> Seen {
    let now = Instant::now();
    let all = nocturnal_core::procs::snapshot().unwrap_or_default();
    let live = colab::sessions(&colab::state_dir(&nocturnal_core::util::home()), &colab::local_commands(&all), confirmed, count_idle).unwrap_or_default();
    let remote = nocturnal_core::remote::now(&all);
    (now, live, remote, all.into_iter().map(|p| (p.pid, p.created, p.name)).collect())
}

#[derive(Default)]
pub struct ServersView {
    dir: PathBuf,
    live: Vec<ColabSession>,
    /// Remote sessions and which of them are active (by pid).
    remote: Vec<Remote>,
    active: Vec<u32>,
    sample: CpuSample,
    /// (pid, start time, name) of every process at the last look, to end the right one.
    procs: Vec<ProcId>,
    /// The live sessions were looked at (also from other pages, for the count), and the next look.
    looked: Option<Instant>,
    looking: Later<Seen>,
    /// "End this session" asks first: the Colab session and its processes on this PC.
    confirm_end: Option<(String, Vec<ProcId>)>,
    /// Sessions with a history: (name, last changed).
    earlier: Vec<(String, SystemTime)>,
    /// Hardware of earlier sessions, read once per change of their history.
    hardware: HashMap<String, (SystemTime, String)>,
    tailnet: Option<Result<Tailnet, String>>,
    asking: Later<Result<Tailnet, String>>,
    last: Option<Instant>,
    selected: Option<Pick>,
    all_earlier: bool,
    /// The selected session's cells, read again when its history changes.
    notebook: Option<Notebook>,
    all_cells: bool,
    note: Option<String>,
}

fn colab_words(state: &str) -> &'static str {
    match state {
        "running" => "Runs a job",
        "connected" => "Connected, nothing runs",
        "connected?" => "Probably connected",
        "expired" => "Its access has expired",
        _ => "Ended",
    }
}

fn bytes(n: u64) -> String {
    match n {
        ..1_048_576 => format!("{:.0} KB", n as f64 / 1024.0),
        1_048_576..1_073_741_824 => format!("{:.1} MB", n as f64 / 1_048_576.0),
        _ => format!("{:.2} GB", n as f64 / 1_073_741_824.0),
    }
}

#[cfg(windows)]
fn downloads() -> PathBuf {
    let d = nocturnal_core::util::home().join("Downloads");
    if d.is_dir() { d } else { nocturnal_core::util::home() }
}

#[cfg(target_os = "linux")]
fn downloads() -> PathBuf {
    static DOWNLOADS: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DOWNLOADS.get_or_init(|| {
        nocturnal_core::sensors::run_with_timeout("xdg-user-dir", &["DOWNLOAD"], Duration::from_secs(5)).ok().filter(|s| !s.trim().is_empty()).map(|s| PathBuf::from(s.trim())).unwrap_or_else(|| nocturnal_core::util::home().join("Downloads"))
    }).clone()
}

impl ServersView {
    fn look(&mut self, ctx: &egui::Context, every: Duration, confirmed: bool, count_idle: bool) {
        if !self.looking.busy() && self.looked.is_none_or(|t| t.elapsed() >= every) {
            // The first one at once: the page has nothing to show before it.
            if self.looked.replace(Instant::now()).is_none() {
                self.take_in(look(confirmed, count_idle));
            } else {
                self.looking.start(ctx, move || look(confirmed, count_idle));
            }
        }
        if let Some(seen) = self.looking.take() {
            self.take_in(seen);
        }
    }

    fn take_in(&mut self, (at, live, remote, procs): Seen) {
        (self.live, self.remote, self.procs) = (live, remote, procs);
        self.active = self.remote.iter().filter(|r| remote_busy(r, &self.sample, at)).map(|r| r.pid).collect();
        self.sample = CpuSample::of(&[], at).with_remote(&self.remote);
        self.earlier.retain(|(n, _)| !self.live.iter().any(|l| l.name == *n));
    }

    /// Running Colab jobs and active remote sessions, for the sidebar. Looked at every `every`.
    pub fn running(&mut self, ctx: &egui::Context, every: Duration, confirmed: bool, count_idle: bool) -> usize {
        self.look(ctx, every, confirmed, count_idle);
        self.live.iter().filter(|c| c.state == "running").count() + self.active.len()
    }

    fn refresh(&mut self, ctx: &egui::Context, confirmed: bool, count_idle: bool) {
        self.last = Some(Instant::now());
        // The sidebar may have looked a moment ago.
        self.look(ctx, Duration::from_secs(1), confirmed, count_idle);
        self.dir = colab::state_dir(&nocturnal_core::util::home());
        self.earlier = colab::history(&self.dir);
        self.earlier.retain(|(n, _)| !self.live.iter().any(|l| l.name == *n));
        // Only those on the list: each history is read whole.
        let shown = if self.all_earlier { self.earlier.len() } else { EARLIER };
        for (name, at) in self.earlier.iter().take(shown) {
            if self.hardware.get(name).is_none_or(|h| h.0 != *at) {
                self.hardware.insert(name.clone(), (*at, colab::started_on(&self.dir, name)));
            }
        }
        self.asking.start(ctx, tailnet::status);
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, every: Duration, confirmed: bool, count_idle: bool) {
        if self.last.is_none_or(|t| t.elapsed() >= every.max(REFRESH)) {
            self.refresh(ui.ctx(), confirmed, count_idle);
        }
        if let Some(r) = self.asking.take() {
            self.tailnet = Some(r);
        }
        ui.ctx().request_repaint_after(every.max(REFRESH));
        let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 0));
        egui::Panel::left("server list").default_size(300.0).frame(frame).show(ui, |ui| {
            style::title(ui, style::icon::SERVERS, "Servers");
            egui::ScrollArea::vertical().id_salt("servers").auto_shrink(false).show(ui, |ui| self.list_ui(ui));
        });
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 0))).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("server").auto_shrink(false).show(ui, |ui| self.detail_ui(ui));
        });
        self.end_dialog(ui);
    }

    fn list_ui(&mut self, ui: &mut egui::Ui) {
        let head = |ui: &mut egui::Ui, text: &str| {
            ui.add_space(10.0);
            ui.small(RichText::new(text).color(faint()));
        };
        head(ui, "Google Colab");
        if self.live.is_empty() {
            ui.weak("No session is connected.");
        }
        for c in &self.live.clone() {
            let on = c.state != "ended" && c.state != "expired";
            let stage = if c.state == "running" { Stage::Working } else { Stage::Resting };
            let pick = Pick::Colab(c.name.clone());
            let hw = (!c.hardware.is_empty()).then_some(c.hardware.as_str());
            if card(ui, self.selected.as_ref() == Some(&pick), &c.name, colab_words(c.state), stage, hw, None, "A Colab session", |ui| colab_mark(ui, &c.hardware, on)) {
                self.select(pick);
            }
        }
        head(ui, "Remote sessions");
        if self.remote.is_empty() {
            ui.weak("No SSH or Remote Desktop session.");
        }
        let mut picked = None;
        for r in &self.remote {
            let pick = Pick::Remote(r.pid);
            let on = self.active.contains(&r.pid);
            let (stage, words) = if on { (Stage::Working, "Active") } else { (Stage::Resting, "Connected, idle") };
            let name = if r.peer.is_empty() { &r.what } else { &r.peer };
            if card(ui, self.selected.as_ref() == Some(&pick), name, words, stage, Some(&r.what), None, &r.program, |ui| remote_mark(ui, on)) {
                picked = Some(pick);
            }
        }
        if let Some(p) = picked {
            self.select(p);
        }
        if !self.earlier.is_empty() {
            head(ui, "Earlier Colab sessions");
            let n = if self.all_earlier { self.earlier.len() } else { EARLIER };
            for (name, at) in self.earlier.clone().iter().take(n) {
                let pick = Pick::Colab(name.clone());
                let when = at.elapsed().map(|d| style::age(d.as_secs())).unwrap_or_default();
                let hw = self.hardware.get(name).map(|h| h.1.clone()).unwrap_or_default();
                if card(ui, self.selected.as_ref() == Some(&pick), name, &format!("Used {when}"), Stage::Resting, None, None, "Its code can be read and downloaded", |ui| colab_mark(ui, &hw, false)) {
                    self.select(pick);
                }
            }
            if self.earlier.len() > EARLIER && ui.button(if self.all_earlier { "Show fewer" } else { "Show all" }).clicked() {
                self.all_earlier = !self.all_earlier;
                self.last = None; // read the hardware of the newly shown ones
            }
        }
        match &self.tailnet {
            None => {
                head(ui, "Tailnet");
                ui.weak("Asking Tailscale");
            }
            Some(Err(e)) => {
                head(ui, "Tailnet");
                ui.weak(e);
            }
            Some(Ok(t)) => {
                head(ui, &if t.name.is_empty() { "Tailnet".to_string() } else { format!("Tailnet {}", t.name.trim_end_matches('.')) });
                if t.state != "Running" {
                    ui.weak(format!("Tailscale is not connected on this PC ({}).", t.state));
                } else if t.devices.is_empty() {
                    ui.weak("No other device is in this tailnet.");
                }
                for d in t.devices.clone() {
                    let pick = Pick::Device(d.name.clone());
                    let stage = if d.active { Stage::Working } else { Stage::Resting };
                    let tip = d.ips.first().cloned().unwrap_or_default();
                    if card(ui, self.selected.as_ref() == Some(&pick), &d.name, &d.state(), stage, Some(&d.os), None, &tip, |ui| device_mark(ui, &d)) {
                        self.select(pick);
                    }
                }
            }
        }
    }

    /// "End this session": the colab command on this PC, after a yes.
    fn end_dialog(&mut self, ui: &mut egui::Ui) {
        let Some((name, procs)) = self.confirm_end.clone() else { return };
        let text = format!("This ends the Colab command of {name} on this PC ({}). A job it was running stops here. The computer at Google may stay connected until Colab ends the session.", procs.iter().map(|p| format!("{} {}", p.2, p.0)).collect::<Vec<_>>().join(", "));
        match style::confirm(ui.ctx(), "end session", "End this session?", Some(("End", true)), |ui| drop(ui.add(egui::Label::new(text).wrap()))) {
            Some(true) => {
                let failed: Vec<String> = procs.iter().filter_map(|p| nocturnal_core::procs::kill(p.0, p.1, &p.2).err()).collect();
                self.note = Some(match failed.first() {
                    Some(e) => format!("Not ended: {e}"),
                    None => format!("Ended the Colab command of {name}."),
                });
                self.confirm_end = None;
                self.last = None; // look again at once
            }
            Some(false) => self.confirm_end = None,
            None => {}
        }
    }

    fn select(&mut self, pick: Pick) {
        self.selected = Some(pick);
        (self.notebook, self.all_cells, self.note) = (None, false, None);
    }

    fn detail_ui(&mut self, ui: &mut egui::Ui) {
        match self.selected.clone() {
            Some(Pick::Colab(name)) => self.colab_ui(ui, &name),
            Some(Pick::Remote(pid)) => match self.remote.iter().find(|r| r.pid == pid).cloned() {
                Some(r) => remote_ui(ui, &r, self.active.contains(&pid)),
                None => drop(ui.weak("That session has ended.")),
            },
            Some(Pick::Device(name)) => {
                let d = self.tailnet.as_ref().and_then(|t| t.as_ref().ok()).and_then(|t| t.devices.iter().find(|d| d.name == name).cloned());
                match d {
                    Some(d) => device_ui(ui, &d),
                    None => drop(ui.weak("That device has left the tailnet.")),
                }
            }
            None => style::empty(ui, style::icon::SERVERS, "Choose a server", "Colab sessions, SSH and Remote Desktop sessions, and the devices of your tailnet are listed on the left."),
        }
    }

    fn colab_ui(&mut self, ui: &mut egui::Ui, name: &str) {
        let live = self.live.iter().find(|c| c.name == name).cloned();
        let hardware = live.as_ref().map(|c| c.hardware.clone()).or_else(|| self.hardware.get(name).map(|h| h.1.clone())).unwrap_or_default();
        let on = live.as_ref().is_some_and(|c| c.state != "ended" && c.state != "expired");
        ui.add_space(22.0);
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::hover());
            mascot::colab(ui.painter(), r.center(), 44.0, &hardware, on);
            ui.vertical(|ui| {
                ui.label(RichText::new(name).heading());
                ui.weak(if on { "A computer at Google, used through the Colab tool" } else { "Not connected" });
            });
        });
        ui.add_space(8.0);
        let fact = |ui: &mut egui::Ui, k: &str, v: &str| style::row(ui, k, "", |ui| drop(ui.weak(v)));
        if let Some(c) = &live {
            fact(ui, "State", colab_words(c.state));
            let last = match (&c.last_execution, &c.last_execution_at) {
                (Some(f), Some(at)) => format!("{f}, {at}"),
                (Some(f), None) => f.clone(),
                _ => "Nothing yet".into(),
            };
            fact(ui, "Last run", &last);
            fact(ui, "Keeps the PC awake in Auto", if c.counts_as_activity { "Yes" } else { "No" });
            // Its command on this PC can be ended; the session at Google is Colab's own business.
            if !c.local_processes.is_empty() {
                ui.add_space(6.0);
                if ui.add(style::danger("End this session…")).clicked() {
                    // Which processes, with their start times, only now: not in every frame.
                    let mine: Vec<ProcId> = self.procs.iter().filter(|p| c.local_processes.contains(&p.0)).cloned().collect();
                    self.confirm_end = Some((c.name.clone(), mine));
                }
            }
        }
        fact(ui, "Hardware", if hardware.is_empty() { "Unknown" } else { &hardware });

        // The code that ran there, from the Colab tool's history on this PC.
        let changed = std::fs::metadata(self.dir.join("history").join(format!("{name}.jsonl"))).and_then(|m| m.modified()).ok();
        let stale = self.notebook.as_ref().is_none_or(|n| n.0 != name || Some(n.1) != changed);
        if let (true, Some(at)) = (stale, changed) {
            self.notebook = Some((name.to_string(), at, colab::cells(&self.dir, name)));
        }
        style::group(ui, style::icon::CODE, "Code");
        let Some(notebook) = self.notebook.take().filter(|_| changed.is_some()) else {
            return drop(ui.weak("Nothing ran in this session from this PC."));
        };
        match &notebook.2 {
            Ok(cells) => self.cells_ui(ui, name, cells),
            Err(e) => drop(ui.weak(format!("The history cannot be read: {e}"))),
        }
        self.notebook = Some(notebook);
        ui.add_space(20.0);
    }

    fn cells_ui(&mut self, ui: &mut egui::Ui, name: &str, cells: &[Cell]) {
        ui.horizontal(|ui| {
            let label = format!("Download notebook ({} cells)", cells.len());
            if ui.add_enabled(!cells.is_empty(), style::primary(&label)).on_hover_text("Saves it as an .ipynb file in your Downloads folder. Colab and Jupyter open it.").clicked() {
                self.note = Some(match colab::save_notebook(&self.dir, name, &downloads()) {
                    Ok(p) => {
                        let shown = crate::explorer::reveal(&p.to_string_lossy()).is_ok();
                        format!("Saved as {}{}", p.display(), if shown { "" } else { "." })
                    }
                    Err(e) => format!("Not saved: {e}"),
                });
            }
            if let Some(n) = &self.note {
                ui.add(egui::Label::new(RichText::new(n).color(faint())).truncate());
            }
        });
        ui.add_space(6.0);
        let n = if self.all_cells { cells.len() } else { CELLS };
        for (i, c) in cells.iter().enumerate().take(n) {
            cell_ui(ui, i + 1, c);
        }
        if cells.len() > CELLS && !self.all_cells && ui.button(format!("Show all {} cells", cells.len())).clicked() {
            self.all_cells = true;
        }
    }
}

/// One cell as Colab shows it: its number, the code on a field, the outputs below.
fn cell_ui(ui: &mut egui::Ui, n: usize, c: &Cell) {
    ui.add_space(6.0);
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(egui::vec2(34.0, 20.0), egui::Layout::right_to_left(egui::Align::Min), |ui| {
            ui.set_min_width(34.0);
            ui.label(RichText::new(format!("[{n}]")).monospace().color(faint()));
        });
        ui.vertical(|ui| {
            egui::Frame::new().fill(style::fields()).stroke(egui::Stroke::new(1.0, style::edge())).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(egui::Label::new(RichText::new(hide_secrets(&c.code)).monospace().size(12.5)).wrap());
            });
            let text = hide_secrets(&c.outputs.iter().map(colab::output_text).collect::<String>());
            let lines: Vec<&str> = text.lines().collect();
            if !lines.is_empty() {
                let more = lines.len().saturating_sub(OUTPUT_LINES);
                let mut shown = lines[..lines.len().min(OUTPUT_LINES)].join("\n");
                if more > 0 {
                    shown.push_str(&format!("\n… {more} more lines in the notebook"));
                }
                let error = c.outputs.iter().any(|o| o["output_type"] == "error");
                ui.add(egui::Label::new(RichText::new(shown).monospace().size(12.0).color(if error { style::alert() } else { faint() })).wrap());
            }
        });
    });
}

/// Lines that look like a key, token or password are not shown (the downloaded notebook keeps them).
fn hide_secrets(text: &str) -> String {
    text.lines().map(|l| if nocturnal_core::agents::looks_secret(l) { "<hidden: looks like a secret>" } else { l }).collect::<Vec<_>>().join("\n")
}

fn colab_mark(ui: &mut egui::Ui, hardware: &str, on: bool) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(36.0, 30.0), egui::Sense::hover());
    mascot::colab(ui.painter(), r.center(), 29.0, hardware, on);
}

fn remote_mark(ui: &mut egui::Ui, active: bool) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(36.0, 30.0), egui::Sense::hover());
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, style::icon::SERVERS, style::icons(19.0), if active { crate::theme::part(21) } else { faint() });
}

fn remote_ui(ui: &mut egui::Ui, r: &Remote, active: bool) {
    style::title(ui, style::icon::SERVERS, &r.what);
    ui.weak(if active { "Active" } else { "Connected, idle" });
    ui.add_space(8.0);
    let fact = |ui: &mut egui::Ui, k: &str, about: &str, v: &str| style::row(ui, k, about, |ui| drop(ui.add(egui::Label::new(RichText::new(v).color(faint())).selectable(true))));
    if !r.peer.is_empty() {
        fact(ui, "The other side", "Its address", &r.peer);
    }
    fact(ui, "Program", "The program on this PC that holds the connection", &format!("{} (process {})", r.program, r.pid));
    let why = if r.always { "Someone is connected to its screen: it always counts" } else { "It counts while it, or what runs in it, uses the processor. Idle, it counts only with \"Count idle servers\"" };
    fact(ui, "Keeps the PC awake in Auto", why, if r.always || active { "Yes" } else { "Only with the setting" });
}

/// A device of the tailnet: a dot that is lit while it is online, ringed while data flows.
fn device_mark(ui: &mut egui::Ui, d: &Device) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(36.0, 30.0), egui::Sense::hover());
    let (p, c) = (ui.painter(), crate::theme::part(21));
    let mid = r.center();
    p.text(mid, egui::Align2::CENTER_CENTER, style::icon::DEVICE, style::icons(20.0), if d.online { c } else { faint() });
    if d.active {
        p.circle_filled(mid + egui::vec2(11.0, 8.0), 4.0, style::added());
    }
}

fn device_ui(ui: &mut egui::Ui, d: &Device) {
    style::title(ui, style::icon::DEVICE, &d.name);
    ui.weak(d.state());
    ui.add_space(8.0);
    let fact = |ui: &mut egui::Ui, k: &str, about: &str, v: &str| style::row(ui, k, about, |ui| drop(ui.add(egui::Label::new(RichText::new(v).color(faint())).selectable(true))));
    fact(ui, "System", "", if d.os.is_empty() { "Unknown" } else { &d.os });
    fact(ui, "Addresses", "In the tailnet", &d.ips.join(", "));
    fact(ui, "Name", "Reachable by this name in the tailnet", d.dns.trim_end_matches('.'));
    if !d.direct.is_empty() {
        fact(ui, "Direct connection", "Its address on the internet or your network", &d.direct);
    }
    if d.rx + d.tx > 0 {
        fact(ui, "Sent and received", "Since Tailscale started", &format!("{} sent, {} received", bytes(d.tx), bytes(d.rx)));
    }
    if let Some(seen) = d.last_seen.as_deref().filter(|_| !d.online).and_then(|s| style::ago(&format!("{}Z", s.get(..19)?), nocturnal_core::util::now_unix())) {
        fact(ui, "Last seen", "", &seen);
    }
    ui.add_space(6.0);
    ui.label(RichText::new("Nothing here is sent anywhere: Tailscale's own tool tells this app what it knows.").size(12.5).color(faint()));
}
