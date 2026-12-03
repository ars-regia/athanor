"""scripts/ci/install-tools.sh: every tool it installs is checked against a pinned digest."""

import os
import re
import pathlib
import subprocess
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "install-tools.sh"
REQUIREMENTS = SCRIPT.parent / "requirements.txt"
BUILD_REQUIREMENTS = SCRIPT.parent / "requirements-build.txt"

# Stands in for python3: `python3 -m venv DIR` makes a DIR/bin/pip that appends its arguments,
# one call per line, to DIR/pip-args.
FAKE_PYTHON = """#!/usr/bin/env bash
[[ $1 == -m && $2 == venv ]] || exit 1
mkdir -p "$3/bin"
printf '#!/usr/bin/env bash\\necho "$*" >> "%s/pip-args"\\n' "$3" > "$3/bin/pip"
chmod +x "$3/bin/pip"
"""

# Writes a payload that cannot match any pinned digest to the -o target.
FAKE_CURL = """#!/usr/bin/env bash
while [[ $# -gt 0 ]]; do
    if [[ $1 == -o ]]; then printf 'not the archive\\n' > "$2"; shift; fi
    shift
done
"""

# Fails the first download with curl's HTTP error status, as GitHub's 504s did on 2026-11-05;
# every call appends a line to $CURL_CALLS.
FLAKY_CURL = """#!/usr/bin/env bash
echo "$*" >> "$CURL_CALLS"
[[ $(wc -l < "$CURL_CALLS") -gt 1 ]] || exit 22
while [[ $# -gt 0 ]]; do
    if [[ $1 == -o ]]; then printf 'not the archive\\n' > "$2"; shift; fi
    shift
done
"""


class ChecksumTest(unittest.TestCase):
    def test_a_mismatching_download_stops_the_install(self):
        with tempfile.TemporaryDirectory() as tmp:
            fake = pathlib.Path(tmp) / "fake"
            fake.mkdir()
            # python3 is faked too, so the pip steps before the download need no network.
            for name, text in (("curl", FAKE_CURL), ("python3", FAKE_PYTHON)):
                (fake / name).write_text(text)
                (fake / name).chmod(0o755)
            out = pathlib.Path(tmp) / "tools"
            env = {**os.environ, "LC_ALL": "C", "PATH": f"{fake}:{os.environ['PATH']}"}
            run = subprocess.run(
                ["bash", str(SCRIPT), str(out)],
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(run.returncode, 0)
            self.assertIn("FAILED", run.stdout + run.stderr)
            self.assertFalse((out / "bin" / "just").exists())

    def test_a_failed_download_is_retried(self):
        with tempfile.TemporaryDirectory() as tmp:
            fake = pathlib.Path(tmp) / "fake"
            fake.mkdir()
            # sleep is faked so retry.sh's 15 s delay costs nothing.
            for name, text in (("curl", FLAKY_CURL), ("python3", FAKE_PYTHON),
                               ("sleep", "#!/usr/bin/env bash\n")):
                (fake / name).write_text(text)
                (fake / name).chmod(0o755)
            calls = pathlib.Path(tmp) / "curl-calls"
            env = {**os.environ, "LC_ALL": "C", "PATH": f"{fake}:{os.environ['PATH']}",
                   "CURL_CALLS": str(calls)}
            run = subprocess.run(
                ["bash", str(SCRIPT), str(pathlib.Path(tmp) / "tools")],
                env=env,
                capture_output=True,
                text=True,
            )
            urls = [line.split()[-1] for line in calls.read_text().splitlines()]
        # The first URL is fetched again after its failure; the payload then fails the digest.
        self.assertEqual(urls[:2], [urls[0]] * 2)
        self.assertIn("retrying", run.stderr)
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("FAILED", run.stdout + run.stderr)

    def test_python_packages_are_installed_by_hash_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            fake = pathlib.Path(tmp) / "fake"
            fake.mkdir()
            for name, text in (("curl", FAKE_CURL), ("python3", FAKE_PYTHON)):
                (fake / name).write_text(text)
                (fake / name).chmod(0o755)
            out = pathlib.Path(tmp) / "tools"
            env = {**os.environ, "LC_ALL": "C", "PATH": f"{fake}:{os.environ['PATH']}"}
            subprocess.run(["bash", str(SCRIPT), str(out)], env=env, capture_output=True)
            calls = [line.split() for line in (out / "pip-args").read_text().splitlines()]
        # The build backend first, from wheels; then the tools, built against it.
        self.assertEqual(len(calls), 2)
        for args, requirements in zip(calls, (BUILD_REQUIREMENTS, REQUIREMENTS)):
            self.assertIn("--require-hashes", args)
            self.assertEqual(args[args.index("-r") + 1], str(requirements))
        self.assertIn("--only-binary=:all:", calls[0])
        self.assertIn("--no-build-isolation", calls[1])

    def test_every_requirement_is_pinned_with_a_hash(self):
        entries = [
            entry
            for path in (REQUIREMENTS, BUILD_REQUIREMENTS)
            for entry in re.split(r"\n(?=\S)", path.read_text().strip())
        ]
        names = set()
        for entry in entries:
            if entry.startswith("#"):
                continue
            with self.subTest(entry=entry.split()[0]):
                self.assertRegex(entry, r"^[A-Za-z0-9._-]+==[^\s\\]+ \\")
                self.assertRegex(entry, r"--hash=sha256:[0-9a-f]{64}")
                names.add(entry.split("==")[0].lower())
        self.assertLessEqual({"pykickstart", "pyyaml", "setuptools"}, names)

    def test_cosign_only_installs_the_pinned_cosign_alone(self):
        pinned = re.search(r"^COSIGN_SHA256=([0-9a-f]{64})$", SCRIPT.read_text(), re.M).group(1)
        for payload, ok in ((b"not cosign\n", False), (b"cosign\n", True)):
            with self.subTest(ok=ok), tempfile.TemporaryDirectory() as tmp:
                fake = pathlib.Path(tmp) / "fake"
                fake.mkdir()
                (fake / "payload").write_bytes(payload)
                (fake / "curl").write_text(
                    '#!/usr/bin/env bash\necho "$*" >> "$CURL_CALLS"\n'
                    'while [[ $# -gt 0 ]]; do [[ $1 == -o ]] && cp "$PAYLOAD" "$2"; shift; done\n'
                )
                (fake / "curl").chmod(0o755)
                # The real cosign is not fetched offline: a fake sha256sum accepts the pinned digest.
                if ok:
                    (fake / "sha256sum").write_text(f'#!/usr/bin/env bash\ngrep -q "^{pinned}  " && echo OK\n')
                    (fake / "sha256sum").chmod(0o755)
                # A python3 that fails if called: the mode makes no virtual environment.
                (fake / "python3").write_text("#!/usr/bin/env bash\nexit 99\n")
                (fake / "python3").chmod(0o755)
                out, calls = pathlib.Path(tmp) / "tools", pathlib.Path(tmp) / "curl-calls"
                env = {**os.environ, "LC_ALL": "C", "PATH": f"{fake}:{os.environ['PATH']}",
                       "CURL_CALLS": str(calls), "PAYLOAD": str(fake / "payload")}
                run = subprocess.run(["bash", str(SCRIPT), "--cosign-only", str(out)], env=env,
                                     capture_output=True, text=True)
                urls = [line.split()[-1] for line in calls.read_text().splitlines()]
                self.assertEqual(len(urls), 1)
                self.assertRegex(urls[0], r"/sigstore/cosign/releases/download/v[\d.]+/cosign-linux-amd64$")
                self.assertEqual(run.returncode == 0, ok, run.stdout + run.stderr)
                self.assertEqual((out / "bin" / "cosign").exists(), ok)
                self.assertEqual(sorted(p.name for p in (out / "bin").iterdir()), ["cosign"] if ok else [])

    def test_the_directory_is_required(self):
        run = subprocess.run(["bash", str(SCRIPT)], capture_output=True, text=True)
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("usage", run.stderr)


if __name__ == "__main__":
    unittest.main()
