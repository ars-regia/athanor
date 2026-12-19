//! Wallpaper (doc_settings.md SE13): the hearth and the images of `/usr/share/backgrounds` in
//! Sal's grid (SL8), one for all outputs, written to `org.athanor.desktop.background` through
//! the table of SE7. The user's own images are not offered in 1.0 (ADR-0151, decision 4).
//! Absent, as their writer or source does not exist (maintainer decision, 2026-12-18): the
//! rows of `per-output`, since Settings has no list of the outputs' connectors until the
//! output-management client of the Displays page, and the accent "from the wallpaper", whose
//! extraction of the colour is not written (VL3, `appearance.rs`). Thumbnails are the PNGs Sal
//! decodes; a WebP is a tile with its name alone.

use std::fs;
use std::path::{Path, PathBuf};

use athanor_sal::{Event, Image, Kind, Ui, WidgetId};
use athanor_settings_core::writes::handle;
use athanor_style::appearance::Appearance;

use super::{not_saved, Bind, Bound, Ctx, Page};
use crate::gsettings::Store;
use crate::i18n::tr;
use crate::row;

const PAGE: &str = "wallpaper";
const BACKGROUND: &str = "org.athanor.desktop.background";
/// The images of the system's directory.
pub const ROOT: &str = "/usr/share/backgrounds";
/// The value of `picture` that follows the colour scheme.
const HEARTH: &str = "hearth";
/// The directory of the hearth's images under [`ROOT`], which the hearth entry stands for.
const HEARTH_DIR: &str = "athanor";
const EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
/// No more tiles than this: a directory of thousands is not a wallpaper list.
const MAX_IMAGES: usize = 200;
/// A thumbnail's side, in logical pixels.
const THUMBNAIL: u16 = 96;

/// A tile: what `picture` holds for it, and its name.
struct Item {
    value: String,
    name: String,
    thumbnail: Option<Image>,
}

/// The tile of the picture at this place of the list.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pick(usize);

impl Bind for Pick {
    type Slot = ();

    fn slot(self) -> Option<()> {
        Some(())
    }
}

/// The Wallpaper page, on the images of the system's directory and GSettings' default backend.
pub fn new() -> Box<dyn Page> {
    on(PathBuf::from(ROOT), Store::default())
}

/// The page on the images of `root` and the keys of `store`.
pub fn on(root: PathBuf, store: Store) -> Box<dyn Page> {
    Box::new(Wallpaper {
        root,
        store,
        items: None,
        bound: Bound::default(),
    })
}

/// The page of SE13's Wallpaper half.
pub struct Wallpaper {
    root: PathBuf,
    store: Store,
    /// The tiles, listed when the page is first drawn and again when it is left.
    items: Option<Vec<Item>>,
    bound: Bound<Pick>,
}

/// How a person reads a file's name: no extension, words apart, a capital.
fn name_of(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().replace(['_', '-'], " "));
    let stem = stem.unwrap_or_default();
    let mut letters = stem.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

/// The images of `root`: its files and those of its directories, but the hearth's, by name.
fn images(root: &Path) -> Vec<PathBuf> {
    let entries = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect()
    };
    let mut dirs = vec![root.to_path_buf()];
    dirs.extend(
        entries(root)
            .into_iter()
            .filter(|path| path.is_dir() && *path != root.join(HEARTH_DIR)),
    );
    let mut found: Vec<PathBuf> = dirs
        .iter()
        .flat_map(|dir| entries(dir))
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        })
        .collect();
    found.sort();
    found.truncate(MAX_IMAGES);
    found
}

impl Wallpaper {
    // shortcut: every PNG is decoded whole (Sal bounds it to 1024 px and 4 MiB, and does not
    // scale it down) on the draw's thread, up to MAX_IMAGES times; move it off the draw and
    // scale it when Sal offers a scaled decode.
    fn list(&self, dark: bool) -> Vec<Item> {
        let scheme = if dark { "dark" } else { "light" };
        let hearth = self
            .root
            .join(HEARTH_DIR)
            .join(format!("hearth-{scheme}.png"));
        let mut items = vec![Item {
            value: HEARTH.to_owned(),
            name: tr("Hearth"),
            thumbnail: Image::from_file(&hearth, THUMBNAIL).ok(),
        }];
        items.extend(images(&self.root).into_iter().filter_map(|path| {
            Some(Item {
                value: path.to_str()?.to_owned(),
                name: name_of(&path),
                thumbnail: Image::from_file(&path, THUMBNAIL).ok(),
            })
        }));
        items
    }

    /// Writes `value` as the one picture of every output. `same-on-all` goes first, so that a
    /// picture that cannot be written leaves the choice as it was: it is put back then.
    fn write(&self, value: &str) -> Result<(), String> {
        let picture = handle::<String>(PAGE, BACKGROUND, "picture")
            .ok_or_else(|| "picture is not in the table".to_owned())?;
        let same = handle::<bool>(PAGE, BACKGROUND, "same-on-all")
            .ok_or_else(|| "same-on-all is not in the table".to_owned())?;
        let before = self.store.read(&same);
        // `per-output` is ignored while this is true, so the picture shows on every output.
        if before != Ok(true) {
            self.store
                .write(&same, true)
                .map_err(|error| error.to_string())?;
        }
        if let Err(error) = self.store.write(&picture, value.to_owned()) {
            if let Ok(was) = before {
                if let Err(undo) = self.store.write(&same, was) {
                    tracing::error!(%undo, "cannot put same-on-all back");
                }
            }
            return Err(error.to_string());
        }
        Ok(())
    }

    /// Whether `value` is the picture shown on every output already.
    fn is_current(&self, value: &str) -> bool {
        let picture = handle::<String>(PAGE, BACKGROUND, "picture")
            .and_then(|picture| self.store.read(&picture).ok());
        let same = handle::<bool>(PAGE, BACKGROUND, "same-on-all")
            .and_then(|same| self.store.read(&same).ok());
        picture.as_deref() == Some(value) && same == Some(true)
    }
}

impl Page for Wallpaper {
    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.bound.clear_controls();
        let title = ctx
            .registry
            .page(PAGE)
            .map_or_else(|| tr("Wallpaper"), |page| page.title.clone());
        let title = ui.add(column, Kind::Label(title));
        ctx.look.title(ui, title);
        if self.items.is_none() {
            self.items = Some(self.list(Appearance::read().dark));
        }
        let current = handle::<String>(PAGE, BACKGROUND, "picture")
            .and_then(|picture| self.store.read(&picture).ok());
        let body = row::column(ui, column);
        let name = tr("Wallpaper");
        let grid = ui.grid(body, &name);
        ui.grid_mark(grid);
        for (at, item) in self.items.iter().flatten().enumerate() {
            let tile = match item.thumbnail.clone() {
                Some(image) => ui.grid_tile(grid, &item.name, Some(image), f32::from(THUMBNAIL)),
                None => ui.grid_tile(grid, &item.name, None, f32::from(THUMBNAIL)),
            };
            self.bound.push(tile, Pick(at));
            if current.as_deref() == Some(item.value.as_str()) {
                // The selection of a draw is not a pick: no event reaches the page.
                let _unchanged = ui.select_row(tile);
            }
        }
        if let Some(error) = self.bound.error(Pick(0)) {
            let note = ui.add(body, Kind::Label(not_saved(error)));
            ctx.look.note(ui, note);
        }
    }

    fn event(&mut self, ctx: &Ctx, _ui: &mut Ui, event: &Event) {
        let Event::Selected(id) = *event else {
            return;
        };
        let Some(pick) = self.bound.find(id) else {
            return;
        };
        let Some(value) = self
            .items
            .as_ref()
            .and_then(|items| items.get(pick.0))
            .map(|item| item.value.clone())
        else {
            return;
        };
        if self.is_current(&value) {
            return;
        }
        match self.write(&value) {
            Ok(()) => {
                self.bound.saved_at(pick);
            }
            Err(error) => {
                tracing::error!(%error, "cannot write the wallpaper");
                self.bound.refuse(pick, error);
            }
        }
        // Drawn again from the store, so the selection is the picture that holds.
        ctx.dirty.notify();
    }

    fn leave(&mut self) {
        self.items = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gsettings::testing;
    use crate::pages::test_harness::Harness;

    const SCHEMA: &str = r#"<schemalist><schema id="org.athanor.desktop.background" path="/org/athanor/desktop/background/">
<key name="picture" type="s"><default>'hearth'</default><summary>s</summary></key>
<key name="per-output" type="a{ss}"><default>{}</default><summary>s</summary></key>
<key name="same-on-all" type="b"><default>true</default><summary>s</summary></key>
</schema></schemalist>"#;

    fn tree(name: &str) -> (PathBuf, testing::Private) {
        let private = testing::private(
            name,
            &[("org.athanor.desktop.background.gschema.xml", SCHEMA)],
            "/",
        );
        let root = private.dir().join("backgrounds");
        fs::create_dir_all(root.join("athanor")).expect("mkdir");
        fs::create_dir_all(root.join("fedora")).expect("mkdir");
        for file in [
            "athanor/hearth-light.png",
            "athanor/hearth-dark.png",
            "fedora/flight_dark.webp",
            "fedora/mermaid_light.webp",
            "fedora/notes.txt",
        ] {
            fs::write(root.join(file), b"not an image").expect("a file");
        }
        (root, private)
    }

    #[test]
    fn the_hearth_comes_first_and_the_images_follow_with_readable_names() {
        let (root, _private) = tree("wallpaper-list");
        let names: Vec<String> = images(&root).iter().map(|path| name_of(path)).collect();
        assert_eq!(
            names,
            ["Flight dark", "Mermaid light"],
            "no hearth file, no text file"
        );
    }

    #[test]
    fn a_pick_writes_the_picture_for_every_output_and_nothing_else() {
        let (root, private) = tree("wallpaper-pick");
        let mut page = on(root.clone(), private.store());
        let mut harness = Harness::new();
        harness.draw(page.as_mut());
        let labels = harness.labels();
        assert_eq!(
            labels,
            ["Wallpaper", "Hearth", "Flight dark", "Mermaid light"]
        );
        // Per-output was once set, and the page is for one picture for all.
        let keyfile = private.dir().join("keyfile");
        harness.select(page.as_mut(), "Flight dark");
        let text = fs::read_to_string(&keyfile).expect("the keyfile");
        let path = root.join("fedora/flight_dark.webp");
        assert!(
            text.contains(&format!("picture={}", path.display()))
                || text.contains(&format!("picture='{}'", path.display())),
            "{text}"
        );
        assert!(!text.contains("per-output"), "{text}");
        assert!(
            !text.contains("same-on-all"),
            "already true: not written: {text}"
        );
    }

    #[test]
    fn the_picture_already_set_is_written_again_when_the_choice_was_per_output() {
        let (root, private) = tree("wallpaper-same");
        let path = root.join("fedora/flight_dark.webp");
        let seed = private.store();
        let picture = handle::<String>(PAGE, BACKGROUND, "picture").expect("in the table");
        let same = handle::<bool>(PAGE, BACKGROUND, "same-on-all").expect("in the table");
        seed.write(&picture, path.to_str().expect("UTF-8").to_owned())
            .expect("seed");
        seed.write(&same, false).expect("seed");
        let mut page = on(root, private.store());
        let mut harness = Harness::new();
        harness.draw(page.as_mut());
        harness.select(page.as_mut(), "Flight dark");
        assert_eq!(private.store().read(&same), Ok(true));
    }

    #[test]
    fn a_picture_that_cannot_be_written_leaves_the_choice_as_it_was() {
        // A schema whose picture is an object path: the string is rejected after the choice
        // was already set to "the same on all".
        let narrow = SCHEMA.replace(
            "<key name=\"picture\" type=\"s\"><default>'hearth'</default>",
            "<key name=\"picture\" type=\"o\"><default>'/'</default>",
        );
        assert_ne!(narrow, SCHEMA, "the schema was changed");
        let private = testing::private(
            "wallpaper-locked",
            &[("org.athanor.desktop.background.gschema.xml", &narrow)],
            "/",
        );
        let root = private.dir().join("backgrounds");
        fs::create_dir_all(root.join("fedora")).expect("mkdir");
        fs::write(root.join("fedora/flight_dark.webp"), b"a picture").expect("a file");
        let same = handle::<bool>(PAGE, BACKGROUND, "same-on-all").expect("in the table");
        private.store().write(&same, false).expect("seed");
        let mut page = on(root, private.store());
        let mut harness = Harness::new();
        harness.draw(page.as_mut());
        harness.select(page.as_mut(), "Flight dark");
        harness.draw(page.as_mut());
        let labels = harness.labels();
        assert!(
            labels.iter().any(|text| text.starts_with("Not saved: ")),
            "{labels:?}"
        );
        assert_eq!(private.store().read(&same), Ok(false), "put back");
    }
}
