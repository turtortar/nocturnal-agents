//! Settings (`config\settings.json`). Only what the built features need; later steps add fields.
//! Missing or unreadable settings fall back to safe defaults (keep-awake Off), never a crash.

use crate::log::{Level, log};
use crate::store::Store;
use crate::util::{Res, atomic_write};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeepAwake {
    #[default]
    Off,
    Auto,
    AlwaysOn,
}

impl KeepAwake {
    pub fn parse(s: &str) -> Option<KeepAwake> {
        match s {
            "off" => Some(KeepAwake::Off),
            "auto" => Some(KeepAwake::Auto),
            "on" | "always-on" | "always_on" => Some(KeepAwake::AlwaysOn),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            KeepAwake::Off => "Off",
            KeepAwake::Auto => "Auto",
            KeepAwake::AlwaysOn => "Always On",
        }
    }
}

/// What happens when the PC stays too hot with the lid closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeatAction {
    Off,
    #[default]
    Sleep,
    Hibernate,
    ShutDown,
}

impl HeatAction {
    pub const ALL: [HeatAction; 4] = [HeatAction::Sleep, HeatAction::Hibernate, HeatAction::ShutDown, HeatAction::Off];
    pub fn label(self) -> &'static str {
        match self {
            HeatAction::Off => "Do nothing",
            HeatAction::Sleep => "Sleep",
            HeatAction::Hibernate => "Hibernate",
            HeatAction::ShutDown => "Shut down",
        }
    }
}

/// The sound while the screen is dark or the lid is shut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DarkSound {
    #[default]
    Unchanged,
    Volume,
    Muted,
}

impl DarkSound {
    pub const ALL: [DarkSound; 3] = [DarkSound::Unchanged, DarkSound::Volume, DarkSound::Muted];
    pub fn label(self) -> &'static str {
        match self {
            DarkSound::Unchanged => "Leave it",
            DarkSound::Volume => "Volume",
            DarkSound::Muted => "Muted",
        }
    }
}

pub const GRACE_MAX_S: u64 = 3600;
pub const HEAT_LIMIT_RANGE: std::ops::RangeInclusive<f64> = 60.0..=100.0;
pub const HEAT_SECONDS_RANGE: std::ops::RangeInclusive<u32> = 2..=300;
pub const COLAB_CHECK_RANGE: std::ops::RangeInclusive<u32> = 15..=3600;

/// An own theme: a preset and the colours that differ from it ("#rrggbb" by the part's key).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OwnTheme {
    pub base: String,
    pub colors: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub keep_awake: KeepAwake,
    /// The user's usual power plan and the one for a dark screen or a shut lid, as Windows numbers them
    /// (`plan`). Empty = the app does not choose.
    pub power_plan: String,
    pub dark_plan: String,
    /// Auto mode: count agent sessions that sit idle at their prompt as activity.
    pub count_idle_agents: bool,
    /// Auto mode: seconds to stay awake after the last activity.
    pub grace_s: u64,
    /// Screen off as "dim" (brightness 0 + black window, display stays on so other apps keep
    /// rendering) instead of powering the monitors off.
    pub screen_off_dim: bool,

    // ---- thermal throttling
    /// Cap the CPU with the lid closed, on battery and as it gets hot. Off = never capped.
    pub thermal_throttling: bool,
    /// Ask about `thermal_throttling` when keep-awake is turned on ("Don't ask again" clears it).
    pub ask_throttling: bool,
    /// CPU maximum processor state with the lid closed, below the first temperature level.
    pub lid_cap: u32,
    /// CPU cap while unplugged; 100 = running on battery changes nothing. The lowest applicable cap wins.
    pub unplugged_cap: u32,
    /// Turbo boost off while the lid is closed, or unplugged with a cap for that.
    pub boost_off: bool,
    /// Temperature levels 1, 2, 3 in °C (lid closed).
    pub temp_levels: [f64; 3],
    /// CPU caps at levels 1, 2, 3.
    pub level_caps: [u32; 3],
    pub hysteresis_c: f64,
    /// Resource page refresh while visible, seconds (never faster than 1 s).
    pub resource_refresh_s: u32,
    /// The column with the process numbers on the Resources page.
    pub show_pid: bool,
    /// Logs are deleted this many days after creation (1-90).
    pub log_retention_days: u32,
    /// Closing the window keeps the app in the tray. Minimizing never hides it.
    pub minimize_to_tray: bool,
    /// Start Nocturnal Agents when you sign in (off by default).
    pub start_with_windows: bool,
    /// Context-window size in tokens per model-name prefix, e.g.
    /// {"claude-opus-5": 1000000}. Empty by default: no size is guessed, only the count is shown.
    pub context_windows: std::collections::BTreeMap<String, u64>,
    /// Auto mode: let the Colab CLI ask Google whether its sessions still exist.
    /// The app itself opens no connection. Off by default.
    pub colab_live_check: bool,
    /// Seconds between two live checks (never faster than 15).
    pub colab_check_s: u32,
    /// Auto mode: idle remote sessions count too: SSH and Remote Desktop without traffic, and a connected
    /// Colab session without a job (that one only with the live check).
    #[serde(alias = "count_idle_colab")]
    pub count_idle_servers: bool,

    /// Potato mode: every feature stays, but everything is checked a third as often.
    pub potato: bool,

    /// With the lid closed, at `heat_limit_c` or more for `heat_limit_s` seconds in a row: this.
    pub heat_action: HeatAction,
    pub heat_limit_c: f64,
    pub heat_limit_s: u32,
    /// The Lock button (Home, tray) also turns the screen off.
    pub lock_screen_off: bool,
    /// The sound while the screen is dark or the lid is shut (`sound`), and its volume in %.
    pub dark_sound: DarkSound,
    pub dark_volume: u32,

    // ---- look
    /// A preset (night, black, aurora, sunset, graphite, daylight, overcast) or the name of an own theme.
    pub theme: String,
    pub own_themes: std::collections::BTreeMap<String, OwnTheme>,
}

/// The processor's own sensor (Linux) shows 80 to 90 °C under any real load; the firmware's thermal zone
/// (Windows) sits further away and stays lower, so the same heat has two sets of numbers.
const DEFAULT_LEVELS_C: [f64; 3] = if cfg!(windows) { [70.0, 73.0, 76.0] } else { [80.0, 87.0, 93.0] };
const DEFAULT_LIMIT_C: f64 = if cfg!(windows) { 90.0 } else { 95.0 };
/// A level above this needs `--unsafe`.
pub const SAFE_LEVEL_C: f64 = if cfg!(windows) { 85.0 } else { 95.0 };

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            keep_awake: KeepAwake::Off,
            // "Do not choose": the app leaves the user's power plans alone unless asked.
            power_plan: String::new(),
            dark_plan: String::new(),
            count_idle_agents: false,
            grace_s: 120,
            screen_off_dim: false,
            thermal_throttling: true,
            ask_throttling: true,
            lid_cap: 75,
            unplugged_cap: 100,
            boost_off: true,
            temp_levels: DEFAULT_LEVELS_C,
            level_caps: [60, 50, 40],
            hysteresis_c: 3.0,
            resource_refresh_s: 1,
            show_pid: true,
            log_retention_days: 7,
            minimize_to_tray: true,
            start_with_windows: false,
            context_windows: Default::default(),
            colab_live_check: false,
            colab_check_s: 60,
            count_idle_servers: false,
            potato: false,
            heat_action: HeatAction::Sleep,
            heat_limit_c: DEFAULT_LIMIT_C,
            heat_limit_s: 30,
            lock_screen_off: false,
            dark_sound: DarkSound::Unchanged,
            dark_volume: 20,
            theme: "night".into(),
            own_themes: Default::default(),
        }
    }
}

impl Settings {
    /// A time between two looks at something, three times as long in potato mode.
    pub fn pace(&self, every: std::time::Duration) -> std::time::Duration {
        every * if self.potato { 3 } else { 1 }
    }

    pub fn validate(&self) -> Res<()> {
        for p in [&self.power_plan, &self.dark_plan].into_iter().filter(|p| !p.is_empty()) {
            p.parse::<crate::util::Guid>().map_err(|_| if cfg!(windows) { "power_plan and dark_plan must be the number of a power plan (powercfg /list), or empty" } else { "power_plan and dark_plan must be the number of a power plan, or empty" }.to_string())?;
        }
        if self.grace_s > GRACE_MAX_S {
            return Err(format!("grace_s must be 0..={GRACE_MAX_S} seconds"));
        }
        if !COLAB_CHECK_RANGE.contains(&self.colab_check_s) {
            return Err(format!("colab_check_s must be {}..={} seconds", COLAB_CHECK_RANGE.start(), COLAB_CHECK_RANGE.end()));
        }
        if self.dark_volume > 100 {
            return Err("dark_volume must be 0..=100 %".into());
        }
        // Hard limits: never allowed, not even with --unsafe.
        for c in self.caps() {
            if !(1..=100).contains(&c) {
                return Err(format!("CPU caps must be 1..=100 % (got {c})"));
            }
        }
        for t in self.temps() {
            if !(40.0..=100.0).contains(&t) {
                return Err(format!("temperatures must be 40..=100 °C (got {t})"));
            }
        }
        let [t1, t2, t3] = self.temp_levels;
        if !(t1 < t2 && t2 < t3) {
            return Err("temperature levels must rise: level 1 < level 2 < level 3".into());
        }
        let color = |c: &String| c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit());
        if self.own_themes.iter().any(|(n, t)| n.trim().is_empty() || n.chars().count() > 40 || t.colors.len() > 64 || !t.colors.values().all(color)) {
            return Err("own_themes: names of 1..=40 characters, colours as #rrggbb".into());
        }
        if !HEAT_LIMIT_RANGE.contains(&self.heat_limit_c) || !HEAT_SECONDS_RANGE.contains(&self.heat_limit_s) {
            return Err(format!("heat_limit_c must be {:?} °C and heat_limit_s {:?} seconds", HEAT_LIMIT_RANGE, HEAT_SECONDS_RANGE));
        }
        if !(0.0..=10.0).contains(&self.hysteresis_c) {
            return Err("hysteresis must be 0..=10 °C".into());
        }
        if !(1..=90).contains(&self.log_retention_days) {
            return Err("log_retention_days must be 1..=90".into());
        }
        if !(1..=60).contains(&self.resource_refresh_s) {
            return Err("resource_refresh_s must be 1..=60 seconds".into());
        }
        if self.context_windows.len() > 50 || self.context_windows.iter().any(|(k, v)| k.trim().is_empty() || !(1_000..=100_000_000).contains(v)) {
            return Err("context_windows: at most 50 model prefixes, each 1000..=100000000 tokens".into());
        }
        Ok(())
    }

    fn caps(&self) -> Vec<u32> {
        let mut v = vec![self.lid_cap, self.unplugged_cap];
        v.extend(self.level_caps);
        v
    }

    fn temps(&self) -> Vec<f64> {
        self.temp_levels.to_vec()
    }

    /// Values that are allowed only on explicit request (`--unsafe`), unless `old` was
    /// as bold already: what the user confirmed stays allowed, and a step back to safety always is.
    pub fn unsafe_reasons(&self, old: &Settings) -> Vec<String> {
        let mut out = Vec::new();
        if let Some((c, _)) = self.caps().into_iter().zip(old.caps()).find(|(c, o)| *c < 20 && c < o) {
            out.push(format!("a CPU cap below 20 % ({c} %) can make the PC very slow"));
        }
        if let Some((t, _)) = self.temps().into_iter().zip(old.temps()).find(|(t, o)| *t > SAFE_LEVEL_C && t > o) {
            out.push(format!("a temperature threshold above {SAFE_LEVEL_C} °C ({t} °C) lets the laptop run hot with the lid closed"));
        }
        out
    }
}

/// When the settings file was last written: a cheap way to notice a change without reading it.
pub fn written_at(store: &Store) -> Option<std::time::SystemTime> {
    std::fs::metadata(path(store)).and_then(|m| m.modified()).ok()
}

fn path(store: &Store) -> std::path::PathBuf {
    store.path("config", "settings.json")
}

/// Missing file = defaults. Unreadable or invalid = defaults + a warning (keep-awake Off is the
/// safe side).
pub fn load(store: &Store) -> Settings {
    let Ok(bytes) = std::fs::read(path(store)) else { return Settings::default() };
    match serde_json::from_slice::<Settings>(&bytes) {
        Ok(mut s) if s.validate().is_ok() => {
            // Themes that are no longer offered: Night takes their place.
            if matches!(s.theme.as_str(), "auto" | "grove" | "obsidian" | "contrast") {
                s.theme = "night".into();
            }
            s
        }
        Ok(_) | Err(_) => {
            log(store, Level::Warn, "settings_invalid", if cfg!(windows) { "config\\settings.json is invalid; using defaults" } else { "config/settings.json is invalid; using defaults" });
            Settings::default()
        }
    }
}

/// Save; refuses values that need `--unsafe` (use `save_unsafe` for those).
pub fn save(store: &Store, s: &Settings) -> Res<()> {
    let r = s.unsafe_reasons(&load(store));
    if !r.is_empty() {
        return Err(format!("refused without --unsafe: {}", r.join("; ")));
    }
    save_unsafe(store, s)
}

/// Save values the user explicitly confirmed (`--unsafe`). Hard limits still apply.
pub fn save_unsafe(store: &Store, s: &Settings) -> Res<()> {
    s.validate()?;
    let p = store.dir("config")?.join("settings.json");
    atomic_write(&p, &serde_json::to_vec_pretty(s).map_err(|e| e.to_string())?)
}

/// Every setting name (the keys of `settings.json`).
pub fn keys() -> Vec<String> {
    match serde_json::to_value(Settings::default()) {
        Ok(serde_json::Value::Object(m)) => m.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

pub fn get_key(s: &Settings, key: &str) -> Res<serde_json::Value> {
    let v = serde_json::to_value(s).map_err(|e| e.to_string())?;
    v.get(key).cloned().ok_or_else(|| format!("unknown setting {key:?}; known: {}", keys().join(", ")))
}

/// The settings with one value changed (validated, not saved). Text settings take the raw text;
/// others take JSON (`75`, `true`, `"auto"`, `[70,73,76]`; a bare word is taken as a string).
pub fn with_key(s: &Settings, key: &str, raw: &str) -> Res<Settings> {
    let mut v = serde_json::to_value(s).map_err(|e| e.to_string())?;
    let cur = v.get(key).ok_or_else(|| format!("unknown setting {key:?}; known: {}", keys().join(", ")))?;
    let new = if cur.is_string() && !raw.starts_with('"') {
        serde_json::Value::String(raw.into())
    } else {
        serde_json::from_str(raw).unwrap_or_else(|_| serde_json::Value::String(raw.into()))
    };
    v[key] = new;
    let out: Settings = serde_json::from_value(v).map_err(|e| format!("{key}: wrong type ({e})"))?;
    out.validate()?;
    Ok(out)
}

/// Change only the keep-awake mode (the CLI and the app both use this).
pub fn set_keep_awake(store: &Store, mode: KeepAwake) -> Res<()> {
    save(store, &Settings { keep_awake: mode, ..load(store) })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::store::temp_store;

    fn d_is_safe() -> bool {
        let d = Settings::default();
        d.validate().is_ok() && d.temps().iter().all(|t| *t <= SAFE_LEVEL_C) && d.heat_limit_c > d.temp_levels[2]
    }

    #[test]
    fn defaults_when_missing_or_broken_and_round_trip() {
        let store = temp_store("config");
        assert_eq!(load(&store), Settings::default());
        set_keep_awake(&store, KeepAwake::Auto).unwrap();
        assert_eq!(load(&store).keep_awake, KeepAwake::Auto);
        std::fs::write(path(&store), b"{ not json").unwrap();
        assert_eq!(load(&store).keep_awake, KeepAwake::Off, "broken file: safe default");
        std::fs::write(path(&store), br#"{"keep_awake":"always_on","grace_s":999999}"#).unwrap();
        assert_eq!(load(&store).keep_awake, KeepAwake::Off, "out-of-range value: defaults");
        assert!(save(&store, &Settings { grace_s: GRACE_MAX_S + 1, ..Settings::default() }).is_err());
        let low = Settings { unplugged_cap: 10, ..Settings::default() };
        assert!(save(&store, &low).is_err(), "a 10 % cap needs --unsafe");
        save_unsafe(&store, &low).unwrap();
        assert_eq!(load(&store).unplugged_cap, 10, "an unsafe value the user confirmed is kept");
        set_keep_awake(&store, KeepAwake::Auto).unwrap(); // a confirmed value does not block other changes
        assert_eq!(load(&store).unplugged_cap, 10);
        assert!(save_unsafe(&store, &Settings { unplugged_cap: 0, ..Settings::default() }).is_err(), "0 % is never allowed");
        assert!(d_is_safe());
        assert!(save(&store, &Settings { temp_levels: [73.0, 70.0, 76.0], ..Settings::default() }).is_err(), "levels must rise");
        std::fs::write(path(&store), br#"{"keep_awake":"auto"}"#).unwrap();
        assert_eq!(load(&store).grace_s, 120, "fields added later get their defaults");
        std::fs::write(path(&store), br#"{"count_idle_colab":true}"#).unwrap();
        assert!(load(&store).count_idle_servers, "the old name carries over");

        let d = Settings::default();
        assert_eq!(with_key(&d, "lid_cap", "80").unwrap().lid_cap, 80);
        assert_eq!(with_key(&d, "keep_awake", "always_on").unwrap().keep_awake, KeepAwake::AlwaysOn);
        assert!(!with_key(&d, "thermal_throttling", "false").unwrap().thermal_throttling);
        assert_eq!(with_key(&d, "temp_levels", "[65,70,75]").unwrap().temp_levels, [65.0, 70.0, 75.0]);
        assert!(with_key(&d, "lid_cap", "0").is_err(), "hard limit");
        assert!(!d.colab_live_check && !d.count_idle_servers, "nothing contacts Google by default");
        assert!(with_key(&d, "colab_check_s", "14").is_err(), "never faster than 15 s");
        assert!(with_key(&d, "sound_volume", "50").is_err(), "sounds are gone");
        assert!(with_key(&d, "dark_volume", "101").is_err() && with_key(&d, "dark_sound", "muted").is_ok());
        assert_eq!(with_key(&d, "theme", "sunset").unwrap().theme, "sunset");
        assert!(with_key(&d, "own_themes", r##"{"a":{"base":"night","colors":{"page":"#12345é"}}}"##).is_err());
        assert!(with_key(&d, "lid_cap", "many").is_err(), "wrong type");
        assert!(with_key(&d, "nope", "1").is_err(), "unknown key");
        assert!(!with_key(&d, "lid_cap", "15").unwrap().unsafe_reasons(&d).is_empty(), "15 % needs --unsafe");
        assert!(save(&store, &Settings { temp_levels: [70.0, 73.0, SAFE_LEVEL_C + 2.0], ..Settings::default() }).is_err(), "a hot level needs --unsafe");
        let hot = Settings { temp_levels: [70.0, 73.0, 98.0], ..d.clone() };
        for (key, value, ok) in [("temp_levels", "[70,73,97]", true), ("temp_levels", "[70,73,80]", true), ("temp_levels", "[70,73,99]", false)] {
            assert_eq!(with_key(&hot, key, value).unwrap().unsafe_reasons(&hot).is_empty(), ok, "{key} {value}");
        }
        let second = std::time::Duration::from_secs(1);
        assert_eq!((d.pace(second), with_key(&d, "potato", "true").unwrap().pace(second)), (second, 3 * second));
        assert_eq!(get_key(&d, "grace_s").unwrap(), serde_json::json!(120));
    }

    #[test]
    fn context_windows_take_json_and_refuse_nonsense() {
        let d = Settings::default();
        assert!(d.context_windows.is_empty(), "no window size is guessed by default");
        let s = with_key(&d, "context_windows", r#"{"claude-opus-5": 1000000}"#).unwrap();
        assert_eq!(s.context_windows.get("claude-opus-5"), Some(&1_000_000));
        assert!(with_key(&d, "context_windows", r#"{"x": 5}"#).is_err(), "too small");
        assert!(with_key(&d, "context_windows", r#"{" ": 200000}"#).is_err(), "empty prefix");
        assert!(with_key(&d, "context_windows", "[1,2]").is_err(), "wrong type");
    }
}
