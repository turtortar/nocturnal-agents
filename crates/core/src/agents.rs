//! Agent detectors. A detector recognises an agent's own processes; the
//! tree then adds every descendant. Add an agent by adding a detector to `detectors()`.

use crate::procs::{Details, Proc, details};
use crate::secrets::read_to_string;
use crate::talks::Talk;
use crate::util::{home, stem, EXE};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    ClaudeCode,
    Antigravity,
    Codex,
    #[serde(rename = "opencode")]
    OpenCode,
    Colab,
    /// Any other agent program of `HARNESSES`, by its name.
    Other(&'static str),
}

impl AgentKind {
    pub fn label(self) -> &'static str {
        match self {
            AgentKind::ClaudeCode => "Claude Code",
            AgentKind::Antigravity => "Antigravity",
            AgentKind::Codex => "Codex",
            AgentKind::OpenCode => "OpenCode",
            AgentKind::Colab => "Colab",
            AgentKind::Other(name) => name,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The agent itself (CLI, language server).
    Agent,
    /// An app that hosts agents (Claude desktop app, Antigravity IDE); not activity by itself.
    Host,
    /// Anything an agent started.
    SubProcess,
}

/// Fields read from `~/.claude/sessions/<pid>.json`; everything else in the file is skipped. For
/// Codex and OpenCode `talks` fills it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeSession {
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub status: Option<String>,
    pub kind: Option<String>,
    pub entrypoint: Option<String>,
    pub version: Option<String>,
    /// The session's title. For the app's window only: it can quote a prompt, so ctl never prints it.
    #[serde(skip_serializing)]
    pub name: Option<String>,
    /// When `status` last changed, milliseconds since 1970.
    #[serde(rename = "statusUpdatedAt")]
    pub status_updated_at: Option<u64>,
    /// Codex and OpenCode only: the model, and where the conversation is kept.
    pub model: Option<String>,
    #[serde(skip)]
    pub transcript: Option<PathBuf>,
}

pub struct Context {
    pub home: PathBuf,
    pub local_appdata: PathBuf,
    pub claude_sessions: HashMap<u32, ClaudeSession>,
    /// The open sessions of Codex or OpenCode (`talks::live`); asked only while one of them runs.
    pub talks: fn(&Path, AgentKind) -> Vec<Talk>,
}

impl Context {
    pub fn from_env() -> Context {
        let home = home();
        #[cfg(windows)]
        let local_appdata = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default();
        #[cfg(target_os = "linux")]
        let local_appdata = std::env::var_os("XDG_DATA_HOME").filter(|p| !p.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(".local").join("share"));
        Context { claude_sessions: claude_sessions(&home.join(".claude").join("sessions")), local_appdata, home, talks: crate::talks::live }
    }
}

/// `<pid>.json` files only (the `<pid>.<hash>.key` files next to them are never opened).
pub fn claude_sessions(dir: &Path) -> HashMap<u32, ClaudeSession> {
    let mut out = HashMap::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(pid) = name.strip_suffix(".json").and_then(|p| p.parse::<u32>().ok()) else { continue };
        if let Ok(text) = read_to_string(&e.path())
            && let Ok(s) = serde_json::from_str::<ClaudeSession>(&text)
        {
            out.insert(pid, s);
        }
    }
    out
}

pub trait AgentDetector {
    fn kind(&self) -> AgentKind;
    /// Lower-case image names this detector can match (cheap pre-filter before opening a process).
    fn image_names(&self) -> &'static [&'static str];
    /// `exe` is the lower-cased full path, `name` the lower-cased image name.
    fn detect(&self, p: &Proc, name: &str, exe: &str, ctx: &Context) -> Option<Role>;
}

fn lower(p: &Path) -> String {
    let s = p.to_string_lossy().to_lowercase();
    #[cfg(target_os = "linux")]
    let s = s.replace('/', "\\");
    s
}

struct ClaudeCode;
impl AgentDetector for ClaudeCode {
    fn image_names(&self) -> &'static [&'static str] {
        &["claude", #[cfg(target_os = "linux")] "claude-desktop"]
    }
    fn kind(&self) -> AgentKind {
        AgentKind::ClaudeCode
    }
    fn detect(&self, p: &Proc, name: &str, exe: &str, ctx: &Context) -> Option<Role> {
        #[cfg(target_os = "linux")]
        if stem(name) == "claude-desktop" && exe.contains("\\claude-desktop\\") {
            return Some(Role::Host);
        }
        if stem(name) != "claude" {
            return None;
        }
        // A session file alone is not enough: after a crash it can outlive its process and the PID
        // can be reused by something else; the image name must match too.
        if ctx.claude_sessions.contains_key(&p.pid) {
            return Some(Role::Agent);
        }
        let cli = lower(&ctx.home.join(".local").join("bin").join(format!("claude{EXE}")));
        #[cfg(windows)]
        if exe == cli || (exe.contains("\\claude-data\\") && exe.contains("\\claude-code\\")) {
            Some(Role::Agent)
        } else if exe.contains("\\windowsapps\\claude_") {
            Some(Role::Host) // the Claude desktop app
        } else {
            None
        }
        #[cfg(target_os = "linux")]
        if exe == cli || ["\\claude\\versions\\", "\\@anthropic-ai\\claude-code", "\\claude-code\\"].iter().any(|p| exe.contains(p)) {
            Some(Role::Agent)
        } else if exe.contains("\\claude-desktop\\") {
            Some(Role::Host)
        } else {
            None
        }
    }
}

struct Antigravity;
impl AgentDetector for Antigravity {
    fn image_names(&self) -> &'static [&'static str] {
        &["agy", "language_server", "antigravity", #[cfg(target_os = "linux")] "language_server_linux_x64"]
    }
    fn kind(&self) -> AgentKind {
        AgentKind::Antigravity
    }
    #[cfg(windows)]
    fn detect(&self, _p: &Proc, name: &str, exe: &str, ctx: &Context) -> Option<Role> {
        let ide = lower(&ctx.local_appdata.join("Programs").join("antigravity"));
        let cli = lower(&ctx.local_appdata.join("agy"));
        match stem(name) {
            "agy" if exe.starts_with(&cli) => Some(Role::Agent),
            "language_server" if exe.starts_with(&ide) => Some(Role::Agent),
            "antigravity" if exe.starts_with(&ide) => Some(Role::Host),
            _ => None,
        }
    }
    #[cfg(target_os = "linux")]
    fn detect(&self, _p: &Proc, name: &str, exe: &str, _ctx: &Context) -> Option<Role> {
        match stem(name) {
            "agy" => Some(Role::Agent),
            "language_server" | "language_server_linux_x64" if exe.contains("\\antigravity") => Some(Role::Agent),
            "antigravity" if exe.contains("\\antigravity") => Some(Role::Host),
            _ => None,
        }
    }
}

struct Codex;
impl AgentDetector for Codex {
    fn image_names(&self) -> &'static [&'static str] {
        &["codex", "chatgpt", "codex-windows-sandbox-service"]
    }
    fn kind(&self) -> AgentKind {
        AgentKind::Codex
    }
    #[cfg(windows)]
    fn detect(&self, _p: &Proc, name: &str, exe: &str, _ctx: &Context) -> Option<Role> {
        let store = exe.contains("\\windowsapps\\openai.codex_");
        match stem(name) {
            "codex" if store || exe.contains("\\@openai\\codex") || exe.contains("\\openai\\codex\\bin\\") => Some(Role::Agent),
            "chatgpt" if store => Some(Role::Host), // the desktop app
            // A Windows service: its path cannot be read without admin rights.
            "codex-windows-sandbox-service" if store || exe.is_empty() => Some(Role::Host),
            _ => None,
        }
    }
    #[cfg(target_os = "linux")]
    fn detect(&self, _p: &Proc, name: &str, exe: &str, _ctx: &Context) -> Option<Role> {
        (stem(name) == "codex" && (exe.ends_with("\\bin\\codex") || ["\\@openai\\codex", "\\openai\\codex\\bin\\", "\\.codex\\"].iter().any(|p| exe.contains(p)))).then_some(Role::Agent)
    }
}

struct OpenCode;
impl AgentDetector for OpenCode {
    fn image_names(&self) -> &'static [&'static str] {
        &["opencode", "opencode-cli", #[cfg(target_os = "linux")] "opencode-desktop"]
    }
    fn kind(&self) -> AgentKind {
        AgentKind::OpenCode
    }
    #[cfg(windows)]
    fn detect(&self, _p: &Proc, name: &str, exe: &str, ctx: &Context) -> Option<Role> {
        let desktop = exe.contains("\\ai.opencode.desktop\\");
        let cli = ["\\node_modules\\@opencode\\", "\\node_modules\\opencode-", "\\.opencode\\bin\\"].iter().any(|d| exe.contains(d));
        match stem(name) {
            "opencode-cli" if desktop => Some(Role::Agent), // the server of the desktop app
            "opencode" if cli => Some(Role::Agent),
            "opencode" if desktop && exe.starts_with(&lower(&ctx.local_appdata)) => Some(Role::Host),
            _ => None,
        }
    }
    #[cfg(target_os = "linux")]
    fn detect(&self, _p: &Proc, name: &str, exe: &str, _ctx: &Context) -> Option<Role> {
        match stem(name) {
            "opencode-cli" => Some(Role::Agent),
            "opencode-desktop" => Some(Role::Host),
            "opencode" if exe.contains("ai.opencode.desktop") => Some(Role::Host),
            "opencode" if exe.ends_with("\\bin\\opencode") || ["\\node_modules\\@opencode\\", "\\node_modules\\opencode-", "\\.opencode\\bin\\"].iter().any(|d| exe.contains(d)) => Some(Role::Agent),
            _ => None,
        }
    }
}

struct Colab;
impl AgentDetector for Colab {
    fn image_names(&self) -> &'static [&'static str] {
        &["colab"]
    }
    fn kind(&self) -> AgentKind {
        AgentKind::Colab
    }
    fn detect(&self, _p: &Proc, name: &str, _exe: &str, _ctx: &Context) -> Option<Role> {
        // ponytail: matches the colab launcher only; a bare `python -m` colab run is not seen.
        (stem(name) == "colab").then_some(Role::Agent)
    }
}

/// Other agent programs: (name, a two-letter mark, their own program files, words in the command line when they run in
/// node, bun or python). Seen and shown like the others; only the four above can be talked to here.
pub const HARNESSES: &[(&str, &str, &[&str], &[&str])] = &[
    ("Gemini CLI", "Ge", &["gemini"], &["@google\\gemini-cli", "@google/gemini-cli"]),
    ("Copilot CLI", "Co", &["copilot"], &["@github\\copilot", "@github/copilot"]),
    ("Cursor Agent", "Cu", &["cursor-agent"], &["cursor-agent"]),
    ("Aider", "Ai", &["aider"], &["-m aider", "\\aider\\"]),
    ("Qwen Code", "Qw", &["qwen"], &["@qwen-code"]),
    ("Kiro", "Ki", &["kiro-cli"], &[]),
    ("Amp", "Am", &["amp"], &["@ampcode", "@sourcegraph\\amp", "@sourcegraph/amp"]),
    ("Goose", "Go", &["goose"], &[]),
    ("Crush", "Cr", &["crush"], &["@charmland\\crush"]),
    ("Droid", "Dr", &["droid"], &[]),
    ("Cline", "Cl", &["cline"], &["\\node_modules\\cline\\", "@cline"]),
    ("Kilo Code", "Kc", &["kilo", "kilocode"], &["@kilocode"]),
    ("Continue", "Cn", &["cn"], &["@continuedev\\cli", "@continuedev/cli"]),
    ("Auggie", "Au", &["auggie"], &["@augmentcode"]),
    ("OpenHands", "OH", &["openhands"], &["-m openhands"]),
    ("Grok CLI", "Gr", &["grok"], &["@vibe-kit\\grok-cli", "@vibe-kit/grok-cli"]),
    ("iFlow CLI", "iF", &["iflow"], &["@iflow-ai"]),
    ("Pi", "Pi", &["pi"], &["pi-coding-agent"]),
    ("Plandex", "Pl", &["plandex", "pdx"], &[]),
    ("Codebuff", "Cb", &["codebuff"], &["\\node_modules\\codebuff\\"]),
    ("Mistral Vibe", "Vi", &["vibe"], &["mistral-vibe", "mistral_vibe"]),
    ("Qodo", "Qo", &["qodo"], &["@qodo\\command", "@qodo/command"]),
    ("Kimi CLI", "Km", &["kimi"], &["kimi-cli", "kimi_cli"]),
];

/// The programs that run JavaScript or Python agents.
const RUNTIMES: &[&str] = &["node", "bun", "python", "pythonw", "python3"];

fn runtime(name: &str) -> bool {
    RUNTIMES.contains(&name) || name.starts_with("python3.")
}

/// Which other agent a process is: by its program file, or by its command line in a runtime.
pub fn other_kind(name: &str, cmdline: Option<&str>) -> Option<AgentKind> {
    let name = stem(name);
    let cmd = cmdline.unwrap_or("").to_lowercase();
    #[cfg(target_os = "linux")]
    {
        if matches!(name, "node" | "bun") && cmd.contains("@anthropic-ai/claude-code") {
            return Some(AgentKind::ClaudeCode);
        }
        let normal = cmd.replace('/', "\\");
        HARNESSES.iter().find(|(_, _, exes, marks)| exes.contains(&name) || (runtime(name) && marks.iter().any(|m| cmd.contains(m) || normal.contains(m)))).map(|h| AgentKind::Other(h.0))
    }
    #[cfg(windows)]
    HARNESSES.iter().find(|(_, _, exes, marks)| exes.contains(&name) || (runtime(name) && marks.iter().any(|m| cmd.contains(m)))).map(|h| AgentKind::Other(h.0))
}

pub fn detectors() -> Vec<Box<dyn AgentDetector>> {
    vec![Box::new(ClaudeCode), Box::new(Antigravity), Box::new(Codex), Box::new(OpenCode), Box::new(Colab)]
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentRow {
    /// Start time (FILETIME).
    #[serde(skip)]
    pub created: u64,
    pub depth: usize,
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub kind: AgentKind,
    pub role: Role,
    pub cpu_time_s: f64,
    pub private_bytes: u64,
    #[serde(flatten)]
    pub details: Details,
    /// Also the session of Codex or OpenCode.
    pub claude_session: Option<ClaudeSession>,
    /// The process runs other sessions too, or may: ending it would end them all.
    pub shared: bool,
}

impl AgentRow {
    /// What tells this entry from the others: one process can have several sessions.
    pub fn key(&self) -> String {
        self.claude_session.as_ref().and_then(|s| s.session_id.clone()).unwrap_or_else(|| format!("pid {}", self.pid))
    }

    pub fn busy(&self) -> bool {
        self.claude_session.as_ref().and_then(|s| s.status.as_deref()) == Some("busy")
    }
}

/// Leaves out some agents together with everything they started. `rows` are depth-first.
pub fn drop_trees(rows: &mut Vec<AgentRow>, gone: impl Fn(&AgentRow) -> bool) {
    let mut under = None;
    rows.retain(|r| {
        if under.is_some_and(|d| r.depth > d) {
            return false;
        }
        let hit = gone(r);
        under = hit.then_some(r.depth);
        !hit
    });
}

/// Runtime processes (node, python ...) already judged: (pid, start) -> is an agent. Their command
/// line is then not read again at every look: there can be dozens of them.
static RUNTIMES_SEEN: std::sync::Mutex<Option<HashMap<(u32, u64), bool>>> = std::sync::Mutex::new(None);

/// Detected agents and all their descendants, depth-first (a tree flattened with `depth`).
pub fn agent_tree(procs: &[Proc], ctx: &Context) -> Vec<AgentRow> {
    let mut seen_guard = RUNTIMES_SEEN.lock().ok();
    let mut seen = seen_guard.as_deref_mut().map(|s| s.get_or_insert_with(HashMap::new));
    if let Some(s) = seen.as_mut() {
        s.retain(|k, _| procs.iter().any(|p| (p.pid, p.created) == *k));
    }
    let dets = detectors();
    let by_pid: HashMap<u32, &Proc> = procs.iter().map(|p| (p.pid, p)).collect();
    let mut children: HashMap<u32, Vec<&Proc>> = HashMap::new();
    for p in procs {
        // A child must start after its parent; otherwise the parent PID was reused.
        if by_pid.get(&p.ppid).is_some_and(|parent| parent.created <= p.created && p.pid != p.ppid) {
            children.entry(p.ppid).or_default().push(p);
        }
    }
    let mut detected: HashMap<u32, (AgentKind, Role, Details)> = HashMap::new();
    for p in procs {
        let name = stem(&p.name).to_lowercase();
        let runtime = runtime(&name);
        if runtime && seen.as_ref().and_then(|s| s.get(&(p.pid, p.created))) == Some(&false) && !ctx.claude_sessions.contains_key(&p.pid) {
            continue;
        }
        let other = runtime || HARNESSES.iter().any(|h| h.2.contains(&name.as_str()));
        if !other
            && !dets.iter().any(|d| d.image_names().contains(&name.as_str()))
            && !ctx.claude_sessions.contains_key(&p.pid)
        {
            continue; // cheap pre-filter: only open processes that could match
        }
        let d = details(p.pid, true, Some(p.created));
        let d_read = d.cmdline.is_some();
        let exe = d.exe.as_deref().unwrap_or("").to_lowercase();
        #[cfg(target_os = "linux")]
        let exe = exe.replace('/', "\\");
        if let Some((k, r)) = dets.iter().find_map(|det| det.detect(p, &name, &exe, ctx).map(|r| (det.kind(), r))) {
            detected.insert(p.pid, (k, r, d));
        } else if let Some(k) = other_kind(&name, d.cmdline.as_deref()) {
            detected.insert(p.pid, (k, Role::Agent, d));
        }
        // Judged only once its command line could be read: early in a process's life it may not be.
        if let (true, true, Some(s)) = (runtime, d_read, seen.as_mut()) {
            s.insert((p.pid, p.created), detected.contains_key(&p.pid));
        }
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut roots: Vec<&Proc> = procs
        .iter()
        .filter(|p| detected.contains_key(&p.pid))
        // Not a root if its real parent (started earlier) is an agent of the same kind.
        .filter(|p| {
            let parent_same_kind = detected.get(&p.ppid).is_some_and(|(k, _, _)| Some(k) == detected.get(&p.pid).map(|x| &x.0));
            !(parent_same_kind && by_pid.get(&p.ppid).is_some_and(|pp| pp.created <= p.created))
        })
        .collect();
    roots.sort_by_key(|p| p.created);
    for r in roots {
        // Already shown inside another agent's tree (e.g. agy started by Claude Code).
        let Some(kind) = detected.get(&r.pid).map(|d| d.0).filter(|_| !seen.contains(&r.pid)) else { continue };
        walk(r, 0, kind, &children, &mut detected, ctx, &mut seen, &mut out);
    }
    for kind in [AgentKind::Codex, AgentKind::OpenCode] {
        attach_talks(&mut out, kind, ctx);
    }
    out
}

/// Gives the processes of Codex or OpenCode their sessions. A process with several sessions gets one
/// row for each; one without any is only a part of the program, no agent.
fn attach_talks(rows: &mut Vec<AgentRow>, kind: AgentKind, ctx: &Context) {
    // A process that one of its own kind started does part of its work.
    let mut above: Vec<usize> = Vec::new();
    for r in rows.iter_mut() {
        above.retain(|d| *d < r.depth);
        if r.kind == kind && r.role == Role::Agent {
            if above.is_empty() { above.push(r.depth) } else { r.role = Role::SubProcess }
        }
    }
    if !rows.iter().any(|r| r.kind == kind && r.role == Role::Agent) {
        return; // nobody is there: what a crashed program left behind is no work
    }
    let mut talks = (ctx.talks)(&ctx.home, kind);
    let mut take = |fits: &dyn Fn(&Talk) -> bool| talks.iter().position(fits).map(|i| talks.remove(i).session);
    let mut servers = Vec::new();
    for (i, r) in rows.iter_mut().enumerate().filter(|(_, r)| r.kind == kind && r.role == Role::Agent) {
        let args = split_args(r.details.cmdline.as_deref().unwrap_or_default());
        let after = |flags: &[&str]| args.iter().position(|a| flags.contains(&a.as_str())).and_then(|i| args.get(i + 1)).cloned();
        if kind == AgentKind::Codex && args.get(1).is_some_and(|a| matches!(a.as_str(), "exec" | "e" | "review")) {
            // One task, then it ends: it works as long as it is there. With --ephemeral nothing is written down.
            let began = (r.created / 10_000_000).saturating_sub(11_644_473_600);
            let found = take(&|t| t.one_shot && t.created.abs_diff(began) < 60).unwrap_or_else(|| ClaudeSession { cwd: after(&["-C", "--cd"]), model: after(&["-m", "--model"]), ..ClaudeSession::default() });
            r.claude_session = Some(ClaudeSession { status: Some("busy".into()), ..found });
        } else if args.get(1).is_some_and(|a| a == "exec-server") {
            r.role = Role::Host;
        } else {
            servers.push(i);
        }
    }
    // Which of several programs has a session open is not written down anywhere: the first one gets them.
    // A one-shot task whose process is gone has ended, whatever its file says.
    let rest: Vec<ClaudeSession> = talks.into_iter().filter(|t| !t.one_shot).map(|t| t.session).collect();
    for i in servers.iter().skip(usize::from(!rest.is_empty())) {
        rows[*i].role = Role::Host;
    }
    let (Some(i), false) = (servers.first(), rest.is_empty()) else { return };
    let like = AgentRow { shared: true, ..rows[*i].clone() };
    let with = rest.into_iter().map(|s| AgentRow { claude_session: Some(s), ..like.clone() });
    rows.splice(*i..=*i, with);
}

#[allow(clippy::too_many_arguments)]
fn walk(
    p: &Proc,
    depth: usize,
    kind: AgentKind,
    children: &HashMap<u32, Vec<&Proc>>,
    detected: &mut HashMap<u32, (AgentKind, Role, Details)>,
    ctx: &Context,
    seen: &mut HashSet<u32>,
    out: &mut Vec<AgentRow>,
) {
    if depth > 64 || !seen.insert(p.pid) {
        return;
    }
    let (kind, role, mut d) = match detected.remove(&p.pid) {
        Some((k, r, d)) => (k, r, d),
        None => (kind, Role::SubProcess, details(p.pid, true, Some(p.created))),
    };
    d.cmdline = d.cmdline.as_deref().map(redact_cmdline);
    out.push(AgentRow {
        depth,
        pid: p.pid,
        ppid: p.ppid,
        name: p.name.clone(),
        kind,
        role,
        created: p.created,
        cpu_time_s: p.cpu_time as f64 / 1e7,
        private_bytes: crate::procs::private_bytes(p),
        details: d,
        claude_session: ctx.claude_sessions.get(&p.pid).cloned(),
        shared: false,
    });
    let mut kids = children.get(&p.pid).cloned().unwrap_or_default();
    kids.sort_by_key(|c| c.created);
    for c in kids {
        walk(c, depth + 1, kind, children, detected, ctx, seen, out);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn proc(pid: u32, ppid: u32, name: &str, created: u64) -> Proc {
        Proc {
            pid,
            ppid,
            name: name.into(),
            created,
            threads: 1,
            handles: 1,
            cpu_time: 0,
            working_set: 0,
            private_working_set: 0,
            private_bytes: 0,
            io_read_bytes: 0,
            io_write_bytes: 0,
            io_other_bytes: 0,
            session: 1,
        }
    }

    #[test]
    fn other_agents_by_program_file_or_command_line() {
        let k = |name: &str, cmd: &str| other_kind(name, Some(cmd)).map(|k| k.label());
        assert_eq!(k("gemini.exe", ""), Some("Gemini CLI"));
        assert_eq!(k("node.exe", r"node C:\Users\a\AppData\Roaming\npm\node_modules\@google\gemini-cli\dist\index.js"), Some("Gemini CLI"));
        assert_eq!(k("python.exe", "python -m aider --model x"), Some("Aider"));
        assert_eq!(k("node.exe", "node server.js"), None, "a plain node program is no agent");
        assert_eq!(k("notepad.exe", "@google/gemini-cli"), None, "only runtimes are judged by their command line");
        let mut short: Vec<&str> = HARNESSES.iter().map(|h| h.1).collect();
        short.sort_unstable();
        short.dedup();
        assert_eq!(short.len(), HARNESSES.len(), "every mark tells its agent apart");
    }

    fn ctx() -> Context {
        Context { home: r"C:\Users\a".into(), local_appdata: r"C:\Users\a\AppData\Local".into(), claude_sessions: HashMap::new(), talks: |_, _| vec![] }
    }

    #[test]
    #[cfg(windows)]
    fn detectors_match_by_path_not_just_name() {
        let c = ctx();
        let p = proc(1, 0, "claude.exe", 1);
        let cc = ClaudeCode;
        assert_eq!(cc.detect(&p, "claude.exe", r"c:\users\a\.local\bin\claude.exe", &c), Some(Role::Agent));
        assert_eq!(cc.detect(&p, "claude.exe", r"c:\users\a\appdata\local\claude-data\claude_x\claude-code\2.1\abc\claude.exe", &c), Some(Role::Agent));
        assert_eq!(cc.detect(&p, "claude.exe", r"c:\program files\windowsapps\claude_18.5_x64__p\app\claude.exe", &c), Some(Role::Host));
        assert_eq!(cc.detect(&p, "claude.exe", r"c:\temp\claude.exe", &c), None, "a look-alike elsewhere is not an agent");
        let ag = Antigravity;
        assert_eq!(ag.detect(&p, "agy.exe", r"c:\users\a\appdata\local\agy\bin\agy.exe", &c), Some(Role::Agent));
        assert_eq!(ag.detect(&p, "language_server.exe", r"c:\users\a\appdata\local\programs\antigravity\resources\bin\language_server.exe", &c), Some(Role::Agent));
        assert_eq!(ag.detect(&p, "language_server.exe", r"c:\other\language_server.exe", &c), None);
        let npm = r"c:\users\a\appdata\roaming\npm\node_modules";
        for (d, name, exe, want) in [
            (&Codex as &dyn AgentDetector, "codex.exe", format!(r"{npm}\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\bin\codex.exe"), Some(Role::Agent)),
            (&Codex, "codex.exe", r"c:\users\a\appdata\local\openai\codex\bin\687a\codex.exe".into(), Some(Role::Agent)),
            (&Codex, "chatgpt.exe", r"c:\program files\windowsapps\openai.codex_26.1_x64__2p\app\chatgpt.exe".into(), Some(Role::Host)),
            (&Codex, "chatgpt.exe", r"c:\temp\chatgpt.exe".into(), None),
            (&Codex, "codex.exe", r"c:\temp\codex.exe".into(), None),
            (&OpenCode, "opencode.exe", format!(r"{npm}\@opencode\cli\bin\opencode.exe"), Some(Role::Agent)),
            (&OpenCode, "opencode-cli.exe", r"c:\users\a\appdata\roaming\ai.opencode.desktop\cli\2.5.1-x64\opencode-cli.exe".into(), Some(Role::Agent)),
            (&OpenCode, "opencode.exe", r"c:\users\a\appdata\local\programs\ai.opencode.desktop\opencode.exe".into(), Some(Role::Host)),
            (&OpenCode, "opencode.exe", r"c:\temp\opencode.exe".into(), None),
        ] {
            assert_eq!(d.detect(&p, name, &exe, &c), want, "{exe}");
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_detectors() {
        let c = Context { home: "/home/a".into(), local_appdata: "/home/a/.local/share".into(), ..ctx() };
        for (d, name, exe, want) in [
            (&ClaudeCode as &dyn AgentDetector, "claude", "/home/a/.local/bin/claude", Some(Role::Agent)),
            (&ClaudeCode, "claude", "/home/a/.local/share/claude/versions/2.1", Some(Role::Agent)),
            (&ClaudeCode, "claude", "/usr/lib/node_modules/@anthropic-ai/claude-code/claude", Some(Role::Agent)),
            (&ClaudeCode, "claude", "/opt/claude-desktop/claude", Some(Role::Host)),
            (&ClaudeCode, "claude-desktop", "/opt/claude-desktop/claude-desktop", Some(Role::Host)),
            (&ClaudeCode, "claude", "/tmp/claude", None),
            (&Antigravity, "agy", "/usr/bin/agy", Some(Role::Agent)),
            (&Antigravity, "language_server_linux_x64", "/opt/antigravity/bin/language_server_linux_x64", Some(Role::Agent)),
            (&Antigravity, "language_server", "/other/language_server", None),
            (&Antigravity, "antigravity", "/opt/antigravity/antigravity", Some(Role::Host)),
            (&Codex, "codex", "/usr/lib/node_modules/@openai/codex/vendor/codex", Some(Role::Agent)),
            (&Codex, "codex", "/home/a/.codex/vendor/codex", Some(Role::Agent)),
            (&Codex, "codex", "/usr/bin/codex", Some(Role::Agent)),
            (&OpenCode, "opencode", "/usr/bin/opencode", Some(Role::Agent)),
            (&OpenCode, "opencode", "/opt/ai.opencode.desktop/opencode", Some(Role::Host)),
            (&OpenCode, "opencode-desktop", "/usr/bin/opencode-desktop", Some(Role::Host)),
            (&OpenCode, "opencode-cli", "/usr/lib/opencode-cli", Some(Role::Agent)),
        ] {
            assert_eq!(d.detect(&proc(1, 0, name, 1), name, &lower(Path::new(exe)), &c), want, "{exe}");
        }
        assert_eq!(other_kind("bun", Some("bun /usr/lib/node_modules/@anthropic-ai/claude-code/cli.js")), Some(AgentKind::ClaudeCode));
        assert_eq!(other_kind("node", Some("node /usr/lib/node_modules/@openai/codex/bin/codex.js")), None);
        assert_eq!(other_kind("python3.14", Some("python3.14 /usr/lib/aider/cli.py")), Some(AgentKind::Other("Aider")));
    }

    #[test]
    fn sessions_of_one_program_each_get_their_row() {
        let row = |pid, depth, name: &str, cmdline: &str| AgentRow {
            created: 0, depth, pid, ppid: 1, name: name.into(), kind: AgentKind::Codex, role: Role::Agent, cpu_time_s: 0.0, private_bytes: 0,
            details: Details { cmdline: Some(cmdline.into()), ..Default::default() }, claude_session: None, shared: false,
        };
        let all = vec![
            AgentRow { role: Role::Host, ..row(3, 0, "ChatGPT.exe", "") },
            row(5, 1, "codex.exe", "codex.exe app-server"),
            AgentRow { role: Role::SubProcess, ..row(7, 2, "cargo.exe", "") },
            row(9, 0, "codex.exe", r"codex.exe exec -m gpt-6 --ephemeral -C C:\work -"),
            row(11, 0, "codex.exe", "codex.exe app-server"),
            row(13, 1, "codex.exe", "codex.exe app-server"),
            row(15, 0, "codex.exe", "codex.exe"),
        ];
        let mut c = ctx();
        let see = |c: &Context| {
            let mut rows = all.clone();
            attach_talks(&mut rows, AgentKind::Codex, c);
            rows.into_iter().map(|r| (r.key(), r.role, r.busy(), r.shared)).collect::<Vec<_>>()
        };
        let is = |k: &str, role, busy, shared| (k.to_string(), role, busy, shared);
        use Role::{Agent, Host, SubProcess};
        assert_eq!(see(&c), [is("pid 3", Host, false, false), is("pid 5", Host, false, false), is("pid 7", SubProcess, false, false), is("pid 9", Agent, true, false), is("pid 11", Host, false, false), is("pid 13", SubProcess, false, false), is("pid 15", Host, false, false)]);
        c.talks = |_, _| {
            let t = |id: &str, status: &str| Talk { session: ClaudeSession { session_id: Some(id.into()), status: Some(status.into()), ..Default::default() }, modified: std::time::SystemTime::now(), created: 0, one_shot: false, open_turn: false };
            vec![t("a", "busy"), t("b", "idle")]
        };
        let got = see(&c);
        assert_eq!(got[1..4], [is("a", Agent, true, true), is("b", Agent, false, true), is("pid 7", SubProcess, false, false)]);
        assert_eq!(got[4], is("pid 9", Agent, true, false), "a task without a file of its own");
    }

    #[test]
    #[cfg(windows)]
    fn tree_ignores_children_of_a_reused_parent_pid() {
        // pid 10 is a Claude session started at 100; pid 11 claims parent 10 but started earlier
        // (50), so its real parent was an older process that used PID 10. (Odd PIDs never exist on
        // Windows, so the detail lookups cannot hit a real process.)
        let procs = vec![proc(10, 1, "claude.exe", 100), proc(11, 10, "node.exe", 50), proc(13, 10, "git.exe", 150), proc(15, 13, "sh.exe", 160)];
        let mut c = ctx();
        c.claude_sessions.insert(10, ClaudeSession { status: Some("busy".into()), ..Default::default() });
        let rows = agent_tree(&procs, &c);
        let got: Vec<(u32, usize, Role)> = rows.iter().map(|r| (r.pid, r.depth, r.role)).collect();
        assert_eq!(got, vec![(10, 0, Role::Agent), (13, 1, Role::SubProcess), (15, 2, Role::SubProcess)]);
        assert_eq!(rows[0].claude_session.as_ref().unwrap().status.as_deref(), Some("busy"));
    }

    #[test]
    #[cfg(windows)]
    fn nested_agent_of_another_kind_appears_once_with_its_own_kind() {
        // Regression: a detected agent whose parent is another detected agent was both a root and
        // a descendant, and the root lookup panicked.
        let procs = vec![proc(10, 1, "claude.exe", 100), proc(13, 10, "colab.exe", 150), proc(15, 13, "python.exe", 160)];
        let mut c = ctx();
        c.claude_sessions.insert(10, ClaudeSession::default());
        let rows = agent_tree(&procs, &c);
        let got: Vec<(u32, AgentKind, Role)> = rows.iter().map(|r| (r.pid, r.kind, r.role)).collect();
        assert_eq!(
            got,
            vec![(10, AgentKind::ClaudeCode, Role::Agent), (13, AgentKind::Colab, Role::Agent), (15, AgentKind::Colab, Role::SubProcess)]
        );
    }

    #[test]
    fn claude_session_files_skip_keys_and_unknown_fields() {
        let dir = std::env::temp_dir().join(format!("nocturnal-claude-{}", crate::util::new_run_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("42.json"), r#"{"pid":42,"sessionId":"s","cwd":"C:\\p","status":"busy","secretish":"x"}"#).unwrap();
        std::fs::write(dir.join("42.abcdef.key"), "SECRET").unwrap();
        let m = claude_sessions(&dir);
        assert_eq!(m.len(), 1);
        assert_eq!(m[&42].status.as_deref(), Some("busy"));
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Split a command line exactly as Windows does (CommandLineToArgvW: quotes and `\"` escapes).
#[cfg(windows)]
fn split_args(cmd: &str) -> Vec<String> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::UI::Shell::CommandLineToArgvW;
    use windows::core::HSTRING;
    if cmd.trim().is_empty() {
        return Vec::new();
    }
    let mut n = 0i32;
    let argv = unsafe { CommandLineToArgvW(&HSTRING::from(cmd), &mut n) };
    if argv.is_null() {
        return cmd.split_whitespace().map(str::to_string).collect();
    }
    let out = (0..n.max(0) as usize).map(|i| unsafe { (*argv.add(i)).to_string() }.unwrap_or_default()).collect();
    unsafe { LocalFree(Some(HLOCAL(argv.cast()))) };
    out
}

#[cfg(target_os = "linux")]
fn split_args(cmd: &str) -> Vec<String> {
    parse_args(cmd)
}

/// Decode the argument quoting used when reading /proc.
#[cfg(any(test, target_os = "linux"))]
fn parse_args(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = cmd.chars().peekable();
    while chars.peek().is_some() {
        if chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
            continue;
        }
        let mut arg = String::new();
        let mut quoted = false;
        while let Some(c) = chars.next() {
            match c {
                '"' => quoted = !quoted,
                '\\' if chars.peek() == Some(&'"') || quoted && chars.peek() == Some(&'\\') => {
                    if let Some(escaped) = chars.next() { arg.push(escaped); }
                }
                c if !quoted && c.is_whitespace() => break,
                c => arg.push(c),
            }
        }
        out.push(arg);
    }
    out
}

#[test]
fn linux_arg_quoting() {
    assert_eq!(parse_args(r#"cli "" "a b" "c\\d\"e" C:\work a\"b"#), ["cli", "", "a b", r#"c\d"e"#, r"C:\work", "a\"b"]);
}

const HIDDEN: &str = "<hidden>";

/// Credential-looking text: secret words, well-known token prefixes, `scheme://user:pass@host`.
pub fn looks_secret(s: &str) -> bool {
    const WORDS: &[&str] = &["token", "secret", "password", "passwd", "apikey", "api_key", "api-key", "bearer", "authorization", "cookie", "credential", "private-key"];
    const PREFIXES: &[&str] = &["sk-", "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_", "xox", "aiza", "ya29.", "eyj", "glpat-", "akia"];
    let l = s.to_lowercase();
    let value = l.rsplit(['=', ':']).next().unwrap_or(&l);
    WORDS.iter().any(|w| l.contains(w))
        || PREFIXES.iter().any(|p| value.starts_with(p) || l.starts_with(p))
        || l.split_once("://").is_some_and(|(_, rest)| rest.split('/').next().is_some_and(|auth| auth.contains('@')))
}

fn quote(a: &str) -> String {
    if a.contains(' ') { format!("\"{a}\"") } else { a.to_string() }
}

/// A bare flag name like `-x`, `--model`, `/c` (no attached value).
fn is_bare_flag(a: &str) -> bool {
    let body = a.trim_start_matches('-');
    (a.starts_with('-') && !body.is_empty() && body.len() <= 40 && body.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        || (a.starts_with('/') && a.len() <= 3 && a[1..].chars().all(|c| c.is_ascii_alphabetic()))
}

/// Free text (likely a prompt or a command string) rather than a path or a single word.
fn is_free_text(a: &str) -> bool {
    let path_like = a.get(1..3) == Some(":\\") || a.starts_with("\\\\") || a.starts_with('/') || a.starts_with('.');
    a.contains(char::is_whitespace) && !path_like
}

/// Is this process one of the agent CLIs (also when launched via `.cmd` or `node ... cli.js`)?
fn is_agent_cli(exe_name: &str, rest: &[String]) -> bool {
    matches!(exe_name, "claude" | "agy" | "codex" | "opencode" | "opencode-cli" | "colab")
        || ((exe_name == "node" || cfg!(target_os = "linux") && exe_name == "bun")
            && rest.first().is_some_and(|s| {
                let l = s.to_lowercase();
                l.contains("claude") || l.contains("anthropic") || l.contains("agy") || l.contains("antigravity") || l.contains("codex") || l.contains("opencode")
            }))
}

/// Command lines are shown to the user and to agents, but never prompt contents or secrets.
/// - Agent CLIs (claude, agy, codex, opencode, colab): only bare flags, known subcommands and the values of known
///   harmless flags are shown; every other argument (prompts, code, attached values) is hidden.
/// - Other programs: everything after a shell/eval flag is hidden, as are credential flag values,
///   credential-looking text, attached flag values, and free text with spaces.
pub fn redact_cmdline(cmd: &str) -> String {
    let args = split_args(cmd);
    let Some((exe, rest)) = args.split_first() else { return String::new() };
    let base = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_lowercase();
    let exe_name = base.strip_suffix(".exe").or_else(|| base.strip_suffix(".cmd")).or_else(|| base.strip_suffix(".bat")).unwrap_or(&base);
    let mut out = vec![quote(exe)];
    if is_agent_cli(exe_name, rest) {
        const SAFE_VALUE: &[&str] = &[
            "--model", "--mode", "--effort", "--output-format", "--input-format", "--permission-mode", "--permission-prompts", "-s", "--session",
            "--agent", "--add-dir", "--resume", "-r", "--conversation", "--session-id", "--print-timeout", "--project", "--tools", "--cwd", "-m", "--cd", "--sandbox",
        ];
        const SUBCOMMANDS: &[&str] = &[
            "acp", "app-server", "exec-server", "review", "resume", "serve", "service", "e", "agent", "agents", "attach", "changelog", "config", "conversations", "doctor", "download", "drivemount", "edit", "exec", "help",
            "install", "kill", "log", "login", "logout", "logs", "ls", "mcp", "mic-serve", "models", "new", "pay", "plugin", "plugins", "readme",
            "remote-control", "repl", "respawn", "restart-kernel", "rm", "run", "sessions", "skill", "ssh", "status", "stop", "update", "upload",
            "url", "usage", "version",
        ];
        let mut keep_next = false;
        let mut first_positional = true;
        for (i, a) in rest.iter().enumerate() {
            let lower = a.to_lowercase();
            if (exe_name == "node" || cfg!(target_os = "linux") && exe_name == "bun") && i == 0 {
                out.push(quote(a)); // the script path of a node-launched CLI
                continue;
            }
            if a.starts_with('-') {
                keep_next = false;
                if is_bare_flag(a) && !looks_secret(a) {
                    keep_next = SAFE_VALUE.contains(&lower.as_str()) || a == "-C"; // -c is a setting, -C a folder
                    out.push(a.clone());
                } else if let Some((f, v)) = a.split_once(['=', ':']) {
                    let safe = SAFE_VALUE.contains(&f.to_lowercase().as_str()) && !looks_secret(v) && !is_free_text(v);
                    out.push(if safe { quote(a) } else { format!("{f}={HIDDEN}") });
                } else {
                    out.push(HIDDEN.into()); // e.g. -p"prompt" parsed as one token
                }
            } else {
                let show = (keep_next && !looks_secret(a) && !is_free_text(a)) || (first_positional && SUBCOMMANDS.contains(&lower.as_str()));
                out.push(if show { quote(a) } else { HIDDEN.into() });
                keep_next = false;
                first_positional = false;
            }
        }
        return out.join(" ");
    }
    const REST_FLAGS: &[&str] = &["-c", "/c", "/k", "/r", "-command", "-encodedcommand", "-enc", "-en", "-ec", "-e", "--eval", "-ce", "-ex"];
    const VALUE_FLAGS: &[&str] = &["-u", "--user", "--proxy-user", "-h", "--header", "-p", "--print", "--prompt", "-i", "--system-prompt", "--append-system-prompt", "--json-schema"];
    let shell = matches!(exe_name, "bash" | "sh" | "zsh" | "dash" | "fish" | "cmd" | "powershell" | "pwsh" | "node" | "python" | "python3" | "py" | "perl" | "ruby" | "wsl");
    let mut hide_next = false;
    for (i, a) in rest.iter().enumerate() {
        let lower = a.to_lowercase();
        let attached_rest = |f: &str| lower.starts_with(f) && lower.len() > f.len() && matches!(lower.as_bytes().get(f.len()), Some(b':' | b'"' | b'='));
        let combined_c = shell && lower.starts_with('-') && !lower.starts_with("--") && lower.len() <= 6 && lower.ends_with('c'); // bash -lc
        if hide_next {
            out.push(HIDDEN.into());
            hide_next = false;
        } else if REST_FLAGS.contains(&lower.as_str()) && !shell {
            out.push(a.clone()); // e.g. `git -c key=value`: hide just the value
            hide_next = true;
        } else if REST_FLAGS.contains(&lower.as_str()) || combined_c {
            out.push(a.clone());
            if i + 1 < rest.len() {
                out.push(HIDDEN.into()); // the whole command string, however many words
            }
            break;
        } else if REST_FLAGS.iter().any(|f| attached_rest(f)) || (lower.starts_with("/c") || lower.starts_with("/k")) && lower.len() > 2 {
            out.push(HIDDEN.into()); // -Command:..., /c"...", /cdel ...
            break;
        } else if !lower.starts_with("--") && lower.len() > 2 && lower.get(..2).is_some_and(|f| VALUE_FLAGS.contains(&f)) {
            out.push(HIDDEN.into()); // short credential flag with its value glued on: -uuser:pass
        } else if a.starts_with('-') && !is_bare_flag(a) {
            // Attached value: --x=..., --x:...
            match a.split_once(['=', ':']) {
                Some((f, v)) if !VALUE_FLAGS.contains(&f.to_lowercase().as_str()) && !looks_secret(a) && !is_free_text(v) => out.push(quote(a)),
                Some((f, _)) => out.push(format!("{f}={HIDDEN}")),
                None => out.push(HIDDEN.into()),
            }
        } else if VALUE_FLAGS.contains(&lower.as_str()) || (lower.starts_with('-') && looks_secret(&lower)) {
            out.push(a.clone());
            hide_next = true;
        } else if looks_secret(a) || is_free_text(a) {
            out.push(HIDDEN.into());
        } else {
            out.push(quote(a));
        }
    }
    out.join(" ")
}

#[cfg(test)]
mod redact_tests {
    use super::redact_cmdline;

    fn hides(cmd: &str, secret: &str) {
        let r = redact_cmdline(cmd);
        assert!(!r.contains(secret), "{secret:?} leaked from {cmd:?}: {r}");
    }

    #[test]
    fn prompts_and_secrets_are_hidden() {
        assert_eq!(redact_cmdline(r#"C:\x\agy.exe --model m -p "fix the login bug please" --mode plan"#), r"C:\x\agy.exe --model m -p <hidden> --mode plan");
        hides(r#"claude --print="secret plan""#, "secret plan");
        hides(r#"claude "my secret prompt""#, "secret prompt");
        hides(r#"claude -p --model opus "my secret prompt""#, "secret prompt");
        hides(r#"claude -p "hello \"world\" secret prompt""#, "secret");
        hides(r#"colab exec -s gpu "print(open('x').read())""#, "print(");
        hides(r"cmd.exe /c del secret-notes.txt", "notes");
        hides(r"powershell -NoProfile -Command Remove-Item C:\data -Recurse", "Remove-Item");
        hides(r"powershell -enc ZQBjAGgAbwA=", "ZQBj");
        hides(r#"node -e "console.log(process.env.X)""#, "console");
        hides(r#"bash -c "echo hi""#, "echo hi");
        hides("curl -H \"Authorization: Bearer abc123\" x", "abc123");
        hides("curl -u alice:hunter2 https://x", "hunter2");
        hides("git clone https://bob:pa55w0rd@example.com/r.git", "pa55w0rd");
        hides("tool --api-key sk-123 run", "sk-123");
        hides("tool --token=xyz", "xyz");
        hides("tool ghp_abcdefghijkl", "ghp_abc");
        assert_eq!(redact_cmdline(r#""C:\Program Files\Git\bin\git.exe" status"#), r#""C:\Program Files\Git\bin\git.exe" status"#);
        assert_eq!(redact_cmdline("agy.exe acp --model m"), "agy.exe acp --model m");
        assert_eq!(redact_cmdline("colab.exe status -s job-l4"), "colab.exe status -s job-l4");
        assert_eq!(redact_cmdline(r#"codex.exe exec -m gpt-6 -c a=b -C "C:\My Games\x" "fix it""#), r#"codex.exe exec -m gpt-6 -c <hidden> -C "C:\My Games\x" <hidden>"#);
        hides(r#"node C:\npm\@openai\codex\bin\codex.js exec "secret plan""#, "secret plan");
        // Re-check findings: attached values, combined shell flags, launcher forms, free text.
        hides(r#"claude -p"my secret prompt""#, "secret");
        hides("claude --token:sk-123", "sk-123");
        hides("curl --token:sk-123 x", "sk-123");
        hides("curl -ualice:hunter2 x", "hunter2");
        hides(r#"bash -lc "rm -rf build""#, "rm -rf");
        hides(r#"powershell -Command:"Get-Secret x""#, "Get-Secret");
        hides(r#"cmd /c"del notes.txt""#, "notes");
        hides(r#"C:\x\claude.cmd "fix my private repo""#, "private");
        hides(r#"node C:\npm\node_modules\@anthropic-ai\claude-code\cli.js "secret plan""#, "secret plan");
        hides(r#"python tool.py "some free text with words""#, "free text");
        assert_eq!(redact_cmdline("agy.exe --model=gemini-4 --mode plan"), "agy.exe --model=gemini-4 --mode plan");
        // -C is git's "run in folder", not a shell command string: only shells hide the rest.
        assert_eq!(redact_cmdline(r#"git -C "C:\My Repo" status"#), r#"git -C <hidden> status"#);
    }
}
