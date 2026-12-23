//! Keep-awake worker thread: runs the controller every few seconds, owns the idle-sleep power
//! request, and never blocks the window (a change may wait up to 30 s for the change lock).

use nocturnal_core::activity::{CpuSample, Inputs, antigravity_activity, drop_own_colab_check, reasons};
use nocturnal_core::agents::{Context, agent_tree, drop_trees};
use nocturnal_core::changes::{GROUP_DIM, apply, dim_request, restore, revert_group};
use nocturnal_core::config::{self, KeepAwake};
use nocturnal_core::keepawake::{AwakeRequest, Controller, INTERRUPTED_PLAN, Plans, Status, plan_switched_away};
use nocturnal_core::log::{Level, log};
use nocturnal_core::store::Store;
use nocturnal_core::sys::RealSystem;
use nocturnal_core::colab::{self, LiveCheck};
use nocturnal_core::{power_events, procs, screen};
use std::sync::atomic::{AtomicBool, Ordering};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use crate::thermal::{Thermal, ThermalStatus};

/// Normal pace; 2 s while the governor can act (lid closed or unplugged).
const TICK: Duration = Duration::from_secs(10);
const FAST_TICK: Duration = Duration::from_secs(2);
/// Agent activity is scanned at most this often (it costs CPU, i.e. heat).
const ACTIVITY_EVERY: Duration = Duration::from_secs(10);

pub enum Cmd {
    /// Settings changed: tick now.
    Wake,
    Reapply,
    RestoreAll,
    /// Dim screen-off: brightness 0 in the plan copy + a black window until any input.
    Dim,
    /// Sent by the black window when input arrives.
    Undim,
    Stop,
}

#[derive(Default, Clone)]
pub struct Shared {
    pub status: Status,
    /// Result of the last "Restore everything", or a power-request problem.
    pub note: Option<String>,
    pub thermal: ThermalStatus,
    /// What the Colab live check found (only while it is on and in use).
    pub colab: Option<String>,
    /// The Colab live check confirmed the listed sessions lately.
    pub colab_confirmed: bool,
}

pub struct Worker {
    tx: Sender<Cmd>,
    handle: Option<JoinHandle<()>>,
    pub shared: Arc<Mutex<Shared>>,
    /// The heat limit's own thread (`thermal::heat_watch`): dropping the sender ends it.
    heat: Option<(Sender<()>, JoinHandle<()>)>,
    /// Someone looks at the app (the heat watch looks less often when not).
    pub seen: Arc<AtomicBool>,
    /// Windows refused the heat limit's action.
    pub heat_note: Arc<Mutex<Option<String>>>,
}

impl Worker {
    pub fn start(store: Store, run_id: String, repaint: impl Fn() + Send + 'static) -> Worker {
        let (tx, rx) = channel();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let sh = shared.clone();
        let tx2 = tx.clone();
        let (seen, heat_note) = (Arc::new(AtomicBool::new(true)), Arc::new(Mutex::new(None)));
        let (heat_tx, heat_rx) = channel();
        let (st, sn, hn) = (store.clone(), seen.clone(), heat_note.clone());
        let heat = std::thread::spawn(move || crate::thermal::heat_watch(st, sn, hn, heat_rx));
        let handle = std::thread::spawn(move || run(store, run_id, rx, tx2, sh, repaint));
        Worker { tx, handle: Some(handle), shared, heat: Some((heat_tx, heat)), seen, heat_note }
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    pub fn send_later(&self, c: Cmd, after: Duration) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(after);
            let _ = tx.send(c);
        });
    }

    /// Stop and wait, so nothing is re-applied after the app's final restore. Idempotent.
    pub fn stop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        if let Some((stop, h)) = self.heat.take() {
            drop(stop);
            let _ = h.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(store: Store, run_id: String, rx: Receiver<Cmd>, tx: Sender<Cmd>, shared: Arc<Mutex<Shared>>, repaint: impl Fn()) {
    let exe_dir = std::env::current_exe().ok().and_then(|me| me.parent().map(Path::to_path_buf)).unwrap_or_default();
    let home = nocturnal_core::util::home();
    let mut c = Controller::new(run_id.clone(), exe_dir.clone());
    let mut plans = Plans::new(run_id.clone(), exe_dir.clone());
    let mut sound = nocturnal_core::sound::Sound::default();
    // The black window of the dim mode: its stop flag and thread.
    let mut dim: Option<(Arc<AtomicBool>, JoinHandle<()>)> = None;
    let mut request: Option<AwakeRequest> = None;
    let mut sample = CpuSample::default();
    let mut note = None;
    let mut thermal = Thermal::default();
    let mut why: Vec<String> = Vec::new();
    let mut last_scan: Option<Instant> = None;
    let mut live = LiveCheck::default();
    let mut colab_note = None;
    let mut colab_confirmed = false;
    let mut last_prune = Instant::now();
    loop {
        let now = Instant::now();
        let s = config::load(&store);
        // Screen off, covered by the dim mode, or lid shut.
        let dark = power_events::lid_closed() == Some(true) || power_events::display_off() || dim.is_some();
        sound.tick(&store, &s, dark);
        // Another program switched away from our plan copy: undo all, pause, never fight.
        match plan_switched_away(&RealSystem, &store, &run_id) {
            Ok(true) => {
                plans.leave(&s, dark);
                c.interrupt(INTERRUPTED_PLAN);
                thermal.pause("Paused: another program changed the power plan. Press Apply again to resume.");
            }
            Ok(false) => {}
            Err(e) => log(&store, Level::Error, "plan_check_failed", &e),
        }
        // Before keep-awake and the heat control: they write into the copy of the right plan.
        let plan_problem = plans.tick(&RealSystem, &store, &s, dark, now);
        // Scanning processes costs CPU (and heat): only in Auto mode, at most every 10 s.
        if s.keep_awake != KeepAwake::Auto {
            why.clear();
            colab_note = None;
            colab_confirmed = false;
            live.forget();
        } else if last_scan.is_none_or(|t| now.saturating_duration_since(t) >= s.pace(ACTIVITY_EVERY)) {
            let paused: Vec<u32> = nocturnal_core::task::paused(&store).iter().map(|p| p.0).collect(); // paused by the user: it does nothing
            (why, colab_note, colab_confirmed) = activity(&mut sample, &mut live, &home, &s, &paused, now);
            last_scan = Some(now);
        }
        if now.saturating_duration_since(last_prune) >= Duration::from_secs(24 * 3600) {
            last_prune = now;
            nocturnal_core::log::prune(&store, s.log_retention_days, std::time::SystemTime::now(), false);
        }
        let status = c.tick(&RealSystem, &store, &s, why.clone(), now);
        let th = thermal.tick(&store, &run_id, &exe_dir, &s, now);
        // The idle-sleep request follows the plan override.
        if status.active && request.is_none() {
            match AwakeRequest::new() {
                Ok(r) => request = Some(r),
                Err(e) => {
                    log(&store, Level::Warn, "power_request_failed", &e);
                    note = Some(if cfg!(windows) { format!("Windows refused the idle-sleep request ({e}); the plan's \"sleep after: never\" still applies.") } else { format!("Linux refused the idle-sleep request ({e}); the PC may sleep.") });
                }
            }
        } else if !status.active {
            request = None;
        }
        if let Ok(mut sh) = shared.lock() {
            *sh = Shared { status, note: plan_problem.or(note.clone()), thermal: th, colab: colab_note.clone(), colab_confirmed };
        }
        if !dark {
            repaint(); // a window nobody can see needs no new picture; its own timer still ticks
        }
        // The governor keeps its pace: it guards the hardware. (The heat limit has its own thread.)
        let wait = if thermal.fast() || dark { FAST_TICK } else { s.pace(TICK) };
        let now = Instant::now();
        let wait = c.grace_end(&s, now).map_or(wait, |end| wait.min(end - now));
        match rx.recv_timeout(wait) {
            Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Cmd::Reapply) => {
                c.reapply();
                thermal.resume();
            }
            Ok(Cmd::RestoreAll) => {
                request = None;
                // Off first, so nothing re-applies what is being undone.
                let off = config::Settings { keep_awake: KeepAwake::Off, ..config::load(&store) };
                let saved = config::save(&store, &off);
                c.restored_by_user();
                if let Err(e) = &saved {
                    log(&store, Level::Warn, "settings_write_failed", e);
                    // The old mode is still saved: hold keep-awake off until the user chooses again.
                    c.interrupt(&format!("Keep-awake stays off, but Off could not be saved ({e}). Press Apply again or choose another mode to turn it back on."));
                }
                plans.leave(&off, dark);
                thermal.pause("Paused after Restore everything. Press Apply again to let the app limit the processor again.");
                nocturnal_core::task::resume_all(&store);
                let mode = if saved.is_ok() { "Keep-awake is Off." } else { "Keep-awake is held off, but Off could not be saved." };
                note = Some(match restore(&RealSystem, &store, false) {
                    Ok(r) if r.actions.is_empty() => format!("There was nothing to put back. {mode}"),
                    Ok(r) => format!("Everything is put back ({} change{} undone). {mode}", r.actions.len(), if r.actions.len() == 1 { "" } else { "s" }),
                    Err(e) => format!("Restore failed: {e}"),
                });
            }
            Ok(Cmd::Dim) if dim.is_none() => {
                // Brightness 0 lives in the plan copy only; if that fails the black window still helps.
                if let Err(e) = apply(&RealSystem, &store, &dim_request(&exe_dir, run_id.clone())) {
                    log(&store, Level::Warn, "dim_apply_failed", &e);
                    note = Some(format!("Could not lower the brightness ({e}); showing the black screen only."));
                }
                let stop = Arc::new(AtomicBool::new(false));
                let (flag, back) = (stop.clone(), tx.clone());
                let st = store.clone();
                let h = std::thread::spawn(move || {
                    if let Err(e) = screen::black_until_input(&flag) {
                        log(&st, Level::Warn, "dim_window_failed", &e);
                    }
                    let _ = back.send(Cmd::Undim);
                });
                dim = Some((stop, h));
            }
            Ok(Cmd::Undim) => {
                if let Some((stop, h)) = dim.take() {
                    stop.store(true, Ordering::Relaxed);
                    let _ = h.join();
                }
                if let Err(e) = revert_group(&RealSystem, &store, GROUP_DIM) {
                    log(&store, Level::Error, "undim_failed", &e);
                    note = Some(format!("Could not restore the brightness: {e}. Use Restore everything."));
                }
            }
            Ok(Cmd::Dim | Cmd::Wake) | Err(RecvTimeoutError::Timeout) => {}
        }
    }
    if let Some((stop, h)) = dim.take() {
        stop.store(true, Ordering::Relaxed);
        let _ = h.join(); // the final restore (shutdown) undoes the brightness
    }
    drop(request);
    nocturnal_core::sound::undo(&store);
}

/// Reasons to stay awake, what the Colab live check says (None = it is off), and whether it confirmed the sessions.
fn activity(sample: &mut CpuSample, live: &mut LiveCheck, home: &Path, s: &config::Settings, paused: &[u32], now: Instant) -> (Vec<String>, Option<String>, bool) {
    let all = procs::snapshot().unwrap_or_default();
    let mut rows = agent_tree(&all, &Context::from_env());
    let own = std::process::id();
    drop_own_colab_check(&mut rows, own);
    drop_trees(&mut rows, |r| paused.contains(&r.pid));
    let local_colab = colab::local_commands(&all);
    let dir = colab::state_dir(home);
    let mut colab = colab::sessions(&dir, &local_colab, false, false).unwrap_or_default();
    let mut note = None;
    let mut confirmed = false;
    if s.colab_live_check {
        let exe = colab::default_exe(home);
        let installed = exe.is_file();
        // By name: the command line of another user's or an administrator's process cannot be read.
        let working = all.iter().any(|p| nocturnal_core::util::stem(&p.name).eq_ignore_ascii_case("colab") && p.ppid != own);
        let hold = colab.is_empty() || working || !installed;
        confirmed = live.tick(s.pace(Duration::from_secs(u64::from(s.colab_check_s))), hold, now, move || colab::ask_cli(&exe));
        if confirmed {
            colab = colab::sessions(&dir, &local_colab, true, s.count_idle_servers).unwrap_or_default();
        }
        note = Some(match (colab.len(), live.failed, confirmed) {
            (0, ..) => "No Colab session is known.".into(),
            _ if !installed => "The Colab tool is not installed in its usual place.".into(),
            _ if working => "Paused while a Colab command runs on this PC.".into(),
            (_, true, _) => "Colab is unavailable: the last check failed (not signed in, no network or too slow).".into(),
            (n, _, true) => format!("{n} Colab session(s) connected."),
            _ => "The first check is on its way.".into(),
        });
    } else {
        live.forget();
    }
    let ag = antigravity_activity(home, SystemTime::now(), &[]);
    let remote = nocturnal_core::remote::now(&all);
    let r = reasons(&Inputs { rows: &rows, prev: sample, now, colab: &colab, antigravity: &ag, count_idle_agents: s.count_idle_agents, remote: &remote, count_idle_servers: s.count_idle_servers });
    *sample = CpuSample::of(&rows, now).with_remote(&remote);
    (r, note, confirmed)
}
