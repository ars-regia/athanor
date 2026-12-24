"""lock-acceptance.sh's grant stage: a missing connection line is a FAIL line, not a silent exit.

The script runs under `set -euo pipefail`, so a lookup that fails inside `line=$(...)` would end
it with no verdict, as the dev VM's diagnostic run of 2026-12-15 showed. These tests run the
script's `connection` function under the same options.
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
eval "$(sed -n '/^connection()/,/^}/p' "$SCRIPT")"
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
            'line=$(connection "$LOG" /usr/bin/wayland-info)\n'
            '[[ -n $line ]] || fail "no connection line of /usr/bin/wayland-info"'
        )
        self.assertEqual(result.returncode, 1)
        self.assertEqual(
            result.stdout, "FAIL grant: no connection line of /usr/bin/wayland-info\n"
        )


if __name__ == "__main__":
    unittest.main()
