//! A layer surface along the bottom edge of the first output with one button that has a tooltip
//! and a menu, as a dock's application button: the rig's check of the driver's popups (the dock
//! plan, task 4). The primary button, the secondary button and Shift+F10 open the menu above the
//! button. Its last item opens a longer menu in its place, once the click is over, as a bar's
//! popover whose rows change (#2169). Prints the rectangles the check aims at, then a line when
//! an item is activated, one when the menu refuses a popup of its own (Shift+F10 on an item), and
//! one when Escape reaches the surface with no menu open.

use athanor_sal::driver::{
    self, Anchor, Application, KeyboardInteractivity, Layer, LayerOptions, OutputInfo, Shell, Side,
    SurfaceId,
};
use athanor_sal::{Event, Kind, Rect, Theme, Ui, WidgetId};
use std::process::ExitCode;

/// The item that opens the longer menu.
const MORE: &str = "More";

/// The menu's widgets, laid out, and its first and last items. The `longer` one has an item more.
fn menu(longer: bool) -> (Ui, WidgetId, WidgetId) {
    let mut ui = Ui::new("Files", Theme::default(), false);
    let list = ui.add(Ui::ROOT, Kind::Menu);
    let first = ui.add(list, Kind::MenuItem("New Window".into()));
    ui.add(list, Kind::Separator);
    ui.add(list, Kind::MenuItem("Pin to Dock".into()));
    ui.add(list, Kind::MenuItem("Quit".into()));
    let mut last = ui.add(list, Kind::MenuItem(MORE.into()));
    if longer {
        last = ui.add(list, Kind::MenuItem("About".into()));
    }
    ui.layout();
    (ui, first, last)
}

fn print(name: &str, r: Rect) {
    println!("rect {name} {} {} {} {}", r.x, r.y, r.w, r.h);
}

#[derive(Default)]
struct Dock {
    shown: bool,
    /// The surface and the button of the last menu opened.
    from: Option<(SurfaceId, WidgetId)>,
    /// The longer menu opens in the next turn, after the click's release.
    longer: bool,
}

impl Dock {
    /// Opens the menu above the button of `from`.
    fn open(&self, shell: &mut Shell, longer: bool) {
        let Some((surface, button)) = self.from else {
            return;
        };
        if let Err(error) = shell.open_popup(surface, button, menu(longer).0, Side::Top) {
            eprintln!("athanor-sal-popup: {error}");
        }
    }
}

impl Application for Dock {
    fn output(&mut self, _: &OutputInfo) -> Option<(Ui, LayerOptions)> {
        if std::mem::replace(&mut self.shown, true) {
            return None;
        }
        let mut ui = Ui::new("Dock", Theme::default(), false);
        let button = ui.add(Ui::ROOT, Kind::Button("Files".into()));
        ui.set_has_popup(button, true);
        ui.set_tooltip(button, Some("Files"));
        let (w, h) = ui.layout();
        print(
            "surface",
            Rect {
                x: 0.0,
                y: 0.0,
                w,
                h,
            },
        );
        print("button", ui.widget(button).rect);
        let (short, first, more) = menu(false);
        print("item", short.widget(first).rect);
        print("more", short.widget(more).rect);
        // athanor-sulphur closes a top layer surface of a client its allow-list does not grant.
        let mut options = LayerOptions::new(Layer::Bottom);
        options.namespace = "athanor-sal-popup".into();
        options.anchor = Anchor::BOTTOM;
        options.keyboard = KeyboardInteractivity::OnDemand;
        Some((ui, options))
    }

    fn turn(&mut self, shell: &mut Shell) {
        if std::mem::take(&mut self.longer) {
            self.open(shell, true);
        }
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        if event == Event::Escape {
            println!("escape");
            return;
        }
        let (Event::Clicked(id) | Event::ContextMenu(id)) = event else {
            return;
        };
        let Some(ui) = shell.ui(surface) else {
            return;
        };
        match &ui.widget(id).kind {
            // A popup of the menu is refused, one popup is open at a time, and the menu stays.
            Kind::MenuItem(_) if matches!(event, Event::ContextMenu(_)) => {
                if let Err(error) = shell.open_popup(surface, id, menu(false).0, Side::Right) {
                    println!("refused {error}");
                }
            }
            Kind::MenuItem(label) if label == MORE => self.longer = true,
            Kind::MenuItem(label) => {
                println!("activated {label}");
                shell.close_popup();
            }
            Kind::Button(_) => {
                self.from = Some((surface, id));
                self.open(shell, false);
            }
            _ => {}
        }
    }
}

fn main() -> ExitCode {
    match driver::run(Dock::default()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("athanor-sal-popup: {error}");
            ExitCode::FAILURE
        }
    }
}
