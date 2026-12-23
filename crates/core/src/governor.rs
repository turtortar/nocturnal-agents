//! Thermal governor and battery logic. Pure decisions from
//! inputs, so every rule is unit-tested; the worker turns them into journaled changes.
//! Best effort: the governor lowers heat, it cannot guarantee a temperature.

use crate::config::Settings;
use serde::Serialize;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Minimum time on a level before stepping down (no flapping).
pub const MIN_LEVEL_TIME: Duration = Duration::from_secs(15);
/// Level 3 by temperature needs this long at or above the level-3 threshold.
pub const LEVEL3_AFTER: Duration = Duration::from_secs(30);
/// A sensor whose value does not move for this long while the CPU load moves a lot is "stuck".
pub const STUCK_AFTER: Duration = Duration::from_secs(120);
pub const STUCK_LOAD_DELTA: f64 = 30.0;

pub struct Inputs {
    pub temp_c: Option<f64>,
    /// Firmware is throttling (`% Passive Limit` < 100 or `Throttle Reasons` != 0).
    pub firmware_throttling: bool,
    pub lid_closed: bool,
    pub on_battery: bool,
    pub battery_pct: Option<u8>,
    pub cpu_load: Option<f64>,
    pub now: Instant,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Decision {
    /// 0..=3; only above 0 with the lid closed.
    pub level: u8,
    /// CPU maximum processor state for the plan copy; `None` = no cap needed.
    pub cap: Option<u32>,
    pub boost_off: bool,
    /// The temperature is unavailable or stuck: treated as hot (stricter caps).
    pub estimated: bool,
    /// Plain words for the UI and `thermal status`.
    pub why: String,
}

#[derive(Default)]
pub struct Governor {
    level: u8,
    level_since: Option<Instant>,
    hot_since: Option<Instant>,
    last_temp: Option<f64>,
    temp_changed_at: Option<Instant>,
    load_at_change: Option<f64>,
    loads: VecDeque<(Instant, f64)>,
}

impl Governor {
    pub fn decide(&mut self, s: &Settings, i: &Inputs) -> Decision {
        let load = self.load_avg(i);
        let stuck = self.stuck(i.temp_c, load, i.now);
        let estimated = i.temp_c.is_none() || stuck;
        let [t1, t2, t3] = s.temp_levels;
        let t = if estimated { None } else { i.temp_c };
        self.hot_since = match t {
            Some(v) if v >= t3 => Some(self.hot_since.unwrap_or(i.now)),
            _ => None,
        };
        if !i.lid_closed {
            self.level = 0;
            self.level_since = Some(i.now);
        } else {
            let target = match t {
                _ if i.firmware_throttling => 3,
                None => 2, // no trustworthy temperature: stricter caps
                Some(v) if v >= t3 && self.hot_since.is_some_and(|h| i.now.saturating_duration_since(h) >= LEVEL3_AFTER) => 3,
                Some(v) if v >= t2 => 2,
                Some(v) if v >= t1 => 1,
                Some(_) => 0,
            };
            let since = self.level_since.unwrap_or(i.now);
            if target > self.level {
                self.level = target;
                self.level_since = Some(i.now);
            } else if target < self.level && i.now.saturating_duration_since(since) >= MIN_LEVEL_TIME {
                let threshold = [t1, t2, t3][usize::from(self.level - 1)];
                if t.is_none_or(|v| v < threshold - s.hysteresis_c) {
                    self.level -= 1; // one level at a time
                    self.level_since = Some(i.now);
                }
            }
        }

        // The lowest one up to this step: more heat never means a looser limit, whatever was typed.
        let caps = [s.lid_cap, s.level_caps[0], s.level_caps[1], s.level_caps[2]];
        let level_cap = caps.into_iter().take(usize::from(self.level) + 1).min().unwrap_or(s.lid_cap);
        // At 100 % the battery is no reason to change anything.
        let on_battery = i.on_battery && s.unplugged_cap < 100;
        let (cap, boost_off) = if s.thermal_throttling && (i.lid_closed || on_battery) {
            let lid = if i.lid_closed { level_cap } else { 100 };
            let bat = if on_battery { s.unplugged_cap } else { 100 };
            (Some(lid.min(bat)), s.boost_off)
        } else {
            (None, false)
        };
        let mut why = Vec::new();
        if i.lid_closed {
            why.push(match (t, estimated) {
                (_, true) => "lid closed, temperature unknown or stuck: treated as hot".to_string(),
                (Some(v), _) => format!("lid closed, {v:.0} °C: level {}", self.level),
                (None, _) => String::new(),
            });
            if i.firmware_throttling {
                why.push("the firmware is throttling".into());
            }
        }
        if on_battery && s.thermal_throttling {
            why.push(format!("unplugged: cap {} %", s.unplugged_cap));
        }
        if !s.thermal_throttling && (i.lid_closed || on_battery) {
            why.push("thermal throttling is off".into());
        }
        if let Some(c) = cap {
            why.push(if cfg!(windows) { format!("CPU cap {c} %{}", if boost_off { ", turbo boost off" } else { "" }) } else { format!("CPU cap requested: {c} %{}", if boost_off { ", turbo boost off requested" } else { "" }) });
        }
        Decision {
            level: self.level,
            cap,
            boost_off,
            estimated,
            why: if why.is_empty() { if i.on_battery { "lid open, no limit on battery: no caps" } else { "lid open and plugged in: no caps" }.into() } else { why.join("; ") },
        }
    }

    /// 10-second moving average of the total CPU load.
    fn load_avg(&mut self, i: &Inputs) -> Option<f64> {
        if let Some(l) = i.cpu_load {
            self.loads.push_back((i.now, l));
        }
        while self.loads.front().is_some_and(|(t, _)| i.now.saturating_duration_since(*t) > Duration::from_secs(10)) {
            self.loads.pop_front();
        }
        (!self.loads.is_empty()).then(|| self.loads.iter().map(|(_, l)| l).sum::<f64>() / self.loads.len() as f64)
    }

    /// No change for 120 s while the load average moved by more than 30 points.
    fn stuck(&mut self, temp: Option<f64>, load: Option<f64>, now: Instant) -> bool {
        let Some(t) = temp else { return false };
        if self.last_temp != Some(t) {
            self.last_temp = Some(t);
            self.temp_changed_at = Some(now);
            self.load_at_change = load;
            return false;
        }
        let unchanged_for = self.temp_changed_at.map(|c| now.saturating_duration_since(c)).unwrap_or_default();
        unchanged_for >= STUCK_AFTER && matches!((load, self.load_at_change), (Some(a), Some(b)) if (a - b).abs() > STUCK_LOAD_DELTA)
    }
}

/// Why the NVIDIA GPU is on with the lid closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuOn {
    /// It slept (or was off) and something woke it.
    Woken,
    /// It was on when the lid closed and did not go to sleep.
    StayedOn,
}

/// Notices the NVIDIA GPU being on with the lid closed.
#[derive(Debug, Default)]
pub struct GpuWatch {
    on_since: Option<Instant>,
    slept: bool,
    told: bool,
}

impl GpuWatch {
    /// Shorter than this is no news: it may need a moment to go to sleep, and short checks wake it.
    pub const HOLD: Duration = Duration::from_secs(60);

    /// Some = tell the user now: once for each time it is on, after `HOLD`.
    pub fn tick(&mut self, lid_closed: bool, awake: bool, now: Instant) -> Option<GpuOn> {
        if !lid_closed {
            *self = GpuWatch::default();
            return None;
        }
        if !awake {
            *self = GpuWatch { slept: true, ..GpuWatch::default() };
            return None;
        }
        let since = *self.on_since.get_or_insert(now);
        if self.told || now.saturating_duration_since(since) < Self::HOLD {
            return None;
        }
        self.told = true;
        Some(if self.slept { GpuOn::Woken } else { GpuOn::StayedOn })
    }
}

/// The hard limit: with the lid closed, too hot for too long = sleep, hibernate or shut down.
#[derive(Debug, Default)]
pub struct HeatGuard {
    hot_since: Option<Instant>,
    fired: Option<Instant>,
}

impl HeatGuard {
    /// After acting, wait this long: the PC needs a moment to go to sleep.
    pub const AGAIN_AFTER: Duration = Duration::from_secs(120);

    /// Windows refused: try again after the next stretch of heat, not only after `AGAIN_AFTER`.
    pub fn failed(&mut self) {
        self.fired = None;
    }

    /// Some = do it now. An unknown temperature never acts: only a reading over the limit does.
    pub fn tick(&mut self, s: &Settings, temp_c: Option<f64>, lid_closed: bool, now: Instant) -> Option<crate::config::HeatAction> {
        let hot = lid_closed && s.heat_action != crate::config::HeatAction::Off && temp_c.is_some_and(|t| t >= s.heat_limit_c);
        if !hot {
            self.hot_since = None;
            return None;
        }
        let since = *self.hot_since.get_or_insert(now);
        let waited = self.fired.is_none_or(|f| now.saturating_duration_since(f) >= Self::AGAIN_AFTER);
        if !waited || now.saturating_duration_since(since) < Duration::from_secs(u64::from(s.heat_limit_s)) {
            return None;
        }
        (self.fired, self.hot_since) = (Some(now), None);
        Some(s.heat_action)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Fixed numbers, so that the rules are tested and not the defaults.
    fn numbers() -> Settings {
        Settings { temp_levels: [70.0, 73.0, 76.0], unplugged_cap: 50, heat_limit_c: 90.0, heat_limit_s: 10, ..Settings::default() }
    }

    #[test]
    fn too_hot_for_ten_seconds_in_a_row_with_the_lid_closed_acts_once() {
        use crate::config::HeatAction;
        let (s, t0) = (numbers(), Instant::now());
        let mut g = HeatGuard::default();
        let at = |g: &mut HeatGuard, secs, temp, lid| g.tick(&s, temp, lid, t0 + Duration::from_secs(secs));
        assert_eq!(at(&mut g, 0, Some(95.0), false), None, "lid open: never");
        assert_eq!(at(&mut g, 1, Some(91.0), true), None);
        assert_eq!(at(&mut g, 6, Some(89.0), true), None, "a cooler moment starts over");
        assert_eq!(at(&mut g, 8, Some(90.0), true), None);
        assert_eq!(at(&mut g, 14, None, true), None, "no reading: no action, and it starts over");
        assert_eq!(at(&mut g, 16, Some(92.0), true), None);
        assert_eq!(at(&mut g, 26, Some(92.0), true), Some(HeatAction::Sleep), "10 s in a row");
        assert_eq!(at(&mut g, 40, Some(92.0), true), None, "not again at once");
        assert_eq!(at(&mut g, 150, Some(92.0), true), Some(HeatAction::Sleep), "still hot after waking: again");
        g.failed(); // Windows refused
        assert_eq!(at(&mut g, 155, Some(92.0), true), None);
        assert_eq!(at(&mut g, 165, Some(92.0), true), Some(HeatAction::Sleep), "after a refusal: again after the next 10 s");
        let off = Settings { heat_action: HeatAction::Off, ..numbers() };
        assert_eq!(HeatGuard::default().tick(&off, Some(99.0), true, t0 + Duration::from_secs(999)), None);
    }

    struct Sim {
        g: Governor,
        s: Settings,
        t0: Instant,
    }
    impl Sim {
        fn new() -> Sim {
            Sim { g: Governor::default(), s: numbers(), t0: Instant::now() }
        }
        fn at(&mut self, secs: u64, temp: Option<f64>, lid_closed: bool, on_battery: bool) -> Decision {
            let i = Inputs {
                temp_c: temp,
                firmware_throttling: false,
                lid_closed,
                on_battery,
                battery_pct: Some(80),
                cpu_load: Some(10.0),
                now: self.t0 + Duration::from_secs(secs),
            };
            self.g.decide(&self.s, &i)
        }
    }

    #[test]
    fn lid_open_on_ac_needs_no_caps() {
        let mut s = Sim::new();
        let d = s.at(0, Some(90.0), false, false);
        assert_eq!((d.cap, d.boost_off, d.level), (None, false, 0));
    }

    #[test]
    fn caps_follow_the_levels_with_hysteresis_and_minimum_time() {
        let mut s = Sim::new();
        assert_eq!(s.at(0, Some(60.0), true, false).cap, Some(75));
        assert_eq!(s.at(2, Some(71.0), true, false).cap, Some(60), "level 1 at once");
        let d = s.at(4, Some(74.0), true, false);
        assert_eq!((d.level, d.cap), (2, Some(50)));
        assert_eq!(s.at(6, Some(77.0), true, false).level, 2, "level 3 needs 30 s at 76 °C");
        let d = s.at(37, Some(77.0), true, false);
        assert_eq!((d.level, d.cap), (3, Some(40)));
        // Cooling: only below threshold - 3 °C, after 15 s on the level, one level at a time.
        assert_eq!(s.at(40, Some(74.0), true, false).level, 3, "74 is not below 76 - 3");
        assert_eq!(s.at(45, Some(72.0), true, false).level, 3, "too early (15 s)");
        assert_eq!(s.at(53, Some(74.0), true, false).level, 3, "after 15 s, 74 °C is still inside the 3 °C hysteresis of 76 °C");
        assert_eq!(s.at(54, Some(60.0), true, false).level, 2, "one level per step");
        assert_eq!(s.at(60, Some(60.0), true, false).level, 2, "15 s again");
        assert_eq!(s.at(69, Some(60.0), true, false).level, 1);
        assert_eq!(s.at(85, Some(60.0), true, false).level, 0);
        assert_eq!(s.at(86, Some(60.0), false, false).cap, None, "lid open again");
    }

    #[test]
    fn unplugged_caps_and_the_lowest_cap_wins() {
        let mut s = Sim::new();
        let d = s.at(0, Some(50.0), false, true);
        assert_eq!((d.cap, d.boost_off), (Some(50), true));
        assert_eq!(s.at(2, Some(50.0), true, true).cap, Some(50), "min(75 lid, 50 unplugged)");
        s.s.unplugged_cap = 90;
        assert_eq!(s.at(4, Some(50.0), true, true).cap, Some(75));
        s.s.unplugged_cap = 100;
        let d = s.at(6, Some(50.0), false, true);
        assert_eq!((d.cap, d.boost_off), (None, false), "100 %: the battery changes nothing");
    }

    #[test]
    fn unknown_or_stuck_temperature_is_treated_as_hot() {
        let mut s = Sim::new();
        let d = s.at(0, None, true, false);
        assert_eq!((d.level, d.estimated, d.cap), (2, true, Some(50)));
        // A stuck sensor: same value for 120 s while the CPU load jumps.
        let mut s = Sim::new();
        let mk = |secs: u64, load: f64| Inputs {
            temp_c: Some(55.0),
            firmware_throttling: false,
            lid_closed: true,
            on_battery: false,
            battery_pct: None,
            cpu_load: Some(load),
            now: Instant::now() + Duration::from_secs(secs),
        };
        let base = Instant::now();
        let _ = base;
        assert!(!s.g.decide(&s.s, &mk(0, 5.0)).estimated);
        assert!(!s.g.decide(&s.s, &mk(60, 5.0)).estimated, "idle and unchanged is normal");
        let d = s.g.decide(&s.s, &mk(130, 90.0));
        assert!(d.estimated && d.level == 2, "{d:?}");
    }

    #[test]
    fn firmware_throttling_is_the_danger_level() {
        let mut s = Sim::new();
        let i = Inputs { temp_c: Some(60.0), firmware_throttling: true, lid_closed: true, on_battery: false, battery_pct: None, cpu_load: None, now: s.t0 };
        assert_eq!(s.g.decide(&s.s, &i).level, 3);
    }

    #[test]
    fn throttling_off_never_caps() {
        let mut s = Sim::new();
        s.s.thermal_throttling = false;
        let d = s.at(0, Some(77.0), true, true);
        assert_eq!((d.cap, d.boost_off), (None, false));
        assert!(d.why.contains("off"));
    }

    #[test]
    fn the_nvidia_gpu_on_with_the_lid_closed_is_told_once_per_time() {
        let t0 = Instant::now();
        let mut w = GpuWatch::default();
        let mut at = |s: u64, closed: bool, awake: bool| w.tick(closed, awake, t0 + Duration::from_secs(s));
        assert_eq!(at(0, false, true), None);
        assert_eq!(at(500, false, true), None, "lid open: the user may use it");
        assert_eq!(at(510, true, true), None, "time before the lid closed does not count");
        assert_eq!(at(569, true, true), None);
        assert_eq!(at(570, true, true), Some(GpuOn::StayedOn));
        assert_eq!(at(700, true, true), None, "told once");
        assert_eq!(at(710, true, false), None);
        assert_eq!(at(720, true, true), None);
        assert_eq!(at(730, true, false), None, "a short blip is no news");
        assert_eq!(at(740, true, true), None);
        assert_eq!(at(800, true, true), Some(GpuOn::Woken));
        assert_eq!(at(810, false, true), None);
        assert_eq!(at(820, true, true), None);
        assert_eq!(at(880, true, true), Some(GpuOn::StayedOn), "the lid closed again: a new time");
    }
}
