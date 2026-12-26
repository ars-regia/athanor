"""The shipped USBGuard baseline against the device classes it admits and blocks (doc_disks.md DK21)
(python3 -B -m unittest discover -s forge/specs/athanor-system-config/tests -v).

Also athanor-usbguard-internal, which admits the USB devices connected at the first boot, once
(ADR-0103 D12, DK21), run here against a fake sysfs tree.

evaluate() models the rules of the shipped policy: the file RuleFile names (rules.conf, which
system/Containerfile installs into the image's /etc/usbguard, #1948), then the *.conf files of
RuleFolder in name order (the baseline), assuming usbguard-daemon reads them in that order. The first
rule whose with-interface condition matches decides; a device no rule matches meets
ImplicitPolicyTarget. Only the forms these files use are understood (all-of, one-of, equals over
with-interface); any other form fails the test, so it cannot pass unread. Rules a person adds at run
time, and every attribute other than the interfaces, are not modelled.
"""

import fnmatch
import os
import re
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

SOURCES = Path(__file__).resolve().parents[1] / "SOURCES/etc/usbguard"
LIBEXEC = Path(__file__).resolve().parents[1] / "SOURCES/usr/libexec/athanor-usbguard-internal"
UNIT = Path(__file__).resolve().parents[1] / "SOURCES/usr/lib/systemd/system/athanor-usbguard-internal.service"
RULE = re.compile(r"^(allow|reject|block) with-interface (all-of|one-of|equals) \{ ([0-9a-f:* ]+) \}$")


def seeded_rules_conf():
    """The lines of the rules.conf system/Containerfile installs into /etc/usbguard."""
    return (SOURCES / "rules.conf").read_text().splitlines()


def baseline():
    return (SOURCES / "rules.d/10-athanor-baseline.conf").read_text().splitlines()


def rules(lines=None):
    found = []
    for line in seeded_rules_conf() + baseline() if lines is None else lines:
        if not line.strip() or line.startswith("#"):
            continue
        m = RULE.match(line)
        if not m:
            raise AssertionError(f"form the test does not model: {line}")
        found.append((m[1], m[2], m[3].split()))
    return found


def implicit_target():
    for line in (SOURCES / "usbguard-daemon.conf").read_text().splitlines():
        if line.startswith("ImplicitPolicyTarget="):
            return line.partition("=")[2]
    raise AssertionError("ImplicitPolicyTarget is not set")


def matches(rule, interfaces):
    _, quantifier, patterns = rule
    hits = [any(fnmatch.fnmatchcase(i, p) for i in interfaces) for p in patterns]
    if quantifier == "equals":
        # As the library does (Rule.hpp#setSolveEquals): the same count, and every value found.
        return len(interfaces) == len(patterns) and all(hits)
    if quantifier == "equals-ordered":  # Rule.hpp#setSolveEqualsOrdered
        return len(interfaces) == len(patterns) and all(map(fnmatch.fnmatchcase, interfaces, patterns))
    return all(hits) if quantifier == "all-of" else any(hits)


def evaluate(interfaces):
    """The target for a device that presents these interfaces ("class:subclass:protocol", lower case hex)."""
    for rule in rules():
        if matches(rule, interfaces):
            return rule[0]
    return implicit_target()


def permanent_decision(interfaces):
    """What a permanent applyDevicePolicy does to the shipped rules (usbguard 1.1.4,
    Policy::upsertRule and RuleSet::upsertRule): the first file with a rule that matches the
    device decides, where one match is replaced and more are refused; with none, the rule is
    appended to the last file."""
    for lines in (seeded_rules_conf(), baseline()):
        count = sum(matches(rule, interfaces) for rule in rules(lines))
        if count:
            return "replaced" if count == 1 else "refused"
    return "appended"


KEYBOARD = "03:01:01"
MOUSE = "03:01:02"
HUB = "09:00:00"
STORAGE = "08:06:50"
# The two sets of interfaces a hub has: one interface, or the single-TT and multi-TT settings of
# a high-speed hub (drivers/usb/core/hub.c#hub_configure, USB_HUB_PR_HS_MULTI_TT).
TT_HUB = ["09:00:01", "09:00:02"]

# The interfaces that carry storage or a network and that a kernel driver binds by class alone
# (modinfo -F alias, the modules of drivers/net and drivers/usb).
STORAGE_OR_NETWORK = [
    STORAGE,
    "08:06:62",
    "02:02:00",
    "02:02:ff",
    "02:06:00",
    "02:09:00",
    "02:0a:00",
    "02:0c:07",
    "02:0d:00",
    "02:0e:00",
    "e0:01:03",
    "ef:01:01",
    "ef:04:01",
    "14:00:01",
    "14:02:01",
]

KBD = "03:01:01"
DATA = "0a:00:00"
# A device as USBGuard sees it, every alternate setting and configuration included, and the
# target it meets when connected at boot or inserted unlocked; while the session is locked the
# daemon's InsertedDevicePolicy blocks every new device before any rule.
COMPOSITE = [
    ("keyboard", [KBD], "allow"),
    ("mouse", [MOUSE], "allow"),
    ("Wooting 60HE+", ["03:00:00", KBD, "03:00:00", "03:00:00", "03:00:00"], "allow"),
    ("Logitech PRO X 2", [MOUSE, KBD, "03:00:00"], "allow"),
    ("hub", [HUB], "allow"),
    ("hub with single and multi TT", TT_HUB, "allow"),
    ("hub of another subclass", ["09:01:00"], "allow"),
    ("keyboard and vendor", [KBD, "ff:00:00"], "allow"),
    ("keyboard and vendor network chip", [KBD, "ff:ff:00"], "allow"),
    ("headset", ["01:01:00", "01:02:00", "03:00:00"], "allow"),
    ("security key with smart card", ["03:00:00", "0b:00:00"], "allow"),
    ("keyboard and hub", [HUB, KBD], "allow"),
    ("keyboard and CDC data alone", [KBD, DATA], "allow"),
    ("no interface", [], "block"),
    ("stick", [STORAGE], "block"),
    ("hub and disk", [HUB, STORAGE], "block"),
    ("hub and UAS disk", [HUB, "08:06:62"], "block"),
    ("hub and CDC network", [HUB, "02:06:00", DATA], "block"),
    ("hub and RNDIS e0", [HUB, "e0:01:03", DATA], "block"),
    ("hub and RNDIS ef", [HUB, "ef:04:01", DATA], "block"),
    ("hub and vendor", [HUB, "ff:ff:00"], "block"),
    ("TT hub and disk", [*TT_HUB, STORAGE], "block"),
    ("two equal hub interfaces", [HUB, HUB], "block"),
    ("two equal TT settings", ["09:00:01", "09:00:01"], "block"),
    ("hub with several configurations", [HUB, *TT_HUB], "block"),
    ("CDC network", ["02:06:00", DATA], "block"),
    ("vendor gamepad", ["ff:5d:01"], "block"),
    ("keyboard and disk", [KBD, STORAGE], "reject"),
    ("keyboard and CDC network", [KBD, "02:06:00", DATA], "reject"),
    ("keyboard and Bluetooth", [KBD, "e0:01:01"], "reject"),
    ("keyboard and RNDIS e0", [KBD, "e0:01:03", DATA], "reject"),
    ("keyboard and RNDIS ef", [KBD, "ef:04:01", DATA], "reject"),
    ("keyboard and ActiveSync", [KBD, "ef:01:01", DATA], "reject"),
    ("keyboard and MCTP", [KBD, "14:00:01"], "reject"),
    ("hub, keyboard and disk", [HUB, KBD, STORAGE], "reject"),
]
# What a permanent decision on one device does, with permanent_decision().
PERMANENT = [
    ("keyboard", [KBD], "refused"),
    ("composite keyboard", [KBD, "03:00:00"], "refused"),
    ("keyboard with a vendor interface", [KBD, "ff:00:00"], "refused"),
    ("mouse receiver", [KBD, MOUSE, "03:00:00"], "refused"),
    ("hub", [HUB], "refused"),
    ("hub of another subclass", ["09:01:00"], "refused"),
    ("hub with two settings", TT_HUB, "refused"),
    ("hub with a keyboard", [HUB, KBD], "refused"),
    ("storage with HID", [STORAGE, KBD], "refused"),
    ("network with HID", ["02:02:00", KBD], "refused"),
    ("wireless with HID", ["e0:01:01", KBD], "refused"),
    ("RNDIS with HID", ["ef:04:01", KBD], "refused"),
    ("stick", [STORAGE], "appended"),
    ("no interface", [], "appended"),
    ("hub and disk", [HUB, STORAGE], "appended"),
]


class BaselineTest(unittest.TestCase):
    def test_keyboards_mice_and_hubs_are_admitted(self):
        for device in ([KEYBOARD], [MOUSE], [HUB], [KEYBOARD, MOUSE], ["03:00:00"]):
            self.assertEqual(evaluate(device), "allow", device)

    def test_mass_storage_is_blocked_and_never_allowed_by_class(self):
        self.assertEqual(evaluate([STORAGE]), "block")
        self.assertFalse([r for r in rules() if r[0] == "allow" and any(p.startswith("08:") for p in r[2])])

    def test_a_hid_device_that_also_presents_storage_networking_or_wireless_is_rejected(self):
        for other in (STORAGE, "02:02:00", "e0:01:01"):
            self.assertEqual(evaluate([KEYBOARD, other]), "reject", other)

    def test_classes_with_no_rule_stay_under_the_implicit_block(self):
        # Internal devices present at install (webcam, Bluetooth, readers) are meant to be admitted
        # (ADR-0103 D12) and are not yet, so no class beyond these is asserted here.
        self.assertEqual(implicit_target(), "block")
        for device in (["01:01:00"], ["02:06:00"], ["07:01:02"], ["ff:ff:ff"], []):
            self.assertEqual(evaluate(device), "block", device)

    def test_rejections_come_before_every_allow(self):
        # The seeded rules.conf line comes first but admits only a device that is a hub and nothing else.
        found = rules()
        first_reject = [r[0] for r in found].index("reject")
        self.assertEqual(found[:first_reject], [("allow", "equals", ["09:*:*"])] * 2)
        after = [r[0] for r in found[first_reject:]]
        self.assertLess(max(i for i, t in enumerate(after) if t == "reject"), after.index("allow"))

    def test_composite_devices_meet_their_target(self):
        for name, device, target in COMPOSITE:
            with self.subTest(name):
                self.assertEqual(evaluate(device), target)

    def test_a_device_is_allowed_as_a_hub_only_when_it_is_nothing_else(self):
        for cls in range(256):
            if cls not in (0x03, 0x09):
                self.assertNotEqual(evaluate([HUB, f"{cls:02x}:00:00"]), "allow", cls)

    def test_no_storage_or_network_interface_is_allowed_beside_a_hub_or_a_keyboard(self):
        for other in STORAGE_OR_NETWORK:
            for device in ([other], [HUB, other], [KBD, other]):
                self.assertNotEqual(evaluate(device), "allow", device)

    def test_equals_reads_as_the_library_reads_it(self):
        rule = ("allow", "equals", ["09:00:*", "09:00:*"])
        self.assertTrue(matches(rule, [HUB, STORAGE]))
        self.assertFalse(matches(rule, [HUB]))

    def test_no_permanent_decision_replaces_a_shipped_rule(self):
        # Shipped allows are never replaced: a decision on a device one matches is refused, and
        # one on a device none matches adds a rule of its own.
        for name, device, outcome in PERMANENT:
            with self.subTest(name):
                self.assertEqual(permanent_decision(device), outcome)

    def test_inserted_devices_are_blocked_and_present_ones_follow_the_rules(self):
        conf = (SOURCES / "usbguard-daemon.conf").read_text()
        self.assertIn("\nInsertedDevicePolicy=block\n", conf)
        self.assertIn("\nPresentDevicePolicy=apply-policy\n", conf)

    def test_a_daemon_that_stops_does_not_restore_the_controllers(self):
        # usbguard-daemon.conf(5): true could bring back the kernel's permissive default (#1955).
        conf = (SOURCES / "usbguard-daemon.conf").read_text().splitlines()
        self.assertEqual(
            [line for line in conf if line.startswith("RestoreControllerDeviceState")],
            ["RestoreControllerDeviceState=false"],
        )

    def test_only_root_reaches_the_daemon(self):
        # The hook that needed wheel is gone (doc_lock_and_prompts.md LP18 step 10).
        conf = (SOURCES / "usbguard-daemon.conf").read_text().splitlines()
        self.assertEqual([line for line in conf if line.startswith("IPC")], ["IPCAllowedUsers=root"])


def raw_descriptors(configurations):
    """The descriptors attribute of a device in sysfs: the device descriptor, then each
    configuration with, for each interface, one interface descriptor for each alternate setting,
    each followed by an endpoint. An interface is (class, subclass, protocol), with a fourth item
    for a count of alternate settings other than one."""
    out = bytes([18, 1]) + bytes(16)
    for value, interfaces in enumerate(configurations, 1):
        body = b""
        for number, (cls, sub, proto, *alternates) in enumerate(interfaces):
            for setting in range(alternates[0] if alternates else 1):
                body += bytes([9, 4, number, setting, 1, int(cls, 16), int(sub, 16), int(proto, 16), 0])
                body += bytes([7, 5, 0x81, 3, 8, 0, 10])
        total = 9 + len(body)
        out += bytes([9, 2, total & 0xFF, total >> 8, len(interfaces), value, 0, 0x80, 50]) + body
    return out


def interface_name(device, number):
    """The kernel's name for an interface of configuration 1: a root hub's is named after its
    bus, usb1's 1-0:1.0, any other device's after the device."""
    port = f"{device[3:]}-0" if device.startswith("usb") else device
    return f"{port}:1.{number}"


class InternalSnapshot(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.sysfs = self.work / "sys"
        self.sysfs.mkdir()
        self.rules = self.work / "50-athanor-internal.conf"
        self.marker = self.work / "state/usbguard-internal.done"
        self.pending = self.work / "state/usbguard-internal.pending"

    def device(self, name, vid, pid, interfaces, serial=None, configured=True, vanished=False, configurations=None):
        """A device as sysfs shows it. Unconfigured, it shows its device descriptor only; the
        interface directories, which the script must not take for devices, carry no attributes:
        the interfaces are read from the descriptors."""
        d = self.sysfs / name
        d.mkdir()
        if not vanished:
            (d / "idVendor").write_text(vid + "\n")
        (d / "idProduct").write_text(pid + "\n")
        (d / "bConfigurationValue").write_text(("1" if configured else "") + "\n")
        if serial is not None:
            (d / "serial").write_text(serial + "\n")
        if not configured:
            (d / "descriptors").write_bytes(raw_descriptors([])[:18])
            return
        self.configure(name, interfaces, configurations)

    def run_script(self, sync=None, sleep=None, check=True, wait_tenths=50):
        """Runs the script; `sync` and `sleep` are bodies of stand-ins for sync(1) and sleep(1),
        put first on PATH. The bound is counted in waits, on the clock of `environment`, so a
        bound of 0.3 s is three waits however loaded the machine is (#610)."""
        env = self.environment(sync, sleep, wait_tenths)
        return subprocess.run([LIBEXEC], env=env, capture_output=True, text=True, check=check, timeout=30)

    def environment(self, sync, sleep, wait_tenths):
        uptime = self.work / "uptime-clock"
        env = dict(
            os.environ,
            ATHANOR_USB_SYSFS=str(self.sysfs),
            ATHANOR_USBGUARD_RULES=str(self.rules),
            ATHANOR_USBGUARD_MARKER=str(self.marker),
            ATHANOR_USBGUARD_PENDING=str(self.pending),
            ATHANOR_USBGUARD_WAIT_TENTHS=str(wait_tenths),
            ATHANOR_UPTIME=str(uptime),
            LC_ALL="C",  # the messages bash gives in English
        )
        if not uptime.exists():
            uptime.write_text("0.00 0.00\n")
        # The time since boot moves only when the script waits, by the 0.1 s it asks for: the
        # wall clock of a loaded machine cannot end a wait before a device is read twice.
        tick = f"""read -r up _ < {uptime}
c=$((10#${{up/./}} + 10))
printf '%d.%02d 0.00\\n' $((c / 100)) $((c % 100)) > {uptime}
"""
        bin_dir = self.work / "bin"
        bin_dir.mkdir(exist_ok=True)
        for name, body in (("sync", sync), ("sleep", tick + (sleep or ""))):
            if body is not None:
                (bin_dir / name).write_text("#!/bin/bash\n" + body)
                (bin_dir / name).chmod(0o755)
        env["PATH"] = f"{bin_dir}:{env['PATH']}"
        return env

    def on_wait(self, *steps):
        """A sleep(1) stand-in that runs the n-th step at the n-th wait, and nothing after."""
        count = self.work / "waits"
        cases = "".join(f"  {n}) {step} ;;\n" for n, step in enumerate(steps, 1))
        return f"""echo >> {count}
case $(wc -l < {count}) in
{cases}esac
"""

    def assert_not_done(self, done, *unsettled):
        self.assertEqual(done.returncode, 1, done.stderr)
        self.assertFalse(self.marker.exists())
        for name in unsettled:
            self.assertIn(f"<3>{name} did not settle within 0.3 s: ", done.stderr)
        self.assertIn("Not recording the snapshot as done: ", done.stderr)

    def configure(self, name, interfaces, configurations=None):
        """Finishes the enumeration of a device made with configured=False."""
        d = self.sysfs / name
        configurations = configurations or [interfaces]
        (d / "descriptors").write_bytes(raw_descriptors(configurations))
        for number in range(len(configurations[0])):
            (d / interface_name(name, number)).mkdir()
        (d / "bConfigurationValue").write_text("1\n")

    def first_run_leaves_1_1_pending(self, sync=None):
        """A first run in which 1-1 never configures and 1-2 is admitted."""
        self.device("1-1", "0c45", "6a10", [], configured=False)
        self.device("1-2", "058f", "9540", [("0b", "00", "00")])
        done = self.run_script(sync=sync, check=False, wait_tenths=3)
        self.assert_not_done(done, "1-1")
        self.assertEqual(self.pending.read_text(), 'runs 1\n1-1 0c45:6a10 ""\n')
        return done

    def written(self):
        return [ln for ln in self.rules.read_text().splitlines() if not ln.startswith("#")]

    def test_admits_webcam_reader_bluetooth_and_hub(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00"), ("0e", "02", "00")], "CAM1")
        self.device("1-2", "058f", "9540", [("0b", "00", "00")], "RD1")
        self.device("1-3", "8087", "0029", [("e0", "01", "01"), ("e0", "01", "01")])
        self.device("usb1", "1d6b", "0002", [("09", "00", "00")])
        self.run_script()
        rules = self.written()
        self.assertEqual(len(rules), 4)
        self.assertIn(
            'allow id 0c45:6a10 serial "CAM1" via-port "1-1" with-interface equals-ordered { 0e:01:00 0e:02:00 }',
            rules,
        )
        self.assertTrue(any("id 058f:9540" in r and "{ 0b:00:00 }" in r for r in rules))
        self.assertTrue(any("id 8087:0029" in r and "e0:01:01" in r for r in rules))
        self.assertIn('allow id 1d6b:0002 serial "" via-port "usb1" with-interface equals-ordered { 09:00:00 }', rules)
        self.assertTrue(self.marker.exists())

    def test_alternate_settings_are_listed_as_usbguard_lists_them(self):
        # #567: USBGuard lists one interface type for each interface descriptor, every alternate
        # setting included; a rule that lists one per interface never matches such a device.
        self.device("1-5", "8087", "0a2b", [("e0", "01", "01"), ("e0", "01", "01", 6)])
        self.device("1-6", "04f2", "b59a", [("0e", "01", "00"), ("0e", "02", "00", 12)])
        self.run_script()
        self.assertEqual(
            sorted(self.written()),
            [
                'allow id 04f2:b59a serial "" via-port "1-6" with-interface equals-ordered { 0e:01:00'
                + " 0e:02:00" * 12
                + " }",
                'allow id 8087:0a2b serial "" via-port "1-5" with-interface equals-ordered {' + " e0:01:01" * 7 + " }",
            ],
        )

    def test_a_rule_admits_the_list_of_interfaces_that_was_read_and_no_other(self):
        self.device("1-6", "04f2", "b59a", [("0e", "01", "00"), ("0e", "02", "00", 3)])
        self.run_script()
        [rule] = self.written()
        quantifier, listed = re.search(r"with-interface (\S+) \{ (.+) \}$", rule).groups()
        read = ["0e:01:00"] + ["0e:02:00"] * 3
        self.assertEqual(listed.split(), read)
        for device in (read, read[:-1], read[::-1], read[:-1] + [DATA], read + [DATA]):
            with self.subTest(device):
                self.assertEqual(matches(("allow", quantifier, listed.split()), device), device == read)

    def test_rules_of_an_earlier_version_are_kept_and_counted_in_the_journal(self):
        # The second as USBGuard writes the file again after a permanent decision, the third the
        # rule of such a decision, which carries a hash.
        done = self.first_run_leaves_1_1_pending()
        self.assertNotIn("earlier version", done.stderr)
        kept = [
            'allow id 058f:9540 serial "" via-port "1-2" with-interface equals { 0b:00:00 }',
            'allow id 04f2:b59a serial "" via-port "1-6" with-interface { 0e:01:00 0e:02:00 0e:02:00 }',
            'allow id 0781:5581 serial "S1" name "Stick" hash "h=" with-interface { 08:06:50 08:06:62 }',
        ]
        self.rules.write_text("\n".join(kept) + "\n")
        self.configure("1-1", [("0e", "01", "00")])
        done = self.run_script()
        self.assertIn(f"<4>2 rule(s) of {self.rules} come from an earlier version", done.stderr)
        self.assertEqual(
            self.written(),
            kept + ['allow id 0c45:6a10 serial "" via-port "1-1" with-interface equals-ordered { 0e:01:00 }'],
        )
        self.assertTrue(self.marker.exists())

    def test_a_root_hub_settles(self):
        # #567: a root hub's interface is 1-0:1.0, not usb1:1.0; the snapshot must not wait for it.
        self.device("usb1", "1d6b", "0002", [("09", "00", "00")])
        self.device("usb2", "1d6b", "0003", [("09", "00", "00")])
        done = self.run_script()
        self.assertEqual(len(self.written()), 2)
        self.assertNotIn("did not settle", done.stderr)
        self.assertTrue(self.marker.exists())

    def test_mass_storage_in_another_configuration_is_not_admitted(self):
        # USBGuard admits a device, not one of its configurations, and lists the interfaces of all
        # of them: a modem that usb_modeswitch can turn into a stick gets no rule.
        self.device("1-1", "12d1", "1506", None, configurations=[[("08", "06", "50")], [("02", "0e", "00")]])
        done = self.run_script()
        self.assertEqual(self.written(), [])
        self.assertIn("Not admitting 12d1:1506 on 1-1: mass storage.", done.stderr)
        self.assertTrue(self.marker.exists())

    def test_malformed_descriptors_leave_the_device_pending(self):
        good = raw_descriptors([[("0e", "01", "00")]])
        short = bytearray(good)
        short[27] = 8  # the interface descriptor's length, after the device and configuration
        broken = {
            "1-1": good[:-3],  # the last descriptor runs past the end
            "1-2": good + b"\x07",  # a byte left over
            "1-3": good + b"\x00\x24",  # a zero length
            "1-4": bytes(short),
        }
        for port, raw in broken.items():
            self.device(port, "0c45", "6a10", [("0e", "01", "00")])
            (self.sysfs / port / "descriptors").write_bytes(raw)
        done = self.run_script(check=False, wait_tenths=3)
        self.assert_not_done(done, *broken)
        for port in broken:
            self.assertIn(f"{port} did not settle within 0.3 s: malformed descriptors", done.stderr)
        self.assertEqual(self.written(), [])

    def test_empty_descriptors_leave_the_device_pending(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        (self.sysfs / "1-1/descriptors").write_bytes(b"")
        done = self.run_script(check=False, wait_tenths=3)
        self.assert_not_done(done, "1-1")
        self.assertIn("1-1 did not settle within 0.3 s: configured, with no interface descriptor yet", done.stderr)

    def test_unreadable_descriptors_leave_the_device_pending_with_the_reason(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        (self.sysfs / "1-1/descriptors").unlink()
        (self.sysfs / "1-1/descriptors").mkdir()
        done = self.run_script(check=False, wait_tenths=3)
        self.assert_not_done(done, "1-1")
        self.assertIn("1-1 did not settle within 0.3 s: od: ", done.stderr)

    def test_class_specific_descriptors_are_walked_over_by_their_length(self):
        # A UVC or audio interface is followed by class-specific descriptors of odd lengths, whose
        # bytes may read 04 where a type would be: only the descriptors' own types count.
        raw = bytearray(raw_descriptors([[("0e", "01", "00")]]))
        extra = bytes([5, 0x24, 0x04, 0x04, 0x08]) + bytes([3, 0x24, 0x04])
        raw[36:36] = extra  # after the interface descriptor, before its endpoint
        total = int.from_bytes(raw[20:22], "little") + len(extra)
        raw[20:22] = total.to_bytes(2, "little")
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        (self.sysfs / "1-1/descriptors").write_bytes(bytes(raw))
        self.run_script()
        self.assertEqual(
            self.written(), ['allow id 0c45:6a10 serial "" via-port "1-1" with-interface equals-ordered { 0e:01:00 }']
        )
        self.assertEqual(self.rules.stat().st_mode & 0o777, 0o600)

    def test_no_rule_for_mass_storage(self):
        self.device("1-1", "0781", "5583", [("08", "06", "50")], "STICK")
        self.device("1-2", "046d", "c52b", [("03", "01", "01"), ("08", "06", "50")], "MIX")
        self.device("1-3", "0c45", "6a10", [("0e", "01", "00")])
        self.run_script()
        rules = self.written()
        self.assertEqual(len(rules), 1)
        self.assertIn("0c45:6a10", rules[0])

    def test_skips_descriptor_that_would_inject_a_rule(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")], 'x" allow id 0781:5583 "')
        self.run_script()
        self.assertEqual(self.written(), [])

    def test_runs_once(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        self.run_script()
        self.assertTrue(self.marker.exists())
        self.device("1-2", "058f", "9540", [("0b", "00", "00")])
        self.run_script()
        self.assertEqual(len(self.written()), 1)

    def test_a_failure_writing_the_rules_leaves_no_marker_and_no_rules_file(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        done = self.run_script(sync="exit 1\n", check=False)
        self.assertNotEqual(done.returncode, 0)
        self.assertFalse(self.marker.exists())
        self.assertEqual(list(self.work.glob("50-athanor-internal.conf*")), [])

    @unittest.skipIf(os.geteuid() == 0, "root reads a file whatever its mode")
    def test_a_rules_file_that_cannot_be_read_is_kept_and_leaves_no_marker(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        earlier = '# header\nallow id 058f:9540 serial "" via-port "1-2" with-interface equals { 0b:00:00 }\n'
        self.rules.write_text(earlier)
        self.rules.chmod(0)
        done = self.run_script(check=False)
        self.rules.chmod(0o600)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(
            f"<3>{self.rules} cannot be read: no device is admitted until an administrator makes it readable again.",
            done.stderr,
        )
        self.assertEqual(self.rules.read_text(), earlier)
        self.assertFalse(self.marker.exists())
        self.assertTrue(self.pending.exists())  # the next boot reads the same devices again

    @unittest.skipIf(os.geteuid() == 0, "root reads a file whatever its mode")
    def test_runs_that_cannot_read_the_rules_file_do_not_count(self):
        self.first_run_leaves_1_1_pending()
        first = self.written()
        self.configure("1-1", [("0e", "01", "00")])
        self.rules.chmod(0)
        for _ in range(4):
            done = self.run_script(check=False)
            self.assertEqual(done.returncode, 1, done.stderr)
            self.assertIn(
                f"<3>{self.rules} cannot be read: no device is admitted until an administrator makes it readable again.",
                done.stderr,
            )
            self.assertFalse(self.marker.exists())
            self.assertEqual(self.pending.read_text(), 'runs 1\n1-1 0c45:6a10 ""\n')
        self.rules.chmod(0o600)
        self.run_script()
        self.assertEqual(
            self.written(),
            first + ['allow id 0c45:6a10 serial "" via-port "1-1" with-interface equals-ordered { 0e:01:00 }'],
        )
        self.assertTrue(self.marker.exists())
        self.assertFalse(self.pending.exists())

    def test_the_marker_is_written_after_the_rules_are_on_disk(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        log = self.work / "sync.log"
        self.run_script(
            sync=f'echo "$([[ -e {self.pending} ]] && echo P)$([[ -e {self.rules} ]] && echo R)'
            f'$([[ -e {self.marker} ]] && echo M)- $2" >> {log}\n'
        )
        # What exists at each sync: the pending file first, then the rules, then the marker,
        # and the pending file goes last.
        calls = [line.split() for line in log.read_text().splitlines()]
        self.assertTrue(calls[0][1].startswith(f"{self.pending}."), calls)
        self.assertEqual(calls[0][0], "-", calls)
        rules_at = next(i for i, c in enumerate(calls) if c[1].startswith(f"{self.rules}."))
        marker_at = next(i for i, c in enumerate(calls) if c[1].startswith(f"{self.marker}."))
        self.assertEqual(calls[rules_at][0], "P-", calls)
        self.assertEqual(calls[rules_at + 1], ["PR-", str(self.work)], calls)
        self.assertEqual(calls[marker_at][0], "PR-", calls)
        self.assertEqual(calls[-1], ["RM-", str(self.pending.parent)], calls)
        self.assertLess(rules_at, marker_at)

    def test_a_device_that_leaves_the_bus_is_not_waited_for(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")], vanished=True)
        self.device("1-2", "058f", "9540", [("0b", "00", "00")])
        # The descriptor of 1-1 cannot be read, then the kernel removes the device from sysfs.
        self.run_script(sleep=self.on_wait(f"rm -r {self.sysfs / '1-1'}"))
        self.assertEqual(len(self.written()), 1)
        self.assertIn("058f:9540", self.written()[0])
        self.assertTrue(self.marker.exists())

    def test_a_device_that_leaves_the_bus_after_its_ids_were_read_is_not_pending(self):
        self.device("1-1", "0c45", "6a10", [], configured=False)
        self.device("1-2", "058f", "9540", [("0b", "00", "00")])
        done = self.run_script(sleep=self.on_wait(f"rm -r {self.sysfs / '1-1'}"))
        self.assertIn('<4>Leaving 1-1 (0c45:6a10 "") blocked: it left the bus during the first run.', done.stderr)
        self.assertEqual(len(self.written()), 1)
        self.assertIn("058f:9540", self.written()[0])
        self.assertTrue(self.marker.exists())
        self.assertFalse(self.pending.exists())

    def test_a_descriptor_unreadable_then_readable_is_recorded(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")], vanished=True)
        self.run_script(sleep=self.on_wait(f"echo 0c45 > {self.sysfs / '1-1/idVendor'}"))
        self.assertEqual(len(self.written()), 1)
        self.assertIn("0c45:6a10", self.written()[0])
        self.assertTrue(self.marker.exists())

    def test_a_device_reconfigured_between_passes_is_recorded_once_it_reads_the_same_twice(self):
        # usb_modeswitch, or a udev rule writing bConfigurationValue: the pass before the change
        # reads configuration 1, the next one configuration 2, and the device is read again. The
        # rule lists the interfaces of both configurations, as USBGuard sees the device.
        self.device(
            "1-1", "12d1", "1506", None, configurations=[[("02", "0e", "00")], [("02", "0e", "00"), ("0a", "00", "01")]]
        )
        self.run_script(sleep=self.on_wait(f"echo 2 > {self.sysfs / '1-1/bConfigurationValue'}"))
        self.assertEqual(
            self.written(),
            ['allow id 12d1:1506 serial "" via-port "1-1" with-interface equals-ordered { 02:0e:00 02:0e:00 0a:00:01 }'],
        )
        self.assertEqual(len((self.work / "waits").read_text().splitlines()), 2)
        self.assertTrue(self.marker.exists())

    def test_a_device_admitted_before_it_leaves_the_bus_is_not_named_as_left(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")], "CAM1")
        self.device("1-2", "058f", "9540", [], configured=False)
        # 1-1 reads the same at the second pass, and is removed after it.
        done = self.run_script(sleep=self.on_wait(":", f"rm -r {self.sysfs / '1-1'}"), check=False, wait_tenths=3)
        self.assert_not_done(done, "1-2")
        self.assertNotIn("left the bus", done.stderr)
        self.assertEqual(
            self.written(),
            ['allow id 0c45:6a10 serial "CAM1" via-port "1-1" with-interface equals-ordered { 0e:01:00 }'],
        )
        self.assertEqual(self.pending.read_text(), 'runs 1\n1-2 058f:9540 ""\n')

    def test_a_device_that_never_reads_the_same_twice_is_left_pending_with_its_serial(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")], "CAM1")
        self.device("1-2", "058f", "9540", [("0b", "00", "00")])
        # Each wait flips the protocol of its interface.
        desc, one, other = self.sysfs / "1-1/descriptors", self.work / "one", self.work / "other"
        one.write_bytes(raw_descriptors([[("0e", "01", "00")]]))
        other.write_bytes(raw_descriptors([[("0e", "01", "01")]]))
        flip = f"if cmp -s {desc} {one}; then cp {other} {desc}; else cp {one} {desc}; fi\n"
        done = self.run_script(sleep=flip, check=False, wait_tenths=3)
        self.assert_not_done(done, "1-1")
        self.assertIn("1-1 did not settle within 0.3 s: no two consecutive passes read it the same", done.stderr)
        self.assertEqual(self.pending.read_text(), "runs 1\n1-1 0c45:6a10 CAM1\n")
        # The device that settled is admitted for this boot; the snapshot is taken again.
        self.assertEqual(len(self.written()), 1)
        self.assertIn("058f:9540", self.written()[0])

    def test_the_serial_of_a_device_not_configured_at_the_bound_is_recorded(self):
        self.device("1-1", "0c45", "6a10", [], "CAM1", configured=False)
        done = self.run_script(check=False, wait_tenths=3)
        self.assert_not_done(done, "1-1")
        self.assertEqual(self.pending.read_text(), "runs 1\n1-1 0c45:6a10 CAM1\n")

    def test_a_serial_read_as_an_option_of_echo_is_recorded(self):
        self.device("1-1", "0c45", "6a10", [], "-n", configured=False)
        done = self.run_script(check=False, wait_tenths=3)
        self.assert_not_done(done, "1-1")
        self.assertEqual(self.pending.read_text(), "runs 1\n1-1 0c45:6a10 -n\n")

    def test_a_serial_a_rule_cannot_carry_leaves_the_device_blocked_and_not_pending(self):
        # Pending without its serial it would match any serial, though it can never be admitted.
        self.device("1-1", "0c45", "6a10", [], 'CAM"1', configured=False)
        self.device("1-2", "058f", "9540", [("0b", "00", "00")])
        done = self.run_script(wait_tenths=3)
        self.assertIn(
            "<4>Leaving 1-1 (0c45:6a10) blocked: its serial holds characters a rule cannot carry.",
            done.stderr,
        )
        self.assertNotIn("1-1 did not settle", done.stderr)
        self.assertEqual(len(self.written()), 1)
        self.assertIn("058f:9540", self.written()[0])
        self.assertTrue(self.marker.exists())
        self.assertFalse(self.pending.exists())

    def test_a_device_with_no_configuration_at_the_bound_is_left_pending(self):
        done = self.first_run_leaves_1_1_pending()
        self.assertIn("1-1 did not settle within 0.3 s: not configured", done.stderr)
        self.assertIn("1 device(s) pending after run 1 of 3", done.stderr)
        self.assertEqual(len(self.written()), 1)
        self.assertIn("058f:9540", self.written()[0])
        self.assertEqual(self.pending.stat().st_mode & 0o777, 0o600)

    def test_the_next_boot_admits_the_pending_device_and_never_a_new_one(self):
        self.first_run_leaves_1_1_pending()
        first = self.written()
        self.configure("1-1", [("0e", "01", "00")])
        # Connected since the first run: a keyboard at another port, and a webcam.
        self.device("1-4", "046d", "c52b", [("03", "01", "01")], "KBD")
        self.device("1-5", "0c45", "6a11", [("0e", "01", "00")])
        done = self.run_script()
        self.assertEqual(
            self.written(),
            first + ['allow id 0c45:6a10 serial "" via-port "1-1" with-interface equals-ordered { 0e:01:00 }'],
        )
        self.assertTrue(self.marker.exists())
        self.assertFalse(self.pending.exists())
        self.assertNotIn("1-4", done.stderr)
        self.assertNotIn("1-5", done.stderr)

    def test_a_pending_device_still_unsettled_is_read_again_and_nothing_else(self):
        self.first_run_leaves_1_1_pending()
        self.device("1-4", "046d", "c52b", [("03", "01", "01")])
        done = self.run_script(check=False, wait_tenths=3)
        self.assert_not_done(done, "1-1")
        self.assertEqual(self.pending.read_text(), 'runs 2\n1-1 0c45:6a10 ""\n')
        self.assertEqual(len(self.written()), 1)
        self.assertNotIn("1-4", done.stderr)

    def test_after_three_runs_the_devices_left_are_named_and_the_snapshot_ends(self):
        self.first_run_leaves_1_1_pending()
        self.assertEqual(self.run_script(check=False, wait_tenths=3).returncode, 1)
        done = self.run_script(check=False, wait_tenths=3)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertTrue(self.marker.exists())
        self.assertFalse(self.pending.exists())
        self.assertIn(
            '<3>Leaving 1-1 (0c45:6a10 "") blocked after 3 runs: allow it from Settings, USB devices, with "Allow always".',
            done.stderr,
        )
        self.assertEqual(len(self.written()), 1)

    def test_runs_killed_by_the_timeout_count(self):
        # The third run counted itself and was killed: the fourth boot reads nothing.
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        self.pending.parent.mkdir()
        self.pending.write_text("runs 3\n1-1 0c45:6a10\n")
        done = self.run_script()
        self.assertTrue(self.marker.exists())
        self.assertFalse(self.rules.exists())
        self.assertIn("<3>Leaving 1-1 (0c45:6a10) blocked after 3 runs", done.stderr)

    def test_a_pending_port_that_holds_another_device_is_not_admitted(self):
        self.device("1-1", "046d", "c52b", [("03", "01", "01")], "KBD")
        self.device("1-2", "0c45", "6a10", [("0e", "01", "00")], "CAM2")
        self.pending.parent.mkdir()
        self.pending.write_text("runs 1\n1-1 0c45:6a10\n1-2 0c45:6a10 CAM1\n")
        done = self.run_script(check=False)
        self.assertEqual(done.returncode, 1, done.stderr)
        self.assertIn("<4>1-1 now holds a device other than the 0c45:6a10 of the first run", done.stderr)
        self.assertIn("<4>1-2 now holds a device other than the 0c45:6a10 CAM1 of the first run", done.stderr)
        self.assertEqual(self.written(), [])
        self.assertFalse(self.marker.exists())
        self.assertEqual(self.pending.read_text(), "runs 2\n1-1 0c45:6a10\n1-2 0c45:6a10 CAM1\n")

    def test_a_pending_device_with_its_recorded_serial_is_admitted(self):
        self.device("1-2", "0c45", "6a10", [("0e", "01", "00")], "CAM 2")
        self.pending.parent.mkdir()
        self.pending.write_text("runs 2\n1-2 0c45:6a10 CAM 2\n")
        self.run_script()
        self.assertEqual(
            self.written(),
            ['allow id 0c45:6a10 serial "CAM 2" via-port "1-2" with-interface equals-ordered { 0e:01:00 }'],
        )
        self.assertTrue(self.marker.exists())
        self.assertFalse(self.pending.exists())

    def test_a_pending_device_that_enumerates_late_is_waited_for_and_admitted(self):
        self.device("1-2", "058f", "9540", [("0b", "00", "00")])
        later = self.work / "later"
        later.mkdir()
        (self.sysfs / "1-2").rename(later / "1-2")
        self.pending.parent.mkdir()
        self.pending.write_text("runs 1\n1-2 058f:9540\n")
        self.run_script(sleep=self.on_wait("", f"mv {later / '1-2'} {self.sysfs}"))
        self.assertEqual(
            self.written(),
            ['allow id 058f:9540 serial "" via-port "1-2" with-interface equals-ordered { 0b:00:00 }'],
        )
        self.assertTrue(self.marker.exists())
        self.assertFalse(self.pending.exists())

    def test_a_pending_device_never_connected_is_waited_for_until_the_bound(self):
        self.pending.parent.mkdir()
        self.pending.write_text("runs 1\n1-2 058f:9540\n")
        done = self.run_script(check=False, wait_tenths=3)
        # Three waits of 0.1 s on the clock of `environment`: the whole bound.
        self.assertEqual((self.work / "uptime-clock").read_text(), "0.30 0.00\n")
        self.assert_not_done(done, "1-2")
        self.assertIn("<3>1-2 did not settle within 0.3 s: not connected", done.stderr)
        self.assertEqual(self.pending.read_text(), "runs 2\n1-2 058f:9540\n")

    def test_a_pending_device_read_with_no_serial_admits_only_a_device_with_none(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")], "CAM9")
        self.device("1-2", "0c45", "6a10", [("0e", "01", "00")])
        self.pending.parent.mkdir()
        self.pending.write_text('runs 1\n1-1 0c45:6a10 ""\n1-2 0c45:6a10 ""\n')
        done = self.run_script(check=False)
        self.assertIn('<4>1-1 now holds a device other than the 0c45:6a10 "" of the first run', done.stderr)
        self.assertEqual(
            self.written(),
            ['allow id 0c45:6a10 serial "" via-port "1-2" with-interface equals-ordered { 0e:01:00 }'],
        )
        self.assertEqual(self.pending.read_text(), 'runs 2\n1-1 0c45:6a10 ""\n')

    def test_a_pending_device_whose_serial_was_never_read_matches_by_port_and_ids(self):
        # The residual limit: with no description from the first run, any serial is accepted.
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")], "CAM9")
        self.pending.parent.mkdir()
        self.pending.write_text("runs 1\n1-1 0c45:6a10\n")
        self.run_script()
        self.assertEqual(
            self.written(),
            ['allow id 0c45:6a10 serial "CAM9" via-port "1-1" with-interface equals-ordered { 0e:01:00 }'],
        )

    def test_a_pending_file_that_cannot_be_trusted_fails_without_a_new_snapshot(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        for body in (
            "",
            "runs 0\n",
            "1-1 0c45:6a10\n",
            "runs 1\n1-1 0c45:6a10\nallow id 0781:5583\n",
            "runs 1\n1-1 0c45:6a10",  # no final newline: a line cut short
            "runs 1\n1-1 0c45:6a1\n",
            None,  # a directory: cannot be read
        ):
            with self.subTest(body=body):
                self.pending.parent.mkdir(exist_ok=True)
                if self.pending.is_dir():
                    self.pending.rmdir()
                for leftover in (self.pending, self.marker, self.rules):
                    if leftover.is_file():
                        leftover.unlink()
                if body is None:
                    self.pending.mkdir()
                else:
                    self.pending.write_text(body)
                done = self.run_script(check=False)
                self.assertEqual(done.returncode, 1)
                self.assertIn(
                    f"<3>{self.pending} is not valid: no device is admitted until an administrator creates "
                    f"{self.marker} to end the snapshot, or removes {self.pending} to take a new one.",
                    done.stderr,
                )
                self.assertFalse(self.marker.exists())
                self.assertFalse(self.rules.exists())

    def test_a_kill_while_a_read_blocks_leaves_no_marker_and_no_rules(self):
        # A read of bConfigurationValue waits for the device lock while a driver probe holds it;
        # a FIFO with no writer blocks the same way. The unit's start timeout then stops the run.
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        (self.sysfs / "1-1/bConfigurationValue").unlink()
        os.mkfifo(self.sysfs / "1-1/bConfigurationValue")
        self.kill_when_blocked(self.start(), lambda: True)
        self.assertFalse(self.marker.exists())
        self.assertEqual(list(self.work.glob("50-athanor-internal.conf*")), [])
        # Its ids and its lack of a serial were read before the blocking read, so the next boot
        # reads that port only, for a device with no serial.
        self.assertEqual(self.pending.read_text(), 'runs 1\n1-1 0c45:6a10 ""\n')

    def start(self, sleep=None):
        """Starts the script in its own process group, with a bound of 0.3 s: a run that did not
        block would end long before kill_when_blocked looks."""
        return subprocess.Popen(
            [LIBEXEC],
            env=self.environment(None, sleep, 3),
            start_new_session=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    def kill_when_blocked(self, run, ready):
        """Waits for `ready`, then checks the run is still blocked a second later and stops it as
        the unit's start timeout would."""
        try:
            for _ in range(100):
                if ready():
                    break
                self.assertIsNone(run.poll(), "the run ended before it blocked")
                time.sleep(0.1)
            else:
                self.fail("the run never reached the blocking read")
            with self.assertRaises(subprocess.TimeoutExpired):
                run.wait(1)
        finally:
            os.killpg(run.pid, signal.SIGTERM)
        self.assertEqual(run.wait(30), -signal.SIGTERM)

    def test_a_first_run_killed_after_seeing_two_devices_is_continued_at_their_ports_only(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")], "CAM1")
        self.device("1-2", "058f", "9540", [("0b", "00", "00")])
        config = self.sysfs / "1-2/bConfigurationValue"
        # After the first pass 1-1 settles, and the read of 1-2's configuration blocks.
        self.kill_when_blocked(
            self.start(sleep=self.on_wait(f"rm {config} && mkfifo {config}")),
            lambda: (self.work / "waits").exists(),
        )
        self.assertFalse(self.marker.exists())
        self.assertFalse(self.rules.exists())
        # 1-2 was read once, with no serial, before its configuration blocked.
        self.assertEqual(self.pending.read_text(), 'runs 1\n1-1 0c45:6a10 CAM1\n1-2 058f:9540 ""\n')
        config.unlink()
        config.write_text("1\n")
        self.device("1-4", "046d", "c52b", [("03", "01", "01")], "KBD")  # connected since
        done = self.run_script()
        self.assertEqual(
            sorted(self.written()),
            [
                'allow id 058f:9540 serial "" via-port "1-2" with-interface equals-ordered { 0b:00:00 }',
                'allow id 0c45:6a10 serial "CAM1" via-port "1-1" with-interface equals-ordered { 0e:01:00 }',
            ],
        )
        self.assertTrue(self.marker.exists())
        self.assertFalse(self.pending.exists())
        self.assertNotIn("1-4", done.stderr)

    def test_a_first_run_killed_before_it_read_any_ids_admits_nothing(self):
        # A FIFO as idVendor blocks the first read of all, which the kernel serves without a lock.
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        vendor = self.sysfs / "1-1/idVendor"
        vendor.unlink()
        os.mkfifo(vendor)
        self.kill_when_blocked(self.start(), lambda: self.pending.exists())
        self.assertEqual(self.pending.read_text(), "runs 1\n")
        vendor.unlink()
        vendor.write_text("0c45\n")
        done = self.run_script()
        self.assertIn(
            "<3>The first run of the snapshot stopped before it read any device: no internal device is admitted.",
            done.stderr,
        )
        self.assertTrue(self.marker.exists())
        self.assertFalse(self.pending.exists())
        self.assertFalse(self.rules.exists())

    def test_a_slow_pass_does_not_use_up_the_bound(self):
        # The first pass writes the pending file, durably: here each sync(1) takes 0.4 s of wall
        # clock, more than the whole bound, as on a loaded CI machine (#610). The bound counts
        # waits, so 1-2 is still read on a second pass and admitted.
        self.first_run_leaves_1_1_pending(sync="/usr/bin/sleep 0.4\n")

    def test_the_bound_is_measured_on_the_time_since_boot(self):
        # The stand-in for sleep(1) returns at once and moves the time since boot on by 0.1 s
        # (`environment`): the bound of 0.3 s is three waits from the time the script starts at,
        # whatever the wall clock does meanwhile.
        self.device("1-1", "0c45", "6a10", [], configured=False)
        uptime = self.work / "uptime-clock"
        uptime.write_text("12.00 40.00\n")
        waits = self.work / "waits"
        done = self.run_script(sleep=f"echo >> {waits}\n", check=False, wait_tenths=3)
        self.assert_not_done(done, "1-1")
        self.assertEqual(len(waits.read_text().splitlines()), 3)
        self.assertEqual(uptime.read_text(), "12.30 0.00\n")

    def test_the_wait_lets_a_device_finish_enumerating(self):
        self.device("1-1", "0c45", "6a10", [], configured=False)
        d = self.sysfs / "1-1"

        waits = self.work / "waits"
        # The script sleeps only while a device is pending: its first wait finishes the
        # enumeration, the descriptors and then the configuration, and the pass after the second
        # wait reads the device as the one before it did.
        full = self.work / "full"
        full.write_bytes(raw_descriptors([[("0e", "01", "00")]]))
        finish = f"""echo >> {waits}
if ! cmp -s {full} {d}/descriptors; then
  cp {full} {d}/descriptors
  echo 1 > {d}/bConfigurationValue
fi
"""
        self.run_script(sleep=finish)
        self.assertEqual(len(waits.read_text().splitlines()), 2)
        self.assertEqual(len(self.written()), 1)
        self.assertIn("0c45:6a10", self.written()[0])

    def test_an_empty_configuration_value_is_not_configured(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        # The kernel shows no configuration as an empty attribute, with no newline.
        (self.sysfs / "1-1/bConfigurationValue").write_text("")
        done = self.run_script(check=False, wait_tenths=3)
        self.assert_not_done(done, "1-1")
        self.assertIn("1-1 did not settle within 0.3 s: not configured", done.stderr)
        self.assertEqual(self.written(), [])

    def test_the_rules_file_is_the_renamed_temporary_file(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        log = self.work / "inodes.log"
        self.run_script(sync=f'if [[ $2 == {self.rules}.* ]]; then stat -c %i "$2" >> {log}; fi\n')
        first = log.read_text().split()[0]
        self.assertEqual(str(self.rules.stat().st_ino), first)
        self.assertEqual(list(self.work.glob("50-athanor-internal.conf.*")), [])

    def test_a_serial_that_cannot_be_read_leaves_no_marker(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        (self.sysfs / "1-1/serial").mkdir()  # reading a directory fails, as a vanished file does
        self.device("1-2", "058f", "9540", [("0b", "00", "00")])
        done = self.run_script(check=False, wait_tenths=3)
        self.assert_not_done(done, "1-1")
        self.assertIn("Is a directory", done.stderr)
        self.assertEqual(len(self.written()), 1)
        self.assertIn("058f:9540", self.written()[0])

    def test_a_missing_serial_is_an_empty_serial(self):
        self.device("1-1", "0c45", "6a10", [("0e", "01", "00")])
        self.run_script()
        self.assertIn('serial ""', self.written()[0])

    def test_unit_orders_before_usbguard_and_runs_once(self):
        unit = UNIT.read_text()
        self.assertIn("Before=usbguard.service greetd.service", unit)
        self.assertIn("ConditionPathExists=!/var/lib/athanor/usbguard-internal.done", unit)

    def test_unit_start_is_bounded_beyond_the_scripts_own_bound(self):
        # The script's bound (10 s) fits within the start timeout, and greetd and usbguard.service
        # are ordered after the unit without depending on it. No udevadm settle: under
        # NoNewPrivileges= SELinux denies it udev's socket and its failure skipped the script.
        unit = UNIT.read_text()
        self.assertNotRegex(unit, r"(?m)^Exec\w*=.*udevadm")
        self.assertIn("\nTimeoutStartSec=30s\nTimeoutStopSec=5s\n", unit)
        self.assertIn("\nwait_tenths=${ATHANOR_USBGUARD_WAIT_TENTHS:-100}\n", LIBEXEC.read_text())
        self.assertNotIn("Requires=", unit)
        self.assertNotIn("RequiredBy=", unit)


class BaselineUnchangedTest(unittest.TestCase):
    def test_baseline_is_unchanged(self):
        rules = [ln for ln in (SOURCES / 'rules.d/10-athanor-baseline.conf').read_text().splitlines() if ln and not ln.startswith("#")]
        self.assertEqual(
            rules,
            [
                "reject with-interface all-of { 08:*:* 03:*:* }",
                "reject with-interface all-of { 02:*:* 03:*:* }",
                "reject with-interface all-of { e0:*:* 03:*:* }",
                "reject with-interface all-of { ef:01:01 03:*:* }",
                "reject with-interface all-of { ef:04:01 03:*:* }",
                "reject with-interface all-of { 14:*:* 03:*:* }",
                "allow with-interface equals { 09:00:* }",
                "allow with-interface equals { 09:00:* }",
                "allow with-interface equals { 09:00:01 09:00:02 }",
                "allow with-interface equals { 09:00:01 09:00:02 }",
                "allow with-interface one-of { 03:*:* }",
                "allow with-interface one-of { 03:*:* }",
            ],
        )

    def test_daemon_blocks_by_default_and_reads_the_rule_folder(self):
        conf = (SOURCES / 'usbguard-daemon.conf').read_text().splitlines()
        self.assertIn("RuleFolder=/etc/usbguard/rules.d/", conf)
        self.assertIn("ImplicitPolicyTarget=block", conf)


if __name__ == "__main__":
    unittest.main()
