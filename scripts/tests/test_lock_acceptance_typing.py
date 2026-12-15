"""lock-acceptance.sh types every token through the program on stdin, never on a command line.

sudo logs each command line to the guest's journal, and the `secret` stage fails when the
journal holds the wrong password: a password typed as an argument would fail it by the test's
own doing. These tests run the script's two typing helpers, type_keys on the host and the
lockout's `typed` in the guest, with SSH and sudo replaced by recorders that write the command
line to $OUT.argv and what they read to $OUT.stdin.
"""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

DEVVM = Path(__file__).resolve().parents[1] / "devvm"
SCRIPT = DEVVM / "lock-acceptance.sh"
TOKEN = "lockacceptance7319"

# $1: the devvm directory; the rest: the tokens.
HOST = r"""
set -euo pipefail
HERE=$1
shift
fail() { echo "FAIL $*"; exit 1; }
eval "$(sed -n '/^typing_program()/,/^}/p;/^type_keys()/,/^}/p' "$HERE/lock-acceptance.sh")"
guest_ssh() { printf '%s\n' "$*" > "$OUT.argv"; cat > "$OUT.stdin"; }
type_keys "$@"
"""

GUEST = r"""
set -euo pipefail
tool=$1/keyboard_type.py
eval "$(grep -E '^(program|typed)\(\)' "$1/lock-acceptance.sh")"
shift
sudo() { printf '%s\n' "$*" > "$OUT.argv"; cat > "$OUT.stdin"; }
typed "$@"
"""

# The lockout's second typing, the script's own line, with unlock_time 0 and $2 the right
# password; timeout records its bound and runs the rest.
GUEST_TIMED = r"""
set -euo pipefail
tool=$1/keyboard_type.py
eval "$(grep '^program()' "$1/lock-acceptance.sh")"
line=$(grep -F '| timeout $((unlock + 300)) sudo python3 -' "$1/lock-acceptance.sh")
unlock=0 right=$2
sudo() { printf '%s\n' "$*" > "$OUT.argv"; cat > "$OUT.stdin"; }
timeout() { printf '%s\n' "$1" > "$OUT.limit"; shift; "$@"; }
eval "$line"
"""


class TypingTests(unittest.TestCase):
    def run_helper(self, program, *tokens):
        out = Path(self.enterContext(tempfile.TemporaryDirectory())) / "rec"
        result = subprocess.run(
            ["bash", "-c", program, "_", str(DEVVM), *tokens],
            capture_output=True,
            text=True,
            env={**os.environ, "OUT": str(out)},
        )
        return result, out

    def recorded(self, program, *tokens):
        result, out = self.run_helper(program, *tokens)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return Path(f"{out}.argv").read_text(), Path(f"{out}.stdin").read_text()

    def check(self, argv, stdin, tokens):
        self.assertNotIn(TOKEN, argv)
        line = "sys.argv[1:] = [" + "".join(f'"{t}", ' for t in tokens) + "]"
        self.assertIn(line, stdin.splitlines())
        # keyboard_type.py refuses an untypable token before it opens uinput: the refusal
        # shows that the tokens reached it through the program.
        result = subprocess.run(
            [sys.executable, "-"],
            input=stdin.replace(TOKEN, "é"),
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("no key for 'é'", result.stderr)

    def test_type_keys_sends_the_tokens_on_stdin_only(self):
        argv, stdin = self.recorded(HOST, TOKEN, "@enter")
        self.assertEqual(argv, "sudo python3 -\n")
        self.check(argv, stdin, [TOKEN, "@enter"])

    def test_the_lockout_types_on_stdin_only(self):
        argv, stdin = self.recorded(GUEST, TOKEN, "@enter", "@shift*2:3")
        self.assertEqual(argv, "python3 -\n")
        self.check(argv, stdin, [TOKEN, "@enter", "@shift*2:3"])

    def test_the_lockout_s_bounded_typing_is_on_stdin_only(self):
        result, out = self.run_helper(GUEST_TIMED, TOKEN)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        argv = Path(f"{out}.argv").read_text()
        self.assertEqual(argv, "python3 -\n")
        self.assertEqual(Path(f"{out}.limit").read_text(), "300\n")
        stdin = Path(f"{out}.stdin").read_text()
        self.check(argv, stdin, ["@shift*2:60", "@shift*2:2", TOKEN, "@enter"])

    def test_no_typing_puts_a_token_on_sudo_s_command_line(self):
        guest = SCRIPT.read_text().split("LOCKOUT_GUEST='", 1)[1].split("\n'\n", 1)[0]
        for line in guest.splitlines():
            if "python3" in line:
                self.assertIn("sudo python3 -", line)
                # Nothing follows but the end of typed()'s body.
                self.assertNotRegex(line.split("sudo python3 -", 1)[1], r"[^\s;}]")

    def test_a_token_with_a_double_quote_is_refused(self):
        result, _ = self.run_helper(HOST, 'a"b')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("FAIL", result.stdout)
        self.assertIn("double quote", result.stdout)

    def test_the_lockout_password_reaches_the_guest_on_stdin(self):
        call = next(
            line
            for line in SCRIPT.read_text().splitlines()
            if "bash -s --" in line and "$tool" in line
        )
        command, _, stdin = call.partition("<<<")
        self.assertNotIn("$WRONG", command)
        self.assertIn("wrong=$(printf '%q' \"$WRONG\")", stdin)


if __name__ == "__main__":
    unittest.main()
