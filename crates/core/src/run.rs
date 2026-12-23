//! The app's run lifecycle, kept free of UI and Win32 window code so it can be
//! tested against the fake: restore what an earlier run left at startup, and restore everything
//! before marking the run clean at exit.

use crate::changes::{KnownExes, LOCK_WAIT, Report, restore, restore_force_locked, restore_locked};
use crate::log::{Level, log};
use crate::store::{JournalState, RunMarker, RunState, Store, acquire_lock, load_journal, write_run_marker};
use crate::sys::System;
use crate::util::Res;

/// At app start, before the first change: undo anything a previous run (crashed app, or
/// `nocturnal-agents-ctl power keep-awake on`) left active. `None` = nothing was left.
pub fn startup_restore(sys: &dyn System, store: &Store, exes: &KnownExes) -> Res<Option<Report>> {
    let lock = acquire_lock(store, LOCK_WAIT).map_err(|e| format!("lock: {e:?}"))?;
    match load_journal(store) {
        JournalState::Clean(None) => Ok(None),
        // Finished but not archived: tidy it up so the new run starts with an empty journal.
        JournalState::Clean(Some(_)) => restore_locked(sys, store, false, &lock).map(|_| None),
        JournalState::Dirty(_) => {
            log(store, Level::Warn, "startup_restore", "changes from an earlier run were still active");
            restore_locked(sys, store, false, &lock).map(Some)
        }
        JournalState::Corrupt(e) => {
            log(store, Level::Danger, "startup_journal_corrupt", &e);
            restore_force_locked(sys, store, exes, false, &lock).map(Some)
        }
    }
}

/// At exit: restore everything first, and only then mark the run clean, so the watchdog still
/// restores if this fails or the process dies half-way.
pub fn shutdown(sys: &dyn System, store: &Store, marker: &mut RunMarker) -> Res<Report> {
    let r = restore(sys, store, false)?;
    marker.state = RunState::Clean;
    marker.watchdog_pid = None;
    marker.watchdog_created = None;
    write_run_marker(store, marker)?;
    Ok(r)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::changes::{ChangeRequest, apply};
    use crate::fake::FakeSystem;
    use crate::store::{read_run_marker, temp_store};
    use crate::watchdog::after_parent_exit;

    fn active(run_id: &str) -> RunMarker {
        RunMarker { run_id: run_id.into(), pid: 1, created: 1, state: RunState::Active, watchdog_pid: None, watchdog_created: None }
    }

    #[test]
    fn startup_restores_what_an_earlier_run_left() {
        let sys = FakeSystem::laptop();
        let store = temp_store("run_startup");
        let initial = sys.state.borrow().clone();
        assert!(startup_restore(&sys, &store, &KnownExes::default()).unwrap().is_none(), "nothing left: no-op");

        apply(&sys, &store, &ChangeRequest { logon_restore_cmd: "x".into(), run_id: "old".into(), ..Default::default() }).unwrap();
        assert_ne!(*sys.state.borrow(), initial);
        assert!(startup_restore(&sys, &store, &KnownExes::default()).unwrap().is_some());
        assert_eq!(*sys.state.borrow(), initial);
        assert!(matches!(load_journal(&store), JournalState::Clean(None)), "the new run starts with an empty journal");
    }

    #[test]
    fn startup_cleans_up_without_a_readable_journal() {
        let sys = FakeSystem::laptop();
        let store = temp_store("run_corrupt");
        let initial = sys.state.borrow().clone();
        apply(&sys, &store, &ChangeRequest { logon_restore_cmd: "x".into(), run_id: "old".into(), ..Default::default() }).unwrap();
        std::fs::write(store.journal_path(), b"{ broken").unwrap();
        std::fs::remove_file(store.path("journal", "journal.prev.json")).ok();
        assert!(startup_restore(&sys, &store, &KnownExes::default()).unwrap().is_some());
        assert_eq!(*sys.state.borrow(), initial);
    }

    #[test]
    fn shutdown_restores_then_marks_clean_so_the_watchdog_does_nothing() {
        let sys = FakeSystem::laptop();
        let store = temp_store("run_shutdown");
        let initial = sys.state.borrow().clone();
        let mut m = active("r1");
        write_run_marker(&store, &m).unwrap();
        apply(&sys, &store, &ChangeRequest { logon_restore_cmd: "x".into(), run_id: "r1".into(), ..Default::default() }).unwrap();

        shutdown(&sys, &store, &mut m).unwrap();
        assert_eq!(*sys.state.borrow(), initial);
        assert_eq!(read_run_marker(&store).unwrap().state, RunState::Clean);
        assert!(after_parent_exit(&sys, &store, "r1", &KnownExes::default()).unwrap().is_none());
    }

    #[test]
    fn failed_shutdown_restore_leaves_the_run_active_for_the_watchdog() {
        let sys = FakeSystem::laptop();
        let store = temp_store("run_shutdown_fail");
        let initial = sys.state.borrow().clone();
        let mut m = active("r1");
        write_run_marker(&store, &m).unwrap();
        apply(&sys, &store, &ChangeRequest { logon_restore_cmd: "x".into(), run_id: "r1".into(), ..Default::default() }).unwrap();

        sys.fail_at.set(Some(sys.mutations.get())); // the first undo fails
        assert!(shutdown(&sys, &store, &mut m).is_err());
        assert_eq!(read_run_marker(&store).unwrap().state, RunState::Active, "never clean while changes remain");
        // The app is gone now: its watchdog takes over and finishes the job.
        assert!(after_parent_exit(&sys, &store, "r1", &KnownExes::default()).unwrap().is_some());
        assert_eq!(*sys.state.borrow(), initial);
    }
}
