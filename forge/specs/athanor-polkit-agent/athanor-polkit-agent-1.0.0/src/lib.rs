//! athanor-polkit-agent, the polkit authentication agent of doc_lock_and_prompts.md (LP11), and the
//! session's NetworkManager secret agent (LP12). Its
//! modules are tested without a display, the dialog on Sal's headless `Ui` and the bus on a
//! private bus; the agent on Sal's loop is tested in the rig (`polkit_agent_e2e.py`).

pub mod agent;
pub mod bus;
pub mod confine;
pub mod dialog;
pub mod helper;
pub mod i18n;
pub mod identity;
pub mod network;
pub mod queue;
pub mod source;
