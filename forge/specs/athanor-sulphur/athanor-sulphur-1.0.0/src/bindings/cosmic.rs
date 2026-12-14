//! The calls the volume and brightness keys make to cosmic-settings-daemon (doc_own_stack.md
//! decision 29, plan D13): the methods cosmic-comp's session calls for them (`system_actions`),
//! so the same daemon and the same overlay serve both sessions. They read and write nothing of
//! the user's configuration. The compositor's third exception of doc_shell.md SH2 by path; the
//! keys leave this file with athanor-osd (doc_osd.md OD15). The screen reader's key runs
//! `athanor-a11y` (`session_calls.rs`, doc_accessibility.md AX3).

use crate::session_calls::Call;

/// A method of cosmic-settings-daemon. A step is never coalesced: each press is one step.
const fn daemon(method: &'static str, while_locked: bool, coalesce: bool) -> Call {
    Call {
        destination: "com.system76.CosmicSettingsDaemon",
        path: "/com/system76/CosmicSettingsDaemon",
        interface: "com.system76.CosmicSettingsDaemon",
        method,
        while_locked,
        coalesce,
    }
}

/// `XF86AudioRaiseVolume`; also while locked (doc_lock_and_prompts.md section 1).
pub(crate) const VOLUME_UP: Call = daemon("VolumeUp", true, false);
/// `XF86AudioLowerVolume`; also while locked.
pub(crate) const VOLUME_DOWN: Call = daemon("VolumeDown", true, false);
/// `XF86MonBrightnessUp`; also while locked.
pub(crate) const BRIGHTNESS_UP: Call = daemon("IncreaseDisplayBrightness", true, false);
/// `XF86MonBrightnessDown`; also while locked.
pub(crate) const BRIGHTNESS_DOWN: Call = daemon("DecreaseDisplayBrightness", true, false);
