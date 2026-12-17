//! Monitor identification (doc_osd.md OD19): which number each output shows, when the numbers
//! come and go, and what is announced; and the display mode the same outputs make (OD14,
//! F-osd-07). No Sal or Wayland type: the outputs come in by name, and with their position.

use std::time::{Duration, Instant};

use crate::i18n::tr_with;

/// How long the set of outputs must stay the same before its numbers show.
pub const SETTLE: Duration = Duration::from_millis(300);
/// How long the numbers stay after the last call or change, where cosmic-osd keeps 1 s.
pub const SHOWN_FOR: Duration = Duration::from_secs(3);

/// What the surfaces are asked to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Show each output's number, and announce the text from the active output's surface.
    Show(Vec<(String, u32)>, String),
    Hide,
}

/// cosmic-osd's numbering: the enabled outputs in connector-name order, from 1; nothing below
/// two outputs.
pub fn numbers(outputs: &[String]) -> Vec<(String, u32)> {
    let mut names: Vec<&String> = outputs.iter().collect();
    names.sort();
    names.dedup();
    if names.len() < 2 {
        return Vec::new();
    }
    names.into_iter().cloned().zip(1u32..).collect()
}

/// One announcement for all of them: "Displays: 1 eDP-1, 2 HDMI-A-1" (OD19).
pub fn announcement(numbers: &[(String, u32)]) -> String {
    let list = numbers
        .iter()
        .map(|(name, number)| format!("{number} {name}"))
        .collect::<Vec<_>>()
        .join(", ");
    tr_with("Displays: {list}", "list", &list)
}

/// The identification's state.
#[derive(Debug, Default)]
pub struct Identify {
    /// The enabled outputs, as last reported.
    outputs: Vec<String>,
    /// The end of the session's start: outputs announced before it are no change.
    started: Option<Instant>,
    showing: bool,
    /// When a changed set of outputs has settled.
    settle_at: Option<Instant>,
    hide_at: Option<Instant>,
}

impl Identify {
    /// The enabled outputs now. Those announced within [`SETTLE`] of the first are the
    /// session's start, not a change, since a compositor announces its outputs one by one; a
    /// later change shows the numbers once the set has stayed the same for [`SETTLE`].
    pub fn outputs(&mut self, mut names: Vec<String>, now: Instant) {
        names.sort();
        names.dedup();
        if self.outputs == names {
            return;
        }
        self.outputs = names;
        match self.started {
            None => self.started = Some(now.checked_add(SETTLE).unwrap_or(now)),
            Some(end) if now < end => {}
            Some(_) => self.settle_at = now.checked_add(SETTLE),
        }
    }

    /// `IdentifyOutputs`: the numbers now, for [`SHOWN_FOR`]; nothing below two outputs.
    pub fn call(&mut self, now: Instant) -> Option<Change> {
        self.settle_at = None;
        self.show(now)
    }

    /// `DismissOutputIdentifiers`: the numbers go at once.
    pub fn dismiss(&mut self) -> Option<Change> {
        self.settle_at = None;
        self.hide_at = None;
        std::mem::replace(&mut self.showing, false).then_some(Change::Hide)
    }

    pub fn deadline(&self) -> Option<Instant> {
        match (self.settle_at, self.hide_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// The clock: a settled change shows the numbers, the end of [`SHOWN_FOR`] hides them.
    pub fn tick(&mut self, now: Instant) -> Option<Change> {
        if self.settle_at.is_some_and(|at| at <= now) {
            self.settle_at = None;
            return self.show(now);
        }
        if self.hide_at.is_some_and(|at| at <= now) {
            // A change still settling shows the numbers again when it settles.
            self.hide_at = None;
            return std::mem::replace(&mut self.showing, false).then_some(Change::Hide);
        }
        None
    }

    fn show(&mut self, now: Instant) -> Option<Change> {
        let numbers = numbers(&self.outputs);
        if numbers.is_empty() {
            return self.dismiss();
        }
        self.showing = true;
        self.hide_at = now.checked_add(SHOWN_FOR);
        let text = announcement(&numbers);
        Some(Change::Show(numbers, text))
    }
}

/// The names DRM gives the connectors of a built-in panel, as athanor-sulphur's `touch.rs` and
/// cosmic-comp take them.
const BUILT_IN: [&str; 3] = ["eDP-", "LVDS-", "DSI-"];

/// The display mode the enabled outputs make (OD14, F-osd-07).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// One output, a built-in panel.
    Internal,
    /// One output, not a built-in panel.
    External,
    /// Two or more outputs, all at one position.
    Mirror,
    /// Two or more outputs, not all at one position.
    Extend,
}

/// The mode of the enabled outputs, each by name and logical position; none without an output.
pub fn mode(outputs: &[(String, (i32, i32))]) -> Option<Mode> {
    match outputs {
        [] => None,
        [(name, _)] if BUILT_IN.iter().any(|prefix| name.starts_with(prefix)) => {
            Some(Mode::Internal)
        }
        [_] => Some(Mode::External),
        [(_, first), rest @ ..] if rest.iter().all(|(_, at)| at == first) => Some(Mode::Mirror),
        _ => Some(Mode::Extend),
    }
}

/// The display mode's state: a change of the mode, once the outputs have settled, shows it.
#[derive(Debug, Default)]
pub struct Modes {
    /// The enabled outputs, by name and position, as last reported.
    outputs: Vec<(String, (i32, i32))>,
    /// The end of the session's start, as for [`Identify`].
    started: Option<Instant>,
    /// The mode last settled; the outputs as the start left them set the first, which shows
    /// nothing.
    mode: Option<Mode>,
    /// When a changed set of outputs has settled.
    settle_at: Option<Instant>,
}

impl Modes {
    /// The enabled outputs now, by name and logical position. Those reported within [`SETTLE`]
    /// of the first are the session's start, whose mode shows nothing; a later change is read
    /// once the outputs have stayed the same for [`SETTLE`].
    pub fn outputs(&mut self, mut outputs: Vec<(String, (i32, i32))>, now: Instant) {
        outputs.sort();
        outputs.dedup();
        if self.outputs == outputs {
            return;
        }
        match self.started {
            None => self.started = Some(now.checked_add(SETTLE).unwrap_or(now)),
            Some(end) if now < end => {}
            Some(_) => {
                if self.mode.is_none() {
                    self.mode = mode(&self.outputs);
                }
                self.settle_at = now.checked_add(SETTLE);
            }
        }
        self.outputs = outputs;
    }

    /// When [`Modes::tick`] has a change to read.
    pub fn deadline(&self) -> Option<Instant> {
        self.settle_at
    }

    /// The clock: a settled change into another mode is the mode to show. No output is no
    /// mode: the last one stays.
    pub fn tick(&mut self, now: Instant) -> Option<Mode> {
        if !self.settle_at.is_some_and(|at| at <= now) {
            return None;
        }
        self.settle_at = None;
        let next = mode(&self.outputs)?;
        (self.mode.replace(next) != Some(next)).then_some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn outputs_are_numbered_by_connector_name_and_none_below_two() {
        assert_eq!(
            numbers(&names(&["HDMI-A-1", "eDP-1", "DP-2"])),
            [
                ("DP-2".to_owned(), 1),
                ("HDMI-A-1".to_owned(), 2),
                ("eDP-1".to_owned(), 3)
            ]
        );
        assert!(numbers(&names(&["eDP-1"])).is_empty());
        assert_eq!(
            announcement(&numbers(&names(&["eDP-1", "HDMI-A-1"]))),
            "Displays: 1 HDMI-A-1, 2 eDP-1"
        );
    }

    #[test]
    fn a_call_shows_for_three_seconds_and_a_dismissal_hides_at_once() {
        let now = Instant::now();
        let mut identify = Identify::default();
        assert_eq!(identify.call(now), None, "no outputs known");
        identify.outputs(names(&["eDP-1", "HDMI-A-1"]), now);
        assert!(matches!(identify.call(now), Some(Change::Show(..))));
        assert_eq!(identify.deadline(), Some(now + SHOWN_FOR));
        assert_eq!(identify.tick(now + SHOWN_FOR), Some(Change::Hide));
        assert_eq!(identify.deadline(), None);
        assert!(identify.call(now).is_some());
        assert_eq!(identify.dismiss(), Some(Change::Hide));
        assert_eq!(identify.dismiss(), None, "nothing to hide");
    }

    #[test]
    fn a_changed_set_shows_once_it_settles_and_the_first_report_does_not() {
        let now = Instant::now();
        let mut identify = Identify::default();
        identify.outputs(Vec::new(), now);
        identify.outputs(names(&["eDP-1"]), now);
        identify.outputs(names(&["eDP-1", "HDMI-A-1"]), now + SETTLE / 2);
        assert_eq!(identify.deadline(), None, "the session's start");
        let now = now + SETTLE;
        identify.outputs(names(&["HDMI-A-1", "eDP-1"]), now);
        assert_eq!(identify.deadline(), None, "the same set");
        identify.outputs(names(&["eDP-1", "HDMI-A-1", "DP-1"]), now);
        let later = now + Duration::from_millis(100);
        identify.outputs(names(&["eDP-1", "HDMI-A-1", "DP-2"]), later);
        assert_eq!(identify.tick(now + SETTLE), None, "debounced");
        assert!(matches!(
            identify.tick(later + SETTLE),
            Some(Change::Show(numbers, _)) if numbers.len() == 3
        ));
        // A change in the last moments of a showing shows once it settles.
        let shown = later + SETTLE;
        identify.outputs(
            names(&["eDP-1", "HDMI-A-1"]),
            shown + SHOWN_FOR - SETTLE / 2,
        );
        assert_eq!(identify.tick(shown + SHOWN_FOR), Some(Change::Hide));
        assert!(matches!(
            identify.tick(shown + SHOWN_FOR + SETTLE / 2),
            Some(Change::Show(numbers, _)) if numbers.len() == 2
        ));
        // Down to one output: the numbers go.
        let now = shown + SHOWN_FOR + SETTLE;
        identify.outputs(names(&["eDP-1"]), now);
        assert_eq!(identify.tick(now + SETTLE), Some(Change::Hide));
    }

    fn at(list: &[(&str, (i32, i32))]) -> Vec<(String, (i32, i32))> {
        list.iter()
            .map(|(name, position)| ((*name).to_owned(), *position))
            .collect()
    }

    #[test]
    fn the_mode_is_read_from_the_names_and_the_positions() {
        assert_eq!(mode(&[]), None);
        for panel in ["eDP-1", "LVDS-1", "DSI-1"] {
            assert_eq!(
                mode(&at(&[(panel, (0, 0))])),
                Some(Mode::Internal),
                "{panel}"
            );
        }
        assert_eq!(mode(&at(&[("HDMI-A-1", (0, 0))])), Some(Mode::External));
        assert_eq!(
            mode(&at(&[("eDP-1", (0, 0)), ("HDMI-A-1", (0, 0))])),
            Some(Mode::Mirror)
        );
        assert_eq!(
            mode(&at(&[("eDP-1", (0, 0)), ("HDMI-A-1", (1920, 0))])),
            Some(Mode::Extend)
        );
        // Without a built-in panel, as on a desktop, the same rules.
        assert_eq!(
            mode(&at(&[
                ("DP-1", (0, 0)),
                ("DP-2", (0, 0)),
                ("DP-3", (2560, 0))
            ])),
            Some(Mode::Extend)
        );
    }

    #[test]
    fn the_start_shows_no_mode_and_a_settled_change_into_another_shows_it() {
        let now = Instant::now();
        let mut modes = Modes::default();
        modes.outputs(Vec::new(), now);
        modes.outputs(at(&[("eDP-1", (0, 0))]), now);
        modes.outputs(
            at(&[("eDP-1", (0, 0)), ("HDMI-A-1", (1920, 0))]),
            now + SETTLE / 2,
        );
        assert_eq!(modes.deadline(), None, "the session's start");
        assert_eq!(modes.tick(now + SETTLE * 4), None);
        // A mode set on the same outputs, or the outputs moved apart, is no change of mode.
        let now = now + SETTLE;
        modes.outputs(at(&[("HDMI-A-1", (1920, 0)), ("eDP-1", (0, 0))]), now);
        assert_eq!(modes.deadline(), None, "the same outputs");
        modes.outputs(at(&[("eDP-1", (0, 0)), ("HDMI-A-1", (0, 1080))]), now);
        assert_eq!(modes.tick(now + SETTLE), None, "still extended");
        // Mirrored: debounced while the outputs keep changing.
        let now = now + SETTLE;
        modes.outputs(at(&[("eDP-1", (0, 0)), ("HDMI-A-1", (0, 0))]), now);
        let later = now + SETTLE / 2;
        modes.outputs(
            at(&[("eDP-1", (0, 0)), ("HDMI-A-1", (0, 0)), ("DP-1", (0, 0))]),
            later,
        );
        assert_eq!(modes.tick(now + SETTLE), None, "debounced");
        assert_eq!(modes.deadline(), Some(later + SETTLE));
        assert_eq!(modes.tick(later + SETTLE), Some(Mode::Mirror));
        assert_eq!(modes.deadline(), None);
        // No output is no mode, and coming back to the same mode shows nothing.
        let now = later + SETTLE;
        modes.outputs(Vec::new(), now);
        assert_eq!(modes.tick(now + SETTLE), None, "no output");
        let now = now + SETTLE;
        modes.outputs(
            at(&[("eDP-1", (0, 0)), ("HDMI-A-1", (0, 0)), ("DP-1", (0, 0))]),
            now,
        );
        assert_eq!(modes.tick(now + SETTLE), None, "the mode it left");
        let now = now + SETTLE;
        modes.outputs(at(&[("eDP-1", (0, 0))]), now);
        assert_eq!(modes.tick(now + SETTLE), Some(Mode::Internal));
    }

    #[test]
    fn the_first_change_after_the_start_is_read_against_the_outputs_the_start_left() {
        let now = Instant::now();
        let mut modes = Modes::default();
        modes.outputs(at(&[("eDP-1", (0, 0)), ("HDMI-A-1", (1920, 0))]), now);
        let now = now + SETTLE * 10;
        modes.outputs(at(&[("eDP-1", (0, 0))]), now);
        assert_eq!(modes.tick(now + SETTLE), Some(Mode::Internal), "unplugged");
    }
}
