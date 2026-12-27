//! Desktop (doc_settings.md SE14): the layout preset and its two knobs, written through
//! `athanor_layout` as `athanor-layout-chooser` writes them; the active window's outline,
//! through `athanor_sulphur_client::window_management`, whose list holds the one key Sulphur
//! follows; and the hot corner, through the table of SE7. Rows whose writer does not exist are
//! absent (maintainer decision, 2026-12-18): the bar's modules (the layout document has no
//! module list), "Edit the control center" (`os.athanor.ControlCenter1` has no edit mode to
//! open), and the workspace and window keys Sulphur does not read; `edge_snap_threshold` has
//! none until #1417.

use athanor_layout::document::Key;
use athanor_layout::loader::{self, Paths};
use athanor_layout::preset::{DockKnob, PanelEdge, Preset};
use athanor_layout::user::{self, Change};
use athanor_sal::{Event, Kind, Ui, WidgetId};
use athanor_settings_core::writes::handle;
use athanor_sulphur_client::store::Store as Preferences;
use athanor_sulphur_client::window_management;

use super::{Bind, Bound, Ctx, Page, RowSpec};
use crate::gsettings::Store;
use crate::i18n::tr;
use crate::row;

const PAGE: &str = "desktop";
const INTERFACE: &str = "org.gnome.desktop.interface";
/// The height of the page's viewport, as the Accessibility page's.
// shortcut: a fixed viewport, until Settings' window takes its height from the compositor
// (SL3); a taller window still scrolls the page in 440 px.
const VIEW_HEIGHT: f32 = 440.0;

/// What a control of the page writes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Control {
    Style,
    Panel,
    Dock,
    ActiveHint,
    HotCorner,
}

impl Control {
    /// The key of the layout document the control sets, if it is one of the layout's.
    fn key(self) -> Option<Key> {
        match self {
            Control::Style => Some(Key::Preset),
            Control::Panel => Some(Key::Panel),
            Control::Dock => Some(Key::Dock),
            Control::ActiveHint | Control::HotCorner => None,
        }
    }
}

impl Bind for Control {
    /// A refusal is shown on the row of the control whose write it refused.
    type Slot = Control;

    fn slot(self) -> Option<Control> {
        Some(self)
    }
}

/// The Desktop page, on the user's layout document, preference store and GSettings.
pub fn new() -> Box<dyn Page> {
    Box::new(Desktop {
        store: Store::default(),
        preferences: Preferences::from_env(),
        paths: Paths::from_env(),
        bound: Bound::default(),
    })
}

/// The page of SE14.
pub struct Desktop {
    store: Store,
    preferences: Result<Preferences, athanor_sulphur_client::store::Error>,
    /// The layers of the layout document; `None` without a configuration home.
    paths: Option<Paths>,
    /// The controls drawn, what each writes, and the last write refused, shown on its row.
    bound: Bound<Control>,
}

impl Desktop {
    fn group(ctx: &Ctx, ui: &mut Ui, parent: WidgetId, name: &str) -> WidgetId {
        let group = ui.add(parent, Kind::Group(name.to_owned()));
        row::heading(ui, group, ctx.look, name);
        group
    }

    /// The layout rows, for the layout in force: the dock's goes under the bar, which holds
    /// the running applications itself, and a key the administrator set is shown and fixed.
    fn layout(&mut self, ctx: &Ctx, ui: &mut Ui, parent: WidgetId, paths: &Paths) {
        let resolved = loader::resolve(paths);
        let layout = resolved.layout;
        let styles = [tr("Island"), tr("Bar"), tr("Essential")];
        let panels = [tr("Top"), tr("Bottom")];
        let docks = [tr("Visible"), tr("Auto-hide"), tr("None")];
        let rows = [
            (
                Control::Style,
                tr("Style"),
                &styles[..],
                Preset::ALL.iter().position(|each| *each == layout.preset()),
            ),
            (
                Control::Panel,
                tr("Panel"),
                &panels[..],
                PanelEdge::ALL
                    .iter()
                    .position(|each| *each == layout.panel()),
            ),
            (
                Control::Dock,
                tr("Dock"),
                &docks[..],
                DockKnob::ALL.iter().position(|each| *each == layout.dock()),
            ),
        ];
        for (control, title, items, at) in rows {
            if control == Control::Dock && !layout.preset().has_dock() {
                continue;
            }
            let locked = control
                .key()
                .is_some_and(|key| resolved.mandatory.contains(&key));
            let items: Vec<&str> = items.iter().map(String::as_str).collect();
            let note = if locked {
                tr("Set by your administrator.")
            } else {
                String::new()
            };
            let spec = RowSpec {
                control,
                title: &title,
                note,
            };
            self.bound
                .drop_down(ui, parent, ctx.look, spec, &items, at.unwrap_or_default());
            if let Some(id) = self.bound.widget(control).filter(|_| locked) {
                ui.set_sensitive(id, false);
            }
        }
    }

    /// Writes the layout change of `control` to the user's document, as the chooser does,
    /// unless the administrator fixed the key or the document is a newer Athanor's.
    fn write_layout(&self, control: Control, change: Change) -> Result<(), String> {
        let paths = self
            .paths
            .as_ref()
            .ok_or_else(|| tr("there is no configuration directory"))?;
        let fixed = control
            .key()
            .is_some_and(|key| loader::resolve(paths).mandatory.contains(&key));
        if fixed {
            return Err(tr("Set by your administrator."));
        }
        let pending = user::prepare(paths, change);
        if pending.replaces_newer.is_some() {
            return Err(tr(
                "the layout file was written by a newer version of Athanor",
            ));
        }
        user::save(&paths.user_file, &pending.document, None).map_err(|error| error.to_string())
    }

    fn write(&self, ui: &Ui, id: WidgetId, control: Control) -> Result<(), String> {
        let at = ui.chosen(id).unwrap_or_default();
        let change = match control {
            Control::Style => Preset::ALL.get(at).map(|each| Change::Preset(*each)),
            Control::Panel => PanelEdge::ALL.get(at).map(|each| Change::Panel(*each)),
            Control::Dock => DockKnob::ALL.get(at).map(|each| Change::Dock(*each)),
            Control::ActiveHint => {
                let preferences = self.preferences.as_ref().map_err(ToString::to_string)?;
                let on = ui.is_active(id);
                return window_management::set(preferences, "active_hint", Some(on.into()))
                    .map_err(|error| error.to_string());
            }
            Control::HotCorner => {
                let hot = handle::<bool>(PAGE, INTERFACE, "enable-hot-corners")
                    .ok_or_else(|| "enable-hot-corners is not in the table".to_owned())?;
                return self
                    .store
                    .write(&hot, ui.is_active(id))
                    .map_err(|error| error.to_string());
            }
        };
        match change {
            Some(change) => self.write_layout(control, change),
            None => Ok(()),
        }
    }
}

impl Page for Desktop {
    fn leave(&mut self) {
        self.bound.saved();
    }

    fn refusal(&mut self) -> Option<String> {
        self.bound.refusal()
    }

    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.bound.clear_controls();
        let title = ctx
            .registry
            .page(PAGE)
            .map_or_else(|| tr("Desktop"), |page| page.title.clone());
        let title = ui.add(column, Kind::Label(title));
        ctx.look.title(ui, title);
        let view = ui.scroll(column, VIEW_HEIGHT);
        let body = row::column(ui, view);

        match self.paths.clone() {
            Some(paths) => {
                let group = Self::group(ctx, ui, body, &tr("Layout"));
                self.layout(ctx, ui, group, &paths);
            }
            None => tracing::warn!("no configuration directory: the layout rows are not shown"),
        }

        let group = Self::group(ctx, ui, body, &tr("Behaviour"));
        let hint = match &self.preferences {
            Ok(preferences) => {
                window_management::active_hint(preferences).map_err(|error| error.to_string())
            }
            Err(error) => Err(error.to_string()),
        };
        match hint {
            Ok(on) => {
                let spec = RowSpec {
                    control: Control::ActiveHint,
                    title: &tr("Highlight the active window"),
                    note: tr("Draw an outline round the window you are working in"),
                };
                self.bound.switch(ui, group, spec, on);
            }
            Err(error) => tracing::warn!(%error, "the active window's outline is not shown"),
        }
        let hot = handle::<bool>(PAGE, INTERFACE, "enable-hot-corners");
        match hot.map(|hot| self.store.read(&hot)) {
            Some(Ok(on)) => {
                let spec = RowSpec {
                    control: Control::HotCorner,
                    title: &tr("Hot corner"),
                    note: tr("Open the overview from the top corner of the screen"),
                };
                self.bound.switch(ui, group, spec, on);
            }
            Some(Err(error)) => tracing::warn!(%error, "the hot corner is not shown"),
            None => {}
        }
    }

    fn event(&mut self, ctx: &Ctx, ui: &mut Ui, event: &Event) {
        let (Event::Toggled(id) | Event::Changed(id)) = *event else {
            return;
        };
        let Some(control) = self.bound.find(id) else {
            return;
        };
        match self.write(ui, id, control) {
            Ok(()) => {
                self.bound.saved_at(control);
            }
            Err(error) => {
                tracing::error!(%error, ?control, "cannot write a desktop setting");
                self.bound.refuse(control, error);
            }
        }
        // Drawn again from the stores: the dock's row follows the style, and a refused control
        // shows what holds, with the reason.
        ctx.dirty.notify();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::gsettings::testing;
    use crate::pages::test_harness::Harness;

    const HOT_CORNERS: &str = r#"<schemalist><schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
<key name="enable-hot-corners" type="b"><default>false</default><summary>s</summary></key>
<key name="gtk-theme" type="s"><default>'Adwaita'</default><summary>s</summary></key>
</schema></schemalist>"#;

    /// A page on private stores in a directory of its own: the layout layers, the preference
    /// store and a keyfile of GSettings, which writes the keys beneath `root`.
    fn page(name: &str, root: &str) -> (Desktop, PathBuf, testing::Private) {
        let private = testing::private(
            name,
            &[("org.gnome.desktop.interface.gschema.xml", HOT_CORNERS)],
            root,
        );
        let dir = private.dir().to_path_buf();
        let paths = Paths {
            vendor_dir: dir.join("vendor"),
            policy_dir: dir.join("policy"),
            user_file: dir.join("config/athanor/bar/layout.toml"),
        };
        let page = Desktop {
            store: private.store(),
            preferences: Ok(Preferences::at(dir.join("sulphur"))),
            paths: Some(paths),
            bound: Bound::default(),
        };
        (page, dir, private)
    }

    fn layout_file(dir: &Path) -> String {
        fs::read_to_string(dir.join("config/athanor/bar/layout.toml")).unwrap_or_default()
    }

    #[test]
    fn each_preset_writes_what_the_chooser_writes() {
        let (mut page, dir, _private) = page("desktop-presets", "/");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        for (at, id) in [(1, "bar"), (2, "minimal"), (0, "float")] {
            harness.choose(&mut page, "Style", at);
            assert_eq!(
                layout_file(&dir),
                format!("schema = 1\n\n[output.\"*\"]\npreset = \"{id}\"\n"),
                "{id}"
            );
        }
        // A knob keeps the preset; the bar has no dock row.
        harness.choose(&mut page, "Panel", 1);
        assert_eq!(
            layout_file(&dir),
            "schema = 1\n\n[output.\"*\"]\npreset = \"float\"\npanel = \"bottom\"\n"
        );
        harness.choose(&mut page, "Dock", 1);
        assert!(layout_file(&dir).ends_with("dock = \"auto-hide\"\n"));
        harness.choose(&mut page, "Style", 1);
        assert!(
            !harness.drop_downs().contains(&"Dock".to_owned()),
            "no dock under the bar"
        );
    }

    #[test]
    fn the_active_hint_round_trips_and_the_other_keys_stay() {
        let (mut page, dir, _private) = page("desktop-hint", "/");
        let file = dir.join("sulphur/windows.toml");
        fs::create_dir_all(dir.join("sulphur")).expect("mkdir");
        fs::write(&file, "schema = 1\nworkspace_wraparound = true\n").expect("seed");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let hint = harness.switch("Highlight the active window");
        assert!(harness.ui.is_active(hint), "on when the file has no key");
        harness.toggle(&mut page, "Highlight the active window", false);
        let text = fs::read_to_string(&file).expect("read");
        assert!(text.contains("active_hint = false"), "{text}");
        assert!(text.contains("workspace_wraparound = true"), "{text}");
        assert!(!text.contains("edge_snap_threshold"), "{text}");
        let hint = harness.switch("Highlight the active window");
        assert!(!harness.ui.is_active(hint), "drawn again from the file");
    }

    #[test]
    fn the_hot_corner_writes_its_key_and_no_other() {
        let (mut page, dir, _private) = page("desktop-hot", "/");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        assert!(!harness.ui.is_active(harness.switch("Hot corner")));
        harness.toggle(&mut page, "Hot corner", true);
        let keyfile = fs::read_to_string(dir.join("keyfile")).expect("the keyfile");
        assert!(keyfile.contains("enable-hot-corners=true"), "{keyfile}");
        assert_eq!(keyfile.matches('=').count(), 1, "{keyfile}");
        assert!(!layout_file(&dir).contains("preset"), "no layout written");
    }

    #[test]
    fn a_refused_write_is_noted_on_its_row_and_the_control_returns_to_the_stored_value() {
        // The keyfile writes only beneath another path: the hot corner is not writable.
        let (mut page, _dir, _private) = page("desktop-refused", "/org/elsewhere/");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        harness.toggle(&mut page, "Hot corner", true);
        let hot = harness.switch("Hot corner");
        assert!(!harness.ui.is_active(hot), "the stored value");
        let labels = harness.labels();
        assert!(
            labels
                .iter()
                .any(|text| text.starts_with("Not saved: ") && text.ends_with("is not writable")),
            "{labels:?}"
        );
    }

    #[test]
    fn a_key_the_administrator_set_is_fixed_and_refused() {
        let (mut page, dir, _private) = page("desktop-mandatory", "/");
        fs::create_dir_all(dir.join("policy")).expect("mkdir");
        fs::write(
            dir.join("policy/10-fix.toml"),
            "schema = 1\nmandatory = [\"preset\"]\n\n[output.\"*\"]\npreset = \"bar\"\n",
        )
        .expect("policy");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        assert!(!harness.ui.is_sensitive(harness.drop_down("Style")));
        harness.choose(&mut page, "Style", 2);
        assert_eq!(layout_file(&dir), "", "nothing written");
    }

    #[test]
    fn a_newer_document_is_not_replaced() {
        let (mut page, dir, _private) = page("desktop-newer", "/");
        let file = dir.join("config/athanor/bar/layout.toml");
        fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
        fs::write(&file, "schema = 99\n").expect("seed");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        harness.choose(&mut page, "Panel", 1);
        assert_eq!(fs::read_to_string(&file).expect("read"), "schema = 99\n");
    }
}
