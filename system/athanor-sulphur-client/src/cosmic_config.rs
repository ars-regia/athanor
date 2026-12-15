//! COSMIC's configuration on disk, read without libcosmic. cosmic-config resolves every
//! key on its own, the user's file first, then the system directories; so do we.

use std::env;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// The largest key read: cosmic-config's records are a few kilobytes at most.
const LIMIT: u64 = 64 * 1024;

/// `<dir>/cosmic` for every directory in `XDG_DATA_DIRS`: the defaults the packages ship.
pub(crate) fn system_dirs() -> Vec<PathBuf> {
    let data = env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty());
    let data = data.as_deref().unwrap_or("/usr/local/share:/usr/share");
    data.split(':')
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("cosmic"))
        .collect()
}

/// `$XDG_CONFIG_HOME/cosmic`, the only directory whose keys change while a session runs.
pub(crate) fn user_dir() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|dir| dir.join("cosmic"))
}

/// The directory of a component's keys under a `cosmic` directory.
pub(crate) fn component(dir: &std::path::Path, component: &str) -> PathBuf {
    versioned(dir, component, 1)
}

/// The directory of a component whose keys are at `version`: COSMIC versions each
/// component on its own (the built themes are `v2`, spike VL-S1).
pub(crate) fn versioned(dir: &std::path::Path, component: &str, version: u32) -> PathBuf {
    dir.join(component).join(format!("v{version}"))
}

/// The first copy of a key, highest directory first; `None` where no directory has one. A
/// copy that cannot be read, is not a regular file, is larger than `LIMIT` or is not UTF-8
/// is an error, not an absence, and so is a directory on the way that cannot be searched: the
/// search stops there rather than read a lower copy that the higher one may override.
pub(crate) fn key(
    dirs: &[PathBuf],
    component_name: &str,
    name: &str,
) -> io::Result<Option<String>> {
    key_at(dirs, component_name, 1, name)
}

/// `key` of a component whose keys are at `version`.
pub(crate) fn key_at(
    dirs: &[PathBuf],
    component_name: &str,
    version: u32,
    name: &str,
) -> io::Result<Option<String>> {
    for dir in dirs {
        let path = versioned(dir, component_name, version).join(name);
        match read(&path) {
            Ok(text) => return Ok(Some(text)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(io::Error::new(
                    err.kind(),
                    format!("{}: {err}", path.display()),
                ))
            }
        }
    }
    Ok(None)
}

/// cosmic-comp's component and its key of the touchpad's override (doc_osd.md OD2, M23).
const COMPOSITOR: &str = "com.system76.CosmicComp";
const TOUCHPAD_OVERRIDE: &str = "input_touchpad_override";
/// cosmic-comp's `TouchpadOverride` values as cosmic-config writes them: `ForceDisable` while
/// the touchpad is off, read from cosmic-comp's strings, so inferred (spike O8); `None`, as
/// upstream cosmic-osd wrote before it left the image (OD17 step 5), while it is not overridden.
const FORCE_DISABLE: &str = "ForceDisable";
const NOT_OVERRIDDEN: &str = "None";

/// The touchpad key in cosmic-comp's session (doc_osd.md OD2, M23): reads cosmic-comp's
/// `input_touchpad_override`, the user's copy first, then each `cosmic` directory of
/// `XDG_DATA_DIRS`, writes the opposite value to the user's copy, as upstream's
/// `cosmic-osd touchpad` did, and returns whether the touchpad is now on. A missing key is not overridden.
pub fn toggle_touchpad_override() -> io::Result<bool> {
    let user = user_dir().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "neither XDG_CONFIG_HOME nor HOME is set",
        )
    })?;
    toggle_in(&user, &system_dirs())
}

/// The directory of the user's copy of the touchpad's override, which a caller confined with
/// Landlock must be granted to write (doc_osd.md OD12); `None` without a configuration home.
pub fn touchpad_override_dir() -> Option<PathBuf> {
    user_dir().map(|user| component(&user, COMPOSITOR))
}

/// [`toggle_touchpad_override`] with the user's and the system's `cosmic` directories.
fn toggle_in(user: &Path, system: &[PathBuf]) -> io::Result<bool> {
    let dirs: Vec<PathBuf> = std::iter::once(user.to_owned())
        .chain(system.iter().cloned())
        .collect();
    let off = key(&dirs, COMPOSITOR, TOUCHPAD_OVERRIDE)?
        .is_some_and(|value| value.trim() == FORCE_DISABLE);
    let path = component(user, COMPOSITOR).join(TOUCHPAD_OVERRIDE);
    write_key(&path, if off { NOT_OVERRIDDEN } else { FORCE_DISABLE })?;
    Ok(off)
}

/// Replaces the user's copy of a key, creating its directory. A rename over a link would
/// replace it with a file: a link the user made, such as a dotfile manager's, is left as it
/// is and the key does nothing.
pub(crate) fn write_key(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::symlink_metadata(path).is_ok_and(|found| found.file_type().is_symlink()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{}: a symbolic link; left as it is", path.display()),
        ));
    }
    athanor_layout::atomic::write_atomically(path, text)
}

/// A key that is not a record, `(name: value, ...)`, of the shape `ron::ser::to_string_pretty`
/// writes or the rig's one-line form.
#[derive(Debug)]
pub(crate) struct NotARecord;

/// One `name: value` of a record: the value's bytes in the text, whitespace excluded.
pub(crate) struct Field<'a> {
    pub name: &'a str,
    pub value: std::ops::Range<usize>,
}

/// A record's fields in order, and where its first one would start.
pub(crate) struct Record<'a> {
    pub fields: Vec<Field<'a>>,
    open: usize,
}

impl Record<'_> {
    /// The raw text of the last field `name` of `text`, the text the record was read from.
    pub(crate) fn value<'t>(&self, text: &'t str, name: &str) -> Option<&'t str> {
        let field = self.fields.iter().rev().find(|field| field.name == name)?;
        text.get(field.value.clone())
    }
}

/// The fields of a record, each as the bytes of its value; the values are not read, so that a
/// writer changes the fields it owns and leaves the others as they are.
pub(crate) fn record(text: &str) -> Result<Record<'_>, NotARecord> {
    let at = |rest: &str| text.len().saturating_sub(rest.len());
    let mut rest = text.trim_start().strip_prefix('(').ok_or(NotARecord)?;
    let open = at(rest);
    let mut fields = Vec::new();
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix(')') {
            return match after.trim().is_empty() {
                true => Ok(Record { fields, open }),
                false => Err(NotARecord),
            };
        }
        let (name, after) = rest.split_once(':').ok_or(NotARecord)?;
        let after = after.trim_start();
        let start = at(after);
        let end = match after.strip_prefix('"') {
            Some(quoted) => at(string(quoted)?.1),
            None => {
                let value = after.get(..after.len().saturating_sub(skip(after).len()));
                start.saturating_add(value.unwrap_or("").trim_end().len())
            }
        };
        fields.push(Field {
            name: name.trim(),
            value: start..end,
        });
        let after = text.get(end..).unwrap_or("").trim_start();
        rest = after.strip_prefix(',').unwrap_or(after);
        if rest.len() == after.len() && !after.starts_with(')') {
            return Err(NotARecord);
        }
    }
}

/// A quoted string after its opening quote, whose only escapes are `\"` and `\\`, and the
/// text after its closing quote.
pub(crate) fn string(text: &str) -> Result<(String, &str), NotARecord> {
    let mut value = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Ok((value, chars.as_str())),
            '\\' => match chars.next() {
                Some(escaped @ ('"' | '\\')) => value.push(escaped),
                _ => return Err(NotARecord),
            },
            c => value.push(c),
        }
    }
    Err(NotARecord)
}

/// The text after an unquoted value (`None`, `Some("...")`, an integer): up to the next
/// comma or closing parenthesis of the record outside a string.
fn skip(text: &str) -> &str {
    let (mut depth, mut quoted, mut escaped) = (0usize, false, false);
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            _ if quoted => {}
            '(' => depth = depth.saturating_add(1),
            ')' if depth == 0 => return text.get(at..).unwrap_or(""),
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => return text.get(at..).unwrap_or(""),
            _ => {}
        }
    }
    ""
}

/// `text` with the value of each `(name, value)` replaced, and a field appended for each name
/// the record lacks; the other fields keep their bytes. `defaults` are appended only where the
/// record lacks the name. All values are in the record's syntax.
fn set_fields(
    text: &str,
    record: &Record,
    values: &[(&str, String)],
    defaults: &[(&str, String)],
) -> String {
    let mut edits = Vec::new();
    let mut added = Vec::new();
    for (name, value) in values {
        match record.fields.iter().rev().find(|field| field.name == *name) {
            Some(field) => edits.push((field.value.clone(), value.clone())),
            None => added.push(format!("{name}: {value}")),
        }
    }
    for (name, value) in defaults {
        if !record.fields.iter().any(|field| field.name == *name)
            && !values.iter().any(|(set, _)| set == name)
        {
            added.push(format!("{name}: {value}"));
        }
    }
    if !added.is_empty() {
        let separator = if text.contains('\n') { ",\n    " } else { ", " };
        let at = record
            .fields
            .last()
            .map_or(record.open, |last| last.value.end);
        let lead = if record.fields.is_empty() {
            ""
        } else {
            separator
        };
        edits.push((at..at, format!("{lead}{}", added.join(separator))));
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::new();
    let mut cursor = 0;
    for (range, value) in &edits {
        out.push_str(text.get(cursor..range.start).unwrap_or(""));
        out.push_str(value);
        cursor = range.end;
    }
    out.push_str(text.get(cursor..).unwrap_or(""));
    out
}

/// Rewrites the fields `values` of a key's record in the user's copy at `path`, from the copy
/// `dirs` give (the user's, else the system's), else from `fresh`. Every other field of the
/// record is kept as it is, and a field of `fresh` that the record lacks is added with
/// `fresh`'s value, so that a reader that needs every field, as athanor-sulphur's does, takes
/// the result. A record that names a field twice is refused, as that reader refuses it. Not locked: a writer that reads the copy between this one's read
/// and rename loses its change.
pub(crate) fn update_record(
    dirs: &[PathBuf],
    path: Option<&Path>,
    component_name: &str,
    name: &str,
    fresh: &str,
    values: &[(&str, String)],
) -> io::Result<()> {
    let path = path.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "neither XDG_CONFIG_HOME nor HOME is set",
        )
    })?;
    let current = key(dirs, component_name, name)?;
    let text = current.as_deref().unwrap_or(fresh);
    let parsed = record(text).map_err(|NotARecord| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{name} is not a cosmic-config record"),
        )
    })?;
    let duplicate = parsed.fields.iter().enumerate().any(|(at, field)| {
        parsed
            .fields
            .iter()
            .skip(at.saturating_add(1))
            .any(|other| other.name == field.name)
    });
    if duplicate {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{name} names a field twice"),
        ));
    }
    let defaults: Vec<(&str, String)> = record(fresh).map_or_else(
        |NotARecord| Vec::new(),
        |fields| {
            fields
                .fields
                .iter()
                .filter_map(|field| Some((field.name, fresh.get(field.value.clone())?.to_owned())))
                .collect()
        },
    );
    write_key(path, &set_fields(text, &parsed, values, &defaults))
}

fn read(path: &Path) -> io::Result<String> {
    read_limited(path, LIMIT)
}

/// A regular file of at most `limit` bytes of UTF-8, opened without blocking, so that a FIFO
/// or a device never hangs the client.
pub(crate) fn read_limited(path: &Path, limit: u64) -> io::Result<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOCTTY)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut text = String::new();
    file.take(limit.saturating_add(1))
        .read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("larger than {limit} bytes"),
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The touchpad key in cosmic-comp's session turns a missing override into the off value
    /// and back, and reads the user's copy before the system's (doc_osd.md acceptance item 20).
    #[test]
    fn the_touchpad_override_toggles_from_the_users_copy_first() {
        let root =
            std::env::temp_dir().join(format!("athanor-touchpad-override-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let (user, system) = (root.join("config/cosmic"), root.join("data/cosmic"));
        let user_key = component(&user, COMPOSITOR).join(TOUCHPAD_OVERRIDE);
        let read = |path: &Path| std::fs::read_to_string(path).expect("the user's copy");
        let system_dirs = [system.clone()];
        assert!(
            !toggle_in(&user, &system_dirs).expect("toggle"),
            "a missing key: off"
        );
        assert_eq!(read(&user_key), FORCE_DISABLE);
        assert!(
            toggle_in(&user, &system_dirs).expect("toggle"),
            "and on again"
        );
        assert_eq!(read(&user_key), NOT_OVERRIDDEN);
        // The system's copy says off; the user's, read first, says not overridden.
        let system_key = component(&system, COMPOSITOR).join(TOUCHPAD_OVERRIDE);
        std::fs::create_dir_all(system_key.parent().expect("parent")).expect("system");
        std::fs::write(&system_key, FORCE_DISABLE).expect("system key");
        assert!(
            !toggle_in(&user, &system_dirs).expect("toggle"),
            "the user's copy wins"
        );
        std::fs::remove_file(&user_key).expect("remove the user's copy");
        assert!(
            toggle_in(&user, &system_dirs).expect("toggle"),
            "the system's copy, off"
        );
        assert_eq!(read(&user_key), NOT_OVERRIDDEN);
        // A user's copy that is a link is neither followed for the write nor replaced.
        let target = root.join("dotfiles-override");
        std::fs::write(&target, NOT_OVERRIDDEN).expect("target");
        std::fs::remove_file(&user_key).expect("remove the user's copy");
        std::os::unix::fs::symlink(&target, &user_key).expect("link");
        assert!(toggle_in(&user, &system_dirs).is_err(), "a link is refused");
        let kept = std::fs::symlink_metadata(&user_key).expect("link");
        assert!(kept.file_type().is_symlink(), "the link is kept");
        assert_eq!(read(&target), NOT_OVERRIDDEN);
        std::fs::remove_dir_all(&root).ok();
    }

    /// Only a missing copy lets a lower directory answer; any other failure is the caller's.
    #[test]
    fn only_a_missing_copy_is_absent() {
        let root = std::env::temp_dir().join(format!("athanor-cosmic-key-{}", std::process::id()));
        let (user, system) = (root.join("user"), root.join("system"));
        let at = |dir: &Path| component(dir, "c").join("k");
        std::fs::create_dir_all(at(&system).parent().expect("parent")).expect("system");
        std::fs::write(at(&system), "system").expect("system key");
        let dirs = [user.clone(), system];
        assert_eq!(
            key(&dirs, "c", "k").expect("system copy").as_deref(),
            Some("system")
        );
        assert_eq!(key(&dirs, "c", "none").expect("no copy"), None);
        std::fs::create_dir_all(at(&user)).expect("a directory where the key is");
        assert!(key(&dirs, "c", "k").is_err(), "a directory");
        std::fs::remove_dir(at(&user)).expect("remove");
        let made = std::process::Command::new("mkfifo")
            .arg(at(&user))
            .status()
            .expect("mkfifo");
        assert!(made.success(), "mkfifo");
        assert!(
            key(&dirs, "c", "k").is_err(),
            "a FIFO, refused without blocking"
        );
        std::fs::remove_file(at(&user)).expect("remove");
        std::fs::write(at(&user), vec![b' '; LIMIT as usize + 1]).expect("large");
        assert!(key(&dirs, "c", "k").is_err(), "too large");
        std::fs::write(at(&user), [0xff, 0xfe]).expect("not UTF-8");
        assert!(key(&dirs, "c", "k").is_err(), "not UTF-8");
        std::fs::write(at(&user), "user").expect("user key");
        assert_eq!(
            key(&dirs, "c", "k").expect("user copy").as_deref(),
            Some("user")
        );
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
