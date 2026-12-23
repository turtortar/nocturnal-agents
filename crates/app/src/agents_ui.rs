//! The agent monitor: Claude Code, Antigravity, Codex, OpenCode and other agents with everything they
//! started, a one-line summary from each session's transcript, a detail panel with recent steps,
//! its conversation, and Pause and End behind a confirmation. Read-only otherwise: nothing here
//! writes to an agent or starts one. All of it is shown, never logged.

use crate::style::{self, alert, faint, strong};
use crate::later::Later;
use crate::mascot::{self, Look, Pose};
use crate::sky::Standing;
use eframe::egui::{self, RichText};
use nocturnal_core::agents::{AgentKind, AgentRow, Context, Role, agent_tree, drop_trees};
use nocturnal_core::config::Settings;
use nocturnal_core::log::{Level, log};
use nocturnal_core::store::Store;
use nocturnal_core::task::{self, Target};
use nocturnal_core::util::{stem, utc_time};
use nocturnal_core::transcripts::{self, Context as Ctx, Step};
use nocturnal_core::{power_events, procs};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Looking for agents costs processor time: at most this often, and only while Home or Agents is open.
const REFRESH: Duration = Duration::from_secs(10);
const SAID: Duration = Duration::from_secs(12);
/// How long an agent that has finished cheers, seconds.
const CHEER: f32 = 10.0;
/// An agent without a status of its own counts as working while its transcript keeps growing.
const RECENT: Duration = Duration::from_secs(60);

#[derive(Clone)]
struct Activity {
    path: PathBuf,
    steps: Vec<Step>,
    context: Option<Ctx>,
    /// The transcript was matched by recency, not by an id on the command line.
    probable: bool,
    recent: bool,
}

/// What one look at the running agents found.
#[derive(Clone, Default)]
struct Seen {
    rows: Vec<AgentRow>,
    created: HashMap<u32, u64>,
    /// By `AgentRow::key`, like `turned`.
    activity: HashMap<String, Activity>,
    /// Transcript path -> (modified, steps, context size): re-read only when it changes.
    cache: HashMap<PathBuf, (SystemTime, Vec<Step>, Option<Ctx>)>,
    /// Processes held by Windows for the user.
    held: Vec<u32>,
    /// The app each agent was started from (its program file), by (pid, start time).
    launchers: HashMap<(u32, u64), Option<String>>,
}

#[derive(Default)]
pub struct AgentsView {
    seen: Seen,
    /// The next look, and when it began.
    looking: Later<Seen>,
    last: Option<Instant>,
    selected: Option<Pick>,
    confirm_kill: Option<(u32, u64, String)>,
    note: Option<String>,
    /// Working or not, and since when: an agent that has just finished cheers.
    turned: HashMap<String, (bool, Instant)>,
    talk: Talk,
    /// What was held with which agent: its helpers can lose their parent meanwhile.
    holds: HashMap<u32, Vec<(u32, u64, String)>>,
    /// How the last thing the user did went: for which agent, the words, when.
    said: Option<(String, String, Instant)>,
    /// Program icons and names.
    looks: crate::explorer::Looks,
}

/// Programs between an agent and the app it was started from: shells, consoles, runtimes.
const IN_BETWEEN: &[&str] = &["cmd", "powershell", "pwsh", "bash", "sh", "conhost", "openconsole", "node", "bun", "python", "wsl", "wslhost", "npm", "npx", "uv", "mintty"];
#[cfg(target_os = "linux")]
const LINUX_IN_BETWEEN: &[&str] = &["zsh", "fish", "dash", "tmux", "tmux: server", "screen", "python3"];
#[cfg(target_os = "linux")]
const LINUX_TOP: &[&str] = &["systemd", "init", "plasmashell", "kwin_wayland", "kwin_x11", "krunner", "dbus-daemon", "dbus-broker", "sddm-helper", "ksmserver", "startplasma-wayland",
    "gnome-shell", "gnome-session-b", "gnome-session-binary", "gdm-session-wor", "gdm-session-worker", "cinnamon", "cinnamon-sessio", "cinnamon-session", "mate-session", "mate-panel", "xfce4-session", "xfce4-panel", "xfdesktop",
    "lxqt-session", "lxqt-panel", "budgie-wm", "budgie-panel", "cosmic-session", "cosmic-comp", "sway", "hyprland", "niri", "river", "wayfire", "labwc", "i3", "openbox", "awesome", "bspwm", "dwm", "lightdm", "greetd",
    "rofi", "wofi", "fuzzel", "dmenu", "ulauncher"];

/// Where looking further up makes no sense: Windows itself started it.
const TOP: &[&str] = &["explorer", "svchost", "services", "wininit", "userinit", "sihost", "nocturnal-agents"];

/// The program file of the app an agent was started from, such as T3 Code or VS Code.
fn launcher(all: &HashMap<u32, &procs::Proc>, agent: &procs::Proc) -> Option<String> {
    let mut at = agent;
    for _ in 0..12 {
        let up = all.get(&at.ppid).filter(|p| p.created <= at.created && p.pid != at.pid)?;
        let name = stem(&up.name).to_lowercase();
        #[cfg(target_os = "linux")]
        if LINUX_TOP.contains(&name.as_str()) { return None; }
        if TOP.contains(&name.as_str()) {
            return None;
        }
        let between = IN_BETWEEN.contains(&name.as_str());
        #[cfg(target_os = "linux")]
        let between = between || LINUX_IN_BETWEEN.contains(&name.as_str()) || name.starts_with("python3.");
        if !between {
            return procs::details(up.pid, false, Some(up.created)).exe;
        }
        at = up;
    }
    None
}

#[derive(Clone, PartialEq)]
enum Pick {
    Agent(String),
    /// From the Resources page: any process.
    Process(u32),
}

/// (written by the user, text), oldest first.
type Messages = Vec<(bool, String)>;

/// Conversation of the agent on the page: the last lines, or all of it.
#[derive(Default)]
struct Talk {
    path: PathBuf,
    all: bool,
    /// How many of the newest messages are drawn.
    shown: usize,
    messages: Messages,
    /// What `messages` was read from (changed at, everything?), and when.
    read: Option<(SystemTime, bool, Instant)>,
    /// The whole file was read: that costs something if it is long.
    deep: bool,
    /// There is nothing older than what was read.
    whole: bool,
    coming: Later<(Messages, bool, bool)>,
}

/// With fewer than this in the newest part of a transcript, all of it is read.
const TALK_LINES: usize = 3;
/// Messages drawn before the user asks for older ones.
const TALK_PAGE: usize = 60;
/// A long conversation that still grows is not read again at every step.
const TALK_EVERY: Duration = Duration::from_secs(10);
/// ponytail: of a longer transcript only the newest 200 MB are shown.
const TALK_MAX: u64 = 200 << 20;

impl Talk {
    fn follow(&mut self, ctx: &egui::Context, a: &Activity, kind: AgentKind, changed: SystemTime) {
        if self.path != a.path {
            *self = Talk { path: a.path.clone(), shown: TALK_PAGE, ..Talk::default() };
        }
        if let Some(m) = self.coming.take() {
            (self.messages, self.deep, self.whole) = m;
        }
        let old = self.read.is_none_or(|(at, all, when)| all != self.all || at != changed && (!self.deep || when.elapsed() >= TALK_EVERY));
        if old && !self.coming.busy() {
            self.read = Some((changed, self.all, Instant::now()));
            let (path, all) = (a.path.clone(), self.all);
            self.coming.start(ctx, move || {
                let newest = if all { vec![] } else { transcripts::messages(&path, kind, transcripts::TAIL) };
                // Pictures or long outputs can fill the newest part alone.
                let deep = newest.len() < TALK_LINES;
                let short = kind != AgentKind::OpenCode && { std::fs::metadata(&path).is_ok_and(|m| m.len() <= transcripts::TAIL) };
                (if deep { transcripts::messages(&path, kind, TALK_MAX) } else { newest }, deep, deep || short)
            });
        }
    }

    /// The messages, the newest at the bottom.
    fn ui(&mut self, ui: &mut egui::Ui) {
        if self.messages.is_empty() {
            ui.add_space(26.0);
            ui.vertical_centered(|ui| ui.weak(if self.coming.busy() { "Reading the conversation" } else { "Nobody has said anything yet." }));
            ui.add_space(26.0);
            return;
        }
        ui.add_space(12.0);
        egui::ScrollArea::vertical().id_salt(("talk", &self.path)).max_height(400.0).stick_to_bottom(true).auto_shrink([false, true]).show(ui, |ui| {
            let older = self.messages.len().saturating_sub(self.shown);
            if older > 0 || !(self.all || self.whole) {
                ui.vertical_centered(|ui| {
                    if self.coming.busy() && self.all {
                        ui.weak("Reading");
                    } else if ui.button("Show older messages").clicked() {
                        self.all = true;
                        self.shown += if older > 0 { 2 * TALK_PAGE } else { TALK_PAGE };
                    }
                });
                ui.add_space(6.0);
            }
            for (user, text) in &self.messages[older..] {
                if *user { bubble(ui, text) } else { reply(ui, text) }
            }
            ui.add_space(10.0);
        });
    }
}

/// What the agent wrote: on the left, across from the user's bubbles.
fn reply(ui: &mut egui::Ui, text: &str) {
    ui.add_space(4.0);
    let wide = ui.available_width() * 0.84;
    egui::Frame::new().fill(style::card()).corner_radius(14).inner_margin(egui::Margin::symmetric(14, 9)).show(ui, |ui| {
        ui.set_max_width(wide);
        style::markdown(ui, text);
    });
    ui.add_space(4.0);
}

/// What the user wants to know first.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Stage {
    NeedsYou,
    Working,
    Resting,
    /// It runs, but tells nothing about what it does.
    Unknown,
}

/// Room for the mark of a list entry.
const MARK_W: f32 = 48.0;

/// One entry of the list. True = clicked.
#[allow(clippy::too_many_arguments)] // the lines of one card
pub(crate) fn card(ui: &mut egui::Ui, selected: bool, name: &str, state: &str, stage: Stage, doing: Option<&str>, model: Option<&str>, tip: &str, mark: impl FnOnce(&mut egui::Ui)) -> bool {
    let fill = if selected { style::card() } else { egui::Color32::TRANSPARENT };
    let stroke = if selected { egui::Stroke::new(1.5, style::accent().gamma_multiply(0.7)) } else { egui::Stroke::NONE };
    let inner = egui::Frame::new().fill(fill).stroke(stroke).corner_radius(10).inner_margin(egui::Margin::symmetric(8, 7)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            // Marks differ in width (a badge, a logo): the titles all start at one edge.
            ui.allocate_ui_with_layout(egui::vec2(MARK_W, 30.0), egui::Layout::left_to_right(egui::Align::Min), |ui| {
                ui.set_min_width(MARK_W);
                mark(ui);
            });
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let line = |ui: &mut egui::Ui, text: RichText| drop(ui.add(egui::Label::new(text).truncate().selectable(false)));
                line(ui, RichText::new(name).font(strong(14.5)));
                let color = match stage {
                    Stage::NeedsYou => style::warn(),
                    Stage::Working => style::accent(),
                    Stage::Resting | Stage::Unknown => faint(),
                };
                line(ui, RichText::new(state).size(13.0).color(color));
                if let Some(d) = doing.filter(|d| !d.is_empty()) {
                    line(ui, RichText::new(d).size(13.0).color(faint()));
                }
                if let Some(m) = model {
                    line(ui, RichText::new(m).size(12.0).color(faint()));
                }
            });
        });
    });
    let click = inner.response.interact(egui::Sense::click()).on_hover_text(tip);
    click.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, format!("{name}, {state}")));
    click.clicked()
}

/// A step of the log in plain words.
fn step_words(s: &Step) -> String {
    let w = match (s.tool.as_deref(), s.kind.as_str()) {
        (Some(t), _) => tool_words(t),
        (None, "assistant" | "planner response") => "wrote to you".into(),
        (None, "you" | "user" | "user input") => "got a message from you".into(),
        (None, k) => k.to_string(),
    };
    let mut c = w.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// "Edit a file: main.rs" for the newest step that says something.
fn now_doing(steps: &[Step]) -> Option<String> {
    let s = steps.iter().rev().find(|s| s.tool.is_some() || (!s.text.is_empty() && s.text != "(prompt not shown)"))?;
    let text = s.text.replace("**", "");
    Some(match &s.tool {
        Some(_) if text.is_empty() => step_words(s),
        Some(_) => format!("{}: {text}", step_words(s)),
        None => text,
    })
}

/// What a helper process is for.
fn helper_words(name: &str) -> &'static str {
    match stem(name).to_lowercase().as_str() {
        "conhost" | "openconsole" => if cfg!(windows) { "The invisible window Windows gives to every command" } else { "The console for a command" },
        #[cfg(target_os = "linux")]
        "zsh" | "fish" | "dash" => "Runs a command for the agent",
        #[cfg(target_os = "linux")]
        "gcc" | "clang" | "ld" | "make" | "ninja" => "Builds the program the agent works on",
        #[cfg(target_os = "linux")]
        "chromium" | "firefox" => "A browser the agent uses",
        n if n.starts_with("python3.") => "Runs Python: a script or an add-on",
        "cmd" | "powershell" | "pwsh" | "bash" | "sh" | "wsl" => "Runs a command for the agent",
        "node" | "npm" | "npx" | "bun" | "deno" => "Runs JavaScript: often an add-on that gives the agent more tools",
        "python" | "python3" | "pythonw" | "uv" | "uvx" => "Runs Python: a script or an add-on",
        "studiomcp" => "Connects the agent to Roblox Studio",
        "git" | "git-remote-https" | "gh" => "Saves or compares versions of the code",
        "cargo" | "rustc" | "link" | "cl" | "msbuild" | "dotnet" | "java" | "gradle" => "Builds the program the agent works on",
        "rg" | "grep" | "find" => "Searches the files",
        "claude" => "Another part of Claude Code",
        "language_server" | "agy" | "antigravity" => "Another part of Antigravity",
        "opencode" | "opencode-cli" => "Another part of OpenCode",
        n if n.starts_with("codex") || n == "node_repl" => "Another part of Codex",
        "blender" | "ffmpeg" => "Makes or converts pictures and videos",
        "chrome" | "msedge" | "chrome-headless-shell" => "A browser the agent uses",
        "colab" => "Talks to Google Colab",
        "nocturnal-agents-ctl" => "This app's own helper",
        _ => "A program this agent started",
    }
}

/// The runtime an agent program runs in, when it is not a program of its own.
fn runs_in(exe: &str) -> Option<&'static str> {
    let name = exe.rsplit(['\\', '/']).next()?.to_ascii_lowercase();
    match stem(&name) {
        "node" => Some("Node.js"),
        "bun" => Some("Bun"),
        "python" | "pythonw" | "python3" => Some("Python"),
        n if n.starts_with("python3.") => Some("Python"),
        _ => None,
    }
}

fn file_stem(path: &str) -> String {
    Path::new(path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

pub fn folder_of(r: &AgentRow) -> Option<String> {
    let cwd = r.claude_session.as_ref()?.cwd.as_deref()?;
    Some(Path::new(cwd).file_name()?.to_string_lossy().to_string())
}

impl AgentsView {
    fn keep_fresh(&mut self, ctx: &egui::Context, store: &Store, every: Duration) {
        if !self.looking.busy() && power_events::lid_closed() != Some(true) && self.last.is_none_or(|t| t.elapsed() >= every) {
            let first = self.last.is_none() && self.seen.created.is_empty();
            self.last = Some(Instant::now());
            let (before, store) = (self.seen.clone(), store.clone());
            if first {
                self.take_in(before.next(&store)); // at once, or the page would say for a moment that nobody is here
            } else {
                self.looking.start(ctx, move || before.next(&store));
            }
        }
        if let Some(seen) = self.looking.take() {
            self.take_in(seen);
        }
    }

    fn busy(&self, r: &AgentRow) -> bool {
        if self.seen.held.contains(&r.pid) {
            return false;
        }
        match r.claude_session.as_ref().and_then(|s| s.status.as_deref()) {
            Some(s) => s == "busy",
            None => self.seen.activity.get(&r.key()).is_some_and(|a| a.recent),
        }
    }

    /// The pose that fits what the agent does right now.
    fn look(&self, r: &AgentRow) -> Look {
        let busy = self.busy(r);
        let last = self.seen.activity.get(&r.key()).and_then(|a| a.steps.last());
        let quiet = last.and_then(|s| utc_time(&s.time)).and_then(|t| t.elapsed().ok()).map(|d| d.as_secs());
        let failed = last.is_some_and(|s| s.status.contains("error"));
        let turned = self.turned.get(&r.key()).map_or(60.0, |t| t.1.elapsed().as_secs_f32());
        let just_ended = Some(turned).filter(|s| !busy && *s < CHEER);
        let pose = if busy {
            match last {
                Some(s) if failed && quiet.is_some_and(|q| q < 5) && s.tool.is_some() => Pose::Ouch,
                Some(Step { tool: Some(t), status, .. }) if status == "running" => Pose::of_tool(t),
                _ => Pose::Think,
            }
        } else if just_ended.is_some() {
            if failed { Pose::Error } else { Pose::Done }
        } else {
            Pose::resting(quiet.unwrap_or(61))
        };
        Look { busy, pose, age: just_ended.unwrap_or(CHEER), turned }
    }

    /// Every running agent, for the horizon on Home and for the crab in the sidebar.
    pub fn lineup(&mut self, ctx: &egui::Context, store: &Store, s: &Settings) -> Vec<Standing> {
        self.keep_fresh(ctx, store, s.pace(REFRESH));
        let agents = self.seen.rows.iter().filter(|r| r.role == Role::Agent);
        agents.map(|r| Standing { key: r.key(), kind: r.kind, name: Self::title(r), model: self.model_of(r), look: self.look(r) }).collect()
    }

    /// How many agents work now, as the list says, for the sidebar. Looked for again at most every
    /// `every`; None = only what was seen last (looking means reading transcripts).
    pub fn working(&mut self, ctx: &egui::Context, store: &Store, every: Option<Duration>) -> usize {
        if let Some(every) = every {
            self.keep_fresh(ctx, store, every);
        }
        self.seen.rows.iter().filter(|r| r.role == Role::Agent && self.state(r).0 == Stage::Working).count()
    }

    /// An entry of the list (`AgentRow::key`).
    pub fn select(&mut self, key: String) {
        self.selected = Some(Pick::Agent(key));
    }

    pub fn select_process(&mut self, pid: u32) {
        self.selected = Some(Pick::Process(pid));
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, store: &Store, s: &Settings) {
        self.keep_fresh(ui.ctx(), store, s.pace(REFRESH));
        ui.ctx().request_repaint_after(s.pace(REFRESH));
        let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 0));
        egui::Panel::left("agent list").default_size(300.0).frame(frame).show(ui, |ui| {
            style::title(ui, style::icon::AGENTS, "Agents");
            if power_events::lid_closed() == Some(true) {
                ui.weak("Paused while the lid is closed: looking for processes makes heat.");
            }
            egui::ScrollArea::vertical().id_salt("tree").auto_shrink(false).show(ui, |ui| self.list_ui(ui));
        });
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 0))).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("detail").auto_shrink(false).show(ui, |ui| self.detail_ui(ui, store, s));
        });
        self.kill_dialog(ui, store);
    }

    /// Another agent program with a program file of its own shows that file's icon.
    fn own_icon(&mut self, ctx: &egui::Context, r: &AgentRow) -> Option<egui::TextureHandle> {
        // A logo of its own comes first: the same picture whether it runs as a program or in Node.
        let AgentKind::Other(name) = r.kind else { return None };
        let exe = r.details.exe.as_deref().filter(|_| mascot::harness_logo(name).is_none())?;
        if runs_in(exe).is_some() { None } else { self.looks.icon(ctx, exe) }
    }

    /// The model the session uses: told by the program, else read from its transcript.
    fn model_of(&self, r: &AgentRow) -> Option<String> {
        let told = r.claude_session.as_ref().and_then(|s| s.model.clone());
        told.or_else(|| self.seen.activity.get(&r.key())?.context.as_ref()?.model.clone())
    }

    /// The session's title, else its folder, else the kind of agent.
    fn title(r: &AgentRow) -> String {
        let name = r.claude_session.as_ref().and_then(|s| s.name.clone()).filter(|n| !n.trim().is_empty());
        name.or_else(|| folder_of(r)).unwrap_or_else(|| r.kind.label().to_string())
    }

    /// Seconds in its present state (working or not).
    fn since(&self, r: &AgentRow) -> Option<u64> {
        let told = r.claude_session.as_ref().and_then(|s| s.status_updated_at).map(|ms| nocturnal_core::util::now_unix().saturating_sub(ms / 1000));
        let quiet = || self.seen.activity.get(&r.key())?.steps.last().and_then(|s| utc_time(&s.time))?.elapsed().ok().map(|d| d.as_secs());
        told.or_else(|| if self.busy(r) { None } else { quiet() })
    }

    /// "Working for 4 min", in words anyone knows.
    fn state(&self, r: &AgentRow) -> (Stage, String) {
        let long = |s: u64| if s < 60 { "less than a minute".to_string() } else if s < 3600 { format!("{} min", s / 60) } else { format!("{} h {} min", s / 3600, s % 3600 / 60) };
        let t = self.since(r);
        if self.seen.held.contains(&r.pid) {
            return (Stage::Resting, "Paused by you".into());
        }
        if matches!(r.kind, AgentKind::Other(_)) && !self.seen.activity.contains_key(&r.key()) {
            return (Stage::Unknown, "Running. It tells nothing more.".into());
        }
        if self.busy(r) {
            return (Stage::Working, t.map_or("Working".into(), |s| format!("Working for {}", long(s))));
        }
        (Stage::Resting, t.map_or("Nothing to do".into(), |s| format!("Finished {}", if s < 60 { "just now".into() } else { format!("{} ago", long(s)) })))
    }

    fn list_ui(&mut self, ui: &mut egui::Ui) {
        self.looks.collect(ui.ctx());
        let agents: Vec<AgentRow> = self.seen.rows.iter().filter(|r| r.role == Role::Agent).cloned().collect();
        if agents.is_empty() {
            ui.weak("Nobody is here.");
        }
        for (stage, head) in [(Stage::NeedsYou, "Needs you"), (Stage::Working, "Working"), (Stage::Resting, "Resting"), (Stage::Unknown, "Activity unknown")] {
            let here: Vec<&AgentRow> = agents.iter().filter(|r| self.state(r).0 == stage).collect();
            if here.is_empty() {
                continue;
            }
            ui.add_space(8.0);
            ui.small(RichText::new(head).color(if stage == Stage::NeedsYou { style::warn() } else { faint() }));
            for r in here {
                let (_, words) = self.state(r);
                let doing = if matches!(stage, Stage::Resting | Stage::Unknown) { None } else { self.seen.activity.get(&r.key()).and_then(|a| now_doing(&a.steps)) };
                let model = self.model_of(r);
                let how = r.details.exe.as_deref().and_then(runs_in).map(|rt| format!("{} (runs in {rt})", r.kind.label())).unwrap_or_else(|| r.kind.label().to_string());
                let tip = [Some(how), model.as_ref().map(|m| format!("Model: {m}")), r.claude_session.as_ref().and_then(|s| s.cwd.clone())].into_iter().flatten().collect::<Vec<_>>().join("\n");
                let from = self.seen.launchers.get(&(r.pid, r.created)).cloned().flatten();
                let from_name = from.as_ref().map(|f| self.looks.title(ui.ctx(), f).unwrap_or_else(|| file_stem(f)));
                let tip = match &from_name {
                    Some(n) => format!("{tip}\nStarted from {n}"),
                    None => tip,
                };
                let (own, badge) = (self.own_icon(ui.ctx(), r), from.and_then(|f| self.looks.icon(ui.ctx(), &f)));
                let look = self.look(r);
                if card(ui, self.selected == Some(Pick::Agent(r.key())), &Self::title(r), &words, stage, doing.as_deref(), model.as_deref(), &tip, |ui| {
                    match &own {
                        Some(tex) => drop(ui.add(egui::Image::new(tex).fit_to_exact_size(egui::vec2(26.0, 26.0)))),
                        None => mascot::mark(ui, r.kind, look),
                    }
                    if let Some(tex) = &badge {
                        // On a small plate of its own, so it stands out from the mark and the card.
                        let at = egui::Rect::from_min_size(ui.min_rect().right_bottom() - egui::vec2(13.0, 13.0), egui::vec2(14.0, 14.0));
                        ui.painter().rect(at.expand(2.0), 4.0, style::page(), egui::Stroke::new(1.0, style::edge()), egui::StrokeKind::Outside);
                        egui::Image::new(tex).paint_at(ui, at);
                        ui.add_space(4.0); // the plate stands out of the mark: keep it off the title
                    }
                }) {
                    self.selected = Some(Pick::Agent(r.key()));
                }
            }
        }
        // The apps agents run in: one line each, not a list of processes.
        let mut hosts: Vec<(&str, usize, u64, Option<String>)> = Vec::new();
        // Codex's Windows service always runs: that does not mean that Codex is open.
        for r in self.seen.rows.iter().filter(|r| r.role == Role::Host && !r.name.starts_with("codex-windows-sandbox")) {
            let name = if r.kind == AgentKind::ClaudeCode { "Claude app" } else { r.kind.label() };
            match hosts.iter_mut().find(|h| h.0 == name) {
                Some(h) => (h.1, h.2) = (h.1 + 1, h.2 + r.private_bytes),
                None => hosts.push((name, 1, r.private_bytes, r.details.exe.clone())),
            }
        }
        if !hosts.is_empty() {
            ui.add_space(12.0);
            let hosts: Vec<_> = hosts.into_iter().map(|(name, n, bytes, exe)| (name, n, bytes, exe.and_then(|e| self.looks.icon(ui.ctx(), &e)))).collect();
            for (name, n, bytes, icon) in hosts {
                ui.horizontal(|ui| {
                    if let Some(tex) = icon {
                        ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(16.0, 16.0)));
                    }
                    ui.small(RichText::new(format!("{name} is open ({:.1} GB)", bytes as f64 / f64::from(1 << 30))).color(faint()))
                        .on_hover_text(format!("{n} processes belong to this app. You find them all under Resources."));
                });
            }
        }
    }

    fn detail_ui(&mut self, ui: &mut egui::Ui, store: &Store, s: &Settings) {
        if let Some(n) = &self.note {
            ui.add_space(12.0);
            ui.label(n);
        }
        if self.selected.is_none() {
            let first = |s: Stage| self.seen.rows.iter().filter(|r| r.role == Role::Agent).find(|r| self.state(r).0 == s);
            self.selected = first(Stage::NeedsYou).or_else(|| first(Stage::Working)).or_else(|| first(Stage::Resting)).or_else(|| first(Stage::Unknown)).map(|r| Pick::Agent(r.key()));
        }
        let at = match &self.selected {
            Some(Pick::Agent(key)) => self.seen.rows.iter().position(|r| r.key() == *key),
            Some(Pick::Process(pid)) => self.seen.rows.iter().position(|r| r.pid == *pid),
            None => {
                style::empty(ui, style::icon::AGENTS, "No agent is running", "Start one in your terminal or in its own app: it appears here by itself.");
                return;
            }
        };
        // A helper process leads to the agent it works for.
        let Some(r) = at.and_then(|i| {
            let mut depth = self.seen.rows[i].depth + 1;
            // Only up the tree: the row before can belong to a neighbour.
            self.seen.rows[..=i].iter().rev().filter(|r| r.depth < depth && { depth = r.depth; true }).find(|r| r.role != Role::SubProcess)
        }).cloned() else {
            ui.add_space(70.0);
            ui.weak("That agent has ended.");
            return;
        };
        if r.role == Role::Host {
            style::title(ui, "", r.kind.label());
            ui.label("This is a part of the app itself, not of an agent. You find its processes under Resources.");
            return;
        }
        let (stage, words) = self.state(&r);
        style::title(ui, "", &Self::title(&r));
        ui.horizontal(|ui| {
            ui.weak(r.kind.label());
            if let Some(m) = self.model_of(&r) {
                ui.weak(format!("with {m}"));
            }
            if let Some(cwd) = r.claude_session.as_ref().and_then(|s| s.cwd.as_deref()) {
                ui.weak("works in");
                ui.add(egui::Label::new(RichText::new(style::short_path(cwd, 60)).color(faint())).truncate()).on_hover_text(cwd);
            }
        });
        self.window_ui(ui, store, &r, stage, &words);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if r.shared {
                ui.weak("It shares its program with other sessions, so it can only be ended there.");
            } else if ui.add(style::danger("End this agent…")).clicked() {
                let created = self.seen.created.get(&r.pid).copied().unwrap_or_default();
                self.confirm_kill = Some((r.pid, created, r.name.clone()));
            }
        });
        match self.seen.activity.get(&r.key()) {
            Some(a) if !a.steps.is_empty() => {
                style::group(ui, style::icon::HISTORY, "What it did");
                // Newest first: what it does now is the question.
                let now = nocturnal_core::util::now_unix();
                for s in a.steps.iter().rev() {
                    ui.horizontal_top(|ui| {
                        let when = style::ago(&s.time, now).unwrap_or_else(|| s.time.get(11..19).unwrap_or(&s.time).to_string());
                        ui.allocate_ui_with_layout(egui::vec2(76.0, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.set_min_width(76.0);
                            ui.label(RichText::new(when).small().color(faint())).on_hover_text(format!("{} (UTC)", s.time));
                        });
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            let failed = s.status.contains("error") || s.status.contains("fail");
                            let head = format!("{}{}", step_words(s), if failed { " (this failed)" } else { "" });
                            ui.label(RichText::new(head).font(strong(13.5)).color(if failed { alert() } else { style::ink() }));
                            if !s.text.is_empty() && s.text != "(prompt not shown)" {
                                ui.add(egui::Label::new(RichText::new(s.text.replace("**", "")).size(13.5).color(faint())).wrap());
                            }
                        });
                    });
                    ui.add_space(3.0);
                }
            }
            _ => {
                ui.add_space(12.0);
                ui.weak("This agent writes no log that can be read here.");
            }
        }
        ui.add_space(14.0);
        egui::CollapsingHeader::new("Technical details").id_salt(("technical", r.key())).show(ui, |ui| self.technical_ui(ui, s, &r));
        ui.add_space(20.0);
    }

    /// The conversation as a window of its own: the agent under its sky, what was said, and a box to
    /// pause it. Nothing can be written to it here.
    fn window_ui(&mut self, ui: &mut egui::Ui, store: &Store, r: &AgentRow, stage: Stage, words: &str) {
        const HEAD: f32 = 66.0;
        const ROUND: u8 = 14;
        let edge = if stage == Stage::NeedsYou { style::warn() } else { style::edge() };
        ui.add_space(6.0);
        let frame = egui::Frame::new().fill(style::nav()).stroke(egui::Stroke::new(1.0, edge)).corner_radius(ROUND);
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width().min(900.0) - 2.0); // its border is drawn outside
            ui.spacing_mut().item_spacing.y = 0.0;
            let (head, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), HEAD), egui::Sense::hover());
            let round = f32::from(ROUND);
            ui.painter().rect_filled(head, egui::CornerRadius { nw: ROUND, ne: ROUND, sw: 0, se: 0 }, crate::theme::part(9));
            crate::sky::background(ui.painter(), head.with_min_y(head.top() + round));
            let h = if r.kind == AgentKind::ClaudeCode { 25.0 } else { 34.0 };
            mascot::agent(ui.painter(), egui::pos2(head.left() + 42.0, head.bottom() - 6.0), h, r.kind, self.look(r), crate::theme::part(10));
            let text = match (stage, self.seen.activity.get(&r.key()).and_then(|a| now_doing(&a.steps))) {
                (Stage::NeedsYou, _) => "It asks for permission and cannot go on without you.".to_string(),
                (Stage::Working, Some(d)) => d,
                (Stage::Working, None) => "It is thinking.".into(),
                (Stage::Resting, Some(d)) => format!("Last: {d}"),
                (Stage::Resting, None) => "It waits for a message.".into(),
                (Stage::Unknown, _) => "It runs, but does not say what it does.".into(),
            };
            let inside = egui::Rect::from_min_max(head.min + egui::vec2(82.0, 12.0), head.max - egui::vec2(14.0, 8.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(inside).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(egui::Label::new(RichText::new(words).font(strong(16.0)).color(style::ink())).truncate().selectable(false));
                    ui.add(egui::Label::new(RichText::new(text).size(13.5).color(faint())).truncate().selectable(false));
                });
            });
            egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 0)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.set_width(ui.available_width());
                match self.seen.activity.get(&r.key()) {
                    Some(a) => {
                        if a.probable {
                            ui.add_space(8.0);
                            ui.weak(format!("{} does not say which conversation it has open. This is the newest one.", r.kind.label()));
                        }
                        let changed = self.seen.cache.get(&a.path).map_or(SystemTime::UNIX_EPOCH, |c| c.0);
                        self.talk.follow(ui.ctx(), a, r.kind, changed);
                        self.talk.ui(ui);
                    }
                    None => {
                        ui.add_space(22.0);
                        ui.vertical_centered(|ui| ui.weak("This agent writes no conversation that can be read here."));
                        ui.add_space(22.0);
                    }
                }
            });
            let line = ui.cursor().top();
            ui.painter().hline(head.x_range(), line, egui::Stroke::new(1.0, style::edge()));
            egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                self.controls_ui(ui, store, r);
            });
        });
    }

    /// Pause it (Windows holds the agent and its helpers), let it go on. Never anything more.
    fn controls_ui(&mut self, ui: &mut egui::Ui, store: &Store, r: &AgentRow) {
        use crate::style::icon;
        let key = r.key();
        ui.horizontal(|ui| {
            if r.shared {
                ui.weak(format!("{} runs other sessions in the same program: it can only be paused or ended there.", r.kind.label()));
            } else if self.seen.held.contains(&r.pid) {
                if chip(ui, icon::MOVE, "Let it go on").clicked() {
                    self.hold(store, r, false);
                }
            } else if chip(ui, icon::PAUSE, "Pause").on_hover_text(format!("{} holds this agent and its helpers where they are. Nothing is lost, and they go on when you say so or when this app closes. After a long pause an answer that was on its way may have to be asked for again.", style::OS)).clicked() {
                self.hold(store, r, true);
            }
            if let Some((_, text, _)) = self.said.as_ref().filter(|s| s.0 == key && s.2.elapsed() < SAID) {
                ui.add(egui::Label::new(RichText::new(text).color(faint())).truncate());
                ui.ctx().request_repaint_after(SAID);
            }
        });
    }

    /// Hold an agent of another program with everything it started, or let it go on.
    fn hold(&mut self, store: &Store, r: &AgentRow, on: bool) {
        let from = self.seen.rows.iter().rposition(|x| x.pid == r.pid).map_or(self.seen.rows.len(), |i| i + 1);
        let helpers = self.seen.rows.get(from..).unwrap_or_default().iter().take_while(|x| x.depth > r.depth);
        let mut all: Vec<Target> = [r].into_iter().chain(helpers).map(|x| Target { pid: x.pid, created: x.created, name: x.name.clone() }).collect();
        if !on {
            // Also what was held with it, whatever the list shows now; the agent itself last.
            for (pid, created, name) in self.holds.remove(&r.pid).unwrap_or_default() {
                if !all.iter().any(|t| (t.pid, t.created) == (pid, created)) {
                    all.push(Target { pid, created, name });
                }
            }
            let paused = task::paused(store);
            all.retain(|t| paused.iter().any(|p| (p.0, p.1) == (t.pid, t.created)));
            all.reverse();
        }
        // The agent itself counts; a helper may end meanwhile.
        for t in &all {
            let done = if on { task::pause(store, t) } else { task::resume(store, t) };
            if let (Err(e), true) = (done, t.pid == r.pid) {
                self.said = Some((r.key(), e, Instant::now()));
                break;
            }
        }
        if on {
            self.holds.insert(r.pid, all.iter().map(|t| (t.pid, t.created, t.name.clone())).collect());
        }
        log(store, Level::Audit, if on { "agent_paused" } else { "agent_resumed" }, &format!("{} pid {} (user's request)", r.name, r.pid));
        self.seen.held = task::paused(store).iter().map(|p| p.0).collect();
        self.looking = Later::default(); // a look that began before this would bring back the old state
    }

    fn technical_ui(&mut self, ui: &mut egui::Ui, s: &Settings, r: &AgentRow) {
        let fact = |ui: &mut egui::Ui, k: &str, about: &str, v: String| style::row(ui, k, about, |ui| drop(ui.weak(v)));
        if let Some(c) = self.seen.activity.get(&r.key()).and_then(|a| a.context.as_ref()) {
            fact(ui, "Conversation size", "How much the agent has to keep in mind. When it is full, it forgets the oldest parts.", c.label(&s.context_windows));
        }

        // Everything below this agent in the tree, up to the next agent. Sessions of one program stand before its helpers.
        let from = self.seen.rows.iter().rposition(|x| x.pid == r.pid).map_or(self.seen.rows.len(), |i| i + 1);
        let helpers: Vec<AgentRow> = self.seen.rows.get(from..).unwrap_or_default().iter().take_while(|x| x.role == Role::SubProcess && x.depth > r.depth).cloned().collect();
        let all: u64 = helpers.iter().map(|h| h.private_bytes).sum::<u64>() + r.private_bytes;
        fact(ui, "Memory", if r.shared { "With its helpers. Other sessions run in the same program." } else { "With its helpers" }, format!("{:.0} MB", all as f64 / 1048576.0));
        fact(ui, "Process ID", &format!("Its number in {}", style::OS), r.pid.to_string());
        if !helpers.is_empty() {
            ui.add_space(10.0);
            ui.label(RichText::new("Helpers").font(strong(14.0)));
            ui.weak("Programs this agent started to do its work. They normally end by themselves.");
            for h in helpers {
                style::row(ui, &h.name, helper_words(&h.name), |ui| {
                    if ui.add(style::danger("End…")).clicked() {
                        let created = self.seen.created.get(&h.pid).copied().unwrap_or_default();
                        self.confirm_kill = Some((h.pid, created, h.name.clone()));
                    }
                    ui.weak(format!("{:.0} MB", h.private_bytes as f64 / 1048576.0));
                });
            }
        }
        if let Some(c) = r.details.cmdline.as_deref() {
            ui.add_space(6.0);
            ui.weak("How it was started (prompts and secrets hidden)");
            ui.add(egui::Label::new(RichText::new(c).monospace().size(12.0).color(faint())).wrap());
        }
    }

    fn kill_dialog(&mut self, ui: &mut egui::Ui, store: &Store) {
        let Some((pid, created, name)) = self.confirm_kill.clone() else { return };
        let refusal = procs::kill_refusal(pid, &name);
        let text = match &refusal {
            Some(why) => format!("Not allowed: {why}."),
            None => format!("End {name} (pid {pid}) now? Anything it has not saved is lost, and its own sub-processes may keep running."),
        };
        let yes = refusal.is_none().then_some(("End process", true));
        match style::confirm(ui.ctx(), "end agent", "End process?", yes, |ui| drop(ui.add(egui::Label::new(text).wrap()))) {
            Some(true) => {
                self.note = Some(match procs::kill(pid, created, &name) {
                    Ok(()) => {
                        log(store, Level::Audit, "process_ended", &format!("{name} pid {pid} (user's request)"));
                        format!("Ended {name} (pid {pid}).")
                    }
                    Err(e) => format!("Not ended: {e}"),
                });
                self.confirm_kill = None;
                self.last = None;
            }
            Some(false) => self.confirm_kill = None,
            None => {}
        }
    }

    fn take_in(&mut self, seen: Seen) {
        self.seen = seen;
        let now: Vec<(String, bool)> = self.seen.rows.iter().filter(|r| r.role == Role::Agent).map(|r| (r.key(), self.busy(r))).collect();
        let long_ago = Instant::now().checked_sub(Duration::from_secs(60)).unwrap_or_else(Instant::now);
        self.turned.retain(|key, _| now.iter().any(|n| n.0 == *key));
        for (key, busy) in now {
            // New here: it was like this before we looked.
            let t = self.turned.entry(key).or_insert((busy, long_ago));
            if t.0 != busy {
                *t = (busy, Instant::now());
            }
        }
    }
}

impl Seen {
    /// Look again. What has not changed since this look is not read a second time.
    fn next(mut self, store: &Store) -> Seen {
        let all = procs::snapshot().unwrap_or_default();
        self.held = task::paused(store).iter().map(|p| p.0).collect();
        self.created = all.iter().map(|p| (p.pid, p.created)).collect();
        self.rows = agent_tree(&all, &Context::from_env());
        // Colab is a server: it has its place on the Servers page.
        drop_trees(&mut self.rows, |r| r.kind == AgentKind::Colab && r.role == Role::Agent);
        let by_pid: HashMap<u32, &procs::Proc> = all.iter().map(|p| (p.pid, p)).collect();
        let agents: Vec<AgentRow> = self.rows.iter().filter(|r| r.role == Role::Agent).cloned().collect();
        self.launchers.retain(|k, _| agents.iter().any(|r| (r.pid, r.created) == *k));
        let home = nocturnal_core::util::home();
        self.activity.clear();
        for r in &agents {
            if let Some(p) = by_pid.get(&r.pid) {
                self.launchers.entry((r.pid, r.created)).or_insert_with(|| launcher(&by_pid, p));
            }
            let raw = (r.kind == AgentKind::Antigravity).then(|| procs::details(r.pid, true, self.created.get(&r.pid).copied()).cmdline).flatten();
            if let Some((path, probable)) = transcripts::transcript_for(&home, r, raw.as_deref()) {
                let (steps, context) = self.steps_for(&path, r.kind);
                let recent = self.cache.get(&path).and_then(|c| c.0.elapsed().ok()).is_some_and(|age| age < RECENT);
                self.activity.insert(r.key(), Activity { path, steps, context, probable, recent });
            }
        }
        self.cache.retain(|p, _| self.activity.values().any(|a| a.path == *p));
        self
    }

    fn steps_for(&mut self, path: &Path, kind: AgentKind) -> (Vec<Step>, Option<Ctx>) {
        let modified = transcripts::changed(path, kind).unwrap_or(SystemTime::UNIX_EPOCH);
        if let Some((m, s, c)) = self.cache.get(path)
            && *m == modified
        {
            return (s.clone(), c.clone());
        }
        let steps = transcripts::steps_of(path, kind);
        let context = transcripts::context_of(path, kind);
        self.cache.insert(path.to_path_buf(), (modified, steps.clone(), context.clone()));
        (steps, context)
    }
}

pub fn chip(ui: &mut egui::Ui, icon: &str, text: &str) -> egui::Response {
    let mut job = egui::text::LayoutJob::default();
    job.append(icon, 0.0, egui::TextFormat { valign: egui::Align::Center, ..egui::TextFormat::simple(style::icons(14.0), faint()) });
    job.append(text, 8.0, egui::TextFormat { valign: egui::Align::Center, ..egui::TextFormat::simple(egui::FontId::proportional(14.5), style::ink()) });
    ui.button(job)
}

/// The user's message: as wide as its text, on the right.
pub fn bubble(ui: &mut egui::Ui, text: &str) {
    let font = egui::FontId::proportional(14.5);
    let full = ui.available_width();
    let g = ui.painter().layout(text.to_string(), font, style::ink(), full * 0.72);
    let w = g.size().x.ceil() + 1.0;
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space((full - w - 28.0).max(0.0));
        egui::Frame::new().fill(style::bubble()).corner_radius(14).inner_margin(egui::Margin::symmetric(14, 9)).show(ui, |ui| {
            ui.set_width(w);
            ui.add(egui::Label::new(text).wrap());
        });
    });
    ui.add_space(4.0);
}

/// What a tool does, in plain words; unknown tools keep their own name.
pub fn tool_words(tool: &str) -> String {
    match tool.to_ascii_lowercase().as_str() {
        "delete" => "delete a file".into(),
        "write" | "write_to_file" => "create or replace a file".into(),
        "edit" | "multiedit" | "notebookedit" | "replace_file_content" => "edit a file".into(),
        "bash" | "powershell" | "run_command" => "run a command".into(),
        "read" | "view_file" => "read a file".into(),
        "glob" | "grep" | "grep_search" | "find_by_name" | "codebase_search" => "search the files".into(),
        "list_dir" | "ls" => "look into a folder".into(),
        "webfetch" | "read_url_content" => "read a web page".into(),
        "todowrite" | "task_boundary" => "plan its steps".into(),
        "askuserquestion" => "ask you something".into(),
        "websearch" => "search the web".into(),
        "task" | "agent" => "start a helper agent".into(),
        // mcp__server__do_this: an add-on and what it is asked for.
        _ => match tool.strip_prefix("mcp__").and_then(|t| t.split_once("__")) {
            Some((server, what)) => format!("use the add-on {}: {}", server.replace('_', " ").trim(), what.replace('_', " ")),
            None => format!("use {tool}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_agents_say_what_they_run_in_and_show_a_logo_when_there_is_one() {
        assert_eq!(runs_in(r"C:\Program Files\nodejs\node.exe"), Some("Node.js"));
        assert_eq!(runs_in(r"C:\Python\PYTHON.EXE"), Some("Python"));
        assert_eq!(runs_in(r"C:\Users\a\.local\bin\goose.exe"), None);
        let with_logo = nocturnal_core::agents::HARNESSES.iter().filter(|h| mascot::harness_logo(h.0).is_some()).count();
        assert!(with_logo >= 11, "a logo name must match a HARNESSES name exactly");
    }

    #[test]
    fn steps_and_helpers_read_as_plain_words() {
        let step = |tool: Option<&str>, kind: &str, text: &str| Step { time: String::new(), kind: kind.into(), tool: tool.map(Into::into), status: "ok".into(), text: text.into() };
        assert_eq!(now_doing(&[step(Some("Edit"), "assistant", "main.rs"), step(None, "you", "(prompt not shown)")]).as_deref(), Some("Edit a file: main.rs"));
        assert_eq!(now_doing(&[step(None, "assistant", "**Done.**")]).as_deref(), Some("Done."));
        assert_eq!(now_doing(&[]), None);
        assert_eq!(step_words(&step(None, "you", "")), "Got a message from you");
        assert_eq!(step_words(&step(Some("mcp__Roblox_Studio__script_read"), "assistant", "")), "Use the add-on Roblox Studio: script read");
        assert_eq!(helper_words("CONHOST.exe"), if cfg!(windows) { "The invisible window Windows gives to every command" } else { "The console for a command" });
        assert_eq!(helper_words("other.exe"), "A program this agent started");
    }
}
