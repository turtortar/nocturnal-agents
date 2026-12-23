//! `logs\YYYY-MM-DD.log`, one JSON object per line. Only warnings, errors, dangers, guard blocks
//! and audit lines of state-changing commands. Never prompt contents or secrets: callers pass
//! short fixed event names and details they build themselves.

use crate::store::Store;
use crate::util::{iso_utc, now_unix};

#[derive(Clone, Copy, Debug)]
pub enum Level {
    Warn,
    Error,
    Danger,
    Guard,
    Audit,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Warn => "warn",
            Level::Error => "error",
            Level::Danger => "danger",
            Level::Guard => "guard",
            Level::Audit => "audit",
        }
    }
}

/// Best effort: logging must never break the caller, so failures are ignored.
pub fn log(store: &Store, level: Level, event: &str, detail: &str) {
    use std::io::Write;
    let Ok(dir) = store.dir("logs") else { return };
    let ts = iso_utc(now_unix());
    let line = serde_json::json!({ "ts": ts, "level": level.as_str(), "event": event, "detail": detail, "pid": std::process::id() });
    let file = dir.join(format!("{}.log", &ts[..10]));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = f.write_all(format!("{line}\n").as_bytes()); // one write per line: no interleaving
    }
}

/// Delete log files created more than `days` days ago (7 days from creation, by
/// default). Only the app's own `YYYY-MM-DD.log` files are touched. Returns the names deleted
/// (or, with `dry`, that would be).
pub fn prune(store: &Store, days: u32, now: std::time::SystemTime, dry: bool) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(store.path("logs", "")) else { return Vec::new() };
    let max_age = std::time::Duration::from_secs(u64::from(days) * 86_400);
    let mut out = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let ours = name.len() == 14 && name.ends_with(".log") && name[..10].bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() });
        if !ours {
            continue;
        }
        #[cfg(windows)]
        let created = e.metadata().and_then(|m| m.created()).ok();
        #[cfg(target_os = "linux")]
        let created = e.metadata().and_then(|m| m.created().or_else(|_| m.modified())).ok();
        if created.is_some_and(|c| now.duration_since(c).is_ok_and(|age| age > max_age)) {
            if !dry && std::fs::remove_file(e.path()).is_err() {
                continue;
            }
            out.push(name);
        }
    }
    out.sort();
    out
}

fn rank(level: &str) -> u8 {
    match level {
        "warn" => 1,
        "error" => 2,
        "danger" => 3,
        _ => 0, // guard, audit
    }
}

/// `1h`, `30m`, `2d`, `90s`.
pub fn parse_since(s: &str) -> Option<std::time::Duration> {
    let (n, unit) = s.split_at_checked(s.len().checked_sub(1)?)?;
    let factor = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return None,
    };
    n.parse::<u64>().ok()?.checked_mul(factor).map(std::time::Duration::from_secs)
}

/// The newest `max` log lines, oldest first. `min_level` keeps warn/error/danger at or above it
/// (guard and audit lines only without a level filter), "guard" only the guard's; `since` keeps recent lines only.
pub fn tail(store: &Store, min_level: Option<&str>, since: Option<std::time::Duration>, max: usize) -> Vec<serde_json::Value> {
    let Ok(rd) = std::fs::read_dir(store.path("logs", "")) else { return Vec::new() };
    let mut files: Vec<std::path::PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "log")).collect();
    files.sort();
    let cutoff = since.map(|d| iso_utc(now_unix().saturating_sub(d.as_secs())));
    let mut out = Vec::new();
    for f in files.iter().rev().filter(|_| max > 0) {
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        for line in text.lines().rev() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let level = v["level"].as_str().unwrap_or("");
            if min_level.is_some_and(|m| if m == "guard" { level != m } else { rank(level) < rank(m).max(1) }) {
                continue;
            }
            if let Some(c) = &cutoff
                && v["ts"].as_str().unwrap_or("") < c.as_str()
            {
                continue;
            }
            out.push(v);
            if out.len() >= max {
                out.reverse();
                return out;
            }
        }
    }
    out.reverse();
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::store::temp_store;

    #[test]
    fn tail_filters_by_level_and_prune_keeps_recent_and_foreign_files() {
        let store = temp_store("logs");
        log(&store, Level::Audit, "a", "x");
        log(&store, Level::Warn, "w", "x");
        log(&store, Level::Danger, "d", "x");
        assert_eq!(tail(&store, None, None, 10).len(), 3);
        let w: Vec<_> = tail(&store, Some("warn"), None, 10).into_iter().map(|v| v["event"].as_str().unwrap().to_string()).collect();
        assert_eq!(w, vec!["w", "d"], "audit lines are not warnings");
        assert_eq!(tail(&store, Some("danger"), None, 10).len(), 1);
        assert_eq!(tail(&store, None, None, 2).len(), 2);
        assert_eq!(tail(&store, None, Some(std::time::Duration::from_secs(3600)), 10).len(), 3);

        std::fs::write(store.path("logs", "notes.txt"), b"keep me").unwrap();
        let now = std::time::SystemTime::now();
        assert!(prune(&store, 7, now, false).is_empty(), "today's log stays");
        let later = now + std::time::Duration::from_secs(8 * 86_400);
        assert_eq!(prune(&store, 7, later, true).len(), 1, "dry run lists it");
        assert_eq!(prune(&store, 7, later, false).len(), 1);
        assert!(tail(&store, None, None, 10).is_empty());
        assert!(store.path("logs", "notes.txt").exists(), "only the app's own log files are deleted");
        assert_eq!(parse_since("90m"), Some(std::time::Duration::from_secs(5400)));
        assert_eq!(parse_since("x"), None);
        assert_eq!((parse_since(""), parse_since("1é"), parse_since("999999999999999999d")), (None, None, None), "never a crash");
        assert!(tail(&store, None, None, 0).is_empty());
    }
}
