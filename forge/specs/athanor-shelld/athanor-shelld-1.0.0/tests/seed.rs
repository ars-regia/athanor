//! LN9's seed of `keyboard.toml` (ADR-0150 point 6): it waits for the import's record, seeds only
//! when the record lists the keyboard as `absent` or `refused`, keeps a file that is there, and
//! follows the store's directory from its nearest existing ancestor. localed is read from a fake
//! on a private bus.

mod common;

use std::fs;
use std::future::{ready, Ready};
use std::path::{Path, PathBuf};
use std::time::Duration;

use athanor_shelld::seed::{self, Seeded};
use athanor_sulphur_client::keyboard::{self, System};
use common::Bus;

/// The record of the import, as the import writes it: a new file renamed into place.
fn record(store_dir: &Path, keyboard: &str) {
    let text = format!("schema = 1\nfrom = \"cosmic\"\n[families]\nkeyboard = \"{keyboard}\"\n");
    let swap = store_dir.join(".import.toml.swap");
    fs::write(&swap, text).expect("record");
    fs::rename(&swap, store_dir.join("import.toml")).expect("rename");
}

/// A new, empty directory for one test, and its keyboard's directory, not made.
fn scratch(name: &str) -> (PathBuf, PathBuf) {
    let root =
        std::env::temp_dir().join(format!("athanor-shelld-seed-{name}-{}", std::process::id()));
    // A test's directory of an earlier run, if any.
    let _gone = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("scratch");
    let keyboard_dir = root.join("store").join(keyboard::DIR);
    (root, keyboard_dir)
}

/// A localed that names `layout`, with no variant.
fn localed(layout: &str) -> impl FnOnce() -> Ready<Option<System>> {
    let system = System {
        layout: layout.to_owned(),
        model: "pc105".to_owned(),
        ..System::default()
    };
    move || ready(Some(system))
}

fn file(keyboard_dir: &Path) -> PathBuf {
    keyboard_dir.join(keyboard::FILE)
}

async fn follow(keyboard_dir: &Path, layout: &str) -> Seeded {
    let seeded = tokio::time::timeout(
        Duration::from_secs(5),
        seed::follow(keyboard_dir, localed(layout)),
    );
    seeded.await.expect("within the bound").expect("seed")
}

#[tokio::test]
async fn seed_without_a_record_writes_nothing_and_keeps_following() {
    let (root, keyboard_dir) = scratch("no-record");
    fs::create_dir_all(&keyboard_dir).expect("store");
    let waited = tokio::time::timeout(
        Duration::from_millis(300),
        seed::follow(&keyboard_dir, localed("it")),
    );
    assert!(waited.await.is_err(), "still following");
    assert!(!file(&keyboard_dir).exists());
    fs::remove_dir_all(root).expect("cleanup");
}

#[tokio::test]
async fn seed_with_the_keyboard_absent_creates_the_file_from_localed() {
    let (root, keyboard_dir) = scratch("absent");
    fs::create_dir_all(root.join("store")).expect("store");
    record(&root.join("store"), "absent");
    assert_eq!(follow(&keyboard_dir, "it,us").await, Seeded::Written);
    let text = fs::read_to_string(file(&keyboard_dir)).expect("keyboard.toml");
    assert!(text.contains("layout = \"it,us\""), "{text}");
    assert!(text.contains("model = \"pc105\""), "{text}");
    fs::remove_dir_all(root).expect("cleanup");
}

#[tokio::test]
async fn seed_with_the_keyboard_refused_creates_the_file_once() {
    let (root, keyboard_dir) = scratch("refused");
    fs::create_dir_all(root.join("store")).expect("store");
    record(&root.join("store"), "refused");
    assert_eq!(follow(&keyboard_dir, "de").await, Seeded::Written);
    let written = fs::read(file(&keyboard_dir)).expect("keyboard.toml");
    assert_eq!(follow(&keyboard_dir, "fr").await, Seeded::Kept);
    assert_eq!(
        fs::read(file(&keyboard_dir)).expect("keyboard.toml"),
        written
    );
    fs::remove_dir_all(root).expect("cleanup");
}

/// An imported or kept keyboard ends the seed before localed is asked: a localed that answers
/// nothing would end it as `NoSystem` instead.
#[tokio::test]
async fn seed_with_the_keyboard_imported_or_kept_writes_nothing() {
    for outcome in ["imported", "kept"] {
        let (root, keyboard_dir) = scratch(outcome);
        fs::create_dir_all(root.join("store")).expect("store");
        record(&root.join("store"), outcome);
        let seeded = seed::follow(&keyboard_dir, || ready(None))
            .await
            .expect("seed");
        assert_eq!(seeded, Seeded::Imported, "{outcome}");
        assert!(!file(&keyboard_dir).exists(), "{outcome}");
        fs::remove_dir_all(root).expect("cleanup");
    }
}

#[tokio::test]
async fn seed_keeps_a_file_already_present() {
    let (root, keyboard_dir) = scratch("present");
    fs::create_dir_all(&keyboard_dir).expect("store");
    fs::write(file(&keyboard_dir), "schema = 1\nlayout = \"es\"\n").expect("a user's file");
    record(&root.join("store"), "absent");
    assert_eq!(follow(&keyboard_dir, "it").await, Seeded::Kept);
    let kept = fs::read_to_string(file(&keyboard_dir)).expect("keyboard.toml");
    assert_eq!(kept, "schema = 1\nlayout = \"es\"\n");
    fs::remove_dir_all(root).expect("cleanup");
}

#[tokio::test]
async fn seed_with_no_layout_from_localed_writes_nothing() {
    let (root, keyboard_dir) = scratch("no-layout");
    fs::create_dir_all(root.join("store")).expect("store");
    record(&root.join("store"), "absent");
    assert_eq!(follow(&keyboard_dir, "").await, Seeded::NoSystem);
    assert!(!file(&keyboard_dir).exists());
    fs::remove_dir_all(root).expect("cleanup");
}

/// shelld before the import: the record written after the watch is seen.
#[tokio::test]
async fn seed_waits_for_a_record_written_after_it_starts() {
    let (root, keyboard_dir) = scratch("later");
    fs::create_dir_all(&keyboard_dir).expect("store");
    let following = tokio::spawn({
        let keyboard_dir = keyboard_dir.clone();
        async move { follow(&keyboard_dir, "it").await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!following.is_finished(), "waiting for the record");
    record(&root.join("store"), "absent");
    assert_eq!(following.await.expect("task"), Seeded::Written);
    assert!(file(&keyboard_dir).is_file());
    fs::remove_dir_all(root).expect("cleanup");
}

/// The store's directory absent at start: the watch starts on the nearest ancestor and moves
/// down as each level appears.
#[tokio::test]
async fn seed_moves_its_watch_down_as_the_directories_appear() {
    let (root, keyboard_dir) = scratch("down");
    let store_dir = root.join("config/store");
    let keyboard_dir = store_dir.join(keyboard_dir.file_name().expect("name"));
    let following = tokio::spawn({
        let keyboard_dir = keyboard_dir.clone();
        async move { follow(&keyboard_dir, "it").await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    fs::create_dir(root.join("config")).expect("config");
    tokio::time::sleep(Duration::from_millis(100)).await;
    fs::create_dir(&store_dir).expect("store");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!following.is_finished(), "waiting for the record");
    record(&store_dir, "refused");
    assert_eq!(following.await.expect("task"), Seeded::Written);
    assert!(file(&keyboard_dir).is_file());
    fs::remove_dir_all(root).expect("cleanup");
}

/// A fake of localed's four properties.
struct Locale1;

#[zbus::interface(name = "org.freedesktop.locale1")]
impl Locale1 {
    #[zbus(property, name = "X11Layout")]
    fn x11_layout(&self) -> String {
        "it,us".into()
    }
    #[zbus(property, name = "X11Variant")]
    fn x11_variant(&self) -> String {
        ",intl".into()
    }
    #[zbus(property, name = "X11Model")]
    fn x11_model(&self) -> String {
        "pc105".into()
    }
    #[zbus(property, name = "X11Options")]
    fn x11_options(&self) -> String {
        "compose:ralt".into()
    }
}

#[tokio::test]
async fn seed_reads_localed_s_keyboard_and_nothing_without_it() {
    let bus = Bus::start("seed-localed");
    assert_eq!(
        seed::localed(Some(bus.address.clone())).await,
        None,
        "no localed"
    );
    let _localed = bus
        .builder()
        .name("org.freedesktop.locale1")
        .expect("name")
        .serve_at("/org/freedesktop/locale1", Locale1)
        .expect("serve")
        .build()
        .await
        .expect("fake localed");
    let read = seed::localed(Some(bus.address.clone())).await;
    assert_eq!(
        read,
        Some(System {
            layout: "it,us".into(),
            variant: ",intl".into(),
            model: "pc105".into(),
            options: "compose:ralt".into(),
        })
    );
}
