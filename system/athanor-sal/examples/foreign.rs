//! A window exported for another client, and a dialog over another client's window, through
//! xdg-foreign: the rig's check of SL9 (doc_settings.md section 7; `toolkit_foreign_check.py`).
//! Lines on the standard input drive it: `window` opens a window and `export` asks for its
//! handle, printed as `handle <handle>`; `dialog <handle>` opens a dialog over the window that
//! handle names, and `modal <handle>` a modal one; `close` closes the last surface opened, and
//! `quit` ends the run. It prints `drawn` when a surface is first drawn, `keyboard` when one
//! takes the keyboard, `unparented` when the compositor ends a dialog's parent, `closed` when
//! a surface closes, and `error <reason>` for a dialog refused.

use athanor_sal::driver::{self, Application, Shell, SurfaceId};
use athanor_sal::{Event, Kind, Theme, Ui, WindowButton};
use smithay_client_toolkit::reexports::calloop::ping::make_ping;
use std::io::BufRead;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

const APP_ID: &str = "os.athanor.SalForeign";

fn surface(text: &str) -> Ui {
    let mut ui = Ui::new(text, Theme::default(), false);
    ui.add(Ui::ROOT, Kind::Label(text.into()));
    ui
}

struct Foreign {
    /// The lines read from the standard input since the last turn.
    lines: Arc<Mutex<Vec<String>>>,
    /// The surfaces open, the last opened last.
    open: Vec<SurfaceId>,
}

impl Application for Foreign {
    fn close_ends_run(&self) -> bool {
        false
    }

    fn turn(&mut self, shell: &mut Shell) {
        let lines = match self.lines.lock() {
            Ok(mut lines) => std::mem::take(&mut *lines),
            Err(_) => return shell.fail("the standard input's reader stopped".into()),
        };
        for line in lines {
            let (command, handle) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
            match command {
                "window" => match shell.open_window(surface("Parent"), APP_ID) {
                    Ok(id) => self.open.push(id),
                    Err(error) => shell.fail(error),
                },
                "export" => {
                    let last = self.open.last().copied();
                    if last.and_then(|id| shell.export_window(id)).is_none() {
                        shell.fail("no window was exported".into());
                    }
                }
                "dialog" | "modal" => {
                    let modal = command == "modal";
                    match shell.open_foreign_dialog(handle, surface("Dialog"), modal) {
                        Ok(id) => self.open.push(id),
                        Err(error) => println!("error {error}"),
                    }
                }
                "close" => {
                    if let Some(id) = self.open.pop() {
                        shell.close(id);
                        println!("closed");
                    }
                }
                "quit" => shell.quit(),
                other => shell.fail(format!("unknown command {other:?}").into()),
            }
        }
    }

    fn drawn(&mut self, _: &mut Shell, _: SurfaceId) {
        println!("drawn");
    }

    fn keyboard(&mut self, _: &mut Shell, _: SurfaceId, focused: bool) {
        if focused {
            println!("keyboard");
        }
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        if event == Event::Window(WindowButton::Close) {
            shell.close(surface);
            self.open.retain(|&id| id != surface);
            println!("closed");
        }
    }

    fn exported(&mut self, _: &mut Shell, _: u64, handle: String) {
        println!("handle {handle}");
    }

    fn unparented(&mut self, _: &mut Shell, _: SurfaceId) {
        println!("unparented");
    }
}

fn main() -> ExitCode {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let result = make_ping().map_err(Into::into).and_then(|(ping, source)| {
        let read = Arc::clone(&lines);
        // The reader wakes the event loop for each line; at the end of its input it stops.
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                match read.lock() {
                    Ok(mut lines) => lines.push(line),
                    Err(_) => return,
                }
                ping.ping();
            }
        });
        let foreign = Foreign {
            lines,
            open: Vec::new(),
        };
        driver::run_with(foreign, source)
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("athanor-sal-foreign: {error}");
            ExitCode::FAILURE
        }
    }
}
