//! The message buses (D-Bus), asked directly. Starting `busctl` for every question would cost far more, and not every
//! Linux has it. These are local sockets of this PC: nothing here reaches a network.

use crate::util::Res;
use serde::Serialize;
use std::sync::Mutex;
use std::time::Duration;
use zbus::blocking::{Connection, connection::Builder};
use zbus::zvariant::{DynamicDeserialize, DynamicType, OwnedValue};

pub use zbus::zvariant::{OwnedFd, OwnedObjectPath, OwnedStructure, Value};

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq)]
pub enum Bus {
    System,
    Session,
}

/// One connection to each bus, kept open; made at the first question.
static OPEN: [Mutex<Option<Connection>>; 2] = [const { Mutex::new(None) }; 2];

/// An object on a bus and the interface it is asked through.
#[derive(Clone, Copy)]
pub struct Object {
    pub bus: Bus,
    pub service: &'static str,
    pub path: &'static str,
    pub interface: &'static str,
}

impl Object {
    fn connection(&self) -> zbus::Result<Connection> {
        let mut open = OPEN[self.bus as usize].lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(c) = &*open { return Ok(c.clone()); }
        let builder = if self.bus == Bus::System { Builder::system() } else { Builder::session() }?;
        Ok(open.insert(builder.method_timeout(TIMEOUT).build()?).clone())
    }

    /// `call` on another object of the same service, for those whose name is only known while running.
    pub fn call_at<R>(&self, path: &str, interface: &str, method: &str, args: &(impl Serialize + DynamicType)) -> Res<R>
    where
        R: for<'d> DynamicDeserialize<'d>,
    {
        let ask = || self.connection()?.call_method(Some(self.service), path, Some(interface), method, args)?.body().deserialize();
        match ask() {
            // The bus was restarted: once more, over a new connection. No answer in time is an answer.
            Err(zbus::Error::InputOutput(e)) if e.kind() != std::io::ErrorKind::TimedOut => {
                *OPEN[self.bus as usize].lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                ask()
            }
            r => r,
        }
        .map_err(|e| format!("{} {method}: {e}", self.service))
    }

    /// `args` is a tuple with one entry per argument, `&()` for none.
    pub fn call<R>(&self, method: &str, args: &(impl Serialize + DynamicType)) -> Res<R>
    where
        R: for<'d> DynamicDeserialize<'d>,
    {
        self.call_at(self.path, self.interface, method, args)
    }

    pub fn get_at<T: TryFrom<OwnedValue>>(&self, path: &str, interface: &str, property: &str) -> Res<T> {
        let v: OwnedValue = self.call_at(path, "org.freedesktop.DBus.Properties", "Get", &(interface, property))?;
        T::try_from(v).map_err(|_| format!("{} {property}: an unexpected kind of answer", self.service))
    }

    pub fn get<T: TryFrom<OwnedValue>>(&self, property: &str) -> Res<T> {
        self.get_at(self.path, self.interface, property)
    }

    pub fn set<'v>(&self, property: &str, value: impl Into<Value<'v>>) -> Res<()> {
        self.call_at(self.path, "org.freedesktop.DBus.Properties", "Set", &(self.interface, property, value.into()))
    }

    /// Its service runs now. Asking a service that does not could start it.
    pub fn exists(&self) -> bool {
        Object { service: "org.freedesktop.DBus", path: "/org/freedesktop/DBus", interface: "org.freedesktop.DBus", ..*self }.call("NameHasOwner", &(self.service,)).unwrap_or(false)
    }
}

pub const LOGIN: Object = Object { bus: Bus::System, service: "org.freedesktop.login1", path: "/org/freedesktop/login1", interface: "org.freedesktop.login1.Manager" };

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn asks_the_session_bus_itself() {
        let bus = Object { bus: Bus::Session, service: "org.freedesktop.DBus", path: "/org/freedesktop/DBus", interface: "org.freedesktop.DBus" };
        // A build machine may have no session: then every question fails, and none may hang.
        let Ok(names) = bus.call::<Vec<String>>("ListNames", &()) else { return };
        assert!(names.iter().any(|n| n == "org.freedesktop.DBus"));
        assert!(bus.call::<bool>("NameHasOwner", &("org.freedesktop.DBus",)).unwrap());
        bus.get::<Vec<String>>("Interfaces").unwrap(); // which ones differs between buses
        assert!(bus.get::<bool>("Features").is_err() && bus.call::<()>("NoSuchMethod", &()).is_err());
        let any: OwnedStructure = bus.call("ListNames", &()).unwrap();
        assert!(matches!(any.0.fields().first(), Some(Value::Array(a)) if a.len() >= names.len().min(2)));
    }
}
