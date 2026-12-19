//! athanor-greeter-ui: the Athanor greeter, a program of its own (doc_shell.md, SH4).
//!
//! greetd starts `athanor-sulphur --greeter`, the compositor's greeter mode starts
//! athanor-greeter-client, and that wrapper execs this binary inside a bubblewrap sandbox. It
//! takes no arguments.

use std::process::ExitCode;

use athanor_greeter_ui::{accounts, auth, i18n, sandbox, ui};

fn main() -> ExitCode {
    // Confinement comes first, while this is the only thread in the process. Landlock
    // restricts the calling thread and the threads it creates from then on; a thread
    // that already exists -- a Tokio worker -- would keep running unconfined. Nothing
    // before this line may start a thread, and the check fails closed if something did.
    // Logging is not set up yet, so errors go to stderr. Refusing core dumps comes
    // straight after, before anything can abort with a password in the heap.
    if let Err(err) = sandbox::ensure_single_threaded()
        .and_then(|()| sandbox::apply_landlock_sandbox())
        .and_then(|()| sandbox::forbid_core_dumps())
    {
        eprintln!(
            "athanor-greeter-ui: cannot confine the process, refusing to run unconfined: {err}"
        );
        return ExitCode::FAILURE;
    }
    // Straight after the confinement, before anything else can panic (#1352).
    athanor_unit::panic::install();

    athanor_unit::journal::init_stdout();

    i18n::init();
    // The time locale of this thread, which draws the screen and formats its clock and date.
    if let Err(err) = athanor_i18n::use_time_locale() {
        tracing::warn!(error = %err, "cannot load the time locale; the date is in the C locale");
    }

    // The account list is read here, while this is still the only thread: getpwent and
    // uselocale are not thread-safe, and the read of lastlog2 is over before the screen
    // exists, never on its loop (doc_lock_and_prompts.md, LP19).
    if let Err(err) = sandbox::ensure_single_threaded() {
        tracing::error!(error = %err, "the account list must be read on the only thread");
        return ExitCode::FAILURE;
    }
    let accounts = accounts::load_system();

    // The workspace builds zbus on Tokio, and the greetd conversation sleeps on a Tokio
    // timer: both run on this runtime's one worker, and reach the screen through the
    // bridge. One worker is enough for the conversation, the seal, the clock and three
    // logind calls.
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!(error = %err, "cannot create the Tokio runtime");
            return ExitCode::FAILURE;
        }
    };

    match ui::run(accounts, auth::sessions_offered(), runtime.handle().clone()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // No tracing subscriber may be listening this early in a failing start; stderr
            // reaches the journal through the compositor's systemd-cat.
            eprintln!("athanor-greeter-ui: {err}");
            tracing::error!(error = %err, "the greeter ended");
            ExitCode::FAILURE
        }
    }
}
