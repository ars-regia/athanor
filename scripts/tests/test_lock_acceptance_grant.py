"""lock-acceptance.sh's grant stage: a missing connection line is a FAIL line, not a silent exit.

The script runs under `set -euo pipefail`, so a lookup that fails inside `line=$(...)` would end
it with no verdict, as the dev VM's diagnostic run of 2026-12-15 showed. These tests run the
script's `connection` and `stop_greeter_scope` functions under the same options.
"""

import os
import subprocess
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "devvm" / "lock-acceptance.sh"

LOG = "\n".join(
    [
        'a client connected executable: "/usr/bin/athanor-bar" grants=x',
        'a client connected executable: "/usr/bin/athanor-lock" grants=old',
        'a client connected executable: "/usr/bin/athanor-lock" grants=new',
    ]
)

PRELUDE = r"""
set -euo pipefail
STAGE=grant
fail() { echo "FAIL $STAGE: $*"; exit 1; }
eval "$(sed -n '/^connection()/,/^}/p;/^stop_greeter_scope()/,/^}/p' "$SCRIPT")"
"""


def run(body, **env):
    return subprocess.run(
        ["bash", "-c", PRELUDE + body],
        capture_output=True,
        text=True,
        env={**os.environ, "SCRIPT": str(SCRIPT), "LOG": LOG, **env},
    )


class ConnectionTests(unittest.TestCase):
    def test_the_last_line_of_the_path_is_found(self):
        result = run('line=$(connection "$LOG" /usr/bin/athanor-lock); echo "[$line]"')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('athanor-lock" grants=new]', result.stdout)

    def test_a_missing_line_reaches_the_stage_s_fail(self):
        result = run(
            'line=$(connection "$LOG" /usr/bin/cosmic-greeter)\n'
            '[[ -n $line ]] || fail "no connection line of /usr/bin/cosmic-greeter"'
        )
        self.assertEqual(result.returncode, 1)
        self.assertEqual(
            result.stdout, "FAIL grant: no connection line of /usr/bin/cosmic-greeter\n"
        )


class StopScopeTests(unittest.TestCase):
    def stop(self, answer):
        # in_session stands for the guest: it prints systemctl's message and status.
        return run(
            f"in_session() {{ printf '%s' {answer!r}; }}\nstop_greeter_scope; echo stopped"
        )

    def test_stopped(self):
        self.assertEqual(self.stop("status=0").stdout, "stopped\n")

    def test_a_scope_already_gone_counts_as_stopped(self):
        result = self.stop(
            "Failed to stop cosmic-greeter-locker.scope: Unit cosmic-greeter-locker.scope "
            "not loaded.\nstatus=5"
        )
        self.assertEqual(result.stdout, "stopped\n")

    def test_status_5_for_another_reason_fails(self):
        result = self.stop("something else\nstatus=5")
        self.assertEqual(result.returncode, 1)
        self.assertTrue(result.stdout.startswith("FAIL grant: systemctl stop"))

    def test_any_other_status_fails(self):
        result = self.stop("Access denied\nstatus=1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("status 1", result.stdout)


if __name__ == "__main__":
    unittest.main()
