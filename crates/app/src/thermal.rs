//! The governor at runtime: reads the sensors, asks `core::governor` what to
//! do, and turns that into journaled CPU caps. It never touches an agent.

use nocturnal_core::changes::{GROUP_CAPS, apply, caps_request, revert_group};
use nocturnal_core::config::{self, Settings};
use nocturnal_core::governor::{Decision, Governor, GpuOn, GpuWatch, HeatGuard, Inputs};
use nocturnal_core::log::{Level, log};
use nocturnal_core::power_events::{CpuLoad, lid_closed};
use nocturnal_core::resources::GpuUsers;
use nocturnal_core::sensors::DisplayAdapters;
use nocturnal_core::store::Store;
use nocturnal_core::sys::RealSystem;
use nocturnal_core::sensors;
use nocturnal_core::util::local_clock;
use serde::Serialize;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RETRY_AFTER: Duration = Duration::from_secs(60);
/// The heat limit looks this often; `HEAT_SLOW` in Potato mode or while the app is not seen.
const HEAT_EVERY: Duration = Duration::from_secs(2);
const HEAT_SLOW: Duration = Duration::from_secs(4);
/// The governor's last temperature and when it was read, for the heat watch.
static LAST_TEMP: Mutex<Option<(Instant, f64)>> = Mutex::new(None);
const STATE_EVERY: Duration = Duration::from_secs(30);
/// GPU use is a rate: two samples closer than this say nothing.
const SAMPLE_GAP: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Default, Serialize)]
pub struct ThermalStatus {
    pub temp_c: Option<f64>,
    pub lid_closed: Option<bool>,
    pub on_battery: bool,
    pub battery_pct: Option<u8>,
    pub decision: Decision,
    /// The caps are paused (another program switched plans, or Restore everything).
    pub paused: Option<String>,
    pub error: Option<String>,
    /// The NVIDIA GPU was on while the lid was closed. Stays until the lid closes again.
    pub gpu_note: Option<String>,
}

#[derive(Default)]
pub struct Thermal {
    gov: Governor,
    load: CpuLoad,
    caps_applied: Option<(u32, bool)>,
    retry_at: Option<Instant>,
    paused: Option<String>,
    last_state: Option<(Instant, String)>,
    error: Option<String>,
    gpu: GpuWatch,
    /// Looks for the programs that use the GPU: their share needs two samples, one tick apart.
    gpu_who: Option<(GpuUsers, GpuOn, Instant)>,
    gpu_note: Option<String>,
    lid_was_closed: bool,
}

/// The hard heat limit, on a thread of its own: a power-plan change in the worker may wait up to
/// 30 s for the change lock, and this must never wait with it. It works whatever keep-awake and
/// throttling are set to, and reads the sensor only while the lid is closed (it acts only then).
/// `seen`: someone looks at the app. `note`: Windows refused the action. Ends when `stop` is dropped.
pub fn heat_watch(store: Store, seen: Arc<AtomicBool>, note: Arc<Mutex<Option<String>>>, stop: Receiver<()>) {
    let mut heat = HeatGuard::default();
    let (mut s, mut written) = (config::load(&store), config::written_at(&store));
    loop {
        let now = Instant::now();
        let closed = lid_closed() == Some(true);
        // A change of the settings counts at once; the file is read again only then.
        if closed {
            let w = config::written_at(&store);
            if w != written {
                (s, written) = (config::load(&store), w);
            }
        }
        // The governor's reading when it is fresh: the sensor is not asked twice.
        let shared = LAST_TEMP.lock().ok().and_then(|t| *t).filter(|t| now.saturating_duration_since(t.0) < HEAT_EVERY).map(|t| t.1);
        let temp = if closed { shared.or_else(|| sensors::cpu_temperature().map(|z| z.celsius)) } else { None };
        if let Some(act) = heat.tick(&s, temp, closed, now) {
            let what = format!("{:.0} °C for {} s with the lid closed: {}", temp.unwrap_or_default(), s.heat_limit_s, act.label().to_lowercase());
            log(&store, Level::Danger, "heat_limit", &what);
            let refused = nocturnal_core::screen::heat_act(act).err().map(|e| {
                log(&store, Level::Error, "heat_limit_failed", &e);
                heat.failed();
                format!("Too hot, but {} refused to {}: {e}", crate::style::OS, act.label().to_lowercase())
            });
            if let Ok(mut n) = note.lock() {
                *n = refused;
            }
        }
        // Slower in Potato mode or while nobody looks at the app, but never slower than half the
        // limit's time, so the limit still acts on time.
        let every = if s.potato || !seen.load(Ordering::Relaxed) { HEAT_SLOW } else { HEAT_EVERY };
        let every = every.min(Duration::from_secs(u64::from(s.heat_limit_s)) / 2).max(Duration::from_secs(1));
        if !matches!(stop.recv_timeout(every), Err(RecvTimeoutError::Timeout)) {
            break;
        }
    }
}

impl Thermal {
    /// The governor runs every 2 s while it can act (lid closed or unplugged), else every 10 s.
    pub fn fast(&self) -> bool {
        lid_closed() == Some(true) || sensors::power_status().is_ok_and(|p| p.ac_online == Some(false))
    }

    /// Stop changing the caps until the user presses Re-apply (never fight).
    pub fn pause(&mut self, why: &str) {
        self.paused = Some(why.into());
        self.caps_applied = None;
    }

    pub fn resume(&mut self) {
        self.paused = None;
        self.retry_at = None;
    }

    pub fn tick(&mut self, store: &Store, run_id: &str, exe_dir: &Path, s: &Settings, now: Instant) -> ThermalStatus {
        let zone = sensors::cpu_temperature();
        if let (Some(z), Ok(mut t)) = (&zone, LAST_TEMP.lock()) {
            *t = Some((now, z.celsius));
        }
        let power = sensors::power_status().ok();
        let lid = lid_closed();
        let on_battery = power.as_ref().is_some_and(|p| p.ac_online == Some(false));
        let battery_pct = power.as_ref().and_then(|p| p.battery_percent);
        let throttling = zone.as_ref().is_some_and(|z| z.passive_limit_percent.is_some_and(|p| p < 100.0) || z.throttle_reasons.is_some_and(|r| r != 0.0));
        let inputs = Inputs {
            temp_c: zone.as_ref().map(|z| z.celsius),
            firmware_throttling: throttling,
            lid_closed: lid == Some(true),
            on_battery,
            battery_pct,
            cpu_load: self.load.sample(),
            now,
        };
        let d = self.gov.decide(s, &inputs);
        let may_change = self.paused.is_none() && self.retry_at.is_none_or(|t| now >= t);
        if may_change && let Err(e) = self.sync_caps(store, run_id, exe_dir, &d) {
            self.fail(store, now, "caps_failed", e);
        }
        self.watch_gpu(store, lid == Some(true), now);
        let st = ThermalStatus {
            temp_c: inputs.temp_c,
            lid_closed: lid,
            on_battery,
            battery_pct,
            decision: d,
            paused: self.paused.clone(),
            error: self.error.clone(),
            gpu_note: self.gpu_note.clone(),
        };
        self.write_state(store, &st, now);
        st
    }

    /// Warns when the NVIDIA GPU is on with the lid closed: it only makes heat there.
    fn watch_gpu(&mut self, store: &Store, closed: bool, now: Instant) {
        if closed && !self.lid_was_closed {
            self.gpu_note = None; // what happened the last time the lid was closed
        }
        self.lid_was_closed = closed;
        // The second sample comes a moment after the first, or at once when the lid opens.
        if let Some((users_now, how, _)) = self.gpu_who.take_if(|w| !closed || now.saturating_duration_since(w.2) >= SAMPLE_GAP) {
            // What runs after the lid opened says nothing about before.
            let sample = if closed { users_now.nvidia() } else { Err(String::new()) };
            let unread = sample.is_err();
            let table = if unread { Vec::new() } else { nocturnal_core::procs::snapshot().unwrap_or_default() };
            let name = |pid: u32| table.iter().find(|p| p.pid == pid).map_or_else(|| format!("process {pid}"), |p| p.name.clone());
            let mut users: Vec<(f64, String)> = sample.unwrap_or_default().into_iter().filter(|u| u.0 >= 1.0).map(|(v, pid)| (v, name(pid))).collect();
            users.sort_by(|a, b| b.0.total_cmp(&a.0));
            let mut names: Vec<String> = Vec::new();
            for (_, name) in users {
                if names.len() < 3 && !names.contains(&name) {
                    names.push(name);
                }
            }
            let who = if unread {
                "The programs that used it could not be read.".into()
            } else if names.is_empty() { "No program was using it; a screen connected to it can keep it on.".into() } else { format!("Used by {}.", names.join(", ")) };
            let what = match how {
                GpuOn::Woken => "Something turned the NVIDIA GPU on",
                GpuOn::StayedOn => "The NVIDIA GPU stayed on",
            };
            log(store, Level::Danger, "nvidia_gpu_on_lid_closed", &format!("{what} with the lid closed. {who}"));
            let secs = local_clock();
            self.gpu_note = Some(format!("{what} while the lid was closed ({:02}:{:02}). {who} It makes extra heat.", secs / 3600, secs % 3600 / 60));
        }
        let awake = match closed.then(sensors::display_adapters) {
            None => false, // lid open: not looked at
            Some(Ok(a)) if !a.nvidia_present => false,
            Some(Ok(DisplayAdapters { nvidia_awake: Some(on), .. })) => on,
            Some(_) => return, // not known now: neither asleep nor awake
        };
        if let Some(how) = self.gpu.tick(closed, awake, now) {
            let users = GpuUsers::default();
            let _ = users.nvidia(); // primes the counter
            self.gpu_who = Some((users, how, now));
        }
    }

    fn fail(&mut self, store: &Store, now: Instant, event: &str, e: String) {
        log(store, Level::Error, event, &e);
        self.error = Some(format!("{e} (retrying in a minute)"));
        self.retry_at = Some(now + RETRY_AFTER);
    }

    /// Caps change = the caps group out and back in with the new values (each journaled).
    fn sync_caps(&mut self, store: &Store, run_id: &str, exe_dir: &Path, d: &Decision) -> Result<(), String> {
        let want = d.cap.map(|c| (c, d.boost_off));
        if want == self.caps_applied {
            return Ok(());
        }
        if self.caps_applied.is_some() {
            revert_group(&RealSystem, store, GROUP_CAPS)?;
            self.caps_applied = None;
        }
        if let Some((cap, boost_off)) = want {
            apply(&RealSystem, store, &caps_request(exe_dir, run_id.into(), cap, boost_off))?;
            self.caps_applied = want;
        }
        self.error = None;
        Ok(())
    }

    /// `state\governor.json` for `nocturnal-agents-ctl thermal status`: on change, else every 30 s.
    fn write_state(&mut self, store: &Store, st: &ThermalStatus, now: Instant) {
        let key = format!("{}|{:?}|{:?}|{:?}|{:?}", st.decision.why, st.decision.cap, st.paused, st.error, st.gpu_note);
        if self.last_state.as_ref().is_some_and(|(t, k)| *k == key && now.saturating_duration_since(*t) < STATE_EVERY) {
            return;
        }
        let body = serde_json::json!({ "updated": nocturnal_core::util::now_unix(), "status": st });
        if let Ok(dir) = store.dir("state")
            && let Ok(bytes) = serde_json::to_vec_pretty(&body)
            && nocturnal_core::util::atomic_write(&dir.join("governor.json"), &bytes).is_ok()
        {
            self.last_state = Some((now, key));
        }
    }
}

