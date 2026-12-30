//! Alone in its file because it puts a stub on PATH, and PATH is process-global.

use std::cell::RefCell;
use std::rc::Rc;

use athanor_search::engine::{Engine, DEADLINE, DEBOUNCE};
use athanor_search::item::Group;

mod common;
use common::{live_qalc, wait_until};

/// Puts a `qalc` ahead on PATH that outlives `DEADLINE` on `1+1` unless it is killed, answers
/// `2+2` at once with the line the real one prints, and nothing else: a loaded machine can take
/// longer than `DEADLINE` to start the real one, which `sources.rs` tests.
struct SlowFirstQalc(std::ffi::OsString, std::path::PathBuf);

impl SlowFirstQalc {
    fn install() -> Self {
        let dir = std::env::temp_dir().join(format!("athanor-slow-qalc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("stub dir");
        let stub = dir.join("qalc");
        // `sleep` under the name qalc: `exec` makes the killed pid the sleeper itself, and `live_qalc` sees it.
        let sleeper = dir.join("slow/qalc");
        std::fs::create_dir_all(sleeper.parent().expect("parent")).expect("sleeper dir");
        let sleep = gio::glib::find_program_in_path("sleep").expect("sleep is on PATH");
        std::os::unix::fs::symlink(sleep, &sleeper).expect("sleeper");
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in *1+1*) exec {} 30;; *'-- 2+2') echo '2 + 2 = 4';; esac\n",
            sleeper.display()
        );
        std::fs::write(&stub, script).expect("stub");
        std::fs::set_permissions(&stub, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("chmod");
        let old = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![dir.clone()];
        paths.extend(std::env::split_paths(&old));
        std::env::set_var("PATH", std::env::join_paths(paths).expect("path"));
        Self(old, dir)
    }
}

impl Drop for SlowFirstQalc {
    fn drop(&mut self) {
        std::env::set_var("PATH", &self.0);
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

/// The tests start the stub and count the process's qalc children: they take turns.
static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_dropped_engine_kills_its_running_calculator() {
    let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _slow = SlowFirstQalc::install();
    let context = gio::glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let state = std::env::temp_dir().join(format!(
                    "athanor-engine-drop-{}/usage.json",
                    std::process::id()
                ));
                let engine = Engine::new(state, None, Vec::new(), |_| {});
                engine.query("1+1");
                assert!(
                    wait_until(DEBOUNCE + DEADLINE / 4, || live_qalc().len() == 1).await,
                    "the stub qalc is running before the drop"
                );
                drop(engine);
                assert!(
                    wait_until(DEADLINE / 2, || live_qalc().is_empty()).await,
                    "the drop killed the running qalc"
                );
            })
        })
        .expect("a fresh context is free");
}

#[test]
fn typing_cancels_the_previous_generation() {
    let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _slow = SlowFirstQalc::install();
    let context = gio::glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let seen: Rc<RefCell<Vec<String>>> = Rc::default();
                let record = seen.clone();
                let state = std::env::temp_dir()
                    .join(format!("athanor-engine-{}/usage.json", std::process::id()));
                let engine = Engine::new(state, None, Vec::new(), move |rows| {
                    for section in rows.sections.iter().filter(|s| s.group == Group::Calc) {
                        record
                            .borrow_mut()
                            .extend(section.hits.iter().map(|h| h.title.clone()));
                    }
                });
                engine.query("1+1");
                let started = wait_until(DEBOUNCE + DEADLINE / 4, || !live_qalc().is_empty()).await;
                let first = live_qalc();
                assert!(started, "a qalc runs for the first query");
                assert_eq!(first.len(), 1, "one qalc for the first query: {first:?}");
                engine.query("2+2");
                let killed = wait_until(DEADLINE / 2, || {
                    live_qalc().iter().all(|pid| !first.contains(pid))
                })
                .await;
                assert!(killed, "the first qalc was killed");
                // The engine shows an answer within DEBOUNCE + DEADLINE or never: wait for it, not
                // for a fixed time that a loaded machine can outlast.
                let answered =
                    wait_until(DEBOUNCE + 2 * DEADLINE, || seen.borrow().len() == 1).await;
                assert!(answered, "an answer was shown: {:?}", seen.borrow());
                assert_eq!(
                    *seen.borrow(),
                    ["4"],
                    "only the second query's answer was shown"
                );
                assert!(
                    wait_until(DEADLINE / 2, || live_qalc().is_empty()).await,
                    "no qalc is left"
                );
            })
        })
        .expect("a fresh context is free");
}

#[test]
fn a_query_made_by_the_listener_aborts_the_outer_generation() {
    let _turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _slow = SlowFirstQalc::install();
    let context = gio::glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let state = std::env::temp_dir().join(format!(
                    "athanor-engine-reentrant-{}/usage.json",
                    std::process::id()
                ));
                let slot: Rc<RefCell<Option<Engine>>> = Rc::default();
                let again = slot.clone();
                let asked = Rc::new(std::cell::Cell::new(false));
                let answered = Rc::new(std::cell::Cell::new(false));
                let shown = answered.clone();
                let engine = Engine::new(state, None, Vec::new(), move |rows| {
                    if rows.sections.iter().any(|s| s.group == Group::Calc) {
                        shown.set(true);
                    }
                    if !asked.replace(true) {
                        if let Some(engine) = again.borrow().clone() {
                            engine.query("2+2");
                        }
                    }
                });
                slot.replace(Some(engine.clone()));
                engine.query("1+1");
                assert!(
                    wait_until(DEBOUNCE + 2 * DEADLINE, || answered.get()).await,
                    "the inner query is answered"
                );
                // The inner qalc was reaped before its answer. The outer one would still sleep, and
                // a wait here could see `DEADLINE` kill it.
                assert!(live_qalc().is_empty(), "only the inner generation ran qalc");
                slot.replace(None);
            })
        })
        .expect("a fresh context is free");
}
