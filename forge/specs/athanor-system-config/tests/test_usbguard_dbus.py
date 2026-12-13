"""usbguard-dbus, its preset and its hardening drop-in (doc_disks.md DK20 D (1) to (3), #1650)
(python3 -B -m unittest discover -s forge/specs/athanor-system-config/tests -v).

The drop-in's directives are DROP_IN, verbatim: the candidate list of the #1650 criteria (D-2)
until spike S6 (f) runs it on the dev VM (scripts/devvm/usbguard-acceptance.sh); an option S6
drops leaves both lists together. The polkit rule of DK21 is not shipped yet: it waits for #1596.
"""

import re
import unittest
from pathlib import Path

PACKAGE = Path(__file__).resolve().parents[1]
SPECS = PACKAGE.parent
SPEC = PACKAGE / "athanor-system-config.spec"
PRESET = PACKAGE / "SOURCES/usr/lib/systemd/system-preset/80-athanor-system.preset"
DROP_IN_PATH = (
    "/usr/lib/systemd/system/usbguard-dbus.service.d/50-athanor-hardening.conf"
)

DROP_IN = [
    "NoNewPrivileges=yes",
    "CapabilityBoundingSet=",
    "RestrictAddressFamilies=AF_UNIX",
    "IPAddressDeny=any",
    "ProtectSystem=strict",
    "ProtectHome=yes",
    "PrivateTmp=yes",
    "PrivateDevices=yes",
    "ProtectKernelTunables=yes",
    "ProtectKernelModules=yes",
    "ProtectKernelLogs=yes",
    "ProtectControlGroups=yes",
    "ProtectClock=yes",
    "ProtectHostname=yes",
    "ProtectProc=invisible",
    "ProcSubset=pid",
    "RestrictNamespaces=yes",
    "LockPersonality=yes",
    "MemoryDenyWriteExecute=yes",
    "RestrictRealtime=yes",
    "RestrictSUIDSGID=yes",
    "SystemCallFilter=@system-service",
    "SystemCallFilter=~@privileged @resources",
    "SystemCallErrorNumber=EPERM",
    "SystemCallArchitectures=native",
    "UMask=0077",
]
# Keys the drop-in must leave to the upstream unit: what it runs and as whom, and no added
# privilege. PrivateUsers= would break the daemon's check that its IPC peer is root.
FORBIDDEN = (
    "ExecStart",
    "User",
    "Group",
    "DynamicUser",
    "AmbientCapabilities",
    "PrivateUsers",
)


def directives(path):
    return [
        line.strip()
        for line in path.read_text().splitlines()
        if line.strip() and not line.lstrip().startswith(("#", ";", "["))
    ]


class UsbguardDbus(unittest.TestCase):
    def test_the_package_is_required_beside_usbguard(self):
        requires = [
            line.partition(":")[2].split()
            for line in SPEC.read_text().splitlines()
            if line.startswith("Requires:")
        ]
        self.assertTrue(
            any("usbguard" in names and "usbguard-dbus" in names for names in requires),
            requires,
        )

    def test_the_drop_in_is_packaged(self):
        files = (
            SPEC.read_text()
            .partition("\n%files\n")[2]
            .partition("\n%changelog")[0]
            .splitlines()
        )
        self.assertIn(DROP_IN_PATH, files)
        self.assertIn(f"%dir {DROP_IN_PATH.rsplit('/', 1)[0]}", files)

    def test_the_preset_enables_the_service_after_the_daemon(self):
        lines = [line.strip() for line in PRESET.read_text().splitlines()]
        self.assertIn("enable usbguard-dbus.service", lines)
        self.assertGreater(
            lines.index("enable usbguard-dbus.service"),
            lines.index("enable usbguard.service"),
        )

    def test_the_drop_in_holds_the_list_verbatim(self):
        path = PACKAGE / "SOURCES" / DROP_IN_PATH.lstrip("/")
        self.assertEqual(path.read_text().splitlines().count("[Service]"), 1)
        self.assertEqual(directives(path), DROP_IN)

    def test_the_drop_in_changes_neither_the_command_nor_the_identity(self):
        path = PACKAGE / "SOURCES" / DROP_IN_PATH.lstrip("/")
        keys = {line.partition("=")[0] for line in directives(path)}
        self.assertFalse(keys & set(FORBIDDEN), keys & set(FORBIDDEN))

    def test_no_polkit_rule_names_usbguard_yet(self):
        # DK21's rule lands with or after #1596 (maintainer decision, 2026-12-13).
        named = [
            str(path.relative_to(SPECS))
            for path in SPECS.rglob("*.rules")
            if path.is_file()
            and re.search(r"org\.usbguard", path.read_text(errors="replace"))
        ]
        self.assertEqual(named, [])


if __name__ == "__main__":
    unittest.main()
