//! Recent activity of an agent session from its own transcript.
//! Only the newest part of the file is read (through the secret-path guard), with strict parsers
//! that keep message type, time, tool names and a few harmless tool fields. Everything else is
//! skipped: user prompts, tool outputs, and the transcript lines that carry a credential
//! (Claude Code transcripts contain such lines). Results are for the window only, never logged.

use crate::agents::AgentKind;
use crate::secrets::read_tail;
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// The newest part of a transcript that is read (enough for the last steps).
pub const TAIL: u64 = 512 * 1024;
pub const STEPS: usize = 20;
const TEXT_MAX: usize = 80;

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// ISO time as written by the CLI.
    pub time: String,
    /// "you" (a prompt, never shown), "assistant", "tool result", Antigravity step types, …
    pub kind: String,
    pub tool: Option<String>,
    /// "ok", "error", "running", …
    pub status: String,
    /// One line: a tool's description or file name, or the start of the assistant's text.
    pub text: String,
}

/// Session ids are UUID-like; anything else could walk out of the folder.
fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// One line of display text: first line, at most 80 characters, hidden if it looks secret.
pub fn one_line(s: &str) -> String {
    let first = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if crate::agents::looks_secret(first) {
        return "<hidden>".into();
    }
    let mut out: String = first.chars().take(TEXT_MAX).collect();
    if first.chars().count() > TEXT_MAX {
        out.push('…');
    }
    out
}

/// A line longer than this is a picture or a long output, not a step.
const LONG_LINE: usize = 64 * 1024;
const TAIL_MAX: u64 = 8 << 20;

fn last_lines(path: &Path) -> Vec<String> {
    let mut size = TAIL;
    loop {
        let Ok(t) = read_tail(path, size) else { return Vec::new() };
        // The first line of the tail may be cut in half: drop it unless the whole file was read.
        let whole = std::fs::metadata(path).is_ok_and(|m| m.len() <= size);
        let lines = || t.lines().skip(usize::from(!whole)).filter(|l| !l.trim().is_empty());
        // Pictures an agent looks at lie in its transcript, and one can fill the whole tail: then further back.
        let steps: usize = lines().map(str::len).filter(|l| *l < LONG_LINE).sum();
        if whole || size >= TAIL_MAX || steps as u64 >= TAIL / 4 {
            return lines().map(str::to_string).collect();
        }
        size *= 4;
    }
}

// ------------------------------------------------------------------ Claude Code

/// `~/.claude/projects/<any>/<sessionId>.jsonl`.
pub fn claude_transcript(home: &Path, session_id: &str) -> Option<PathBuf> {
    if !safe_id(session_id) {
        return None;
    }
    let file = format!("{session_id}.jsonl");
    std::fs::read_dir(home.join(".claude").join("projects")).ok()?.flatten().map(|d| d.path().join(&file)).find(|p| p.is_file())
}

#[derive(Deserialize)]
struct CLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    message: Option<CMessage>,
}
#[derive(Deserialize)]
struct CMessage {
    content: Option<serde_json::Value>,
}
/// Only these tool inputs are ever looked at: short, descriptive, not secrets by design.
#[derive(Deserialize, Default)]
struct ToolInput {
    description: Option<String>,
    file_path: Option<String>,
    pattern: Option<String>,
}

pub fn claude_steps(path: &Path) -> Vec<Step> {
    let mut out = Vec::new();
    for l in last_lines(path) {
        let Ok(c) = serde_json::from_str::<CLine>(&l) else { continue };
        let (Some(kind), Some(m)) = (c.kind.as_deref(), c.message) else { continue };
        let time = c.timestamp.unwrap_or_default();
        let blocks = match m.content {
            Some(serde_json::Value::Array(a)) => a,
            Some(serde_json::Value::String(_)) if kind == "user" => {
                out.push(Step { time, kind: "you".into(), tool: None, status: "ok".into(), text: "(prompt not shown)".into() });
                continue;
            }
            _ => continue,
        };
        for b in blocks {
            let t = b.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match (kind, t) {
                ("assistant", "tool_use") => {
                    let name = b.get("name").and_then(|v| v.as_str()).unwrap_or("tool").to_string();
                    let input: ToolInput = b.get("input").and_then(|i| serde_json::from_value(i.clone()).ok()).unwrap_or_default();
                    let text = input
                        .description
                        .map(|d| one_line(&d))
                        .or_else(|| input.file_path.map(|f| f.rsplit(['\\', '/']).next().unwrap_or("").to_string()))
                        .or_else(|| input.pattern.map(|p| one_line(&p)))
                        .unwrap_or_default();
                    out.push(Step { time: time.clone(), kind: "tool call".into(), tool: Some(name), status: "running".into(), text });
                }
                ("assistant", "text") => {
                    let text = one_line(b.get("text").and_then(|v| v.as_str()).unwrap_or(""));
                    if !text.is_empty() {
                        out.push(Step { time: time.clone(), kind: "assistant".into(), tool: None, status: "ok".into(), text });
                    }
                }
                ("user", "tool_result") => {
                    let err = b.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false);
                    // The result belongs to the newest open call: mark it done (output never read).
                    if let Some(s) = out.iter_mut().rev().find(|s| s.kind == "tool call" && s.status == "running") {
                        s.status = if err { "error".into() } else { "ok".into() };
                    }
                }
                ("user", "text") => out.push(Step { time: time.clone(), kind: "you".into(), tool: None, status: "ok".into(), text: "(prompt not shown)".into() }),
                _ => {}
            }
        }
    }
    let skip = out.len().saturating_sub(STEPS);
    out.split_off(skip)
}

// ------------------------------------------------------------------ Antigravity

/// `brain/<id>/.system_generated/logs/transcript.jsonl` in the IDE and CLI data roots.
pub fn antigravity_transcript(home: &Path, conversation_id: &str) -> Option<PathBuf> {
    if !safe_id(conversation_id) {
        return None;
    }
    ["antigravity", "antigravity-cli"]
        .iter()
        .map(|r| home.join(".gemini").join(r).join("brain").join(conversation_id).join(".system_generated").join("logs").join("transcript.jsonl"))
        .find(|p| p.is_file())
}

/// The most recently written Antigravity transcript ("probable" match for an agy process
/// without a conversation id on its command line).
pub fn newest_antigravity_transcript(home: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for root in ["antigravity", "antigravity-cli"] {
        let Ok(dirs) = std::fs::read_dir(home.join(".gemini").join(root).join("brain")) else { continue };
        for d in dirs.flatten() {
            let p = d.path().join(".system_generated").join("logs").join("transcript.jsonl");
            if let Ok(t) = std::fs::metadata(&p).and_then(|m| m.modified())
                && best.as_ref().is_none_or(|(bt, _)| t > *bt)
            {
                best = Some((t, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

#[derive(Deserialize)]
struct ALine {
    #[serde(rename = "type")]
    kind: Option<String>,
    created_at: Option<String>,
    status: Option<String>,
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<ACall>,
}
#[derive(Deserialize)]
struct ACall {
    name: Option<String>,
}

pub fn antigravity_steps(path: &Path) -> Vec<Step> {
    let mut out = Vec::new();
    for l in last_lines(path) {
        let Ok(a) = serde_json::from_str::<ALine>(&l) else { continue };
        let kind = a.kind.unwrap_or_default();
        let text = match kind.as_str() {
            "USER_INPUT" => "(prompt not shown)".to_string(),
            "PLANNER_RESPONSE" => one_line(a.content.as_deref().unwrap_or("")),
            _ => String::new(), // tool steps: their output is not read
        };
        let tool = a.tool_calls.iter().filter_map(|c| c.name.clone()).collect::<Vec<_>>().join(", ");
        out.push(Step {
            time: a.created_at.unwrap_or_default(),
            kind: kind.to_lowercase().replace('_', " "),
            tool: (!tool.is_empty()).then_some(tool),
            status: a.status.unwrap_or_default().to_lowercase(),
            text,
        });
    }
    let skip = out.len().saturating_sub(STEPS);
    out.split_off(skip)
}

/// `--conversation <id>`, `--resume <id>`, `-r <id>` (or `=id`) on an agy command line.
pub fn conversation_id(cmdline: &str) -> Option<String> {
    let words: Vec<&str> = cmdline.split_whitespace().map(|w| w.trim_matches('"')).collect();
    words.iter().enumerate().find_map(|(i, w)| match *w {
        "--conversation" | "--resume" | "-r" => words.get(i + 1).map(|s| s.to_string()),
        _ => w.strip_prefix("--conversation=").or_else(|| w.strip_prefix("--resume=")).map(str::to_string),
    })
}

/// The transcript of an agent process, and whether it is only a "probable" match (Antigravity
/// without a conversation id on its command line: the most recently written one).
/// `raw_cmdline` is used for matching only and never shown.
pub fn transcript_for(home: &Path, row: &crate::agents::AgentRow, raw_cmdline: Option<&str>) -> Option<(PathBuf, bool)> {
    match row.kind {
        AgentKind::ClaudeCode => row.claude_session.as_ref().and_then(|s| s.session_id.as_deref()).and_then(|id| claude_transcript(home, id)).map(|p| (p, false)),
        AgentKind::Antigravity => raw_cmdline
            .and_then(conversation_id)
            .and_then(|id| antigravity_transcript(home, &id))
            .map(|p| (p, false))
            .or_else(|| newest_antigravity_transcript(home).map(|p| (p, true))),
        AgentKind::Codex | AgentKind::OpenCode => row.claude_session.as_ref().and_then(|s| s.transcript.clone()).map(|p| (p, false)),
        AgentKind::Other(_) => gemini_dir(row.kind).and_then(|d| newest_gemini_session(home, d)).map(|p| (p, true)),
        AgentKind::Colab => None,
    }
}

/// When a transcript last changed. (OpenCode's are no files, see `talks`.)
pub fn changed(path: &Path, kind: AgentKind) -> Option<std::time::SystemTime> {
    if kind == AgentKind::OpenCode { crate::talks::opencode_changed(path) } else { std::fs::metadata(path).and_then(|m| m.modified()).ok() }
}

pub fn steps_of(path: &Path, kind: AgentKind) -> Vec<Step> {
    match kind {
        AgentKind::ClaudeCode => claude_steps(path),
        AgentKind::Codex => codex_steps(path),
        AgentKind::OpenCode => crate::talks::opencode_steps(path),
        k if gemini_dir(k).is_some() => gemini_steps(path),
        AgentKind::Antigravity | AgentKind::Colab | AgentKind::Other(_) => antigravity_steps(path),
    }
}

// ------------------------------------------------------------------ Gemini CLI and its forks

/// The folder of a Gemini-CLI-like agent (Qwen Code is built from Gemini CLI and keeps the same files).
pub fn gemini_dir(kind: AgentKind) -> Option<&'static str> {
    match kind {
        AgentKind::Other("Gemini CLI") => Some(".gemini"),
        AgentKind::Other("Qwen Code") => Some(".qwen"),
        _ => None,
    }
}

/// The newest session: `~/<dir>/tmp/<project>/chats/session-*.jsonl` (older versions: `.json`).
pub fn newest_gemini_session(home: &Path, dir: &str) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for project in std::fs::read_dir(home.join(dir).join("tmp")).ok()?.flatten() {
        let Ok(chats) = std::fs::read_dir(project.path().join("chats")) else { continue };
        for c in chats.flatten() {
            let name = c.file_name().to_string_lossy().to_string();
            if name.starts_with("session-") && (name.ends_with(".jsonl") || name.ends_with(".json"))
                && let Ok(t) = c.metadata().and_then(|m| m.modified())
                && best.as_ref().is_none_or(|(bt, _)| t > *bt)
            {
                best = Some((t, c.path()));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// The messages as the CLI left them. The `.jsonl` file is a log: a later line with the same id
/// replaces the earlier one, and a `$set` of `messages` replaces them all.
fn gemini_records(path: &Path) -> Vec<serde_json::Value> {
    let Ok(text) = crate::secrets::read_to_string(path) else { return Vec::new() };
    if let Ok(serde_json::Value::Object(o)) = serde_json::from_str::<serde_json::Value>(&text) {
        return o.get("messages").and_then(|m| m.as_array()).cloned().unwrap_or_default();
    }
    let mut out: Vec<serde_json::Value> = Vec::new();
    for l in text.lines() {
        let Ok(j) = serde_json::from_str::<serde_json::Value>(l) else { continue };
        if let Some(all) = j.pointer("/$set/messages").and_then(|m| m.as_array()) {
            out.clone_from(all);
        } else if j["type"].is_string() && j["id"].is_string() {
            match out.iter_mut().find(|m| m["id"] == j["id"]) {
                Some(m) => *m = j,
                None => out.push(j),
            }
        }
    }
    out
}

/// A message's words: a plain string, or the text parts of a list.
fn gemini_text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str().or(p.as_str())).collect::<Vec<_>>().join(""),
        v => v.as_str().unwrap_or_default().to_string(),
    }
}

pub fn gemini_steps(path: &Path) -> Vec<Step> {
    let mut out = Vec::new();
    for m in gemini_records(path) {
        let time = m["timestamp"].as_str().unwrap_or_default().to_string();
        let step = |kind: &str, tool: Option<String>, status: &str, text: String| Step { time: time.clone(), kind: kind.into(), tool, status: status.into(), text };
        match m["type"].as_str() {
            Some("user") => out.push(step("you", None, "ok", "(prompt not shown)".into())),
            Some("gemini") => {
                let words = gemini_text(&m["content"]);
                if !words.trim().is_empty() {
                    out.push(step("assistant", None, "ok", one_line(&words)));
                }
                for c in m["toolCalls"].as_array().map(Vec::as_slice).unwrap_or_default() {
                    let status = match c["status"].as_str().unwrap_or("") {
                        s if s.contains("error") || s == "cancelled" => "error",
                        "executing" | "scheduled" | "validating" | "awaiting_approval" => "running",
                        _ => "ok",
                    };
                    out.push(step("tool call", c["name"].as_str().map(str::to_string), status, one_line(c["description"].as_str().unwrap_or(""))));
                }
            }
            Some("error") => out.push(step("error", None, "error", one_line(&gemini_text(&m["content"])))),
            _ => {}
        }
    }
    let skip = out.len().saturating_sub(STEPS);
    out.split_off(skip)
}

/// The newest reply's token counts and model.
pub fn gemini_context(path: &Path) -> Option<Context> {
    let m = gemini_records(path).into_iter().rev().find(|m| m["type"] == "gemini" && m["tokens"].is_object())?;
    let tokens = n(m["tokens"].get("input")) + n(m["tokens"].get("output"));
    Some(Context { tokens, model: m["model"].as_str().map(str::to_string), estimate: false })
}

fn gemini_messages(path: &Path) -> Vec<(bool, String)> {
    let said = gemini_records(path).into_iter().filter(|m| m["type"] == "user" || m["type"] == "gemini");
    said.map(|m| (m["type"] == "user", gemini_text(&m["content"]).trim().to_string())).filter(|m| !m.1.is_empty()).collect()
}

// ------------------------------------------------------------------ Codex

/// What a line of a Codex session says happened: the finished item, if it is one.
fn codex_item(j: &serde_json::Value) -> Option<&serde_json::Value> {
    (j["payload"]["type"] == "item_completed").then(|| &j["payload"]["item"])
}

/// The text of a `UserMessage` or `AgentMessage`.
fn codex_text(item: &serde_json::Value) -> String {
    item["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n").trim().to_string()
}

pub fn codex_steps(path: &Path) -> Vec<Step> {
    let mut out = Vec::new();
    let mut open = None; // a call without its answer yet
    for l in last_lines(path) {
        let Ok(j) = serde_json::from_str::<serde_json::Value>(&l) else { continue };
        let time = j["timestamp"].as_str().unwrap_or_default().to_string();
        let step = |kind: &str, tool: Option<String>, status: &str, text: String| Step { time: time.clone(), kind: kind.into(), tool, status: status.into(), text };
        match j["payload"]["type"].as_str() {
            Some("custom_tool_call" | "function_call") => open = Some(step("tool call", Some("Bash".into()), "running", String::new())),
            Some("custom_tool_call_output" | "function_call_output" | "task_complete" | "turn_aborted") => open = None,
            _ => {}
        }
        let Some(i) = codex_item(&j) else { continue };
        let call = |tool: &str, failed: bool, text: String| Some(step("tool call", Some(tool.into()), if failed { "error" } else { "ok" }, text));
        out.extend(match i["type"].as_str() {
            Some("UserMessage") => Some(step("you", None, "ok", "(prompt not shown)".into())),
            Some("AgentMessage") => Some(codex_text(i)).filter(|t| !t.is_empty()).map(|t| step("assistant", None, "ok", one_line(&t))),
            Some("CommandExecution") => {
                let command = i["command"].as_array().and_then(|c| c.last()).and_then(|c| c.as_str()).unwrap_or_default();
                call("Bash", i["exit_code"].as_i64().is_some_and(|c| c != 0), crate::talks::command_start(command))
            }
            Some("FileChange") => {
                let files: Vec<&str> = i["changes"].as_object().into_iter().flatten().filter_map(|(f, _)| f.rsplit(['\\', '/']).next()).collect();
                call("Edit", i["status"] == "failed", files.join(", "))
            }
            Some("McpToolCall") => call(&format!("mcp__{}__{}", i["server"].as_str().unwrap_or_default(), i["tool"].as_str().unwrap_or_default()), i["status"] == "failed", String::new()),
            Some("Extension") if i["kind"] == "web.search" => call("WebSearch", false, String::new()),
            _ => None,
        });
    }
    out.extend(open);
    let skip = out.len().saturating_sub(STEPS);
    out.split_off(skip)
}

/// The size after the newest answer, as Codex counted it.
pub fn codex_context(path: &Path) -> Option<Context> {
    let (mut model, mut tokens) = (None, None);
    for l in last_lines(path) {
        let Ok(j) = serde_json::from_str::<serde_json::Value>(&l) else { continue };
        if j["type"] == "turn_context" {
            model = j["payload"]["model"].as_str().map(str::to_string);
        }
        tokens = j.pointer("/payload/info/last_token_usage/total_tokens").and_then(|v| v.as_u64()).or(tokens);
    }
    tokens.map(|tokens| Context { tokens, model, estimate: false })
}

// ------------------------------------------------------------------ Context size

/// How full a session's context is, from token counts the CLI itself wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct Context {
    pub tokens: u64,
    pub model: Option<String>,
    /// Antigravity counts and Claude's post-compaction size are estimates; Claude's usage is exact.
    pub estimate: bool,
}

fn n(v: Option<&serde_json::Value>) -> u64 {
    v.and_then(serde_json::Value::as_u64).unwrap_or(0)
}

/// Claude Code: the newest main-thread assistant `message.usage` (input + cache writes + cache
/// reads + output). A compaction resets it to `compactMetadata.postTokens` (an estimate).
/// Sub-agent (`isSidechain`) and `<synthetic>` lines are not the session's context.
pub fn claude_context(path: &Path) -> Option<Context> {
    let mut cur: Option<Context> = None;
    for l in last_lines(path) {
        let Ok(j) = serde_json::from_str::<serde_json::Value>(&l) else { continue };
        if j.get("isSidechain").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        match j.get("type").and_then(|v| v.as_str()) {
            Some("assistant") => {
                let m = j.get("message");
                let model = m.and_then(|m| m.get("model")).and_then(|v| v.as_str());
                let Some(u) = m.and_then(|m| m.get("usage")) else { continue };
                if model == Some("<synthetic>") {
                    continue;
                }
                let tokens = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens"].iter().map(|k| n(u.get(*k))).sum();
                cur = Some(Context { tokens, model: model.map(str::to_string), estimate: false });
            }
            Some("system") if j.get("subtype").and_then(|v| v.as_str()) == Some("compact_boundary") => {
                let model = cur.take().and_then(|c| c.model);
                cur = j.pointer("/compactMetadata/postTokens").and_then(|v| v.as_u64()).map(|tokens| Context { tokens, model, estimate: true });
            }
            _ => {}
        }
    }
    cur
}

/// Antigravity: `input_tokens + cache_read_tokens + output_tokens` of the newest
/// `PLANNER_RESPONSE`; unknown again after a `CHECKPOINT` (compaction). Always an estimate.
pub fn antigravity_context(path: &Path) -> Option<Context> {
    let mut cur: Option<Context> = None;
    for l in last_lines(path) {
        let Ok(j) = serde_json::from_str::<serde_json::Value>(&l) else { continue };
        match j.get("type").and_then(|v| v.as_str()) {
            Some("PLANNER_RESPONSE") if j.get("input_tokens").is_some() => {
                let tokens = ["input_tokens", "cache_read_tokens", "output_tokens"].iter().map(|k| n(j.get(*k))).sum();
                cur = Some(Context { tokens, model: j.get("model").and_then(|v| v.as_str()).map(str::to_string), estimate: true });
            }
            Some("CHECKPOINT") => cur = None,
            _ => {}
        }
    }
    cur
}

pub fn context_of(path: &Path, kind: AgentKind) -> Option<Context> {
    match kind {
        AgentKind::ClaudeCode => claude_context(path),
        AgentKind::Codex => codex_context(path),
        AgentKind::OpenCode => crate::talks::opencode_context(path),
        k if gemini_dir(k).is_some() => gemini_context(path),
        AgentKind::Antigravity | AgentKind::Colab | AgentKind::Other(_) => antigravity_context(path),
    }
}

/// The window size for a model from the `context_windows` setting: the longest key the model
/// name starts with (case ignored). None if nothing matches: no size is ever guessed.
pub fn window_for(model: &str, table: &std::collections::BTreeMap<String, u64>) -> Option<u64> {
    let m = model.to_ascii_lowercase();
    table.iter().filter(|(k, _)| m.starts_with(&k.to_ascii_lowercase())).max_by_key(|(k, _)| k.len()).map(|(_, v)| *v)
}

fn thousands(v: u64) -> String {
    let s = v.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl Context {
    pub fn window(&self, table: &std::collections::BTreeMap<String, u64>) -> Option<u64> {
        self.model.as_deref().and_then(|m| window_for(m, table))
    }

    /// "250,000 tokens of 1,000,000 (25 %)", or "~ 5,150 tokens (estimate)" with no known window.
    pub fn label(&self, table: &std::collections::BTreeMap<String, u64>) -> String {
        let mut s = format!("{}{} tokens", if self.estimate { "~ " } else { "" }, thousands(self.tokens));
        if let Some(w) = self.window(table).filter(|w| *w > 0) {
            s.push_str(&format!(" of {} ({} %)", thousands(w), self.tokens * 100 / w));
        }
        if self.estimate {
            s.push_str(" (estimate)");
        }
        s
    }
}

/// The messages in the newest `bytes` of a transcript, oldest first: (written by the user, text).
/// Only for the user's own window, never logged. Tool calls, results and everything the CLI itself
/// put into the conversation are left out.
pub fn messages(path: &Path, kind: AgentKind, bytes: u64) -> Vec<(bool, String)> {
    let claude = kind == AgentKind::ClaudeCode;
    let mut out: Vec<(bool, String)> = Vec::new();
    if kind == AgentKind::OpenCode {
        return crate::talks::opencode_messages(path, bytes > TAIL);
    }
    if gemini_dir(kind).is_some() {
        return gemini_messages(path);
    }
    for l in read_tail(path, bytes).unwrap_or_default().lines() {
        let Ok(j) = serde_json::from_str::<serde_json::Value>(l) else { continue };
        if kind == AgentKind::Codex {
            let item = codex_item(&j).filter(|i| i["type"] == "UserMessage" || i["type"] == "AgentMessage");
            out.extend(item.map(|i| (i["type"] == "UserMessage", codex_text(i))).filter(|m| !m.1.is_empty()));
            continue;
        }
        let user = j["type"] == if claude { "user" } else { "USER_INPUT" };
        if !(user || j["type"] == if claude { "assistant" } else { "PLANNER_RESPONSE" }) || ["isSidechain", "isMeta", "isCompactSummary"].iter().any(|k| j[*k] == true) {
            continue;
        }
        let content = if claude { &j["message"]["content"] } else { &j["content"] };
        let blocks = content.as_array().map(Vec::as_slice).unwrap_or_default();
        for t in blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).chain(content.as_str()) {
            // Antigravity puts the user's words into a tag, with its own notes behind it.
            let t = t.split_once("<USER_REQUEST>").filter(|_| user && !claude).map_or(t, |(_, r)| r.split("</USER_REQUEST>").next().unwrap_or(r)).trim();
            // "<command-name>", "<system-reminder>" and the like come from the CLI, not the user.
            if !t.is_empty() && !(user && (t.starts_with('<') || t.starts_with("[Request interrupted"))) {
                out.push((user, t.to_string()));
            }
        }
    }
    out
}

/// The one-line summary for the agent tree: the newest step that says something.
pub fn summary(steps: &[Step]) -> Option<String> {
    let s = steps.iter().rev().find(|s| s.tool.is_some() || (!s.text.is_empty() && s.kind != "you"))?;
    Some(match (&s.tool, s.text.is_empty()) {
        (Some(t), false) => format!("{t}: {}", s.text),
        (Some(t), true) => t.clone(),
        (None, _) => s.text.clone(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_codex_session_reads_like_the_others() {
        let p = write("codex.jsonl", &[
            r#"{"timestamp":"2026-12-14T13:45:43.680Z","type":"turn_context","payload":{"model":"gpt-6"}}"#,
            r#"{"timestamp":"t1","type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"Fix it"}]}}}"#,
            r#"{"timestamp":"t2","type":"response_item","payload":{"type":"message","role":"user","content":[{"text":"<environment_context>"}]}}"#,
            r#"{"timestamp":"t3","type":"event_msg","payload":{"type":"item_completed","item":{"type":"CommandExecution","command":["powershell.exe","-Command","cargo test --token=x"],"exit_code":1}}}"#,
            r#"{"timestamp":"t4","type":"event_msg","payload":{"type":"item_completed","item":{"type":"FileChange","changes":{"C:\\x\\main.rs":{"type":"add"}},"status":"completed"}}}"#,
            r#"{"timestamp":"t5","type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","content":[{"type":"Text","text":"Fixed."}]}}}"#,
            r#"{"timestamp":"t6","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":23509}}}}"#,
            r#"{"timestamp":"t7","type":"response_item","payload":{"type":"custom_tool_call","name":"exec"}}"#,
        ]);
        assert_eq!(messages(&p, AgentKind::Codex, 99_999), [(true, "Fix it".into()), (false, "Fixed.".into())]);
        let steps = codex_steps(&p);
        assert_eq!(steps.iter().map(|s| (s.tool.as_deref(), s.status.as_str(), s.text.as_str())).collect::<Vec<_>>(), [
            (None, "ok", "(prompt not shown)"),
            (Some("Bash"), "error", "cargo test"),
            (Some("Edit"), "ok", "main.rs"),
            (None, "ok", "Fixed."),
            (Some("Bash"), "running", ""),
        ]);
        assert_eq!(codex_context(&p).unwrap(), Context { tokens: 23509, model: Some("gpt-6".into()), estimate: false });
    }

    #[test]
    fn a_picture_in_the_transcript_does_not_hide_the_steps_before_it() {
        let call = r#"{"type":"assistant","timestamp":"t1","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"/x/a.png"}}]}}"#;
        let picture = format!(r#"{{"type":"user","timestamp":"t2","message":{{"content":[{{"type":"tool_result","content":"{}"}}]}}}}"#, "A".repeat(900_000));
        let p = write("picture.jsonl", &[call, &picture]);
        let steps = claude_steps(&p);
        assert_eq!(steps.iter().map(|s| (s.tool.as_deref(), s.status.as_str(), s.text.as_str())).collect::<Vec<_>>(), [(Some("Read"), "ok", "a.png")]);
    }

    #[test]
    fn a_conversation_is_what_the_two_said_to_each_other() {
        use AgentKind::{Antigravity, ClaudeCode};
        let p = write("talk-agy.jsonl", &[
            r#"{"type":"USER_INPUT","content":"<USER_REQUEST>\nMake it blue\n</USER_REQUEST>\n<ADDITIONAL_METADATA>x</ADDITIONAL_METADATA>"}"#,
            r#"{"type":"GENERIC","content":"tool output"}"#,
            r#"{"type":"PLANNER_RESPONSE","content":""}"#,
            r#"{"type":"PLANNER_RESPONSE","content":"It is blue."}"#,
        ]);
        assert_eq!(messages(&p, Antigravity, 9999), [(true, "Make it blue".into()), (false, "It is blue.".into())]);
        assert_eq!(messages(&p, Antigravity, 60).len(), 1, "a line cut in half is left out");
        let p = write("talk-claude.jsonl", &[r#"{"type":"user","isCompactSummary":true,"message":{"content":"long summary"}}"#, r#"{"type":"user","message":{"content":"hi"}}"#, r#"{"type":"user","message":{"content":"[Request interrupted by user]"}}"#, r#"{"type":"assistant","message":{"content":"The tag <USER_REQUEST>x</USER_REQUEST> is theirs."}}"#]);
        assert_eq!(messages(&p, ClaudeCode, 9999), [(true, "hi".into()), (false, "The tag <USER_REQUEST>x</USER_REQUEST> is theirs.".into())]);
    }

    /// The same files every time, so they do not pile up.
    fn write(name: &str, lines: &[&str]) -> PathBuf {
        let p = std::env::temp_dir().join(format!("na-tr-{name}.jsonl"));
        std::fs::write(&p, lines.join("\n")).unwrap();
        p
    }

    #[test]
    fn gemini_sessions_are_replayed_and_read_like_the_others() {
        let p = write(
            "gem",
            &[
                r#"{"sessionId":"s1","startTime":"2026-12-18T10:00:00Z"}"#,
                r#"{"id":"m1","timestamp":"2026-12-18T10:00:01Z","type":"user","content":[{"text":"secret plan"}]}"#,
                r#"{"id":"m2","timestamp":"2026-12-18T10:00:02Z","type":"gemini","content":"","model":"gemini-3-pro","toolCalls":[{"name":"run_shell_command","status":"executing","description":"npm test"}]}"#,
                r#"{"id":"m2","timestamp":"2026-12-18T10:00:05Z","type":"gemini","content":"Tests pass.","model":"gemini-3-pro","tokens":{"input":1200,"output":30},"toolCalls":[{"name":"run_shell_command","status":"success","description":"npm test"}]}"#,
                r#"{"$set":{"lastUpdated":"2026-12-18T10:00:05Z"}}"#,
            ],
        );
        let s = gemini_steps(&p);
        assert_eq!(s.iter().map(|s| (s.kind.as_str(), s.status.as_str(), s.text.as_str())).collect::<Vec<_>>(), [("you", "ok", "(prompt not shown)"), ("assistant", "ok", "Tests pass."), ("tool call", "ok", "npm test")], "the later m2 replaced the earlier");
        let c = gemini_context(&p).unwrap();
        assert_eq!((c.tokens, c.model.as_deref()), (1230, Some("gemini-3-pro")));
        assert_eq!(messages(&p, AgentKind::Other("Gemini CLI"), TAIL), [(true, "secret plan".to_string()), (false, "Tests pass.".to_string())]);
        let old = write("gem-old", &[r#"{"sessionId":"s0","messages":[{"id":"a","type":"gemini","content":"hi","model":"m","tokens":{"input":5,"output":1}}]}"#]);
        assert_eq!(gemini_context(&old).map(|c| c.tokens), Some(6), "older versions wrote one JSON object");
        assert_eq!((gemini_dir(AgentKind::Other("Qwen Code")), gemini_dir(AgentKind::Other("Aider"))), (Some(".qwen"), None));
    }

    #[test]
    fn claude_steps_keep_tools_and_drop_prompts_outputs_and_credentials() {
        let p = write(
            "claude",
            &[
                r#"{"type":"user","timestamp":"t1","message":{"role":"user","content":"my secret plan for the night"}}"#,
                r#"{"type":"provider","provider":"x","credential":"sk-live-SHOULD-NEVER-APPEAR","sessionId":"s"}"#,
                r#"{"type":"assistant","timestamp":"t2","message":{"content":[{"type":"text","text":"I will build it.\nmore"},{"type":"tool_use","name":"Bash","input":{"command":"curl -H 'Authorization: x' u","description":"Build the workspace"}}]}}"#,
                r#"{"type":"user","timestamp":"t3","message":{"content":[{"type":"tool_result","content":"OUTPUT-NEVER-READ","is_error":true}]}}"#,
                r#"{"type":"assistant","timestamp":"t4","message":{"content":[{"type":"tool_use","name":"Edit","input":{"file_path":"C:\\work\\src\\main.rs","old_string":"x"}}]}}"#,
            ],
        );
        let s = claude_steps(&p);
        let all = format!("{s:?}");
        for never in ["secret plan", "sk-live", "OUTPUT-NEVER", "curl", "Authorization"] {
            assert!(!all.contains(never), "{never} leaked: {all}");
        }
        assert_eq!(s[0].text, "(prompt not shown)");
        assert_eq!(s[1].text, "I will build it.");
        assert_eq!((s[2].tool.as_deref(), s[2].text.as_str(), s[2].status.as_str()), (Some("Bash"), "Build the workspace", "error"));
        assert_eq!((s[3].tool.as_deref(), s[3].text.as_str()), (Some("Edit"), "main.rs"));
        assert_eq!(summary(&s).unwrap(), "Edit: main.rs");
    }

    #[test]
    fn antigravity_steps_and_secret_looking_text() {
        let p = write(
            "ag",
            &[
                r#"{"step_index":1,"type":"USER_INPUT","status":"DONE","created_at":"a","content":"do the private thing"}"#,
                r#"{"step_index":2,"type":"PLANNER_RESPONSE","status":"DONE","created_at":"b","content":"Running the tests now","tool_calls":[{"name":"run_command","args":{"cmd":"x"}}]}"#,
                r#"{"step_index":3,"type":"PLANNER_RESPONSE","status":"RUNNING","created_at":"c","content":"token=abc123 is here"}"#,
            ],
        );
        let s = antigravity_steps(&p);
        assert!(!format!("{s:?}").contains("private thing"));
        assert_eq!(s[1].tool.as_deref(), Some("run_command"));
        assert_eq!(s[2].text, "<hidden>", "secret-looking text is hidden");
        assert_eq!(summary(&s).unwrap(), "<hidden>");
    }

    #[test]
    fn claude_context_is_the_newest_main_usage_and_compaction_resets_it() {
        let p = write(
            "cctx",
            &[
                r#"{"type":"assistant","isSidechain":false,"message":{"model":"claude-opus-5-5","usage":{"input_tokens":10,"cache_creation_input_tokens":200,"cache_read_input_tokens":3000,"output_tokens":40}}}"#,
                r#"{"type":"assistant","isSidechain":true,"message":{"model":"claude-haiku-5-5","usage":{"input_tokens":999999,"output_tokens":1}}}"#,
                r#"{"type":"assistant","message":{"model":"<synthetic>","usage":{"input_tokens":0,"output_tokens":0}}}"#,
            ],
        );
        let c = claude_context(&p).unwrap();
        assert_eq!((c.tokens, c.model.as_deref(), c.estimate), (3250, Some("claude-opus-5-5"), false), "sub-agents and synthetic lines are skipped");
        let p = write(
            "cctx2",
            &[
                r#"{"type":"assistant","message":{"model":"claude-opus-5-5","usage":{"input_tokens":1,"cache_read_input_tokens":150000,"output_tokens":9}}}"#,
                r#"{"type":"system","subtype":"compact_boundary","compactMetadata":{"preTokens":150010,"postTokens":12000}}"#,
            ],
        );
        let c = claude_context(&p).unwrap();
        assert_eq!((c.tokens, c.model.as_deref(), c.estimate), (12000, Some("claude-opus-5-5"), true), "after compaction: postTokens, an estimate");
        assert!(claude_context(&write("cctx3", &[r#"{"type":"user","message":{"content":"x"}}"#])).is_none());
    }

    #[test]
    fn antigravity_context_is_an_estimate_reset_at_checkpoint() {
        let p = write(
            "actx",
            &[
                r#"{"type":"PLANNER_RESPONSE","model":"gemini-4-neon-high","input_tokens":100,"cache_read_tokens":5000,"output_tokens":50}"#,
                r#"{"type":"GENERIC","status":"DONE"}"#,
            ],
        );
        let c = antigravity_context(&p).unwrap();
        assert_eq!((c.tokens, c.model.as_deref(), c.estimate), (5150, Some("gemini-4-neon-high"), true));
        let p = write("actx2", &[r#"{"type":"PLANNER_RESPONSE","model":"m","input_tokens":100,"output_tokens":1}"#, r#"{"type":"CHECKPOINT"}"#]);
        assert!(antigravity_context(&p).is_none(), "unknown right after a checkpoint, not the old size");
    }

    #[test]
    fn context_windows_match_the_longest_prefix_and_never_invent_a_percent() {
        let t: std::collections::BTreeMap<String, u64> = [("claude".to_string(), 200_000), ("claude-opus-5".to_string(), 1_000_000)].into();
        assert_eq!(window_for("Claude-Opus-5-5", &t), Some(1_000_000));
        assert_eq!(window_for("claude-haiku-5-5", &t), Some(200_000));
        assert_eq!(window_for("gemini-4", &t), None);
        let c = Context { tokens: 250_000, model: Some("claude-opus-5-5".into()), estimate: false };
        assert_eq!(c.label(&t), "250,000 tokens of 1,000,000 (25 %)");
        let g = Context { tokens: 5150, model: Some("gemini-4".into()), estimate: true };
        assert_eq!(g.label(&t), "~ 5,150 tokens (estimate)");
    }

    #[test]
    fn agy_conversation_ids_from_command_lines() {
        assert_eq!(conversation_id(r#""C:\agy.exe" --conversation abc-123 -p x"#).as_deref(), Some("abc-123"));
        assert_eq!(conversation_id("agy.exe -r 42").as_deref(), Some("42"));
        assert_eq!(conversation_id("agy.exe --resume=xyz").as_deref(), Some("xyz"));
        assert_eq!(conversation_id("agy.exe -p hello"), None);
    }

    #[test]
    fn ids_cannot_walk_out_of_the_folder() {
        let home = std::env::temp_dir();
        assert!(claude_transcript(&home, "..\\..\\secrets").is_none());
        assert!(antigravity_transcript(&home, "../x").is_none());
        assert!(!safe_id("a b"));
        assert!(safe_id("0b5c7f0e-1234-4a7b-9c2d-abcdef012345"));
    }
}
