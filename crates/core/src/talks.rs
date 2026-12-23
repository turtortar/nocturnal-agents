//! Codex and OpenCode run many sessions in one program and keep the list in a SQLite file of their
//! own. It is opened read-only, with the SQLite that is part of Windows or of nearly every Linux. Titles and messages
//! are for the app's window only, never logged.

use crate::activity::RUNNING_STEP_MAX_AGE;
use crate::agents::{AgentKind, ClaudeSession};
use crate::secrets::read_tail;
use crate::transcripts::{Context, STEPS, Step, TAIL, one_line};
use crate::util::{Res, iso_utc};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Neither program says which sessions are open. A quiet one counts as open for this long.
const RESTING: Duration = Duration::from_secs(60 * 60);
const NEWEST: usize = 40;

// ------------------------------------------------------------------ SQLite

mod sqlite {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::path::Path;

    /// The functions used here. Windows has them always. On Linux the library is loaded when it is first needed, so the
    /// app also starts without it, and no development files are needed to build it.
    macro_rules! functions {
        ($(fn $name:ident($($arg:ident: $kind:ty),*) -> $out:ty;)*) => {
            #[cfg(windows)]
            #[link(name = "winsqlite3", kind = "raw-dylib")]
            unsafe extern "C" { $(fn $name($($arg: $kind),*) -> $out;)* }

            struct Api { $($name: unsafe extern "C" fn($($kind),*) -> $out,)* }

            #[cfg(windows)]
            fn api() -> Option<&'static Api> {
                static API: Api = Api { $($name,)* };
                Some(&API)
            }

            #[cfg(target_os = "linux")]
            fn api() -> Option<&'static Api> {
                static API: std::sync::OnceLock<Option<Api>> = std::sync::OnceLock::new();
                API.get_or_init(|| {
                    // SAFETY: SQLite's interface has kept these forms since version 3; a missing one ends the search.
                    unsafe {
                        let library = libc::dlopen(c"libsqlite3.so.0".as_ptr(), libc::RTLD_NOW);
                        if library.is_null() { return None; }
                        Some(Api { $($name: {
                            let found = libc::dlsym(library, concat!(stringify!($name), "\0").as_ptr().cast());
                            if found.is_null() { return None; }
                            std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($kind),*) -> $out>(found)
                        },)* })
                    }
                }).as_ref()
            }
        };
    }
    functions! {
        fn sqlite3_open_v2(file: *const c_char, db: *mut *mut c_void, flags: c_int, vfs: *const c_char) -> c_int;
        fn sqlite3_close_v2(db: *mut c_void) -> c_int;
        fn sqlite3_busy_timeout(db: *mut c_void, ms: c_int) -> c_int;
        fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
        fn sqlite3_prepare_v2(db: *mut c_void, sql: *const c_char, len: c_int, stmt: *mut *mut c_void, tail: *mut *const c_char) -> c_int;
        fn sqlite3_bind_text(stmt: *mut c_void, at: c_int, text: *const c_char, len: c_int, free: isize) -> c_int;
        fn sqlite3_step(stmt: *mut c_void) -> c_int;
        fn sqlite3_column_count(stmt: *mut c_void) -> c_int;
        fn sqlite3_column_text(stmt: *mut c_void, at: c_int) -> *const c_char;
        fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
    }
    pub const READ_ONLY: c_int = 1;
    const ROW: c_int = 100;
    const DONE: c_int = 101;

    /// The rows of one statement, every value as text (NULL = None).
    pub fn rows(file: &Path, flags: c_int, sql: &str, args: &[&str]) -> Result<Vec<Vec<Option<String>>>, String> {
        let text = |s: &str| CString::new(s).map_err(|e| e.to_string());
        let (file, sql) = (text(&file.to_string_lossy())?, text(sql)?);
        let args = args.iter().map(|a| text(a)).collect::<Result<Vec<_>, _>>()?;
        let Api { sqlite3_open_v2, sqlite3_close_v2, sqlite3_busy_timeout, sqlite3_errmsg, sqlite3_prepare_v2, sqlite3_bind_text, sqlite3_step, sqlite3_column_count, sqlite3_column_text, sqlite3_finalize } =
            api().ok_or("SQLite (libsqlite3.so.0) is not installed")?;
        let (mut db, mut stmt) = (std::ptr::null_mut(), std::ptr::null_mut());
        let mut out = Vec::new();
        // SAFETY: every pointer comes from SQLite or outlives the calls; both handles are closed below.
        unsafe {
            let mut code = sqlite3_open_v2(file.as_ptr(), &mut db, flags, std::ptr::null());
            if code == 0 {
                sqlite3_busy_timeout(db, 200);
                code = sqlite3_prepare_v2(db, sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut());
            }
            for (i, a) in args.iter().enumerate() {
                if code == 0 {
                    code = sqlite3_bind_text(stmt, i as c_int + 1, a.as_ptr(), -1, 0);
                }
            }
            while code == 0 || code == ROW {
                code = sqlite3_step(stmt);
                if code == ROW {
                    let cell = |i| Some(sqlite3_column_text(stmt, i)).filter(|p| !p.is_null()).map(|p| CStr::from_ptr(p).to_string_lossy().into_owned());
                    out.push((0..sqlite3_column_count(stmt)).map(cell).collect());
                }
            }
            let error = (code != DONE).then(|| if db.is_null() { format!("error {code}") } else { CStr::from_ptr(sqlite3_errmsg(db)).to_string_lossy().into_owned() });
            sqlite3_finalize(stmt);
            sqlite3_close_v2(db);
            error.map_or(Ok(out), Err)
        }
    }
}

type Row = Vec<Option<String>>;

fn rows(file: &Path, sql: &str, args: &[&str]) -> Res<Vec<Row>> {
    if !file.is_file() {
        return Ok(vec![]); // not installed, or never used
    }
    sqlite::rows(file, sqlite::READ_ONLY, sql, args)
}

fn num(r: &Row, i: usize) -> Option<u64> {
    r.get(i)?.as_deref()?.parse().ok()
}

fn at(ms: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_millis(ms)
}

fn ms(t: SystemTime) -> Option<u64> {
    t.duration_since(SystemTime::UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

// ------------------------------------------------------------------ The sessions

#[derive(Debug, Clone, PartialEq)]
pub struct Talk {
    pub session: ClaudeSession,
    pub modified: SystemTime,
    /// Started at, unix seconds.
    pub created: u64,
    /// `codex exec`: one task in a process of its own.
    pub one_shot: bool,
    /// A turn has begun and not ended, however long ago it last said something (at most a day).
    pub open_turn: bool,
}

impl Talk {
    pub fn busy(&self) -> bool {
        self.session.status.as_deref() == Some("busy")
    }
}

/// Silent for longer than this, an open turn is what a crash left behind.
const OPEN_TURN: Duration = Duration::from_secs(24 * 60 * 60);

/// The newest sessions with at least one message, newest first. Sub-agents are left out.
pub fn newest(home: &Path, kind: AgentKind) -> Res<Vec<Talk>> {
    let mut all = match kind {
        AgentKind::Codex => codex(home)?,
        AgentKind::OpenCode => opencode(&opencode_db(home))?,
        _ => vec![],
    };
    all.sort_by_key(|t| std::cmp::Reverse(t.modified));
    Ok(all)
}

/// Those that work, or did so within the last hour.
pub fn live(home: &Path, kind: AgentKind) -> Vec<Talk> {
    let age = |t: &Talk| t.modified.elapsed().unwrap_or_default();
    newest(home, kind).unwrap_or_default().into_iter().filter(|t| t.busy() || age(t) <= RESTING).collect()
}

/// `state_5.sqlite`: the number grows with its layout.
fn codex_db(home: &Path) -> Option<PathBuf> {
    let number = |p: &Path| p.file_name()?.to_str()?.strip_prefix("state_")?.strip_suffix(".sqlite")?.parse::<u32>().ok();
    std::fs::read_dir(home.join(".codex")).ok()?.flatten().map(|e| e.path()).filter_map(|p| Some((number(&p)?, p))).max().map(|x| x.1)
}

fn codex(home: &Path) -> Res<Vec<Talk>> {
    let Some(db) = codex_db(home) else { return Ok(vec![]) };
    let sql = format!(
        "SELECT id, rollout_path, cwd, coalesce(nullif(name, ''), title), model, source, created_at FROM threads \
         WHERE archived = 0 AND first_user_message <> '' AND source NOT LIKE '{{%' ORDER BY updated_at DESC LIMIT {NEWEST}"
    );
    let talk = |r: Row| {
        let path = PathBuf::from(r.get(1)?.as_deref()?);
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
        let age = modified.elapsed().unwrap_or_default();
        let open = (age <= OPEN_TURN).then(|| codex_turn(&path)).flatten();
        let turn = open.filter(|_| age <= RUNNING_STEP_MAX_AGE);
        let session = ClaudeSession {
            session_id: r[0].clone(),
            cwd: r.get(2)?.as_deref().map(|c| c.trim_start_matches(r"\\?\").to_string()),
            status: Some(if turn.is_some() { "busy" } else { "idle" }.into()),
            name: r.get(3)?.as_deref().map(one_line),
            status_updated_at: turn.unwrap_or(ms(modified)),
            model: r.get(4)?.clone(),
            transcript: Some(path),
            ..ClaudeSession::default()
        };
        Some(Talk { session, modified, created: num(&r, 6)?, one_shot: r[5].as_deref() == Some("exec"), open_turn: open.is_some() })
    };
    Ok(rows(&db, &sql, &[])?.into_iter().filter_map(talk).collect())
}

/// The turn that runs now, with its start if that is known (milliseconds since 1970). None = idle.
/// Inside a message the quotes are written `\"`, so only Codex's own marks match.
fn codex_turn(path: &Path) -> Option<Option<u64>> {
    let t = read_tail(path, TAIL).ok()?;
    let began = t.rfind(r#""type":"task_started""#);
    let ended = t.rfind(r#""type":"task_complete""#).max(t.rfind(r#""type":"turn_aborted""#));
    if ended.is_some() && ended > began {
        return None;
    }
    let start = began.and_then(|i| t[i..].lines().next()?.split_once(r#""started_at":"#)?.1.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u64>().ok());
    Some(start.map(|s| s * 1000))
}

fn opencode_db(home: &Path) -> PathBuf {
    home.join(".local").join("share").join("opencode").join("opencode.db")
}

/// The last sign of life of session `s`.
const CHANGED: &str = "max(s.time_updated, coalesce((SELECT max(time_updated) FROM session_message WHERE session_id = s.id), 0), coalesce((SELECT max(time_updated) FROM session_part WHERE session_id = s.id), 0))";

fn opencode(db: &Path) -> Res<Vec<Talk>> {
    let sql = format!(
        "SELECT s.id, s.directory, s.title, s.model, s.time_busy, s.time_idle, {CHANGED}, s.time_created FROM session_v2 s \
         WHERE s.parent_id IS NULL AND s.time_archived IS NULL AND EXISTS (SELECT 1 FROM session_message m WHERE m.session_id = s.id AND m.type = 'user') \
         ORDER BY s.time_updated DESC LIMIT {NEWEST}"
    );
    let talk = |r: Row| {
        let id = r[0].clone()?;
        let modified = at(num(&r, 6)?);
        let (began, ended) = (num(&r, 4), num(&r, 5));
        let age = modified.elapsed().unwrap_or_default();
        let open_turn = began.is_some() && began > ended && age <= OPEN_TURN;
        let busy = open_turn && age <= RUNNING_STEP_MAX_AGE;
        let model = r[3].as_deref().and_then(|m| serde_json::from_str::<Value>(m).ok()).and_then(|m| m["id"].as_str().map(str::to_string));
        let session = ClaudeSession {
            cwd: r[1].clone(),
            status: Some(if busy { "busy" } else { "idle" }.into()),
            // It is called "New session - <date>" until OpenCode finds a title.
            name: r[2].as_deref().filter(|t| !t.starts_with("New session - ")).map(one_line),
            status_updated_at: if busy { began } else { ended.or(ms(modified)) },
            model,
            transcript: Some(db.join(&id)),
            session_id: Some(id),
            ..ClaudeSession::default()
        };
        Some(Talk { session, modified, created: num(&r, 7)? / 1000, one_shot: false, open_turn })
    };
    Ok(rows(db, &sql, &[])?.into_iter().filter_map(talk).collect())
}

// ------------------------------------------------------------------ One OpenCode session

/// An OpenCode session has no file: its "path" is the database and then its id.
fn parts(talk: &Path) -> Option<(&Path, &str)> {
    Some((talk.parent()?, talk.file_name()?.to_str()?))
}

/// When the session last changed.
pub fn opencode_changed(talk: &Path) -> Option<SystemTime> {
    let (db, id) = parts(talk)?;
    num(rows(db, &format!("SELECT {CHANGED} FROM session_v2 s WHERE s.id = ?1"), &[id]).ok()?.first()?, 0).map(at)
}

/// The newest messages and their parts, oldest first: (type of the message, when, its data, the part's data).
fn pieces(talk: &Path, which: &str, max: usize) -> Vec<(String, u64, Value, Value)> {
    let Some((db, id)) = parts(talk) else { return vec![] };
    let sql = format!(
        "SELECT m.type, coalesce(p.time_created, m.time_created), m.data, p.data FROM session_message m LEFT JOIN session_part p ON p.message_id = m.id AND p.type IN ({which}) \
         WHERE m.session_id = ?1 AND m.type IN ('user', 'assistant') ORDER BY m.seq DESC, p.ordinal DESC LIMIT {max}"
    );
    let json = |c: &Option<String>| c.as_deref().and_then(|t| serde_json::from_str(t).ok()).unwrap_or(Value::Null);
    let mut out: Vec<_> = rows(db, &sql, &[id]).unwrap_or_default().iter().map(|r| (r[0].clone().unwrap_or_default(), num(r, 1).unwrap_or_default(), json(&r[2]), json(&r[3]))).collect();
    out.reverse();
    out
}

/// As `transcripts::messages`. `all` = from the beginning, else the newest ones.
pub fn opencode_messages(talk: &Path, all: bool) -> Vec<(bool, String)> {
    let text = |(kind, _, m, p): (String, u64, Value, Value)| {
        let user = kind == "user";
        let t = if user { &m["text"] } else { &p["text"] }.as_str()?.trim().to_string();
        (!t.is_empty()).then_some((user, t))
    };
    pieces(talk, "'text'", if all { 100_000 } else { 60 }).into_iter().filter_map(text).collect()
}

/// As `transcripts::steps_of`: no prompts, no outputs.
pub fn opencode_steps(talk: &Path) -> Vec<Step> {
    let step = |(kind, time, _, p): (String, u64, Value, Value)| {
        let step = |kind: &str, tool, status: &str, text| Some(Step { time: iso_utc(time / 1000), kind: kind.into(), tool, status: status.into(), text });
        if kind == "user" {
            return step("you", None, "ok", "(prompt not shown)".into());
        }
        if p["type"] == "text" {
            return p["text"].as_str().map(one_line).filter(|t| !t.is_empty()).and_then(|t| step("assistant", None, "ok", t));
        }
        let status = match p["state"]["status"].as_str()? {
            "completed" => "ok",
            "error" => "error",
            _ => "running",
        };
        step("tool call", Some(tool_name(p["name"].as_str()?)), status, about(&p["state"]["input"]))
    };
    pieces(talk, "'text', 'tool'", STEPS).into_iter().filter_map(step).collect()
}

/// What a tool call is about: the file's name, the pattern, or how the command begins.
fn about(input: &Value) -> String {
    let field = |k: &str| input[k].as_str();
    let file = field("path").or_else(|| field("filePath")).map(|f| f.rsplit(['\\', '/']).next().unwrap_or_default().to_string());
    file.or_else(|| field("pattern").map(one_line)).or_else(|| field("command").map(command_start)).unwrap_or_default()
}

/// The first two words of a command, unless they look secret.
pub fn command_start(c: &str) -> String {
    one_line(&c.split_whitespace().take(2).collect::<Vec<_>>().join(" "))
}

/// The token count of the newest answer.
pub fn opencode_context(talk: &Path) -> Option<Context> {
    let m = pieces(talk, "''", 10).into_iter().rev().map(|p| p.2).find(|m| m["tokens"]["output"].as_u64().is_some_and(|n| n > 0))?;
    let n = |p: &str| m.pointer(p).and_then(Value::as_u64).unwrap_or(0);
    let tokens = ["/tokens/input", "/tokens/output", "/tokens/reasoning", "/tokens/cache/read", "/tokens/cache/write"].into_iter().map(n).sum();
    Some(Context { tokens, model: m.pointer("/model/id").and_then(Value::as_str).map(str::to_string), estimate: false })
}

/// The name this app uses for a tool of OpenCode: the guard, the allowed list and the window know it.
pub fn tool_name(tool: &str) -> String {
    match tool.to_ascii_lowercase().as_str() {
        "shell" | "bash" => "Bash",
        "read" => "Read",
        "glob" => "Glob",
        "grep" => "Grep",
        "edit" | "patch" | "apply_patch" => "Edit",
        "write" => "Write",
        "websearch" => "WebSearch",
        "webfetch" => "WebFetch",
        "subagent" | "task" => "Task",
        _ => tool,
    }
    .to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    const CREATE: i32 = 2 | 4;

    fn run(db: &Path, sql: &str, args: &[&str]) {
        sqlite::rows(db, CREATE, sql, args).unwrap();
    }

    #[test]
    fn codex_sessions_say_who_works() {
        let home = crate::store::temp_store("codex").root;
        let dir = home.join(".codex");
        std::fs::create_dir_all(&dir).unwrap();
        run(&dir.join("state_4.sqlite"), "CREATE TABLE old (id TEXT)", &[]);
        let db = dir.join("state_5.sqlite");
        run(&db, "CREATE TABLE threads (id TEXT, rollout_path TEXT, cwd TEXT, name TEXT, title TEXT, model TEXT, source TEXT, created_at INTEGER, updated_at INTEGER, archived INTEGER, first_user_message TEXT)", &[]);
        let add = |id: &str, source: &str, first: &str, lines: &str| {
            let f = dir.join(format!("{id}.jsonl"));
            std::fs::write(&f, lines).unwrap();
            run(&db, "INSERT INTO threads VALUES (?1, ?2, '\\\\?\\C:\\work\\app', '', ?3, 'gpt-6', ?4, 100, 200, 0, ?3)", &[id, &f.to_string_lossy(), first, source]);
        };
        let (on, off) = (r#"{"payload":{"type":"task_started","started_at":1797258587}}"#, r#"{"payload":{"type":"task_complete"}}"#);
        add("works", "vscode", "Fix it\nnow", &format!("{on}\n{off}\n{on}\n{{\"x\":\"a \\\"type\\\":\\\"task_complete\\\" b\"}}"));
        add("rests", "cli", "hi", &format!("{on}\n{off}"));
        add("empty", "cli", "", on);
        add("helper", r#"{"subagent":{"other":"guardian"}}"#, "x", on);
        add("task", "exec", "hi", on);
        let mut got = live(&home, AgentKind::Codex);
        got.sort_by(|a, b| a.session.session_id.cmp(&b.session.session_id));
        let short: Vec<_> = got.iter().map(|t| (t.session.session_id.as_deref().unwrap(), t.busy(), t.one_shot)).collect();
        assert_eq!(short, [("rests", false, false), ("task", true, true), ("works", true, false)], "no empty sessions, no sub-agents");
        let s = &got[2].session;
        assert_eq!((s.name.as_deref(), s.cwd.as_deref(), s.status_updated_at), (Some("Fix it"), Some(r"C:\work\app"), Some(1_797_258_587_000)));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn opencode_sessions_with_their_model_steps_and_messages() {
        let home = crate::store::temp_store("opencode").root;
        let db = opencode_db(&home);
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        assert!(newest(&home, AgentKind::OpenCode).unwrap().is_empty(), "never used");
        run(&db, "CREATE TABLE session_v2 (id TEXT, directory TEXT, title TEXT, model TEXT, time_busy INTEGER, time_idle INTEGER, time_updated INTEGER, time_created INTEGER, parent_id TEXT, time_archived INTEGER)", &[]);
        run(&db, "CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT, seq INTEGER, time_created INTEGER, time_updated INTEGER, data TEXT)", &[]);
        run(&db, "CREATE TABLE session_part (message_id TEXT, session_id TEXT, ordinal INTEGER, type TEXT, time_created INTEGER, time_updated INTEGER, data TEXT)", &[]);
        let now = ms(SystemTime::now()).unwrap();
        let t = |back: u64| (now - back).to_string();
        for (id, idle) in [("works", t(90_000)), ("rests", t(10_000)), ("empty", t(90_000))] {
            run(&db, "INSERT INTO session_v2 VALUES (?1, 'C:\\work', 'New session - 2026', '{\"id\":\"qwen4-coder\"}', ?2, ?3, ?2, ?2, NULL, NULL)", &[id, &t(20_000), &idle]);
        }
        let message = |id: &str, s: &str, kind: &str, seq: &str, data: Value| run(&db, "INSERT INTO session_message VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)", &[id, s, kind, seq, &t(5000), &data.to_string()]);
        let part = |m: &str, n: &str, kind: &str, data: Value| run(&db, "INSERT INTO session_part VALUES (?1, 'works', ?2, ?3, ?4, ?4, ?5)", &[m, n, kind, &t(4000), &data.to_string()]);
        message("r1", "rests", "user", "1", json!({"text": "hi"}));
        message("m1", "works", "user", "1", json!({"text": "Make it blue"}));
        message("m2", "works", "assistant", "2", json!({"model": {"id": "qwen4-coder"}, "tokens": {"input": 10, "output": 5, "reasoning": 1, "cache": {"read": 100, "write": 0}}}));
        part("m2", "0", "reasoning", json!({"type": "reasoning", "text": "hm"}));
        part("m2", "1", "text", json!({"type": "text", "text": "On it."}));
        part("m2", "2", "tool", json!({"type": "tool", "name": "shell", "state": {"status": "running", "input": {"command": "cargo test --workspace"}}}));
        let mut got = live(&home, AgentKind::OpenCode);
        got.sort_by(|a, b| a.session.session_id.cmp(&b.session.session_id));
        assert_eq!(got.iter().map(|t| (t.session.session_id.as_deref().unwrap(), t.busy())).collect::<Vec<_>>(), [("rests", false), ("works", true)]);
        let s = &got[1].session;
        assert_eq!((s.name.as_deref(), s.model.as_deref()), (None, Some("qwen4-coder")));
        let talk = s.transcript.clone().unwrap();
        assert_eq!(opencode_messages(&talk, false), [(true, "Make it blue".into()), (false, "On it.".into())]);
        let steps = opencode_steps(&talk);
        assert_eq!(steps.iter().map(|s| (s.kind.as_str(), s.tool.as_deref(), s.status.as_str(), s.text.as_str())).collect::<Vec<_>>(), [
            ("you", None, "ok", "(prompt not shown)"),
            ("assistant", None, "ok", "On it."),
            ("tool call", Some("Bash"), "running", "cargo test"),
        ]);
        assert_eq!(opencode_context(&talk).unwrap().tokens, 116);
        assert!(opencode_changed(&talk).unwrap().elapsed().unwrap() < Duration::from_secs(60));
        let _ = std::fs::remove_dir_all(&home);
    }
}
