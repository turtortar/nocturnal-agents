//! `status` and `doctor`: collect a snapshot of what the app may have changed, then judge it.
//! The judging part is a pure function so the tests can feed it fake snapshots.

use crate::changes::{GPU_KEY, GPU_POWER_SAVING, KnownExes, LIDACTION, PLAN_NAME, RESTORE_VALUE, RUN_KEY, SUB_BUTTONS};
use crate::store::{JournalState, RunMarker, RunState, Store, load_journal, read_last_original, read_run_marker};
use crate::sys::System;
use crate::util::{Guid, Res};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanRef {
    pub guid: Guid,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AcDc {
    pub ac: Option<u32>,
    pub dc: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GpuPref {
    pub exe: String,
    pub value: String,
    pub ours: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    pub app_running: bool,
    /// "clean" | "dirty" | "corrupt"
    pub journal: &'static str,
    pub journal_pending_steps: usize,
    pub journal_error: Option<String>,
    pub original_plan: Option<Guid>,
    pub active_plan: PlanRef,
    /// The user's plans (not the app's temporary one).
    pub plans: Vec<PlanRef>,
    pub nocturnal_plans: Vec<Guid>,
    pub lid_action: AcDc,
    pub logon_restore_entry: bool,
    pub gpu_preferences: Vec<GpuPref>,
    pub run_marker: Option<RunMarker>,
    pub watchdog_alive: Option<bool>,
    /// The elevated-mode network trace exists.
    pub net_trace: bool,
}

pub fn gather(sys: &dyn System, store: &Store, exes: &KnownExes) -> Res<Snapshot> {
    let (journal, pending, err, original) = match load_journal(store) {
        JournalState::Clean(_) => ("clean", 0, None, None),
        JournalState::Dirty(j) => ("dirty", j.pending(), None, j.original_plan()),
        JournalState::Corrupt(e) => ("corrupt", 0, Some(e), None),
    };
    let schemes = sys.schemes()?;
    let active = sys.active_scheme()?;
    let name = schemes.iter().find(|(g, _)| *g == active).map(|(_, n)| n.clone()).unwrap_or_default();
    let mut gpu = Vec::new();
    for (exe, ours) in exes.own.iter().map(|e| (e, true)).chain(exes.other.iter().map(|e| (e, false))) {
        if let Some(value) = sys.reg_get(GPU_KEY, exe)? {
            gpu.push(GpuPref { exe: exe.clone(), ours: ours && value == GPU_POWER_SAVING, value });
        }
    }
    let marker = read_run_marker(store);
    let app_running = sys.app_running();
    let watchdog_alive = marker.as_ref().and_then(|m| m.watchdog_pid.map(|p| sys.process_alive(p, m.watchdog_created)));
    Ok(Snapshot {
        app_running,
        journal,
        journal_pending_steps: pending,
        journal_error: err,
        original_plan: original.or_else(|| read_last_original(store).map(|o| o.guid)),
        active_plan: PlanRef { guid: active, name },
        plans: schemes.iter().filter(|(_, n)| n != PLAN_NAME).map(|(g, n)| PlanRef { guid: *g, name: n.clone() }).collect(),
        nocturnal_plans: schemes.iter().filter(|(_, n)| n == PLAN_NAME).map(|(g, _)| *g).collect(),
        lid_action: AcDc {
            ac: sys.read_setting(active, SUB_BUTTONS, LIDACTION, true).ok(),
            dc: sys.read_setting(active, SUB_BUTTONS, LIDACTION, false).ok(),
        },
        logon_restore_entry: sys.reg_get(RUN_KEY, RESTORE_VALUE)?.is_some(),
        gpu_preferences: gpu,
        run_marker: marker,
        watchdog_alive,
        net_trace: sys.net_trace_exists(),
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Problem {
    pub id: &'static str,
    pub explanation: String,
    pub fix: String,
}

const CTL: &str = "nocturnal-agents-ctl";

fn p(id: &'static str, explanation: String, fix: &str) -> Problem {
    Problem { id, explanation, fix: fix.to_string() }
}

/// Everything that is not "normal". While the app runs, its active changes are normal.
pub fn problems(s: &Snapshot) -> Vec<Problem> {
    let mut out = Vec::new();
    let restore = format!("{CTL} restore --dry-run, then {CTL} restore --yes");
    let force = format!("{CTL} restore --force --dry-run, then {CTL} restore --force --yes");
    // With an unreadable journal, plain restore refuses: every fix then goes through --force.
    let restore = if s.journal == "corrupt" { force.clone() } else { restore };
    if s.journal == "corrupt" {
        out.push(p(
            "journal_corrupt",
            format!(
                "The change journal cannot be read ({}). The app cannot tell exactly what it changed.",
                s.journal_error.as_deref().unwrap_or("unknown error")
            ),
            &force,
        ));
    }
    if !s.app_running {
        if s.journal == "dirty" {
            out.push(p(
                "journal_dirty",
                format!("{} change(s) from a run that did not finish are still recorded as active.", s.journal_pending_steps),
                &restore,
            ));
        }
        let active_is_ours = s.nocturnal_plans.contains(&s.active_plan.guid);
        if active_is_ours {
            out.push(p(
                "temporary_plan_active",
                "The temporary \"Nocturnal Agents\" power plan is active while the app is closed.".into(),
                &restore,
            ));
            if s.lid_action.ac == Some(0) || s.lid_action.dc == Some(0) {
                out.push(p(
                    "lid_override_left_on",
                    "Closing the lid does nothing right now (keep-awake override) although the app is closed.".into(),
                    &restore,
                ));
            }
        }
        if !s.nocturnal_plans.is_empty() && !active_is_ours {
            out.push(p(
                "leftover_plan",
                format!("{} leftover \"Nocturnal Agents\" power plan(s) exist.", s.nocturnal_plans.len()),
                &restore,
            ));
        }
        if s.journal == "dirty"
            && let Some(o) = s.original_plan
            && o != s.active_plan.guid
            && !active_is_ours
        {
            out.push(p(
                "active_plan_not_original",
                format!("The active plan ({}) is not the one recorded before the app changed things ({o}).", s.active_plan.name),
                &restore,
            ));
        }
        if s.journal != "dirty" && s.gpu_preferences.iter().any(|g| g.ours) {
            out.push(p(
                "stuck_gpu_preference",
                "A GPU preference set by the app is still present although no change is active.".into(),
                &force,
            ));
        }
    }
    if s.net_trace && !s.app_running {
        out.push(p(
            "orphaned_network_trace",
            if cfg!(windows) { "The elevated-mode network trace \"NocturnalAgentsNet\" is still running although the app is closed (it uses a little CPU, nothing else)." } else { "Network monitoring is still active although the app is closed." }.into(),
            if cfg!(windows) { "nocturnal-agents-ctl restore --force --yes from an elevated terminal, or: logman stop NocturnalAgentsNet -ets (elevated), or restart Windows" } else { "nocturnal-agents-ctl restore --force --yes, or restart the system" },
        ));
    }
    if s.logon_restore_entry && s.journal == "clean" {
        out.push(p(
            "orphaned_logon_entry",
            if cfg!(windows) { "The logon restore entry exists although nothing needs restoring." } else { "The autostart restore entry exists although nothing needs restoring." }.into(),
            &force,
        ));
    }
    if let Some(m) = &s.run_marker
        && m.state == RunState::Active
        && s.app_running
        && s.watchdog_alive == Some(false)
    {
        out.push(p(
            "watchdog_dead",
            "The app is running but its crash watchdog is not; a crash would not be cleaned up until the next start.".into(),
            "Restart Nocturnal Agents (it starts a new watchdog), or run the restore command after closing it.",
        ));
    }
    out
}
