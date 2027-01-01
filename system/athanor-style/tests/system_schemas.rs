//! The system's schemas beside the user's, and a profile of the system's databases alone
//! (tests/common). A test binary of its own, with one test: the store is the process's
//! environment.

mod common;

use athanor_style::dconf::{Store, Value};

/// The system's schemas are read whatever the user's schema files are: neither the size of one nor
/// a schema of the same name in it takes one of the system's away. A schema only the user has is
/// found beside them. A database of the system that is the profile's first sets and locks its keys
/// as any other of them does.
#[test]
fn what_the_system_sets_holds_whatever_the_users_files_are() {
    let session = common::Session::start("schemas");
    let source = session.home.join("own.gschema.xml");
    std::fs::write(
        &source,
        r#"<schemalist>
             <schema id="org.gnome.desktop.a11y.interface" path="/own/">
               <key name="high-contrast" type="b"><default>true</default></key>
             </schema>
             <schema id="org.example.own" path="/org/example/own/">
               <key name="own" type="b"><default>true</default></key>
             </schema>
           </schemalist>"#,
    )
    .expect("the user's schemas");
    let own = session.home.join("data/glib-2.0/schemas");
    common::compile_schemas(&own, &[source]);
    // The largest file a reading takes.
    std::fs::File::options()
        .write(true)
        .open(own.join("gschemas.compiled"))
        .and_then(|file| file.set_len(16 * 1024 * 1024))
        .expect("the size");
    let store = Store::system();
    let own = store.schema("org.example.own").expect("the user's own");
    assert_eq!(own.default("own"), Some(Value::Flag(true)));
    std::fs::remove_file(session.home.join("data/glib-2.0/schemas/gschemas.compiled"))
        .expect("the user's schemas removed");
    assert!(
        Store::system().schema("org.example.own").is_some(),
        "read once"
    );
    assert!(
        store.schema("org.gnome.desktop.interface").is_some(),
        "a schema of the system"
    );
    let contrast = store.schema("org.gnome.desktop.a11y.interface");
    let contrast = contrast.expect("a schema of the system");
    assert_eq!(
        contrast.path("high-contrast"),
        "/org/gnome/desktop/a11y/interface/high-contrast"
    );
    assert_eq!(contrast.default("high-contrast"), Some(Value::Flag(false)));

    let profile = session.home.join("etc/dconf/profile/user");
    std::fs::create_dir_all(profile.with_file_name("")).expect("the profile's directory");
    std::fs::write(&profile, "system-db:site\n").expect("the profile");
    let site = session.home.join("etc/dconf/db/site");
    std::fs::create_dir_all(site.with_file_name("")).expect("the databases' directory");
    let lock = "/org/gnome/desktop/a11y/interface/high-contrast";
    for locks in [&[][..], &[lock]] {
        common::compile_database(
            &site,
            "[org/gnome/desktop/a11y/interface]\nhigh-contrast=true\n",
            locks,
        );
        let store = Store::system();
        let on = Value::Flag(true);
        for now in [store.snapshot(), store.system_snapshot()] {
            let key = now.key(&contrast, "high-contrast").expect("the key");
            assert_eq!((&key.value, &key.unset), (&on, &on));
            assert_eq!((key.user, key.database), (None, None), "not the user's");
            assert_eq!(key.locked, !locks.is_empty());
            let written = now.check(&contrast, "high-contrast", &on);
            assert!(written.is_err(), "nothing to write to");
        }
    }
}
