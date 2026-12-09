#!/usr/bin/env python3
"""Move the watched forge specs to their newest upstream release.

Run from forge/. For each entry of upstream-watch.json ({"repo": "owner/name", "spec":
"specs/<dir>/<file>.spec"}, plus "host": "<gitlab host>" for a GitLab project) the GitHub or
GitLab API gives the latest release; when it is newer than
the spec's Version, the spec gets that Version and Release 1, and fetch_sources.sh --pin
downloads the sources again and rewrites SOURCES/sources.sha256. The Source lines are never
touched: they keep their %{version} URLs, so the build fetches exactly what was hashed.

releases/latest never returns a pre-release or a draft on GitHub, but GitLab's permalink can:
a tag with a pre-release suffix (v0.11.0-rc1) is never a bump candidate, and is skipped with a
notice. A repository without releases, a tag that is not a plain version, an API or download
failure: each one fails its entry, the run goes on to the next entry, and ends non-zero naming
every failed entry, so a broken watch entry is a red run and not a package that silently stops
updating.

Usage:
  zero_trust_updater.py REPORT [--failures-file PATH]
  zero_trust_updater.py --check-failures PATH

The bumps are listed in REPORT, which the workflow uses as the pull request body; no file
means nothing to update. With --failures-file, failed entries are written to PATH and the
command exits 0 when at least one bump succeeded, so the workflow can open the pull request
before --check-failures fails the job naming every failed entry.
"""

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request

WATCH_FILE = "upstream-watch.json"
VERSION = re.compile(r"^\d+(\.\d+)*$")
COMMIT_SHA = re.compile(r"^[0-9a-f]{40}$")
# Only these markers make a tag a pre-release; any other suffix is not a plain version and
# fails the entry, so a real release tagged v1.0.0-1 or -final cannot silently stop updates.
PRERELEASE = re.compile(
    r"^\d+(\.\d+)*[-._]?(?:(?:rc|alpha|beta|pre|dev)|[ab]\d)[0-9A-Za-z.-]*$", re.I
)


# The GitLab hosts a watch entry may name: the API answer decides the version a build takes.
GITLAB_HOSTS = {"gitlab.com", "gitlab.gnome.org"}


class _RedirectWithoutToken(urllib.request.HTTPRedirectHandler):
    """urllib forwards Authorization to the host of a redirect: drop it unless the target is https://api.github.com (port 443)."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        new = super().redirect_request(req, fp, code, msg, headers, newurl)
        target = urllib.parse.urlparse(newurl)
        if new is not None and (target.scheme, target.hostname, target.port) not in (
            ("https", "api.github.com", None),
            ("https", "api.github.com", 443),
        ):
            new.remove_header("Authorization")
        return new


def fetch_json(url):
    req = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json"})
    token = os.environ.get("GH_TOKEN")
    # The GitHub token goes to GitHub only, never to a GitLab host a watch entry names.
    if token and urllib.parse.urlparse(url).hostname == "api.github.com":
        req.add_header("Authorization", f"Bearer {token}")
    opener = urllib.request.build_opener(_RedirectWithoutToken)
    with opener.open(req, timeout=30) as response:
        return json.load(response)


def release_url(repo, host=None):
    """The API URL of the latest release; GitLab's permalink redirects to it."""
    if host:
        if host not in GITLAB_HOSTS:
            raise ValueError(f"{repo}: host {host!r} is not one of {sorted(GITLAB_HOSTS)}")
        project = urllib.parse.quote(repo, safe="")
        return f"https://{host}/api/v4/projects/{project}/releases/permalink/latest"
    return f"https://api.github.com/repos/{repo}/releases/latest"


def release_page(repo, tag, host=None):
    if host:
        return f"https://{host}/{repo}/-/releases/{tag}"
    return f"https://github.com/{repo}/releases/tag/{tag}"


def parse_release(repo, data):
    """(version, tag) from a release API payload; None when it is a pre-release."""
    tag = data["tag_name"]
    version = tag[1:] if tag.startswith("v") else tag
    if PRERELEASE.match(version):
        return None
    if not VERSION.match(version):
        raise ValueError(f"{repo}: latest release tag {tag!r} is not a plain version")
    return version, tag


def latest_release(repo, fetch=fetch_json, host=None):
    """(version, tag) of the repository's latest release; None when it is a pre-release."""
    return parse_release(repo, fetch(release_url(repo, host)))


def resolve_tag_commit(host, repo, tag):
    """Resolve TAG on HOST/REPO to a 40-char commit SHA via git ls-remote."""
    if not host:
        raise ValueError(f"{repo}: host required to resolve tag {tag!r}")
    remote = f"https://{host}/{repo}.git"
    out = subprocess.check_output(
        ["git", "ls-remote", "--tags", remote, f"refs/tags/{tag}", f"refs/tags/{tag}^{{}}"],
        text=True,
    )
    peeled = None
    direct = None
    for line in out.splitlines():
        parts = line.split("\t", 1)
        if len(parts) != 2:
            continue
        sha, ref = parts
        if ref == f"refs/tags/{tag}^{{}}":
            peeled = sha
        elif ref == f"refs/tags/{tag}":
            direct = sha
    commit = peeled or direct
    if not commit or not COMMIT_SHA.match(commit):
        raise ValueError(f"{repo}: could not resolve 40-char commit SHA for tag {tag!r}")
    return commit


def as_tuple(version):
    return tuple(int(part) for part in version.split("."))


def spec_version(text):
    m = re.search(r"^Version:\s+(\S+)\s*$", text, re.M)
    if not m:
        raise ValueError("no Version line")
    return m.group(1)


def has_commit_pin(text):
    return bool(re.search(r"^%global\s+commit\s+\S+", text, re.M))


def bump(text, version, commit=None):
    """The spec text at VERSION (and COMMIT when pinned) with Release back to 1."""
    text, n = re.subn(
        r"^(Version:\s+)\S+", lambda m: m.group(1) + version, text, count=1, flags=re.M
    )
    text, r = re.subn(
        r"^(Release:\s+)\d+", lambda m: m.group(1) + "1", text, count=1, flags=re.M
    )
    if n != 1 or r != 1:
        raise ValueError("Version or Release line not found")
    if has_commit_pin(text):
        if not commit or not COMMIT_SHA.match(commit):
            raise ValueError(f"valid 40-char commit SHA required for %global commit, got {commit!r}")
        text, c = re.subn(
            r"^(%global\s+commit\s+)\S+",
            lambda m: m.group(1) + commit,
            text,
            count=1,
            flags=re.M,
        )
        if c != 1:
            raise ValueError("%global commit line not found")
    return text


def pin_sources(spec_dir):
    with tempfile.TemporaryDirectory() as downloads:
        subprocess.run(
            ["bash", "scripts/fetch_sources.sh", "--pin", spec_dir, downloads],
            check=True,
        )


def read_bytes(path):
    try:
        with open(path, "rb") as f:
            return f.read()
    except FileNotFoundError:
        return None


def write_atomic(path, data):
    tmp = f"{path}.tmp"
    with open(tmp, "wb") as f:
        f.write(data)
    os.replace(tmp, path)


def update_entry(item, fetch, pin, resolve_commit=resolve_tag_commit):
    """Bump one watch entry; its report row, or None when there is nothing to report."""
    repo, spec, host = item["repo"], item["spec"], item.get("host")
    with open(spec) as f:
        text = f.read()
    if host and "/-/archive/" in text:
        raise ValueError(
            f"{spec}: GitLab source must pin a commit via git+https:// or use a static release asset, not /-/archive/"
        )
    current = spec_version(text)
    data = fetch(release_url(repo, host))
    release = parse_release(repo, data)
    if release is None:
        print(f"{spec}: latest upstream release of {repo} is a pre-release, skipped")
        return None
    latest, tag = release
    if as_tuple(latest) <= as_tuple(current):
        print(f"{spec}: {current} is current (upstream {latest})")
        return None
    commit = None
    if has_commit_pin(text):
        commit = (data.get("commit") or {}).get("id")
        if not commit or not COMMIT_SHA.match(commit):
            commit = resolve_commit(host, repo, tag)
    print(f"{spec}: {current} -> {latest}", flush=True)
    # All or nothing: when the pin fails, the spec and the manifest return to their bytes.
    manifest = os.path.join(os.path.dirname(spec), "SOURCES", "sources.sha256")
    saved = {path: read_bytes(path) for path in (spec, manifest)}
    write_atomic(spec, bump(text, latest, commit=commit).encode())
    try:
        pin(os.path.dirname(spec))
    except BaseException:
        for path, data in saved.items():
            if data is not None:
                write_atomic(path, data)
        raise
    return f"| `{os.path.basename(spec)}` | {current} | {latest} | {release_page(repo, tag, host)} |"


def _report_failures(failed):
    print(f"{len(failed)} watch entries failed:", file=sys.stderr)
    for line in failed:
        print(f"  {line}", file=sys.stderr)


def check_failures(failures_file):
    """Fail non-zero naming every failed entry recorded in FAILURES_FILE."""
    try:
        with open(failures_file) as f:
            failed = [line.rstrip("\n") for line in f if line.strip()]
    except FileNotFoundError:
        return 0
    if not failed:
        return 0
    _report_failures(failed)
    return 1


def main(
    report,
    fetch=fetch_json,
    pin=pin_sources,
    failures_file=None,
    resolve_commit=resolve_tag_commit,
):
    with open(WATCH_FILE) as f:
        watch = json.load(f)
    rows = []
    failed = []
    for item in watch:
        spec = item.get("spec", "?")
        try:
            row = update_entry(item, fetch, pin, resolve_commit=resolve_commit)
        except Exception as error:  # one broken entry must not stop the others
            print(f"{spec}: FAILED: {error}", file=sys.stderr, flush=True)
            failed.append(f"{spec}: {error}")
            continue
        if row:
            rows.append(row)
    if rows:
        os.makedirs(os.path.dirname(report) or ".", exist_ok=True)
        with open(report, "w") as f:
            f.write(
                "## Spec updates\n\n| spec | before | after | release |\n| --- | --- | --- | --- |\n"
            )
            f.write("\n".join(rows) + "\n")
            f.write(
                "\nSpec Build Check builds every changed spec. A green build merges this pull request "
                "when the leftmost non-zero version component is unchanged; any other bump "
                "waits for a review.\n"
            )
    if failed:
        _report_failures(failed)
        if failures_file:
            os.makedirs(os.path.dirname(failures_file) or ".", exist_ok=True)
            write_atomic(failures_file, ("\n".join(failed) + "\n").encode())
            if rows:
                return 0
        return 1
    if failures_file:
        try:
            os.remove(failures_file)
        except FileNotFoundError:
            pass
    return 0


def parse_args(argv=None):
    parser = argparse.ArgumentParser(
        description="Move the watched forge specs to their newest upstream release."
    )
    parser.add_argument("report", nargs="?", help="Path to write the markdown bump report")
    parser.add_argument(
        "--failures-file",
        help="Write failed entries to PATH and exit 0 when at least one bump succeeded",
    )
    parser.add_argument(
        "--check-failures",
        metavar="PATH",
        help="Exit non-zero naming every failed entry recorded in PATH",
    )
    args = parser.parse_args(argv)
    if args.check_failures:
        if args.report or args.failures_file:
            parser.error("--check-failures cannot be combined with REPORT or --failures-file")
        return args
    if not args.report:
        parser.error("REPORT is required unless --check-failures is used")
    return args


if __name__ == "__main__":
    args = parse_args()
    if args.check_failures:
        sys.exit(check_failures(args.check_failures))
    sys.exit(main(args.report, failures_file=args.failures_file))
