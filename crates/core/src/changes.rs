//! Making and undoing system changes. Rules:
//! - never edit an existing power plan: work in a copy named "Nocturnal Agents";
//! - journal every step before it runs;
//! - every undo looks at the live state first, so restore is idempotent and also safe for steps
//!   that were planned but may not have run (crash mid-change).

use crate::log::{Level, log};
use crate::store::{
    Qos, ChangeLock, RunState, journal_files_locked, read_run_marker, write_run_marker,
    Action, Journal, JournalState, LastOriginal, LockError, Step, StepState, Store, acquire_lock, archive_journal,
    load_journal, quarantine_journal, read_last_original, save_journal, write_last_original,
};
use crate::sys::System;
use crate::util::{Guid, Res, new_run_id, now_unix};
use std::time::Duration;

pub const PLAN_NAME: &str = "Nocturnal Agents";
#[cfg(windows)]
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(target_os = "linux")]
pub const RUN_KEY: &str = "autostart";
pub const RESTORE_VALUE: &str = "NocturnalAgentsRestore";
pub const GPU_KEY: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
pub const GPU_POWER_SAVING: &str = "GpuPreference=1;";
/// Windows' built-in Balanced plan: the last-resort target when the original plan is gone.
pub const BALANCED: Guid = Guid::parse_const("381b4222-f694-41f0-9685-ff5bb260df2e");

pub const SUB_BUTTONS: Guid = Guid::parse_const("4f971e89-eebd-4455-a8de-9e59040e7347");
pub const LIDACTION: Guid = Guid::parse_const("5ca83367-6e45-459f-a27b-476b1d01c936");
pub const SUB_SLEEP: Guid = Guid::parse_const("238c9fa8-0aad-41ed-83f4-97be242c8f20");
pub const STANDBYIDLE: Guid = Guid::parse_const("29f6c1db-86da-48c5-9fdb-f2b67b1f44da");
pub const SUB_PROCESSOR: Guid = Guid::parse_const("54533251-82be-4824-96c1-47b60b740d00");
pub const PROCTHROTTLEMAX: Guid = Guid::parse_const("bc5038f7-23e0-4960-96da-33abaf5935ec");
pub const PROCTHROTTLEMAX1: Guid = Guid::parse_const("bc5038f7-23e0-4960-96da-33abaf5935ed");
pub const PERFBOOSTMODE: Guid = Guid::parse_const("be337238-0d82-4146-a960-4f3749d470c7");

/// Windows' own quiet plan. Many laptops do not show it.
pub const POWER_SAVER: Guid = Guid::parse_const("a1841308-3541-4fab-bc81-f71556f20b4a");

/// How long a change waits for another change to finish before giving up ("busy, retry").
pub const LOCK_WAIT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct SettingChange {
    pub subgroup: Guid,
    pub setting: Guid,
    pub ac: Option<u32>,
    pub dc: Option<u32>,
}

/// One feature's set of changes. Several groups of the same app run can be
/// on at once; they share the logon entry and the plan copy (group "base"), which exist while any
/// group needs them.
#[derive(Clone, Debug, Default)]
pub struct ChangeRequest {
    /// Feature name, e.g. "keep_awake" or "dim"; empty = "keep_awake".
    pub group: String,
    /// Settings written in the shared plan copy (made and activated if needed).
    pub settings: Vec<SettingChange>,
    /// Executables to pin to the power-saving GPU.
    pub gpu_pref_exes: Vec<String>,
    /// Command for `HKCU\...\Run\NocturnalAgentsRestore`.
    pub logon_restore_cmd: String,
    /// The app run making the change (becomes journal.run_id); empty = generate one.
    pub run_id: String,
}

pub const GROUP_BASE: &str = "base";
/// The temporary plan is a copy of the user's quiet plan (screen off or lid shut), see `base_plan`.
pub const GROUP_DARK: &str = "dark_plan";
pub const GROUP_KEEP_AWAKE: &str = "keep_awake";
pub const GROUP_DIM: &str = "dim";
/// The app's own executable pinned to the power-saving GPU for the whole run.
pub const GROUP_GPU_APP: &str = "gpu_app";
/// Optional: the Antigravity IDE pinned too (user setting, off by default).
pub const GROUP_GPU_AGENTS: &str = "gpu_agents";
/// CPU caps and turbo boost in the plan copy (thermal governor, unplugged cap).
pub const GROUP_CAPS: &str = "caps";
/// Lower priority + efficiency mode of agent processes (governor levels 2 and 3).
pub const GROUP_PRIORITY: &str = "priority";

pub const PRIORITY_BELOW_NORMAL: u32 = 0x4000;
pub const PRIORITY_IDLE: u32 = 0x40;
/// EcoQoS on: power-throttling control and state both set for execution speed.
pub fn qos(class: u32) -> Qos {
    Qos { class, throttle_control: 1, throttle_state: 1 }
}

pub const SUB_VIDEO: Guid = Guid::parse_const("7516b95f-f776-4464-8c53-06167f40cc99");
pub const VIDEONORMALLEVEL: Guid = Guid::parse_const("aded5e82-b909-4619-9949-f5d71dac0bcb");

/// The keep-awake change set: in a copy of the active plan, closing the lid
/// does nothing and idle sleep is off. Nothing else is touched. The logon entry runs the app's
/// `--restore` next to the given executable folder.
pub fn keep_awake_request(exe_dir: &std::path::Path, run_id: String) -> ChangeRequest {
    let s = |subgroup, setting| SettingChange { subgroup, setting, ac: Some(0), dc: Some(0) };
    ChangeRequest {
        group: GROUP_KEEP_AWAKE.into(),
        settings: vec![s(SUB_BUTTONS, LIDACTION), s(SUB_SLEEP, STANDBYIDLE)],
        gpu_pref_exes: Vec::new(),
        logon_restore_cmd: logon_cmd(exe_dir),
        run_id,
    }
}

/// Dim screen-off: brightness 0, set **in the copy** only. Windows keeps the
/// brightness inside the active plan, so changing it directly would edit the user's plan.
pub fn dim_request(exe_dir: &std::path::Path, run_id: String) -> ChangeRequest {
    ChangeRequest {
        group: GROUP_DIM.into(),
        settings: vec![SettingChange { subgroup: SUB_VIDEO, setting: VIDEONORMALLEVEL, ac: Some(0), dc: Some(0) }],
        gpu_pref_exes: Vec::new(),
        logon_restore_cmd: logon_cmd(exe_dir),
        run_id,
    }
}

/// Per-app GPU preference "power saving" (HKCU only; no plan copy is made for it).
pub fn gpu_request(exe_dir: &std::path::Path, run_id: String, group: &str, exes: Vec<String>) -> ChangeRequest {
    ChangeRequest { group: group.into(), settings: Vec::new(), gpu_pref_exes: exes, logon_restore_cmd: logon_cmd(exe_dir), run_id }
}

/// CPU maximum processor state (both core classes, AC and battery) and, optionally, turbo boost
/// off, in the plan copy only.
pub fn caps_request(exe_dir: &std::path::Path, run_id: String, cap: u32, boost_off: bool) -> ChangeRequest {
    let s = |setting, v| SettingChange { subgroup: SUB_PROCESSOR, setting, ac: Some(v), dc: Some(v) };
    let mut settings = vec![s(PROCTHROTTLEMAX, cap), s(PROCTHROTTLEMAX1, cap)];
    if boost_off {
        settings.push(s(PERFBOOSTMODE, 0));
    }
    ChangeRequest { group: GROUP_CAPS.into(), settings, gpu_pref_exes: Vec::new(), logon_restore_cmd: logon_cmd(exe_dir), run_id }
}

fn logon_cmd(exe_dir: &std::path::Path) -> String {
    format!("\"{}\" --restore --quiet", exe_dir.join(format!("nocturnal-agents{}", crate::util::EXE)).display())
}

fn lock_err(e: LockError) -> String {
    match e {
        LockError::Busy => "LOCKED_RETRY: another change is in progress; retry shortly".into(),
        LockError::Io(e) => e,
    }
}

/// Journal the step (Planned), run it, then mark it Done. A crash in between leaves it Planned.
fn step<T>(store: &Store, j: &mut Journal, group: &str, action: Action, run: impl FnOnce(&mut Action) -> Res<T>) -> Res<T> {
    j.steps.push(Step { action, state: StepState::Planned, at: now_unix(), group: group.into() });
    save_journal(store, j)?; // on record before it happens
    let Some(s) = j.steps.last_mut() else { return Err("journal step vanished".into()) };
    let out = run(&mut s.action)?;
    s.state = StepState::Done;
    save_journal(store, j)?;
    Ok(out)
}

/// The journal of this run, or a new one.
fn open_journal(store: &Store, run_id: String) -> Res<Journal> {
    Ok(match load_journal(store) {
        // A finished journal that was never archived is archived first, so it can never be mixed
        // up with (or become the backup of) the new one.
        JournalState::Clean(Some(_)) => {
            archive_journal(store)?;
            Journal::new(run_id)
        }
        JournalState::Clean(None) => Journal::new(run_id),
        JournalState::Dirty(j) if j.run_id == run_id => j, // another group of this run is on
        JournalState::Dirty(_) => return Err("previous changes are still active; restore first".into()),
        JournalState::Corrupt(e) => return Err(format!("journal unreadable ({e}); run restore --force")),
    })
}

/// The logon restore entry first, so it is removed last (restore runs in reverse). The value is the
/// app's own, so `old` is always "absent": a leftover from an earlier crash is not kept.
fn logon_entry(sys: &dyn System, store: &Store, j: &mut Journal, cmd: &str) -> Res<()> {
    let has = j.steps.iter().any(|s| s.state != StepState::Reverted && matches!(&s.action, Action::SetRegValue { key, name, .. } if key == RUN_KEY && name == RESTORE_VALUE));
    if has {
        return Ok(());
    }
    step(store, j, GROUP_BASE, Action::SetRegValue { key: RUN_KEY.into(), name: RESTORE_VALUE.into(), old: None, new: cmd.into() }, |_| sys.reg_set(RUN_KEY, RESTORE_VALUE, cmd))
}

/// Copy a plan and name the copy (one step).
fn copy_step(sys: &dyn System, store: &Store, j: &mut Journal, group: &str, source: Guid, source_name: &str, existing: Vec<Guid>) -> Res<Guid> {
    let a = Action::DuplicatePlan { source, source_name: source_name.into(), existing, copy: None };
    step(store, j, group, a, |a| {
        let c = sys.duplicate_scheme(source)?;
        if let Action::DuplicatePlan { copy, .. } = a {
            *copy = Some(c);
        }
        sys.set_scheme_name(c, PLAN_NAME)?;
        Ok(c)
    })
}

/// The user's plans. `light`: the plan they chose as the usual one; it becomes the
/// active plan for good, as if chosen in Windows. None = whatever is the usual one now. `dark`: the
/// plan for now, while the screen is off or the lid is shut; None = it is light. A plan that does not
/// exist is ignored.
///
/// The dark plan is never activated itself: a copy of it is, journaled like every change, so closing
/// the app, a crash or a restart brings the usual plan back. If other groups have settings in the
/// temporary plan (the lid does nothing, processor limits), the new copy gets them before it becomes
/// active: there is no moment in which shutting the lid would send the PC to sleep.
pub fn base_plan(sys: &dyn System, store: &Store, run_id: &str, exe_dir: &std::path::Path, light: Option<Guid>, dark: Option<Guid>) -> Res<()> {
    let lock = acquire_lock(store, LOCK_WAIT).map_err(lock_err)?;
    let mut j = open_journal(store, run_id.into())?;
    let active = sys.active_scheme()?;
    let schemes = sys.schemes()?;
    let name = |g: Guid| schemes.iter().find(|(s, n)| *s == g && n != PLAN_NAME).map(|(_, n)| n.clone());
    let copy = j.copy_plan();
    if copy.is_some_and(|c| c != active) {
        return Err("the temporary plan is no longer active (another program switched plans)".into());
    }
    if copy.is_none() && name(active).is_none() {
        return Err("the active plan is already a Nocturnal Agents copy; run restore --force first".into());
    }
    let usual = light.filter(|g| name(*g).is_some()).or_else(|| copy.and_then(|_| j.original_plan())).unwrap_or(active);
    let dark = dark.filter(|g| name(*g).is_some() && *g != usual);
    if copy.is_none() && dark.is_none() {
        return if active == usual { Ok(()) } else { sys.set_active_scheme(usual) };
    }
    // From here on a restore goes to the plan chosen last.
    let mut moved = false;
    for s in j.steps.iter_mut().filter(|s| s.state != StepState::Reverted) {
        if let Action::SetActivePlan { from, .. } = &mut s.action
            && *from != usual
        {
            (*from, moved) = (usual, true);
        }
    }
    if moved {
        save_journal(store, &j)?;
    }
    let held = j.steps.iter().any(|s| s.state != StepState::Reverted && matches!(s.action, Action::WriteSetting { .. }));
    if dark.is_none() && !held {
        return revert_group_locked(sys, store, GROUP_DARK, &lock).map(|_| ());
    }
    let source = dark.unwrap_or(usual);
    if copy.is_some() && j.copy_source() == Some(source) && j.group_active(GROUP_DARK) == dark.is_some() {
        return Ok(());
    }
    if let Some(n) = name(usual) {
        write_last_original(store, &LastOriginal { guid: usual, name: n })?;
    }
    let before = j.steps.len();
    let done = swap_copy(sys, store, &mut j, exe_dir, usual, source, &name(source).unwrap_or_default(), &schemes, dark.is_some());
    if let Err(e) = done {
        log(store, Level::Error, "plan_change_failed", &e);
        // What was added is undone; the old copy, if any, is still the active one.
        let mut r = Report::default();
        for i in (before..j.steps.len()).rev() {
            let a = j.steps[i].action.clone();
            let back = match &a {
                Action::SetActivePlan { to, .. } if copy.is_some() && sys.active_scheme()? == *to => copy.map_or(Ok(()), |c| sys.set_active_scheme(c)),
                a => undo(sys, a, Some(copy.unwrap_or(usual)), false, &mut r),
            };
            back.map_err(|b| format!("{e}; undoing it also failed: {b}"))?;
            j.steps.truncate(i);
            if j.steps.is_empty() { archive_journal(store)? } else { save_journal(store, &j)? }
        }
        return Err(e);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)] // one caller
fn swap_copy(sys: &dyn System, store: &Store, j: &mut Journal, exe_dir: &std::path::Path, usual: Guid, source: Guid, source_name: &str, schemes: &[(Guid, String)], dark: bool) -> Res<()> {
    let group = if dark { GROUP_DARK } else { GROUP_BASE };
    let old = j.copy_plan();
    logon_entry(sys, store, j, &logon_cmd(exe_dir))?;
    let new = copy_step(sys, store, j, group, source, source_name, schemes.iter().map(|(g, _)| *g).collect())?;
    let carried: Vec<Step> = j.steps.iter().filter(|s| s.state == StepState::Done && matches!(s.action, Action::WriteSetting { .. })).cloned().collect();
    for s in carried {
        let Action::WriteSetting { subgroup, setting, ac, new: value, .. } = s.action else { continue };
        let before = sys.read_setting(new, subgroup, setting, ac)?;
        let a = Action::WriteSetting { scheme: new, subgroup, setting, ac, old: before, new: value };
        step(store, j, &s.group, a, |_| sys.write_setting(new, subgroup, setting, ac, value))?;
    }
    step(store, j, group, Action::SetActivePlan { from: usual, to: new }, |_| sys.set_active_scheme(new))?;
    let Some(old) = old else { return Ok(()) };
    // The old copy has no use any more. If it cannot be deleted, the next restore sweeps it away by its name.
    let all = j.steps.clone();
    j.steps.retain(|s| !match &s.action {
        Action::DuplicatePlan { copy, .. } => *copy == Some(old),
        Action::SetActivePlan { to, .. } => *to == old,
        Action::WriteSetting { scheme, .. } => *scheme == old,
        _ => false,
    });
    if let Err(e) = save_journal(store, j) {
        j.steps = all; // not on record: the caller goes back to the old copy
        return Err(e);
    }
    if let Err(e) = sys.delete_scheme(old) {
        log(store, Level::Warn, "old_copy_not_deleted", &e);
    }
    Ok(())
}

/// Apply one group. Refuses if changes of another run are still active, or if the group is
/// already on. On any error this group's changes (and the shared base, if nothing else uses it)
/// are undone before returning, without ever releasing the change lock.
pub fn apply(sys: &dyn System, store: &Store, req: &ChangeRequest) -> Res<()> {
    let lock = acquire_lock(store, LOCK_WAIT).map_err(lock_err)?;
    let run_id = if req.run_id.is_empty() { new_run_id() } else { req.run_id.clone() };
    let group = if req.group.is_empty() { GROUP_KEEP_AWAKE } else { req.group.as_str() };
    let mut j = open_journal(store, run_id)?;
    if j.group_active(group) {
        return Err(format!("{group} is already on"));
    }
    let before = j.steps.len();
    let result = apply_steps(sys, store, &mut j, group, req);
    if let Err(e) = &result {
        log(store, Level::Error, "apply_failed", e);
        // Nothing journaled = nothing changed: a refusal must not touch the system at all.
        if j.steps.len() == before {
            return result;
        }
        if let Err(re) = revert_group_locked(sys, store, group, &lock) {
            log(store, Level::Danger, "rollback_failed", &re);
            return Err(format!("{e}; rollback also failed: {re}"));
        }
    }
    result
}

fn apply_steps(sys: &dyn System, store: &Store, j: &mut Journal, group: &str, req: &ChangeRequest) -> Res<()> {
    let shared_copy = j.copy_plan();
    // Checks first: a refusal must not journal anything.
    let new_copy_source = if req.settings.is_empty() {
        None
    } else if let Some(c) = shared_copy {
        if sys.active_scheme()? != c {
            return Err("the temporary plan is no longer active (another program switched plans); restore first".into());
        }
        None
    } else {
        // Active plan first, then the list: the list must contain the source (no TOCTOU gap).
        let source = sys.active_scheme()?;
        let schemes = sys.schemes()?;
        let Some(source_name) = schemes.iter().find(|(g, _)| *g == source).map(|(_, n)| n.clone()) else {
            return Err("the active power plan changed while starting; try again".into());
        };
        if source_name == crate::sys::UNREADABLE_NAME {
            return Err("the active power plan's name cannot be read, so the app cannot tell whether it is its own copy; try again".into());
        }
        if source_name == PLAN_NAME {
            return Err("the active plan is already a Nocturnal Agents copy; run restore --force first".into());
        }
        Some((source, source_name, schemes.iter().map(|(g, _)| *g).collect::<Vec<_>>()))
    };

    // 1. Logon restore entry.
    logon_entry(sys, store, j, &req.logon_restore_cmd)?;

    // 2. Copy the active plan and name it (one step), unless another group already made it.
    let copy = match (&new_copy_source, shared_copy) {
        (Some((source, source_name, existing)), _) => {
            write_last_original(store, &LastOriginal { guid: *source, name: source_name.clone() })?;
            Some(copy_step(sys, store, j, GROUP_BASE, *source, source_name, existing.clone())?)
        }
        (None, c) if !req.settings.is_empty() => c,
        (None, _) => None,
    };

    // 3. Settings, only ever in the copy.
    if let Some(copy) = copy {
        for s in &req.settings {
            for (ac, value) in [(true, s.ac), (false, s.dc)] {
                let Some(new) = value else { continue };
                let old = sys.read_setting(copy, s.subgroup, s.setting, ac)?;
                let a = Action::WriteSetting { scheme: copy, subgroup: s.subgroup, setting: s.setting, ac, old, new };
                step(store, j, group, a, |_| sys.write_setting(copy, s.subgroup, s.setting, ac, new))?;
            }
        }
        // 4. Activate the copy (journaled when new; re-activated to apply new values otherwise).
        match &new_copy_source {
            Some((source, _, _)) => step(store, j, GROUP_BASE, Action::SetActivePlan { from: *source, to: copy }, |_| sys.set_active_scheme(copy))?,
            None => sys.set_active_scheme(copy)?,
        }
    }

    // 5. GPU preference per executable.
    for exe in &req.gpu_pref_exes {
        let old = sys.reg_get(GPU_KEY, exe)?;
        let a = Action::SetRegValue { key: GPU_KEY.into(), name: exe.clone(), old, new: GPU_POWER_SAVING.into() };
        step(store, j, group, a, |_| sys.reg_set(GPU_KEY, exe, GPU_POWER_SAVING))?;
    }
    Ok(())
}

/// Undo one group of the current journal, newest first. Settings go back to their values in the
/// copy (and the copy is re-activated to apply them). When no other group is left, everything
/// shared is undone too (a full `restore`). Idempotent; a clean journal is a no-op.
pub fn revert_group(sys: &dyn System, store: &Store, group: &str) -> Res<Report> {
    let lock = acquire_lock(store, LOCK_WAIT).map_err(lock_err)?;
    revert_group_locked(sys, store, group, &lock)
}

fn revert_group_locked(sys: &dyn System, store: &Store, group: &str, lock: &ChangeLock) -> Res<Report> {
    let mut j = match load_journal(store) {
        JournalState::Dirty(j) => j,
        JournalState::Clean(_) => return Ok(Report::default()),
        JournalState::Corrupt(e) => return Err(format!("journal unreadable ({e}); use restore --force")),
    };
    let mut r = Report::default();
    let original = j.original_plan();
    for i in (0..j.steps.len()).rev() {
        let Some(action) = j.steps.get(i).filter(|s| s.group == group && s.state != StepState::Reverted).map(|s| s.action.clone()) else { continue };
        match &action {
            Action::WriteSetting { .. } => undo_setting_in_place(sys, &action, &mut r)?,
            other => undo(sys, other, original, false, &mut r)?,
        }
        if let Some(s) = j.steps.get_mut(i) {
            s.state = StepState::Reverted;
            s.at = now_unix();
            save_journal(store, &j)?;
        }
    }
    let live = |s: &Step| s.state != StepState::Reverted;
    let others_left = j.steps.iter().any(|s| live(s) && s.group != GROUP_BASE);
    let copy_needed = j.steps.iter().any(|s| live(s) && (s.group == GROUP_DARK || matches!(s.action, Action::WriteSetting { .. })));
    if !others_left {
        let full = restore_locked(sys, store, false, lock)?;
        r.actions.extend(full.actions);
        r.warnings.extend(full.warnings);
    } else if !copy_needed && j.steps.iter().any(|s| live(s) && matches!(s.action, Action::SetActivePlan { .. } | Action::DuplicatePlan { .. })) {
        // Only registry groups are left (GPU preference): the user's plan goes back now, not at
        // exit. The logon entry stays while anything is left to undo.
        for i in (0..j.steps.len()).rev() {
            let Some(action) = j
                .steps
                .get(i)
                .filter(|s| live(s) && matches!(s.action, Action::SetActivePlan { .. } | Action::DuplicatePlan { .. }))
                .map(|s| s.action.clone())
            else {
                continue;
            };
            undo(sys, &action, original, false, &mut r)?;
            if let Some(s) = j.steps.get_mut(i) {
                s.state = StepState::Reverted;
                s.at = now_unix();
                save_journal(store, &j)?;
            }
        }
    } else if let Some(c) = j.copy_plan()
        && sys.active_scheme()? == c
    {
        sys.set_active_scheme(c)?; // apply the values written back
    }
    // The app's GPU preference keeps the journal open for the whole run: without this it would grow
    // with every change of the heat control.
    if others_left {
        j.steps.retain(|s| s.state != StepState::Reverted);
        save_journal(store, &j)?;
    }
    Ok(r)
}

/// Test fixture: writes priority steps the way early versions did, when the app lowered
/// the priority of agents. Restore must still undo such journals; the app no longer writes them.
/// Make the journaled priority of agent processes match `want` (`None` = normal: undo all).
/// Steps of processes that are gone, no longer listed, or at another level are undone first;
/// new targets are changed one journaled step each. Processes that cannot be opened (another
/// user, protected) are skipped.
#[cfg(test)]
pub(crate) fn sync_priority(sys: &dyn System, store: &Store, run_id: &str, targets: &[(u32, u64)], want: Option<Qos>) -> Res<Report> {
    let lock = acquire_lock(store, LOCK_WAIT).map_err(lock_err)?;
    let mut j = match load_journal(store) {
        JournalState::Clean(f) if want.is_none() || targets.is_empty() => {
            let _ = f;
            return Ok(Report::default()); // nothing on, nothing wanted
        }
        JournalState::Clean(Some(_)) => {
            archive_journal(store)?;
            Journal::new(run_id.into())
        }
        JournalState::Clean(None) => Journal::new(run_id.into()),
        JournalState::Dirty(j) if j.run_id == run_id => j,
        JournalState::Dirty(_) => return Err("previous changes are still active; restore first".into()),
        JournalState::Corrupt(e) => return Err(format!("journal unreadable ({e}); run restore --force")),
    };
    let mut r = Report::default();
    let original = j.original_plan();
    let mut covered = Vec::new();
    for i in (0..j.steps.len()).rev() {
        let Some(s) = j.steps.get(i).filter(|s| s.group == GROUP_PRIORITY && s.state != StepState::Reverted) else { continue };
        let a = s.action.clone();
        let Action::ProcessQos { pid, created, new, .. } = &a else { continue };
        let alive = sys.process_qos(*pid, *created).ok().flatten().is_some();
        if alive && want == Some(*new) && targets.contains(&(*pid, *created)) {
            covered.push((*pid, *created));
            continue;
        }
        undo(sys, &a, original, false, &mut r)?;
        if let Some(s) = j.steps.get_mut(i) {
            s.state = StepState::Reverted;
            s.at = now_unix();
        }
    }
    // Undone priority steps carry nothing left to undo: drop them, so the journal stays small
    // over a long night of short-lived processes.
    let before = j.steps.len();
    j.steps.retain(|s| !(s.group == GROUP_PRIORITY && s.state == StepState::Reverted));
    if j.steps.len() != before {
        if j.steps.is_empty() {
            archive_journal(store)?; // everything undone: the journal is finished
        } else {
            save_journal(store, &j)?;
        }
    }
    if let Some(new) = want {
        for &(pid, created) in targets.iter().filter(|t| !covered.contains(t)) {
            let Ok(Some(old)) = sys.process_qos(pid, created) else { continue };
            if old == new {
                continue;
            }
            let a = Action::ProcessQos { pid, created, old, new };
            if let Err(e) = step(store, &mut j, GROUP_PRIORITY, a.clone(), |_| sys.set_process_qos(pid, created, new)) {
                // Exited or refused between the read and the change: put back whatever did
                // change (undo checks the live state), then drop the record.
                r.warnings.push(format!("process {pid}: {e}"));
                undo(sys, &a, original, false, &mut r)?;
                j.steps.pop();
                save_journal(store, &j)?;
            }
        }
    }
    finish_if_only_base(sys, store, &j, &lock, &mut r)?;
    Ok(r)
}

/// When nothing but the shared base is left (or nothing at all), undo it and archive.
#[cfg(test)] // only the priority fixture needs it now
fn finish_if_only_base(sys: &dyn System, store: &Store, j: &Journal, lock: &ChangeLock, r: &mut Report) -> Res<()> {
    let live = |s: &&Step| s.state != StepState::Reverted;
    if j.steps.iter().filter(live).any(|s| s.group != GROUP_BASE) {
        return Ok(());
    }
    if j.steps.is_empty() {
        return Ok(()); // nothing was ever written
    }
    let full = restore_locked(sys, store, false, lock)?;
    r.actions.extend(full.actions);
    r.warnings.extend(full.warnings);
    Ok(())
}

/// Put one setting of the (still existing) copy back. Live state first: a value someone else
/// changed meanwhile is left alone.
fn undo_setting_in_place(sys: &dyn System, a: &Action, r: &mut Report) -> Res<()> {
    let Action::WriteSetting { scheme, subgroup, setting, ac, old, new } = a else { return Ok(()) };
    if !sys.schemes()?.iter().any(|(g, _)| g == scheme) {
        return Ok(()); // the copy is gone, and the setting with it
    }
    match sys.read_setting(*scheme, *subgroup, *setting, *ac) {
        Ok(cur) if cur == *new && cur != *old => {
            r.actions.push(format!("set {setting} ({}) back to {old} in the temporary plan", if *ac { "AC" } else { "battery" }));
            sys.write_setting(*scheme, *subgroup, *setting, *ac, *old)
        }
        Ok(cur) if cur != *old => {
            r.warnings.push(format!("setting {setting} in the temporary plan was changed by something else; left as it is"));
            Ok(())
        }
        _ => Ok(()),
    }
}

/// What restore did (or, in a dry run, would do), as plain sentences.
#[derive(Debug, Default, serde::Serialize)]
pub struct Report {
    pub actions: Vec<String>,
    pub warnings: Vec<String>,
    /// Dry run only: the plan switch and deletions "already done", so later steps describe the
    /// state the real run would see (no duplicate lines).
    #[serde(skip)]
    sim_active: Option<Guid>,
    #[serde(skip)]
    sim_deleted: Vec<Guid>,
}

impl Report {
    fn active(&self, sys: &dyn System) -> Res<Guid> {
        self.sim_active.map_or_else(|| sys.active_scheme(), Ok)
    }
    fn schemes(&self, sys: &dyn System) -> Res<Vec<(Guid, String)>> {
        Ok(sys.schemes()?.into_iter().filter(|(g, _)| !self.sim_deleted.contains(g)).collect())
    }
    fn activate(&mut self, sys: &dyn System, dry: bool, g: Guid, why: String) -> Res<()> {
        self.actions.push(format!("activate plan {g} ({why})"));
        if dry { self.sim_active = Some(g) } else { sys.set_active_scheme(g)? }
        Ok(())
    }
    fn delete(&mut self, sys: &dyn System, dry: bool, g: Guid, what: &str) -> Res<()> {
        self.actions.push(format!("delete {what} {g}"));
        if dry { self.sim_deleted.push(g) } else { sys.delete_scheme(g)? }
        Ok(())
    }
}

/// Pick the plan to go back to: `preferred` if it still exists, else Balanced.
fn fallback_target(sys: &dyn System, r: &Report, preferred: Option<Guid>) -> Res<Guid> {
    let schemes = r.schemes(sys)?;
    let exists = |g: Guid| schemes.iter().any(|(s, _)| *s == g);
    match preferred {
        Some(p) if exists(p) => Ok(p),
        _ if exists(BALANCED) => Ok(BALANCED),
        _ => Err(if cfg!(windows) { "neither the original plan nor Windows Balanced exists; choose a plan in Windows settings" } else { "neither the original plan nor Balanced exists; choose a plan in system settings" }.into()),
    }
}

fn undo(sys: &dyn System, a: &Action, original: Option<Guid>, dry: bool, r: &mut Report) -> Res<()> {
    match a {
        Action::SetRegValue { key, name, old, new } => {
            let cur = sys.reg_get(key, name)?;
            let label = || if key == RUN_KEY { format!("autostart entry {name}.desktop") } else { format!("saved setting {name}") };
            if cur.as_deref() == Some(new.as_str()) {
                match old {
                    Some(v) => {
                        r.actions.push(if cfg!(windows) { format!(r"set HKCU\{key}\{name} back to its previous value") } else { format!("restore the previous {}", label()) });
                        if !dry {
                            sys.reg_set(key, name, v)?;
                        }
                    }
                    None => {
                        r.actions.push(if cfg!(windows) { format!(r"delete HKCU\{key}\{name} (did not exist before)") } else { format!("delete the {} (did not exist before)", label()) });
                        if !dry {
                            sys.reg_delete(key, name)?;
                        }
                    }
                }
            } else if cur != *old {
                r.warnings.push(if cfg!(windows) { format!(r"HKCU\{key}\{name} was changed by something else; left as it is") } else { format!("{} was changed by something else; left as it is", label()) });
            }
        }
        Action::SetActivePlan { from, to } => {
            let active = r.active(sys)?;
            if active == *to {
                let target = fallback_target(sys, r, Some(*from))?;
                r.activate(sys, dry, target, format!("was {to}"))?;
            } else if active != *from {
                r.warnings.push(format!("active plan was switched to {active} by something else; left active"));
            }
        }
        Action::WriteSetting { .. } => {} // lived only in the copy, which is deleted below
        // The priority class decides: a change whose efficiency-mode half failed is still undone.
        Action::ProcessQos { pid, created, old, new } => match sys.process_qos(*pid, *created) {
            Ok(Some(cur)) if cur.class == new.class && cur != *old => {
                r.actions.push(format!("put process {pid} back to its own priority and power mode"));
                if !dry {
                    // It may exit in between: that also ends the change.
                    if let Err(e) = sys.set_process_qos(*pid, *created, *old)
                        && sys.process_qos(*pid, *created).ok().flatten().is_some()
                    {
                        return Err(e);
                    }
                }
            }
            Ok(Some(cur)) if cur != *old => r.warnings.push(format!("process {pid}: priority changed by something else; left as it is")),
            Ok(_) => {} // gone, or already back: nothing to undo
            Err(e) => r.warnings.push(format!("process {pid}: cannot check its priority ({e}); left as it is")),
        },
        Action::DuplicatePlan { source, source_name, existing, copy } => {
            let schemes = r.schemes(sys)?;
            let candidates: Vec<Guid> = match copy {
                Some(c) => vec![*c],
                // GUID never journaled: any plan created since, with our name or the source's name.
                None => schemes
                    .iter()
                    .filter(|(g, n)| !existing.contains(g) && (n == PLAN_NAME || n == source_name))
                    .map(|(g, _)| *g)
                    .collect(),
            };
            for c in candidates {
                if !schemes.iter().any(|(g, _)| *g == c) {
                    continue;
                }
                if r.active(sys)? == c {
                    let target = fallback_target(sys, r, original.or(Some(*source)))?;
                    r.activate(sys, dry, target, format!("the copy {c} was active"))?;
                }
                r.delete(sys, dry, c, "temporary plan")?;
            }
        }
    }
    Ok(())
}

/// Leftover "Nocturnal Agents" plans from any earlier run: switch away if one is active, delete all.
fn sweep_plans(sys: &dyn System, original: Option<Guid>, dry: bool, r: &mut Report) -> Res<()> {
    let ours: Vec<Guid> = r.schemes(sys)?.into_iter().filter(|(_, n)| n == PLAN_NAME).map(|(g, _)| g).collect();
    if ours.is_empty() {
        return Ok(());
    }
    if ours.contains(&r.active(sys)?) {
        let target = fallback_target(sys, r, original.filter(|o| !ours.contains(o)))?;
        r.activate(sys, dry, target, "a Nocturnal Agents plan was active".into())?;
    }
    for g in ours {
        r.delete(sys, dry, g, "leftover Nocturnal Agents plan")?;
    }
    Ok(())
}

/// Undo everything in the journal (newest first), then sweep leftover plans. Idempotent.
pub fn restore(sys: &dyn System, store: &Store, dry: bool) -> Res<Report> {
    let lock = acquire_lock(store, LOCK_WAIT).map_err(lock_err)?;
    restore_locked(sys, store, dry, &lock)
}

/// `restore` for a caller that already holds the change lock (the parameter proves it), so no
/// other process can slip a change in between.
pub fn restore_locked(sys: &dyn System, store: &Store, dry: bool, _lock: &ChangeLock) -> Res<Report> {
    let mut r = Report::default();
    let mut j = match load_journal(store) {
        JournalState::Clean(finished) => {
            sweep_plans(sys, read_last_original(store).map(|o| o.guid), dry, &mut r)?;
            if !dry {
                if finished.is_some() {
                    archive_journal(store)?; // a previous restore stopped just before archiving
                }
                mark_run_clean(sys, store);
            }
            return Ok(r);
        }
        JournalState::Dirty(j) => j,
        JournalState::Corrupt(e) => return Err(format!("journal unreadable ({e}); use restore --force")),
    };
    let original = j.original_plan();
    for i in (0..j.steps.len()).rev() {
        let Some(action) = j.steps.get(i).filter(|s| s.state != StepState::Reverted).map(|s| s.action.clone()) else { continue };
        undo(sys, &action, original, dry, &mut r)?;
        if !dry && let Some(s) = j.steps.get_mut(i) {
            s.state = StepState::Reverted;
            s.at = now_unix();
            save_journal(store, &j)?;
        }
    }
    sweep_plans(sys, original.or_else(|| read_last_original(store).map(|o| o.guid)), dry, &mut r)?;
    if !dry {
        archive_journal(store)?;
        mark_run_clean(sys, store);
        log(store, Level::Audit, "restore", &format!("{} actions, {} warnings", r.actions.len(), r.warnings.len()));
    }
    Ok(r)
}

/// After a successful restore with the app closed, the run marker must not keep saying "active".
fn mark_run_clean(sys: &dyn System, store: &Store) {
    if sys.app_running() {
        return;
    }
    if let Some(mut m) = read_run_marker(store)
        && m.state == RunState::Active
    {
        m.state = RunState::Clean;
        m.watchdog_pid = None;
        m.watchdog_created = None;
        if let Err(e) = write_run_marker(store, &m) {
            log(store, Level::Warn, "run_marker_write_failed", &e);
        }
    }
}

/// Executables whose GPU preference the app may have set.
#[derive(Clone, Debug, Default)]
pub struct KnownExes {
    /// nocturnal-agents.exe / nocturnal-agents-ctl.exe: an exact `GpuPreference=1;` on these is ours.
    pub own: Vec<String>,
    /// e.g. Antigravity.exe: the user may have set the same value themselves.
    pub other: Vec<String>,
}

/// For a missing or corrupt journal: put the machine back without trusting the journal.
/// - a readable journal is restored normally first;
/// - if a "Nocturnal Agents" plan is active, switch to the best-known original (or Balanced);
/// - delete every "Nocturnal Agents" plan and the logon restore entry;
/// - GPU preferences equal to exactly ours are removed for the app's own executables whenever no
///   change is active, and for other executables only when the journal is unreadable.
///
/// The whole operation runs under one change lock.
pub fn restore_force(sys: &dyn System, store: &Store, exes: &KnownExes, dry: bool) -> Res<Report> {
    let lock = acquire_lock(store, LOCK_WAIT).map_err(lock_err)?;
    restore_force_locked(sys, store, exes, dry, &lock)
}

pub fn restore_force_locked(sys: &dyn System, store: &Store, exes: &KnownExes, dry: bool, lock: &ChangeLock) -> Res<Report> {
    let (corrupt, mut r) = match load_journal(store) {
        JournalState::Corrupt(_) if journal_files_locked(store) => {
            return Err("the journal files cannot be opened right now (another program, e.g. an antivirus scan, may hold them); nothing was changed, retry shortly".into());
        }
        JournalState::Corrupt(e) => {
            (true, Report { warnings: vec![format!("journal unreadable ({e}); restoring without it")], ..Default::default() })
        }
        _ => (false, restore_locked(sys, store, dry, lock)?),
    };
    sweep_plans(sys, read_last_original(store).map(|o| o.guid), dry, &mut r)?;
    // Our own value name: deleted whatever it holds (even a non-string value that cannot be read).
    if !matches!(sys.reg_get(RUN_KEY, RESTORE_VALUE), Ok(None)) {
        r.actions.push(if cfg!(windows) { format!(r"delete HKCU\{RUN_KEY}\{RESTORE_VALUE}") } else { format!("delete autostart restore entry {RESTORE_VALUE}.desktop") });
        if !dry {
            sys.reg_delete(RUN_KEY, RESTORE_VALUE)?;
        }
    }
    if sys.net_trace_exists() && !sys.app_running() {
        r.actions.push(if cfg!(windows) { format!("stop the elevated-mode network trace {}", crate::elevated::SESSION) } else { "stop the network trace".into() });
        if !dry && let Err(e) = sys.stop_net_trace() {
            r.actions.pop();
            r.warnings.push(e);
        }
    }
    let others: &[String] = if corrupt { &exes.other } else { &[] };
    for exe in exes.own.iter().chain(others) {
        if sys.reg_get(GPU_KEY, exe)?.as_deref() == Some(GPU_POWER_SAVING) {
            r.actions.push(format!("remove GPU preference for {exe}"));
            if !dry {
                sys.reg_delete(GPU_KEY, exe)?;
            }
        }
    }
    if corrupt && !dry {
        for p in quarantine_journal(store)? {
            r.actions.push(format!("moved unreadable journal to {}", p.display()));
        }
    }
    if !dry {
        mark_run_clean(sys, store);
        log(store, Level::Audit, "restore_force", &format!("{} actions, {} warnings", r.actions.len(), r.warnings.len()));
    }
    Ok(r)
}

/// What the logon entry (`nocturnal-agents.exe --restore`) runs after a reboot: nothing may be
/// active at that point, so it is the full journal-free cleanup, but only while the app is not
/// running (a "start with Windows" app may already own fresh changes). `None` = skipped.
pub fn restore_at_logon(sys: &dyn System, store: &Store, exes: &KnownExes) -> Res<Option<Report>> {
    let lock = acquire_lock(store, LOCK_WAIT).map_err(lock_err)?;
    if sys.app_running() {
        return Ok(None);
    }
    crate::sound::undo(store);
    restore_force_locked(sys, store, exes, false, &lock).map(Some)
}

impl KnownExes {
    /// The app's own executables (next to `current_exe`) and the Antigravity IDE.
    pub fn for_this_install() -> KnownExes {
        let mut own = Vec::new();
        if let Ok(me) = std::env::current_exe()
            && let Some(dir) = me.parent()
        {
            for name in ["nocturnal-agents", "nocturnal-agents-ctl"] {
                own.push(dir.join(format!("{name}{}", crate::util::EXE)).to_string_lossy().to_string());
            }
        }
        #[cfg(windows)]
        let other = std::env::var_os("LOCALAPPDATA")
            .map(|l| std::path::Path::new(&l).join(r"Programs\antigravity\Antigravity.exe").to_string_lossy().to_string())
            .into_iter()
            .collect();
        #[cfg(target_os = "linux")]
        let other = Vec::new();
        KnownExes { own, other }
    }
}
