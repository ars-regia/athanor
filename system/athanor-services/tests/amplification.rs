//! CC5's opt-in in the audio model (#2100), against a real dconf service on a private bus in a
//! private home (athanor-style's tests/common): the key is read at the start and followed, with
//! no sound server at all. A test binary of its own: the store is the process's environment.

#[path = "../../athanor-style/tests/common/mod.rs"]
mod common;

use std::time::Duration;

use athanor_services::audio::{self, AudioState, ClientIdentity};
use tokio::runtime::Runtime;
use tokio::sync::watch;

const KEY: &str = "/org/gnome/desktop/sound/allow-volume-above-100-percent";
const TEST_CLIENT: ClientIdentity = ClientIdentity {
    name: "athanor-services-test",
    id: "os.athanor.ServicesTest",
};

/// Waits until the model's state has `amplified`.
fn wait(runtime: &Runtime, state: &mut watch::Receiver<AudioState>, amplified: bool) {
    let changed = state.wait_for(|state| state.amplified == amplified);
    runtime
        .block_on(async { tokio::time::timeout(Duration::from_secs(10), changed).await })
        .unwrap_or_else(|_| panic!("amplified never became {amplified}"))
        .expect("the model runs");
}

#[test]
fn the_opt_in_is_read_at_the_start_and_followed() {
    let _session = common::Session::start("amplification");
    let runtime = Runtime::new().expect("a runtime");

    // Started before dconf's directory exists: the model follows its creation.
    let (mut state, _commands) = audio::spawn(runtime.handle(), TEST_CLIENT);
    assert!(!state.borrow().amplified, "off by default");
    common::dconf(&["write", KEY, "true"]);
    wait(&runtime, &mut state, true);
    common::dconf(&["write", KEY, "false"]);
    wait(&runtime, &mut state, false);
    common::dconf(&["write", KEY, "true"]);
    wait(&runtime, &mut state, true);

    // A restart reads what was written before it.
    let (mut again, _commands) = audio::spawn(runtime.handle(), TEST_CLIENT);
    wait(&runtime, &mut again, true);
}
