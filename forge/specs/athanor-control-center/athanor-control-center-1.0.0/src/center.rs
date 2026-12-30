//! The control center's surface (CC9): one layer surface, opened when the panel is shown, on the
//! output the compositor picks, the one last used, and closed when it is hidden. It covers its
//! output on the overlay layer and takes the keyboard, and draws the panel in an island at the
//! corner next to the bar's button; a press outside the island, Escape, or the loss of the
//! keyboard closes it.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use athanor_control_center::{anchor, Page, Side, GAP};
use athanor_controls::sal::widgets::failure_note;
use athanor_layout::loader::Source;
use athanor_layout::preset::PanelEdge;
use athanor_sal::driver::{Anchor, KeyboardInteractivity, Layer, OutputInfo};
use athanor_sal::{
    Align, Application, Event, Kind, LayerOptions, LayerProbe, Priority, Rgba, Shell, SurfaceId,
    Theme, Ui,
};
use athanor_style::appearance::{self, Appearance};
use athanor_style::sal;
use athanor_sulphur_client::{theme as cosmic, Client};

use crate::bus::Bus;
use crate::i18n::{is_rtl, tr};
use crate::icons::Icons;
use crate::panel::{Action, Panel, WIDTH};
use crate::settings;

/// The layer shell's namespace of the control center's surface.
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

/// The panel on screen.
struct Shown {
    surface: SurfaceId,
    /// The scale its icons are drawn at.
    scale: u16,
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
            shown: None,
        }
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
        if shell.outputs().next().is_none() {
            tracing::error!("no output to show the control center on");
            return;
        }
        self.panel.show(page);
        let scale = largest_scale(shell);
        let mut ui = self.view(scale);
        ui.announce(&tr("Control center"), Priority::Polite);
        match shell.open_layer(ui, options(false), None) {
            Ok(surface) => {
                self.shown = Some(Shown {
                    surface,
                    scale,
                    focused: false,
                });
                self.bus.set_open(true);
            }
            Err(error) => tracing::error!(%error, "the control center cannot show"),
        }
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
        shell.close(shown.surface);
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
        let scale = largest_scale(shell);
        if let Some(shown) = &mut self.shown {
            shown.scale = scale;
        }
        let mut ui = self.view(scale);
        // What no assistive technology heard yet, as the panel's name while it opens.
        carry(shell.ui(surface).and_then(Ui::announcement), &mut ui);
        shell.replace_ui(surface, ui);
    }

    /// The view the panel is on, its icons drawn for an output of `scale`.
    fn view(&mut self, scale: u16) -> Ui {
        let edge = self.layout.layout().panel();
        self.icons
            .set(scale, theme(&self.appearance).text, is_rtl());
        compose(&mut self.panel, &mut self.icons, &self.appearance, edge)
    }

    fn appearance(&mut self, shell: &mut Shell, appearance: Appearance) {
        if appearance == self.appearance {
            return;
        }
        let resized = appearance.font_size != self.appearance.font_size;
        self.appearance = appearance;
        let ui = self.shown.as_ref().and_then(|s| shell.ui_mut(s.surface));
        self.panel.set_dark(ui, appearance.dark);
        // The icons are tinted with the text: the view is drawn again in the new colours.
        if let Some(surface) = self.shown.as_ref().map(|s| s.surface) {
            self.rebuild(shell, surface);
            if let Some(ui) = shell.ui_mut(surface).filter(|_| resized) {
                show_focus(ui);
            }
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

/// Asks `ui`, the view built again, for the announcement `pending` on the one it replaces, unless
/// it asks for one of its own.
fn carry(pending: Option<(&str, Priority)>, ui: &mut Ui) {
    if let (Some((text, priority)), None) = (pending, ui.announcement()) {
        ui.announce(text, priority);
    }
}

/// The largest scale of the outputs: the compositor picks the one the panel opens on, and the
/// toolkit does not name it.
fn largest_scale(shell: &Shell) -> u16 {
    let scale = |output: &OutputInfo| u16::try_from(output.scale_factor.clamp(1, 16)).unwrap_or(1);
    shell.outputs().map(scale).max().unwrap_or(1)
}

impl Application for Center {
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
                if let Err(error) = shell.set_layer(surface, &options(true)) {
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
            tracing::warn!("the compositor client closed; the panel cannot start Settings");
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
        let Some((surface, scale)) = self.shown.as_ref().map(|s| (s.surface, s.scale)) else {
            return;
        };
        // The height the compositor configured, what the bar and the dock leave of the output;
        // 0 before.
        let height = shell.ui(surface).map_or(0.0, |ui| ui.min_height);
        let resized = height > 0.0 && self.panel.set_height(height);
        if resized || scale != largest_scale(shell) {
            self.rebuild(shell, surface);
        }
        let Some(ui) = shell.ui_mut(surface) else {
            return;
        };
        if resized {
            show_focus(ui);
        }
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
        if self.shown.as_ref().is_some_and(|s| s.surface == surface) {
            // Its output left with the panel on it.
            self.shown = None;
            self.panel.dropped();
            self.bus.set_open(false);
        }
    }
}

/// Brings the focus of a view built again for a lower screen, or for text of another size, into
/// its scroll.
fn show_focus(ui: &mut Ui) {
    if let Some(focus) = ui.focus() {
        ui.layout();
        ui.reveal(focus);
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
    // At the bottom the island grows upwards: what is added above the controls moves none.
    let above = (edge == PanelEdge::Bottom).then(|| failure_note(&mut ui, content));
    let secondary = Rgba(sal::palette(appearance).ink2);
    panel.build(&mut ui, content, icons, secondary, above);
    ui
}

/// The panel's surface (CC9): over the whole output on the overlay layer, with the keyboard,
/// exclusively until it arrives.
fn options(focused: bool) -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Overlay);
    options.namespace = NAMESPACE.to_owned();
    options.exclusive_zone = 0;
    options.anchor = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
    options.keyboard = if focused {
        KeyboardInteractivity::OnDemand
    } else {
        KeyboardInteractivity::Exclusive
    };
    options.input_region = None;
    options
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
    fn the_surface_covers_its_output_and_takes_the_keyboard() {
        let shown = options(false);
        assert_eq!(shown.namespace, NAMESPACE);
        assert_eq!(shown.layer, Layer::Overlay);
        assert_eq!(shown.keyboard, KeyboardInteractivity::Exclusive);
        assert_eq!(
            shown.input_region, None,
            "a press outside the panel closes it"
        );
        assert_eq!(shown.anchor, Anchor::all());
        assert_eq!(shown.exclusive_zone, 0, "the bar stays usable");
        assert_eq!(
            options(true).keyboard,
            KeyboardInteractivity::OnDemand,
            "a loss of focus is reported once the keyboard came"
        );
    }

    /// The refusal a page says as it is built again is not lost to what the old view had not said.
    #[test]
    fn a_view_built_again_says_its_own_refusal_or_what_the_old_one_had_not_said() {
        let name = Some(("Control center", Priority::Polite));
        let mut ui = Ui::new("Control center", Theme::default(), false);
        carry(name, &mut ui);
        assert_eq!(ui.announcement(), name);

        let refusal = Some(("The action did not complete.", Priority::Polite));
        let mut own = Ui::new("Control center", Theme::default(), false);
        own.announce("The action did not complete.", Priority::Polite);
        carry(name, &mut own);
        assert_eq!(own.announcement(), refusal);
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

    /// With the text as it ships and with "Large text" at its largest (1.5, 22 px), the panel and
    /// every page fit a 720-high screen, which a 1080-high output at scale 1.5 is, between the
    /// bar and the dock, with the note of a failure shown; and nothing reaches past the panel.
    #[test]
    fn large_text_fits_the_panel_and_every_page() {
        use crate::panel::tests;

        let sized = |font_size| Appearance {
            font_size,
            ..Appearance::default()
        };
        let sizes = [Appearance::default(), sized(22.0)];
        assert_eq!(theme(&sizes[1]).font_size, 22.0);
        // Set to measure in another language; unset, the panel speaks English.
        if std::env::var_os(athanor_i18n::OVERRIDE_VARIABLE).is_some() {
            crate::i18n::init();
        }
        tests::on_context(|context| {
            let (rig, mut panel) = tests::full(context);
            assert!(panel.set_height(592.0), "a low screen");
            let mut icons = Icons::new(theme(&sizes[0]).text);
            let mut failures = Vec::new();
            let views = || std::iter::once(None).chain(Page::ALL.map(Some));
            let each = |crowded| {
                views().flat_map(move |page| sizes.map(|appearance| (page, appearance, crowded)))
            };
            let edges = [PanelEdge::Top, PanelEdge::Bottom];
            let cases = each(false).chain(each(true));
            for ((page, appearance, crowded), edge) in
                cases.flat_map(|case| edges.map(|edge| (case, edge)))
            {
                if crowded {
                    tests::crowd(&rig, context);
                }
                panel.show(page);
                compose(&mut panel, &mut icons, &appearance, edge);
                // A page's models answer once it has asked for them.
                tests::settle(context);
                let mut ui = compose(&mut panel, &mut icons, &appearance, edge);
                let (_, quiet) = ui.layout();
                tests::show_failure(&mut ui);
                let (width, height) = ui.layout();
                let size = appearance.font_size;
                eprintln!("{page:?} at {size}: {width} by {height}, {quiet} without the note");
                if width > 1280.0 || height > 592.0 {
                    let place = format!("{edge:?} {page:?} at {size}");
                    failures.push(format!("{place}: {width} by {height}"));
                }
                let island = ui.widget(ui.widget(Ui::ROOT).children[0]).rect;
                let shown = tests::shown(&ui);
                let scrolls = |&id: &_| matches!(ui.widget(id).kind, Kind::Scroll { .. });
                if page == Some(Page::Battery) && shown.iter().any(scrolls) {
                    failures.push(format!("at {size} the battery's page scrolls"));
                }
                let view = ui.widget(ui.widget(Ui::ROOT).children[0]).children[0];
                let said = ui.description(view).unwrap_or_default().to_owned();
                for id in shown.into_iter().skip(1) {
                    let rect = ui.widget(id).rect;
                    // What a scroll holds may be below it: the wheel and the keyboard reach it.
                    let up = |id: athanor_sal::WidgetId| ui.widget(id).parent;
                    let scroll = std::iter::successors(up(id), |&id| up(id))
                        .filter(|&id| matches!(ui.widget(id).kind, Kind::Scroll { .. }))
                        .last();
                    let scrolled = scroll.is_some();
                    if let (Kind::Label(text), true) = (&ui.widget(id).kind, scrolled) {
                        if text.split_whitespace().count() > 2 && !said.contains(text.as_str()) {
                            failures.push(format!("{page:?}: Orca does not say {text:?}"));
                        }
                    }
                    // The focus ring reaches 3 px past a control, and the scroll cuts it there.
                    if let Some(view) = scroll.filter(|&scroll| up(id) != Some(scroll)) {
                        let view = ui.widget(view).rect;
                        if rect.x < view.x + 3.0 || rect.x + rect.w > view.x + view.w - 3.0 {
                            let text = tests::text(&ui, id);
                            failures.push(format!("{page:?}: the ring of {text:?} is cut"));
                        }
                    }
                    if rect.x + 0.5 < island.x
                        || rect.x + rect.w > island.x + island.w + 0.5
                        || !scrolled
                            && (rect.y + 0.5 < island.y
                                || rect.y + rect.h > island.y + island.h + 0.5)
                    {
                        failures.push(format!("{page:?}: {:?} is cut", tests::text(&ui, id)));
                    }
                }
            }
            // The battery's page scrolls only past those sizes, and Orca still says what it holds.
            panel.show(Some(Page::Battery));
            let ui = compose(&mut panel, &mut icons, &sized(24.0), PanelEdge::Top);
            let view = ui.widget(ui.widget(Ui::ROOT).children[0]).children[0];
            let said = ui.description(view).unwrap_or_default();
            assert!(said.contains("2 h 0 min left"), "{said:?}");
            assert!(failures.is_empty(), "{failures:#?}");
        });
    }

    /// The note of a failure moves no control under the pointer: the panel hangs from a bar at the
    /// top and grows down, and stands on a bar at the bottom and grows up.
    #[test]
    fn the_note_of_a_failure_moves_no_control() {
        use crate::panel::tests;

        let large = Appearance {
            font_size: 22.0,
            ..Appearance::default()
        };
        tests::on_context(|context| {
            let (_rig, mut panel) = tests::full(context);
            panel.set_height(592.0);
            let mut icons = Icons::new(theme(&large).text);
            let mut moved = Vec::new();
            for edge in [PanelEdge::Top, PanelEdge::Bottom] {
                // How far each control is from the side of the panel that stays in place.
                let places = |ui: &mut Ui| -> Vec<f32> {
                    ui.layout();
                    let island = ui.widget(ui.widget(Ui::ROOT).children[0]).rect;
                    let controls = tests::shown(ui).into_iter();
                    let controls = controls.filter(|&id| ui.widget(id).is_focusable());
                    let from = |y: f32| match edge {
                        PanelEdge::Top => y - island.y,
                        PanelEdge::Bottom => island.y + island.h - y,
                    };
                    controls.map(|id| from(ui.widget(id).rect.y)).collect()
                };
                for page in std::iter::once(None).chain(Page::ALL.map(Some)) {
                    for appearance in [Appearance::default(), large] {
                        panel.show(page);
                        compose(&mut panel, &mut icons, &appearance, edge);
                        // A page's models answer once it has asked for them.
                        tests::settle(context);
                        let mut ui = compose(&mut panel, &mut icons, &appearance, edge);
                        let before = places(&mut ui);
                        tests::show_failure(&mut ui);
                        let after = places(&mut ui);
                        assert_eq!(before.len(), after.len());
                        let mut pairs = before.iter().zip(&after);
                        if let Some((was, is)) = pairs.find(|(was, is)| (*was - *is).abs() > 0.5) {
                            let size = appearance.font_size;
                            moved.push(format!("{edge:?} {page:?} at {size}: {was} to {is}"));
                        }
                    }
                }
            }
            assert!(moved.is_empty(), "{moved:#?}");
        });
    }

    /// Where "Large text" leaves no room for all of the panel, the keyboard brings each control
    /// into view, and the wheel over a slider scrolls and leaves its value. Where there is room
    /// the panel has no scroll, and a page grows as high as ever.
    #[test]
    fn a_panel_too_high_for_its_screen_scrolls_to_every_control() {
        use crate::panel::tests;

        let large = Appearance {
            font_size: 22.0,
            ..Appearance::default()
        };
        let most = |ui: &Ui| {
            tests::shown(ui)
                .into_iter()
                .find_map(|id| match ui.widget(id).kind {
                    Kind::Scroll { height, .. } => Some((id, height)),
                    _ => None,
                })
        };
        tests::on_context(|context| {
            let (_rig, mut panel) = tests::full(context);
            let mut icons = Icons::new(theme(&large).text);
            for (height, appearance) in [(952.0, large), (592.0, Appearance::default())] {
                panel.set_height(height);
                let ui = compose(&mut panel, &mut icons, &appearance, PanelEdge::Top);
                assert_eq!(most(&ui), None, "{height} high");
            }
            panel.set_height(952.0);
            panel.show(Some(Page::Network));
            let ui = compose(&mut panel, &mut icons, &large, PanelEdge::Top);
            assert_eq!(most(&ui).map(|page| page.1), Some(560.0));

            panel.show(None);
            panel.set_height(592.0);
            let mut ui = compose(&mut panel, &mut icons, &large, PanelEdge::Top);
            tests::show_failure(&mut ui);
            ui.layout();
            let view = ui.widget(most(&ui).expect("the panel scrolls").0).rect;
            let controls = tests::shown(&ui).into_iter();
            let controls = controls.filter(|&id| ui.widget(id).is_focusable());
            let mut left: Vec<_> = controls.collect();
            let slider = left.iter().copied().find(|&id| ui.value(id).is_some());
            let slider = slider.expect("a slider");
            let (at, value) = (ui.widget(slider).rect, ui.value(slider));
            assert!(ui.pointer_axis(at.x + at.w / 2.0, at.y + at.h / 2.0, 20.0));
            let moved = at.y - ui.widget(slider).rect.y;
            assert!((moved - 20.0).abs() < 0.5, "{moved} px");
            assert_eq!(ui.value(slider), value, "the wheel moves the view alone");
            for _ in 0..=left.len() {
                ui.key(athanor_sal::Key::Tab);
                let focus = ui.focus().expect("a control has the focus");
                let rect = ui.widget(focus).rect;
                assert!(
                    rect.y >= view.y && rect.y + rect.h <= view.y + view.h + 0.5,
                    "{:?} is out of view",
                    tests::text(&ui, focus)
                );
                left.retain(|&id| id != focus);
            }
            let missed: Vec<_> = left.iter().map(|&id| tests::text(&ui, id)).collect();
            assert!(missed.is_empty(), "Tab never reached {missed:?}");
        });
    }

    /// The screen gets lower under the panel, or the text gets larger in it: the control with the
    /// focus stays in view. With text past the largest of "Large text", as `text-scaling-factor`
    /// allows, the panel scrolls on a higher screen too.
    #[test]
    fn a_lower_screen_or_larger_text_leaves_no_control_out_of_reach() {
        use crate::panel::tests;

        let sized = |font_size: f32| Appearance {
            font_size,
            ..Appearance::default()
        };
        let scroll = |ui: &Ui| {
            let mut shown = tests::shown(ui).into_iter();
            shown.find(|&id| matches!(ui.widget(id).kind, Kind::Scroll { .. }))
        };
        tests::on_context(|context| {
            let (_rig, mut panel) = tests::full(context);
            let mut icons = Icons::new(theme(&sized(22.0)).text);
            let normal = Appearance::default().font_size;
            for (was, is) in [
                ((952.0, 22.0), (480.0, 22.0)),
                ((592.0, normal), (592.0, 22.0)),
            ] {
                panel.set_height(was.0);
                let mut old = compose(&mut panel, &mut icons, &sized(was.1), PanelEdge::Top);
                old.layout();
                let last = tests::shown(&old).into_iter();
                let last = last.filter(|&id| old.widget(id).is_focusable()).last();
                old.set_focus(last);
                panel.set_height(is.0);
                let mut new = compose(&mut panel, &mut icons, &sized(is.1), PanelEdge::Top);
                new.carry(&old);
                let seen = |ui: &mut Ui| {
                    ui.layout();
                    let view = ui.widget(scroll(ui).expect("it scrolls")).rect;
                    let rect = ui.widget(ui.focus().expect("the focus stays")).rect;
                    rect.y >= view.y && rect.y + rect.h <= view.y + view.h + 0.5
                };
                assert!(!seen(&mut new), "{was:?} to {is:?} needs no scroll");
                show_focus(&mut new);
                assert!(seen(&mut new), "{was:?} to {is:?}");
            }

            panel.set_height(952.0);
            let mut huge = compose(&mut panel, &mut icons, &sized(30.0), PanelEdge::Top);
            huge.layout();
            assert!(scroll(&huge).is_some());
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
