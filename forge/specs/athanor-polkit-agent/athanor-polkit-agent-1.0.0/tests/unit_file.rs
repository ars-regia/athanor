//! The unit the package ships (doc_lock_and_prompts.md, LP11; doc_session.md, SN4 and SN6): a start
//! that never becomes ready is bounded, and an agent that ends is always started again.

const UNIT: &str = include_str!("../data/athanor-polkit-agent.service");
const COMPOSITOR: &str =
    include_str!("../../../athanor-sulphur/athanor-sulphur-1.0.0/data/athanor-sulphur.service");

/// The value of `key` in `unit`, given once.
fn value<'a>(unit: &'a str, key: &str) -> Option<&'a str> {
    let mut values = unit
        .lines()
        .filter_map(|line| line.strip_prefix(key)?.strip_prefix('='));
    let value = values.next();
    assert_eq!(values.next(), None, "{key} is given twice");
    value
}

fn seconds(unit: &str, key: &str) -> Option<u32> {
    value(unit, key)?.strip_suffix('s')?.parse().ok()
}

#[test]
fn a_start_that_never_becomes_ready_ends_before_the_compositors_own_bound() {
    let agent = seconds(UNIT, "TimeoutStartSec").expect("the agent's TimeoutStartSec, in seconds");
    let compositor = seconds(COMPOSITOR, "TimeoutStartSec").expect("the compositor's");
    assert!(agent < compositor, "{agent} s, {compositor} s");
}

#[test]
fn an_agent_that_ends_is_started_again_without_a_limit() {
    assert_eq!(value(UNIT, "Restart"), Some("always"));
    assert_eq!(value(UNIT, "StartLimitIntervalSec"), Some("0"));
}
