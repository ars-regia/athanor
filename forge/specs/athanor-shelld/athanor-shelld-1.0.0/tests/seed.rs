//! LN9's seed of `keyboard.toml` (ADR-0150 point 6): it waits for the import's record, seeds only
//! when the record lists the keyboard as `absent` or `refused`, keeps a file that is there, tries
//! a localed that does not answer a bounded number of times, and follows the store's root from
//! its nearest existing ancestor. localed is read from a fake on a private bus.

mod common;

use std::cell::Cell;
use std::fs;
use std::future::{ready, Ready};
use std::path::{Path, PathBuf};
use std::time::Duration;

use athanor_shelld::seed::{self, Seeded};
use athanor_sulphur_client::keyboard::{self, System};
use athanor_sulphur_client::store::Store;
use common::Bus;

/// The record of the import, as the import writes it: a new file renamed into place.
fn record(store_dir: &Path, keyboard: &str) {
    let text = format!("schema = 1\nfrom = \"cosmic\"\n[families]\nkeyboard = \"{keyboard}\"\n");
    let swap = store_dir.join(".import.toml.swap");
    fs::write(&swap, text).expect("record");
    fs::rename(&swap, store_dir.join("import.toml")).expect("rename");
}

/// A new, empty directory for one test, and the store's root beneath it, not made.
fn scratch(name: &str) -> (PathBuf, PathBuf) {
    let root =
        std::env::temp_dir().join(format!("athanor-shelld-seed-{name}-{}", std::process::id()));
    // A test's directory of an earlier run, if any.
    let _gone = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("scratch");
    let store_dir = root.join("store");
    (root, store_dir)
}

/// The system's keyboard: `layout`, with no variant.
fn system(layout: &str) -> System {
    System {
        layout: layout.to_owned(),
        model: "pc105".to_owned(),
        ..System::default()
    }
}

/// A localed that names `layout`.
fn localed(layout: &str) -> impl FnMut() -> Ready<Result<System, String>> {
    let system = system(layout);
    move || ready(Ok(system.clone()))
}

fn file(store_dir: &Path) -> PathBuf {
    store_dir.join(keyboard::DIR).join(keyboard::FILE)
}

async fn follow(store_dir: &Path, layout: &str) -> Seeded {
    let seeded = tokio::time::timeout(
        Duration::from_secs(5),
        seed::follow(store_dir, localed(layout), Duration::ZERO),
    );
    seeded.await.expect("within the bound").expect("seed")
}

#[tokio::test]
async fn seed_without_a_record_writes_nothing_and_keeps_following() {
    let (root, store_dir) = scratch("no-record");
    fs::create_dir_all(&store_dir).expect("store");
    let waited = tokio::time::timeout(
        Duration::from_millis(300),
        seed::follow(&store_dir, localed("it"), Duration::ZERO),
    );
    assert!(waited.await.is_err(), "still following");
    assert!(!file(&store_dir).exists());
    fs::remove_dir_all(root).expect("cleanup");
}

#[tokio::test]
async fn seed_with_the_keyboard_absent_creates_the_file_from_localed() {
    let (root, store_dir) = scratch("absent");
    fs::create_dir_all(&store_dir).expect("store");
    record(&store_dir, "absent");
    assert_eq!(follow(&store_dir, "it,us").await, Seeded::Written);
    let text = fs::read_to_string(file(&store_dir)).expect("keyboard.toml");
    assert!(text.contains("layout = \"it,us\""), "{text}");
    assert!(text.contains("model = \"pc105\""), "{text}");
    fs::remove_dir_all(root).expect("cleanup");
}

#[tokio::test]
async fn seed_with_the_keyboard_refused_creates_the_file_once() {
    let (root, store_dir) = scratch("refused");
    fs::create_dir_all(&store_dir).expect("store");
    record(&store_dir, "refused");
    assert_eq!(follow(&store_dir, "de").await, Seeded::Written);
    let written = fs::read(file(&store_dir)).expect("keyboard.toml");
    assert_eq!(follow(&store_dir, "fr").await, Seeded::Kept);
    assert_eq!(fs::read(file(&store_dir)).expect("keyboard.toml"), written);
    fs::remove_dir_all(root).expect("cleanup");
}

/// An imported or kept keyboard ends the seed before localed is asked: a localed that answers
/// nothing would end it as `NoSystem` instead.
#[tokio::test]
async fn seed_with_the_keyboard_imported_or_kept_writes_nothing() {
    for outcome in ["imported", "kept"] {
        let (root, store_dir) = scratch(outcome);
        fs::create_dir_all(&store_dir).expect("store");
        record(&store_dir, outcome);
        let silent = || ready(Err::<System, _>("no localed".to_owned()));
        let seeded = seed::follow(&store_dir, silent, Duration::ZERO)
            .await
            .expect("seed");
        assert_eq!(seeded, Seeded::Imported, "{outcome}");
        assert!(!file(&store_dir).exists(), "{outcome}");
        fs::remove_dir_all(root).expect("cleanup");
    }
}

#[tokio::test]
async fn seed_keeps_a_file_already_present() {
    let (root, store_dir) = scratch("present");
    fs::create_dir_all(store_dir.join(keyboard::DIR)).expect("store");
    fs::write(file(&store_dir), "schema = 1\nlayout = \"es\"\n").expect("a user's file");
    record(&store_dir, "absent");
    assert_eq!(follow(&store_dir, "it").await, Seeded::Kept);
    let kept = fs::read_to_string(file(&store_dir)).expect("keyboard.toml");
    assert_eq!(kept, "schema = 1\nlayout = \"es\"\n");
    fs::remove_dir_all(root).expect("cleanup");
}

#[tokio::test]
async fn seed_with_no_layout_from_localed_writes_nothing() {
    let (root, store_dir) = scratch("no-layout");
    fs::create_dir_all(&store_dir).expect("store");
    record(&store_dir, "absent");
    assert_eq!(follow(&store_dir, "").await, Seeded::NoSystem);
    assert!(!file(&store_dir).exists());
    fs::remove_dir_all(root).expect("cleanup");
}

/// A localed that does not answer is asked again, up to `ATTEMPTS` times: one that answers at
/// the last attempt is seeded, one that never answers is given up on with nothing written.
#[tokio::test]
async fn seed_asks_localed_again_a_bounded_number_of_times() {
    for answers_at in [seed::ATTEMPTS, seed::ATTEMPTS + 1] {
        let (root, store_dir) = scratch(&format!("retry-{answers_at}"));
        fs::create_dir_all(&store_dir).expect("store");
        record(&store_dir, "absent");
        let asked = Cell::new(0);
        let flaky = || {
            asked.set(asked.get() + 1);
            ready(if asked.get() < answers_at {
                Err("localed did not answer in time".to_owned())
            } else {
                Ok(system("it"))
            })
        };
        let seeded = seed::follow(&store_dir, flaky, Duration::from_millis(10))
            .await
            .expect("seed");
        assert_eq!(asked.get(), seed::ATTEMPTS, "answers at {answers_at}");
        if answers_at == seed::ATTEMPTS {
            assert_eq!(seeded, Seeded::Written);
            assert!(file(&store_dir).is_file());
        } else {
            assert_eq!(seeded, Seeded::NoSystem);
            assert!(!file(&store_dir).exists());
        }
        fs::remove_dir_all(root).expect("cleanup");
    }
}

/// The store's lock held elsewhere through every attempt: the seed takes it `ATTEMPTS` times,
/// then gives up with nothing written.
#[tokio::test]
async fn seed_gives_up_on_a_lock_held_elsewhere() {
    let (root, store_dir) = scratch("locked");
    fs::create_dir_all(&store_dir).expect("store");
    record(&store_dir, "absent");
    let keyboard_store = Store::at(store_dir.join(keyboard::DIR));
    let _held = keyboard_store
        .lock()
        .expect("the lock, held by another writer");
    let asked = Cell::new(0);
    let counted = || {
        asked.set(asked.get() + 1);
        ready(Ok(system("it")))
    };
    let seeded = tokio::time::timeout(
        Duration::from_secs(15),
        seed::follow(&store_dir, counted, Duration::from_millis(10)),
    );
    let seeded = seeded.await.expect("within the bound").expect("seed");
    assert_eq!(seeded, Seeded::NoSystem);
    assert_eq!(asked.get(), seed::ATTEMPTS);
    assert!(!file(&store_dir).exists());
    fs::remove_dir_all(root).expect("cleanup");
}

/// shelld before the import: the record written after the watch is seen.
#[tokio::test]
async fn seed_waits_for_a_record_written_after_it_starts() {
    let (root, store_dir) = scratch("later");
    fs::create_dir_all(&store_dir).expect("store");
    let following = tokio::spawn({
        let store_dir = store_dir.clone();
        async move { follow(&store_dir, "it").await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!following.is_finished(), "waiting for the record");
    record(&store_dir, "absent");
    assert_eq!(following.await.expect("task"), Seeded::Written);
    assert!(file(&store_dir).is_file());
    fs::remove_dir_all(root).expect("cleanup");
}

/// The store's root absent at start: the watch starts on the nearest ancestor and moves down as
/// each level appears.
#[tokio::test]
async fn seed_moves_its_watch_down_as_the_directories_appear() {
    let (root, _) = scratch("down");
    let store_dir = root.join("config/store");
    let following = tokio::spawn({
        let store_dir = store_dir.clone();
        async move { follow(&store_dir, "it").await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    fs::create_dir(root.join("config")).expect("config");
    tokio::time::sleep(Duration::from_millis(100)).await;
    fs::create_dir(&store_dir).expect("store");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!following.is_finished(), "waiting for the record");
    record(&store_dir, "refused");
    assert_eq!(following.await.expect("task"), Seeded::Written);
    assert!(file(&store_dir).is_file());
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
    assert!(
        seed::localed(Some(bus.address.clone())).await.is_err(),
        "no localed"
    );
    let _localed = bus
        .builder()
        .name("org.freedesktop.locale1")
        .serve_at("/org/freedesktop/locale1", Locale1)
        .build()
        .await
        .expect("fake localed");
    let read = seed::localed(Some(bus.address.clone())).await;
    assert_eq!(
        read,
        Ok(System {
            layout: "it,us".into(),
            variant: ",intl".into(),
            model: "pc105".into(),
            options: "compose:ralt".into(),
        })
    );
}
