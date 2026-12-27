//! Calls and reads of the system services the Language and Date pages ask (doc_settings.md
//! SE19): AccountsService, systemd-localed and systemd-timedated, on the system bus, or on a
//! peer-to-peer connection a test lends. Every answer comes back to the page's turn through a
//! callback; a refusal is the service's reason alone, without GDBus's name in front of it.

use std::os::unix::fs::MetadataExt;

use glib::variant::ToVariant;

/// How long a call waits, polkit's password prompt included: as long as a person needs to
/// answer, as the Keyboard page's call to localed does.
const INTERACTIVE_TIMEOUT_MS: i32 = 300_000;
/// How long a read waits.
const READ_TIMEOUT_MS: i32 = 25_000;

pub(crate) const ACCOUNTS: &str = "org.freedesktop.Accounts";
pub(crate) const ACCOUNTS_PATH: &str = "/org/freedesktop/Accounts";
pub(crate) const LOCALED: &str = "org.freedesktop.locale1";
pub(crate) const LOCALED_PATH: &str = "/org/freedesktop/locale1";
pub(crate) const TIMEDATED: &str = "org.freedesktop.timedate1";
pub(crate) const TIMEDATED_PATH: &str = "/org/freedesktop/timedate1";

/// The user's numeric id, which names the user's object in AccountsService.
pub(crate) fn own_uid() -> Option<u32> {
    std::fs::metadata("/proc/self").ok().map(|meta| meta.uid())
}

/// The system bus, or `lent` where a test lends one.
pub(crate) fn system(
    lent: &Option<gio::DBusConnection>,
    then: impl FnOnce(Result<gio::DBusConnection, String>) + 'static,
) {
    match lent {
        Some(bus) => then(Ok(bus.clone())),
        None => gio::bus_get(gio::BusType::System, gio::Cancellable::NONE, move |bus| {
            then(bus.map_err(|error| error.message().to_owned()))
        }),
    }
}

/// The session bus, or `lent` where a test lends one.
pub(crate) fn session(
    lent: &Option<gio::DBusConnection>,
    then: impl FnOnce(Result<gio::DBusConnection, String>) + 'static,
) {
    match lent {
        Some(bus) => then(Ok(bus.clone())),
        None => gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |bus| {
            then(bus.map_err(|error| error.message().to_owned()))
        }),
    }
}

/// The reason of a failed call: the service's own text, GDBus's "GDBus.Error:<name>: " removed.
fn reason(mut error: glib::Error) -> String {
    gio::DBusError::strip_remote_error(&mut error);
    error.message().to_owned()
}

/// Calls `method` and hands `done` the reply's parameters. A peer-to-peer connection has no names
/// to call, so `destination` goes only where the connection has a unique name. `interactive`
/// lets polkit ask the person for a password.
#[allow(clippy::too_many_arguments)]
pub(crate) fn call(
    bus: &gio::DBusConnection,
    destination: &str,
    path: &str,
    interface: &str,
    method: &str,
    parameters: Option<glib::Variant>,
    interactive: bool,
    done: impl FnOnce(Result<glib::Variant, String>) + 'static,
) {
    let name = bus.unique_name().map(|_| destination.to_owned());
    bus.call(
        name.as_deref(),
        path,
        interface,
        method,
        parameters.as_ref(),
        None,
        if interactive {
            gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION
        } else {
            gio::DBusCallFlags::NONE
        },
        if interactive {
            INTERACTIVE_TIMEOUT_MS
        } else {
            READ_TIMEOUT_MS
        },
        gio::Cancellable::NONE,
        move |reply| done(reply.map_err(reason)),
    );
}

/// Reads the property `name` of `interface` and hands `done` its value.
pub(crate) fn property(
    bus: &gio::DBusConnection,
    destination: &str,
    path: &str,
    interface: &str,
    name: &str,
    done: impl FnOnce(Result<glib::Variant, String>) + 'static,
) {
    call(
        bus,
        destination,
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        Some((interface, name).to_variant()),
        false,
        move |reply| {
            done(reply.and_then(|reply| {
                reply
                    .child_value(0)
                    .as_variant()
                    .ok_or_else(|| "the property is not a variant".to_owned())
            }))
        },
    );
}

/// A fake AccountsService, localed, timedated and `os.athanor.Osd1` on a peer-to-peer connection,
/// for the pages' tests: what each was called with, and what each holds.
#[cfg(test)]
pub(crate) mod fake {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::{Mutex, MutexGuard};

    use athanor_bus_api::osd1;

    use super::*;

    /// Every interface but `os.athanor.Osd1`'s, whose name `node` takes from athanor-bus-api.
    const XML: &str = r#"<node>
<interface name="org.freedesktop.Accounts"><method name="FindUserById">
<arg type="x" direction="in"/><arg type="o" direction="out"/></method></interface>
<interface name="org.freedesktop.Accounts.User"><method name="SetLanguages">
<arg type="as" direction="in"/></method><property name="Languages" type="as" access="read"/></interface>
<interface name="org.freedesktop.locale1"><method name="SetLocale">
<arg type="as" direction="in"/><arg type="b" direction="in"/></method>
<property name="Locale" type="as" access="read"/></interface>
<interface name="org.freedesktop.timedate1">
<method name="SetNTP"><arg type="b" direction="in"/><arg type="b" direction="in"/></method>
<method name="SetTimezone"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
<method name="SetTime"><arg type="x" direction="in"/><arg type="b" direction="in"/><arg type="b" direction="in"/></method>
<method name="ListTimezones"><arg type="as" direction="out"/></method>
<property name="NTP" type="b" access="read"/><property name="Timezone" type="s" access="read"/>
</interface>
"#;

    /// One call as the fake saw it: the method, its arguments as text, and whether the caller
    /// allowed an interactive authorisation.
    pub type Call = (String, String, bool);

    /// GLib's default main context belongs to one test at a time: a test holds this from its
    /// fake's start to its end, as the Keyboard page's tests serialise on one directory.
    static SERIAL: Mutex<()> = Mutex::new(());

    pub struct Fake {
        pub calls: Rc<RefCell<Vec<Call>>>,
        /// When set, every call is answered `AccessDenied`.
        pub deny: Rc<Cell<bool>>,
        /// When set, localed's `Locale` is a number, not a list of strings.
        pub bad_locale: Rc<Cell<bool>>,
        pub languages: Rc<RefCell<Vec<String>>>,
        /// localed's `Locale`: every `NAME=value` entry, which `SetLocale` replaces whole.
        pub locale: Rc<RefCell<Vec<String>>>,
        pub ntp: Rc<Cell<bool>>,
        pub timezone: Rc<RefCell<String>>,
        _server: gio::DBusServer,
        _served: Rc<RefCell<Vec<gio::DBusConnection>>>,
        pub client: gio::DBusConnection,
        _serial: MutexGuard<'static, ()>,
    }

    /// A variant's text, for the call log.
    fn text(parameters: &glib::Variant) -> String {
        parameters.print(false).to_string()
    }

    pub fn start(name: &str) -> Fake {
        let serial = SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let socket = std::env::temp_dir().join(format!(
            "athanor-settings-{name}-{}.sock",
            std::process::id()
        ));
        let _stale = std::fs::remove_file(&socket);
        let server = gio::DBusServer::new_sync(
            &format!("unix:path={}", socket.display()),
            gio::DBusServerFlags::AUTHENTICATION_ALLOW_ANONYMOUS,
            &gio::dbus_generate_guid(),
            None,
            gio::Cancellable::NONE,
        )
        .expect("a private bus");
        let calls: Rc<RefCell<Vec<Call>>> = Rc::default();
        let deny: Rc<Cell<bool>> = Rc::default();
        let bad_locale: Rc<Cell<bool>> = Rc::default();
        let languages = Rc::new(RefCell::new(vec!["en_US.utf8".to_owned()]));
        let locale = Rc::new(RefCell::new(vec!["LANG=en_US.utf8".to_owned()]));
        let ntp = Rc::new(Cell::new(true));
        let timezone = Rc::new(RefCell::new("Europe/Rome".to_owned()));
        let served: Rc<RefCell<Vec<gio::DBusConnection>>> = Rc::default();
        let node = gio::DBusNodeInfo::for_xml(&format!(
            r#"{XML}<interface name="{}"><method name="AskLogOut"/></interface></node>"#,
            osd1::INTERFACE
        ))
        .expect("xml");
        let uid = own_uid().expect("a uid");
        let user = format!("{ACCOUNTS_PATH}/User{uid}");
        {
            let (calls, deny, served) = (calls.clone(), deny.clone(), served.clone());
            let bad_locale = bad_locale.clone();
            let (languages, locale, ntp, timezone) = (
                languages.clone(),
                locale.clone(),
                ntp.clone(),
                timezone.clone(),
            );
            server.connect_new_connection(move |_, connection| {
                let objects = [
                    (ACCOUNTS_PATH.to_owned(), "org.freedesktop.Accounts"),
                    (user.clone(), "org.freedesktop.Accounts.User"),
                    (LOCALED_PATH.to_owned(), LOCALED),
                    (TIMEDATED_PATH.to_owned(), TIMEDATED),
                    (osd1::PATH.to_owned(), osd1::INTERFACE),
                ];
                for (path, interface) in objects {
                    let info = node.lookup_interface(interface).expect("the interface");
                    let (calls, deny, languages, user) =
                        (calls.clone(), deny.clone(), languages.clone(), user.clone());
                    let bad_locale = bad_locale.clone();
                    let (languages_get, locale_get, ntp_get, timezone_get) = (
                        languages.clone(),
                        locale.clone(),
                        ntp.clone(),
                        timezone.clone(),
                    );
                    let (ntp_set, timezone_set, locale_set) =
                        (ntp.clone(), timezone.clone(), locale.clone());
                    connection
                        .register_object(&path, &info)
                        .method_call(move |_, _, _, _, method, parameters, invocation| {
                            let asks = invocation
                                .message()
                                .flags()
                                .contains(gio::DBusMessageFlags::ALLOW_INTERACTIVE_AUTHORIZATION);
                            calls
                                .borrow_mut()
                                .push((method.to_owned(), text(&parameters), asks));
                            if deny.get() {
                                invocation.return_dbus_error(
                                    "org.freedesktop.DBus.Error.AccessDenied",
                                    "Interactive authentication required.",
                                );
                                return;
                            }
                            let arg = |at| parameters.child_value(at);
                            match method {
                                "FindUserById" => invocation.return_value(Some(
                                    &(glib::variant::ObjectPath::try_from(user.clone())
                                        .expect("a path"),)
                                        .to_variant(),
                                )),
                                "SetLanguages" => {
                                    *languages.borrow_mut() =
                                        arg(0).get::<Vec<String>>().unwrap_or_default();
                                    invocation.return_value(None);
                                }
                                "SetLocale" => {
                                    *locale_set.borrow_mut() =
                                        arg(0).get::<Vec<String>>().unwrap_or_default();
                                    invocation.return_value(None);
                                }
                                "SetNTP" => {
                                    ntp_set.set(arg(0).get::<bool>().unwrap_or_default());
                                    invocation.return_value(None);
                                }
                                "SetTimezone" => {
                                    *timezone_set.borrow_mut() =
                                        arg(0).str().unwrap_or_default().to_owned();
                                    invocation.return_value(None);
                                }
                                "ListTimezones" => invocation.return_value(Some(
                                    &(vec!["Europe/Rome", "Europe/Berlin", "UTC"],).to_variant(),
                                )),
                                _ => invocation.return_value(None),
                            }
                        })
                        .property(move |_, _, _, _, name| match name {
                            "Languages" => languages_get.borrow().to_variant(),
                            "Locale" if bad_locale.get() => 42u32.to_variant(),
                            "Locale" => locale_get.borrow().to_variant(),
                            "NTP" => ntp_get.get().to_variant(),
                            "Timezone" => timezone_get.borrow().to_variant(),
                            _ => false.to_variant(),
                        })
                        .build()
                        .expect("registered");
                }
                served.borrow_mut().push(connection.clone());
                true
            });
        }
        server.start();
        let client = glib::MainContext::default()
            .block_on(gio::DBusConnection::for_address_future(
                &server.client_address(),
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT,
                None,
            ))
            .expect("a client");
        Fake {
            calls,
            deny,
            bad_locale,
            languages,
            locale,
            ntp,
            timezone,
            _server: server,
            _served: served,
            client,
            _serial: serial,
        }
    }

    impl Drop for Fake {
        /// Closes the connection and runs what it left pending here: the default context is
        /// shared by the tests, and a callback left over would run on the next test's thread.
        fn drop(&mut self) {
            self.client.close(gio::Cancellable::NONE, |_closed| {});
            let context = glib::MainContext::default();
            for _ in 0..20 {
                while context.iteration(false) {}
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }

    /// Runs GLib's main context until `done` holds, for at most five seconds.
    pub fn pump(done: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        for _ in 0..500 {
            while context.iteration(false) {}
            if done() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("nothing happened in five seconds");
    }
}
