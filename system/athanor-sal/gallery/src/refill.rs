//! A list drawn again while it is used, as a list of networks is: "Connect" moves its item to
//! the top in a new `Ui` ([`Shell::replace_ui`]), or from the top to the end in one put in place
//! as it is ([`Shell::ui_mut`]), which sets its own focus; "Forget" removes it by filling the
//! list again ([`Ui::remove_children`]). Every item has the same two buttons, so only the items'
//! keys tell the toolkit where the focus belongs (`forge/test/shell/toolkit_refill_check.py`).

use crate::{theme, tr, Options};
use athanor_sal::driver::Role;
use athanor_sal::{Application, Event, Kind, Shell, SurfaceId, Ui, WidgetId};

/// The items, by name; none is a text to translate.
const ITEMS: [&str; 4] = ["Alpha", "Beta", "Gamma", "Delta"];

/// What a button does to its item.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Connect,
    Forget,
}

/// The items' buttons, each with its item and what it does.
type Buttons = Vec<(WidgetId, &'static str, Act)>;

pub struct App {
    options: Options,
    items: Vec<&'static str>,
    list: WidgetId,
    buttons: Buttons,
    window: Option<Ui>,
}

impl App {
    pub fn new(options: Options) -> Result<Self, String> {
        let mut app = Self {
            options,
            items: ITEMS.to_vec(),
            list: Ui::ROOT,
            buttons: Buttons::new(),
            window: None,
        };
        app.window = Some(app.build()?);
        Ok(app)
    }

    fn build(&mut self) -> Result<Ui, String> {
        let title = tr(self.options.lang, "refill")?;
        let mut ui = Ui::new(title, theme(), self.options.rtl);
        ui.min_width = 420.0;
        self.list = ui.add(Ui::ROOT, Kind::Column);
        self.fill(&mut ui)?;
        ui.layout();
        Ok(ui)
    }

    fn fill(&mut self, ui: &mut Ui) -> Result<(), String> {
        let lang = self.options.lang;
        let (connect, forget) = (tr(lang, "refill.connect")?, tr(lang, "refill.forget")?);
        self.buttons.clear();
        for &item in &self.items {
            let row = ui.add(self.list, Kind::Row);
            ui.set_key(row, item);
            ui.add(row, Kind::Label(item.into()));
            for (label, act) in [(connect, Act::Connect), (forget, Act::Forget)] {
                let button = ui.add(row, Kind::Button(label.into()));
                self.buttons.push((button, item, act));
            }
        }
        Ok(())
    }

    fn act(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        item: &'static str,
        act: Act,
    ) -> Result<(), String> {
        let first = self.items.first() == Some(&item);
        self.items.retain(|&i| i != item);
        match act {
            Act::Connect if first => {
                self.items.push(item);
                let mut ui = self.build()?;
                let used = self
                    .buttons
                    .iter()
                    .find(|&&(_, i, a)| (i, a) == (item, act));
                ui.set_focus(used.map(|&(button, ..)| button));
                if let Some(shown) = shell.ui_mut(surface) {
                    *shown = ui;
                }
            }
            Act::Connect => {
                self.items.insert(0, item);
                let ui = self.build()?;
                shell.replace_ui(surface, ui);
            }
            Act::Forget => {
                if let Some(ui) = shell.ui_mut(surface) {
                    ui.remove_children(self.list);
                    self.fill(ui)?;
                    ui.layout();
                }
            }
        }
        Ok(())
    }
}

impl Application for App {
    fn start(&mut self) -> Vec<(Ui, Role)> {
        let role = Role::Window {
            app_id: "athanor-sal-gallery".into(),
        };
        self.window
            .take()
            .map(|ui| (ui, role))
            .into_iter()
            .collect()
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        let Event::Clicked(id) = event else {
            return;
        };
        let Some(&(_, item, act)) = self.buttons.iter().find(|(button, ..)| *button == id) else {
            return;
        };
        if let Err(error) = self.act(shell, surface, item, act) {
            eprintln!("athanor-sal-gallery: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn button(app: &App, item: &str, act: Act) -> Option<WidgetId> {
        let found = app.buttons.iter().find(|(_, i, a)| (*i, *a) == (item, act));
        found.map(|(id, ..)| *id)
    }

    #[test]
    fn the_focus_follows_the_item_that_moves_and_leaves_the_one_that_goes() -> Result<(), String> {
        for lang in ["en", "it"] {
            let options =
                Options::parse(["--refill", "--lang", lang].map(String::from).into_iter())?;
            assert!(options.refill);
            let mut app = App::new(options)?;
            let mut ui = app.window.take().ok_or("no window")?;
            ui.set_focus(button(&app, "Gamma", Act::Connect));
            // As `Shell::replace_ui` draws it again.
            app.items = vec!["Gamma", "Alpha", "Beta", "Delta"];
            let mut moved = app.build()?;
            moved.carry(&ui);
            assert_eq!(moved.focus(), button(&app, "Gamma", Act::Connect));
            moved.remove_children(app.list);
            app.items.remove(0);
            app.fill(&mut moved)?;
            moved.layout();
            assert_eq!(moved.focus(), None, "no other item takes it");
        }
        Ok(())
    }
}
