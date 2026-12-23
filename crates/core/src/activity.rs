//! "Is anything going on?" for Auto keep-awake. Idle sessions do not
//! count (unless the user's setting says so). A sub-process counts only while it uses CPU: an
//! idle Claude session keeps long-lived helpers (MCP servers, consoles) that must not keep the
//! PC awake forever.

use crate::agents::{AgentKind, AgentRow, Role, drop_trees};
use crate::colab::ColabSession;
use crate::remote::Remote;
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

/// A sub-process is "working" above this share of one CPU core since the previous sample.
pub const WORKING_CPU_SHARE: f64 = 0.02;
/// A remote session counts as active from this share: an SSH client that only passes on what a job far
/// away prints uses very little of its own.
pub const REMOTE_CPU_SHARE: f64 = 0.002;
/// An Antigravity transcript written this recently means a conversation is active.
pub const TRANSCRIPT_RECENT: Duration = Duration::from_secs(120);
/// A step still marked RUNNING counts only if the transcript changed this recently (a crashed
/// conversation can leave RUNNING behind forever).
pub const RUNNING_STEP_MAX_AGE: Duration = Duration::from_secs(30 * 60);
/// What starts together with a session (add-ons, consoles) serves it and is no work of its own, however
/// busy it polls. A build or a test starts later. FILETIME ticks: 30 s.
const STARTS_WITH_SESSION: u64 = 30 * 10_000_000;
const MAX_REASONS: usize = 6;

/// CPU seconds per PID at one moment, to compare with the next sample.
#[derive(Debug, Clone, Default)]
pub struct CpuSample {
    pub at: Option<Instant>,
    pub cpu_s: HashMap<u32, f64>,
    /// Remote sessions: processor seconds of each with everything it started.
    pub remote: HashMap<(u32, u64), f64>,
}

impl CpuSample {
    pub fn of(rows: &[AgentRow], at: Instant) -> CpuSample {
        CpuSample { at: Some(at), cpu_s: rows.iter().map(|r| (r.pid, r.cpu_time_s)).collect(), remote: HashMap::new() }
    }

    pub fn with_remote(mut self, remote: &[Remote]) -> CpuSample {
        self.remote = remote.iter().flat_map(|r| r.cpu.iter().copied()).collect();
        self
    }
}

pub struct Inputs<'a> {
    pub rows: &'a [AgentRow],
    pub prev: &'a CpuSample,
    pub now: Instant,
    pub colab: &'a [ColabSession],
    /// Reasons found in Antigravity transcripts (`antigravity_activity`).
    pub antigravity: &'a [String],
    pub count_idle_agents: bool,
    pub remote: &'a [Remote],
    /// Idle remote sessions count too.
    pub count_idle_servers: bool,
}

/// Leaves out the live check this app (`own`) started itself, with its helpers: it is no work, and
/// must not keep the PC awake.
pub fn drop_own_colab_check(rows: &mut Vec<AgentRow>, own: u32) {
    drop_trees(rows, |r| r.kind == AgentKind::Colab && r.ppid == own);
}

/// Every reason the PC should stay awake right now; empty = nothing is going on.
pub fn reasons(i: &Inputs) -> Vec<String> {
    let mut out = Vec::new();
    let elapsed = i.prev.at.map(|t| i.now.saturating_duration_since(t).as_secs_f64()).filter(|s| *s > 0.5);
    let working = |r: &AgentRow| {
        let (Some(secs), Some(before)) = (elapsed, i.prev.cpu_s.get(&r.pid)) else { return false };
        let used = r.cpu_time_s - before; // negative = the PID was reused: not this process
        used >= 0.0 && used / secs >= WORKING_CPU_SHARE
    };
    // The agents above the row, as (depth, start).
    let mut above: Vec<(usize, u64)> = Vec::new();
    for r in i.rows {
        above.retain(|a| a.0 < r.depth);
        let helper = above.last().is_some_and(|a| r.created.saturating_sub(a.1) < STARTS_WITH_SESSION);
        // Not for Colab: its tool starts Python at once, and that does the work.
        if r.role == Role::Agent && r.kind != AgentKind::Colab {
            above.push((r.depth, r.created));
        }
        let kind = r.kind.label();
        match r.role {
            Role::Agent if r.busy() => out.push(format!("A {kind} session is working (process {})", r.pid)),
            // The agy CLI itself working (the IDE's language server is excluded: editing uses it too).
            Role::Agent if crate::util::stem(&r.name).eq_ignore_ascii_case("agy") && working(r) => out.push(format!("Antigravity is working (process {})", r.pid)),
            // Other agent programs say nothing about their state: their processor time tells.
            Role::Agent if matches!(r.kind, AgentKind::Other(_)) && working(r) => out.push(format!("{kind} is working (process {})", r.pid)),
            Role::Agent if i.count_idle_agents && r.kind != AgentKind::Colab => {
                out.push(format!("{kind} waits at its prompt (process {}), which your setting counts", r.pid))
            }
            Role::SubProcess if !helper && working(r) => out.push(format!("{}, started by {kind}, is working (process {})", r.name, r.pid)),
            _ => {}
        }
    }
    for r in i.remote {
        let busy = remote_busy(r, i.prev, i.now);
        let peer = if r.peer.is_empty() { String::new() } else { format!(" ({})", r.peer) };
        if busy {
            out.push(format!("{}{peer} is active", r.what));
        } else if i.count_idle_servers {
            out.push(format!("{}{peer} is connected (idle), counted by your setting", r.what));
        }
    }
    out.extend(i.colab.iter().filter(|c| c.counts_as_activity).map(|c| format!("Colab session {} is {}", c.name, if c.state == "connected" { "connected (idle), counted by your setting" } else { "running" })));
    // A conversation that crashed says "running" for ever: some Antigravity program must be there.
    if i.rows.iter().any(|r| r.kind == AgentKind::Antigravity) {
        out.extend(i.antigravity.iter().cloned());
    }
    if out.len() > MAX_REASONS {
        let more = out.len() - (MAX_REASONS - 1);
        out.truncate(MAX_REASONS - 1);
        out.push(format!("and {more} more"));
    }
    out
}

/// A remote session is active: someone is on its screen, or it (or what runs in it) uses the processor.
/// The first look has no rate yet: idle.
pub fn remote_busy(r: &Remote, prev: &CpuSample, now: Instant) -> bool {
    let secs = prev.at.map(|t| now.saturating_duration_since(t).as_secs_f64()).filter(|s| *s > 0.5);
    // Each process against itself; one that is new since the last look used all its time since then.
    let used: f64 = r.cpu.iter().map(|(id, now)| (now - prev.remote.get(id).copied().unwrap_or(0.0)).max(0.0)).sum();
    r.always || secs.is_some_and(|secs| used / secs >= REMOTE_CPU_SHARE)
}

/// Antigravity conversations (IDE and CLI data roots) that wrote a step recently, or whose last
/// step is still RUNNING. Reads file times, and only the last line of recent transcripts.
/// Those in `waiting` wait for the user and do not count.
pub fn antigravity_activity(home: &Path, now: SystemTime, waiting: &[String]) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Step {
        status: Option<String>,
    }
    let mut out = Vec::new();
    for root in ["antigravity", "antigravity-cli"] {
        let Ok(dirs) = std::fs::read_dir(home.join(".gemini").join(root).join("brain")) else { continue };
        for d in dirs.flatten().filter(|d| !waiting.iter().any(|w| d.file_name() == w.as_str())) {
            let t = d.path().join(".system_generated").join("logs").join("transcript.jsonl");
            let Some(age) = std::fs::metadata(&t).and_then(|m| m.modified()).ok().and_then(|m| now.duration_since(m).ok()) else { continue };
            let id: String = d.file_name().to_string_lossy().chars().take(8).collect();
            if age <= TRANSCRIPT_RECENT {
                out.push(format!("Antigravity conversation {id} wrote a step {} s ago", age.as_secs()));
            } else if age <= RUNNING_STEP_MAX_AGE {
                let last = crate::secrets::read_tail(&t, 64 * 1024).ok().and_then(|s| s.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_string));
                let running = last.and_then(|l| serde_json::from_str::<Step>(&l).ok()).and_then(|s| s.status).as_deref() == Some("RUNNING");
                if running {
                    out.push(format!("Antigravity conversation {id} has a running step"));
                }
            }
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::agents::ClaudeSession;
    use crate::procs::Details;

    fn row(pid: u32, name: &str, kind: AgentKind, role: Role, cpu: f64, status: Option<&str>) -> AgentRow {
        AgentRow {
            depth: 0,
            pid,
            ppid: 0,
            name: name.into(),
            kind,
            role,
            created: 0,
            cpu_time_s: cpu,
            private_bytes: 0,
            details: Details::default(),
            claude_session: status.map(|s| ClaudeSession { status: Some(s.into()), ..Default::default() }),
            shared: false,
        }
    }

    fn run(rows: &[AgentRow], prev: &CpuSample, now: Instant, idle: bool) -> Vec<String> {
        reasons(&Inputs { rows, prev, now, colab: &[], antigravity: &[], count_idle_agents: idle, remote: &[], count_idle_servers: false })
    }

    #[test]
    fn idle_sessions_and_idle_helpers_do_not_count() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(10);
        // An idle Claude session with an idle MCP server and a console, as a real one looks.
        let before = [
            row(1, "claude.exe", AgentKind::ClaudeCode, Role::Agent, 3.0, Some("idle")),
            row(2, "cmd.exe", AgentKind::ClaudeCode, Role::SubProcess, 0.0, None),
            row(3, "StudioMCP.exe", AgentKind::ClaudeCode, Role::SubProcess, 1.0, None),
            row(4, "conhost.exe", AgentKind::ClaudeCode, Role::SubProcess, 0.0, None),
            row(9, "Claude.exe", AgentKind::ClaudeCode, Role::Host, 50.0, None),
        ];
        let mut after = before.clone();
        after[2].cpu_time_s += 0.05; // 0.5 % of a core: background noise
        after[4].cpu_time_s += 5.0; // the desktop app host is never activity
        let prev = CpuSample::of(&before, t0);
        assert!(run(&after, &prev, t1, false).is_empty(), "{:?}", run(&after, &prev, t1, false));
        assert_eq!(run(&after, &prev, t1, true).len(), 1, "the idle setting counts the session itself, not the host");
        assert!(run(&after, &CpuSample::default(), t1, false).is_empty(), "first sample: no CPU rate yet");
    }

    #[test]
    fn codex_and_opencode_count_only_while_a_session_works() {
        let t0 = Instant::now();
        for (kind, name) in [(AgentKind::Codex, "codex.exe"), (AgentKind::OpenCode, "opencode.exe")] {
            let rows = [row(1, name, kind, Role::Agent, 1.0, Some("busy")), row(1, name, kind, Role::Agent, 1.0, Some("idle")), row(2, name, kind, Role::Host, 1.0, None)];
            let r = run(&rows, &CpuSample::default(), t0, false);
            assert_eq!(r, [format!("A {} session is working (process 1)", kind.label())]);
            assert!(run(&rows[1..], &CpuSample::default(), t0, false).is_empty(), "waiting at its prompt");
        }
    }

    #[test]
    fn an_add_on_that_polls_is_no_work_but_a_later_build_is() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(10);
        let minute = 60 * 10_000_000;
        let sub = |pid, name: &str, created| AgentRow { depth: 1, created, ..row(pid, name, AgentKind::ClaudeCode, Role::SubProcess, 0.0, None) };
        let before = [AgentRow { created: minute, ..row(1, "claude.exe", AgentKind::ClaudeCode, Role::Agent, 3.0, Some("idle")) }, sub(2, "node.exe", minute + 10_000_000), sub(3, "cargo.exe", 9 * minute)];
        let mut after = before.clone();
        (after[1].cpu_time_s, after[2].cpu_time_s) = (2.0, 2.0); // both use 20 % of a core
        let r = run(&after, &CpuSample::of(&before, t0), t1, false);
        assert!(r.len() == 1 && r[0].contains("cargo.exe"), "{r:?}");
    }

    #[test]
    fn the_apps_own_colab_check_is_no_activity() {
        let at = |depth, pid, ppid, name: &str| AgentRow { depth, ppid, ..row(pid, name, AgentKind::Colab, Role::SubProcess, 0.0, None) };
        let mut rows = vec![at(0, 10, 99, "colab.exe"), at(1, 11, 10, "python.exe"), at(2, 12, 11, "conhost.exe"), at(0, 20, 7, "colab.exe"), at(1, 21, 20, "python.exe")];
        drop_own_colab_check(&mut rows, 99);
        assert_eq!(rows.iter().map(|r| r.pid).collect::<Vec<_>>(), [20, 21], "a job someone else started stays");
    }

    #[test]
    fn busy_sessions_working_subprocesses_and_colab_count() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(10);
        let before = [row(1, "claude.exe", AgentKind::ClaudeCode, Role::Agent, 3.0, Some("busy")), row(5, "cargo.exe", AgentKind::ClaudeCode, Role::SubProcess, 1.0, None)];
        let mut after = before.clone();
        after[1].cpu_time_s += 4.0; // a build using 40 % of a core
        let prev = CpuSample::of(&before, t0);
        let r = run(&after, &prev, t1, false);
        assert!(r.iter().any(|s| s.contains("session is working")) && r.iter().any(|s| s.contains("cargo.exe")), "{r:?}");

        after[1].cpu_time_s = 0.2; // lower than before: the PID was reused by a new process
        after[0].claude_session = None;
        assert!(run(&after, &prev, t1, false).is_empty());

        let colab = ColabSession {
            name: "gpu1".into(),
            hardware: String::new(),
            last_execution: None,
            last_execution_at: None,
            running_job: true,
            token_expired: None,
            last_event: None,
            local_processes: vec![],
            counts_as_activity: true,
            state: "running",
        };
        let with = |rows: &[AgentRow]| reasons(&Inputs { rows, prev: &prev, now: t1, colab: std::slice::from_ref(&colab), antigravity: &["x".into()], count_idle_agents: false, remote: &[], count_idle_servers: false });
        assert_eq!(with(&[row(7, "language_server.exe", AgentKind::Antigravity, Role::Agent, 0.0, None)]), ["Colab session gpu1 is running", "x"]);
        assert_eq!(with(&[]), ["Colab session gpu1 is running"], "Antigravity is not running: an old conversation is no work");
    }

    #[test]
    fn remote_sessions_count_while_active_and_idle_ones_only_by_setting() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(10);
        let ssh = Remote { what: "SSH into this PC".into(), pid: 7, created: 1, program: "sshd-session.exe".into(), peer: "10.0.0.2".into(), always: false, cpu: vec![((7, 1), 5.0), ((8, 2), 9.0)] };
        let rdp = Remote { what: "Remote Desktop into this PC".into(), pid: 8, peer: String::new(), always: true, ..ssh.clone() };
        let prev = CpuSample::of(&[], t0).with_remote(std::slice::from_ref(&ssh));
        let run = |remote: &[Remote], idle| reasons(&Inputs { rows: &[], prev: &prev, now: t1, colab: &[], antigravity: &[], count_idle_agents: false, remote, count_idle_servers: idle });
        assert_eq!(run(std::slice::from_ref(&rdp), false), ["Remote Desktop into this PC is active"], "someone is on its screen");
        assert!(run(std::slice::from_ref(&ssh), false).is_empty(), "no processor use: idle");
        assert_eq!(run(std::slice::from_ref(&ssh), true), ["SSH into this PC (10.0.0.2) is connected (idle), counted by your setting"]);
        let ended = Remote { cpu: vec![((7, 1), 5.0)], ..ssh.clone() }; // a child ended: no work, and no harm
        assert!(run(std::slice::from_ref(&ended), false).is_empty());
        let busy = Remote { cpu: vec![((7, 1), 5.0), ((9, 3), 0.1)], ..ssh.clone() }; // a new compiler: 1 % of a core
        assert_eq!(run(&[busy], false), ["SSH into this PC (10.0.0.2) is active"]);
        let quiet = Remote { cpu: vec![((7, 1), 5.01), ((8, 2), 9.0)], ..ssh.clone() }; // 0.1 %: keep-alives
        assert!(run(&[quiet], false).is_empty());
        let busy = Remote { cpu: vec![((7, 1), 5.05), ((8, 2), 9.0)], ..ssh.clone() }; // 0.5 %: a job far away prints
        assert_eq!(run(&[busy], false), ["SSH into this PC (10.0.0.2) is active"]);
    }

    #[test]
    fn antigravity_recent_or_running_transcripts() {
        let home = std::env::temp_dir().join(format!("na-ag-{}", std::process::id()));
        let mk = |root: &str, id: &str, last: &str| {
            let d = home.join(".gemini").join(root).join("brain").join(id).join(".system_generated").join("logs");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("transcript.jsonl"), format!("{{\"status\":\"DONE\"}}\n{last}\n")).unwrap();
        };
        mk("antigravity", "aaaaaaaa-1", r#"{"status":"DONE"}"#);
        mk("antigravity-cli", "bbbbbbbb-2", r#"{"status":"RUNNING"}"#);
        let now = SystemTime::now();
        assert_eq!(antigravity_activity(&home, now, &[]).len(), 2, "both written just now");
        assert_eq!(antigravity_activity(&home, now, &["bbbbbbbb-2".into()]).len(), 1, "one waits for the user");
        // 10 minutes later: only the one with a RUNNING last step still counts.
        let later = now + Duration::from_secs(600);
        assert_eq!(antigravity_activity(&home, later, &[]), vec!["Antigravity conversation bbbbbbbb has a running step".to_string()]);
        // An hour later: a stale RUNNING step no longer keeps the PC awake.
        assert!(antigravity_activity(&home, now + Duration::from_secs(3600), &[]).is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}
