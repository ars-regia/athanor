//! A popup's grab refused: the compositor says why in its log at debug, naming the client's pid
//! and the popup, so that a popup a client shows without a grab, which no click outside it
//! closes, can be traced to its cause (`handlers.rs`, `XdgShellHandler::grab`).

use super::*;

/// The lines logged at debug and above on the test's thread while the guard lives, which the
/// compositor shares with it.
pub(super) fn debug_capture(log: &Errors) -> tracing::subscriber::DefaultGuard {
    let writer = log.clone();
    tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .finish(),
    )
}

/// A dock's popup asks for a grab on a serial no press or key was sent with: the grab is
/// refused, the keyboard and the pointer stay free and on the dock, and the log names the
/// reason, the dock client's pid and the popup once.
#[test]
fn a_grab_on_a_serial_the_client_was_not_sent_is_refused() {
    let log = Errors::default();
    let _capture = debug_capture(&log);
    let mut run = Running::start(None);
    let (_window, mut dock, dock_surface, dock_layer, _) = keyboard_dock(&mut run);
    let unsent = SERIAL_COUNTER.next_serial();
    let (_popup, _xdg, surface) = open_popup(
        &mut run,
        &mut dock,
        PopupParent::Layer(&dock_layer),
        Some(unsent),
    );

    assert!(run.state.popup_grab.is_none(), "no popup grab");
    assert!(
        run.state
            .seat
            .get_keyboard()
            .is_some_and(|keyboard| !keyboard.is_grabbed()),
        "the keyboard is not grabbed"
    );
    assert!(
        run.state
            .seat
            .get_pointer()
            .is_some_and(|pointer| !pointer.is_grabbed()),
        "nor the pointer"
    );
    assert_eq!(
        keyboard_focus(&run),
        Some(dock_surface),
        "the dock keeps the keyboard"
    );

    let text = log.text();
    let refusals: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("a popup's grab is refused"))
        .collect();
    assert_eq!(refusals.len(), 1, "one refusal logged: {text}");
    let line = refusals[0];
    assert!(
        line.contains("reason=\"the serial is not the client's last press or key"),
        "the serial is the reason: {line}"
    );
    assert!(
        line.contains(&format!("pid=Some({})", std::process::id())),
        "the dock client's pid, the test's own: {line}"
    );
    // One connection: the client's and the server's protocol ids of the surface are equal. The
    // server's id prints its client after it, as `wl_surface@16[2]`.
    let popup_id = format!("id=wl_surface@{}", surface.id().protocol_id());
    assert!(
        line.split_whitespace()
            .any(|field| field.split('[').next() == Some(popup_id.as_str())),
        "the popup's own surface, {popup_id}: {line}"
    );
    run.stop();
}
