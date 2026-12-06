"""Unit tests of forge/scripts/zero_trust_updater.py: a bump moves Version and Release only,
pins the sources, and never downgrades or accepts a tag that is not a version
(python3 -B -m unittest discover -s forge/scripts/tests -v)."""

import contextlib
import importlib.util
import io
import json
import os
import pathlib
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "zero_trust_updater.py"
spec = importlib.util.spec_from_file_location("zero_trust_updater", SCRIPT)
updater = importlib.util.module_from_spec(spec)
spec.loader.exec_module(updater)

SPEC = """Name:           athanor-demo
Version:        1.3.0
Release:        2%{?athanor_content}%{?dist}
Source0:        https://github.com/demo/demo/releases/download/v%{version}/demo-v%{version}-amd64.tar.gz
"""


class UpdaterTest(unittest.TestCase):
    def setUp(self):
        self.cwd = os.getcwd()
        self.root = pathlib.Path(tempfile.mkdtemp())
        os.chdir(self.root)
        (self.root / "specs/athanor-demo").mkdir(parents=True)
        self.spec = self.root / "specs/athanor-demo/athanor-demo.spec"
        self.spec.write_text(SPEC)
        (self.root / "upstream-watch.json").write_text(
            json.dumps(
                [{"repo": "demo/demo", "spec": "specs/athanor-demo/athanor-demo.spec"}]
            )
        )
        self.report = self.root / "report.md"
        self.pinned = []

    def tearDown(self):
        os.chdir(self.cwd)

    def run_updater(self, tag):
        def fetch(url):
            return {"tag_name": tag}

        return updater.main(str(self.report), fetch=fetch, pin=self.pinned.append)

    def test_newer_release_moves_version_and_release_only(self):
        self.run_updater("v1.7.1")
        text = self.spec.read_text()
        self.assertIn("Version:        1.7.1\n", text)
        self.assertIn("Release:        1%{?athanor_content}%{?dist}\n", text)
        self.assertEqual(
            text.splitlines()[3], SPEC.splitlines()[3]
        )  # Source0 untouched
        self.assertEqual(self.pinned, ["specs/athanor-demo"])
        self.assertIn("releases/tag/v1.7.1", self.report.read_text())

    def test_gitlab_entry_asks_its_host_and_never_sends_the_github_token(self):
        (self.root / "upstream-watch.json").write_text(
            json.dumps(
                [
                    {
                        "repo": "World/demo",
                        "host": "gitlab.com",
                        "spec": "specs/athanor-demo/athanor-demo.spec",
                    }
                ]
            )
        )
        urls = []

        def fetch(url):
            urls.append(url)
            return {"tag_name": "v1.4.0"}

        updater.main(str(self.report), fetch=fetch, pin=self.pinned.append)
        self.assertEqual(
            urls,
            [
                "https://gitlab.com/api/v4/projects/World%2Fdemo/releases/permalink/latest"
            ],
        )
        self.assertIn(
            "https://gitlab.com/World/demo/-/releases/v1.4.0",
            self.report.read_text(),
        )

    def test_unlisted_gitlab_host_fails(self):
        with self.assertRaises(ValueError):
            updater.release_url("World/demo", "gitlab.example.org")

    def test_redirect_off_github_carries_no_token(self):
        handler = updater._RedirectWithoutToken()
        req = updater.urllib.request.Request(
            "https://api.github.com/x", headers={"Authorization": "Bearer abc"}
        )
        for target, kept in (
            ("https://gitlab.gnome.org/y", False),
            ("http://api.github.com/y", False),
            ("https://api.github.com:8443/y", False),
            ("https://api.github.com:443/y", True),
            ("https://api.github.com/y", True),
        ):
            new = handler.redirect_request(req, None, 302, "Found", {}, target)
            self.assertEqual(new.has_header("Authorization"), kept, target)

    def test_token_is_sent_to_github_only(self):
        os.environ["GH_TOKEN"] = "abc"
        seen = []

        class Opener:
            def open(self, req, timeout):
                seen.append(req.get_header("Authorization"))
                raise OSError("stop")

        real = updater.urllib.request.build_opener
        updater.urllib.request.build_opener = lambda *a: Opener()
        try:
            for url in ("https://gitlab.gnome.org/a", "https://api.github.com/a"):
                with self.assertRaises(OSError):
                    updater.fetch_json(url)
        finally:
            updater.urllib.request.build_opener = real
            del os.environ["GH_TOKEN"]
        self.assertEqual(seen, [None, "Bearer abc"])

    def test_current_or_older_release_changes_nothing(self):
        for tag in ("v1.3.0", "1.2.9"):
            self.run_updater(tag)
            self.assertEqual(self.spec.read_text(), SPEC)
        self.assertEqual(self.pinned, [])
        self.assertFalse(self.report.exists())

    def test_versions_compare_numerically(self):
        self.spec.write_text(SPEC.replace("1.3.0", "1.9.0"))
        self.run_updater("v1.10.0")
        self.assertIn("Version:        1.10.0\n", self.spec.read_text())

    def test_tag_that_is_not_a_version_fails_the_run(self):
        self.assertEqual(self.run_updater("nightly"), 1)
        self.assertEqual(self.spec.read_text(), SPEC)

    def test_prerelease_is_skipped_with_a_notice(self):
        for tag in ("v0.11.0-rc1", "v2.0.0-beta.2", "1.9.dev0", "v2.0-alpha", "v2.0a1"):
            with self.subTest(tag=tag):
                with contextlib.redirect_stdout(io.StringIO()) as out:
                    self.assertEqual(self.run_updater(tag), 0)
                self.assertIn("pre-release, skipped", out.getvalue())
                self.assertEqual(self.spec.read_text(), SPEC)
                self.assertEqual(self.pinned, [])

    def test_unknown_suffix_fails_the_entry_naming_the_tag(self):
        for tag in ("v1.0.0-1", "v2.3-final", "v2.0.0-p1"):
            with self.subTest(tag=tag):
                with contextlib.redirect_stderr(io.StringIO()) as err:
                    self.assertEqual(self.run_updater(tag), 1)
                self.assertIn(repr(tag), err.getvalue())
                self.assertEqual(self.spec.read_text(), SPEC)

    def test_plain_tag_is_a_candidate(self):
        self.assertEqual(self.run_updater("v1.2.3"), 0)
        self.assertEqual(self.pinned, [])  # 1.2.3 < 1.3.0
        self.assertEqual(self.run_updater("v1.3.1"), 0)
        self.assertEqual(self.pinned, ["specs/athanor-demo"])

    def test_failed_pin_restores_the_spec_and_the_manifest(self):
        manifest = self.root / "specs/athanor-demo/SOURCES/sources.sha256"
        manifest.parent.mkdir()
        manifest.write_bytes(b"old\n")

        def pin(spec_dir):
            manifest.write_bytes(b"half\n")
            raise OSError("download failed")

        with contextlib.redirect_stderr(io.StringIO()):
            code = updater.main(
                str(self.report), fetch=lambda url: {"tag_name": "v9.0.0"}, pin=pin
            )
        self.assertEqual(code, 1)
        self.assertEqual(self.spec.read_bytes(), SPEC.encode())
        self.assertEqual(manifest.read_bytes(), b"old\n")
        self.assertFalse(self.report.exists())

    def test_api_failure_fails_the_run_naming_the_entry(self):
        def fetch(url):
            raise OSError("HTTP Error 403: rate limit exceeded")

        with contextlib.redirect_stderr(io.StringIO()) as err:
            self.assertEqual(
                updater.main(str(self.report), fetch=fetch, pin=self.pinned.append), 1
            )
        self.assertIn("specs/athanor-demo/athanor-demo.spec", err.getvalue())
        self.assertIn("rate limit", err.getvalue())

    def test_one_failing_entry_does_not_stop_the_next(self):
        second = self.root / "specs/athanor-two/athanor-two.spec"
        second.parent.mkdir(parents=True)
        second.write_text(SPEC.replace("demo", "two"))
        (self.root / "upstream-watch.json").write_text(
            json.dumps(
                [
                    {"repo": "demo/demo", "spec": "specs/athanor-demo/athanor-demo.spec"},
                    {"repo": "demo/two", "spec": "specs/athanor-two/athanor-two.spec"},
                ]
            )
        )

        def fetch(url):
            if "demo/demo" in url:
                raise OSError("boom")
            return {"tag_name": "v9.0.0"}

        with contextlib.redirect_stderr(io.StringIO()) as err:
            code = updater.main(str(self.report), fetch=fetch, pin=self.pinned.append)
        self.assertEqual(code, 1)
        self.assertIn("Version:        9.0.0\n", second.read_text())
        self.assertEqual(self.pinned, ["specs/athanor-two"])
        self.assertIn("athanor-demo.spec", err.getvalue())

    def test_partial_failure_with_failures_file_keeps_bump_and_fails_on_check(self):
        second = self.root / "specs/athanor-two/athanor-two.spec"
        second.parent.mkdir(parents=True)
        second.write_text(SPEC.replace("demo", "two"))
        (self.root / "upstream-watch.json").write_text(
            json.dumps(
                [
                    {"repo": "demo/demo", "spec": "specs/athanor-demo/athanor-demo.spec"},
                    {"repo": "demo/two", "spec": "specs/athanor-two/athanor-two.spec"},
                ]
            )
        )
        failures = self.root / "out/spec-failures.txt"

        def fetch(url):
            if "demo/demo" in url:
                raise OSError("boom")
            return {"tag_name": "v9.0.0"}

        with contextlib.redirect_stderr(io.StringIO()):
            code = updater.main(
                str(self.report),
                fetch=fetch,
                pin=self.pinned.append,
                failures_file=str(failures),
            )
        self.assertEqual(code, 0)
        self.assertIn("Version:        9.0.0\n", second.read_text())
        self.assertEqual(self.pinned, ["specs/athanor-two"])
        self.assertTrue(self.report.exists())
        report_text = self.report.read_text()
        self.assertIn("athanor-two.spec", report_text)
        self.assertNotIn("athanor-demo.spec", report_text)
        self.assertTrue(failures.exists())
        self.assertIn("athanor-demo.spec", failures.read_text())
        self.assertIn("boom", failures.read_text())

        with contextlib.redirect_stderr(io.StringIO()) as err:
            check_code = updater.check_failures(str(failures))
        self.assertEqual(check_code, 1)
        self.assertIn("athanor-demo.spec", err.getvalue())
        self.assertIn("boom", err.getvalue())

    def test_all_failing_with_failures_file_fails_immediately(self):
        failures = self.root / "out/spec-failures.txt"

        def fetch(url):
            raise OSError("boom")

        with contextlib.redirect_stderr(io.StringIO()) as err:
            code = updater.main(
                str(self.report),
                fetch=fetch,
                pin=self.pinned.append,
                failures_file=str(failures),
            )
        self.assertEqual(code, 1)
        self.assertFalse(self.report.exists())
        self.assertTrue(failures.exists())
        self.assertIn("athanor-demo.spec", err.getvalue())
        self.assertIn("athanor-demo.spec", failures.read_text())

    def test_all_succeeding_removes_stale_failures_file(self):
        failures = self.root / "out/spec-failures.txt"
        failures.parent.mkdir(parents=True)
        failures.write_text("stale failure\n")
        code = updater.main(
            str(self.report),
            fetch=lambda url: {"tag_name": "v1.4.0"},
            pin=self.pinned.append,
            failures_file=str(failures),
        )
        self.assertEqual(code, 0)
        self.assertFalse(failures.exists())
        self.assertEqual(updater.check_failures(str(failures)), 0)

    def test_parse_args(self):
        args = updater.parse_args(["out/spec-updates.md", "--failures-file", "out/f.txt"])
        self.assertEqual(args.report, "out/spec-updates.md")
        self.assertEqual(args.failures_file, "out/f.txt")
        self.assertIsNone(args.check_failures)

        args = updater.parse_args(["--check-failures", "out/f.txt"])
        self.assertEqual(args.check_failures, "out/f.txt")
        self.assertIsNone(args.report)

        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit):
                updater.parse_args([])
            with self.assertRaises(SystemExit):
                updater.parse_args(["out/r.md", "--check-failures", "out/f.txt"])

    def test_gitlab_commit_pinned_spec_updates_commit_from_api(self):
        pinned_spec = (
            "%global commit " + ("a" * 40) + "\n"
            "Name:           athanor-demo\n"
            "Version:        0.10.1\n"
            "Release:        2%{?athanor_content}%{?dist}\n"
            "Source0:        git+https://gitlab.gnome.org/World/demo.git?tag=v%{version}&commit=%{commit}#/demo-%{version}.tar.gz\n"
        )
        self.spec.write_text(pinned_spec)
        (self.root / "upstream-watch.json").write_text(
            json.dumps(
                [
                    {
                        "repo": "World/demo",
                        "host": "gitlab.gnome.org",
                        "spec": "specs/athanor-demo/athanor-demo.spec",
                    }
                ]
            )
        )
        new_commit = "b" * 40
        code = updater.main(
            str(self.report),
            fetch=lambda url: {"tag_name": "v0.10.2", "commit": {"id": new_commit}},
            pin=self.pinned.append,
        )
        self.assertEqual(code, 0)
        text = self.spec.read_text()
        self.assertIn(f"%global commit {new_commit}\n", text)
        self.assertIn("Version:        0.10.2\n", text)
        self.assertIn("Release:        1%{?athanor_content}%{?dist}\n", text)
        self.assertEqual(self.pinned, ["specs/athanor-demo"])

    def test_gitlab_commit_pinned_spec_falls_back_to_resolve_commit(self):
        pinned_spec = (
            "%global commit " + ("a" * 40) + "\n"
            "Name:           athanor-demo\n"
            "Version:        0.10.1\n"
            "Release:        1%{?athanor_content}%{?dist}\n"
            "Source0:        git+https://gitlab.gnome.org/World/demo.git?tag=v%{version}&commit=%{commit}#/demo-%{version}.tar.gz\n"
        )
        self.spec.write_text(pinned_spec)
        (self.root / "upstream-watch.json").write_text(
            json.dumps(
                [
                    {
                        "repo": "World/demo",
                        "host": "gitlab.gnome.org",
                        "spec": "specs/athanor-demo/athanor-demo.spec",
                    }
                ]
            )
        )
        resolved = "c" * 40
        seen = []

        def resolve(host, repo, tag):
            seen.append((host, repo, tag))
            return resolved

        code = updater.main(
            str(self.report),
            fetch=lambda url: {"tag_name": "v0.10.2"},
            pin=self.pinned.append,
            resolve_commit=resolve,
        )
        self.assertEqual(code, 0)
        self.assertEqual(seen, [("gitlab.gnome.org", "World/demo", "v0.10.2")])
        self.assertIn(f"%global commit {resolved}\n", self.spec.read_text())

    def test_gitlab_generated_archive_url_is_rejected(self):
        bad_spec = (
            "Name:           athanor-demo\n"
            "Version:        0.10.1\n"
            "Release:        1%{?athanor_content}%{?dist}\n"
            "Source0:        https://gitlab.gnome.org/World/demo/-/archive/v%{version}/demo-v%{version}.tar.gz\n"
        )
        self.spec.write_text(bad_spec)
        (self.root / "upstream-watch.json").write_text(
            json.dumps(
                [
                    {
                        "repo": "World/demo",
                        "host": "gitlab.gnome.org",
                        "spec": "specs/athanor-demo/athanor-demo.spec",
                    }
                ]
            )
        )
        with contextlib.redirect_stderr(io.StringIO()) as err:
            code = updater.main(
                str(self.report),
                fetch=lambda url: {"tag_name": "v0.10.2"},
                pin=self.pinned.append,
            )
        self.assertEqual(code, 1)
        self.assertIn("/-/archive/", err.getvalue())
        self.assertEqual(self.spec.read_text(), bad_spec)


if __name__ == "__main__":
    unittest.main()
