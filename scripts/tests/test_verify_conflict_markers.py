"""Unit tests of scripts/verify.py conflict-markers, #1766
(python3 -B -m unittest discover -s scripts/tests -p test_verify_conflict_markers.py -v)."""

import importlib.util
import pathlib
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("verify", ROOT / "scripts" / "verify.py")
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)

HUNK = "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> origin/iso-v0\n"


class ConflictMarkers(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        subprocess.run(["git", "init", "-q", str(self.root)], check=True)

    def tearDown(self):
        self.tmp.cleanup()

    def track(self, rel, content):
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, bytes):
            path.write_bytes(content)
        else:
            path.write_text(content)
        subprocess.run(["git", "-C", str(self.root), "add", rel], check=True)

    def test_the_repository_passes(self):
        self.assertEqual(verify.conflict_marker_problems(), [])

    def test_a_hunk_in_markdown_and_rust_fails_at_each_line(self):
        self.track("docs/a.md", "# Title\n\n" + HUNK)
        self.track("src/lib.rs", "fn f() {}\n" + HUNK)
        problems = verify.conflict_marker_problems(self.root)
        for rel, first in (("docs/a.md", 3), ("src/lib.rs", 2)):
            for n in (first, first + 2, first + 4):
                self.assertTrue(
                    any(p.startswith(f"{rel}:{n}: ") for p in problems),
                    (rel, n, problems),
                )
        self.assertEqual(len(problems), 6, problems)

    def test_a_diff3_base_marker_fails(self):
        self.track("a.txt", "x\n||||||| merged common ancestors\ny\n")
        self.assertEqual(
            verify.conflict_marker_problems(self.root),
            ["a.txt:2: a merge-conflict marker; resolve the conflict"],
        )

    def test_bare_long_tabbed_and_crlf_markers_fail(self):
        self.track("bare.txt", "a\n<<<<<<<\nb\n")
        self.track("long.txt", "a\n<<<<<<<<< HEAD\nb\n")
        self.track("tab.txt", "a\n>>>>>>>\tbranch\n")
        self.track("crlf.txt", "\ufeffa\r\n<<<<<<< HEAD\r\nb\r\n")
        self.assertEqual(
            verify.conflict_marker_problems(self.root),
            [
                f"{rel}:2: a merge-conflict marker; resolve the conflict"
                for rel in ("bare.txt", "crlf.txt", "long.txt", "tab.txt")
            ],
        )

    def test_a_separator_and_a_closing_marker_alone_fail(self):
        self.track("half.md", "x\n=======\ny\n>>>>>>> theirs\n")
        self.assertEqual(len(verify.conflict_marker_problems(self.root)), 2)

    def test_a_line_is_counted_on_newlines_alone(self):
        self.track("ff.txt", "a\x0cb\u2028c\n<<<<<<< HEAD\n")
        self.assertEqual(
            verify.conflict_marker_problems(self.root),
            ["ff.txt:2: a merge-conflict marker; resolve the conflict"],
        )

    def test_a_setext_heading_alone_passes(self):
        self.track("README.md", "Title\n=======\n\ntext >>>>>>> inline is fine\n")
        self.assertEqual(verify.conflict_marker_problems(self.root), [])

    def test_an_untracked_file_and_a_binary_file_are_not_read(self):
        (self.root / "loose.md").write_text(HUNK)
        self.track("blob.bin", b"\0" + HUNK.encode())
        self.assertEqual(verify.conflict_marker_problems(self.root), [])

    def test_the_allow_list_keeps_a_file_and_a_stale_entry_fails(self):
        self.track("tests/merge.txt", HUNK)
        allowed = dict(verify.CONFLICT_MARKERS_ALLOWED)
        self.addCleanup(lambda: setattr(verify, "CONFLICT_MARKERS_ALLOWED", allowed))
        verify.CONFLICT_MARKERS_ALLOWED = {
            "tests/merge.txt": "#1766",
            "gone.txt": "#1766",
        }
        self.assertEqual(
            verify.conflict_marker_problems(self.root),
            [
                "CONFLICT_MARKERS_ALLOWED: gone.txt no longer carries a conflict marker; remove its entry"
            ],
        )


if __name__ == "__main__":
    unittest.main()
