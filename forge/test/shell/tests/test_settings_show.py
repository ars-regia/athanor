import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import settings_show


class ParseTest(unittest.TestCase):
    def test_a_page_alone_or_with_a_step_and_a_command(self):
        self.assertEqual(settings_show.parse(["keyboard"]), ("keyboard", None, []))
        self.assertEqual(
            settings_show.parse(["keyboard", "--do", "refused"]),
            ("keyboard", "refused", []),
        )
        self.assertEqual(
            settings_show.parse(["keyboard", "--do", "recording", "--", "true", "1"]),
            ("keyboard", "recording", ["true", "1"]),
        )
        self.assertEqual(
            settings_show.parse(["about", "--", "true"]), ("about", None, ["true"])
        )

    def test_anything_else_is_refused(self):
        for argv in (
            [],
            ["--do", "recording"],
            ["keyboard", "--do"],
            ["keyboard", "--do", "explode"],
            ["keyboard", "--"],
            ["keyboard", "true"],
        ):
            with self.subTest(argv):
                self.assertIsNone(settings_show.parse(argv))


if __name__ == "__main__":
    unittest.main()
