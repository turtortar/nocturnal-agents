//! Crash watchdog: waits for the app to exit; if it exits without marking its run
//! clean while changes are still journaled, restore them.

use crate::changes::{KnownExes, LOCK_WAIT, Report, restore_force_locked, restore_locked};
use crate::log::{Level, log};
use crate::store::{JournalState, RunState, Store, acquire_lock, load_journal, read_run_marker};
#[cfg(windows)]
use crate::sys::handle_created;
use crate::sys::System;
use crate::util::Res;

/// FILETIME of the process start, as u64. Used with the PID to avoid PID reuse.
#[cfg(windows)]
pub fn process_created(pid: u32) -> Res<u64> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.map_err(|e| format!("open {pid}: {e}"))?;
    let r = handle_created(h);
    let _ = unsafe { CloseHandle(h) };
    r
}

/// Block until the process `pid` that started at `created` has exited. Returns at once only if
/// the PID no longer exists or now belongs to a different process; any other failure (e.g.
/// access denied) is an error, never "the app is gone".
#[cfg(windows)]
pub fn wait_for_exit(pid: u32, created: u64) -> Res<()> {
    use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    let h = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(h) => h,
        Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(()), // no such PID: exited
        Err(e) => return Err(format!("cannot watch process {pid}: {e}")),
    };
    // The handle pins the process object; check identity on it (no second open by PID).
    let r = match handle_created(h) {
        Ok(c) if c == created => unsafe { WaitForSingleObject(h, INFINITE) },
        Ok(_) => WAIT_OBJECT_0, // PID reused by another process: ours is gone
        Err(e) => {
            let _ = unsafe { CloseHandle(h) };
            return Err(e);
        }
    };
    let _ = unsafe { CloseHandle(h) };
    if r == WAIT_OBJECT_0 { Ok(()) } else { Err(format!("waiting for {pid} failed")) }
}

#[cfg(target_os = "linux")]
pub fn process_created(pid: u32) -> Res<u64> {
    crate::linux::procs::created(pid).ok_or_else(|| format!("open {pid}: process is gone"))
}

#[cfg(target_os = "linux")]
pub fn wait_for_exit(pid: u32, created: u64) -> Res<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) };
    if fd >= 0 {
        let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
        let mut wait = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // The descriptor is made first, then the identity checked: it cannot belong to a later process.
        while crate::sys::real_process_alive(pid, Some(created)) && unsafe { libc::poll(&mut wait, 1, -1) } < 0 {
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted { break; }
        }
    }
    // Nothing is left to wait for, unless the kernel could not do the above.
    while crate::sys::real_process_alive(pid, Some(created)) {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Ok(())
}

/// What to do once the app has exited, under the change lock. Restores only if
/// - no app instance is running now (a restarted app owns the state and restores it itself),
/// - this run did not end cleanly, and
/// - the journal belongs to this run.
///
/// An unreadable journal gets the journal-free cleanup, so a crash never leaves the lid override.
pub fn after_parent_exit(sys: &dyn System, store: &Store, run_id: &str, exes: &KnownExes) -> Res<Option<Report>> {
    let lock = acquire_lock(store, LOCK_WAIT).map_err(|e| format!("lock: {e:?}"))?;
    if sys.app_running() {
        return Ok(None);
    }
    if read_run_marker(store).is_some_and(|m| m.run_id == run_id && m.state == RunState::Clean) {
        return Ok(None);
    }
    crate::task::resume_all(store); // programs the user had paused must not stay frozen
    #[cfg(all(target_os = "linux", not(test)))]
    crate::screen::light_up();
    match load_journal(store) {
        // Finished but not archived (the app died during its final cleanup): tidy up.
        JournalState::Clean(Some(j)) if j.run_id == run_id => restore_locked(sys, store, false, &lock).map(|_| None),
        JournalState::Clean(_) => Ok(None),
        JournalState::Dirty(j) if j.run_id != run_id => {
            log(store, Level::Warn, "watchdog_other_run", "journal belongs to another run; left for that run or `restore`");
            Ok(None)
        }
        JournalState::Dirty(_) => {
            log(store, Level::Danger, "app_exited_uncleanly", "watchdog is restoring the journaled changes");
            restore_locked(sys, store, false, &lock).map(Some)
        }
        JournalState::Corrupt(e) => {
            log(store, Level::Danger, "watchdog_journal_corrupt", &e);
            restore_force_locked(sys, store, exes, false, &lock).map(Some)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::changes::{ChangeRequest, KnownExes, apply};
    use crate::fake::FakeSystem;
    use crate::store::{RunMarker, temp_store, write_run_marker};

    #[test]
    fn waits_for_a_real_child_and_detects_pid_identity() {
        #[cfg(windows)]
        let mut child = std::process::Command::new("cmd").args(["/c", "exit 0"]).spawn().unwrap();
        #[cfg(target_os = "linux")]
        let mut child = std::process::Command::new("sleep").arg("0.3").spawn().unwrap();
        let pid = child.id();
        let created = process_created(pid).unwrap();
        wait_for_exit(pid, created).unwrap();
        assert!(!crate::sys::real_process_alive(pid, Some(created)));
        wait_for_exit(pid, created.wrapping_add(1)).unwrap(); // wrong identity: no wait
        child.wait().unwrap();
    }

    #[test]
    fn restores_only_after_an_unclean_exit() {
        let sys = FakeSystem::laptop();
        let store = temp_store("watchdog");
        let initial = sys.state.borrow().clone();
        let marker = |state| RunMarker { run_id: "r1".into(), pid: 1, created: 1, state, watchdog_pid: None, watchdog_created: None };

        apply(&sys, &store, &ChangeRequest { logon_restore_cmd: "x".into(), run_id: "r1".into(), ..Default::default() }).unwrap();
        write_run_marker(&store, &marker(RunState::Clean)).unwrap();
        assert!(after_parent_exit(&sys, &store, "r1", &KnownExes::default()).unwrap().is_none(), "clean exit: leave it");

        write_run_marker(&store, &marker(RunState::Active)).unwrap();
        assert!(after_parent_exit(&sys, &store, "r1", &KnownExes::default()).unwrap().is_some(), "crash: restore");
        assert_eq!(*sys.state.borrow(), initial);
    }
}
