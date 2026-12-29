//! How long an activation token holds (`State::keep_tokens_of`): until the user turns to another
//! client than the one that made it, by a press delivered there or by moving the focus. A focus
//! that moves on its own takes nothing.

use super::touch::down;
use super::*;
use smithay::backend::input::TabletToolTipState;
use smithay::input::tablet::tool::AxisFrame;

/// A client with a window that has the keyboard, and a token it made then.
fn holder(run: &mut Running) -> (Local, String) {
    let mut local = Local::connect(run, None);
    local.toplevel(run);
    let token = own_token(run, &mut local);
    assert!(granted(run, &token), "the keyboard grants");
    (local, token)
}

/// A token for the enter serial of the keyboard, which `local` has.
fn own_token(run: &mut Running, local: &mut Local) -> String {
    let keyboard = run.state.seat.get_keyboard().expect("a keyboard");
    let serial = keyboard.last_enter().expect("an enter");
    run.activation_token(local, serial.into())
}

/// The client whose surface has the keyboard.
fn keyboard_client(run: &Running) -> Option<ClientId> {
    keyboard_focus(run)
        .and_then(|surface| surface.client())
        .map(|client| client.id())
}

/// Activates the window of `local` with `token`.
fn activate(run: &mut Running, local: &mut Local, token: String) {
    let (surface, _) = local.window.clone().expect("a window");
    let activation: xdg_activation_v1::XdgActivationV1 = local.bind(1);
    activation.activate(token, &surface);
    local.roundtrip(run);
}

/// A second client's window, clear of the first's and without the keyboard: a point on it.
fn beside(run: &mut Running, first: &Local) -> (Local, Point<f64, Logical>) {
    let mut other = Local::connect(run, None);
    other.toplevel(run);
    let place = |run: &mut Running, local: &Local, at: (i32, i32)| {
        let window = window_of(run, local.id.as_ref().expect("an id"));
        run.state.space.map_element(window.clone(), at, true);
        window
    };
    place(run, &other, (700, 500));
    let window = place(run, first, (300, 200));
    run.state.focus(&window);
    (other, (720.0, 540.0).into())
}

/// A click on another window ends the token: its maker takes the keyboard back with nothing.
#[test]
fn a_click_on_another_window_ends_a_token() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    local.toplevel(&mut run);
    let (other, at) = beside(&mut run, &local);
    let token = own_token(&mut run, &mut local);
    assert!(granted(&run, &token));
    press(&mut run, at);
    release(&mut run);
    assert_eq!(keyboard_client(&run), other.id, "the click focuses");
    activate(&mut run, &mut local, token);
    assert_eq!(keyboard_client(&run), other.id, "the keyboard stays");
    run.stop();
}

/// A finger, a pen's tip and a pen's button on another window end it as a click does, and so
/// does a key typed there.
#[test]
fn every_press_in_another_client_ends_a_token() {
    let mut kept = Vec::new();
    for kind in ["finger", "tip", "barrel", "key"] {
        let mut run = Running::start(None);
        let mut local = Local::connect(&mut run, None);
        local.toplevel(&mut run);
        let (mut other, at) = beside(&mut run, &local);
        let mut tool = None;
        if matches!(kind, "tip" | "barrel") {
            run.state.pointer_to(at, InputTime::now());
            tool = Some(super::devices::pen_at(&mut run, &mut other, at).1);
        }
        let token = own_token(&mut run, &mut local);
        assert!(granted(&run, &token), "{kind}: before");
        match (kind, tool) {
            ("finger", _) => down(&mut run, 0, at),
            ("tip", Some(tool)) => {
                run.state
                    .tool_tip(&tool, TabletToolTipState::Down, InputTime::now());
            }
            ("barrel", Some(tool)) => {
                run.state
                    .tool_button(&tool, 0x14b, ButtonState::Pressed, InputTime::now());
            }
            _ => {
                let window = window_of(&run, other.id.as_ref().expect("an id"));
                run.state.focus(&window);
                assert!(granted(&run, &token), "the focus alone ends nothing");
                key(&mut run.state, KEY_Q, true);
            }
        }
        if granted(&run, &token) {
            kept.push(kind);
        }
        run.stop();
    }
    assert!(kept.is_empty(), "a token holds after a press: {kept:?}");
}

/// A key two keyboards hold goes to the focus once: its second press reaches no client, and
/// ends no token.
#[test]
fn a_press_sent_to_nobody_ends_no_token() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    local.toplevel(&mut run);
    let (mut other, _) = beside(&mut run, &local);
    let typist = VirtualKeyboard::new(&mut other, &mut run, None);
    key(&mut run.state, KEY_Q, true);
    let token = own_token(&mut run, &mut local);
    let window = window_of(&run, other.id.as_ref().expect("an id"));
    run.state.focus(&window);
    typist.key(&mut other, &mut run, KEY_Q, true);
    assert!(granted(&run, &token), "the press is sent to nobody");
    run.stop();
}

/// Another workspace ends every token; the one already shown ends none.
#[test]
fn another_workspace_ends_a_token() {
    let mut run = Running::start(None);
    let (_local, token) = holder(&mut run);
    let output = run.state.space.outputs().next().expect("an output").clone();
    let active = run.state.active_workspace(&output).expect("a workspace");
    assert!(run.state.activate_workspace(active));
    assert!(granted(&run, &token), "the same workspace");
    let last = run.state.workspaces(&output).last().copied();
    assert_ne!(last, Some(active), "an empty workspace follows");
    assert!(run.state.activate_workspace(last.expect("a workspace")));
    assert!(!granted(&run, &token), "another workspace");
    run.stop();
}

/// A window chosen in the dock, minimised or not, keeps the keyboard it is given.
#[test]
fn a_window_chosen_in_the_dock_ends_a_token() {
    for minimised in [false, true] {
        let mut run = Running::start(None);
        let mut dock = Dock::connect(&mut run);
        let mut app = Local::connect(&mut run, None);
        let chosen = app.another(&mut run, "chosen");
        let handle = dock.local.handle(&mut run, "chosen");
        if minimised {
            chosen.toplevel.set_minimized();
            app.roundtrip(&mut run);
        }
        let (mut local, token) = holder(&mut run);
        dock.actions.activate(&handle, &dock.seat);
        dock.local.roundtrip(&mut run);
        assert_eq!(keyboard_client(&run), app.id, "the dock's window");
        activate(&mut run, &mut local, token);
        assert_eq!(keyboard_client(&run), app.id, "keeps the keyboard");
        run.stop();
    }
}

/// The focus moved to the tile beside or to a layer surface, and a window minimised or restored
/// from the shell, end every token.
#[test]
fn moving_the_focus_ends_a_token() {
    use crate::tiling::Direction;
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let mut kept = Vec::new();
    for kind in ["tile", "layer", "minimised", "restored"] {
        let mut run = Running::start(None);
        let mut dock = Dock::connect(&mut run);
        let mut app = Local::connect(&mut run, None);
        let window = app.another(&mut run, "other");
        let handle = dock.local.handle(&mut run, "other");
        let _bar = top_surface(
            &mut run,
            "bar",
            Anchor::Top | Anchor::Left | Anchor::Right,
            KeyboardInteractivity::OnDemand,
        );
        if kind == "restored" {
            window.toplevel.set_minimized();
            app.roundtrip(&mut run);
        }
        let mut local = Local::connect(&mut run, None);
        local.toplevel(&mut run);
        let own = window_of(&run, local.id.as_ref().expect("an id"));
        run.state.focus(&own);
        let output = run.state.space.outputs().next().expect("an output").clone();
        if kind == "tile" {
            let active = run.state.active_workspace(&output).expect("a workspace");
            run.state.set_tiling(active, true);
        }
        let token = own_token(&mut run, &mut local);
        assert!(granted(&run, &token), "{kind}: before");
        match kind {
            "tile" => {
                for to in [Direction::Left, Direction::Right] {
                    if keyboard_client(&run) == local.id {
                        run.state.focus_toward(to);
                    }
                }
                assert_ne!(keyboard_client(&run), local.id, "the tile beside");
            }
            "layer" => {
                chord(&mut run.state, &[KEY_LEFTCTRL, KEY_LEFTALT, KEY_TAB]);
                assert_ne!(keyboard_client(&run), local.id, "the layer surface");
            }
            "minimised" => dock.actions.set_minimized(&handle),
            _ => dock.actions.unset_minimized(&handle),
        }
        dock.local.roundtrip(&mut run);
        if granted(&run, &token) {
            kept.push(kind);
        }
        run.stop();
    }
    assert!(kept.is_empty(), "a token holds after: {kept:?}");
}

/// A window minimised or restored again from the shell changes nothing, and ends no token.
#[test]
fn a_window_minimised_or_restored_again_ends_no_token() {
    for minimised in [true, false] {
        let mut run = Running::start(None);
        let mut dock = Dock::connect(&mut run);
        let mut app = Local::connect(&mut run, None);
        let window = app.another(&mut run, "other");
        let handle = dock.local.handle(&mut run, "other");
        if minimised {
            window.toplevel.set_minimized();
            app.roundtrip(&mut run);
        }
        let (_local, token) = holder(&mut run);
        if minimised {
            dock.actions.set_minimized(&handle);
        } else {
            dock.actions.unset_minimized(&handle);
        }
        dock.local.roundtrip(&mut run);
        assert!(granted(&run, &token), "minimised before: {minimised}");
        run.stop();
    }
}

/// Two programs started together from a bar each take the keyboard when they are ready: the
/// activation of the first is no press, and leaves the other's token. The client that loses the
/// keyboard to it keeps no token to take the keyboard back with.
#[test]
fn an_activation_ends_only_the_tokens_of_the_client_that_loses_the_keyboard() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    bar.bar(&mut run, 30);
    let mut local = Local::connect(&mut run, None);
    local.toplevel(&mut run);
    let serial = click_bar(&mut run, &bar);
    let first = run.activation_token(&mut bar, serial);
    let second = run.activation_token(&mut bar, serial);
    let own = own_token(&mut run, &mut local);
    let started = started_window(&mut run, Some(first));
    assert_eq!(keyboard_focus(&run), Some(started), "started");
    assert!(granted(&run, &second), "the bar's other program starts too");
    assert!(!granted(&run, &own), "the client that lost the keyboard");
    let last = started_window(&mut run, Some(second));
    assert_eq!(keyboard_focus(&run), Some(last), "the last one ready");
    run.stop();
}

/// A minimised window activated by a token takes the keyboard as it is restored: the client that
/// loses it keeps no token here either.
#[test]
fn restoring_a_window_ends_the_tokens_of_the_client_that_loses_the_keyboard() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    bar.bar(&mut run, 30);
    let mut app = Local::connect(&mut run, None);
    app.toplevel(&mut run);
    let mut local = Local::connect(&mut run, None);
    local.toplevel(&mut run);
    let window = window_of(&run, app.id.as_ref().expect("an id"));
    assert!(run.state.minimise(&window));
    let serial = click_bar(&mut run, &bar);
    let token = run.activation_token(&mut bar, serial);
    let own = own_token(&mut run, &mut local);
    activate(&mut run, &mut app, token);
    assert_eq!(keyboard_client(&run), app.id, "restored");
    assert!(!granted(&run, &own), "the client that lost the keyboard");
    run.stop();
}

/// A dialog that takes the keyboard of its parent, another client's window, as a portal's file
/// chooser does, leaves that client no token to take it back with from under the dialog.
#[test]
fn a_dialog_of_another_client_ends_the_tokens_of_its_parent() {
    let mut run = Running::start(None);
    let (mut app, token) = holder(&mut run);
    let (surface, _) = app.window.clone().expect("a window");
    let handle = app.export(&mut run, &surface);
    let mut portal = Local::connect(&mut run, None);
    let created = portal.create(&mut run);
    let _imported = portal.import_parent(&mut run, handle, &created.surface);
    portal.map(&mut run, &created);
    assert_eq!(keyboard_client(&run), portal.id, "the dialog");
    assert!(!granted(&run, &token), "the parent's client");
    activate(&mut run, &mut app, token);
    assert_eq!(keyboard_client(&run), portal.id, "the dialog keeps it");
    run.stop();
}

/// The connections of one application instance are one program: a press in one leaves the tokens
/// of the other, and an application does not keep, through a second connection, a token to take
/// the keyboard back with.
#[test]
fn the_connections_of_an_app_instance_share_their_tokens() {
    let mut run = Running::start(None);
    let (_, launcher) = fixture_window(&run);
    let sandbox = super::instance::context(launcher, Some("78560abb"));
    let mut bar = Local::connect(&mut run, None);
    bar.bar(&mut run, 30);
    let mut first = Local::connect(&mut run, Some(sandbox.clone()));
    first.toplevel(&mut run);
    let mut second = Local::connect(&mut run, Some(sandbox));
    second.toplevel(&mut run);
    let kept = own_token(&mut run, &mut second);
    let window = window_of(&run, first.id.as_ref().expect("an id"));
    run.state.focus(&window);
    key(&mut run.state, KEY_Q, true);
    key(&mut run.state, KEY_Q, false);
    assert!(granted(&run, &kept), "a key typed in the same program");
    let window = window_of(&run, second.id.as_ref().expect("an id"));
    run.state.focus(&window);
    let serial = click_bar(&mut run, &bar);
    let token = run.activation_token(&mut bar, serial);
    let kept = own_token(&mut run, &mut second);
    let passed = own_token(&mut run, &mut second);
    activate(&mut run, &mut first, passed);
    assert_eq!(keyboard_client(&run), first.id, "within the program");
    assert!(granted(&run, &kept), "the program keeps the keyboard");
    let started = started_window(&mut run, Some(token));
    assert_eq!(keyboard_focus(&run), Some(started), "the bar's program");
    assert!(!granted(&run, &kept), "the program that lost the keyboard");
    run.stop();
}

/// A window that appears under a pointer or a pen standing still is the one a press focuses and
/// is sent, though nothing has moved since.
#[test]
fn a_press_without_a_motion_ends_a_token() {
    for kind in ["button", "tip", "barrel"] {
        let mut run = Running::start(None);
        let mut local = Local::connect(&mut run, None);
        local.toplevel(&mut run);
        let (mut other, at) = beside(&mut run, &local);
        let tool = (kind != "button").then(|| super::devices::pen_at(&mut run, &mut other, at).1);
        let window = window_of(&run, other.id.as_ref().expect("an id"));
        let place = run.state.space.element_location(&window).expect("placed");
        run.state.space.unmap_elem(&window);
        run.state.pointer_to(at, InputTime::now());
        if let Some(tool) = &tool {
            run.state.tool_motion(
                "pen".into(),
                tool,
                at,
                AxisFrame::default(),
                InputTime::now(),
            );
        }
        assert!(run.state.surface_under(at).is_none(), "nothing there");
        run.state.space.map_element(window, place, false);
        let token = own_token(&mut run, &mut local);
        let now = InputTime::now();
        match &tool {
            None => run.state.button_input(BTN_LEFT, ButtonState::Pressed, now),
            Some(tool) if kind == "tip" => run.state.tool_tip(tool, TabletToolTipState::Down, now),
            Some(tool) => run
                .state
                .tool_button(tool, 0x14b, ButtonState::Pressed, now),
        }
        if kind == "button" {
            let to = run.state.grab_serials.button.clone().map(|(_, to)| to);
            assert_eq!(to, other.id, "sent there");
        }
        if kind != "barrel" {
            assert_eq!(keyboard_client(&run), other.id, "{kind}: focused");
        }
        if tool.is_some() {
            other.roundtrip(&mut run);
            let pen = &other.client.devices;
            assert_eq!(pen.tool_downs + pen.tool_buttons, 1, "{kind}: sent there");
        }
        assert!(!granted(&run, &token), "{kind}: the press");
        run.stop();
    }
}

/// A tip is counted for the program it is sent to, though the focus it gives changes what is
/// under it: a full-screen window whose modal dialog, on the other output, takes the keyboard no
/// longer stands above the panel.
#[test]
fn a_tip_down_counts_for_the_window_it_is_sent_to() {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let mut run = Running::start(None);
    let top = Anchor::Top | Anchor::Left | Anchor::Right;
    let (_panel, panel, _) =
        top_surface_on(&mut run, "panel", top, KeyboardInteractivity::None, Some(0));
    let (mut app, toplevel, window) = super::full_screen::window(&mut run);
    super::full_screen::enter(&mut run, &mut app, &toplevel, None);
    let (_created, _dialog, dialog) =
        super::parented::dialog_of(&mut run, &mut app, &toplevel, true);
    let area = |index| {
        let output = output_at(&run, index);
        run.state.space.output_geometry(&output).expect("its area")
    };
    let (first, second) = (area(0), area(1));
    let aside = second.loc + Point::from((100, 100));
    run.state.space.map_element(dialog.clone(), aside, false);
    run.state.focus(&window);
    let at = (first.loc + Point::from((first.size.w / 2, 5))).to_f64();
    let under = |run: &Running| run.state.surface_under(at).map(|(surface, _)| surface);
    assert_eq!(under(&run), Some(surface_of(&window)), "above the panel");
    let (_, tool, _) = super::devices::pen_at(&mut run, &mut app, at);
    let token = own_token(&mut run, &mut app);
    assert!(granted(&run, &token));
    run.state
        .tool_tip(&tool, TabletToolTipState::Down, InputTime::now());
    assert_eq!(
        keyboard_focus(&run),
        Some(surface_of(&dialog)),
        "the dialog"
    );
    assert_eq!(under(&run), Some(panel), "the panel is above again");
    app.roundtrip(&mut run);
    assert_eq!(app.client.devices.tool_downs, 1, "sent to the window");
    assert!(granted(&run, &token), "a press in the token's own program");
    run.stop();
}

/// Two programs a client starts itself each take the keyboard: the activation of the first is
/// that client's own, and leaves its other token.
#[test]
fn an_activation_with_a_client_s_own_token_ends_no_other_of_its_tokens() {
    let mut run = Running::start(None);
    let (mut local, first) = holder(&mut run);
    let second = own_token(&mut run, &mut local);
    let started = started_window(&mut run, Some(first));
    assert_eq!(keyboard_focus(&run), Some(started), "started");
    assert!(granted(&run, &second), "its other program starts too");
    run.stop();
}

/// A button pressed where no client is, or a second one during a move, goes to nobody and moves
/// no focus: it ends no token.
#[test]
fn a_button_sent_to_nobody_ends_no_token() {
    let mut run = Running::start(None);
    let (_local, token) = holder(&mut run);
    let empty = (f64::from(OUTPUTS[0].width) - 5.0, 5.0).into();
    assert!(run.state.surface_under(empty).is_none(), "nothing there");
    press(&mut run, empty);
    release(&mut run);
    assert!(granted(&run, &token), "the empty desktop");
    let mut local = Local::connect(&mut run, None);
    let (id, _) = super::moved(&mut run, &mut local);
    assert_eq!(keyboard_client(&run), Some(id), "the window moves");
    let token = own_token(&mut run, &mut local);
    run.state
        .button_input(0x111, ButtonState::Pressed, InputTime::now());
    assert!(granted(&run, &token), "a second button in the move");
    run.stop();
}

/// A client that raises its own window, which has the keyboard already, takes no press and ends no
/// token: the one a launcher made for a program that is still starting holds.
#[test]
fn raising_the_window_with_the_keyboard_ends_no_token() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    bar.bar(&mut run, 30);
    let mut local = Local::connect(&mut run, None);
    local.toplevel(&mut run);
    let serial = click_bar(&mut run, &bar);
    let token = run.activation_token(&mut bar, serial);
    let own = own_token(&mut run, &mut local);
    activate(&mut run, &mut local, own);
    assert_eq!(keyboard_client(&run), local.id, "it had it already");
    let started = started_window(&mut run, Some(token));
    assert_eq!(keyboard_focus(&run), Some(started), "the bar's program");
    run.stop();
}

/// A modifier pressed alone, as Super before the shortcut of a launcher, ends no token; the key
/// typed after it does.
#[test]
fn a_modifier_alone_ends_no_token() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    local.toplevel(&mut run);
    let (other, _) = beside(&mut run, &local);
    let token = own_token(&mut run, &mut local);
    let window = window_of(&run, other.id.as_ref().expect("an id"));
    run.state.focus(&window);
    for modifier in [KEY_LEFTCTRL, KEY_LEFTALT] {
        key(&mut run.state, modifier, true);
        key(&mut run.state, modifier, false);
        assert!(granted(&run, &token), "the modifier {modifier}");
    }
    key(&mut run.state, KEY_Q, true);
    assert!(!granted(&run, &token), "a key");
    run.stop();
}

/// A launcher types nothing more, makes its token and closes, which moves the keyboard on its
/// own: the program it started takes the keyboard.
#[test]
fn a_launcher_that_closes_leaves_its_token() {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let mut run = Running::start(None);
    let mut other = Local::connect(&mut run, None);
    other.toplevel(&mut run);
    let (mut launcher, _, layer, surface) = top_surface_parts(
        &mut run,
        "launcher",
        Anchor::Top | Anchor::Left | Anchor::Right,
        KeyboardInteractivity::Exclusive,
        None,
    );
    assert_eq!(keyboard_client(&run), launcher.id, "it has the keyboard");
    key(&mut run.state, KEY_Q, true);
    let serial = run.state.grab_serials.press.expect("a press");
    let token = run.activation_token(&mut launcher, serial.into());
    layer.destroy();
    surface.destroy();
    launcher.roundtrip(&mut run);
    assert_eq!(keyboard_client(&run), other.id, "the keyboard moved on");
    key(&mut run.state, KEY_Q, false);
    let started = started_window(&mut run, Some(token));
    assert_eq!(keyboard_focus(&run), Some(started), "the program has it");
    run.stop();
}

/// A program with the keyboard opens another, or raises its own window, though the user goes on
/// typing and clicking in it, or turns the volume up, meanwhile.
#[test]
fn a_press_in_its_maker_leaves_a_token() {
    for own_window in [false, true] {
        let mut run = Running::start(None);
        let mut local = Local::connect(&mut run, None);
        local.toplevel(&mut run);
        let (other, _) = beside(&mut run, &local);
        let token = own_token(&mut run, &mut local);
        key(&mut run.state, KEY_Q, true);
        key(&mut run.state, KEY_Q, false);
        key(&mut run.state, KEY_VOLUMEUP, true);
        key(&mut run.state, KEY_VOLUMEUP, false);
        press(&mut run, (320.0, 240.0).into());
        release(&mut run);
        assert!(granted(&run, &token), "its own presses");
        if own_window {
            // A focus that moves on its own, as when a dialog of another program closes.
            let window = window_of(&run, other.id.as_ref().expect("an id"));
            run.state.focus(&window);
            activate(&mut run, &mut local, token);
            assert_eq!(keyboard_client(&run), local.id, "its own window");
        } else {
            let started = started_window(&mut run, Some(token));
            assert_eq!(keyboard_focus(&run), Some(started), "the other program");
        }
        run.stop();
    }
}
