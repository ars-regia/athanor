//! The GVariant values the appearance keys take, in GVariant's serialization (normal form,
//! little-endian): read from a dconf database or a compiled schema, and the change set dconf's
//! writer takes (`ca.desrt.dconf.Writer.Change`, `a{smv}`). Only strings, booleans, doubles and
//! unsigned integers: a value of any other type reads as absent. The bytes read are untrusted.

/// One value of a key.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// A string, `s`.
    Text(String),
    /// A boolean, `b`.
    Flag(bool),
    /// A double, `d`.
    Number(f64),
    /// An unsigned integer, `u`.
    Whole(u32),
}

impl Value {
    /// The value's GVariant type.
    pub fn kind(&self) -> u8 {
        match self {
            Value::Text(_) => b's',
            Value::Flag(_) => b'b',
            Value::Number(_) => b'd',
            Value::Whole(_) => b'u',
        }
    }

    /// The value serialized alone, as GVariant lays it out at an aligned start.
    fn bytes(&self) -> Vec<u8> {
        match self {
            Value::Text(text) => text.bytes().chain([0]).collect(),
            Value::Flag(flag) => vec![u8::from(*flag)],
            Value::Number(number) => number.to_le_bytes().to_vec(),
            Value::Whole(number) => number.to_le_bytes().to_vec(),
        }
    }
}

/// The value of type `kind` whose serialization is `data`; `None` when it is not one.
fn decode(kind: u8, data: &[u8]) -> Option<Value> {
    match (kind, data) {
        (b's', [text @ .., 0]) if !text.contains(&0) => std::str::from_utf8(text)
            .ok()
            .map(|text| Value::Text(text.to_owned())),
        (b'b', [flag @ (0 | 1)]) => Some(Value::Flag(*flag == 1)),
        (b'd', _) => Some(Value::Number(f64::from_le_bytes(data.try_into().ok()?))),
        (b'u', _) => Some(Value::Whole(u32::from_le_bytes(data.try_into().ok()?))),
        _ => None,
    }
}

/// A variant (`v`): the child's type, after the last NUL, and its serialization before it.
fn split_variant(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let nul = data.iter().rposition(|byte| *byte == 0)?;
    Some((data.get(..nul)?, data.get(nul.checked_add(1)?..)?))
}

/// The value a variant holds, as a dconf database stores each key's.
pub fn from_variant(data: &[u8]) -> Option<Value> {
    match split_variant(data)? {
        (child, [kind]) => decode(*kind, child),
        _ => None,
    }
}

/// The size of each framing offset in a container of `size` bytes.
fn offset_size(size: usize) -> usize {
    match size {
        0 => 0,
        1..=0xff => 1,
        0x100..=0xffff => 2,
        0x1_0000..=0xffff_ffff => 4,
        _ => 8,
    }
}

/// The little-endian offset of `width` bytes at the end of `data`.
fn last_offset(data: &[u8], width: usize) -> Option<usize> {
    let bytes = data.get(data.len().checked_sub(width)?..)?;
    let value = bytes.iter().rev().try_fold(0u64, |value, byte| {
        value.checked_mul(256)?.checked_add(u64::from(*byte))
    })?;
    usize::try_from(value).ok()
}

/// The default value of a key of a compiled schema: the first member of the tuple the key's
/// variant holds, which `glib-compile-schemas` writes with the vendor overrides applied, followed
/// by the key's optional extensions (translation, choices, range, per-desktop defaults).
pub fn schema_default(data: &[u8]) -> Option<Value> {
    let (tuple, kind) = split_variant(data)?;
    let (member, rest) = match kind {
        [b'(', member, rest @ ..] => (*member, rest),
        _ => return None,
    };
    let bytes = match (member, rest) {
        // The only member: the whole tuple.
        (_, b")") => tuple,
        // A string followed by other members ends where the last framing offset says.
        (b's', _) => tuple.get(..last_offset(tuple, offset_size(tuple.len()))?)?,
        (b'b', _) => tuple.get(..1)?,
        (b'd', _) => tuple.get(..8)?,
        (b'u', _) => tuple.get(..4)?,
        _ => return None,
    };
    decode(member, bytes)
}

/// The string a variant holds: a compiled schema's `.path`.
pub fn string(data: &[u8]) -> Option<String> {
    match from_variant(data)? {
        Value::Text(text) => Some(text),
        _ => None,
    }
}

/// Pads `buffer` with zeros to a multiple of eight, the alignment of a variant.
fn align8(buffer: &mut Vec<u8>) {
    while buffer.len().checked_rem(8) != Some(0) {
        buffer.push(0);
    }
}

/// Appends the framing offsets `ends` to `body`, each as wide as the whole container needs.
fn frame(mut body: Vec<u8>, ends: &[usize]) -> Vec<u8> {
    let width = [1usize, 2, 4, 8]
        .into_iter()
        .find(|width| {
            let total = ends
                .len()
                .checked_mul(*width)
                .and_then(|offsets| offsets.checked_add(body.len()));
            total.is_some_and(|total| offset_size(total) <= *width)
        })
        .unwrap_or(8);
    for end in ends {
        let bytes = (*end as u64).to_le_bytes();
        body.extend(bytes.iter().take(width));
    }
    body
}

/// dconf's change set, `a{smv}`: each key's new value, or `None` to reset it, as
/// `dconf_changeset_serialise` writes it.
pub fn changeset(changes: &[(&str, Option<&Value>)]) -> Vec<u8> {
    let mut array = Vec::new();
    let mut ends = Vec::new();
    for (key, value) in changes {
        // `{smv}`: the key, the maybe aligned as a variant, and the key's end framed last.
        let mut entry: Vec<u8> = key.bytes().chain([0]).collect();
        let key_end = entry.len();
        align8(&mut entry);
        if let Some(value) = value {
            entry.extend(value.bytes());
            entry.extend([0, value.kind()]);
            // A maybe of a variable-size type marks `Just` with a trailing zero.
            entry.push(0);
        }
        align8(&mut array);
        array.extend(frame(entry, &[key_end]));
        ends.push(array.len());
    }
    frame(array, &ends)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes `dconf write` sent on a private bus (dconf 51.0, 2026-12-14).
    #[test]
    fn the_change_set_is_dconfs_own() {
        let key = "/org/gnome/desktop/interface/color-scheme";
        let mut expected: Vec<u8> = key.bytes().chain([0; 7]).collect();
        expected.extend(b"prefer-dark\0\0s\0\x2a\x40");
        let dark = Value::Text("prefer-dark".into());
        assert_eq!(changeset(&[(key, Some(&dark))]), expected);
        assert_eq!(
            changeset(&[("/org/x/b", Some(&Value::Flag(true)))]),
            b"/org/x/b\0\0\0\0\0\0\0\0\x01\0b\0\x09\x15"
        );
        assert_eq!(
            changeset(&[("/org/x/b", None)]),
            b"/org/x/b\0\0\0\0\0\0\0\0\x09\x11"
        );
    }

    #[test]
    fn a_variant_reads_its_value_and_nothing_else() {
        assert_eq!(from_variant(b"dark\0\0s"), Some(Value::Text("dark".into())));
        assert_eq!(from_variant(b"\x01\0b"), Some(Value::Flag(true)));
        let mut double = 1.5f64.to_le_bytes().to_vec();
        double.extend(b"\0d");
        assert_eq!(from_variant(&double), Some(Value::Number(1.5)));
        let whole = from_variant(b"\x2c\x01\0\0\0u");
        assert_eq!(whole, Some(Value::Whole(300)));
        for bad in [
            &b""[..],
            b"\0",
            b"dark\0s",
            b"\x02\0b",
            b"\x01\x01\0b",
            b"1\0d",
            b"1\0u",
            b"x\0\0as",
        ] {
            assert_eq!(from_variant(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_schema_default_is_the_tuples_first_member() {
        // `('default',)` alone, then followed by a member, framed by the string's end.
        assert_eq!(
            schema_default(b"default\0\0(s)"),
            Some(Value::Text("default".into()))
        );
        assert_eq!(
            schema_default(b"blue\0\0\0\0\x01\0\0\0\x05\0\0\0\x05\0(s(yu))"),
            Some(Value::Text("blue".into()))
        );
        assert_eq!(schema_default(b"\x01\0(b)"), Some(Value::Flag(true)));
        assert_eq!(schema_default(b"\0\0(as)"), None);
    }
}
