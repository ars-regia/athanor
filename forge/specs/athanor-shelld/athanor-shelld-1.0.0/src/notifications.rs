//! The two notification interfaces (doc_bar.md BR1, BR4): the specification's, open to
//! every application, and the bar's, which answers athanor-bar.service only. Both live on
//! one connection and share one store. Each notification follows its sender's rule
//! (doc_notification_center.md NC5), chosen by the sender's proven identity (NC4).

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};

use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use zbus::fdo;
use zbus::message::Header;
use zbus::names::OwnedUniqueName;
use zbus::object_server::SignalEmitter;
use zbus::{interface, Connection};
use zbus::{Signature, Type};

use crate::dnd::Dnd;
use crate::hints::Hints;
use crate::icon;
use crate::identity::{Identity, Known};
use crate::rules::{self, Changed, Rules};
use crate::sender::{BarUnit, BAR};
use crate::server::{NOTIFICATIONS_PATH, PRIVATE_PATH};
use crate::store::{self, Content, Reason, Store, Urgency, Visual};
use crate::wire::WireNotification;
use athanor_unit::text;

/// What `GetCapabilities` answers. `body` is shown as plain text: markup, hyperlinks, sound
/// and inline reply are not advertised.
pub const CAPABILITIES: [&str; 4] = ["actions", "body", "icon-static", "persistence"];
/// BR4's capabilities (`doc_bar.md`) the daemon does not implement yet, so does not declare:
/// each is declared when it lands (markup and reply, #1189). The list only shrinks (#1726).
pub const NOT_YET: [&str; 4] = ["body-hyperlinks", "body-markup", "inline-reply", "sound"];
/// The most actions kept from one `Notify`; later valid pairs are dropped.
pub const MAX_ACTIONS: usize = 8;
/// The longest action key accepted, in bytes; a longer key drops its action.
pub const ACTION_KEY_BYTES: usize = 64;
/// The most characters of an activation token passed on, after hidden characters are removed.
pub const TOKEN_CHARS: usize = 256;

/// What both notification interfaces share, behind one [`Shared`] lock.
pub struct State {
    /// The notifications held.
    pub store: Store,
    /// Do not disturb (NC6).
    pub dnd: Dnd,
    /// Tells the do-not-disturb driver to evaluate again and re-arm its alarm.
    pub wake: Arc<tokio::sync::Notify>,
    /// The origin of the store's clock: `now_ms` counts from here.
    started: Instant,
    /// The rules and settings of NC5.
    pub rules: Rules,
    /// The senders' identities answered so far (NC4).
    known: Known,
    /// The unique name of the last caller `List` admitted (BR1): the bar's own connection,
    /// which the private interface's signals are unicast to. `None` — no bar has listed yet —
    /// means they go nowhere: this content is never for a wider audience than that.
    bar_destination: Option<OwnedUniqueName>,
}

impl State {
    /// A state over `store`, `dnd` and `rules`, whose clock starts now, with no bar destination
    /// yet.
    pub fn new(store: Store, dnd: Dnd, rules: Rules) -> State {
        State {
            store,
            dnd,
            wake: Arc::new(tokio::sync::Notify::new()),
            started: Instant::now(),
            rules,
            known: Known::default(),
            bar_destination: None,
        }
    }

    /// Evaluates do not disturb now, in the system's time zone, and returns when it is due again.
    pub fn evaluate_dnd(&mut self) -> Timestamp {
        let global = self.rules.global();
        self.dnd.evaluate(&global, &local_now())
    }

    /// Milliseconds since [`State::new`], on the monotonic clock; saturates at `u64::MAX`.
    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// The state both interface objects hold. The lock is never held across an `.await`.
pub type Shared = Arc<Mutex<State>>;

/// A poisoned lock means a panic, and panic = "abort" means there is none: take the guard.
fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Forgets the identity of `name`, which left the bus (NC4).
pub fn forget_sender(state: &Shared, name: &str) {
    lock(state).known.forget(name);
}

/// Reads again what `changed` names, after a change on disk (NC5); a change of the global
/// settings has do not disturb evaluated again, since the schedule may have changed.
pub fn rules_changed(state: &Shared, changed: &Changed) {
    let mut state = lock(state);
    state.rules.forget(changed);
    if matches!(changed, Changed::Global | Changed::All) {
        state.wake.notify_one();
    }
}

/// Evaluates do not disturb now ([`State::evaluate_dnd`]), and returns when it is due again with
/// the handle that asks for an earlier evaluation.
pub fn evaluate_dnd(state: &Shared) -> (Timestamp, Arc<tokio::sync::Notify>) {
    let mut state = lock(state);
    (state.evaluate_dnd(), Arc::clone(&state.wake))
}

/// The time now in the system's time zone; UTC, with one journal line, when that cannot be read.
fn local_now() -> ZonedDateTime {
    let zone = TimeZone::try_system().unwrap_or_else(|err| {
        tracing::warn!(error = %err, "the system's time zone cannot be read: UTC");
        TimeZone::UTC
    });
    Timestamp::now().to_zoned_datetime(zone)
}

/// The arguments of `Notify`, made safe (BR4). The picture is, in the specification's order:
/// image-data, image-path, app_icon.
///
/// `app_name` becomes one line of at most `text::NAME_CHARS` characters, `summary` one line of
/// at most `text::SUMMARY_CHARS`, and `body` keeps its line breaks and at most
/// `text::BODY_CHARS` characters in all, with control and bidirectional formatting characters
/// removed; markup is kept as literal text. `actions` is read as key and label pairs, an odd
/// last element dropped: a pair whose key `is_action_key` refuses is dropped, the first
/// [`MAX_ACTIONS`] remaining pairs are kept, and each label is cleaned as `app_name` is. Through
/// `Notify`, `actions` holds only the first `2 * MAX_ACTIONS` strings the caller sent, so a
/// refused pair among them is not replaced by a later one. An `image-path` hint that was
/// refused falls back to `app_icon`. The urgency and the popup's time follow
/// [`Urgency::from_hint`] and [`store::timeout_ms`].
#[must_use]
pub fn content(
    app_name: &str,
    app_icon: &str,
    summary: &str,
    body: &str,
    actions: &[&str],
    hints: Hints,
    expire_timeout: i32,
) -> Content {
    let urgency = Urgency::from_hint(hints.urgency);
    let visual = match (
        hints.image,
        hints.image_path.or_else(|| icon::parse(app_icon)),
    ) {
        (Some(image), _) => Visual::Pixels(image),
        (None, Some(named)) => Visual::Icon(named),
        (None, None) => Visual::None,
    };
    Content {
        app_name: text::line(app_name, text::NAME_CHARS),
        summary: text::line(summary, text::SUMMARY_CHARS),
        body: text::lines(body, text::BODY_CHARS),
        actions: actions
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|pair| is_action_key(pair[0]))
            .take(MAX_ACTIONS)
            .map(|pair| (pair[0].to_owned(), text::line(pair[1], text::NAME_CHARS)))
            .collect(),
        urgency,
        transient: hints.transient,
        resident: hints.resident,
        desktop_entry: hints.desktop_entry,
        visual,
        timeout_ms: store::timeout_ms(expire_timeout, urgency, store::DEFAULT_TIMEOUT_MS),
        popups: true,
        bypass_dnd: false,
    }
}

/// A key returns to the application unchanged, so a bad one is refused, not cleaned: it must
/// be 1 to [`ACTION_KEY_BYTES`] bytes with no character that `text::is_hidden` names.
fn is_action_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= ACTION_KEY_BYTES && !key.chars().any(text::is_hidden)
}

/// `Notify`'s `actions`, bounded while decoding: a plain `Vec<&str>` would grow to hold every
/// element of whatever the caller sent before `content` ever gets to trim it to `MAX_ACTIONS`
/// pairs. At most `2 * MAX_ACTIONS` strings — a whole pair per key and value — are kept; the
/// rest are walked past, not stored.
struct Actions<'a>(Vec<&'a str>);

impl Type for Actions<'_> {
    const SIGNATURE: &'static Signature = <Vec<&str> as Type>::SIGNATURE;
}

impl<'de> Deserialize<'de> for Actions<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Actions<'de>, D::Error> {
        deserializer.deserialize_seq(ActionsVisitor)
    }
}

/// Keeps the first `2 * MAX_ACTIONS` strings of the array and walks past the rest.
struct ActionsVisitor;

impl<'de> Visitor<'de> for ActionsVisitor {
    type Value = Actions<'de>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an array of strings")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Actions<'de>, A::Error> {
        let cap = 2 * MAX_ACTIONS;
        let mut kept = Vec::new();
        while kept.len() < cap {
            match seq.next_element::<&str>()? {
                Some(item) => kept.push(item),
                None => return Ok(Actions(kept)),
            }
        }
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Actions(kept))
    }
}

/// The bar's destination for the private interface's signals: the unique name of the last
/// caller `List` admitted, unicast so no other client sharing the bus ever sees this content
/// (`os.athanor.Notifications1`'s security boundary). `None` while no bar has listed yet —
/// nothing is sent, rather than broadcasting it.
async fn bar_emitter(
    state: &Shared,
    conn: &Connection,
) -> zbus::Result<Option<SignalEmitter<'static>>> {
    let Some(destination) = lock(state).bar_destination.clone() else {
        return Ok(None);
    };
    Ok(Some(
        SignalEmitter::new(conn, PRIVATE_PATH)?.set_destination(destination.into()),
    ))
}

/// Tells both sides a notification closed: applications listen on the specification's
/// object, the bar on its own, unicast. The two signals are sent independently — a failure
/// sending one must never skip the other — and each failure is logged on its own; the store
/// has already changed regardless.
async fn emit_closed(conn: &Connection, state: &Shared, id: u32, reason: Reason) {
    let public = async {
        Notifications::notification_closed(
            &SignalEmitter::new(conn, NOTIFICATIONS_PATH)?,
            id,
            reason as u32,
        )
        .await
    }
    .await;
    if let Err(err) = public {
        tracing::warn!(id, error = %err, "cannot tell applications a notification closed");
    }
    let private = async {
        match bar_emitter(state, conn).await? {
            Some(emitter) => Private::closed(&emitter, id, reason as u32).await,
            None => Ok(()),
        }
    }
    .await;
    if let Err(err) = private {
        tracing::warn!(id, error = %err, "cannot tell the bar a notification closed");
    }
}

/// The object at [`NOTIFICATIONS_PATH`]: the Desktop Notifications specification 1.2, open to
/// every client of the session bus.
pub struct Notifications {
    /// The state it shares with [`Private`].
    pub state: Shared,
    /// Proves a sender's identity, on the query connections (NC4).
    pub callers: Arc<BarUnit>,
}

impl Notifications {
    /// The identity of `sender`: the one kept for its name, else asked and kept. A lookup that
    /// fails or times out leaves it unproven for this notification, with one journal line, and
    /// is not kept, so the next notification asks again.
    async fn identity_of(&self, sender: &str) -> Identity {
        if let Some(known) = lock(&self.state).known.get(sender) {
            return known;
        }
        match self.callers.identity(sender).await {
            Ok(identity) => {
                lock(&self.state).known.keep(sender, identity.clone());
                identity
            }
            Err(why) => {
                tracing::warn!(%sender, "the sender's identity is not proven: {why}");
                Identity::Unproven
            }
        }
    }
}

#[interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    /// The server's capabilities.
    fn get_capabilities(&self) -> Vec<&'static str> {
        CAPABILITIES.to_vec()
    }

    /// Name `athanor-shelld`, vendor `Athanor`, the package version, and specification `1.2`.
    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        (
            "athanor-shelld",
            "Athanor",
            env!("CARGO_PKG_VERSION"),
            "1.2",
        )
    }

    /// Holds the notification and returns its id: `replaces_id` when that notification is
    /// still held, which it replaces, else a new id. Notifications pushed out by the capacity
    /// close with reason 1. Its sender's rule decides its popup and its time
    /// ([`rules::decide`]); a rule that does not allow it holds and announces nothing, and a new
    /// id is still returned.
    #[allow(clippy::too_many_arguments)] // the specification's signature
    async fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: Actions<'_>,
        hints: Hints,
        expire_timeout: i32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> u32 {
        let mut content = content(
            app_name,
            app_icon,
            summary,
            body,
            &actions.0,
            hints,
            expire_timeout,
        );
        let identity = match header.sender() {
            Some(sender) => self.identity_of(sender.as_str()).await,
            None => Identity::Unproven,
        };
        let (outcome, wire) = {
            let mut state = lock(&self.state);
            let rule = state.rules.rule(&identity.group());
            let global = state.rules.global();
            let decision = rules::decide(
                identity.proven(),
                rule,
                &global,
                content.urgency,
                expire_timeout,
            );
            if !decision.allowed {
                return state.store.give_id();
            }
            content.timeout_ms = decision.timeout_ms;
            content.popups = decision.popups;
            content.bypass_dnd = decision.bypass_dnd;
            let now = state.now_ms();
            let outcome = state.store.notify(content, replaces_id, now);
            let wire = WireNotification::new(&outcome.notification, now, state.dnd.on());
            (outcome, wire)
        };
        for id in &outcome.evicted {
            emit_closed(conn, &self.state, *id, Reason::Expired).await;
        }
        let result = async {
            match bar_emitter(&self.state, conn).await? {
                Some(emitter) if outcome.replaced => Private::replaced(&emitter, &wire).await,
                Some(emitter) => Private::added(&emitter, &wire).await,
                None => Ok(()),
            }
        }
        .await;
        if let Err(err) = result {
            tracing::warn!(id = wire.id, error = %err, "cannot tell the bar about a notification");
        }
        wire.id
    }

    /// Closes a held notification with reason 3. An id not held is `InvalidArgs`. Any client
    /// may close any notification.
    async fn close_notification(
        &self,
        id: u32,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        let closed = lock(&self.state).store.close(id);
        if closed.is_none() {
            return Err(fdo::Error::InvalidArgs(format!("no notification {id}")));
        }
        emit_closed(conn, &self.state, id, Reason::Closed).await;
        Ok(())
    }

    /// The specification's `NotificationClosed`: 1 expired, 2 dismissed by the user, 3 closed
    /// by a call.
    #[zbus(signal)]
    pub async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    /// The specification's `ActionInvoked`, sent when the bar invokes an action.
    #[zbus(signal)]
    pub async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;

    /// The specification's `ActivationToken`, sent just before `ActionInvoked` when the bar
    /// passed a token.
    #[zbus(signal)]
    pub async fn activation_token(
        emitter: &SignalEmitter<'_>,
        id: u32,
        activation_token: &str,
    ) -> zbus::Result<()>;
}

/// The object at [`PRIVATE_PATH`]: `os.athanor.Notifications1`, which admits only the main
/// process of `athanor-bar.service` (BR1) and sends its signals to the bar alone.
pub struct Private {
    /// The state it shares with [`Notifications`].
    pub state: Shared,
    /// Asks on the query connections, never on the one this object is served on (issue #1035).
    pub bar: Arc<BarUnit>,
}

impl Private {
    /// The caller's unique name, once admitted: `list` records it as the private signals'
    /// destination. A call with no sender, or one [`BarUnit::admit`] refuses, is
    /// `AccessDenied`; the reason of a refusal is logged, not returned.
    async fn admit(&self, header: &Header<'_>) -> fdo::Result<OwnedUniqueName> {
        let sender = header
            .sender()
            .ok_or_else(|| fdo::Error::AccessDenied("a call with no sender".into()))?;
        match self.bar.admit(sender.as_str()).await {
            Ok(()) => Ok(sender.to_owned().into()),
            Err(why) => {
                tracing::warn!(%sender, "refused on the private interface: {why}");
                Err(fdo::Error::AccessDenied(format!(
                    "only {} may call this interface",
                    BAR.unit
                )))
            }
        }
    }
}

#[interface(name = "os.athanor.Notifications1")]
impl Private {
    // Admitting this call also makes the caller the private signals' destination (BR1): the
    // bar lists on start and on restart, so this is where its unique name is (re)recorded.
    /// The do-not-disturb switch, and every notification held, oldest first.
    async fn list(
        &self,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<(bool, Vec<WireNotification>)> {
        let sender = self.admit(&header).await?;
        let mut state = lock(&self.state);
        state.bar_destination = Some(sender);
        let (now, dnd) = (state.now_ms(), state.dnd.on());
        Ok((
            dnd,
            state
                .store
                .iter()
                .map(|n| WireNotification::new(n, now, dnd))
                .collect(),
        ))
    }

    /// `reason` is 1 (the popup of a transient notification ended) or 2 (the user closed it).
    /// The bar alone expires notifications, and only a transient one expires (BR4): reason 1
    /// for any other is refused and closes nothing. Any other reason, or an id not held, is
    /// `InvalidArgs`.
    async fn close(
        &self,
        id: u32,
        reason: u32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        self.admit(&header).await?;
        let reason = match reason {
            1 => Reason::Expired,
            2 => Reason::Dismissed,
            other => {
                return Err(fdo::Error::InvalidArgs(format!(
                    "reason {other} is neither 1 nor 2"
                )))
            }
        };
        {
            let mut state = lock(&self.state);
            let Some(held) = state.store.get(id) else {
                return Err(fdo::Error::InvalidArgs(format!("no notification {id}")));
            };
            if matches!(reason, Reason::Expired) && !held.content.transient {
                return Err(fdo::Error::InvalidArgs(format!(
                    "notification {id} is not transient, so it does not expire"
                )));
            }
            state.store.close(id);
        }
        emit_closed(conn, &self.state, id, reason).await;
        Ok(())
    }

    // The token comes from the bar's surface and the click's serial (BR4).
    /// Sends `ActivationToken`, then `ActionInvoked`, so the application can raise its window
    /// with the token.
    ///
    /// An id not held, or a key the notification does not carry, is `InvalidArgs`. An empty
    /// token sends no `ActivationToken`. A notification without the `resident` hint then closes
    /// with reason 2.
    async fn invoke_action(
        &self,
        id: u32,
        action_key: &str,
        activation_token: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        self.admit(&header).await?;
        let resident = {
            let state = lock(&self.state);
            let held = state
                .store
                .get(id)
                .ok_or_else(|| fdo::Error::InvalidArgs(format!("no notification {id}")))?;
            if !held
                .content
                .actions
                .iter()
                .any(|(key, _)| key == action_key)
            {
                return Err(fdo::Error::InvalidArgs(format!(
                    "notification {id} has no action {action_key:?}"
                )));
            }
            held.content.resident
        };
        let public = SignalEmitter::new(conn, NOTIFICATIONS_PATH)?;
        let token = text::line(activation_token, TOKEN_CHARS);
        if !token.is_empty() {
            Notifications::activation_token(&public, id, &token).await?;
        }
        Notifications::action_invoked(&public, id, action_key).await?;
        if !resident && lock(&self.state).store.close(id).is_some() {
            emit_closed(conn, &self.state, id, Reason::Dismissed).await;
        }
        Ok(())
    }

    /// Turns the do-not-disturb switch on with no end, or off (NC6), and keeps it across
    /// sessions; an off while an automatic source is active is held until those sources change.
    /// When it cannot be kept the call is `IOError` and the state is unchanged. No signal is
    /// sent.
    async fn set_do_not_disturb(
        &self,
        on: bool,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        self.admit(&header).await?;
        let mut state = lock(&self.state);
        let global = state.rules.global();
        state
            .dnd
            .set(on, &global, &local_now())
            .map_err(|err| fdo::Error::IOError(format!("cannot keep the switch: {err}")))?;
        state.evaluate_dnd();
        state.wake.notify_one();
        Ok(())
    }

    /// A new notification, sent to the bar alone.
    #[zbus(signal)]
    pub async fn added(
        emitter: &SignalEmitter<'_>,
        notification: &WireNotification,
    ) -> zbus::Result<()>;

    /// A notification that replaced a held one under the same id, sent to the bar alone.
    #[zbus(signal)]
    pub async fn replaced(
        emitter: &SignalEmitter<'_>,
        notification: &WireNotification,
    ) -> zbus::Result<()>;

    /// A notification that left the store, with the specification's reason, sent to the bar
    /// alone.
    #[zbus(signal)]
    pub async fn closed(emitter: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icon::Icon;

    #[test]
    fn bad_action_keys_are_dropped_and_labels_cleaned() {
        let long = "k".repeat(ACTION_KEY_BYTES + 1);
        let actions = [
            "default",
            "Open",
            "bad\u{202E}",
            "x",
            long.as_str(),
            "y",
            "ok",
            "La\u{0007}bel",
            "odd",
        ];
        let made = content("app", "", "s", "b", &actions, Hints::default(), -1);
        assert_eq!(
            made.actions,
            [
                ("default".into(), "Open".into()),
                ("ok".into(), "Label".into())
            ]
        );
    }

    #[test]
    fn the_picture_follows_the_specification_order() {
        let hints = Hints {
            image_path: Some(Icon::Name("from-hint".into())),
            ..Hints::default()
        };
        assert_eq!(
            content("a", "app-icon", "s", "b", &[], hints, -1).visual,
            Visual::Icon(Icon::Name("from-hint".into()))
        );
        assert_eq!(
            content("a", "app-icon", "s", "b", &[], Hints::default(), -1).visual,
            Visual::Icon(Icon::Name("app-icon".into()))
        );
        assert_eq!(
            content("a", "https://x/y.png", "s", "b", &[], Hints::default(), -1).visual,
            Visual::None
        );
    }

    #[test]
    fn a_hundred_thousand_actions_yield_at_most_max_actions_pairs() {
        use zbus::wire::serialized::Context;
        use zbus::wire::{to_bytes, LE};

        let many: Vec<String> = (0..100_000usize)
            .map(|n| {
                if n % 2 == 0 {
                    format!("k{n}")
                } else {
                    "v".to_owned()
                }
            })
            .collect();
        let encoded = to_bytes(Context::new(LE, 0), &many).expect("encode");
        let actions: Actions<'_> = encoded.deserialize().expect("decode").0;
        assert_eq!(actions.0.len(), 2 * MAX_ACTIONS);
        assert_eq!(&actions.0[..2], ["k0", "v"]);
        let made = content("app", "", "s", "b", &actions.0, Hints::default(), -1);
        assert_eq!(made.actions.len(), MAX_ACTIONS);
    }

    /// NC4: a sender's identity is kept until its name leaves the bus, then forgotten.
    #[test]
    fn a_sender_that_left_the_bus_is_forgotten() {
        let dir = std::env::temp_dir().join(format!("athanor-shelld-forget-{}", std::process::id()));
        let state: Shared = Arc::new(Mutex::new(State::new(
            Store::default(),
            Dnd::load(dir.join("state"), Timestamp::now()),
            Rules::load(dir.join("config")),
        )));
        let app = crate::rules::AppId::parse("org.example.App").expect("id");
        lock(&state).known.keep(":1.7", Identity::App(app));
        lock(&state).known.keep(":1.8", Identity::System);
        forget_sender(&state, ":1.7");
        assert_eq!(lock(&state).known.get(":1.7"), None);
        assert_eq!(lock(&state).known.get(":1.8"), Some(Identity::System));
    }
}
