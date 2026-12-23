//! Spec 11.5: simulate a crash mid-change at every possible point, check that `doctor` sees it and
//! that `restore` puts the machine back exactly, and that restoring again changes nothing.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::changes::*;
use crate::checks::{gather, problems};
use crate::fake::{FakeSystem, HIGH_PERFORMANCE};
use crate::store::{JournalState, Store, acquire_lock, load_journal, temp_store};
use crate::sys::System;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

#[cfg(windows)]
const APP_EXE: &str = r"C:\Apps\Nocturnal Agents\nocturnal-agents.exe";
#[cfg(windows)]
const AG_EXE: &str = r"C:\Users\x\AppData\Local\Programs\antigravity\Antigravity.exe";

#[cfg(target_os = "linux")]
const APP_EXE: &str = "/opt/Nocturnal Agents/nocturnal-agents";
#[cfg(target_os = "linux")]
const AG_EXE: &str = "/opt/antigravity/antigravity";

fn request() -> ChangeRequest {
    let s = |subgroup, setting, ac, dc| SettingChange { subgroup, setting, ac: Some(ac), dc: Some(dc) };
    ChangeRequest {
        settings: vec![
            s(SUB_BUTTONS, LIDACTION, 0, 0),
            s(SUB_SLEEP, STANDBYIDLE, 0, 0),
            s(SUB_PROCESSOR, PROCTHROTTLEMAX, 75, 50),
            s(SUB_PROCESSOR, PROCTHROTTLEMAX1, 75, 50),
            s(SUB_PROCESSOR, PERFBOOSTMODE, 0, 0),
        ],
        gpu_pref_exes: vec![APP_EXE.into()],
        group: String::new(),
        logon_restore_cmd: format!("\"{APP_EXE}\" --restore --quiet"),
        run_id: "test-run".into(),
    }
}

fn exes() -> KnownExes {
    KnownExes { own: vec![APP_EXE.into()], other: vec![AG_EXE.into()] }
}

fn problem_ids(sys: &FakeSystem, store: &Store) -> Vec<&'static str> {
    problems(&gather(sys, store, &exes()).unwrap()).into_iter().map(|p| p.id).collect()
}

#[test]
fn apply_then_restore_is_exact_and_idempotent() {
    let sys = FakeSystem::laptop();
    let store = temp_store("full");
    let initial = sys.state.borrow().clone();

    apply(&sys, &store, &request()).unwrap();
    {
        let st = sys.state.borrow();
        let copy = &st.plans[&st.active];
        assert_eq!(copy.name, PLAN_NAME);
        assert_eq!(copy.values[&(SUB_BUTTONS, LIDACTION, false)], 0);
        assert_eq!(copy.values[&(SUB_PROCESSOR, PROCTHROTTLEMAX1, false)], 50);
        assert_eq!(st.plans[&HIGH_PERFORMANCE], initial.plans[&HIGH_PERFORMANCE], "the user's plan must never be edited");
    }
    assert!(sys.reg_get(RUN_KEY, RESTORE_VALUE).unwrap().is_some());

    let ids = problem_ids(&sys, &store);
    for id in ["journal_dirty", "temporary_plan_active", "lid_override_left_on"] {
        assert!(ids.contains(&id), "doctor should report {id}: {ids:?}");
    }
    sys.app_running.set(true);
    assert!(problem_ids(&sys, &store).is_empty(), "active changes are normal while the app runs");
    sys.app_running.set(false);

    let dry = restore(&sys, &store, true).unwrap();
    assert!(!dry.actions.is_empty());
    assert_ne!(*sys.state.borrow(), initial, "dry run must change nothing");

    let real = restore(&sys, &store, false).unwrap();
    assert_eq!(dry.actions, real.actions, "the dry run must list exactly what the real run does");
    assert_eq!(*sys.state.borrow(), initial);
    assert!(problem_ids(&sys, &store).is_empty());

    let again = restore(&sys, &store, false).unwrap();
    assert!(again.actions.is_empty(), "second restore must be a no-op: {again:?}");
    assert_eq!(*sys.state.borrow(), initial);
}

#[test]
fn crash_at_every_mutation_is_detected_and_restored() {
    let total = {
        let sys = FakeSystem::laptop();
        apply(&sys, &temp_store("count"), &request()).unwrap();
        sys.mutations.get()
    };
    assert!(total >= 10, "expected a realistic number of steps, got {total}");

    for (n, after) in (0..total).flat_map(|n| [(n, false), (n, true)]) {
        let sys = FakeSystem::laptop();
        let store = temp_store(&format!("crash{n}-{after}"));
        let initial = sys.state.borrow().clone();
        sys.crash_at.set(Some(n));
        sys.crash_after.set(after);
        let crashed = catch_unwind(AssertUnwindSafe(|| apply(&sys, &store, &request())));
        assert!(crashed.is_err(), "mutation {n} should have crashed");
        sys.crash_at.set(None);

        let ids = problem_ids(&sys, &store);
        assert!(ids.contains(&"journal_dirty"), "crash at {n} (after={after}): doctor must see the unfinished change, got {ids:?}");

        let r = restore(&sys, &store, false).unwrap_or_else(|e| panic!("crash at {n} (after={after}): restore failed: {e}"));
        assert_eq!(*sys.state.borrow(), initial, "crash at {n} (after={after}): not restored exactly ({r:?})");
        assert!(problem_ids(&sys, &store).is_empty(), "crash at {n} (after={after}): doctor still unhappy");
        assert!(restore(&sys, &store, false).unwrap().actions.is_empty(), "crash at {n} (after={after}): restore not idempotent");
    }
}

#[test]
fn corrupt_journal_is_reported_and_force_restores() {
    let sys = FakeSystem::laptop();
    let store = temp_store("corrupt");
    let initial = sys.state.borrow().clone();
    apply(&sys, &store, &request()).unwrap();
    for f in ["journal.json", "journal.prev.json"] {
        std::fs::write(store.path("journal", f), b"\x00\x00 half written").unwrap();
    }
    let probs = problems(&gather(&sys, &store, &exes()).unwrap());
    assert!(probs.iter().any(|p| p.id == "journal_corrupt"));
    assert!(probs.iter().all(|p| p.fix.contains("--force")), "with a corrupt journal every fix must use --force: {probs:?}");
    assert!(restore(&sys, &store, false).is_err(), "plain restore must refuse a corrupt journal");

    let dry = restore_force(&sys, &store, &exes(), true).unwrap();
    assert!(!dry.actions.is_empty());
    restore_force(&sys, &store, &exes(), false).unwrap();
    assert_eq!(*sys.state.borrow(), initial);
    assert!(matches!(load_journal(&store), JournalState::Clean(_)));
    assert!(problem_ids(&sys, &store).is_empty());
    assert!(restore_force(&sys, &store, &exes(), false).unwrap().actions.is_empty(), "force must be idempotent");
}

#[test]
fn force_with_clean_journal_spares_values_the_user_may_have_set() {
    let sys = FakeSystem::laptop();
    let store = temp_store("spare");
    sys.reg_set(GPU_KEY, AG_EXE, GPU_POWER_SAVING).unwrap(); // user's own choice
    sys.reg_set(GPU_KEY, APP_EXE, GPU_POWER_SAVING).unwrap(); // stuck value of ours
    sys.reg_set(RUN_KEY, RESTORE_VALUE, "x").unwrap(); // orphaned logon entry
    let ids = problem_ids(&sys, &store);
    assert!(ids.contains(&"stuck_gpu_preference") && ids.contains(&"orphaned_logon_entry"), "{ids:?}");

    restore_force(&sys, &store, &exes(), false).unwrap();
    assert_eq!(sys.reg_get(GPU_KEY, AG_EXE).unwrap().as_deref(), Some(GPU_POWER_SAVING));
    assert_eq!(sys.reg_get(GPU_KEY, APP_EXE).unwrap(), None);
    assert_eq!(sys.reg_get(RUN_KEY, RESTORE_VALUE).unwrap(), None);
    assert_eq!(sys.reg_get(GPU_KEY, crate::fake::GAME_EXE).unwrap().as_deref(), Some("GpuPreference=2;"));
    assert!(problem_ids(&sys, &store).is_empty());
}

#[test]
fn restore_does_not_fight_a_plan_switch_by_someone_else() {
    let sys = FakeSystem::laptop();
    let store = temp_store("switch");
    apply(&sys, &store, &request()).unwrap();
    sys.set_active_scheme(BALANCED).unwrap(); // e.g. the maker's own tool
    let r = restore(&sys, &store, false).unwrap();
    assert_eq!(sys.active_scheme().unwrap(), BALANCED, "user's later choice stays active");
    assert!(!sys.schemes().unwrap().iter().any(|(_, n)| n == PLAN_NAME), "copy deleted");
    assert!(!r.warnings.is_empty());
}

#[test]
fn leftover_active_copy_without_journal_falls_back_to_last_original() {
    let sys = FakeSystem::laptop();
    let store = temp_store("leftover");
    apply(&sys, &store, &request()).unwrap();
    std::fs::remove_file(store.journal_path()).unwrap(); // journal lost entirely
    let _ = std::fs::remove_file(store.path("journal", "journal.prev.json"));
    assert!(problem_ids(&sys, &store).contains(&"temporary_plan_active"));
    restore_force(&sys, &store, &exes(), false).unwrap();
    assert_eq!(sys.active_scheme().unwrap(), HIGH_PERFORMANCE, "last_original_plan.json gives the original back");
    assert!(problem_ids(&sys, &store).is_empty());
}

#[test]
fn apply_refuses_while_changes_are_active_and_when_locked() {
    let sys = FakeSystem::laptop();
    let store = temp_store("refuse");
    apply(&sys, &store, &request()).unwrap();
    assert!(apply(&sys, &store, &request()).is_err());
    restore(&sys, &store, false).unwrap();

    let _held = acquire_lock(&store, Duration::ZERO).unwrap();
    // A second change would wait LOCK_WAIT; check the lock itself refuses instead of waiting 30 s.
    assert!(acquire_lock(&store, Duration::from_millis(50)).is_err());
}

// ---------------------------------------------------------------- gaps found in the Gate 1 audit

#[test]
fn crash_during_restore_at_every_mutation_is_recoverable() {
    // How many mutations does a full restore make?
    let total = {
        let sys = FakeSystem::laptop();
        let store = temp_store("rcount");
        apply(&sys, &store, &request()).unwrap();
        let before = sys.mutations.get();
        restore(&sys, &store, false).unwrap();
        sys.mutations.get() - before
    };
    assert!(total >= 4, "restore should make several changes, got {total}");
    for (n, after) in (0..total).flat_map(|n| [(n, false), (n, true)]) {
        let sys = FakeSystem::laptop();
        let store = temp_store(&format!("rcrash{n}-{after}"));
        let initial = sys.state.borrow().clone();
        apply(&sys, &store, &request()).unwrap();
        sys.crash_at.set(Some(sys.mutations.get() + n));
        sys.crash_after.set(after);
        assert!(catch_unwind(AssertUnwindSafe(|| restore(&sys, &store, false))).is_err());
        sys.crash_at.set(None);
        assert!(!problem_ids(&sys, &store).is_empty(), "restore crash {n} (after={after}): doctor must still see it");
        restore(&sys, &store, false).unwrap_or_else(|e| panic!("restore crash {n} (after={after}): second restore failed: {e}"));
        assert_eq!(*sys.state.borrow(), initial, "restore crash {n} (after={after}): not restored exactly");
        assert!(problem_ids(&sys, &store).is_empty());
    }
}

#[test]
fn apply_error_rolls_back_everything() {
    let total = {
        let sys = FakeSystem::laptop();
        apply(&sys, &temp_store("ecount"), &request()).unwrap();
        sys.mutations.get()
    };
    for n in 0..total {
        let sys = FakeSystem::laptop();
        let store = temp_store(&format!("err{n}"));
        let initial = sys.state.borrow().clone();
        sys.fail_at.set(Some(n));
        assert!(apply(&sys, &store, &request()).is_err());
        assert_eq!(*sys.state.borrow(), initial, "failure at {n}: rollback incomplete");
        assert!(matches!(load_journal(&store), JournalState::Clean(_)), "failure at {n}: journal left dirty");
    }
}

#[test]
fn missing_journal_json_falls_back_to_prev() {
    let sys = FakeSystem::laptop();
    let store = temp_store("missingmain");
    let initial = sys.state.borrow().clone();
    apply(&sys, &store, &request()).unwrap();
    std::fs::remove_file(store.journal_path()).unwrap(); // e.g. quarantined by antivirus
    assert!(matches!(load_journal(&store), JournalState::Dirty(_)), "prev must be used, not 'clean'");
    restore(&sys, &store, false).unwrap();
    assert_eq!(*sys.state.borrow(), initial);
}

#[test]
fn finished_journal_of_an_old_run_never_becomes_the_backup() {
    let sys = FakeSystem::laptop();
    let store = temp_store("oldrun");
    apply(&sys, &store, &request()).unwrap();
    restore(&sys, &store, false).unwrap();
    // Simulate a restore that stopped right before archiving: an all-reverted journal.json.
    std::fs::copy(store.last_path(), store.journal_path()).unwrap();
    let mut req = request();
    req.run_id = "second-run".into();
    // Crash right after the new run's first change (only one journal save has happened), then
    // the new journal.json is damaged: the old finished journal must not be the fallback.
    sys.crash_at.set(Some(sys.mutations.get()));
    sys.crash_after.set(true);
    assert!(catch_unwind(AssertUnwindSafe(|| apply(&sys, &store, &req))).is_err());
    sys.crash_at.set(None);
    assert!(sys.reg_get(RUN_KEY, RESTORE_VALUE).unwrap().is_some(), "the first change happened");
    std::fs::write(store.journal_path(), b"garbage").unwrap();
    assert!(!matches!(load_journal(&store), JournalState::Clean(_)), "must not read as clean while changes are active");
    restore_force(&sys, &store, &exes(), false).unwrap();
    assert_eq!(sys.reg_get(RUN_KEY, RESTORE_VALUE).unwrap(), None);
}

#[test]
fn leftover_logon_entry_is_not_preserved_as_old_value() {
    let sys = FakeSystem::laptop();
    let store = temp_store("orphanrun");
    sys.reg_set(RUN_KEY, RESTORE_VALUE, "old leftover").unwrap();
    apply(&sys, &store, &request()).unwrap();
    restore(&sys, &store, false).unwrap();
    assert_eq!(sys.reg_get(RUN_KEY, RESTORE_VALUE).unwrap(), None);
}

#[test]
fn deleted_original_plan_falls_back_to_balanced() {
    let sys = FakeSystem::laptop();
    let store = temp_store("noorig");
    apply(&sys, &store, &request()).unwrap();
    sys.state.borrow_mut().plans.remove(&HIGH_PERFORMANCE); // user deleted their plan meanwhile
    restore(&sys, &store, false).unwrap();
    assert_eq!(sys.active_scheme().unwrap(), BALANCED);
    assert!(!sys.schemes().unwrap().iter().any(|(_, n)| n == PLAN_NAME));
}

#[test]
fn apply_refuses_when_a_copy_is_already_active() {
    let sys = FakeSystem::laptop();
    let store = temp_store("copyactive");
    apply(&sys, &store, &request()).unwrap();
    std::fs::remove_file(store.journal_path()).unwrap();
    let _ = std::fs::remove_file(store.path("journal", "journal.prev.json"));
    let before = sys.state.borrow().clone();
    assert!(apply(&sys, &store, &request()).is_err(), "must not copy a copy");
    assert_eq!(*sys.state.borrow(), before, "a refused apply must change nothing");
}

#[test]
fn watchdog_leaves_a_restarted_app_and_other_runs_alone() {
    use crate::store::{RunMarker, RunState, write_run_marker};
    use crate::watchdog::after_parent_exit;
    let sys = FakeSystem::laptop();
    let store = temp_store("wdrun");
    apply(&sys, &store, &request()).unwrap(); // run "test-run"
    let active = RunMarker { run_id: "test-run".into(), pid: 1, created: 1, state: RunState::Active, watchdog_pid: None, watchdog_created: None };
    write_run_marker(&store, &active).unwrap();

    sys.app_running.set(true); // a new instance already started
    assert!(after_parent_exit(&sys, &store, "test-run", &exes()).unwrap().is_none());
    sys.app_running.set(false);
    assert!(after_parent_exit(&sys, &store, "some-older-run", &exes()).unwrap().is_none(), "other run: leave it");

    let initial_plans = sys.schemes().unwrap().len();
    assert!(after_parent_exit(&sys, &store, "test-run", &exes()).unwrap().is_some());
    assert_eq!(sys.schemes().unwrap().len(), initial_plans - 1, "copy deleted");
    assert_eq!(crate::store::read_run_marker(&store).unwrap().state, RunState::Clean, "marker cleaned up");
}

#[test]
fn watchdog_and_logon_cleanup_handle_a_corrupt_journal() {
    use crate::watchdog::after_parent_exit;
    let sys = FakeSystem::laptop();
    let store = temp_store("wdcorrupt");
    let initial = sys.state.borrow().clone();
    apply(&sys, &store, &request()).unwrap();
    for f in ["journal.json", "journal.prev.json"] {
        std::fs::write(store.path("journal", f), b"bad").unwrap();
    }
    assert!(after_parent_exit(&sys, &store, "test-run", &exes()).unwrap().is_some());
    assert_eq!(*sys.state.borrow(), initial, "lid override must not survive an unreadable journal");

    // Logon entry after a reboot: full cleanup, but never while the app runs.
    apply(&sys, &store, &request()).unwrap();
    sys.app_running.set(true);
    assert!(restore_at_logon(&sys, &store, &exes()).unwrap().is_none());
    sys.app_running.set(false);
    assert!(restore_at_logon(&sys, &store, &exes()).unwrap().is_some());
    assert_eq!(*sys.state.borrow(), initial);
}

// ---------------------------------------------------------------- gaps found in the re-check

#[test]
fn finished_journal_of_the_same_run_never_becomes_the_backup() {
    let sys = FakeSystem::laptop();
    let store = temp_store("samerun");
    apply(&sys, &store, &request()).unwrap();
    restore(&sys, &store, false).unwrap();
    std::fs::copy(store.last_path(), store.journal_path()).unwrap(); // finished, same run_id, unarchived
    sys.crash_at.set(Some(sys.mutations.get()));
    sys.crash_after.set(true);
    assert!(catch_unwind(AssertUnwindSafe(|| apply(&sys, &store, &request()))).is_err());
    sys.crash_at.set(None);
    std::fs::write(store.journal_path(), b"garbage").unwrap();
    assert!(!matches!(load_journal(&store), JournalState::Clean(_)));
}

#[test]
fn an_unreadable_plan_name_never_blocks_restore() {
    let sys = FakeSystem::laptop();
    let store = temp_store("unreadable");
    let initial = sys.state.borrow().clone();
    apply(&sys, &store, &request()).unwrap();
    // Some unrelated OEM plan whose name cannot be read appears.
    let odd = crate::util::Guid(0x1234);
    sys.state.borrow_mut().plans.insert(odd, crate::fake::Plan { name: crate::sys::UNREADABLE_NAME.into(), values: Default::default() });
    restore(&sys, &store, false).unwrap();
    sys.state.borrow_mut().plans.remove(&odd);
    assert_eq!(*sys.state.borrow(), initial);

    // ...but apply refuses when the *active* plan's name is unreadable.
    sys.state.borrow_mut().plans.get_mut(&HIGH_PERFORMANCE).unwrap().name = crate::sys::UNREADABLE_NAME.into();
    let before = sys.state.borrow().clone();
    assert!(apply(&sys, &store, &request()).is_err());
    assert_eq!(*sys.state.borrow(), before);
}

#[test]
fn restore_without_any_target_plan_fails_cleanly_and_keeps_the_record() {
    let sys = FakeSystem::laptop();
    let store = temp_store("notarget");
    apply(&sys, &store, &request()).unwrap();
    sys.state.borrow_mut().plans.remove(&HIGH_PERFORMANCE);
    sys.state.borrow_mut().plans.remove(&BALANCED);
    assert!(restore(&sys, &store, false).is_err(), "no plan to go back to: report it, don't guess");
    assert!(matches!(load_journal(&store), JournalState::Dirty(_)), "the record must survive for a later retry");
}

#[test]
fn logon_cleanup_without_a_journal_removes_only_our_leftovers() {
    let sys = FakeSystem::laptop();
    let store = temp_store("logonnojournal");
    sys.reg_set(RUN_KEY, RESTORE_VALUE, "leftover").unwrap();
    sys.reg_set(GPU_KEY, APP_EXE, GPU_POWER_SAVING).unwrap();
    sys.reg_set(GPU_KEY, AG_EXE, GPU_POWER_SAVING).unwrap(); // could be the user's own choice
    assert!(restore_at_logon(&sys, &store, &exes()).unwrap().is_some());
    assert_eq!(sys.reg_get(RUN_KEY, RESTORE_VALUE).unwrap(), None);
    assert_eq!(sys.reg_get(GPU_KEY, APP_EXE).unwrap(), None);
    assert_eq!(sys.reg_get(GPU_KEY, AG_EXE).unwrap().as_deref(), Some(GPU_POWER_SAVING));
}

#[test]
fn watchdog_tidies_a_finished_but_unarchived_journal() {
    use crate::store::{RunMarker, RunState, read_run_marker, write_run_marker};
    use crate::watchdog::after_parent_exit;
    let sys = FakeSystem::laptop();
    let store = temp_store("wdtidy");
    apply(&sys, &store, &request()).unwrap();
    restore(&sys, &store, false).unwrap();
    std::fs::copy(store.last_path(), store.journal_path()).unwrap();
    let m = RunMarker { run_id: "test-run".into(), pid: 1, created: 1, state: RunState::Active, watchdog_pid: None, watchdog_created: None };
    write_run_marker(&store, &m).unwrap();
    assert!(after_parent_exit(&sys, &store, "test-run", &exes()).unwrap().is_none());
    assert!(!store.journal_path().exists(), "archived");
    assert_eq!(read_run_marker(&store).unwrap().state, RunState::Clean);
}

#[test]
#[cfg(windows)] // Linux lets everybody watch every process
fn watching_a_process_we_may_not_open_is_an_error_not_an_exit() {
    if crate::sensors::is_elevated() { return; } // an administrator may watch it
    // PID 4 (System) exists but cannot be opened for SYNCHRONIZE by a normal user.
    assert!(crate::watchdog::wait_for_exit(4, 0).is_err());
}

// ---------------------------------------------------------------- groups (step 3)

fn dim() -> ChangeRequest {
    ChangeRequest { run_id: "test-run".into(), ..dim_request(std::path::Path::new(if cfg!(windows) { r"C:\Apps\Nocturnal Agents" } else { "/opt/Nocturnal Agents" }), "test-run".into()) }
}

fn value(sys: &FakeSystem, sub: crate::util::Guid, setting: crate::util::Guid) -> u32 {
    let st = sys.state.borrow();
    st.plans[&st.active].values.get(&(sub, setting, true)).copied().unwrap_or(u32::MAX)
}

#[test]
fn groups_share_the_copy_and_revert_independently() {
    let sys = FakeSystem::laptop();
    let store = temp_store("groups");
    let initial = sys.state.borrow().clone();
    sys.state.borrow_mut().plans.get_mut(&HIGH_PERFORMANCE).unwrap().values.insert((SUB_VIDEO, VIDEONORMALLEVEL, true), 40);
    let initial_with_brightness = sys.state.borrow().clone();

    apply(&sys, &store, &request()).unwrap();
    let copy = sys.state.borrow().active;
    apply(&sys, &store, &dim()).unwrap();
    assert_eq!(sys.state.borrow().active, copy, "the second group reuses the same copy");
    assert_eq!(value(&sys, SUB_VIDEO, VIDEONORMALLEVEL), 0);
    assert_eq!(value(&sys, SUB_BUTTONS, LIDACTION), 0);
    assert!(apply(&sys, &store, &dim()).is_err(), "a group that is on cannot be applied twice");

    // Undim: brightness back in the copy, keep-awake untouched.
    revert_group(&sys, &store, GROUP_DIM).unwrap();
    assert_eq!(sys.state.borrow().active, copy);
    assert_eq!(value(&sys, SUB_VIDEO, VIDEONORMALLEVEL), 40);
    assert_eq!(value(&sys, SUB_BUTTONS, LIDACTION), 0);
    assert!(sys.reg_get(RUN_KEY, RESTORE_VALUE).unwrap().is_some(), "the logon entry stays while a group is on");

    // Dim again, then turn keep-awake off: dim stays.
    apply(&sys, &store, &dim()).unwrap();
    revert_group(&sys, &store, GROUP_KEEP_AWAKE).unwrap();
    assert_eq!(value(&sys, SUB_BUTTONS, LIDACTION), 1);
    assert_eq!(value(&sys, SUB_VIDEO, VIDEONORMALLEVEL), 0);

    // Last group off: everything shared goes too, exactly.
    revert_group(&sys, &store, GROUP_DIM).unwrap();
    assert_eq!(*sys.state.borrow(), initial_with_brightness);
    assert!(matches!(load_journal(&store), JournalState::Clean(_)));
    assert!(revert_group(&sys, &store, GROUP_DIM).unwrap().actions.is_empty(), "idempotent");
    let _ = initial;
}

#[test]
fn crash_while_adding_or_removing_a_second_group_is_restored() {
    // Count the mutations of each phase.
    let count = |phase: u8| {
        let sys = FakeSystem::laptop();
        let store = temp_store("gcount");
        apply(&sys, &store, &request()).unwrap();
        if phase == 1 {
            apply(&sys, &store, &dim()).unwrap();
        }
        let start = sys.mutations.get();
        if phase == 0 { apply(&sys, &store, &dim()).unwrap() } else { revert_group(&sys, &store, GROUP_DIM).map(|_| ()).unwrap() }
        (start, sys.mutations.get())
    };
    for phase in [0u8, 1] {
        let (start, end) = count(phase);
        assert!(end > start, "phase {phase} must change something");
        for (n, after) in (start..end).flat_map(|n| [(n, false), (n, true)]) {
            let sys = FakeSystem::laptop();
            let store = temp_store(&format!("gcrash{phase}-{n}-{after}"));
            let initial = sys.state.borrow().clone();
            apply(&sys, &store, &request()).unwrap();
            if phase == 1 {
                apply(&sys, &store, &dim()).unwrap();
            }
            sys.crash_at.set(Some(n));
            sys.crash_after.set(after);
            let crashed = catch_unwind(AssertUnwindSafe(|| {
                if phase == 0 { apply(&sys, &store, &dim()).map(|_| ()) } else { revert_group(&sys, &store, GROUP_DIM).map(|_| ()) }
            }));
            assert!(crashed.is_err(), "phase {phase}: mutation {n} should have crashed");
            sys.crash_at.set(None);
            assert!(problem_ids(&sys, &store).contains(&"journal_dirty"));
            restore(&sys, &store, false).unwrap_or_else(|e| panic!("phase {phase} crash at {n} (after={after}): restore failed: {e}"));
            assert_eq!(*sys.state.borrow(), initial, "phase {phase} crash at {n} (after={after}): not restored exactly");
            assert!(restore(&sys, &store, false).unwrap().actions.is_empty());
        }
    }
}

#[test]
fn a_failing_second_group_rolls_back_only_itself() {
    let sys = FakeSystem::laptop();
    let store = temp_store("gfail");
    // Real plans always hold a brightness value.
    sys.state.borrow_mut().plans.get_mut(&HIGH_PERFORMANCE).unwrap().values.insert((SUB_VIDEO, VIDEONORMALLEVEL, true), 40);
    sys.state.borrow_mut().plans.get_mut(&HIGH_PERFORMANCE).unwrap().values.insert((SUB_VIDEO, VIDEONORMALLEVEL, false), 40);
    apply(&sys, &store, &request()).unwrap();
    let with_keep_awake = sys.state.borrow().clone();
    let start = sys.mutations.get();
    let end = {
        let s2 = FakeSystem::laptop();
        let st2 = temp_store("gfail-count");
        apply(&s2, &st2, &request()).unwrap();
        let b = s2.mutations.get();
        apply(&s2, &st2, &dim()).unwrap();
        start + (s2.mutations.get() - b)
    };
    for n in start..end {
        sys.fail_at.set(Some(sys.mutations.get() + (n - start)));
        assert!(apply(&sys, &store, &dim()).is_err());
        sys.fail_at.set(None);
        assert_eq!(*sys.state.borrow(), with_keep_awake, "failure at dim mutation {}: keep-awake must be intact", n - start);
        assert!(matches!(load_journal(&store), JournalState::Dirty(j) if j.group_active(GROUP_KEEP_AWAKE) && !j.group_active(GROUP_DIM)));
    }
}

#[test]
fn journals_written_before_groups_still_read_back() {
    use crate::store::{Journal, Step, StepState, save_journal};
    let store = temp_store("legacy");
    let mut j = Journal::new("old".into());
    j.steps.push(Step { action: crate::store::Action::SetActivePlan { from: HIGH_PERFORMANCE, to: BALANCED }, state: StepState::Done, at: 1, group: String::new() });
    save_journal(&store, &j).unwrap();
    let text = std::fs::read_to_string(store.journal_path()).unwrap();
    assert!(!text.contains("\"group\""), "an empty group is not written, so old checksums stay valid");
    assert!(matches!(load_journal(&store), JournalState::Dirty(_)));
}

// ---------------------------------------------------------------- GPU preference groups (step 4)

fn gpu_app() -> ChangeRequest {
    gpu_request(std::path::Path::new(if cfg!(windows) { r"C:\Apps\Nocturnal Agents" } else { "/opt/Nocturnal Agents" }), "test-run".into(), GROUP_GPU_APP, vec![APP_EXE.into()])
}

#[test]
fn gpu_preference_alone_makes_no_plan_copy_and_outlives_keep_awake() {
    let sys = FakeSystem::laptop();
    let store = temp_store("gpu");
    let initial = sys.state.borrow().clone();
    apply(&sys, &store, &gpu_app()).unwrap();
    {
        let st = sys.state.borrow();
        assert_eq!(st.active, HIGH_PERFORMANCE, "no plan copy for a registry-only group");
        assert_eq!(st.plans.len(), initial.plans.len());
    }
    assert_eq!(sys.reg_get(GPU_KEY, APP_EXE).unwrap().as_deref(), Some(GPU_POWER_SAVING));
    assert!(sys.reg_get(RUN_KEY, RESTORE_VALUE).unwrap().is_some(), "a reboot must undo it too");

    // Keep-awake joins (makes the copy), then leaves: the GPU preference stays for the run.
    let ka = ChangeRequest { gpu_pref_exes: Vec::new(), ..request() };
    apply(&sys, &store, &ka).unwrap();
    revert_group(&sys, &store, GROUP_KEEP_AWAKE).unwrap();
    assert_eq!(sys.state.borrow().active, HIGH_PERFORMANCE, "no feature needs the copy any more: the user's plan is back");
    assert_eq!(sys.state.borrow().plans.len(), initial.plans.len(), "and the copy is deleted");
    assert_eq!(sys.reg_get(GPU_KEY, APP_EXE).unwrap().as_deref(), Some(GPU_POWER_SAVING));
    assert!(sys.reg_get(RUN_KEY, RESTORE_VALUE).unwrap().is_some());

    // Keep-awake again: a fresh copy is made.
    apply(&sys, &store, &ka).unwrap();
    assert_ne!(sys.state.borrow().active, HIGH_PERFORMANCE);
    revert_group(&sys, &store, GROUP_KEEP_AWAKE).unwrap();
    assert_eq!(sys.state.borrow().active, HIGH_PERFORMANCE);

    // The app's exit (full restore) removes it and the logon entry.
    restore(&sys, &store, false).unwrap();
    assert_eq!(*sys.state.borrow(), initial);
}

#[test]
fn an_existing_user_gpu_preference_is_put_back() {
    let sys = FakeSystem::laptop();
    let store = temp_store("gpu-user");
    sys.reg_set(GPU_KEY, AG_EXE, "GpuPreference=2;").unwrap(); // the user's own choice
    let initial = sys.state.borrow().clone();
    let req = gpu_request(std::path::Path::new(if cfg!(windows) { r"C:\Apps\Nocturnal Agents" } else { "/opt/Nocturnal Agents" }), "test-run".into(), GROUP_GPU_AGENTS, vec![AG_EXE.into()]);
    apply(&sys, &store, &req).unwrap();
    assert_eq!(sys.reg_get(GPU_KEY, AG_EXE).unwrap().as_deref(), Some(GPU_POWER_SAVING));
    revert_group(&sys, &store, GROUP_GPU_AGENTS).unwrap();
    assert_eq!(*sys.state.borrow(), initial, "the user's GpuPreference=2 is back, logon entry gone");
}

#[test]
fn crash_at_every_mutation_of_the_gpu_group_is_restored() {
    let total = {
        let sys = FakeSystem::laptop();
        apply(&sys, &temp_store("gpucount"), &gpu_app()).unwrap();
        sys.mutations.get()
    };
    for (n, after) in (0..total).flat_map(|n| [(n, false), (n, true)]) {
        let sys = FakeSystem::laptop();
        let store = temp_store(&format!("gpucrash{n}-{after}"));
        let initial = sys.state.borrow().clone();
        sys.crash_at.set(Some(n));
        sys.crash_after.set(after);
        assert!(catch_unwind(AssertUnwindSafe(|| apply(&sys, &store, &gpu_app()))).is_err());
        sys.crash_at.set(None);
        restore(&sys, &store, false).unwrap();
        assert_eq!(*sys.state.borrow(), initial, "gpu crash at {n} (after={after})");
    }
}

#[test]
fn crash_while_dropping_the_copy_under_a_gpu_group_is_restored() {
    let ka = || ChangeRequest { gpu_pref_exes: Vec::new(), ..request() };
    let setup = |tag: &str| {
        let sys = FakeSystem::laptop();
        let store = temp_store(tag);
        let initial = sys.state.borrow().clone();
        apply(&sys, &store, &gpu_app()).unwrap();
        apply(&sys, &store, &ka()).unwrap();
        (sys, store, initial)
    };
    let (start, end) = {
        let (sys, store, _) = setup("dropcount");
        let s = sys.mutations.get();
        revert_group(&sys, &store, GROUP_KEEP_AWAKE).unwrap();
        (s, sys.mutations.get())
    };
    assert!(end > start);
    for (n, after) in (start..end).flat_map(|n| [(n, false), (n, true)]) {
        let (sys, store, initial) = setup(&format!("drop{n}-{after}"));
        sys.crash_at.set(Some(n));
        sys.crash_after.set(after);
        assert!(catch_unwind(AssertUnwindSafe(|| revert_group(&sys, &store, GROUP_KEEP_AWAKE))).is_err());
        sys.crash_at.set(None);
        restore(&sys, &store, false).unwrap();
        assert_eq!(*sys.state.borrow(), initial, "crash at {n} (after={after})");
        assert!(restore(&sys, &store, false).unwrap().actions.is_empty());
    }
}

// ---------------------------------------------------------------- governor: caps + priority (step 5)

const NORMAL: crate::store::Qos = crate::store::Qos { class: 0x20, throttle_control: 0, throttle_state: 0 };

fn with_agents(sys: &FakeSystem) -> Vec<(u32, u64)> {
    let t = vec![(100, 1), (101, 2), (102, 3)];
    for p in &t {
        sys.state.borrow_mut().procs.insert(*p, NORMAL);
    }
    t
}

#[test]
fn priority_follows_the_level_prunes_exited_processes_and_comes_back() {
    let sys = FakeSystem::laptop();
    let store = temp_store("prio");
    let t = with_agents(&sys);
    let initial = sys.state.borrow().clone();
    sync_priority(&sys, &store, "test-run", &t, Some(qos(PRIORITY_BELOW_NORMAL))).unwrap();
    assert!(sys.state.borrow().procs.values().all(|q| *q == qos(PRIORITY_BELOW_NORMAL)));
    assert!(problem_ids(&sys, &store).contains(&"journal_dirty"), "a crash now would be visible");
    sync_priority(&sys, &store, "test-run", &t, Some(qos(PRIORITY_IDLE))).unwrap();
    assert!(sys.state.borrow().procs.values().all(|q| *q == qos(PRIORITY_IDLE)));
    // One process exits; its record is dropped, the others stay.
    sys.state.borrow_mut().procs.remove(&(101, 2));
    sync_priority(&sys, &store, "test-run", &[(100, 1), (102, 3)], Some(qos(PRIORITY_IDLE))).unwrap();
    match load_journal(&store) {
        JournalState::Dirty(j) => assert_eq!(j.steps.len(), 2, "no records for exited processes"),
        other => panic!("{other:?}"),
    }
    sync_priority(&sys, &store, "test-run", &[], None).unwrap();
    let mut expected = initial.clone();
    expected.procs.remove(&(101, 2));
    assert_eq!(*sys.state.borrow(), expected, "normal again; nothing left");
    assert!(matches!(load_journal(&store), JournalState::Clean(_)));
}

#[test]
fn crash_at_every_mutation_of_priority_changes_is_restored() {
    let total = {
        let sys = FakeSystem::laptop();
        let t = with_agents(&sys);
        sync_priority(&sys, &temp_store("pcount"), "test-run", &t, Some(qos(PRIORITY_BELOW_NORMAL))).unwrap();
        sys.mutations.get()
    };
    assert_eq!(total, 3);
    for (n, after) in (0..total).flat_map(|n| [(n, false), (n, true)]) {
        let sys = FakeSystem::laptop();
        let store = temp_store(&format!("pcrash{n}-{after}"));
        let t = with_agents(&sys);
        let initial = sys.state.borrow().clone();
        sys.crash_at.set(Some(n));
        sys.crash_after.set(after);
        assert!(catch_unwind(AssertUnwindSafe(|| sync_priority(&sys, &store, "test-run", &t, Some(qos(PRIORITY_IDLE))))).is_err());
        sys.crash_at.set(None);
        restore(&sys, &store, false).unwrap();
        assert_eq!(*sys.state.borrow(), initial, "crash at {n} (after={after})");
    }
}

#[test]
fn caps_join_keep_awake_and_priority_alone_needs_no_plan_copy() {
    let sys = FakeSystem::laptop();
    let store = temp_store("caps");
    let t = with_agents(&sys);
    let initial = sys.state.borrow().clone();
    let dir = std::path::Path::new(if cfg!(windows) { r"C:\Apps\Nocturnal Agents" } else { "/opt/Nocturnal Agents" });
    let ka = ChangeRequest { gpu_pref_exes: Vec::new(), ..request() };
    apply(&sys, &store, &ka).unwrap();
    apply(&sys, &store, &caps_request(dir, "test-run".into(), 60, true)).unwrap();
    let get = |s: crate::util::Guid| {
        let st = sys.state.borrow();
        st.plans[&st.active].values[&(SUB_PROCESSOR, s, false)]
    };
    assert_eq!((get(PROCTHROTTLEMAX), get(PROCTHROTTLEMAX1), get(PERFBOOSTMODE)), (60, 60, 0));
    // Level change: caps out and back in with a new value.
    revert_group(&sys, &store, GROUP_CAPS).unwrap();
    apply(&sys, &store, &caps_request(dir, "test-run".into(), 40, true)).unwrap();
    assert_eq!(get(PROCTHROTTLEMAX), 40);
    sync_priority(&sys, &store, "test-run", &t, Some(qos(PRIORITY_IDLE))).unwrap();
    // Lid opens: caps and keep-awake off; the user's plan comes back although priority is on.
    revert_group(&sys, &store, GROUP_CAPS).unwrap();
    revert_group(&sys, &store, GROUP_KEEP_AWAKE).unwrap();
    assert_eq!(sys.state.borrow().active, HIGH_PERFORMANCE);
    assert_eq!(sys.state.borrow().plans.len(), initial.plans.len());
    sync_priority(&sys, &store, "test-run", &t, None).unwrap();
    assert_eq!(*sys.state.borrow(), initial, "the logon entry went with the last change");
    assert!(matches!(load_journal(&store), JournalState::Clean(_)));
}

#[test]
fn a_half_applied_priority_change_is_still_undone() {
    let sys = FakeSystem::laptop();
    let store = temp_store("phalf");
    let t = with_agents(&sys);
    let initial = sys.state.borrow().clone();
    sync_priority(&sys, &store, "test-run", &t, Some(qos(PRIORITY_IDLE))).unwrap();
    // Efficiency mode did not stick on one process; only the class did.
    sys.state.borrow_mut().procs.insert((100, 1), crate::store::Qos { class: PRIORITY_IDLE, ..NORMAL });
    restore(&sys, &store, false).unwrap();
    assert_eq!(*sys.state.borrow(), initial);
}

// ---------------------------------------------------------------- elevated mode leftovers (step 6b)

#[test]
fn a_leftover_network_trace_is_reported_and_stopped_by_force() {
    let sys = FakeSystem::laptop();
    let store = temp_store("etw");
    sys.state.borrow_mut().net_trace = true; // the elevated helper died without stopping it
    assert!(problem_ids(&sys, &store).contains(&"orphaned_network_trace"));
    sys.app_running.set(true);
    assert!(!problem_ids(&sys, &store).contains(&"orphaned_network_trace"), "normal while the app runs elevated mode");
    sys.app_running.set(false);
    let dry = restore_force(&sys, &store, &exes(), true).unwrap();
    assert!(dry.actions.iter().any(|a| a.contains("network trace")));
    assert!(sys.state.borrow().net_trace, "dry run changes nothing");
    restore_force(&sys, &store, &exes(), false).unwrap();
    assert!(!sys.state.borrow().net_trace);
    assert!(problem_ids(&sys, &store).is_empty());
}

/// The app's own GPU preference keeps the journal open all day.
#[test]
fn a_long_day_does_not_grow_the_journal_and_follows_the_users_new_plan() {
    let sys = FakeSystem::laptop();
    let store = temp_store("longday");
    let dir = std::path::Path::new(if cfg!(windows) { r"C:\Apps\Nocturnal Agents" } else { "/opt/Nocturnal Agents" });
    apply(&sys, &store, &gpu_request(dir, "day".into(), GROUP_GPU_APP, vec![APP_EXE.into()])).unwrap();
    let steps = || match load_journal(&store) {
        JournalState::Dirty(j) => (j.steps.len(), j.original_plan()),
        _ => panic!("the GPU preference is still on"),
    };
    let alone = steps().0;
    for _ in 0..5 {
        apply(&sys, &store, &keep_awake_request(dir, "day".into())).unwrap();
        assert_eq!(steps().1, Some(HIGH_PERFORMANCE));
        revert_group(&sys, &store, GROUP_KEEP_AWAKE).unwrap();
        assert_eq!(steps(), (alone, None));
    }
    // Windows refuses something half-way: no copy of the plan and no open step may stay behind.
    let plans = sys.state.borrow().plans.len();
    for n in 0..9 {
        sys.mutations.set(0);
        sys.fail_at.set(Some(n));
        let r = apply(&sys, &store, &keep_awake_request(dir, "day".into()));
        sys.fail_at.set(None);
        if r.is_ok() {
            revert_group(&sys, &store, GROUP_KEEP_AWAKE).unwrap();
        }
        assert_eq!((steps(), sys.state.borrow().plans.len(), sys.active_scheme().unwrap()), ((alone, None), plans, HIGH_PERFORMANCE), "failure at {n}: {r:?}");
    }
    let other = sys.schemes().unwrap().into_iter().map(|s| s.0).find(|g| *g != HIGH_PERFORMANCE).unwrap();
    sys.set_active_scheme(other).unwrap(); // the user chooses another plan
    apply(&sys, &store, &keep_awake_request(dir, "day".into())).unwrap();
    assert_eq!(steps().1, Some(other));
    restore(&sys, &store, false).unwrap();
    assert_eq!(sys.active_scheme().unwrap(), other);
}

// ---------------------------------------------------------------- the real Windows

/// How much a core gets done in half a second.
#[cfg(windows)]
fn work() -> u64 {
    let (t, mut n) = (std::time::Instant::now(), 0u64);
    while t.elapsed() < Duration::from_millis(500) {
        n = std::hint::black_box(n + 1);
    }
    n
}

/// Every power setting the app writes, on this PC, for a few seconds and undone. It changes the
/// active power plan: `cargo test -p nocturnal-core live_power -- --ignored --nocapture`.
#[test]
#[ignore = "changes this PC's power plan for a few seconds"]
#[cfg(windows)]
fn live_power_settings_reach_windows_and_are_undone() {
    let (sys, store) = (crate::sys::RealSystem, temp_store("live-power"));
    let before = sys.active_scheme().unwrap();
    let dir = std::path::Path::new(r"C:\na-live-test");
    let fake = r"C:\na-live-test\agent.exe";
    let free = work();
    let on = [keep_awake_request(dir, "live".into()), caps_request(dir, "live".into(), 40, true), dim_request(dir, "live".into()), gpu_request(dir, "live".into(), GROUP_GPU_AGENTS, vec![fake.into()])];
    let applied: Vec<_> = on.iter().map(|r| apply(&sys, &store, r)).collect();
    std::thread::sleep(Duration::from_secs(1));
    let plan = sys.active_scheme();
    let read: Vec<_> = on.iter().flat_map(|r| &r.settings).map(|s| (plan.clone().and_then(|p| sys.read_setting(p, s.subgroup, s.setting, true)), s.ac)).collect();
    let pinned = sys.reg_get(GPU_KEY, fake);
    let capped = work();
    let undone = restore(&sys, &store, false); // before anything can fail below
    println!("work done: {free} free, {capped} capped at 40 %");
    println!("undone: {:?}", undone.unwrap().actions);
    assert!(applied.iter().all(Result::is_ok), "{applied:?}");
    assert_ne!(plan.unwrap(), before, "a copy, never the user's plan");
    assert!(read.iter().all(|(now, want)| now.clone().ok() == *want), "{read:?}");
    assert!(pinned.unwrap().is_some());
    assert!(capped < free * 8 / 10, "the CPU limit slows the PC down");
    assert_eq!(sys.active_scheme().unwrap(), before);
    assert_eq!(sys.reg_get(GPU_KEY, fake).unwrap(), None);
    assert!(sys.schemes().unwrap().iter().all(|(_, n)| n != "Nocturnal Agents"));
}

// ------------------------------------------------------------------ the user's plans

fn plans(sys: &FakeSystem, store: &Store, light: Option<crate::util::Guid>, dark: bool) -> Result<(), String> {
    base_plan(sys, store, "test-run", std::path::Path::new(if cfg!(windows) { r"C:\Apps\Nocturnal Agents" } else { "/opt/Nocturnal Agents" }), light, dark.then_some(POWER_SAVER))
}

fn keep_awake() -> ChangeRequest {
    keep_awake_request(std::path::Path::new(if cfg!(windows) { r"C:\Apps\Nocturnal Agents" } else { "/opt/Nocturnal Agents" }), "test-run".into())
}

/// (the active plan is the app's, it comes from Power saver, the lid does nothing)
fn now(sys: &FakeSystem) -> (bool, bool, bool) {
    let st = sys.state.borrow();
    let p = &st.plans[&st.active];
    (p.name == PLAN_NAME, p.values[&(SUB_PROCESSOR, PROCTHROTTLEMAX, true)] == 70, p.values[&(SUB_BUTTONS, LIDACTION, true)] == 0)
}

#[test]
fn the_usual_plan_stays_and_the_quiet_one_is_only_for_the_dark() {
    let (sys, store) = (FakeSystem::laptop(), temp_store("plans"));
    let before = sys.state.borrow().plans.clone();
    plans(&sys, &store, Some(BALANCED), false).unwrap();
    assert_eq!(sys.active_scheme().unwrap(), BALANCED);
    assert!(matches!(load_journal(&store), JournalState::Clean(_)), "the user's own choice is nothing to undo");
    let usual = sys.state.borrow().clone();

    plans(&sys, &store, None, true).unwrap();
    assert_eq!(now(&sys), (true, true, false));
    let n = sys.mutations.get();
    plans(&sys, &store, None, true).unwrap();
    assert_eq!(sys.mutations.get(), n, "nothing to do twice");
    plans(&sys, &store, None, false).unwrap();
    assert_eq!(*sys.state.borrow(), usual);

    // With keep-awake on, through dark and light: the lid never goes back to "sleep".
    apply(&sys, &store, &keep_awake()).unwrap();
    assert_eq!(now(&sys), (true, false, true));
    plans(&sys, &store, None, true).unwrap();
    assert_eq!(now(&sys), (true, true, true));
    plans(&sys, &store, None, false).unwrap();
    assert_eq!(now(&sys), (true, false, true));
    assert_eq!(sys.state.borrow().plans.len(), before.len() + 1, "one temporary plan at a time");
    // Keep-awake ends in the dark: the quiet plan stays, and then the usual one comes back.
    plans(&sys, &store, None, true).unwrap();
    revert_group(&sys, &store, GROUP_KEEP_AWAKE).unwrap();
    assert_eq!(now(&sys), (true, true, false));
    // The user chooses another plan meanwhile.
    plans(&sys, &store, Some(HIGH_PERFORMANCE), true).unwrap();
    assert_eq!(now(&sys), (true, true, false));
    restore(&sys, &store, false).unwrap();
    assert_eq!(sys.active_scheme().unwrap(), HIGH_PERFORMANCE, "a restore goes to the plan chosen last");
    assert_eq!(sys.state.borrow().plans, before, "the user's plans are never edited");

    // Nothing happens for a plan this PC does not have, or if it is the usual one anyway.
    let turbo = sys.state.borrow().clone();
    base_plan(&sys, &store, "test-run", std::path::Path::new(if cfg!(windows) { "C:\\" } else { "/" }), None, Some(crate::util::Guid(5))).unwrap();
    base_plan(&sys, &store, "test-run", std::path::Path::new(if cfg!(windows) { "C:\\" } else { "/" }), None, Some(HIGH_PERFORMANCE)).unwrap();
    assert_eq!(*sys.state.borrow(), turbo);
}

#[test]
fn a_crash_at_any_step_of_a_plan_change_is_undone() {
    // (keep-awake on before, dark before, dark after)
    for (awake, from, to) in [(false, false, true), (false, true, false), (true, false, true), (true, true, false)] {
        for (after, fail) in [(false, false), (true, false), (false, true)] {
            for n in 0.. {
                let (sys, store) = (FakeSystem::laptop(), temp_store("plans_crash"));
                sys.app_running.set(true);
                let initial = sys.state.borrow().clone();
                if awake {
                    apply(&sys, &store, &keep_awake()).unwrap();
                }
                plans(&sys, &store, None, from).unwrap();
                let (was, had) = (now(&sys), sys.state.borrow().plans.len());
                let at = sys.mutations.get() + n;
                if fail { sys.fail_at.set(Some(at)) } else { sys.crash_at.set(Some(at)) }
                sys.crash_after.set(after);
                let r = catch_unwind(AssertUnwindSafe(|| plans(&sys, &store, None, to)));
                sys.crash_at.set(None);
                sys.fail_at.set(None);
                let what = format!("awake {awake}, {from} -> {to}, step {n}, after {after}, fail {fail}");
                let reached = sys.mutations.get() > at;
                if matches!(r, Ok(Err(_))) && from != to && !(from && !awake) {
                    assert_eq!((now(&sys), sys.state.borrow().plans.len()), (was, had), "{what}: an error leaves everything as it was");
                }
                restore(&sys, &store, false).unwrap_or_else(|e| panic!("{what}: {e}"));
                assert_eq!(*sys.state.borrow(), initial, "{what}");
                let _ = std::fs::remove_dir_all(&store.root);
                if !reached {
                    assert!(n > 2, "{what}: nothing was tested");
                    break;
                }
            }
        }
    }
}

#[test]
fn plans_change_only_when_something_changes() {
    use crate::config::Settings;
    use crate::keepawake::Plans;
    use std::time::Instant;
    let (sys, store) = (FakeSystem::laptop(), temp_store("plans_tick"));
    let mut p = Plans::new("test-run".into(), if cfg!(windows) { r"C:\x" } else { "/opt/x" }.into());
    let t = Instant::now();
    let active = || sys.active_scheme().unwrap();
    let first = active();
    p.tick(&sys, &store, &Settings::default(), true, t);
    assert_eq!(active(), first, "by default the app chooses no plan, not even in the dark");
    let s = Settings { power_plan: BALANCED.to_string(), dark_plan: POWER_SAVER.to_string(), ..Settings::default() };
    assert_eq!(p.tick(&sys, &store, &s, false, t), None);
    assert_eq!(active(), BALANCED, "the plan the user chose");
    sys.set_active_scheme(HIGH_PERFORMANCE).unwrap(); // in another program
    p.tick(&sys, &store, &s, false, t);
    assert_eq!(active(), HIGH_PERFORMANCE, "not fought");
    p.tick(&sys, &store, &s, true, t);
    assert_eq!(now(&sys), (true, true, false));
    p.tick(&sys, &store, &s, false, t);
    assert_eq!(active(), HIGH_PERFORMANCE, "the plan from before the dark");
    let none = Settings { power_plan: String::new(), dark_plan: String::new(), ..s };
    p.tick(&sys, &store, &none, true, t);
    assert_eq!(active(), HIGH_PERFORMANCE, "the app does not choose");
}

/// Live: this PC's plans for a moment. Ends with the plan it began with.
///   cargo test -p nocturnal-core --lib live_dark_plan -- --ignored --nocapture
#[test]
#[ignore = "changes this PC's power plan for a few seconds"]
#[cfg(windows)]
fn live_dark_plan() {
    use crate::sys::RealSystem;
    let store = temp_store("live_dark");
    let sys = RealSystem;
    let (first, all) = (sys.active_scheme().unwrap(), sys.schemes().unwrap());
    let go = |light, dark: bool| base_plan(&sys, &store, "live", std::path::Path::new(if cfg!(windows) { "C:\\" } else { "/" }), light, dark.then_some(POWER_SAVER));
    let lid = || sys.read_setting(sys.active_scheme().unwrap(), SUB_BUTTONS, LIDACTION, true).unwrap();
    let cap = |g| sys.read_setting(g, SUB_PROCESSOR, PROCTHROTTLEMAX, true).unwrap();
    let t = std::time::Instant::now();
    go(None, true).unwrap();
    println!("dark after {:?}: {:?}, processor limit {} (Power saver {}, usual {})", t.elapsed(), sys.schemes().unwrap().into_iter().find(|s| s.0 == sys.active_scheme().unwrap()), cap(sys.active_scheme().unwrap()), cap(POWER_SAVER), cap(first));
    apply(&sys, &store, &keep_awake_request(std::path::Path::new(if cfg!(windows) { "C:\\" } else { "/" }), "live".into())).unwrap();
    println!("lid action with keep-awake in the dark: {}", lid());
    go(None, false).unwrap();
    println!("lid action with keep-awake in the light: {}", lid());
    assert_eq!(lid(), 0);
    restore(&sys, &store, false).unwrap();
    assert_eq!((sys.active_scheme().unwrap(), sys.schemes().unwrap()), (first, all));
}
