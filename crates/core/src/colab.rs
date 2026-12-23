//! Google Colab. Reading is local and read-only; only `LiveCheck` (a setting,
//! off by default) runs the colab CLI, and only `colab status`.
//! `sessions.json` holds session tokens: only an allow-list of fields is deserialized; tokens,
//! URLs and IDs are skipped by the parser and never stored, shown or logged.

use crate::secrets::read_to_string;
use crate::tied::run_tied;
use crate::util::{Res, iso_utc, now_unix};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

#[derive(Deserialize)]
struct Entry {
    variant: Option<String>,
    accelerator: Option<String>,
    machine_shape: Option<String>,
    last_execution: Option<Vec<Option<String>>>,
    /// Only whether it is non-null matters; its content is never kept.
    running: Option<IgnoredAny>,
    token_expires_at: Option<String>,
}

#[derive(Deserialize)]
struct HistoryEvent {
    timestamp: Option<String>,
    event_type: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ColabSession {
    pub name: String,
    pub hardware: String,
    pub last_execution: Option<String>,
    pub last_execution_at: Option<String>,
    pub running_job: bool,
    pub token_expired: Option<bool>,
    pub last_event: Option<String>,
    pub local_processes: Vec<u32>,
    /// Counts for Auto keep-awake: a running job, a local colab process, or (by setting) a session
    /// that is only connected.
    pub counts_as_activity: bool,
    /// "running" | "connected" | "connected?" | "expired" | "ended"
    pub state: &'static str,
}

fn valid_name(n: &str) -> bool {
    const RESERVED: &[&str] = &["con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9"];
    let stem = n.split('.').next().unwrap_or("").trim().to_lowercase();
    !n.is_empty()
        && n.len() <= 64
        && n.chars().all(|c| c.is_ascii_alphanumeric() || " ._-".contains(c))
        && !n.ends_with(['.', ' '])
        && !n.starts_with('.')
        && !RESERVED.contains(&stem.as_str())
}


/// What the last run was, as a bare file name: first word, then its last path part. Anything
/// credential-looking (URLs with a password, tokens) is hidden.
fn last_run_name(s: &str) -> String {
    let first = s.split_whitespace().next().unwrap_or("");
    let name = first.rsplit(['\\', '/']).next().unwrap_or("");
    if crate::agents::looks_secret(s) || name.is_empty() { "<hidden>".into() } else { name.to_string() }
}
/// Which session a colab command line refers to (`-s NAME`, `--session NAME`, `--session=NAME`).
pub fn session_from_cmdline(cmd: &str) -> Option<String> {
    let words: Vec<&str> = cmd.split_whitespace().map(|w| w.trim_matches('"')).collect();
    words.iter().enumerate().find_map(|(i, w)| match *w {
        "-s" | "--session" => words.get(i + 1).map(|s| s.to_string()),
        _ => w.strip_prefix("--session=").map(str::to_string),
    })
}

/// `config_dir` is `~/.config/colab-cli`. `procs` are (pid, command line) of local colab processes.
/// `confirmed`: a live check succeeded lately, so every listed session exists (the CLI removes the
/// others from the file). `count_idle`: such a session counts as activity without a job.
pub fn sessions(config_dir: &Path, procs: &[(u32, String)], confirmed: bool, count_idle: bool) -> Res<Vec<ColabSession>> {
    let file = config_dir.join("sessions.json");
    if !file.exists() {
        return Ok(Vec::new());
    }
    // Only the position of a parse error is reported: serde messages can quote values (tokens).
    let map: BTreeMap<String, Entry> = serde_json::from_str(&read_to_string(&file)?)
        .map_err(|e| format!("colab sessions.json: unexpected format at line {} column {}", e.line(), e.column()))?;
    let now = iso_utc(now_unix());
    let mut out = Vec::new();
    for (name, e) in map {
        if !valid_name(&name) {
            continue;
        }
        let last_event = read_to_string(&config_dir.join("history").join(format!("{name}.jsonl")))
            .ok()
            .and_then(|t| t.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_string))
            .and_then(|l| serde_json::from_str::<HistoryEvent>(&l).ok())
            .and_then(|h| h.event_type.map(|t| format!("{t} at {}", h.timestamp.unwrap_or_default())));
        // ISO timestamps of the same shape compare correctly as text (first 19 chars).
        let token_expired = e.token_expires_at.as_deref().and_then(|t| t.get(..19)).zip(now.get(..19)).map(|(t, n)| t < n);
        let local: Vec<u32> = procs.iter().filter(|(_, c)| session_from_cmdline(c).as_deref() == Some(name.as_str())).map(|(p, _)| *p).collect();
        let running_job = e.running.is_some();
        let ended = last_event.as_deref().is_some_and(|l| l.starts_with("session_terminated"));
        let le = e.last_execution.unwrap_or_default();
        let state = if running_job || !local.is_empty() {
            "running"
        } else if confirmed {
            "connected"
        } else if ended {
            "ended"
        } else if token_expired == Some(true) {
            "expired"
        } else {
            "connected?" // only the live check (off by default) could tell
        };
        out.push(ColabSession {
            hardware: [e.variant, e.accelerator, e.machine_shape].into_iter().flatten().collect::<Vec<_>>().join(" / "),
            // Only the file name of the last run (never a path or arguments).
            last_execution: le.first().cloned().flatten().map(|s| last_run_name(&s)),
            last_execution_at: le.get(2).cloned().flatten(),
            counts_as_activity: running_job || !local.is_empty() || (confirmed && count_idle),
            running_job,
            token_expired,
            last_event,
            local_processes: local,
            state,
            name,
        });
    }
    Ok(out)
}

/// The only command this app ever gives the colab CLI. Others can create a runtime that costs money,
/// end a session or run code.
const STATUS: [&str; 1] = ["status"];
const STATUS_TIMEOUT: Duration = Duration::from_secs(20);

/// Run `colab status`. The CLI contacts Google, removes sessions that no longer exist from its own
/// list and renews the access of the others. Its output is dropped: it can hold addresses and, when
/// it fails, parts of a sign-in.
pub fn ask_cli(exe: &Path) -> bool {
    run_tied(exe, &STATUS, STATUS_TIMEOUT)
}

/// The optional live check: asks now and then on a thread, so a slow CLI never holds anything up.
#[derive(Default)]
pub struct LiveCheck {
    asking: Option<Receiver<bool>>,
    asked: Option<Instant>,
    confirmed: Option<Instant>,
    /// The last answer was a failure.
    pub failed: bool,
}

impl LiveCheck {
    /// The check is not in use now: trust nothing from before. A running one is not asked again.
    pub fn forget(&mut self) {
        self.confirmed = None;
        self.failed = false;
    }

    /// True = a recent check succeeded. `hold` = do not ask now: no session is known, or a local
    /// colab process works (the CLI could write its older copy of the session over the job's).
    pub fn tick(&mut self, every: Duration, hold: bool, now: Instant, ask: impl FnOnce() -> bool + Send + 'static) -> bool {
        let answer = self.asking.as_ref().map(Receiver::try_recv);
        match answer {
            Some(Err(TryRecvError::Empty)) => {}
            Some(r) => {
                self.asking = None;
                self.failed = r != Ok(true);
                // As old as the question: the answer may have waited here while the check was not used.
                self.confirmed = if self.failed { None } else { self.asked };
            }
            None if !hold && self.asked.is_none_or(|t| now.saturating_duration_since(t) >= every) => {
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let _ = tx.send(ask());
                });
                self.asking = Some(rx);
                self.asked = Some(now);
            }
            None => {}
        }
        self.confirmed.is_some_and(|t| now.saturating_duration_since(t) <= every * 2 + STATUS_TIMEOUT)
    }
}

/// The Colab tool's running commands, without those this process started: PID and command line.
pub fn local_commands(all: &[crate::procs::Proc]) -> Vec<(u32, String)> {
    let own = std::process::id();
    let colab = all.iter().filter(|p| crate::util::stem(&p.name).eq_ignore_ascii_case("colab") && p.ppid != own);
    colab.filter_map(|p| crate::procs::details(p.pid, true, Some(p.created)).cmdline.map(|c| (p.pid, c))).collect()
}

/// The folder where the CLI keeps its sessions.
pub fn state_dir(home: &Path) -> PathBuf {
    home.join(".config").join("colab-cli")
}

/// Where `uv tool install` puts the CLI.
pub fn default_exe(home: &Path) -> PathBuf {
    home.join(".local").join("bin").join(format!("colab{}", crate::util::EXE))
}

/// A code cell from a session's history: its code and the Jupyter outputs the CLI kept.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub code: String,
    pub outputs: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Logged {
    event_type: Option<String>,
    code: Option<String>,
    outputs: Option<Vec<serde_json::Value>>,
    variant: Option<String>,
    accelerator: Option<String>,
}

fn history_file(config_dir: &Path, name: &str) -> PathBuf {
    config_dir.join("history").join(format!("{name}.jsonl"))
}

/// Sessions with a history, ended ones too: (name, when it last changed). Newest first.
pub fn history(config_dir: &Path) -> Vec<(String, std::time::SystemTime)> {
    let Ok(rd) = std::fs::read_dir(config_dir.join("history")) else { return Vec::new() };
    let mut out: Vec<_> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().strip_suffix(".jsonl")?.to_string();
            Some((name, e.metadata().ok()?.modified().ok()?)).filter(|(n, _)| valid_name(n))
        })
        .collect();
    out.sort_by_key(|e| std::cmp::Reverse(e.1));
    out
}

fn logged(config_dir: &Path, name: &str) -> Res<Vec<Logged>> {
    if !valid_name(name) {
        return Err("not a session name".into());
    }
    let text = read_to_string(&history_file(config_dir, name))?;
    Ok(text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
}

/// The hardware of the newest start of a session, as "GPU / L4" ("" if unknown).
pub fn started_on(config_dir: &Path, name: &str) -> String {
    let started = logged(config_dir, name).unwrap_or_default().into_iter().rev().find(|l| l.event_type.as_deref() == Some("session_created"));
    started.map(|l| [l.variant, l.accelerator].into_iter().flatten().collect::<Vec<_>>().join(" / ")).unwrap_or_default()
}

/// The code that ran in a session, oldest first: what was executed, and the CLI's own installs.
pub fn cells(config_dir: &Path, name: &str) -> Res<Vec<Cell>> {
    let mut out: Vec<Cell> = Vec::new();
    for l in logged(config_dir, name)? {
        match (l.event_type.as_deref(), l.code) {
            (Some("execution" | "automation"), Some(code)) => out.push(Cell { code: code.trim_matches('\n').to_string(), outputs: l.outputs.unwrap_or_default() }),
            (Some("automation_result"), _) => {
                if let Some(c) = out.last_mut() {
                    c.outputs.extend(l.outputs.unwrap_or_default());
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// The text of an output, as Colab shows it under a cell.
pub fn output_text(o: &serde_json::Value) -> String {
    let text = |v: &serde_json::Value| match v {
        serde_json::Value::Array(a) => a.iter().filter_map(|s| s.as_str()).collect(),
        v => v.as_str().unwrap_or_default().to_string(),
    };
    match o["output_type"].as_str() {
        Some("stream") => text(&o["text"]),
        Some("error") => format!("{}: {}", o["ename"].as_str().unwrap_or("Error"), o["evalue"].as_str().unwrap_or_default()),
        _ if o["data"].get("image/png").is_some() => "[picture]".into(),
        _ => text(&o["data"]["text/plain"]),
    }
}

/// A notebook (nbformat 4) of the cells, readable by Colab and Jupyter.
pub fn ipynb(cells: &[Cell]) -> String {
    let cells: Vec<serde_json::Value> = cells
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let n = i + 1;
            let outputs: Vec<serde_json::Value> = c.outputs.iter().cloned().map(|mut o| {
                if o["output_type"] == "execute_result" && o.get("execution_count").is_none() {
                    o["execution_count"] = n.into();
                }
                o
            }).collect();
            serde_json::json!({"cell_type": "code", "id": format!("cell-{n}"), "execution_count": n, "metadata": {}, "source": c.code, "outputs": outputs})
        })
        .collect();
    let nb = serde_json::json!({"nbformat": 4, "nbformat_minor": 5, "metadata": {"kernelspec": {"name": "python3", "display_name": "Python 3", "language": "python"}, "language_info": {"name": "python"}}, "cells": cells});
    serde_json::to_string_pretty(&nb).unwrap_or_default()
}

/// Write the session's notebook into `folder` under a free name. Returns its path.
pub fn save_notebook(config_dir: &Path, name: &str, folder: &Path) -> Res<PathBuf> {
    let text = ipynb(&cells(config_dir, name)?);
    use std::io::Write;
    for i in 1..1000 {
        let path = folder.join(if i == 1 { format!("{name}.ipynb") } else { format!("{name} ({i}).ipynb") });
        // create_new: a file that appeared meanwhile is never written over.
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => return f.write_all(text.as_bytes()).map(|()| path.clone()).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Err("no free file name".into())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn reads_allow_listed_fields_and_never_keeps_tokens() {
        let dir = std::env::temp_dir().join(format!("nocturnal-colab-{}", crate::util::new_run_id()));
        std::fs::create_dir_all(dir.join("history")).unwrap();
        std::fs::write(
            dir.join("sessions.json"),
            r#"{"gpu1":{"name":"gpu1","token":"SECRET-TOKEN","url":"https://secret","variant":"GPU","accelerator":"L4",
               "machine_shape":"STANDARD","token_expires_at":"2000-01-01T00:00:00.1Z","last_execution":["a.py",null,"2026-12-09 16:44:30"],"running":null},
               "busy":{"token":"T2","running":{"job":"x"},"token_expires_at":"2999-01-01T00:00:00Z"}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("history").join("gpu1.jsonl"), "{\"timestamp\":\"t\",\"event_type\":\"session_terminated\",\"reason\":\"r\"}\n").unwrap();
        let s = sessions(&dir, &[(77, "colab.exe status -s busy".into())], false, true).unwrap();
        let text = serde_json::to_string(&s).unwrap();
        assert!(!text.contains("SECRET") && !text.contains("https://secret") && !text.contains("T2"));
        let gpu1 = s.iter().find(|x| x.name == "gpu1").unwrap();
        assert_eq!((gpu1.state, gpu1.counts_as_activity, gpu1.token_expired), ("ended", false, Some(true)));
        assert_eq!(gpu1.hardware, "GPU / L4 / STANDARD");
        let busy = s.iter().find(|x| x.name == "busy").unwrap();
        assert!(busy.running_job && busy.counts_as_activity && busy.local_processes == vec![77]);
        // After a live check every listed session exists; whether an idle one counts is a setting.
        let idle = |count| sessions(&dir, &[], true, count).unwrap().into_iter().find(|x| x.name == "gpu1").map(|x| (x.state, x.counts_as_activity));
        assert_eq!(idle(false), Some(("connected", false)));
        assert_eq!(idle(true), Some(("connected", true)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_live_check_asks_at_its_pace_and_never_trusts_an_old_or_failed_answer() {
        assert_eq!(STATUS, ["status"]);
        let (t0, every) = (Instant::now(), Duration::from_secs(60));
        let at = |s: u64| t0 + Duration::from_secs(s);
        let (tx, asked) = channel();
        let ask = |ok: bool| {
            let tx = tx.clone();
            move || {
                let _ = tx.send(());
                ok
            }
        };
        // The answer comes from a thread: tick (which then does not ask again) until it is in.
        let settle = |c: &mut LiveCheck, s: u64| {
            for _ in 0..500 {
                let r = c.tick(every, true, at(s), || false);
                if c.asking.is_none() {
                    return r;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("no answer");
        };
        let mut c = LiveCheck::default();
        assert!(!c.tick(every, true, at(0), ask(true)));
        assert!(asked.try_recv().is_err(), "held back");
        assert!(!c.tick(every, false, at(1), ask(true)), "no answer yet");
        assert!(settle(&mut c, 2) && !c.failed);
        assert_eq!(asked.try_iter().count(), 1);
        assert!(c.tick(every, false, at(30), ask(true)));
        assert!(asked.try_recv().is_err(), "too early to ask again");
        assert!(!c.tick(every, true, at(2 + 141), ask(true)), "held back for long: the old answer is too old");
        // Asked, then not used for an hour: the answer that waited is an hour old.
        c.tick(every, false, at(150), ask(true));
        c.forget();
        assert!(!settle(&mut c, 3750));
        c.tick(every, false, at(4000), ask(false));
        assert!(!settle(&mut c, 4001) && c.failed, "a failure confirms nothing");
    }

    #[test]
    fn a_history_becomes_a_notebook_with_its_outputs() {
        let dir = std::env::temp_dir().join(format!("nocturnal-colab-nb-{}", crate::util::new_run_id()));
        std::fs::create_dir_all(dir.join("history")).unwrap();
        let lines = [
            r#"{"event_type":"session_created","variant":"GPU","accelerator":"T4"}"#,
            r#"{"event_type":"automation","op":"install","code":"\nimport x\n"}"#,
            r#"{"event_type":"automation_result","outputs":[{"output_type":"stream","name":"stdout","text":"ok\n"}]}"#,
            r#"{"event_type":"execution","code":"1+1","outputs":[{"output_type":"execute_result","data":{"text/plain":"2"},"metadata":{}}]}"#,
            r#"{"event_type":"file_operation","op":"upload"}"#,
            "not json",
        ];
        std::fs::write(dir.join("history").join("s1.jsonl"), lines.join("\n")).unwrap();
        assert_eq!(started_on(&dir, "s1"), "GPU / T4");
        let c = cells(&dir, "s1").unwrap();
        assert_eq!(c.iter().map(|c| c.code.as_str()).collect::<Vec<_>>(), ["import x", "1+1"]);
        assert_eq!(c.iter().map(|c| c.outputs.iter().map(output_text).collect::<String>()).collect::<Vec<_>>(), ["ok\n", "2"]);
        let nb: serde_json::Value = serde_json::from_str(&ipynb(&c)).unwrap();
        assert_eq!((nb["nbformat"].as_u64(), nb["cells"][1]["outputs"][0]["execution_count"].as_u64()), (Some(4), Some(2)));
        let p = save_notebook(&dir, "s1", &dir).unwrap();
        assert!(p.ends_with("s1.ipynb") && save_notebook(&dir, "s1", &dir).unwrap().ends_with("s1 (2).ipynb"));
        assert!(cells(&dir, "../s1").is_err(), "only plain session names");
        assert_eq!(history(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn session_names_from_command_lines() {
        assert_eq!(session_from_cmdline("colab exec -s job-l4 x.py").as_deref(), Some("job-l4"));
        assert_eq!(session_from_cmdline("colab --session=h3 run").as_deref(), Some("h3"));
        assert_eq!(session_from_cmdline("colab status"), None);
        assert_eq!(super::last_run_name(r"C:\work\fixa.py --fast"), "fixa.py");
        assert_eq!(super::last_run_name("stdin"), "stdin");
        assert_eq!(super::last_run_name("curl https://user:secret@example.com"), "<hidden>");
    }
}
