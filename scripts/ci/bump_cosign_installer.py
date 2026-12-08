#!/usr/bin/env python3
"""Moves the cosign that install-tools.sh installs to the one a sigstore/cosign-installer commit installs (#705, #1718).

A bump of sigstore/cosign-installer moves the workflows, which then install the cosign that the
new commit's action.yml names as cosign-release's default. COSIGN_INSTALLER, COSIGN_VERSION and
COSIGN_SHA256 in scripts/ci/install-tools.sh must move with it, or test_cosign_attest.py fails:
the attestation check would otherwise run another cosign than the one that signs the releases.

This reads cosign-release's default from the installer's action.yml at COMMIT, takes the digest
of cosign-linux-amd64 from that release's cosign_checksums.txt, downloads the binary and checks
that digest against it, then rewrites the three lines. It changes nothing when any step fails.
It trusts GitHub's TLS for what it fetches and verifies no signature: the version and digest it
writes are reviewed in the pull request like any other pin.

Usage: bump_cosign_installer.py COMMIT
"""

import hashlib
import re
import sys
import urllib.request
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
INSTALL = ROOT / "scripts" / "ci" / "install-tools.sh"
ACTION_URL = (
    "https://raw.githubusercontent.com/sigstore/cosign-installer/{commit}/action.yml"
)
RELEASE_URL = "https://github.com/sigstore/cosign/releases/download/{version}/{name}"
ASSET = "cosign-linux-amd64"


def fetch(url: str) -> bytes:
    with urllib.request.urlopen(url, timeout=300) as response:
        return response.read()


def default_release(action_text: str) -> str:
    """cosign-release's default in the installer's action.yml."""
    inputs = (yaml.safe_load(action_text) or {}).get("inputs") or {}
    version = (inputs.get("cosign-release") or {}).get("default")
    if not isinstance(version, str) or not re.fullmatch(r"v\d+\.\d+\.\d+", version):
        raise RuntimeError(
            f"action.yml: cosign-release has no default of the form vX.Y.Z: {version!r}"
        )
    return version


def asset_digest(checksums_text: str) -> str:
    """The SHA-256 that cosign_checksums.txt gives for cosign-linux-amd64."""
    found = [
        fields[0]
        for fields in (line.split() for line in checksums_text.splitlines())
        if fields[1:] == [ASSET]
    ]
    if len(found) != 1 or not re.fullmatch(r"[0-9a-f]{64}", found[0]):
        raise RuntimeError(
            f"cosign_checksums.txt: expected one SHA-256 for {ASSET}, got {found}"
        )
    return found[0]


def rewrite(text: str, commit: str, version: str, digest: str) -> str:
    for name, value in (
        ("COSIGN_INSTALLER", commit),
        ("COSIGN_VERSION", version),
        ("COSIGN_SHA256", digest),
    ):
        text, count = re.subn(rf"(?m)^{name}=\S+$", f"{name}={value}", text)
        if count != 1:
            raise RuntimeError(
                f"{INSTALL.name}: expected one line {name}=, found {count}"
            )
    return text


def bump(commit: str, fetch=fetch, install: Path = INSTALL) -> bool:
    """Moves install-tools.sh to the cosign of `commit`. Returns whether the file changed."""
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise RuntimeError(f"{commit!r}: not a full 40-character commit")
    version = default_release(fetch(ACTION_URL.format(commit=commit)).decode())
    checksums = fetch(
        RELEASE_URL.format(version=version, name="cosign_checksums.txt")
    ).decode()
    digest = asset_digest(checksums)
    actual = hashlib.sha256(
        fetch(RELEASE_URL.format(version=version, name=ASSET))
    ).hexdigest()
    if actual != digest:
        raise RuntimeError(
            f"{ASSET} {version}: downloaded {actual}, cosign_checksums.txt says {digest}"
        )
    before = install.read_text(encoding="utf-8")
    after = rewrite(before, commit, version, digest)
    if after == before:
        print(
            f"{install.name} already installs cosign {version} for cosign-installer {commit}."
        )
        return False
    install.write_text(after, encoding="utf-8")
    print(
        f"{install.name}: cosign-installer {commit}, cosign {version}, {ASSET} {digest}."
    )
    return True


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    if len(args) != 1:
        print("usage: bump_cosign_installer.py COMMIT", file=sys.stderr)
        return 2
    try:
        bump(args[0])
    except (RuntimeError, OSError, UnicodeDecodeError, yaml.YAMLError) as error:
        print(f"bump_cosign_installer.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
