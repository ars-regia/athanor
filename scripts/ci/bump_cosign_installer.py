#!/usr/bin/env python3
"""Moves the cosign that install-tools.sh installs to the one a sigstore/cosign-installer commit installs (#705, #1718).

A bump of sigstore/cosign-installer moves the workflows, which then install the cosign that the
new commit's action.yml names as cosign-release's default. COSIGN_INSTALLER, COSIGN_VERSION and
COSIGN_SHA256 in scripts/ci/install-tools.sh must move with it, or test_cosign_attest.py fails:
the attestation check would otherwise run another cosign than the one that signs the releases.

This reads cosign-release's default from the installer's action.yml at COMMIT, and the bootstrap
cosign that the same action.yml pins by version and SHA-256: the installer runs that binary after
checking its digest, so the script requires the default to be the bootstrap version, and refuses
a commit where they differ (the installer then verifies another release with a signature, which
this script does not). It requires the bootstrap digest to equal the one of the release's
cosign_checksums.txt and of the downloaded binary, then rewrites the three lines. It changes
nothing when any step fails. The digest it writes is the one the installer commit itself pins;
the commit is trusted as the workflows trust it, and the result is reviewed in the pull request.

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


def bootstrap(action_text: str) -> tuple[str, str]:
    """The bootstrap cosign's version and linux-amd64 SHA-256 that the installer's script pins."""
    found = {}
    for name in ("bootstrap_version", "bootstrap_linux_amd64_sha"):
        values = re.findall(rf"""^\s*{name}=['"]([^'"]+)['"]\s*$""", action_text, re.M)
        if len(values) != 1:
            raise RuntimeError(f"action.yml: expected one {name}=, found {len(values)}")
        found[name] = values[0]
    if not re.fullmatch(r"[0-9a-f]{64}", found["bootstrap_linux_amd64_sha"]):
        raise RuntimeError(
            f"action.yml: bootstrap_linux_amd64_sha is not a SHA-256: {found['bootstrap_linux_amd64_sha']!r}"
        )
    return found["bootstrap_version"], found["bootstrap_linux_amd64_sha"]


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
    action = fetch(ACTION_URL.format(commit=commit)).decode()
    version = default_release(action)
    boot_version, boot_digest = bootstrap(action)
    if boot_version != version:
        raise RuntimeError(
            f"action.yml: cosign-release defaults to {version} but the bootstrap cosign is {boot_version}: "
            "the installer would verify that release by signature, which this script cannot vouch for"
        )
    checksums = fetch(
        RELEASE_URL.format(version=version, name="cosign_checksums.txt")
    ).decode()
    digest = asset_digest(checksums)
    if digest != boot_digest:
        raise RuntimeError(
            f"{ASSET} {version}: cosign_checksums.txt says {digest}, action.yml pins {boot_digest}"
        )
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
