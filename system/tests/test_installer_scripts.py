"""Runs the installer's own scripts: the %pre that refuses a machine without UEFI or
x86-64-v3, the %pre that decides which disk is shown already selected, the %post that gives
the login screen the keyboard and the %post that requests the MOK enrolment
(system/athanor-install.ks, doc_kernel_profile.md D3, D14 and section 4;
doc_platform_experience.md section 1; doc_languages.md LN10).

Each block is taken from the kickstart as it ships and run with bash, with the paths it
touches moved into a temporary directory and mokutil, chvt, fgconsole, mountpoint and
systemctl replaced by recording stubs; lsblk and findmnt answer from a list of invented
disks, so no test reads the disks of the machine. scripts/verify.py installer checks that
the ISO's kickstart and the acceptance test's carry the same machine check and MOK request.

python3 -B -m unittest discover -s system/tests
"""

import hashlib
import importlib.util
import json
import os
import pathlib
import re
import shutil
import subprocess
import tempfile
import textwrap
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("verify", ROOT / "scripts" / "verify.py")
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)

SECTIONS = verify.kickstart_sections(
    verify.kickstart_text(ROOT, "system/athanor-install.ks")
)
PRE = next(s for s in SECTIONS if s.startswith("%pre"))
DISKS = next((s for s in SECTIONS if "ignoredisk" in s), "")
KEYBOARD = next((s for s in SECTIONS if "XKB" in s), "")
MOK = next(s for s in SECTIONS if "mokutil --import" in s)
ALPHABET = "bcdefghjknprstuvx"
SECURE_BOOT_VARIABLE = "SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c"

# Records every call, answers --test-key from a state file, and stands in for the hash with
# a digest of the password, which is enough to tell which password a request was made for.
MOKUTIL = textwrap.dedent(
    """\
    #!/usr/bin/env python3
    import hashlib, json, os, sys
    state_path = os.environ["MOK_STATE"]
    state = json.load(open(state_path))
    args = sys.argv[1:]
    with open(os.environ["MOK_LOG"], "a") as log:
        log.write(" ".join(args) + "\\n")
    if args[0] == "--test-key":
        if state.get("broken"):
            print("Failed to read efivars", file=sys.stderr)
            sys.exit(255)
        if state.get("enrolled"):
            print(f"{args[1]} is already enrolled")
        elif state.get("request"):
            print(f"{args[1]} is already in the enrollment request")
        else:
            print(f"{args[1]} is not enrolled")
            sys.exit(1)
    elif args[0] == "--revoke-import":
        state["request"] = None
    elif args[0] == "--generate-hash":
        first, second = sys.stdin.readline(), sys.stdin.readline()
        print("input password: ")
        print("input password again: ")
        if first != second:
            sys.exit(1)
        print("$6$stub$" + hashlib.sha256(first.strip().encode()).hexdigest())
    elif args[0] == "--timeout":
        state["timeout"] = args[1]
    elif args[0] == "--import":
        assert args[2:] == ["--hash-file", os.environ["MOK_DEV"] + "/stdin"], args
        # As mokutil does: a certificate already in the request is skipped, and the
        # request keeps the password it was made with.
        if state.get("request"):
            print(f"SKIP: {args[1]} is already in the enrollment request")
        else:
            state["request"] = sys.stdin.read()
    else:
        sys.exit(f"unexpected mokutil call {args}")
    json.dump(state, open(state_path, "w"))
    """
)


class Block:
    """One kickstart section turned into a script whose paths live under a temporary root."""

    def __init__(self, section, tmp, cpu_levels="x86-64-v3 (supported, searched)"):
        self.tmp = tmp
        self.dev = tmp / "dev"
        self.dev.mkdir()
        (tmp / "efi" / "efivars").mkdir(parents=True)
        (tmp / "efi" / "efivars" / SECURE_BOOT_VARIABLE).write_bytes(b"\x06\x00\x00\x00\x00")
        (tmp / "esp").mkdir()
        (tmp / "active").write_text("tty0 ttyS0\n")
        (tmp / "cert.der").write_bytes(b"certificate")
        # Letters outside the alphabet are interleaved, so tr has something to throw away.
        (self.dev / "urandom").write_bytes(b"AbqcLdw3emf!ghyjzk9np rsatuvxbcdefghjk")
        (tmp / "ld.so").write_text(
            f"#!/bin/sh\necho 'Subdirectories of glibc-hwcaps directories'\necho '  {cpu_levels}'\n"
        )
        bin_dir = tmp / "bin"
        bin_dir.mkdir()
        for name in ("chvt", "systemctl", "mountpoint"):
            (bin_dir / name).write_text(
                f'#!/bin/sh\necho "{name} $*" >> "{tmp}/calls"\nexit "${{{name.upper()}_STATUS:-0}}"\n'
            )
        (bin_dir / "fgconsole").write_text("#!/bin/sh\necho 6\n")
        (bin_dir / "mokutil").write_text(MOKUTIL)
        for f in [tmp / "ld.so", *bin_dir.iterdir()]:
            f.chmod(0o755)
        self.state({})
        body = "\n".join(section.splitlines()[1:-1]) + "\n"
        for old, new in (
            ("/sys/firmware/efi", tmp / "efi"),
            ("/sys/class/tty/console/active", tmp / "active"),
            ("/lib64/ld-linux-x86-64.so.2", tmp / "ld.so"),
            ("/boot/efi", tmp / "esp"),
            ("/usr/share/athanor/secureboot/athanor-secureboot.der", tmp / "cert.der"),
            ("/run/install/athanor-disks.ks", tmp / "disks.ks"),
            ("/proc/cmdline", tmp / "cmdline"),
            ("/etc/X11/xorg.conf.d/00-keyboard.conf", tmp / "xorg.conf"),
            ("/etc/vconsole.conf", tmp / "vconsole.conf"),
            ("/sys/block/", f"{tmp}/block/"),
            ("/dev/", f"{self.dev}/"),
        ):
            body = body.replace(old, str(new))
        self.script = tmp / "block.sh"
        self.script.write_text(body)
        self.env = {
            **os.environ,
            "PATH": f"{bin_dir}:{os.environ['PATH']}",
            "MOK_STATE": str(tmp / "mok.json"),
            "MOK_LOG": str(tmp / "mok.log"),
            "MOK_DEV": str(self.dev),
        }

    def state(self, value=None):
        path = self.tmp / "mok.json"
        if value is not None:
            path.write_text(json.dumps(value))
        return json.loads(path.read_text())

    def run(self, **env):
        return subprocess.run(
            ["bash", str(self.script)],
            env={**self.env, **env},
            capture_output=True,
            text=True,
            timeout=30,
        )

    def read(self, name):
        path = self.tmp / name
        return path.read_text() if path.exists() else ""


class MachineCheck(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.tmp = pathlib.Path(self.dir.name)

    def tearDown(self):
        self.dir.cleanup()

    def test_a_uefi_v3_machine_passes_quietly(self):
        block = Block(PRE, self.tmp)
        proc = block.run()
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(block.read("calls"), "")
        self.assertEqual(block.read("dev/tty8"), "")

    def test_bios_boot_is_refused_on_screen_and_serial_then_powered_off(self):
        block = Block(PRE, self.tmp)
        shutil.rmtree(self.tmp / "efi")
        proc = block.run()
        self.assertEqual(proc.returncode, 1)
        for console in ("dev/tty8", "dev/ttyS0"):
            self.assertIn(
                "Athanor cannot be installed on this computer.", block.read(console)
            )
            self.assertIn("legacy BIOS mode", block.read(console))
        # tty0 is whichever terminal is in front: terminal 8 already carries the message.
        self.assertFalse((block.dev / "tty0").exists())
        self.assertEqual(block.read("calls"), "chvt 8\nsystemctl poweroff\n")

    def test_a_processor_without_v3_is_refused(self):
        block = Block(
            PRE, self.tmp, cpu_levels="x86-64-v3\n  x86-64-v2 (supported, searched)"
        )
        proc = block.run()
        self.assertEqual(proc.returncode, 1)
        self.assertIn("does not support x86-64-v3", block.read("dev/tty8"))
        self.assertIn("systemctl poweroff", block.read("calls"))

    def test_the_refusal_stands_when_the_power_off_does_not_happen(self):
        block = Block(PRE, self.tmp)
        shutil.rmtree(self.tmp / "efi")
        self.assertEqual(block.run(SYSTEMCTL_STATUS="1").returncode, 1)


class MokRequest(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.tmp = pathlib.Path(self.dir.name)
        self.block = Block(MOK, self.tmp)

    def tearDown(self):
        self.dir.cleanup()

    def shown_password(self):
        found = re.findall(r"One-time password: ([a-z ]+)", self.block.read("dev/tty8"))
        self.assertEqual(len(found), 1, self.block.read("dev/tty8"))
        return found[0].replace(" ", "")

    def test_a_new_request_under_a_password_shown_only_on_the_screen(self):
        proc = self.block.run()
        self.assertEqual(proc.returncode, 0, proc.stderr)
        password = self.shown_password()
        self.assertEqual(len(password), 16)
        self.assertTrue(set(password) <= set(ALPHABET), password)
        self.assertEqual(password, "bcdefghjknprstuv")
        self.assertIn(
            f"One-time password: {password[:4]} {password[4:8]}",
            self.block.read("dev/ttyS0"),
        )
        state = self.block.state()
        self.assertEqual(
            state["request"], "$6$stub$" + hashlib.sha256(password.encode()).hexdigest()
        )
        self.assertEqual(state["timeout"], "-1")
        # Anaconda logs what the script prints, and the calls are what ps would show.
        for where in (
            proc.stdout,
            proc.stderr,
            self.block.read("mok.log"),
            self.block.read("calls"),
        ):
            self.assertNotIn(password, where)
        self.assertEqual(
            (self.tmp / "esp/EFI/athanor/athanor-secureboot.der").read_bytes(),
            b"certificate",
        )
        self.assertEqual(
            self.block.read("calls"),
            "mountpoint -q " + str(self.tmp / "esp") + "\nchvt 8\nchvt 6\n",
        )

    def test_an_enrolled_certificate_needs_no_request(self):
        self.block.state({"enrolled": True})
        proc = self.block.run()
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertIn("already trusted", proc.stdout)
        self.assertNotIn("--import", self.block.read("mok.log"))
        self.assertEqual(self.block.read("dev/tty8"), "")

    def test_firmware_without_secure_boot_gets_no_request(self):
        # mokutil refuses every request there: "This system doesn't support Secure Boot".
        (self.tmp / "efi" / "efivars" / SECURE_BOOT_VARIABLE).unlink()
        proc = self.block.run()
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertIn("this firmware has no Secure Boot", proc.stdout)
        self.assertEqual(self.block.read("mok.log"), "")
        self.assertEqual(self.block.read("dev/tty8"), "")

    def test_an_image_without_the_certificate_says_so_and_installs(self):
        # An image installed from :stable before its first promotion that ships the DER.
        (self.tmp / "cert.der").unlink()
        proc = self.block.run()
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertIn("predates the Secure Boot key enrolment", proc.stdout)
        for console in ("dev/tty8", "dev/ttyS0"):
            self.assertIn("predates the Secure Boot key enrolment", self.block.read(console))
            self.assertNotIn("One-time password", self.block.read(console))
        self.assertEqual(self.block.read("mok.log"), "")
        self.assertEqual(self.block.read("calls"), "chvt 8\nchvt 6\n")
        self.assertFalse((self.tmp / "esp/EFI/athanor").exists())

    def test_a_request_left_by_an_earlier_install_is_replaced(self):
        self.block.state({"request": "$6$old$lost"})
        proc = self.block.run()
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertIn("--revoke-import", self.block.read("mok.log"))
        password = self.shown_password()
        self.assertEqual(
            self.block.state()["request"],
            "$6$stub$" + hashlib.sha256(password.encode()).hexdigest(),
        )

    def test_an_unreadable_state_stops_the_install(self):
        self.block.state({"broken": True})
        proc = self.block.run()
        self.assertEqual(proc.returncode, 1)
        self.assertIn("exited 255", proc.stderr)
        self.assertNotIn("--import", self.block.read("mok.log"))

    def test_no_esp_stops_the_install_before_the_password_is_shown(self):
        proc = self.block.run(MOUNTPOINT_STATUS="1")
        self.assertEqual(proc.returncode, 1)
        self.assertIn(
            "/boot/efi is not mounted",
            proc.stderr.replace(str(self.tmp / "esp"), "/boot/efi"),
        )
        self.assertEqual(self.block.read("dev/tty8"), "")

    def test_too_little_randomness_stops_the_install(self):
        (self.block.dev / "urandom").write_bytes(b"bcdefgh")
        proc = self.block.run()
        self.assertEqual(proc.returncode, 1)
        self.assertIn("could not draw a one-time password", proc.stderr)


NONE_SELECTED = "ignoredisk --drives=*\n"
GB = 10**9
SATA = ("sda", "disk", 500 * GB, "sata")
NVME = ("nvme0n1", "disk", 1000 * GB, "nvme")
STICK = ("sdb", "disk", 16 * GB, "usb")
DVD = ("sr0", "rom", 8 * GB, "sata")
# Block devices of the installer itself, and the hardware partitions of an eMMC.
NOT_DISKS = [
    ("loop0", "loop", GB, ""),
    ("zram0", "disk", 8 * GB, ""),
    ("mmcblk0boot0", "disk", 4 * 2**20, ""),
    ("mmcblk0rpmb", "disk", 4 * 2**20, ""),
]


@unittest.skipUnless(shutil.which("bash"), "the script is run with bash")
class DiskSelection(unittest.TestCase):
    """What the %pre writes for Anaconda. `--drives=*` ignores every disk, and an ignored
    disk is shown on the storage screen, not selected; `--only-use` selects one."""

    def choose(self, disks, medium=None, chain=None, cmdline="quiet", card="MMC", nvme="pcie", **env):
        """The file the script writes, for the disks of a machine, the device mounted as
        the medium, the devices under it (`lsblk --inverse`), and what the kernel gives as
        the kind of card of mmcblk0 and as the transport of nvme0n1."""
        with tempfile.TemporaryDirectory() as d:
            tmp = pathlib.Path(d)
            block = Block(DISKS, tmp)
            (tmp / "cmdline").write_text(f"BOOT_IMAGE=/vmlinuz {cmdline}\n")
            (tmp / "disks").write_text(
                "".join(
                    f'NAME="{n}" TYPE="{t}" '
                    + " ".join(f'{f}="{int(f in flags)}"' for f in ("RO", "RM", "HOTPLUG"))
                    + f' SIZE="{size}" TRAN="{bus}"\n'
                    for n, t, size, bus, *flags in disks
                )
            )
            for name, text in (("mmcblk0/device/type", card), ("nvme0n1/device/transport", nvme)):
                (tmp / "block" / name).parent.mkdir(parents=True)
                if text:
                    (tmp / "block" / name).write_text(f"{text}\n")
            (tmp / "chain").write_text("".join(f"{n} {t}\n" for n, t in chain or ()))
            for name, body in (
                (
                    "udevadm",
                    '[ "$*" = "settle --timeout=30" ] || exit 2\n'
                    'exit "${UDEV_STATUS:-0}"\n',
                ),
                (
                    "findmnt",
                    f'[ "$*" = "--noheadings --output SOURCE --mountpoint /run/install/repo" ] || exit 2\n'
                    f"echo {medium}\nexit {0 if medium else 1}\n",
                ),
                (
                    "lsblk",
                    f'case "$*" in\n'
                    f'"--noheadings --list --inverse --output NAME,TYPE {medium}") cat {tmp}/chain; exit ${{CHAIN_STATUS:-0}} ;;\n'
                    f'"--noheadings --nodeps --bytes --pairs --output NAME,TYPE,RO,RM,HOTPLUG,SIZE,TRAN") cat {tmp}/disks; exit ${{DISKS_STATUS:-0}} ;;\n'
                    f"*) exit 2 ;;\nesac\n",
                ),
            ):
                (tmp / "bin" / name).write_text(f"#!/bin/sh\n{body}")
                (tmp / "bin" / name).chmod(0o755)
            proc = block.run(**env)
            self.assertEqual(proc.returncode, 0, proc.stderr)
            # A missing file would stop Anaconda at the %include.
            self.assertTrue((tmp / "disks.ks").exists())
            return block.read("disks.ks")

    def from_stick(self, *disks, stick=STICK, **kwargs):
        """The ISO written on a stick: the medium is mounted from the whole device."""
        name = stick[0]
        return self.choose([*disks, stick], f"/dev/{name}", [(name, "disk")], **kwargs)

    def test_the_only_disk_is_selected_and_never_the_stick(self):
        # The names of util-linux (get_transport, misc-utils/lsblk.c).
        others = [("sda", "disk", 40 * GB, bus) for bus in ("ata", "spi")]
        emmc = ("mmcblk0", "disk", 64 * GB, "mmc")
        virtio = ("vda", "disk", 40 * GB, "virtio")
        for disk in (SATA, NVME, emmc, virtio, *others):
            self.assertEqual(
                self.from_stick(disk, *NOT_DISKS),
                f"ignoredisk --only-use={disk[0]}\n",
            )

    def test_a_dvd_drive_leaves_the_only_disk_selected(self):
        self.assertEqual(
            self.choose([NVME, DVD], "/dev/sr0", [("sr0", "rom")]),
            "ignoredisk --only-use=nvme0n1\n",
        )

    def test_the_medium_is_found_under_a_partition_or_a_mapping(self):
        for source, chain in (
            ("/dev/sdb1", [("sdb1", "part"), ("sdb", "disk")]),
            ("/dev/mapper/ventoy", [("ventoy", "dm"), ("sdb", "disk")]),
        ):
            self.assertEqual(
                self.choose([NVME, STICK], source, chain),
                "ignoredisk --only-use=nvme0n1\n",
            )

    def test_with_more_disks_none_is_selected(self):
        small = ("mmcblk0", "disk", 8 * GB, "mmc")
        external = ("sdc", "disk", 2000 * GB, "usb")
        second_path = ("sdc", "disk", 500 * GB, "fc")
        for other in (SATA, small, external, second_path):
            self.assertEqual(self.from_stick(NVME, other), NONE_SELECTED, other)

    def test_a_disk_of_unknown_size_counts(self):
        self.assertEqual(
            self.from_stick(NVME, ("sdc", "disk", "", "")), NONE_SELECTED
        )

    def test_the_only_disk_is_not_selected_when_it_is_in_doubt(self):
        for disk in (
            ("sdc", "disk", "", "usb"),
            ("sdc", "disk", "", "sata"),
            ("sdc", "disk", 500 * GB, "sata", "RO"),
            ("sdc", "disk", 500 * GB, "sata", "RM"),  # an external SATA port
            ("nvme0n1", "disk", 500 * GB, "nvme", "HOTPLUG"),  # Thunderbolt
            ("sdc", "disk", 500 * GB, "sbp"),  # FireWire
        ):
            self.assertEqual(self.from_stick(disk), NONE_SELECTED, disk)

    def test_an_sd_card_is_not_taken_for_an_emmc(self):
        for card in ("SD", None):
            self.assertEqual(
                self.from_stick(("mmcblk0", "disk", 64 * GB, "mmc"), card=card), NONE_SELECTED, card
            )

    def test_a_disk_on_the_network_is_not_selected(self):
        for name, bus in (("sda", "fc"), ("sda", "fcoe"), ("sda", "iscsi"), ("nbd0", "")):
            self.assertEqual(self.from_stick((name, "disk", 500 * GB, bus)), NONE_SELECTED, bus)
        for transport in ("tcp", "rdma", "fc", None):
            self.assertEqual(self.from_stick(NVME, nvme=transport), NONE_SELECTED, transport)

    def test_a_sas_disk_is_not_selected(self):
        # It can be a volume of an external or shared array.
        self.assertEqual(self.from_stick(("sda", "disk", 500 * GB, "sas")), NONE_SELECTED)

    def test_a_disk_on_an_unknown_transport_is_not_selected(self):
        for bus in ("", "new"):
            self.assertEqual(self.from_stick(("sda", "disk", 500 * GB, bus)), NONE_SELECTED, bus)

    def test_an_empty_card_reader_does_not_count(self):
        self.assertEqual(
            self.from_stick(NVME, ("sdc", "disk", 0, "usb")),
            "ignoredisk --only-use=nvme0n1\n",
        )

    def test_a_usb_disk_is_never_selected(self):
        # The internal disk can be out of sight (a controller in RAID mode).
        self.assertEqual(
            self.from_stick(("sdc", "disk", 2000 * GB, "usb")), NONE_SELECTED
        )

    def test_the_stick_alone_is_not_selected(self):
        self.assertEqual(self.from_stick(), NONE_SELECTED)

    def test_an_unknown_medium_selects_nothing(self):
        # Started from the network, from an ISO file kept on a disk, or not mounted.
        for disks in ([NVME], [NVME, STICK]):
            self.assertEqual(self.choose(disks), NONE_SELECTED)
            self.assertEqual(
                self.choose(disks, "/dev/loop0", [("loop0", "loop")]), NONE_SELECTED
            )

    def test_a_failed_reading_selects_nothing(self):
        for failure in ("UDEV_STATUS", "CHAIN_STATUS", "DISKS_STATUS"):
            self.assertEqual(self.from_stick(NVME, **{failure: "1"}), NONE_SELECTED)

    def test_the_rescue_entry_ignores_no_disk(self):
        # Anaconda looks for the system to repair only on disks that are not ignored.
        self.assertEqual(
            self.from_stick(NVME, SATA, cmdline="inst.rescue quiet"),
            "# rescue mode: no disk is ignored\n",
        )

    def test_both_install_kickstarts_decide_and_read_the_answer(self):
        for relative in ("system/athanor-install.ks", "system/disk_config/iso.toml"):
            text = verify.kickstart_text(ROOT, relative)
            self.assertTrue(DISKS in verify.kickstart_sections(text), relative)
            lines = text.splitlines()
            self.assertEqual(
                lines.count("%include /run/install/athanor-disks.ks"), 1, relative
            )

    def test_the_install_kickstarts_leave_the_disks_to_the_person(self):
        # Any of these erases or lays out a disk without asking.
        for relative in ("system/athanor-install.ks", "system/disk_config/iso.toml"):
            words = {
                line.split()[0]
                for line in verify.kickstart_text(ROOT, relative).splitlines()
                if line.strip()
            }
            self.assertFalse(
                words & {"clearpart", "zerombr", "autopart", "part", "partition"},
                relative,
            )


CONSOLE = 'KEYMAP="us"\nFONT="eurlatgr"\n'


def xorg_conf(**values):
    """00-keyboard.conf as systemd-localed writes it for Anaconda (x11_write_data,
    src/locale/localed-util.c)."""
    options = "".join(
        f'        Option "Xkb{name.title()}" "{value}"\n' for name, value in values.items()
    )
    return (
        "# Written by systemd-localed(8), read by systemd-localed and Xorg.\n"
        'Section "InputClass"\n        Identifier "system-keyboard"\n'
        f'        MatchIsKeyboard "on"\n{options}EndSection\n'
    )


@unittest.skipUnless(shutil.which("bash"), "the script is run with bash")
class LoginKeyboard(unittest.TestCase):
    """What the %post adds to vconsole.conf, which athanor-greeter-session reads."""

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.runs = 0

    def install(self, xorg, vconsole=CONSOLE, broken=None):
        """The vconsole.conf the script leaves, None for no file, and what it logs."""
        self.runs += 1
        tmp = pathlib.Path(self.dir.name) / str(self.runs)
        tmp.mkdir()
        block = Block(KEYBOARD, tmp)
        for name, text in (("xorg.conf", xorg), ("vconsole.conf", vconsole)):
            if text is not None:
                (tmp / name).write_text(text)
        if broken:
            (tmp / "bin" / broken).write_text("#!/bin/sh\nexit 1\n")
            (tmp / "bin" / broken).chmod(0o755)
        proc = block.run()
        self.status = proc.returncode
        path = tmp / "vconsole.conf"
        self.mode = path.stat().st_mode & 0o777 if path.exists() else None
        self.assertEqual([p.name for p in tmp.glob("vconsole.conf?*")], [])
        return block.read("vconsole.conf") if path.exists() else None, proc.stdout + proc.stderr

    def test_the_layout_of_the_installer_is_added(self):
        for values, lines in (
            ({"layout": "it", "model": "pc105"}, "XKBLAYOUT=it\nXKBMODEL=pc105\n"),
            (
                {"layout": "us", "model": "pc105+inet", "variant": "intl"},
                "XKBLAYOUT=us\nXKBMODEL=pc105+inet\nXKBVARIANT=intl\n",
            ),
            (
                {"layout": "us,it", "variant": "intl,", "options": "grp:alt_shift_toggle"},
                "XKBLAYOUT=us,it\nXKBVARIANT=intl,\nXKBOPTIONS=grp:alt_shift_toggle\n",
            ),
        ):
            text, _ = self.install(xorg_conf(**values))
            self.assertEqual((text, self.status), (CONSOLE + lines, 0))
            self.assertEqual(self.mode, 0o644)

    def test_a_layout_without_a_console_keymap_is_saved_alone(self):
        # Anaconda writes no vconsole.conf then (KeyboardInstallationTask).
        text, _ = self.install(xorg_conf(layout="ge"), vconsole=None)
        self.assertEqual((text, self.mode, self.status), ("XKBLAYOUT=ge\n", 0o644, 0))

    def test_the_file_stays_as_it_was_when_no_layout_can_be_read(self):
        for xorg in (
            None,
            "",
            "\0\xff not a configuration\n",
            xorg_conf(model="pc105"),
            xorg_conf(layout=""),
            xorg_conf(layout="us", variant="a b"),
            xorg_conf(layout='us" "it'),
            '# Option "XkbLayout" "it"\n',
            'Option "XkbLayout" "it\n',
        ):
            for vconsole in (CONSOLE, None):
                text, output = self.install(xorg, vconsole)
                self.assertEqual((text, self.status), (vconsole, 0), xorg)
                self.assertIn("stays as it is", output)

        # So does a file that cannot be read.
        text, output = self.install(xorg_conf(layout="it"), broken="awk")
        self.assertEqual((text, self.status), (CONSOLE, 0))
        self.assertIn("stays as it is", output)

    def test_a_value_is_never_run(self):
        marker = pathlib.Path(self.dir.name) / "ran"
        for value in (f"us;touch {marker}", f"$(touch {marker})", f"`touch {marker}`"):
            for name in ("layout", "variant"):
                text, _ = self.install(xorg_conf(**{"layout": "us", name: value}))
                self.assertFalse(marker.exists(), value)
                self.assertEqual(text, CONSOLE)

    def test_a_file_without_a_last_newline_keeps_its_lines_apart(self):
        text, _ = self.install(xorg_conf(layout="it"), CONSOLE.rstrip("\n"))
        self.assertEqual(text, CONSOLE + "XKBLAYOUT=it\n")

    def test_a_layout_already_there_is_kept(self):
        kept = CONSOLE + "XKBLAYOUT=de\n"
        self.assertEqual(self.install(xorg_conf(layout="it"), kept)[0], kept)

    def test_a_failed_write_leaves_the_file_whole(self):
        for command in ("chmod", "mv"):
            text, _ = self.install(xorg_conf(layout="it"), broken=command)
            self.assertEqual(text, CONSOLE, command)
            self.assertNotEqual(self.status, 0, command)
        # Anaconda logs that status, and stops only for a section with this option.
        self.assertNotIn("--erroronfail", KEYBOARD.splitlines()[0])

    def test_the_login_screen_reads_the_layout(self):
        path = ROOT / "forge/specs/athanor-system-config/tests/test_greeter_session.py"
        spec = importlib.util.spec_from_file_location("greeter_session", path)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        greeter = module.GreeterSession("session_environment")
        for values in (
            {"layout": "it", "model": "pc105"},
            {"layout": "us", "model": "pc105", "variant": "intl"},
            {"layout": "us,it", "variant": "intl,", "options": "grp:alt_shift_toggle"},
        ):
            text, _ = self.install(xorg_conf(**values))
            env = greeter.session_environment('LANG="it_IT.UTF-8"\n', text)
            self.assertEqual(
                {k: v for k, v in env.items() if k.startswith("XKB_DEFAULT_")},
                {f"XKB_DEFAULT_{name.upper()}": value for name, value in values.items()},
            )

    def test_every_installing_kickstart_carries_the_block(self):
        self.assertIn("XKB", KEYBOARD)
        for relative in verify.INSTALLER_KICKSTARTS:
            text = verify.kickstart_text(ROOT, relative)
            self.assertTrue(KEYBOARD in verify.kickstart_sections(text), relative)


if __name__ == "__main__":
    unittest.main()
