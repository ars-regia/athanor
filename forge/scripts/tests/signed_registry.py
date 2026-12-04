"""A registry whose package images are signed, or not, as a test decides: the stub cosign that
forge tests put on PATH next to a stub skopeo, so that verify_image.sh, retry.sh,
registry_probe.sh and system/tier-digests.sh all run (issue #1176). And Fedora's release
directory of the container images, its checksum file clearsigned by a throwaway key, behind a
copy of keys/upstream whose release anchors point at it (ADR-0153), with no network."""

import hashlib
import io
import json
import os
import shutil
import subprocess
import tarfile
from unittest import mock

# The signer a package image needs: call-dag-compile.yml run on a trusted branch.
WORKFLOWS = "https://github.com/ars-regia/athanor/.github/workflows/"
TRUSTED = WORKFLOWS + "call-dag-compile.yml@refs/heads/iso-v0"
# The signer the builder image needs: call-build-builder.yml run on a trusted branch (issue #1205).
BUILDER_TRUSTED = WORKFLOWS + "call-build-builder.yml@refs/heads/iso-v0"
DIGEST = "sha256:" + "0" * 64
# cosign v3's answers, as system/tier-digests.sh classifies them: the verdict comes from the
# signer file (absent: no signature), a cosign_error file is an outage of the trust root. With
# --key, an upstream image of ADR-0152, the signer file holds the claim's docker-reference, and
# the answer is the claim cosign prints for the digest it verified, or the claims file verbatim.
COSIGN_STUB = r"""#!/usr/bin/env bash
printf '%s\n' "$*" >> "$ANSWER_DIR/cosign.log"
if [[ -f $ANSWER_DIR/cosign_error ]]; then
  echo "Error: getting trusted root: GET https://tuf-repo-cdn.sigstore.dev/timestamp.json: 502 Bad Gateway" >&2
  exit 1
fi
[[ -f $ANSWER_DIR/signer ]] || { echo "Error: no signatures found" >&2; exit 10; }
if [[ $1 == verify && $2 == --key ]]; then
  [[ -f $ANSWER_DIR/claims ]] && { cat "$ANSWER_DIR/claims"; exit 0; }
  ref=${!#}
  printf '[{"critical":{"identity":{"docker-reference":"%s"},"image":{"docker-manifest-digest":"%s"},"type":"cosign container image signature"},"optional":null}]\n' \
    "$(< "$ANSWER_DIR/signer")" "${ref#*@}"
  exit 0
fi
while [[ $# -gt 1 ]]; do
  [[ $1 == --certificate-identity-regexp ]] && regex=$2
  shift
done
identity=$(< "$ANSWER_DIR/signer")
[[ $identity =~ $regex ]] || {
  echo "Error: no matching signatures: failed to verify certificate identity: no matching CertificateIdentity found, last error: expected SAN value to match regex \"$regex\", got \"$identity\"" >&2
  exit 1
}
"""
# What decides which signatures a run trusts: a test must not inherit the CI run's.
TRUST_ENV = ("GITHUB_REF", "GITHUB_BASE_REF", "GITHUB_HEAD_REF", "GITHUB_REPOSITORY", "GITHUB_SERVER_URL",
             "TIER_TRUSTED_REFS", "GITHUB_ACTIONS", "GH_TOKEN", "GITHUB_TOKEN", "GITHUB_REPOSITORY_OWNER")


def stub_cosign(bin_dir):
    """A cosign on PATH that answers from the files of $ANSWER_DIR (COSIGN_STUB)."""
    stub = bin_dir / "cosign"
    stub.write_text(COSIGN_STUB)
    stub.chmod(0o755)


# A registry where every tag names DIGEST, and every call is logged to skopeo.log. A status file other than 0 fails each call with the
# answer file on stderr. The config of DIGEST is labelled with the hash of the last hash tag
# asked, hash-<H> or the builder's bare <H>, as dag_package.sh and publish_builder.sh label a
# build, unless a label file says otherwise ("none": no label).
SKOPEO_STUB = f"""#!/usr/bin/env bash
printf '%s\\n' "$*" >> "$ANSWER_DIR/skopeo.log"
[[ -f $ANSWER_DIR/answer ]] && cat "$ANSWER_DIR/answer" >&2
status=0
[[ -f $ANSWER_DIR/status ]] && status=$(< "$ANSWER_DIR/status")
[[ $status == 0 ]] || exit "$status"
ref=${{!#}}
if [[ " $* " == *" --config "* ]]; then
  label=$(< "$ANSWER_DIR/tag_hash")
  [[ -f $ANSWER_DIR/label ]] && label=$(< "$ANSWER_DIR/label")
  [[ $label == none ]] && labels='{{}}' || labels="{{\\"tier.content.sha256\\": \\"$label\\"}}"
  echo "{{\\"config\\": {{\\"Labels\\": $labels}}}}"
else
  tag=${{ref##*:}}
  [[ $ref != *@* && $tag == hash-* ]] && echo "${{tag#hash-}}" > "$ANSWER_DIR/tag_hash"
  [[ $ref != *@* && $tag =~ ^[0-9a-f]{{64}}$ ]] && echo "$tag" > "$ANSWER_DIR/tag_hash"
  echo {DIGEST}
fi
"""


def stub_skopeo(bin_dir):
    """A skopeo on PATH that answers as SKOPEO_STUB says."""
    stub = bin_dir / "skopeo"
    stub.write_text(SKOPEO_STUB)
    stub.chmod(0o755)


def signed_registry_env(bin_dir, answer_dir):
    """The environment of a script run against the stubs: no trust context of the CI run, one
    attempt per retry."""
    env = {k: v for k, v in os.environ.items() if k not in TRUST_ENV}
    env.update(PATH=f"{bin_dir}:{os.environ['PATH']}", ANSWER_DIR=str(answer_dir), RETRY_ATTEMPTS="1")
    return env


# The release anchor of registry.fedoraproject.org/fedora in keys/upstream/images.toml.
RELEASE_ARCHIVE = "Fedora-Container-Base-Generic-45-1.4.x86_64.oci.tar.xz"
RELEASE_CHECKSUM = "Fedora-Container-45-1.4-x86_64-CHECKSUM"
RELEASE_KEY = "fedora-45-primary.asc"


def gpg(home, *args):
    """gpg on the keyring of HOME, with no passphrase and no prompt."""
    return subprocess.run(
        ["gpg", "--homedir", str(home), "--batch", "--quiet", "--pinentry-mode", "loopback", "--passphrase", "", *args],
        check=True,
        capture_output=True,
    ).stdout


def release_key(test, home):
    """A throwaway signing key in the new directory HOME, its agent stopped when TEST ends; its
    armored public key."""
    home.mkdir(mode=0o700)
    test.addCleanup(subprocess.run, ["gpgconf", "--homedir", str(home), "--kill", "all"], check=True)
    gpg(home, "--quick-gen-key", "Test release <release@example.invalid>", "ed25519", "sign", "never")
    return gpg(home, "--armor", "--export")


def release_anchor(test, root, bump):
    """A copy of bump's keys/upstream in ROOT/upstream whose release anchors name the directory
    ROOT/release and whose Fedora key is a throwaway one; bump reads it for the rest of TEST, and
    fetches nothing outside ROOT/release. The GnuPG home of the key."""
    upstream, release = root / "upstream", root / "release"
    shutil.copytree(bump.UPSTREAM, upstream)
    release.mkdir()
    home = root / "gnupg"
    (upstream / RELEASE_KEY).write_bytes(release_key(test, home))
    text = bump.UPSTREAM_IMAGES.read_text()
    url = "https://dl.fedoraproject.org/pub/fedora/linux/releases/45/Container/x86_64/images/"
    assert url in text, "images.toml: the release directory moved"
    (upstream / "images.toml").write_text(text.replace(url, release.as_uri() + "/"))
    download = bump.download

    def local(url, out):
        assert url.startswith(release.as_uri() + "/"), url
        return download(url, out)

    for name, value in (("UPSTREAM", upstream), ("UPSTREAM_IMAGES", upstream / "images.toml"), ("download", local)):
        patcher = mock.patch.object(bump, name, value)
        patcher.start()
        test.addCleanup(patcher.stop)
    return home


def fedora_release(root, home, manifests=(DIGEST,), claimed=None, duplicate=False, tamper=False, outside=False):
    """In ROOT/release: RELEASE_ARCHIVE, an OCI layout whose index.json names MANIFESTS, and
    RELEASE_CHECKSUM, clearsigned with the key of HOME, that gives the archive's SHA-256 or
    CLAIMED. DUPLICATE: a second line for the archive, with another hash. TAMPER: the signed
    text changed after signing. OUTSIDE: the archive's line only in unsigned text after the
    signature, where a reader of the raw file would find it."""
    release = root / "release"
    index = json.dumps({
        "schemaVersion": 2,
        "manifests": [{"mediaType": "application/vnd.oci.image.manifest.v1+json", "digest": d, "size": 572} for d in manifests],
    }).encode()
    with tarfile.open(release / RELEASE_ARCHIVE, "w:xz") as tar:
        info = tarfile.TarInfo("index.json")
        info.size = len(index)
        tar.addfile(info, io.BytesIO(index))
    sha = claimed or hashlib.sha256((release / RELEASE_ARCHIVE).read_bytes()).hexdigest()
    lines = [f"# {RELEASE_ARCHIVE}: 1 bytes", f"SHA256 ({RELEASE_ARCHIVE}) = {sha}"]
    if duplicate:
        lines.append(f"SHA256 ({RELEASE_ARCHIVE}) = {'f' * 64}")
    tail = [lines.pop(1)] if outside else []
    (root / "payload").write_text("\n".join(lines) + "\n")
    signed = gpg(home, "--clearsign", "--output", "-", str(root / "payload")) + "".join(f"{ln}\n" for ln in tail).encode()
    if tamper:
        signed = signed.replace(b"1 bytes", b"2 bytes")
    (release / RELEASE_CHECKSUM).write_bytes(signed)
