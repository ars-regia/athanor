//! Keys read, written and reset away from their databases, on a private bus in a private home
//! (tests/common). A test binary of its own: the store is the process's environment.

mod common;

use std::time::Duration;

use athanor_style::dconf::{write_to, Key, Store, Value};
use athanor_style::reader::{Keys, Reader};

const KEYS: [(&str, &str); 3] = [
    ("org.gnome.desktop.interface", "text-scaling-factor"),
    ("org.gnome.desktop.a11y.interface", "high-contrast"),
    ("org.gnome.desktop.interface", "no-such-key"),
];

fn number(number: f64) -> Option<Value> {
    Some(Value::Number(number))
}

#[test]
fn a_key_is_read_written_and_reset() {
    let session = common::Session::start("keys");
    let site = session.home.join("site");
    common::compile_database(
        &site,
        "[org/gnome/desktop/interface]\ntext-scaling-factor=1.5\n\
         [org/gnome/desktop/a11y/interface]\nhigh-contrast=true\n",
        &["/org/gnome/desktop/a11y/interface/high-contrast"],
    );
    let profile = session.home.join("run/dconf/profile");
    std::fs::create_dir_all(profile.with_file_name("")).expect("the profile's directory");
    std::fs::write(
        &profile,
        format!("user-db:user\nfile-db:{}\n", site.display()),
    )
    .expect("the profile");
    // A slow machine is no failure: the deadline is far beyond any read.
    let reader = Reader::over(Store::system(), &KEYS, Duration::from_secs(60));
    let read = || {
        let Keys { complete, keys } = reader.read();
        let [scale, contrast, None]: [Option<Key>; 3] = keys.try_into().expect("three keys") else {
            panic!("a key no schema has");
        };
        let (scale, contrast) = (scale.expect("the scale"), contrast.expect("the contrast"));
        // Locked: the system's value, which no write changes.
        assert_eq!(contrast.value, Value::Flag(true));
        assert_eq!((contrast.user, contrast.database), (None, None));
        assert!(contrast.locked && !scale.locked);
        (complete, scale)
    };
    let (complete, mut scale) = read();
    assert!(complete);
    assert_eq!(scale.value, Value::Number(1.5));
    assert_eq!((&scale.user, &scale.unset), (&None, &Value::Number(1.5)));
    let database = scale.database.clone().expect("the user's database");
    for user in [number(1.25), None, number(0.9)] {
        write_to(&database, &[(&scale.path, user.as_ref())]).expect("written");
        scale.set(user);
        assert_eq!(read(), (true, scale.clone()), "as the databases hold it");
    }
    // The user's database is one that cannot be read: the rest is still there.
    std::fs::remove_file(session.database()).expect("the database removed");
    std::fs::create_dir(session.database()).expect("a directory in its place");
    scale.set(None);
    assert_eq!(read(), (false, scale));
}
