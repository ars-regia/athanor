"""Unit tests of lock.sh resolver sidecars and build-inputs.py independence
(python3 -B -m unittest discover -s forge/specs/azoth/tests -v)."""

import hashlib
import pathlib
import shutil
import subprocess
import tempfile
import unittest

AZOTH = pathlib.Path(__file__).resolve().parents[1]
LOCK_SH = AZOTH / "lock.sh"
BUILD_INPUTS = AZOTH / "build-inputs.py"
DIGEST = "0" * 64


def make_env_fixture(root: pathlib.Path, name: str = "env/pkg") -> pathlib.Path:
    """Create a minimal lock.sh workspace with one ENV/NAME lock and matching sidecar."""
    shutil.copy(LOCK_SH, root / "lock.sh")
    env, pkg = name.split("/")
    (root / env).mkdir(parents=True, exist_ok=True)
    (root / env / "Containerfile").write_text(
        f"FROM registry.fedoraproject.org/fedora:45@sha256:{DIGEST}\n"
    )
    packages = root / env / f"{pkg}.packages"
    packages.write_text("bash\n")
    inputs_hash = hashlib.sha256(packages.read_bytes()).hexdigest()
    (root / env / f"{pkg}.lock").write_text(
        f"# base: registry.fedoraproject.org/fedora:45@sha256:{DIGEST}\n"
        f"# inputs: {inputs_hash}\n"
        f"# key: {'a' * 40}\n"
    )
    fpr = subprocess.run(
        [
            "bash",
            "-c",
            f'set -euo pipefail; HERE={root}; eval "$(sed -n "/^die()/,/^}}/p;/^resolver()/,/^}}/p" {root / "lock.sh"})"; resolver',
        ],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    (root / env / f"{pkg}.lock.resolver").write_text(f"{fpr}\n")
    return root / env / f"{pkg}.lock.resolver"


class LockResolverSidecar(unittest.TestCase):
    def test_repo_locks_pass_check(self):
        r = subprocess.run(["bash", str(LOCK_SH), "check"], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)

    def test_check_passes_when_sidecar_matches(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            make_env_fixture(root)
            r = subprocess.run(
                ["bash", str(root / "lock.sh"), "check"], capture_output=True, text=True
            )
            self.assertEqual(r.returncode, 0, r.stderr)

    def test_check_fails_when_sidecar_differs_and_names_stale_lock(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            sidecar = make_env_fixture(root)
            sidecar.write_text("1" * 64 + "\n")
            r = subprocess.run(
                ["bash", str(root / "lock.sh"), "check"], capture_output=True, text=True
            )
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("env/pkg.lock", r.stderr)

    def test_check_fails_when_sidecar_is_missing_and_names_stale_lock(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            sidecar = make_env_fixture(root)
            sidecar.unlink()
            r = subprocess.run(
                ["bash", str(root / "lock.sh"), "check"], capture_output=True, text=True
            )
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("env/pkg.lock", r.stderr)

    def test_resolver_fingerprint_ignores_non_resolution_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            make_env_fixture(root)
            text = (root / "lock.sh").read_text()
            (root / "lock.sh").write_text(
                text.replace(
                    "    dnf clean all\n",
                    "    # non-resolution comment\n    dnf clean all\n",
                )
            )
            r = subprocess.run(
                ["bash", str(root / "lock.sh"), "check"], capture_output=True, text=True
            )
            self.assertEqual(r.returncode, 0, r.stderr)

    def test_resolver_fingerprint_tracks_resolution_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            make_env_fixture(root)
            text = (root / "lock.sh").read_text()
            (root / "lock.sh").write_text(
                text.replace(
                    "    catch_up \"$work\"\n",
                    "    # resolution changed\n    catch_up \"$work\"\n",
                )
            )
            r = subprocess.run(
                ["bash", str(root / "lock.sh"), "check"], capture_output=True, text=True
            )
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("env/pkg.lock", r.stderr)

    def test_build_inputs_ignores_resolver_sidecars(self):
        with tempfile.TemporaryDirectory() as tmp:
            azoth_copy = pathlib.Path(tmp) / "azoth"
            shutil.copytree(AZOTH, azoth_copy)
            before = subprocess.run(
                ["python3", str(azoth_copy / "build-inputs.py")],
                capture_output=True,
                text=True,
                check=True,
            ).stdout
            (azoth_copy / "builder" / "toolchain.lock.resolver").write_text("f" * 64 + "\n")
            after_edit = subprocess.run(
                ["python3", str(azoth_copy / "build-inputs.py")],
                capture_output=True,
                text=True,
                check=True,
            ).stdout
            self.assertEqual(before, after_edit)
            (azoth_copy / "builder" / "toolchain.lock.resolver").unlink()
            after_delete = subprocess.run(
                ["python3", str(azoth_copy / "build-inputs.py")],
                capture_output=True,
                text=True,
                check=True,
            ).stdout
            self.assertEqual(before, after_delete)


if __name__ == "__main__":
    unittest.main()
