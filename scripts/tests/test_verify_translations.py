"""Unit tests of the LN3 translations check in scripts/verify.py
(python3 -B -m unittest discover -s scripts/tests -v)."""

import importlib.util
import pathlib
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "verify.py"
spec = importlib.util.spec_from_file_location("verify", SCRIPT)
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)

POT_HEADER = (
    'msgid ""\n'
    'msgstr ""\n'
    '"Project-Id-Version: prog\\n"\n'
    '"MIME-Version: 1.0\\n"\n'
    '"Content-Type: text/plain; charset=UTF-8\\n"\n'
    '"Content-Transfer-Encoding: 8bit\\n"\n'
    '"Plural-Forms: nplurals=2; plural=(n != 1);\\n"\n\n'
)

PO_ENTRY_TRANSLATED = 'msgid "Open"\nmsgstr "Apri"\n'
PO_ENTRY_UNTRANSLATED = 'msgid "Open"\nmsgstr ""\n'
PO_ENTRY_FUZZY = '#, fuzzy\nmsgid "Open"\nmsgstr "Apri"\n'


def make_po_tree(root, linguas="it\n", po_body=PO_ENTRY_TRANSLATED, pot_body='msgid "Open"\nmsgstr ""\n'):
    po_dir = root / "forge/specs/prog/prog-1.0.0/po"
    po_dir.mkdir(parents=True)
    (po_dir / "POTFILES.in").write_text("src/main.rs\n")
    (root / "forge/specs/prog/prog-1.0.0/src").mkdir()
    (root / "forge/specs/prog/prog-1.0.0/src/main.rs").write_text('fn main() { let _ = tr("Open"); }\n')
    if linguas is not None:
        (po_dir / "LINGUAS").write_text(linguas)
    if po_body is not None:
        (po_dir / "it.po").write_text(POT_HEADER + po_body)
    if pot_body is not None:
        (po_dir / "prog.pot").write_text(POT_HEADER + pot_body)
    # A template update that changes nothing; the currency test writes its own.
    (po_dir / "update.sh").write_text("#!/usr/bin/env bash\nexit 0\n")


class TranslationsProblemsTest(unittest.TestCase):
    def test_valid_translations_pass(self):
        with tempfile.TemporaryDirectory() as d:
            root = pathlib.Path(d)
            make_po_tree(root)
            problems, _notes = verify.translations_problems(root, release_branch=True)
            self.assertEqual(problems, [])

    def test_missing_linguas_fails(self):
        with tempfile.TemporaryDirectory() as d:
            root = pathlib.Path(d)
            make_po_tree(root, linguas=None)
            problems, _ = verify.translations_problems(root, release_branch=False)
            self.assertTrue(any("missing LINGUAS" in p for p in problems), problems)

    def test_missing_po_file_listed_in_linguas_fails(self):
        with tempfile.TemporaryDirectory() as d:
            root = pathlib.Path(d)
            make_po_tree(root, linguas="it\nfr\n")
            problems, _ = verify.translations_problems(root, release_branch=False)
            self.assertTrue(any("fr.po" in p and "missing" in p for p in problems), problems)

    def test_untranslated_and_fuzzy_fail_only_on_release_branch(self):
        for body in (PO_ENTRY_UNTRANSLATED, PO_ENTRY_FUZZY):
            with tempfile.TemporaryDirectory() as d:
                root = pathlib.Path(d)
                make_po_tree(root, po_body=body)
                problems_dev, notes_dev = verify.translations_problems(root, release_branch=False)
                self.assertEqual(problems_dev, [], problems_dev)
                self.assertTrue(any("tolerated off release branches" in n for n in notes_dev), notes_dev)

                problems_rel, _ = verify.translations_problems(root, release_branch=True)
                self.assertEqual(len(problems_rel), 1, problems_rel)

    def test_missing_update_sh_fails(self):
        with tempfile.TemporaryDirectory() as d:
            root = pathlib.Path(d)
            make_po_tree(root)
            (root / "forge/specs/prog/prog-1.0.0/po/update.sh").unlink()
            problems, _ = verify.translations_problems(root)
            self.assertEqual(len(problems), 1, problems)
            self.assertIn("update.sh: missing", problems[0])

    def test_missing_tools_are_notes_unless_required(self):
        with tempfile.TemporaryDirectory() as d:
            root = pathlib.Path(d)
            make_po_tree(root)
            which, rust = verify.shutil.which, verify._xgettext_supports_rust
            verify.shutil.which = lambda name: None
            verify._xgettext_supports_rust = lambda: False
            try:
                problems, notes = verify.translations_problems(root)
                self.assertEqual(problems, [])
                self.assertEqual(len(notes), 2)
                problems, _ = verify.translations_problems(root, require_tools=True)
                self.assertEqual(len(problems), 2)
                self.assertTrue(any("msgfmt" in p for p in problems))
                self.assertTrue(any("xgettext" in p for p in problems))
            finally:
                verify.shutil.which, verify._xgettext_supports_rust = which, rust

    def test_release_branch_covers_pull_requests_and_the_merge_queue(self):
        release = verify.translations_release_branch
        self.assertTrue(release({"GITHUB_REF": "refs/heads/iso-v0"}))
        self.assertTrue(release({"GITHUB_REF": "refs/pull/1815/merge", "GITHUB_BASE_REF": "iso-v0"}))
        self.assertTrue(release({"GITHUB_REF": "refs/heads/gh-readonly-queue/iso-v0/pr-1815-8c0cb5ec"}))
        self.assertTrue(release({"ATHANOR_RELEASE_BRANCH": "1"}))
        self.assertFalse(release({}))
        self.assertFalse(release({"GITHUB_REF": "refs/pull/9/merge", "GITHUB_BASE_REF": "rebase/sulphur"}))
        self.assertFalse(release({"GITHUB_REF": "refs/heads/gh-readonly-queue/rebase/x/pr-9-1"}))

    def test_pot_currency_detects_stale_pot_when_xgettext_available(self):
        if not verify._xgettext_supports_rust():
            self.skipTest("xgettext >= 0.24 not installed")
        with tempfile.TemporaryDirectory() as d:
            root = pathlib.Path(d)
            make_po_tree(root, pot_body='msgid "Stale"\nmsgstr ""\n')
            po_dir = root / "forge/specs/prog/prog-1.0.0/po"
            (po_dir / "update.sh").write_text(
                '#!/usr/bin/env bash\n'
                'set -euo pipefail\n'
                'here=$(dirname "${BASH_SOURCE[0]}")\n'
                'crate=$here/..\n'
                'xgettext --language=Rust --keyword=tr --from-code=UTF-8 '
                '--directory="$crate" --files-from="$here/POTFILES.in" --output="$here/prog.pot"\n'
            )
            problems, _ = verify.translations_problems(root, release_branch=False)
            self.assertTrue(any("out of date" in p for p in problems), problems)
