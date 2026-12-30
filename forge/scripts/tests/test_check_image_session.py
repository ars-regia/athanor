"""Tests of forge/scripts/check_image_session.py
(python3 -B -m unittest discover -s forge/scripts/tests).

Paths and names are written out here rather than read from the module, so a wrong constant in
the checker fails a test instead of moving the fake image with it."""

import importlib.util
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

ROOT = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "forge/scripts"))
spec = importlib.util.spec_from_file_location(
    "check_image_session", ROOT / "forge/scripts/check_image_session.py"
)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

SOURCES = ROOT / "forge/specs"
COMPOSITOR_SESSION_SOURCE = (
    SOURCES
    / "athanor-sulphur/athanor-sulphur-1.0.0/data/athanor-sulphur-session"
)
LOCK_SOURCES = SOURCES / "athanor-lock/athanor-lock-1.0.0/data"
UNLOCKD_SOURCES = SOURCES / "athanor-unlockd/SOURCES/usr/lib"
ALLOW_LIST_SOURCE = (
    SOURCES / "athanor-sulphur/athanor-sulphur-1.0.0/data/privileged-clients"
)
USER_UNIT_SOURCES = SOURCES / "athanor-system-services/SOURCES/usr/lib/systemd/user"
IDLE_SOURCES = SOURCES / "athanor-idle/athanor-idle-1.0.0/data"
IDLE_UNIT = "usr/lib/systemd/user/athanor-idle.service"
IDLE_ETC_DROPINS = "etc/systemd/user/athanor-idle.service.d"
IDLE_WANTS = "etc/systemd/user/athanor-session.target.wants"
A11Y_SOURCES = SOURCES / "athanor-a11y/athanor-a11y-1.0.0/data"
A11Y_UNIT = "usr/lib/systemd/user/athanor-a11y.service"
A11Y_ETC_DROPINS = "etc/systemd/user/athanor-a11y.service.d"
ORCA_UNIT = "usr/lib/systemd/user/orca.service"
ORCA_DROPIN = "usr/lib/systemd/user/orca.service.d/athanor.conf"
# The lines of orca 51.2's own unit that matter here.
ORCA_UNIT_TEXT = "[Service]\nType=notify-reload\nExecStart=orca --replace\nRestart=always\n"
SCREENSAVER = "usr/share/dbus-1/services/org.freedesktop.ScreenSaver.service"
FAILLOCK_DROPIN_SOURCE = (
    SOURCES / "polkit/SOURCES/polkit-agent-helper-service-faillock.conf"
)
PORTAL_SOURCES = (
    SOURCES / "athanor-xdg-desktop-portal-athanor/xdg-desktop-portal-athanor-1.0.0"
)

LAUNCHER = "usr/bin/athanor-desktop"
SESSION = "usr/bin/athanor-session"
SUPERVISOR = "usr/libexec/athanor/session-components"
COMPOSITOR_SESSION = "usr/bin/athanor-sulphur-session"
LOCK_UNIT = "usr/lib/systemd/user/athanor-lock.service"
LOCK_ETC_DROPINS = "etc/systemd/user/athanor-lock.service.d"
UNLOCKD_SOCKET_UNIT = "usr/lib/systemd/system/athanor-unlockd.socket"
UNLOCKD_UNIT = "usr/lib/systemd/system/athanor-unlockd@.service"
LOCK_PAM = ("usr/lib/pam.d/athanor-lock", "usr/lib/pam.d/athanor-lock-fingerprint")
ALLOW_LIST = "usr/share/athanor/sulphur/privileged-clients"
AGENT_UNIT = "usr/lib/systemd/user/athanor-polkit-agent.service"
AGENT_LIB_DROPINS = "usr/lib/systemd/user/athanor-polkit-agent.service.d"
AGENT_ETC_DROPINS = "etc/systemd/user/athanor-polkit-agent.service.d"
AGENT_SOURCES = SOURCES / "athanor-polkit-agent/athanor-polkit-agent-1.0.0/data"
OSD_UNIT = "usr/lib/systemd/user/athanor-osd.service"
OSD_SOURCES = SOURCES / "athanor-osd/athanor-osd-1.0.0/data"
SESSION_TARGET = "usr/lib/systemd/user/athanor-session.target"
HELPER = "usr/lib/polkit-1/polkit-agent-helper-1"
HELPER_SOCKET_UNIT = "usr/lib/systemd/system/polkit-agent-helper.socket"
SOCKETS_WANTS = "etc/systemd/system/sockets.target.wants"
HELPER_UNIT = "usr/lib/systemd/system/polkit-agent-helper@.service"
HELPER_LIB_DROPINS = "usr/lib/systemd/system/polkit-agent-helper@.service.d"
HELPER_ETC_DROPINS = "etc/systemd/system/polkit-agent-helper@.service.d"
HELPER_RUN_DROPINS = "run/systemd/system/polkit-agent-helper@.service.d"
READ_ONLY_TALLY = "leaves /run/faillock read-only"
# A user unit that needs its runtime directory written, as cosmic-settings-daemon's did until
# SD22 step 8: no shipped user unit needs it now, and `user_problems` checks the probe so that
# writable_problems' user side stays tested.
PROBE = "probe.service"
PROBE_UNIT = "usr/lib/systemd/user/probe.service"
PROBE_TEXT = (
    "[Service]\nExecStart=/usr/bin/probe\nProtectSystem=strict\nProtectHome=read-only\n"
    "ReadWritePaths=%t\n"
)
RETIRED_UNIT = "usr/lib/systemd/user/cosmic-settings-daemon.service"
AUDIO_SCHEMA = "usr/share/glib-2.0/schemas/org.athanor.desktop.audio.gschema.xml"
AUDIO_SCHEMA_SOURCE = (
    SOURCES / "athanor-sessiond/athanor-sessiond-1.0.0/data/org.athanor.desktop.audio.gschema.xml"
)
# The user unit directories, the lowest priority first (systemd.unit(5)).
USER_DIRS = (
    "usr/lib/systemd/user",
    "usr/local/lib/systemd/user",
    "usr/share/systemd/user",
    "usr/local/share/systemd/user",
    "run/systemd/user",
    "etc/systemd/user",
    "etc/xdg/systemd/user",
)
PROBE_ETC_DROPINS = "etc/systemd/user/probe.service.d"
READ_ONLY_RUNTIME = "leaves /run/user/UID read-only"
PORTALS_CONF = "usr/share/xdg-desktop-portal/athanor-portals.conf"
PORTALS = "usr/share/xdg-desktop-portal/portals"
DBUS_SERVICES = "usr/share/dbus-1/services"
FILE_CHOOSER_LINE = "org.freedesktop.impl.portal.FileChooser=gtk\n"
# The portal files of xdg-desktop-portal-gtk 1.15.3 and gnome-keyring 48, as Fedora 43 ships them.
GTK_PORTAL_TEXT = (
    "[portal]\nDBusName=org.freedesktop.impl.portal.desktop.gtk\n"
    "Interfaces=org.freedesktop.impl.portal.FileChooser;org.freedesktop.impl.portal.AppChooser;"
    "org.freedesktop.impl.portal.Print;org.freedesktop.impl.portal.Notification;"
    "org.freedesktop.impl.portal.Inhibit;org.freedesktop.impl.portal.Access;"
    "org.freedesktop.impl.portal.Account;org.freedesktop.impl.portal.Email;"
    "org.freedesktop.impl.portal.DynamicLauncher;org.freedesktop.impl.portal.Settings;\n"
    "UseIn=gnome\n"
)
KEYRING_PORTAL_TEXT = (
    "[portal]\nDBusName=org.freedesktop.secrets\n"
    "Interfaces=org.freedesktop.impl.portal.Secret\nUseIn=gnome\n"
)


def activation(name, exec_path=None, extra=""):
    """A D-Bus activation file for `name`, running a binary the fixture installs."""
    return f"[D-BUS Service]\nName={name}\nExec={exec_path or '/usr/libexec/' + name}\n{extra}"


# The sandbox line of polkit 127's own helper unit that matters here.
HELPER_UNIT_TEXT = "[Service]\nExecStart=/usr/lib/polkit-1/polkit-agent-helper-1\nProtectSystem=strict\n"


class ImageSession(unittest.TestCase):
    """A fake image root built from the repository's own sources, so the test also fails when a
    source drops the lock, the agent or the helper's faillock drop-in."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        for b in (
            "usr/bin/athanor-lock",
            "usr/libexec/athanor-unlockd",
            "usr/bin/athanor-idle",
            "usr/bin/athanor-polkit-agent",
            "usr/bin/athanor-osd",
            "usr/bin/athanor-a11y",
            "usr/libexec/athanor-recovery/session-console",
        ):
            self.write(b, "")
        self.write(COMPOSITOR_SESSION, COMPOSITOR_SESSION_SOURCE.read_text())
        # The switched image (LP18 step 3): the lock's unit enabled by its user preset, the
        # helper's socket by its system preset, the PAM stacks and the allow-list.
        self.write(LOCK_UNIT, (LOCK_SOURCES / "athanor-lock.service").read_text())
        self.enable("athanor-lock.service", IDLE_WANTS)
        self.write(
            UNLOCKD_SOCKET_UNIT,
            (UNLOCKD_SOURCES / "systemd/system/athanor-unlockd.socket").read_text(),
        )
        self.write(
            UNLOCKD_UNIT,
            (UNLOCKD_SOURCES / "systemd/system/athanor-unlockd@.service").read_text(),
        )
        self.enable("athanor-unlockd.socket", SOCKETS_WANTS)
        for pam in LOCK_PAM:
            self.write(pam, (UNLOCKD_SOURCES / "pam.d" / pam.rsplit("/", 1)[1]).read_text())
        self.write(ALLOW_LIST, ALLOW_LIST_SOURCE.read_text())
        # The retirement of cosmic-osd (LP18 step 5, doc_osd.md OD17 step 5): the agent and the
        # on-screen display enabled by their user presets.
        self.write(AGENT_UNIT, (AGENT_SOURCES / "athanor-polkit-agent.service").read_text())
        self.enable("athanor-polkit-agent.service", IDLE_WANTS)
        self.write(OSD_UNIT, (OSD_SOURCES / "athanor-osd.service").read_text())
        self.enable("athanor-osd.service", IDLE_WANTS)
        self.write(
            SESSION_TARGET, (USER_UNIT_SOURCES / "athanor-session.target").read_text()
        )
        self.write(IDLE_UNIT, (IDLE_SOURCES / "athanor-idle.service").read_text())
        self.enable("athanor-idle.service", IDLE_WANTS)
        self.write(A11Y_UNIT, (A11Y_SOURCES / "athanor-a11y.service").read_text())
        self.enable("athanor-a11y.service", IDLE_WANTS)
        self.write(ORCA_UNIT, ORCA_UNIT_TEXT)
        self.write(ORCA_DROPIN, (A11Y_SOURCES / "orca.service.d/athanor.conf").read_text())
        self.write(SCREENSAVER, (IDLE_SOURCES / "org.freedesktop.ScreenSaver.service").read_text())
        self.write(PROBE_UNIT, PROBE_TEXT)
        self.write(AUDIO_SCHEMA, AUDIO_SCHEMA_SOURCE.read_text())
        self.write(PORTALS_CONF, (PORTAL_SOURCES / "athanor-portals.conf").read_text())
        self.write(
            f"{PORTALS}/athanor.portal", (PORTAL_SOURCES / "athanor.portal").read_text()
        )
        self.write(f"{PORTALS}/gtk.portal", GTK_PORTAL_TEXT)
        self.write(f"{PORTALS}/gnome-keyring.portal", KEYRING_PORTAL_TEXT)
        for name in (
            "org.freedesktop.impl.portal.desktop.athanor",
            "org.freedesktop.impl.portal.desktop.gtk",
            "org.freedesktop.secrets",
        ):
            self.write(f"{DBUS_SERVICES}/{name}.service", activation(name))
            self.write(f"usr/libexec/{name}", "")
        self.write(HELPER, "")
        os.chmod(self.root / HELPER, 0o755)
        self.write(HELPER_SOCKET_UNIT, "[Socket]\n")
        self.enable("polkit-agent-helper.socket", SOCKETS_WANTS)
        self.write(HELPER_UNIT, HELPER_UNIT_TEXT)
        self.write(
            f"{HELPER_LIB_DROPINS}/50-athanor-faillock.conf",
            FAILLOCK_DROPIN_SOURCE.read_text(),
        )

    def tearDown(self):
        self.tmp.cleanup()

    def write(self, rel, text):
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def enable(self, unit, wants):
        d = self.root / wants
        d.mkdir(parents=True, exist_ok=True)
        (d / unit).symlink_to("/usr/lib/systemd/system/" + unit)

    def edit(self, rel, old, new):
        path = self.root / rel
        text = path.read_text()
        self.assertIn(old, text)
        path.write_text(text.replace(old, new))

    def problems(self):
        """The image's problems, and the probe's (PROBE)."""
        return mod.problems(root=self.root) + mod.writable_problems(
            self.root,
            mod.USER_UNITS,
            PROBE,
            mod.USER_RUNTIME_DIR,
            mod.USER_RUNTIME_DIR,
            "the probe has no runtime directory",
            "the probe cannot write its runtime directory",
        )

    def assertProblem(self, words):
        found = self.problems()
        self.assertEqual(len(found), 1, found)
        self.assertIn(words, found[0])

    def test_the_repository_sources_pass(self):
        self.assertEqual(self.problems(), [])

    def test_each_missing_binary_fails(self):
        for binary in (
            "usr/bin/athanor-lock",
            "usr/libexec/athanor-unlockd",
            "usr/bin/athanor-idle",
            "usr/bin/athanor-polkit-agent",
            "usr/bin/athanor-osd",
            "usr/bin/athanor-a11y",
            "usr/libexec/athanor-recovery/session-console",
        ):
            with self.subTest(binary=binary):
                (self.root / binary).unlink()
                self.assertProblem(f"/{binary} is missing")
                self.write(binary, "")

    def test_an_assignment_with_spaces_around_the_equals_sign_counts(self):
        self.write(
            f"{AGENT_ETC_DROPINS}/50-x.conf", "[Service]\n  NoNewPrivileges = no  \n"
        )
        self.assertProblem("NoNewPrivileges=true")

    def test_a_setting_outside_the_service_section_is_ignored(self):
        self.write(f"{AGENT_ETC_DROPINS}/50-x.conf", "[Unit]\nNoNewPrivileges=no\n")
        self.assertEqual(self.problems(), [])

    def test_an_osd_the_session_does_not_want_fails(self):
        (self.root / IDLE_WANTS / "athanor-osd.service").unlink()
        self.assertProblem("athanor-osd.service is not wanted by athanor-session.target")

    def test_an_osd_without_no_new_privileges_fails(self):
        self.edit(OSD_UNIT, "NoNewPrivileges=yes", "NoNewPrivileges=no")
        self.assertProblem("NoNewPrivileges=true")

    def test_the_lock_enabled_without_the_helper_socket_fails(self):
        # One of the two enabled is a session that locks and can never unlock (R1).
        (self.root / SOCKETS_WANTS / "athanor-unlockd.socket").unlink()
        self.assertProblem("athanor-unlockd.socket is not enabled")

    def test_the_helper_socket_enabled_without_the_lock_fails(self):
        (self.root / IDLE_WANTS / "athanor-lock.service").unlink()
        self.assertProblem("athanor-lock.service is not wanted by athanor-session.target")

    def test_a_masked_unlockd_socket_fails(self):
        self.write("etc/systemd/system/athanor-unlockd.socket", "")
        self.assertProblem("athanor-unlockd.socket is not enabled")

    def test_an_enabled_unlockd_socket_without_its_unit_file_fails(self):
        (self.root / UNLOCKD_SOCKET_UNIT).unlink()
        self.assertProblem("athanor-unlockd.socket is enabled but its unit file is missing")

    def test_a_missing_helper_template_fails(self):
        (self.root / UNLOCKD_UNIT).unlink()
        self.assertProblem("/usr/lib/systemd/system/athanor-unlockd@.service is missing")

    def test_a_missing_lock_unit_fails(self):
        (self.root / LOCK_UNIT).unlink()
        self.assertProblem("/usr/lib/systemd/user/athanor-lock.service is missing")

    def test_a_masked_lock_fails(self):
        mask = self.root / "etc/systemd/user/athanor-lock.service"
        mask.symlink_to("/dev/null")
        self.assertProblem("masks or replaces the lock's unit")

    def test_a_lock_wants_link_masked_in_etc_fails(self):
        (self.root / IDLE_WANTS / "athanor-lock.service").unlink()
        (self.root / IDLE_WANTS / "athanor-lock.service").symlink_to("/dev/null")
        self.assertProblem("athanor-lock.service is not wanted by athanor-session.target")

    def test_each_missing_pam_stack_of_the_lock_fails(self):
        for pam in LOCK_PAM:
            with self.subTest(pam=pam):
                text = (self.root / pam).read_text()
                (self.root / pam).unlink()
                self.assertProblem(f"/{pam} is missing")
                self.write(pam, text)

    def test_a_drop_in_that_sets_the_lock_environment_fails(self):
        for line in (
            "Environment=ATHANOR_I18N_CATALOG=/tmp/x.mo",
            "Environment=OTHER=1",
            "EnvironmentFile=/tmp/env",
            "PassEnvironment=ATHANOR_I18N_CATALOG",
            "UnsetEnvironment=",
            "UnsetEnvironment=OTHER",
            "# ATHANOR_I18N_CATALOG",
        ):
            with self.subTest(line=line):
                self.write(f"{LOCK_ETC_DROPINS}/50-x.conf", f"[Service]\n{line}\n")
                self.assertProblem("sets or unsets the lock's environment")

    def test_a_drop_in_for_every_service_or_the_prefix_that_sets_the_environment_fails(self):
        """systemd applies service.d/ and athanor-.service.d/ to the lock as to its own drop-ins."""
        for directory in (
            "etc/systemd/user/service.d",
            "usr/lib/systemd/user/service.d",
            "etc/systemd/user/athanor-.service.d",
        ):
            for line in ("Environment=ATHANOR_I18N_CATALOG=/tmp/x.mo", "UnsetEnvironment="):
                with self.subTest(directory=directory, line=line):
                    self.write(f"{directory}/50-x.conf", f"[Service]\n{line}\n")
                    self.assertProblem("sets or unsets the lock's environment")
                    (self.root / directory / "50-x.conf").unlink()

    def test_a_drop_in_for_every_service_without_the_environment_passes(self):
        """systemd's own service.d/10-timeout-abort.conf sets no environment."""
        self.write("usr/lib/systemd/user/service.d/10-timeout-abort.conf", "[Service]\nTimeoutStopFailureMode=abort\n")
        self.assertEqual(self.problems(), [])

    def test_a_drop_in_that_replaces_the_lock_fails(self):
        self.write(
            f"{LOCK_ETC_DROPINS}/50-x.conf",
            "[Service]\nExecStart=\nExecStart=/usr/bin/true\n",
        )
        self.assertProblem("overrides the lock's ExecStart")

    def test_a_second_grant_of_the_session_lock_fails(self):
        for line in (
            "/usr/bin/cosmic-greeter cosmic-greeter-locker.scope ext_session_lock_manager_v1",
            "/usr/bin/athanor-lock other.service ext_session_lock_manager_v1",
            "/usr/bin/athanor-bar athanor-bar.service zwlr_layer_shell_v1 ext_session_lock_manager_v1",
        ):
            with self.subTest(line=line):
                self.write(ALLOW_LIST, ALLOW_LIST_SOURCE.read_text() + line + "\n")
                self.assertProblem(f"grants ext_session_lock_manager_v1 to {' '.join(line.split()[:2])}")

    def test_an_allow_list_without_the_lock_fails(self):
        self.edit(ALLOW_LIST, "athanor-lock.service ext_session_lock_manager_v1", "athanor-lock.service")
        self.assertProblem("does not grant /usr/bin/athanor-lock athanor-lock.service")

    def test_a_compositor_without_its_allow_list_fails(self):
        (self.root / ALLOW_LIST).unlink()
        self.assertEqual(self.problems(), [])
        self.write("usr/bin/athanor-sulphur", "")
        self.assertProblem("privileged-clients is missing")

    def test_the_old_supervisor_fails(self):
        self.write(SUPERVISOR, "session_components() { :; }\n")
        self.assertProblem("/usr/libexec/athanor/session-components is back")

    def test_a_session_script_that_names_the_old_supervisor_fails(self):
        text = (self.root / COMPOSITOR_SESSION).read_text()
        self.write(COMPOSITOR_SESSION, text + ". /usr/libexec/athanor/session-components\n")
        self.assertProblem(f"/{COMPOSITOR_SESSION} names")

    def test_the_retired_session_of_cosmic_comp_fails(self):
        for script in (LAUNCHER, SESSION):
            with self.subTest(script=script):
                self.write(script, "#!/bin/sh\n")
                self.assertProblem(f"/{script} is back")
                (self.root / script).unlink()
                (self.root / script).symlink_to("/nowhere")
                self.assertProblem(f"/{script} is back")
                (self.root / script).unlink()

    def test_an_image_without_the_greeter_s_session_fails(self):
        (self.root / COMPOSITOR_SESSION).unlink()
        self.assertProblem(f"/{COMPOSITOR_SESSION} is missing")

    def test_an_idle_daemon_the_session_does_not_want_fails(self):
        (self.root / IDLE_WANTS / "athanor-idle.service").unlink()
        self.assertProblem("athanor-idle.service is not wanted by athanor-session.target")

    def test_an_idle_wants_link_masked_in_etc_fails(self):
        mask = self.root / IDLE_WANTS / "athanor-idle.service"
        mask.unlink()
        mask.symlink_to("/dev/null")
        self.assertProblem("athanor-idle.service is not wanted by athanor-session.target")

    def test_an_idle_wants_link_masked_by_a_relative_link_fails(self):
        mask = self.root / IDLE_WANTS / "athanor-idle.service"
        mask.unlink()
        mask.symlink_to("../../../../dev/null")
        self.assertProblem("athanor-idle.service is not wanted by athanor-session.target")

    def test_a_dangling_idle_wants_link_passes(self):
        link = self.root / IDLE_WANTS / "athanor-idle.service"
        link.unlink()
        link.symlink_to("/usr/lib/systemd/user/athanor-idle.service")
        self.assertEqual(self.problems(), [])

    def test_a_spaced_second_screensaver_activation_fails(self):
        self.write("usr/local/share/dbus-1/services/org.example.Idle.service",
                   "[D-BUS Service]\nName = org.freedesktop.ScreenSaver\nExec=/usr/bin/other\n")
        self.assertProblem("org.freedesktop.ScreenSaver is activated by")

    def test_a_missing_idle_unit_fails(self):
        (self.root / IDLE_UNIT).unlink()
        found = self.problems()
        self.assertTrue(any("athanor-idle.service is missing" in p for p in found), found)

    def test_a_masked_idle_daemon_fails(self):
        (self.root / "etc/systemd/user").mkdir(parents=True, exist_ok=True)
        (self.root / "etc/systemd/user/athanor-idle.service").symlink_to("/dev/null")
        found = self.problems()
        self.assertTrue(any("masks or replaces the idle daemon's unit" in p for p in found), found)

    def test_a_drop_in_that_replaces_the_idle_daemon_fails(self):
        self.write(f"{IDLE_ETC_DROPINS}/50-x.conf", "[Service]\nExecStart=\nExecStart=/bin/true\n")
        self.assertProblem("overrides the idle daemon's ExecStart")

    def test_a_drop_in_that_lifts_the_idle_daemons_no_new_privileges_fails(self):
        self.write(f"{IDLE_ETC_DROPINS}/50-x.conf", "[Service]\nNoNewPrivileges=no\n")
        self.assertProblem("athanor-idle.service with its drop-ins does not set NoNewPrivileges=true")

    def test_a_screen_reader_watcher_the_session_does_not_want_fails(self):
        (self.root / IDLE_WANTS / "athanor-a11y.service").unlink()
        self.assertProblem("athanor-a11y.service is not wanted by athanor-session.target")

    def test_a_missing_screen_reader_watcher_unit_fails(self):
        (self.root / A11Y_UNIT).unlink()
        found = self.problems()
        self.assertTrue(any("athanor-a11y.service is missing" in p for p in found), found)

    def test_a_drop_in_that_lifts_the_watchers_no_new_privileges_fails(self):
        self.write(f"{A11Y_ETC_DROPINS}/50-x.conf", "[Service]\nNoNewPrivileges=no\n")
        self.assertProblem("athanor-a11y.service with its drop-ins does not set NoNewPrivileges=true")

    def test_a_missing_orca_drop_in_fails(self):
        (self.root / ORCA_DROPIN).unlink()
        found = self.problems()
        self.assertTrue(any(f"/{ORCA_DROPIN} is missing" in p for p in found), found)

    def test_a_drop_in_that_replaces_orca_fails(self):
        self.write("etc/systemd/user/orca.service.d/50-x.conf", "[Service]\nExecStart=\nExecStart=/bin/true\n")
        self.assertProblem("overrides the screen reader's ExecStart")

    def test_a_missing_orca_unit_fails(self):
        (self.root / ORCA_UNIT).unlink()
        self.assertProblem("orca.service is missing")

    def test_a_second_screensaver_activation_fails(self):
        self.write("usr/share/dbus-1/services/org.example.Idle.service",
                   "[D-BUS Service]\nName=org.freedesktop.ScreenSaver\nExec=/usr/bin/other\n")
        self.assertProblem("org.freedesktop.ScreenSaver is activated by")

    def test_a_screensaver_activation_in_usr_local_fails(self):
        self.write("usr/local/share/dbus-1/services/org.freedesktop.ScreenSaver.service",
                   "[D-BUS Service]\nName=org.freedesktop.ScreenSaver\nExec=/usr/bin/other\n")
        self.assertProblem("org.freedesktop.ScreenSaver is activated by")

    def test_an_unrelated_malformed_activation_file_passes(self):
        (self.root / DBUS_SERVICES).mkdir(parents=True, exist_ok=True)
        (self.root / DBUS_SERVICES / "org.example.Broken.service").write_bytes(b"[D-BUS Service\nName=\xff\n")
        self.assertEqual(self.problems(), [])

    def test_a_dangling_activation_link_passes(self):
        (self.root / DBUS_SERVICES / "org.example.Gone.service").symlink_to("/nonexistent")
        self.assertEqual(self.problems(), [])

    def test_a_missing_screensaver_activation_fails(self):
        (self.root / SCREENSAVER).unlink()
        self.assertProblem("org.freedesktop.ScreenSaver is activated by no file")

    def test_a_screensaver_activation_that_starts_another_unit_fails(self):
        self.edit(SCREENSAVER, "SystemdService=athanor-idle.service", "SystemdService=athanor-osd.service")
        self.assertProblem("does not start athanor-idle.service")

    def test_a_missing_agent_unit_fails(self):
        (self.root / AGENT_UNIT).unlink()
        self.assertProblem("/usr/lib/systemd/user/athanor-polkit-agent.service is missing")

    def test_an_agent_without_no_new_privileges_fails(self):
        self.edit(AGENT_UNIT, "NoNewPrivileges=yes", "NoNewPrivileges=false")
        self.assertProblem("NoNewPrivileges=true")

    def test_a_drop_in_that_lifts_no_new_privileges_fails(self):
        self.write(f"{AGENT_ETC_DROPINS}/50-x.conf", "[Service]\nNoNewPrivileges=no\n")
        self.assertProblem("NoNewPrivileges=true")

    def test_a_later_drop_in_that_restores_no_new_privileges_passes(self):
        self.write(f"{AGENT_LIB_DROPINS}/10-x.conf", "[Service]\nNoNewPrivileges=no\n")
        self.write(
            f"{AGENT_ETC_DROPINS}/20-y.conf", "[Service]\nNoNewPrivileges=true\n"
        )
        self.assertEqual(self.problems(), [])

    def test_an_etc_drop_in_replaces_the_usr_lib_one_of_the_same_name(self):
        self.write(f"{AGENT_LIB_DROPINS}/50-x.conf", "[Service]\nNoNewPrivileges=no\n")
        self.write(f"{AGENT_ETC_DROPINS}/50-x.conf", "[Service]\n")
        self.assertEqual(self.problems(), [])

    def test_an_etc_drop_in_wins_over_the_usr_lib_one_of_the_same_name(self):
        self.write(
            f"{AGENT_LIB_DROPINS}/50-x.conf", "[Service]\nNoNewPrivileges=true\n"
        )
        self.write(f"{AGENT_ETC_DROPINS}/50-x.conf", "[Service]\nNoNewPrivileges=no\n")
        self.assertProblem("NoNewPrivileges=true")

    def test_a_drop_in_without_the_conf_suffix_is_ignored(self):
        self.write(
            f"{AGENT_ETC_DROPINS}/50-x.conf.off", "[Service]\nNoNewPrivileges=no\n"
        )
        self.write(
            f"{AGENT_ETC_DROPINS}/60-y", "[Service]\nExecStart=\nExecStart=/bin/true\n"
        )
        self.assertEqual(self.problems(), [])

    def test_a_drop_in_that_overrides_the_agent_exec_start_fails(self):
        self.write(
            f"{AGENT_ETC_DROPINS}/50-x.conf",
            "[Service]\nExecStart=\nExecStart=/usr/bin/true\n",
        )
        self.assertProblem("etc/systemd/user/athanor-polkit-agent.service.d/50-x.conf overrides")

    def test_a_masked_agent_fails(self):
        mask = self.root / "etc/systemd/user/athanor-polkit-agent.service"
        mask.parent.mkdir(parents=True, exist_ok=True)
        mask.symlink_to("/dev/null")
        self.assertProblem("masks or replaces")

    def test_a_session_that_does_not_want_the_agent_fails(self):
        (self.root / IDLE_WANTS / "athanor-polkit-agent.service").unlink()
        self.assertProblem("athanor-polkit-agent.service is not wanted by athanor-session.target")

    def test_a_missing_helper_fails(self):
        (self.root / HELPER).unlink()
        self.assertProblem("/usr/lib/polkit-1/polkit-agent-helper-1 is missing")

    def test_a_setuid_helper_fails(self):
        os.chmod(self.root / HELPER, 0o4755)
        self.assertProblem("is setuid")

    def test_a_disabled_helper_socket_fails(self):
        (self.root / SOCKETS_WANTS / "polkit-agent-helper.socket").unlink()
        self.assertProblem("polkit-agent-helper.socket is not enabled")

    def test_a_masked_helper_socket_fails(self):
        self.write("etc/systemd/system/polkit-agent-helper.socket", "")
        self.assertProblem("polkit-agent-helper.socket is not enabled")

    def test_an_enabled_helper_socket_without_its_unit_file_fails(self):
        (self.root / HELPER_SOCKET_UNIT).unlink()
        self.assertProblem(
            "polkit-agent-helper.socket is enabled but its unit file is missing"
        )

    def test_a_missing_helper_unit_fails(self):
        (self.root / HELPER_UNIT).unlink()
        self.assertProblem(
            "/usr/lib/systemd/system/polkit-agent-helper@.service is missing"
        )

    def test_a_strict_helper_without_the_faillock_drop_in_fails(self):
        (self.root / HELPER_LIB_DROPINS / "50-athanor-faillock.conf").unlink()
        self.assertProblem(READ_ONLY_TALLY)

    def test_a_later_drop_in_that_resets_read_write_paths_fails(self):
        self.write(f"{HELPER_ETC_DROPINS}/90-x.conf", "[Service]\nReadWritePaths=\n")
        self.assertProblem(READ_ONLY_TALLY)

    def test_an_etc_drop_in_of_the_same_name_replaces_the_faillock_one(self):
        self.write(f"{HELPER_ETC_DROPINS}/50-athanor-faillock.conf", "[Service]\n")
        self.assertProblem(READ_ONLY_TALLY)

    def test_a_parent_directory_or_an_optional_entry_covers_the_tally(self):
        for entry in ("/run", "-/run/faillock", "/run/faillock/"):
            with self.subTest(entry=entry):
                self.write(
                    f"{HELPER_LIB_DROPINS}/50-athanor-faillock.conf",
                    f"[Service]\nReadWritePaths={entry}\n",
                )
                self.assertEqual(self.problems(), [])

    def test_a_sibling_path_does_not_cover_the_tally(self):
        self.write(
            f"{HELPER_LIB_DROPINS}/50-athanor-faillock.conf",
            "[Service]\nReadWritePaths=/run/fail\n",
        )
        self.assertProblem(READ_ONLY_TALLY)

    def test_a_helper_without_protect_system_strict_needs_no_drop_in(self):
        (self.root / HELPER_LIB_DROPINS / "50-athanor-faillock.conf").unlink()
        self.edit(HELPER_UNIT, "ProtectSystem=strict", "ProtectSystem=full")
        self.assertEqual(self.problems(), [])

    def faillock_dropin(self, text):
        self.write(f"{HELPER_LIB_DROPINS}/50-athanor-faillock.conf", text)

    def test_the_faillock_drop_in_outside_the_service_section_fails(self):
        self.faillock_dropin("[Unit]\nReadWritePaths=/run/faillock\n")
        self.assertProblem(READ_ONLY_TALLY)

    def test_a_later_protect_system_decides(self):
        (self.root / HELPER_LIB_DROPINS / "50-athanor-faillock.conf").unlink()
        self.write(f"{HELPER_ETC_DROPINS}/90-x.conf", "[Service]\nProtectSystem=full\n")
        self.assertEqual(self.problems(), [])
        self.edit(HELPER_UNIT, "ProtectSystem=strict", "ProtectSystem=full")
        self.write(
            f"{HELPER_ETC_DROPINS}/90-x.conf", "[Service]\nProtectSystem=strict\n"
        )
        self.assertProblem(READ_ONLY_TALLY)

    def test_read_write_paths_add_up_across_drop_ins(self):
        self.write(
            f"{HELPER_ETC_DROPINS}/90-x.conf", "[Service]\nReadWritePaths=/var/tmp\n"
        )
        self.assertEqual(self.problems(), [])

    def test_a_read_only_or_inaccessible_tally_fails(self):
        for key in ("ReadOnlyPaths", "InaccessiblePaths"):
            for entry in ("/run/faillock", "/run/faillock/", "-/run//faillock"):
                with self.subTest(key=key, entry=entry):
                    self.write(
                        f"{HELPER_ETC_DROPINS}/90-x.conf", f"[Service]\n{key}={entry}\n"
                    )
                    self.assertProblem(READ_ONLY_TALLY)

    def test_a_deeper_read_write_path_wins_over_a_read_only_parent(self):
        self.write(f"{HELPER_ETC_DROPINS}/90-x.conf", "[Service]\nReadOnlyPaths=/run\n")
        self.assertEqual(self.problems(), [])

    def test_a_deeper_read_only_path_wins_over_a_writable_parent(self):
        self.faillock_dropin(
            "[Service]\nReadWritePaths=/run\nReadOnlyPaths=/run/faillock\n"
        )
        self.assertProblem(READ_ONLY_TALLY)

    def test_slashes_are_normalised(self):
        for entry in ("//run//faillock", "/run/faillock//", "+/run/faillock"):
            with self.subTest(entry=entry):
                self.faillock_dropin(f"[Service]\nReadWritePaths={entry}\n")
                self.assertEqual(self.problems(), [])

    def test_the_runtime_directory_specifier_expands_to_run(self):
        self.faillock_dropin("[Service]\nReadWritePaths=%t/faillock\n")
        self.assertEqual(self.problems(), [])

    def test_another_specifier_fails_as_unsupported(self):
        self.faillock_dropin("[Service]\nReadWritePaths=%S/faillock\n")
        self.assertProblem("specifier other than %t")

    def test_a_masked_helper_unit_fails(self):
        for d in ("etc/systemd/system", "run/systemd/system"):
            with self.subTest(dir=d):
                mask = self.root / d / "polkit-agent-helper@.service"
                mask.parent.mkdir(parents=True, exist_ok=True)
                mask.symlink_to("/dev/null")
                self.assertProblem("polkit-agent-helper@.service is masked")
                mask.unlink()

    def test_an_etc_helper_unit_replaces_the_usr_lib_one(self):
        self.write(
            "etc/systemd/system/polkit-agent-helper@.service",
            HELPER_UNIT_TEXT.replace("strict", "full"),
        )
        (self.root / HELPER_LIB_DROPINS / "50-athanor-faillock.conf").unlink()
        self.assertEqual(self.problems(), [])

    def test_an_etc_helper_unit_replaces_the_run_one(self):
        (self.root / HELPER_LIB_DROPINS / "50-athanor-faillock.conf").unlink()
        relaxed = HELPER_UNIT_TEXT.replace("strict", "full")
        self.write("run/systemd/system/polkit-agent-helper@.service", HELPER_UNIT_TEXT)
        self.write("etc/systemd/system/polkit-agent-helper@.service", relaxed)
        self.assertEqual(self.problems(), [])
        self.write("run/systemd/system/polkit-agent-helper@.service", relaxed)
        self.write("etc/systemd/system/polkit-agent-helper@.service", HELPER_UNIT_TEXT)
        self.assertProblem(READ_ONLY_TALLY)

    def test_a_run_drop_in_counts(self):
        self.write(
            f"{HELPER_RUN_DROPINS}/90-x.conf",
            "[Service]\nReadOnlyPaths=/run/faillock\n",
        )
        self.assertProblem(READ_ONLY_TALLY)

    def test_an_etc_drop_in_replaces_the_run_one_of_the_same_name(self):
        self.write(
            f"{HELPER_RUN_DROPINS}/90-x.conf",
            "[Service]\nReadOnlyPaths=/run/faillock\n",
        )
        self.write(f"{HELPER_ETC_DROPINS}/90-x.conf", "[Service]\n")
        self.assertEqual(self.problems(), [])
        self.write(f"{HELPER_RUN_DROPINS}/90-x.conf", "[Service]\n")
        self.write(
            f"{HELPER_ETC_DROPINS}/90-x.conf",
            "[Service]\nReadOnlyPaths=/run/faillock\n",
        )
        self.assertProblem(READ_ONLY_TALLY)

    def test_an_inaccessible_parent_fails_whatever_its_depth(self):
        for entry in ("/run", "/"):
            with self.subTest(entry=entry):
                self.faillock_dropin(
                    f"[Service]\nReadWritePaths=/run/faillock\nInaccessiblePaths={entry}\n"
                )
                self.assertProblem(READ_ONLY_TALLY)

    def test_a_relative_path_is_dropped(self):
        self.faillock_dropin("[Service]\nReadWritePaths=run/faillock\n")
        self.assertProblem(READ_ONLY_TALLY)

    def test_a_sibling_with_a_common_prefix_does_not_cover(self):
        self.faillock_dropin("[Service]\nReadWritePaths=/run/fail\n")
        self.assertProblem(READ_ONLY_TALLY)

    def test_an_indented_drop_in_counts(self):
        self.faillock_dropin("  [Service]\n  ReadWritePaths=/run/faillock\n")
        self.assertEqual(self.problems(), [])

    def test_the_root_covers_at_depth_zero(self):
        self.faillock_dropin("[Service]\nReadWritePaths=/\n")
        self.assertEqual(self.problems(), [])
        self.faillock_dropin("[Service]\nReadWritePaths=/\nReadOnlyPaths=/run\n")
        self.assertProblem(READ_ONLY_TALLY)
        self.faillock_dropin("[Service]\nReadWritePaths=/run\nReadOnlyPaths=/\n")
        self.assertEqual(self.problems(), [])

    def test_the_deepest_of_several_entries_counts(self):
        self.faillock_dropin(
            "[Service]\nReadWritePaths=/run /run/faillock\nReadOnlyPaths=/run\n"
        )
        self.assertEqual(self.problems(), [])
        self.faillock_dropin(
            "[Service]\nReadWritePaths=/run/faillock\nReadOnlyPaths=/run /run/faillock\n"
        )
        self.assertProblem(READ_ONLY_TALLY)

    def test_the_settings_daemon_is_absent(self):
        self.write(RETIRED_UNIT, "[Service]\nExecStart=/usr/bin/cosmic-settings-daemon\n")
        self.assertProblem("cosmic-settings-daemon was retired")
        (self.root / RETIRED_UNIT).unlink()
        (self.root / "etc/systemd/user").mkdir(parents=True, exist_ok=True)
        (self.root / "etc/systemd/user/cosmic-settings-daemon.service").symlink_to("/dev/null")
        self.assertEqual(self.problems(), [], "a mask starts nothing")

    def test_a_want_of_the_settings_daemon_fails(self):
        self.write("usr/lib/systemd/user/extra.target", "[Unit]\nWants=a.service cosmic-settings-daemon.service\n")
        self.assertProblem("has Wants=cosmic-settings-daemon.service")

    def test_a_requirement_in_a_drop_in_fails(self):
        self.write("etc/systemd/user/extra.target.d/x.conf", "[Unit]\nRequires=cosmic-settings-daemon.service\n")
        self.assertProblem("has Requires=cosmic-settings-daemon.service")

    def test_a_wants_link_to_the_settings_daemon_fails(self):
        d = self.root / "etc/systemd/user/graphical-session.target.wants"
        d.mkdir(parents=True, exist_ok=True)
        (d / "cosmic-settings-daemon.service").symlink_to("/usr/lib/systemd/user/cosmic-settings-daemon.service")
        self.assertProblem("pulls in cosmic-settings-daemon.service")

    def test_a_bus_activation_of_the_settings_daemon_fails(self):
        rel = "usr/share/dbus-1/services/com.system76.CosmicSettingsDaemon.service"
        self.write(rel, "[D-BUS Service]\nName=com.system76.CosmicSettingsDaemon\nExec=/usr/bin/cosmic-settings-daemon\n")
        self.assertProblem("activates cosmic-settings-daemon on the bus")
        self.write(rel, "[D-BUS Service]\nName=x\nExec=/bin/false\nSystemdService=cosmic-settings-daemon.service\n")
        self.assertProblem("activates cosmic-settings-daemon on the bus")
        self.write(rel, "[D-BUS Service]\nName=x\nExec=/usr/bin/cosmic-settings-daemon-helper\n")
        self.assertEqual(self.problems(), [], "another program")

    def test_an_autostart_entry_of_the_settings_daemon_fails(self):
        rel = "etc/xdg/autostart/cosmic-settings-daemon.desktop"
        self.write(rel, "[Desktop Entry]\nType=Application\nExec=env A=1 cosmic-settings-daemon\n")
        self.assertProblem("starts cosmic-settings-daemon at login")
        self.write(rel, "[Desktop Entry]\nType=Application\n# Exec=cosmic-settings-daemon\nExec=true\n")
        self.assertEqual(self.problems(), [], "a comment starts nothing")

    def test_an_upholds_link_to_the_settings_daemon_fails(self):
        d = self.root / "usr/lib/systemd/user/graphical-session.target.upholds"
        d.mkdir(parents=True, exist_ok=True)
        (d / "cosmic-settings-daemon.service").symlink_to("../cosmic-settings-daemon.service")
        self.assertProblem("pulls in cosmic-settings-daemon.service")

    def test_a_want_continued_onto_the_next_line_fails(self):
        self.write("usr/lib/systemd/user/extra.target", "[Unit]\nWants=a.service \\\n  cosmic-settings-daemon.service\n")
        self.assertProblem("has Wants=cosmic-settings-daemon.service")

    def test_a_comment_inside_a_continuation_is_skipped_and_the_line_joins_what_follows(self):
        # systemd.syntax(7): systemd reads this as Wants=a.service cosmic-settings-daemon.service.
        self.write("usr/lib/systemd/user/extra.target", "[Unit]\nWants=a.service \\\n# note\n  cosmic-settings-daemon.service\n")
        self.assertProblem("has Wants=cosmic-settings-daemon.service")

    def test_a_dangling_link_in_a_starting_directory_passes(self):
        d = self.root / "usr/lib/systemd/user/default.target.wants"
        d.mkdir(parents=True, exist_ok=True)
        (d / "gone.service").symlink_to("/usr/lib/systemd/user/gone.service")
        self.assertEqual(self.problems(), [], "a dangling link starts nothing")

    def test_another_unit_that_runs_the_settings_daemon_fails(self):
        self.write("usr/lib/systemd/user/settings.service", "[Service]\nExecStart=-/usr/bin/cosmic-settings-daemon\n")
        self.assertProblem("runs cosmic-settings-daemon in ExecStart=")

    def test_a_quoted_or_shell_wrapped_exec_of_the_settings_daemon_fails(self):
        bus = "usr/share/dbus-1/services/x.service"
        self.write(bus, '[D-BUS Service]\nName=x\nExec="/usr/bin/cosmic-settings-daemon"\n')
        self.assertProblem("activates cosmic-settings-daemon on the bus")
        (self.root / bus).unlink()
        desktop = "etc/xdg/autostart/x.desktop"
        for line in ('Exec=sh -c "sleep 1; exec cosmic-settings-daemon"',
                     "Exec=/bin/bash -c 'true && /usr/bin/cosmic-settings-daemon --x'"):
            self.write(desktop, f"[Desktop Entry]\nType=Application\n{line}\n")
            self.assertProblem("starts cosmic-settings-daemon at login")
        self.write(desktop, '[Desktop Entry]\nType=Application\nExec=sh -c "echo cosmic-settings-daemon-x"\n')
        self.assertEqual(self.problems(), [], "another word")

    def test_a_file_that_cannot_be_read_fails_with_its_name(self):
        for rel in ("usr/share/dbus-1/services/x.service", "etc/xdg/autostart/x.desktop"):
            (self.root / rel).mkdir(parents=True)
            self.assertProblem(f"/{rel} cannot be read")
            (self.root / rel).rmdir()

    def test_the_mono_audio_schema_is_present(self):
        (self.root / AUDIO_SCHEMA).unlink()
        self.assertProblem("mono audio has no key")

    def test_a_user_unit_without_its_runtime_directory_fails(self):
        self.edit(PROBE_UNIT, "ReadWritePaths=%t\n", "")
        self.assertProblem(READ_ONLY_RUNTIME)

    def test_a_user_unit_drop_in_that_resets_read_write_paths_fails(self):
        self.write(
            f"{PROBE_ETC_DROPINS}/90-x.conf", "[Service]\nReadWritePaths=\n"
        )
        self.assertProblem(READ_ONLY_RUNTIME)

    def test_a_user_unit_runtime_directory_made_read_only_fails(self):
        self.write(
            f"{PROBE_ETC_DROPINS}/90-x.conf", "[Service]\nReadOnlyPaths=%t\n"
        )
        self.assertProblem(READ_ONLY_RUNTIME)

    def test_t_expands_to_the_user_runtime_directory_below_run(self):
        self.write(
            f"{PROBE_ETC_DROPINS}/90-x.conf",
            "[Service]\nReadOnlyPaths=/run\n",
        )
        self.assertEqual(self.problems(), [])

    def test_a_user_unit_without_protect_system_strict_passes(self):
        self.edit(PROBE_UNIT, "ReadWritePaths=%t\n", "")
        self.edit(PROBE_UNIT, "ProtectSystem=strict", "ProtectSystem=full")
        self.edit(PROBE_UNIT, "ProtectHome=read-only", "ProtectHome=no")
        self.assertEqual(self.problems(), [])

    def test_a_missing_or_masked_user_unit_fails(self):
        self.write(f"etc/systemd/user/{PROBE}", "")
        self.assertProblem(f"{PROBE} is masked")
        (self.root / "etc/systemd/user" / PROBE).unlink()
        (self.root / PROBE_UNIT).unlink()
        self.assertProblem(f"/{PROBE_UNIT} is missing")

    def test_a_missing_portals_conf_fails(self):
        (self.root / PORTALS_CONF).unlink()
        self.assertProblem(f"/{PORTALS_CONF} is missing")

    def test_a_file_chooser_routed_to_none_or_not_routed_fails(self):
        for line in ("org.freedesktop.impl.portal.FileChooser=none\n", ""):
            with self.subTest(line=line):
                self.write(
                    PORTALS_CONF,
                    (PORTAL_SOURCES / "athanor-portals.conf").read_text(),
                )
                self.edit(PORTALS_CONF, FILE_CHOOSER_LINE, line)
                self.assertProblem("FileChooser no backend")

    def test_a_wildcard_resolves_to_the_first_portal_file_that_lists_the_interface(
        self,
    ):
        self.edit(
            PORTALS_CONF,
            FILE_CHOOSER_LINE,
            "org.freedesktop.impl.portal.FileChooser=*\n",
        )
        self.assertEqual(self.problems(), [])
        # athanor.portal sorts before gtk.portal: once it lists FileChooser, `*` is validated
        # against it, and its bus name has no activation file.
        self.write(
            f"{PORTALS}/athanor.portal",
            "[portal]\nDBusName=org.absent\n"
            "Interfaces=org.freedesktop.impl.portal.FileChooser;\n",
        )
        found = self.problems()
        self.assertTrue(
            any(
                f.startswith(
                    "org.freedesktop.impl.portal.FileChooser goes to athanor, and nothing activates"
                )
                for f in found
            ),
            found,
        )

    def test_a_wildcard_prefers_a_portal_file_used_in_the_session_desktop(self):
        self.edit(
            PORTALS_CONF,
            FILE_CHOOSER_LINE,
            "org.freedesktop.impl.portal.FileChooser=*\n",
        )
        # zz.portal sorts after gtk.portal by name, but UseIn=COSMIC puts it first.
        self.write(
            f"{PORTALS}/zz.portal",
            "[portal]\nDBusName=org.absent\nUseIn=gnome;COSMIC\n"
            "Interfaces=org.freedesktop.impl.portal.FileChooser;\n",
        )
        self.assertProblem("FileChooser goes to zz, and nothing activates")
        # Athanor comes before COSMIC in XDG_CURRENT_DESKTOP, so a file used in it wins.
        self.write(
            f"{PORTALS}/zzz.portal",
            "[portal]\nDBusName=org.absent\nUseIn=Athanor\n"
            "Interfaces=org.freedesktop.impl.portal.FileChooser;\n",
        )
        self.assertProblem("FileChooser goes to zzz, and nothing activates")

    def test_a_wildcard_that_no_portal_file_lists_fails(self):
        self.edit(
            PORTALS_CONF,
            FILE_CHOOSER_LINE,
            "org.freedesktop.impl.portal.FileChooser=*\n",
        )
        for rel in ("gtk.portal", "athanor.portal", "gnome-keyring.portal"):
            (self.root / PORTALS / rel).unlink()
        found = self.problems()
        self.assertIn(
            "org.freedesktop.impl.portal.FileChooser goes to *, and no portal file lists it",
            found,
        )

    def test_a_wildcard_is_resolved_for_every_interface(self):
        self.edit(
            PORTALS_CONF,
            "org.freedesktop.impl.portal.ScreenCast=none\n",
            "org.freedesktop.impl.portal.ScreenCast=*\n",
        )
        self.assertProblem("ScreenCast goes to *, and no portal file lists it")

    def test_cosmic_portals_conf_alone_is_read(self):
        none = (
            (PORTAL_SOURCES / "athanor-portals.conf")
            .read_text()
            .replace(
                FILE_CHOOSER_LINE, "org.freedesktop.impl.portal.FileChooser=none\n"
            )
        )
        (self.root / PORTALS_CONF).unlink()
        self.write("usr/share/xdg-desktop-portal/cosmic-portals.conf", none)
        self.assertProblem("FileChooser no backend")

    def test_the_data_directories_of_portals_conf_are_ranked(self):
        shipped = (PORTAL_SOURCES / "athanor-portals.conf").read_text()
        none = shipped.replace(
            FILE_CHOOSER_LINE, "org.freedesktop.impl.portal.FileChooser=none\n"
        )
        local = "usr/local/share/xdg-desktop-portal/athanor-portals.conf"
        defaults = (
            "usr/share/athanor/cosmic-defaults/xdg-desktop-portal/athanor-portals.conf"
        )
        self.write(local, none)
        self.assertProblem("FileChooser no backend")
        self.write(defaults, shipped)
        self.assertEqual(self.problems(), [])
        self.write(defaults, none)
        self.write(local, shipped)
        self.assertProblem("FileChooser no backend")

    def test_an_etc_portals_conf_overrides_the_shipped_one(self):
        shipped = (PORTAL_SOURCES / "athanor-portals.conf").read_text()
        none = shipped.replace(
            FILE_CHOOSER_LINE, "org.freedesktop.impl.portal.FileChooser=none\n"
        )
        for rel in (
            "etc/xdg-desktop-portal/athanor-portals.conf",
            "etc/xdg/xdg-desktop-portal/athanor-portals.conf",
            "etc/xdg-desktop-portal/portals.conf",
        ):
            with self.subTest(rel=rel):
                self.write(rel, none)
                self.assertProblem("FileChooser no backend")
                (self.root / rel).unlink()

    def test_the_portals_conf_search_order_decides(self):
        shipped = (PORTAL_SOURCES / "athanor-portals.conf").read_text()
        none = shipped.replace(
            FILE_CHOOSER_LINE, "org.freedesktop.impl.portal.FileChooser=none\n"
        )
        # /etc/xdg beats /etc, and a desktop-specific name beats portals.conf in one directory.
        self.write("etc/xdg-desktop-portal/athanor-portals.conf", none)
        self.write("etc/xdg/xdg-desktop-portal/athanor-portals.conf", shipped)
        self.assertEqual(self.problems(), [])
        self.write("etc/xdg/xdg-desktop-portal/athanor-portals.conf", none)
        self.write("etc/xdg-desktop-portal/athanor-portals.conf", shipped)
        self.assertProblem("FileChooser no backend")
        (self.root / "etc/xdg/xdg-desktop-portal/athanor-portals.conf").unlink()
        self.write("etc/xdg-desktop-portal/portals.conf", none)
        self.assertEqual(self.problems(), [])

    def test_a_file_chooser_routed_to_a_missing_backend_fails(self):
        self.edit(
            PORTALS_CONF,
            FILE_CHOOSER_LINE,
            "org.freedesktop.impl.portal.FileChooser=athanor-files\n",
        )
        self.assertProblem(f"/{PORTALS}/athanor-files.portal is missing")

    def test_an_interface_routed_to_a_backend_that_does_not_list_it_fails(self):
        self.edit(
            PORTALS_CONF,
            "org.freedesktop.impl.portal.ScreenCast=none\n",
            "org.freedesktop.impl.portal.ScreenCast=gtk\n",
        )
        self.assertProblem("ScreenCast goes to gtk, whose portal file does not list it")

    def test_a_backend_the_bus_cannot_activate_fails(self):
        (self.root / DBUS_SERVICES / "org.freedesktop.secrets.service").unlink()
        self.assertProblem("nothing activates its bus name 'org.freedesktop.secrets'")

    def activation_file(self, name="org.freedesktop.secrets"):
        return f"{DBUS_SERVICES}/{name}.service"

    def test_an_activation_file_must_name_the_bus_name_and_a_present_binary(self):
        name = "org.freedesktop.secrets"
        words = f"nothing activates its bus name '{name}'"
        cases = {
            "wrong Name": "[D-BUS Service]\nName=org.other\nExec=/usr/libexec/"
            + name
            + "\n",
            "no Name": "[D-BUS Service]\nExec=/usr/libexec/" + name + "\n",
            "bare": "[D-BUS Service]\n",
            "missing binary": activation(name, "/usr/libexec/absent"),
            "no Exec": f"[D-BUS Service]\nName={name}\n",
            "missing unit": activation(
                name, "/usr/libexec/absent", "SystemdService=x.service\n"
            ),
        }
        for label, text in cases.items():
            with self.subTest(label):
                self.write(self.activation_file(), text)
                found = self.problems()
                self.assertEqual(len(found), 1, found)
                self.assertIn(words, found[0])

    def test_an_activation_file_with_a_systemd_unit_or_arguments_passes(self):
        name = "org.freedesktop.secrets"
        self.write("usr/lib/systemd/user/x.service", "[Service]\n")
        self.write(
            self.activation_file(),
            activation(name, "/usr/libexec/absent", "SystemdService=x.service\n"),
        )
        self.assertEqual(self.problems(), [])
        self.write(
            self.activation_file(), activation(name, f"/usr/libexec/{name} --replace")
        )
        self.assertEqual(self.problems(), [])

    def test_a_present_exec_does_not_replace_a_missing_systemd_unit(self):
        name = "org.freedesktop.secrets"
        self.write(
            self.activation_file(), activation(name, extra="SystemdService=x.service\n")
        )
        self.assertProblem(f"nothing activates its bus name '{name}'")

    def test_a_masked_activation_unit_does_not_count(self):
        name = "org.freedesktop.secrets"
        self.write("usr/lib/systemd/user/x.service", "[Service]\n")
        (self.root / "etc/systemd/user").mkdir(parents=True, exist_ok=True)
        (self.root / "etc/systemd/user/x.service").symlink_to("/dev/null")
        self.write(
            self.activation_file(),
            activation(name, extra="SystemdService=x.service\n"),
        )
        self.assertProblem(f"nothing activates its bus name '{name}'")

    def test_an_empty_or_missing_dbus_name_fails(self):
        for text in (
            "[portal]\nInterfaces=org.freedesktop.impl.portal.Secret\n",
            "[portal]\nDBusName=\nInterfaces=org.freedesktop.impl.portal.Secret\n",
        ):
            with self.subTest(text=text):
                self.write(f"{PORTALS}/gnome-keyring.portal", text)
                self.assertProblem("nothing activates its bus name ''")

    def test_a_portal_file_without_interfaces_fails(self):
        self.write(
            f"{PORTALS}/gnome-keyring.portal",
            "[portal]\nDBusName=org.freedesktop.secrets\n",
        )
        self.assertProblem(
            "Secret goes to gnome-keyring, whose portal file does not list it"
        )

    def test_an_exec_start_pre_drop_in_does_not_override_exec_start(self):
        self.write(
            f"{AGENT_ETC_DROPINS}/60-y.conf", "[Service]\nExecStartPre=/bin/true\n"
        )
        self.assertEqual(self.problems(), [])

    def test_a_user_unit_in_a_higher_directory_replaces_the_usr_lib_one(self):
        daemon = PROBE
        relaxed = PROBE_TEXT.replace("strict", "full")
        for d in USER_DIRS[1:]:
            with self.subTest(dir=d):
                self.write(f"{d}/{daemon}", relaxed)
                self.edit(PROBE_UNIT, "ReadWritePaths=%t\n", "")
                self.assertEqual(self.problems(), [])
                (self.root / d / daemon).unlink()
                self.write(PROBE_UNIT, PROBE_TEXT)

    def test_the_user_unit_directories_are_ranked_as_systemd_ranks_them(self):
        daemon = PROBE
        good = PROBE_TEXT
        bad = good.replace("ReadWritePaths=%t\n", "")
        # Each directory beats every one before it in USER_DIRS and loses to every one after it.
        for i, high in enumerate(USER_DIRS[1:], 1):
            for low in USER_DIRS[:i]:
                with self.subTest(high=high, low=low):
                    self.write(f"{low}/{daemon}", bad)
                    self.write(f"{high}/{daemon}", good)
                    self.assertEqual(self.problems(), [])
                    self.write(f"{low}/{daemon}", good)
                    self.write(f"{high}/{daemon}", bad)
                    self.assertProblem(READ_ONLY_RUNTIME)
                    (self.root / high / daemon).unlink()
                    (self.root / low / daemon).unlink()
                    self.write(PROBE_UNIT, good)

    def test_a_dev_null_symlink_masks_a_user_unit_in_any_higher_directory(self):
        daemon = PROBE
        for d in USER_DIRS[1:]:
            with self.subTest(dir=d):
                (self.root / d).mkdir(parents=True, exist_ok=True)
                (self.root / d / daemon).symlink_to("/dev/null")
                self.assertProblem(f"{daemon} is masked in /{d}")
                (self.root / d / daemon).unlink()

    def test_a_higher_real_unit_beats_a_lower_mask(self):
        daemon = PROBE
        (self.root / "run/systemd/user").mkdir(parents=True)
        (self.root / "run/systemd/user" / daemon).symlink_to("/dev/null")
        self.write(
            f"etc/systemd/user/{daemon}", PROBE_TEXT
        )
        self.assertEqual(self.problems(), [])

    def test_a_usr_lib_drop_in_counts(self):
        self.write(
            "usr/lib/systemd/user/probe.service.d/90-x.conf",
            "[Service]\nReadWritePaths=\n",
        )
        self.assertProblem(READ_ONLY_RUNTIME)

    def test_drop_ins_of_every_user_directory_count(self):
        for d in USER_DIRS[1:]:
            with self.subTest(dir=d):
                self.write(
                    f"{d}/probe.service.d/90-x.conf",
                    "[Service]\nReadOnlyPaths=%t\n",
                )
                self.assertProblem(READ_ONLY_RUNTIME)
                (self.root / d / "probe.service.d/90-x.conf").unlink()

    def test_a_user_drop_in_beats_the_same_name_in_a_lower_directory(self):
        name = "probe.service.d/90-x.conf"
        for i, high in enumerate(USER_DIRS[1:], 1):
            for low in USER_DIRS[:i]:
                with self.subTest(high=high, low=low):
                    self.write(f"{low}/{name}", "[Service]\nReadWritePaths=\n")
                    self.write(f"{high}/{name}", "[Service]\n")
                    self.assertEqual(self.problems(), [])
                    self.write(f"{low}/{name}", "[Service]\n")
                    self.write(f"{high}/{name}", "[Service]\nReadWritePaths=\n")
                    self.assertProblem(READ_ONLY_RUNTIME)
                    (self.root / low / name).unlink()
                    (self.root / high / name).unlink()

    def test_a_replaced_agent_unit_fails_in_every_user_directory(self):
        for d in USER_DIRS[1:]:
            with self.subTest(dir=d):
                self.write(f"{d}/athanor-polkit-agent.service", "[Service]\n")
                self.assertProblem("masks or replaces")
                (self.root / d / "athanor-polkit-agent.service").unlink()

    def test_a_masked_agent_in_a_run_or_local_directory_fails(self):
        for d in (
            "run/systemd/user",
            "usr/local/lib/systemd/user",
            "etc/xdg/systemd/user",
        ):
            with self.subTest(dir=d):
                (self.root / d).mkdir(parents=True, exist_ok=True)
                (self.root / d / "athanor-polkit-agent.service").symlink_to("/dev/null")
                self.assertProblem("masks or replaces")
                (self.root / d / "athanor-polkit-agent.service").unlink()

    def test_a_hiding_protect_home_makes_the_runtime_directory_unusable(self):
        for value in ("yes", "y", "true", "t", "tmpfs", "on", "1"):
            with self.subTest(value=value):
                self.write(
                    f"{PROBE_ETC_DROPINS}/90-x.conf",
                    f"[Service]\nProtectHome={value}\n",
                )
                self.assertProblem(READ_ONLY_RUNTIME)

    def test_a_read_only_protect_home_without_strict_needs_the_runtime_directory(self):
        self.edit(PROBE_UNIT, "ProtectSystem=strict", "ProtectSystem=full")
        self.write(
            f"{PROBE_ETC_DROPINS}/90-x.conf",
            "[Service]\nProtectHome=Read-Only\n",
        )
        self.assertEqual(self.problems(), [])
        self.edit(PROBE_UNIT, "ReadWritePaths=%t\n", "")
        self.assertProblem(READ_ONLY_RUNTIME)

    def test_a_read_only_runtime_directory_without_strict_fails(self):
        self.edit(PROBE_UNIT, "ProtectSystem=strict", "ProtectSystem=full")
        self.edit(PROBE_UNIT, "ProtectHome=read-only", "ProtectHome=no")
        self.write(
            f"{PROBE_ETC_DROPINS}/90-x.conf",
            "[Service]\nReadWritePaths=\nReadOnlyPaths=%t\n",
        )
        self.assertProblem(READ_ONLY_RUNTIME)

    def test_protect_home_is_case_insensitive(self):
        self.write(
            f"{PROBE_ETC_DROPINS}/90-x.conf", "[Service]\nProtectHome=YES\n"
        )
        self.assertProblem(READ_ONLY_RUNTIME)

    def test_the_last_protect_home_decides(self):
        self.write(
            f"{PROBE_ETC_DROPINS}/90-x.conf",
            "[Service]\nProtectHome=yes\nProtectHome=read-only\n",
        )
        self.assertEqual(self.problems(), [])
        self.write(
            f"{PROBE_ETC_DROPINS}/90-x.conf",
            "[Service]\nProtectHome=no\nProtectHome=yes\n",
        )
        self.assertProblem(READ_ONLY_RUNTIME)

    def test_protect_home_does_not_touch_the_tally_directory(self):
        self.faillock_dropin(
            "[Service]\nReadWritePaths=/run/faillock\nProtectHome=yes\n"
        )
        self.assertEqual(self.problems(), [])

    def test_a_temporary_file_system_over_the_runtime_directory_fails(self):
        for entry in ("/run/user", "/run", "/run/user/UID:ro", "/"):
            with self.subTest(entry=entry):
                self.write(
                    f"{PROBE_ETC_DROPINS}/90-x.conf",
                    f"[Service]\nTemporaryFileSystem={entry}\n",
                )
                self.assertProblem(READ_ONLY_RUNTIME)

    def test_a_temporary_file_system_elsewhere_or_reset_passes(self):
        self.write(
            f"{PROBE_ETC_DROPINS}/90-x.conf",
            "[Service]\nTemporaryFileSystem=/var:ro\nTemporaryFileSystem=\n"
            "TemporaryFileSystem=/run/user/UID2:ro\n",
        )
        self.assertEqual(self.problems(), [])

    def test_protect_home_hides_a_path_below_home_or_root(self):
        for path in ("/home/user", "/root/x"):
            with self.subTest(path=path):
                unit = (
                    "[Service]\nProtectHome=yes\nProtectSystem=strict\nReadWritePaths="
                    + path
                )
                self.write("usr/lib/systemd/user/probe.service", unit + "\n")
                found = mod.writable_problems(
                    self.root,
                    USER_DIRS,
                    "probe.service",
                    path,
                    "/run/user/UID",
                    "m",
                    "r",
                )
                self.assertEqual(len(found), 1, found)

    def test_hiding_does_not_depend_on_protect_system(self):
        for text in (
            "[Service]\nProtectSystem=full\nProtectHome=yes\n",
            "[Service]\nTemporaryFileSystem=/run/user\n",
        ):
            with self.subTest(text=text):
                self.write(f"{PROBE_ETC_DROPINS}/90-x.conf", text)
                self.edit(
                    PROBE_UNIT, "ProtectSystem=strict", "ProtectSystem=full"
                )
                self.assertProblem(READ_ONLY_RUNTIME)
                self.edit(PROBE_UNIT, "ProtectSystem=full\n", "")
                self.assertProblem(READ_ONLY_RUNTIME)
                self.write(PROBE_UNIT, PROBE_TEXT)

    def test_a_dev_null_unit_in_the_lowest_directory_is_missing_not_masked(self):
        # The lowest directory holds the packaged unit; a null link there is no override.
        daemon = self.root / PROBE_UNIT
        daemon.unlink()
        daemon.symlink_to("/dev/null")
        self.assertProblem(f"/{PROBE_UNIT} is missing")

    def test_the_system_unit_directories_are_ranked(self):
        relaxed = HELPER_UNIT_TEXT.replace("strict", "full")
        (self.root / HELPER_LIB_DROPINS / "50-athanor-faillock.conf").unlink()
        self.write(HELPER_UNIT, relaxed)
        self.write(
            "usr/local/lib/systemd/system/polkit-agent-helper@.service",
            HELPER_UNIT_TEXT,
        )
        self.assertProblem(READ_ONLY_TALLY)
        self.write("run/systemd/system/polkit-agent-helper@.service", relaxed)
        self.assertEqual(self.problems(), [])

    def test_the_enabled_greeter_daemon_fails(self):
        self.enable(
            "cosmic-greeter-daemon.service",
            "usr/lib/systemd/system/multi-user.target.wants",
        )
        self.assertProblem("cosmic-greeter-daemon.service is enabled")


class SchemaStubTest(unittest.TestCase):
    """schema_problems with stub glib-compile-schemas and gsettings first on PATH, so these run
    on any machine."""

    VALUES = {
        "accent-color": "'purple'",
        "icon-theme": "'Adwaita'",
        "accent-mode": "'fixed'",
        "display-mode": "'disabled'",
    }

    def stub(self, name, body):
        path = self.bin / name
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.bin = pathlib.Path(tmp.name)
        patcher = mock.patch.dict(
            os.environ, {"PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}"}
        )
        patcher.start()
        self.addCleanup(patcher.stop)
        self.stub("glib-compile-schemas", "exit 0")
        self.stub(
            "gsettings",
            'case "$3" in\n'
            + "\n".join(f'{k}) echo "{v}";;' for k, v in self.VALUES.items())
            + "\nesac",
        )

    def test_good_schemas_give_no_finding(self):
        self.assertEqual(mod.schema_problems("/schemas"), [])

    def test_a_failed_compile_is_a_finding(self):
        self.stub("glib-compile-schemas", "echo bad key >&2; exit 1")
        found = mod.schema_problems("/schemas")
        self.assertEqual(len(found), 1)
        self.assertIn(
            "glib-compile-schemas --strict --dry-run /schemas fails", found[0]
        )
        self.assertIn("bad key", found[0])

    def test_a_mismatched_readback_is_a_finding(self):
        self.stub("gsettings", "echo \"'blue'\"")
        found = mod.schema_problems("/schemas")
        self.assertEqual(len(found), 4)
        self.assertIn("accent-color gives \"'blue'\", not 'purple'", found[0])

    def test_a_failed_gsettings_is_a_finding(self):
        self.stub("gsettings", "echo no schema >&2; exit 1")
        found = mod.schema_problems("/schemas")
        self.assertEqual(len(found), 4)
        self.assertIn("gives 'no schema'", found[0])

    def test_a_missing_tool_is_a_finding(self):
        (self.bin / "gsettings").unlink()
        with mock.patch.dict(os.environ, {"PATH": str(self.bin)}):
            found = mod.schema_problems("/schemas")
        self.assertEqual(len(found), 1)
        self.assertIn("gsettings cannot run in the image", found[0])


class SchemaMainTest(unittest.TestCase):
    def test_schemas_are_checked_only_for_the_running_image(self):
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch.object(mod, "problems", return_value=[]),
            mock.patch.object(mod, "usbguard_problems", return_value=[]),
            mock.patch.object(mod, "usbguard_start_problems", return_value=[]),
            mock.patch.object(mod, "schema_problems", return_value=[]) as schemas,
            mock.patch.object(mod, "font_cache_problems", return_value=[]) as fonts,
        ):
            self.assertEqual(mod.main(["x", tmp]), 0)
            schemas.assert_not_called()
            self.assertEqual(mod.main(["x", "/"]), 0)
            schemas.assert_called_once_with()
            fonts.assert_called_once_with()
            schemas.return_value = ["broken"]
            self.assertEqual(mod.main(["x"]), 1)
            schemas.return_value = []
            fonts.return_value = ["no cache"]
            self.assertEqual(mod.main(["x"]), 1)

    def test_the_usbguard_files_are_checked_for_every_root(self):
        with (
            tempfile.TemporaryDirectory() as tmp,
            mock.patch.object(mod, "problems", return_value=[]),
            mock.patch.object(mod, "usbguard_problems", return_value=["differs"]) as usbguard,
            mock.patch.object(mod, "usbguard_start_problems", return_value=[]) as start,
        ):
            self.assertEqual(mod.main(["x", tmp]), 1)
            usbguard.assert_called_once_with(pathlib.Path(tmp))
            start.assert_called_once_with(pathlib.Path(tmp))
            usbguard.return_value = []
            self.assertEqual(mod.main(["x", tmp]), 0)
            start.return_value = ["differs"]
            self.assertEqual(mod.main(["x", tmp]), 1)


class UsbguardConfigTest(unittest.TestCase):
    """The image's /etc/usbguard/usbguard-daemon.conf and rules.conf are Athanor's (#1948): the
    usbguard RPM ships both in /etc, and nothing at boot replaces a file that exists."""

    FILES = ("usbguard-daemon.conf", "rules.conf")
    TEXTS = ("ImplicitPolicyTarget=block\n", "allow with-interface equals { 09:*:* }\n")

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.sources = pathlib.Path(tmp.name, "sources")
        self.root = pathlib.Path(tmp.name, "root")
        self.etc = self.root / "etc/usbguard"
        self.sources.mkdir()
        self.etc.mkdir(parents=True)
        for name, text in zip(self.FILES, self.TEXTS):
            (self.sources / name).write_text(text)
            self.install(name)
        self.owner = (os.getuid(), os.getgid())

    def install(self, name):
        (self.etc / name).write_text((self.sources / name).read_text())
        (self.etc / name).chmod(0o600)

    def found(self, owner=None):
        return mod.usbguard_problems(self.root, self.sources, owner or self.owner)

    def assertNamed(self, found, name, text):
        self.assertTrue(any(f"/etc/usbguard/{name}" in p and text in p for p in found), found)

    def test_the_sources_are_athanor_system_config(self):
        self.assertEqual(
            mod.USBGUARD_SOURCES,
            ROOT / "forge/specs/athanor-system-config/SOURCES/etc/usbguard",
        )
        for name in self.FILES:
            self.assertTrue((mod.USBGUARD_SOURCES / name).is_file(), name)

    def test_athanor_files_pass(self):
        self.assertEqual(self.found(), [])

    def test_a_daemon_configuration_that_differs(self):
        (self.etc / "usbguard-daemon.conf").write_text("ImplicitPolicyTarget=allow\n")
        self.assertNamed(self.found(), "usbguard-daemon.conf", "differs")

    def test_a_rules_conf_that_differs(self):
        (self.etc / "rules.conf").write_text("")
        self.assertNamed(self.found(), "rules.conf", "differs")

    def test_a_missing_file(self):
        for name in self.FILES:
            with self.subTest(name):
                (self.etc / name).unlink()
                self.assertNamed(self.found(), name, "missing")
                self.install(name)

    def test_a_mode_other_than_0600(self):
        for name in self.FILES:
            with self.subTest(name):
                (self.etc / name).chmod(0o644)
                self.assertNamed(self.found(), name, "0644")
                self.install(name)

    def test_an_owner_other_than_root(self):
        for owner in ((self.owner[0] + 1, self.owner[1]), (self.owner[0], self.owner[1] + 1)):
            found = self.found(owner)
            for name in self.FILES:
                self.assertNamed(found, name, "owned by")

    PACKAGE = "ExecStart=/usr/bin/usbguard-daemon -f -s -c /etc/usbguard/usbguard-daemon.conf"

    def start(self, package=PACKAGE):
        """What the check finds with the shipped drop-in over the package's unit."""
        for rel, text in (
            (mod.USBGUARD_UNIT, f"[Service]\n{package}\n"),
            (
                mod.USBGUARD_DROP_IN,
                (mod.USBGUARD_SOURCES.parents[1] / mod.USBGUARD_DROP_IN).read_text(),
            ),
        ):
            path = self.root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        return mod.usbguard_start_problems(self.root)

    def test_the_drop_in_starts_the_daemon_as_the_package_does(self):
        self.assertEqual(self.start(), [])

    def test_a_package_that_starts_the_daemon_otherwise(self):
        for package in (
            self.PACKAGE.replace("-f -s", "-f -s -W"),
            self.PACKAGE.replace("usbguard-daemon.conf", "daemon.conf"),
            "",
        ):
            with self.subTest(package):
                self.assertEqual(len(self.start(package)), 1)

    def test_a_missing_drop_in(self):
        self.start()
        (self.root / mod.USBGUARD_DROP_IN).unlink()
        self.assertEqual(
            mod.usbguard_start_problems(self.root), [f"/{mod.USBGUARD_DROP_IN} is missing"]
        )


class FontCacheTest(unittest.TestCase):
    """font_cache_problems with stub setpriv and fc-cache first on PATH, over a scratch font tree."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.bin = pathlib.Path(tmp.name, "bin")
        self.fonts = pathlib.Path(tmp.name, "fonts")
        (self.fonts / "a").mkdir(parents=True)
        self.bin.mkdir()
        patcher = mock.patch.dict(
            os.environ, {"PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}"}
        )
        patcher.start()
        self.addCleanup(patcher.stop)
        setpriv = self.bin / "setpriv"
        setpriv.write_text('#!/bin/sh\nshift 3\nexec "$@"\n')
        setpriv.chmod(0o755)

    VALID = "skipping, existing cache is valid: 1 fonts, 0 dirs"

    def stub(self, *reports):
        path = self.bin / "fc-cache"
        lines = "".join(f"echo '{d}: {status}'\n" for d, status in reports)
        path.write_text(f"#!/bin/sh\n{lines}")
        path.chmod(0o755)

    def test_every_directory_valid_gives_no_finding(self):
        self.stub((self.fonts, self.VALID), (self.fonts / "a", self.VALID))
        self.assertEqual(mod.font_cache_problems(str(self.fonts)), [])

    def test_a_directory_fc_cache_had_to_cache_is_a_finding(self):
        self.stub(
            (self.fonts, self.VALID),
            (self.fonts / "a", "caching, new cache contents: 1 fonts, 0 dirs"),
        )
        found = mod.font_cache_problems(str(self.fonts))
        self.assertEqual(len(found), 1)
        self.assertIn(f"{self.fonts / 'a'} has no valid system font cache", found[0])

    def test_an_empty_report_fails_every_directory(self):
        self.stub()
        self.assertEqual(len(mod.font_cache_problems(str(self.fonts))), 2)

    def test_a_failed_run_is_a_finding(self):
        with mock.patch.dict(os.environ, {"PATH": str(self.bin)}):
            found = mod.font_cache_problems(str(self.fonts))
        self.assertEqual(len(found), 1)
        self.assertIn("fc-cache --system-only --verbose as nobody fails", found[0])


class SchemaTest(unittest.TestCase):
    """schema_problems with the real glib tools, on the schemas of the host plus the shipped
    ones; skipped where they are not installed."""

    SHIPPED = SOURCES / "athanor-system-config/SOURCES/usr/share/glib-2.0/schemas"

    def setUp(self):
        if not (
            shutil.which("glib-compile-schemas")
            and shutil.which("gsettings")
            and pathlib.Path("/usr/share/glib-2.0/schemas").is_dir()
        ):
            self.skipTest("glib tools or the base schemas are not installed")
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = pathlib.Path(tmp.name)
        base = pathlib.Path("/usr/share/glib-2.0/schemas")
        for name in (
            "org.gnome.desktop.enums.xml",
            "org.gnome.desktop.interface.gschema.xml",
            "org.gnome.desktop.wm.preferences.gschema.xml",
            "org.gnome.system.gvfs.enums.xml",
            "org.gnome.system.wsdd.gschema.xml",
        ):
            if not (base / name).is_file():
                self.skipTest(f"{name} is not installed")
            shutil.copy(base / name, self.dir)
        for f in self.SHIPPED.iterdir():
            shutil.copy(f, self.dir)
        self.compile()

    def compile(self):
        # What glib's transfiletriggerin does in the image; gsettings reads the compiled file.
        subprocess.run(["glib-compile-schemas", str(self.dir)], check=True)

    def test_the_shipped_schemas_pass(self):
        self.assertEqual(mod.schema_problems(str(self.dir)), [])

    def test_an_override_of_a_missing_key_fails_the_compile(self):
        with open(self.dir / "90_athanor-appearance.gschema.override", "a") as f:
            f.write("[org.gnome.desktop.interface]\no-such-key='x'\n")
        found = mod.schema_problems(str(self.dir))
        self.assertEqual(len(found), 1)
        self.assertIn("glib-compile-schemas --strict --dry-run", found[0])

    def test_a_changed_default_fails_the_readback(self):
        override = self.dir / "90_athanor-appearance.gschema.override"
        override.write_text(override.read_text().replace("'purple'", "'blue'"))
        self.compile()
        found = mod.schema_problems(str(self.dir))
        self.assertEqual(len(found), 1)
        self.assertIn("accent-color gives \"'blue'\", not 'purple'", found[0])


if __name__ == "__main__":
    unittest.main()
