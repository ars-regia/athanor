//! The keyboard layouts and repeat of `keyboard.toml` of the preference store (ADR-0150 point
//! 2; doc_own_stack.md OS5, decision 27; doc_languages.md LN9), read at start and after each
//! change. Of more than four layouts the first four apply; a file that is not TOML, of another
//! schema, or whose keymap does not compile leaves the last good keymap. The file's reader,
//! `read`, its watch, `Watch`, and the configuration root, `root`, serve the other files of
//! the store too.

use crate::state::State;
use nix::errno::Errno;
use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify, WatchDescriptor};
use smithay::input::keyboard::XkbConfig;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};
use std::ffi::OsString;
use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;
use toml::Value;

/// The file, under the configuration root: the keyboard's own directory of the store
/// (`athanor_sulphur_client::keyboard::DIR`).
const RELATIVE: &str = "athanor/sulphur/keyboard/keyboard.toml";

/// The largest file read: a file of seven short keys is far below it.
const LIMIT: u64 = 64 * 1024;

/// LN9's bound on the layouts of one keymap.
const MAX_LAYOUTS: usize = 4;

/// The settings of one `keyboard.toml`.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub rules: String,
    pub model: String,
    pub layout: String,
    pub variant: String,
    pub options: Option<String>,
    pub repeat_delay: i32,
    pub repeat_rate: i32,
}

/// Why a file is not applied.
#[derive(Debug)]
pub enum Refused {
    /// Not TOML, or of another schema.
    Malformed(String),
    NotAFile,
    TooLarge,
    Read(io::Error),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(reason) => write!(f, "{reason}"),
            Self::NotAFile => write!(f, "not a regular file"),
            Self::TooLarge => write!(f, "larger than {LIMIT} bytes"),
            Self::Read(error) => write!(f, "unreadable: {error}"),
        }
    }
}

/// The file, under the configuration root.
pub fn path() -> Option<PathBuf> {
    Some(root()?.join(RELATIVE))
}

/// The configuration root: `$XDG_CONFIG_HOME` when it is absolute, else `$HOME/.config`.
pub(crate) fn root() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
}

/// Reads `keyboard.toml` with `toml`, against the fixture the client reads too
/// (`athanor_sulphur_client::keyboard`, ADR-0150 point 4): `rules`, `model`, `layout`,
/// `variant` and `options`, strings, `options` empty for none, and `repeat_delay` and
/// `repeat_rate`, integers from 0 to `i32::MAX`. An absent key takes its default, the empty
/// string or cosmic-comp's repeat, 600 ms and 25 per second; a key of another type, out of
/// range or with a NUL, and an unknown key, are skipped with their reason and the rest
/// applies. Of more than four layouts the first four are kept, each with its variant.
/// A file that is not TOML, or of another schema, is refused whole.
pub fn parse(text: &str) -> Result<(Settings, Vec<String>), Refused> {
    let table = crate::input_settings::table(text).map_err(Refused::Malformed)?;
    let mut settings = Settings {
        rules: String::new(),
        model: String::new(),
        layout: String::new(),
        variant: String::new(),
        options: None,
        repeat_delay: 600,
        repeat_rate: 25,
    };
    let mut skipped = Vec::new();
    for (name, value) in table {
        // xkbcommon panics on a NUL in a name, and truncates `options` at one.
        if value.as_str().is_some_and(|text| text.contains('\0')) {
            skipped.push(format!("{name}: a NUL"));
            continue;
        }
        let slot = match name.as_str() {
            "rules" => &mut settings.rules,
            "model" => &mut settings.model,
            "layout" => &mut settings.layout,
            "variant" => &mut settings.variant,
            "options" => {
                match value {
                    Value::String(options) => {
                        settings.options = Some(options).filter(|options| !options.is_empty())
                    }
                    other => skipped.push(format!("options: a {}, not a string", other.type_str())),
                }
                continue;
            }
            "repeat_delay" | "repeat_rate" => {
                let repeat = match name.as_str() {
                    "repeat_delay" => &mut settings.repeat_delay,
                    _ => &mut settings.repeat_rate,
                };
                match value.as_integer().map(i32::try_from) {
                    Some(Ok(value)) if value >= 0 => *repeat = value,
                    _ => skipped.push(format!("{name}: {value} is not from 0 to {}", i32::MAX)),
                }
                continue;
            }
            _ => {
                skipped.push(format!("{name}: unknown key"));
                continue;
            }
        };
        match value {
            Value::String(text) => *slot = text,
            other => skipped.push(format!("{name}: a {}, not a string", other.type_str())),
        }
    }
    let count = settings.layout.split(',').count();
    if count > MAX_LAYOUTS {
        skipped.push(format!("{count} layouts: the first {MAX_LAYOUTS} are kept"));
        let first = |list: &str| {
            list.split(',')
                .take(MAX_LAYOUTS)
                .collect::<Vec<_>>()
                .join(",")
        };
        settings.layout = first(&settings.layout);
        settings.variant = first(&settings.variant);
    }
    Ok((settings, skipped))
}

/// Reads `path` without blocking: a FIFO, a device or a file larger than `LIMIT` is refused,
/// so a file system a client controls never stalls the event loop. `None` when it does not
/// exist.
pub(crate) fn read(path: &Path) -> Result<Option<String>, Refused> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Refused::Read(error)),
    };
    let metadata = file.metadata().map_err(Refused::Read)?;
    if !metadata.is_file() {
        return Err(Refused::NotAFile);
    }
    let mut text = String::new();
    file.take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(Refused::Read)?;
    if text.len() as u64 > LIMIT {
        return Err(Refused::TooLarge);
    }
    Ok(Some(text))
}

/// How many links are followed on the way to a path.
const LINKS: u8 = 8;

/// `path`, then `path` with its first link followed, and so on: each is a way a change can
/// come, a link in the middle of a chain or one left dangling included, and the last is where
/// the path leads. A `..` is left for the kernel: only it knows what stands before one.
fn ways(path: &Path) -> Vec<PathBuf> {
    let mut ways = vec![path.to_path_buf()];
    for _ in 0..LINKS {
        let Some(way) = ways.last() else { break };
        let places: Vec<_> = way.ancestors().collect();
        let link = places
            .into_iter()
            .rev()
            .find_map(|place| Some((place, std::fs::read_link(place).ok()?)));
        let Some((link, to)) = link else { break };
        // Part by part: a path that ends in a slash reads no link, and a join of nothing or a
        // target written with one would end it so.
        let mut next = link.parent().unwrap_or(link).to_path_buf();
        next.extend(&to);
        next.extend(way.strip_prefix(link).unwrap_or(way));
        // A loop of links: every way it has is here.
        if ways.contains(&next) {
            break;
        }
        ways.push(next);
    }
    ways
}

/// The inotify watch of the file's directory, while it exists, and of every ancestor of the
/// directory, along every way to it (`ways`); the compositor creates nothing.
pub struct Watch {
    pub(crate) inotify: Inotify,
    /// The directory that holds the file, and the file's name in it.
    dir: PathBuf,
    name: OsString,
    /// The directory's own watch.
    watched: Option<WatchDescriptor>,
    /// Each ancestor's watch and the name it holds on the way to the directory. A removed
    /// directory sends its own end only when the last reference to it goes, which a process
    /// that holds it open, or a child forked while it was open and not yet executed, delays,
    /// and a component above the parent sends nothing to the watches below it; the ancestor
    /// sees the name go at once.
    ancestors: Vec<(WatchDescriptor, OsString)>,
}

/// What the file's own directory is watched for.
fn dir_events() -> AddWatchFlags {
    AddWatchFlags::IN_CLOSE_WRITE
        | AddWatchFlags::IN_MOVED_TO
        | AddWatchFlags::IN_CREATE
        | AddWatchFlags::IN_DELETE
        | AddWatchFlags::IN_MOVED_FROM
        | AddWatchFlags::IN_DELETE_SELF
        | AddWatchFlags::IN_MOVE_SELF
        | AddWatchFlags::IN_ONLYDIR
}

/// What an ancestor is watched for: an entry appearing, going or replaced, or the ancestor
/// itself renamed.
fn ancestor_events() -> AddWatchFlags {
    AddWatchFlags::IN_CREATE
        | AddWatchFlags::IN_DELETE
        | AddWatchFlags::IN_MOVED_FROM
        | AddWatchFlags::IN_MOVED_TO
        | AddWatchFlags::IN_MOVE_SELF
        | AddWatchFlags::IN_ONLYDIR
}

impl Watch {
    /// Watches the directory of `file` and its ancestors.
    pub fn new(file: &Path) -> nix::Result<Self> {
        let dir = file.parent().ok_or(Errno::EINVAL)?.to_path_buf();
        let name = file.file_name().ok_or(Errno::EINVAL)?.to_os_string();
        let inotify = Inotify::init(InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC)?;
        let mut watch = Self {
            inotify,
            dir,
            name,
            watched: None,
            ancestors: Vec::new(),
        };
        watch.arm()?;
        Ok(watch)
    }

    /// The nearest existing place on the way to the directory.
    fn nearest(&self) -> Option<PathBuf> {
        ways(&self.dir)
            .last()?
            .ancestors()
            .find(|path| path.is_dir())
            .map(Path::to_path_buf)
    }

    /// Watches the directory and its ancestors in place of the last watches: the same paths
    /// are watched again, since a directory may have been made anew. A component made between
    /// the lookup and the new watch raised no event on it, so the lookup runs again until the
    /// nearest place is still the same.
    fn arm(&mut self) -> nix::Result<()> {
        loop {
            let nearest = self.nearest();
            self.watch()?;
            if self.nearest() == nearest {
                return Ok(());
            }
        }
    }

    /// Moves the watches. The ancestors first, from the root down: a component replaced
    /// between two watches is then seen going. A directory that cannot be watched leaves the
    /// events of the rest, which see less; with nothing watched at all the path is lost.
    fn watch(&mut self) -> nix::Result<()> {
        let last = self.ancestors.drain(..).map(|(old, _)| old);
        let old: Vec<_> = last.chain(self.watched.take()).collect();
        for old in old {
            // A watch whose directory went is already removed, and one ancestor may be on
            // both ways: EINVAL is no error.
            match self.inotify.rm_watch(old) {
                Ok(()) | Err(Errno::EINVAL) => {}
                Err(error) => tracing::debug!(%error, "the last xkb_config watch stays"),
            }
        }
        for way in ways(&self.dir) {
            let places: Vec<_> = way.ancestors().collect();
            for pair in places.windows(2).rev() {
                let (Some(name), ancestor) = (pair[0].file_name(), pair[1]) else {
                    continue;
                };
                if ancestor.as_os_str().is_empty() {
                    continue;
                }
                match self.inotify.add_watch(ancestor, ancestor_events()) {
                    Ok(descriptor) => self.ancestors.push((descriptor, name.to_os_string())),
                    Err(Errno::ENOENT | Errno::ENOTDIR) => {}
                    // Debug: a component searchable and not readable is ordinary, and each
                    // watch meets it along each way.
                    Err(Errno::EACCES) => {
                        tracing::debug!(?ancestor, "an xkb_config ancestor is not readable");
                    }
                    Err(error) => {
                        tracing::warn!(%error, ?ancestor, "an xkb_config ancestor is not watched");
                    }
                }
            }
        }
        self.watched = match self.inotify.add_watch(&self.dir, dir_events()) {
            Ok(descriptor) => Some(descriptor),
            Err(Errno::ENOENT | Errno::ENOTDIR) => None,
            Err(error) => {
                tracing::warn!(%error, dir = ?self.dir, "the xkb_config directory is not watched");
                None
            }
        };
        if self.watched.is_none() && self.ancestors.is_empty() {
            return Err(Errno::ENOENT);
        }
        Ok(())
    }

    /// Reads every pending event; true when the file may have changed and is to be read again.
    pub fn changed(&mut self) -> bool {
        let mut reload = false;
        let mut rearm = false;
        loop {
            let events = match self.inotify.read_events() {
                Ok(events) => events,
                Err(Errno::EAGAIN) => break,
                Err(error) => {
                    tracing::warn!(%error, "the xkb_config watch could not be read");
                    break;
                }
            };
            for event in events {
                if event.mask.contains(AddWatchFlags::IN_Q_OVERFLOW) {
                    // The lost events may include the end of the watch itself.
                    reload = true;
                    rearm = true;
                    continue;
                }
                let moved = AddWatchFlags::IN_MOVE_SELF | AddWatchFlags::IN_IGNORED;
                let moved = event.mask.intersects(moved);
                rearm |= self.ancestors.iter().any(|(descriptor, name)| {
                    *descriptor == event.wd && (moved || event.name.as_ref() == Some(name))
                });
                if Some(event.wd) != self.watched {
                    continue;
                }
                let gone = AddWatchFlags::IN_IGNORED
                    | AddWatchFlags::IN_DELETE_SELF
                    | AddWatchFlags::IN_MOVE_SELF;
                if event.mask.intersects(gone) {
                    rearm = true;
                } else if event.name.as_deref() == Some(self.name.as_os_str()) {
                    reload = true;
                }
            }
        }
        if rearm {
            if let Err(error) = self.arm() {
                tracing::warn!(%error, "a configuration watch was lost: no live reload");
            }
            reload = true;
        }
        reload
    }
}

/// Reads the file at start and after each change of it (D10). Without a path or a watch the
/// keymap of the moment stays, and a warning says why.
pub fn start(state: &mut State, handle: &LoopHandle<'static, State>) {
    let Some(path) = path() else {
        tracing::warn!("no configuration root: the keymap is the environment's");
        return;
    };
    follow(state, handle, path);
}

/// Watches `path`, then reads it, so a write between the two is not missed.
pub fn follow(state: &mut State, handle: &LoopHandle<'static, State>, path: PathBuf) {
    match watch(handle, path.clone()) {
        Ok(()) => {}
        Err(error) => tracing::warn!(%error, ?path, "keyboard.toml is read once: no live reload"),
    }
    state.load_xkb_config(&path);
}

fn watch(
    handle: &LoopHandle<'static, State>,
    path: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut watch = Watch::new(&path)?;
    let fd = watch.inotify.as_fd().try_clone_to_owned()?;
    handle.insert_source(
        Generic::new(fd, Interest::READ, Mode::Level),
        move |_, _, state| {
            if watch.changed() {
                state.load_xkb_config(&path);
            }
            Ok(PostAction::Continue)
        },
    )?;
    Ok(())
}

impl State {
    /// Reads `path` and applies it; a missing or refused file changes nothing.
    pub fn load_xkb_config(&mut self, path: &Path) {
        match read(path).and_then(|text| text.map(|text| parse(&text)).transpose()) {
            Ok(Some((settings, skipped))) => {
                for reason in skipped {
                    tracing::warn!(?path, %reason, "keyboard.toml: a key is skipped");
                }
                self.apply_xkb_config(&settings, path)
            }
            Ok(None) => tracing::info!(?path, "no keyboard.toml: the keymap stays"),
            Err(reason) => {
                tracing::warn!(?path, %reason, "keyboard.toml refused: the keymap stays")
            }
        }
    }

    /// Gives the seat the keymap of `settings`, keeping the seat's locked modifiers and its
    /// group, clamped to the new layouts (D12), and the modifiers of the keys held through it. A keymap libxkbcommon cannot compile changes
    /// nothing, a virtual keyboard's current keymap included.
    fn apply_xkb_config(&mut self, settings: &Settings, path: &Path) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            tracing::warn!(
                ?path,
                "the seat has no keyboard: keyboard.toml is not applied"
            );
            return;
        };
        let saved = self
            .virtual_keymap
            .as_ref()
            .map(|current| current.seat_modifiers);
        let [_, _, locked, group] = match saved {
            Some(saved) => saved,
            None => self.seat_modifiers(&keyboard),
        };
        let config = XkbConfig {
            rules: &settings.rules,
            model: &settings.model,
            layout: &settings.layout,
            variant: &settings.variant,
            options: settings.options.clone(),
        };
        if let Err(error) = keyboard.set_xkb_config(self, config) {
            tracing::warn!(
                ?error,
                ?path,
                "keyboard.toml does not compile: the keymap stays"
            );
            return;
        }
        // The new keymap replaced the virtual keyboard's: its saved seat keymap is stale.
        self.virtual_keymap = None;
        self.eis_keymap_changed(settings);
        let layouts = keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().unwrap_or_else(PoisonError::into_inner);
            u32::try_from(xkb.layouts().count()).unwrap_or(u32::MAX)
        });
        let group = group.min(layouts.saturating_sub(1));
        // Smithay replayed the held keys into the new state: their modifiers are kept, and
        // sticky keys' are set again under the new keymap.
        let held = keyboard.modifier_state().serialized;
        let [depressed, latched, locked, group] =
            self.with_sticky([held.depressed, held.latched, locked, group]);
        keyboard.with_xkb_state(self, |mut context| {
            context.set_modifier_mask(depressed, latched, locked, group)
        });
        keyboard.change_repeat_info(settings.repeat_rate, settings.repeat_delay);
        self.repeat = (settings.repeat_rate, settings.repeat_delay);
        tracing::info!(?path, layout = %settings.layout, "keymap from keyboard.toml");
        self.input_method_repeat_changed();
        self.input_method_keymap_changed();
        self.send_keyboard_layouts();
        self.send_keyboard_group();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two files the store's writer could write, which the watch tests rename in.
    const ONE_LAYOUT: &str = "schema = 1\nlayout = \"us\"\nvariant = \"intl\"\n";
    const TWO_LAYOUTS: &str = "schema = 1\nlayout = \"us,it\"\nvariant = \",\"\n";

    /// The fixture the client reads too: five layouts keep the first four, each with its
    /// variant, and a key of a newer image is skipped.
    #[test]
    fn xkb_config_the_shared_fixture_is_read() {
        let text = include_str!(
            "../../../../../system/athanor-sulphur-client/tests/fixtures/keyboard.toml"
        );
        let (settings, skipped) = parse(text).expect("the fixture");
        assert_eq!(
            settings,
            Settings {
                rules: "evdev".into(),
                model: "pc105".into(),
                layout: "us,it,de,fr".into(),
                variant: "intl,,nodeadkeys,".into(),
                options: Some("grp:alt_shift_toggle".into()),
                repeat_delay: 300,
                repeat_rate: 40,
            }
        );
        assert_eq!(skipped.len(), 2, "{skipped:?}");
    }

    /// An absent key takes its default; an empty `options` is none.
    #[test]
    fn xkb_config_an_absent_key_takes_its_default() {
        let (settings, skipped) =
            parse("schema = 1\nlayout = \"us,it\"\noptions = \"\"\n").expect("a file");
        assert!(skipped.is_empty());
        assert_eq!(settings.layout, "us,it");
        assert_eq!(
            (settings.rules.as_str(), settings.variant.as_str()),
            ("", "")
        );
        assert_eq!(settings.options, None);
        assert_eq!((settings.repeat_delay, settings.repeat_rate), (600, 25));
    }

    /// A key of another type or out of range is skipped alone, and the rest applies.
    #[test]
    fn xkb_config_a_wrong_key_is_skipped_alone() {
        let text = "schema = 1\nlayout = \"it\"\nmodel = 3\noptions = false\nrepeat_delay = -1\nrepeat_rate = 4294967296\nrules = \"evdev\"\n";
        let (settings, skipped) = parse(text).expect("a file");
        assert_eq!(skipped.len(), 4, "{skipped:?}");
        assert_eq!(
            (settings.layout.as_str(), settings.rules.as_str()),
            ("it", "evdev")
        );
        assert_eq!(settings.model, "");
        assert_eq!(settings.options, None);
        assert_eq!((settings.repeat_delay, settings.repeat_rate), (600, 25));
    }

    /// Another control character is xkbcommon's to read: the key is kept, and compiles.
    #[test]
    fn xkb_config_a_tab_or_a_line_feed_is_kept() {
        use smithay::input::keyboard::xkb;
        let options = "compose:ralt,\n\tgrp:alt_shift_toggle";
        let text = format!("schema = 1\nlayout = \"us,it\"\noptions = {options:?}\n");
        let (settings, skipped) = parse(&text).expect("a file");
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(settings.options.as_deref(), Some(options));
        let keymap = xkb::Keymap::new_from_names(
            &xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            &settings.rules,
            &settings.model,
            &settings.layout,
            &settings.variant,
            settings.options.clone(),
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        );
        assert!(keymap.is_some());
    }

    /// A name with a NUL, which xkbcommon cannot take, is skipped alone: what is kept still
    /// compiles, and the rest applies.
    #[test]
    fn xkb_config_a_nul_is_skipped_alone() {
        use smithay::input::keyboard::xkb;
        for name in ["rules", "model", "layout", "variant", "options"] {
            let text = format!("schema = 1\n{name} = \"us\\u0000\"\nrepeat_rate = 30\n");
            let (settings, skipped) = parse(&text).expect("a file");
            let keymap = xkb::Keymap::new_from_names(
                &xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
                &settings.rules,
                &settings.model,
                &settings.layout,
                &settings.variant,
                settings.options.clone(),
                xkb::KEYMAP_COMPILE_NO_FLAGS,
            );
            assert!(keymap.is_some(), "{name}");
            assert_eq!(skipped.len(), 1, "{name}: {skipped:?}");
            assert_eq!(settings.repeat_rate, 30, "{name}");
        }
    }

    /// A file that is not TOML, has no schema or another one is refused whole.
    #[test]
    fn xkb_config_a_malformed_file_or_another_schema_is_refused() {
        for text in [
            "layout = ",
            "layout = \"us\"\n",
            "schema = 2\nlayout = \"us\"\n",
            "schema = \"1\"\n",
            "(rules: \"\", model: \"\", layout: \"us\", variant: \"\")",
        ] {
            assert!(
                matches!(parse(text), Err(Refused::Malformed(_))),
                "{text:?}"
            );
        }
    }

    /// A temporary directory of its own for each test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("athanor-xkb-{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn a_fifo_and_a_large_file_are_refused_without_blocking() {
        let dir = scratch("read");
        let fifo = dir.join("fifo");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(made.success());
        assert!(matches!(read(&fifo), Err(Refused::NotAFile)));
        let large = dir.join("large");
        std::fs::write(&large, vec![b' '; LIMIT as usize + 1]).expect("large");
        assert!(matches!(read(&large), Err(Refused::TooLarge)));
        assert!(matches!(read(&dir.join("absent")), Ok(None)));
        std::fs::remove_dir_all(&dir).expect("clean");
    }

    /// Writes `text` as the store does: a rename into the directory.
    fn write(file: &Path, text: &str) {
        let tmp = file.with_extension("tmp");
        std::fs::write(&tmp, text).expect("write");
        std::fs::rename(&tmp, file).expect("rename");
    }

    #[test]
    fn the_watch_follows_its_directory() {
        let root = scratch("watch");
        let file = root.join(RELATIVE);
        let dir = file.parent().expect("a directory");
        let mut watch = Watch::new(&file).expect("a watch");
        assert!(!watch.changed(), "nothing happened");
        std::fs::create_dir_all(dir).expect("the directory");
        assert!(watch.changed(), "the directory appeared");
        write(&file, ONE_LAYOUT);
        assert!(watch.changed(), "the file was renamed in");
        std::fs::remove_dir_all(root.join("athanor")).expect("removed");
        assert!(watch.changed(), "the directory went");
        std::fs::create_dir_all(dir).expect("the directory again");
        write(&file, TWO_LAYOUTS);
        assert!(watch.changed(), "the directory came back");
        write(&file, ONE_LAYOUT);
        assert!(watch.changed(), "the watch is on the directory again");
        std::fs::remove_dir_all(&root).expect("clean");
    }

    /// A directory removed while something holds it, here an open descriptor, sends its own
    /// end only when it is let go; the watch follows the new directory all the same.
    #[test]
    fn the_watch_follows_a_directory_held_open() {
        let root = scratch("watch-held");
        let file = root.join(RELATIVE);
        let dir = file.parent().expect("a directory");
        std::fs::create_dir_all(dir).expect("the directory");
        let mut watch = Watch::new(&file).expect("a watch");
        let held = std::fs::File::open(dir).expect("held open");
        std::fs::remove_dir_all(root.join("athanor")).expect("removed");
        assert!(watch.changed(), "the directory went");
        std::fs::create_dir_all(dir).expect("the directory again");
        write(&file, TWO_LAYOUTS);
        assert!(watch.changed(), "the directory came back");
        write(&file, ONE_LAYOUT);
        assert!(watch.changed(), "the watch is on the new directory");
        drop(held);
        std::fs::remove_dir_all(&root).expect("clean");
    }

    /// A renamed parent takes the directory with it; the watch follows the path.
    #[test]
    fn the_watch_follows_a_renamed_parent() {
        let root = scratch("watch-moved");
        let file = root.join(RELATIVE);
        let dir = file.parent().expect("a directory");
        std::fs::create_dir_all(dir).expect("the directory");
        let mut watch = Watch::new(&file).expect("a watch");
        let parent = dir.parent().expect("a parent");
        std::fs::rename(parent, root.join("moved")).expect("renamed");
        assert!(watch.changed(), "the parent was renamed");
        std::fs::create_dir_all(dir).expect("the directory again");
        write(&file, ONE_LAYOUT);
        assert!(watch.changed(), "the directory came back");
        std::fs::remove_dir_all(&root).expect("clean");
    }

    /// A directory reached through a link, removed while something holds it open, is seen
    /// going through its own parent, and coming back while the link dangles.
    #[test]
    fn the_watch_follows_a_link_to_a_directory_held_open() {
        let root = scratch("watch-link");
        let file = root.join(RELATIVE);
        let dir = file.parent().expect("a directory");
        let destination = root.join("destination");
        std::fs::create_dir_all(dir.parent().expect("a parent")).expect("the parent");
        std::fs::create_dir(&destination).expect("the destination");
        std::os::unix::fs::symlink(&destination, dir).expect("the link");
        let mut watch = Watch::new(&file).expect("a watch");
        write(&file, ONE_LAYOUT);
        assert!(watch.changed(), "the file was renamed in through the link");
        let held = std::fs::File::open(&destination).expect("held open");
        std::fs::remove_dir_all(&destination).expect("removed");
        assert!(watch.changed(), "the destination went");
        std::fs::create_dir(&destination).expect("the destination again");
        assert!(watch.changed(), "the destination came back");
        write(&file, TWO_LAYOUTS);
        assert!(watch.changed(), "the watch is on the new destination");
        drop(held);
        std::fs::remove_dir_all(&root).expect("clean");
    }

    /// A link pointed elsewhere moves the watch to its new destination.
    #[test]
    fn the_watch_follows_a_link_pointed_elsewhere() {
        let root = scratch("watch-repoint");
        let file = root.join(RELATIVE);
        let dir = file.parent().expect("a directory");
        let (first, second) = (root.join("first"), root.join("second"));
        std::fs::create_dir_all(dir.parent().expect("a parent")).expect("the parent");
        std::fs::create_dir(&first).expect("the first");
        std::fs::create_dir(&second).expect("the second");
        std::os::unix::fs::symlink(&first, dir).expect("the link");
        let mut watch = Watch::new(&file).expect("a watch");
        let next = dir.with_extension("next");
        std::os::unix::fs::symlink(&second, &next).expect("the next link");
        std::fs::rename(&next, dir).expect("the link replaced");
        assert!(watch.changed(), "the link was replaced");
        write(&file, ONE_LAYOUT);
        assert!(watch.changed(), "the watch is on the second directory");
        std::fs::remove_dir_all(&root).expect("clean");
    }

    /// A component above the parent, renamed and made anew, leaves the watch on the path.
    #[test]
    fn the_watch_follows_a_renamed_grandparent() {
        let root = scratch("watch-grandparent");
        let file = root.join(RELATIVE);
        let dir = file.parent().expect("a directory");
        std::fs::create_dir_all(dir).expect("the directory");
        let mut watch = Watch::new(&file).expect("a watch");
        std::fs::rename(root.join("athanor"), root.join("moved")).expect("renamed");
        assert!(watch.changed(), "the grandparent was renamed");
        std::fs::create_dir_all(dir).expect("the directory again");
        assert!(watch.changed(), "the directory came back");
        write(&file, ONE_LAYOUT);
        assert!(watch.changed(), "the watch is on the new directory");
        std::fs::remove_dir_all(&root).expect("clean");
    }

    /// A link in the middle of a chain of links that all exist, pointed elsewhere, is followed.
    #[test]
    fn the_watch_follows_a_link_in_the_middle_of_a_chain() {
        let root = scratch("watch-chain");
        let file = root.join(RELATIVE);
        let dir = file.parent().expect("a directory");
        let (first, second) = (root.join("first"), root.join("second"));
        let middle = root.join("middle");
        std::fs::create_dir_all(dir.parent().expect("a parent")).expect("the parent");
        std::fs::create_dir(&first).expect("the first");
        std::fs::create_dir(&second).expect("the second");
        std::os::unix::fs::symlink("first", &middle).expect("the middle link");
        std::os::unix::fs::symlink(&middle, dir).expect("the link");
        let mut watch = Watch::new(&file).expect("a watch");
        let next = middle.with_extension("next");
        std::os::unix::fs::symlink("second", &next).expect("the next link");
        std::fs::rename(&next, &middle).expect("the link replaced");
        assert!(watch.changed(), "the middle link was replaced");
        write(&file, ONE_LAYOUT);
        assert!(watch.changed(), "the watch is on the second directory");
        std::fs::remove_dir_all(&root).expect("clean");
    }

    /// A chain of links in different directories is followed to its end, each one a way.
    #[test]
    fn the_ways_reach_the_end_of_a_chain() {
        let root = scratch("ways-chain").canonicalize().expect("the scratch");
        let (a, b, c) = (root.join("a"), root.join("b"), root.join("c"));
        for dir in [&a, &b, &c] {
            std::fs::create_dir(dir).expect("a directory");
        }
        let end = c.join("end");
        std::fs::create_dir(&end).expect("the end");
        std::os::unix::fs::symlink(&end, b.join("two")).expect("the second link");
        std::os::unix::fs::symlink(b.join("two"), a.join("one")).expect("the first link");
        assert_eq!(
            ways(&a.join("one")),
            [a.join("one"), b.join("two"), end.clone()]
        );
        std::fs::remove_dir_all(&root).expect("clean");
    }

    /// A target written with a slash at its end still reads the next link.
    #[test]
    fn the_ways_pass_a_target_that_ends_in_a_slash() {
        let root = scratch("ways-slash").canonicalize().expect("the scratch");
        std::fs::create_dir(root.join("end")).expect("the end");
        std::os::unix::fs::symlink("end", root.join("two")).expect("the second link");
        std::os::unix::fs::symlink("two/", root.join("one")).expect("the first link");
        assert_eq!(
            ways(&root.join("one")),
            [root.join("one"), root.join("two"), root.join("end")]
        );
        std::fs::remove_dir_all(&root).expect("clean");
    }

    /// A loop of links gives each of its ways once.
    #[test]
    fn the_ways_stop_at_a_loop() {
        let root = scratch("ways-loop").canonicalize().expect("the scratch");
        std::os::unix::fs::symlink("b", root.join("a")).expect("a link");
        std::os::unix::fs::symlink("a", root.join("b")).expect("the other");
        assert_eq!(ways(&root.join("a")), [root.join("a"), root.join("b")]);
        std::fs::remove_dir_all(&root).expect("clean");
    }

    /// `..` means what the kernel says: past a link in a target, and in the path given.
    #[test]
    fn the_ways_leave_parent_components_to_the_kernel() {
        let root = scratch("ways-parent");
        let (deep, leaf) = (root.join("deep"), root.join("deep/leaf"));
        let home = root.join("home");
        for dir in [&leaf, &deep.join("n"), &home.join("x"), &root.join("out")] {
            std::fs::create_dir_all(dir).expect("a directory");
        }
        std::os::unix::fs::symlink(&leaf, home.join("m")).expect("the inner link");
        std::os::unix::fs::symlink("m/../n", home.join("past")).expect("the link past a link");
        std::os::unix::fs::symlink("../out", home.join("l")).expect("the link out");
        let ends = |path: &Path| {
            let way = ways(path);
            way.last().expect("a way").canonicalize().expect("the end")
        };
        assert_eq!(
            ends(&home.join("past")),
            deep.join("n").canonicalize().expect("n")
        );
        assert_eq!(
            ends(&home.join("x/../l")),
            root.join("out").canonicalize().expect("out")
        );
        std::fs::remove_dir_all(&root).expect("clean");
    }

    /// A link to itself is not fatal: its parent still sees it put right.
    #[test]
    fn the_watch_survives_a_link_to_itself() {
        let root = scratch("watch-loop");
        let file = root.join(RELATIVE);
        let dir = file.parent().expect("a directory");
        std::fs::create_dir_all(dir.parent().expect("a parent")).expect("the parent");
        std::os::unix::fs::symlink(dir, dir).expect("the link");
        let mut watch = Watch::new(&file).expect("a watch");
        std::fs::remove_file(dir).expect("the link gone");
        std::fs::create_dir(dir).expect("the directory");
        assert!(watch.changed(), "the directory took its place");
        write(&file, ONE_LAYOUT);
        assert!(watch.changed(), "the watch is on the directory");
        std::fs::remove_dir_all(&root).expect("clean");
    }

    /// A relative path that leads nowhere watches nothing, and says so.
    #[test]
    fn a_watch_of_nothing_is_an_error() {
        let path = Path::new("no-such-place-of-the-tests/xkb_config");
        assert_eq!(Watch::new(path).err(), Some(Errno::ENOENT));
    }

    /// A parent that cannot be watched leaves the directory's own watch. The watch of an
    /// unreadable parent is refused only without CAP_DAC_OVERRIDE and CAP_DAC_READ_SEARCH:
    /// as root, the test does not tell the two watches apart.
    #[test]
    fn the_watch_stands_without_its_parent() {
        use std::os::unix::fs::PermissionsExt;

        let root = scratch("watch-parent");
        let parent = root.join("parent");
        let file = parent.join("dir").join("xkb_config");
        let dir = file.parent().expect("a directory");
        std::fs::create_dir_all(dir).expect("the directory");
        let mode = |mode| std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(&parent, mode(0o311)).expect("unreadable");
        let watch = Watch::new(&file);
        std::fs::set_permissions(&parent, mode(0o755)).expect("readable");
        let mut watch = watch.expect("a watch");
        write(&file, ONE_LAYOUT);
        assert!(watch.changed(), "the file was renamed in");
        std::fs::remove_dir_all(&root).expect("clean");
    }
}
