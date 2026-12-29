//! Reads from the system bus whether the connection is metered and whether
//! power-saver mode is on. A service that is absent, does not answer in time or
//! answers with a wrong type says neither, which is not an error. None is ever
//! started: only the owner a name has already is called. Logs nothing.

use std::collections::HashMap;
use std::future::Future;
use std::pin::{pin, Pin};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

// `MessageStream` can only be read through this trait.
use zbus::export::futures_core::Stream;
use zbus::zvariant::{OwnedVariant, Variant};
use zbus::{Connection, MatchRule, Message, MessageStream};

use crate::pause::Conditions;
use crate::schedule::{Alarm, Woken};

/// For all calls of one read.
const READ_LIMIT: Duration = Duration::from_secs(2);

const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// One property of a service. Its interface has the name of the service.
struct Property {
    service: &'static str,
    path: &'static str,
    name: &'static str,
    /// Whether a value is a reason to pause. `None` if its type is wrong.
    pauses: fn(&Variant<'_>) -> Option<bool>,
}

const METERED: Property = Property {
    service: "org.freedesktop.NetworkManager",
    path: "/org/freedesktop/NetworkManager",
    name: "Metered",
    // `NM_METERED_YES` and `NM_METERED_GUESS_YES`.
    pauses: |value| Some(matches!(u32::try_from(value).ok()?, 1 | 3)),
};

/// The two names of the power profiles service, the newer first.
const POWER_PROFILES: [Property; 2] = [
    Property {
        service: "org.freedesktop.UPower.PowerProfiles",
        path: "/org/freedesktop/UPower/PowerProfiles",
        name: "ActiveProfile",
        pauses: is_power_saver,
    },
    Property {
        service: "net.hadess.PowerProfiles",
        path: "/net/hadess/PowerProfiles",
        name: "ActiveProfile",
        pauses: is_power_saver,
    },
];

fn is_power_saver(profile: &Variant<'_>) -> Option<bool> {
    Some(<&str>::try_from(profile).ok()? == "power-saver")
}

/// A property that is followed. What it needs to go on wakes the alarm.
struct Followed {
    property: Property,
    system: Connection,
    owners: MessageStream,
    changes: MessageStream,
    /// The unique name of the service, if it is on the bus.
    owner: Option<String>,
    /// It must be read, as no signal told the value.
    unread: bool,
    pauses: Option<bool>,
}

impl Followed {
    /// Subscribes, so that no change is missed after the first read.
    async fn new(system: &Connection, property: Property) -> zbus::Result<Self> {
        let signal = || MatchRule::builder().msg_type(zbus::message::Type::Signal);
        let owners = signal()
            .sender(BUS)
            .interface(BUS)
            .member("NameOwnerChanged")
            .add_arg(property.service)
            .build()?;
        let changes = signal()
            .sender(property.service)
            .path(property.path)
            .interface(PROPERTIES)
            .member("PropertiesChanged")
            .add_arg(property.service)
            .build()?;
        Ok(Self {
            property,
            system: system.clone(),
            owners: MessageStream::for_match_rule(owners, system, None).await?,
            changes: MessageStream::for_match_rule(changes, system, None).await?,
            owner: None,
            unread: true,
            pauses: None,
        })
    }

    /// Handles one signal or does a read that is due. False if there is nothing
    /// to do. One at a time, so that a reason that ends and starts again does
    /// both for the caller.
    fn step(&mut self, alarm: &Arc<Alarm>) -> bool {
        if let Some(message) = next(&mut self.owners, alarm) {
            self.owner_changed(&message);
        } else if self.unread {
            self.read(alarm);
        } else if let Some(message) = next(&mut self.changes, alarm) {
            self.changed(&message);
        } else {
            return false;
        }
        true
    }

    fn owner_changed(&mut self, message: &Message) {
        // The rule cannot keep out a signal sent to this connection directly.
        if !is_from(message, BUS) {
            return;
        }
        let body = message.body();
        match body.deserialize::<(&str, &str, &str)>() {
            Ok((_, _, "")) => {
                self.owner = None;
                self.pauses = None;
                self.unread = false;
            }
            _ => self.unread = true,
        }
    }

    fn changed(&mut self, message: &Message) {
        if !(self.owner.as_deref()).is_some_and(|owner| is_from(message, owner)) {
            return;
        }
        type Body = (String, HashMap<String, OwnedVariant>, Vec<String>);
        let Ok((_, changed, invalidated)) = message.body().deserialize::<Body>() else {
            return;
        };
        let name = self.property.name;
        if let Some(value) = changed.get(name) {
            self.pauses = (self.property.pauses)(value);
        } else if self.pauses.is_none() || invalidated.iter().any(|gone| gone == name) {
            // A service that did not answer before may do so now.
            self.unread = true;
        }
    }

    fn read(&mut self, alarm: &Arc<Alarm>) {
        self.unread = false;
        self.pauses = None;
        let due = Instant::now() + READ_LIMIT;
        let Property { service, name, .. } = self.property;
        let (whose, which) = ((service,), (service, name));
        let owner = self
            .system
            .call_method(Some(BUS), BUS_PATH, Some(BUS), "GetNameOwner", &whose);
        let owner = within(alarm, due, owner);
        self.owner = owner.and_then(|reply| reply.body().deserialize().ok());
        let Some(owner) = self.owner.as_deref() else {
            return;
        };
        let value = self.system.call_method(
            Some(owner),
            self.property.path,
            Some(PROPERTIES),
            "Get",
            &which,
        );
        let value = within(alarm, due, value);
        let value = value.and_then(|reply| reply.body().deserialize::<OwnedVariant>().ok());
        self.pauses = value.and_then(|value| (self.property.pauses)(&value));
    }
}

fn is_from(message: &Message, sender: &str) -> bool {
    let header = message.header();
    header.sender().is_some_and(|name| name.as_str() == sender)
}

/// A message that is there already. Otherwise the next one wakes the alarm.
fn next(stream: &mut MessageStream, alarm: &Arc<Alarm>) -> Option<Message> {
    let waker = Waker::from(alarm.clone());
    let mut context = Context::from_waker(&waker);
    loop {
        match Pin::new(&mut *stream).poll_next(&mut context) {
            Poll::Ready(Some(Ok(message))) => return Some(message),
            Poll::Ready(Some(Err(_))) => {}
            Poll::Ready(None) | Poll::Pending => return None,
        }
    }
}

/// Blocks for the result of a call: `None` if it fails, is not there when it is
/// `due`, or the alarm is stopped. May take the wake of another poll, so what
/// else uses the alarm must be polled again before a wait.
fn within<T>(
    alarm: &Arc<Alarm>,
    due: Instant,
    call: impl Future<Output = zbus::Result<T>>,
) -> Option<T> {
    let waker = Waker::from(alarm.clone());
    let mut call = pin!(call);
    loop {
        if let Poll::Ready(result) = call.as_mut().poll(&mut Context::from_waker(&waker)) {
            return result.ok();
        }
        match alarm.wait(Some(due), None) {
            Woken::Stopped | Woken::Due => return None,
            Woken::Watched | Woken::Resumed | Woken::Changed | Woken::StatusChanged => {}
        }
    }
}

/// The conditions on one system bus.
pub(crate) struct Watch {
    metered: Followed,
    power_profiles: [Followed; 2],
}

impl Watch {
    pub(crate) async fn new(system: &Connection) -> zbus::Result<Self> {
        let [newer, older] = POWER_PROFILES;
        Ok(Self {
            metered: Followed::new(system, METERED).await?,
            power_profiles: [
                Followed::new(system, newer).await?,
                Followed::new(system, older).await?,
            ],
        })
    }

    /// The first read. Blocks for at most [`READ_LIMIT`] for each property.
    pub(crate) fn read(&mut self, alarm: &Arc<Alarm>) {
        for followed in self.all() {
            followed.read(alarm);
        }
    }

    /// Takes in at most one change of each property. False if there was none:
    /// then the next one wakes the alarm.
    pub(crate) fn step(&mut self, alarm: &Arc<Alarm>) -> bool {
        let mut stepped = false;
        for followed in self.all() {
            stepped |= followed.step(alarm);
        }
        stepped
    }

    pub(crate) fn conditions(&self) -> Conditions {
        let [newer, older] = &self.power_profiles;
        Conditions {
            metered: self.metered.pauses.unwrap_or(false),
            power_saver: newer.pauses.or(older.pauses).unwrap_or(false),
        }
    }

    fn all(&mut self) -> impl Iterator<Item = &mut Followed> {
        std::iter::once(&mut self.metered).chain(&mut self.power_profiles)
    }
}
