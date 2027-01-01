//! The user's settings files, read only on the disk the user's home is on: a file system mounted
//! in the home is not entered, and a home on a file system that a program or a network serves is
//! not read. For the session lock and the idle daemon (doc_lock_and_prompts.md, LP14;
//! doc_session_daemons.md, SD3).

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{openat2, readlinkat, OFlag, OpenHow, ResolveFlag};

/// The file systems the kernel serves itself, from a disk, an image or the memory: those of the
/// image's kernel, by the names `/proc/self/mountinfo` gives them. Not `fuseblk`, a disk a program
/// serves, nor a cluster's (`gfs2`, `ocfs2`).
const LOCAL: [&str; 27] = [
    "affs", "befs", "bcachefs", "btrfs", "erofs", "exfat", "ext2", "ext3", "ext4", "f2fs", "hfs",
    "hfsplus", "iso9660", "jfs", "minix", "msdos", "nilfs2", "ntfs", "ntfs3", "overlay", "romfs",
    "squashfs", "tmpfs", "udf", "ufs", "vfat", "xfs",
];

/// The user's home, held open: what is mounted over it later changes nothing of what is read, and
/// what is mounted in it, on the way to a file, is an error for that file.
#[derive(Debug)]
pub struct Home {
    /// The home, or why nothing of it is read.
    folder: Result<OwnedFd, io::ErrorKind>,
    /// `$XDG_CONFIG_HOME` beneath it.
    config: PathBuf,
    /// The home's path, for the journal to name a file by.
    path: PathBuf,
}

impl Home {
    /// The home the environment names. Open it once, at the start: it reads `/proc`, which a
    /// confinement may hide.
    pub fn open() -> Home {
        let config = crate::dconf::config_home().unwrap_or_default();
        let home = crate::dconf::var("HOME").filter(|home| config.starts_with(home));
        // A configuration directory elsewhere is held itself.
        let home = home.unwrap_or_else(|| config.clone());
        Home::at(&home, config.strip_prefix(&home).unwrap_or(&config))
    }

    /// The home `home`, whose configuration directory is `config` beneath it.
    pub fn at(home: &Path, config: &Path) -> Home {
        let folder = local(home).map_err(|error| {
            tracing::warn!(%error, home = %home.display(), "the user's settings are not read");
            error.kind()
        });
        let linked = folder.as_ref().ok();
        let linked = linked.and_then(|folder| linked_config(folder, home, config));
        Home {
            config: linked.unwrap_or_else(|| config.to_owned()),
            path: home.to_owned(),
            folder,
        }
    }

    /// `$XDG_CONFIG_HOME` beneath the home.
    pub fn config(&self) -> &Path {
        &self.config
    }

    /// The home held open, or why nothing of it is read: a confinement grants what is beneath it.
    pub fn folder(&self) -> io::Result<BorrowedFd<'_>> {
        Ok(self.folder.as_ref().map_err(|kind| *kind)?.as_fd())
    }

    /// The path of `path`, beneath `$XDG_CONFIG_HOME`, for the journal: nothing is opened by it.
    pub(crate) fn name(&self, path: &Path) -> PathBuf {
        self.path.join(&self.config).join(path)
    }

    /// The file `path` beneath `$XDG_CONFIG_HOME`, opened to be read; one that is a link is
    /// opened only when `follow` holds.
    pub fn file(&self, path: &Path, follow: bool) -> io::Result<File> {
        let mut flags = OFlag::O_RDONLY | OFlag::O_NONBLOCK | OFlag::O_NOCTTY;
        flags.set(OFlag::O_NOFOLLOW, !follow);
        Ok(self.open_beneath(&self.config.join(path), flags)?.into())
    }

    /// The directory `path` beneath the home, held to be named, not read.
    pub(crate) fn dir(&self, path: &Path) -> io::Result<OwnedFd> {
        self.open_beneath(path, OFlag::O_PATH | OFlag::O_DIRECTORY)
    }

    fn open_beneath(&self, path: &Path, flags: OFlag) -> io::Result<OwnedFd> {
        beneath(self.folder()?, &Path::new(".").join(path), flags)
    }
}

/// The times an open the kernel gives up with `EAGAIN` is tried ([`beneath`]).
const TRIES: usize = 3;

/// `path` from `folder`, on the mount `folder` is on: a way through another one is an error, and
/// so is a link that leads out of `folder` or starts from `/`, on its disk too.
fn beneath(folder: impl AsFd, path: &Path, flags: OFlag) -> io::Result<OwnedFd> {
    let how = OpenHow::new().flags(flags | OFlag::O_CLOEXEC).resolve(
        ResolveFlag::RESOLVE_BENEATH
            | ResolveFlag::RESOLVE_NO_XDEV
            | ResolveFlag::RESOLVE_NO_MAGICLINKS,
    );
    // EAGAIN: something was renamed or mounted, anywhere in the system, while the kernel followed
    // a `..`, as a link may hold.
    for _ in 1..TRIES {
        match openat2(&folder, path, how) {
            Err(Errno::EAGAIN) => {}
            opened => return Ok(opened?),
        }
    }
    Ok(openat2(folder, path, how)?)
}

/// `folder`, opened once each directory above it, then itself, is known to be on one of
/// [`LOCAL`].
fn local(folder: &Path) -> io::Result<OwnedFd> {
    let mut above: Vec<&Path> = folder.ancestors().collect();
    above.reverse();
    let mut held = Err(io::ErrorKind::NotFound.into());
    for dir in above {
        let opened: OwnedFd = OpenOptions::new()
            .read(true)
            .custom_flags((OFlag::O_PATH | OFlag::O_DIRECTORY).bits())
            .open(dir)?
            .into();
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", opened.as_raw_fd()))?;
        let mount = info.lines().find_map(|line| line.strip_prefix("mnt_id:"));
        // Read now, so that the mount just opened is among them, however new.
        let mounts = fs::read("/proc/self/mountinfo")?;
        let mounts = String::from_utf8_lossy(&mounts);
        let kind = mount.and_then(|mount| file_system(&mounts, mount.trim()));
        if !kind.is_some_and(|kind| LOCAL.contains(&kind)) {
            let kind = kind.unwrap_or("an unknown file system");
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{} is on {kind}", dir.display()),
            ));
        }
        held = Ok(opened);
    }
    held
}

/// The type of the file system of the mount `id` in `mounts`, the text of a `mountinfo`
/// (`proc_pid_mountinfo(5)`).
fn file_system<'a>(mounts: &'a str, id: &str) -> Option<&'a str> {
    let mount = mounts
        .lines()
        .find(|line| line.split(' ').next() == Some(id))?;
    mount.split_once(" - ")?.1.split(' ').next()
}

/// Where `config` leads when it is an absolute link to another folder of `home`, which is
/// `folder`: such a link starts again from `/`, on another mount. A relative one needs nothing.
fn linked_config(folder: &OwnedFd, home: &Path, config: &Path) -> Option<PathBuf> {
    let link = beneath(folder, config, OFlag::O_PATH | OFlag::O_NOFOLLOW).ok()?;
    let target = PathBuf::from(readlinkat(&link, "").ok()?);
    let real = fs::read_link(format!("/proc/self/fd/{}", folder.as_raw_fd())).ok()?;
    // `/home` is a link to `/var/home`: the home has both names.
    let short = Path::new("/").join(real.strip_prefix("/var").unwrap_or(&real));
    let mut names = [home, real.as_path(), short.as_path()].into_iter();
    let within = names.find_map(|home| target.strip_prefix(home).ok())?;
    // `..` may leave the home again.
    let stays = !within.components().any(|part| part == Component::ParentDir);
    stays.then(|| within.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_type_of_a_mount_is_the_one_after_the_dash() {
        let mounts = "36 35 98:0 /a /home/u rw,noatime master:1 - ext4 /dev/sda1 rw\n\
                      361 36 0:52 / /home/u/a\\040-\\040b rw - fuse.sshfs host:/ rw\n\
                      37 35 0:53 / /mnt rw shared:2 master:1 - nfs4 host:/ rw\n";
        for (id, kind) in [
            ("36", Some("ext4")),
            ("361", Some("fuse.sshfs")),
            ("37", Some("nfs4")),
            ("3", None),
            ("", None),
        ] {
            assert_eq!(file_system(mounts, id), kind, "{id}");
        }
    }

    #[test]
    fn a_file_has_the_name_of_the_home_that_was_opened() {
        let home = Home::at(Path::new("/missing/u"), Path::new(".config"));
        let name = home.name(Path::new("dconf/user"));
        assert_eq!(name, Path::new("/missing/u/.config/dconf/user"));
    }
}
