"""session-import-names reads the session's import list (doc_session.md, SN2)
(python3 -B -m unittest discover -s forge/specs/athanor-system-config/tests -v).

The reader runs as athanor-sulphur-session sources it, over the shipped list and over lists of
the test's own. What the session does with the names, and the class it reads from logind, are
forge/specs/athanor-sulphur/tests/test_compositor_session.py's.
"""

import subprocess
import tempfile
import unittest
from pathlib import Path

SOURCES = Path(__file__).resolve().parents[1] / "SOURCES"
IMPORT_LIST = SOURCES / "usr/share/athanor-system-config/session-import"
READER = SOURCES / "usr/libexec/athanor/session-import-names"


class SessionImportNames(unittest.TestCase):
    def read(self, listing):
        """Runs the reader over `listing`, a path or the bytes of a list."""
        if isinstance(listing, bytes):
            tmp = tempfile.TemporaryDirectory()
            self.addCleanup(tmp.cleanup)
            path = Path(tmp.name) / "session-import"
            path.write_bytes(listing)
            listing = path
        return subprocess.run(
            [
                "/bin/sh",
                "-c",
                f'. "{READER}"; session_import_names "$1"',
                "test",
                listing,
            ],
            capture_output=True,
            text=True,
        )

    def refused(self, listing, message):
        result = self.read(listing)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn(message, result.stderr)
        self.assertEqual(result.stdout, "", "a refused list prints no name")

    def test_the_names_of_the_shipped_list_are_printed(self):
        result = self.read(IMPORT_LIST)
        self.assertEqual(result.returncode, 0, result.stderr)
        names = [
            line
            for line in IMPORT_LIST.read_text().splitlines()
            if not line.startswith("#")
        ]
        self.assertIn("WAYLAND_DISPLAY", names)
        self.assertIn("XDG_SESSION_CLASS", names)
        self.assertEqual(result.stdout.split(), names)

    def test_a_list_with_no_name_is_refused(self):
        for listing in (
            b"",
            b"# a comment\n\n# another\n",
            b"   \n\t\n",
            b"  # an indented comment\n\t# x\n",
            b"\r\n# c\r\n",
        ):
            with self.subTest(listing=listing):
                self.refused(listing, "names no variable")

    def test_an_invalid_name_is_refused(self):
        for listing in (
            b"WAYLAND_DISPLAY\n*\n",
            b"1BAD\n",
            b"A-B\n",
            b"A.B\n",
            b"$HOME\n",
        ):
            with self.subTest(listing=listing):
                self.refused(listing, "not a variable name")

    def test_a_line_of_several_words_is_refused(self):
        self.refused(b"A B\n", "more than one word")

    def test_blank_lines_indented_comments_and_crlf_are_tolerated(self):
        result = self.read(
            b"# c\r\n  \r\n  # x y\r\n  WAYLAND_DISPLAY \r\n\tDISPLAY\r\nLAST"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.split(), ["WAYLAND_DISPLAY", "DISPLAY", "LAST"])

    def test_a_missing_list_is_refused(self):
        self.refused(SOURCES / "absent", "cannot read the import list")


if __name__ == "__main__":
    unittest.main()
