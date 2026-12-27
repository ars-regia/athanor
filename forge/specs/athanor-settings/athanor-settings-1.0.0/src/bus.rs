//! `os.athanor.Settings1` (doc_settings.md SE4): `Show(s target, a{sv} platform_data)`, served
//! by the unit, and the forwarder's call to it from a binary started anywhere else.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use athanor_settings::window::Show;
use athanor_settings_core::window_state::MAX_TARGET;
use gio::glib;
use gio::prelude::*;

pub const NAME: &str = "os.athanor.Settings1";
pub const PATH: &str = "/os/athanor/Settings1";
/// The key of `platform_data` that carries the caller's xdg-activation token (SE-Q9).
pub const ACTIVATION_TOKEN: &str = "activation-token";
/// The longest token kept, in bytes: the longest Sal's `Shell::activate_window` asks with.
const MAX_TOKEN: usize = athanor_sal::driver::MAX_TOKEN_LEN;

/// More `Show` calls than a person makes before the window draws once: a caller that sends
/// more is told so, rather than growing the queue.
const MAX_QUEUED: usize = 16;

const XML: &str = r#"<node><interface name="os.athanor.Settings1">
<method name="Show"><arg type="s" name="target" direction="in"/><arg type="a{sv}" name="platform_data" direction="in"/></method>
</interface></node>"#;

/// Owns the name and serves `Show`, whose target and activation token join `shows` for the
/// window's next turn; an unknown target is the window's to log (SE4), so `Show` itself always
/// succeeds. `on_ready` runs once the name is ours. Losing the name ends the process, since no
/// caller could reach it.
pub fn own(shows: Rc<RefCell<VecDeque<Show>>>, on_ready: impl FnOnce() + 'static) -> gio::OwnerId {
    let on_ready = Cell::new(Some(on_ready));
    gio::bus_own_name(
        gio::BusType::Session,
        NAME,
        gio::BusNameOwnerFlags::NONE,
        move |connection, _| {
            let interface = gio::DBusNodeInfo::for_xml(XML)
                .ok()
                .and_then(|node| node.lookup_interface(NAME));
            let Some(interface) = interface else {
                tracing::error!("the interface of {NAME} does not parse");
                std::process::exit(1);
            };
            let shows = shows.clone();
            let registered = connection
                .register_object(PATH, &interface)
                .method_call(move |_, _, _, _, method, parameters, invocation| {
                    if method != "Show" {
                        invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.UnknownMethod",
                            &format!("no method {method}"),
                        );
                        return;
                    }
                    // GDBus checked the signature against the interface before this call.
                    match parameters.child_value(0).str() {
                        Some(target) => match enqueue(
                            &shows,
                            target,
                            activation_token(&parameters.child_value(1)),
                        ) {
                            Ok(()) => invocation.return_value(None),
                            Err((name, message)) => invocation.return_dbus_error(name, message),
                        },
                        None => invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.InvalidArgs",
                            "Show takes a string and a dictionary",
                        ),
                    }
                })
                .build();
            if let Err(err) = registered {
                tracing::error!(error = %err, "cannot export {PATH}");
                std::process::exit(1);
            }
        },
        move |_, _| {
            if let Some(ready) = on_ready.take() {
                ready();
            }
        },
        |_, _| {
            tracing::error!("lost or could not own {NAME}; no Show would reach Settings");
            std::process::exit(1);
        },
    )
}

/// The caller's activation token in `platform_data`: `None` when it holds none, or one that is
/// not a string, is empty, or is longer than [`MAX_TOKEN`]; such a `Show` only navigates.
fn activation_token(platform_data: &glib::Variant) -> Option<String> {
    if !platform_data.is_type(glib::VariantTy::VARDICT) {
        return None;
    }
    let dict = glib::VariantDict::new(Some(platform_data));
    let token = dict.lookup_value(ACTIVATION_TOKEN, Some(glib::VariantTy::STRING))?;
    let token = token.str()?;
    (!token.is_empty() && token.len() <= MAX_TOKEN).then(|| token.to_owned())
}

/// Queues `target` and the caller's `token` for the window's next turn, or the D-Bus error that
/// refuses it.
fn enqueue(
    shows: &RefCell<VecDeque<Show>>,
    target: &str,
    token: Option<String>,
) -> Result<(), (&'static str, &'static str)> {
    if target.len() > MAX_TARGET {
        return Err((
            "org.freedesktop.DBus.Error.InvalidArgs",
            "no target of Settings is that long",
        ));
    }
    let mut shows = shows.borrow_mut();
    if shows.len() >= MAX_QUEUED {
        return Err((
            "org.freedesktop.DBus.Error.LimitsExceeded",
            "too many Show calls wait for the window",
        ));
    }
    shows.push_back(Show {
        target: target.to_owned(),
        token,
    });
    Ok(())
}

/// The forwarder of SE4: `Show(target)` on the session bus, which starts the unit when it is
/// down, with the activation token the launcher gave this process, if any.
pub fn forward(target: &str, token: Option<&str>) -> Result<(), glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    let platform = glib::VariantDict::new(None);
    if let Some(token) = token {
        platform.insert(ACTIVATION_TOKEN, token);
    }
    let parameters = glib::Variant::tuple_from_iter([target.to_variant(), platform.end()]);
    bus.call_sync(
        Some(NAME),
        PATH,
        NAME,
        "Show",
        Some(&parameters),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    )
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_queue_refuses_a_long_target_and_a_flood() {
        let shows = RefCell::default();
        assert!(enqueue(&shows, &"a".repeat(MAX_TARGET + 1), None).is_err());
        for _ in 0..MAX_QUEUED {
            assert_eq!(enqueue(&shows, "about", None), Ok(()));
        }
        assert!(enqueue(&shows, "about", None).is_err());
        assert_eq!(shows.borrow().len(), MAX_QUEUED);
    }

    /// The token of `platform_data` is the caller's string under `activation-token`; an
    /// absent, empty, oversized or mistyped one is none, and the Show only navigates (SE-Q9).
    #[test]
    fn the_token_is_read_from_platform_data_and_an_invalid_one_is_none() {
        let platform = |value: Option<glib::Variant>| {
            let dict = glib::VariantDict::new(None);
            if let Some(value) = value {
                dict.insert_value(ACTIVATION_TOKEN, &value);
            }
            dict.end()
        };
        let token = |value: Option<glib::Variant>| activation_token(&platform(value));
        assert_eq!(token(Some("abc".to_variant())), Some("abc".to_owned()));
        assert_eq!(token(None), None);
        assert_eq!(token(Some("".to_variant())), None);
        assert_eq!(token(Some(7u32.to_variant())), None);
        assert_eq!(token(Some("a".repeat(MAX_TOKEN + 1).to_variant())), None);
        assert_eq!(
            token(Some("a".repeat(MAX_TOKEN).to_variant())),
            Some("a".repeat(MAX_TOKEN))
        );
        assert_eq!(activation_token(&"not a dictionary".to_variant()), None);
        let shows = RefCell::default();
        assert_eq!(enqueue(&shows, "about", Some("abc".to_owned())), Ok(()));
        assert_eq!(shows.borrow()[0].token.as_deref(), Some("abc"));
    }
}
