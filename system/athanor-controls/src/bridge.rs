//! The pages' side of the models in athanor-services (doc_control_center.md, CC3): the models
//! on the runtime `main` started, and the loop that applies their state on the GLib main loop.
//! A reply is decoded on the runtime's thread; the interface only awaits the channel.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use athanor_bus_api::osd1;
use athanor_services::agents::{self, Request, Units};
use athanor_services::audio::ClientIdentity;
use athanor_services::{Bus, Buses};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};

use crate::Services;

/// How long `PairDevice` waits for athanor-sessiond to take the request.
const PAIR_TIMEOUT: Duration = Duration::from_secs(5);
/// How long `SetAirplane` waits for athanor-osd: past the last moment at which it answers.
const AIRPLANE_TIMEOUT: Duration =
    athanor_services::airplane::LATEST.saturating_add(Duration::from_secs(1));
/// The pairing prompts handed to the main context at most while it is behind.
const PROMPTS: usize = 4;

/// What `install` keeps until the first page asks for the models, and the models once it did.
enum Models {
    Absent,
    Installed(Handle, Buses, PathBuf, ClientIdentity),
    Started(Handle, Buses, Services),
}

thread_local! {
    static MODELS: RefCell<Models> = const { RefCell::new(Models::Absent) };
}

/// Keeps the handle of the runtime `main` started, with the one set of bus connections the
/// models share, for the first page that needs a model. The models start then, not now, and
/// the sound server knows the process as `identity`.
pub fn install(handle: Handle, backlight_root: PathBuf, identity: ClientIdentity) {
    let buses = Buses::new(handle.clone());
    MODELS.with(|cell| cell.replace(Models::Installed(handle, buses, backlight_root, identity)));
}

/// The models, started on the first call; `None` when the runtime could not start, and then
/// the modules that need a model are hidden.
pub fn services() -> Option<Services> {
    MODELS.with(|cell| {
        let mut models = cell.borrow_mut();
        if let Models::Installed(handle, buses, backlight_root, identity) = &*models {
            let started = Services::start(handle, buses, backlight_root.clone(), *identity);
            *models = Models::Started(handle.clone(), buses.clone(), started);
        }
        match &*models {
            Models::Started(_, _, services) => Some(services.clone()),
            _ => None,
        }
    })
}

/// The runtime and the buses of the models, once started.
fn runtime() -> Option<(Handle, Buses)> {
    services()?;
    MODELS.with(|cell| match &*cell.borrow() {
        Models::Started(handle, buses, _) => Some((handle.clone(), buses.clone())),
        _ => None,
    })
}

/// Asks athanor-sessiond to pair `device` (`os.athanor.Agents1.PairDevice`,
/// doc_session_daemons.md SD24), for a press in a pairing page: the press is the person's
/// yes. The owner of the name is admitted as athanor-sessiond.service before the device is
/// sent. The receiver gets whether athanor-sessiond took the request, and the error otherwise;
/// `None` without the models' runtime.
pub(crate) fn pair_device(device: String) -> Option<oneshot::Receiver<Result<(), String>>> {
    let (handle, buses) = runtime()?;
    let (tx, rx) = oneshot::channel();
    handle.spawn(async move {
        let call = async {
            let fail = |err: zbus::Error| err.to_string();
            let connection = buses.connection(Bus::Session).await.map_err(fail)?;
            // The admission asks on a connection that serves nothing (#1035).
            let query = zbus::Connection::session().await.map_err(fail)?;
            let units = Units::new(&query).await.map_err(fail)?;
            agents::pair_device(&connection, &units, &device).await
        };
        let taken = match tokio::time::timeout(PAIR_TIMEOUT, call).await {
            Ok(taken) => taken,
            Err(_) => Err("athanor-sessiond did not answer in time".to_owned()),
        };
        // The page that asked may have gone: then no one waits for the answer.
        tx.send(taken).ok();
    });
    Some(rx)
}

/// Asks athanor-osd for airplane mode (`os.athanor.Osd1.SetAirplane`, doc_osd.md OD4), for the
/// bar's switch. The receiver gets why it was not set, once the radios have answered; `None`
/// without the models' runtime.
pub(crate) fn set_airplane(on: bool) -> Option<oneshot::Receiver<Result<(), String>>> {
    let (handle, buses) = runtime()?;
    let (tx, rx) = oneshot::channel();
    handle.spawn(async move {
        // The page that asked may have gone: then no one waits for the answer.
        tx.send(airplane(&buses, on).await).ok();
    });
    Some(rx)
}

async fn airplane(buses: &Buses, on: bool) -> Result<(), String> {
    let body = (on,);
    let call = async {
        let connection = buses.connection(Bus::Session).await?;
        connection
            .call_method(
                Some(osd1::NAME),
                osd1::PATH,
                Some(osd1::INTERFACE),
                "SetAirplane",
                &body,
            )
            .await
    };
    match tokio::time::timeout(AIRPLANE_TIMEOUT, call).await {
        Ok(answer) => answer
            .map(|_| ())
            .map_err(|err: zbus::Error| err.to_string()),
        Err(_) => Err("athanor-osd did not answer in time".to_owned()),
    }
}

/// The pairing prompts athanor-sessiond asks of this process, which serves
/// `os.athanor.PairingPrompt1` on the models' session connection and admits the owner of
/// `os.athanor.Agents1` as athanor-sessiond.service before it draws anything (SD24). Started
/// once, by the first pairing page; `None` without the models' runtime.
pub(crate) fn pairing_prompts() -> Option<mpsc::Receiver<Request>> {
    let (handle, buses) = runtime()?;
    let (tx, rx) = mpsc::channel(PROMPTS);
    let runtime = handle.clone();
    handle.spawn(async move {
        let started = async {
            let session = buses.connection(Bus::Session).await?;
            // The admission asks on a connection that serves nothing (#1035).
            let query = zbus::Connection::session().await?;
            let units = Units::new(&query).await?;
            Ok::<_, zbus::Error>(agents::surface(&runtime, session, Arc::new(units)))
        };
        let mut requests = match started.await {
            Ok(requests) => requests,
            Err(err) => {
                tracing::error!(error = %err, "the pairing prompts are not served; athanor-sessiond asks another surface");
                return;
            }
        };
        while let Some(request) = requests.recv().await {
            if tx.send(request).await.is_err() {
                return;
            }
        }
    });
    Some(rx)
}

/// Applies the model's state now, before it returns, and after every change, on the main context,
/// until the model ends.
pub fn follow<T: Clone + 'static>(mut rx: watch::Receiver<T>, apply: impl Fn(&T) + 'static) {
    // Cloned so no borrow of the channel is held while `apply` runs.
    let state = rx.borrow_and_update().clone();
    apply(&state);
    glib::spawn_future_local(async move {
        while rx.changed().await.is_ok() {
            let state = rx.borrow_and_update().clone();
            apply(&state);
        }
    });
}

/// Hands each item of the model's channel to `handle` on the main context, until the model
/// ends.
pub(crate) fn drain<T: 'static>(mut rx: mpsc::Receiver<T>, handle: impl Fn(T) + 'static) {
    glib::spawn_future_local(async move {
        while let Some(item) = rx.recv().await {
            handle(item);
        }
    });
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::os::unix::net::UnixStream;
    use std::rc::Rc;

    use zbus::connection::Builder;

    use super::*;

    /// athanor-osd, whose Bluetooth does not go off.
    struct Osd(mpsc::UnboundedSender<bool>);

    // nosemgrep: own-bus-name-outside-bus-api (zbus takes a literal; another name fails the test)
    #[zbus::interface(name = "os.athanor.Osd1")]
    impl Osd {
        fn set_airplane(&self, on: bool) -> zbus::fdo::Result<()> {
            self.0.send(on).expect("the test reads it");
            if on {
                return Err(zbus::fdo::Error::Failed("Bluetooth stayed on".into()));
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn the_switch_asks_athanor_osd_and_hears_its_answer() {
        let (ours, theirs) = UnixStream::pair().expect("a pair of sockets");
        let (asked, mut was_asked) = mpsc::unbounded_channel();
        let osd = Builder::unix_stream(theirs)
            .server(zbus::Guid::generate())
            .p2p()
            .serve_at(osd1::PATH, Osd(asked))
            .build();
        let bar = Builder::unix_stream(ours).p2p().build();
        let (osd, bar) = tokio::join!(osd, bar);
        let osd = osd.expect("athanor-osd");
        let buses = Buses::with(bar.expect("the bar"));

        let refused = airplane(&buses, true).await.expect_err("a radio refused");
        assert!(refused.contains("Bluetooth stayed on"), "{refused}");
        assert_eq!(airplane(&buses, false).await, Ok(()));
        assert_eq!(was_asked.try_recv(), Ok(true));
        assert_eq!(was_asked.try_recv(), Ok(false));

        osd.close().await.expect("athanor-osd stops");
        assert!(airplane(&buses, true).await.is_err(), "no athanor-osd");
    }

    /// What a page draws as it opens is what the model knows, not a turn later.
    #[test]
    fn a_state_is_applied_before_follow_returns_and_after_each_change() {
        let context = glib::MainContext::new();
        let run = || {
            let (tx, rx) = watch::channel(1);
            let applied = Rc::new(RefCell::new(Vec::new()));
            let seen = applied.clone();
            follow(rx, move |state: &i32| seen.borrow_mut().push(*state));
            assert_eq!(*applied.borrow(), [1]);
            tx.send_replace(2);
            for _ in 0..50 {
                while context.iteration(false) {}
            }
            assert_eq!(*applied.borrow(), [1, 2]);
        };
        context
            .with_thread_default(run)
            .expect("a new context is free to own");
    }
}
