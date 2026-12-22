//! The hints of `Notify` the daemon honours; every other hint is skipped without being
//! decoded into memory. A hint of the wrong type is ignored, as if it were absent, but an
//! integer `transient` counts.

use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;

use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use zbus::{OwnedVariant, Signature, Type};

use crate::icon::{self, Icon};
use crate::image::{self, Image, Raw};

/// The hints of one `Notify` call that the daemon reads, decoded from its `a{sv}`. When
/// `urgency`, `transient`, `resident` or `desktop-entry` appears more than once, the last
/// occurrence wins, even a mistyped or refused one. For each picture, the first value accepted
/// under the newest of its names wins, and a refused one never replaces an accepted one.
#[derive(Debug, Default, PartialEq)]
pub struct Hints {
    /// The `urgency` byte as sent, when it is a `y`; [`crate::store::Urgency::from_hint`]
    /// maps it.
    pub urgency: Option<u8>,
    /// The `transient` hint: a true `b`, or an integer other than 0, as `notify-send -h
    /// int:transient:1` sends it, since a transient text is never written to disk (NC3).
    /// `false` when absent or of any other type.
    pub transient: bool,
    /// The `resident` boolean; `false` when absent or not a `b`.
    pub resident: bool,
    /// The `desktop-entry` string, kept only when it is 1 to 255 ASCII letters, digits, `-`,
    /// `_` or `.`, not starting with `.` and with no `..`
    /// (`athanor_layout::favorites::is_desktop_id_stem`). Declared by the sender: never proof of who
    /// sent the notification.
    pub desktop_entry: Option<String>,
    /// From `image-data`, else `image_data` (1.1), else `icon_data` (1.0).
    pub image: Option<Image>,
    /// From `image-path`, else `image_path` (1.1).
    pub image_path: Option<Icon>,
}

impl Type for Hints {
    const SIGNATURE: &'static Signature = <HashMap<String, OwnedVariant> as Type>::SIGNATURE;
}

impl<'de> Deserialize<'de> for Hints {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Hints, D::Error> {
        deserializer.deserialize_map(HintsVisitor)
    }
}

/// The `(iiibiiay)` of `image-data`, borrowed from the message: width, height, rowstride,
/// has alpha, bits per sample, channels, pixels.
type ImageData<'a> = (i32, i32, i32, bool, i32, i32, &'a [u8]);

/// Walks the `a{sv}` of the hints, keeping the keys [`Hints`] reads.
struct HintsVisitor;

impl<'de> Visitor<'de> for HintsVisitor {
    type Value = Hints;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the hints of Notify, a{sv}")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Hints, A::Error> {
        let mut hints = Hints::default();
        // Lower rank wins: the name of the newest specification first.
        let mut image: Option<(u8, Image)> = None;
        let mut image_path: Option<(u8, Icon)> = None;
        while let Some(key) = map.next_key::<&str>()? {
            match key {
                "urgency" => hints.urgency = map.next_value::<Hint<u8>>()?.0,
                "transient" => hints.transient = map.next_value::<Flag>()?.0,
                "resident" => hints.resident = map.next_value::<Hint<bool>>()?.0.unwrap_or(false),
                "desktop-entry" => {
                    hints.desktop_entry = map
                        .next_value::<Hint<&str>>()?
                        .0
                        .filter(|id| athanor_layout::favorites::is_desktop_id_stem(id))
                        .map(str::to_owned);
                }
                "image-data" | "image_data" | "icon_data" => {
                    let rank = match key {
                        "image-data" => 0,
                        "image_data" => 1,
                        _ => 2,
                    };
                    let found = map.next_value::<Hint<ImageData<'de>>>()?.0.and_then(
                        |(width, height, rowstride, has_alpha, bits_per_sample, channels, data)| {
                            image::accept(&Raw {
                                width,
                                height,
                                rowstride,
                                has_alpha,
                                bits_per_sample,
                                channels,
                                data,
                            })
                        },
                    );
                    if let Some(found) = found {
                        if image.as_ref().is_none_or(|(best, _)| rank < *best) {
                            image = Some((rank, found));
                        }
                    }
                }
                "image-path" | "image_path" => {
                    let rank = u8::from(key == "image_path");
                    if let Some(found) = map.next_value::<Hint<&str>>()?.0.and_then(icon::parse) {
                        if image_path.as_ref().is_none_or(|(best, _)| rank < *best) {
                            image_path = Some((rank, found));
                        }
                    }
                }
                _ => {
                    map.next_value::<Skip>()?;
                }
            }
        }
        hints.image = image.map(|(_, image)| image);
        hints.image_path = image_path.map(|(_, icon)| icon);
        Ok(hints)
    }
}

/// One variant: `Some` when it holds a `T`, `None` (skipped, not decoded) otherwise.
struct Hint<T>(Option<T>);

impl<'de, T: Deserialize<'de> + Type> Deserialize<'de> for Hint<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Hint<T>, D::Error> {
        deserializer.deserialize_seq(HintVisitor(PhantomData))
    }
}

/// One variant read as a flag: whether it holds true or an integer other than 0.
struct Flag(bool);

impl<'de> Deserialize<'de> for Flag {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Flag, D::Error> {
        deserializer.deserialize_seq(FlagVisitor)
    }
}

/// Reads a variant's signature first, and its value as the boolean or the integer it names.
struct FlagVisitor;

impl<'de> Visitor<'de> for FlagVisitor {
    type Value = Flag;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a variant")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Flag, A::Error> {
        let signature: Signature = seq
            .next_element()?
            .ok_or_else(|| de::Error::invalid_length(0, &self))?;
        let set = match signature {
            Signature::Bool => seq.next_element::<bool>()?,
            Signature::U8 => seq.next_element::<u8>()?.map(|n| n != 0),
            Signature::I16 => seq.next_element::<i16>()?.map(|n| n != 0),
            Signature::U16 => seq.next_element::<u16>()?.map(|n| n != 0),
            Signature::I32 => seq.next_element::<i32>()?.map(|n| n != 0),
            Signature::U32 => seq.next_element::<u32>()?.map(|n| n != 0),
            Signature::I64 => seq.next_element::<i64>()?.map(|n| n != 0),
            Signature::U64 => seq.next_element::<u64>()?.map(|n| n != 0),
            _ => {
                seq.next_element::<IgnoredAny>()?;
                None
            }
        };
        Ok(Flag(set.unwrap_or(false)))
    }
}

/// A hint the daemon does not read: its signature and value are walked, never stored.
struct Skip;

impl<'de> Deserialize<'de> for Skip {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Skip, D::Error> {
        deserializer.deserialize_seq(SkipVisitor)
    }
}

/// Walks a variant's signature and value with `IgnoredAny`, keeping neither.
struct SkipVisitor;

impl<'de> Visitor<'de> for SkipVisitor {
    type Value = Skip;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a variant")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Skip, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Skip)
    }
}

/// Reads a variant's signature first, and its value only when the signature is `T`'s.
struct HintVisitor<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de> + Type> Visitor<'de> for HintVisitor<T> {
    type Value = Hint<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a variant")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Hint<T>, A::Error> {
        let signature: Signature = seq
            .next_element()?
            .ok_or_else(|| de::Error::invalid_length(0, &self))?;
        if signature == *T::SIGNATURE {
            Ok(Hint(seq.next_element::<T>()?))
        } else {
            seq.next_element::<IgnoredAny>()?;
            Ok(Hint(None))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::wire::serialized::Context;
    use zbus::wire::{to_bytes, LE};
    use zbus::Variant;

    fn decode(map: HashMap<&str, Variant<'_>>) -> Hints {
        let encoded = to_bytes(Context::new(LE, 0), &map).expect("encode");
        encoded.deserialize::<Hints>().expect("decode").0
    }

    fn image_value(width: i32, height: i32, rowstride: i32, data: Vec<u8>) -> Variant<'static> {
        Variant::new((width, height, rowstride, false, 8i32, 3i32, data))
    }

    #[test]
    fn known_hints_are_read() {
        let hints = decode(HashMap::from([
            ("urgency", Variant::U8(2)),
            ("transient", Variant::Bool(true)),
            ("desktop-entry", Variant::from("org.gnome.Nautilus")),
            ("image-path", Variant::from("file:///a.png")),
            ("image-data", image_value(2, 2, 8, vec![0; 14])),
        ]));
        assert_eq!(hints.urgency, Some(2));
        assert!(hints.transient && !hints.resident);
        assert_eq!(hints.desktop_entry.as_deref(), Some("org.gnome.Nautilus"));
        assert_eq!(hints.image_path, Some(Icon::File("/a.png".into())));
        assert_eq!(hints.image.map(|i| (i.width, i.height)), Some((2, 2)));
    }

    #[test]
    fn transient_is_a_true_boolean_or_an_integer_other_than_0() {
        for (value, transient) in [
            (Variant::Bool(true), true),
            (Variant::Bool(false), false),
            (Variant::U8(1), true),
            (Variant::U8(0), false),
            (Variant::I16(-1), true),
            (Variant::U16(1), true),
            (Variant::I32(1), true),
            (Variant::I32(0), false),
            (Variant::U32(256), true),
            (Variant::I64(1 << 32), true),
            (Variant::U64(1 << 32), true),
            (Variant::from("1"), false),
            (Variant::F64(1.0), false),
        ] {
            let sent = format!("{value:?}");
            // The hint after it is still read.
            let hints = decode(HashMap::from([
                ("transient", value),
                ("urgency", Variant::U8(2)),
            ]));
            assert_eq!(hints.transient, transient, "{sent}");
            assert_eq!(hints.urgency, Some(2), "{sent}");
        }
    }

    #[test]
    fn a_hint_of_the_wrong_type_is_ignored_not_an_error() {
        let hints = decode(HashMap::from([
            ("urgency", Variant::U32(2)),
            (
                "image-data",
                Variant::new((2i32, 2i32, 8i32, false, 8i32, 3i32)),
            ),
            ("desktop-entry", Variant::from("../evil")),
        ]));
        assert_eq!(hints, Hints::default());
    }

    #[test]
    fn a_desktop_entry_that_is_not_a_desktop_id_is_dropped() {
        let long = "a".repeat(256);
        for bad in [".", "..", ".hidden", "a b", "caf\u{e9}", "", long.as_str()] {
            let hints = decode(HashMap::from([("desktop-entry", Variant::from(bad))]));
            assert_eq!(hints.desktop_entry, None, "{bad:?}");
        }
    }

    #[test]
    fn the_newest_image_name_wins_and_a_bad_image_falls_back() {
        let hints = decode(HashMap::from([
            ("icon_data", image_value(1, 1, 3, vec![0; 3])),
            ("image-data", image_value(2, 2, 8, vec![0; 13])), // wrong length: refused
            ("image_data", image_value(2, 2, 8, vec![0; 14])),
        ]));
        assert_eq!(
            hints.image.map(|i| i.width),
            Some(2),
            "image_data, since image-data was refused"
        );
    }

    #[test]
    fn a_large_unknown_hint_is_skipped() {
        let hints = decode(HashMap::from([
            ("x-huge", Variant::new(vec![7u8; 256 * 1024])),
            ("resident", Variant::Bool(true)),
        ]));
        assert!(hints.resident);
    }
}
