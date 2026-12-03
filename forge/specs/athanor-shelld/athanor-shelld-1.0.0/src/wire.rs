//! What the bar reads from `os.athanor.Notifications1`: one notification, flat, with no
//! optional field. An empty string, an empty array or a zero size means absent. The bar does
//! not link this crate: its `notices.rs` decodes the same signature as a plain tuple, and the
//! test `the_sixteen_fields_keep_their_order`, on both sides with the same values, pins the
//! field order.

use serde::{Deserialize, Serialize};
use zbus::Type;

use crate::icon::Icon;
use crate::store::{self, Notification, Visual};

/// One held notification, D-Bus signature `(usssa(ss)ybbsssuuayuu)`. The field order is the
/// wire format: a change breaks the bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WireNotification {
    /// The id applications know it by.
    pub id: u32,
    /// The sender's declared name, cleaned.
    pub app_name: String,
    /// The summary, cleaned.
    pub summary: String,
    /// The body, cleaned, as plain text.
    pub body: String,
    /// (key, label) pairs; the key is what `InvokeAction` takes.
    pub actions: Vec<(String, String)>,
    /// 0 low, 1 normal, 2 critical.
    pub urgency: u8,
    /// The `transient` hint.
    pub transient: bool,
    /// The `resident` hint.
    pub resident: bool,
    /// The declared `desktop-entry`, or empty.
    pub desktop_entry: String,
    /// An icon-theme name, or empty.
    pub icon_name: String,
    /// An absolute local path, or empty.
    pub icon_file: String,
    /// The pixel image's width, or 0 when there is none.
    pub image_width: u32,
    /// The pixel image's height, or 0 when there is none.
    pub image_height: u32,
    /// Straight RGBA, `image_width * 4` bytes a row.
    pub image_rgba: Vec<u8>,
    /// 0 when the popup waits for the user.
    pub timeout_ms: u32,
    /// See `store::popup_ms_left`.
    pub popup_ms_left: u32,
}

impl WireNotification {
    /// `notification` as the bar receives it at `now_ms`, with its remaining popup time under
    /// the switch `dnd`. At most one of `icon_name`, `icon_file` and the image is set.
    #[must_use]
    pub fn new(notification: &Notification, now_ms: u64, dnd: bool) -> WireNotification {
        let content = &notification.content;
        let (icon_name, icon_file) = match &content.visual {
            Visual::Icon(Icon::Name(name)) => (name.clone(), String::new()),
            Visual::Icon(Icon::File(file)) => (String::new(), file.clone()),
            Visual::None | Visual::Pixels(_) => (String::new(), String::new()),
        };
        let (image_width, image_height, image_rgba) = match &content.visual {
            Visual::Pixels(image) => (image.width, image.height, image.rgba.clone()),
            _ => (0, 0, Vec::new()),
        };
        WireNotification {
            id: notification.id,
            app_name: content.app_name.clone(),
            summary: content.summary.clone(),
            body: content.body.clone(),
            actions: content.actions.clone(),
            urgency: content.urgency as u8,
            transient: content.transient,
            resident: content.resident,
            desktop_entry: content.desktop_entry.clone().unwrap_or_default(),
            icon_name,
            icon_file,
            image_width,
            image_height,
            image_rgba,
            timeout_ms: content.timeout_ms,
            popup_ms_left: store::popup_ms_left(notification, now_ms, dnd),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Image;
    use crate::store::tests::content;
    use crate::store::Urgency;

    #[test]
    fn the_signature_is_the_one_the_bar_decodes() {
        assert_eq!(
            WireNotification::SIGNATURE.to_string(),
            "(usssa(ss)ybbsssuuayuu)"
        );
    }

    /// The same table of values as athanor-bar's `notices.rs` test of this name: the struct
    /// serializes in the order the bar's plain tuple reads it.
    #[test]
    fn the_sixteen_fields_keep_their_order() {
        type BarTuple = (
            u32,
            String,
            String,
            String,
            Vec<(String, String)>,
            u8,
            bool,
            bool,
            String,
            String,
            String,
            u32,
            u32,
            Vec<u8>,
            u32,
            u32,
        );
        let wire = WireNotification {
            id: 1,
            app_name: "app".into(),
            summary: "summary".into(),
            body: "body".into(),
            actions: vec![("key".into(), "label".into())],
            urgency: 2,
            transient: true,
            resident: false,
            desktop_entry: "entry".into(),
            icon_name: "name".into(),
            icon_file: "/file".into(),
            image_width: 3,
            image_height: 4,
            image_rgba: vec![5; 48],
            timeout_ms: 6,
            popup_ms_left: 7,
        };
        let ctxt = zbus::wire::serialized::Context::new(zbus::wire::LE, 0);
        let bytes = zbus::wire::to_bytes(ctxt, &wire).expect("the wire value serializes");
        let (tuple, _): (BarTuple, usize) =
            bytes.deserialize().expect("the bar's tuple reads it back");
        // Tuples above twelve fields implement neither `PartialEq` nor `Debug`: compare
        // them in two halves.
        let (id, app, summary, body, actions, urgency, transient, resident) = (
            tuple.0, tuple.1, tuple.2, tuple.3, tuple.4, tuple.5, tuple.6, tuple.7,
        );
        assert_eq!(
            (id, app.as_str(), summary.as_str(), body.as_str()),
            (1, "app", "summary", "body")
        );
        assert_eq!(actions, vec![("key".to_string(), "label".to_string())]);
        assert_eq!((urgency, transient, resident), (2, true, false));
        let (entry, name, file, width, height, rgba, timeout, left) = (
            tuple.8, tuple.9, tuple.10, tuple.11, tuple.12, tuple.13, tuple.14, tuple.15,
        );
        assert_eq!(
            (entry.as_str(), name.as_str(), file.as_str()),
            ("entry", "name", "/file")
        );
        assert_eq!(
            (width, height, rgba, timeout, left),
            (3, 4, vec![5; 48], 6, 7)
        );
    }

    #[test]
    fn pixels_and_names_land_in_their_own_fields() {
        let mut body = content("x", Urgency::Critical, 0);
        body.visual = Visual::Pixels(Image {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 4],
        });
        let wire = WireNotification::new(
            &Notification {
                id: 7,
                arrived_ms: 0,
                content: body,
            },
            0,
            true,
        );
        assert_eq!(
            (
                wire.id,
                wire.urgency,
                wire.image_width,
                wire.image_rgba.len()
            ),
            (7, 2, 1, 4)
        );
        assert_eq!(
            (wire.icon_name.as_str(), wire.popup_ms_left),
            ("", u32::MAX)
        );
    }
}
