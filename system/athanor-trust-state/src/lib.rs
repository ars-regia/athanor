//! The update and trust state of an Athanor machine, as `athanor-update` publishes it in
//! `/run/athanor-update/state.json` (docs/architecture/doc_update_trust.md, UT7), and the
//! badge rule of the trust shield (docs/architecture/doc_shell.md, SH12).
//!
//! The greeter, the shield and the notifier all take the state through this crate, from the
//! file or from the update service's `State`, so the rule exists once. The file is untrusted input for a reader: it is opened without
//! following a link, its owner is checked, its size is capped, every list in it is closed,
//! and [`display`] is the only way one of its strings should reach a widget.

use serde::{Deserialize, Serialize};
use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;

/// Where `athanor-update` publishes the state.
pub const STATE_PATH: &str = "/run/athanor-update/state.json";
/// The only schema this crate reads and writes.
pub const SCHEMA: u32 = 2;
/// A machine whose last successful check is older than this is not shown as verified.
pub const STALE_AFTER_SECS: i64 = 14 * 24 * 60 * 60;
/// A machine that has not seen a `:stable` promotion for longer than this shows a notice
/// (`docs/architecture/doc_update_trust.md`).
pub const STABLE_EXPIRY_SECS: i64 = 180 * 24 * 60 * 60;
/// The update service on the system bus (UT7). Its `State` method returns the state's JSON,
/// read by the service as root; a reader in a user namespace, where root is the overflow
/// uid, asks this instead of opening the file.
pub const UPDATE_NAME: &str = "os.athanor.Update1";
pub const UPDATE_PATH: &str = "/os/athanor/Update1";
pub const UPDATE_INTERFACE: &str = "os.athanor.Update1";
pub const STATE_METHOD: &str = "State";
/// The prefix of the service's D-Bus error names.
pub const ERROR_PREFIX: &str = "os.athanor.Update1.Error.";
/// The postpone of a security update lasts this long from the first notice (UT13).
pub const POSTPONE_SECS: i64 = 7 * 86_400;
/// And at most this many boots, whichever comes first (UT13).
pub const POSTPONE_BOOTS: u32 = 7;
const MAX_STATE_BYTES: u64 = 64 * 1024;
const MAX_DISPLAY_CHARS: usize = 128;

/// One deployment of the system image. Times are seconds since the Unix epoch, UTC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deployment {
    pub image: String,
    pub digest: String,
    pub version: String,
    pub build_time: i64,
}

/// Why the booted image is, or is not, verified. Only `Signature` means verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    Signature,
    Media,
    NoSignature,
    KeyNotInPolicy,
    PolicyNotInForce,
    ReferenceOutOfScope,
    /// Packages were layered, removed or replaced on this machine: bootc calls the booted
    /// deployment incompatible, and what runs is no longer the image that was signed.
    LocalChanges,
    /// The machine would migrate to the signed channel, but the registry has no manifest
    /// for it yet (decision A2-4 publishes `stable` later). Not a failure: it waits.
    ChannelAbsent,
    /// The migration has run, but the booted reference, and any staged one, no longer
    /// enforce the policy: a plain `bootc switch` followed a tag without verifying it. This
    /// machine does not verify its updates, and `athanor-update` does not check for any.
    OriginNotEnforcing,
    /// The signature verifies, but the machine follows a run-number tag or a digest: one
    /// build, under which nothing newer is ever published. It receives no updates until it
    /// switches to a channel; nothing switches it automatically.
    PinnedBuild,
}

/// The `verified` member of the file. The pair is redundant on purpose, so a reader can
/// refuse a file whose two halves disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verified {
    pub value: bool,
    pub reason: Reason,
}

impl From<Reason> for Verified {
    fn from(reason: Reason) -> Self {
        Self {
            value: reason == Reason::Signature,
            reason,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateState {
    None,
    Available,
    Downloaded,
    WillApplyAtNextShutdown,
    Refused,
    Held,
    OlderThanBooted,
    /// No `:stable` promotion has been seen for 180 days since the newest digest's build time.
    NoRecentPromotion,
}

/// The result of the last check. A code, never the text of an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    None,
    Network,
    Registry,
    Policy,
    Storage,
    Internal,
}

/// The signature policy the container tools resolve on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub path: String,
    pub sha256: String,
    pub shipped: bool,
}

/// The four readings of UT8, each absent when its source cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecureBoot {
    pub secure_boot: Option<u8>,
    pub setup_mode: Option<u8>,
    pub mok_sb_state: Option<u8>,
    pub lockdown: Option<String>,
}

impl SecureBoot {
    /// "On" means `SecureBoot` 1, `SetupMode` 0, shim validation not disabled (the MOK
    /// variable absent) and a kernel lockdown other than `none`.
    #[must_use]
    pub fn on(&self) -> bool {
        self.secure_boot == Some(1)
            && self.setup_mode == Some(0)
            && self.mok_sb_state.is_none()
            && self.lockdown.as_deref().is_some_and(|mode| mode != "none")
    }
}

/// The lineage of security updates on this machine (UT13), published while one is open:
/// a security digest has reached `will-apply-at-next-shutdown` since the anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Postpone {
    /// The digest of the last security update applied on this machine; `None` before the first.
    pub anchor: Option<String>,
    /// The wall time at which the lineage's first security digest reached
    /// `will-apply-at-next-shutdown`, seconds since the epoch.
    pub first_notice_at: i64,
    /// Boots left before the budget expires, from [`POSTPONE_BOOTS`] down to 0.
    pub boots_remaining: u32,
    /// The lineage's one postpone is used.
    pub postponed: bool,
}

impl Postpone {
    /// True when the values can be the service's: no more boots than the budget grants, and
    /// a first notice from a clock at or after the epoch whose expiry is a representable time.
    #[must_use]
    pub fn consistent(&self) -> bool {
        self.boots_remaining <= POSTPONE_BOOTS
            && (0..=i64::MAX - POSTPONE_SECS).contains(&self.first_notice_at)
    }
}

/// Schema 2 of the state file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub schema: u32,
    pub booted: Deployment,
    pub downloaded: Option<Deployment>,
    pub previous: Option<Deployment>,
    pub verified: Verified,
    pub update: UpdateState,
    pub policy: Policy,
    pub secure_boot: SecureBoot,
    /// The newest build time this machine has ever booted; persisted under `/var/lib`.
    pub newest_booted_build_time: i64,
    /// When the registry last answered a check; persisted under `/var/lib`.
    pub last_successful_check: Option<i64>,
    pub last_error: ErrorCode,
    /// At most the registry's host name, and only beside a `network` or `registry` code.
    pub last_error_host: Option<String>,
    /// The per-machine opt-out of UT13, inverted: `false` while the administrator has turned
    /// the automatic application of security updates off. Display only: `false` also stands
    /// for an opt-out file the service cannot read, so code that decides reads the store.
    pub automatic_security_updates: bool,
    /// `None` while no lineage is open. Required in the file, as `null` at least: a reader
    /// never takes an absent member for a closed lineage.
    #[serde(deserialize_with = "Option::deserialize")]
    pub postpone: Option<Postpone>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The file does not exist: `athanor-update` has not run yet.
    Missing,
    /// It is a link, not a regular file, not owned by the expected user, writable by
    /// others, or larger than a state file can be.
    Untrusted,
    /// It is not schema 2, a list in it holds an unknown value, or its values contradict each
    /// other or the budget of a postpone.
    Malformed,
    Io(std::io::ErrorKind),
}

/// Parses the text of a state file.
///
/// # Errors
/// `Untrusted` when the text is larger than a state file can be, whether it came from the
/// file or from `os.athanor.Update1.State`; `Malformed` when it is not schema 2 or
/// contradicts itself.
pub fn parse(text: &str) -> Result<State, ReadError> {
    if u64::try_from(text.len()).map_or(true, |len| len > MAX_STATE_BYTES) {
        return Err(ReadError::Untrusted);
    }
    let state: State = serde_json::from_str(text).map_err(|_| ReadError::Malformed)?;
    let consistent = state.verified.value == (state.verified.reason == Reason::Signature)
        && state.postpone.as_ref().is_none_or(Postpone::consistent);
    if state.schema != SCHEMA || !consistent {
        return Err(ReadError::Malformed);
    }
    Ok(state)
}

/// Reads the published state, which must be a regular file owned by root.
///
/// # Errors
/// See [`ReadError`].
pub fn read() -> Result<State, ReadError> {
    read_owned_by(Path::new(STATE_PATH), 0)
}

/// Reads `path`, refusing a link, a file not owned by `owner`, and one others can write.
///
/// # Errors
/// See [`ReadError`].
pub fn read_owned_by(path: &Path, owner: u32) -> Result<State, ReadError> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => ReadError::Missing,
            // ELOOP: the last component is a symbolic link.
            _ if err.raw_os_error() == Some(libc::ELOOP) => ReadError::Untrusted,
            kind => ReadError::Io(kind),
        })?;
    // The checks are made on the open descriptor, so they describe the bytes read below.
    let meta = file.metadata().map_err(|err| ReadError::Io(err.kind()))?;
    if !meta.is_file()
        || meta.uid() != owner
        || meta.mode() & 0o022 != 0
        || meta.len() > MAX_STATE_BYTES
    {
        return Err(ReadError::Untrusted);
    }
    let mut text = String::new();
    file.by_ref()
        .take(MAX_STATE_BYTES)
        .read_to_string(&mut text)
        .map_err(|_| ReadError::Malformed)?;
    parse(&text)
}

/// The state `os.athanor.Update1.State` answered: its JSON, or its D-Bus error name (`None`
/// for a local error), and the uid of the connection that sent the reply. Only root's
/// answer is trusted, whatever it says: the service reads the file as root, which is the
/// owner check this process cannot make from inside its user namespace.
///
/// # Errors
/// `Io` when the service did not answer or the bus could not name the sender's uid,
/// `Untrusted` when another user answered, and the service's own verdict otherwise.
pub fn state_reply(
    answer: Result<&str, Option<&str>>,
    sender_uid: Option<u32>,
) -> Result<State, ReadError> {
    let service_error = match answer {
        Err(None) => return Err(ReadError::Io(std::io::ErrorKind::NotConnected)),
        Err(Some(name)) => match name.strip_prefix(ERROR_PREFIX) {
            Some(error) => Some(error),
            // The bus answered for it: not activatable, no reply in time.
            None => return Err(ReadError::Io(std::io::ErrorKind::NotConnected)),
        },
        Ok(_) => None,
    };
    match sender_uid {
        Some(0) => {}
        Some(_) => return Err(ReadError::Untrusted),
        // Not trusted either way; but no one was shown to be another user.
        None => return Err(ReadError::Io(std::io::ErrorKind::NotConnected)),
    }
    match (answer, service_error) {
        (Ok(json), _) => parse(json),
        (_, Some("NoState")) => Err(ReadError::Missing),
        (_, Some("Untrusted")) => Err(ReadError::Untrusted),
        _ => Err(ReadError::Malformed),
    }
}

/// The expiry shown as `postponed-until <time>` (UT13): the first notice plus seven days,
/// only once the lineage's postpone is used.
#[must_use]
pub fn postponed_until(state: &State) -> Option<i64> {
    state
        .postpone
        .as_ref()
        .filter(|postpone| postpone.postponed)
        .map(|postpone| postpone.first_notice_at.saturating_add(POSTPONE_SECS))
}

/// The three badges of SH12.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    /// Verified, the newest version this machine has booted, checked within 14 days.
    Check,
    /// Anything else that is not a refusal.
    Attention,
    /// The last download was refused by the policy.
    Cross,
}

/// The badge for `state` at `now` (seconds since the epoch).
///
/// `older-than-booted` and `held` are not badge states: they are the normal answers on a
/// machine that went back, and that machine is already at `Attention` because it runs an
/// older version than one it has booted.
#[must_use]
pub fn badge(state: &State, now: i64) -> Badge {
    if state.update == UpdateState::Refused {
        return Badge::Cross;
    }
    let newest = state.booted.build_time >= state.newest_booted_build_time;
    let fresh = state
        .last_successful_check
        .is_some_and(|at| now.saturating_sub(at) <= STALE_AFTER_SECS);
    if state.verified.value && newest && fresh {
        Badge::Check
    } else {
        Badge::Attention
    }
}

/// A string of the state file made safe to show: control characters and bidirectional
/// controls removed, at most 128 characters. Set the result as plain text, never markup.
#[must_use]
pub fn display(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        .take(MAX_DISPLAY_CHARS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    const DAY: i64 = 24 * 60 * 60;
    const NOW: i64 = 1_790_000_000;

    fn deployment(build_time: i64) -> Deployment {
        Deployment {
            image: "registry.example/athanor-system:stable".into(),
            digest: format!("sha256:{build_time:064x}"),
            version: "43.20260915.2".into(),
            build_time,
        }
    }

    fn verified_state() -> State {
        State {
            schema: SCHEMA,
            booted: deployment(1000),
            downloaded: None,
            previous: Some(deployment(900)),
            verified: Reason::Signature.into(),
            update: UpdateState::None,
            policy: Policy {
                path: "/etc/containers/policy.json".into(),
                sha256: "ab".repeat(32),
                shipped: true,
            },
            secure_boot: SecureBoot {
                secure_boot: Some(1),
                setup_mode: Some(0),
                mok_sb_state: None,
                lockdown: Some("integrity".into()),
            },
            newest_booted_build_time: 1000,
            last_successful_check: Some(NOW - DAY),
            last_error: ErrorCode::None,
            last_error_host: None,
            automatic_security_updates: true,
            postpone: None,
        }
    }

    fn postponed_state() -> State {
        let postpone = Postpone {
            anchor: Some(format!("sha256:{}", "c".repeat(64))),
            first_notice_at: NOW,
            boots_remaining: 5,
            postponed: true,
        };
        State {
            automatic_security_updates: false,
            postpone: Some(postpone),
            ..verified_state()
        }
    }

    #[test]
    fn verified_newest_and_fresh_is_the_check() {
        assert_eq!(badge(&verified_state(), NOW), Badge::Check);
    }

    #[test]
    fn every_reason_but_signature_is_attention() {
        for reason in [
            Reason::Media,
            Reason::NoSignature,
            Reason::KeyNotInPolicy,
            Reason::PolicyNotInForce,
            Reason::ReferenceOutOfScope,
            Reason::LocalChanges,
            Reason::ChannelAbsent,
            Reason::OriginNotEnforcing,
            Reason::PinnedBuild,
        ] {
            let state = State {
                verified: reason.into(),
                ..verified_state()
            };
            assert_eq!(badge(&state, NOW), Badge::Attention, "{reason:?}");
        }
    }

    #[test]
    fn fourteen_days_is_the_last_fresh_day() {
        let at_limit = State {
            last_successful_check: Some(NOW - STALE_AFTER_SECS),
            ..verified_state()
        };
        assert_eq!(badge(&at_limit, NOW), Badge::Check);
        let past = State {
            last_successful_check: Some(NOW - STALE_AFTER_SECS - 1),
            ..verified_state()
        };
        assert_eq!(badge(&past, NOW), Badge::Attention);
        let never = State {
            last_successful_check: None,
            ..verified_state()
        };
        assert_eq!(badge(&never, NOW), Badge::Attention);
    }

    #[test]
    fn a_machine_that_went_back_is_attention_and_never_a_cross() {
        for update in [UpdateState::Held, UpdateState::OlderThanBooted] {
            let state = State {
                update,
                newest_booted_build_time: 2000,
                ..verified_state()
            };
            assert_eq!(badge(&state, NOW), Badge::Attention);
            // The update state alone does not move the badge.
            assert_eq!(
                badge(
                    &State {
                        update,
                        ..verified_state()
                    },
                    NOW
                ),
                Badge::Check
            );
        }
    }

    #[test]
    fn a_refusal_is_the_cross_whatever_else_holds() {
        assert_eq!(
            badge(
                &State {
                    update: UpdateState::Refused,
                    ..verified_state()
                },
                NOW
            ),
            Badge::Cross
        );
    }

    #[test]
    fn secure_boot_never_moves_the_badge() {
        let off = SecureBoot {
            secure_boot: Some(0),
            setup_mode: Some(1),
            mok_sb_state: Some(1),
            lockdown: Some("none".into()),
        };
        assert!(!off.on());
        assert!(verified_state().secure_boot.on());
        assert_eq!(
            badge(
                &State {
                    secure_boot: off,
                    ..verified_state()
                },
                NOW
            ),
            Badge::Check
        );
    }

    #[test]
    fn the_lists_are_closed_and_the_schema_is_two() {
        let good = serde_json::to_string(&verified_state()).expect("serialize");
        assert_eq!(parse(&good), Ok(verified_state()));
        assert!(good.contains(r#""reason":"signature""#) && good.contains(r#""update":"none""#));
        for (from, to) in [
            (r#""reason":"signature""#, r#""reason":"trusted""#),
            (r#""update":"none""#, r#""update":"ready""#),
            (
                r#""last_error":"none""#,
                r#""last_error":"dns: lookup registry.example""#,
            ),
            (r#""schema":2"#, r#""schema":3"#),
            (r#""schema":2"#, r#""schema":2,"extra":true"#),
            // The two halves of `verified` disagree.
            (r#""reason":"signature""#, r#""reason":"media""#),
        ] {
            assert_eq!(
                parse(&good.replace(from, to)),
                Err(ReadError::Malformed),
                "{to}"
            );
        }
    }

    #[test]
    fn schema_1_is_malformed() {
        let good = serde_json::to_string(&verified_state()).expect("serialize");
        assert_eq!(
            parse(&good.replace(r#""schema":2"#, r#""schema":1"#)),
            Err(ReadError::Malformed)
        );
        let schema_1 = good
            .replace(r#""schema":2"#, r#""schema":1"#)
            .replace(r#","automatic_security_updates":true,"postpone":null"#, "");
        assert!(
            !schema_1.contains("postpone"),
            "the schema 1 document lacks both fields"
        );
        assert_eq!(parse(&schema_1), Err(ReadError::Malformed));
    }

    #[test]
    fn schema_2_round_trips() {
        for state in [verified_state(), postponed_state()] {
            let text = serde_json::to_string(&state).expect("serialize");
            assert_eq!(parse(&text), Ok(state));
        }
        let text = serde_json::to_string(&postponed_state()).expect("serialize");
        assert!(
            text.contains(r#""automatic_security_updates":false"#)
                && text.contains(r#""postpone":{"anchor":"sha256:"#),
            "{text}"
        );
        let unanchored = State {
            postpone: Some(Postpone {
                anchor: None,
                ..postponed_state().postpone.expect("postpone")
            }),
            ..postponed_state()
        };
        assert!(serde_json::to_string(&unanchored)
            .expect("serialize")
            .contains(r#""anchor":null"#));
        assert_eq!(
            parse(&serde_json::to_string(&unanchored).expect("serialize")),
            Ok(unanchored)
        );
    }

    #[test]
    fn the_two_fields_of_schema_2_are_required() {
        let good = serde_json::to_string(&verified_state()).expect("serialize");
        for field in [
            r#","automatic_security_updates":true"#,
            r#","postpone":null"#,
        ] {
            assert!(good.contains(field), "{field}");
            assert_eq!(
                parse(&good.replace(field, "")),
                Err(ReadError::Malformed),
                "without {field}"
            );
        }
    }

    #[test]
    fn boots_remaining_above_seven_is_malformed() {
        let good = serde_json::to_string(&postponed_state()).expect("serialize");
        assert!(good.contains(r#""boots_remaining":5"#));
        assert!(parse(&good.replace(r#""boots_remaining":5"#, r#""boots_remaining":7"#)).is_ok());
        assert!(parse(&good.replace(r#""boots_remaining":5"#, r#""boots_remaining":0"#)).is_ok());
        for bad in [
            r#""boots_remaining":8"#,
            r#""boots_remaining":-1"#,
            r#""boots_remaining":null"#,
            r#""boots_remaining":4294967296"#,
        ] {
            assert_eq!(
                parse(&good.replace(r#""boots_remaining":5"#, bad)),
                Err(ReadError::Malformed),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_first_notice_outside_the_clock_range_is_malformed() {
        let good = serde_json::to_string(&postponed_state()).expect("serialize");
        let at = format!(r#""first_notice_at":{NOW}"#);
        assert!(good.contains(&at));
        assert!(
            parse(&good.replace(&at, r#""first_notice_at":0"#)).is_ok(),
            "a clock reset to 1970 is a real reading"
        );
        for bad in [
            r#""first_notice_at":-1"#.to_owned(),
            format!(r#""first_notice_at":{}"#, i64::MAX),
            r#""first_notice_at":null"#.to_owned(),
            r#""first_notice_at":1e30"#.to_owned(),
        ] {
            assert_eq!(
                parse(&good.replace(&at, &bad)),
                Err(ReadError::Malformed),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_duplicate_key_is_malformed() {
        let state = postponed_state();
        let good = serde_json::to_string(&state).expect("serialize");
        let automatic = format!(
            r#""automatic_security_updates":{}"#,
            state.automatic_security_updates
        );
        for (from, to) in [
            (
                r#""postponed":true"#.to_owned(),
                r#""postponed":true,"postponed":false"#.to_owned(),
            ),
            (automatic.clone(), format!("{automatic},{automatic}")),
            (
                r#""schema":2"#.to_owned(),
                r#""schema":2,"schema":2"#.to_owned(),
            ),
        ] {
            assert!(good.contains(&from), "{from}");
            assert_eq!(
                parse(&good.replace(&from, &to)),
                Err(ReadError::Malformed),
                "{to}"
            );
        }
    }

    #[test]
    fn an_unknown_postpone_field_is_malformed() {
        let good = serde_json::to_string(&postponed_state()).expect("serialize");
        for (from, to) in [
            (r#""postponed":true"#, r#""postponed":true,"until":1"#),
            (r#""postponed":true"#, r#""postponed":"yes""#),
            (
                r#""automatic_security_updates":false"#,
                r#""automatic_security_updates":"off""#,
            ),
            (r#""postpone":{"#, r#""postpone":[{"#),
        ] {
            assert!(good.contains(from), "{from}");
            assert_eq!(
                parse(&good.replace(from, to)),
                Err(ReadError::Malformed),
                "{to}"
            );
        }
    }

    #[test]
    fn postponed_until_is_first_notice_plus_seven_days() {
        let postpone = Postpone {
            anchor: None,
            first_notice_at: 1_790_000_000,
            boots_remaining: POSTPONE_BOOTS,
            postponed: true,
        };
        let state = State {
            postpone: Some(postpone.clone()),
            ..verified_state()
        };
        assert_eq!(postponed_until(&state), Some(1_790_604_800));
        let open = State {
            postpone: Some(Postpone {
                postponed: false,
                ..postpone
            }),
            ..verified_state()
        };
        assert_eq!(postponed_until(&open), None);
        assert_eq!(postponed_until(&verified_state()), None);
        assert_eq!(POSTPONE_SECS, 604_800);
    }

    #[test]
    fn a_text_larger_than_a_state_file_can_be_is_untrusted() {
        let good = serde_json::to_string(&verified_state()).expect("serialize");
        let cap = usize::try_from(MAX_STATE_BYTES).expect("64 KiB");
        let padded = |len: usize| good.clone() + &" ".repeat(len - good.len());
        assert_eq!(
            parse(&padded(cap + 1)),
            Err(ReadError::Untrusted),
            "a reply over D-Bus is capped as the file is"
        );
        assert_eq!(parse(&padded(cap)), Ok(verified_state()));
    }

    #[test]
    fn will_apply_at_next_shutdown_is_spelled_as_the_spec_spells_it() {
        let text = serde_json::to_string(&UpdateState::WillApplyAtNextShutdown).expect("serialize");
        assert_eq!(text, r#""will-apply-at-next-shutdown""#);
        assert_eq!(
            serde_json::to_string(&UpdateState::OlderThanBooted).expect("serialize"),
            r#""older-than-booted""#
        );
        assert_eq!(
            serde_json::to_string(&UpdateState::NoRecentPromotion).expect("serialize"),
            r#""no-recent-promotion""#
        );
        assert_eq!(
            serde_json::to_string(&Reason::ReferenceOutOfScope).expect("serialize"),
            r#""reference-out-of-scope""#
        );
        assert_eq!(
            serde_json::to_string(&Reason::LocalChanges).expect("serialize"),
            r#""local-changes""#
        );
        assert_eq!(
            serde_json::to_string(&Reason::ChannelAbsent).expect("serialize"),
            r#""channel-absent""#
        );
        assert_eq!(
            serde_json::to_string(&Reason::OriginNotEnforcing).expect("serialize"),
            r#""origin-not-enforcing""#
        );
        assert_eq!(
            serde_json::to_string(&Reason::PinnedBuild).expect("serialize"),
            r#""pinned-build""#
        );
    }

    #[test]
    fn no_recent_promotion_is_a_notice_and_keeps_the_check_badge() {
        let state = State {
            update: UpdateState::NoRecentPromotion,
            ..verified_state()
        };
        assert_eq!(badge(&state, NOW), Badge::Check);
        let json = serde_json::to_string(&state).expect("serialize");
        assert_eq!(parse(&json), Ok(state));
    }

    fn scratch(test: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("athanor-trust-state-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch directory");
        dir
    }

    #[test]
    fn the_reader_refuses_a_link_a_foreign_owner_and_a_writable_file() {
        let dir = scratch("reader");
        let me = std::fs::metadata(&dir).expect("metadata").uid();
        let file = dir.join("state.json");
        std::fs::write(
            &file,
            serde_json::to_string(&verified_state()).expect("serialize"),
        )
        .expect("write");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("chmod");

        assert_eq!(read_owned_by(&file, me), Ok(verified_state()));
        assert_eq!(read_owned_by(&file, me + 1), Err(ReadError::Untrusted));
        assert_eq!(
            read_owned_by(&dir.join("absent.json"), me),
            Err(ReadError::Missing)
        );

        let link = dir.join("link.json");
        std::os::unix::fs::symlink(&file, &link).expect("symlink");
        assert_eq!(read_owned_by(&link, me), Err(ReadError::Untrusted));

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).expect("chmod");
        assert_eq!(read_owned_by(&file, me), Err(ReadError::Untrusted));
        std::fs::remove_dir_all(dir).expect("cleanup");
    }

    #[test]
    fn a_state_reply_is_trusted_only_from_root() {
        let json = serde_json::to_string(&verified_state()).expect("serialisable");
        let json = json.as_str();
        assert_eq!(state_reply(Ok(json), Some(0)), Ok(verified_state()));
        assert_eq!(
            state_reply(Ok(json), Some(1000)),
            Err(ReadError::Untrusted),
            "another user owns the name"
        );
        assert_eq!(
            state_reply(Ok(json), None),
            Err(ReadError::Io(std::io::ErrorKind::NotConnected)),
            "the bus could not say who answered: not trusted, and asked again"
        );
        assert_eq!(state_reply(Ok("{}"), Some(0)), Err(ReadError::Malformed));
        assert_eq!(
            state_reply(Ok(""), Some(0)),
            Err(ReadError::Malformed),
            "a reply that is not one string"
        );
    }

    #[test]
    fn every_state_error_has_its_row() {
        for (name, read) in [
            ("os.athanor.Update1.Error.NoState", Err(ReadError::Missing)),
            (
                "os.athanor.Update1.Error.Untrusted",
                Err(ReadError::Untrusted),
            ),
            (
                "os.athanor.Update1.Error.Unreadable",
                Err(ReadError::Malformed),
            ),
            (
                "os.athanor.Update1.Error.SomethingNew",
                Err(ReadError::Malformed),
            ),
        ] {
            assert_eq!(state_reply(Err(Some(name)), Some(0)), read, "{name}");
            assert_eq!(
                state_reply(Err(Some(name)), Some(1000)),
                Err(ReadError::Untrusted),
                "{name} from another user"
            );
        }
        for name in [
            Some("org.freedesktop.DBus.Error.ServiceUnknown"),
            Some("org.freedesktop.DBus.Error.NoReply"),
            None,
        ] {
            assert!(
                matches!(state_reply(Err(name), None), Err(ReadError::Io(_))),
                "{name:?}: the service did not answer"
            );
        }
    }

    #[test]
    fn display_strips_controls_and_bidi_and_truncates() {
        assert_eq!(display("43.2026\u{202E}0915\n.2\u{2066}"), "43.20260915.2");
        assert_eq!(display(&"x".repeat(500)).chars().count(), 128);
    }
}
