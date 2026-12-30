//! The pages drawn with Athanor's own toolkit (doc_own_stack.md, OS7): the same pages as the GTK
//! ones, which the control center's stack and the bar's popovers hold. A page adds its widgets
//! under a parent of the surface's [`athanor_sal::Ui`], applies the model's state to them in the
//! surface's turn, and takes the events of its own widgets. A surface draws its tree again when a
//! page says its shape changed, a network or a device coming or going.

pub mod audio;
pub mod battery;
pub mod bluetooth;
pub mod network;
pub mod widgets;

/// What a page's turn did to its widgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// Nothing new to show.
    Unchanged,
    /// It set its widgets to the model's state: the surface lays out and draws again.
    Updated,
    /// Its shape changed, a device came or went: the surface builds its widgets again, with a
    /// new [`athanor_sal::Ui`] in which the page's `build` runs again, before its loop waits:
    /// until then the page still reports a change.
    Rebuild,
}

/// That each control `build` returns is the same one when the page is built again with other
/// texts beside it, `build(true)`. `Ui::carry` passes the focus by the same match as the
/// accessible objects, which only Sal can read.
#[cfg(test)]
fn keeps_its_controls(build: impl Fn(bool) -> (athanor_sal::Ui, Vec<athanor_sal::WidgetId>)) {
    let controls = build(false).1.len();
    assert_ne!(controls, 0);
    for at in 0..controls {
        let (mut before, was) = build(false);
        before.set_focus(Some(was[at]));
        assert_eq!(
            before.focus(),
            Some(was[at]),
            "control {at} takes the focus"
        );
        let (mut after, now) = build(true);
        after.carry(&before);
        assert_eq!(after.focus(), Some(now[at]), "control {at}");
    }
}

/// That a drag begun on the slider `build` returns goes on in the page built again.
#[cfg(test)]
fn keeps_a_drag(build: impl Fn() -> (athanor_sal::Ui, athanor_sal::WidgetId)) {
    let (mut before, was) = build();
    before.layout();
    let (x, y) = middle(&before, was);
    let pressed = before.pointer_press(x, y, athanor_sal::PointerButton::Primary);
    assert_eq!(pressed, Some(athanor_sal::Event::Changed(was)));
    let (mut after, now) = build();
    after.carry(&before);
    after.layout();
    let held = after.value(now);
    let (x, y) = middle(&after, now);
    after.pointer_motion(x + after.widget(now).rect.w * 0.4, y);
    assert!(after.value(now) > held, "the drag goes on");
}

/// The middle of `id`, where a pointer presses it.
#[cfg(test)]
fn middle(ui: &athanor_sal::Ui, id: athanor_sal::WidgetId) -> (f32, f32) {
    let at = ui.widget(id).rect;
    (at.x + at.w / 2.0, at.y + at.h / 2.0)
}

/// That the focus, a held Space and a press begun on the row `build(false)` returns end on the
/// same row of the page built again, `build(true)`, where it has moved, and on no other.
#[cfg(test)]
fn keeps_a_row(build: impl Fn(bool) -> (athanor_sal::Ui, athanor_sal::WidgetId)) {
    use athanor_sal::{Event, Key, PointerButton};
    let begun = || {
        let (mut before, was) = build(false);
        before.layout();
        before.set_focus(Some(was));
        assert_eq!(before.focus(), Some(was), "the row takes the focus");
        let at = middle(&before, was);
        (before, at)
    };
    let again = |before: &athanor_sal::Ui| {
        let (mut after, now) = build(true);
        after.carry(before);
        after.layout();
        (after, now)
    };
    let acted = |event, now| match event {
        Some(Event::Clicked(id) | Event::Toggled(id)) => id == now,
        _ => false,
    };

    let (mut before, _) = begun();
    assert_eq!(before.key(Key::Text(" ".into())), None);
    let (mut after, now) = again(&before);
    assert_eq!(after.focus(), Some(now), "the focus");
    let event = after.release_key(Key::Text(" ".into()));
    assert!(acted(event, now), "the held Space");

    for stays in [true, false] {
        let (mut before, was) = begun();
        before.pointer_press(was.0, was.1, PointerButton::Primary);
        let (mut after, now) = again(&before);
        let to = middle(&after, now);
        assert_ne!(was, to, "the row moved");
        let (x, y) = if stays { was } else { to };
        let event = after.pointer_release(x, y, PointerButton::Primary);
        assert_eq!(acted(event.clone(), now), !stays, "the press: {event:?}");
        assert!(!stays || event.is_none(), "another row acted: {event:?}");
    }
}

/// The road a surface takes to draw its page again, over a compositor that only answers.
#[cfg(test)]
pub(crate) mod road {
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use athanor_sal::driver::run;
    use athanor_sal::{
        Application, Event, Key, Kind, PointerButton, Shell, Side, SurfaceId, Theme, Ui, WidgetId,
    };

    use super::middle;

    /// Set in the process that has the compositor to itself.
    const ALONE: &str = "ATHANOR_CONTROLS_TEST_ALONE";

    /// The globals a window and its popover need, each with its version.
    const GLOBALS: [(&str, u32); 3] = [("wl_compositor", 4), ("wl_shm", 1), ("xdg_wm_base", 3)];

    /// Runs `test` on the shell of a toolkit's run. The compositor is named by the environment,
    /// which the tests of one process share: the test `name`, by its path in this crate, runs
    /// again in a process of its own.
    pub(crate) fn on_shell(name: &str, test: impl FnOnce(&mut Shell) + 'static) {
        if std::env::var_os(ALONE).is_some() {
            assert!(
                run(Once(Some(test))).is_ok(),
                "the toolkit's run ended well"
            );
            return;
        }
        // Numbered, not named after the test: a socket's path has at most 107 bytes.
        static TESTS: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "athanor-controls-{}-{}",
            std::process::id(),
            TESTS.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("a directory for the socket");
        let socket = dir.join("wayland");
        let listener = UnixListener::bind(&socket).expect("the compositor's socket");
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                // The client leaves as it likes: what it did is the test's to judge.
                compositor(client).ok();
            }
        });
        let ran = Command::new(std::env::current_exe().expect("this test's program"))
            .args(["--exact", name, "--nocapture", "--test-threads=1"])
            .env(ALONE, "1")
            .env("WAYLAND_DISPLAY", &socket)
            .env_remove("WAYLAND_SOCKET")
            .output();
        std::fs::remove_dir_all(&dir).expect("the socket's directory goes");
        let ran = ran.expect("the test's own process");
        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(
            ran.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&ran.stderr)
        );
    }

    /// Runs its test in the first turn, and quits.
    struct Once<F>(Option<F>);

    impl<F: FnOnce(&mut Shell)> Application for Once<F> {
        fn event(&mut self, _: &mut Shell, _: SurfaceId, _: Event) {}

        fn turn(&mut self, shell: &mut Shell) {
            if let Some(test) = self.0.take() {
                test(shell);
                shell.quit();
            }
        }
    }

    /// A popover open under the one button of a window, as the bar's under a module.
    pub(crate) struct Popover {
        bar: SurfaceId,
        button: WidgetId,
        open: Option<SurfaceId>,
    }

    impl Popover {
        pub(crate) fn new(shell: &mut Shell) -> Popover {
            let mut ui = Ui::new("bar", Theme::default(), false);
            let button = ui.add(Ui::ROOT, Kind::Button("Module".to_owned()));
            ui.set_has_popup(button, true);
            ui.layout();
            let bar = shell.open_window(ui, "bar").expect("the bar");
            Popover {
                bar,
                button,
                open: None,
            }
        }

        /// Opens the popover with `ui`, or draws it again if it is open.
        pub(crate) fn show(&mut self, shell: &mut Shell, ui: Ui) {
            let open = shell.open_popup(self.bar, self.button, ui, Side::Bottom);
            self.open = Some(open.expect("the popover"));
        }

        /// The widgets of the open popover, laid out.
        pub(crate) fn ui<'a>(&self, shell: &'a mut Shell) -> &'a mut Ui {
            let ui = self.open.and_then(|open| shell.ui_mut(open));
            let ui = ui.expect("an open popover");
            ui.layout();
            ui
        }
    }

    /// [`super::keeps_a_row`] in a popover drawn again. A popover takes the keys as it opens: a
    /// Space held before acts on nothing at its release.
    pub(crate) fn keeps_a_row(shell: &mut Shell, build: impl Fn(bool) -> (Ui, WidgetId)) {
        for (space, stays) in [(true, false), (false, true), (false, false)] {
            let mut popover = Popover::new(shell);
            let (ui, was) = build(false);
            popover.show(shell, ui);
            let before = popover.ui(shell);
            before.set_focus(Some(was));
            let from = middle(before, was);
            if space {
                assert_eq!(before.key(Key::Text(" ".into())), None);
            } else {
                before.pointer_press(from.0, from.1, PointerButton::Primary);
            }

            let (ui, now) = build(true);
            popover.show(shell, ui);
            let after = popover.ui(shell);
            assert_eq!(after.focus(), Some(now), "the focus");
            let to = middle(after, now);
            assert_ne!(from, to, "the row moved");
            if space {
                let event = after.release_key(Key::Text(" ".into()));
                assert_eq!(event, None, "the held Space");
                continue;
            }
            let (x, y) = if stays { from } else { to };
            let event = after.pointer_release(x, y, PointerButton::Primary);
            let acted = matches!(event, Some(Event::Clicked(id) | Event::Toggled(id)) if id == now);
            assert_eq!(acted, !stays, "the press: {event:?}");
            assert!(!stays || event.is_none(), "another row acted: {event:?}");
        }
    }

    fn word(args: &[u8], at: usize) -> u32 {
        let word = args.get(at..at + 4).and_then(|word| word.try_into().ok());
        word.map_or(0, u32::from_ne_bytes)
    }

    fn message(object: u32, opcode: u16, args: &[u8]) -> Vec<u8> {
        let size = 8 + args.len() as u32;
        let head = [object, (size << 16) | u32::from(opcode)];
        let mut out: Vec<u8> = head.iter().flat_map(|word| word.to_ne_bytes()).collect();
        out.extend_from_slice(args);
        out
    }

    /// Offers [`GLOBALS`] and answers each wl_display.sync, until the client leaves. It shows
    /// nothing: a surface waits for its first configure, with its widgets in place.
    fn compositor(mut client: UnixStream) -> std::io::Result<()> {
        let mut registry = 0;
        loop {
            let mut head = [0; 8];
            match client.read_exact(&mut head) {
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(()),
                read => read?,
            }
            let (object, what) = (word(&head, 0), word(&head, 4));
            let mut args = vec![0; ((what >> 16) as usize).saturating_sub(8)];
            client.read_exact(&mut args)?;
            let new = word(&args, 0);
            match (object, what as u16) {
                // wl_display.sync: wl_callback.done and wl_display.delete_id, in one write.
                (1, 0) => {
                    let mut done = message(new, 0, &0u32.to_ne_bytes());
                    done.extend(message(1, 1, &new.to_ne_bytes()));
                    client.write_all(&done)?;
                }
                // wl_display.get_registry: the globals, named from 1.
                (1, 1) => {
                    registry = new;
                    for (name, (interface, version)) in (1u32..).zip(GLOBALS) {
                        let mut global = name.to_ne_bytes().to_vec();
                        global.extend((interface.len() as u32 + 1).to_ne_bytes());
                        global.extend_from_slice(interface.as_bytes());
                        global.resize((global.len() + 1).next_multiple_of(4), 0);
                        global.extend(version.to_ne_bytes());
                        client.write_all(&message(registry, 0, &global))?;
                    }
                }
                // wl_registry.bind of wl_shm: one wl_shm.format, which also wakes the first turn.
                (object, 0) if object == registry && args.get(8..15) == Some(b"wl_shm\0") => {
                    let shm = word(&args, args.len() - 4);
                    client.write_all(&message(shm, 0, &0u32.to_ne_bytes()))?;
                }
                _ => {}
            }
        }
    }
}
