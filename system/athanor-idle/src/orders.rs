//! What logind says of orders to lock (SD4): the display session's `Lock`, `Unlock` and
//! `LockedHint`, and the begin and the end of a sleep, as events of the sequence.
//!
//! They come on one stream, so a change of the hint and the end of a sleep keep the order in
//! which logind sent them. It is read on a connection that is asked nothing else; the hint
//! itself is asked on the query connection (`bus::System::hint`), after the subscription.

use athanor_unit::logind::{self, SESSION};
use futures_util::StreamExt;
use zbus::fdo::{DBusProxy, NameOwnerChangedStream};
use zbus::message::Type;
use zbus::names::OwnedUniqueName;
use zbus::{Connection, MatchRule, Message, MessageStream, OwnedObjectPath};

use crate::bus::System;
use crate::Event;

const LOGIN1: &str = "org.freedesktop.login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// What [`Orders::next`] heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heard {
    /// A signal of logind's.
    Said(Event),
    /// logind is on the bus again: the caller reads the hint and tells the sequence
    /// (`Event::Logind`).
    NewLogind,
}

/// logind's signals on the display session, and logind's own coming and going.
pub struct Orders {
    session: OwnedObjectPath,
    /// logind's name on the bus. A signal of any other sender is not logind's: the bus holds a
    /// broadcast to the rule's sender, and hands over one addressed to this connection whoever
    /// sent it.
    logind: Option<OwnedUniqueName>,
    signals: MessageStream,
    owners: NameOwnerChangedStream,
}

impl Orders {
    /// Subscribes on `watch`, a connection that is asked nothing. The caller reads the hint
    /// afterwards, so no change falls between the two.
    pub async fn follow(watch: &Connection, system: &System) -> zbus::Result<Orders> {
        let (_, session) = system.display().await?;
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(LOGIN1)
            .path_namespace("/org/freedesktop/login1")
            .build()?;
        let signals = MessageStream::for_match_rule(rule, watch, None).await?;
        let owners = DBusProxy::new(watch)
            .await?
            .receive_name_owner_changed_with_args(&[(0, LOGIN1)])
            .await?;
        let logind = system.owner(LOGIN1).await?;
        Ok(Orders {
            session,
            logind,
            signals,
            owners,
        })
    }

    /// The next thing logind says. Nothing is lost when the future is dropped before it ends.
    /// The end of a stream is an error: orders would no longer be followed.
    pub async fn next(&mut self) -> zbus::Result<Heard> {
        let ended = || zbus::Error::Failure("logind's signals ended".into());
        loop {
            tokio::select! {
                // The owner first: a new logind's signals come after the change of owner.
                biased;
                changed = self.owners.next() => {
                    let changed = changed.ok_or_else(ended)?;
                    self.logind = changed
                        .args()?
                        .new_owner()
                        .as_ref()
                        .map(|name| name.to_owned().into());
                    if self.logind.is_some() {
                        return Ok(Heard::NewLogind);
                    }
                }
                message = self.signals.next() => {
                    let message = message.ok_or_else(ended)??;
                    let sender = message.header().sender().map(|name| name.to_string());
                    if sender.as_deref() != self.logind.as_ref().map(|name| name.as_str()) {
                        continue;
                    }
                    if let Some(event) = event(&message, &self.session) {
                        return Ok(Heard::Said(event));
                    }
                }
            }
        }
    }
}

/// The event `message`, a signal of logind's, is for the sequence; `session` is the display
/// session. `None` for any other signal.
fn event(message: &Message, session: &OwnedObjectPath) -> Option<Event> {
    let header = message.header();
    let (interface, member) = (header.interface()?.as_str(), header.member()?.as_str());
    if (interface, member) == (MANAGER, "PrepareForSleep") {
        return match message.body().deserialize() {
            Ok(begins) => Some(Event::Sleep(begins)),
            Err(error) => {
                tracing::warn!(%error, "unreadable PrepareForSleep from logind");
                None
            }
        };
    }
    if header.path()?.as_str() != session.as_str() {
        return None;
    }
    match (interface, member) {
        (SESSION, "Lock") => Some(Event::LockSignal),
        (SESSION, "Unlock") => Some(Event::UnlockSignal),
        (PROPERTIES, "PropertiesChanged") => logind::locked_change(message).map(Event::LockedHint),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const DISPLAY: &str = "/org/freedesktop/login1/session/c1";

    fn read<B>(path: &str, interface: &str, member: &str, body: &B) -> Option<Event>
    where
        B: serde::Serialize + zbus::Type,
    {
        let message = Message::signal(path, interface, member)
            .build(body)
            .expect("message");
        event(&message, &DISPLAY.try_into().expect("path"))
    }

    /// The daemon's test with a bus is `tests/orders.rs`; here, that another session's signals
    /// and logind's other ones are none of the sequence's.
    #[test]
    fn only_the_display_session_and_the_sleep_are_events() {
        let other = "/org/freedesktop/login1/session/c2";
        let manager = "/org/freedesktop/login1";
        assert_eq!(read(DISPLAY, SESSION, "Lock", &()), Some(Event::LockSignal));
        assert_eq!(
            read(DISPLAY, SESSION, "Unlock", &()),
            Some(Event::UnlockSignal)
        );
        assert_eq!(read(other, SESSION, "Lock", &()), None);
        assert_eq!(read(other, SESSION, "Unlock", &()), None);
        assert_eq!(read(DISPLAY, SESSION, "PauseDevice", &()), None);
        for begins in [true, false] {
            assert_eq!(
                read(manager, MANAGER, "PrepareForSleep", &begins),
                Some(Event::Sleep(begins))
            );
        }
        assert_eq!(read(manager, MANAGER, "PrepareForShutdown", &true), None);
        assert_eq!(read(manager, MANAGER, "PrepareForSleep", &"yes"), None);

        let hint = HashMap::from([("LockedHint", zbus::Variant::from(true))]);
        let body = (SESSION, hint, Vec::<&str>::new());
        let changed = "PropertiesChanged";
        assert_eq!(
            read(DISPLAY, PROPERTIES, changed, &body),
            Some(Event::LockedHint(true))
        );
        assert_eq!(read(other, PROPERTIES, changed, &body), None);
    }
}
