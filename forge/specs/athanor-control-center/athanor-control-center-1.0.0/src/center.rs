//! The control center's surfaces (CC9): one layer surface per output, opened once and kept.
//! Hidden, it is 1×1 on the background layer with nothing drawn, no input, no keyboard and out
//! of the accessibility tree. Shown, it covers its output on the overlay layer and takes the
//! keyboard, and draws the panel in an island at the corner next to the bar's button; a press
//! outside the island, Escape, or the loss of the keyboard closes it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use athanor_control_center::{anchor, focused_output, Page, Side, GAP};
use athanor_layout::loader::Source;
use athanor_layout::preset::PanelEdge;
use athanor_sal::driver::{Anchor, KeyboardInteractivity, Layer, OutputInfo};
use athanor_sal::{
    Align, Application, Event, Kind, LayerOptions, LayerProbe, Rgba, Shell, SurfaceId, Theme, Ui,
};
use athanor_style::appearance::{self, Appearance};
use athanor_style::sal;
use athanor_sulphur_client::{theme as cosmic, Client};

use crate::bus::Bus;
use crate::i18n::{is_rtl, tr};
use crate::icons::Icons;
use crate::panel::{Action, Panel, WIDTH};
use crate::settings;

/// The layer shell's namespace of every control center surface.
const NAMESPACE: &str = "athanor-control-center";
/// How often the media section's position moves while a track plays.
const TICK: Duration = Duration::from_secs(1);

/// The GTK surfaces' font (calmo's `window.athanor-surface`), as the layout chooser's.
const FONT_FAMILY: &str = "Inter";

/// What reaches the surfaces from outside the toolkit's loop.
pub enum Input {
    /// `Show` on the bus: the panel, or the page named.
    Show(Option<Page>),
    Toggle,
    Appearance(Appearance),
    /// A second passed: the position of the track that plays moves.
    Tick,
}

/// One output's surface.
#[derive(Default)]
struct Output {
    connector: Option<String>,
    scale: u16,
}

/// The panel on screen.
struct Shown {
    surface: SurfaceId,
    /// The surface has had the keyboard since the panel was shown, so losing it now is a loss
    /// of focus and not the keyboard not having arrived yet.
    focused: bool,
}

pub struct Center {
    /// The compositor's leave to use the overlay layer, asked before the bus name is taken.
    probe: LayerProbe,
    inputs: Rc<RefCell<Vec<Input>>>,
    client: Option<Rc<Client>>,
    layout: Source,
    bus: Rc<Bus>,
    appearance: Appearance,
    icons: Icons,
    panel: Panel,
    outputs: HashMap<SurfaceId, Output>,
    shown: Option<Shown>,
}

impl Center {
    pub fn new(
        inputs: Rc<RefCell<Vec<Input>>>,
        client: Option<Client>,
        layout: Source,
        bus: Rc<Bus>,
        panel: Panel,
        probe: LayerProbe,
    ) -> Center {
        let appearance = Appearance::read();
        if let Some(client) = &client {
            // The focused window's output, where the panel opens.
            if let Err(error) = client.watch_windows() {
                tracing::warn!(%error, "the windows are not followed");
            }
        }
        {
            let inputs = inputs.clone();
            appearance::watch(move |appearance| {
                inputs.borrow_mut().push(Input::Appearance(appearance));
            });
        }
        {
            let inputs = inputs.clone();
            glib::timeout_add_local(TICK, move || {
                inputs.borrow_mut().push(Input::Tick);
                glib::ControlFlow::Continue
            });
        }
        let tint = Rgba(sal::palette(&appearance).ink);
        Center {
            probe,
            inputs,
            client: client.map(Rc::new),
            layout,
            bus,
            appearance,
            icons: Icons::new(tint),
            panel,
            outputs: HashMap::new(),
            shown: None,
        }
    }

    /// The surface to show on: the one on the output the activated window entered first, else
    /// the first one opened.
    fn chosen(&self, shell: &Shell) -> Option<SurfaceId> {
        let open: Vec<SurfaceId> = shell
            .surfaces()
            .filter(|id| self.outputs.contains_key(id))
            .collect();
        let connectors: Vec<Option<String>> = open
            .iter()
            .map(|id| self.outputs[id].connector.clone())
            .collect();
        let windows = self
            .client
            .as_deref()
            .map(Client::windows)
            .unwrap_or_default();
        let activated = windows
            .iter()
            .find(|window| window.state.activated)
            .map(|window| window.outputs.as_slice());
        open.get(focused_output(activated, &connectors)).copied()
    }

    /// Shows the panel, or the page `page` names; a shown panel moves to that page.
    fn show(&mut self, shell: &mut Shell, page: Option<Page>) {
        if let Some(shown) = &self.shown {
            let surface = shown.surface;
            if !self.panel.shows(page) {
                self.leave_view(shell, surface);
                self.panel.show(page);
                self.rebuild(shell, surface);
            }
            return;
        }
        let Some(surface) = self.chosen(shell) else {
            tracing::error!("no output to show the control center on");
            return;
        };
        self.panel.show(page);
        self.shown = Some(Shown {
            surface,
            focused: false,
        });
        self.rebuild(shell, surface);
        for result in [
            shell.set_layer(surface, &options(true, false)),
            shell.set_accessible(surface, true),
        ] {
            if let Err(error) = result {
                tracing::error!(%error, "the control center cannot show");
            }
        }
        if let Some(ui) = shell.ui_mut(surface) {
            ui.announce(&tr("Control center"), athanor_sal::Priority::Polite);
        }
        self.bus.set_open(true);
    }

    fn toggle(&mut self, shell: &mut Shell) {
        if self.shown.is_some() {
            self.hide(shell);
        } else {
            self.show(shell, None);
        }
    }

    pub fn hide(&mut self, shell: &mut Shell) {
        let Some(shown) = self.shown.take() else {
            return;
        };
        self.leave_view(shell, shown.surface);
        if let Some(ui) = shell.ui_mut(shown.surface) {
            *ui = hidden(&self.appearance);
        }
        for result in [
            shell.set_layer(shown.surface, &options(false, false)),
            shell.set_accessible(shown.surface, false),
        ] {
            if let Err(error) = result {
                tracing::error!(%error, "the control center cannot hide");
            }
        }
        self.bus.set_open(false);
    }

    /// The view on `surface` leaves the screen.
    fn leave_view(&mut self, shell: &mut Shell, surface: SurfaceId) {
        if let Some(ui) = shell.ui_mut(surface) {
            self.panel.closed(ui);
        }
    }

    /// Builds the view in a new `Ui` on `surface`: the same view keeps what the person began in
    /// it, and another one starts afresh.
    fn rebuild(&mut self, shell: &mut Shell, surface: SurfaceId) {
        let scale = self.outputs.get(&surface).map_or(1, |output| output.scale);
        let edge = self.layout.layout().panel();
        self.icons
            .set(scale, theme(&self.appearance).text, is_rtl());
        let ui = compose(&mut self.panel, &mut self.icons, &self.appearance, edge);
        shell.replace_ui(surface, ui);
    }

    fn appearance(&mut self, shell: &mut Shell, appearance: Appearance) {
        if appearance == self.appearance {
            return;
        }
        self.appearance = appearance;
        let ui = self.shown.as_ref().and_then(|s| shell.ui_mut(s.surface));
        self.panel.set_dark(ui, appearance.dark);
        // The icons are tinted with the text: the view is drawn again in the new colours.
        if let Some(surface) = self.shown.as_ref().map(|s| s.surface) {
            self.rebuild(shell, surface);
        }
    }

    fn act(&mut self, shell: &mut Shell, surface: SurfaceId, action: Action) {
        match action {
            Action::Done => {}
            Action::Rebuild => self.rebuild(shell, surface),
            Action::Close => self.hide(shell),
            Action::OpenSettings => {
                self.open_settings(shell);
                self.hide(shell);
            }
            Action::SetDark(dark) => {
                if let Err(error) = appearance::apply(|choice| choice.dark = dark, cosmic::write) {
                    // `apply` may fail after writing some keys: in its GNOME stage, once a
                    // key is set and the next is not, or in `cosmic::write`, after every
                    // GNOME key, with the error of `appearance.toml` alone. The tile shows
                    // the mode as it now is, read again.
                    tracing::warn!(%error, "the theme mode may not have been changed everywhere");
                    let now = Appearance::read().dark;
                    self.panel.set_dark(shell.ui_mut(surface), now);
                }
            }
        }
    }

    /// Starts Settings with the activation token of the press, asked before the panel hides.
    fn open_settings(&self, shell: &mut Shell) {
        let client = self.client.clone();
        shell.with_activation_token(move |token| {
            glib::spawn_future_local(settings::open(client, token));
        });
    }
}

impl Application for Center {
    fn output(&mut self, _output: &OutputInfo) -> Option<(Ui, LayerOptions)> {
        Some((hidden(&self.appearance), options(false, false)))
    }

    fn output_changed(&mut self, shell: &mut Shell, surface: SurfaceId, output: &OutputInfo) {
        let entry = self.outputs.entry(surface).or_default();
        entry.connector = output.name.clone();
        let scale = output.scale_factor.clamp(1, 16) as u16;
        let rescaled = entry.scale != scale;
        entry.scale = scale;
        let shown = self.shown.as_ref().is_some_and(|s| s.surface == surface);
        if let Err(error) = shell.set_accessible(surface, shown) {
            tracing::warn!(%error, "the surface stays in the accessibility tree");
        }
        if shown && rescaled {
            self.rebuild(shell, surface);
        }
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        if self.shown.as_ref().map(|s| s.surface) != Some(surface) {
            return;
        }
        let action = match event {
            Event::PressedOutside | Event::Escape => Action::Close,
            event => match shell.ui_mut(surface) {
                Some(ui) => self.panel.event(ui, &event),
                None => Action::Done,
            },
        };
        self.act(shell, surface, action);
    }

    fn keyboard(&mut self, shell: &mut Shell, surface: SurfaceId, focused: bool) {
        let Some(shown) = self.shown.as_mut().filter(|s| s.surface == surface) else {
            return;
        };
        if focused {
            if !shown.focused {
                shown.focused = true;
                // Exclusive keyboard mode never reports a loss of focus, so once the surface
                // has the keyboard it asks for it on demand instead (CC9).
                if let Err(error) = shell.set_layer(surface, &options(true, true)) {
                    tracing::warn!(%error, "the panel keeps the keyboard exclusively");
                }
            }
        } else if shown.focused && shell.popup_parent() != Some(surface) {
            // A menu of the panel takes the keyboard on its own surface: that is no loss.
            self.hide(shell);
        }
    }

    fn turn(&mut self, shell: &mut Shell) {
        if self.client.as_deref().is_some_and(Client::is_closed) {
            tracing::warn!("the compositor client closed; the panel opens on the first output");
            self.client = None;
        }
        self.probe.turn(shell);
        let inputs = std::mem::take(&mut *self.inputs.borrow_mut());
        let mut tick = false;
        for input in inputs {
            match input {
                Input::Show(page) => self.show(shell, page),
                Input::Toggle => self.toggle(shell),
                Input::Appearance(appearance) => self.appearance(shell, appearance),
                Input::Tick => tick = true,
            }
        }
        let Some(surface) = self.shown.as_ref().map(|s| s.surface) else {
            return;
        };
        let Some(ui) = shell.ui_mut(surface) else {
            return;
        };
        let action = self.panel.turn(ui, &mut self.icons);
        if tick {
            self.panel.tick(ui);
        }
        self.act(shell, surface, action);
    }

    fn drawn(&mut self, shell: &mut Shell, surface: SurfaceId) {
        self.probe.drawn(shell, surface);
    }

    fn output_left(&mut self, _shell: &mut Shell, _output: &OutputInfo) {
        self.probe.output_left();
    }

    fn closed(&mut self, shell: &mut Shell, surface: SurfaceId) {
        self.probe.closed(shell, surface);
        self.outputs.remove(&surface);
        if self.shown.as_ref().is_some_and(|s| s.surface == surface) {
            // Its output left with the panel on it.
            self.shown = None;
            self.bus.set_open(false);
        }
    }
}

/// The panel's view in an island at the corner of the output that is next to the bar's button.
fn compose(panel: &mut Panel, icons: &mut Icons, appearance: &Appearance, edge: PanelEdge) -> Ui {
    let rtl = is_rtl();
    let mut ui = Ui::new(&tr("Control center"), theme(appearance), rtl);
    let island = ui.island(Ui::ROOT, true, [GAP as f32; 4]);
    let place = anchor(edge, rtl);
    let side = |side| match side {
        Side::Start => Align::Start,
        Side::End => Align::End,
    };
    ui.set_align(island, [side(place.horizontal), side(place.vertical)]);
    ui.set_min_width(island, WIDTH);
    let content = ui.add(island, Kind::Group(tr("Control center")));
    let secondary = Rgba(sal::palette(appearance).ink2);
    panel.build(&mut ui, content, icons, secondary);
    ui
}

/// The surface shown or hidden (CC9): over the whole output on the overlay layer, with the
/// keyboard, exclusively until it arrives; or 1×1 on the background layer with no input.
fn options(shown: bool, focused: bool) -> LayerOptions {
    let mut options = LayerOptions::new(if shown {
        Layer::Overlay
    } else {
        Layer::Background
    });
    options.namespace = NAMESPACE.to_owned();
    options.exclusive_zone = 0;
    if shown {
        options.anchor = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
        options.keyboard = if focused {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::Exclusive
        };
        options.input_region = None;
    } else {
        options.anchor = Anchor::empty();
        options.keyboard = KeyboardInteractivity::None;
        options.input_region = Some(Vec::new());
    }
    options
}

/// A hidden surface's widgets: none, 1×1.
fn hidden(appearance: &Appearance) -> Ui {
    let mut ui = Ui::new("", theme(appearance), is_rtl());
    ui.min_width = 1.0;
    ui.min_height = 1.0;
    ui
}

/// The panel's colours and measures from the toolkit's tokens (VL10): the shell's neutral
/// surface and ink, the accent's foreground on an active tile's disc and on the focus ring,
/// the panel radius and a 12 px padding (CC4), in the GTK surfaces' font.
fn theme(appearance: &Appearance) -> Theme {
    let palette = sal::palette(appearance);
    let mut theme = Theme::default();
    theme.background = Rgba([0, 0, 0, 0]);
    theme.surface = Rgba(palette.surf);
    theme.text = Rgba(palette.ink);
    theme.accent = Rgba(palette.acc_fg);
    theme.on_accent = Rgba(palette.acc_ink);
    theme.border = Rgba(palette.line);
    theme.warning = Rgba(palette.warn);
    theme.focus = Rgba(palette.acc_fg);
    theme.font_family = Some(FONT_FAMILY.into());
    // The system font's size: the panel's text follows the user's font (VL6).
    theme.font_size = appearance.font_size;
    theme.margin = 0.0;
    theme.gap = sal::space::M;
    theme.island = Rgba(palette.surf);
    theme.island_radius = sal::radius::PANEL;
    theme.island_padding = sal::space::M;
    theme
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_takes_nothing_and_shown_covers_the_output() {
        let hidden = options(false, false);
        assert_eq!(hidden.layer, Layer::Background);
        assert_eq!(hidden.keyboard, KeyboardInteractivity::None);
        assert_eq!(
            hidden.input_region,
            Some(Vec::new()),
            "presses pass through"
        );
        assert_eq!(hidden.anchor, Anchor::empty());
        let shown = options(true, false);
        assert_eq!(shown.layer, Layer::Overlay);
        assert_eq!(shown.keyboard, KeyboardInteractivity::Exclusive);
        assert_eq!(
            shown.input_region, None,
            "a press outside the panel closes it"
        );
        assert_eq!(shown.anchor, Anchor::all());
        assert_eq!(shown.exclusive_zone, 0, "the bar stays usable");
        assert_eq!(
            options(true, true).keyboard,
            KeyboardInteractivity::OnDemand,
            "a loss of focus is reported once the keyboard came"
        );
        for options in [hidden, shown] {
            assert_eq!(options.namespace, NAMESPACE);
        }
    }

    #[test]
    fn the_theme_is_the_panel_of_the_visual_language() {
        let appearance = Appearance::default();
        let theme = theme(&appearance);
        assert_eq!(theme.island_radius, 30.0);
        assert_eq!(theme.island_padding, 12.0);
        assert_eq!(theme.background.0[3], 0, "transparent around the panel");
        assert_eq!(theme.focus, theme.accent, "purple on the focus ring");
        assert_eq!(
            theme.font_family.as_deref(),
            Some("Inter"),
            "the GTK surfaces' font"
        );
        assert_eq!(theme.font_size, appearance.font_size, "the user's text");
    }

    /// With "Large text" at its largest (1.5, 22 px) the panel and every page fit a 720-high
    /// screen, which a 1080-high output at scale 1.5 is, and nothing reaches past the panel.
    #[test]
    fn large_text_fits_the_panel_and_every_page() {
        use crate::panel::tests;

        let large = Appearance {
            font_size: 22.0,
            ..Appearance::default()
        };
        assert_eq!(theme(&large).font_size, 22.0);
        // Set to measure in another language; unset, the panel speaks English.
        if std::env::var_os(athanor_i18n::OVERRIDE_VARIABLE).is_some() {
            crate::i18n::init();
        }
        tests::on_context(|context| {
            let (_rig, mut panel) = tests::full(context);
            let mut icons = Icons::new(theme(&large).text);
            let mut failures = Vec::new();
            for page in std::iter::once(None).chain(Page::ALL.map(Some)) {
                panel.show(page);
                compose(&mut panel, &mut icons, &large, PanelEdge::Top);
                // A page's models answer once it has asked for them.
                tests::settle(context);
                let mut ui = compose(&mut panel, &mut icons, &large, PanelEdge::Top);
                let (width, height) = ui.layout();
                eprintln!("{page:?}: {width} by {height}");
                if width > 1280.0 || height > 720.0 {
                    failures.push(format!("{page:?}: {width} by {height}"));
                }
                let island = ui.widget(ui.widget(Ui::ROOT).children[0]).rect;
                for id in tests::shown(&ui).into_iter().skip(1) {
                    let rect = ui.widget(id).rect;
                    if rect.x + 0.5 < island.x || rect.x + rect.w > island.x + island.w + 0.5 {
                        failures.push(format!("{page:?}: {:?} is cut", tests::text(&ui, id)));
                    }
                }
            }
            assert!(failures.is_empty(), "{failures:#?}");
        });
    }

    #[test]
    fn the_power_modes_are_28_px_apart_as_the_gtk_page() {
        let mut ui = Ui::new("Battery", theme(&Appearance::default()), false);
        let column = ui.add(Ui::ROOT, Kind::Column);
        ui.set_spacing(column, Some(crate::panel::RADIO_GAP));
        let [first, second] = ["Balanced", "Power saver"].map(|t| ui.radio(column, t, false));
        ui.layout();
        let pitch = ui.widget(second).rect.y - ui.widget(first).rect.y;
        assert!((pitch - 28.0).abs() < 0.5, "{pitch} px apart");
    }
}
