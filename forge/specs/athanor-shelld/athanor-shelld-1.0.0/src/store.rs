//! The notifications the daemon holds (doc_bar.md BR4). No D-Bus and no clock: the caller
//! passes the time in milliseconds since the daemon started.

use std::collections::VecDeque;

use crate::icon::Icon;
use crate::image::Image;

/// The most notifications held; the oldest leave when a new one would exceed it.
pub const CAPACITY: usize = 100;
/// The popup's time when the application asks for the server's default.
pub const DEFAULT_TIMEOUT_MS: u32 = 5_000;

/// The specification's urgency levels, numbered as its `urgency` hint numbers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    /// 0.
    Low = 0,
    /// 1, also the level of an absent or unknown hint.
    Normal = 1,
    /// 2: the popup stays until the user closes it, under do not disturb too.
    Critical = 2,
}

impl Urgency {
    /// The byte of the `urgency` hint; absent or unknown means normal.
    #[must_use]
    pub fn from_hint(byte: Option<u8>) -> Urgency {
        match byte {
            Some(0) => Urgency::Low,
            Some(2) => Urgency::Critical,
            _ => Urgency::Normal,
        }
    }
}

/// Why a notification closed, numbered as the specification numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// 1: pushed out by the capacity, or closed by the bar with reason 1.
    Expired = 1,
    /// 2: closed by the user in the bar, or by an invoked action.
    Dismissed = 2,
    /// 3: closed by a `CloseNotification` call.
    Closed = 3,
}

/// The picture of a notification, in the order [`crate::notifications::content`] chose it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Visual {
    /// No picture was given, or none was accepted.
    None,
    /// The accepted `image-data`, already scaled down.
    Pixels(Image),
    /// An icon name or a local file, from `image-path` or `app_icon`.
    Icon(Icon),
}

/// A notification's content once cleaned and bounded by
/// [`crate::notifications::content`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Content {
    /// The sender's declared name, one line of plain text.
    pub app_name: String,
    /// One line of plain text.
    pub summary: String,
    /// Plain text whose lines are kept; markup is not interpreted.
    pub body: String,
    /// (key, label). The key goes back to the application exactly as it sent it.
    pub actions: Vec<(String, String)>,
    /// From the `urgency` hint.
    pub urgency: Urgency,
    /// The `transient` hint, passed to the bar, which closes the notification as expired when
    /// its popup ends; the private `Close` refuses to expire one without it (BR4).
    pub transient: bool,
    /// The `resident` hint: an invoked action does not close the notification.
    pub resident: bool,
    /// The `desktop-entry` hint, as declared by the sender.
    pub desktop_entry: Option<String>,
    /// The picture.
    pub visual: Visual,
    /// How long the popup shows; 0 until the user closes it.
    pub timeout_ms: u32,
    /// The rule's `popups` (doc_notification_center.md NC5): `false` lists it with no popup.
    pub popups: bool,
    /// The popup shows under do not disturb: a proven sender's `bypass_dnd` (NC4, NC5).
    pub bypass_dnd: bool,
}

/// A held notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    /// Never 0, and unique among the notifications held.
    pub id: u32,
    /// When it arrived, or was last replaced, in the caller's milliseconds.
    pub arrived_ms: u64,
    /// What it shows.
    pub content: Content,
}

/// What [`Store::notify`] did.
#[derive(Debug)]
pub struct Outcome {
    /// A copy of the notification now held, with its id.
    pub notification: Notification,
    /// True when `replaces_id` named a notification still held.
    pub replaced: bool,
    /// Ids pushed out by the capacity, oldest first.
    pub evicted: Vec<u32>,
}

/// The notifications held, in memory only; the first id given is 1, or the one after the
/// history's ([`Store::continuing`]).
#[derive(Debug, Default)]
pub struct Store {
    /// Oldest first; a replaced notification moves to the back.
    held: VecDeque<Notification>,
    /// The last id given, from which the next is counted.
    last_id: u32,
}

impl Store {
    /// An empty store whose first id follows `last_id`, the highest the history kept (NC3).
    #[must_use]
    pub fn continuing(last_id: u32) -> Store {
        Store {
            last_id,
            ..Store::default()
        }
    }

    /// A replaced notification keeps its id, arrives again (its popup restarts) and becomes
    /// the newest. An unknown `replaces_id` gets a new id, as the specification says. When the
    /// store then holds more than [`CAPACITY`], the oldest leave and their ids are returned in
    /// [`Outcome::evicted`]. A new id is none that `kept` names, the history's.
    pub fn notify(
        &mut self,
        content: Content,
        replaces_id: u32,
        now_ms: u64,
        kept: impl Fn(u32) -> bool,
    ) -> Outcome {
        let replaced = replaces_id != 0 && self.remove(replaces_id).is_some();
        let id = if replaced {
            replaces_id
        } else {
            self.next_id(kept)
        };
        let notification = Notification {
            id,
            arrived_ms: now_ms,
            content,
        };
        self.held.push_back(notification.clone());
        let excess = self.held.len().saturating_sub(CAPACITY);
        let evicted = self.held.drain(..excess).map(|old| old.id).collect();
        Outcome {
            notification,
            replaced,
            evicted,
        }
    }

    /// A new id for a notification that is not held, one its sender's rule does not allow (NC5):
    /// `Notify` still returns an id, none that `kept` names.
    pub fn give_id(&mut self, kept: impl Fn(u32) -> bool) -> u32 {
        self.next_id(kept)
    }

    /// Removes and returns notification `id`; `None` when it is not held.
    pub fn close(&mut self, id: u32) -> Option<Notification> {
        self.remove(id)
    }

    /// Notification `id`, when it is held.
    #[must_use]
    pub fn get(&self, id: u32) -> Option<&Notification> {
        self.held.iter().find(|held| held.id == id)
    }

    /// Every notification held, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &Notification> {
        self.held.iter()
    }

    /// Removes notification `id` from wherever it is in the queue.
    fn remove(&mut self, id: u32) -> Option<Notification> {
        let at = self.held.iter().position(|held| held.id == id)?;
        self.held.remove(at)
    }

    /// The id after the last one given, skipping 0, ids still held and those `kept` names. At most
    /// CAPACITY ids are held and `history::CAPACITY` kept, so the loop ends within their sum and
    /// 2 turns.
    fn next_id(&mut self, kept: impl Fn(u32) -> bool) -> u32 {
        loop {
            self.last_id = self.last_id.wrapping_add(1);
            if self.last_id != 0 && self.get(self.last_id).is_none() && !kept(self.last_id) {
                return self.last_id;
            }
        }
    }
}

/// The popup's time: 0 (until closed) for a critical notification and for an expire timeout
/// of 0; `default_ms` when the application asks for none (-1, or any other negative value); its
/// own time otherwise.
#[must_use]
pub fn timeout_ms(expire_timeout: i32, urgency: Urgency, default_ms: u32) -> u32 {
    match (urgency, expire_timeout) {
        (Urgency::Critical, _) | (_, 0) => 0,
        (_, requested) if requested < 0 => default_ms,
        (_, requested) => requested.unsigned_abs(),
    }
}

/// Whether do not disturb ends the popup of `content`, whatever time it has left: none for one
/// without a popup, for a critical one (BR4) and for one that bypasses it (NC5).
#[must_use]
pub fn silenced(content: &Content) -> bool {
    content.popups && content.urgency != Urgency::Critical && !content.bypass_dnd
}

/// What remains of the popup at `now_ms`: `u32::MAX` while it waits for the user, 0 once it
/// has ended and the notification lives in the list only. A rule with `popups=false` gives no
/// popup at all, and do not disturb ends every popup but a critical one's (BR4) and one that
/// bypasses it (NC5). The bar owns the pause under the pointer, not this count.
#[must_use]
pub fn popup_ms_left(notification: &Notification, now_ms: u64, dnd: bool) -> u32 {
    let content = &notification.content;
    if !content.popups {
        return 0;
    }
    if content.urgency == Urgency::Critical {
        return u32::MAX;
    }
    if dnd && silenced(content) {
        return 0;
    }
    if content.timeout_ms == 0 {
        return u32::MAX;
    }
    let end = notification
        .arrived_ms
        .saturating_add(u64::from(content.timeout_ms));
    u32::try_from(end.saturating_sub(now_ms)).unwrap_or(u32::MAX - 1)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn content(summary: &str, urgency: Urgency, timeout_ms: u32) -> Content {
        Content {
            app_name: "test".into(),
            summary: summary.into(),
            body: String::new(),
            actions: Vec::new(),
            urgency,
            transient: false,
            resident: false,
            desktop_entry: None,
            visual: Visual::None,
            timeout_ms,
            popups: true,
            bypass_dnd: false,
        }
    }

    #[test]
    fn ids_start_at_one_and_a_replace_keeps_the_id_and_moves_it_last() {
        let mut store = Store::default();
        let first = store
            .notify(content("a", Urgency::Normal, 5000), 0, 0, |_| false)
            .notification
            .id;
        let second = store
            .notify(content("b", Urgency::Normal, 5000), 0, 0, |_| false)
            .notification
            .id;
        assert_eq!((first, second), (1, 2));
        let again = store.notify(content("a2", Urgency::Normal, 5000), first, 10, |_| false);
        assert!(again.replaced);
        assert_eq!(again.notification.id, first);
        assert_eq!(store.iter().map(|n| n.id).collect::<Vec<_>>(), [2, 1]);
        let unknown = store.notify(content("c", Urgency::Normal, 5000), 999, 0, |_| false);
        assert!(!unknown.replaced);
        assert_eq!(unknown.notification.id, 3);
    }

    #[test]
    fn the_hundred_and_first_pushes_out_the_oldest() {
        let mut store = Store::default();
        for n in 0..CAPACITY {
            assert!(store
                .notify(content(&n.to_string(), Urgency::Low, 1), 0, 0, |_| false)
                .evicted
                .is_empty());
        }
        let outcome = store.notify(content("new", Urgency::Low, 1), 0, 0, |_| false);
        assert_eq!(outcome.evicted, [1]);
        assert_eq!(store.iter().count(), CAPACITY);
    }

    #[test]
    fn ids_wrap_past_zero_and_skip_ids_still_held() {
        let mut store = Store {
            last_id: u32::MAX - 1,
            ..Store::default()
        };
        let held = store
            .notify(content("x", Urgency::Low, 1), 0, 0, |_| false)
            .notification
            .id;
        assert_eq!(held, u32::MAX);
        store.last_id = u32::MAX - 1;
        assert_eq!(
            store
                .notify(content("y", Urgency::Low, 1), 0, 0, |_| false)
                .notification
                .id,
            1,
            "skips MAX (held) and 0"
        );
    }

    #[test]
    fn timeouts_follow_the_specification_and_critical_waits() {
        assert_eq!(
            timeout_ms(-1, Urgency::Normal, DEFAULT_TIMEOUT_MS),
            DEFAULT_TIMEOUT_MS
        );
        assert_eq!(timeout_ms(-1, Urgency::Low, 9000), 9000);
        assert_eq!(timeout_ms(0, Urgency::Normal, DEFAULT_TIMEOUT_MS), 0);
        assert_eq!(timeout_ms(1200, Urgency::Low, DEFAULT_TIMEOUT_MS), 1200);
        assert_eq!(timeout_ms(1200, Urgency::Critical, DEFAULT_TIMEOUT_MS), 0);
    }

    #[test]
    fn popup_time_survives_a_bar_restart_only_within_the_timeout() {
        let at = |arrived_ms, urgency, timeout_ms| Notification {
            id: 1,
            arrived_ms,
            content: content("x", urgency, timeout_ms),
        };
        assert_eq!(
            popup_ms_left(&at(1000, Urgency::Normal, 5000), 3000, false),
            3000,
            "sent while no bar ran"
        );
        assert_eq!(
            popup_ms_left(&at(1000, Urgency::Normal, 5000), 9000, false),
            0,
            "old: list only"
        );
        assert_eq!(
            popup_ms_left(&at(0, Urgency::Normal, 0), 99_000, false),
            u32::MAX,
            "expire timeout 0"
        );
        assert_eq!(
            popup_ms_left(&at(0, Urgency::Critical, 0), 99_000, true),
            u32::MAX,
            "critical under DND"
        );
        assert_eq!(
            popup_ms_left(&at(1000, Urgency::Normal, 5000), 1000, true),
            0,
            "DND ends the popup"
        );
        assert_eq!(
            popup_ms_left(&at(0, Urgency::Normal, 0), 0, true),
            0,
            "DND ends a sticky popup too"
        );
    }

    #[test]
    fn do_not_disturb_silences_neither_a_critical_popup_nor_one_that_bypasses_it() {
        let normal = content("x", Urgency::Normal, 5000);
        assert!(silenced(&normal));
        assert!(!silenced(&content("x", Urgency::Critical, 0)));
        assert!(!silenced(&Content {
            bypass_dnd: true,
            ..normal.clone()
        }));
        assert!(!silenced(&Content {
            popups: false,
            ..normal
        }));
    }
}
