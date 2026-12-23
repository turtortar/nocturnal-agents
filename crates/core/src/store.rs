//! The app's own data folder: write-ahead journal, change lock, run marker.
//! Everything the app changes on the system is recorded here *before* it is changed.

use crate::util::{Guid, Res, atomic_write, fnv1a64, now_unix, replace_file};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const JOURNAL_SCHEMA: u32 = 1;

#[derive(Clone, Debug)]
pub struct Store {
    pub root: PathBuf,
}

impl Store {
    /// `%LOCALAPPDATA%\Nocturnal Agents`.
    #[cfg(windows)]
    pub fn default_location() -> Res<Store> {
        let base = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
        Ok(Store { root: PathBuf::from(base).join("Nocturnal Agents") })
    }
    #[cfg(target_os = "linux")]
    pub fn default_location() -> Res<Store> {
        Ok(Store { root: xdg_dir("XDG_DATA_HOME", ".local/share").join("nocturnal-agents") })
    }
    fn folder(&self, name: &str) -> PathBuf {
        #[cfg(target_os = "linux")]
        if name == "config" && Self::default_location().is_ok_and(|s| s.root == self.root) {
            return xdg_dir("XDG_CONFIG_HOME", ".config").join("nocturnal-agents");
        }
        self.root.join(name)
    }
    pub fn dir(&self, name: &str) -> Res<PathBuf> {
        let d = self.folder(name);
        std::fs::create_dir_all(&d).map_err(|e| format!("create {}: {e}", d.display()))?;
        Ok(d)
    }
    /// Path inside a sub-folder, without creating anything (for read-only commands).
    pub fn path(&self, dir: &str, file: &str) -> PathBuf {
        self.folder(dir).join(file)
    }
    pub fn journal_path(&self) -> PathBuf {
        self.path("journal", "journal.json")
    }
    fn prev_path(&self) -> PathBuf {
        self.path("journal", "journal.prev.json")
    }
    pub fn last_path(&self) -> PathBuf {
        self.path("journal", "journal.last.json")
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::util::home().join(fallback))
}

// ---------------------------------------------------------------- journal

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Journal {
    pub schema: u32,
    pub run_id: String,
    pub created: u64,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub action: Action,
    pub state: StepState,
    pub at: u64,
    /// Which feature the step belongs to ("base" = the logon entry and the shared plan copy).
    /// Empty in journals written before groups existed (and omitted, so their checksum holds).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
}

/// `Planned` is written before the change runs; a crash leaves it Planned and restore treats it
/// as "may have happened". Every undo checks the live state first, so undoing twice is harmless.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Planned,
    Done,
    Reverted,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// HKCU registry string value. `old: None` means the value did not exist.
    SetRegValue { key: String, name: String, old: Option<String>, new: String },
    /// Copy of `source` named "Nocturnal Agents". `existing` lists every plan before the copy was
    /// made, so a copy whose GUID was never journaled (crash right after creation) is still found.
    DuplicatePlan { source: Guid, source_name: String, existing: Vec<Guid>, copy: Option<Guid> },
    /// A value written in the *copy* only (never in the user's plans). Kept for the record;
    /// it disappears when the copy is deleted.
    WriteSetting { scheme: Guid, subgroup: Guid, setting: Guid, ac: bool, old: u32, new: u32 },
    SetActivePlan { from: Guid, to: Guid },
    /// Priority class + efficiency mode of one process, identified by PID and start time.
    ProcessQos { pid: u32, created: u64, old: Qos, new: Qos },
}

/// A process's priority class and its power-throttling (EcoQoS) control/state masks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Qos {
    pub class: u32,
    pub throttle_control: u32,
    pub throttle_state: u32,
}

impl Journal {
    pub fn new(run_id: String) -> Journal {
        Journal { schema: JOURNAL_SCHEMA, run_id, created: now_unix(), steps: Vec::new() }
    }
    pub fn pending(&self) -> usize {
        self.steps.iter().filter(|s| s.state != StepState::Reverted).count()
    }
    /// The temporary "Nocturnal Agents" plan this journal created and has not undone, if any.
    pub fn copy_plan(&self) -> Option<Guid> {
        self.steps.iter().filter(|s| s.state != StepState::Reverted).find_map(|s| match &s.action {
            Action::DuplicatePlan { copy, .. } => *copy,
            _ => None,
        })
    }
    /// A feature group with at least one step that is not undone.
    pub fn group_active(&self, group: &str) -> bool {
        self.steps.iter().any(|s| s.group == group && s.state != StepState::Reverted)
    }
    /// The plan that was active before the app changed it, if a change to the plan is not undone.
    /// (A copy can come from another plan than the one that was active: the quiet plan in the dark.)
    pub fn original_plan(&self) -> Option<Guid> {
        let live = || self.steps.iter().filter(|s| s.state != StepState::Reverted);
        let from = live().find_map(|s| if let Action::SetActivePlan { from, .. } = &s.action { Some(*from) } else { None });
        from.or_else(|| self.copy_source())
    }
    /// The plan the temporary one was copied from.
    pub fn copy_source(&self) -> Option<Guid> {
        self.steps.iter().filter(|s| s.state != StepState::Reverted).find_map(|s| if let Action::DuplicatePlan { source, .. } = &s.action { Some(*source) } else { None })
    }
}

#[derive(Serialize, Deserialize)]
struct JournalFile {
    checksum: String,
    journal: Journal,
}

#[derive(Debug, PartialEq)]
pub enum JournalState {
    /// No journal, or every step reverted.
    Clean(Option<Journal>),
    Dirty(Journal),
    /// Both journal.json and journal.prev.json are unreadable.
    Corrupt(String),
}

fn encode(j: &Journal) -> Res<Vec<u8>> {
    let body = serde_json::to_vec(j).map_err(|e| e.to_string())?;
    let file = JournalFile { checksum: format!("{:016x}", fnv1a64(&body)), journal: j.clone() };
    serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())
}

fn decode(bytes: &[u8]) -> Res<Journal> {
    let file: JournalFile = serde_json::from_slice(bytes).map_err(|e| format!("unreadable: {e}"))?;
    let body = serde_json::to_vec(&file.journal).map_err(|e| e.to_string())?;
    if format!("{:016x}", fnv1a64(&body)) != file.checksum {
        return Err("checksum mismatch".into());
    }
    if file.journal.schema != JOURNAL_SCHEMA {
        return Err(format!("unknown journal schema {}", file.journal.schema));
    }
    Ok(file.journal)
}

/// Read a file, retrying briefly on I/O errors other than "not found": a reader that is not
/// holding the change lock can hit the instant in which a writer replaces the file.
fn read_retry(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    let mut last = None;
    for _ in 0..10 {
        match std::fs::read(path) {
            Ok(b) => return Ok(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(e),
            Err(e) => last = Some(e),
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("read failed")))
}

fn read_decode(path: &std::path::Path) -> Option<Res<Journal>> {
    match read_retry(path) {
        Ok(b) => Some(decode(&b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => Some(Err(format!("read: {e}"))),
    }
}

/// Read the journal. A damaged or missing journal.json falls back to journal.prev.json (one step
/// older: restore then also undoes the step whose record was lost, which is safe because undo
/// checks the live state). Only when neither file exists is the state clean.
pub fn load_journal(store: &Store) -> JournalState {
    let j = match (read_decode(&store.journal_path()), read_decode(&store.prev_path())) {
        (None, None) => return JournalState::Clean(None),
        (Some(Ok(j)), _) | (_, Some(Ok(j))) => j,
        (main, prev) => {
            let show = |r: Option<Res<Journal>>| match r {
                None => "missing".to_string(),
                Some(Err(e)) => e,
                Some(Ok(_)) => "ok".to_string(),
            };
            return JournalState::Corrupt(format!("journal.json: {}; journal.prev.json: {}", show(main), show(prev)));
        }
    };
    if j.pending() == 0 { JournalState::Clean(Some(j)) } else { JournalState::Dirty(j) }
}

/// Save: keep the current file as journal.prev.json, then durably replace journal.json.
/// The backup is only ever a readable journal of the *same* run; a finished journal of an older
/// run must never become the fallback for a new one (it would read as "clean").
pub fn save_journal(store: &Store, j: &Journal) -> Res<()> {
    store.dir("journal")?;
    let (main, prev) = (store.journal_path(), store.prev_path());
    // A backup is only worth keeping if it is this run's and still has active steps; a finished
    // journal (of any run) must never become the fallback, because it would read as "clean".
    let useful = |old: &Journal| old.run_id == j.run_id && old.pending() > 0;
    match read_retry(&main) {
        Ok(cur) => match decode(&cur) {
            Ok(old) if useful(&old) => atomic_write(&prev, &cur)?,
            Ok(_) => remove_if_exists(&prev)?,
            Err(_) => {} // damaged: keep the existing backup
        },
        // Missing: the backup may be the only record left (load_journal falls back to it), so it
        // stays unless it is finished or belongs to another run.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(Ok(old)) = read_decode(&prev)
                && !useful(&old)
            {
                remove_if_exists(&prev)?;
            }
        }
        Err(e) => return Err(format!("read {}: {e}", main.display())),
    }
    atomic_write(&main, &encode(j)?)
}

fn remove_if_exists(p: &std::path::Path) -> Res<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("remove {}: {e}", p.display())),
        _ => Ok(()),
    }
}

/// After a complete restore: journal.json becomes journal.last.json (kept for `journal show`).
/// Order matters: prev is removed first, so a crash in between still leaves an all-reverted journal.
pub fn archive_journal(store: &Store) -> Res<()> {
    remove_if_exists(&store.prev_path())?;
    let main = store.journal_path();
    if main.exists() {
        replace_file(&main, &store.last_path())?;
    }
    Ok(())
}

/// Move unreadable journal files aside (kept as evidence) so the state becomes clean.
pub fn quarantine_journal(store: &Store) -> Res<Vec<PathBuf>> {
    let mut moved = Vec::new();
    for p in [store.journal_path(), store.prev_path()] {
        if p.exists() {
            let to = p.with_extension(format!("corrupt-{}.json", now_unix()));
            replace_file(&p, &to)?;
            moved.push(to);
        }
    }
    Ok(moved)
}

// ---------------------------------------------------------------- change lock

/// Held for the whole duration of a change. Opened with share mode 0, so Windows itself refuses a
/// second holder and releases it automatically if the holder crashes (no stale PID files).
#[derive(Debug)]
pub struct ChangeLock {
    _file: std::fs::File,
}

#[derive(Debug, PartialEq)]
pub enum LockError {
    Busy,
    Io(String),
}

pub fn acquire_lock(store: &Store, wait: Duration) -> Result<ChangeLock, LockError> {
    lock_file(&store.dir("state").map_err(LockError::Io)?.join("change.lock"), wait)
}

pub fn lock_file(path: &std::path::Path, wait: Duration) -> Result<ChangeLock, LockError> {
    #[cfg(windows)]
    use std::os::windows::fs::OpenOptionsExt;
    let start = Instant::now();
    let mut delay = Duration::from_millis(50);
    loop {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)]
        options.share_mode(0);
        let result = match options.open(path) {
            #[cfg(windows)]
            Ok(f) => Ok(f),
            #[cfg(windows)]
            Err(e) if e.raw_os_error() == Some(32) => Err(LockError::Busy),
            #[cfg(target_os = "linux")]
            Ok(f) => match f.try_lock() {
                Ok(()) => Ok(f),
                Err(std::fs::TryLockError::WouldBlock) => Err(LockError::Busy),
                Err(e) => Err(LockError::Io(format!("lock {}: {e}", path.display()))),
            },
            Err(e) => Err(LockError::Io(format!("open {}: {e}", path.display()))),
        };
        match result {
            Ok(f) => return Ok(ChangeLock { _file: f }),
            Err(LockError::Busy) => {
                if start.elapsed() >= wait {
                    return Err(LockError::Busy);
                }
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_secs(2));
            }
            Err(e) => return Err(e),
        }
    }
}

// ---------------------------------------------------------------- wake timer

// ---------------------------------------------------------------- run marker

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Active,
    Clean,
}

/// `state\run.json`: written by the app before its first change, set to Clean only after it has
/// restored everything on exit. Anything else means the app died without cleaning up.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunMarker {
    pub run_id: String,
    pub pid: u32,
    pub created: u64,
    pub state: RunState,
    pub watchdog_pid: Option<u32>,
    /// Start time of the watchdog, so a reused PID is not mistaken for it.
    #[serde(default)]
    pub watchdog_created: Option<u64>,
}

pub fn read_run_marker(store: &Store) -> Option<RunMarker> {
    let b = std::fs::read(store.path("state", "run.json")).ok()?;
    serde_json::from_slice(&b).ok()
}

pub fn write_run_marker(store: &Store, m: &RunMarker) -> Res<()> {
    let p = store.dir("state")?.join("run.json");
    atomic_write(&p, &serde_json::to_vec_pretty(m).map_err(|e| e.to_string())?)
}

/// The plan that was active when the app last made a change (fallback for restore --force).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LastOriginal {
    pub guid: Guid,
    pub name: String,
}

pub fn read_last_original(store: &Store) -> Option<LastOriginal> {
    serde_json::from_slice(&std::fs::read(store.path("state", "last_original_plan.json")).ok()?).ok()
}

pub fn write_last_original(store: &Store, v: &LastOriginal) -> Res<()> {
    let p = store.dir("state")?.join("last_original_plan.json");
    atomic_write(&p, &serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?)
}

/// Read a journal file (current or archived) for display.
pub fn read_journal_file(path: &std::path::Path) -> Res<Journal> {
    decode(&std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?)
}

/// True if a journal file exists but cannot be read at all (held by another program), as opposed
/// to readable-but-damaged. Restore --force must not quarantine a journal it simply cannot open.
pub fn journal_files_locked(store: &Store) -> bool {
    [store.journal_path(), store.prev_path()]
        .iter()
        .any(|p| matches!(read_retry(p), Err(e) if e.kind() != std::io::ErrorKind::NotFound))
}

/// Test helper: a fresh, empty store in the temp folder.
#[cfg(test)]
pub fn temp_store(tag: &str) -> Store {
    let root = std::env::temp_dir().join(format!("nocturnal-test-{tag}-{}", crate::util::new_run_id()));
    let _ = std::fs::remove_dir_all(&root);
    Store { root }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sample() -> Journal {
        let mut j = Journal::new("run1".into());
        j.steps.push(Step {
            action: Action::SetRegValue { key: "K".into(), name: "N".into(), old: None, new: "v".into() },
            state: StepState::Done,
            at: 1,
            group: String::new(),
        });
        j
    }

    #[test]
    fn save_load_and_fallback_to_prev() {
        let s = temp_store("journal");
        assert_eq!(load_journal(&s), JournalState::Clean(None));
        let mut j = sample();
        save_journal(&s, &j).unwrap();
        assert_eq!(load_journal(&s), JournalState::Dirty(j.clone()));

        j.steps[0].state = StepState::Reverted;
        save_journal(&s, &j).unwrap();
        assert_eq!(load_journal(&s), JournalState::Clean(Some(j.clone())));

        // Half-written journal.json: falls back to prev (the dirty one), never to "clean".
        std::fs::write(s.journal_path(), b"{\"checksum\": \"00").unwrap();
        assert!(matches!(load_journal(&s), JournalState::Dirty(_)));

        // Tampered body with a stale checksum is rejected too.
        let mut tampered = String::from_utf8(encode(&j).unwrap()).unwrap();
        tampered = tampered.replace("\"N\"", "\"X\"");
        std::fs::write(s.journal_path(), tampered).unwrap();
        assert!(matches!(load_journal(&s), JournalState::Dirty(_)));

        // Both damaged: corrupt.
        std::fs::write(s.prev_path(), b"garbage").unwrap();
        assert!(matches!(load_journal(&s), JournalState::Corrupt(_)));
        let moved = quarantine_journal(&s).unwrap();
        assert_eq!(moved.len(), 2);
        assert_eq!(load_journal(&s), JournalState::Clean(None));
    }

    #[test]
    fn backup_is_only_an_active_journal_of_the_same_run() {
        let s = temp_store("backup");
        let mut done = sample();
        done.steps[0].state = StepState::Reverted;
        save_journal(&s, &done).unwrap(); // finished journal of run1, never archived
        save_journal(&s, &sample()).unwrap(); // run1 starts again: its finished journal must not be the backup
        std::fs::write(s.journal_path(), b"garbage").unwrap();
        assert!(matches!(load_journal(&s), JournalState::Corrupt(_)), "must not fall back to a finished journal");
    }

    #[test]
    fn archive_keeps_last() {
        let s = temp_store("archive");
        let mut j = sample();
        j.steps[0].state = StepState::Reverted;
        save_journal(&s, &j).unwrap();
        archive_journal(&s).unwrap();
        assert_eq!(load_journal(&s), JournalState::Clean(None));
        assert!(s.last_path().exists());
    }

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let s = temp_store("lock");
        let held = acquire_lock(&s, Duration::ZERO).unwrap();
        assert_eq!(acquire_lock(&s, Duration::from_millis(120)).unwrap_err(), LockError::Busy);
        drop(held);
        assert!(acquire_lock(&s, Duration::ZERO).is_ok());
    }
}
