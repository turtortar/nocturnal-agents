//! Keep-awake Off / Auto / Always On. The controller only
//! decides; every system change goes through `changes::apply` / `restore` (journal first), so
//! the watchdog, the logon entry and `restore --force` can always undo it.

use crate::changes::{GROUP_KEEP_AWAKE, apply, keep_awake_request, restore, revert_group};
use crate::config::{KeepAwake, Settings};
use crate::log::{Level, log};
use crate::store::{JournalState, Store, load_journal};
use crate::sys::System;
use crate::util::Res;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// After a failed apply, wait this long before trying again (no retry storm).
pub const RETRY_AFTER: Duration = Duration::from_secs(60);

#[cfg(windows)]
pub const INTERRUPTED_PLAN: &str = "Keep-awake was interrupted: another program (for example the PC maker's own tool) changed the power plan. \
     Your choice was kept. Press Apply again to turn keep-awake back on.";
#[cfg(target_os = "linux")]
pub const INTERRUPTED_PLAN: &str = "Keep-awake was interrupted: another program changed the power plan. Your choice was kept. Press Apply again to turn keep-awake back on.";
pub const INTERRUPTED_RESTORED: &str = "Keep-awake was undone outside the app (for example by nocturnal-agents-ctl restore). \
     It stays off until you choose a mode again or press Apply again.";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub mode: KeepAwake,
    /// The lid override and the idle-sleep block are on right now.
    pub active: bool,
    /// What keeps (or would keep) the PC awake, in plain words.
    pub reasons: Vec<String>,
    pub interrupted: Option<String>,
    pub error: Option<String>,
}

pub struct Controller {
    run_id: String,
    exe_dir: PathBuf,
    active: bool,
    interrupted: Option<String>,
    last_error: Option<(Instant, String)>,
    last_activity: Option<Instant>,
    /// The last tick saw no activity (the grace period runs).
    quiet: bool,
    last_mode: Option<KeepAwake>,
}

impl Controller {
    /// `run_id` must be the app's run id: the journal carries it, so the watchdog restores it.
    pub fn new(run_id: String, exe_dir: PathBuf) -> Controller {
        Controller { run_id, exe_dir, active: false, interrupted: None, last_error: None, last_activity: None, quiet: true, last_mode: None }
    }

    pub fn active(&self) -> bool {
        self.active
    }

    /// When the grace period after the last activity ends, if it is still running: the worker
    /// wakes then, so the PC may sleep (and Home says so) at once, not at the next tick.
    pub fn grace_end(&self, s: &Settings, now: Instant) -> Option<Instant> {
        let end = self.last_activity? + Duration::from_secs(s.grace_s);
        (s.keep_awake == KeepAwake::Auto && self.active && self.quiet && end > now).then_some(end)
    }

    /// The user asked to turn keep-awake back on after an interruption or an error.
    pub fn reapply(&mut self) {
        self.interrupted = None;
        self.last_error = None;
    }

    /// Keep-awake stopped because of something outside the app (see `plan_switched_away`).
    pub fn interrupt(&mut self, why: &str) {
        self.active = false;
        self.interrupted = Some(why.into());
    }

    /// The user pressed "Restore everything": everything is undone and stays off until they
    /// choose a mode again.
    pub fn restored_by_user(&mut self) {
        self.active = false;
        self.last_activity = None;
    }

    /// One control step. `reasons` = current activity (Auto mode only uses it).
    pub fn tick(&mut self, sys: &dyn System, store: &Store, s: &Settings, reasons: Vec<String>, now: Instant) -> Status {
        if self.last_mode != Some(s.keep_awake) {
            // A mode chosen by the user is consent to (re)apply.
            self.last_mode = Some(s.keep_awake);
            self.reapply();
        }
        if self.active {
            self.check_still_ours(sys, store);
        }
        let grace = Duration::from_secs(s.grace_s);
        self.quiet = reasons.is_empty();
        if !self.quiet {
            self.last_activity = Some(now);
        }
        let in_grace = self.last_activity.is_some_and(|t| now.saturating_duration_since(t) < grace);
        let (want, why) = match s.keep_awake {
            KeepAwake::Off => (false, Vec::new()),
            KeepAwake::AlwaysOn => (true, vec!["Always On is selected".to_string()]),
            KeepAwake::Auto if !reasons.is_empty() => (true, reasons),
            KeepAwake::Auto if in_grace => (true, vec!["Activity ended; staying awake a little longer (grace period)".to_string()]),
            KeepAwake::Auto => (false, Vec::new()),
        };
        let may_retry = self.last_error.as_ref().is_none_or(|(t, _)| now.saturating_duration_since(*t) >= RETRY_AFTER);
        if want && !self.active && self.interrupted.is_none() && may_retry {
            match apply(sys, store, &keep_awake_request(&self.exe_dir, self.run_id.clone())) {
                Ok(()) => {
                    self.active = true;
                    self.last_error = None;
                }
                Err(e) => {
                    log(store, Level::Error, "keep_awake_apply_failed", &e);
                    self.last_error = Some((now, format!("Could not turn keep-awake on (nothing was left changed): {e}. Retrying in a minute.")));
                }
            }
        } else if !want && self.active {
            // Only keep-awake's own settings: a dimmed screen (another group) stays as it is.
            match revert_group(sys, store, GROUP_KEEP_AWAKE) {
                Ok(_) => {
                    self.active = false;
                    self.last_error = None;
                }
                Err(e) => {
                    log(store, Level::Error, "keep_awake_restore_failed", &e);
                    self.last_error = Some((now, format!("Could not turn keep-awake off: {e}. Retrying.")));
                }
            }
        }
        Status { mode: s.keep_awake, active: self.active, reasons: why, interrupted: self.interrupted.clone(), error: self.last_error.as_ref().map(|(_, e)| e.clone()) }
    }

    /// Undone from outside (e.g. `nocturnal-agents-ctl restore --force`): never re-apply on our own.
    fn check_still_ours(&mut self, _sys: &dyn System, store: &Store) {
        match load_journal(store) {
            JournalState::Dirty(j) if j.run_id == self.run_id && j.group_active(crate::changes::GROUP_KEEP_AWAKE) => {}
            JournalState::Clean(_) | JournalState::Dirty(_) => {
                log(store, Level::Warn, "keep_awake_restored_externally", "the journal was restored outside the app");
                self.active = false;
                self.interrupted = Some(INTERRUPTED_RESTORED.into());
            }
            JournalState::Corrupt(e) => {
                self.last_error = Some((Instant::now(), format!("The change journal is unreadable ({e}); use Restore everything.")));
            }
        }
    }
}

/// Keeps the user's plans (Settings): the usual one, and another while the screen is off or the lid is
/// shut. It acts only when something changes, so a plan chosen in another program stays until then.
pub struct Plans {
    run_id: String,
    exe_dir: PathBuf,
    /// (usual, dark, is it dark now) as they were carried out last.
    done: Option<(String, String, bool)>,
    failed: Option<(Instant, String)>,
}

impl Plans {
    pub fn new(run_id: String, exe_dir: PathBuf) -> Plans {
        Plans { run_id, exe_dir, done: None, failed: None }
    }

    /// Another program or "Restore everything" has put another plan in place: leave it until the next change.
    pub fn leave(&mut self, s: &Settings, dark: bool) {
        self.done = Some((s.power_plan.clone(), s.dark_plan.clone(), dark));
    }

    /// Returns what went wrong, if the plans are not as they should be.
    pub fn tick(&mut self, sys: &dyn System, store: &Store, s: &Settings, dark: bool, now: Instant) -> Option<String> {
        let want = (s.power_plan.clone(), s.dark_plan.clone(), dark);
        if self.done.as_ref() == Some(&want) || self.failed.as_ref().is_some_and(|(t, _)| now.saturating_duration_since(*t) < RETRY_AFTER) {
            return self.failed.as_ref().map(|f| f.1.clone());
        }
        // The usual plan is set at the start and when the user chooses one. After the dark the plan
        // from before comes back, also if it was chosen elsewhere.
        let chosen = self.done.as_ref().is_none_or(|d| d.0 != want.0);
        let light = want.0.parse().ok().filter(|_| chosen);
        match crate::changes::base_plan(sys, store, &self.run_id, &self.exe_dir, light, want.1.parse().ok().filter(|_| dark)) {
            Ok(()) => (self.done, self.failed) = (Some(want), None),
            Err(e) => {
                log(store, Level::Warn, "plan_not_changed", &e);
                self.failed = Some((now, format!("Could not change the power plan: {e}. Retrying in a minute.")));
            }
        }
        self.failed.as_ref().map(|f| f.1.clone())
    }
}

/// Another program (the maker's own tool, the user) switched away from the app's plan copy: undo
/// everything of this run and leave their choice active. `Ok(true)` = it happened.
pub fn plan_switched_away(sys: &dyn System, store: &Store, run_id: &str) -> Res<bool> {
    let JournalState::Dirty(j) = load_journal(store) else { return Ok(false) };
    let Some(copy) = j.copy_plan().filter(|_| j.run_id == run_id) else { return Ok(false) };
    if sys.active_scheme()? == copy {
        return Ok(false);
    }
    log(store, Level::Warn, "plan_switched_away", "another program changed the power plan; undoing the app's changes, leaving its choice active");
    restore(sys, store, false)?; // keeps the plan the other program chose, removes the copy
    Ok(true)
}

/// Keeps Windows from idle-sleeping while it exists, visible in
/// `powercfg /requests`. Windows drops it if the process dies. Create and drop it on one thread.
/// `display` = keep the display on instead (Windows then never turns it off by its own timer); idle sleep
/// stays as it is.
#[cfg(windows)]
pub struct AwakeRequest(windows::Win32::Foundation::HANDLE, bool);

#[cfg(windows)]
impl AwakeRequest {
    pub fn new() -> Res<AwakeRequest> {
        AwakeRequest::with(false, "Nocturnal Agents: keeping agents running")
    }

    pub fn with(display: bool, why: &str) -> Res<AwakeRequest> {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Power::{PowerCreateRequest, PowerRequestDisplayRequired, PowerRequestSystemRequired, PowerSetRequest};
        use windows::Win32::System::Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0};
        let mut reason: Vec<u16> = why.encode_utf16().chain([0]).collect();
        let ctx = REASON_CONTEXT {
            Version: 0, // POWER_REQUEST_CONTEXT_VERSION
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 { SimpleReasonString: windows::core::PWSTR(reason.as_mut_ptr()) },
        };
        let h = unsafe { PowerCreateRequest(&ctx) }.map_err(|e| format!("PowerCreateRequest: {e}"))?;
        let kind = if display { PowerRequestDisplayRequired } else { PowerRequestSystemRequired };
        if let Err(e) = unsafe { PowerSetRequest(h, kind) } {
            let _ = unsafe { CloseHandle(h) };
            return Err(format!("PowerSetRequest: {e}"));
        }
        Ok(AwakeRequest(h, display))
    }
}

#[cfg(windows)]
impl Drop for AwakeRequest {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Power::{PowerClearRequest, PowerRequestDisplayRequired, PowerRequestSystemRequired};
        unsafe {
            let _ = PowerClearRequest(self.0, if self.1 { PowerRequestDisplayRequired } else { PowerRequestSystemRequired });
            let _ = CloseHandle(self.0);
        }
    }
}

/// Keeps the PC awake while it exists. Two are asked: systemd's (or elogind's) login service, for as long as a file is
/// open, and the desktop, which would otherwise put the PC to sleep by its own clock. Both forget it when the app dies.
#[cfg(target_os = "linux")]
pub struct AwakeRequest {
    _login: Option<crate::bus::OwnedFd>,
    /// What the desktop's services gave: the service, how to take it back, and the number to name.
    desktop: Vec<(crate::bus::Object, &'static str, u32)>,
}

#[cfg(target_os = "linux")]
impl AwakeRequest {
    pub fn new() -> Res<AwakeRequest> {
        AwakeRequest::with(false, "Nocturnal Agents: keeping agents running")
    }

    pub fn with(display: bool, why: &str) -> Res<AwakeRequest> {
        use crate::bus::{Bus, LOGIN, Object};
        const APP: &str = "Nocturnal Agents";
        let what = if display { "idle" } else { "idle:handle-lid-switch" };
        let login = LOGIN.call("Inhibit", &(what, APP, why, "block"));
        let mut desktop = Vec::new();
        let object = |service, path, interface| Object { bus: Bus::Session, service, path, interface };
        // GNOME's session manager (Cinnamon has the same one) and MATE's: 4 = the PC stays on, 8 = the screen too.
        for o in [object("org.gnome.SessionManager", "/org/gnome/SessionManager", "org.gnome.SessionManager"), object("org.mate.SessionManager", "/org/mate/SessionManager", "org.mate.SessionManager")] {
            if o.exists() && let Ok(cookie) = o.call("Inhibit", &("nocturnal-agents", 0u32, why, if display { 8u32 } else { 4 })) {
                desktop.push((o, "Uninhibit", cookie));
            }
        }
        // Plasma 6 and XFCE are told through their settings (`desktop::settings`): this would keep XFCE's screen on too.
        let other = if display {
            Some(object("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver", "org.freedesktop.ScreenSaver"))
        } else {
            use crate::linux::desktop::{Desktop, now};
            (!matches!(now(), Desktop::Kde6 | Desktop::Xfce)).then(|| object("org.freedesktop.PowerManagement", "/org/freedesktop/PowerManagement/Inhibit", "org.freedesktop.PowerManagement.Inhibit"))
        };
        if let Some(o) = other.filter(Object::exists)
            && let Ok(cookie) = o.call("Inhibit", &(APP, why))
        {
            desktop.push((o, "UnInhibit", cookie));
        }
        match login {
            Err(e) if desktop.is_empty() => Err(format!("cannot keep awake: {e}")),
            login => Ok(AwakeRequest { _login: login.ok(), desktop }),
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for AwakeRequest {
    fn drop(&mut self) {
        for (o, method, cookie) in &self.desktop {
            let _ = o.call::<()>(method, &(cookie,));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::fake::{FakeSystem, HIGH_PERFORMANCE};
    use crate::store::temp_store;

    fn setup(tag: &str) -> (FakeSystem, Store, Controller) {
        let sys = FakeSystem::laptop();
        sys.app_running.set(true); // the controller runs inside the app
        (sys, temp_store(tag), Controller::new("run1".into(), PathBuf::from(if cfg!(windows) { r"C:\na" } else { "/opt/na" })))
    }
    fn mode(m: KeepAwake) -> Settings {
        Settings { keep_awake: m, ..Settings::default() }
    }
    fn lid(sys: &FakeSystem) -> u32 {
        use crate::changes::{LIDACTION, SUB_BUTTONS};
        let st = sys.state.borrow();
        st.plans.get(&st.active).and_then(|p| p.values.get(&(SUB_BUTTONS, LIDACTION, true)).copied()).unwrap()
    }

    #[test]
    fn always_on_applies_off_restores_exactly() {
        let (sys, store, mut c) = setup("ka_on_off");
        let initial = sys.state.borrow().clone();
        let t = Instant::now();
        let st = c.tick(&sys, &store, &mode(KeepAwake::AlwaysOn), vec![], t);
        assert!(st.active && lid(&sys) == 0, "{st:?}");
        assert!(matches!(load_journal(&store), JournalState::Dirty(j) if j.run_id == "run1"), "journal carries the app's run id");
        assert!(c.tick(&sys, &store, &mode(KeepAwake::AlwaysOn), vec![], t).active, "steady: no churn");
        let st = c.tick(&sys, &store, &mode(KeepAwake::Off), vec![], t);
        assert!(!st.active);
        assert_eq!(*sys.state.borrow(), initial);
    }

    #[test]
    fn auto_follows_activity_with_grace() {
        let (sys, store, mut c) = setup("ka_auto");
        let initial = sys.state.borrow().clone();
        let s = Settings { keep_awake: KeepAwake::Auto, grace_s: 120, ..Settings::default() };
        let t0 = Instant::now();
        assert!(!c.tick(&sys, &store, &s, vec![], t0).active, "nothing going on: stay off");
        let st = c.tick(&sys, &store, &s, vec!["Claude Code session busy".into()], t0);
        assert!(st.active && st.reasons == vec!["Claude Code session busy".to_string()]);
        assert_eq!(c.grace_end(&s, t0), None, "busy: no early wake");
        let st = c.tick(&sys, &store, &s, vec![], t0 + Duration::from_secs(60));
        assert!(st.active && st.reasons[0].contains("grace"), "{st:?}");
        assert_eq!(c.grace_end(&s, t0 + Duration::from_secs(60)), Some(t0 + Duration::from_secs(120)), "the worker wakes when it ends");
        assert!(!c.tick(&sys, &store, &s, vec![], t0 + Duration::from_secs(121)).active);
        assert_eq!(*sys.state.borrow(), initial);
    }

    #[test]
    fn another_program_switching_the_plan_is_not_fought() {
        let (sys, store, mut c) = setup("ka_interrupt");
        let t = Instant::now();
        let on = mode(KeepAwake::AlwaysOn);
        c.tick(&sys, &store, &on, vec![], t);
        let copy = sys.state.borrow().active;
        sys.state.borrow_mut().active = crate::changes::BALANCED; // e.g. the maker's own tool
        assert!(plan_switched_away(&sys, &store, "run1").unwrap());
        c.interrupt(INTERRUPTED_PLAN);
        let st = c.tick(&sys, &store, &on, vec![], t);
        assert!(!st.active && st.interrupted.as_deref() == Some(INTERRUPTED_PLAN), "{st:?}");
        assert_eq!(sys.state.borrow().active, crate::changes::BALANCED, "their choice stays active");
        assert!(!sys.state.borrow().plans.contains_key(&copy), "the copy is gone");
        assert!(!c.tick(&sys, &store, &on, vec![], t).active, "no automatic re-apply");
        c.reapply();
        assert!(c.tick(&sys, &store, &on, vec![], t).active, "Re-apply turns it back on");
    }

    #[test]
    fn restore_from_outside_is_noticed_and_not_reapplied() {
        let (sys, store, mut c) = setup("ka_external");
        let t = Instant::now();
        let on = mode(KeepAwake::AlwaysOn);
        c.tick(&sys, &store, &on, vec![], t);
        crate::changes::restore_force(&sys, &store, &crate::changes::KnownExes::default(), false).unwrap();
        let st = c.tick(&sys, &store, &on, vec![], t);
        assert!(!st.active && st.interrupted.as_deref() == Some(INTERRUPTED_RESTORED), "{st:?}");
        assert_eq!(sys.state.borrow().active, HIGH_PERFORMANCE);
        // Choosing a mode again is consent.
        c.tick(&sys, &store, &mode(KeepAwake::Off), vec![], t);
        assert!(c.tick(&sys, &store, &on, vec![], t).active);
    }

    #[test]
    fn failed_apply_leaves_nothing_and_waits_before_retrying() {
        let (sys, store, mut c) = setup("ka_fail");
        let initial = sys.state.borrow().clone();
        let t = Instant::now();
        let on = mode(KeepAwake::AlwaysOn);
        sys.fail_at.set(Some(sys.mutations.get() + 2)); // fails part-way through apply
        let st = c.tick(&sys, &store, &on, vec![], t);
        assert!(!st.active && st.error.is_some());
        assert_eq!(*sys.state.borrow(), initial, "rolled back");
        let before = sys.mutations.get();
        c.tick(&sys, &store, &on, vec![], t + Duration::from_secs(10));
        assert_eq!(sys.mutations.get(), before, "no retry storm");
        assert!(c.tick(&sys, &store, &on, vec![], t + RETRY_AFTER).active);
    }

    #[test]
    fn keep_awake_off_leaves_a_dimmed_screen_alone() {
        use crate::changes::{SUB_VIDEO, VIDEONORMALLEVEL, dim_request};
        let (sys, store, mut c) = setup("ka_dim");
        let initial = sys.state.borrow().clone();
        let t = Instant::now();
        apply(&sys, &store, &dim_request(std::path::Path::new(if cfg!(windows) { r"C:\na" } else { "/opt/na" }), "run1".into())).unwrap();
        assert!(c.tick(&sys, &store, &mode(KeepAwake::AlwaysOn), vec![], t).active, "joins the dim copy");
        assert_eq!(lid(&sys), 0);
        assert!(!c.tick(&sys, &store, &mode(KeepAwake::Off), vec![], t).active);
        let brightness = { let st = sys.state.borrow(); st.plans[&st.active].values[&(SUB_VIDEO, VIDEONORMALLEVEL, true)] };
        assert_eq!((lid(&sys), brightness), (1, 0), "lid back to sleep, screen still dimmed");
        crate::changes::revert_group(&sys, &store, crate::changes::GROUP_DIM).unwrap();
        assert_eq!(*sys.state.borrow(), initial);
    }

    #[test]
    fn crash_while_on_is_restored_by_the_watchdog() {
        let (sys, store, mut c) = setup("ka_crash");
        let initial = sys.state.borrow().clone();
        use crate::store::{RunMarker, RunState, write_run_marker};
        write_run_marker(&store, &RunMarker { run_id: "run1".into(), pid: 1, created: 1, state: RunState::Active, watchdog_pid: None, watchdog_created: None }).unwrap();
        c.tick(&sys, &store, &mode(KeepAwake::AlwaysOn), vec![], Instant::now());
        // The app dies here; its mutex is gone.
        sys.app_running.set(false);
        let r = crate::watchdog::after_parent_exit(&sys, &store, "run1", &crate::changes::KnownExes::default()).unwrap();
        assert!(r.is_some());
        assert_eq!(*sys.state.borrow(), initial);
    }
}
