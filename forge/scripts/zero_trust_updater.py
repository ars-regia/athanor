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

Usage: zero_trust_updater.py REPORT [--failures FILE]. The bumps are listed in REPORT, which
the workflow uses as the pull request body; no file means nothing to update. With --failures
(#1764), a failed entry does not hold back the bumps that succeeded: the failures are written to
FILE, one per line, and named in REPORT too, and the run exits 0 so that the workflow opens its
pull request; its last step, `zero_trust_updater.py --check-failures FILE`, then fails the job,
naming every failed entry.
"""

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


def latest_release(repo, fetch=fetch_json, host=None):
    """(version, tag) of the repository's latest release; None when it is a pre-release."""
    tag = fetch(release_url(repo, host))["tag_name"]
    version = tag[1:] if tag.startswith("v") else tag
    if PRERELEASE.match(version):
        return None
    if not VERSION.match(version):
        raise ValueError(f"{repo}: latest release tag {tag!r} is not a plain version")
    return version, tag


def as_tuple(version):
    return tuple(int(part) for part in version.split("."))


def spec_version(text):
    m = re.search(r"^Version:\s+(\S+)\s*$", text, re.M)
    if not m:
        raise ValueError("no Version line")
    return m.group(1)


def bump(text, version):
    """The spec text at VERSION with Release back to 1; every other line unchanged."""
    text, n = re.subn(
        r"^(Version:\s+)\S+", lambda m: m.group(1) + version, text, count=1, flags=re.M
    )
    text, r = re.subn(
        r"^(Release:\s+)\d+", lambda m: m.group(1) + "1", text, count=1, flags=re.M
    )
    if n != 1 or r != 1:
        raise ValueError("Version or Release line not found")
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


def update_entry(item, fetch, pin):
    """Bump one watch entry; its report row, or None when there is nothing to report."""
    repo, spec, host = item["repo"], item["spec"], item.get("host")
    with open(spec) as f:
        text = f.read()
    current = spec_version(text)
    release = latest_release(repo, fetch, host)
    if release is None:
        print(f"{spec}: latest upstream release of {repo} is a pre-release, skipped")
        return None
    latest, tag = release
    if as_tuple(latest) <= as_tuple(current):
        print(f"{spec}: {current} is current (upstream {latest})")
        return None
    print(f"{spec}: {current} -> {latest}", flush=True)
    # All or nothing: when the pin fails, the spec and the manifest return to their bytes.
    manifest = os.path.join(os.path.dirname(spec), "SOURCES", "sources.sha256")
    saved = {path: read_bytes(path) for path in (spec, manifest)}
    write_atomic(spec, bump(text, latest).encode())
    try:
        pin(os.path.dirname(spec))
    except BaseException:
        for path, data in saved.items():
            if data is not None:
                write_atomic(path, data)
        raise
    return f"| `{os.path.basename(spec)}` | {current} | {latest} | {release_page(repo, tag, host)} |"


def check_failures(path):
    """The workflow's last step: non-zero, naming each failed entry, when FILE lists any."""
    try:
        with open(path) as f:
            failed = [line for line in f.read().splitlines() if line]
    except FileNotFoundError:
        return 0
    if not failed:
        return 0
    print(f"{len(failed)} watch entries failed:", file=sys.stderr)
    for line in failed:
        print(f"  {line}", file=sys.stderr)
    return 1


def main(report, fetch=fetch_json, pin=pin_sources, failures=None):
    with open(WATCH_FILE) as f:
        watch = json.load(f)
    rows = []
    failed = []
    for item in watch:
        spec = item.get("spec", "?")
        try:
            row = update_entry(item, fetch, pin)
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
                f.write(
                    "\n## Failed entries\n\nThese watch entries failed in the same run and are not "
                    "bumped here; the run that opened this pull request is red until they are "
                    "fixed:\n\n"
                )
                f.write("".join(f"- `{line}`\n" for line in failed))
    if failures is not None:
        os.makedirs(os.path.dirname(failures) or ".", exist_ok=True)
        with open(failures, "w") as f:
            f.write("".join(f"{line}\n" for line in failed))
        return 0
    if failed:
        print(f"{len(failed)} watch entries failed:", file=sys.stderr)
        for line in failed:
            print(f"  {line}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    args = sys.argv[1:]
    if len(args) == 2 and args[0] == "--check-failures":
        sys.exit(check_failures(args[1]))
    if len(args) == 1:
        sys.exit(main(args[0]))
    if len(args) == 3 and args[1] == "--failures":
        sys.exit(main(args[0], failures=args[2]))
    sys.exit(
        "usage: zero_trust_updater.py REPORT [--failures FILE] | --check-failures FILE"
    )
