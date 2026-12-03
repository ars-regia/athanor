//! athanor-polkit-agent, the polkit authentication agent of doc_lock_and_prompts.md (LP11): what
//! runs without a display, so it is tested without one; the bus is tested on a private bus.

pub mod bus;
pub mod helper;
pub mod identity;
pub mod queue;
pub mod subject;
