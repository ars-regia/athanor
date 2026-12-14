"""The unit, bus files, polkit action and packaging of athanor-resolver carry SE9's confinement
and decision 9's interface, and nothing more (doc_settings.md SE7, SE9; issue #1622).
python3 -B -m unittest discover -s forge/specs/athanor-resolver/tests -v"""

import pathlib
import re
import shutil
import subprocess
import unittest
import xml.dom.minidom

PACKAGE = pathlib.Path(__file__).resolve().parents[1]
SOURCES = PACKAGE / "SOURCES"
UNIT = SOURCES / "usr/lib/systemd/system/athanor-resolver.service"
BUS_NAME = "os.athanor.Resolver1"
# SE9's keys, verbatim: the unit writes the drop-in directory and nothing else.
SE9 = [
    "ProtectSystem=strict",
    "ReadWritePaths=/etc/systemd/resolved.conf.d",
    "RestrictAddressFamilies=AF_UNIX",
    "CapabilityBoundingSet=",
]
# Decision D-8 of #1622: the rest of the confinement, measured 0.7 offline with systemd 262.
MEASURED = [
    "NoNewPrivileges=yes",
    "PrivateNetwork=yes",
    "IPAddressDeny=any",
    "PrivateTmp=yes",
    "PrivateDevices=yes",
    "PrivateIPC=yes",
    "ProtectHome=yes",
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
    "RemoveIPC=yes",
    "SystemCallFilter=@system-service",
    "SystemCallFilter=~@privileged @resources",
    "SystemCallErrorNumber=EPERM",
    "SystemCallArchitectures=native",
    "DevicePolicy=closed",
    "UMask=0022",
]
# The exposure ceiling of systemd-analyze security, in tenths (expectations.toml: 1.0).
THRESHOLD = 10
INSTALLED = [
    "/usr/libexec/athanor-resolver",
    "/usr/lib/systemd/system/athanor-resolver.service",
    "/usr/share/dbus-1/system-services/os.athanor.Resolver1.service",
    "/usr/share/dbus-1/system.d/os.athanor.Resolver1.conf",
    "/usr/share/polkit-1/actions/os.athanor.resolver.policy",
    "/usr/lib/tmpfiles.d/athanor-resolver.conf",
]


def directives(path):
    return [
        line.strip()
        for line in path.read_text().splitlines()
        if "=" in line and not line.lstrip().startswith("#")
    ]


def sections(path):
    return [
        line.strip()
        for line in path.read_text().splitlines()
        if line.strip().startswith("[")
    ]


class Unit(unittest.TestCase):
    def test_the_unit_is_activated_by_its_bus_name_only(self):
        lines = directives(UNIT)
        for directive in (
            "Type=dbus",
            f"BusName={BUS_NAME}",
            "ExecStart=/usr/libexec/athanor-resolver",
        ):
            self.assertIn(directive, lines)
        self.assertNotIn("[Install]", sections(UNIT))

    def test_the_unit_runs_as_root_with_no_capability(self):
        lines = directives(UNIT)
        self.assertFalse(
            [
                line
                for line in lines
                if line.startswith(("User=", "DynamicUser=", "AmbientCapabilities="))
            ]
        )
        self.assertEqual(
            [line for line in lines if line.startswith("CapabilityBoundingSet")],
            ["CapabilityBoundingSet="],
        )

    def test_the_unit_carries_se9_and_the_measured_list_verbatim(self):
        lines = directives(UNIT)
        for directive in SE9 + MEASURED:
            self.assertIn(directive, lines)
        self.assertEqual(
            [
                line
                for line in lines
                if line.startswith(("ReadWritePaths", "RestrictAddressFamilies"))
            ],
            [
                "ReadWritePaths=/etc/systemd/resolved.conf.d",
                "RestrictAddressFamilies=AF_UNIX",
            ],
        )

    @unittest.skipUnless(
        shutil.which("systemd-analyze"), "systemd-analyze is not installed"
    )
    def test_exposure_stays_at_or_below_the_ceiling(self):
        r = subprocess.run(
            [
                "systemd-analyze",
                "security",
                "--offline=true",
                f"--threshold={THRESHOLD}",
                "--no-pager",
                str(UNIT),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(r.returncode, 0, f"{r.stdout[-400:]}{r.stderr[-400:]}")

    def test_the_drop_in_directory_exists_before_the_unit_needs_it(self):
        lines = [
            ln
            for ln in (SOURCES / "usr/lib/tmpfiles.d/athanor-resolver.conf")
            .read_text()
            .splitlines()
            if ln.strip() and not ln.startswith("#")
        ]
        self.assertEqual(lines, ["d /etc/systemd/resolved.conf.d 0755 root root -"])


class Bus(unittest.TestCase):
    def test_the_activation_file_starts_the_systemd_unit_as_root(self):
        lines = (
            (SOURCES / f"usr/share/dbus-1/system-services/{BUS_NAME}.service")
            .read_text()
            .splitlines()
        )
        self.assertEqual(
            lines,
            [
                "[D-BUS Service]",
                f"Name={BUS_NAME}",
                "Exec=/bin/false",
                "User=root",
                "SystemdService=athanor-resolver.service",
            ],
        )

    def test_root_owns_the_name_and_anyone_may_send_set_and_introspect_only(self):
        doc = xml.dom.minidom.parse(
            str(SOURCES / f"usr/share/dbus-1/system.d/{BUS_NAME}.conf")
        )
        policies = {
            (p.getAttribute("user"), p.getAttribute("context")): p
            for p in doc.getElementsByTagName("policy")
        }
        self.assertEqual(sorted(policies), [("", "default"), ("root", "")])
        owns = [
            dict(a.attributes.items())
            for a in policies[("root", "")].getElementsByTagName("allow")
        ]
        self.assertEqual(owns, [{"own": BUS_NAME}])
        default = policies[("", "default")]
        self.assertEqual(default.getElementsByTagName("deny"), [])
        sends = [
            dict(a.attributes.items()) for a in default.getElementsByTagName("allow")
        ]
        self.assertEqual(
            sorted((a["send_interface"], a["send_member"]) for a in sends),
            [("org.freedesktop.DBus.Introspectable", "Introspect"), (BUS_NAME, "Set")],
        )
        self.assertTrue(
            all(a["send_destination"] == BUS_NAME and len(a) == 3 for a in sends), sends
        )

    def test_one_action_kept_for_the_active_session_and_asked_each_time_elsewhere(self):
        doc = xml.dom.minidom.parse(
            str(SOURCES / "usr/share/polkit-1/actions/os.athanor.resolver.policy")
        )
        actions = doc.getElementsByTagName("action")
        self.assertEqual(
            [a.getAttribute("id") for a in actions], ["os.athanor.resolver.set"]
        )
        defaults = actions[0].getElementsByTagName("defaults")[0]
        found = tuple(
            defaults.getElementsByTagName(tag)[0].firstChild.data
            for tag in ("allow_any", "allow_inactive", "allow_active")
        )
        self.assertEqual(found, ("auth_admin", "auth_admin", "auth_admin_keep"))
        for tag in ("description", "message"):
            languages = sorted(
                node.getAttribute("xml:lang")
                for node in actions[0].getElementsByTagName(tag)
            )
            self.assertEqual(languages, ["", "it"], tag)
            self.assertTrue(
                all(
                    node.firstChild.data.strip()
                    for node in actions[0].getElementsByTagName(tag)
                ),
                tag,
            )


class Spec(unittest.TestCase):
    def test_files_lists_the_six_installed_paths(self):
        spec = (PACKAGE / "athanor-resolver.spec").read_text()
        files = spec.split("\n%files", 1)[1].split("\n%changelog", 1)[0]
        listed = [
            line.strip()
            for line in files.splitlines()[1:]
            if line.strip().startswith("/")
        ]
        self.assertEqual(sorted(listed), sorted(INSTALLED))
        for path in INSTALLED:
            self.assertRegex(spec, rf"%{{buildroot}}{re.escape(path)}\b", path)

    def test_release_follows_the_content_and_runtime_needs_are_required(self):
        spec = (PACKAGE / "athanor-resolver.spec").read_text()
        self.assertRegex(spec, r"(?m)^Release:\s+\d+%\{\?athanor_content\}%\{\?dist\}$")
        self.assertRegex(spec, r"(?m)^License:\s+GPL-3\.0-or-later$")
        requires = " ".join(re.findall(r"(?m)^Requires:\s+(.*)$", spec)).split()
        for need in ("systemd-resolved", "polkit", "athanor-system-tweaks"):
            self.assertIn(need, requires)


if __name__ == "__main__":
    unittest.main()
