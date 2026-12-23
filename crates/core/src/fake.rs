//! In-memory stand-in for Windows, used only by tests. It can "crash" (panic) on the Nth
//! mutating call, which is how the crash-mid-change tests interrupt `apply` at every step.
#![allow(clippy::unwrap_used, clippy::panic)]

use crate::sys::System;
use crate::util::{Guid, Res};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

#[cfg(windows)]
pub const GAME_EXE: &str = r"C:\Games\game.exe";
#[cfg(target_os = "linux")]
pub const GAME_EXE: &str = "/opt/Games/game";
pub const HIGH_PERFORMANCE: Guid = Guid::parse_const("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c");

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub name: String,
    pub values: BTreeMap<(Guid, Guid, bool), u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub plans: BTreeMap<Guid, Plan>,
    pub active: Guid,
    pub reg: BTreeMap<(String, String), String>,
    /// Live processes the governor may touch: (pid, start time) -> priority/efficiency mode.
    pub procs: BTreeMap<(u32, u64), crate::store::Qos>,
    /// The elevated-mode ETW session exists.
    pub net_trace: bool,
}

pub struct FakeSystem {
    pub state: RefCell<State>,
    pub app_running: Cell<bool>,
    /// Crash on this mutation (0-based); see `mutating`.
    pub crash_at: Cell<Option<usize>>,
    pub crash_after: Cell<bool>,
    /// Return an error (no crash) on this mutation.
    pub fail_at: Cell<Option<usize>>,
    pub mutations: Cell<usize>,
    pub alive_pids: RefCell<Vec<u32>>,
    next_guid: Cell<u128>,
}

impl FakeSystem {
    /// Looks like a laptop with three plans: High performance active (lid = sleep), Balanced and Power saver.
    pub fn laptop() -> FakeSystem {
        use crate::changes::*;
        let mut high = Plan { name: "High performance".into(), values: BTreeMap::new() };
        for ac in [true, false] {
            high.values.insert((SUB_BUTTONS, LIDACTION, ac), 1);
            high.values.insert((SUB_SLEEP, STANDBYIDLE, ac), if ac { 300 } else { 180 });
            high.values.insert((SUB_PROCESSOR, PROCTHROTTLEMAX, ac), 100);
            high.values.insert((SUB_PROCESSOR, PROCTHROTTLEMAX1, ac), 100);
            high.values.insert((SUB_PROCESSOR, PERFBOOSTMODE, ac), 2);
            high.values.insert((SUB_VIDEO, VIDEONORMALLEVEL, ac), 40); // real plans always hold a brightness
        }
        let balanced = Plan { name: "Balanced".into(), values: high.values.clone() };
        let mut plans = BTreeMap::new();
        plans.insert(HIGH_PERFORMANCE, high);
        plans.insert(BALANCED, balanced);
        let mut saver = Plan { name: "Power saver".into(), values: plans[&HIGH_PERFORMANCE].values.clone() };
        saver.values.insert((SUB_PROCESSOR, PROCTHROTTLEMAX, true), 70);
        plans.insert(POWER_SAVER, saver);
        let mut reg = BTreeMap::new();
        // An unrelated value of the user's that must survive everything.
        reg.insert((GPU_KEY.to_string(), GAME_EXE.to_string()), "GpuPreference=2;".to_string());
        FakeSystem {
            state: RefCell::new(State { plans, active: HIGH_PERFORMANCE, reg, procs: BTreeMap::new(), net_trace: false }),
            app_running: Cell::new(false),
            crash_at: Cell::new(None),
            crash_after: Cell::new(false),
            fail_at: Cell::new(None),
            mutations: Cell::new(0),
            alive_pids: RefCell::new(Vec::new()),
            next_guid: Cell::new(0xaaaa_0000_0000_0000_0000_0000_0000_0001),
        }
    }

    /// Run one mutation. With `crash_at == n` it panics before the change, or right after it
    /// when `crash_after` is set (the change happened, but the caller never learned of it).
    fn mutating<T>(&self, f: impl FnOnce(&mut State) -> Res<T>) -> Res<T> {
        let n = self.mutations.get();
        self.mutations.set(n + 1);
        if self.fail_at.get() == Some(n) {
            return Err(format!("simulated failure at mutation {n}"));
        }
        let hit = self.crash_at.get() == Some(n);
        if hit && !self.crash_after.get() {
            panic!("simulated crash before mutation {n}");
        }
        let out = f(&mut self.state.borrow_mut());
        if hit {
            panic!("simulated crash after mutation {n}");
        }
        out
    }
}

impl System for FakeSystem {
    fn active_scheme(&self) -> Res<Guid> {
        Ok(self.state.borrow().active)
    }
    fn schemes(&self) -> Res<Vec<(Guid, String)>> {
        Ok(self.state.borrow().plans.iter().map(|(g, p)| (*g, p.name.clone())).collect())
    }
    fn duplicate_scheme(&self, source: Guid) -> Res<Guid> {
        let g = Guid(self.next_guid.get());
        self.next_guid.set(self.next_guid.get() + 1);
        self.mutating(|s| {
            let p = s.plans.get(&source).cloned().ok_or("no such plan")?;
            s.plans.insert(g, p);
            Ok(g)
        })
    }
    fn set_scheme_name(&self, scheme: Guid, name: &str) -> Res<()> {
        self.mutating(|s| {
            s.plans.get_mut(&scheme).ok_or("no such plan")?.name = name.into();
            Ok(())
        })
    }
    fn read_setting(&self, scheme: Guid, sub: Guid, setting: Guid, ac: bool) -> Res<u32> {
        let s = self.state.borrow();
        let p = s.plans.get(&scheme).ok_or("no such plan")?;
        Ok(*p.values.get(&(sub, setting, ac)).unwrap_or(&0))
    }
    fn write_setting(&self, scheme: Guid, sub: Guid, setting: Guid, ac: bool, value: u32) -> Res<()> {
        self.mutating(|s| {
            s.plans.get_mut(&scheme).ok_or("no such plan")?.values.insert((sub, setting, ac), value);
            Ok(())
        })
    }
    fn set_active_scheme(&self, scheme: Guid) -> Res<()> {
        self.mutating(|s| {
            if !s.plans.contains_key(&scheme) {
                return Err("no such plan".into());
            }
            s.active = scheme;
            Ok(())
        })
    }
    fn delete_scheme(&self, scheme: Guid) -> Res<()> {
        self.mutating(|s| {
            if s.active == scheme {
                return Err("cannot delete the active plan".into()); // same rule as Windows
            }
            s.plans.remove(&scheme);
            Ok(())
        })
    }
    fn reg_get(&self, key: &str, name: &str) -> Res<Option<String>> {
        Ok(self.state.borrow().reg.get(&(key.into(), name.into())).cloned())
    }
    fn reg_set(&self, key: &str, name: &str, value: &str) -> Res<()> {
        self.mutating(|s| {
            s.reg.insert((key.into(), name.into()), value.into());
            Ok(())
        })
    }
    fn reg_delete(&self, key: &str, name: &str) -> Res<()> {
        self.mutating(|s| {
            s.reg.remove(&(key.to_string(), name.to_string()));
            Ok(())
        })
    }
    fn process_alive(&self, pid: u32, _created: Option<u64>) -> bool {
        self.alive_pids.borrow().contains(&pid)
    }
    fn app_running(&self) -> bool {
        self.app_running.get()
    }
    fn net_trace_exists(&self) -> bool {
        self.state.borrow().net_trace
    }
    fn stop_net_trace(&self) -> Res<bool> {
        self.mutating(|s| Ok(std::mem::replace(&mut s.net_trace, false)))
    }
    fn process_qos(&self, pid: u32, created: u64) -> Res<Option<crate::store::Qos>> {
        Ok(self.state.borrow().procs.get(&(pid, created)).copied())
    }
    fn set_process_qos(&self, pid: u32, created: u64, q: crate::store::Qos) -> Res<()> {
        self.mutating(|s| match s.procs.get_mut(&(pid, created)) {
            Some(cur) => {
                *cur = q;
                Ok(())
            }
            None => Err(format!("process {pid} is gone")),
        })
    }
}
