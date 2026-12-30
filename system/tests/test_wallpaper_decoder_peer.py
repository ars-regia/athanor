"""The kernel premise of the decoder's admission by cgroup (doc_session_daemons.md SD17).

This test does not fail on the code of #1222: it documents the rule the fix relies on. The
regression check that fails on the old code is `scripts/verify.py peer-exe`.

athanor-wallpaper-decode@.service sets namespacing properties, which under the user manager put
it in a user namespace of its own. The kernel allows a ptrace-read (readlink /proc/<pid>/exe)
to a reader in the target's user namespace or with CAP_SYS_PTRACE in it, so a decoder in its own
cannot read the executable of a peer in a sibling's, while /proc/<pid>/cgroup stays readable. That is why the decoder admits its peer
by cgroup alone (athanor_unit::peer::admit_user_unit_cgroup). The test starts a sandboxed peer
and a reader with the shipped unit's own properties against a real user manager. It skips where
there is none, as in CI containers, and where the manager cannot give a unit a namespace, as on
Ubuntu, whose AppArmor restricts unprivileged user namespaces: the unit then exits with status
226 before it runs (python3 -B -m unittest discover -s system/tests -v).

The same units show that the properties hold the control groups, the devices and the limits of
other processes and let bubblewrap start, and WallpaperDecoderPropertiesTest, which needs no
manager, that the unit has the properties of the launcher's image decode (doc_launcher.md LA9,
athanor-preview's render.rs).
"""

import pathlib
import re
import shutil
import subprocess
import unittest
import uuid

ROOT = pathlib.Path(__file__).resolve().parents[2]
UNIT = ROOT / "forge/specs/athanor-wallpaper/athanor-wallpaper-1.0.0/data/athanor-wallpaper-decode@.service"
# The properties that give a unit namespaces; the rest of the unit does not change what is read.
NAMESPACING = {"ProtectHome", "ProtectSystem", "ProtectControlGroups", "PrivateDevices", "PrivateNetwork", "PrivateIPC", "TemporaryFileSystem", "InaccessiblePaths"}
RENDER = ROOT / "system/athanor-preview/src/render.rs"
# What the unit's instance is, not how it is confined.
RUN = {"ExecStart", "StandardInput", "StandardOutput", "StandardError"}
# The limits the unit sizes for itself (SD17), in place of the launcher's.
OWN_LIMITS = ["RuntimeMaxSec=18", "MemoryMax=1G", "TasksMax=256"]


def name(prop):
    return prop.partition("=")[0]


def service_properties():
    """The assignments of the unit's [Service] section, in order."""
    props, in_service = [], False
    for line in UNIT.read_text().splitlines():
        line = line.strip()
        if line.startswith("["):
            in_service = line == "[Service]"
        elif in_service and "=" in line and not line.startswith("#"):
            props.append(line)
    return props


def namespacing_properties():
    return [arg for line in service_properties() if name(line) in NAMESPACING for arg in ("-p", line)]


def image_properties():
    """The properties render.rs gives an image's decode, in order: COMMON, what comes before the
    branches, the image branch and what follows them. A `retain` there takes away what COMMON gives."""
    source = re.sub(r"(?m)^\s*//.*$", "", RENDER.read_text())
    common = source.split("const COMMON:")[1].split("\n];")[0]
    body = source.split("fn properties(")[1].split("\n}\n")[0]
    before, branches = body.split("Kind::Image =>")
    image, pdf = branches.split("Kind::Pdf =>")
    parts = (before, image, *pdf.split("\n    }\n")[1:])
    text = "".join(parts)
    removed = re.findall(r'\.retain\(\|(\w+)\| !\1\.starts_with\("(\w+)="\)\)', text)
    if len(removed) != text.count(".retain("):
        raise ValueError("render.rs takes properties away in a form this test does not read")
    # An empty assignment resets a list; the branch's starts_with("...=") is not one.
    assignment = r'(?<!starts_with\()"([A-Z]\w+=[^"]*)"'
    gone = {prop for _, prop in removed}
    props = [p for p in re.findall(assignment, common) if name(p) not in gone]
    return props + [p for part in parts for p in re.findall(assignment, part)]


def user_manager_runs():
    try:
        done = subprocess.run(["systemctl", "--user", "is-system-running"], capture_output=True, text=True, timeout=10)
    except (OSError, subprocess.TimeoutExpired):
        return False
    return done.stdout.strip() in ("running", "degraded")


def run(*args, **kwargs):
    return subprocess.run(args, capture_output=True, text=True, timeout=60, **kwargs)


class WallpaperDecoderPropertiesTest(unittest.TestCase):
    maxDiff = None

    def test_the_unit_has_the_properties_of_the_launchers_image_decode(self):
        own = {name(limit) for limit in OWN_LIMITS}
        decode = [p for p in image_properties() if name(p) not in own]
        self.assertGreater(len(decode), 10, "render.rs was not read")
        unit = [p for p in service_properties() if name(p) not in RUN]
        self.assertEqual(sorted(unit), sorted(decode + OWN_LIMITS))
        # The first filter makes the list one of allowed or of refused calls: their order counts.
        filters = [[p for p in props if name(p) == "SystemCallFilter"] for props in (unit, decode)]
        self.assertEqual(filters[0], filters[1])


class WallpaperDecoderKernelPremiseTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not user_manager_runs():
            raise unittest.SkipTest("no user manager: systemctl --user is-system-running fails")
        # `true` under the shipped unit's namespacing properties: only the host's refusal to give
        # the unit a namespace, systemd's EXIT_NAMESPACE (226), skips; any other failure, such
        # as a property systemd rejects, fails the class.
        probe = run("systemd-run", "--user", "--pipe", "--wait", "--collect", *namespacing_properties(), "true")
        if probe.returncode == 226 or "226/NAMESPACE" in probe.stderr:
            raise unittest.SkipTest(f"the user manager cannot give a unit the decoder's namespaces here: exit {probe.returncode}, {probe.stderr.strip()}")
        if probe.returncode != 0:
            raise AssertionError(f"a unit with the decoder's namespacing properties failed: exit {probe.returncode}, {probe.stderr.strip()}")

    def test_a_namespaced_reader_reads_the_peers_cgroup_and_not_its_exe(self):
        props = namespacing_properties()
        self.assertTrue({name(p) for p in props[1::2]} >= NAMESPACING, props)
        peer = f"athanor-test-peer-{uuid.uuid4().hex[:8]}"
        started = run("systemd-run", "--user", f"--unit={peer}", "-p", "PrivateIPC=yes", "sleep", "60")
        self.addCleanup(run, "systemctl", "--user", "stop", f"{peer}.service")
        self.assertEqual(started.returncode, 0, started.stderr)
        pid = run("systemctl", "--user", "show", "-p", "MainPID", "--value", f"{peer}.service").stdout.strip()
        self.assertTrue(pid.isdigit() and pid != "0", pid)
        script = 'cat "/proc/$1/cgroup" >/dev/null; echo "cgroup=$?"; readlink "/proc/$1/exe" >/dev/null; echo "exe=$?"'
        reader = run("systemd-run", "--user", "--pipe", "--wait", "--collect", *props, "sh", "-c", script, "sh", pid)
        self.assertEqual(reader.returncode, 0, reader.stderr)
        result = dict(line.split("=") for line in reader.stdout.split() if "=" in line)
        self.assertEqual(result.get("cgroup"), "0", reader.stdout + reader.stderr)
        self.assertNotEqual(result.get("exe"), "0", "the peer's exe was readable; SD17's premise no longer holds")

    @unittest.skipUnless(shutil.which("bwrap"), "no bubblewrap")
    def test_the_unit_holds_what_is_outside_it_and_starts_bubblewrap(self):
        # cgroup.procs is opened, never written; the limits are the user manager's, only read.
        script = (
            'reach() { if "$@" > /dev/null; then echo "$1=open"; else echo "$1=refused"; fi; }; '
            'group=$(sed "s/^0:://" /proc/self/cgroup); '
            'if (: >> "/sys/fs/cgroup$group/cgroup.procs"); then echo cgroup=open; else echo cgroup=refused; fi; '
            'test -e /dev/kmsg; echo "kmsg=$?"; '
            'reach prlimit --pid $PPID --cpu; reach ls /dev/shm; reach ls /dev/pts; '
            'bwrap --unshare-all --die-with-parent --ro-bind /usr /usr --symlink usr/lib64 /lib64 --dev /dev /usr/bin/true; echo "bwrap=$?"'
        )

        def reached(*props):
            unit = run("systemd-run", "--user", "--pipe", "--wait", "--collect", *props, "sh", "-c", script)
            self.assertEqual(unit.returncode, 0, unit.stderr)
            return unit.stdout.split(), unit.stderr

        plain, err = reached()
        self.assertEqual(plain, ["cgroup=open", "kmsg=0", "prlimit=open", "ls=open", "ls=open", "bwrap=0"], f"no control for the check: {err}")
        confined, err = reached(*(arg for line in service_properties() if name(line) not in RUN for arg in ("-p", line)))
        self.assertEqual(confined, ["cgroup=refused", "kmsg=1", "prlimit=refused", "ls=refused", "ls=refused", "bwrap=0"], err)


if __name__ == "__main__":
    unittest.main()
