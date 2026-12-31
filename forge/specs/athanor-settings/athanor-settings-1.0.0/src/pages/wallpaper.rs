//! Wallpaper (doc_settings.md SE13): the hearth and the images of `/usr/share/backgrounds` in
//! Sal's grid (SL8), one for all outputs, written to `org.athanor.desktop.background` through
//! the table of SE7. The user's own images are not offered in 1.0 (ADR-0151, decision 4).
//! With "Same picture on every display" off, one row per enabled output, from the outputs the
//! Displays page follows (`displays::Model`, D3 and D4 of #1610), writes that output's entry of
//! `per-output`, keyed by its connector's name (`doc_session_daemons.md` SD3); an output with no
//! entry shows `picture`, and an unplugged one keeps its entry. Absent, as its writer does not
//! exist (maintainer decision, 2026-12-18): the accent "from the wallpaper", whose extraction of
//! the colour is not written (VL3, `appearance.rs`). Thumbnails are the PNGs Sal decodes; a WebP
//! is a tile with its name alone.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use athanor_controls::sal::Turn;
use athanor_sal::{Event, Image, Kind, Ui, WidgetId};
use athanor_settings_core::writes::handle;
use athanor_style::appearance::Appearance;

use super::displays::{output_name, Model};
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
    Box::new(with_outputs(root, store, Model::shared()))
}

/// The page on the images of `root`, the keys of `store` and the outputs of `outputs`.
pub fn with_outputs(root: PathBuf, store: Store, outputs: Rc<Model>) -> Wallpaper {
    Wallpaper {
        root,
        store,
        items: None,
        bound: Bound::default(),
        outputs,
        rows: Vec::new(),
        seen: 0,
    }
}

/// A control beside the grid: the switch, or an output's row by its connector's name.
#[derive(Clone, Debug, PartialEq)]
enum Row {
    Same,
    Output(String),
}

/// The page of SE13's Wallpaper half.
pub struct Wallpaper {
    root: PathBuf,
    store: Store,
    /// The tiles, listed when the page is first drawn and again when it is left.
    items: Option<Vec<Item>>,
    bound: Bound<Pick>,
    outputs: Rc<Model>,
    rows: Vec<(WidgetId, Row)>,
    /// The outputs' generation the rows were drawn from: a plugged or unplugged output draws them again.
    seen: u64,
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

    /// Writes `same-on-all`.
    fn write_same(&self, on: bool) -> Result<(), String> {
        let same = handle::<bool>(PAGE, BACKGROUND, "same-on-all")
            .ok_or_else(|| "same-on-all is not in the table".to_owned())?;
        self.store
            .write(&same, on)
            .map_err(|error| error.to_string())
    }

    /// Writes `value` as the picture of the output on `connector`, the other outputs' entries
    /// kept, those of outputs unplugged among them.
    fn write_output(&self, connector: &str, value: &str) -> Result<(), String> {
        let per_output = handle::<BTreeMap<String, String>>(PAGE, BACKGROUND, "per-output")
            .ok_or_else(|| "per-output is not in the table".to_owned())?;
        let mut map = self
            .store
            .read(&per_output)
            .map_err(|error| error.to_string())?;
        map.insert(connector.to_owned(), value.to_owned());
        self.store
            .write(&per_output, map)
            .map_err(|error| error.to_string())
    }

    /// With "the same on all" off, a row per enabled output: the tiles' pictures, the output's
    /// own entry chosen, else `picture`.
    fn draw_outputs(&mut self, ctx: &Ctx, ui: &mut Ui, body: WidgetId, current: Option<&str>) {
        self.seen = self.outputs.generation();
        let same = handle::<bool>(PAGE, BACKGROUND, "same-on-all")
            .and_then(|same| self.store.read(&same).ok())
            .unwrap_or(true);
        let title = tr("Same picture on every display");
        let id = row::switch(ui, body, &title, None, same);
        self.rows.push((id, Row::Same));
        if same {
            return;
        }
        let per_output = handle::<BTreeMap<String, String>>(PAGE, BACKGROUND, "per-output")
            .and_then(|map| self.store.read(&map).ok())
            .unwrap_or_default();
        let items = self.items.as_deref().unwrap_or_default();
        let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
        let heads = self.outputs.heads();
        for head in heads.iter().filter(|head| head.enabled) {
            let shown = per_output.get(&head.name).map(String::as_str).or(current);
            let at = items
                .iter()
                .position(|item| Some(item.value.as_str()) == shown)
                .unwrap_or(0);
            let title = format!("{} ({})", output_name(head), head.name);
            let id = row::drop_down(ui, body, ctx.look, &title, None, &names, at);
            self.rows.push((id, Row::Output(head.name.clone())));
        }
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
    fn refusal(&mut self) -> Option<String> {
        self.bound.refusal()
    }

    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.bound.clear_controls();
        self.rows.clear();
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
        let view = ui.scroll(column, ctx.look.view_height());
        let body = row::column(ui, view);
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
        self.draw_outputs(ctx, ui, body, current.as_deref());
        if let Some(error) = self.bound.error(Pick(0)) {
            let note = ui.add(body, Kind::Label(not_saved(error)));
            ctx.look.note(ui, note);
            // It comes and goes, and the switch beside it stays the same.
            ui.set_key(note, "not saved");
        }
    }

    fn event(&mut self, ctx: &Ctx, ui: &mut Ui, event: &Event) {
        let row = match *event {
            Event::Toggled(id) | Event::Changed(id) => self
                .rows
                .iter()
                .find(|(widget, _)| *widget == id)
                .map(|(_, row)| (id, row.clone())),
            _ => None,
        };
        if let Some((id, row)) = row {
            let written = match row {
                Row::Same => self.write_same(ui.is_active(id)),
                Row::Output(connector) => {
                    let value = ui
                        .chosen(id)
                        .and_then(|at| self.items.as_ref()?.get(at))
                        .map(|item| item.value.clone());
                    match value {
                        Some(value) => self.write_output(&connector, &value),
                        None => return,
                    }
                }
            };
            match written {
                Ok(()) => {
                    self.bound.saved();
                }
                Err(error) => {
                    tracing::error!(%error, "cannot write the wallpaper");
                    self.bound.refuse(Pick(0), error);
                }
            }
            ctx.dirty.notify();
            return;
        }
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

    fn turn(&mut self, _ctx: &Ctx, _ui: &mut Ui) -> Turn {
        if !self.rows.is_empty() && self.outputs.generation() != self.seen {
            Turn::Rebuild
        } else {
            Turn::Unchanged
        }
    }

    fn leave(&mut self) {
        self.bound.saved();
        self.items = None;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::gsettings::testing;
    use crate::pages::test_harness::Harness;

    const SCHEMA: &str = r#"<schemalist><schema id="org.athanor.desktop.background" path="/org/athanor/desktop/background/">
<key name="picture" type="s"><default>'hearth'</default><summary>s</summary></key>
<key name="per-output" type="a{ss}"><default>{}</default><summary>s</summary></key>
<key name="same-on-all" type="b"><default>true</default><summary>s</summary></key>
</schema></schemalist>"#;

    pub(crate) fn tree(name: &str) -> (PathBuf, testing::Private) {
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
        let mut page = with_outputs(root.clone(), private.store(), Model::new(None));
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let labels = harness.labels();
        assert_eq!(
            labels,
            ["Wallpaper", "Hearth", "Flight dark", "Mermaid light"]
        );
        // Per-output was once set, and the page is for one picture for all.
        let keyfile = private.dir().join("keyfile");
        harness.select(&mut page, "Flight dark");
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
        let mut page = with_outputs(root, private.store(), Model::new(None));
        let mut harness = Harness::new();
        harness.draw(&mut page);
        harness.select(&mut page, "Flight dark");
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
        let mut page = with_outputs(root, private.store(), Model::new(None));
        let mut harness = Harness::new();
        harness.draw(&mut page);
        harness.select(&mut page, "Flight dark");
        harness.draw(&mut page);
        let labels = harness.labels();
        assert!(
            labels.iter().any(|text| text.starts_with("Not saved: ")),
            "{labels:?}"
        );
        assert_eq!(private.store().read(&same), Ok(false), "put back");
    }

    use crate::pages::displays::Link;
    use athanor_sulphur_client::outputs::{Configuration, Head, Mode, Outcome, Transform};

    /// Outputs that never change.
    struct Fixed(Vec<Head>);

    impl Link for Fixed {
        fn heads(&self) -> Vec<Head> {
            self.0.clone()
        }

        fn apply(&mut self, _: &Configuration) -> Result<Outcome, String> {
            Ok(Outcome::Failed)
        }

        fn dispatch(&mut self) -> Result<bool, String> {
            Ok(false)
        }
    }

    fn head(name: &str, model: &str, enabled: bool) -> Head {
        Head {
            name: name.into(),
            description: String::new(),
            make: "DEL".into(),
            model: model.into(),
            serial: String::new(),
            enabled,
            modes: vec![Mode {
                width: 1920,
                height: 1080,
                refresh: 60_000,
                preferred: true,
            }],
            current: Some(0),
            x: 0,
            y: 0,
            scale: 1.0,
            transform: Transform::Normal,
            adaptive_sync: None,
        }
    }

    /// The page with "the same on all" off, over two enabled outputs and a disabled one, with
    /// an entry for an output no longer plugged in.
    fn per_output_page(name: &str) -> (Wallpaper, PathBuf, testing::Private) {
        let (root, private) = tree(name);
        let seed = private.store();
        let same = handle::<bool>(PAGE, BACKGROUND, "same-on-all").expect("in the table");
        let map = handle::<BTreeMap<String, String>>(PAGE, BACKGROUND, "per-output")
            .expect("in the table");
        seed.write(&same, false).expect("seed");
        seed.write(
            &map,
            BTreeMap::from([("DP-9".to_owned(), HEARTH.to_owned())]),
        )
        .expect("seed");
        let picture = handle::<String>(PAGE, BACKGROUND, "picture").expect("in the table");
        let mermaid = root.join("fedora/mermaid_light.webp").display().to_string();
        seed.write(&picture, mermaid).expect("seed");
        let outputs = Model::new(Some(Box::new(Fixed(vec![
            head("eDP-1", "Panel", true),
            head("HDMI-A-1", "U2720Q", true),
            head("DP-2", "Off", false),
        ]))));
        let page = with_outputs(root.clone(), private.store(), outputs);
        (page, root, private)
    }

    #[test]
    fn per_output_writes() {
        let (mut page, root, private) = per_output_page("wallpaper-per-output");
        let keyfile = private.dir().join("keyfile");
        let before = fs::read_to_string(&keyfile).expect("the keyfile");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let rows = harness.drop_downs();
        assert_eq!(
            rows,
            ["DEL Panel (eDP-1)", "DEL U2720Q (HDMI-A-1)"],
            "enabled outputs only"
        );
        harness.choose(&mut page, "DEL U2720Q (HDMI-A-1)", 1);
        let map = handle::<BTreeMap<String, String>>(PAGE, BACKGROUND, "per-output")
            .expect("in the table");
        let flight = root.join("fedora/flight_dark.webp").display().to_string();
        assert_eq!(
            private.store().read(&map),
            Ok(BTreeMap::from([
                ("DP-9".to_owned(), HEARTH.to_owned()),
                ("HDMI-A-1".to_owned(), flight),
            ])),
            "the other outputs' entries kept"
        );
        let picture = handle::<String>(PAGE, BACKGROUND, "picture").expect("in the table");
        let mermaid = root.join("fedora/mermaid_light.webp").display().to_string();
        assert_eq!(
            private.store().read(&picture),
            Ok(mermaid),
            "picture unchanged"
        );
        let after = fs::read_to_string(&keyfile).expect("the keyfile");
        let changed: Vec<&str> = after
            .lines()
            .filter(|line| !before.lines().any(|was| was == *line))
            .collect();
        assert!(
            changed.iter().all(|line| line.starts_with("per-output")),
            "{changed:?}"
        );
    }

    #[test]
    fn a_refusal_leaves_the_switch_beside_it_the_same() {
        let (mut page, _root, _private) = per_output_page("wallpaper-same-switch");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let focus = Some(harness.switch("Same picture on every display"));
        harness.ui.set_focus(focus);
        assert_eq!(harness.ui.focus(), focus);
        page.bound.refuse(Pick(0), "locked".to_owned());
        harness.draw(&mut page);
        assert!(harness.labels().contains(&not_saved("locked")));
        let now = harness.switch("Same picture on every display");
        assert_eq!(harness.ui.focus(), Some(now));
    }

    #[test]
    fn per_output_rules() {
        let (mut page, _root, private) = per_output_page("wallpaper-per-output-rules");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        // An output with no entry shows `picture`.
        let shown = harness.ui.chosen(harness.drop_down("DEL Panel (eDP-1)"));
        assert_eq!(shown, Some(2), "Mermaid light, the third tile");
        // "The same on all" on: the rows go, and nothing writes per-output.
        harness.toggle(&mut page, "Same picture on every display", true);
        assert!(
            harness.drop_downs().is_empty(),
            "{:?}",
            harness.drop_downs()
        );
        let map = handle::<BTreeMap<String, String>>(PAGE, BACKGROUND, "per-output")
            .expect("in the table");
        assert_eq!(
            private.store().read(&map),
            Ok(BTreeMap::from([("DP-9".to_owned(), HEARTH.to_owned())])),
            "the unplugged output keeps its entry"
        );
        // A change of the outputs draws the rows again.
        assert_eq!(harness.turn(&mut page), Turn::Unchanged);
        let _refused = page.outputs.apply(&Configuration { heads: Vec::new() });
        assert_eq!(harness.turn(&mut page), Turn::Rebuild);
    }

    /// Every picture is reached, however many there are.
    #[test]
    fn the_page_scrolls() {
        let (root, private) = tree("wallpaper-scroll");
        let mut page = with_outputs(root, private.store(), Model::new(None));
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let mut all = vec![Ui::ROOT];
        let mut at = 0;
        while let Some(&id) = all.get(at) {
            all.extend(&harness.ui.widget(id).children);
            at += 1;
        }
        assert!(all
            .iter()
            .any(|&id| matches!(harness.ui.widget(id).kind, Kind::Scroll { .. })));
    }
}
