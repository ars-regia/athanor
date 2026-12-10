"""The lines of athanor-a11y.service and of Orca's drop-in (doc_accessibility.md AX3 and AX4 as
amended on 2026-12-10; python3 -B -m unittest discover -s forge/scripts/tests).

Neither file may set a key that gives the unit a user namespace under the user manager: there a
process of the same uid may attach with ptrace to the reader that receives every key
(doc_lock_and_prompts.md D43). The keys are verify.py's NAMESPACING_PROPERTY, so this test and
peer-exe read the same list."""

import importlib.util
import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
DATA = ROOT / "forge/specs/athanor-a11y/athanor-a11y-1.0.0/data"
spec = importlib.util.spec_from_file_location("verify", ROOT / "scripts/verify.py")
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)

# Keys that keep the host's user namespace, measured on systemd 262 (D43, and on 2026-12-10 for
# RestrictNamespaces= and IPAddressDeny=); the second is not enforced by the user manager.
CONFINEMENT = {
    "NoNewPrivileges": "yes",
    "SystemCallArchitectures": "native",
    "SystemCallFilter": "@system-service",
    "RestrictAddressFamilies": "AF_UNIX",
    "RestrictNamespaces": "yes",
    "RestrictRealtime": "yes",
    "RestrictSUIDSGID": "yes",
    "LockPersonality": "yes",
}


def lines(path):
    """{(section, key): value} of a unit file, the last assignment winning."""
    found, section = {}, None
    for line in path.read_text().splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("["):
            section = line.strip("[]")
            continue
        key, _, value = line.partition("=")
        found[(section, key.strip())] = value.strip()
    return found


class Units(unittest.TestCase):
    def assertNoNamespace(self, path):
        for line in path.read_text().splitlines():
            self.assertIsNone(
                verify.NAMESPACING_PROPERTY.match(line.strip()),
                f"{path.name}: {line.strip()} gives the unit a user namespace (D43)",
            )

    def test_the_watcher_is_a_confined_surface_of_the_session(self):
        unit = DATA / "athanor-a11y.service"
        got = lines(unit)
        want = {
            ("Unit", "PartOf"): "graphical-session.target",
            ("Unit", "StartLimitIntervalSec"): "600",
            ("Unit", "StartLimitBurst"): "10",
            ("Service", "ExecStart"): "/usr/bin/athanor-a11y watch",
            ("Service", "Restart"): "on-failure",
            ("Service", "RestartSec"): "100ms",
            ("Service", "MemoryHigh"): "24M",
            ("Service", "MemoryDenyWriteExecute"): "yes",
            ("Install", "WantedBy"): "athanor-session.target",
        }
        want.update((("Service", key), value) for key, value in CONFINEMENT.items())
        for key, value in want.items():
            self.assertEqual(got.get(key), value, key)
        self.assertNoNamespace(unit)
        preset = (DATA / "80-athanor-a11y.preset").read_text().splitlines()
        self.assertIn("enable athanor-a11y.service", preset)

    def test_orcas_drop_in_confines_without_a_namespace_and_keeps_its_command(self):
        dropin = DATA / "orca.service.d/athanor.conf"
        got = lines(dropin)
        for key, value in CONFINEMENT.items():
            self.assertEqual(got.get(("Service", key)), value, key)
        self.assertNoNamespace(dropin)
        text = dropin.read_text()
        self.assertNotIn(
            "athanor-a11y-gate", text, "the gate is not built (AX18 step 6)"
        )
        self.assertNotIn(("Service", "ExecStart"), got)
        # Not enforced by the user manager (measured 2026-12-10): no line that only looks safe.
        self.assertNotIn(("Service", "IPAddressDeny"), got)


if __name__ == "__main__":
    unittest.main()
