"""The recovery console of a session that did not start (doc_session.md SN17, #1506) and its
spoken message (#1462) (python3 -B -m unittest discover -s forge/specs/athanor-recovery/tests -v).

The VT is a pseudo-terminal linked where the script looks for /dev/tty$XDG_VTNR; getent,
systemd-cat, espeak-ng and the login shell are stand-ins that record what they get; the
message files are the shipped ones.
"""

import os
import pathlib
import select
import shutil
import subprocess
import tempfile
import time
import unittest

PACKAGE = pathlib.Path(__file__).resolve().parents[1]
SOURCES = PACKAGE / "SOURCES"
SCRIPT = SOURCES / "usr/libexec/athanor-recovery/session-console"
SHARE = SOURCES / "usr/share/athanor-recovery"
CAUSE = "the session did not start (systemctl start exited 1; Result=timeout ExecMainStatus=0)"


def paragraphs(text):
    """The text's paragraphs, each a list of lines."""
    return [p.splitlines() for p in text.strip("\n").split("\n\n") if p.strip()]


def in_language(text, language):
    """The lines a voice of `language` reads: half of each even paragraph of prose, the
    English first, and the whole of an indented or odd one."""
    lines = []
    for p in paragraphs(text):
        if p[0][:1] in (" ", "\t") or len(p) % 2:
            lines += p
        else:
            half = len(p) // 2
            lines += p[:half] if language == "en" else p[half:]
    return lines


class Console(unittest.TestCase):
    def setUp(self):
        self.work = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.work)
        self.bin = self.work / "bin"
        self.bin.mkdir()
        self.master, slave = os.openpty()
        self.addCleanup(os.close, self.master)
        # Held open for the whole test, so the master never reads as hung up between runs.
        self.addCleanup(os.close, slave)
        self.slave_path = os.ttyname(slave)
        (self.work / "tty7").symlink_to(self.slave_path)
        (self.work / "shells").write_text("/bin/bash\n/bin/sh\n")
        self.stub("getent", 'printf "%s\\n" "u:x:$(id -u):$(id -u)::/home/u:$SHELL_FIELD"')
        self.stub(
            "systemd-cat",
            'p=info; while [ $# -gt 0 ]; do case $1 in -p) p=$2; shift 2 ;; *) shift ;; esac; done\n'
            'sed "s/^/$p: /" >> "$W/journal"',
        )
        self.stub("espeak-ng", 'cat > "$W/spoken.tmp"; echo "$*" > "$W/voice"; '
                  'mv "$W/spoken.tmp" "$W/spoken"; [ ! -e "$W/mute" ]')
        text = SCRIPT.read_text()
        for old, new in (
            ("/dev/tty", str(self.work / "tty")),
            ("/usr/share/athanor-recovery", str(SHARE)),
            ("/etc/shells", str(self.work / "shells")),
        ):
            self.assertIn(old, text)
            text = text.replace(old, new)
        self.script = self.work / "session-console"
        self.script.write_text(text)
        self.script.chmod(0o755)

    def stub(self, name, body):
        path = self.bin / name
        path.write_text(f'#!/bin/sh\nW="{self.work}"\n{body}\n')
        path.chmod(0o755)

    def run_console(self, shell_field="/bin/bash", key=None, **extra):
        """Runs the console; `key` is typed on the VT once the cause shows there, and by
        default the shell is a real one, which is told to record how it was started and to
        exit. A login shell reads the host's /etc/profile, whose path no test can move, so
        what it records comes from /proc, as it was at the exec: its argv[0], its TMOUT, its
        standard input and its pid, none of which a profile changes."""
        if key is None:
            key = (b'printf "%s %s %s %s\\n" "$(tr \'\\0\' \'\\n\' </proc/$$/cmdline | head -n 1)"'
                   b' "$(tr \'\\0\' \'\\n\' </proc/$$/environ | grep \'^TMOUT=\')"'
                   b' "$(readlink /proc/$$/fd/0)" "$$" > ' + str(self.work / "shell").encode()
                   + b'; exit\n')
        env = {
            "PATH": f"{self.bin}:/usr/bin:/bin",
            "HOME": str(self.work),
            "W": str(self.work),
            "XDG_VTNR": "7",
            "LANG": "en_US.UTF-8",
            "SHELL_FIELD": shell_field,
            **extra,
        }
        process = subprocess.Popen(
            [str(self.script), CAUSE], env=env, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        self.pid = process.pid
        self.screen = self.read_vt(until=CAUSE, process=process)
        if process.poll() is None:
            os.write(self.master, key)
        try:
            _, stderr = process.communicate(timeout=30)
        except subprocess.TimeoutExpired:
            # No orphan keeps the pseudo-terminal.
            process.kill()
            process.communicate()
            raise
        self.screen += self.read_vt()
        return process.returncode, stderr

    def read_vt(self, until=None, process=None):
        """What the VT shows, within 10 s: until `until` shows or `process` has ended, or,
        without `until`, until the VT has been quiet for half a second."""
        data, deadline = b"", time.monotonic() + 10
        while time.monotonic() < deadline:
            if select.select([self.master], [], [], 0.1 if until else 0.5)[0]:
                try:
                    chunk = os.read(self.master, 4096)
                except OSError:
                    break
                if not chunk:
                    break
                data += chunk
                if until and until.encode() in data:
                    break
            elif not until or (process and process.poll() is not None):
                break
        return data.decode().replace("\r\n", "\n")

    def file(self, name):
        path = self.work / name
        return path.read_text() if path.exists() else ""

    def wait_for(self, name):
        for _ in range(50):
            if (self.work / name).exists():
                return self.file(name)
            time.sleep(0.1)
        self.fail(f"{name} never appeared")

    def message(self):
        return ((SHARE / "recovery.issue").read_text().rstrip("\n") + "\n\n"
                + (SHARE / "session-failed.issue").read_text().rstrip("\n")
                + "\n\n    " + CAUSE)

    def test_it_prints_r3_s_message_then_the_journal_and_the_cause_on_the_vt(self):
        status, stderr = self.run_console()
        self.assertEqual(status, 0, stderr)
        self.assertIn(self.message(), self.screen)
        recovery = self.screen.index("sudo athanor-update go-back")
        journal = self.screen.index("journalctl --user -b -u athanor-sulphur.service")
        self.assertLess(recovery, journal)
        self.assertLess(journal, self.screen.index(CAUSE))

    def test_it_runs_the_login_shell_as_a_login_shell_on_the_vt_with_tmout_300(self):
        self.run_console()
        argv0, tmout, stdin, pid = self.wait_for("shell").split()
        self.assertEqual(argv0, "-bash")
        self.assertEqual(tmout, "TMOUT=300")
        self.assertEqual(stdin, self.slave_path)
        self.assertEqual(int(pid), self.pid)

    def test_an_empty_shell_field_runs_bin_sh(self):
        self.run_console(shell_field="")
        self.assertTrue(self.wait_for("shell").startswith("-sh "))

    def test_leaving_the_shell_ends_the_script_with_its_status(self):
        # The shell replaces the script, with its pid, so greetd's session ends with it.
        pid = self.work / "pid"
        status, stderr = self.run_console(key=b"echo $$ > " + str(pid).encode() + b"; exit 3\n")
        self.assertEqual(status, 3, stderr)
        self.assertEqual(int(pid.read_text()), self.pid)

    def test_a_shell_not_in_etc_shells_runs_nothing_and_waits_for_a_key(self):
        status, stderr = self.run_console(shell_field="/usr/sbin/nologin", key=b"x")
        self.assertEqual(status, 0, stderr)
        self.assertIn("This account has no login shell (/usr/sbin/nologin)", self.screen)
        self.assertIn("Questo account non ha una shell di accesso", self.screen)
        self.assertEqual(self.file("shell"), "")

    def test_etc_shells_is_read_as_getusershell_and_the_greeter_read_it(self):
        # athanor-greeter-ui accounts.rs#login_shells: on each line, the word from the first
        # `/` before any `#`.
        cases = (
            ("# /bin/bash\n", "/bin/bash", False),  # a comment lists nothing
            ("  /bin/bash  # the default\n", "/bin/bash", True),  # indented, then a comment
            ("/bin/bash\r\n", "/bin/bash", True),  # CRLF
            ("/bin/bash \r\n", "/bin/bash", True),  # a blank, then CRLF
            ("bin/bash\n", "/bin/bash", False),  # a relative path lists /bash
            ("/opt/my shell\n", "/opt/my shell", False),  # the word ends at the blank
            ("-/bin/bash\n", "/bin/bash", True),  # a leading dash is not part of the word
            ("/bin/bashful\n", "/bin/bash", False),  # a longer name lists only itself
            ("/bin/bash\n", "/bin/bas", False),  # and a prefix of it is not listed
        )
        for shells, field, runs in cases:
            with self.subTest(shells=shells, field=field):
                for name in ("shell", "journal"):
                    (self.work / name).unlink(missing_ok=True)
                (self.work / "shells").write_text(shells)
                status, stderr = self.run_console(field, key=None if runs else b"x")
                self.assertEqual(status, 0, stderr)
                if runs:
                    self.assertTrue(self.wait_for("shell").startswith("-bash "))
                else:
                    self.assertIn(f"This account has no login shell ({field})", self.screen)
                    self.assertEqual(self.file("shell"), "")

    def test_a_listed_shell_that_cannot_be_run_is_logged_and_runs_nothing(self):
        (self.work / "not-executable").write_text("#!/bin/sh\n")
        for shell in ("/nonexistent/shell", str(self.work / "not-executable")):
            with self.subTest(shell=shell):
                (self.work / "journal").unlink(missing_ok=True)
                (self.work / "shells").write_text(f"{shell}\n")
                status, stderr = self.run_console(shell_field=shell, key=b"x")
                self.assertEqual(status, 0, stderr)
                self.assertIn(f"This account has no login shell ({shell})", self.screen)
                self.assertIn(
                    f"err: the login shell {shell} is in {self.work / 'shells'} but cannot be run",
                    self.file("journal"),
                )

    def test_a_listed_shell_whose_exec_fails_is_logged_and_ends_the_console(self):
        # Executable, and its interpreter does not exist: the exec itself fails.
        shell = self.work / "broken-shell"
        shell.write_text("#!/nonexistent/interpreter\n")
        shell.chmod(0o755)
        (self.work / "shells").write_text(f"{shell}\n")
        status, _ = self.run_console(shell_field=str(shell))
        self.assertEqual(status, 1)
        self.assertIn(f"err: the login shell {shell} could not be run", self.file("journal"))

    def test_a_shell_name_with_a_backslash_escape_is_not_read_as_another(self):
        # `/bin/s\150` is not /bin/sh, which /etc/shells lists.
        status, stderr = self.run_console(shell_field="/bin/s\\150", key=b"x")
        self.assertEqual(status, 0, stderr)
        self.assertIn("This account has no login shell (/bin/s\\150)", self.screen)
        self.assertEqual(self.file("shell"), "")

    def test_without_etc_shells_only_glibc_s_defaults_are_login_shells(self):
        (self.work / "shells").unlink()
        status, stderr = self.run_console(key=b"x")
        self.assertEqual(status, 0, stderr)
        self.assertIn("This account has no login shell (/bin/bash)", self.screen)
        status, stderr = self.run_console(shell_field="/bin/sh")
        self.assertEqual(status, 0, stderr)
        self.assertTrue(self.wait_for("shell").startswith("-sh "))

    def test_an_account_that_cannot_be_read_runs_no_shell(self):
        self.stub("getent", "exit 2")
        status, stderr = self.run_console(key=b"x")
        self.assertEqual(status, 0, stderr)
        self.assertIn("This account has no login shell (unknown)", self.screen)
        self.assertIn("err: the account of uid", self.file("journal"))
        self.assertEqual(self.file("shell"), "")

    def test_without_xdg_vtnr_or_its_vt_it_logs_and_ends(self):
        (self.work / "tty8").write_text("not a terminal\n")
        tty = self.work / "tty"
        for vtnr, logged in (
            ("", "err: XDG_VTNR is not set: the recovery console has no VT"),
            ("9", f"err: {tty}9 cannot be opened: no recovery console"),
            ("8", f"err: {tty}8 cannot be opened: no recovery console"),
        ):
            with self.subTest(vtnr=vtnr):
                (self.work / "journal").unlink(missing_ok=True)
                status, _ = self.run_console(XDG_VTNR=vtnr)
                self.assertEqual(status, 1)
                self.assertEqual(self.file("journal").splitlines(), [logged])
                self.assertEqual(self.file("shell"), "")
        self.assertEqual((self.work / "tty8").read_text(), "not a terminal\n")

    def test_it_speaks_what_it_shows_in_the_user_s_language(self):
        for lang, voice in (("it_IT.UTF-8", "it"), ("en_GB.UTF-8", "en"), ("", "en")):
            with self.subTest(lang=lang):
                for name in ("spoken", "voice"):
                    (self.work / name).unlink(missing_ok=True)
                self.run_console(LANG=lang)
                spoken = self.wait_for("spoken").splitlines()
                self.assertEqual(spoken, in_language(self.message(), voice))
                self.assertEqual(self.wait_for("voice").split()[:2], ["-v", voice])
                self.assertIn("    " + CAUSE, spoken)

    def test_a_voice_that_fails_is_logged_and_the_shell_still_runs(self):
        (self.work / "mute").write_text("")
        self.run_console()
        self.wait_for("shell")
        for _ in range(50):
            if "warning: the recovery message was not spoken" in self.file("journal"):
                break
            time.sleep(0.1)
        self.assertIn("warning: the recovery message was not spoken", self.file("journal"))


class Messages(unittest.TestCase):
    def test_every_paragraph_of_prose_holds_as_many_italian_lines_as_english_ones(self):
        # What the speech relies on to read one language (#1462).
        for issue in sorted(SHARE.glob("*.issue")):
            for p in paragraphs(issue.read_text()):
                if p[0][:1] not in (" ", "\t"):
                    with self.subTest(issue=issue.name, paragraph=p[0]):
                        self.assertEqual(len(p) % 2, 0)

    def test_the_second_file_names_both_journals(self):
        text = (SHARE / "session-failed.issue").read_text()
        self.assertIn("journalctl -b -t athanor-sulphur-session", text)
        self.assertIn("journalctl --user -b -u athanor-sulphur.service", text)


if __name__ == "__main__":
    unittest.main()
