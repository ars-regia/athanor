//! The compositor's default key bindings (doc_own_stack.md OS13): one compiled-in table, the
//! rule that matches a key against it, as cosmic-comp matches, and the rule of what acts while
//! the session is locked (doc_lock_and_prompts.md section 1, L14). A bound key that acts is kept
//! from every client, the input method's grab included, press and release (`State::kept_keys`);
//! every other key is forwarded. The three-finger swipe is bound here too (`swipe`,
//! doc_overview.md OV33). The compositor reads no configuration for its defaults: a user's own
//! bindings are a later change (OS13).
//!
//! That change is `user_bindings.rs` (decision 38): the user's bindings come before these
//! while the session is unlocked, and only these act while it is locked.

use crate::session_calls::{
    Call, Command, Job, Request, AIRPLANE, BRIGHTNESS_DOWN, BRIGHTNESS_UP, CONTROL_CENTER,
    CYCLE_KEYBOARD_BRIGHTNESS, KEYBOARD_BRIGHTNESS_DOWN, KEYBOARD_BRIGHTNESS_UP, LIBRARY, LOG_OUT,
    MIC_MUTE, MUTE, NEXT, OVERVIEW, OVERVIEW_HIDE, OVERVIEW_SHOW, PLAY_PAUSE, POWER_OFF, PREVIOUS,
    SCREEN_READER, SWITCHER_NEXT, SWITCHER_PREVIOUS, VOLUME_DOWN, VOLUME_UP,
};
use crate::state::State;
use crate::tiling::Direction;
use crate::workspace::Step;
use smithay::desktop::Window;
use smithay::input::keyboard::{Keysym, KeysymHandle, ModifiersState};
use smithay::utils::{Logical, Point};
use std::sync::atomic::Ordering;

/// The modifiers of a trigger, as a mask of these bits; Caps Lock and Num Lock are not read.
pub(crate) const SUPER: u8 = 1;
pub(crate) const CTRL: u8 = 2;
pub(crate) const ALT: u8 = 4;
pub(crate) const SHIFT: u8 = 8;

/// A key with the exact set of Super, Ctrl, Alt and Shift held.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Trigger {
    mods: u8,
    /// The key's sym at its first shift level, or its Latin sym under a non-Latin layout.
    sym: Keysym,
}

/// What a bound key does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Action {
    /// Super+Escape: the keyboard leaves an exclusive surface and the session is locked.
    Lock,
    /// Ctrl+Alt+F1 to F12: to that virtual terminal.
    Vt(i32),
    /// Super+Alt+Escape: the compositor ends, and the session with it (LP10).
    Terminate,
    /// Super+Alt+T, the reveal key of OS4: kept from every client, locked or not; while it is
    /// held every window shows the name its security context gives (`reveal.rs`, SN16 gap 2);
    /// while locked it acts on nothing.
    Reveal,
    /// Super+Q and Alt+F4: the window with the keyboard focus is sent `close` (D15).
    CloseFocused,
    /// Super+Space: the seat's next layout group, the compositor's own (D14).
    NextGroup,
    /// A method of the session bus, which the session-bus worker calls (D5, D7).
    Call(&'static Call),
    /// A command, which the user manager runs as a transient unit at the worker's request (D6).
    Run(&'static Command),
    /// Ctrl+Alt+Tab: the keyboard goes to the next surface of the shell that takes it on demand,
    /// those anchored to the top first, then the others, then back to the window (AX7, gap 8
    /// of SN16).
    FocusCycle,
    /// The touchpad key: the touchpads stop or start sending events, for the session (D16).
    TouchpadToggle,
    /// Super+1 to Super+9: the n-th workspace of the output the keys act on, its last when n is
    /// past it (OV13).
    Workspace(u8),
    /// Super+0: the last workspace of the output the keys act on.
    LastWorkspace,
    /// Super+Shift+1 to Super+Shift+9: the focused window moves to the n-th workspace, and the
    /// workspace follows.
    MoveTo(u8),
    /// Super+Shift+0: the focused window moves to the last workspace, and the workspace follows.
    MoveToLast,
    /// Super+Ctrl with Left, Up, h, k or Right, Down, j, l: one workspace back or on, no wrap.
    Step(Step),
    /// Super+Shift+Ctrl with the same keys: the focused window is carried one workspace.
    Carry(Step),
    /// Super with Left, Right, Up, Down or h, l, k, j: the focus goes to the neighbouring tile
    /// that way, and stays at an edge (issue #1419).
    FocusToward(Direction),
    /// Super+Shift with the same keys: the focused window and that neighbour trade tiles.
    SwapToward(Direction),
    /// Super+O: the split of the focused tile turns to divide the other side.
    TurnSplit,
    /// Super+R: the focused tile, or the focused window that floats, one step larger.
    GrowTile,
    /// Super+Shift+R: the same one step smaller.
    ShrinkTile,
    /// Super+G: the focused window leaves the tree and floats, or a floating one takes a tile.
    ToggleFloating,
    /// Super+=: the magnifier one zoom step in, on at one step when off (doc_accessibility.md
    /// AX10).
    ZoomIn,
    /// Super+-: the magnifier one zoom step out, off at level 1.
    ZoomOut,
    /// A command line of the user's, the n-th of `UserBindings`, which the user manager runs
    /// as `/bin/sh -c <line>` at the worker's request (decision 38).
    Spawn(usize),
}

impl Action {
    /// Whether the action is taken while the session is locked: doc_lock_and_prompts.md
    /// section 1's list.
    pub(crate) fn while_locked(&self) -> bool {
        match self {
            Self::Vt(_) | Self::Terminate | Self::NextGroup => true,
            Self::Call(call) => call.while_locked,
            Self::Run(command) => command.while_locked,
            Self::Lock
            | Self::Reveal
            | Self::CloseFocused
            | Self::FocusCycle
            | Self::TouchpadToggle => false,
            Self::Workspace(_) | Self::LastWorkspace | Self::MoveTo(_) | Self::MoveToLast => false,
            Self::Step(_) | Self::Carry(_) => false,
            Self::FocusToward(_) | Self::SwapToward(_) => false,
            Self::TurnSplit | Self::GrowTile | Self::ShrinkTile | Self::ToggleFloating => false,
            // Not in section 1's list: the lock surface gets the keys.
            Self::ZoomIn | Self::ZoomOut => false,
            Self::Spawn(_) => false,
        }
    }

    /// Whether the key is kept from the lock surface while the session is locked: the actions
    /// taken then, and the reveal key, which no client is ever sent (D11). Any other bound key
    /// goes to the lock surface as any key does.
    fn kept_while_locked(&self) -> bool {
        self.while_locked() || *self == Self::Reveal
    }

    /// Whether the action stays the compositor's under a client's keyboard-shortcuts inhibitor:
    /// the user's way out and the trusted path (OS4, decision 30): the lock, the terminal
    /// switch, Super+Alt+Escape, the reveal key, Ctrl+Alt+Tab, the screen reader's key and the
    /// magnifier's keys.
    pub(crate) fn never_inhibited(&self) -> bool {
        match self {
            Self::Lock | Self::Vt(_) | Self::Terminate | Self::Reveal | Self::FocusCycle => true,
            Self::ZoomIn | Self::ZoomOut => true,
            Self::Run(command) => **command == SCREEN_READER,
            Self::CloseFocused | Self::NextGroup | Self::Call(_) | Self::TouchpadToggle => false,
            Self::Workspace(_) | Self::LastWorkspace | Self::MoveTo(_) | Self::MoveToLast => false,
            Self::Step(_) | Self::Carry(_) => false,
            Self::FocusToward(_) | Self::SwapToward(_) => false,
            Self::TurnSplit | Self::GrowTile | Self::ShrinkTile | Self::ToggleFloating => false,
            Self::Spawn(_) => false,
        }
    }
}

/// The default bindings. The terminal switches are not rows: they are read from the keymap's
/// modified sym (`terminal_switch`).
pub(crate) const DEFAULTS: &[(Trigger, Action)] = &[
    (on(SUPER, Keysym::Escape), Action::Lock),
    (on(SUPER | ALT, Keysym::Escape), Action::Terminate),
    (on(SUPER | ALT, Keysym::t), Action::Reveal),
    (on(SUPER, Keysym::q), Action::CloseFocused),
    (on(ALT, Keysym::F4), Action::CloseFocused),
    (on(SUPER, Keysym::space), Action::NextGroup),
    (on(CTRL | ALT, Keysym::Tab), Action::FocusCycle),
    (on(ALT, Keysym::Tab), Action::Call(&SWITCHER_NEXT)),
    (
        on(ALT | SHIFT, Keysym::Tab),
        Action::Call(&SWITCHER_PREVIOUS),
    ),
    (on(SUPER, Keysym::c), Action::Call(&CONTROL_CENTER)),
    (on(SUPER, Keysym::a), Action::Call(&LIBRARY)),
    (on(SUPER, Keysym::w), Action::Call(&OVERVIEW)),
    (on(0, Keysym::XF86_LaunchA), Action::Call(&OVERVIEW)),
    (on(0, Keysym::XF86_AudioMute), Action::Call(&MUTE)),
    (on(0, Keysym::XF86_AudioMicMute), Action::Call(&MIC_MUTE)),
    (on(0, Keysym::XF86_AudioPlay), Action::Call(&PLAY_PAUSE)),
    (on(0, Keysym::XF86_AudioNext), Action::Call(&NEXT)),
    (on(0, Keysym::XF86_AudioPrev), Action::Call(&PREVIOUS)),
    (on(SUPER | SHIFT, Keysym::Escape), Action::Call(&LOG_OUT)),
    (on(0, Keysym::XF86_PowerOff), Action::Call(&POWER_OFF)),
    (on(0, Keysym::XF86_TouchpadToggle), Action::TouchpadToggle),
    (
        on(SUPER | CTRL, Keysym::XF86_TouchpadToggle),
        Action::TouchpadToggle,
    ),
    (
        on(0, Keysym::XF86_AudioRaiseVolume),
        Action::Call(&VOLUME_UP),
    ),
    (
        on(0, Keysym::XF86_AudioLowerVolume),
        Action::Call(&VOLUME_DOWN),
    ),
    (
        on(0, Keysym::XF86_MonBrightnessUp),
        Action::Call(&BRIGHTNESS_UP),
    ),
    (
        on(0, Keysym::XF86_MonBrightnessDown),
        Action::Call(&BRIGHTNESS_DOWN),
    ),
    // The new rows of doc_osd.md OD3: none acts while locked.
    (
        on(0, Keysym::XF86_KbdBrightnessUp),
        Action::Call(&KEYBOARD_BRIGHTNESS_UP),
    ),
    (
        on(0, Keysym::XF86_KbdBrightnessDown),
        Action::Call(&KEYBOARD_BRIGHTNESS_DOWN),
    ),
    (
        on(0, Keysym::XF86_KbdLightOnOff),
        Action::Call(&CYCLE_KEYBOARD_BRIGHTNESS),
    ),
    (on(0, Keysym::XF86_WLAN), Action::Call(&AIRPLANE)),
    (on(0, Keysym::XF86_RFKill), Action::Call(&AIRPLANE)),
    (on(SUPER | ALT, Keysym::s), Action::Run(&SCREEN_READER)),
    (on(SUPER, Keysym::_1), Action::Workspace(1)),
    (on(SUPER, Keysym::_2), Action::Workspace(2)),
    (on(SUPER, Keysym::_3), Action::Workspace(3)),
    (on(SUPER, Keysym::_4), Action::Workspace(4)),
    (on(SUPER, Keysym::_5), Action::Workspace(5)),
    (on(SUPER, Keysym::_6), Action::Workspace(6)),
    (on(SUPER, Keysym::_7), Action::Workspace(7)),
    (on(SUPER, Keysym::_8), Action::Workspace(8)),
    (on(SUPER, Keysym::_9), Action::Workspace(9)),
    (on(SUPER, Keysym::_0), Action::LastWorkspace),
    (on(SUPER | SHIFT, Keysym::_1), Action::MoveTo(1)),
    (on(SUPER | SHIFT, Keysym::_2), Action::MoveTo(2)),
    (on(SUPER | SHIFT, Keysym::_3), Action::MoveTo(3)),
    (on(SUPER | SHIFT, Keysym::_4), Action::MoveTo(4)),
    (on(SUPER | SHIFT, Keysym::_5), Action::MoveTo(5)),
    (on(SUPER | SHIFT, Keysym::_6), Action::MoveTo(6)),
    (on(SUPER | SHIFT, Keysym::_7), Action::MoveTo(7)),
    (on(SUPER | SHIFT, Keysym::_8), Action::MoveTo(8)),
    (on(SUPER | SHIFT, Keysym::_9), Action::MoveTo(9)),
    (on(SUPER | SHIFT, Keysym::_0), Action::MoveToLast),
    (on(SUPER | CTRL, Keysym::Left), Action::Step(Step::Previous)),
    (on(SUPER | CTRL, Keysym::Up), Action::Step(Step::Previous)),
    (on(SUPER | CTRL, Keysym::h), Action::Step(Step::Previous)),
    (on(SUPER | CTRL, Keysym::k), Action::Step(Step::Previous)),
    (on(SUPER | CTRL, Keysym::Right), Action::Step(Step::Next)),
    (on(SUPER | CTRL, Keysym::Down), Action::Step(Step::Next)),
    (on(SUPER | CTRL, Keysym::j), Action::Step(Step::Next)),
    (on(SUPER | CTRL, Keysym::l), Action::Step(Step::Next)),
    (
        on(SUPER | SHIFT | CTRL, Keysym::Left),
        Action::Carry(Step::Previous),
    ),
    (
        on(SUPER | SHIFT | CTRL, Keysym::Up),
        Action::Carry(Step::Previous),
    ),
    (
        on(SUPER | SHIFT | CTRL, Keysym::h),
        Action::Carry(Step::Previous),
    ),
    (
        on(SUPER | SHIFT | CTRL, Keysym::k),
        Action::Carry(Step::Previous),
    ),
    (
        on(SUPER | SHIFT | CTRL, Keysym::Right),
        Action::Carry(Step::Next),
    ),
    (
        on(SUPER | SHIFT | CTRL, Keysym::Down),
        Action::Carry(Step::Next),
    ),
    (
        on(SUPER | SHIFT | CTRL, Keysym::j),
        Action::Carry(Step::Next),
    ),
    (
        on(SUPER | SHIFT | CTRL, Keysym::l),
        Action::Carry(Step::Next),
    ),
    (
        on(SUPER, Keysym::Left),
        Action::FocusToward(Direction::Left),
    ),
    (on(SUPER, Keysym::h), Action::FocusToward(Direction::Left)),
    (
        on(SUPER, Keysym::Right),
        Action::FocusToward(Direction::Right),
    ),
    (on(SUPER, Keysym::l), Action::FocusToward(Direction::Right)),
    (on(SUPER, Keysym::Up), Action::FocusToward(Direction::Up)),
    (on(SUPER, Keysym::k), Action::FocusToward(Direction::Up)),
    (
        on(SUPER, Keysym::Down),
        Action::FocusToward(Direction::Down),
    ),
    (on(SUPER, Keysym::j), Action::FocusToward(Direction::Down)),
    (
        on(SUPER | SHIFT, Keysym::Left),
        Action::SwapToward(Direction::Left),
    ),
    (
        on(SUPER | SHIFT, Keysym::h),
        Action::SwapToward(Direction::Left),
    ),
    (
        on(SUPER | SHIFT, Keysym::Right),
        Action::SwapToward(Direction::Right),
    ),
    (
        on(SUPER | SHIFT, Keysym::l),
        Action::SwapToward(Direction::Right),
    ),
    (
        on(SUPER | SHIFT, Keysym::Up),
        Action::SwapToward(Direction::Up),
    ),
    (
        on(SUPER | SHIFT, Keysym::k),
        Action::SwapToward(Direction::Up),
    ),
    (
        on(SUPER | SHIFT, Keysym::Down),
        Action::SwapToward(Direction::Down),
    ),
    (
        on(SUPER | SHIFT, Keysym::j),
        Action::SwapToward(Direction::Down),
    ),
    (on(SUPER, Keysym::o), Action::TurnSplit),
    (on(SUPER, Keysym::r), Action::GrowTile),
    (on(SUPER | SHIFT, Keysym::r), Action::ShrinkTile),
    (on(SUPER, Keysym::g), Action::ToggleFloating),
    (on(SUPER, Keysym::equal), Action::ZoomIn),
    (on(SUPER, Keysym::minus), Action::ZoomOut),
];

/// The fingers of the swipe the compositor takes from every client (doc_overview.md OV33).
pub(crate) const SWIPE_FINGERS: u32 = 3;

/// How far a three-finger swipe travels up or down, in libinput's logical units, before it
/// acts at its end. shortcut: chosen, not measured; calibrate on the reference laptop (#2095).
const SWIPE_TRAVEL: f64 = 60.0;

/// The action of a three-finger swipe that ended, not cancelled, after travelling `travel`
/// (OV33): mostly up and far enough shows the overview, mostly down hides it; a short or a
/// mostly sideways swipe does nothing.
pub(crate) fn swipe(travel: Point<f64, Logical>) -> Option<Action> {
    if travel.y.abs() < SWIPE_TRAVEL || travel.y.abs() <= travel.x.abs() {
        return None;
    }
    let call = if travel.y < 0.0 {
        &OVERVIEW_SHOW
    } else {
        &OVERVIEW_HIDE
    };
    Some(Action::Call(call))
}

pub(crate) const fn on(mods: u8, sym: Keysym) -> Trigger {
    Trigger { mods, sym }
}

/// The modifiers of `modifiers` a trigger names.
pub(crate) fn mask(modifiers: &ModifiersState) -> u8 {
    [
        (modifiers.logo, SUPER),
        (modifiers.ctrl, CTRL),
        (modifiers.alt, ALT),
        (modifiers.shift, SHIFT),
    ]
    .into_iter()
    .filter(|(held, _)| *held)
    .fold(0, |mask, (_, bit)| mask | bit)
}

/// Whether the press of `handle` with `modifiers` arms Super alone (D4): Super_L or Super_R,
/// with no modifier but Super held.
pub(crate) fn arms_super(modifiers: &ModifiersState, handle: &KeysymHandle<'_>) -> bool {
    mask(modifiers) & !SUPER == 0
        && handle
            .raw_syms()
            .iter()
            .any(|sym| [Keysym::Super_L, Keysym::Super_R].contains(sym))
}

/// The action of the key `handle` pressed with `modifiers` in `table`, if the compositor keeps
/// it: while `locked`, of `DEFAULTS` alone and only those `Action::kept_while_locked` names.
pub(crate) fn find(
    modifiers: &ModifiersState,
    handle: &KeysymHandle<'_>,
    locked: bool,
    table: &[(Trigger, Action)],
) -> Option<Action> {
    matching(
        mask(modifiers),
        handle.modified_sym(),
        &handle.raw_syms(),
        handle.raw_latin_sym_or_raw_current_sym(),
        locked,
        table,
    )
}

/// `find` on the key's syms: `modified` under the keymap's state, `raw` at its first shift
/// level, `latin` its Latin sym or its first raw one. A trigger matches a raw sym or the Latin
/// one with exactly its modifiers, as cosmic-comp matches, so that a shifted key is read on its
/// unshifted sym and a binding works under a Cyrillic layout.
fn matching(
    mods: u8,
    modified: Keysym,
    raw: &[Keysym],
    latin: Option<Keysym>,
    locked: bool,
    table: &[(Trigger, Action)],
) -> Option<Action> {
    // A protected key is read on every sym it matches by, so that a user's binding on the sym a
    // non-Latin layout gives it (Super+Alt+Cyrillic_ie under a Russian layout) cannot take it.
    let kept = protected(mods, raw) || latin.is_some_and(|latin| protected(mods, &[latin]));
    let table = if locked || kept { DEFAULTS } else { table };
    let action = terminal_switch(mods, modified).or_else(|| {
        table
            .iter()
            .find(|(trigger, _)| {
                trigger.mods == mods && (raw.contains(&trigger.sym) || latin == Some(trigger.sym))
            })
            .map(|(_, action)| *action)
    })?;
    (!locked || action.kept_while_locked()).then_some(action)
}

/// Whether a key whose first-level syms are `syms`, pressed with the modifiers `mods`, is
/// protected (decision 30): the action of a binding no inhibitor takes, Super+Alt+A, which AX14
/// gives the accessibility menu and no binding serves yet, or Ctrl+Alt with F1 to F12, the
/// switch to a text console. The keyboard aids never hold one back (AX11).
pub(crate) fn protected(mods: u8, syms: &[Keysym]) -> bool {
    let console = mods & (CTRL | ALT) == CTRL | ALT
        && syms
            .iter()
            .any(|sym| (Keysym::F1.raw()..=Keysym::F12.raw()).contains(&sym.raw()));
    console
        || (mods == SUPER | ALT && syms.contains(&Keysym::a))
        || DEFAULTS.iter().any(|(trigger, action)| {
            action.never_inhibited() && trigger.mods == mods && syms.contains(&trigger.sym)
        })
}

/// The action of the key `handle` pressed with `modifiers` in the greeter's mode, which binds
/// only the switches to a text console (doc_own_stack.md OS21): every other key, Super and
/// the session's keys included, reaches the greeter.
pub(crate) fn find_in_greeter(
    modifiers: &ModifiersState,
    handle: &KeysymHandle<'_>,
) -> Option<Action> {
    terminal_switch(mask(modifiers), handle.modified_sym())
}

/// Ctrl+Alt+F1 to F12, which the keymap turns into XF86Switch_VT_1 to 12; a switch the keymap
/// sends without Ctrl and Alt held switches nothing.
fn terminal_switch(mods: u8, modified: Keysym) -> Option<Action> {
    if mods & (CTRL | ALT) != CTRL | ALT {
        return None;
    }
    let vt = modified.raw().checked_sub(Keysym::XF86_Switch_VT_1.raw())?;
    (vt < 12).then(|| Action::Vt(vt as i32 + 1))
}

impl State {
    /// Takes `action`, of a bound key the compositor kept; while the session is locked, only an
    /// action `Action::while_locked` names.
    pub(crate) fn fire(&mut self, action: Action) {
        if self.lock.is_some() && !action.while_locked() {
            return;
        }
        #[cfg(test)]
        self.fired.push(action);
        match action {
            Action::Lock => self.request_lock(),
            Action::Vt(vt) => self.switch_vt(vt),
            Action::Terminate => {
                tracing::info!("Super+Alt+Escape: the compositor ends");
                self.loop_signal.stop();
            }
            // The names show from the next frame, until `State::reveal`'s key is let go.
            Action::Reveal => self.request_redraw(),
            Action::CloseFocused => self.close_focused(),
            Action::NextGroup => self.next_keyboard_group(),
            // The suspension does not wait on the cycle, which may have nowhere to go.
            Action::FocusCycle => {
                self.suspend_focused();
                self.focus_cycle();
            }
            Action::Call(call) => self.send_job(Job::Call(call)),
            Action::Run(command) => self.send_job(Job::Run(command)),
            Action::TouchpadToggle => self.toggle_touchpads(),
            Action::Workspace(n) => self.switch_to(n),
            Action::LastWorkspace => self.switch_to(0),
            Action::MoveTo(n) => self.send_focused_to(n),
            Action::MoveToLast => self.send_focused_to(0),
            Action::Step(step) => self.step(step),
            Action::Carry(step) => self.carry(step),
            Action::FocusToward(to) => self.focus_toward(to),
            Action::SwapToward(to) => self.swap_toward(to),
            Action::TurnSplit => self.turn_split(),
            Action::GrowTile => self.grow_focused(crate::tiling::STEP),
            Action::ShrinkTile => self.grow_focused(-crate::tiling::STEP),
            Action::ToggleFloating => self.toggle_floating(),
            Action::ZoomIn => self.zoom_step(true),
            Action::ZoomOut => self.zoom_step(false),
            Action::Spawn(n) => match self.user_bindings.command(n) {
                Some(line) => self.send_job(Job::Shell(line.to_owned())),
                None => tracing::warn!(n, "a user binding without its command"),
            },
        }
    }

    /// Hands `job` to the session-bus worker, stamped with the lock epoch; with no worker,
    /// headless, it is only logged.
    fn send_job(&self, job: Job) {
        let Some(calls) = &self.session_calls else {
            tracing::debug!(?job, "no session-bus worker; the key's job is not done");
            return;
        };
        calls.send(Request {
            job,
            epoch: self.lock_epoch.load(Ordering::SeqCst),
        });
    }

    /// Super+Q and Alt+F4 (D15): the window with the keyboard focus is sent `close`, as
    /// athanor_toplevel_actions_v1's close sends it; a layer surface or a popup with the focus,
    /// or no focus, closes nothing.
    fn close_focused(&mut self) {
        let focus = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        let window = focus.and_then(|surface| self.window_for(&surface));
        if let Some(toplevel) = window.as_ref().and_then(Window::toplevel) {
            toplevel.send_close();
        }
    }
}

impl Action {
    /// Whether the action is one of OS13's tiling keys, which are bound only where `State::binds`
    /// says: elsewhere the key goes to the focused client as an unbound key does. Where one is
    /// bound the client is never sent it, even when it finds nothing to do, as on a maximised
    /// window or one at its size limit.
    pub(crate) fn tiling(&self) -> bool {
        matches!(
            self,
            Self::FocusToward(_)
                | Self::SwapToward(_)
                | Self::TurnSplit
                | Self::GrowTile
                | Self::ShrinkTile
                | Self::ToggleFloating
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `matching` for a key whose raw and modified sym is `sym`, under a Latin layout.
    fn plain(mods: u8, sym: Keysym, locked: bool) -> Option<Action> {
        matching(mods, sym, &[sym], Some(sym), locked, DEFAULTS)
    }

    #[test]
    fn every_trigger_is_unique() {
        for (at, (trigger, _)) in DEFAULTS.iter().enumerate() {
            assert!(
                !DEFAULTS[..at].iter().any(|(other, _)| other == trigger),
                "{trigger:?} is bound twice"
            );
        }
    }

    #[test]
    fn the_lock_list_is_doc_lock_section_1() {
        let all = [
            Action::Lock,
            Action::Vt(1),
            Action::Terminate,
            Action::Reveal,
            Action::CloseFocused,
            Action::NextGroup,
            Action::FocusCycle,
            Action::Call(&CONTROL_CENTER),
            Action::Call(&LIBRARY),
            Action::Call(&MUTE),
            Action::Call(&LOG_OUT),
            Action::TouchpadToggle,
            Action::Call(&VOLUME_UP),
            Action::Call(&AIRPLANE),
            Action::Run(&SCREEN_READER),
            Action::ZoomIn,
            Action::ZoomOut,
            Action::FocusToward(Direction::Left),
            Action::SwapToward(Direction::Down),
            Action::TurnSplit,
            Action::GrowTile,
            Action::ShrinkTile,
            Action::ToggleFloating,
        ];
        let acting: Vec<Action> = all.into_iter().filter(Action::while_locked).collect();
        assert_eq!(
            acting,
            [
                Action::Vt(1),
                Action::Terminate,
                Action::NextGroup,
                Action::Call(&MUTE),
                Action::Call(&VOLUME_UP)
            ]
        );
        let kept: Vec<Action> = all.into_iter().filter(Action::kept_while_locked).collect();
        assert_eq!(
            kept,
            [
                Action::Vt(1),
                Action::Terminate,
                Action::Reveal,
                Action::NextGroup,
                Action::Call(&MUTE),
                Action::Call(&VOLUME_UP)
            ],
            "the reveal key is kept from the lock surface, and acts on nothing"
        );
    }

    #[test]
    fn the_never_inhibited_set() {
        for action in [
            Action::Lock,
            Action::Vt(3),
            Action::Terminate,
            Action::Reveal,
            Action::FocusCycle,
            Action::Run(&SCREEN_READER),
            Action::ZoomIn,
            Action::ZoomOut,
        ] {
            assert!(action.never_inhibited(), "{action:?}");
        }
        assert!(!Action::Call(&VOLUME_UP).never_inhibited());
        assert!(!Action::CloseFocused.never_inhibited());
        assert!(!Action::NextGroup.never_inhibited());
        assert!(!Action::Call(&CONTROL_CENTER).never_inhibited());
        assert!(!Action::Call(&LOG_OUT).never_inhibited());
        assert!(!Action::Call(&MUTE).never_inhibited());
        assert!(!Action::TouchpadToggle.never_inhibited());
        for action in [
            Action::FocusToward(Direction::Up),
            Action::SwapToward(Direction::Right),
            Action::TurnSplit,
            Action::GrowTile,
            Action::ShrinkTile,
            Action::ToggleFloating,
        ] {
            assert!(
                !action.never_inhibited(),
                "{action:?}: rebindable, not decision 30's"
            );
        }
    }

    /// Super+W and XF86LaunchA toggle the overview, coalesced, not while locked and not
    /// protected (doc_overview.md OV33).
    #[test]
    fn super_w_and_launch_a_toggle_the_overview() {
        for (mods, sym) in [(SUPER, Keysym::w), (0, Keysym::XF86_LaunchA)] {
            assert_eq!(
                plain(mods, sym, false),
                Some(Action::Call(&OVERVIEW)),
                "{sym:?}"
            );
            assert_eq!(
                plain(mods, sym, true),
                None,
                "{sym:?}: locked, the lock surface's"
            );
            assert!(!protected(mods, &[sym]), "{sym:?}: a user may rebind it");
        }
        assert_eq!(OVERVIEW.method, "Toggle");
        const { assert!(OVERVIEW.coalesce && !OVERVIEW.while_locked) };
    }

    /// A three-finger swipe mostly up shows the overview and mostly down hides it, once it has
    /// travelled far enough; a short or sideways one does nothing (OV33).
    #[test]
    fn the_three_finger_swipe_shows_and_hides_the_overview() {
        let at = |x: f64, y: f64| swipe(Point::from((x, y)));
        assert_eq!(at(0.0, -SWIPE_TRAVEL), Some(Action::Call(&OVERVIEW_SHOW)));
        assert_eq!(at(20.0, -200.0), Some(Action::Call(&OVERVIEW_SHOW)));
        assert_eq!(at(0.0, SWIPE_TRAVEL), Some(Action::Call(&OVERVIEW_HIDE)));
        assert_eq!(at(-20.0, 200.0), Some(Action::Call(&OVERVIEW_HIDE)));
        assert_eq!(at(0.0, -SWIPE_TRAVEL + 1.0), None, "too short");
        assert_eq!(at(300.0, -200.0), None, "mostly sideways");
        assert_eq!(at(-200.0, 200.0), None, "as much sideways as down");
        assert_eq!(at(0.0, 0.0), None);
        assert_eq!(
            (OVERVIEW_SHOW.method, OVERVIEW_HIDE.method),
            ("Show", "Hide")
        );
    }

    /// Super+Alt+S runs a command and stays protected (decision 30): no inhibitor, Orca grab or
    /// user binding takes it.
    #[test]
    fn super_alt_s_stays_protected() {
        assert!(protected(SUPER | ALT, &[Keysym::s]));
        assert_eq!(
            plain(SUPER | ALT, Keysym::s, false),
            Some(Action::Run(&SCREEN_READER))
        );
        assert_eq!(
            plain(SUPER | ALT, Keysym::s, true),
            None,
            "locked, the lock surface's"
        );
    }

    #[test]
    fn the_compositor_keeps_its_escape_and_the_terminal_switches() {
        assert_eq!(plain(SUPER, Keysym::Escape, false), Some(Action::Lock));
        assert_eq!(
            plain(SUPER, Keysym::Escape, true),
            None,
            "locked, it is the lock surface's"
        );
        assert_eq!(plain(0, Keysym::Escape, false), None);
        assert_eq!(
            plain(SUPER | ALT, Keysym::Escape, false),
            Some(Action::Terminate)
        );
        assert_eq!(
            plain(SUPER | ALT, Keysym::Escape, true),
            Some(Action::Terminate),
            "the only exit from a lock that cannot start (LP10)"
        );
        assert_eq!(
            plain(SUPER | SHIFT, Keysym::Escape, false),
            Some(Action::Call(&LOG_OUT))
        );
        for (mods, what) in [
            (SUPER | CTRL, "Super+Ctrl+Escape"),
            (CTRL | ALT, "Ctrl+Alt+Escape"),
        ] {
            assert_eq!(
                plain(mods, Keysym::Escape, false),
                None,
                "{what} is the client's"
            );
        }
        assert_eq!(
            plain(CTRL | ALT, Keysym::XF86_Switch_VT_1, false),
            Some(Action::Vt(1))
        );
        assert_eq!(
            plain(CTRL | ALT, Keysym::XF86_Switch_VT_12, true),
            Some(Action::Vt(12))
        );
        assert_eq!(
            plain(0, Keysym::XF86_Switch_VT_1, false),
            None,
            "a switch the keymap sends without Ctrl+Alt switches nothing"
        );
        assert_eq!(
            plain(
                CTRL | ALT,
                Keysym::from(Keysym::XF86_Switch_VT_12.raw() + 1),
                false
            ),
            None
        );
        assert_eq!(plain(CTRL | ALT, Keysym::a, false), None);
    }

    #[test]
    fn super_q_and_alt_f4_close_and_ctrl_alt_f4_switches() {
        assert_eq!(plain(SUPER, Keysym::q, false), Some(Action::CloseFocused));
        assert_eq!(plain(ALT, Keysym::F4, false), Some(Action::CloseFocused));
        assert_eq!(
            plain(ALT, Keysym::F4, true),
            None,
            "locked, the lock surface's"
        );
        assert_eq!(
            matching(
                CTRL | ALT,
                Keysym::XF86_Switch_VT_4,
                &[Keysym::F4],
                Some(Keysym::F4),
                false,
                DEFAULTS,
            ),
            Some(Action::Vt(4))
        );
    }

    #[test]
    fn keys_match_without_shift_and_on_a_latin_sym() {
        // Caps Lock on: the modified sym is T, the raw one t, and Caps Lock is not a modifier of
        // a trigger.
        let caps = ModifiersState {
            logo: true,
            alt: true,
            caps_lock: true,
            ..ModifiersState::default()
        };
        assert_eq!(mask(&caps), SUPER | ALT);
        assert_eq!(
            matching(
                SUPER | ALT,
                Keysym::T,
                &[Keysym::t],
                Some(Keysym::t),
                false,
                DEFAULTS
            ),
            Some(Action::Reveal)
        );
        // Under a Russian layout the key of T is Cyrillic_ie; its Latin sym is t.
        assert_eq!(
            matching(
                SUPER | ALT,
                Keysym::Cyrillic_ie,
                &[Keysym::Cyrillic_ie],
                Some(Keysym::t),
                false,
                DEFAULTS,
            ),
            Some(Action::Reveal)
        );
        assert_eq!(
            plain(SUPER | ALT | SHIFT, Keysym::t, false),
            None,
            "the set of modifiers is exact"
        );
        assert_eq!(plain(SUPER, Keysym::t, false), None);
    }

    /// Alt+Tab and Alt+Shift+Tab call the window switcher (doc_overview.md OV21), Shift+Tab read
    /// on Tab, its first-level sym; Ctrl+Alt+Tab stays the focus cycle. Neither acts while
    /// locked, and an inhibitor takes both.
    #[test]
    fn alt_tab_calls_the_switcher() {
        assert_eq!(
            plain(ALT, Keysym::Tab, false),
            Some(Action::Call(&SWITCHER_NEXT))
        );
        assert_eq!(
            matching(
                ALT | SHIFT,
                Keysym::ISO_Left_Tab,
                &[Keysym::Tab],
                Some(Keysym::Tab),
                false,
                DEFAULTS
            ),
            Some(Action::Call(&SWITCHER_PREVIOUS))
        );
        assert_eq!(
            plain(CTRL | ALT, Keysym::Tab, false),
            Some(Action::FocusCycle)
        );
        assert_eq!(
            plain(SUPER, Keysym::Tab, false),
            None,
            "Super+Tab is not bound"
        );
        for call in [&SWITCHER_NEXT, &SWITCHER_PREVIOUS] {
            assert!(!call.coalesce, "every press arrives");
            assert!(!Action::Call(call).while_locked());
            assert!(!Action::Call(call).never_inhibited());
        }
        assert_eq!(
            plain(ALT, Keysym::Tab, true),
            None,
            "locked, the lock surface's"
        );
        assert!(
            !protected(ALT, &[Keysym::Tab]),
            "a user's binding may take it"
        );
    }

    /// A user's binding on the sym a Russian layout gives a protected key does not take it:
    /// Super+Alt+T reveals, and Super+Alt+A, which no default serves, does nothing.
    #[test]
    fn a_user_binding_takes_no_protected_key_by_another_layouts_sym() {
        let user = [
            (on(SUPER | ALT, Keysym::Cyrillic_ie), Action::Spawn(0)),
            (on(SUPER | ALT, Keysym::Cyrillic_ef), Action::Spawn(1)),
            (on(SUPER, Keysym::Cyrillic_ie), Action::Spawn(2)),
        ];
        let russian = |mods, sym, latin| matching(mods, sym, &[sym], Some(latin), false, &user);
        assert_eq!(
            russian(SUPER | ALT, Keysym::Cyrillic_ie, Keysym::t),
            Some(Action::Reveal)
        );
        assert_eq!(russian(SUPER | ALT, Keysym::Cyrillic_ef, Keysym::a), None);
        assert_eq!(
            russian(SUPER, Keysym::Cyrillic_ie, Keysym::t),
            Some(Action::Spawn(2)),
            "an unprotected key is the user's"
        );
    }
}
