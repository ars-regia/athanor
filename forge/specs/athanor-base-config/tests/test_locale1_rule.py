"""40-athanor-locale1.rules (doc_languages.md LN5): localed's two actions ask an administrator and
nothing else is decided (python3 -B -m unittest discover -s forge/specs/athanor-base-config/tests).
The rule is JavaScript for polkit's duktape; node runs it against a fake `polkit`.
"""

import json
import subprocess
import unittest
from pathlib import Path

SPEC_DIR = Path(__file__).resolve().parents[1]
RULE = SPEC_DIR / "SOURCES" / "usr" / "share" / "polkit-1" / "rules.d" / "40-athanor-locale1.rules"
SPEC = SPEC_DIR / "athanor-base-config.spec"

HARNESS = """
const rules = [];
const polkit = {addRule: f => rules.push(f), Result: {AUTH_ADMIN_KEEP: 'auth_admin_keep'}};
eval(require('fs').readFileSync(process.argv[1], 'utf8'));
const out = JSON.parse(process.argv[2]).map(([id, group]) => {
    const subject = {local: true, active: true, isInGroup: g => g === group};
    const answers = rules.map(r => r({id}, subject));
    return [id, group, answers];
});
console.log(JSON.stringify([rules.length, out]));
"""


def run(cases):
    done = subprocess.run(
        ["node", "-e", HARNESS, str(RULE), json.dumps(cases)],
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    return json.loads(done.stdout)


class Locale1Rule(unittest.TestCase):
    def test_both_actions_ask_an_administrator_for_everyone(self):
        count, out = run(
            [
                [action, group]
                for action in (
                    "org.freedesktop.locale1.set-locale",
                    "org.freedesktop.locale1.set-keyboard",
                )
                for group in ("wheel", "users")
            ]
        )
        self.assertEqual(count, 1)
        for _, _, answers in out:
            self.assertEqual(answers, ["auth_admin_keep"])

    def test_any_other_action_is_left_to_the_next_rule(self):
        _, out = run(
            [
                ["org.freedesktop.timedate1.set-timezone", "wheel"],
                ["org.freedesktop.locale1.set-locale-x", "wheel"],
            ]
        )
        for _, _, answers in out:
            self.assertEqual(answers, [None])

    def test_the_spec_lists_it_and_it_sorts_between_the_wheel_rule_and_the_defaults(self):
        self.assertIn("/usr/share/polkit-1/rules.d/40-athanor-locale1.rules", SPEC.read_text())
        self.assertTrue("10-athanor-wheel-admin.rules" < RULE.name < "50-default.rules")
        self.assertTrue(RULE.name < "cosmic-settings.rules")


if __name__ == "__main__":
    unittest.main()
