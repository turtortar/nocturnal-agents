//! Nocturnal Agents core: no UI, no network. Shared by the app and nocturnal-agents-ctl.

pub mod activity;
pub mod agents;
pub mod changes;
pub mod checks;
pub mod elevated;
pub mod colab;
pub mod config;
pub mod governor;
pub mod keepawake;
pub mod log;
pub mod power_events;
pub mod procs;
pub mod remote;
pub mod resources;
pub mod run;
pub mod screen;
pub mod secrets;
pub mod store;
pub mod sys;
pub mod talks;
pub mod task;
pub mod tailnet;
pub mod tied;
pub mod transcripts;
pub mod sensors;
pub mod sound;
pub mod util;
pub mod watchdog;

#[cfg(test)]
mod crash_tests;
#[cfg(test)]
mod fake;

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "linux")]
pub use linux::{bus, desktop as linux_desktop, x11};
