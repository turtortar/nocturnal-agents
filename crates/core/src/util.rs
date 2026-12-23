//! Small helpers: time, GUIDs, checksums, durable file writes. No dependencies beyond std + windows.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

pub type Res<T> = Result<T, String>;

/// The user's own folder; empty if Windows does not name one.
#[cfg(windows)]
pub fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default()
}

#[cfg(target_os = "linux")]
pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

pub const EXE: &str = std::env::consts::EXE_SUFFIX;

pub fn stem(name: &str) -> &str {
    if name.get(name.len().saturating_sub(4)..).is_some_and(|s| s.eq_ignore_ascii_case(".exe")) {
        return &name[..name.len() - 4];
    }
    name
}

#[cfg(target_os = "linux")]
pub fn local_clock() -> u64 {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&now, &mut tm) }.is_null() { return 0; }
    (tm.tm_hour * 3600 + tm.tm_min * 60 + tm.tm_sec) as u64
}

/// Seconds since midnight on this PC's wall clock.
#[cfg(windows)]
pub fn local_clock() -> u64 {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    u64::from(t.wHour) * 3600 + u64::from(t.wMinute) * 60 + u64::from(t.wSecond)
}

/// When an ISO time ending in "Z" ("2026-12-12T08:45:03.120Z") was. None if it is not one.
pub fn utc_time(s: &str) -> Option<SystemTime> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d, h, min, sec) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    if !s.ends_with('Z') {
        return None;
    }
    let secs = days_from_civil(y, m, d) * 86_400 + h * 3600 + min * 60 + sec;
    SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(u64::try_from(secs).ok()?))
}

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// `YYYY-MM-DDTHH:MM:SSZ` for a unix timestamp (UTC).
pub fn iso_utc(secs: u64) -> String {
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    let rem = secs % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Days since 1970-01-01 of a date, and back (Howard Hinnant's algorithms).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (153 * m + 2) / 5 + d - 1 - 719_468
}

pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, doy - (153 * mp + 2) / 5 + 1)
}

/// FNV-1a 64: a stable corruption check for the journal (not a security hash).
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Unique enough id for a run: time + pid.
pub fn new_run_id() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{nanos:x}-{:x}", std::process::id())
}

/// Write `bytes` to `path` durably: temp file, flush to disk, then an atomic write-through replace.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Res<()> {
    use std::io::Write;
    // Unique temp name per process and write: two writers (or threads) never share a temp file.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}-{n}.tmp", std::process::id()));
    let r = (|| {
        let mut f = std::fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
        f.write_all(bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        f.sync_all().map_err(|e| format!("flush {}: {e}", tmp.display()))?; // FlushFileBuffers
        drop(f);
        replace_file(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH): the rename is on disk when this returns.
#[cfg(windows)]
pub fn replace_file(from: &Path, to: &Path) -> Res<()> {
    use windows::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};
    use windows::core::HSTRING;
    let (f, t) = (HSTRING::from(from.as_os_str()), HSTRING::from(to.as_os_str()));
    unsafe { MoveFileExW(&f, &t, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) }
        .map_err(|e| format!("replace {} -> {}: {e}", from.display(), to.display()))
}

#[cfg(target_os = "linux")]
pub fn replace_file(from: &Path, to: &Path) -> Res<()> {
    std::fs::rename(from, to).map_err(|e| format!("replace {} -> {}: {e}", from.display(), to.display()))?;
    let parent = to.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::File::open(parent).and_then(|f| f.sync_all()).map_err(|e| format!("flush {}: {e}", parent.display()))
}

/// A GUID kept as a u128 so it is easy to compare, store and print.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Guid(pub u128);

impl Guid {
    pub const fn parse_const(s: &str) -> Guid {
        // Compile-time parser for the GUID constants below; input is trusted literal text.
        let b = s.as_bytes();
        let (mut v, mut i) = (0u128, 0);
        while i < b.len() {
            let c = b[i];
            let d = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                _ => 255,
            };
            if d != 255 {
                v = (v << 4) | d as u128;
            }
            i += 1;
        }
        Guid(v)
    }
    #[cfg(windows)]
    pub fn to_win(self) -> windows::core::GUID {
        windows::core::GUID::from_u128(self.0)
    }
    #[cfg(windows)]
    pub fn from_win(g: &windows::core::GUID) -> Guid {
        Guid(g.to_u128())
    }
}

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let h = format!("{:032x}", self.0);
        write!(f, "{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
    }
}
impl fmt::Debug for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
impl FromStr for Guid {
    type Err = String;
    fn from_str(s: &str) -> Res<Guid> {
        let hex: String = s.trim().trim_matches(|c| c == '{' || c == '}').chars().filter(|c| *c != '-').collect();
        if hex.len() != 32 {
            return Err(format!("not a GUID: {s}"));
        }
        u128::from_str_radix(&hex, 16).map(Guid).map_err(|_| format!("not a GUID: {s}"))
    }
}
impl serde::Serialize for Guid {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}
impl<'de> serde::Deserialize<'de> for Guid {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Guid, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn executable_stems() {
        assert_eq!(stem("Claude.EXE"), "Claude");
        assert_eq!(stem("éxe"), "éxe");
        assert_eq!(stem("claude"), "claude");
        assert_eq!(stem("a.exe.old"), "a.exe.old");
    }

    #[test]
    fn iso_dates() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(1_796_900_000), "2026-12-10T10:53:20Z");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn guid_round_trip() {
        let s = "381b4222-f694-41f0-9685-ff5bb260df2e";
        let g: Guid = s.parse().unwrap();
        assert_eq!(g.to_string(), s);
        assert_eq!(Guid::parse_const(s), g);
        #[cfg(windows)]
        assert_eq!(Guid::from_win(&g.to_win()), g);
        assert_eq!("{381B4222-F694-41F0-9685-FF5BB260DF2E}".parse::<Guid>().unwrap(), g);
        assert!("nope".parse::<Guid>().is_err());
    }
}
