"""Unit tests of lock.sh: a koji transfer that fails must stop the install and name the
file, and no package may stay behind the build of its source RPM that a stage installs (python3 -B -m unittest discover -s forge/specs/azoth/tests -v)."""

import hashlib
import pathlib
import shutil
import subprocess
import tempfile
import unittest

LOCK_SH = pathlib.Path(__file__).resolve().parents[1] / "lock.sh"

# A curl that records its arguments in $ARGV_FILE and writes every output of the config as a
# non-empty file, except the one ending in $MISSING (absent) or $EMPTY (empty), then exits with
# $CODE: parallel curl reports only the last transfer's status, so 0 can hide a failure.
FAKE_CURL = """#!/usr/bin/env bash
printf '%s\\n' "$*" > "$ARGV_FILE"
conf=
while (($#)); do
    [[ $1 == --config ]] && conf=$2
    shift
done
while read -r key _ value; do
    [[ $key == output ]] || continue
    out=${value//\\"/}
    if [[ $out == *"$MISSING" ]]; then
        continue
    elif [[ $out == *"$EMPTY" ]]; then
        : > "$out"
    else
        echo data > "$out"
    fi
done < "$conf"
exit "$CODE"
"""


class LockFetch(unittest.TestCase):
    def run_fetch(self, code=0, missing="-", empty="-"):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = pathlib.Path(tmp)
            (tmp / "bin").mkdir()
            curl = tmp / "bin" / "curl"
            curl.write_text(FAKE_CURL)
            curl.chmod(0o755)
            (tmp / "dl").mkdir()
            # The functions only: the script's own case would run a subcommand.
            script = (
                "set -euo pipefail; KOJI=https://koji.invalid; "
                f"eval \"$(sed -n '/^die()/,/^}}/p;/^splice()/,/^}}/p;/^fetch()/,/^}}/p' {LOCK_SH})\"; "
                f"fetch {tmp / 'dl'} KEY a.x86_64.rpm:a/1/1.fc43 dwz.x86_64.rpm:dwz/1/1.fc43"
            )
            run_env = {
                "PATH": f"{tmp / 'bin'}:/usr/bin:/bin",
                "CODE": str(code),
                "MISSING": missing,
                "EMPTY": empty,
                "ARGV_FILE": str(tmp / "argv"),
            }
            r = subprocess.run(
                ["bash", "-c", script], capture_output=True, text=True, env=run_env
            )
            r.argv = (tmp / "argv").read_text()
            return r

    def test_a_missing_file_with_exit_zero_is_named(self):
        r = self.run_fetch(missing="dwz.x86_64.rpm.unsigned")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("dwz.x86_64.rpm.unsigned", r.stderr)

    def test_a_failed_transfer_stops_the_fetch_with_its_status(self):
        # curl names the failure itself on stderr; the script must not go on to splice.
        r = self.run_fetch(code=35, missing="dwz.x86_64.rpm.sig")
        self.assertEqual(r.returncode, 35)

    def test_an_empty_file_is_named(self):
        r = self.run_fetch(empty="dwz.x86_64.rpm.sig")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("dwz.x86_64.rpm.sig", r.stderr)

    def test_curl_is_asked_to_retry_every_error_and_fail_early(self):
        r = self.run_fetch(missing="a.x86_64.rpm.sig")
        for flag in ("--retry-all-errors", "--fail-early", "--retry-delay"):
            self.assertIn(flag, r.argv)


if __name__ == "__main__":
    unittest.main()


# An rpm whose database is the file $RPMDB, one "NEVRA NAME SOURCERPM" line per
# package, the format behind() asks of rpm -qa; a dnf that records its arguments and, with
# $UPGRADED set, replaces the database by that file.
FAKE_RPM = """#!/usr/bin/env bash
cat "$RPMDB"
"""
FAKE_DNF = """#!/usr/bin/env bash
printf '%s\\n' "$*" >> "$DNF_LOG"
[[ -z ${UPGRADED:-} ]] || cp "$UPGRADED" "$RPMDB"
"""

BASE = [
    "zstd-1.5.7-6.fc45.x86_64 zstd zstd-1.5.7-6.fc45.src.rpm",
    "libzstd-1.5.7-6.fc45.x86_64 libzstd zstd-1.5.7-6.fc45.src.rpm",
    "bash-5.3-1.fc45.x86_64 bash bash-5.3-1.fc45.src.rpm",
]
LIBZSTD_NEW = "libzstd-1.6.0-1.fc45.x86_64 libzstd zstd-1.6.0-1.fc45.src.rpm"
ZSTD_NEW = "zstd-1.6.0-1.fc45.x86_64 zstd zstd-1.6.0-1.fc45.src.rpm"


class LockBehind(unittest.TestCase):
    """behind() names the packages older than the newest build of their source RPM that
    the stage installed; catch_up() upgrades them until none is left, or dies."""

    def run_lock(self, call, before, after, upgraded=None, dnf=FAKE_DNF):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = pathlib.Path(tmp)
            (tmp / "bin").mkdir()
            for tool, text in (("rpm", FAKE_RPM), ("dnf", dnf)):
                (tmp / "bin" / tool).write_text(text)
                (tmp / "bin" / tool).chmod(0o755)
            (tmp / "before").write_text("".join(line.split()[0] + "\n" for line in before))
            (tmp / "rpmdb").write_text("\n".join(after) + "\n")
            run_env = {
                "PATH": f"{tmp / 'bin'}:/usr/bin:/bin",
                "RPMDB": str(tmp / "rpmdb"),
                "DNF_LOG": str(tmp / "dnf.log"),
            }
            if upgraded is not None:
                (tmp / "upgraded").write_text("\n".join(upgraded) + "\n")
                run_env["UPGRADED"] = str(tmp / "upgraded")
            script = (
                "set -euo pipefail; "
                f"eval \"$(sed -n '/^die()/,/^}}/p;/^behind()/,/^}}/p;/^catch_up()/,/^}}/p' {LOCK_SH})\"; "
                f"{call} {tmp}{'/before' if call == 'behind' else ''}"
            )
            r = subprocess.run(["bash", "-c", script], capture_output=True, text=True, env=run_env)
            log = tmp / "dnf.log"
            r.dnf = log.read_text() if log.exists() else ""
            return r

    def behind(self, before, after):
        r = self.run_lock("behind", before, after)
        self.assertEqual(r.returncode, 0, r.stderr)
        return r.stdout.split()

    def test_a_stale_sibling_is_named(self):
        after = [BASE[0], LIBZSTD_NEW, BASE[2]]
        self.assertEqual(self.behind(BASE, after), ["zstd"])

    def test_a_sibling_already_newer_is_not_named(self):
        # The base holds zstd 1.6.0 and the stage installs an older libzstd build.
        before = [ZSTD_NEW, BASE[1], BASE[2]]
        after = [ZSTD_NEW, "libzstd-1.5.8-1.fc45.x86_64 libzstd zstd-1.5.8-1.fc45.src.rpm", BASE[2]]
        self.assertEqual(self.behind(before, after), [])

    def test_the_newest_installed_build_is_the_reference(self):
        # Two packages of one source installed at different builds: the older is behind.
        after = [
            BASE[0],
            LIBZSTD_NEW,
            "libzstd-devel-1.5.9-1.fc45.x86_64 libzstd-devel zstd-1.5.9-1.fc45.src.rpm",
            BASE[2],
        ]
        self.assertEqual(self.behind(BASE, after), ["libzstd-devel", "zstd"])

    def test_the_source_build_orders_whatever_the_subpackage_epoch(self):
        # perl-libs (epoch 4) from perl 5.40.0-1 stays behind a perl-Foo (epoch 0) the stage
        # installs from perl 5.42.0-2; perl-Bar, already on 5.42.0-10, is newer, not behind.
        before = [
            "perl-libs-5.40.0-1.fc45.x86_64 perl-libs perl-5.40.0-1.fc45.src.rpm",
            "perl-Bar-1.0-10.fc45.noarch perl-Bar perl-5.42.0-10.fc45.src.rpm",
        ]
        after = before + ["perl-Foo-1.0-2.fc45.noarch perl-Foo perl-5.42.0-2.fc45.src.rpm"]
        self.assertEqual(self.behind(before, after), ["perl-libs"])

    def test_subpackages_of_one_build_are_not_behind(self):
        # perl-libs and perl-AutoLoader have their own versions in the same perl build.
        before = ["perl-AutoLoader-5.74-1.fc45.noarch perl-AutoLoader perl-5.42.0-2.fc45.src.rpm"]
        after = before + ["perl-libs-5.42.0-2.fc45.x86_64 perl-libs perl-5.42.0-2.fc45.src.rpm"]
        self.assertEqual(self.behind(before, after), [])

    def test_catch_up_upgrades_until_nothing_is_behind(self):
        after = [BASE[0], LIBZSTD_NEW, BASE[2]]
        r = self.run_lock("catch_up", BASE, after, upgraded=[ZSTD_NEW, LIBZSTD_NEW, BASE[2]])
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.dnf, "-y upgrade zstd\n")

    def test_catch_up_that_keeps_moving_stops_after_ten_passes(self):
        # Every upgrade leaves another source split: progress, but no end.
        moving = """#!/usr/bin/env bash
printf '%s\\n' "$*" >> "$DNF_LOG"
n=$(grep -c . "$DNF_LOG")
printf 'new%s-2-1.fc45.x86_64 new%s src%s-2-1.fc45.src.rpm\\nold%s-1-1.fc45.x86_64 old%s src%s-1-1.fc45.src.rpm\\n' \\
    "$n" "$n" "$n" "$n" "$n" "$n" > "$RPMDB"
"""
        after = [BASE[0], LIBZSTD_NEW, BASE[2]]
        r = self.run_lock("catch_up", BASE, after, dnf=moving)
        self.assertEqual(r.returncode, 1)
        self.assertIn("still split after 10 upgrades: old10", r.stderr)
        self.assertEqual(len(r.dnf.splitlines()), 10)

    def test_catch_up_without_progress_dies(self):
        after = [BASE[0], LIBZSTD_NEW, BASE[2]]
        r = self.run_lock("catch_up", BASE, after)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("cannot upgrade with their source RPM: zstd", r.stderr)


class LockCheck(unittest.TestCase):
    """lock.sh check refuses a lock whose header no longer matches its inputs, and every lock
    once lock.sh changed since lock-tool.sha256 was written; generate then refuses a subset."""

    def setUp(self):
        self.tmp = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.lock_sh = self.tmp / "lock.sh"
        shutil.copy(LOCK_SH, self.lock_sh)
        (self.tmp / "demo").mkdir()
        (self.tmp / "demo/Containerfile").write_text(f"FROM registry.invalid/base@sha256:{'0' * 64}\n")
        (self.tmp / "demo/toolchain.packages").write_text("gcc make\n")
        inputs = hashlib.sha256(b"gcc\nmake\n").hexdigest()
        (self.tmp / "demo/toolchain.lock").write_text(
            f"# base: registry.invalid/base@sha256:{'0' * 64}\n# inputs: {inputs}\n# key: {'a' * 40}\n"
        )
        self.seal()

    def seal(self):
        digest = hashlib.sha256(self.lock_sh.read_bytes()).hexdigest()
        (self.tmp / "lock-tool.sha256").write_text(f"{digest}  lock.sh\n")

    def lock(self, *args):
        return subprocess.run(["bash", str(self.lock_sh), *args], capture_output=True, text=True)

    def test_current_locks_pass(self):
        r = self.lock("check")
        self.assertEqual(r.returncode, 0, r.stderr)

    def test_a_lock_whose_packages_changed_fails(self):
        (self.tmp / "demo/toolchain.packages").write_text("gcc make cpio\n")
        r = self.lock("check")
        self.assertEqual(r.returncode, 1)
        self.assertIn("demo/toolchain.lock does not match", r.stderr)

    def test_a_changed_lock_sh_fails_every_lock(self):
        with self.lock_sh.open("a") as f:
            f.write("# changed\n")
        r = self.lock("check")
        self.assertEqual(r.returncode, 1)
        self.assertIn("every lock must be regenerated", r.stderr)

    def test_a_missing_sidecar_fails(self):
        (self.tmp / "lock-tool.sha256").unlink()
        r = self.lock("check")
        self.assertEqual(r.returncode, 1)
        self.assertIn("every lock must be regenerated", r.stderr)

    def test_a_changed_lock_sh_refuses_to_regenerate_a_subset(self):
        with self.lock_sh.open("a") as f:
            f.write("# changed\n")
        r = self.lock("generate", "demo/toolchain")
        self.assertEqual(r.returncode, 1)
        self.assertIn("without names", r.stderr)
