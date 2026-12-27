//! Whether the compositor lets this program on the layers it is about to use. A compositor that
//! grants the top layers to some programs only, as athanor-sulphur does (`doc_own_stack.md`
//! OS4), closes the surface of any other, and it says so only once a surface is there. A program
//! that shows nothing until a person asks would learn it at that moment, long after it told
//! systemd it was ready: [`LayerProbe`] asks at the start with a surface nobody sees.

use smithay_client_toolkit::shell::wlr_layer::{Anchor, KeyboardInteractivity, Layer};

use crate::{LayerOptions, Rgba, Shell, SurfaceId, Theme, Ui};

/// A surface opened once on a layer, transparent, with neither the keyboard nor the pointer and
/// out of the accessibility tree, and closed as soon as the compositor accepts it.
///
/// The application hands it four of its hooks, each by the method of the same name:
/// [`turn`](Self::turn), [`drawn`](Self::drawn), [`closed`](Self::closed) and
/// [`output_left`](Self::output_left). It answers in one of three ways:
///
/// - the compositor accepts the surface: `on_ready` runs, and [`held`](Self::held) is true;
/// - there is no output to show it on: `on_ready` runs as well, since the program can only wait,
///   and the question is asked at the first output;
/// - the compositor closes the surface while an output is there: the run ends with an error that
///   names the missing permission ([`Shell::fail`]), and `on_ready` never runs, unless it had
///   without an output.
///
/// [`answered`](Self::answered) is true after the first two, until the question is asked again.
///
/// `on_ready` runs once: it is where a program takes its bus name and tells systemd it is ready.
pub struct LayerProbe {
    layer: Layer,
    namespace: String,
    asking: Asking<SurfaceId>,
    on_ready: Option<Box<dyn FnOnce()>>,
}

impl LayerProbe {
    /// A probe of `layer`, whose surface has the layer shell's `namespace`: its own, so that the
    /// compositor's journal tells it from the program's surfaces.
    pub fn new(layer: Layer, namespace: &str, on_ready: impl FnOnce() + 'static) -> LayerProbe {
        LayerProbe {
            layer,
            namespace: namespace.to_owned(),
            asking: Asking::default(),
            on_ready: Some(Box::new(on_ready)),
        }
    }

    /// Whether the compositor accepted the surface. It is a permission for the whole connection:
    /// it stays true when every output leaves, and does not say that one is there now.
    #[must_use]
    pub fn held(&self) -> bool {
        self.asking.state == State::Held
    }

    /// Whether nothing is left to wait for: the compositor accepted the surface, or there is no
    /// output to ask with. It is false again while the first output is asked about, and after a
    /// refusal.
    #[must_use]
    pub fn answered(&self) -> bool {
        self.asking.answered()
    }

    /// Opens the surface when it is time to, from [`Application::turn`](crate::Application::turn).
    pub fn turn(&mut self, shell: &mut Shell) {
        if !self.asking.due(shell.outputs().next().is_some()) {
            return;
        }
        let opened = shell
            .open_layer(surface(), options(self.layer, &self.namespace), None)
            .and_then(|id| shell.set_accessible(id, false).map(|()| id));
        match opened {
            Ok(id) => self.asking.state = State::Asked(id),
            Err(error) => shell.fail(error),
        }
    }

    /// Takes the first frame of `surface`, from
    /// [`Application::drawn`](crate::Application::drawn). Whether it was the probe's, which is
    /// then accepted.
    pub fn drawn(&mut self, shell: &mut Shell, surface: SurfaceId) -> bool {
        let accepted = self.asking.accepted(surface);
        if accepted {
            shell.close(surface);
            self.ready();
        }
        accepted
    }

    /// Takes the end of `surface`, from [`Application::closed`](crate::Application::closed).
    pub fn closed(&mut self, shell: &mut Shell, surface: SurfaceId) {
        let has_output = shell.outputs().next().is_some();
        match self.asking.closed(surface, has_output) {
            Closed::Other | Closed::Again => {}
            Closed::NoOutput => self.ready(),
            Closed::Refused => shell.fail(
                format!(
                    "the compositor does not grant this program the top layers: it closed {} on \
                     the {:?} layer",
                    self.namespace, self.layer
                )
                .into(),
            ),
        }
    }

    /// An output left, from [`Application::output_left`](crate::Application::output_left): what
    /// the compositor closed until now, it may have closed with that output.
    pub fn output_left(&mut self) {
        self.asking.unexplained = false;
    }

    fn ready(&mut self) {
        if let Some(on_ready) = self.on_ready.take() {
            on_ready();
        }
    }
}

/// How far the question went, by the surface that asks it.
#[derive(Debug, PartialEq)]
enum State<S> {
    /// To ask at the next turn.
    Untried,
    /// To ask once there is an output.
    NoOutput,
    Asked(S),
    Held,
    Refused,
}

/// What the end of a surface means.
#[derive(Debug, PartialEq)]
enum Closed {
    /// It was not the probe's.
    Other,
    /// It may have closed with its output: the question is asked again.
    Again,
    NoOutput,
    Refused,
}

/// The question and its answers. The compositor closes a surface in the same words whether it
/// refuses it or loses its output, and says that the output left only afterwards: one close is
/// no answer. The answer to a second surface comes after all it had said before, so a second
/// close with no output gone in between is a refusal.
///
/// For the same reason the first surface is opened without waiting for an output: when its answer
/// comes, the outputs that were there at the start have been announced, and none means none.
struct Asking<S> {
    state: State<S>,
    /// A surface was closed, and no output left since.
    unexplained: bool,
}

impl<S> Default for Asking<S> {
    fn default() -> Self {
        Asking {
            state: State::Untried,
            unexplained: false,
        }
    }
}

impl<S: Copy + PartialEq> Asking<S> {
    /// Whether to open a surface now.
    fn due(&self, has_output: bool) -> bool {
        match self.state {
            State::Untried => true,
            State::NoOutput => has_output,
            State::Asked(_) | State::Held | State::Refused => false,
        }
    }

    fn answered(&self) -> bool {
        matches!(self.state, State::Held | State::NoOutput)
    }

    fn accepted(&mut self, surface: S) -> bool {
        let accepted = self.state == State::Asked(surface);
        if accepted {
            self.state = State::Held;
        }
        accepted
    }

    fn closed(&mut self, surface: S, has_output: bool) -> Closed {
        if self.state != State::Asked(surface) {
            return Closed::Other;
        }
        let again = std::mem::replace(&mut self.unexplained, has_output);
        let (state, closed) = match (has_output, again) {
            (false, _) => (State::NoOutput, Closed::NoOutput),
            (true, false) => (State::Untried, Closed::Again),
            (true, true) => (State::Refused, Closed::Refused),
        };
        self.state = state;
        closed
    }
}

/// Nothing: no text, no margin and a transparent background.
fn surface() -> Ui {
    let theme = Theme {
        background: Rgba([0, 0, 0, 0]),
        margin: 0.0,
        ..Theme::default()
    };
    Ui::new("", theme, false)
}

fn options(layer: Layer, namespace: &str) -> LayerOptions {
    let mut options = LayerOptions::new(layer);
    options.namespace = namespace.to_owned();
    options.anchor = Anchor::empty();
    options.exclusive_zone = 0;
    options.keyboard = KeyboardInteractivity::None;
    options.input_region = Some(Vec::new());
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opens the surface `id`, which must be due.
    fn ask(asking: &mut Asking<u8>, id: u8, has_output: bool) {
        assert!(asking.due(has_output), "surface {id} is due");
        asking.state = State::Asked(id);
        assert!(!asking.due(true), "one surface at a time");
    }

    #[test]
    fn a_drawn_surface_is_the_permission_and_is_asked_once() {
        let mut asking = Asking::default();
        ask(&mut asking, 1, true);
        assert!(!asking.accepted(7), "another surface is no answer");
        assert!(!asking.answered());
        assert!(asking.accepted(1));
        assert!(asking.answered());
        assert_eq!(asking.state, State::Held);
        assert!(!asking.due(true));
        assert_eq!(asking.closed(1, true), Closed::Other);
    }

    #[test]
    fn a_surface_closed_twice_with_the_outputs_in_place_is_refused() {
        let mut asking = Asking::default();
        ask(&mut asking, 1, true);
        assert_eq!(asking.closed(7, true), Closed::Other);
        assert_eq!(asking.closed(1, true), Closed::Again);
        assert!(!asking.answered(), "still open");
        ask(&mut asking, 2, true);
        assert_eq!(asking.closed(2, true), Closed::Refused);
        assert!(!asking.due(true), "a refusal is not asked again");
        assert!(!asking.answered(), "nor is it an answer to go on with");
    }

    #[test]
    fn without_an_output_the_question_waits_for_the_first() {
        let mut asking = Asking::default();
        // Before the first answer the outputs may not have been announced: asked all the same.
        ask(&mut asking, 1, false);
        assert_eq!(asking.closed(1, false), Closed::NoOutput);
        assert!(!asking.due(false));
        assert!(asking.answered(), "without an output nothing waits");
        ask(&mut asking, 2, true);
        assert!(!asking.answered(), "asked again at the first output");
        assert!(asking.accepted(2));
        assert!(asking.answered());
    }

    #[test]
    fn an_output_that_left_is_no_refusal_however_often() {
        let mut asking = Asking::default();
        for id in 1..5 {
            ask(&mut asking, id, true);
            // The surface closes first, while the output is still listed.
            assert_eq!(asking.closed(id, true), Closed::Again);
            asking.unexplained = false;
        }
        // The last output leaves: the surface asked for meanwhile is closed with none left.
        ask(&mut asking, 5, true);
        assert_eq!(asking.closed(5, false), Closed::NoOutput);
        // A refusal on the next output is still told, after two closes of its own.
        ask(&mut asking, 6, true);
        assert_eq!(asking.closed(6, true), Closed::Again);
        ask(&mut asking, 7, true);
        assert_eq!(asking.closed(7, true), Closed::Refused);
    }

    #[test]
    fn the_surface_takes_neither_the_keyboard_nor_the_pointer_nor_room() {
        let options = options(Layer::Top, "a-probe");
        assert_eq!(options.layer, Layer::Top);
        assert_eq!(options.namespace, "a-probe");
        assert_eq!(options.exclusive_zone, 0);
        assert_eq!(options.keyboard, KeyboardInteractivity::None);
        assert_eq!(options.input_region, Some(Vec::new()));
    }

    #[test]
    fn the_surface_draws_no_pixel() -> Result<(), crate::Error> {
        let frame = crate::render(&mut surface(), 1.0)?;
        assert!(frame.data_as_u8_slice().iter().all(|byte| *byte == 0));
        Ok(())
    }
}
