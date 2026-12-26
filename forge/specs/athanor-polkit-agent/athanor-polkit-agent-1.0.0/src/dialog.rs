//! The dialog's widgets (doc_lock_and_prompts.md, LP11; the plan of LP18 step 5, sections 3.5
//! and 3.7): what a request shows, built as a Sal `Ui` without a display, and the one path the
//! password takes from the field to polkit's helper (plan, section 3.4).
//!
//! The dialog is an `alert-dialog` named "Authentication required", with the action's message
//! as its description. In order: the action's icon, the heading, the message, the program when
//! polkitd names it, the identity (a drop-down when polkit offers more than one), PAM's prompt
//! as the label of the field under it, the trusted password field or, for an echo-on prompt, a
//! visible field, PAM's information line (the fingerprint
//! state among others), announced at polite priority, PAM's error and the agent's own refusals
//! in an alert, announced at once, the keyboard layout, a "Details" check that shows the action
//! id and the command line, then Cancel and Authenticate. Every text that comes from polkitd,
//! PAM, NSS or the compositor passes `athanor_unit::text::line` first (T14).
//!
//! Its colours are Sal's own theme (`Theme::default`): the agent takes neither the user's accent
//! nor `athanor-style` (LP14; plan, section 3.5), and Sal has no dark theme yet.
//!
//! The network secret prompt of LP12 ([`network`]) is a dialog of its own, built from the same
//! parts: the trusted field, the layout and two buttons, with no identity and no details.
//!
//! The program is named only by the `program` detail that polkitd passes with the request, which
//! `pkexec` sets; nothing is read under `/proc`, and no name the caller controls (`argv[0]`,
//! `comm`) is shown (LP11, amended 2026-12-08). Without it the dialog has no program line.

use std::num::NonZeroU32;

use athanor_sal::driver::{Anchor, KeyboardInteractivity, Layer};
use athanor_sal::{
    FieldAidNames, Image, Kind, LayerOptions, Priority, Rgba, RootRole, TextStyle, Theme, Ui,
    WidgetId, Wrap,
};
use athanor_unit::text;
use zeroize::Zeroizing;

use crate::helper::{AnswerError, Attempt};
use crate::i18n::{self, tr, tr_with};
use crate::network::{password_acceptable, Secrets, Security};

/// The namespace of the dialog's layer surface, and of the dimmed overlays.
pub const NAMESPACE: &str = "athanor-polkit-agent";
/// The namespace of the surface that asks for the overlay layer at the start ([`probe`]).
pub const PROBE_NAMESPACE: &str = "athanor-polkit-agent-probe";
/// The dialog's least width, in logical pixels.
const WIDTH: f32 = 420.0;
/// Between the island's fill and its children.
const PADDING: f32 = 24.0;
/// The icon's side, in logical pixels.
pub const ICON_SIZE: u16 = 48;
/// The characters a wrapped line holds at most, and the lines a text takes at most.
const LINE_CHARS: u32 = 48;
const MESSAGE_LINES: u32 = 6;
const NOTE_LINES: u32 = 4;
/// The dimmed overlays' colour: black at half opacity.
pub const DIM: Rgba = Rgba([0, 0, 0, 128]);

/// The texts of one request, made safe to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// The action's message, as polkit gives it.
    pub message: String,
    /// The `program` detail, when polkitd passes one.
    pub program: Option<String>,
    /// The names of the identities offered.
    pub identities: Vec<String>,
    /// The index of the identity chosen among them.
    pub selected: usize,
    /// The action id.
    pub action_id: String,
    /// `pkexec`'s command line, when the details carry it.
    pub command_line: Option<String>,
}

impl View {
    /// The view of a request: `message`, `action_id` and `command_line` as polkitd sent them,
    /// `program` as the details carry it, if they do, and the identities by name.
    pub fn new(
        message: &str,
        action_id: &str,
        command_line: Option<&str>,
        program: Option<&str>,
        identities: &[&str],
        selected: usize,
    ) -> View {
        View {
            message: text::line(message, text::BODY_CHARS),
            program: program.map(|program| text::line(program, text::SUMMARY_CHARS)),
            identities: identities
                .iter()
                .map(|name| text::line(name, text::NAME_CHARS))
                .collect(),
            selected,
            action_id: text::line(action_id, text::SUMMARY_CHARS),
            command_line: command_line.map(command),
        }
    }
}

/// The command line as one safe line, with an ellipsis after it when it is longer than what is
/// shown: the person is told that they do not see all of it.
fn command(line: &str) -> String {
    let mut shown = text::line(line, text::SUMMARY_CHARS + 1);
    if let Some((cut, _)) = shown.char_indices().nth(text::SUMMARY_CHARS) {
        shown.truncate(cut);
        shown.push('…');
    }
    shown
}

/// The widgets the agent changes once the dialog is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Widgets {
    /// The drop-down of the identities, when more than one is offered.
    pub identity: Option<WidgetId>,
    /// PAM's prompt, the label of the field that answers it, as the greeter shows it.
    pub question: WidgetId,
    /// The trusted password field, for `PAM_PROMPT_ECHO_OFF`.
    pub secret: WidgetId,
    /// The visible field, for `PAM_PROMPT_ECHO_ON`.
    pub visible: WidgetId,
    /// PAM's information line.
    pub info: WidgetId,
    /// The alert of PAM's errors and the agent's refusals.
    pub error: WidgetId,
    pub(crate) error_text: WidgetId,
    /// The keyboard layout's label.
    pub layout: WidgetId,
    /// The "Details" check.
    pub details: WidgetId,
    details_group: WidgetId,
    /// The Cancel button.
    pub cancel: WidgetId,
    /// The Authenticate button.
    pub authenticate: WidgetId,
}

/// Which field answers the prompt the helper sent last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prompt {
    /// `PAM_PROMPT_ECHO_OFF`: the trusted password field.
    Secret,
    /// `PAM_PROMPT_ECHO_ON`: a visible field.
    Visible,
}

/// The dialog's layer surface: centred on the overlay layer with the keyboard while it is open
/// (LP11). It is opened with no output, so that Sulphur places it on the active output (plan,
/// section 3.5).
#[must_use]
pub fn dialog_options() -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Overlay);
    options.namespace = NAMESPACE.to_owned();
    options.anchor = Anchor::empty();
    options.exclusive_zone = 0;
    options.keyboard = KeyboardInteractivity::Exclusive;
    options.input_region = None;
    options
}

/// A dimmed overlay: the whole output on the overlay layer, with no keyboard and no pointer
/// (LP11, "a dimmed overlay on the other outputs").
#[must_use]
pub fn dim_options() -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Overlay);
    options.namespace = NAMESPACE.to_owned();
    options.anchor = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
    options.exclusive_zone = -1;
    options.keyboard = KeyboardInteractivity::None;
    options.input_region = Some(Vec::new());
    options
}

/// The surface by which the agent learns, before it registers, whether the compositor lets it show
/// a password window (LP11): one transparent pixel, with no widget.
#[must_use]
pub fn probe() -> Ui {
    let mut theme = Theme::default();
    theme.background = Rgba([0, 0, 0, 0]);
    theme.margin = 0.0;
    Ui::new("", theme, i18n::is_rtl())
}

/// The layer of [`probe`]: the dialog's, with neither the keyboard nor the pointer.
#[must_use]
pub fn probe_options() -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Overlay);
    options.namespace = PROBE_NAMESPACE.to_owned();
    options.anchor = Anchor::empty();
    options.exclusive_zone = 0;
    options.keyboard = KeyboardInteractivity::None;
    options.input_region = Some(Vec::new());
    options
}

fn wrapped(ui: &mut Ui, parent: WidgetId, text: &str, lines: u32) -> WidgetId {
    let label = ui.add(parent, Kind::Label(text.to_owned()));
    let mut wrap = Wrap::default();
    wrap.max_width_chars = NonZeroU32::new(LINE_CHARS);
    wrap.lines = NonZeroU32::new(lines);
    ui.set_wrap(label, Some(wrap));
    label
}

/// The dialog's widgets for `view`, with the action's `icon` when one was found. The fields wait,
/// hidden but for the secret one, for the helper's prompt; the information, the error, the
/// layout and the details are hidden until they have a text.
#[must_use]
pub fn dialog(view: &View, icon: Option<Image>) -> (Ui, Widgets) {
    let mut theme = Theme::default();
    theme.background = Rgba([0, 0, 0, 0]);
    theme.island_padding = PADDING;
    theme.section_gap = 12.0;
    let mut ui = Ui::new(&tr("Authentication required"), theme, i18n::is_rtl());
    ui.root_role = RootRole::AlertDialog;
    ui.set_description(Ui::ROOT, Some(&view.message));
    ui.set_field_aid_names(FieldAidNames {
        show: tr("Show Text"),
        hide: tr("Hide Text"),
        caps_lock: tr("Caps Lock is on"),
        show_item: tr("Show Text"),
    });
    let island = ui.island(Ui::ROOT, true, [0.0; 4]);
    ui.set_min_width(island, WIDTH);
    if let Some(icon) = icon {
        ui.image(island, icon, f32::from(ICON_SIZE), "");
    }
    // Wrapped, as a wrapped label takes the start edge of a right-to-left language.
    let heading = wrapped(&mut ui, island, &tr("Authentication required"), 2);
    ui.set_text_style(
        heading,
        TextStyle {
            scale: 1.3,
            weight: 700,
            features: Vec::new(),
        },
    );
    wrapped(&mut ui, island, &view.message, MESSAGE_LINES);
    if let Some(program) = &view.program {
        wrapped(
            &mut ui,
            island,
            &tr_with("Program: {program}", "program", program),
            NOTE_LINES,
        );
    }
    let identity = match view.identities.as_slice() {
        [only] => {
            wrapped(
                &mut ui,
                island,
                &tr_with("Authenticate as {user}", "user", only),
                1,
            );
            None
        }
        names => {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            Some(ui.drop_down(island, &tr("Identity"), &names, view.selected))
        }
    };
    let question = wrapped(&mut ui, island, "", NOTE_LINES);
    ui.set_visible(question, false);
    let secret = ui.trusted_password(island, &tr("Password"));
    let visible = ui.typed_field(island, "");
    ui.set_visible(visible, false);
    let info = wrapped(&mut ui, island, "", NOTE_LINES);
    ui.set_visible(info, false);
    let error = ui.add(island, Kind::Alert(String::new()));
    let error_text = wrapped(&mut ui, error, "", NOTE_LINES);
    ui.set_visible(error, false);
    let layout = wrapped(&mut ui, island, "", 1);
    ui.set_visible(layout, false);
    let details = ui.check(island, &tr("Details"), false);
    let details_group = ui.add(island, Kind::Group(tr("Details")));
    wrapped(
        &mut ui,
        details_group,
        &tr_with("Action: {action}", "action", &view.action_id),
        NOTE_LINES,
    );
    if let Some(command_line) = &view.command_line {
        wrapped(
            &mut ui,
            details_group,
            &tr_with("Command: {command}", "command", command_line),
            NOTE_LINES,
        );
    }
    ui.set_visible(details_group, false);
    let row = ui.add(island, Kind::Row);
    let cancel = ui.add(row, Kind::Button(tr("Cancel")));
    let authenticate = ui.add(row, Kind::Button(tr("Authenticate")));
    ui.set_focus(Some(secret));
    ui.layout();
    let widgets = Widgets {
        identity,
        question,
        secret,
        visible,
        info,
        error,
        error_text,
        layout,
        details,
        details_group,
        cancel,
        authenticate,
    };
    (ui, widgets)
}

impl Widgets {
    /// The field of `prompt`, shown and focused, named by PAM's prompt text when it has one, the
    /// other field hidden.
    pub fn prompt(&self, ui: &mut Ui, prompt: Prompt, text_from_pam: &str) {
        let name = text::line(text_from_pam, text::NAME_CHARS);
        let name = name.trim().trim_end_matches(':').trim_end();
        let (shown, hidden, fallback) = match prompt {
            Prompt::Secret => (self.secret, self.visible, tr("Password")),
            Prompt::Visible => (self.visible, self.secret, tr("Answer")),
        };
        let name = if name.is_empty() { &fallback } else { name };
        // Seen as the field's label, and heard as its name.
        ui.set_text(self.question, name);
        ui.set_visible(self.question, true);
        ui.set_accessible_name(shown, Some(name));
        ui.set_visible(hidden, false);
        ui.set_visible(shown, true);
        ui.set_focus(Some(shown));
        ui.layout();
    }

    /// The field the user types the answer in: the one shown.
    #[must_use]
    pub fn field(&self, ui: &Ui) -> (WidgetId, Prompt) {
        if ui.is_visible(self.visible) {
            (self.visible, Prompt::Visible)
        } else {
            (self.secret, Prompt::Secret)
        }
    }

    /// PAM's information line, the fingerprint state among others, announced at polite priority
    /// (AX13); an empty `text` hides it.
    pub fn info(&self, ui: &mut Ui, text_from_pam: &str) {
        let line = text::line(text_from_pam, text::SUMMARY_CHARS);
        ui.set_text(self.info, &line);
        ui.set_visible(self.info, !line.is_empty());
        if !line.is_empty() {
            ui.announce(&line, Priority::Polite);
        }
        ui.layout();
    }

    /// An error: PAM's, or the agent's own, in an alert announced at once (AX13); an empty
    /// `text` hides it. `text` is shown as a line, whoever wrote it.
    pub fn error(&self, ui: &mut Ui, text: &str) {
        let line = text::line(text, text::SUMMARY_CHARS);
        ui.set_text(self.error_text, &line);
        ui.set_accessible_name(self.error, Some(&line));
        ui.set_visible(self.error, !line.is_empty());
        if !line.is_empty() {
            ui.announce(&line, Priority::Assertive);
        }
        ui.layout();
    }

    /// Whether an error is shown: PAM's, or the agent's own, and not emptied as a line.
    #[must_use]
    pub fn shows_error(&self, ui: &Ui) -> bool {
        ui.is_visible(self.error)
    }

    /// The keyboard layout the field takes keys in, as the compositor names it (LP14), or none.
    pub fn layout(&self, ui: &mut Ui, name: Option<&str>) {
        show_layout(ui, self.layout, name);
    }

    /// Shows or hides the action id and the command line, as the "Details" check says.
    pub fn details(&self, ui: &mut Ui) {
        let shown = ui.is_active(self.details);
        ui.set_visible(self.details_group, shown);
        ui.layout();
    }

    /// The identity chosen in the drop-down; 0 without one.
    #[must_use]
    pub fn selected(&self, ui: &Ui) -> usize {
        match self.identity.map(|id| &ui.widget(id).kind) {
            Some(Kind::DropDown(drop)) => drop.selected(),
            _ => 0,
        }
    }
}

/// The layout's label `label` names the keyboard layout `name`, or hides without one.
fn show_layout(ui: &mut Ui, label: WidgetId, name: Option<&str>) {
    let name = name.map(|name| text::line(name, text::NAME_CHARS));
    let shown = name.as_deref().filter(|name| !name.is_empty());
    if let Some(name) = shown {
        ui.set_text(label, &tr_with("Keyboard layout: {layout}", "layout", name));
    }
    ui.set_visible(label, shown.is_some());
    ui.layout();
}

/// The widgets of the network secret prompt (LP12) that the agent changes once it is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkWidgets {
    /// The heading, which names a Wi-Fi password.
    pub heading: WidgetId,
    /// The network's name, as data.
    pub name: WidgetId,
    /// The alert that NetworkManager's previous password was refused, when it asks again.
    pub refused: Option<WidgetId>,
    /// The trusted password field.
    pub secret: WidgetId,
    /// The keyboard layout's label.
    pub layout: WidgetId,
    /// The Cancel button.
    pub cancel: WidgetId,
    /// The Connect button, sensitive while the field holds a password the network accepts.
    pub connect: WidgetId,
}

/// The network secret prompt of `request` (LP12), with the network's `icon` when the theme has
/// one. It looks unlike the authentication dialog: its own title and heading, which name a Wi-Fi
/// password, no identity, no program and no details. The network's name, which the access point
/// or any process of the user chooses, is data: a label of its own under the heading, never in
/// the title, the heading or a button, already one bounded line (`network::request`). The field
/// is Sal's trusted one, as the authentication dialog's: no clipboard (D36) and no value set
/// through AT-SPI (D40).
#[must_use]
pub fn network(request: &Secrets, icon: Option<Image>) -> (Ui, NetworkWidgets) {
    let mut theme = Theme::default();
    theme.background = Rgba([0, 0, 0, 0]);
    theme.island_padding = PADDING;
    theme.section_gap = 12.0;
    let title = tr("Wi-Fi password required");
    let mut ui = Ui::new(&title, theme, i18n::is_rtl());
    ui.root_role = RootRole::AlertDialog;
    let ask = tr("Type the password of this Wi-Fi network to connect to it.");
    ui.set_description(Ui::ROOT, Some(&ask));
    ui.set_field_aid_names(FieldAidNames {
        show: tr("Show Text"),
        hide: tr("Hide Text"),
        caps_lock: tr("Caps Lock is on"),
        show_item: tr("Show Text"),
    });
    let island = ui.island(Ui::ROOT, true, [0.0; 4]);
    ui.set_min_width(island, WIDTH);
    if let Some(icon) = icon {
        ui.image(island, icon, f32::from(ICON_SIZE), "");
    }
    let heading = wrapped(&mut ui, island, &title, 2);
    ui.set_text_style(
        heading,
        TextStyle {
            scale: 1.3,
            weight: 700,
            features: Vec::new(),
        },
    );
    wrapped(&mut ui, island, &ask, MESSAGE_LINES);
    let name = wrapped(&mut ui, island, &request.network, 2);
    ui.set_text_style(
        name,
        TextStyle {
            scale: 1.0,
            weight: 600,
            features: Vec::new(),
        },
    );
    let refused = request.retry.then(|| {
        let said = tr("The password was not accepted. Try again.");
        let refused = ui.add(island, Kind::Alert(String::new()));
        ui.set_accessible_name(refused, Some(&said));
        wrapped(&mut ui, refused, &said, NOTE_LINES);
        refused
    });
    let secret = ui.trusted_password(island, &tr("Password"));
    let layout = wrapped(&mut ui, island, "", 1);
    ui.set_visible(layout, false);
    let row = ui.add(island, Kind::Row);
    let cancel = ui.add(row, Kind::Button(tr("Cancel")));
    let connect = ui.add(row, Kind::Button(tr("Connect")));
    ui.set_sensitive(connect, false);
    ui.set_focus(Some(secret));
    ui.layout();
    let widgets = NetworkWidgets {
        heading,
        name,
        refused,
        secret,
        layout,
        cancel,
        connect,
    };
    (ui, widgets)
}

impl NetworkWidgets {
    /// Connect follows what the field holds: sensitive once the network accepts it.
    pub fn edited(&self, ui: &mut Ui, security: Security) {
        let acceptable = ui
            .password_text(self.secret)
            .is_some_and(|text| password_acceptable(security, text));
        ui.set_sensitive(self.connect, acceptable);
    }

    /// The password the field holds, when the network accepts it: copied once into a
    /// `Zeroizing` buffer of its own length, which never grows and so leaves no copy behind, and
    /// the field cleared. `None`, and the field kept, otherwise.
    pub fn take(&self, ui: &mut Ui, security: Security) -> Option<Zeroizing<String>> {
        let text = ui.password_text(self.secret)?;
        if !password_acceptable(security, text) {
            return None;
        }
        let mut password = Zeroizing::new(String::with_capacity(text.len()));
        password.push_str(text);
        ui.set_field_text(self.secret, "");
        ui.set_sensitive(self.connect, false);
        Some(password)
    }

    /// The keyboard layout the field takes keys in, as the compositor names it (LP14), or none.
    pub fn layout(&self, ui: &mut Ui, name: Option<&str>) {
        show_layout(ui, self.layout, name);
    }
}

/// Answers the waiting prompt with the shown field's text (plan, section 3.4): the trusted
/// field's is lent by `Ui::password_text` as a `&str`, never copied here; `Attempt::answer`
/// refuses one over 510 bytes or with a newline or a NUL with nothing written, and otherwise
/// copies it once into its `Secret`, writes it and clears the `Secret`, whether or not the
/// write succeeded. The field is cleared in the same call, whatever the answer, unless no
/// prompt waited, when the text stays for the prompt to come. A refusal is said in the alert.
pub fn submit(ui: &mut Ui, widgets: &Widgets, attempt: &mut Attempt) -> Result<(), AnswerError> {
    let (field, prompt) = widgets.field(ui);
    let answered = match prompt {
        Prompt::Secret => match ui.password_text(field) {
            Some(text) => attempt.answer(text),
            None => Err(AnswerError::NotAsked),
        },
        Prompt::Visible => match ui.field_text(field) {
            Some(text) => attempt.answer(&text),
            None => Err(AnswerError::NotAsked),
        },
    };
    if answered != Err(AnswerError::NotAsked) {
        ui.set_field_text(field, "");
    }
    match answered {
        Err(AnswerError::TooLong) => widgets.error(ui, &tr("The password is too long.")),
        Err(AnswerError::NotAccepted) => {
            widgets.error(
                ui,
                &tr("The password holds a character that is not accepted."),
            );
        }
        Ok(()) => widgets.error(ui, ""),
        Err(_) => {}
    }
    answered
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;

    use athanor_sal::Event;

    use super::*;
    use crate::queue::Cookie;

    fn view(identities: &[&str]) -> View {
        View::new(
            "Authentication is needed to run `/usr/bin/true' as the super user",
            "org.freedesktop.policykit.exec",
            Some("/usr/bin/true"),
            Some("/usr/bin/bash"),
            identities,
            0,
        )
    }

    /// An attempt whose helper has asked for a password, on one end of a socket pair.
    fn asked() -> (Attempt, UnixStream) {
        let (client, mut helper) = UnixStream::pair().expect("socket pair");
        let mut attempt =
            Attempt::over(client, "ada", &Cookie::new("c00k1e".to_owned())).expect("attempt");
        helper
            .write_all(b"PAM_PROMPT_ECHO_OFF Password: \n")
            .expect("prompt");
        while attempt.step().is_none() {}
        (attempt, helper)
    }

    /// What the agent wrote after the handshake, once it is gone.
    fn answers(attempt: Attempt, mut helper: UnixStream) -> Vec<u8> {
        drop(attempt);
        helper.shutdown(Shutdown::Write).expect("shutdown");
        let mut sent = Vec::new();
        helper.read_to_end(&mut sent).expect("read");
        sent.split_off(b"ada\nc00k1e\n".len())
    }

    /// Types `text` in the trusted field, as the keyboard would, and answers the prompt.
    fn typed(text: &str) -> (Ui, Widgets, Result<(), AnswerError>, Vec<u8>) {
        let (mut ui, widgets) = dialog(&view(&["ada"]), None);
        assert_eq!(
            ui.set_field_text(widgets.secret, text),
            Some(Event::Edited(widgets.secret))
        );
        let (mut attempt, helper) = asked();
        let answered = submit(&mut ui, &widgets, &mut attempt);
        let sent = answers(attempt, helper);
        (ui, widgets, answered, sent)
    }

    #[test]
    fn the_dialog_is_an_alert_dialog_described_by_the_message_with_a_trusted_field() {
        let (ui, widgets) = dialog(&view(&["ada"]), None);
        assert_eq!(ui.root_role, RootRole::AlertDialog);
        assert_eq!(ui.title, "Authentication required");
        assert_eq!(
            ui.description(Ui::ROOT),
            Some(view(&["ada"]).message.as_str())
        );
        assert_eq!(ui.password_text(widgets.secret), Some(""));
        assert_eq!(ui.password_text(widgets.visible), None);
        assert!(widgets.identity.is_none(), "one identity, no drop-down");
        assert_eq!(ui.focus(), Some(widgets.secret));
        for hidden in [widgets.visible, widgets.info, widgets.error, widgets.layout] {
            assert!(!ui.is_visible(hidden));
        }
    }

    #[test]
    fn more_than_one_identity_is_a_drop_down_with_the_chosen_one() {
        let mut both = view(&["root", "ada"]);
        both.selected = 1;
        let (ui, widgets) = dialog(&both, None);
        let identity = widgets.identity.expect("a drop-down");
        assert_eq!(widgets.selected(&ui), 1);
        assert!(matches!(&ui.widget(identity).kind,
            Kind::DropDown(drop) if drop.chosen_text() == "ada"));
    }

    #[test]
    fn every_shown_text_is_one_line_without_hidden_characters() {
        let hostile = View::new(
            "Allow\nroot\u{202E}txt.exe",
            "org.example\u{0007}.action",
            Some("rm -rf /\n\u{2066}x"),
            Some("/usr/bin/\u{200F}evil"),
            &["ro\not"],
            0,
        );
        assert_eq!(hostile.message, "Allowroottxt.exe");
        assert_eq!(hostile.action_id, "org.example.action");
        assert_eq!(hostile.command_line.as_deref(), Some("rm -rf /x"));
        assert_eq!(hostile.program.as_deref(), Some("/usr/bin/evil"));
        assert_eq!(hostile.identities, ["root"]);
    }

    #[test]
    fn a_command_line_that_is_cut_says_so() {
        let shown = |line: &str| {
            View::new("m", "a", Some(line), None, &["ada"], 0)
                .command_line
                .expect("a command line")
        };
        let whole = "é".repeat(text::SUMMARY_CHARS);
        assert_eq!(shown(&whole), whole, "at the limit, all of it is shown");
        assert_eq!(
            shown(&format!("{whole}\u{202E}\n")),
            whole,
            "hidden ones do not count"
        );
        assert_eq!(shown(&format!("{whole}x")), format!("{whole}…"));
    }

    #[test]
    fn the_program_line_is_shown_only_when_polkitd_names_the_program() {
        let named = view(&["ada"]);
        let mut unnamed = named.clone();
        unnamed.program = None;
        assert_eq!(View::new("m", "a", None, None, &["ada"], 0).program, None);
        // The program's line is the one widget the two dialogs do not share.
        assert_eq!(
            dialog(&named, None).0.len(),
            dialog(&unnamed, None).0.len() + 1
        );
    }

    #[test]
    fn a_prompt_shows_its_field_named_by_pams_text() {
        let (mut ui, widgets) = dialog(&view(&["ada"]), None);
        assert!(!ui.is_visible(widgets.question), "no label before PAM asks");
        widgets.prompt(&mut ui, Prompt::Visible, "One-time code: ");
        assert!(ui.is_visible(widgets.question));
        assert!(matches!(&ui.widget(widgets.question).kind,
            Kind::Label(text) if text == "One-time code"));
        assert_eq!(widgets.field(&ui), (widgets.visible, Prompt::Visible));
        assert!(!ui.is_visible(widgets.secret));
        assert_eq!(ui.focus(), Some(widgets.visible));
        widgets.prompt(&mut ui, Prompt::Secret, "Password: ");
        assert_eq!(widgets.field(&ui), (widgets.secret, Prompt::Secret));
        assert!(!ui.is_visible(widgets.visible));
    }

    #[test]
    fn the_fingerprint_state_is_polite_and_an_error_is_an_assertive_alert() {
        let (mut ui, widgets) = dialog(&view(&["ada"]), None);
        widgets.info(&mut ui, "Place your finger on the reader");
        assert!(ui.is_visible(widgets.info));
        assert_eq!(
            ui.announcement(),
            Some(("Place your finger on the reader", Priority::Polite))
        );
        widgets.error(&mut ui, "Authentication failure");
        assert!(ui.is_visible(widgets.error));
        assert!(matches!(ui.widget(widgets.error).kind, Kind::Alert(_)));
        assert_eq!(
            ui.announcement(),
            Some(("Authentication failure", Priority::Assertive))
        );
        widgets.error(&mut ui, "");
        assert!(!ui.is_visible(widgets.error));
    }

    #[test]
    fn details_follow_their_check() {
        let (mut ui, widgets) = dialog(&view(&["ada"]), None);
        assert!(!ui.is_visible(widgets.details_group));
        assert_eq!(
            ui.activate(widgets.details),
            Some(Event::Toggled(widgets.details))
        );
        widgets.details(&mut ui);
        assert!(ui.is_visible(widgets.details_group));
    }

    #[test]
    fn the_layout_shows_once_named() {
        let (mut ui, widgets) = dialog(&view(&["ada"]), None);
        widgets.layout(&mut ui, Some("English (US)\u{202E}"));
        assert!(ui.is_visible(widgets.layout));
        assert!(matches!(&ui.widget(widgets.layout).kind,
            Kind::Label(text) if text == "Keyboard layout: English (US)"));
        widgets.layout(&mut ui, None);
        assert!(!ui.is_visible(widgets.layout));
    }

    #[test]
    fn a_password_of_510_bytes_is_written_and_the_field_cleared() {
        let password = "a".repeat(510);
        let (ui, widgets, answered, sent) = typed(&password);
        assert_eq!(answered, Ok(()));
        assert_eq!(sent, format!("{password}\n").into_bytes());
        assert_eq!(
            ui.password_text(widgets.secret),
            Some(""),
            "cleared at once"
        );
        assert!(!ui.is_visible(widgets.error));
    }

    #[test]
    fn a_password_of_511_bytes_is_refused_with_nothing_written_and_said() {
        let (ui, widgets, answered, sent) = typed(&"a".repeat(511));
        assert_eq!(answered, Err(AnswerError::TooLong));
        assert!(sent.is_empty(), "nothing written");
        assert_eq!(
            ui.password_text(widgets.secret),
            Some(""),
            "cleared at once"
        );
        assert!(ui.is_visible(widgets.error));
    }

    /// A field typed into holds neither a newline nor a NUL (Sal keeps neither), so the path
    /// below the field is driven with them: `submit` hands `Attempt::answer` the field's borrow
    /// unchanged.
    #[test]
    fn a_password_with_a_newline_or_a_nul_is_refused_with_nothing_written() {
        for text in ["hunter2\nroot", "hun\0ter2"] {
            let (mut attempt, helper) = asked();
            assert_eq!(
                attempt.answer(text),
                Err(AnswerError::NotAccepted),
                "{text:?}"
            );
            assert!(answers(attempt, helper).is_empty(), "{text:?}");
        }
        let (mut ui, widgets) = dialog(&view(&["ada"]), None);
        ui.set_field_text(widgets.secret, "hunter2\nroot\0");
        assert_eq!(ui.password_text(widgets.secret), Some("hunter2root"));
    }

    #[test]
    fn a_visible_prompt_is_answered_from_the_visible_field() {
        let (mut ui, widgets) = dialog(&view(&["ada"]), None);
        let (client, mut helper) = UnixStream::pair().expect("socket pair");
        let mut attempt =
            Attempt::over(client, "ada", &Cookie::new("c00k1e".to_owned())).expect("attempt");
        helper
            .write_all(b"PAM_PROMPT_ECHO_ON One-time code: \n")
            .expect("prompt");
        while attempt.step().is_none() {}
        widgets.prompt(&mut ui, Prompt::Visible, "One-time code: ");
        ui.set_field_text(widgets.visible, "123456");
        assert_eq!(submit(&mut ui, &widgets, &mut attempt), Ok(()));
        assert_eq!(ui.field_text(widgets.visible).as_deref(), Some(""));
        assert_eq!(answers(attempt, helper), b"123456\n");
    }

    #[test]
    fn before_the_prompt_nothing_is_written_and_the_text_stays() {
        let (mut ui, widgets) = dialog(&view(&["ada"]), None);
        let (client, helper) = UnixStream::pair().expect("socket pair");
        let mut attempt =
            Attempt::over(client, "ada", &Cookie::new("c00k1e".to_owned())).expect("attempt");
        ui.set_field_text(widgets.secret, "hunter2");
        assert_eq!(
            submit(&mut ui, &widgets, &mut attempt),
            Err(AnswerError::NotAsked)
        );
        assert_eq!(ui.password_text(widgets.secret), Some("hunter2"));
        assert!(answers(attempt, helper).is_empty());
    }

    fn home(retry: bool) -> Secrets {
        Secrets {
            id: 1,
            network: "Home".to_owned(),
            security: Security::Wpa,
            retry,
        }
    }

    fn label(ui: &Ui, id: WidgetId) -> String {
        match &ui.widget(id).kind {
            Kind::Label(text) | Kind::Button(text) => text.clone(),
            _ => panic!("not a label"),
        }
    }

    #[test]
    fn the_network_prompt_names_a_wifi_password_and_shows_the_name_as_data() {
        let (ui, widgets) = network(&home(false), None);
        let (auth, _) = dialog(&view(&["ada"]), None);
        assert_eq!(ui.root_role, RootRole::AlertDialog);
        assert_eq!(ui.title, "Wi-Fi password required");
        assert_ne!(ui.title, auth.title, "unlike the authentication dialog");
        assert_eq!(label(&ui, widgets.heading), ui.title);
        // The name is a label of its own, outside the title, the heading and the buttons.
        assert_eq!(label(&ui, widgets.name), "Home");
        for id in [widgets.cancel, widgets.connect] {
            assert!(!label(&ui, id).contains("Home"));
        }
        assert_eq!(ui.password_text(widgets.secret), Some(""));
        assert_eq!(ui.focus(), Some(widgets.secret));
        assert!(!ui.is_sensitive(widgets.connect), "nothing typed yet");
        // No identity, program line or details: fewer widgets than the smallest authentication
        // dialog, which has no icon and no program either.
        let (bare, _) = dialog(&View::new("m", "a", None, None, &["ada"], 0), None);
        assert!(ui.len() < bare.len(), "{} {}", ui.len(), bare.len());
        assert_eq!(widgets.refused, None);
        let (again, retry) = network(&home(true), None);
        let refused = retry.refused.expect("an alert");
        assert!(matches!(again.widget(refused).kind, Kind::Alert(_)));
    }

    /// D40 (LP17, #2093): every field of the agent's dialogs refuses a value set through AT-SPI
    /// (athanor-sal's `trusted_password_refuses_set_value` and `a_typed_field_refuses_set_value`):
    /// the secret fields are Sal's trusted field, and the answer PAM asks with its echo on, a
    /// one-time code say, a typed field. No process of the user submits what the person never
    /// typed, towards PAM's lockout.
    #[test]
    fn every_field_refuses_a_value_set_through_atspi() {
        let (auth, widgets) = dialog(&view(&["ada"]), None);
        assert!(auth.refuses_set_value(widgets.secret));
        assert!(auth.refuses_set_value(widgets.visible));
        let (wifi, widgets) = network(&home(false), None);
        assert!(wifi.refuses_set_value(widgets.secret));
    }

    /// The network's name comes from the access point or any process of the user: a 300-
    /// character name with bidirectional overrides reaches the prompt as `network::request`
    /// bounds it, and the prompt shows that and nothing else.
    #[test]
    fn a_hostile_network_name_is_shown_as_the_request_bounds_it() {
        let mut hostile = home(false);
        hostile.network = text::line(
            &format!("\u{202E}{}\u{2066}\n", "w".repeat(300)),
            text::NAME_CHARS,
        );
        let (ui, widgets) = network(&hostile, None);
        let shown = label(&ui, widgets.name);
        assert_eq!(shown.chars().count(), text::NAME_CHARS);
        assert!(shown.chars().all(|c| c == 'w'), "{shown:?}");
    }

    #[test]
    fn connect_follows_the_password_and_takes_it_once_then_clears_the_field() {
        let (mut ui, widgets) = network(&home(false), None);
        ui.set_field_text(widgets.secret, "short");
        widgets.edited(&mut ui, Security::Wpa);
        assert!(!ui.is_sensitive(widgets.connect));
        assert!(
            widgets.take(&mut ui, Security::Wpa).is_none(),
            "WPA refuses it"
        );
        assert_eq!(ui.password_text(widgets.secret), Some("short"), "kept");
        ui.set_field_text(widgets.secret, "correct horse");
        widgets.edited(&mut ui, Security::Wpa);
        assert!(ui.is_sensitive(widgets.connect));
        let taken = widgets.take(&mut ui, Security::Wpa).expect("acceptable");
        assert_eq!(taken.as_str(), "correct horse");
        assert_eq!(taken.capacity(), taken.len(), "a buffer that never grew");
        assert_eq!(
            ui.password_text(widgets.secret),
            Some(""),
            "cleared at once"
        );
        assert!(!ui.is_sensitive(widgets.connect));
    }

    #[test]
    fn the_dialog_takes_the_keyboard_on_the_overlay_and_the_dim_takes_nothing() {
        let options = dialog_options();
        assert_eq!(options.layer, Layer::Overlay);
        assert_eq!(options.keyboard, KeyboardInteractivity::Exclusive);
        let dim_options = dim_options();
        assert_eq!(dim_options.layer, Layer::Overlay);
        assert_eq!(dim_options.keyboard, KeyboardInteractivity::None);
        assert_eq!(dim_options.input_region, Some(Vec::new()));
    }

    #[test]
    fn the_probe_asks_for_the_dialogs_layer_and_shows_and_takes_nothing() {
        let options = probe_options();
        assert_eq!(options.layer, dialog_options().layer);
        assert_eq!(options.keyboard, KeyboardInteractivity::None);
        assert_eq!(options.input_region, Some(Vec::new()));
        let (width, height) = probe().layout();
        assert!(width <= 1.0 && height <= 1.0, "{width}x{height}");
    }
}
