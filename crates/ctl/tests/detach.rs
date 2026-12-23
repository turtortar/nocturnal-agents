//! `watchdog --detach` must return at once even when its caller reads its output to the end:
//! the detached watchdog may not inherit the caller's pipe (bug found in the live app test).
//!
//! The watchdog's parent is this test process, and the watchdog is killed before the test
//! returns, so it never reaches its restore step.

#![allow(clippy::panic)] // a test reports failure by panicking

use std::process::Command;
use std::time::{Duration, Instant};

#[test]
fn detach_returns_without_waiting_for_the_watchdog() {
    let me = std::process::id();
    let created = nocturnal_core::watchdog::process_created(me).map_err(|e| e.to_string()).unwrap_or_default();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let out = Command::new(env!("CARGO_BIN_EXE_nocturnal-agents-ctl"))
            .args(["--json", "watchdog", "--detach", "--parent", &me.to_string(), "--parent-created", &created.to_string(), "--run-id", "test-detach"])
            .output(); // reads stdout until EOF, like any careful caller
        let _ = tx.send(out);
    });
    let start = Instant::now();
    let out = rx.recv_timeout(Duration::from_secs(15));
    let elapsed = start.elapsed();
    let out = match out {
        Ok(Ok(o)) => o,
        other => panic!("launcher did not return within 15 s: {other:?}"),
    };
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let pid = v.pointer("/data/pid").and_then(serde_json::Value::as_u64);
    if let Some(pid) = pid {
        #[cfg(windows)]
        let _ = Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).output();
        #[cfg(target_os = "linux")]
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).output();
    }
    assert!(pid.is_some(), "no watchdog pid in {}", String::from_utf8_lossy(&out.stdout));
    assert!(elapsed < Duration::from_secs(5), "launcher took {elapsed:?}");
}
