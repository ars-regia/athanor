//! `os.athanor.Library1` (doc_launcher.md, LA8): `Show`, which shows the library or hides it
//! when shown, and `Search(s query)`, which shows it with `query` in its field and never hides
//! it. The bus starts the unit when it is down.

pub const NAME: &str = "os.athanor.Library1";
pub const PATH: &str = "/os/athanor/Library1";

const XML: &str = r#"<node><interface name="os.athanor.Library1"><method name="Show"/><method name="Search"><arg name="query" type="s" direction="in"/></method></interface></node>"#;

/// What a caller asked for.
pub enum Call {
    Show,
    Search(String),
}

/// Owns the name and serves its methods. `on_ready` runs once the name is ours; losing the
/// name ends the process, since nothing could reach it.
pub fn own(on_call: impl Fn(Call) + 'static, on_ready: impl FnOnce() + 'static) -> gio::OwnerId {
    let on_call = std::rc::Rc::new(on_call);
    let on_ready = std::cell::Cell::new(Some(on_ready));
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
            let on_call = on_call.clone();
            let registered = connection
                .register_object(PATH, &interface)
                .method_call(move |_, _, _, _, method, parameters, invocation| {
                    let call = match method {
                        "Show" => Some(Call::Show),
                        "Search" => parameters
                            .get::<(String,)>()
                            .map(|(query,)| Call::Search(query)),
                        _ => None,
                    };
                    match call {
                        Some(call) => {
                            on_call(call);
                            invocation.return_value(None);
                        }
                        None => invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.UnknownMethod",
                            &format!("no method {method} with these arguments"),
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
            tracing::error!("lost or could not own {NAME}; nothing can show the library");
            std::process::exit(1);
        },
    )
}
