//! The application id in a unit name of systemd's desktop-environment convention
//! (doc_notification_center.md NC4, doc_session_daemons.md SD8):
//! `app-[<launcher>-]<id>[@<random>].service` and `app-[<launcher>-]<id>-<random>.scope`, the id
//! escaped as systemd escapes it (`\xNN`), so a `-` that is not escaped separates the launcher.
//! Flatpak's `app-flatpak-<id>-<number>.scope` is the same form. The id is the desktop entry's id
//! without its `.desktop` suffix, and it names a file of NC5, so an id outside [`is_valid`] is
//! none at all.

/// The longest id, in bytes: the rule file `<id>.conf` and the writer's temporary name beside it
/// fit within the 255 bytes of `NAME_MAX` (NC5).
pub const MAX_BYTES: usize = 200;

/// Whether `id` is an application id NC5 lets name a file: 1 to [`MAX_BYTES`] bytes of ASCII
/// letters, digits, `.`, `_` and `-`, not beginning with `.` or `-`.
#[must_use]
pub fn is_valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_BYTES
        && !id.starts_with(['.', '-'])
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The application id of `unit`, unescaped; `None` for a unit outside the convention, an empty
/// launcher, an id holding an unescaped `-`, an escape that does not decode, or an id
/// [`is_valid`] refuses.
#[must_use]
pub fn from_unit(unit: &str) -> Option<String> {
    let rest = unit.strip_prefix("app-")?;
    let named = match rest.strip_suffix(".service") {
        Some(service) => service.split_once('@').map_or(service, |(named, _)| named),
        None => {
            let (named, random) = rest.strip_suffix(".scope")?.rsplit_once('-')?;
            if random.is_empty() {
                return None;
            }
            named
        }
    };
    let escaped = match named.split_once('-') {
        Some(("", _)) => return None,
        Some((_launcher, id)) => id,
        None => named,
    };
    if escaped.contains('-') {
        return None;
    }
    let id = unescape(escaped)?;
    is_valid(&id).then_some(id)
}

/// systemd's `\xNN` escapes decoded; `None` when a `\` starts no such escape or the result is
/// not UTF-8.
fn unescape(escaped: &str) -> Option<String> {
    let mut out = Vec::with_capacity(escaped.len());
    let mut rest = escaped.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let (hex, tail) = rest.strip_prefix(b"x")?.split_first_chunk::<2>()?;
        rest = tail;
        let hex = std::str::from_utf8(hex).ok()?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        out.push(u8::from_str_radix(hex, 16).ok()?);
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_convention_s_forms_give_the_id() {
        for (unit, id) in [
            (
                "app-athanor-org.example.App@0123.service",
                "org.example.App",
            ),
            ("app-org.example.App@autostart.service", "org.example.App"),
            ("app-org.example.App.service", "org.example.App"),
            ("app-gnome-org.example.App-1234.scope", "org.example.App"),
            ("app-flatpak-org.example.App-1234.scope", "org.example.App"),
            ("app-org.example.App-1234.scope", "org.example.App"),
            (
                "app-athanor-org.gnome.Totem@1a2b.service",
                "org.gnome.Totem",
            ),
            (r"app-athanor-org.x.My\x2dApp@9.service", "org.x.My-App"),
            (r"app-flatpak-org.x.My\x2dApp-77.scope", "org.x.My-App"),
        ] {
            assert_eq!(from_unit(unit).as_deref(), Some(id), "{unit}");
        }
    }

    #[test]
    fn other_units_and_bad_ids_give_none() {
        let long = format!("app-{}@1.service", "a".repeat(MAX_BYTES + 1));
        for unit in [
            "athanor-bar.service",
            "app.slice",
            "foo.scope",
            "session-3.scope",
            "app-@x.service",
            "app-.service",
            "app-x-.scope",
            "app-x.scope",
            "app--x@1.service",
            "app-athanor-no-instance.service",
            r"app-\x2e\x2e@1.service",
            r"app-\x2e\x2e\x2fx@1.service",
            r"app-a\x2fb@1.service",
            r"app-a\x00b@1.service",
            r"app-a\x2@1.service",
            r"app-a\y20@1.service",
            r"app-\x2dx@1.service",
            r"app-a\xc3@1.service",
            long.as_str(),
        ] {
            assert_eq!(from_unit(unit), None, "{unit}");
        }
        let fits = format!("app-{}@1.service", "a".repeat(MAX_BYTES));
        assert_eq!(from_unit(&fits).map(|id| id.len()), Some(MAX_BYTES));
    }

    #[test]
    fn the_file_rule_refuses_traversal_and_bounds_the_length() {
        for id in [
            "org.example.App",
            "a",
            "a..b",
            "x_y-z",
            &"a".repeat(MAX_BYTES),
        ] {
            assert!(is_valid(id), "{id}");
        }
        for id in [
            "",
            "../x",
            "a/b",
            ".x",
            "-x",
            "a\0b",
            "a b",
            "é",
            &"a".repeat(MAX_BYTES + 1),
        ] {
            assert!(!is_valid(id), "{id:?}");
        }
    }
}
