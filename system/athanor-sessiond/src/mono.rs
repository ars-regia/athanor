//! Mono audio (`doc_accessibility.md` AX19, `doc_session_daemons.md` SD15): the daemon reads
//! `org.athanor.desktop.audio mono`, follows its changes and applies each value twice, as
//! cosmic-settings-daemon did: pipewire-pulse's `force-mono-output` message through the audio
//! model, and WirePlumber's `node.features.audio.mono` setting, saved, through `wpctl`, the one
//! program the daemon starts, with a fixed argument list and no shell (maintainer decision,
//! 2026-12-19, D-7).

use std::future::Future;
use std::process::Stdio;
use std::time::Duration;

use athanor_services::audio::{AudioCommand, AudioState};
use gio::prelude::*;
use tokio::sync::{mpsc, oneshot, watch};

/// The schema and its key (AX19).
pub const SCHEMA: &str = "org.athanor.desktop.audio";
/// The boolean key that turns mono output on.
pub const KEY: &str = "mono";
/// WirePlumber's control program, from the image.
pub const WPCTL: &str = "/usr/bin/wpctl";
/// How long `wpctl` may take.
const RUN: Duration = Duration::from_secs(5);
/// The most of `wpctl`'s error output a failure logs.
const ERROR_CHARS: usize = 200;

/// `wpctl`'s arguments for `on`: WirePlumber's setting, saved so that it holds at its next
/// start.
pub fn wpctl_args(on: bool) -> [&'static str; 4] {
    [
        "settings",
        "--save",
        "node.features.audio.mono",
        if on { "true" } else { "false" },
    ]
}

/// Runs `wpctl` for `on`; the error says how it failed.
pub async fn wpctl(on: bool) -> Result<(), String> {
    run(WPCTL, &wpctl_args(on)).await
}

/// Runs `program` with `args` and no shell, its three standard streams on pipes: the daemon's
/// Landlock grants nothing beneath `/dev`, so a null stream, which the parent opens before the
/// fork, would fail every start with `EACCES`. Its input is closed at once, and its output and
/// error output are read to their end; the error says how it failed.
pub async fn run(program: &str, args: &[&str]) -> Result<(), String> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("cannot start {program}: {error}"))?;
    drop(child.stdin.take());
    let output = tokio::time::timeout(RUN, child.wait_with_output())
        .await
        .map_err(|_| format!("{program} did not end within {RUN:?}"))?
        .map_err(|error| format!("{program}: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let said: String = String::from_utf8_lossy(&output.stderr)
        .trim()
        .chars()
        .take(ERROR_CHARS)
        .collect();
    Err(format!("{program} exited with {}: {said}", output.status))
}

/// The waits before `wpctl` is tried again after a failure, WirePlumber being perhaps not
/// reachable yet: bounded, after which the next change of the key or the next return of the
/// sound server tries again.
pub const RETRIES: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
];

/// What the next application does.
enum Next {
    /// The message and the setting: the key changed, or the sound server returned.
    Both,
    /// The setting alone, which failed.
    Setting,
}

/// Applies the key's value once the audio model has settled, then at each change of the key and
/// each return of the sound server (a PipeWire or pipewire-pulse restart forgets the message),
/// until the key's thread ends: the message through `audio`, the setting through `set`. A failed
/// setting is tried again after each wait of [`RETRIES`], then at the next change or return.
pub async fn follow<F, Fut>(
    values: watch::Receiver<bool>,
    model: watch::Receiver<AudioState>,
    audio: mpsc::UnboundedSender<AudioCommand>,
    set: F,
) where
    F: FnMut(bool) -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    follow_with(values, model, audio, set, &RETRIES).await;
}

/// [`follow`] with the waits of its retries.
async fn follow_with<F, Fut>(
    mut values: watch::Receiver<bool>,
    mut model: watch::Receiver<AudioState>,
    audio: mpsc::UnboundedSender<AudioCommand>,
    mut set: F,
    retries: &[Duration],
) where
    F: FnMut(bool) -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    // A command before the model is connected would be refused.
    if model.wait_for(|state| state.settled).await.is_err() {
        tracing::error!("the audio model ended; mono audio is not applied");
        return;
    }
    let mut connection = model.borrow_and_update().connection;
    let mut watching = true;
    let mut on = *values.borrow_and_update();
    let mut next = Next::Both;
    let mut failures = 0usize;
    loop {
        if matches!(next, Next::Both) && audio.send(AudioCommand::Mono(on)).is_err() {
            tracing::error!(
                on,
                "the audio model ended; pipewire-pulse's mono output is not set"
            );
        }
        let retry = match set(on).await {
            Ok(()) => {
                tracing::info!(on, "mono audio follows its key");
                None
            }
            Err(error) => {
                let wait = retries.get(failures).copied();
                failures = failures.saturating_add(1);
                match wait {
                    Some(wait) => {
                        tracing::warn!(on, %error, ?wait, "WirePlumber's mono setting is not applied yet; it is tried again")
                    }
                    None => {
                        tracing::error!(on, %error, "WirePlumber's mono setting is not applied; the next change or the sound server's return tries again")
                    }
                }
                wait.and_then(|wait| tokio::time::Instant::now().checked_add(wait))
            }
        };
        next = loop {
            let (since, watched) = (connection, watching);
            let returned = async {
                if !watched {
                    return std::future::pending().await;
                }
                model
                    .wait_for(|state| state.settled && state.connection != since)
                    .await
                    .map(|state| state.connection)
                    .ok()
            };
            let retried = async {
                match retry {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                changed = values.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    on = *values.borrow_and_update();
                    break Next::Both;
                }
                back = returned => match back {
                    Some(now) => {
                        connection = now;
                        tracing::info!(on, "the sound server returned; mono audio is applied again");
                        break Next::Both;
                    }
                    // The model ended: the key is still followed, its message refused.
                    None => watching = false,
                },
                () = retried => break Next::Setting,
            }
        };
        if matches!(next, Next::Both) {
            failures = 0;
        }
    }
}

/// The key now and at each change, read on a thread of its own with a GLib main context: the
/// receiver comes once the key is read, or the error says why it cannot be.
pub fn values() -> oneshot::Receiver<Result<watch::Receiver<bool>, String>> {
    let (ready, read) = oneshot::channel();
    let started = std::thread::Builder::new()
        .name("athanor-mono".into())
        .spawn(move || {
            let context = gio::glib::MainContext::new();
            let ran = context.with_thread_default(|| {
                let schema = gio::SettingsSchemaSource::default()
                    .and_then(|source| source.lookup(SCHEMA, true))
                    .filter(|schema| schema.has_key(KEY));
                let Some(schema) = schema else {
                    ready
                        .send(Err(format!("no schema {SCHEMA} with the key {KEY}")))
                        .ok();
                    return;
                };
                let settings =
                    gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
                let (sender, values) = watch::channel(settings.boolean(KEY));
                settings.connect_changed(Some(KEY), move |settings, key| {
                    sender.send_replace(settings.boolean(key));
                });
                if ready.send(Ok(values)).is_err() {
                    return;
                }
                gio::glib::MainLoop::new(Some(&context), false).run();
            });
            if let Err(error) = ran {
                tracing::error!(%error, "mono audio's GLib context cannot run");
            }
        });
    if let Err(error) = started {
        tracing::error!(%error, "cannot start mono audio's thread");
    }
    read
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn settled() -> AudioState {
        AudioState {
            settled: true,
            ..AudioState::default()
        }
    }

    /// Follows `values` with a model already settled, and returns what reached the audio model
    /// and WirePlumber; the setting fails at the calls `failing` names, counted from 1.
    async fn run(values: Vec<bool>, failing: &'static [usize]) -> (Vec<AudioCommand>, Vec<bool>) {
        let (sender, receiver) = watch::channel(values[0]);
        let (_model, state) = watch::channel(settled());
        let (audio, mut commands) = mpsc::unbounded_channel();
        let set = Arc::new(Mutex::new(Vec::new()));
        let calls = set.clone();
        let follower = tokio::spawn(follow(receiver, state, audio, move |on| {
            let calls = calls.clone();
            async move {
                let mut calls = calls.lock().expect("calls");
                calls.push(on);
                if failing.contains(&calls.len()) {
                    Err("wpctl exited with 1".to_owned())
                } else {
                    Ok(())
                }
            }
        }));
        for value in values.into_iter().skip(1) {
            tokio::task::yield_now().await;
            sender.send_replace(value);
        }
        tokio::task::yield_now().await;
        drop(sender);
        follower.await.expect("ends with the key");
        let mut sent = Vec::new();
        while let Ok(command) = commands.try_recv() {
            sent.push(command);
        }
        let set = set.lock().expect("calls").clone();
        (sent, set)
    }

    /// Under the daemon's own grants a program starts and ends, its streams on pipes; a null
    /// stream, the control, is refused there.
    #[test]
    fn a_child_starts_under_the_daemons_grants() {
        let base =
            std::env::temp_dir().join(format!("athanor-sessiond-child-{}", std::process::id()));
        let runtime = base.join("runtime");
        std::fs::create_dir_all(runtime.join("pulse")).expect("mkdir");
        let var = {
            let (base, runtime) = (base.clone(), runtime.clone());
            move |name: &str| match name {
                "HOME" => Some(base.join("home").into_os_string()),
                "XDG_RUNTIME_DIR" => Some(runtime.clone().into_os_string()),
                _ => None,
            }
        };
        let ran = std::thread::spawn(move || {
            let grants = crate::confine::daemon(var, None).expect("grants");
            grants
                .apply()
                .expect("Landlock must be enforced, not skipped");
            let null = std::process::Command::new("/usr/bin/true")
                .stdin(Stdio::null())
                .status()
                .map(drop)
                .map_err(|error| error.kind());
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            let piped = runtime.block_on(super::run("/usr/bin/true", &["--ignored"]));
            (null, piped)
        })
        .join()
        .expect("sandboxed thread");
        assert_eq!(
            ran.0,
            Err(std::io::ErrorKind::PermissionDenied),
            "the control"
        );
        assert_eq!(ran.1, Ok(()));
        std::fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn wpctl_is_called_with_a_fixed_argument_list() {
        assert_eq!(
            wpctl_args(true),
            ["settings", "--save", "node.features.audio.mono", "true"]
        );
        assert_eq!(wpctl_args(false)[3], "false");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn true_sets_both_the_wireplumber_setting_and_the_pulse_message() {
        let (sent, set) = run(vec![true], &[]).await;
        assert_eq!(sent, [AudioCommand::Mono(true)]);
        assert_eq!(set, [true]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_change_is_followed() {
        let (sent, set) = run(vec![false, true], &[]).await;
        assert_eq!(sent, [AudioCommand::Mono(false), AudioCommand::Mono(true)]);
        assert_eq!(set, [false, true]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_failed_apply_is_logged_and_retried_at_the_next_change() {
        let (sent, set) = run(vec![true, false, true], &[1]).await;
        assert_eq!(set, [true, false, true], "the failure ended nothing");
        assert_eq!(sent.len(), 3);
    }

    /// A follower on a model settled on connection 1 and a key already `true`, whose setting
    /// fails at the calls `failing` names (counted from 1) and waits `retries` before each retry.
    struct Followed {
        key: watch::Sender<bool>,
        model: Option<watch::Sender<AudioState>>,
        commands: mpsc::UnboundedReceiver<AudioCommand>,
        calls: Arc<Mutex<Vec<bool>>>,
        follower: tokio::task::JoinHandle<()>,
    }

    fn followed(failing: fn(usize) -> bool, retries: &'static [Duration]) -> Followed {
        let (key, values) = watch::channel(true);
        let (model, state) = watch::channel(AudioState {
            connection: 1,
            ..settled()
        });
        let (audio, commands) = mpsc::unbounded_channel();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let set = move |on: bool| {
            let seen = seen.clone();
            async move {
                let mut seen = seen.lock().expect("calls");
                seen.push(on);
                if failing(seen.len()) {
                    Err("wpctl exited with 1".to_owned())
                } else {
                    Ok(())
                }
            }
        };
        let follower = tokio::spawn(follow_with(values, state, audio, set, retries));
        Followed {
            key,
            model: Some(model),
            commands,
            calls,
            follower,
        }
    }

    impl Followed {
        /// Lets the follower run for `wait`, then the messages sent since the last look and
        /// every setting asked so far.
        async fn after(&mut self, wait: Duration) -> (Vec<AudioCommand>, Vec<bool>) {
            tokio::time::sleep(wait).await;
            let mut sent = Vec::new();
            while let Ok(command) = self.commands.try_recv() {
                sent.push(command);
            }
            (sent, self.calls.lock().expect("calls").clone())
        }

        async fn end(self) {
            drop(self.key);
            self.follower.await.expect("ends with the key");
        }
    }

    const SHORT: [Duration; 5] = [Duration::from_millis(1); 5];
    const SETTLE: Duration = Duration::from_millis(100);

    #[tokio::test(flavor = "current_thread")]
    async fn the_sound_servers_return_applies_both_again() {
        let mut run = followed(|_| false, &SHORT);
        assert_eq!(
            run.after(SETTLE).await,
            (vec![AudioCommand::Mono(true)], vec![true])
        );
        let model = run.model.take().expect("model");
        // A loss: empty, settled, the same connection; nothing is applied.
        model.send_replace(AudioState {
            connection: 1,
            ..settled()
        });
        assert_eq!(run.after(SETTLE).await, (vec![], vec![true]));
        model.send_modify(|state| state.connection = 2);
        assert_eq!(
            run.after(SETTLE).await,
            (vec![AudioCommand::Mono(true)], vec![true, true]),
            "the return"
        );
        run.end().await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_failed_setting_is_retried_five_times_then_waits_for_a_change() {
        assert_eq!(
            RETRIES.map(|wait| wait.as_secs()),
            [1, 2, 4, 8, 16],
            "the waits of the daemon"
        );
        let mut run = followed(|_| true, &SHORT);
        assert_eq!(
            run.after(SETTLE).await,
            (vec![AudioCommand::Mono(true)], vec![true; 6]),
            "the first call and five retries, the message once"
        );
        assert_eq!(run.after(SETTLE).await.1.len(), 6, "then nothing");
        run.key.send_replace(false);
        let (sent, calls) = run.after(SETTLE).await;
        assert_eq!(sent, [AudioCommand::Mono(false)]);
        assert_eq!(calls[6..], [false; 6], "a change starts the count again");
        run.end().await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_change_of_the_key_during_a_retry_wins() {
        const LONG: [Duration; 1] = [Duration::from_secs(3600)];
        let mut run = followed(|call| call == 1, &LONG);
        assert_eq!(
            run.after(SETTLE).await.1,
            [true],
            "waiting an hour to retry"
        );
        run.key.send_replace(false);
        assert_eq!(
            run.after(SETTLE).await,
            (vec![AudioCommand::Mono(false)], vec![true, false]),
            "the new value at once, not the old one's retry"
        );
        run.end().await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_key_is_followed_after_the_model_ends() {
        let mut run = followed(|_| false, &SHORT);
        assert_eq!(run.after(SETTLE).await.1, [true]);
        run.model = None;
        run.key.send_replace(false);
        assert_eq!(run.after(SETTLE).await.1, [true, false]);
        run.end().await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn nothing_is_applied_before_the_model_settles() {
        let (_sender, values) = watch::channel(true);
        let (model, state) = watch::channel(AudioState::default());
        let (audio, mut commands) = mpsc::unbounded_channel();
        let follower = tokio::spawn(follow(values, state, audio, |_| async { Ok(()) }));
        tokio::task::yield_now().await;
        assert!(commands.try_recv().is_err());
        drop(model);
        follower.await.expect("ends with the model");
        assert!(commands.try_recv().is_err());
    }
}
