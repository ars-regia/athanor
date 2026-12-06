"""fetch_sources.sh reads the spec through rpmspec: a spec that does not parse fails the
script (issue #497) instead of reading as a spec with no remote source. rpmspec and curl
are stubs on PATH."""

import hashlib
import os
import pathlib
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "forge/scripts/fetch_sources.sh"
PAYLOAD = b"payload\n"


class FetchSources(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = pathlib.Path(tmp.name)
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        self.spec_dir = self.tmp / "spec"
        (self.spec_dir / "SOURCES").mkdir(parents=True)
        (self.spec_dir / "pkg.spec").write_text("Name: pkg\n")
        self.out = self.tmp / "out"

    def stub(self, name, body):
        path = self.bin / name
        path.write_text("#!/bin/sh\n" + body)
        path.chmod(0o755)

    def run_script(self):
        env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}")
        return subprocess.run(
            ["bash", str(SCRIPT), str(self.spec_dir), str(self.out)],
            env=env, capture_output=True, text=True, check=False,
        )

    def manifest(self, digest):
        (self.spec_dir / "SOURCES/sources.sha256").write_text(f"{digest}  a.tar.gz\n")

    def remote_spec(self):
        self.stub("rpmspec", "echo 'Source0: https://example.invalid/a.tar.gz'\n")
        # curl -o <file> <url>: write the payload to the -o target.
        self.stub("curl", 'while [ "$1" != -o ]; do shift; done; printf "payload\\n" > "$2"\n')

    def test_rpmspec_failure_fails_the_script(self):
        self.stub("rpmspec", "echo 'error: bad spec' >&2\nexit 1\n")
        r = self.run_script()
        self.assertEqual(r.returncode, 1)
        self.assertIn("rpmspec cannot parse pkg.spec", r.stderr)
        self.assertNotIn("no remote source", r.stdout)

    def test_no_remote_source_exits_zero(self):
        self.stub("rpmspec", "echo 'Source0: local.tar.gz'\n")
        r = self.run_script()
        self.assertEqual(r.returncode, 0)
        self.assertIn("no remote source in pkg.spec", r.stdout)

    def test_remote_source_is_downloaded_and_verified(self):
        self.remote_spec()
        self.manifest(hashlib.sha256(PAYLOAD).hexdigest())
        r = self.run_script()
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("a.tar.gz verified", r.stdout)

    def test_checksum_mismatch_fails(self):
        self.remote_spec()
        self.manifest("0" * 64)
        r = self.run_script()
        self.assertEqual(r.returncode, 1)
        self.assertIn("checksum mismatch for a.tar.gz", r.stderr)

    def test_cached_file_is_verified_too(self):
        self.remote_spec()
        self.manifest(hashlib.sha256(PAYLOAD).hexdigest())
        self.out.mkdir()
        (self.out / "a.tar.gz").write_bytes(b"tampered\n")
        r = self.run_script()
        self.assertEqual(r.returncode, 1)
        self.assertIn("checksum mismatch for a.tar.gz", r.stderr)

    def test_missing_manifest_fails(self):
        self.remote_spec()
        r = self.run_script()
        self.assertEqual(r.returncode, 1)
        self.assertIn("the manifest is missing", r.stderr)

    def test_source_outside_the_manifest_fails(self):
        self.remote_spec()
        (self.spec_dir / "SOURCES/sources.sha256").write_text(f"{'0' * 64}  other.tar.gz\n")
        r = self.run_script()
        self.assertEqual(r.returncode, 1)
        self.assertIn("a.tar.gz is not in the manifest", r.stderr)

    def test_a_name_that_leaves_the_source_dir_fails(self):
        for fragment in ("../evil", ".hidden", "dir/evil"):
            with self.subTest(fragment=fragment):
                self.stub("rpmspec", f"echo 'Source0: https://example.invalid/a.tar.gz#/{fragment}'\n")
                self.manifest("0" * 64)
                r = self.run_script()
                self.assertEqual(r.returncode, 1)
                self.assertIn("invalid file name", r.stderr)

    def test_pin_writes_the_manifest(self):
        self.remote_spec()
        env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}")
        r = subprocess.run(
            ["bash", str(SCRIPT), "--pin", str(self.spec_dir), str(self.out)],
            env=env, capture_output=True, text=True, check=False,
        )
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual((self.spec_dir / "SOURCES/sources.sha256").read_text(),
                         f"{hashlib.sha256(PAYLOAD).hexdigest()}  a.tar.gz\n")

    def _init_git_repo(self, tag="v1.0.0", gpg_home=None):
        repo = self.tmp / "upstream.git"
        repo.mkdir()
        git_env = dict(
            os.environ,
            GIT_AUTHOR_NAME="Upstream",
            GIT_AUTHOR_EMAIL="up@example.invalid",
            GIT_COMMITTER_NAME="Upstream",
            GIT_COMMITTER_EMAIL="up@example.invalid",
        )
        if gpg_home is not None:
            git_env["GNUPGHOME"] = str(gpg_home)
        subprocess.run(["git", "init", "-q", str(repo)], check=True, env=git_env)
        (repo / "README").write_text("hello\n")
        subprocess.run(["git", "-C", str(repo), "add", "README"], check=True, env=git_env)
        subprocess.run(["git", "-C", str(repo), "commit", "-q", "-m", "init"], check=True, env=git_env)
        if gpg_home is not None:
            subprocess.run(["git", "-C", str(repo), "tag", "-s", tag, "-m", tag], check=True, env=git_env)
        else:
            subprocess.run(["git", "-C", str(repo), "tag", tag], check=True, env=git_env)
        commit = subprocess.check_output(
            ["git", "-C", str(repo), "rev-parse", f"refs/tags/{tag}^{{commit}}"], text=True
        ).strip()
        return repo, commit

    def _git_env(self, repo):
        return dict(
            os.environ,
            PATH=f"{self.bin}:{os.environ['PATH']}",
            GIT_CONFIG_COUNT="1",
            GIT_CONFIG_KEY_0=f"url.file://{repo}.insteadOf",
            GIT_CONFIG_VALUE_0="https://example.invalid/repo.git",
            GIT_ALLOW_PROTOCOL="file",
        )

    def test_git_source_archives_pinned_commit_deterministically(self):
        repo, commit = self._init_git_repo("v1.0.0")
        self.stub(
            "rpmspec",
            f"echo 'Source0: git+https://example.invalid/repo.git?tag=v1.0.0&commit={commit}&prefix=demo-v1.0.0#/demo-1.0.0.tar.gz'\n",
        )
        env = self._git_env(repo)
        r1 = subprocess.run(
            ["bash", str(SCRIPT), "--pin", str(self.spec_dir), str(self.out)],
            env=env, capture_output=True, text=True, check=False,
        )
        self.assertEqual(r1.returncode, 0, r1.stderr)
        manifest_first = (self.spec_dir / "SOURCES/sources.sha256").read_text()

        (self.out / "demo-1.0.0.tar.gz").unlink()
        r2 = subprocess.run(
            ["bash", str(SCRIPT), "--pin", str(self.spec_dir), str(self.out)],
            env=env, capture_output=True, text=True, check=False,
        )
        self.assertEqual(r2.returncode, 0, r2.stderr)
        self.assertEqual((self.spec_dir / "SOURCES/sources.sha256").read_text(), manifest_first)

        (self.out / "demo-1.0.0.tar.gz").unlink()
        r3 = subprocess.run(
            ["bash", str(SCRIPT), str(self.spec_dir), str(self.out)],
            env=env, capture_output=True, text=True, check=False,
        )
        self.assertEqual(r3.returncode, 0, r3.stderr)
        self.assertIn("demo-1.0.0.tar.gz verified", r3.stdout)

    def test_git_source_commit_mismatch_fails(self):
        repo, _commit = self._init_git_repo("v1.0.0")
        wrong = "0" * 40
        self.stub(
            "rpmspec",
            f"echo 'Source0: git+https://example.invalid/repo.git?tag=v1.0.0&commit={wrong}#/demo-1.0.0.tar.gz'\n",
        )
        r = subprocess.run(
            ["bash", str(SCRIPT), "--pin", str(self.spec_dir), str(self.out)],
            env=self._git_env(repo), capture_output=True, text=True, check=False,
        )
        self.assertEqual(r.returncode, 1)
        self.assertIn(f"expected {wrong}", r.stderr)

    def test_git_source_with_pinned_gpg_key_verifies_signed_tag_and_rejects_unsigned(self):
        gpg_home = self.tmp / "gpghome"
        gpg_home.mkdir()
        gpg_home.chmod(0o700)
        self.addCleanup(subprocess.run, ["gpgconf", "--homedir", str(gpg_home), "--kill", "all"], check=False)
        subprocess.run(
            ["gpg", "--homedir", str(gpg_home), "--batch", "--quiet", "--pinentry-mode", "loopback",
             "--passphrase", "", "--quick-gen-key", "Upstream <up@example.invalid>", "ed25519", "sign", "never"],
            check=True,
        )
        pubkey = subprocess.check_output(
            ["gpg", "--homedir", str(gpg_home), "--batch", "--armor", "--export"]
        )
        (self.spec_dir / "SOURCES/upstream-signing-key.asc").write_bytes(pubkey)

        repo_signed, commit_signed = self._init_git_repo("v1.0.0", gpg_home=gpg_home)
        self.stub(
            "rpmspec",
            f"echo 'Source0: git+https://example.invalid/repo.git?tag=v1.0.0&commit={commit_signed}#/demo-1.0.0.tar.gz'\n",
        )
        r_ok = subprocess.run(
            ["bash", str(SCRIPT), "--pin", str(self.spec_dir), str(self.out)],
            env=self._git_env(repo_signed), capture_output=True, text=True, check=False,
        )
        self.assertEqual(r_ok.returncode, 0, r_ok.stderr)

        unsigned_dir = self.tmp / "unsigned"
        unsigned_dir.mkdir()
        repo_unsigned = unsigned_dir / "repo.git"
        git_env = dict(
            os.environ,
            GIT_AUTHOR_NAME="Upstream",
            GIT_AUTHOR_EMAIL="up@example.invalid",
            GIT_COMMITTER_NAME="Upstream",
            GIT_COMMITTER_EMAIL="up@example.invalid",
        )
        subprocess.run(["git", "init", "-q", str(repo_unsigned)], check=True, env=git_env)
        (repo_unsigned / "README").write_text("unsigned\n")
        subprocess.run(["git", "-C", str(repo_unsigned), "add", "README"], check=True, env=git_env)
        subprocess.run(["git", "-C", str(repo_unsigned), "commit", "-q", "-m", "init"], check=True, env=git_env)
        subprocess.run(["git", "-C", str(repo_unsigned), "tag", "v1.0.0"], check=True, env=git_env)
        commit_unsigned = subprocess.check_output(
            ["git", "-C", str(repo_unsigned), "rev-parse", "refs/tags/v1.0.0^{commit}"], text=True
        ).strip()
        self.stub(
            "rpmspec",
            f"echo 'Source0: git+https://example.invalid/repo.git?tag=v1.0.0&commit={commit_unsigned}#/demo-1.0.0.tar.gz'\n",
        )
        r_bad = subprocess.run(
            ["bash", str(SCRIPT), "--pin", str(self.spec_dir), str(self.out)],
            env=self._git_env(repo_unsigned), capture_output=True, text=True, check=False,
        )
        self.assertEqual(r_bad.returncode, 1)
        self.assertIn("PGP tag signature verification failed", r_bad.stderr)


if __name__ == "__main__":
    unittest.main()
