//! The switcher's surface (doc_overview.md OV22, OV24, OV25): opened at a call on the output of
//! the window used last, one card centred on it, on the overlay layer with the keyboard, its
//! list of the windows in order of use; closed when a window is chosen or the switcher cancels.
//! It appears and leaves at once, with no motion.

use std::cell::RefCell;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::Duration;

use athanor_apps::entries::Apps;
use athanor_apps::sal::{entry_icon, Icons, ENTRY_ICON};
use athanor_sal::driver::{KeyboardInteractivity, Layer};
use athanor_sal::{
    Application, Event, Key, KeyModifiers, Kind, LayerOptions, ModifierState, Rgba, Shell,
    SurfaceId, TextStyle, Theme, Ui, WidgetId, Wrap,
};
use athanor_style::appearance::Appearance;
use athanor_style::sal;
use athanor_sulphur_client::{Client, Event as CompositorEvent, Window, WindowId};
use athanor_switcher::i18n::{self, tr};
use athanor_switcher::logic::{self, Call, Card, Held, Order};
use gio::prelude::*;

/// The layer shell's namespace of the card.
const NAMESPACE: &str = "athanor-switcher";
/// How long the card waits for the keyboard after it opens, a proposal and not a measurement
/// (failure behaviour of section 8).
const KEYBOARD_WAIT: Duration = Duration::from_millis(500);
/// The card is at most this share of its output's height, and scrolls beyond (OV22).
const HEIGHT_SHARE: f32 = 0.8;
/// The width a row's title asks for at most, in characters; a longer title ends in an ellipsis.
const TITLE_WIDTH: u32 = 48;
/// The output height assumed for an output that reports none.
const FALLBACK_HEIGHT: f32 = 720.0;
const ICON_THEME: &str = "Adwaita";

/// What reaches the surface from outside the toolkit's loop.
pub enum Input {
    Call(Call),
    /// A window added or changed, and whether it is activated.
    Window(WindowId, bool),
    WindowClosed(WindowId),
    Appearance(Appearance),
    /// The installed applications changed.
    Apps,
    /// The wait for the keyboard of the opening numbered so ended.
    Wait(u64),
    /// The switcher's name is not served: the card closes.
    Stop,
}

/// What the card knows of the keyboard (OV24).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keyboard {
    /// Not entered yet.
    Waiting,
    /// Entered; the held modifier is not known before the first `modifiers` event.
    Entered,
    Held(Held),
}

struct Shown {
    surface: SurfaceId,
    card: Card<WindowId>,
    /// The row of each window of the card.
    rows: Vec<(WindowId, WidgetId)>,
    keyboard: Keyboard,
    opening: u64,
}

pub struct Switcher {
    inputs: Rc<RefCell<Vec<Input>>>,
    client: Client,
    order: Order<WindowId>,
    appearance: Appearance,
    icons: Icons,
    apps: Apps,
    shown: Option<Shown>,
    openings: u64,
    /// The card is closed: the next turn ends the loop, whatever it is given.
    stopping: bool,
}

impl Switcher {
    pub fn new(inputs: Rc<RefCell<Vec<Input>>>, client: Client) -> Switcher {
        let order = Order::new(client.windows().iter().map(|w| (w.id, w.state.activated)));
        {
            let inputs = inputs.clone();
            client.connect_events(move |_, event| {
                let input = match event {
                    CompositorEvent::WindowAdded(w) | CompositorEvent::WindowChanged(w) => {
                        Input::Window(w.id, w.state.activated)
                    }
                    CompositorEvent::WindowRemoved(id) => Input::WindowClosed(*id),
                    _ => return,
                };
                inputs.borrow_mut().push(input);
            });
        }
        {
            let inputs = inputs.clone();
            athanor_style::appearance::watch(move |appearance| {
                inputs.borrow_mut().push(Input::Appearance(appearance));
            });
        }
        {
            let inputs = inputs.clone();
            gio::AppInfoMonitor::get().connect_changed(move |_| {
                inputs.borrow_mut().push(Input::Apps);
            });
        }
        let appearance = Appearance::read();
        Switcher {
            inputs,
            client,
            order,
            icons: Icons::new(ICON_THEME, ink(&appearance)),
            appearance,
            apps: Apps::installed(),
            shown: None,
            openings: 0,
            stopping: false,
        }
    }

    fn call(&mut self, shell: &mut Shell, call: Call) {
        match &mut self.shown {
            Some(shown) => {
                shown.card.step(call);
                self.select(shell);
            }
            None => self.open(shell, call),
        }
    }

    /// Opens the card on the output of the window used last, the second window selected for
    /// `Next` and the last for `Previous`; nothing without a window (OV24).
    fn open(&mut self, shell: &mut Shell, call: Call) {
        let Some(card) = Card::open(self.order.ids(), call) else {
            tracing::debug!("no window to switch to");
            return;
        };
        let windows = self.client.windows();
        let output = focused_output(&windows, &self.order, shell);
        let height = output_height(shell, output.as_deref());
        let outputs = shell.outputs().map(|o| (o.name.as_deref(), o.scale_factor));
        let scale = icon_scale(outputs, output.as_deref());
        let (ui, rows) = self.build(&card, &windows, height, scale);
        let surface = match shell.open_layer(ui, options(), output.as_deref()) {
            Ok(surface) => surface,
            Err(error) => {
                tracing::warn!(%error, "the switcher cannot open its card");
                return;
            }
        };
        self.openings += 1;
        let opening = self.openings;
        let inputs = self.inputs.clone();
        glib::timeout_add_local_once(KEYBOARD_WAIT, move || {
            inputs.borrow_mut().push(Input::Wait(opening));
        });
        self.shown = Some(Shown {
            surface,
            card,
            rows,
            keyboard: Keyboard::Waiting,
            opening,
        });
    }

    /// The card's widgets: a list in a scroll at most [`HEIGHT_SHARE`] of `height` tall, with
    /// the selected row selected, so that it takes the focus when the keyboard enters (OV25).
    fn build(
        &mut self,
        card: &Card<WindowId>,
        windows: &[Window],
        height: f32,
        scale: u16,
    ) -> (Ui, Vec<(WindowId, WidgetId)>) {
        let theme = theme(&self.appearance);
        let most = (height * HEIGHT_SHARE - 2.0 * theme.island_padding).max(0.0);
        let (mut ui, list, mut rows) = self.widgets(card, windows, theme.clone(), most, scale);
        ui.layout();
        // Shorter than the most: built again with the scroll as tall as the rows.
        let content = ui.widget(list).rect.h;
        if content < most {
            (ui, _, rows) = self.widgets(card, windows, theme, content, scale);
            ui.layout();
        }
        let selected = card.selected();
        if let Some(&(_, row)) = rows.iter().find(|(id, _)| *id == selected) {
            ui.select_row(row);
        }
        (ui, rows)
    }

    fn widgets(
        &mut self,
        card: &Card<WindowId>,
        windows: &[Window],
        theme: Theme,
        scroll: f32,
        scale: u16,
    ) -> (Ui, WidgetId, Vec<(WindowId, WidgetId)>) {
        let mut ui = Ui::new(&tr("Window switcher"), theme, i18n::is_rtl());
        let island = ui.island(Ui::ROOT, true, [0.0; 4]);
        let viewport = ui.scroll(island, scroll);
        let list = ui.list(viewport, &tr("Windows"));
        let mut rows = Vec::new();
        for &id in card.rows() {
            let Some(window) = windows.iter().find(|w| w.id == id) else {
                continue;
            };
            let info = self.apps.info(&window.app_id);
            let application = match info {
                Some(info) => info.name().to_string(),
                None => match logic::title(&window.app_id) {
                    name if name.is_empty() => tr("Unknown application"),
                    name => name,
                },
            };
            let title = logic::title(&window.title);
            let minimised = window.state.minimized;
            let row = ui.list_row(list, &logic::row_name(&title, &application, minimised));
            if let Some(image) = self.icons.image(&entry_icon(info), ENTRY_ICON, scale) {
                ui.image(row, image, f32::from(ENTRY_ICON), "");
            }
            let text = ui.add(row, Kind::Column);
            label(
                &mut ui,
                text,
                if title.is_empty() {
                    &application
                } else {
                    &title
                },
            );
            if minimised {
                let note = label(&mut ui, text, &logic::minimised_label());
                ui.set_text_style(
                    note,
                    TextStyle {
                        scale: sal::size::CAPTION.scale,
                        weight: sal::size::CAPTION.weight,
                        ..TextStyle::default()
                    },
                );
            }
            rows.push((id, row));
        }
        (ui, list, rows)
    }

    /// Selects the card's selected window in its list, which carries the focus with it.
    fn select(&mut self, shell: &mut Shell) {
        let Some(shown) = &self.shown else { return };
        let selected = shown.card.selected();
        let row = shown
            .rows
            .iter()
            .find(|(id, _)| *id == selected)
            .map(|(_, row)| *row);
        if let (Some(row), Some(ui)) = (row, shell.ui_mut(shown.surface)) {
            ui.select_row(row);
        }
    }

    /// Activates the selected window through the compositor client, which also activates its
    /// workspace or unminimises it, and closes the card (OV24).
    fn choose(&mut self, shell: &mut Shell) {
        let Some(shown) = self.shown.take() else {
            return;
        };
        shell.close(shown.surface);
        let window = shown.card.selected();
        if let Err(error) = self.client.window_actions().activate(window) {
            tracing::warn!(%error, "the chosen window cannot be activated");
        }
    }

    /// Closes the card and activates nothing: the window that had the keyboard keeps it.
    fn cancel(&mut self, shell: &mut Shell, why: &str) {
        if let Some(shown) = self.shown.take() {
            shell.close(shown.surface);
            tracing::info!("{why}; the switcher closed with no window chosen");
        }
    }

    fn closed_window(&mut self, shell: &mut Shell, id: WindowId) {
        self.order.removed(id);
        let Some(shown) = &mut self.shown else { return };
        let row = shown
            .rows
            .iter()
            .find(|(w, _)| *w == id)
            .map(|(_, row)| *row);
        if !shown.card.removed(id) {
            self.cancel(shell, "the last window on the card closed");
            return;
        }
        if let (Some(row), Some(ui)) = (row, shell.ui_mut(shown.surface)) {
            ui.set_visible(row, false);
            ui.layout();
        }
        self.select(shell);
    }

    fn ours(&self, surface: SurfaceId) -> bool {
        self.shown.as_ref().is_some_and(|s| s.surface == surface)
    }
}

impl Application for Switcher {
    fn close_ends_run(&self) -> bool {
        false
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        // A click on a row chooses it, as Enter does (OV24); the keys never reach the list.
        let Event::Selected(row) = event else { return };
        let Some(shown) = self.shown.as_mut().filter(|s| s.surface == surface) else {
            return;
        };
        if let Some(&(id, _)) = shown.rows.iter().find(|(_, r)| *r == row) {
            shown.card.select(id);
            self.choose(shell);
        }
    }

    fn keyboard(&mut self, shell: &mut Shell, surface: SurfaceId, focused: bool) {
        if !self.ours(surface) {
            return;
        }
        if !focused {
            self.cancel(shell, "the keyboard left the card");
        } else if let Some(shown) = self.shown.as_mut() {
            if shown.keyboard == Keyboard::Waiting {
                shown.keyboard = Keyboard::Entered;
            }
        }
    }

    fn modifiers(&mut self, shell: &mut Shell, surface: SurfaceId, state: ModifierState) {
        let Some(shown) = self.shown.as_mut().filter(|s| s.surface == surface) else {
            return;
        };
        // Pressed or locked; a latched modifier was used by the Tab that called (OV24).
        let alt = state.depressed.alt || state.locked.alt;
        let logo = state.depressed.logo || state.locked.logo;
        match shown.keyboard {
            Keyboard::Waiting => {}
            Keyboard::Entered => match logic::held(alt, logo) {
                Some(held) => shown.keyboard = Keyboard::Held(held),
                None => self.choose(shell),
            },
            Keyboard::Held(held) if !logic::still_held(held, alt, logo) => self.choose(shell),
            Keyboard::Held(_) => {}
        }
    }

    fn key(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        key: &Key,
        _modifiers: KeyModifiers,
    ) -> bool {
        if !self.ours(surface) {
            return false;
        }
        match key {
            Key::Tab | Key::Down => self.call(shell, Call::Next),
            Key::BackTab | Key::Up => self.call(shell, Call::Previous),
            Key::Enter => self.choose(shell),
            Key::Escape => self.cancel(shell, "Escape"),
            // Space, among the rest, chooses nothing (OV24).
            _ => {}
        }
        true
    }

    fn turn(&mut self, shell: &mut Shell) {
        if self.stopping {
            return shell.quit();
        }
        let inputs = std::mem::take(&mut *self.inputs.borrow_mut());
        for input in inputs {
            match input {
                Input::Call(call) => self.call(shell, call),
                Input::Window(id, activated) => self.order.seen(id, activated),
                Input::WindowClosed(id) => self.closed_window(shell, id),
                Input::Appearance(appearance) => {
                    self.icons.reset(ink(&appearance));
                    self.appearance = appearance;
                }
                Input::Apps => self.apps = Apps::installed(),
                Input::Wait(opening) => {
                    let waiting = self
                        .shown
                        .as_ref()
                        .is_some_and(|s| s.opening == opening && s.keyboard == Keyboard::Waiting);
                    if waiting {
                        self.cancel(shell, "the keyboard did not reach the card within 500 ms");
                    }
                }
                Input::Stop => {
                    self.cancel(shell, "the switcher's name is not served");
                    // Sal sends what a turn asked for as the next one begins, and the process
                    // may outlive the loop: a card not closed by then keeps the keyboard.
                    self.stopping = true;
                    // The next turn must come at once, not with the next event.
                    glib::idle_add_local_once(|| {});
                    return;
                }
            }
        }
        if self.client.is_closed() {
            shell.fail("the compositor client closed".into());
        }
    }

    fn closed(&mut self, _shell: &mut Shell, surface: SurfaceId) {
        // The compositor closed the card, as when its output left: cancelled, and the next call
        // opens it again.
        if self.ours(surface) {
            self.shown = None;
            tracing::info!("the compositor closed the card; no window chosen");
        }
    }
}

/// The first output of the window activated last, the first of the order of use; with none,
/// the first output Sal reports (OV22). The card is opened on an output it names, so one Sal
/// does not know, as when its monitor has just gone, does not count.
fn focused_output(windows: &[Window], order: &Order<WindowId>, shell: &Shell) -> Option<String> {
    let last = order.ids().first().copied();
    let last = windows.iter().find(|w| Some(w.id) == last).and_then(|w| {
        let known = |name: &&String| shell.outputs().any(|o| o.name.as_ref() == Some(*name));
        w.outputs.iter().find(known).cloned()
    });
    last.or_else(|| shell.outputs().find_map(|o| o.name.clone()))
}

/// The logical height of the output named `name`, or of the first output.
fn output_height(shell: &Shell, name: Option<&str>) -> f32 {
    shell
        .outputs()
        .find(|o| name.is_none() || o.name.as_deref() == name)
        .and_then(|o| o.logical_size)
        .map_or(FALLBACK_HEIGHT, |(_, h)| h as f32)
}

/// The scale the card's icons are drawn at: that of the output `name` among `outputs`, or
/// the densest one when the compositor picks the output.
fn icon_scale<'a>(
    outputs: impl Iterator<Item = (Option<&'a str>, i32)>,
    name: Option<&str>,
) -> u16 {
    let scale = outputs
        .filter(|&(output, _)| name.is_none() || output == name)
        .map(|(_, scale)| scale)
        .max();
    scale
        .and_then(|s| u16::try_from(s).ok())
        .unwrap_or(1)
        .max(1)
}

/// A label that keeps to one line and ends in an ellipsis past [`TITLE_WIDTH`] characters.
fn label(ui: &mut Ui, parent: WidgetId, text: &str) -> WidgetId {
    let label = ui.add(parent, Kind::Label(text.to_owned()));
    let mut wrap = Wrap::default();
    wrap.lines = NonZeroU32::new(1);
    wrap.max_width_chars = NonZeroU32::new(TITLE_WIDTH);
    ui.set_wrap(label, Some(wrap));
    label
}

/// Centred, unanchored, on the overlay layer, with the keyboard for as long as it is open
/// (OV22).
fn options() -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Overlay);
    options.namespace = NAMESPACE.to_owned();
    options.keyboard = KeyboardInteractivity::Exclusive;
    options
}

/// The ink of the symbolic icons.
fn ink(appearance: &Appearance) -> Rgba {
    Rgba(sal::palette(appearance).ink)
}

/// The card's colours and measures from the toolkit's tokens: opaque, the shell's neutral
/// surface, the panel radius (OV22).
fn theme(appearance: &Appearance) -> Theme {
    let palette = sal::palette(appearance);
    let mut theme = Theme::default();
    theme.background = Rgba([0, 0, 0, 0]);
    theme.surface = Rgba(palette.surf);
    theme.text = Rgba(palette.ink);
    theme.accent = Rgba(palette.acc_fg);
    theme.on_accent = Rgba(palette.acc_ink);
    theme.border = Rgba(palette.line);
    theme.focus = Rgba(palette.acc_fg);
    theme.font_size = appearance.font_size;
    theme.margin = 0.0;
    theme.gap = sal::space::M;
    theme.island = Rgba(palette.surf);
    theme.island_radius = sal::radius::PANEL;
    theme.island_padding = sal::space::L;
    theme
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_takes_the_keyboard_on_the_overlay_layer_and_stays_centred() {
        let options = options();
        assert_eq!(options.layer, Layer::Overlay);
        assert_eq!(options.keyboard, KeyboardInteractivity::Exclusive);
        assert_eq!(
            options.anchor,
            athanor_sal::driver::Anchor::empty(),
            "centred by the compositor"
        );
        assert_eq!(options.namespace, NAMESPACE);
    }

    #[test]
    fn icons_are_drawn_at_the_scale_of_the_cards_output() {
        let outputs = || [(Some("eDP-1"), 2), (Some("HDMI-A-1"), 1)].into_iter();
        assert_eq!(icon_scale(outputs(), Some("eDP-1")), 2);
        assert_eq!(icon_scale(outputs(), Some("HDMI-A-1")), 1);
        assert_eq!(icon_scale(outputs(), None), 2, "sharp wherever it opens");
        assert_eq!(icon_scale(std::iter::empty(), None), 1);
    }

    #[test]
    fn the_theme_is_opaque_with_the_panel_radius() {
        let theme = theme(&Appearance::default());
        assert_eq!(theme.island.0[3], 255);
        assert_eq!(theme.island_radius, sal::radius::PANEL);
    }
}
