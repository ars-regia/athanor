#!/usr/bin/env python3
"""The bump bot of the Athanor kernel (docs/architecture/doc_kernel_build.md, section 8).

    bump.py check --group kernel|system   prints to stdout a JSON with the current pins, the
                                          new ones and the notes of that group
    bump.py apply --group kernel|system   rewrites the files of that group; prints the PR body
                                          (Markdown) to stdout
    bump.py cosmic-comp check|apply OUT_DIR   the cosmic-comp tracking alone (below), its own
                                          PR; apply writes OUT_DIR/title and OUT_DIR/body.md,
                                          and only when something moved
    bump.py verify                        verifies only the NVIDIA locks at their pins against
                                          the repositories and exits non-zero naming each stale
                                          lock (a version gone is a note); the workflow runs it while a
                                          system bump PR is open, when check and apply do not
    bump.py anchor REPOSITORY             verifies the release anchor of REPOSITORY in
                                          keys/upstream/images.toml (ADR-0153) and prints the
                                          manifest digest its FROM lines must pin: the check of a
                                          hand edit of the anchor or of those FROM lines
    bump.py anchor --changed BASE         when a Containerfile, a Dockerfile or keys/upstream
                                          changed since BASE, every image reference of every
                                          Containerfile and Dockerfile of the tree to a
                                          release-anchored image pins its anchor's verified
                                          digest, else exits non-zero naming each one (pr.yml
                                          runs it on every pull request)

Two groups, one pull request each, because they are verified differently
(docs/architecture/doc_build_ordering.md, O7 and O8):

  kernel   pins.env, the pins table of KERNEL.md, the FROM lines of the kernel's Containerfiles
           (forge/specs/azoth/{builder,boot,nvidia}) and the NVIDIA lock of a branch whose pin
           moves. Kernel Build proves it before azoth:<nvr> exists; System Image Check skips
           the images of a pure pin bump.
  system   the FROM lines of system/Containerfile and the NVIDIA locks the repository
           republished at an unchanged version. System Image Check builds the three images
           against the published kernel and reports the package difference a person reviews.

Kernel pair (spec, section 2): for the X.Y series that both Fedora (stable, F{N} then F{N+1})
and CachyOS (GitHub releases of CachyOS/linux) ship, the highest patch level X.Y.Z present
on both sides. KERNEL_CHANNEL=stable takes the newest common series, lts the longterm
one. Without a pair the kernel stays where it is and a note says so. With the pair, the
head commit of CachyOS/kernel-patches for the series and the commit of
linux-cachyos/config in force at the date of the CachyOS release move as well.
cosmic-comp (forge/specs/cosmic-comp): the newest stable F{N} build on Bodhi against the spec's
Version and fedora_release; a difference rewrites the spec and the archive pin. It runs on its own
(`cosmic-comp-bump.yml`, its own branch and PR, never auto-merged), apart from the kernel bump.
Outside the kernel: the NVIDIA versions (open from the GitHub tags, legacy from RPM Fusion)
within the pinned branch, and the digest of the base image of each group's Containerfiles,
each image listed with its trust anchor in keys/upstream/images.toml and a new digest of a
signed one verified by `cosign verify --key` before it is written (ADR-0152). An image anchored
on a Fedora release (ADR-0153) is never moved: its digest is the release archive's, and only a
hand edit of the list moves it.
The system group verifies the NVIDIA locks in system/nvidia/locks against the repository
metadata and regenerates a lock whose packages the repository republished; the kernel group
regenerates the lock of a pin it moves. A ref pinned in both groups may sit at two digests
between the merges of the two pull requests: the groups build separately. The kernel hash manifests are not here: `build.sh --stage manifest` and `nvidia.sh manifest` write
them. Standard library only: it runs on the GitHub runner with nothing installed but the cosign
of scripts/ci/install-tools.sh, which a new digest of a signed base image needs, and the gpgv
of the runner, which a release anchor needs.
"""

import base64
import datetime
import hashlib
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import urllib.parse
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "scripts" / "ci"))
import release_class  # noqa: E402

HERE = Path(__file__).resolve().parent
PINS = HERE / "pins.env"
# The Containerfiles of each group (docs/architecture/doc_system_image.md, S1): every FROM
# pinned by digest moves with the bump of its group.
GROUP_CONTAINERFILES = {
    "kernel": [HERE / d / "Containerfile" for d in ("builder", "boot", "nvidia")],
    "system": [HERE.parents[2] / "system" / "Containerfile"],
}
NVIDIA_LOCK = HERE.parents[2] / "system" / "nvidia" / "lock.py"
TOOLKIT_LOCK = NVIDIA_LOCK.parent / "locks" / "container-toolkit.lock"
LOCK_NOT_PUBLISHED = 3  # lock.py's exit code for a version the repository does not publish
LOCK_STALE = 4  # lock.py verify: the repository publishes the version with other files or checksums
KERNEL_MD = HERE / "KERNEL.md"
COSMIC_COMP_DIR = HERE.parents[0] / "cosmic-comp"
COSMIC_COMP_SPEC = COSMIC_COMP_DIR / "cosmic-comp.spec"
SYSTEM_CONTAINERFILE = HERE.parents[2] / "system" / "Containerfile"
# The upstream images the bot may pin, each with its trust anchor (ADR-0152).
UPSTREAM = HERE / "keys" / "upstream"
UPSTREAM_IMAGES = UPSTREAM / "images.toml"
COSIGN_TIMEOUT = 120  # seconds: a hung registry or transparency log is a failure, not a wait
RELEASE_TIMEOUT = 120  # seconds without a byte from the release mirror, or for gpgv
# The fields of an image anchored on a Fedora release (ADR-0153): the pinned key file, the
# release directory, the clearsigned checksum file in it and the exact archive name.
RELEASE_ANCHOR = {"key", "release", "checksum", "archive"}
# The kinds of problem upstream_problem reports: the list does not admit the image, a claim names
# another repository (both a matter of policy), or the signature could not be shown to verify.
LISTING, REFERENCE, SIGNATURE = "listing", "reference", "signature"
RELEASE_CLASS = "## Release class"  # kernel-bump.yml greps this line: no auto-merge
LTS_SERIES = "6.18"  # KERNEL_CHANNEL=lts: the longterm Fedora and CachyOS maintain
KERNEL_RELEASES = "https://www.kernel.org/releases.json"
BODHI = "https://bodhi.fedoraproject.org/updates/"
NVR_RE = re.compile(r"^kernel-(\d+\.\d+\.\d+)-(\d+)\.fc(\d+)$")
CACHY_TAG_RE = re.compile(r"^cachyos-(\d+\.\d+\.\d+)-(\d+)$")
FROM_RE = re.compile(r"^FROM (\S+?):(\S+?)@(sha256:[0-9a-f]{64})(?: AS \S+)?$", re.M)
# A build-file instruction, and a variable of it: $NAME, ${NAME} or ${NAME:-default}.
INSTRUCTION = re.compile(r"\s*([A-Za-z]+)\s+(.*)")
VARIABLE = re.compile(r"\$(?:\{([A-Za-z_]\w*)(?::-([^}]*))?\}|([A-Za-z_]\w*))")
MANIFEST_ACCEPT = ", ".join(
    [
        "application/vnd.oci.image.index.v1+json",
        "application/vnd.docker.distribution.manifest.list.v2+json",
        "application/vnd.oci.image.manifest.v1+json",
        "application/vnd.docker.distribution.manifest.v2+json",
    ]
)


def fedora_version(containerfile=None):
    """N of `ARG FEDORA_VERSION=N` in system/Containerfile, the line build-image.sh reads: the
    release every Fedora-derived pin follows. A missing or malformed line is an error, never a default."""
    path = containerfile or SYSTEM_CONTAINERFILE
    m = re.search(r"^ARG FEDORA_VERSION=(\d+)$", path.read_text(), re.M)
    if not m:
        sys.exit(f"{path}: no `ARG FEDORA_VERSION=<major>` line")
    return int(m.group(1))


def fedora_of(nvr):
    """N of the `.fcN` dist tag of a kernel NVR (`7.2.11-300.fc45` -> 45)."""
    m = re.search(r"-\d+\.fc(\d+)", nvr)
    if not m:
        sys.exit(f"kernel: {nvr} names no Fedora release (.fcN)")
    return int(m.group(1))


def fedora_releases(pinned_nvr):
    """The kernel's (F{N}, F{N+1}), in order of preference for the same patch level. N is the
    newer of FEDORA_VERSION and the release of the pinned FEDORA_KERNEL_NVR: the kernel source
    may run ahead of the image (an fc45 kernel on an F43 image) and never moves back."""
    n = max(fedora_version(), fedora_of(pinned_nvr))
    return (f"F{n}", f"F{n + 1}")


def cosmic_comp_re():
    return re.compile(rf"^cosmic-comp-(\d+\.\d+\.\d+)-(\d+)\.fc{fedora_version()}$")


def vtuple(version):
    return tuple(int(x) for x in version.split("."))


def series(version):
    return ".".join(version.split(".")[:2])


def http(url, headers=None, method="GET"):
    req = urllib.request.Request(url, headers=headers or {}, method=method)
    with urllib.request.urlopen(req, timeout=60) as resp:
        return resp.headers, resp.read()


def gh(url):
    """One request to the GitHub API, with the job token when present (60/hour without)."""
    headers = {"Accept": "application/vnd.github+json"}
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    if token:
        headers["Authorization"] = f"Bearer {token}"
    head, body = http(url, headers)
    return head, json.loads(body)


def github(endpoint, **params):
    """The items of a list endpoint, page after page."""
    url = f"https://api.github.com/{endpoint}?{urllib.parse.urlencode(params)}"
    while url:
        head, items = gh(url)
        yield from items
        link = head.get("Link", "")
        url = next(
            (m.group(1) for m in re.finditer(r'<([^>]+)>; rel="next"', link)), None
        )


def read_pins():
    return dict(re.findall(r"^(\w+)=(.*)$", PINS.read_text(), re.M))


# --- kernel -----------------------------------------------------------------------


def fedora_kernels(pinned_nvr):
    """{patch level: NVR} of the stable kernel builds; F{N} before F{N+1} for the same version."""
    found = {}
    for release in fedora_releases(pinned_nvr):
        page, pages = 1, 1
        while page <= pages:
            query = {
                "packages": "kernel",
                "releases": release,
                "status": "stable",
                "rows_per_page": 100,
                "page": page,
            }
            data = json.loads(http(f"{BODHI}?{urllib.parse.urlencode(query)}")[1])
            pages, page = data["pages"], page + 1
            for update in data["updates"]:
                for build in update["builds"]:
                    m = NVR_RE.match(build["nvr"])
                    if not m:
                        continue
                    version, rel, fc = m.groups()
                    if version not in found or (
                        found[version][0] == release and int(rel) > found[version][1]
                    ):
                        found[version] = (release, int(rel), f"{version}-{rel}.fc{fc}")
    return {v: nvr for v, (_, _, nvr) in found.items()}


def cachyos_releases():
    """{patch level: (tag, published_at)} of the latest CachyOS/linux release per version."""
    found = {}
    for rel in github("repos/CachyOS/linux/releases", per_page=100):
        m = CACHY_TAG_RE.match(rel["tag_name"])
        if not m or rel["draft"] or rel["prerelease"]:
            continue
        version, n = m.group(1), int(m.group(2))
        if version not in found or n > found[version][0]:
            found[version] = (n, rel["tag_name"], rel["published_at"])
    return {v: (tag, at) for v, (_, tag, at) in found.items()}


def kernel_pair(pins, notes):
    """(version, Fedora NVR, CachyOS tag, release date) of the chosen pair, or None."""
    fedora, cachy = fedora_kernels(pins["FEDORA_KERNEL_NVR"]), cachyos_releases()
    common = sorted(set(fedora) & set(cachy), key=vtuple)
    if pins["KERNEL_CHANNEL"] == "lts":
        common = [v for v in common if series(v) == LTS_SERIES]
    elif pins["KERNEL_CHANNEL"] != "stable":
        sys.exit(f"KERNEL_CHANNEL={pins['KERNEL_CHANNEL']}: expected stable or lts")
    newest_fedora, newest_cachy = max(fedora, key=vtuple), max(cachy, key=vtuple)
    if not common:
        notes.append(
            f"kernel: no Fedora/CachyOS pair (Fedora {newest_fedora}, CachyOS {newest_cachy}); the kernel stays at {pins['FEDORA_KERNEL_NVR']}"
        )
        return None
    version = common[-1]
    if vtuple(newest_fedora) > vtuple(version) or vtuple(newest_cachy) > vtuple(
        version
    ):
        notes.append(
            f"kernel: the highest pair is {version} (Fedora {fedora[version]}, CachyOS {cachy[version][0]}); "
            f"beyond it, unpaired: Fedora {newest_fedora}, CachyOS {newest_cachy}"
        )
    return version, fedora[version], cachy[version][0], cachy[version][1]


def maintained_series():
    """The X.Y series kernel.org still maintains: stable and longterm entries not marked EOL."""
    releases = json.loads(http(KERNEL_RELEASES)[1])["releases"]
    return {
        series(r["version"])
        for r in releases
        if r["moniker"] in ("stable", "longterm") and not r["iseol"]
    }


def head_commit(repo, path, until=None):
    params = {"path": path, "per_page": 1}
    if until:
        params["until"] = until
    return next(github(f"repos/{repo}/commits", **params))["sha"]


# --- cosmic-comp --------------------------------------------------------------------------


def cosmic_comp_nvrs():
    """The Bodhi answer for the stable F{N} builds of cosmic-comp."""
    query = {"packages": "cosmic-comp", "releases": f"F{fedora_version()}", "status": "stable", "rows_per_page": 100}
    return json.loads(http(f"{BODHI}?{urllib.parse.urlencode(query)}")[1])


def cosmic_comp_newest(data):
    """The newest `version-release.fc{N}` among the builds of a Bodhi answer."""
    n, regex, found = fedora_version(), cosmic_comp_re(), []
    for update in data["updates"]:
        for build in update["builds"]:
            m = regex.match(build["nvr"])
            if m:
                found.append((vtuple(m.group(1)), int(m.group(2)), f"{m.group(1)}-{m.group(2)}.fc{n}"))
    if not found:
        sys.exit(f"cosmic-comp: Bodhi lists no stable F{n} build")
    return max(found)[2]


def cosmic_comp_pin(spec):
    """`version-release.fc{N}` of the spec: Fedora's build it is made from."""
    version = re.search(r"^Version:\s*(\S+)$", spec, re.M)
    release = re.search(r"^%global fedora_release (\S+)$", spec, re.M)
    if not version or not release:
        sys.exit("cosmic-comp.spec: Version or fedora_release not found")
    return f"{version.group(1)}-{release.group(1)}"


def cosmic_comp_spec(spec, nvr, commit, day=None):
    """The spec rewritten for Fedora's build NVR: the Athanor suffix starts again at 1, and the
    changelog gains an entry for the new release."""
    version, release = cosmic_comp_re().match(f"cosmic-comp-{nvr}").groups()
    day = day or datetime.date.today()
    entry = f"* {day:%a %b %d %Y} Athanor Forge <forge@athanor.os> - {nvr}.athanor1\n- Fedora's cosmic-comp {nvr}.\n\n"
    for pattern, value in (
        (r"^(Version:\s*).*$", rf"\g<1>{version}"),
        (r"^(%global fedora_release ).*$", rf"\g<1>{release}.fc{fedora_version()}"),
        (r"^(Release:\s*%\{fedora_release\}\.athanor).*$", r"\g<1>1"),
        (r"^(%global commit ).*$", rf"\g<1>{commit}"),
        (r"^%changelog\n", lambda m: m.group(0) + entry),
    ):
        spec, n = re.subn(pattern, value, spec, flags=re.M)
        if n != 1:
            sys.exit(f"cosmic-comp.spec: {pattern} found {n} times")
    return spec


def cosmic_comp_move():
    """{"old", "new"} when Bodhi's newest stable F{N} build differs from the spec's, else None."""
    old = cosmic_comp_pin(COSMIC_COMP_SPEC.read_text())
    new = cosmic_comp_newest(cosmic_comp_nvrs())
    return {"old": old, "new": new} if new != old else None


def apply_cosmic_comp(move):
    """Rewrites the spec and the pin of its archive. The patch is not touched: the DAG build
    (%autosetup -p1) fails when it no longer applies, and a reviewer decides if upstream has it."""
    version = move["new"].split("-")[0]
    tag = github_commit(f"epoch-{version}")
    COSMIC_COMP_SPEC.write_text(cosmic_comp_spec(COSMIC_COMP_SPEC.read_text(), move["new"], tag["sha"]), newline="\n")
    archive = http(f"https://github.com/pop-os/cosmic-comp/archive/epoch-{version}/cosmic-comp-{version}.tar.gz")[1]
    (COSMIC_COMP_DIR / "SOURCES" / "sources.sha256").write_text(f"{hashlib.sha256(archive).hexdigest()}  cosmic-comp-{version}.tar.gz\n", newline="\n")


def github_commit(ref):
    return gh(f"https://api.github.com/repos/pop-os/cosmic-comp/commits/{ref}")[1]


# --- NVIDIA and base image -----------------------------------------------------------


def nvidia_open(current):
    """Highest (tag, commit) of NVIDIA/open-gpu-kernel-modules in the pinned (major) branch."""
    major = current.split(".")[0]
    tags = [
        t["name"]
        for t in github("repos/NVIDIA/open-gpu-kernel-modules/tags", per_page=100)
    ]
    best = max(
        (t for t in tags if re.fullmatch(rf"{major}\.\d+(\.\d+)?", t)), key=vtuple
    )
    # The commits endpoint dereferences an annotated tag too: it is the commit nvidia.sh verifies.
    return best, gh(
        f"https://api.github.com/repos/NVIDIA/open-gpu-kernel-modules/commits/{best}"
    )[1]["sha"]


def nvidia_legacy(current):
    """The highest version of the pinned (major) branch that RPM Fusion publishes: the image
    installs its packages, so NVIDIA's download index is not the source."""
    return lock_py("latest", "legacy", "--major", current.split(".")[0]).stdout.strip()


def toolkit_version(lock=TOOLKIT_LOCK):
    """The locked version of NVIDIA's container toolkit: not a kernel input, so its lock is its
    only pin (doc_system_image.md, S7)."""
    for line in lock.read_text().splitlines():
        if line.startswith("# version "):
            return line.split(" ", 2)[2]
    sys.exit(f"{lock}: no version line")


def nvidia_toolkit(current):
    """The highest version of the locked major that NVIDIA's container toolkit repository publishes."""
    return lock_py("latest", "container-toolkit", "--major", current.split(".")[0]).stdout.strip()


def lock_py(*args, allowed=(0,)):
    """Run system/nvidia/lock.py; an exit code outside `allowed` aborts the bot with its stderr."""
    done = subprocess.run([sys.executable, "-B", str(NVIDIA_LOCK), *args], capture_output=True, text=True)
    if done.returncode not in allowed:
        sys.exit(f"lock.py {' '.join(args)}: exit {done.returncode}\n{done.stderr.strip()}")
    return done


def lock_check(branch, version):
    """True when the branch's driver repository publishes every locked package at version."""
    return lock_py("check", branch, "--version", version, allowed=(0, LOCK_NOT_PUBLISHED)).returncode == 0


def lock_verify(branch, version):
    """"ok", "stale" (the repository publishes version with other files or checksums) or "gone"."""
    code = lock_py("verify", branch, "--version", version, allowed=(0, LOCK_NOT_PUBLISHED, LOCK_STALE)).returncode
    return {0: "ok", LOCK_NOT_PUBLISHED: "gone", LOCK_STALE: "stale"}[code]


def packaged_or_current(branch, candidate, current, notes, check=lock_check):
    """The candidate NVIDIA version if its driver packages exist (doc_system_image.md, S7), else the current pin."""
    if candidate == current or check(branch, candidate):
        return candidate
    notes.append(f"NVIDIA {branch} {candidate} is tagged upstream but its driver packages are not published yet: the pin stays at {current}")
    return current


def nvidia_pin(branch, candidate, current, notes, check=lock_check):
    """The version the bot pins for one NVIDIA branch (doc_system_image.md, S7): a
    newer candidate the repository packages, else the current pin. A moved pin regenerates
    its lock in the same pull request."""
    if vtuple(candidate) > vtuple(current):
        return packaged_or_current(branch, candidate, current, notes, check)
    return current


def nvidia_relock(branch, current, notes, verify=lock_verify):
    """True when the system group regenerates the lock of one NVIDIA branch at its current pin.

    The lock is verified against the repository metadata on every run: a new release or new
    checksums of the same version regenerate it. A version the repository dropped is only a
    note: image builds take the locked packages from the mirror, the mirror step that follows
    in the same job fails when neither the mirror nor the repository has a file, and moving a driver pin is the kernel
    group's job, so it never holds back the system base."""
    state = verify(branch, current)
    if state == "gone":
        notes.append(gone_note(branch, current))
    if state == "stale":
        notes.append(f"NVIDIA {branch} {current}: the repository republished the locked packages, the lock is regenerated")
    return state == "stale"


def gone_note(branch, version):
    return f"NVIDIA {branch} {version}: the repository no longer publishes it; image builds take the locked packages from the mirror (mirror.sh fails when neither the mirror nor the repository has a file), and the bot follows only the pinned major: a move to a new major is a person's change to the pin"


def lock_problems(pins, toolkit, notes, verify=lock_verify):
    """One line per NVIDIA lock that must be regenerated at the pinned version; a version the
    repository dropped goes to notes (nvidia_relock). `toolkit` is the container toolkit's
    version, which has no pin outside its lock."""
    problems = []
    for branch, version in (("open", pins["NVIDIA_OPEN_VERSION"]), ("legacy", pins["NVIDIA_LEGACY_VERSION"]), ("container-toolkit", toolkit)):
        state = verify(branch, version)
        if state == "stale":
            problems.append(f"NVIDIA {branch} {version}: the repository republished the locked packages, the lock must be regenerated")
        elif state == "gone":
            notes.append(gone_note(branch, version))
    return problems


def image_digest(image, tag):
    """The digest that `podman pull image:tag` resolves: the one of the tag's manifest (index)."""
    registry, _, name = image.partition("/")
    head, _ = http(
        f"https://{registry}/v2/{name}/manifests/{tag}",
        {"Accept": MANIFEST_ACCEPT},
        method="HEAD",
    )
    digest = head.get("Docker-Content-Digest", "")
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
        sys.exit(f"{image}:{tag}: digest missing from the registry response")
    return digest


def base_images(containerfiles):
    """{"image:tag": pinned digest} from the FROM lines of one group's Containerfiles. One ref
    pinned at two digests within a group is an error: apply rewrites only the old digest it
    knows about. Across groups it is not: each group moves its own copy of the ref."""
    found = {}
    for cf in containerfiles:
        for m in FROM_RE.finditer(cf.read_text()):
            found.setdefault(f"{m.group(1)}:{m.group(2)}", {}).setdefault(m.group(3), []).append(str(cf))
    conflicts = [
        ref + " at " + ", ".join(f"{digest} ({' '.join(files)})" for digest, files in digests.items())
        for ref, digests in found.items()
        if len(digests) > 1
    ]
    if conflicts:
        sys.exit(f"base images pinned at more than one digest: {'; '.join(conflicts)}")
    return {ref: next(iter(digests)) for ref, digests in found.items()}


def upstream_entry(repo):
    """REPO's entry in UPSTREAM_IMAGES, None when it is not listed."""
    with open(UPSTREAM_IMAGES, "rb") as f:
        return tomllib.load(f).get(repo)


def is_release(entry):
    """ENTRY is a release anchor (ADR-0153): exactly its fields, every one a string, the key a
    file name in UPSTREAM."""
    return (
        isinstance(entry, dict)
        and set(entry) == RELEASE_ANCHOR
        and all(isinstance(v, str) and v for v in entry.values())
        and "/" not in entry["key"]
    )


def dearmor(text):
    """The binary OpenPGP packets of an ASCII-armored key: what gpgv takes as a keyring."""
    body = text.split("-----BEGIN PGP PUBLIC KEY BLOCK-----", 1)[1].split("-----END PGP PUBLIC KEY BLOCK-----", 1)[0]
    lines = body.strip().split("\n\n", 1)[-1].splitlines()  # past the armor headers, if any
    return base64.b64decode("".join(ln.strip() for ln in lines if not re.fullmatch(r"=[A-Za-z0-9+/]{4}", ln.strip())), validate=True)


def download(url, out, attempts=3):
    """URL into the file OUT; the SHA-256 of what was written. A body shorter or longer than its
    Content-Length is fetched again, ATTEMPTS times in all, then an OSError: a mirror that cuts a
    transfer short is an outage, not a wrong archive. The hash, not the length, is the check."""
    for _ in range(attempts):
        sha, size = hashlib.sha256(), 0
        with urllib.request.urlopen(url, timeout=RELEASE_TIMEOUT) as r, open(out, "wb") as f:
            length = r.headers.get("Content-Length")
            while chunk := r.read(1 << 20):
                sha.update(chunk)
                size += len(chunk)
                f.write(chunk)
        if length is None or int(length) == size:
            return sha.hexdigest()
    raise OSError(f"{url}: {size} of {length} bytes received, {attempts} times")


def release_digest(entry):
    """The manifest digest of the Fedora release container ENTRY anchors, by the chain of
    ADR-0153, decision 1; ValueError with the reason when a link does not hold. The checksum file
    verifies with gpgv against a keyring that holds only the pinned key, and the archive's
    SHA-256 is read from the payload gpgv writes out of that same download, never from the
    clearsigned text. The payload names the archive on exactly one line; the archive hashes to
    it; its index.json names exactly one manifest."""
    archive = entry["archive"]
    try:
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "home").mkdir(mode=0o700)
            keyring, checksum, payload = tmp / "keyring.gpg", tmp / "CHECKSUM", tmp / "payload"
            keyring.write_bytes(dearmor((UPSTREAM / entry["key"]).read_text()))
            download(entry["release"] + entry["checksum"], checksum)
            try:
                done = subprocess.run(
                    ["gpgv", "--homedir", str(tmp / "home"), "--keyring", str(keyring), "--output", str(payload), str(checksum)],
                    capture_output=True,
                    text=True,
                    timeout=RELEASE_TIMEOUT,
                )
            except (OSError, subprocess.TimeoutExpired) as error:
                raise ValueError(f"gpgv could not run: {error}") from error
            if done.returncode != 0:
                raise ValueError(f"{entry['checksum']} does not verify against {entry['key']}: {done.stderr.strip()}")
            lines = [ln for ln in payload.read_text().splitlines() if f"({archive})" in ln]
            if len(lines) != 1:
                raise ValueError(f"{entry['checksum']} names {archive} on {len(lines)} lines, not one")
            m = re.fullmatch(rf"SHA256 \({re.escape(archive)}\) = ([0-9a-f]{{64}})", lines[0])
            if not m:
                raise ValueError(f"{entry['checksum']}: not a SHA256 line: {lines[0]!r}")
            got = download(entry["release"] + archive, tmp / "archive")
            if got != m.group(1):
                raise ValueError(f"{archive} hashes to {got}, {entry['checksum']} says {m.group(1)}")
            with tarfile.open(tmp / "archive", "r:xz") as tar:
                index = json.load(tar.extractfile("index.json"))
    except (OSError, KeyError, tarfile.TarError) as error:
        raise ValueError(f"{archive}: {error}") from error
    manifests = index.get("manifests") if isinstance(index, dict) else None
    if not isinstance(manifests, list) or len(manifests) != 1:
        raise ValueError(f"{archive}: index.json names {len(manifests) if isinstance(manifests, list) else 'no list of'} manifests, not one")
    digest = manifests[0].get("digest") if isinstance(manifests[0], dict) else None
    if not isinstance(digest, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
        raise ValueError(f"{archive}: index.json's manifest has no sha256 digest")
    return digest


def anchored_digest(repo):
    """The verified digest of REPO's release anchor; exits naming the image and the reason."""
    entry = upstream_entry(repo)
    if not is_release(entry):
        sys.exit(f"{repo}: no release anchor in {UPSTREAM_IMAGES.name}")
    try:
        return release_digest(entry)
    except ValueError as error:
        sys.exit(f"{repo}: the release anchor does not verify: {error}")


def is_build_file(name):
    """NAME is a Containerfile or a Dockerfile, whatever its case: `Containerfile`,
    `Containerfile.<x>` or `<x>.containerfile`."""
    return re.fullmatch(r"(?:containerfile|dockerfile)(?:\..+)?|.+\.(?:containerfile|dockerfile)", Path(name).name.lower()) is not None


def is_build_arg_source(name):
    """NAME is a shell script or a GitHub workflow that may pass `--build-arg` to a build."""
    p = Path(name)
    return p.suffix == ".sh" or (p.parts[:2] == (".github", "workflows") and p.suffix in (".yml", ".yaml"))


# Scripts whose `--build-arg` sets a bare `FROM` variable dynamically for an internal image,
# never Fedora (#1767). The list only shrinks.
BUILD_ARG_ALLOWED = {
    ("system/build-image.sh", "SYSTEM_IMAGE"): "64-hex local image ID validated in the script, never a registry image",
    ("forge/test/shell/rig.sh", "RIG_BASE"): "internal athanor-shell-rig image pinned by rig-image.digest",
    ("scripts/devvm/acceptance/images.sh", "BASE"): "devvm acceptance test image (ACC_BASE), not Fedora",
}
BUILD_ARG = re.compile(
    r"""--build-arg["']?(?:\s+|=)(?:"([A-Za-z_]\w*)=([^"]*)"|'([A-Za-z_]\w*)=([^']*)'|([A-Za-z_]\w*)=([^\s"'\\]+))"""
)


def _instructions(text):
    """Yield `(word, words)` for each Containerfile instruction after stripping `#` comments,
    joining line continuations, and unwrapping `ONBUILD`."""
    text = "\n".join(ln for ln in text.splitlines() if not ln.lstrip().startswith("#"))
    for line in re.sub(r"\\[ \t]*\r?\n", " ", text).splitlines():
        m = INSTRUCTION.match(line)
        if not m:
            continue
        word, words = m.group(1).upper(), m.group(2).split()
        if word == "ONBUILD" and words:
            word, words = words[0].upper(), words[1:]
        yield word, words


def _substitute(word, args):
    def value(m):
        name = m.group(1) or m.group(3)
        if args.get(name) is not None:
            return args[name]
        return m.group(2) if m.group(2) is not None else m.group(0)
    return VARIABLE.sub(value, word).strip("\"'").lower()


def from_variables(text):
    """Variable names appearing in the image-name component of a `FROM` instruction in TEXT
    that does not resolve to an earlier stage."""
    args, stages, found = {}, {"scratch"}, set()
    for word, words in _instructions(text):
        if word == "ARG":
            for name, eq, default in (w.partition("=") for w in words):
                args[name] = _substitute(default, args) if eq else args.get(name)
        elif word == "FROM":
            words = [w for w in words if not w.startswith("--")]
            if not words:
                continue
            bare = re.fullmatch(r"\$\{[A-Za-z_]\w*\}|\$[A-Za-z_]\w*", words[0])
            if bare or _substitute(words[0], args) not in stages:
                name = words[0].rsplit("/", 1)[-1].partition("@")[0].partition(":")[0]
                for m in VARIABLE.finditer(name):
                    found.add(m.group(1) or m.group(3))
            if len(words) == 3 and words[1].upper() == "AS":
                stages.add(words[2].lower())
    return found


def build_arg_references(text, from_vars):
    """Yield `(var, value)` for every `--build-arg` in TEXT whose variable is in FROM_VARS,
    ignoring `#` comment lines."""
    if not from_vars:
        return
    stripped = "\n".join(ln for ln in text.splitlines() if not ln.lstrip().startswith("#"))
    for m in BUILD_ARG.finditer(stripped):
        var = m.group(1) or m.group(3) or m.group(5)
        val = m.group(2) if m.group(1) is not None else (m.group(4) if m.group(3) is not None else m.group(6))
        if var in from_vars:
            yield var, val


def image_references(text):
    """Every image a build file pulls, lowercase: the image of each FROM that is not an earlier
    stage or scratch, of each COPY or ADD --from= and of each RUN --mount=...,from=, after line
    continuations are joined and the ARG defaults declared above it are substituted. A variable
    with no default is left as it is, for the caller to refuse, except a FROM that is exactly one
    such variable, `${VAR}` or `$VAR` (the maintainer's decision of 2026-12-04): its image is the
    build script's to give, such as an image ID of an earlier build, and no text of the file
    can name fedora in it. A variable inside a name, or one whose default names an image, is
    still read. Limit kept: a --build-arg overrides a FROM variable, default or none, and nothing
    here reads what a build script passes: system/build-image.sh passes SYSTEM_IMAGE, the image
    ID of the system stage it built; forge/test/shell/rig.sh passes RIG_BASE, the published rig
    at the digest of rig-image.digest; scripts/devvm/acceptance/images.sh passes BASE, the
    system image under test. Comment lines go first, as the builder drops them even inside a
    continuation, and an ONBUILD instruction is read as the one it carries."""
    args, stages, found = {}, {"scratch"}, []

    def image(word):
        word = _substitute(word, args)
        if word not in stages and not word.isdigit():
            found.append(word)

    for word, words in _instructions(text):
        if word == "ARG":
            for name, eq, default in (w.partition("=") for w in words):
                args[name] = _substitute(default, args) if eq else args.get(name)
        elif word == "FROM":
            words = [w for w in words if not w.startswith("--")]
            bare = words and re.fullmatch(r"\$\{[A-Za-z_]\w*\}|\$[A-Za-z_]\w*", words[0])
            if words and not (bare and "$" in _substitute(words[0], args)):
                image(words[0])
            if len(words) == 3 and words[1].upper() == "AS":
                stages.add(words[2].lower())
        for w in words:
            if w.lower().startswith("--from=") and word in ("COPY", "ADD"):
                image(w.split("=", 1)[1])
            if w.lower().startswith("--mount=") and word == "RUN":
                for option in w.split("=", 1)[1].split(","):
                    key, _, val = option.partition("=")
                    if key.lower() == "from":
                        image(val)
    return found


def _ref_problem(path, ref, anchors, names, anchored):
    """One problem string when REF may be a release-anchored image and does not pin the digest
    its anchor verifies to (ADR-0153), or None."""
    image, _, digest = ref.partition("@")
    repo = re.sub(r":[^/:]*$", "", image)
    name = repo.rsplit("/", 1)[-1]
    if "$" in name:
        return f"{path}: {ref}: the image's name is a variable with no default, so it may be an anchored image (ADR-0153)"
    if repo in anchors:
        if repo not in anchored:
            anchored[repo] = anchored_digest(repo)
        if digest != anchored[repo]:
            return f"{path}: {ref}: {repo} is admitted only at {anchored[repo]} (ADR-0153)"
    elif name in names:
        return f"{path}: {ref}: {name} is admitted only from {', '.join(r for r in anchors if r.endswith('/' + name))} (ADR-0153)"
    return None


def anchor_problems(build_files, script_files=(), root=None):
    """One line per image reference in BUILD_FILES (and `--build-arg` in SCRIPT_FILES setting a
    `FROM` variable) that may be a release-anchored image and does not pin the digest its anchor
    verifies to (ADR-0153): an anchored repository at another digest or none, a repository named
    like an anchored one (fedora, fedora-minimal) under a registry the list does not anchor, a
    reference whose name a variable with no default leaves unresolved, and a `--build-arg` for a
    `FROM` variable whose value cannot be resolved statically or is not anchored (#1767). Each
    anchor is verified once; a chain that does not hold exits naming the image and the reason
    (anchored_digest)."""
    with open(UPSTREAM_IMAGES, "rb") as f:
        anchors = [repo for repo, entry in tomllib.load(f).items() if is_release(entry)]
    names = {repo.rsplit("/", 1)[1] for repo in anchors}
    problems, anchored = [], {}
    from_vars = set()
    for path in build_files:
        text = Path(path).read_text()
        from_vars.update(from_variables(text))
        for ref in image_references(text):
            problem = _ref_problem(path, ref, anchors, names, anchored)
            if problem:
                problems.append(problem)
    base_root = Path(root) if root is not None else HERE.parents[2]
    for path in script_files:
        p = Path(path)
        try:
            rel = p.relative_to(base_root).as_posix()
        except ValueError:
            rel = p.as_posix()
        for var, val in build_arg_references(p.read_text(), from_vars):
            if (rel, var) in BUILD_ARG_ALLOWED:
                continue
            if "$" in val or "`" in val:
                problems.append(f"{path}: --build-arg {var}={val}: the value cannot be resolved statically (ADR-0153)")
                continue
            problem = _ref_problem(path, val.lower(), anchors, names, anchored)
            if problem:
                problems.append(problem)
    return problems


def build_files_to_check(base):
    """Every tracked `(build_files, script_files)` as repository paths when a Containerfile,
    Dockerfile, `keys/upstream` file, or `--build-arg` script/workflow differs between BASE and
    HEAD; `([], [])` otherwise."""
    root = HERE.parents[2]

    def git(*args):
        out = subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True, text=True).stdout
        return [n for n in out.split("\0") if n]

    upstream = UPSTREAM.relative_to(root).as_posix() + "/"
    changed = git("diff", "--name-only", "-z", base, "HEAD")
    if not any(is_build_file(n) or is_build_arg_source(n) or n.startswith(upstream) for n in changed):
        return [], []
    tracked = git("ls-files", "-z")
    return [root / n for n in tracked if is_build_file(n)], [root / n for n in tracked if is_build_arg_source(n)]


def upstream_problem(ref, digest=None):
    """None when the upstream image REF (`repository:tag`) may be pinned at DIGEST, else (kind,
    reason), kind one of LISTING, REFERENCE and SIGNATURE (ADR-0152). The repository must be
    listed in UPSTREAM_IMAGES; without DIGEST only that is checked. An image listed with a key is
    verified by `cosign verify --key`, the transparency log included (cosign's default), and
    every claim must name the listed repository as its docker-reference, since the key signs
    every image of the namespace. An image anchored on a Fedora release (ADR-0153) is admitted
    only at the manifest digest of release_digest: a chain that does not hold is SIGNATURE, a
    verified archive that names another digest is REFERENCE. An `unsigned` entry is admitted as
    it is: the merge card is its control."""
    repo = ref.rsplit(":", 1)[0]
    entry = upstream_entry(repo)
    if entry is None:
        return LISTING, f"{repo} is not listed in {UPSTREAM_IMAGES.name}, the only place an upstream image is admitted"
    if list(entry) == ["unsigned"] and isinstance(entry["unsigned"], str) and entry["unsigned"].strip():
        return None
    if is_release(entry):
        if digest is None:
            return None
        try:
            anchored = release_digest(entry)
        except ValueError as error:
            return SIGNATURE, f"the release anchor does not verify: {error}"
        if anchored != digest:
            return REFERENCE, f"the release archive {entry['archive']} names {anchored}, not {digest}"
        return None
    if list(entry) != ["key"] or not isinstance(entry["key"], str) or "/" in entry["key"]:
        return LISTING, (
            f"{UPSTREAM_IMAGES.name}: {repo} needs either `key`, a file name in its directory, a release "
            f"anchor ({', '.join(sorted(RELEASE_ANCHOR))}), or `unsigned` with a reason"
        )
    if digest is None:
        return None
    try:
        done = subprocess.run(
            ["cosign", "verify", "--key", str(UPSTREAM / entry["key"]), f"{repo}@{digest}"],
            capture_output=True,
            text=True,
            timeout=COSIGN_TIMEOUT,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        return SIGNATURE, f"cosign could not run: {error}"
    if done.returncode != 0:
        return SIGNATURE, f"the signature does not verify against {entry['key']}: {done.stderr.strip()}"
    try:
        refs = [c["critical"]["identity"]["docker-reference"] for c in json.loads(done.stdout)]
    except (ValueError, KeyError, TypeError) as error:
        return SIGNATURE, f"cosign's claims are unreadable: {error!r}"
    if not refs:
        return SIGNATURE, "cosign verified no claim"
    if set(refs) != {repo}:
        return REFERENCE, f"the signed claims name {sorted(set(refs))} as docker-reference, not {repo}"
    return None


# --- check / apply ---------------------------------------------------------------------


def compute(group):
    pins = read_pins()
    new, notes, locks = {}, [], {}
    if group == "kernel":
        kernel_pins(pins, new, notes, locks)
    else:
        for branch in ("open", "legacy"):
            version = pins[f"NVIDIA_{branch.upper()}_VERSION"]
            if nvidia_relock(branch, version, notes):
                locks[branch] = version
        # The container toolkit is not a kernel input: its version moves here, with the system
        # base. A moved version changes the lock's `# version` line, which bot_merge.py refuses,
        # so that pull request waits for a person.
        toolkit = toolkit_version()
        toolkit_next = nvidia_pin("container-toolkit", nvidia_toolkit(toolkit), toolkit, notes)
        if toolkit_next != toolkit or nvidia_relock("container-toolkit", toolkit, notes):
            locks["container-toolkit"] = toolkit_next
    images = {}
    pinned_images = base_images(GROUP_CONTAINERFILES[group])
    unlisted = [p[1] for p in map(upstream_problem, pinned_images) if p]
    if unlisted:
        sys.exit(f"{group}: {'; '.join(unlisted)}: the bump writes nothing")
    if new and all(key.startswith("NVIDIA_") for key in new):
        # check-plan accepts NVIDIA pins only alone (modules-missing, doc_build_ordering.md
        # O7): a new base of the kernel's Containerfiles waits for the next run.
        notes.append("NVIDIA pins move in a pull request of their own: the base images of the kernel's Containerfiles wait for the next run")
    else:
        for ref, pinned in pinned_images.items():
            if is_release(upstream_entry(ref.rsplit(":", 1)[0])):
                continue  # the release archive's digest, moved only by hand (ADR-0153, decision 4)
            digest = image_digest(*ref.rsplit(":", 1))
            if digest != pinned:
                # Verified before it enters a file: a failure stops the bump (ADR-0152).
                problem = upstream_problem(ref, digest)
                if problem:
                    sys.exit(f"{ref}@{digest}: {problem[1]}: the bump writes nothing")
                images[ref] = {"old": pinned, "new": digest}
    return {
        "group": group,
        "changed": bool(new or images or locks),
        "pins": pins,
        "new": new,
        "images": images,
        "locks": locks,
        "notes": notes,
        "closes": closed_advisories(pins, new),
    }


def closed_advisories(pins, new):
    """Ids of the Fedora security advisories of `kernel` that the moved kernel pin closes, read
    as the release's `candidate` reads them (release_class.py). The image's Fedora release
    names the repository; the kernel's may differ."""
    if "FEDORA_KERNEL_NVR" not in new:
        return []
    try:
        xml = release_class.PodmanSources(None).updateinfo_of(fedora_version())[1]
        return release_class.kernel_half(
            {"kernel": pins["FEDORA_KERNEL_NVR"]},
            {"kernel": new["FEDORA_KERNEL_NVR"]},
            release_class.parse_updateinfo(xml),
        )
    except release_class.ClassError as error:
        sys.exit(f"kernel: the Fedora advisories: {error}")


def kernel_pins(pins, new, notes, locks):
    """The kernel group's pins: the Fedora/CachyOS pair and the NVIDIA versions, into new;
    the lock of each NVIDIA branch whose pin moves, into locks."""
    pair = kernel_pair(pins, notes)
    if pair:
        version, nvr, tag, published = pair
        if nvr != pins["FEDORA_KERNEL_NVR"] or tag != pins["CACHYOS_RELEASE"]:
            new["FEDORA_KERNEL_NVR"], new["CACHYOS_RELEASE"] = nvr, tag
        # bump.py never rewrites FEDORA_KEY_FPR: a pair from the next Fedora release needs
        # that release's key, set by a person, or the SRPM's signature is not found.
        if fedora_of(nvr) != fedora_of(pins["FEDORA_KERNEL_NVR"]):
            notes.append(
                f"kernel: {nvr} is a Fedora {fedora_of(nvr)} build and FEDORA_KEY_FPR still names the "
                f"Fedora {fedora_of(pins['FEDORA_KERNEL_NVR'])} key, so prep fails; on this branch set it to the "
                f"Fedora {fedora_of(nvr)} key, make sure the base image ships that key's file, and run the "
                "steps of the prep job again by hand (doc_kernel_build.md, section 8)"
            )
        # The linux-cachyos config in force at the release date: the one CachyOS shipped
        # that kernel with, not today's head, which may belong to the next series.
        config = head_commit(
            "CachyOS/linux-cachyos", "linux-cachyos/config", until=published
        )
        if config != pins["CACHYOS_CONFIG_COMMIT"]:
            new["CACHYOS_CONFIG_COMMIT"] = config
        patches = head_commit("CachyOS/kernel-patches", series(version))
        if patches != pins["CACHYOS_PATCHES_COMMIT"]:
            new["CACHYOS_PATCHES_COMMIT"] = patches
    # A series kernel.org no longer maintains gets no fixes: the bot fails instead of
    # leaving the kernel there, and blocks the kernel group until a pair moves it.
    pinned = series(new.get("FEDORA_KERNEL_NVR", pins["FEDORA_KERNEL_NVR"]))
    maintained = maintained_series()
    if pinned not in maintained:
        sys.exit(
            f"kernel: series {pinned} is end of life on kernel.org and no Fedora/CachyOS pair "
            f"moves off it (maintained: {', '.join(sorted(maintained, key=vtuple))}; "
            f"{'; '.join(notes) or 'no notes'})"
        )
    open_tag, open_commit = nvidia_open(pins["NVIDIA_OPEN_VERSION"])
    open_version = nvidia_pin("open", open_tag, pins["NVIDIA_OPEN_VERSION"], notes)
    if open_version != pins["NVIDIA_OPEN_VERSION"]:
        new["NVIDIA_OPEN_VERSION"], new["NVIDIA_OPEN_COMMIT"] = open_version, open_commit
        locks["open"] = open_version
    legacy_version = nvidia_pin("legacy", nvidia_legacy(pins["NVIDIA_LEGACY_VERSION"]), pins["NVIDIA_LEGACY_VERSION"], notes)
    if legacy_version != pins["NVIDIA_LEGACY_VERSION"]:
        new["NVIDIA_LEGACY_VERSION"] = legacy_version
        locks["legacy"] = legacy_version


def pins_table(pins):
    rows = "\n".join(f"| `{k}` | `{v}` |" for k, v in pins.items())
    return f"<!-- pins:begin (table written by bump.py apply) -->\n| pin | value |\n| --- | --- |\n{rows}\n<!-- pins:end -->"


def apply(result):
    """Rewrites the files of result's group, and only those."""
    group = result["group"]
    if result["new"]:
        text = PINS.read_text()
        for key, value in result["new"].items():
            text, n = re.subn(rf"^{key}=.*$", f"{key}={value}", text, flags=re.M)
            if n != 1:
                sys.exit(f"pins.env: {key} found {n} times")
        PINS.write_text(text, newline="\n")
    for cf in GROUP_CONTAINERFILES[group]:
        content = cf.read_text()
        for ref, change in result["images"].items():
            content = content.replace(
                f"FROM {ref}@{change['old']}", f"FROM {ref}@{change['new']}"
            )
        cf.write_text(content, newline="\n")
    for branch, version in result["locks"].items():
        lock_py("generate", branch, "--version", version)
    if group != "kernel":
        return
    md, n = re.subn(
        r"<!-- pins:begin.*?<!-- pins:end -->",
        lambda _: pins_table(read_pins()),
        KERNEL_MD.read_text(),
        flags=re.S,
    )
    if n != 1:
        sys.exit("KERNEL.md: pins:begin/pins:end markers missing")
    KERNEL_MD.write_text(md, newline="\n")


def body(result):
    lines = ["## Pins", "", "| pin | before | after |", "| --- | --- | --- |"]
    lines += [
        f"| `{k}` | `{result['pins'][k]}` | `{v}` |" for k, v in result["new"].items()
    ]
    lines += [
        f"| `{ref}` | `{c['old'][7:19]}` | `{c['new'][7:19]}` |"
        for ref, c in result["images"].items()
    ]
    lines += [
        f"| `system/nvidia/locks/{branch}.lock` | | regenerated at `{version}` |"
        for branch, version in result["locks"].items()
    ]
    if result["notes"]:
        lines += ["", "## Notes", ""] + [f"- {n}" for n in result["notes"]]
    if result["closes"]:
        ids = ", ".join(f'"{i}"' for i in result["closes"])
        lines += [
            "",
            RELEASE_CLASS,
            "",
            "This kernel closes a Fedora security advisory, by upstream version alone. The release",
            "fails at `candidate` until a `security` file is in its range (`doc_pipeline.md`, PL55).",
            "The bot never writes it: once the fix is confirmed in this kernel, add",
            "`release/class/<YYYY-MM-DD>-<slug>.toml` to this branch:",
            "",
            "```toml",
            'class = "security"',
            f"advisories = [{ids}]",
            "```",
        ]
    return "\n".join(lines) + "\n"


def cosmic_comp_body(move):
    return (
        "## Pins\n\n| package | before | after |\n| --- | --- | --- |\n"
        f"| `cosmic-comp` | `{move['old']}` | `{move['new']}` |\n\n"
        f"Fedora's stable F{fedora_version()} build moved. This PR rewrites `forge/specs/cosmic-comp/cosmic-comp.spec` "
        "and `SOURCES/sources.sha256`; the patches are untouched. Please check whether upstream "
        "(pop-os/cosmic-comp) has merged the layer-surface focus fix (`Patch0`) or the `GIT_HASH` "
        "change to build.rs (`Patch1`): if so, drop that patch and its file. If a patch no longer "
        "applies, the DAG build fails (`%autosetup -p1`) and it needs a refresh.\n\n"
        "The spec builds upstream's release at Fedora's version, and its `License:` and `Requires:` "
        "were copied from Fedora's spec, which the bump does not rewrite: diff Fedora's "
        "`cosmic-comp.spec` between the two builds (src.fedoraproject.org/rpms/cosmic-comp) "
        "and carry any License or Requires change. Never auto-merged.\n"
    )


def cosmic_comp_title(move):
    return f"chore(cosmic-comp): bump to {move['new']}"


def cosmic_comp_main(action, out_dir=None):
    """`bump.py cosmic-comp check|apply`: independent of the kernel bump, and the only caller of
    the cosmic-comp lookup, so a failure here never reaches the kernel path and the reverse."""
    move = cosmic_comp_move()
    if action == "check":
        print(json.dumps({"changed": bool(move), "move": move}, indent=2))
        return
    if move:
        apply_cosmic_comp(move)
        out = Path(out_dir)
        out.mkdir(parents=True, exist_ok=True)
        (out / "title").write_text(cosmic_comp_title(move) + "\n", newline="\n")
        (out / "body.md").write_text(cosmic_comp_body(move), newline="\n")


def main():
    args = sys.argv[1:]
    if len(args) > 1 and args[0] == "cosmic-comp":
        if args[1:] == ["check"] or (len(args) == 3 and args[1] == "apply"):
            return cosmic_comp_main(*args[1:3])
        sys.exit(__doc__)
    if len(args) == 3 and args[:2] == ["anchor", "--changed"]:
        files, scripts = build_files_to_check(args[2])
        print(f"build files checked: {len(files)}, scripts/workflows checked: {len(scripts)} (none unless a build file, script/workflow, or keys/upstream changed since {args[2]})")
        problems = anchor_problems(files, scripts)
        if problems:
            sys.exit("\n".join(problems))
        print("every reference to a release-anchored image pins its verified digest")
        return
    if len(args) == 2 and args[0] == "anchor":
        print(anchored_digest(args[1]))
        return
    if args == ["verify"]:
        notes = []
        problems = lock_problems(read_pins(), toolkit_version(), notes)
        print("\n".join(notes))
        if problems:
            sys.exit("\n".join(problems))
        print("NVIDIA locks: every lock matches its repository")
        return
    if len(args) != 3 or args[0] not in ("check", "apply") or args[1] != "--group" or args[2] not in GROUP_CONTAINERFILES:
        sys.exit(__doc__)
    result = compute(args[2])
    if args[0] == "check":
        print(json.dumps(result, indent=2))
        return
    apply(result)
    sys.stdout.write(body(result))


if __name__ == "__main__":
    main()
