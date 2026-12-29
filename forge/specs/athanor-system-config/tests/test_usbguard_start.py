"""usbguard-daemon decides the devices present once in a boot (doc_lock_and_prompts.md LP4)
(python3 -B -m unittest discover -s forge/specs/athanor-system-config/tests -v).

The script of the drop-in runs here with a stub in place of `usbguard`. What systemd and the
daemon make of the drop-in is for the dev VM: the acceptance stages daemoncrash and reboot.
"""

import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

PACKAGE = Path(__file__).resolve().parents[1]
SCRIPT = PACKAGE / "SOURCES/usr/libexec/athanor-usbguard-start"
DROP_IN_PATH = "/usr/lib/systemd/system/usbguard.service.d/50-athanor-start.conf"
DROP_IN = PACKAGE / "SOURCES" / DROP_IN_PATH.lstrip("/")
TMPFILES_PATH = "/usr/lib/tmpfiles.d/athanor-usbguard.conf"
TMPFILES = PACKAGE / "SOURCES" / TMPFILES_PATH.lstrip("/")
SHIPPED = PACKAGE / "SOURCES/etc/usbguard/usbguard-daemon.conf"
SPEC = PACKAGE / "athanor-system-config.spec"


class Script(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.configuration = self.work / "usbguard-daemon.conf"
        self.configuration.write_text(SHIPPED.read_text())
        self.later = self.work / "usbguard-later.conf"
        self.later.touch(mode=0o600)  # by tmpfiles.d
        self.environment = self.work / "usbguard-later.env"
        self.kernel = self.work / "authorized_default"
        self.kernel.write_text("1\n")
        self.calls = self.work / "calls"
        self.answers_at(1)

    def answers_at(self, call):
        """A stub `usbguard` that reaches no daemon before its CALL-th run, and like the daemon
        (Daemon::getParameter) knows two parameters, PresentDevicePolicy not among them."""
        stub = self.work / "usbguard"
        stub.write_text(
            "#!/usr/bin/bash\n"
            f'echo "$*" >>{self.calls}\n'
            f"(($(wc -l <{self.calls}) >= {call})) || {{ echo 'ERROR: IPC connect' >&2; exit 1; }}\n"
            'case "$*" in\n'
            '"get-parameter InsertedDevicePolicy") echo apply-policy; exit 0 ;;\n'
            '"get-parameter ImplicitPolicyTarget") echo block; exit 0 ;;\n'
            "esac\n"
            "echo 'ERROR: getParameter: unknown parameter' >&2\n"
            "exit 1\n"
        )
        stub.chmod(0o755)

    def run_script(self, verb, check=True, seconds="5"):
        env = {
            "PATH": os.environ["PATH"],
            "ATHANOR_USBGUARD_PERSON_CONF": str(self.configuration),
            "ATHANOR_USBGUARD_LATER_CONF": str(self.later),
            "ATHANOR_USBGUARD_LATER_ENV": str(self.environment),
            "ATHANOR_USBGUARD_KERNEL_DEFAULT": str(self.kernel),
            "ATHANOR_USBGUARD_COMMAND": str(self.work / "usbguard"),
            "ATHANOR_USBGUARD_WAIT": seconds,
        }
        return subprocess.run(
            [SCRIPT, verb],
            env=env,
            capture_output=True,
            text=True,
            check=check,
            timeout=30,
        )

    def policies(self):
        return [
            line
            for line in self.later.read_text().splitlines()
            if "PresentDevicePolicy" in line
        ]

    def test_the_first_start_of_a_boot_changes_nothing(self):
        self.run_script("prepare")
        self.assertEqual(self.later.read_text(), "")
        self.assertFalse(self.environment.exists())
        self.assertEqual(self.kernel.read_text(), "1\n")

    def test_a_controller_that_comes_after_the_decision_authorises_nothing(self):
        self.run_script("decided")
        self.assertEqual(self.kernel.read_text(), "0\n")

    def test_no_later_start_keeps_the_devices_when_the_kernel_default_stays(self):
        self.kernel.unlink()
        self.kernel.mkdir()
        self.assertNotEqual(self.run_script("decided", check=False).returncode, 0)
        self.assertFalse(self.environment.exists())

    def test_once_the_daemon_answers_a_later_start_keeps_the_devices(self):
        self.run_script("decided")
        self.assertEqual(
            self.environment.read_text(), f"ATHANOR_USBGUARD_CONF={self.later}\n"
        )
        self.run_script("prepare")
        self.assertEqual(self.policies(), ["PresentDevicePolicy=keep"])
        shipped = SHIPPED.read_text().splitlines()
        rest = [line for line in shipped if not line.startswith("PresentDevicePolicy=")]
        found = self.later.read_text().splitlines()
        self.assertEqual([line for line in found if line in rest], rest)
        self.assertEqual(stat.S_IMODE(self.later.stat().st_mode), 0o600)

    def test_a_later_start_reads_the_configuration_again(self):
        self.run_script("decided")
        self.run_script("prepare")
        # A person's file: no newline at the end, a policy written twice and with spaces.
        self.configuration.write_text(
            "PresentDevicePolicy=allow\n PresentDevicePolicy = allow\nAuditBackend=LinuxAudit"
        )
        self.run_script("prepare")
        self.assertEqual(self.policies(), ["PresentDevicePolicy=keep"])
        self.assertIn("AuditBackend=LinuxAudit", self.later.read_text().splitlines())

    def test_a_later_start_keeps_the_file_and_so_its_selinux_label(self):
        # The unit's read-only root hides SELinux from its commands: none of them can label a file.
        made = self.later.stat().st_ino
        self.run_script("decided")
        self.run_script("prepare")
        self.assertEqual(self.later.stat().st_ino, made)

    def test_a_configuration_that_cannot_be_read_stops_a_later_start(self):
        self.run_script("decided")
        self.configuration.unlink()
        self.assertNotEqual(self.run_script("prepare", check=False).returncode, 0)

    def test_it_waits_for_the_daemon_to_answer(self):
        self.answers_at(3)
        self.run_script("decided")
        self.assertEqual(len(self.calls.read_text().splitlines()), 3)
        self.assertTrue(self.environment.exists())

    def test_a_daemon_that_never_answers_has_decided_nothing(self):
        self.answers_at(1000)
        found = self.run_script("decided", check=False, seconds="1")
        self.assertNotEqual(found.returncode, 0)
        self.assertIn("IPC connect", found.stderr)
        self.assertFalse(self.environment.exists())
        self.assertEqual(self.kernel.read_text(), "1\n")

    def test_an_unknown_verb_is_refused(self):
        self.assertNotEqual(self.run_script("other", check=False).returncode, 0)


class DropIn(unittest.TestCase):
    def test_the_directives(self):
        lines = [
            line
            for line in DROP_IN.read_text().splitlines()
            if line and not line.startswith("#")
        ]
        self.assertEqual(
            lines,
            [
                "[Service]",
                "NoNewPrivileges=yes",
                "Environment=ATHANOR_USBGUARD_CONF=/etc/usbguard/usbguard-daemon.conf",
                "EnvironmentFile=-/run/usbguard-later.env",
                "ExecStartPre=/usr/libexec/athanor-usbguard-start prepare",
                "ExecStart=",
                "ExecStart=/usr/bin/usbguard-daemon -f -s -c ${ATHANOR_USBGUARD_CONF}",
                "ExecStartPost=-/usr/libexec/athanor-usbguard-start decided",
            ],
        )

    def test_the_script_and_the_unit_name_the_same_files(self):
        # /run, which a boot empties: a later boot must decide the devices again.
        text = SCRIPT.read_text()
        self.assertIn(":-/run/usbguard-later.env}", text)
        self.assertIn(":-/run/usbguard-later.conf}", text)
        self.assertIn(":-/sys/module/usbcore/parameters/authorized_default}", text)

    def test_a_boot_makes_the_file_the_daemon_reads(self):
        lines = [
            line
            for line in TMPFILES.read_text().splitlines()
            if line and not line.startswith("#")
        ]
        self.assertEqual(lines, ["f /run/usbguard-later.conf 0600 root root -"])

    def test_all_are_packaged(self):
        files = (
            SPEC.read_text()
            .partition("\n%files\n")[2]
            .partition("\n%changelog")[0]
            .splitlines()
        )
        self.assertIn(
            "%attr(0755,root,root) /usr/libexec/athanor-usbguard-start", files
        )
        self.assertIn(DROP_IN_PATH, files)
        self.assertIn(TMPFILES_PATH, files)
        self.assertIn(f"%dir {DROP_IN_PATH.rsplit('/', 1)[0]}", files)


if __name__ == "__main__":
    unittest.main()
