//! The apply function against a real dconf service on a private bus, in a private home
//! (tests/common). A test binary of its own, with one test: the store is the process's
//! environment, which the sections below share in order.

mod common;

use std::cell::Cell;
use std::io;

use athanor_style::appearance::{self, Accent, AccentMode, Appearance, Rgb};
use common::dconf;

const INTERFACE: &str = "/org/gnome/desktop/interface/";
const A11Y: &str = "/org/gnome/desktop/a11y/interface/";
const OURS: &str = "/org/athanor/desktop/appearance/";

/// What `dconf read` prints for `key` under `dir`: a GVariant's text, empty when unset.
fn read(dir: &str, key: &str) -> String {
    dconf(&["read", &format!("{dir}{key}")])
}

/// Writes `value`, a GVariant's text, as another tool would.
fn write(dir: &str, key: &str, value: &str) {
    dconf(&["write", &format!("{dir}{key}"), value]);
}

#[test]
fn apply_writes_the_store_then_the_compositor() {
    let session = common::Session::start("apply");

    // Nothing written yet: each key reads as its schema's default, the accent as the vendor
    // override sets it (GNOME's own default is blue).
    assert!(!session.database().exists());
    assert_eq!(Appearance::read(), Appearance::default());
    assert_eq!(
        Appearance::read().accent,
        Accent::Purple,
        "the vendor's accent"
    );

    let choice = Appearance {
        dark: true,
        high_contrast: true,
        accent: Accent::Teal,
        accent_mode: AccentMode::Wallpaper,
        accent_computed: Rgb::from_hex("#336699"),
        animations: true,
        font_size: Appearance::default().font_size,
    };
    let seen = Cell::new(None);
    appearance::apply(
        |current| *current = choice,
        |written| {
            seen.set(Some((*written, Appearance::read())));
            Ok(())
        },
    )
    .expect("apply");
    assert_eq!(
        seen.get(),
        Some((choice, choice)),
        "the compositor is written last, after the store holds the choice"
    );
    assert_eq!(read(INTERFACE, "color-scheme"), "'prefer-dark'");
    assert_eq!(read(INTERFACE, "accent-color"), "'teal'");
    assert_eq!(read(A11Y, "high-contrast"), "true");
    assert_eq!(read(OURS, "accent-mode"), "'wallpaper'");
    assert_eq!(read(OURS, "accent-computed"), "'#336699'");

    // The compositor's failure leaves the store written and is the result.
    let back = Appearance::default();
    let failed = appearance::apply(
        |current| *current = back,
        |_| Err(io::Error::other("no compositor")),
    )
    .expect_err("the compositor's error is returned");
    assert_eq!(failed.to_string(), "no compositor");
    assert_eq!(Appearance::read(), back);
    assert_eq!(read(INTERFACE, "color-scheme"), "'default'");
    assert_eq!(read(OURS, "accent-computed"), "''");

    // Another tool's value that reads as the default is left alone when another key changes.
    write(INTERFACE, "color-scheme", "'prefer-light'");
    let contrast = Appearance {
        high_contrast: true,
        ..back
    };
    appearance::apply(|current| current.high_contrast = true, |_| Ok(())).expect("apply");
    assert_eq!(read(INTERFACE, "color-scheme"), "'prefer-light'");
    assert_eq!(Appearance::read(), contrast);

    // The change lands on the store's values, not on a copy the caller read earlier: a
    // scheme another process wrote in between is kept.
    let stale = Appearance::read();
    write(INTERFACE, "color-scheme", "'prefer-dark'");
    appearance::apply(
        |current| current.high_contrast = !stale.high_contrast,
        |_| Ok(()),
    )
    .expect("apply");
    assert_eq!(read(INTERFACE, "color-scheme"), "'prefer-dark'");
    assert!(!Appearance::read().high_contrast);

    // Reduced motion is GNOME's `enable-animations` turned off; `apply` never writes it.
    assert!(Appearance::read().animations);
    write(INTERFACE, "enable-animations", "false");
    assert!(!Appearance::read().animations);
    appearance::apply(|current| current.high_contrast = true, |_| Ok(())).expect("apply");
    assert_eq!(read(INTERFACE, "enable-animations"), "false");
    assert!(!Appearance::read().animations);

    // The font's size is GNOME's `font-name` at `text-scaling-factor`, as GTK reads them;
    // `apply` never writes them.
    write(INTERFACE, "font-name", "'Inter Bold 12'");
    write(INTERFACE, "text-scaling-factor", "1.5");
    assert_eq!(
        Appearance::read().font_size,
        24.0,
        "12 pt at 96 dpi, times 1.5"
    );
    appearance::apply(|current| current.font_size = 9.0, |_| Ok(())).expect("apply");
    assert_eq!(read(INTERFACE, "font-name"), "'Inter Bold 12'");
    assert_eq!(Appearance::read().font_size, 24.0);

    // A value of another type than the schema's reads as the default.
    write(INTERFACE, "enable-animations", "'no'");
    assert!(Appearance::read().animations);

    // From a thread with no async runtime and no GLib context, as Settings calls it.
    std::thread::spawn(|| appearance::apply(|current| current.accent = Accent::Green, |_| Ok(())))
        .join()
        .expect("the thread")
        .expect("apply");
    assert_eq!(read(INTERFACE, "accent-color"), "'green'");

    // A key a system database locks: its value is that database's, and a change of it is
    // refused before anything is written, the other keys of the same change included.
    let locked = session.home.join("locked");
    common::compile_database(
        &locked,
        "[org/gnome/desktop/interface]\naccent-color='orange'\n",
        &["/org/gnome/desktop/interface/accent-color"],
    );
    let profile = session.home.join("profile");
    std::fs::write(
        &profile,
        format!("user-db:user\nfile-db:{}\n", locked.display()),
    )
    .expect("the profile");
    std::env::set_var("DCONF_PROFILE", &profile);
    assert_eq!(
        Appearance::read().accent,
        Accent::Orange,
        "the lock's value"
    );
    let before = std::fs::read(session.database()).expect("the user's database");
    let refused = appearance::apply(
        |current| {
            current.accent = Accent::Teal;
            current.dark = false;
        },
        |_| panic!("no compositor after a refusal"),
    )
    .expect_err("a locked key is refused");
    assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied, "{refused}");
    assert_eq!(
        std::fs::read(session.database()).expect("the user's database"),
        before,
        "nothing is written"
    );
    assert!(
        Appearance::read().dark,
        "the scheme of the same change is not written"
    );
    std::env::remove_var("DCONF_PROFILE");
}
