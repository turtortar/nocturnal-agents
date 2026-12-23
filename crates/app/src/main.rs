//! Nocturnal Agents, the app. The safety plumbing comes first: single instance, panic =
//! abort, startup restore, run marker, crash watchdog, restore on exit. Then keep-awake.
#![cfg_attr(windows, windows_subsystem = "windows")] // no console window flashes when run from the logon entry

use eframe::egui;
use nocturnal_core::changes::{GROUP_GPU_APP, KnownExes, apply, gpu_request, restore_at_logon};
use nocturnal_core::config::{self, COLAB_CHECK_RANGE, GRACE_MAX_S, KeepAwake, Settings};
use nocturnal_core::checks::{Problem, Snapshot, gather, problems};
use nocturnal_core::log::{Level, log};
use nocturnal_core::run::{shutdown, startup_restore};
use nocturnal_core::store::{RunMarker, RunState, Store, write_run_marker};
#[cfg(windows)]
use nocturnal_core::sys::APP_MUTEX;
use nocturnal_core::sys::{RealSystem, real_process_alive};
use nocturnal_core::util::{Res, new_run_id};
use nocturnal_core::{screen, sensors, watchdog};
use std::time::{Duration, Instant};
use later::Later;
use style::{alert, warn};
use worker::{Cmd, Worker};

mod agents_ui;
#[cfg(target_os = "linux")]
mod black;
mod desktop;
mod explorer;
mod glide;
#[cfg(target_os = "linux")]
mod graphics;
mod later;
mod mascot;
#[cfg(target_os = "linux")]
mod nudge;
mod resources_ui;
mod servers_ui;
mod sky;
mod style;
mod theme;
mod thermal;
mod tray;
mod worker;

const TITLE: &str = "Nocturnal Agents";
const STATUS_EVERY: Duration = Duration::from_secs(2);
const WATCHDOG_CHECK_EVERY: Duration = Duration::from_secs(10);
/// Hidden and no session open: nobody sees the status, so look less often.
const HIDDEN_EVERY: Duration = Duration::from_secs(10);
/// A mouse can ask for far more frames than anyone sees.
const MIN_FRAME: Duration = Duration::from_millis(15);
/// While it scrolls every refresh of a 144 Hz screen gets a new picture.
const SCROLL_FRAME: Duration = Duration::from_millis(6);
/// Potato mode: at most 48 pictures a second, also while it scrolls.
const POTATO_FRAME: Duration = Duration::from_micros(20_834);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Ok(store) = Store::default_location() else { std::process::exit(1) };
    if args.iter().any(|a| a == "--restore") {
        // After a reboot nothing should be active: full cleanup, unless an app instance already runs.
        if let Err(e) = restore_at_logon(&RealSystem, &store, &KnownExes::for_this_install()) {
            log(&store, Level::Error, "app_restore_failed", &e);
            std::process::exit(1);
        }
        return;
    }
    #[cfg(target_os = "linux")]
    {
        graphics::choose();
        if args.first().is_some_and(|a| a == "--black") {
            if let Some(monitor) = args.get(1).and_then(|s| s.parse().ok()) {
                black::run(monitor);
            }
            return;
        }
    }
    install_panic_hook(store.clone());
    if !claim_single_instance() {
        focus_existing_window();
        return;
    }
    let exes = KnownExes::for_this_install();
    let mut notes = Vec::new();
    match startup_restore(&RealSystem, &store, &exes) {
        Ok(None) => {}
        Ok(Some(r)) => notes.push(format!("Undid {} change(s) left by an earlier run or by nocturnal-agents-ctl.", r.actions.len())),
        Err(e) => {
            log(&store, Level::Error, "startup_restore_failed", &e);
            notes.push(format!("Could not undo changes left by an earlier run: {e}. Use \"Restore everything\"."));
        }
    }
    let mut marker = match new_marker() {
        Ok(m) => m,
        Err(e) => {
            log(&store, Level::Error, "run_marker_failed", &e);
            std::process::exit(1);
        }
    };
    ensure_watchdog(&store, &mut marker, &mut notes);
    if let Err(e) = write_run_marker(&store, &marker) {
        log(&store, Level::Error, "run_marker_write_failed", &e);
        std::process::exit(1); // no marker = the watchdog could not tell a crash from a clean exit
    }

    let woken = nocturnal_core::task::resume_all(&store);
    if woken > 0 {
        notes.push(format!("{woken} process(es) you had paused before a crash go on again."));
    }
    pin_own_gpu(&store, &marker, &mut notes);
    sync_startup(&store, config::load(&store).start_with_windows);
    // Log retention: at start, and daily in the worker.
    nocturnal_core::log::prune(&store, config::load(&store).log_retention_days, std::time::SystemTime::now(), false);
    if let Err(e) = nocturnal_core::power_events::start_lid_watcher() {
        log(&store, Level::Warn, "lid_watcher_failed", &e);
        notes.push(format!("Cannot follow the lid ({e}); the lid-closed CPU caps stay off."));
    }
    let (app_store, app_marker) = (store.clone(), marker.clone());
    let creator = move |cc: &eframe::CreationContext<'_>| -> Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>> {
        theme::follow(&cc.egui_ctx, &config::load(&app_store));
        style::apply(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        // The keep-awake journal carries the run id, so the watchdog restores it after a crash.
        let worker = Worker::start(app_store.clone(), app_marker.run_id.clone(), move || ctx.request_repaint());
        let settings = config::load(&app_store);
        let (tray_tx, tray_rx) = std::sync::mpsc::channel();
        let ctx2 = cc.egui_ctx.clone();
        let (tray_rx, tray_available) = match tray::start(tray_tx, std::sync::Arc::new(move || ctx2.request_repaint())) {
            Ok(()) => (Some(tray_rx), true),
            Err(e) => {
                log(&app_store, Level::Warn, "tray_failed", &e);
                notes.push(format!("No tray icon ({e}); closing the window exits the app."));
                #[cfg(windows)]
                let rx = None;
                #[cfg(target_os = "linux")]
                let rx = Some(tray_rx); // the second-instance socket still opens this window
                (rx, false)
            }
        };
        Ok(Box::new(App {
            store: app_store,
            exes,
            marker: app_marker,
            notes,
            status: None,
            looking: Later::default(),
            last_status: None,
            last_watchdog_check: Instant::now(),
            settings,
            worker,
            dark: None,
            tab: Tab::Home,
            settings_page: SettingsPage::General,
            clipboard: Default::default(),
            told_tray: false,
            resources: resources_ui::ResourcesView::default(),
            agents: agents_ui::AgentsView::default(),
            servers: servers_ui::ServersView::default(),
            standing: Vec::new(),
            asking_throttle: None,
            last_frame: None,
            glide: glide::Glide::default(),
            #[cfg(target_os = "linux")]
            nudge: (!on_wayland()).then(|| nudge::Nudge::new(&cc.egui_ctx)),
            in_tray: false,
            tray_rx,
            tray_available,
            exiting: false,
            unsaved: Vec::new(),
            lid_decided_by: None,
        }))
    };
    if let Err(e) = eframe::run_native(TITLE, native_options(), Box::new(creator)) {
        log(&store, Level::Error, "ui_failed", &e.to_string());
        #[cfg(target_os = "linux")]
        let helper = marker.watchdog_pid.map(|pid| (pid, marker.watchdog_created));
        // `App::on_exit` may not have run; shutdown is idempotent, so run it here too.
        let restored = shutdown(&RealSystem, &store, &mut marker);
        if let Err(e) = &restored {
            log(&store, Level::Danger, "shutdown_restore_failed", e);
        }
        #[cfg(target_os = "linux")]
        {
            if let (Ok(_), Some((pid, created))) = (&restored, helper) { nocturnal_core::tied::end_helper(pid, created); }
            graphics::try_next();
            // Started from a menu nobody sees the log.
            let why = format!("Is a Vulkan or OpenGL driver (Mesa) installed? {e}");
            eprintln!("Nocturnal Agents cannot open its window. {why}");
            tray::show("Nocturnal Agents cannot open its window", &why);
        }
        std::process::exit(1);
    }
}

/// Windows reads the per-app GPU preference when the graphics adapter is opened, so it must be
/// written before the window exists. Journaled with this run: undone on exit,
/// by the watchdog after a crash, and by the logon entry after a reboot.
fn pin_own_gpu(store: &Store, marker: &RunMarker, notes: &mut Vec<String>) {
    let Ok(me) = std::env::current_exe() else { return };
    let dir = me.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
    let req = gpu_request(&dir, marker.run_id.clone(), GROUP_GPU_APP, vec![me.to_string_lossy().to_string()]);
    if let Err(e) = apply(&RealSystem, store, &req) {
        log(store, Level::Warn, "gpu_pref_failed", &e);
        notes.push(format!("Could not set the power-saving GPU preference ({e}); the window still asks {} for the low-power GPU.", if cfg!(windows) { "DirectX" } else { "Vulkan" }));
    }
}

/// Any panic on any thread is logged, then the process aborts, so the watchdog restores. There
/// is never a half-alive app whose governor or restore path is dead.
fn install_panic_hook(store: Store) {
    std::panic::set_hook(Box::new(move |info| {
        log(&store, Level::Danger, "panic", &info.to_string());
        // What this run changed is undone by the next one's start, as after a crash.
        #[cfg(target_os = "linux")]
        graphics::try_next();
        std::process::abort();
    }));
}

/// Holds `Local\NocturnalAgents_SingleInstance` for the life of the process (the handle is never
/// closed; Windows releases it at exit, even after a crash). False = another instance has it.
#[cfg(windows)]
fn claim_single_instance() -> bool {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::HSTRING;
    match unsafe { CreateMutexW(None, false, &HSTRING::from(APP_MUTEX)) } {
        Ok(_) => (unsafe { GetLastError() }) != ERROR_ALREADY_EXISTS,
        Err(_) => false, // e.g. access denied: an instance of another integrity level holds it
    }
}

#[cfg(target_os = "linux")]
fn claim_single_instance() -> bool {
    nocturnal_core::sys::claim_app_lock()
}

/// Startup entry (separate from the restore entry).
const STARTUP_VALUE: &str = "NocturnalAgents";

/// Make the startup entry match the setting. The user's choice, not a temporary
/// change: it is not journaled and restore does not remove it.
fn sync_startup(store: &Store, want: bool) {
    use nocturnal_core::changes::RUN_KEY;
    use nocturnal_core::sys::System;
    let Ok(me) = std::env::current_exe() else { return };
    let cmd = format!("\"{}\"", me.display());
    let cur = RealSystem.reg_get(RUN_KEY, STARTUP_VALUE).ok().flatten();
    let r = match (want, cur) {
        (true, Some(c)) if c == cmd => Ok(()),
        (true, _) => RealSystem.reg_set(RUN_KEY, STARTUP_VALUE, &cmd),
        (false, Some(_)) => RealSystem.reg_delete(RUN_KEY, STARTUP_VALUE),
        (false, None) => Ok(()),
    };
    if let Err(e) = r {
        log(store, Level::Warn, "startup_entry_failed", &e);
    }
}

fn focus_existing_window() {
    // The running instance may be hidden in the tray: ask its tray window first.
    let _asked = tray::ask_running_instance_to_open();
    #[cfg(windows)]
    if !_asked {
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow};
        use windows::core::{HSTRING, PCWSTR};
        if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR::null(), &HSTRING::from(TITLE)) } {
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

fn new_marker() -> Res<RunMarker> {
    let pid = std::process::id();
    Ok(RunMarker { run_id: new_run_id(), pid, created: watchdog::process_created(pid)?, state: RunState::Active, watchdog_pid: None, watchdog_created: None })
}

/// Start the watchdog through `nocturnal-agents-ctl watchdog --detach` (the intermediate process,
/// so "End process tree" on the app cannot reach it) unless the recorded one is still alive.
/// Returns true if the marker changed.
fn ensure_watchdog(store: &Store, m: &mut RunMarker, notes: &mut Vec<String>) -> bool {
    if let Some(pid) = m.watchdog_pid
        && real_process_alive(pid, m.watchdog_created)
    {
        return false;
    }
    let had_one = m.watchdog_pid.is_some();
    m.watchdog_pid = None;
    m.watchdog_created = None;
    match start_watchdog(m) {
        Ok((pid, created)) => {
            if had_one {
                log(store, Level::Warn, "watchdog_restarted", &format!("new watchdog pid {pid}"));
            }
            m.watchdog_pid = Some(pid);
            m.watchdog_created = Some(created);
        }
        Err(e) => {
            log(store, Level::Error, "watchdog_start_failed", &e);
            notes.push(format!("The crash watchdog could not start ({e}). Retrying every 10 s."));
        }
    }
    true
}

fn start_watchdog(m: &RunMarker) -> Res<(u32, u64)> {
    let ctl = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name(format!("nocturnal-agents-ctl{}", nocturnal_core::util::EXE));
    let ctl = ctl.to_str().ok_or("unusual characters in the install path")?;
    let (pid, created) = (m.pid.to_string(), m.created.to_string());
    let args = ["--json", "watchdog", "--detach", "--parent", &pid, "--parent-created", &created, "--run-id", &m.run_id];
    let out = sensors::run_with_timeout(ctl, &args, Duration::from_secs(10))?;
    let v: serde_json::Value = serde_json::from_str(&out).map_err(|e| format!("watchdog launcher output: {e}"))?;
    let num = |k: &str| v.pointer(&format!("/data/{k}")).and_then(serde_json::Value::as_u64);
    match (num("pid").and_then(|p| u32::try_from(p).ok()), num("created")) {
        (Some(p), Some(c)) => Ok((p, c)),
        _ => Err("watchdog launcher gave no pid".into()),
    }
}

fn native_options() -> eframe::NativeOptions {
    use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew, wgpu};
    // One kind of graphics and the low-power adapter: looking for others could wake a sleeping second GPU.
    // Set in code, so WGPU_BACKEND / WGPU_POWER_PREF cannot override it.
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    #[cfg(windows)]
    let backends = wgpu::Backends::DX12;
    #[cfg(target_os = "linux")]
    let backends = if graphics::now() == graphics::Graphics::OpenGl { wgpu::Backends::GL } else { wgpu::Backends::VULKAN };
    setup.instance_descriptor.backends = backends;
    setup.power_preference = wgpu::PowerPreference::LowPower;
    // By default wgpu reserves a table for a million textures and buffers (60 MB of memory). This window
    // uses a handful.
    let device = setup.device_descriptor.clone();
    setup.device_descriptor = std::sync::Arc::new(move |a| {
        let mut d = device(a);
        d.required_limits.max_non_sampler_bindings = d.required_limits.max_non_sampler_bindings.min(4096);
        d
    });
    let viewport = egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_inner_size([1120.0, 760.0])
            .with_min_inner_size([980.0, 540.0])
            .with_icon(egui::IconData { rgba: include_bytes!("../assets/icon-64.rgba").to_vec(), width: 64, height: 64 });
    #[cfg(target_os = "linux")]
    let viewport = viewport.with_app_id("nocturnal-agents");
    #[cfg(windows)]
    let viewport = viewport.with_drag_and_drop(false); // nothing can be dropped here
    eframe::NativeOptions {
        viewport,
        #[cfg(target_os = "linux")]
        event_loop_builder: (!on_wayland()).then(|| -> eframe::EventLoopBuilderHook {
            use winit::platform::x11::EventLoopBuilderExtX11;
            Box::new(|b| { b.with_x11(); })
        }),
        // Frames are paced by the app's own timer, never by VSync (render frames).
        wgpu_options: WgpuConfiguration {
            wgpu_setup: WgpuSetup::CreateNew(setup),
            surface: eframe::SurfaceConfig { present_mode: wgpu::PresentMode::AutoNoVsync, desired_maximum_frame_latency: Some(1) },
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The window belongs to a Wayland desktop directly. Only without an X server (nearly every Wayland desktop has XWayland):
/// a Wayland window cannot be hidden in the tray and shown again.
#[cfg(target_os = "linux")]
fn on_wayland() -> bool {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    !set("DISPLAY") && set("WAYLAND_DISPLAY")
}
#[cfg(windows)]
fn on_wayland() -> bool {
    false
}

struct App {
    store: Store,
    exes: KnownExes,
    marker: RunMarker,
    notes: Vec<String>,
    status: Option<Result<(Snapshot, Vec<Problem>), String>>,
    /// The next status is being gathered.
    looking: Later<Look>,
    last_status: Option<Instant>,
    last_watchdog_check: Instant,
    settings: Settings,
    worker: Worker,
    /// The screen is off or dimmed: since when, and the wait for the first input after it.
    dark: Option<(Instant, Later<()>)>,
    tab: Tab,
    settings_page: SettingsPage,
    clipboard: desktop::Clipboard,
    /// The "still running" notice was shown in this run.
    told_tray: bool,
    resources: resources_ui::ResourcesView,
    agents: agents_ui::AgentsView,
    servers: servers_ui::ServersView,
    /// The running agents, for Home.
    standing: Vec<sky::Standing>,
    /// Keep-awake was just turned on: warn about the heat. The value: "Don't show this again" is ticked.
    asking_throttle: Option<bool>,
    last_frame: Option<Instant>,
    glide: glide::Glide,
    #[cfg(target_os = "linux")]
    nudge: Option<nudge::Nudge>,
    /// Closed to the clock. The window library goes on drawing such a window, so `ui` must not.
    in_tray: bool,
    tray_rx: Option<std::sync::mpsc::Receiver<tray::TrayCmd>>,
    tray_available: bool,
    /// Exit was chosen (tray or a close with minimize-to-tray off): really close.
    exiting: bool,
    /// Window titles that say their changes are not saved.
    unsaved: Vec<String>,
    /// The program that may put the PC to sleep when the lid closes, whatever this app asks for.
    lid_decided_by: Option<String>,
}

/// Window titles with unsaved changes, the status with its problems, and who else decides about the lid.
type Look = (Vec<String>, Option<Result<(Snapshot, Vec<Problem>), String>>, Option<String>);

fn look(store: &Store, exes: &KnownExes, titles: bool) -> Look {
    let me = std::process::id();
    let unsaved = if titles { explorer::windows(true) } else { Vec::new() }.into_iter().filter(|w| w.0 != me && explorer::looks_unsaved(&w.1)).map(|w| w.1).collect();
    let status = gather(&RealSystem, store, exes).map(|s| {
        let p = problems(&s);
        (s, p)
    });
    #[cfg(target_os = "linux")]
    let lid = if titles { nocturnal_core::linux_desktop::lid_decided_by() } else { None };
    #[cfg(windows)]
    let lid = None;
    (unsaved, Some(status), lid)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsPage {
    General,
    Thermal,
    Appearance,
}

/// The lid is shut or Windows turned the display off: nobody sees the window, so nothing is drawn.
/// The black window of "Keep apps drawing while the screen is off" is no part of it: it runs on its own.
fn screen_dark() -> bool {
    use nocturnal_core::power_events::{display_off, lid_closed};
    lid_closed() == Some(true) || display_off()
}

/// A power plan of this PC; `none` = the words for an empty setting.
fn plan_picker(ui: &mut egui::Ui, id: &str, plans: &[nocturnal_core::checks::PlanRef], now: &mut String, none: &str) {
    let name = plans.iter().find(|p| p.guid.to_string() == *now).map(|p| p.name.as_str());
    // Chosen, but not on this PC: the same as no choice.
    egui::ComboBox::from_id_salt(id).selected_text(name.unwrap_or(none)).show_ui(ui, |ui| {
        ui.selectable_value(now, String::new(), none);
        for p in plans {
            ui.selectable_value(now, p.guid.to_string(), &p.name);
        }
    });
}

fn thermal_settings(ui: &mut egui::Ui, s: &mut Settings) {
    use egui::DragValue;
    use style::{group, icon, row, row_more, switch};
    group(ui, icon::HEAT, "Thermal throttling");
    row_more(ui, "Limit the processor", "With the lid closed, and more as it gets hot.", "Undone when the lid opens or this app closes. It can help keep the laptop cooler; agents may work a little slower.", |ui| drop(switch(ui, &mut s.thermal_throttling, "Limit the processor")));
    // Off: its settings fold away; the temperature limit below works on its own.
    if s.thermal_throttling {
        row(ui, "With the lid closed", "", |ui| drop(ui.add(DragValue::new(&mut s.lid_cap).range(20..=100).prefix("at most ").suffix(" %"))));
        row(ui, "On battery", "100 % changes nothing.", |ui| drop(ui.add(DragValue::new(&mut s.unplugged_cap).range(20..=100).prefix("at most ").suffix(" %"))));
        row(ui, "Turn turbo boost off", "With the lid closed, and on battery when that has a limit. Can help reduce heat.", |ui| drop(switch(ui, &mut s.boost_off, "Turn turbo boost off")));
        egui::CollapsingHeader::new("When it gets hot with the lid closed").show(ui, |ui| {
            for i in 0..3usize {
                // Each step stays above the one before and below the next, or nothing could be saved.
                let low = i.checked_sub(1).map_or(40.0, |p| s.temp_levels[p] + 1.0);
                let high = s.temp_levels.get(i + 1).map_or(config::SAFE_LEVEL_C, |n| n - 1.0).min(config::SAFE_LEVEL_C).max(low).max(s.temp_levels[i]); // a higher one was confirmed with --unsafe
                row(ui, &format!("Step {}", i + 1), "", |ui| {
                    ui.add(DragValue::new(&mut s.level_caps[i]).range(20..=100).prefix("at most ").suffix(" %"));
                    ui.add(DragValue::new(&mut s.temp_levels[i]).range(low..=high).fixed_decimals(0).prefix("from ").suffix(" °C"));
                });
            }
        });
    }
    group(ui, icon::WARNING, "Temperature limit");
    let about = if s.heat_action == config::HeatAction::ShutDown { "Works whatever keep-awake and throttling are set to. Shut down closes apps without asking, so unsaved work may be lost." } else { "Works whatever keep-awake and throttling are set to." };
    row(ui, "When it stays too hot with the lid closed", about, |ui| {
        egui::ComboBox::from_id_salt("heat action").selected_text(s.heat_action.label()).show_ui(ui, |ui| {
            for a in config::HeatAction::ALL {
                ui.selectable_value(&mut s.heat_action, a, a.label());
            }
        });
    });
    ui.add_enabled_ui(s.heat_action != config::HeatAction::Off, |ui| {
        row(ui, "Limit", "Without a break: one cooler reading starts the count again.", |ui| {
            ui.add(DragValue::new(&mut s.heat_limit_s).range(config::HEAT_SECONDS_RANGE).prefix("for ").suffix(" seconds"));
            ui.add(DragValue::new(&mut s.heat_limit_c).range(config::HEAT_LIMIT_RANGE).fixed_decimals(0).prefix("at or above ").suffix(" °C"));
        });
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Home,
    Agents,
    Servers,
    Resources,
    Settings,
}

impl App {
    fn save_settings(&mut self, s: Settings) {
        match config::save(&self.store, &s) {
            Ok(()) => {
                self.settings = s;
                self.worker.send(Cmd::Wake);
            }
            Err(e) => {
                let n = format!("Could not save the setting: {e}");
                if self.notes.last() != Some(&n) {
                    self.notes.push(n); // dragging a value tries again in every frame
                }
            }
        }
    }

    /// The sky: is the PC kept awake, for whom, and the switch for it.
    fn sky_ui(&mut self, ui: &mut egui::Ui) {
        let shared = self.worker.shared.lock().map(|g| g.clone()).unwrap_or_default();
        let st = &shared.status;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 262.0), egui::Sense::hover());
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        sky::background(&painter, rect);
        if !self.settings.potato {
            sky::stars(&painter, rect);
        }
        let wide = rect.width().min(860.0) - 48.0;
        let left = rect.center().x - wide / 2.0;
        let lit = if st.active { 1.0 } else { 0.0 };
        let r = 60.0;
        sky::moon(&painter, egui::pos2(left + wide - r - 10.0, rect.top() + 30.0 + r), r, lit);

        let area = egui::Rect::from_min_max(egui::pos2(left, rect.top() + 26.0), egui::pos2(left + wide, rect.bottom() - 12.0));
        let mut s = self.settings.clone();
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            ui.scope(|ui| {
                ui.set_max_width(wide - 2.0 * r - 40.0);
                let lid = nocturnal_core::power_events::has_lid();
                let failed = st.interrupted.as_ref().or(st.error.as_ref()).filter(|_| s.keep_awake != KeepAwake::Off);
                let (head, sub) = match (st.active, s.keep_awake) {
                    // First, so it is never mistaken for "waiting": the lid is not safe to close now.
                    (false, _) if failed.is_some() => ("Couldn't keep the PC awake", if lid { "Closing the lid may put it to sleep. What happened is below." } else { "It may fall asleep. What happened is below." }.into()),
                    (true, _) => ("Keeping the PC awake", match st.reasons.first() {
                        Some(r) => r.clone(),
                        None => if lid { "Closing the lid does nothing until you turn this off." } else { "It does not fall asleep until you turn this off." }.into(),
                    }),
                    (false, KeepAwake::Auto) => ("Waiting for work", "The PC may sleep until an agent starts working.".into()),
                    (false, KeepAwake::AlwaysOn) => ("Turning on", "The PC will stay awake in a moment.".into()),
                    (false, KeepAwake::Off) => ("The PC may sleep", if lid { "Closing the lid does what your own power settings say." } else { "It falls asleep when your own power settings say so." }.into()),
                };
                ui.add(egui::Label::new(egui::RichText::new(head).font(style::display(38.0)).color(style::bright())).wrap());
                ui.add(egui::Label::new(egui::RichText::new(sub).size(15.5)).wrap());
                ui.add_space(14.0);
                ui.label(egui::RichText::new(if lid { "Keep awake with the lid closed" } else { "Keep awake" }).color(style::faint()));
                egui::Frame::new().fill(style::nav()).corner_radius(11).inner_margin(egui::Margin::same(3)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        style::tabs(ui, &mut s.keep_awake, &[KeepAwake::Off, KeepAwake::Auto, KeepAwake::AlwaysOn].map(|m| (m, m.label())));
                    });
                });
            });
        });
        // The agents stand on the horizon.
        let ground = egui::Rect::from_min_max(egui::pos2(left, rect.bottom() - 74.0), egui::pos2(left + wide, rect.bottom() - 8.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(ground), |ui| {
            let room = ((ground.width() / 120.0) as usize).max(1);
            // Working ones first: they are the news. Without room for all, the last place says how many more.
            let mut agents: Vec<&sky::Standing> = self.standing.iter().collect();
            agents.sort_by_key(|a| !a.look.busy);
            let shown = if agents.len() > room { room.saturating_sub(1) } else { agents.len() };
            let list: Vec<sky::Standing> = agents[..shown].iter().map(|a| (*a).clone()).collect();
            if agents.is_empty() {
                ui.add_space(34.0);
                ui.label(egui::RichText::new("No agent is running.").color(style::faint()));
            } else if let Some(key) = sky::lineup(ui, &list, agents.len() - shown) {
                if !key.is_empty() {
                    self.agents.select(key);
                }
                self.tab = Tab::Agents;
            }
        });
        if s.keep_awake != self.settings.keep_awake && self.settings.keep_awake == KeepAwake::Off && s.ask_throttling && nocturnal_core::power_events::has_lid() {
            self.asking_throttle = Some(false);
        }
        if s != self.settings {
            self.save_settings(s);
        }
    }

    /// Keep-awake was just turned on: a warning about the heat, laid out like a Windows dialog (the
    /// message beside a warning sign, "Don't show this again" and the buttons in a band below).
    fn throttle_question(&mut self, ctx: &egui::Context) {
        let Some(mut never) = self.asking_throttle else { return };
        let on = self.settings.thermal_throttling;
        let (head, body) = if on {
            ("Thermal throttling is on", "A closed lid may make it harder for the laptop to cool itself. The processor is limited then, and more as it gets warmer, which can help keep it cooler. Agents may work a little slower.")
        } else {
            ("Thermal throttling is off", "A closed lid may make it harder for the laptop to cool itself, especially while agents keep the processor busy. Thermal throttling limits the processor then, which can help keep it cooler.")
        };
        let mut answer = None;
        let frame = egui::Frame::popup(&ctx.global_style()).fill(style::card()).inner_margin(egui::Margin::ZERO).corner_radius(12);
        egui::Modal::new(egui::Id::unique("throttle warning")).frame(frame).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::Frame::new().inner_margin(egui::Margin { left: 20, right: 24, top: 20, bottom: 18 }).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.add(style::icon_label(style::icon::WARNING, 28.0, style::warn()));
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.label(egui::RichText::new(head).font(style::strong(16.5)).color(style::bright()));
                        ui.add(egui::Label::new(body).wrap());
                    });
                });
            });
            let band = egui::Frame::new().fill(style::nav()).corner_radius(egui::CornerRadius { nw: 0, ne: 0, sw: 12, se: 12 }).inner_margin(egui::Margin::symmetric(20, 12));
            band.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    // The empty box must be seen on the band.
                    ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::new(1.5, style::faint());
                    ui.visuals_mut().widgets.inactive.bg_fill = style::fields();
                    ui.checkbox(&mut never, "Don't show this again");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Right to left: the second button first, so the main one stands on its left.
                        let (main, other) = if on { ("OK", "Turn it off") } else { ("Turn it on", "Keep it off") };
                        if ui.add(egui::Button::new(other).min_size(egui::vec2(96.0, 30.0))).clicked() {
                            answer = Some(!on);
                        }
                        if ui.add(style::primary(main).min_size(egui::vec2(96.0, 30.0))).clicked() {
                            answer = Some(true);
                        }
                    });
                });
            });
        });
        self.asking_throttle = Some(never);
        if let Some(on) = answer {
            self.asking_throttle = None;
            self.save_settings(Settings { thermal_throttling: on, ask_throttling: !never, ..self.settings.clone() });
        }
    }

    fn home_ui(&mut self, ui: &mut egui::Ui) {
        self.sky_ui(ui);
        style::column(ui, 812.0, |ui| {
            ui.add_space(22.0);
            let shared = self.worker.shared.lock().map(|g| g.clone()).unwrap_or_default();
            let (st, th) = (&shared.status, &shared.thermal);
            let heat = self.worker.heat_note.lock().ok().and_then(|n| n.clone());
            for (text, color) in [(&st.interrupted, warn()), (&st.error, alert()), (&shared.note, style::ink()), (&th.paused, warn()), (&th.error, warn()), (&th.gpu_note, warn()), (&heat, alert())] {
                if let Some(t) = text {
                    ui.colored_label(color, t);
                }
            }
            if let Some(who) = self.lid_decided_by.as_ref().filter(|_| self.settings.keep_awake != KeepAwake::Off) {
                ui.colored_label(warn(), format!("What closing the lid does is up to {who} here, and this app cannot change it. Choose \"do nothing\" in its power settings, or the PC may sleep."));
            }
            if (st.interrupted.is_some() || th.paused.is_some()) && ui.button("Apply again").clicked() {
                self.worker.send(Cmd::Reapply);
            }
            let reading = |ui: &mut egui::Ui, text: String, color| drop(ui.label(egui::RichText::new(text).font(style::display(20.0)).color(color)));
            let d = &th.decision;
            let mut why = d.why.clone();
            if let Some(f) = why.get(..1) {
                why = f.to_uppercase() + &why[1..];
            }
            use style::{icon, icon_row};
            icon_row(ui, icon::HEAT, "Processor temperature", &why, |ui| reading(ui, th.temp_c.map_or_else(|| "Unknown".into(), |t| format!("{t:.0} °C")), style::ink()));
            let power = if th.on_battery { "On battery" } else { "Plugged in" };
            icon_row(ui, icon::BATTERY, "Battery", power, |ui| reading(ui, th.battery_pct.map_or_else(|| "None".into(), |p| format!("{p} %")), style::ink()));
            match &self.status {
                Some(Ok((s, probs))) => {
                    for p in probs {
                        icon_row(ui, icon::WARNING, "Needs attention", &p.explanation, |ui| reading(ui, "!".into(), warn()));
                    }
                    let on = s.watchdog_alive == Some(true);
                    icon_row(ui, icon::SHIELD, "Crash protection", "If this app crashes, a helper puts your settings back.", |ui| reading(ui, if on { "On" } else { "Off" }.into(), if on { style::ink() } else { warn() }));
                }
                Some(Err(e)) => drop(ui.colored_label(alert(), format!("The status cannot be read: {e}"))),
                None => {}
            }
            if !self.unsaved.is_empty() {
                // Never counted as activity: only said, so the user can save before the PC sleeps.
                let n = self.unsaved.len();
                let list = self.unsaved.iter().take(3).map(|t| if t.chars().count() > 48 { t.chars().take(47).chain(['…']).collect() } else { t.clone() }).collect::<Vec<_>>().join(", ");
                let more = if n > 3 { format!(" and {} more", n - 3) } else { String::new() };
                icon_row(ui, icon::WARNING, "May have unsaved work", &format!("{list}{more}. Save before the PC sleeps: these do not keep it awake."), |ui| reading(ui, n.to_string(), warn()));
            }
            let dark = self.dark.as_ref().map(|(since, _)| format!("Screen dark for {} s.", since.elapsed().as_secs()));
            icon_row(ui, icon::SCREEN, "Screen", dark.as_deref().unwrap_or("Any key or mouse movement turns it back on."), |ui| {
                // Right to left: "Turn off" stands at the edge, "Lock" before it.
                if ui.button("Turn off").clicked() {
                    self.screen_off(ui.ctx(), self.settings.screen_off_dim);
                }
                let tip = if cfg!(windows) { if self.settings.lock_screen_off { "Locks the PC, as Win+L does, and turns the screen off" } else { "Locks the PC, as Win+L does" } } else if self.settings.lock_screen_off { "Locks the PC and turns the screen off" } else { "Locks the PC" };
                if ui.button("Lock").on_hover_text(tip).clicked() {
                    self.lock(ui.ctx());
                }
            });
            icon_row(ui, icon::UNDO, "Undo everything", "Puts back every setting this app changed and turns keep-awake off. Exiting the app does the same.", |ui| {
                if ui.button("Restore everything").clicked() {
                    self.restore_all();
                }
            });
            ui.add_space(24.0);
        });
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        style::title(ui, style::icon::SETTINGS, "Settings");
        let mut s = self.settings.clone();
        ui.horizontal(|ui| {
            style::tabs(ui, &mut self.settings_page, &[(SettingsPage::General, "General"), (SettingsPage::Thermal, "Thermal throttling"), (SettingsPage::Appearance, "Appearance")]);
        });
        match self.settings_page {
            SettingsPage::General => self.general_ui(ui, &mut s),
            SettingsPage::Thermal => thermal_settings(ui, &mut s),
            SettingsPage::Appearance => theme::settings_ui(ui, &mut s),
        }
        ui.add_space(24.0);
        if s != self.settings {
            let startup = s.start_with_windows != self.settings.start_with_windows;
            // Invalid combinations (e.g. steps not rising) are refused with a reason.
            self.save_settings(s);
            if startup {
                sync_startup(&self.store, self.settings.start_with_windows);
            }
        }
    }

    fn general_ui(&mut self, ui: &mut egui::Ui, s: &mut Settings) {
        use egui::DragValue;
        use style::{group, icon, row, row_more, switch};
        group(ui, icon::APP, "App");
        row_more(ui, "Keep running when I close the window", if cfg!(windows) { "The app stays next to the clock." } else { "The app stays in the system tray." }, "Right-click its icon there and choose Exit to quit.", |ui| {
            ui.add_enabled_ui(self.tray_rx.is_some(), |ui| switch(ui, &mut s.minimize_to_tray, "Keep running when I close the window"));
        });
        row_more(ui, "Potato mode", "Uses as little of this PC as it can. Every feature stays.", "At most 48 pictures a second and no stars. Agents, servers, resources and the status are looked at a third as often. The processor limits keep their pace, and the temperature limit looks every 4 s instead of 2 s (never slower than half its time): they protect the laptop.", |ui| drop(switch(ui, &mut s.potato, "Potato mode")));
        let startup = format!("Start when I sign in to {}", style::OS);
        row(ui, &startup, "", |ui| drop(switch(ui, &mut s.start_with_windows, &startup)));

        group(ui, icon::HOME, "Keep awake");
        row(ui, "Count waiting agents", "In Auto, also stay awake for agents that sit at their prompt.", |ui| drop(switch(ui, &mut s.count_idle_agents, "Count waiting agents")));
        row(ui, "Stay awake after the last activity", "", |ui| drop(ui.add(DragValue::new(&mut s.grace_s).range(0..=GRACE_MAX_S).suffix(" s"))));

        let colab = self.worker.shared.lock().ok().and_then(|g| g.colab.clone()).map(|n| format!(" Last result: {n}")).unwrap_or_default();
        row_more(ui, "Check servers online", &format!("In Auto, checks which server sessions still exist.{colab}"), "Remote sessions (SSH, Remote Desktop and others) are seen on this PC anyway. Colab sessions are asked through Colab's own tool, which removes ended ones from its list; without this, only Colab jobs started from this PC are seen. This app itself opens no connection.", |ui| {
            switch(ui, &mut s.colab_live_check, "Check servers online");
            ui.add_enabled(s.colab_live_check, DragValue::new(&mut s.colab_check_s).range(COLAB_CHECK_RANGE).prefix("every ").suffix(" s"));
        });
        row_more(ui, "Count idle servers", "In Auto, connected sessions keep the PC awake even when nothing happens.", "Any server session without traffic: SSH, Remote Desktop, other remote screens and connected Colab sessions where nothing runs (Colab needs the online check).", |ui| drop(switch(ui, &mut s.count_idle_servers, "Count idle servers")));

        group(ui, icon::SCREEN, "Screen and graphics");
        if screen::only_darkens() {
            // A display that is really off lets such a PC pause apps and drop their connections.
            row_more(ui, "Keep apps drawing while the screen is off", if cfg!(windows) { "Always so on this PC: it uses Modern Standby." } else { "Always so on this desktop: it has no switch for the monitors that a key press would undo." }, if cfg!(windows) { "There a screen that is really off can let Windows pause apps and drop their connections. The screen goes to brightness 0 behind a black window instead." } else { "The black window covers the screen while apps keep running." }, |ui| drop(ui.label(egui::RichText::new("Always on").color(style::faint()))));
        } else {
            row_more(ui, "Keep apps drawing while the screen is off", "For apps that render or keep a connection, such as Blender or a remote session.", if cfg!(windows) { "The screen goes to brightness 0 behind a black window instead of turning off. This app itself draws nothing then. No effect with the lid closed." } else { "A black window covers each monitor while apps keep running. No effect with the lid closed or when the PC is locked: the screen then really turns off." }, |ui| drop(switch(ui, &mut s.screen_off_dim, "Keep apps drawing while the screen is off")));
        }
        row(ui, "Turn the screen off when locking", "For the Lock button on Home and in the tray menu.", |ui| drop(switch(ui, &mut s.lock_screen_off, "Turn the screen off when locking")));
        static HEARD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let heard = if *HEARD.get_or_init(nocturnal_core::sound::recordings_hear_it) { "Agents and programs that record this PC's sound still hear it at full strength." } else { "With this sound device, agents and programs that record the PC's sound may hear it quieter too, or not at all when muted." };
        row_more(ui, "Sound with the screen off or the lid shut", "Your volume comes back afterwards.", heard, |ui| {
            egui::ComboBox::from_id_salt("dark sound").selected_text(s.dark_sound.label()).show_ui(ui, |ui| {
                for d in config::DarkSound::ALL {
                    ui.selectable_value(&mut s.dark_sound, d, d.label());
                }
            });
            if s.dark_sound == config::DarkSound::Volume {
                ui.add(egui::Slider::new(&mut s.dark_volume, 0..=100).suffix(" %"));
            }
        });
        if let Some(Ok((snap, _))) = &self.status {
            group(ui, icon::RESOURCES, "Technical details");
            let usual = snap.plans.iter().find(|p| p.guid.to_string() == s.power_plan).map(|p| p.name.clone());
            let now = match &snap.active_plan {
                p if p.name == nocturnal_core::changes::PLAN_NAME => if cfg!(windows) { "Windows uses a temporary copy now, with this app's keep-awake, throttling or screen settings in it.".to_string() } else { "The app is using temporary power settings.".to_string() },
                p if usual.as_ref().is_some_and(|u| *u != p.name) => format!("{} uses {} now: it was chosen in another program.", style::OS, p.name),
                _ => format!("The plan {} uses normally. It stays when this app closes.", style::OS),
            };
            row(ui, "Power plan", &now, |ui| plan_picker(ui, "plan", &snap.plans, &mut s.power_plan, "Do not choose"));
            row(ui, "With the screen off or the lid shut", "Your usual plan comes back afterwards.", |ui| plan_picker(ui, "dark plan", &snap.plans, &mut s.dark_plan, "The same plan"));
            row(ui, "Changes journal", "", |ui| drop(ui.weak(snap.journal.to_string())));
        }
    }

    fn nav_ui(&mut self, ui: &mut egui::Ui) {
        use style::{icon, nav_item};
        ui.spacing_mut().item_spacing.y = 2.0;
        let item = |ui: &mut egui::Ui, tab: &mut Tab, to: Tab, icon: &str, name: &str, note: Option<(&str, egui::Color32)>| {
            let r = nav_item(ui, icon, style::faint(), name, note, *tab == to);
            if r.clicked() {
                *tab = to;
            }
            r
        };
        ui.add_space(4.0);
        let problem = matches!(&self.status, Some(Ok((_, p))) if !p.is_empty()) || matches!(&self.status, Some(Err(_)));
        item(ui, &mut self.tab, Tab::Home, icon::HOME, "Home", problem.then_some(("Look here", warn())));
        // How many work now. Elsewhere than on their own pages they are looked at less often (it costs).
        let every = |own: bool| self.settings.pace(Duration::from_secs(if own { 10 } else { 30 }));
        // Agents only where they are looked at anyway (Home, Agents): elsewhere the last count stays.
        let agents = self.agents.working(ui.ctx(), &self.store, matches!(self.tab, Tab::Home | Tab::Agents).then(|| every(true)));
        let confirmed = self.worker.shared.lock().is_ok_and(|g| g.colab_confirmed) && self.settings.colab_live_check;
        let servers = self.servers.running(ui.ctx(), every(self.tab == Tab::Servers), confirmed, self.settings.count_idle_servers);
        let named = |name: &str, n: usize| if n == 0 { name.to_string() } else { format!("{name} ({n})") };
        item(ui, &mut self.tab, Tab::Agents, icon::AGENTS, &named("Agents", agents), None).on_hover_text(format!("{agents} working now"));
        item(ui, &mut self.tab, Tab::Servers, icon::SERVERS, &named("Servers", servers), None).on_hover_text(format!("{servers} active now: Colab jobs, SSH and Remote Desktop sessions"));
        item(ui, &mut self.tab, Tab::Resources, icon::RESOURCES, "Resources", None);
        item(ui, &mut self.tab, Tab::Settings, icon::SETTINGS, "Settings", None);
    }

    /// Tray commands, and hiding to the tray instead of closing. Minimizing (also
    /// Win+D) is left alone: a window that vanishes from the taskbar looks like a crash.
    fn handle_window(&mut self, ctx: &egui::Context) {
        let cmds: Vec<tray::TrayCmd> = self.tray_rx.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        for c in cmds {
            match c {
                tray::TrayCmd::ScreenOff => self.screen_off(ctx, self.settings.screen_off_dim),
                tray::TrayCmd::Lock => self.lock(ctx),
                tray::TrayCmd::ToggleLockScreenOff => self.save_settings(Settings { lock_screen_off: !self.settings.lock_screen_off, ..self.settings.clone() }),
                tray::TrayCmd::RestoreAll => self.restore_all(),
                tray::TrayCmd::Open => {
                    self.in_tray = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                tray::TrayCmd::Exit => {
                    self.exiting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        let to_tray = self.tray_available && self.settings.minimize_to_tray && !self.exiting;
        if to_tray && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(if on_wayland() { egui::ViewportCommand::Minimized(true) } else { egui::ViewportCommand::Visible(false) });
            self.in_tray = true;
            if !std::mem::replace(&mut self.told_tray, true) {
                tray::notify("Nocturnal Agents is still running", if cfg!(windows) { "Click its icon next to the clock to open it. Right-click it and choose Exit to quit." } else { "Click its icon in the system tray to open it. Right-click it and choose Exit to quit." });
            }
        }
    }

    fn restore_all(&mut self) {
        // As the worker will write it: until then nothing here may save the old values again.
        self.settings.keep_awake = KeepAwake::Off;
        self.last_status = Some(Instant::now());
        self.worker.send(Cmd::RestoreAll);
    }

    fn lock(&mut self, ctx: &egui::Context) {
        match screen::lock() {
            // On Linux the lock screen gets every key and click, so a black window would never end: really off instead.
            Ok(()) if self.settings.lock_screen_off => self.screen_off(ctx, cfg!(windows) && self.settings.screen_off_dim),
            Ok(()) => {}
            Err(e) => self.notes.push(format!("Could not lock the PC: {e}")),
        }
    }

    fn screen_off(&mut self, ctx: &egui::Context, dim: bool) {
        // Its own thread waits: a look in every second here would also draw a frame nobody sees.
        let mut input = Later::default();
        input.start(ctx, screen::wait_for_input);
        self.dark = Some((Instant::now() + screen::DELAY, input));
        if dim || screen::only_darkens() {
            self.worker.send_later(Cmd::Dim, screen::DELAY);
        } else {
            let store = self.store.clone();
            // After the click is released, or the mouse-up wakes the screen at once.
            std::thread::spawn(move || {
                std::thread::sleep(screen::DELAY);
                if let Err(e) = screen::monitor_off() {
                    log(&store, Level::Warn, "screen_off_failed", &e);
                }
            });
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_window(ctx);
        tray::show_lock_screen_off(self.settings.lock_screen_off);
        if self.last_watchdog_check.elapsed() >= WATCHDOG_CHECK_EVERY {
            self.last_watchdog_check = Instant::now();
            let mut notes = Vec::new();
            if ensure_watchdog(&self.store, &mut self.marker, &mut notes)
                && let Err(e) = write_run_marker(&self.store, &self.marker)
            {
                log(&self.store, Level::Error, "run_marker_write_failed", &e);
            }
            if self.notes.len() < 20 {
                self.notes.extend(notes);
            }
        }
        // Darkened by this app: the black window covers it, so nothing here is seen either. The worker wakes
        // the window when the dark ends.
        let unseen = self.in_tray || ctx.input(|i| i.viewport().minimized == Some(true)) || screen_dark() || self.dark.is_some();
        // The heat watch looks less often while nobody looks at the app (hidden or another window in front).
        let focused = ctx.input(|i| i.viewport().focused) != Some(false);
        self.worker.seen.store(!unseen && focused, std::sync::atomic::Ordering::Relaxed);
        // Nobody sees the status while the window is hidden: look less often.
        let status_every = if unseen { HIDDEN_EVERY } else { self.settings.pace(STATUS_EVERY) };
        if let Some(seen) = self.looking.take() {
            (self.unsaved, self.status, self.lid_decided_by) = seen;
        }
        if self.last_status.is_none_or(|t| t.elapsed() >= status_every) {
            self.last_status = Some(Instant::now());
            let startup = self.settings.start_with_windows;
            self.settings = config::load(&self.store); // picks up `nocturnal-agents-ctl power keep-awake`
            if self.settings.start_with_windows != startup {
                sync_startup(&self.store, !startup); // changed by nocturnal-agents-ctl
            }
            // Only Home shows them, and only while it can be seen.
            let titles = !unseen && self.tab == Tab::Home;
            let (store, exes) = (self.store.clone(), self.exes.clone());
            let shown = (self.unsaved.clone(), self.status.clone(), self.lid_decided_by.clone());
            self.looking.start_quiet(ctx, shown, move || look(&store, &exes, titles));
        }
        self.dark.take_if(|(_, input)| input.take().is_some() || !input.busy());
        ctx.request_repaint_after(status_every); // keeps logic() ticking while idle or hidden
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        #[cfg(target_os = "linux")]
        graphics::drawn();
        // Hidden or minimized: the window library still asks for frames, but nobody sees them.
        let minimized = ui.input(|i| i.viewport().minimized == Some(true));
        if self.dark.is_some() {
            // Black at once, not an empty grey page, until the monitor or the black window takes over.
            ui.painter().rect_filled(ui.max_rect(), 0.0, egui::Color32::BLACK);
            return;
        }
        if self.in_tray || minimized || screen_dark() {
            return;
        }
        let least = match (self.settings.potato, self.glide.active()) {
            (true, _) => POTATO_FRAME,
            (false, true) => SCROLL_FRAME,
            (false, false) => MIN_FRAME,
        };
        if self.glide.active() {
            ui.ctx().request_repaint();
        }
        if let Some(early) = self.last_frame.and_then(|t| least.checked_sub(t.elapsed())) {
            std::thread::sleep(early);
        }
        self.last_frame = Some(Instant::now());
        if ui.input(|i| !i.events.is_empty()) {
            // What a click or key changes can lie above the place that changed it: draw once more.
            if ui.input(|i| i.events.iter().any(|e| !matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerGone))) {
                ui.ctx().request_repaint();
            }
        }
        theme::follow(ui.ctx(), &self.settings);
        self.clipboard.pull(ui.ctx());
        if self.tab == Tab::Home {
            self.standing = self.agents.lineup(ui.ctx(), &self.store, &self.settings);
        }
        egui::Panel::left("nav")
            .exact_size(180.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(style::nav()).inner_margin(egui::Margin::same(10)))
            .show(ui, |ui| self.nav_ui(ui));
        // A small margin to the window's edges, so nothing (the scroll bar included) touches them.
        egui::CentralPanel::default().frame(egui::Frame::new().fill(style::page()).inner_margin(egui::Margin { left: 10, right: 6, top: 10, bottom: 10 })).show(ui, |ui| {
            if !self.notes.is_empty() {
                egui::Frame::new().fill(style::card()).inner_margin(egui::Margin::symmetric(20, 10)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_top(|ui| {
                        if ui.button("Dismiss").clicked() {
                            self.notes.clear();
                        }
                        ui.vertical(|ui| {
                            for n in &self.notes {
                                ui.colored_label(warn(), n);
                            }
                        });
                    });
                });
            }
            if self.tab != Tab::Settings || self.settings_page != SettingsPage::Appearance {
                let mut s = self.settings.clone();
                theme::finish_name(ui.ctx(), &mut s);
                if s != self.settings {
                    self.save_settings(s);
                }
            }
            let scroll = |id: &str| egui::ScrollArea::vertical().id_salt(id).auto_shrink(false);
            match self.tab {
                Tab::Home => drop(scroll("home").show(ui, |ui| self.home_ui(ui))),
                Tab::Settings => {
                    // A bar that floats over the edge takes no room: the tabs do not shift when it comes and goes.
                    ui.spacing_mut().scroll = egui::style::ScrollStyle::floating();
                    scroll("settings").show(ui, |ui| style::column(ui, 760.0, |ui| self.settings_ui(ui)));
                }
                Tab::Agents => self.agents.ui(ui, &self.store, &self.settings),
                Tab::Servers => {
                    let confirmed = self.worker.shared.lock().is_ok_and(|g| g.colab_confirmed);
                    self.servers.ui(ui, self.settings.pace(Duration::from_secs(5)), confirmed && self.settings.colab_live_check, self.settings.count_idle_servers);
                }
                Tab::Resources => {
                    let every = self.settings.pace(Duration::from_secs(u64::from(self.settings.resource_refresh_s.max(1))));
                    let mut show_pid = self.settings.show_pid;
                    let show = egui::Frame::new().inner_margin(egui::Margin::symmetric(24, 0)).show(ui, |ui| self.resources.ui(ui, &self.store, every, &mut show_pid)).inner;
                    if show_pid != self.settings.show_pid {
                        self.save_settings(Settings { show_pid, ..self.settings.clone() });
                    }
                    if let Some(pid) = show {
                        self.agents.select_process(pid);
                        self.tab = Tab::Agents;
                    }
                }
            }
        });
        self.throttle_question(ui.ctx());
        style::hover_light(ui.ctx());
        self.glide.paint(ui.ctx());
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.glide.input(raw);
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        self.clipboard.push(&output.platform_output);
        #[cfg(target_os = "linux")]
        if let (Some(n), Some(v)) = (&self.nudge, output.viewport_output.get(&egui::ViewportId::ROOT))
            && self.last_frame.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) // not while nothing is drawn
        {
            n.drawn(v.repaint_delay);
        }
    }

    fn on_exit(&mut self) {
        tray::remove();
        nocturnal_core::task::resume_all(&self.store); // nothing stays frozen
        self.worker.stop(); // nothing may re-apply after the final restore
        if let Err(e) = shutdown(&RealSystem, &self.store, &mut self.marker) {
            // The marker stays "active", so the watchdog retries the restore after we exit.
            log(&self.store, Level::Danger, "shutdown_restore_failed", &e);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    /// No networking crate in the build this machine actually compiles. Checks the
    /// resolved host dependency tree, not Cargo.lock (which also lists web-only crates such as
    /// tokio under wasm-bindgen-futures, never built here).
    const DENY: &[&str] = &[
        "reqwest", "hyper", "h2", "ureq", "curl", "isahc", "socket2", "mio", "tokio", "async-std", "rustls", "native-tls",
        "tungstenite", "quinn",
    ];

    pub fn crates_in_build() -> Vec<String> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let out = std::process::Command::new(env!("CARGO"))
            .args(["tree", "--workspace", "-e", "normal,build", "--prefix", "none", "--offline", "--target", if cfg!(windows) { "x86_64-pc-windows-msvc" } else { "x86_64-unknown-linux-gnu" }])
            .current_dir(root)
            .output()
            .expect("run cargo tree");
        assert!(out.status.success(), "cargo tree failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.split_whitespace().next()).map(String::from).collect()
    }

    #[test]
    fn the_window_icon_is_64_by_64_rgba() {
        assert_eq!(include_bytes!("../assets/icon-64.rgba").len(), 64 * 64 * 4, "64 x 64 pixels, red, green, blue, alpha");
        assert_eq!(include_bytes!("../assets/colab-96.rgba").len(), 96 * 96 * 4, "96 x 96 pixels, red, green, blue, alpha");
    }

    /// No picture is larger than 128 x 128 (those shown small: 96 x 96).
    #[test]
    fn no_picture_is_larger_than_it_is_shown() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let (name, len) = (e.file_name().to_string_lossy().to_string(), e.metadata().unwrap().len() as usize);
            match name.rsplit('.').next() {
                Some("rgba") => assert!(len <= 96 * 96 * 4, "{name}"),
                Some("a8") => assert!(len <= 96 * 96, "{name}"),
                Some("ico") => {
                    let b = std::fs::read(e.path()).unwrap();
                    let count = usize::from(u16::from_le_bytes([b[4], b[5]]));
                    for i in 0..count {
                        // 0 in the directory means "256 or more": a PNG entry then says its real width.
                        let at = u32::from_le_bytes(b[6 + 16 * i + 12..6 + 16 * i + 16].try_into().unwrap()) as usize;
                        let png = b[at..].starts_with(b"\x89PNG");
                        let wide = if png { u32::from_be_bytes(b[at + 16..at + 20].try_into().unwrap()) } else { u32::from(b[6 + 16 * i]).max(1) };
                        assert!(wide <= 128, "{name}: an entry {wide} wide");
                    }
                }
                _ => {}
            }
        }
    }

    #[test]
    fn no_networking_crates_in_the_build() {
        let names = crates_in_build();
        assert!(names.iter().any(|n| n == "eframe"), "the tree must include the UI crates, or this test checks nothing");
        let bad: Vec<_> = names.iter().filter(|n| DENY.contains(&n.as_str())).collect();
        assert!(bad.is_empty(), "networking crates in the build: {bad:?}");
    }
}
