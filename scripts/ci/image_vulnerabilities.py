#!/usr/bin/env python3
"""Scan the published system images for known vulnerabilities (#1173, doc_pipeline.md PL27).

For each system image, the digests behind `:stable` and `:latest` are scanned with grype from
their SBOM, without pulling the image. The digest must carry the signature of a project key; its
SBOM is the SPDX attestation of the build, signed keyless by call-system-image.yml on a trusted
branch.

grype knows Fedora's packages under the distribution `fedora`, and drops the RPMs of a
distribution it does not know without a word: the image's is `athanor`. So the packages Fedora
built are given to it under Fedora's name and release, read from the image's own
fedora-release-common. No Fedora advisory covers an RPM somebody else built (Azoth, Athanor's own
and rebuilt packages, RPM Fusion, negativo17, NVIDIA): it is left out and named in the report.

A finding of high or critical severity whose fix can be shipped fails the run (PL26): a Fedora
RPM with a fixed build, or a component compiled into a package this repository builds. A component
inside a package somebody else builds waits for that package: it is listed, like every finding
without a fix. The report names packages, versions and advisories, never how one is exploited.

A run that saw nothing does not pass. It fails when the database, a signature or an SBOM cannot be
had, when an SBOM holds no Fedora package, when the database holds no advisory for the image's
Fedora release, and when fixtures/known-vulnerable.spdx.json, scanned first in the same way, is not
reported.

Usage: image_vulnerabilities.py [--image NAME]...
Environment: REGISTRY (default <REGISTRY_HOST or ghcr.io>/<GITHUB_REPOSITORY_OWNER>);
GITHUB_REPOSITORY; GITHUB_SERVER_URL (default https://github.com); TIER_TRUSTED_REFS (default
iso-v0), as in system/tier-digests.sh. Needs grype, cosign, skopeo and bash on PATH. Read-only.
"""

import argparse
import base64
import collections
import json
import os
import pathlib
import re
import sys
import tempfile

from stable_promotions import IMAGES, ROOT, Unreadable, run, tag_digest

FIXTURE = (
    pathlib.Path(__file__).resolve().parent / "fixtures/known-vulnerable.spdx.json"
)
FIXTURE_ALERTS = {"grub2-common", "golang.org/x/net in athanor-fixture"}
FEDORA = "Organization: Fedora Project"
# syft's supplier of an RPM without a Vendor tag, which is how the forge builds them.
OURS = "NOASSERTION"
ISSUER = "https://token.actions.githubusercontent.com"
SPDX = "https://spdx.dev/Document"
OSTREE_OBJECT = "/sysroot/ostree/repo/objects/"
RANK = ("critical", "high", "medium", "low", "negligible", "unknown")
ALERTING = ("critical", "high")
# Succeeds when any of the keys verifies the reference: during a rotation the checkout holds two.
# No transparency log: the key is the trust root (UT2, system/kernel-artifacts.sh).
ANY_KEY = """ref=$1; shift
for key; do
  cosign verify --key "$key" --new-bundle-format=false --insecure-ignore-tlog=true "$ref" && exit
done
exit 1"""

Finding = collections.namedtuple("Finding", "package installed fixed severity ids")
Report = collections.namedtuple(
    "Report", "alerts waiting unfixed below unmatched fedora"
)


def retried(*cmd):
    return run("bash", str(ROOT / "forge/scripts/retry.sh"), *cmd)


def sbom_of(repo, digest):
    """The SPDX document of a signed digest; the newest when a re-run attested it again."""
    reference = f"{repo}@{digest}"
    keys = sorted(str(k) for k in (ROOT / "system/keys").glob("athanor-image-*.pub"))
    retried("bash", "-c", ANY_KEY, "any-key", reference, *keys)
    server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
    workflow = f"{server}/{os.environ['GITHUB_REPOSITORY']}/.github/workflows/call-system-image.yml"
    refs = "|".join(
        map(re.escape, os.environ.get("TIER_TRUSTED_REFS", "iso-v0").split())
    )
    if not refs:
        raise Unreadable("TIER_TRUSTED_REFS names no branch")
    out = retried(
        "cosign",
        "verify-attestation",
        "--type",
        "spdxjson",
        "--certificate-identity-regexp",
        f"^{re.escape(workflow)}@refs/heads/({refs})$",
        "--certificate-oidc-issuer",
        ISSUER,
        reference,
    )
    try:
        documents = []
        for line in out.splitlines():
            statement = json.loads(base64.b64decode(json.loads(line)["payload"]))
            subjects = {f"sha256:{s['digest']['sha256']}" for s in statement["subject"]}
            if statement["predicateType"] != SPDX or subjects != {digest}:
                raise Unreadable(
                    f"{reference}: the attestation is not an SBOM of this digest"
                )
            documents.append(statement["predicate"])
        return max(documents, key=lambda d: d["creationInfo"]["created"])
    except (KeyError, TypeError, ValueError) as e:
        raise Unreadable(f"{reference}: the attested SBOM cannot be read: {e!r}") from e


def purl(package):
    """The reference that holds the package URL; an empty one for a file or the image itself."""
    refs = package.get("externalRefs", [])
    return next(
        (r for r in refs if r["referenceType"] == "purl"), {"referenceLocator": ""}
    )


def is_rpm(package):
    return purl(package)["referenceLocator"].startswith("pkg:rpm/")


def as_fedora(package, release):
    ref = purl(package)
    locator = re.sub(r"^pkg:rpm/[^/]+/", "pkg:rpm/fedora/", ref["referenceLocator"])
    locator = re.sub(r"([?&]distro=)[^&]*", rf"\g<1>fedora-{release}", locator)
    return {**package, "externalRefs": [{**ref, "referenceLocator": locator}]}


def for_grype(sbom):
    """The SBOM with Fedora's RPMs under Fedora's name and the others left out, and the release."""
    fedora = [p for p in sbom["packages"] if is_rpm(p) and p.get("supplier") == FEDORA]
    if not fedora:
        raise Unreadable(
            "the SBOM holds no package built by Fedora: nothing would be matched"
        )
    versions = [
        p["versionInfo"] for p in fedora if p["name"] == "fedora-release-common"
    ]
    release = versions[0].split("-")[0] if versions else ""
    if not release.isdigit():
        raise Unreadable(
            "the SBOM does not tell the Fedora release (fedora-release-common)"
        )
    others = [p for p in sbom["packages"] if not is_rpm(p)]
    packages = [as_fedora(p, release) for p in fedora] + others
    return {**sbom, "packages": packages}, release


def matches(sbom, work):
    prepared, release = for_grype(sbom)
    distro = ("--distro", f"fedora:{release}")
    # A release the database knows and holds nothing for would pass as a clean one.
    if not json.loads(
        run(
            "grype",
            "db",
            "search",
            *distro,
            "--pkg",
            "kernel",
            "--limit",
            "0",
            "-o",
            "json",
        )
    ):
        raise Unreadable(f"the database holds no advisory for Fedora {release}")
    path = work / "sbom.spdx.json"
    path.write_text(json.dumps(prepared))
    return json.loads(run("grype", f"sbom:{path}", *distro, "-o", "json"))["matches"]


def owners(sbom, packages):
    """{SPDXID of a component: the RPM whose files hold it}; one this repository builds wins."""
    held = {}
    for relation in sbom.get("relationships", []):
        if "ownership-by-file-overlap" not in relation.get("comment", ""):
            continue
        rpm, component = relation["spdxElementId"], relation["relatedSpdxElement"]
        if component not in held or packages[rpm].get("supplier") == OURS:
            held[component] = packages[rpm]
    return held


def severity(match):
    """The highest of an advisory and the CVEs it covers: Fedora leaves some advisories unrated."""
    rated = [match["vulnerability"], *match.get("relatedVulnerabilities", [])]
    return min((v.get("severity", "unknown").lower() for v in rated), key=RANK.index)


def classify(sbom, found):
    packages = {p["SPDXID"]: p for p in sbom["packages"]}
    held = owners(sbom, packages)
    owned = {
        (packages[i]["name"], packages[i]["versionInfo"]) for i in held if i in packages
    }
    groups = {"alerts": {}, "waiting": {}, "unfixed": {}, "below": {}}
    for match in found:
        spdx_id = f"SPDXRef-{match['artifact']['id']}"
        if spdx_id not in packages:
            raise Unreadable(f"grype reported {spdx_id}, which the SBOM does not hold")
        package = packages[spdx_id]
        name, installed = package["name"], package["versionInfo"]
        owner = held.get(spdx_id)
        if (
            owner is None
            and (name, installed) in owned
            and OSTREE_OBJECT in package.get("sourceInfo", "")
        ):
            continue  # ostree's copy of a file that an RPM of the image holds
        label = f"{name} in {owner['name']}" if owner else name
        level, fix = severity(match), match["vulnerability"]["fix"]
        if fix["state"] != "fixed":
            group = "unfixed"
        elif level not in ALERTING:
            group = "below"
        elif owner and owner.get("supplier") != OURS:
            group = "waiting"
        else:
            group = "alerts"
        entry = groups[group].setdefault((label, installed), (set(), set(), set()))
        entry[0].update(fix["versions"])
        entry[1].add(level)
        entry[2].add(match["vulnerability"]["id"])
    listed = {
        group: [
            Finding(
                *key,
                " or ".join(sorted(fixed)),
                min(levels, key=RANK.index),
                sorted(ids),
            )
            for key, (fixed, levels, ids) in sorted(entries.items())
        ]
        for group, entries in groups.items()
    }
    rpms = [p for p in sbom["packages"] if is_rpm(p)]
    unmatched = sorted(
        f"{p['name']} {p['versionInfo']}" for p in rpms if p.get("supplier") != FEDORA
    )
    return Report(**listed, unmatched=unmatched, fedora=len(rpms) - len(unmatched))


def scan(sbom, work):
    return classify(sbom, matches(sbom, work))


def self_test(work):
    report = scan(json.loads(FIXTURE.read_text()), work)
    missing = FIXTURE_ALERTS - {f.package for f in report.alerts}
    if missing:
        raise Unreadable(
            f"the vulnerable fixture is not reported: {', '.join(sorted(missing))}"
        )


def show(title, report):
    print(
        f"## {title}\n\n{report.fedora} Fedora packages matched against Fedora's advisories.\n"
    )
    for heading, findings in (
        ("To update: high or critical, with a fix that can be shipped", report.alerts),
        ("Fixed upstream, waiting for the vendor of the package", report.waiting),
        ("No fix yet", report.unfixed),
    ):
        print(f"### {heading}: {len(findings)}\n")
        for f in findings:
            fixed = f", fixed in {f.fixed}" if f.fixed else ""
            print(
                f"- {f.package} {f.installed}{fixed} ({f.severity}: {', '.join(f.ids)})"
            )
        if findings:
            print()
    print(f"Fixed, below high severity: {len(report.below)} packages.\n")
    print(f"### Not matched, no Fedora advisory covers them: {len(report.unmatched)}\n")
    print(", ".join(report.unmatched) + "\n")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--image", action="append", choices=IMAGES, metavar="NAME")
    images = parser.parse_args(argv).image or IMAGES
    host = os.environ.get("REGISTRY_HOST") or "ghcr.io"
    registry = (
        os.environ.get("REGISTRY") or f"{host}/{os.environ['GITHUB_REPOSITORY_OWNER']}"
    ).lower()
    failures = []
    with tempfile.TemporaryDirectory() as tmp:
        work = pathlib.Path(tmp)
        try:
            retried("grype", "db", "update")
            # One database for the whole run: the one the fixture proves.
            os.environ["GRYPE_DB_AUTO_UPDATE"] = "false"
            self_test(work)
        except Unreadable as e:
            print(f"image_vulnerabilities: {e}", file=sys.stderr)
            return 1
        for image in images:
            repo = f"{registry}/{image}"
            digests = collections.defaultdict(list)
            for tag in ("stable", "latest"):
                try:
                    digest = tag_digest(repo, tag)
                except Unreadable as e:
                    failures.append(str(e))
                    continue
                if digest:
                    digests[digest].append(tag)
                elif tag == "latest":
                    failures.append(f"{image}: :latest does not exist")
                else:
                    # A :stable that a promotion made and somebody deleted: stable_promotions.py.
                    print(f"{image} has no :stable.\n")
            for digest, tags in digests.items():
                title = f"{image} ({', '.join(tags)})"
                try:
                    report = scan(sbom_of(repo, digest), work)
                except Unreadable as e:
                    failures.append(f"{title}: {e}")
                    continue
                show(title, report)
                if report.alerts:
                    failures.append(f"{title}: {len(report.alerts)} packages to update")
    for failure in failures:
        print(f"image_vulnerabilities: {failure}", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
