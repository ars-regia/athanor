//! The output configuration kept across a restart (doc_own_stack.md OS14, ADR-0159): after each
//! configuration a client applies, the compositor writes the last applied configuration of the
//! set of outputs then plugged in to `$XDG_STATE_HOME/athanor-sulphur/outputs`, mode 0600,
//! replaced by a rename; it reads the file at start and whenever the set of outputs changes, and
//! applies the record of the set it finds, as a client's configuration is applied, whole or not
//! at all. The greeter's mode neither reads nor writes it (OS21): `lib.rs` starts this module
//! only in the session's plan.
//!
//! A set is keyed by the identities of its monitors: an EDID's make, model and serial, or the
//! connector's name for a monitor whose EDID could not be read, a kind of its own that never
//! equals an EDID's. Identical monitors, which share make, model and serial, are told apart by
//! the order of their connectors' names. A record is refused whole, logged, and changes nothing
//! when it names a mode a monitor does not list (a custom mode of refresh 0 at the size of the
//! current mode aside, as OS14 takes it), a position beyond 2^24 pixels of the origin, or no
//! enabled head; the whole file is when it is larger than 64 KiB or does not parse. The next
//! configuration stored sets a refused file aside, as `outputs.refused`, or with a number after it
//! when there is one already; one of a newer version, or one that cannot be read now, is never
//! written over.
//!
//! When no plugged-in output is left shown, the one shown unplugged and the others turned off,
//! the first that takes it is shown, and nothing of that is written: the record of the set that
//! had it turned off holds again when that set returns.

use crate::output_management::{Change, Plan, Sent, REACH};
use crate::state::State;
use crate::xkb_config::{read, Refused};
use smithay::output::{Mode, Output};
use smithay::reexports::wayland_protocols_wlr::output_management::v1::server::zwlr_output_head_v1::AdaptiveSyncState;
use smithay::reexports::wayland_server::protocol::wl_output;
use std::fmt;
use std::path::{Path, PathBuf};
use toml::{Table, Value};

/// The file, under the state root.
const RELATIVE: &str = "athanor-sulphur/outputs";

/// The largest file written and read (`xkb_config::read` refuses a larger one).
const LIMIT: usize = 64 * 1024;

/// The format's version, the file's first key. A change that adds a key raises it, so that an
/// older compositor keeps the file instead of setting it aside.
const VERSION: i64 = 1;

/// Marks an output whose identity was read from its monitor's EDID; one without it is known by
/// its connector's name.
pub(crate) struct EdidRead;

/// A monitor as a record names it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Identity {
    /// The EDID's manufacturer, product and serial, as wlr-output-management reports them.
    Edid {
        make: String,
        model: String,
        serial: String,
    },
    /// A monitor with no EDID read: its connector's name.
    Connector(String),
}

impl Identity {
    /// The identity of `output`.
    pub fn of(output: &Output) -> Self {
        if output.user_data().get::<EdidRead>().is_none() {
            return Self::Connector(output.name());
        }
        let physical = output.physical_properties();
        Self::Edid {
            make: physical.make,
            model: physical.model,
            serial: physical.serial_number,
        }
    }
}

impl From<athanor_edid::Identity> for Identity {
    fn from(read: athanor_edid::Identity) -> Self {
        Self::Edid {
            make: read.make,
            model: read.model,
            serial: read.serial,
        }
    }
}

/// One head of a record: what a configuration sets.
#[derive(Clone, Debug, PartialEq)]
pub struct Head {
    pub identity: Identity,
    pub enabled: bool,
    pub mode: Mode,
    pub position: (i32, i32),
    pub scale: f64,
    pub transform: wl_output::Transform,
    pub adaptive_sync: bool,
}

/// The record of one set of outputs: its heads sorted by identity, and identical monitors by
/// the order of their connectors' names.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub heads: Vec<Head>,
}

impl Record {
    /// The set's key: the sorted multiset of its monitors' identities.
    pub fn key(&self) -> Vec<&Identity> {
        self.heads.iter().map(|head| &head.identity).collect()
    }
}

/// Why a file or a record is not applied.
#[derive(Debug)]
pub enum Refusal {
    /// The file could not be read, or is too large (`xkb_config::read`).
    Read(Refused),
    /// The file is no TOML.
    Syntax(String),
    /// The file is of this version, newer than `VERSION`.
    Version(i64),
    /// The file is TOML but not a file of records, for this reason.
    Format(String),
    /// A head names a mode its monitor does not list.
    Mode(String),
    /// A head lies beyond 2^24 pixels of the origin.
    Position(String),
    /// No head is enabled.
    NoneEnabled,
    /// The outputs cannot take what a head asks: a scale, a transform or adaptive sync.
    Refused(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(reason) => write!(f, "{reason}"),
            Self::Syntax(reason) => write!(f, "not TOML: {reason}"),
            Self::Version(version) => write!(f, "of version {version}, newer than {VERSION}"),
            Self::Format(reason) => write!(f, "not a file of output records: {reason}"),
            Self::Mode(output) => write!(f, "{output} does not list the recorded mode"),
            Self::Position(output) => write!(f, "{output} lies beyond 2^24 pixels of the origin"),
            Self::NoneEnabled => write!(f, "no output is enabled"),
            Self::Refused(output) => write!(f, "{output} cannot take the recorded configuration"),
        }
    }
}

/// `$XDG_STATE_HOME` when it is absolute, else `.local/state` in the home directory
/// (`screen_filter::filter_path`).
fn path() -> Option<PathBuf> {
    let root = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .or_else(|| {
            #[allow(deprecated)]
            let home = std::env::home_dir()?;
            Some(home.join(".local/state"))
        })?;
    Some(root.join(RELATIVE))
}

/// The heads of `outputs`, in the order of a record: by identity, then by connector's name.
pub fn heads_of(outputs: &[(Output, Sent)]) -> Vec<(Output, Sent, Identity)> {
    let mut heads: Vec<_> = outputs
        .iter()
        .map(|(output, now)| (output.clone(), *now, Identity::of(output)))
        .collect();
    heads.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.name().cmp(&b.0.name())));
    heads
}

/// The record of `outputs` as they are now.
pub fn record_of(outputs: &[(Output, Sent)]) -> Record {
    let heads = heads_of(outputs)
        .into_iter()
        .map(|(_, now, identity)| Head {
            identity,
            enabled: now.enabled,
            mode: now.mode.unwrap_or(Mode {
                size: (0, 0).into(),
                refresh: 0,
            }),
            position: (now.position.x, now.position.y),
            scale: now.scale,
            transform: now.transform,
            adaptive_sync: now.adaptive_sync,
        })
        .collect();
    Record { heads }
}

/// The file's text for `records`, the most recent first. Identities are the monitors' own
/// bytes, so the TOML writer quotes them.
pub fn text_of(records: &[Record]) -> String {
    let sets = records
        .iter()
        .map(|record| {
            let heads = record
                .heads
                .iter()
                .map(head_table)
                .map(Value::Table)
                .collect();
            let mut set = Table::new();
            set.insert("head".into(), Value::Array(heads));
            Value::Table(set)
        })
        .collect();
    let mut root = Table::new();
    root.insert("version".into(), Value::Integer(VERSION));
    root.insert("set".into(), Value::Array(sets));
    root.to_string()
}

fn head_table(head: &Head) -> Table {
    let mut table = Table::new();
    let mut put = |key: &str, value: Value| {
        table.insert(key.into(), value);
    };
    match &head.identity {
        Identity::Edid {
            make,
            model,
            serial,
        } => {
            put("make", Value::String(make.clone()));
            put("model", Value::String(model.clone()));
            put("serial", Value::String(serial.clone()));
        }
        Identity::Connector(name) => put("connector", Value::String(name.clone())),
    }
    let int = |n: i32| Value::Integer(i64::from(n));
    put("enabled", Value::Boolean(head.enabled));
    put(
        "mode",
        Value::Array(vec![
            int(head.mode.size.w),
            int(head.mode.size.h),
            int(head.mode.refresh),
        ]),
    );
    put(
        "position",
        Value::Array(vec![int(head.position.0), int(head.position.1)]),
    );
    put("scale", Value::Float(head.scale));
    put(
        "transform",
        Value::Integer(i64::from(u32::from(head.transform))),
    );
    put("adaptive-sync", Value::Boolean(head.adaptive_sync));
    table
}

/// The records of the file's `text`, the most recent first. Anything but what `text_of` writes
/// refuses the whole file: an unknown key, a value of another type, an integer beyond `i32`, a
/// scale that is not a finite number, heads out of a record's order, or two records of one set.
pub fn parse(text: &str) -> Result<Vec<Record>, Refusal> {
    if text.len() > LIMIT {
        return Err(Refusal::Read(Refused::TooLarge));
    }
    let root: Table = text
        .parse()
        .map_err(|error: toml::de::Error| Refusal::Syntax(error.message().to_owned()))?;
    let format = |reason: &str| Refusal::Format(reason.to_owned());
    // The version first: a newer one may have keys this one does not know.
    match root.get("version").and_then(Value::as_integer) {
        Some(VERSION) => {}
        Some(newer) if newer > VERSION => return Err(Refusal::Version(newer)),
        _ => return Err(format("no version 1")),
    }
    only(&root, &["version", "set"])?;
    let sets = match root.get("set") {
        None => return Ok(Vec::new()),
        Some(Value::Array(sets)) => sets,
        Some(_) => return Err(format("set is not an array of tables")),
    };
    let mut records: Vec<Record> = Vec::with_capacity(sets.len());
    for set in sets {
        let set = set
            .as_table()
            .ok_or_else(|| format("a set is not a table"))?;
        only(set, &["head"])?;
        let heads = set
            .get("head")
            .and_then(Value::as_array)
            .ok_or_else(|| format("a set has no head array"))?;
        let heads = heads
            .iter()
            .map(|head| {
                head.as_table()
                    .ok_or_else(|| format("a head is not a table"))
            })
            .map(|head| head.and_then(parse_head))
            .collect::<Result<Vec<_>, _>>()?;
        if heads.is_empty() {
            return Err(format("a set has no head"));
        }
        if heads
            .windows(2)
            .any(|pair| matches!(pair, [a, b] if a.identity > b.identity))
        {
            return Err(format("the heads of a set are out of order"));
        }
        let record = Record { heads };
        if records.iter().any(|seen| seen.key() == record.key()) {
            return Err(format("two records of one set"));
        }
        records.push(record);
    }
    Ok(records)
}

/// Refuses a table with a key not among `keys`.
fn only(table: &Table, keys: &[&str]) -> Result<(), Refusal> {
    match table.keys().find(|key| !keys.contains(&key.as_str())) {
        Some(key) => Err(Refusal::Format(format!("unknown key {key}"))),
        None => Ok(()),
    }
}

fn parse_head(table: &Table) -> Result<Head, Refusal> {
    let format = |reason: &str| Refusal::Format(reason.to_owned());
    let edid = table.contains_key("make");
    let identity_keys: &[&str] = if edid {
        &["make", "model", "serial"]
    } else {
        &["connector"]
    };
    let mut keys = vec![
        "enabled",
        "mode",
        "position",
        "scale",
        "transform",
        "adaptive-sync",
    ];
    keys.extend_from_slice(identity_keys);
    only(table, &keys)?;
    let text = |key: &str| {
        table
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| Refusal::Format(format!("no text {key}")))
    };
    let identity = if edid {
        Identity::Edid {
            make: text("make")?,
            model: text("model")?,
            serial: text("serial")?,
        }
    } else {
        Identity::Connector(text("connector")?)
    };
    let boolean = |key: &str| {
        table
            .get(key)
            .and_then(Value::as_bool)
            .ok_or_else(|| Refusal::Format(format!("no boolean {key}")))
    };
    let [width, height, refresh] = integers::<3>(table, "mode")?;
    let [x, y] = integers::<2>(table, "position")?;
    let scale = table
        .get("scale")
        .and_then(Value::as_float)
        .filter(|scale| scale.is_finite())
        .ok_or_else(|| format("no finite scale"))?;
    let transform = table
        .get("transform")
        .and_then(Value::as_integer)
        .and_then(|n| u32::try_from(n).ok())
        .and_then(|n| wl_output::Transform::try_from(n).ok())
        .ok_or_else(|| format("no transform"))?;
    Ok(Head {
        identity,
        enabled: boolean("enabled")?,
        mode: Mode {
            size: (width, height).into(),
            refresh,
        },
        position: (x, y),
        scale,
        transform,
        adaptive_sync: boolean("adaptive-sync")?,
    })
}

/// The array `key` of `N` integers, each within `i32`.
fn integers<const N: usize>(table: &Table, key: &str) -> Result<[i32; N], Refusal> {
    let refused = || Refusal::Format(format!("{key} is not {N} integers within i32"));
    let values = table
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(refused)?;
    let numbers = values
        .iter()
        .map(|value| value.as_integer().and_then(|n| i32::try_from(n).ok()))
        .collect::<Option<Vec<i32>>>()
        .ok_or_else(refused)?;
    numbers.try_into().map_err(|_| refused())
}

/// What `record` asks of `outputs` (`heads_of` order), checked as a client's configuration is:
/// a plan per output, or the reason the record is refused whole.
pub fn plans(record: &Record, outputs: &[(Output, Sent, Identity)]) -> Result<Vec<Plan>, Refusal> {
    if !record.heads.iter().any(|head| head.enabled) {
        return Err(Refusal::NoneEnabled);
    }
    let reach = -REACH..=REACH;
    let mut plans = Vec::with_capacity(outputs.len());
    for ((output, now, _), head) in outputs.iter().zip(&record.heads) {
        if !head.enabled {
            plans.push(Plan::new(output.clone(), *now, None));
            continue;
        }
        let (x, y) = head.position;
        if !reach.contains(&x) || !reach.contains(&y) {
            return Err(Refusal::Position(output.name()));
        }
        let listed = output.modes().contains(&head.mode);
        let custom = head.mode.refresh == 0 && now.mode.is_some_and(|m| m.size == head.mode.size);
        if !listed && !custom {
            return Err(Refusal::Mode(output.name()));
        }
        let change = Change::recorded(
            head.mode,
            (x, y).into(),
            head.transform,
            head.scale,
            if head.adaptive_sync {
                AdaptiveSyncState::Enabled
            } else {
                AdaptiveSyncState::Disabled
            },
        );
        let wanted = change
            .wanted(output, *now)
            .ok_or_else(|| Refusal::Refused(output.name()))?;
        plans.push(Plan::new(output.clone(), *now, Some(wanted)));
    }
    Ok(plans)
}

/// Where the records are kept, and the set they were last looked up for.
#[derive(Default)]
pub struct Store {
    /// None until `start`, and in the greeter's mode, which never starts it.
    pub(crate) path: Option<PathBuf>,
    /// The key of the set of outputs last seen, so that only a change of it reads the file.
    pub(crate) set: Option<Vec<Identity>>,
    /// The record each set had when the set of outputs last changed away from it, for this
    /// session only and never written: a set the file has no record of takes back its positions,
    /// and only those, when it returns (OS14, #2156).
    pub(crate) session: Vec<Record>,
    /// The records that could not be written, which hold for this session as the file's do, and
    /// before them, being later.
    pub(crate) unwritten: Vec<Record>,
}

/// Which of `kept`, the monitors whose workspaces are away, each with its connector's name, the
/// monitor `identity` on `connector` is: one of the same identity on the same connector, else the
/// first of the same identity. A monitor with no EDID is known by its connector (`Identity`), so
/// another monitor's EDID on that connector is never it.
pub fn returning(
    kept: &[(&Identity, &str)],
    identity: &Identity,
    connector: &str,
) -> Option<usize> {
    let same = |(kept, _): &&(&Identity, &str)| *kept == identity;
    kept.iter()
        .position(|key| same(&key) && key.1 == connector)
        .or_else(|| kept.iter().position(|key| same(&key)))
}

/// Names the file and applies its record of the outputs plugged in. A missing state root keeps
/// the defaults, logged.
pub fn start(state: &mut State) {
    match path() {
        Some(path) => {
            state.output_management.store.path = Some(path);
            state.restore_outputs();
        }
        None => {
            tracing::warn!("no state root: the output configuration is neither read nor stored")
        }
    }
}

/// The records of the file at `path`: none when it does not exist.
fn load(path: &Path) -> Result<Vec<Record>, Refusal> {
    match read(path).map_err(Refusal::Read)? {
        Some(text) => parse(&text),
        None => Ok(Vec::new()),
    }
}

/// `records` with `record` first, in place of the earlier record of its set, and the oldest
/// left out until the text fits the limit, so that the file is never one its reader refuses.
pub fn kept(mut records: Vec<Record>, record: Record) -> String {
    records.retain(|seen| seen.key() != record.key());
    records.insert(0, record);
    loop {
        let text = text_of(&records);
        if text.len() <= LIMIT || records.len() <= 1 {
            return text;
        }
        records.pop();
    }
}

/// The records to keep beside the one about to be written at `path`. A refused file is set aside
/// first, so that nothing it holds is lost; one of a newer version, or one that cannot be read
/// now, may be sound: the refusal is returned and the file stays.
fn records_to_keep(path: &Path) -> Result<Vec<Record>, Refusal> {
    match load(path) {
        Err(Refusal::Read(Refused::Read(error)))
            if error.kind() != std::io::ErrorKind::InvalidData =>
        {
            Err(Refusal::Read(Refused::Read(error)))
        }
        Err(Refusal::Version(version)) => Err(Refusal::Version(version)),
        Err(reason) => {
            // The first name free: a file set aside earlier is kept too.
            let numbered = (2..).map(|number: u64| format!("refused-{number}"));
            let aside = std::iter::once("refused".to_owned())
                .chain(numbered)
                .map(|extension| path.with_extension(extension))
                .find(|aside| !aside.exists())
                .unwrap_or_else(|| path.with_extension("refused"));
            // No state is written: the refused file changes name, for good before the new one.
            // nosemgrep: state-write-outside-atomic
            std::fs::rename(path, &aside)
                .and_then(|()| match path.parent() {
                    Some(dir) => athanor_unit::atomic::sync_dir(dir),
                    None => Ok(()),
                })
                .map_err(|error| Refusal::Read(Refused::Read(error)))?;
            tracing::warn!(?path, %reason, ?aside, "the refused output records are set aside");
            Ok(Vec::new())
        }
        records => records,
    }
}

impl State {
    /// Keeps the arrangement of the outputs as they are now as the session's record of their set,
    /// before the set changes (`remove_output`, `map_output`), so that the set takes it back when
    /// it returns. Not in the greeter's mode, nor while a configuration is applied, whose steps
    /// change the set one output at a time.
    pub fn remember_outputs(&mut self) {
        if self.output_management.store.path.is_none() || self.output_management.applying {
            return;
        }
        let heads = self.heads();
        if heads.is_empty() {
            return;
        }
        let record = record_of(&heads);
        let session = &mut self.output_management.store.session;
        session.retain(|kept| kept.key() != record.key());
        session.push(record);
    }

    /// The set of outputs plugged in changed, or the compositor started: the file's record of
    /// the new set is applied, whole or not at all, else the positions the set last had in this
    /// session (`remember_outputs`), each output keeping its mode, scale, turn and state, and only
    /// while those are the ones the positions were taken under. A set with neither keeps what it
    /// has. Whatever came of it, one output is shown when any is plugged in.
    pub fn restore_outputs(&mut self) {
        self.apply_record_of_set();
        if self.space.outputs().next().is_none() {
            self.show_an_output();
        }
    }

    /// Shows the first plugged-in output that takes it, in a record's order, with the mode, scale
    /// and turn it has, or else its preferred mode; the file keeps what it says of the set.
    fn show_an_output(&mut self) {
        let outputs = heads_of(&self.heads());
        let tries = outputs
            .iter()
            .enumerate()
            .flat_map(|(index, (output, now, _))| {
                let preferred = output
                    .preferred_mode()
                    .filter(|mode| now.mode != Some(*mode));
                [now.mode, preferred]
                    .into_iter()
                    .flatten()
                    .map(move |mode| (index, output, mode))
            });
        for (index, output, mode) in tries {
            let mut record = record_of(&self.heads());
            if let Some(head) = record.heads.get_mut(index) {
                head.enabled = true;
                head.mode = mode;
            }
            let applied = plans(&record, &outputs)
                .and_then(|plans| self.apply_recorded(&plans).map_err(Refusal::Refused));
            let output = output.name();
            match applied {
                Ok(()) => {
                    tracing::info!(%output, "shown again: no other output was");
                    return;
                }
                Err(reason) => {
                    tracing::warn!(
                        %output, ?mode, %reason, "no output is shown, and this one stays off"
                    )
                }
            }
        }
    }

    /// `restore_outputs` but for its last step.
    fn apply_record_of_set(&mut self) {
        let Some(path) = self.output_management.store.path.clone() else {
            return;
        };
        let outputs = heads_of(&self.heads());
        let key: Vec<Identity> = outputs.iter().map(|(_, _, id)| id.clone()).collect();
        if outputs.is_empty() {
            // Nothing plugged in: the next set, the same monitors plugged in again included, is
            // looked up afresh.
            self.output_management.store.set = None;
            return;
        }
        if self.output_management.store.set.as_ref() == Some(&key) {
            return;
        }
        self.output_management.store.set = Some(key.clone());
        let records = match load(&path) {
            Ok(records) => records,
            Err(reason) => {
                tracing::warn!(?path, %reason, "the output records are refused");
                Vec::new()
            }
        };
        let of_set = |record: &&Record| record.key().into_iter().eq(key.iter());
        let unwritten = &self.output_management.store.unwritten;
        let (planned, source) = match unwritten.iter().chain(&records).find(of_set) {
            Some(record) => (plans(record, &outputs), "the output record of this set"),
            None => match self.output_management.store.session.iter().find(of_set) {
                Some(record) => {
                    // Positions only: a mode, scale or turn set since stays as it is now.
                    let mut now = record_of(&self.heads());
                    // Logical positions hold only under the modes, scales and turns they were
                    // taken with: stale, they would open a gap or overlap two outputs.
                    let current = now.heads.iter().zip(&record.heads).all(|(head, kept)| {
                        head.mode == kept.mode
                            && head.scale == kept.scale
                            && head.transform == kept.transform
                    });
                    if !current {
                        tracing::info!(
                            ?path,
                            "the session's arrangement of this set is stale: the outputs stay"
                        );
                        return;
                    }
                    for (head, kept) in now.heads.iter_mut().zip(&record.heads) {
                        head.position = kept.position;
                    }
                    (
                        plans(&now, &outputs),
                        "the session's arrangement of this set",
                    )
                }
                None => {
                    tracing::info!(?path, "no output record of this set: the defaults stay");
                    return;
                }
            },
        };
        let applied =
            planned.and_then(|plans| self.apply_recorded(&plans).map_err(Refusal::Refused));
        match applied {
            Ok(()) => tracing::info!(?path, "{source} is applied"),
            Err(reason) => {
                tracing::warn!(?path, %reason, "{source} is refused: nothing changes");
            }
        }
    }

    /// Writes the outputs as they are now as the record of their set, after a client's
    /// configuration was applied. A write that fails is logged, and the record then holds for this
    /// session: a set that leaves and returns takes it back.
    pub fn store_outputs(&mut self) {
        let Some(path) = self.output_management.store.path.clone() else {
            return;
        };
        let record = record_of(&self.heads());
        let records = records_to_keep(&path).map_err(|reason| reason.to_string());
        let written = records.and_then(|records| {
            path.parent()
                .ok_or_else(|| std::io::Error::other("no directory"))
                .and_then(std::fs::create_dir_all)
                .and_then(|()| {
                    let text = kept(records, record.clone());
                    athanor_unit::atomic::write_atomically_mode(&path, &text, 0o600)
                })
                .map_err(|error| error.to_string())
        });
        let unwritten = &mut self.output_management.store.unwritten;
        unwritten.retain(|seen| seen.key() != record.key());
        match written {
            Ok(()) => tracing::info!(?path, "the output configuration is stored"),
            Err(reason) => {
                tracing::warn!(
                    ?path, %reason,
                    "the output configuration is not stored and holds for this session"
                );
                unwritten.push(record);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::output::PhysicalProperties;
    use smithay::output::Subpixel;
    use smithay::utils::Point;

    fn mode(w: i32, h: i32, refresh: i32) -> Mode {
        Mode {
            size: (w, h).into(),
            refresh,
        }
    }

    /// An output on `connector`, with an EDID identity unless `serial` is `None`, offering
    /// 1920x1080@60 and 1280x720@60, in the first.
    fn output(connector: &str, serial: Option<&str>) -> Output {
        let output = Output::new(
            connector.into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "DEL".into(),
                model: "U2720Q".into(),
                serial_number: serial.unwrap_or_default().into(),
            },
        );
        if serial.is_some() {
            output.user_data().insert_if_missing(|| EdidRead);
        }
        output.add_mode(mode(1920, 1080, 60_000));
        output.add_mode(mode(1280, 720, 60_000));
        output.change_current_state(Some(mode(1920, 1080, 60_000)), None, None, None);
        output
    }

    fn sent(enabled: bool) -> Sent {
        Sent {
            enabled,
            mode: Some(mode(1920, 1080, 60_000)),
            position: Point::from((0, 0)),
            transform: wl_output::Transform::Normal,
            scale: 1.0,
            adaptive_sync: false,
        }
    }

    fn edid(serial: &str) -> Identity {
        Identity::Edid {
            make: "DEL".into(),
            model: "U2720Q".into(),
            serial: serial.into(),
        }
    }

    fn head(identity: Identity) -> Head {
        Head {
            identity,
            enabled: true,
            mode: mode(1280, 720, 60_000),
            position: (1920, 0),
            scale: 1.5,
            transform: wl_output::Transform::_90,
            adaptive_sync: false,
        }
    }

    /// A monitor without an EDID is known by its connector, a kind no EDID equals; identical
    /// monitors are told apart by the order of their connectors' names.
    #[test]
    fn the_key_is_the_sorted_identities_with_connector_order_breaking_ties() {
        let outputs = [
            (output("DP-2", Some("0")), sent(true)),
            (output("eDP-1", None), sent(true)),
            (output("DP-1", Some("0")), sent(true)),
        ];
        let heads = heads_of(&outputs);
        let order: Vec<_> = heads
            .iter()
            .map(|(o, _, id)| (o.name(), id.clone()))
            .collect();
        assert_eq!(
            order,
            [
                ("DP-1".to_owned(), edid("0")),
                ("DP-2".to_owned(), edid("0")),
                ("eDP-1".to_owned(), Identity::Connector("eDP-1".into())),
            ]
        );
        let no_edid = Identity::Connector("DEL".into());
        assert_ne!(no_edid, edid(""), "the kinds never compare equal");
    }

    /// A monitor that comes back on another connector is still itself (#2156).
    #[test]
    fn a_returning_monitor_is_known_by_its_edid_on_any_connector() {
        let kept = [(&edid("7"), "DP-1")];
        assert_eq!(returning(&kept, &edid("7"), "DP-2"), Some(0));
        assert_eq!(returning(&kept, &edid("8"), "DP-1"), None, "another serial");
    }

    /// Of identical monitors (serial 0), the one on the same connector is it.
    #[test]
    fn a_returning_monitor_among_identical_ones_is_the_one_on_its_connector() {
        let (first, second) = (edid("0"), edid("0"));
        let kept = [(&first, "DP-1"), (&second, "DP-2")];
        assert_eq!(returning(&kept, &edid("0"), "DP-2"), Some(1));
        assert_eq!(
            returning(&kept, &edid("0"), "HDMI-A-1"),
            Some(0),
            "else the first"
        );
    }

    /// Another monitor on the connector is not it; one without an EDID is known by its
    /// connector.
    #[test]
    fn a_returning_monitor_without_an_edid_is_known_by_its_connector() {
        let bare = Identity::Connector("DP-1".into());
        let kept = [(&bare, "DP-1")];
        assert_eq!(returning(&kept, &edid("7"), "DP-1"), None, "another EDID");
        let again = Identity::Connector("DP-1".into());
        assert_eq!(returning(&kept, &again, "DP-1"), Some(0));
        let elsewhere = Identity::Connector("DP-2".into());
        assert_eq!(returning(&kept, &elsewhere, "DP-2"), None);
    }

    /// What is written is read back the same, quotes, newlines and table headers in a
    /// monitor's own strings included.
    #[test]
    fn a_record_round_trips_with_hostile_strings() {
        let hostile = Identity::Edid {
            make: "D\"L".into(),
            model: "x\n[[set]]\nversion = 2".into(),
            serial: "'\\".into(),
        };
        let records = vec![
            Record {
                heads: vec![head(hostile), head(Identity::Connector("eDP-1".into()))],
            },
            Record {
                heads: vec![Head {
                    enabled: false,
                    adaptive_sync: true,
                    ..head(edid("7"))
                }],
            },
        ];
        let text = text_of(&records);
        assert_eq!(parse(&text).expect("parsed"), records);
        assert_eq!(parse("version = 1\n").expect("no set"), Vec::new());
    }

    /// Anything else refuses the whole file.
    #[test]
    fn a_corrupt_file_is_refused_whole() {
        let good = text_of(&[Record {
            heads: vec![head(edid("1"))],
        }]);
        let refused = |text: &str| parse(text).expect_err(text);
        refused("not toml [");
        // A newer version is named, whatever keys it brings, and an older one is no file of ours.
        assert_eq!(
            refused("version = 2\nlayout = \"grid\"\n").to_string(),
            "of version 2, newer than 1"
        );
        refused("version = 0\n");
        refused("set = []\n");
        refused(&good.replace("version = 1", "version = 1\nextra = 1"));
        refused(&good.replace("scale = 1.5", "scale = nan"));
        refused(&good.replace("scale = 1.5", "scale = inf"));
        refused(&good.replace("scale = 1.5", "scale = 2"));
        refused(&good.replace("transform = 1", "transform = 8"));
        refused(&good.replace("transform = 1", "transform = -1"));
        refused(&good.replace("1280", "4294967296"));
        refused(&good.replace("[1920, 0]", "[1920]"));
        refused(&good.replace("enabled = true", "enabled = 1"));
        refused(&good.replace("serial = \"1\"\n", ""));
        // Two records of one set, and heads out of their order.
        let set = good.split_once("[[set]]").expect("a set").1;
        refused(&format!("{good}\n[[set]]{set}"));
        let unsorted = text_of(&[Record {
            heads: vec![head(edid("2")), head(edid("1"))],
        }]);
        refused(&unsorted);
        assert!(matches!(
            parse(&" ".repeat(LIMIT + 1)),
            Err(Refusal::Read(Refused::TooLarge))
        ));
    }

    /// The writer leaves out the oldest records until the file fits what its reader takes.
    #[test]
    fn the_oldest_records_go_until_the_file_fits() {
        let many: Vec<Record> = (0..2000)
            .map(|n| Record {
                heads: vec![head(edid(&n.to_string()))],
            })
            .collect();
        let newest = Record {
            heads: vec![head(edid("new"))],
        };
        let text = kept(many, newest.clone());
        assert!(text.len() <= LIMIT, "{} bytes", text.len());
        let read = parse(&text).expect("the writer's own file");
        assert_eq!(read.first(), Some(&newest));
        assert_eq!(
            read.get(1).map(|r| r.heads[0].identity.clone()),
            Some(edid("0"))
        );
        // A record of a set already kept replaces it, first.
        let again = Record {
            heads: vec![Head {
                scale: 2.0,
                ..head(edid("0"))
            }],
        };
        let text = kept(read, again.clone());
        let read = parse(&text).expect("the writer's own file");
        assert_eq!(read.first(), Some(&again));
        assert_eq!(read.iter().filter(|r| r.key() == again.key()).count(), 1);
    }

    /// A record naming a mode the monitor does not list, a position beyond 2^24, no enabled
    /// head, or a scale outside 1 to 4 is refused whole; a custom mode of refresh 0 at the
    /// current size is taken.
    #[test]
    fn a_record_the_outputs_cannot_take_is_refused_whole() {
        let outputs = heads_of(&[
            (output("DP-1", Some("1")), sent(true)),
            (output("DP-2", Some("2")), sent(true)),
        ]);
        let record = |change: &dyn Fn(&mut Head)| {
            let mut second = head(edid("2"));
            change(&mut second);
            Record {
                heads: vec![head(edid("1")), second],
            }
        };
        let taken = plans(&record(&|_| {}), &outputs).expect("taken");
        assert_eq!(taken.len(), 2);
        assert!(plans(&record(&|h| h.mode = mode(1920, 1080, 0)), &outputs).is_ok());
        assert!(matches!(
            plans(&record(&|h| h.mode = mode(1280, 720, 0)), &outputs),
            Err(Refusal::Mode(_))
        ));
        assert!(matches!(
            plans(&record(&|h| h.mode = mode(3840, 2160, 60_000)), &outputs),
            Err(Refusal::Mode(_))
        ));
        assert!(matches!(
            plans(&record(&|h| h.position = (REACH + 1, 0)), &outputs),
            Err(Refusal::Position(_))
        ));
        assert!(plans(&record(&|h| h.position = (-REACH, REACH)), &outputs).is_ok());
        assert!(matches!(
            plans(&record(&|h| h.scale = 8.0), &outputs),
            Err(Refusal::Refused(_))
        ));
        let dark = Record {
            heads: vec![
                Head {
                    enabled: false,
                    ..head(edid("1"))
                },
                Head {
                    enabled: false,
                    ..head(edid("2"))
                },
            ],
        };
        assert!(matches!(plans(&dark, &outputs), Err(Refusal::NoneEnabled)));
    }

    /// The unit may write the state directory: nothing in it makes the home read-only.
    #[test]
    fn the_unit_may_write_the_state_directory() {
        let unit = include_str!("../data/athanor-sulphur.service");
        for line in unit.lines().filter(|line| !line.starts_with('#')) {
            for refused in ["ProtectHome=", "ProtectSystem=strict", "ReadOnlyPaths="] {
                assert!(!line.starts_with(refused), "{line}");
            }
        }
    }

    /// The writer replaces the file by a rename, mode 0600, and the reader refuses a FIFO in
    /// its place without blocking.
    #[test]
    fn the_file_is_written_0600_and_a_fifo_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sulphur-outputs-{}", std::process::id()));
        let _stale = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("outputs");
        let text = kept(
            Vec::new(),
            Record {
                heads: vec![head(edid("1"))],
            },
        );
        athanor_unit::atomic::write_atomically_mode(&file, &text, 0o600).expect("written");
        let mode = std::fs::metadata(&file)
            .expect("written")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(load(&file).expect("read").len(), 1);
        std::fs::remove_file(&file).expect("removed");
        let made = std::process::Command::new("mkfifo")
            .arg(&file)
            .status()
            .expect("mkfifo");
        assert!(made.success());
        assert!(matches!(load(&file), Err(Refusal::Read(Refused::NotAFile))));
        let _gone = std::fs::remove_dir_all(&dir);
    }
}
