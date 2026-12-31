# Kickstart for Athanor OS bare-metal, interactive install.
#
# This kickstart is public: it must not carry any one person's account, password or
# disk. It sets what defines the system -- the bootc image and the hardened boot line --
# and leaves what belongs to the person -- keyboard,
# time zone, disk layout and the user account -- to Anaconda's interactive screens.
#
# Anaconda goes interactive for exactly the directives that are absent here: with no
# `part`/`autopart`/`clearpart` it asks for the disk, and with no `user` it asks the
# person to create their account in the GUI. The account is a classic one in
# /etc/passwd: systemd-homed stays disabled until a homed specification with a migration
# exists (decision 0045), so nothing about the account needs to be scripted here.

lang en_US.UTF-8

# The kernel command line comes from the image: bootc applies the kargs.d files of
# athanor-kernel-profile (and of athanor-nvidia-config on the GPU variants) to the
# deployment it installs, so the kickstart adds none of its own. Every module must be
# signed (CONFIG_MODULE_SIG_FORCE, lockdown=integrity): the NVIDIA ones by the project
# module signing key compiled into Azoth. Secure Boot also needs the project Secure Boot
# certificate enrolled as a MOK at first boot.

# The bootc image is the identity of the system, not a user choice. This kickstart
# installs the promoted build that :stable names, and the second %post below leaves the
# machine following :stable with the signature policy enforced (doc_update_delivery.md
# UD2). The pull itself is not verified: the installer's own policy does not carry the
# project key. The first update the machine takes is.
ostreecontainer --url=ghcr.io/ars-regia/athanor-system:stable --transport=registry

# The root account stays locked: administration is through the wheel user Anaconda
# creates. No user is declared here, so Anaconda asks the installer to create one.
rootpw --lock

# Remote login is off on new installs (doc_software.md, decision 2): sshd is not enabled.
# The firewall stays as the image ships it (ADR-0089, decision 2: public allows neither ssh nor
# mdns). Without this, Anaconda runs `firewall-offline-cmd --enabled --service=ssh`, which writes
# a local /etc/firewalld/zones/public.xml with ssh open; the image's preset enables firewalld.
firewall --use-system-defaults
services --disabled=sshd

# Disk layout is the installer's choice: no clearpart/part/autopart here, so Anaconda
# opens its partitioning screen. Accounts are classic: the image disables systemd-homed by preset.
# The second %pre below writes this file: which disk that screen shows already selected.
%include /run/install/athanor-disks.ks

reboot

%pre --erroronfail
# Athanor installs on UEFI machines with an x86-64-v3 processor, and on no other
# (doc_kernel_profile.md D3 and D14, A2-22), so this script refuses any other machine
# before the installer touches a disk. The dynamic loader lists the x86-64 levels the
# processor supports; a legacy BIOS boot leaves no /sys/firmware/efi.
#
# %pre runs before Anaconda opens its screens, and a %pre that fails ends Anaconda with a
# traceback rather than a message. So the script states the reason itself, on virtual
# terminal 8, which it brings to the front, and on every serial console of the kernel, then
# waits for Enter on that terminal and switches the machine off. The exit status is the
# backstop if the power-off does not happen.
# ponytail: Enter is read from terminal 8 only; on a serial-only machine the message shows
# and the installer waits until the machine is switched off by hand.
set -eu
reason=''
if [ ! -d /sys/firmware/efi ]; then
    reason='The installer was started in legacy BIOS mode, and Athanor needs UEFI.
Switch off CSM or legacy boot in the firmware settings, then start the
installer again in UEFI mode.'
elif ! /lib64/ld-linux-x86-64.so.2 --help | grep -q 'x86-64-v3 (supported'; then
    reason='This processor does not support x86-64-v3 (AVX2, BMI2, FMA, MOVBE), and
Athanor needs it: Intel Core from Haswell (2013) on, AMD from Excavator (2015)
on. Many Intel Atom, Celeron and Pentium processors lack it.'
fi
if [ -z "$reason" ]; then
    exit 0
fi
show() {
    for console in $(cat /sys/class/tty/console/active); do
        case $console in
            tty[0-9]*) ;;
            *) echo "$1" >> "/dev/$console" ;;
        esac
    done
    echo "$1" >> /dev/tty8
}
chvt 8
show "
Athanor cannot be installed on this computer.

$reason

Nothing has been written to any disk. Press Enter to switch the computer off.
"
read -r _ < /dev/tty8
systemctl poweroff
exit 1
%end

%pre --erroronfail --interpreter=/usr/bin/bash
# Decide which disk the storage screen shows already selected (doc_platform_experience.md,
# section 1). Given a kickstart, Anaconda selects every disk it is not told to ignore, the
# medium it was started from included (select_default_disks,
# pyanaconda/modules/storage/disk_selection/selection.py, branch fedora-45). An ignored
# disk stays on that screen, not selected, for the person to choose. This script only
# writes the directive the %include above reads; it touches no disk.
#
# One disk is selected only when it is the only one beside the medium, is writable, is on a
# transport found inside a computer, and is not marked as removable or external. Every
# doubt leaves all of them ignored.
#
# shortcut: Anaconda turns the * into the names of the disks present as it reads this file,
# so a disk attached later is not ignored, and is selected. An --only-use of a device that
# is no disk would cover it, but pressing Done with nothing selected drops that list
# (reset_storage, pyanaconda/ui/lib/storage.py) and then selects every disk. To be replaced
# when image-builder can start Anaconda without a kickstart, whose own rule selects one disk
# or none.
set -eu
answer=/run/install/athanor-disks.ks

# The rescue entry of the ISO's menu loads this kickstart too, and Anaconda looks for the
# system to repair only on the disks that are not ignored.
if grep -qw 'inst[.]rescue' /proc/cmdline; then
    echo '# rescue mode: no disk is ignored' > "$answer"
    exit 0
fi
echo 'ignoredisk --drives=*' > "$answer"

if ! udevadm settle --timeout=30 ||
    ! source=$(findmnt --noheadings --output SOURCE --mountpoint /run/install/repo) ||
    ! under=$(lsblk --noheadings --list --inverse --output NAME,TYPE "$source") ||
    ! devices=$(lsblk --noheadings --nodeps --bytes --pairs --output NAME,TYPE,RO,RM,HOTPLUG,SIZE,TRAN); then
    echo "athanor: the installation medium or the disks cannot be read: no disk is selected"
    exit 0
fi

# The disks the medium is on, or the drive that holds it. An ISO file on a disk shows only
# its loop device here, which names neither.
medium=' '
while read -r name type; do
    case $type in disk | rom) medium="$medium$name " ;; esac
done <<< "$under"
if [ "$medium" = ' ' ]; then
    echo "athanor: $source names no disk or drive as the medium: no disk is selected"
    exit 0
fi

only='' transport='' state='' count=0
# --pairs keeps an empty value in its place: in columns, a disk of unknown size would show
# its transport as the size.
while read -r name type ro removable hotplug size bus; do
    name=${name#NAME='"'} name=${name%'"'}
    # A size of 0 is a card reader without a card. zram and the hardware partitions of an
    # eMMC are the ones Anaconda leaves out too (modules/storage/initialization.py).
    case "$type $size $name" in
        *' SIZE="0" '* | *' zram'* | *' mmcblk'*boot* | *' mmcblk'*rpmb) continue ;;
        'TYPE="disk" '*) ;;
        *) continue ;;
    esac
    case $medium in *" $name "*) continue ;; esac
    only=$name transport=$bus state="$ro $removable $hotplug $size" count=$((count + 1))
done <<< "$devices"
# The transports lsblk names for a disk inside the computer (get_transport,
# misc-utils/lsblk.c); USB, FireWire, the network ones, none and any new one stay out, and
# so does SAS, which also reaches external and shared arrays. An SD card shares its name
# with an eMMC, and an NVMe disk on the network with a local one: the kernel tells them
# apart, except for an NVMe disk with native multipath, which stays out.
where=unknown
case $transport in
    'TRAN="sata"' | 'TRAN="ata"' | 'TRAN="spi"' | 'TRAN="virtio"') where=inside ;;
    'TRAN="mmc"') [ "$(cat "/sys/block/$only/device/type")" != MMC ] || where=inside ;;
    'TRAN="nvme"') [ "$(cat "/sys/block/$only/device/transport")" != pcie ] || where=inside ;;
esac
# HOTPLUG is set behind a port the firmware marks as external, such as Thunderbolt; without
# that mark such a disk looks internal.
case "$count $where $state" in
    *' SIZE=""') ;;
    '1 inside RO="0" RM="0" HOTPLUG="0" '*) echo "ignoredisk --only-use=$only" > "$answer" ;;
esac
echo "athanor: $count disks besides the medium$medium: $(cat "$answer")"
%end

%post
# Give the login screen the keyboard chosen in the installer. athanor-greeter-session reads
# the XKB lines of /etc/vconsole.conf (doc_languages.md LN10), and Anaconda writes only
# KEYMAP and FONT there, or no file when the console has no keymap for the layout. The
# layout itself is in the file systemd-localed wrote for Anaconda, which Anaconda copied
# here (pyanaconda/modules/localization/installation.py, branch fedora-45). localed cannot
# be asked: it has no bus in this chroot.
#
# The values are copied as text and never run. A keyboard is no reason to end an
# installation, so the section has no --erroronfail: Anaconda logs a failure and goes on.
set -eu
chosen=/etc/X11/xorg.conf.d/00-keyboard.conf
vconsole=/etc/vconsole.conf
if [ -f "$vconsole" ] && grep '^XKBLAYOUT=' "$vconsole"; then
    echo "athanor: $vconsole has a keyboard layout already and stays as it is"
    exit 0
fi
# The characters are the ones athanor-greeter-session accepts, and the + of pc105+inet.
if ! xkb=$(awk -F'"' '
    $1 ~ /^[[:space:]]*Option[[:space:]]+$/ && $2 ~ /^Xkb(Layout|Model|Variant|Options)$/ {
        if (NF != 5 || $4 !~ /^[A-Za-z0-9_.@:,+-]+$/) exit 1
        if ($2 == "XkbLayout") found = 1
        print toupper($2) "=" $4
    }
    END { if (!found) exit 1 }' "$chosen"); then
    echo "athanor: no keyboard layout can be read in $chosen: $vconsole stays as it is"
    exit 0
fi
# Written aside and moved, so the file is never half written. It belongs to root, who runs
# this, and Anaconda restores the SELinux labels of /etc after these scripts
# (SetContextsTask, pyanaconda/modules/boss/installation.py).
trap 'rm -f "$vconsole.athanor"' EXIT
{
    # awk ends the last line, which cat would join to the next one.
    if [ -f "$vconsole" ]; then awk 1 "$vconsole"; fi
    echo "$xkb"
} > "$vconsole.athanor"
chmod 0644 "$vconsole.athanor"
mv "$vconsole.athanor" "$vconsole"
%end

%post --erroronfail
# Ask shim to enrol the Athanor Secure Boot certificate at the first boot
# (doc_kernel_profile.md section 4, A2-35). mokutil records the request under the SHA-512
# crypt hash of a one-time password made here; shim starts MokManager at the next boot
# whether Secure Boot is on or off, and MokManager asks for that password. A copy of the
# certificate goes on the ESP for MokManager's "Enroll key from disk".
#
# The password reaches mokutil on standard input only and the person on the screen only:
# never a command line, a file or this script's output, which Anaconda keeps in its logs.
# It is shown on virtual terminal 8 and on every serial console of the kernel, and the
# installer goes on when Enter is pressed on that terminal.
# ponytail: a terminal page, not the installer's last page: Anaconda's GTK interface gives
# kickstart scripts no page, and the web interface of ADR-0059 is not built. On a
# serial-only machine Enter is still read from terminal 8.
set -eu
cert=/usr/share/athanor/secureboot/athanor-secureboot.der
esp_dir=/boot/efi/EFI/athanor

show() {
    for console in $(cat /sys/class/tty/console/active); do
        case $console in
            tty[0-9]*) ;;
            *) echo "$1" >> "/dev/$console" ;;
        esac
    done
    echo "$1" >> /dev/tty8
}

# An image built before the certificate was shipped (one installed from :stable before
# its first promotion with it) has nothing to enrol. The installation goes on as it did
# before the request existed, and the screen says so; the ISO acceptance fails such an
# image (mok-cert-absent).
if [ ! -e "$cert" ]; then
    echo "athanor: $cert is absent: this image predates the Secure Boot key enrolment"
    previous=$(fgconsole)
    chvt 8
    show "
Athanor: this image predates the Secure Boot key enrolment, so none is requested.

With Secure Boot on, this computer cannot start the installed system: turn Secure
Boot off in the firmware settings. After the first update, an administrator
enrols the key with:

    sudo mokutil --import $cert

Press Enter to finish the installation; it goes on by itself in two minutes.
"
    status=0
    read -r -t 120 _ < /dev/tty8 || status=$?
    # Over 128: the two minutes ran out. Anything else is a terminal that cannot be read.
    [ "$status" -eq 0 ] || [ "$status" -gt 128 ]
    chvt "$previous"
    exit 0
fi

# Firmware without Secure Boot has no SecureBoot variable: shim verifies nothing there,
# mokutil refuses every request, and there is nothing to enrol.
if [ ! -e /sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c ]; then
    echo "athanor: this firmware has no Secure Boot; no certificate enrolment is requested"
    exit 0
fi

# mokutil answers in words, and its exit status is 1 both for "not enrolled" and for an
# error, so the words decide.
status=0
state=$(mokutil --test-key "$cert") || status=$?
case $state in
    *'is already enrolled'* | *'is already in db'*)
        echo "athanor: the Secure Boot certificate is already trusted: $state"
        exit 0
        ;;
    *'is already in the enrollment request'*)
        # Left by an earlier installation on this machine, under a password nobody has
        # any more: replaced, not kept.
        mokutil --revoke-import
        ;;
    *'is not enrolled'*) ;;
    *)
        echo "athanor: mokutil --test-key $cert exited $status: $state" >&2
        exit 1
        ;;
esac

# Sixteen letters out of seventeen, about 65 bits. Each letter sits on the same key on
# QWERTY, QWERTZ and AZERTY keyboards, because MokManager reads every keyboard as US, and
# none is easily misread (no i, l or o).
password=$(tr -dc bcdefghjknprstuvx < /dev/urandom | head -c 16)
if [ ${#password} -ne 16 ]; then
    echo "athanor: could not draw a one-time password" >&2
    exit 1
fi
if ! hash=$( { echo "$password"; echo "$password"; } | mokutil --generate-hash | grep '^[$]6[$]'); then
    echo "athanor: mokutil --generate-hash gave no SHA-512 crypt hash" >&2
    exit 1
fi

# MokManager then waits for the person instead of counting down 10 seconds.
mokutil --timeout -1
printf '%s' "$hash" | mokutil --import "$cert" --hash-file /dev/stdin
case $(mokutil --test-key "$cert") in
    *'is already in the enrollment request'*) ;;
    *)
        echo "athanor: mokutil recorded no enrolment request for $cert" >&2
        exit 1
        ;;
esac
if ! mountpoint -q /boot/efi; then
    echo "athanor: /boot/efi is not mounted, so the certificate cannot go on the ESP" >&2
    exit 1
fi
mkdir -p "$esp_dir"
cp "$cert" "$esp_dir/athanor-secureboot.der"

grouped="${password:0:4} ${password:4:4} ${password:8:4} ${password:12:4}"
previous=$(fgconsole)
chvt 8
show "
Athanor: write down this one-time password before the computer restarts.

    One-time password: $grouped

Athanor signs its kernel with its own Secure Boot key. At the first restart a
blue screen, Shim UEFI key management, asks for this password to trust that key.
Type the 16 letters without the spaces:

  1. Choose Enroll MOK, then Continue, then Yes.
  2. Type the password and press Enter.
  3. Choose Reboot.

If the key is not enrolled there, a computer with Secure Boot on returns to that
screen at every start and waits 10 seconds for a key: press one, choose Enroll
key from disk, then the EFI partition, EFI, athanor, athanor-secureboot.der.
With Secure Boot off, Athanor starts and offers the enrolment again.

Press Enter to finish the installation.
"
read -r _ < /dev/tty8
chvt "$previous"
%end

%post --erroronfail
set -eu
# Anaconda writes a / line into /etc/fstab (subvol=root,compress=zstd:1,...,ro). On a
# composefs root that line can only fail: systemd-remount-fs.service tries to apply its
# options to the overlay mounted on /, the overlay refuses the reconfiguration, and the
# unit fails on every boot (Fedora Atomic SIG issue 72, rhbz#2348934, bootc issue 971).
# The root is mounted by the initrd from root= and rootflags= on the kernel command line,
# so the line is removed whatever the root file system is.
awk '$1 ~ /^#/ || $2 != "/"' /etc/fstab > /etc/fstab.athanor
mv /etc/fstab.athanor /etc/fstab
# A btrfs root loses compress=zstd:1 with that line, so the option moves to the kernel
# command line of this installation only; any other root file system gets nothing, since
# ext4 and xfs refuse the option and would not mount.
#
# The command must run without --sysroot. `ostree admin instutil set-kargs` then resolves
# the sysroot to /, which in this chroot is the deployment, and finds the deployment it
# has to edit by reading boot/loader.<bootversion>/entries -- the real /boot, which
# PrepareOSTreeMountTargetsTask bind-mounts into the deployment before the scripts run.
# Naming --sysroot=/sysroot instead fails: the same task binds the physical root there
# with a plain --bind (recurse=False), and a non-recursive bind does not carry the /boot
# mount of the physical root, so /sysroot/boot is an empty directory, ostree reads no
# bootloader entry and reports "Unable to find a deployment in sysroot". That aborted
# every install in ISO acceptance run 35280318314; it is reproducible outside an
# installer against any sysroot whose boot/ holds no loader entries. Anaconda's own
# ConfigureBootloader issues the identical call, chrooted into this same system root and
# without --sysroot (pyanaconda/modules/payloads/payload/rpm_ostree/installation.py,
# branch fedora-45).
#
# %post scripts run after that task: the boss queues RunScriptsWithTask(KS_SCRIPT_POST)
# in the configuration queue, which follows the installation queue carrying the payload's
# post-install tasks (pyanaconda/modules/boss/installation.py, branch fedora-45). So the
# arguments ConfigureBootloader wrote -- root=, rootflags=subvol=, rw -- are already on
# the deployment, --merge keeps them and appends this one, and the initrd's
# systemd-fstab-generator joins every rootflags=. Nothing rewrites the entries after the
# scripts. The arguments belong to the deployment, so bootc carries them into every
# later deployment.
root_fstype=$(stat -f -c %T /sysroot)
if [ "$root_fstype" = btrfs ]; then
    ostree admin instutil set-kargs --merge rootflags=compress=zstd:1
fi
%end

# Installed systems follow :stable with the signature policy enforced (doc_update_delivery.md
# UD2, ADR-0114). The installer records the image it installed without a signature policy:
# Anaconda's ostreecontainer has no option for a signed reference, and on the ISO the
# builder's own %post, which runs before this one, names the run the ISO was built from
# (osbuild/image-builder issue 380). This %post rewrites that record and installs nothing:
# `--mutate-in-place` changes the origin of the deployment just written, and
# `--enforce-container-sigpolicy` makes it ostree-image-signed, so every later pull is
# verified against the policy the image ships.
# The repository is read from the record, never written out here, so the owner the image
# was built under is the one the policy names.
%post --erroronfail
set -eu
set -- /sysroot/ostree/deploy/*/deploy/*.origin
if [ "$#" -ne 1 ] || [ ! -f "$1" ]; then
    echo "expected one deployment origin, found: $*" >&2
    exit 1
fi
reference=$(sed -n 's/^container-image-reference=//p' "$1")
case $reference in
    *docker://*) image=${reference##*docker://} ;;
    ostree-unverified-registry:*) image=${reference#ostree-unverified-registry:} ;;
    *) echo "unexpected image reference '$reference' in $1" >&2; exit 1 ;;
esac
repository=${image%@*}
case ${repository##*/} in *:*) repository=${repository%:*} ;; esac
bootc switch --mutate-in-place --enforce-container-sigpolicy --transport registry "$repository:stable"
%end
