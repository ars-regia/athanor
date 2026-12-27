//! UDisks2 as the control center, session daemon and file manager use it (doc_disks.md, DK3,
//! DK8, DK12; doc_session_daemons.md, SD11): drives, block devices, mounted filesystems,
//! encrypted volumes and active jobs, plus mount, unmount, unlock, lock and safe removal.
//!
//! Typed `#[zbus::proxy]` definitions are checked in from udisks 2.11.2 introspection data.
//! UDisks2's own objects are the source of truth through a [`mirror::Snapshot`] of
//! `ObjectManager` and `PropertiesChanged`. No destructive operations (`Block.Format`,
//! `PartitionTable.*`, `Partition.Delete`, `Block.OpenDevice`, `NVMe.*.SanitizeStart`,
//! `Drive.SetConfiguration`, `Manager.MDRaidCreate`) exist here.
//!
//! Strings from devices (vendor, model, serial, labels, partition names) are untrusted and
//! sanitised with [`athanor_unit::text::line`] before entering [`UdisksState`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::time::Duration;

use athanor_unit::text::{line, NAME_CHARS, SUMMARY_CHARS};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;
use zbus::proxy::MethodFlags;
use zbus::{Connection, OwnedObjectPath, Proxy, Variant};
use zeroize::Zeroizing;

use crate::client::{Client, Next};
use crate::mirror::{self, Snapshot, Source};
use crate::props::{self, Objects, Props};
use crate::runtime::{Bus, Buses};

/// Well-known bus name of UDisks2.
pub const UDISKS2: &str = "org.freedesktop.UDisks2";
/// ObjectManager root path of UDisks2.
pub const ROOT: &str = "/org/freedesktop/UDisks2";
/// Object path of `org.freedesktop.UDisks2.Manager`.
pub const MANAGER_PATH: &str = "/org/freedesktop/UDisks2/Manager";
/// D-Bus interface `org.freedesktop.UDisks2.Manager`.
pub const MANAGER_IFACE: &str = "org.freedesktop.UDisks2.Manager";
/// D-Bus interface `org.freedesktop.UDisks2.Drive`.
pub const DRIVE_IFACE: &str = "org.freedesktop.UDisks2.Drive";
/// D-Bus interface `org.freedesktop.UDisks2.Block`.
pub const BLOCK_IFACE: &str = "org.freedesktop.UDisks2.Block";
/// D-Bus interface `org.freedesktop.UDisks2.Filesystem`.
pub const FILESYSTEM_IFACE: &str = "org.freedesktop.UDisks2.Filesystem";
/// D-Bus interface `org.freedesktop.UDisks2.Encrypted`.
pub const ENCRYPTED_IFACE: &str = "org.freedesktop.UDisks2.Encrypted";
/// D-Bus interface `org.freedesktop.UDisks2.Partition`.
pub const PARTITION_IFACE: &str = "org.freedesktop.UDisks2.Partition";
/// D-Bus interface `org.freedesktop.UDisks2.Loop`.
pub const LOOP_IFACE: &str = "org.freedesktop.UDisks2.Loop";
/// D-Bus interface `org.freedesktop.UDisks2.Swapspace`.
pub const SWAPSPACE_IFACE: &str = "org.freedesktop.UDisks2.Swapspace";
/// D-Bus interface `org.freedesktop.UDisks2.Job`.
pub const JOB_IFACE: &str = "org.freedesktop.UDisks2.Job";

/// How long a call that polkit may ask about waits: as long as a person needs to answer.
const INTERACTIVE_TIMEOUT: Duration = Duration::from_secs(300);

#[zbus::proxy(
    interface = "org.freedesktop.UDisks2.Manager",
    default_service = "org.freedesktop.UDisks2",
    default_path = "/org/freedesktop/UDisks2/Manager"
)]
trait Manager {
    #[zbus(property)]
    fn version(&self) -> zbus::Result<String>;

    #[zbus(property)]
    fn supported_filesystems(&self) -> zbus::Result<Vec<String>>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UDisks2.Drive",
    default_service = "org.freedesktop.UDisks2"
)]
trait Drive {
    fn eject(&self, options: HashMap<&str, Variant<'_>>) -> zbus::Result<()>;

    fn power_off(&self, options: HashMap<&str, Variant<'_>>) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UDisks2.Filesystem",
    default_service = "org.freedesktop.UDisks2"
)]
trait Filesystem {
    fn mount(&self, options: HashMap<&str, Variant<'_>>) -> zbus::Result<String>;

    fn unmount(&self, options: HashMap<&str, Variant<'_>>) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UDisks2.Encrypted",
    default_service = "org.freedesktop.UDisks2"
)]
trait Encrypted {
    fn unlock(
        &self,
        passphrase: &str,
        options: HashMap<&str, Variant<'_>>,
    ) -> zbus::Result<OwnedObjectPath>;

    fn lock(&self, options: HashMap<&str, Variant<'_>>) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UDisks2.Swapspace",
    default_service = "org.freedesktop.UDisks2"
)]
trait Swapspace {
    fn stop(&self, options: HashMap<&str, Variant<'_>>) -> zbus::Result<()>;
}

/// A physical or virtual drive from `org.freedesktop.UDisks2.Drive`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    /// UDisks2 object path, e.g. `/org/freedesktop/UDisks2/drives/...`.
    pub path: String,
    /// Stable UDisks2 drive identifier.
    pub id: String,
    /// Sanitised vendor string.
    pub vendor: String,
    /// Sanitised model string.
    pub model: String,
    /// Sanitised serial string.
    pub serial: String,
    /// Capacity in bytes.
    pub size: u64,
    /// Connection bus (`usb`, `ata`, `nvme`, `sdio`, ...).
    pub connection_bus: String,
    /// Whether the drive is removable (`Removable`).
    pub removable: bool,
    /// Whether media is removable (`MediaRemovable`).
    pub media_removable: bool,
    /// Whether the media can be ejected (`Ejectable`).
    pub ejectable: bool,
    /// Whether the drive can be powered off (`CanPowerOff`).
    pub can_power_off: bool,
    /// Whether the drive holds optical media (`Optical`).
    pub optical: bool,
    /// Timestamp when media was detected (`TimeMediaDetected`).
    pub time_media_detected: u64,
    /// UDisks2 sort key (`SortKey`).
    pub sort_key: String,
}

/// A block device from `org.freedesktop.UDisks2.Block` and its companion interfaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// UDisks2 object path, e.g. `/org/freedesktop/UDisks2/block_devices/sda1`.
    pub path: String,
    /// Device node path, e.g. `/dev/sda1`.
    pub device: String,
    /// Preferred device node path, e.g. `/dev/disk/by-label/...` or `/dev/sda1`.
    pub preferred_device: String,
    /// Size in bytes.
    pub size: u64,
    /// Whether the block device is read-only.
    pub read_only: bool,
    /// Object path of the parent `Drive`, if any.
    pub drive: Option<String>,
    /// Object path of the backing `Encrypted` block device, if this is a cleartext mapping.
    pub crypto_backing_device: Option<String>,
    /// Usage classification (`filesystem`, `crypto`, `other`, ...).
    pub id_usage: String,
    /// Format type (`ext4`, `vfat`, `crypto_LUKS`, ...).
    pub id_type: String,
    /// Sanitised filesystem or volume label.
    pub id_label: String,
    /// Filesystem or volume UUID.
    pub id_uuid: String,
    /// Whether UDisks2 classifies this block as a system device (`HintSystem`).
    pub hint_system: bool,
    /// Whether UDisks2 suggests hiding this block (`HintIgnore`).
    pub hint_ignore: bool,
    /// Whether UDisks2 suggests automounting this block (`HintAuto`).
    pub hint_auto: bool,
    /// Sanitised hint name (`HintName`).
    pub hint_name: String,
    /// Whether the object exposes `org.freedesktop.UDisks2.Filesystem`.
    pub is_filesystem: bool,
    /// Active mount points of `Filesystem.MountPoints`.
    pub mount_points: Vec<String>,
    /// Whether the object exposes `org.freedesktop.UDisks2.Encrypted`.
    pub is_encrypted: bool,
    /// Object path of the unlocked cleartext block device, if unlocked.
    pub cleartext_device: Option<String>,
    /// Partition number if `org.freedesktop.UDisks2.Partition` is present.
    pub partition_number: Option<u32>,
    /// Partition type GUID/code if `Partition` is present.
    pub partition_type: Option<String>,
    /// Sanitised partition name if `Partition` is present.
    pub partition_name: Option<String>,
    /// Partition UUID if `Partition` is present.
    pub partition_uuid: Option<String>,
    /// Object path of the containing `PartitionTable` if `Partition` is present.
    pub partition_table: Option<String>,
    /// UID of the user who set up the loop device, if `org.freedesktop.UDisks2.Loop` is present.
    pub loop_setup_by_uid: Option<u32>,
    /// Whether `org.freedesktop.UDisks2.Swapspace` is present and active.
    pub swap_active: Option<bool>,
}

/// An active UDisks2 job from `org.freedesktop.UDisks2.Job`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    /// UDisks2 job object path.
    pub path: String,
    /// Operation name (`filesystem-mount`, `format-mkfs`, ...).
    pub operation: String,
    /// Object paths affected by this job.
    pub objects: Vec<String>,
    /// Whether the job can be cancelled.
    pub cancelable: bool,
}

/// Live UDisks2 state published on the `watch` channel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UdisksState {
    /// Whether `org.freedesktop.UDisks2` currently owns its bus name.
    pub available: bool,
    /// Known drives, sorted by `sort_key` then `path`.
    pub drives: Vec<Drive>,
    /// Known block devices, sorted by `path`.
    pub blocks: Vec<Block>,
    /// Active UDisks2 jobs, sorted by `path`.
    pub jobs: Vec<Job>,
    /// Number of commands refused or failed.
    pub refused: u32,
}

/// Commands accepted by the UDisks2 model on its `mpsc` channel.
pub enum UdisksCommand {
    /// Mount a filesystem block device (`Filesystem.Mount`).
    Mount {
        /// Object path of the block device.
        path: String,
        /// Mount read-only (`ro`) when true; otherwise default options (image `noexec` applies).
        read_only: bool,
        /// Optional one-shot channel receiving the mount path or an error message.
        reply: Option<oneshot::Sender<Result<String, String>>>,
    },
    /// Unmount a filesystem block device without `force` (`Filesystem.Unmount`).
    Unmount {
        /// Object path of the block device.
        path: String,
        /// Optional one-shot channel receiving completion or an error message.
        reply: Option<oneshot::Sender<Result<(), String>>>,
    },
    /// Unlock an encrypted block device (`Encrypted.Unlock`).
    Unlock {
        /// Object path of the encrypted block device.
        path: String,
        /// Passphrase held in `Zeroizing<String>`; never logged or formatted in `Debug`.
        passphrase: Zeroizing<String>,
        /// Unlock read-only (`read-only: true`) when true.
        read_only: bool,
        /// Optional one-shot channel receiving the cleartext object path or an error message.
        reply: Option<oneshot::Sender<Result<String, String>>>,
    },
    /// Lock an encrypted block device (`Encrypted.Lock`).
    Lock {
        /// Object path of the encrypted block device.
        path: String,
        /// Optional one-shot channel receiving completion or an error message.
        reply: Option<oneshot::Sender<Result<(), String>>>,
    },
    /// Safely remove a drive (DK8 + DK12): unmount filesystems deepest-first, stop active swap,
    /// lock encrypted volumes, then `Drive.PowerOff` or `Drive.Eject`.
    SafelyRemove {
        /// Object path of the drive.
        drive_path: String,
        /// Optional one-shot channel receiving completion or an error message.
        reply: Option<oneshot::Sender<Result<(), String>>>,
    },
}

impl fmt::Debug for UdisksCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UdisksCommand::Mount {
                path, read_only, ..
            } => f
                .debug_struct("Mount")
                .field("path", path)
                .field("read_only", read_only)
                .finish_non_exhaustive(),
            UdisksCommand::Unmount { path, .. } => f
                .debug_struct("Unmount")
                .field("path", path)
                .finish_non_exhaustive(),
            UdisksCommand::Unlock {
                path, read_only, ..
            } => f
                .debug_struct("Unlock")
                .field("path", path)
                .field("passphrase", &"<redacted>")
                .field("read_only", read_only)
                .finish_non_exhaustive(),
            UdisksCommand::Lock { path, .. } => f
                .debug_struct("Lock")
                .field("path", path)
                .finish_non_exhaustive(),
            UdisksCommand::SafelyRemove { drive_path, .. } => f
                .debug_struct("SafelyRemove")
                .field("drive_path", drive_path)
                .finish_non_exhaustive(),
        }
    }
}

/// Spawns the UDisks2 model on `handle`'s runtime and returns `(state_rx, command_tx)`.
pub fn spawn(
    handle: &Handle,
    buses: Buses,
) -> (
    watch::Receiver<UdisksState>,
    mpsc::UnboundedSender<UdisksCommand>,
) {
    let (state_tx, state_rx) = watch::channel(UdisksState::default());
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    handle.spawn(run(handle.clone(), buses, state_tx, cmd_rx));
    (state_rx, cmd_tx)
}

async fn run(
    handle: Handle,
    buses: Buses,
    state_tx: watch::Sender<UdisksState>,
    cmd_rx: mpsc::UnboundedReceiver<UdisksCommand>,
) {
    let mut client = Client::new(buses, Bus::System, cmd_rx);
    let mut refused = 0u32;
    loop {
        let next = tokio::select! {
            next = client.connect() => next,
            () = state_tx.closed() => return,
        };
        match next {
            Next::Connection(connection) => {
                if !follow(&handle, connection, &state_tx, &mut client, &mut refused).await {
                    return;
                }
                tracing::error!(
                    "the udisks mirror ended; the disks are absent until the system bus is back"
                );
            }
            Next::Refused(cmd) => {
                refuse_command(cmd);
                refused = refused.saturating_add(1);
            }
            Next::Away => {}
            Next::Ended => return,
        }
        state_tx.send_replace(UdisksState {
            refused,
            ..UdisksState::default()
        });
    }
}

/// The model on one connection: whether it goes on with a new one, once this one closed.
async fn follow(
    handle: &Handle,
    connection: Connection,
    state_tx: &watch::Sender<UdisksState>,
    client: &mut Client<UdisksCommand>,
    refused: &mut u32,
) -> bool {
    let mut mirror_rx = mirror::spawn(handle, connection.clone(), UDISKS2, Source::Managed(ROOT));

    let initial = {
        let snapshot = mirror_rx.borrow_and_update();
        state_from_snapshot(&snapshot, *refused)
    };
    state_tx.send_replace(initial);

    loop {
        tokio::select! {
            changed = mirror_rx.changed() => {
                if changed.is_err() {
                    return true;
                }
                let next = {
                    let snapshot = mirror_rx.borrow_and_update();
                    state_from_snapshot(&snapshot, *refused)
                };
                state_tx.send_replace(next);
            }
            cmd = client.command() => {
                let Some(cmd) = cmd else {
                    tracing::info!("every udisks command sender is gone; udisks model stopped");
                    return false;
                };
                let current_objects = mirror_rx.borrow().objects.clone();
                let ok = execute_command(&connection, &current_objects, cmd).await;
                if !ok {
                    *refused = refused.saturating_add(1);
                    let next = {
                        let snapshot = mirror_rx.borrow();
                        state_from_snapshot(&snapshot, *refused)
                    };
                    state_tx.send_replace(next);
                }
            }
            () = state_tx.closed() => return false,
        }
    }
}

/// Builds a [`UdisksState`] from a [`Snapshot`].
pub fn state_from_snapshot(snapshot: &Snapshot, refused: u32) -> UdisksState {
    state_from_objects(&snapshot.objects, snapshot.owner.is_some(), refused)
}

/// Builds a [`UdisksState`] from raw `ObjectManager` properties.
pub fn state_from_objects(objects: &Objects, available: bool, refused: u32) -> UdisksState {
    let mut drives = Vec::new();
    let mut blocks = Vec::new();
    let mut jobs = Vec::new();

    for (path, ifaces) in objects {
        if let Some(drive_props) = ifaces.get(DRIVE_IFACE) {
            drives.push(parse_drive(path, drive_props));
        }
        if let Some(block_props) = ifaces.get(BLOCK_IFACE) {
            blocks.push(parse_block(
                path,
                block_props,
                ifaces.get(FILESYSTEM_IFACE),
                ifaces.get(ENCRYPTED_IFACE),
                ifaces.get(PARTITION_IFACE),
                ifaces.get(LOOP_IFACE),
                ifaces.get(SWAPSPACE_IFACE),
            ));
        }
        if let Some(job_props) = ifaces.get(JOB_IFACE) {
            jobs.push(parse_job(path, job_props));
        }
    }

    drives.sort_by(|a, b| {
        a.sort_key
            .cmp(&b.sort_key)
            .then_with(|| a.path.cmp(&b.path))
    });
    blocks.sort_by(|a, b| a.path.cmp(&b.path));
    jobs.sort_by(|a, b| a.path.cmp(&b.path));

    UdisksState {
        available,
        drives,
        blocks,
        jobs,
        refused,
    }
}

fn cstring_from_bytes(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let slice = bytes.get(..end).unwrap_or_default();
    line(&String::from_utf8_lossy(slice), NAME_CHARS)
}

fn sanitised_str(props: &Props, key: &str) -> String {
    props::get_str(props, key)
        .map(|s| line(s, NAME_CHARS))
        .unwrap_or_default()
}

fn parse_drive(path: &str, props: &Props) -> Drive {
    Drive {
        path: path.to_owned(),
        id: props::get_str(props, "Id").unwrap_or_default().to_owned(),
        vendor: sanitised_str(props, "Vendor"),
        model: sanitised_str(props, "Model"),
        serial: sanitised_str(props, "Serial"),
        size: props::get_u64(props, "Size").unwrap_or(0),
        connection_bus: props::get_str(props, "ConnectionBus")
            .unwrap_or_default()
            .to_owned(),
        removable: props::get_bool(props, "Removable").unwrap_or(false),
        media_removable: props::get_bool(props, "MediaRemovable").unwrap_or(false),
        ejectable: props::get_bool(props, "Ejectable").unwrap_or(false),
        can_power_off: props::get_bool(props, "CanPowerOff").unwrap_or(false),
        optical: props::get_bool(props, "Optical").unwrap_or(false),
        time_media_detected: props::get_u64(props, "TimeMediaDetected").unwrap_or(0),
        sort_key: props::get_str(props, "SortKey")
            .unwrap_or_default()
            .to_owned(),
    }
}

fn parse_mount_points(props: &Props) -> Vec<String> {
    let Some(value) = props.get("MountPoints") else {
        return Vec::new();
    };
    let Ok(raw) = <Vec<Vec<u8>>>::try_from(value.clone()) else {
        return Vec::new();
    };
    raw.iter()
        .map(|bytes| cstring_from_bytes(bytes))
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_block(
    path: &str,
    block_props: &Props,
    fs_props: Option<&Props>,
    enc_props: Option<&Props>,
    part_props: Option<&Props>,
    loop_props: Option<&Props>,
    swap_props: Option<&Props>,
) -> Block {
    let device = props::get_bytes(block_props, "Device")
        .as_deref()
        .map(cstring_from_bytes)
        .unwrap_or_default();
    let preferred_device = props::get_bytes(block_props, "PreferredDevice")
        .as_deref()
        .map(cstring_from_bytes)
        .unwrap_or_default();

    Block {
        path: path.to_owned(),
        device,
        preferred_device,
        size: props::get_u64(block_props, "Size").unwrap_or(0),
        read_only: props::get_bool(block_props, "ReadOnly").unwrap_or(false),
        drive: props::get_path(block_props, "Drive"),
        crypto_backing_device: props::get_path(block_props, "CryptoBackingDevice"),
        id_usage: props::get_str(block_props, "IdUsage")
            .unwrap_or_default()
            .to_owned(),
        id_type: props::get_str(block_props, "IdType")
            .unwrap_or_default()
            .to_owned(),
        id_label: sanitised_str(block_props, "IdLabel"),
        id_uuid: props::get_str(block_props, "IdUUID")
            .unwrap_or_default()
            .to_owned(),
        hint_system: props::get_bool(block_props, "HintSystem").unwrap_or(false),
        hint_ignore: props::get_bool(block_props, "HintIgnore").unwrap_or(false),
        hint_auto: props::get_bool(block_props, "HintAuto").unwrap_or(false),
        hint_name: sanitised_str(block_props, "HintName"),
        is_filesystem: fs_props.is_some(),
        mount_points: fs_props.map(parse_mount_points).unwrap_or_default(),
        is_encrypted: enc_props.is_some(),
        cleartext_device: enc_props.and_then(|p| props::get_path(p, "CleartextDevice")),
        partition_number: part_props.and_then(|p| props::get_u32(p, "Number")),
        partition_type: part_props
            .and_then(|p| props::get_str(p, "Type"))
            .map(str::to_owned),
        partition_name: part_props.map(|p| sanitised_str(p, "Name")),
        partition_uuid: part_props
            .and_then(|p| props::get_str(p, "UUID"))
            .map(str::to_owned),
        partition_table: part_props.and_then(|p| props::get_path(p, "Table")),
        loop_setup_by_uid: loop_props.and_then(|p| props::get_u32(p, "SetupByUID")),
        swap_active: swap_props.and_then(|p| props::get_bool(p, "Active")),
    }
}

fn parse_job(path: &str, props: &Props) -> Job {
    Job {
        path: path.to_owned(),
        operation: props::get_str(props, "Operation")
            .unwrap_or_default()
            .to_owned(),
        objects: props::get_paths(props, "Objects").unwrap_or_default(),
        cancelable: props::get_bool(props, "Cancelable").unwrap_or(false),
    }
}

/// Why `drive_path` may not be safely removed, if it may not. DK12 removes only a drive udisks
/// lists and only a class R one (DK5: `HintSystem` false), and never one holding a filesystem
/// mounted outside the user's mount roots, which would make it class S. An empty plan would
/// otherwise answer that a drive nothing was done to is safe to unplug.
fn removal_refusal(state: &UdisksState, drive_path: &str, plan: &TeardownPlan) -> Option<String> {
    let name = line(drive_path, NAME_CHARS);
    if !state.drives.iter().any(|drive| drive.path == drive_path) {
        return Some(format!("{name}: not a drive udisks lists"));
    }
    let owned = |block: &&Block| block.drive.as_deref() == Some(drive_path);
    if state
        .blocks
        .iter()
        .filter(owned)
        .any(|block| block.hint_system)
    {
        return Some(format!("{name}: not a removable drive"));
    }
    state
        .blocks
        .iter()
        .filter(|block| plan.unmount_paths.contains(&block.path))
        .flat_map(|block| block.mount_points.iter())
        .find(|mount| {
            !USER_MOUNT_ROOTS
                .iter()
                .any(|root| mount.starts_with(root) || mount.as_str() == root.trim_end_matches('/'))
        })
        .map(|mount| {
            format!(
                "{name}: mounted at {}, which holds the system",
                line(mount, NAME_CHARS)
            )
        })
}

/// Where udisks and the user mount removable media (doc_disks.md DK5, system devices).
const USER_MOUNT_ROOTS: [&str; 4] = ["/run/media/", "/media/", "/var/mnt/", "/mnt/"];

/// Computes the ordered unmount / swap-stop / lock steps for safely removing `drive_path`
/// (DK8 + DK12):
/// 1. Every mounted filesystem beneath the drive, deepest (cleartext / longest mount path) first.
/// 2. Every active swapspace beneath the drive.
/// 3. Every unlocked encrypted volume beneath the drive, deepest first.
fn teardown_plan(state: &UdisksState, drive_path: &str) -> TeardownPlan {
    let mut owned_blocks = BTreeSet::new();
    for block in &state.blocks {
        if block.drive.as_deref() == Some(drive_path) {
            owned_blocks.insert(block.path.clone());
        }
    }

    // Transitively include cleartext devices whose CryptoBackingDevice belongs to this drive.
    let mut depth_map: BTreeMap<String, usize> =
        owned_blocks.iter().map(|p| (p.clone(), 0usize)).collect();
    loop {
        let mut added = false;
        for block in &state.blocks {
            if depth_map.contains_key(&block.path) {
                continue;
            }
            if let Some(backing) = &block.crypto_backing_device {
                if let Some(&backing_depth) = depth_map.get(backing) {
                    depth_map.insert(block.path.clone(), backing_depth.saturating_add(1));
                    added = true;
                }
            }
        }
        if !added {
            break;
        }
    }

    let mut filesystems: Vec<(usize, usize, String)> = Vec::new();
    let mut swaps: Vec<String> = Vec::new();
    let mut encrypted: Vec<(usize, String)> = Vec::new();

    for block in &state.blocks {
        let Some(&depth) = depth_map.get(&block.path) else {
            continue;
        };
        if block.is_filesystem && !block.mount_points.is_empty() {
            let max_mount_depth = block
                .mount_points
                .iter()
                .map(|m| m.matches('/').count())
                .max()
                .unwrap_or(0);
            filesystems.push((depth, max_mount_depth, block.path.clone()));
        }
        if block.swap_active == Some(true) {
            swaps.push(block.path.clone());
        }
        if block.is_encrypted && block.cleartext_device.is_some() {
            encrypted.push((depth, block.path.clone()));
        }
    }

    // Deepest crypto layer and deepest mount path first.
    filesystems.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    encrypted.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let drive = state.drives.iter().find(|d| d.path == drive_path);
    let final_action = match drive {
        Some(d) if d.can_power_off => Some(DriveFinalAction::PowerOff),
        Some(d) if d.ejectable => Some(DriveFinalAction::Eject),
        _ => None,
    };

    TeardownPlan {
        unmount_paths: filesystems.into_iter().map(|(_, _, p)| p).collect(),
        stop_swap_paths: swaps,
        lock_paths: encrypted.into_iter().map(|(_, p)| p).collect(),
        final_action,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DriveFinalAction {
    PowerOff,
    Eject,
}

#[derive(Debug, PartialEq, Eq)]
struct TeardownPlan {
    unmount_paths: Vec<String>,
    stop_swap_paths: Vec<String>,
    lock_paths: Vec<String>,
    final_action: Option<DriveFinalAction>,
}

async fn call_interactive<B, R>(
    connection: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> Result<R, String>
where
    B: serde::ser::Serialize + zbus::zvariant::DynamicType,
    R: for<'de> zbus::zvariant::DynamicDeserialize<'de>,
{
    let proxy = Proxy::new(connection, UDISKS2, path, interface)
        .await
        .map_err(|e| line(&e.to_string(), SUMMARY_CHARS))?;
    timeout(
        INTERACTIVE_TIMEOUT,
        proxy.call_with_flags::<_, _, R>(method, MethodFlags::ALLOW_INTERACTIVE_AUTH, body),
    )
    .await
    .map_err(|_| format!("no answer within {} s", INTERACTIVE_TIMEOUT.as_secs()))?
    .map_err(|e| line(&e.to_string(), SUMMARY_CHARS))?
    .ok_or_else(|| "empty reply".to_owned())
}

fn empty_options() -> HashMap<&'static str, Variant<'static>> {
    HashMap::new()
}

fn send_reply<T>(reply: Option<oneshot::Sender<Result<T, String>>>, result: &Result<T, String>)
where
    T: Clone,
{
    if let Some(tx) = reply {
        let _ = tx.send(result.clone());
    }
}

/// Answers a command that came with no bus to carry it out on.
fn refuse_command(cmd: UdisksCommand) {
    const NO_BUS: &str = "no system bus";
    match cmd {
        UdisksCommand::Mount { reply, .. } | UdisksCommand::Unlock { reply, .. } => {
            send_reply(reply, &Err(NO_BUS.to_owned()));
        }
        UdisksCommand::Unmount { reply, .. }
        | UdisksCommand::Lock { reply, .. }
        | UdisksCommand::SafelyRemove { reply, .. } => {
            send_reply(reply, &Err(NO_BUS.to_owned()));
        }
    }
}

async fn execute_command(connection: &Connection, objects: &Objects, cmd: UdisksCommand) -> bool {
    match cmd {
        UdisksCommand::Mount {
            path,
            read_only,
            reply,
        } => {
            let mut options = HashMap::new();
            if read_only {
                options.insert("options", Variant::from("ro"));
            }
            let result: Result<String, String> =
                call_interactive(connection, &path, FILESYSTEM_IFACE, "Mount", &(options,)).await;
            let ok = result.is_ok();
            send_reply(reply, &result);
            ok
        }
        UdisksCommand::Unmount { path, reply } => {
            let result: Result<(), String> = call_interactive(
                connection,
                &path,
                FILESYSTEM_IFACE,
                "Unmount",
                &(empty_options(),),
            )
            .await;
            let ok = result.is_ok();
            send_reply(reply, &result);
            ok
        }
        UdisksCommand::Unlock {
            path,
            passphrase,
            read_only,
            reply,
        } => {
            let mut options = HashMap::new();
            if read_only {
                options.insert("read-only", Variant::from(true));
            }
            let result: Result<OwnedObjectPath, String> = call_interactive(
                connection,
                &path,
                ENCRYPTED_IFACE,
                "Unlock",
                &(passphrase.as_str(), options),
            )
            .await;
            let mapped = result.map(|p| p.as_str().to_owned());
            let ok = mapped.is_ok();
            send_reply(reply, &mapped);
            ok
        }
        UdisksCommand::Lock { path, reply } => {
            let result: Result<(), String> = call_interactive(
                connection,
                &path,
                ENCRYPTED_IFACE,
                "Lock",
                &(empty_options(),),
            )
            .await;
            let ok = result.is_ok();
            send_reply(reply, &result);
            ok
        }
        UdisksCommand::SafelyRemove { drive_path, reply } => {
            let state = state_from_objects(objects, true, 0);
            let result = run_safely_remove(connection, &state, &drive_path).await;
            let ok = result.is_ok();
            send_reply(reply, &result);
            ok
        }
    }
}

async fn run_safely_remove(
    connection: &Connection,
    state: &UdisksState,
    drive_path: &str,
) -> Result<(), String> {
    // A drive the model does not list is refused: an empty plan would answer that it is safe
    // to remove a drive nothing was done to.
    let plan = teardown_plan(state, drive_path);
    if let Some(refusal) = removal_refusal(state, drive_path, &plan) {
        return Err(refusal);
    }

    for path in &plan.unmount_paths {
        call_interactive::<_, ()>(
            connection,
            path,
            FILESYSTEM_IFACE,
            "Unmount",
            &(empty_options(),),
        )
        .await?;
    }

    for path in &plan.stop_swap_paths {
        call_interactive::<_, ()>(
            connection,
            path,
            SWAPSPACE_IFACE,
            "Stop",
            &(empty_options(),),
        )
        .await?;
    }

    for path in &plan.lock_paths {
        call_interactive::<_, ()>(
            connection,
            path,
            ENCRYPTED_IFACE,
            "Lock",
            &(empty_options(),),
        )
        .await?;
    }

    match plan.final_action {
        Some(DriveFinalAction::PowerOff) => {
            call_interactive::<_, ()>(
                connection,
                drive_path,
                DRIVE_IFACE,
                "PowerOff",
                &(empty_options(),),
            )
            .await
        }
        Some(DriveFinalAction::Eject) => {
            call_interactive::<_, ()>(
                connection,
                drive_path,
                DRIVE_IFACE,
                "Eject",
                &(empty_options(),),
            )
            .await
        }
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use zbus::fdo::ObjectManager;
    use zbus::{ObjectPath, OwnedVariant};

    use super::*;
    use crate::props::Interfaces;
    use crate::testbus::{TestBus, WAIT};

    async fn wait_state(
        rx: &mut watch::Receiver<UdisksState>,
        pred: impl Fn(&UdisksState) -> bool,
    ) {
        timeout(WAIT, async {
            while !pred(&rx.borrow()) {
                rx.changed().await.expect("state channel closed");
            }
        })
        .await
        .expect("udisks state timeout");
    }

    struct FakeDrive {
        calls: Arc<Mutex<Vec<String>>>,
        path: &'static str,
    }

    #[zbus::interface(name = "org.freedesktop.UDisks2.Drive")]
    impl FakeDrive {
        #[zbus(property)]
        fn can_power_off(&self) -> bool {
            true
        }

        fn power_off(&self, _options: HashMap<String, OwnedVariant>) {
            self.calls
                .lock()
                .unwrap()
                .push(format!("PowerOff({})", self.path));
        }

        fn eject(&self, _options: HashMap<String, OwnedVariant>) {
            self.calls
                .lock()
                .unwrap()
                .push(format!("Eject({})", self.path));
        }
    }

    struct FakeFilesystem {
        calls: Arc<Mutex<Vec<String>>>,
        path: &'static str,
        mount_result: &'static str,
    }

    #[zbus::interface(name = "org.freedesktop.UDisks2.Filesystem")]
    impl FakeFilesystem {
        fn mount(&self, options: HashMap<String, OwnedVariant>) -> String {
            let ro = options
                .get("options")
                .and_then(|v| v.downcast_ref::<&str>().ok())
                == Some("ro");
            self.calls
                .lock()
                .unwrap()
                .push(format!("Mount({}, ro={ro})", self.path));
            self.mount_result.to_owned()
        }

        fn unmount(&self, options: HashMap<String, OwnedVariant>) {
            let has_force = options.contains_key("force");
            self.calls
                .lock()
                .unwrap()
                .push(format!("Unmount({}, force={has_force})", self.path));
        }
    }

    struct FakeEncrypted {
        calls: Arc<Mutex<Vec<String>>>,
        path: &'static str,
        cleartext: &'static str,
    }

    #[zbus::interface(name = "org.freedesktop.UDisks2.Encrypted")]
    impl FakeEncrypted {
        fn unlock(
            &self,
            passphrase: String,
            options: HashMap<String, OwnedVariant>,
        ) -> OwnedObjectPath {
            let ro = options.contains_key("read-only");
            self.calls.lock().unwrap().push(format!(
                "Unlock({}, len={}, ro={ro})",
                self.path,
                passphrase.len()
            ));
            OwnedObjectPath::try_from(self.cleartext).unwrap()
        }

        fn lock(&self, _options: HashMap<String, OwnedVariant>) {
            self.calls
                .lock()
                .unwrap()
                .push(format!("Lock({})", self.path));
        }
    }

    fn prop_str(s: &str) -> OwnedVariant {
        OwnedVariant::try_from(Variant::from(s)).unwrap()
    }

    fn prop_bool(b: bool) -> OwnedVariant {
        OwnedVariant::try_from(Variant::from(b)).unwrap()
    }

    fn prop_u64(n: u64) -> OwnedVariant {
        OwnedVariant::try_from(Variant::from(n)).unwrap()
    }

    fn prop_path(p: &str) -> OwnedVariant {
        OwnedVariant::try_from(Variant::from(ObjectPath::try_from(p).unwrap())).unwrap()
    }

    fn prop_bytes(b: &[u8]) -> OwnedVariant {
        OwnedVariant::try_from(Variant::from(b.to_vec())).unwrap()
    }

    fn prop_mount_points(points: &[&[u8]]) -> OwnedVariant {
        let vec: Vec<Vec<u8>> = points.iter().map(|p| p.to_vec()).collect();
        OwnedVariant::try_from(Variant::from(vec)).unwrap()
    }

    #[test]
    fn untrusted_device_strings_are_sanitised_and_teardown_orders_deepest_first() {
        let mut objects: Objects = BTreeMap::new();

        let drive_path = "/org/freedesktop/UDisks2/drives/usb_stick";
        let mut drive_props = Props::new();
        drive_props.insert("Model".into(), prop_str("SanDisk\n\u{202E}Ultra"));
        drive_props.insert("Serial".into(), prop_str("1234\x0756"));
        drive_props.insert("Size".into(), prop_u64(64_000_000_000));
        drive_props.insert("CanPowerOff".into(), prop_bool(true));
        drive_props.insert("Removable".into(), prop_bool(true));
        let mut drive_ifaces = Interfaces::new();
        drive_ifaces.insert(DRIVE_IFACE.into(), drive_props);
        objects.insert(drive_path.into(), drive_ifaces);

        // Backing encrypted partition on the drive.
        let enc_path = "/org/freedesktop/UDisks2/block_devices/sda1";
        let clear_path = "/org/freedesktop/UDisks2/block_devices/dm_0";
        let mut enc_block = Props::new();
        enc_block.insert("Drive".into(), prop_path(drive_path));
        enc_block.insert("Device".into(), prop_bytes(b"/dev/sda1\0"));
        enc_block.insert("IdLabel".into(), prop_str("Data\x1B[31m"));
        let mut enc_iface = Props::new();
        enc_iface.insert("CleartextDevice".into(), prop_path(clear_path));
        let mut enc_ifaces = Interfaces::new();
        enc_ifaces.insert(BLOCK_IFACE.into(), enc_block);
        enc_ifaces.insert(ENCRYPTED_IFACE.into(), enc_iface);
        objects.insert(enc_path.into(), enc_ifaces);

        // Unlocked cleartext filesystem.
        let mut clear_block = Props::new();
        clear_block.insert("Drive".into(), prop_path("/"));
        clear_block.insert("CryptoBackingDevice".into(), prop_path(enc_path));
        let mut clear_fs = Props::new();
        clear_fs.insert(
            "MountPoints".into(),
            prop_mount_points(&[b"/run/media/ada/Secret\0"]),
        );
        let mut clear_ifaces = Interfaces::new();
        clear_ifaces.insert(BLOCK_IFACE.into(), clear_block);
        clear_ifaces.insert(FILESYSTEM_IFACE.into(), clear_fs);
        objects.insert(clear_path.into(), clear_ifaces);

        // Plain partition on the same drive, mounted at a shallower path.
        let plain_path = "/org/freedesktop/UDisks2/block_devices/sda2";
        let mut plain_block = Props::new();
        plain_block.insert("Drive".into(), prop_path(drive_path));
        let mut plain_fs = Props::new();
        plain_fs.insert("MountPoints".into(), prop_mount_points(&[b"/mnt\0"]));
        let mut plain_ifaces = Interfaces::new();
        plain_ifaces.insert(BLOCK_IFACE.into(), plain_block);
        plain_ifaces.insert(FILESYSTEM_IFACE.into(), plain_fs);
        objects.insert(plain_path.into(), plain_ifaces);

        let state = state_from_objects(&objects, true, 0);
        assert_eq!(state.drives.len(), 1);
        assert!(!state.drives[0].model.contains('\n'));
        assert!(!state.drives[0].model.contains('\u{202E}'));
        assert!(!state.drives[0].serial.contains('\x07'));

        let plan = teardown_plan(&state, drive_path);
        assert_eq!(plan.unmount_paths, vec![clear_path, plain_path]);
        assert_eq!(plan.lock_paths, vec![enc_path]);
        assert_eq!(plan.final_action, Some(DriveFinalAction::PowerOff));

        // A listed class R stick may be removed; an unlisted drive, a drive with a system hint
        // and one holding a filesystem mounted outside the user's roots may not (DK5, DK12).
        assert_eq!(removal_refusal(&state, drive_path, &plan), None);
        let nowhere = "/org/freedesktop/UDisks2/drives/nowhere";
        assert!(removal_refusal(&state, nowhere, &teardown_plan(&state, nowhere)).is_some());
        let mut internal = state.clone();
        for block in &mut internal.blocks {
            if block.drive.as_deref() == Some(drive_path) {
                block.hint_system = true;
            }
        }
        let refusal = removal_refusal(&internal, drive_path, &plan).expect("internal drive");
        assert!(refusal.contains("not a removable drive"), "{refusal}");
        let mut holding_home = state.clone();
        for block in &mut holding_home.blocks {
            if block.path == plain_path {
                block.mount_points = vec!["/var/home".into()];
            }
        }
        let refusal = removal_refusal(&holding_home, drive_path, &plan).expect("system mount");
        assert!(refusal.contains("/var/home"), "{refusal}");
    }

    #[test]
    fn unlock_command_debug_redacts_passphrase() {
        let cmd = UdisksCommand::Unlock {
            path: "/org/freedesktop/UDisks2/block_devices/sda1".into(),
            passphrase: Zeroizing::new("super-secret-passphrase".into()),
            read_only: false,
            reply: None,
        };
        let dbg = format!("{cmd:?}");
        assert!(!dbg.contains("super-secret-passphrase"));
        assert!(dbg.contains("<redacted>"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn udisks_model_mirrors_and_runs_mount_unlock_and_safe_removal() {
        let bus = TestBus::start();
        let calls = Arc::new(Mutex::new(Vec::new()));

        let drive_path = "/org/freedesktop/UDisks2/drives/stick";
        let enc_path = "/org/freedesktop/UDisks2/block_devices/sda1";
        let clear_path = "/org/freedesktop/UDisks2/block_devices/dm_0";

        let _server = bus
            .builder()
            .serve_at(ROOT, ObjectManager)
            .serve_at(
                drive_path,
                FakeDrive {
                    calls: calls.clone(),
                    path: drive_path,
                },
            )
            .serve_at(
                enc_path,
                FakeEncrypted {
                    calls: calls.clone(),
                    path: enc_path,
                    cleartext: clear_path,
                },
            )
            .serve_at(
                clear_path,
                FakeFilesystem {
                    calls: calls.clone(),
                    path: clear_path,
                    mount_result: "/run/media/ada/Data",
                },
            )
            .name(UDISKS2)
            .build()
            .await
            .expect("udisks server");

        let buses = Buses::with(bus.client().await);
        let (mut state_rx, cmd_tx) = spawn(&Handle::current(), buses);

        wait_state(&mut state_rx, |s| s.available).await;

        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UdisksCommand::Unlock {
                path: enc_path.into(),
                passphrase: Zeroizing::new("hunter2".into()),
                read_only: false,
                reply: Some(reply_tx),
            })
            .unwrap();
        assert_eq!(reply_rx.await.unwrap().unwrap(), clear_path);

        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UdisksCommand::Mount {
                path: clear_path.into(),
                read_only: true,
                reply: Some(reply_tx),
            })
            .unwrap();
        assert_eq!(reply_rx.await.unwrap().unwrap(), "/run/media/ada/Data");

        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UdisksCommand::Unmount {
                path: clear_path.into(),
                reply: Some(reply_tx),
            })
            .unwrap();
        reply_rx.await.unwrap().unwrap();

        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UdisksCommand::Lock {
                path: enc_path.into(),
                reply: Some(reply_tx),
            })
            .unwrap();
        reply_rx.await.unwrap().unwrap();

        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UdisksCommand::SafelyRemove {
                drive_path: drive_path.into(),
                reply: Some(reply_tx),
            })
            .unwrap();
        reply_rx.await.unwrap().unwrap();

        // A drive udisks does not list is refused, and nothing is called for it.
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UdisksCommand::SafelyRemove {
                drive_path: "/org/freedesktop/UDisks2/drives/Nowhere".into(),
                reply: Some(reply_tx),
            })
            .unwrap();
        assert!(reply_rx.await.unwrap().is_err());

        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                format!("Unlock({enc_path}, len=7, ro=false)"),
                format!("Mount({clear_path}, ro=true)"),
                format!("Unmount({clear_path}, force=false)"),
                format!("Lock({enc_path})"),
                format!("PowerOff({drive_path})"),
            ]
        );
    }

    /// Both a click with a reply and one without are refused while there is no bus.
    #[tokio::test(flavor = "current_thread")]
    async fn disks_are_shown_again_after_the_connection_closes_and_no_command_is_sent_later() {
        let bus = TestBus::start();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let path = "/org/freedesktop/UDisks2/block_devices/sda1";
        let _server = bus
            .builder()
            .serve_at(ROOT, ObjectManager)
            .serve_at(
                path,
                FakeFilesystem {
                    calls: calls.clone(),
                    path,
                    mount_result: "/run/media/ada/Data",
                },
            )
            .name(UDISKS2)
            .build()
            .await
            .expect("udisks server");
        let mount = |read_only, reply| UdisksCommand::Mount {
            path: path.into(),
            read_only,
            reply,
        };
        let buses = Buses::at(Handle::current(), &bus.address);
        let (mut state_rx, cmd_tx) = spawn(&Handle::current(), buses.clone());
        wait_state(&mut state_rx, |s| s.available).await;
        crate::testbus::cut(&buses, Bus::System).await;
        wait_state(&mut state_rx, |s| !s.available && s.drives.is_empty()).await;
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx.send(mount(true, Some(reply_tx))).unwrap();
        cmd_tx.send(mount(true, None)).unwrap();
        let reply = timeout(WAIT, reply_rx).await.expect("answered in time");
        assert!(reply.expect("answered").is_err());
        wait_state(&mut state_rx, |s| s.available).await;
        assert_eq!(state_rx.borrow().refused, 2);
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx.send(mount(false, Some(reply_tx))).unwrap();
        reply_rx.await.unwrap().unwrap();
        assert_eq!(*calls.lock().unwrap(), [format!("Mount({path}, ro=false)")]);
    }
}
