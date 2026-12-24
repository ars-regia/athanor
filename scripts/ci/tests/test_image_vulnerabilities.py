"""scripts/ci/image_vulnerabilities.py against an offline registry, signatures and database."""

import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
SCRIPT = HERE.parent / "image_vulnerabilities.py"
IMAGE = "registry.example/acme/athanor-system"
D1, D2 = "sha256:" + "1" * 64, "sha256:" + "2" * 64
FEDORA, OURS, OTHER = (
    "Organization: Fedora Project",
    "NOASSERTION",
    "Organization: RPM Fusion",
)


def match(vulnerability, level, fixed=None, related=(), state="unknown"):
    fix = (
        {"state": "fixed", "versions": [fixed]}
        if fixed
        else {"state": state, "versions": []}
    )
    return {
        "vulnerability": {"id": vulnerability, "severity": level, "fix": fix},
        "relatedVulnerabilities": [{"id": i, "severity": s} for i, s in related],
    }


def package(name, version, kind="rpm/athanor", supplier=FEDORA, **more):
    suffix = "?arch=x86_64&distro=athanor-45" if kind.startswith("rpm/") else ""
    locator = f"pkg:{kind}/{name}@{version}{suffix}"
    return {
        "SPDXID": f"SPDXRef-{kind}-{name}-{version}-{more.pop('at', '')}",
        "name": name,
        "versionInfo": version,
        "supplier": supplier,
        "externalRefs": [{"referenceType": "purl", "referenceLocator": locator}],
        **more,
    }


def owns(rpm, component):
    return {
        "spdxElementId": rpm["SPDXID"],
        "relatedSpdxElement": component["SPDXID"],
        "relationshipType": "OTHER",
        "comment": "ownership-by-file-overlap: the parent package owns the child",
    }


RELEASE = package("fedora-release-common", "45-14")
AZOTH = package("kernel", "7.3.8-300.azoth.fc45", supplier=OURS)


def statement(digest, packages, relationships=(), created="2026-12-01T00:00:00Z"):
    return {
        "predicateType": "https://spdx.dev/Document",
        "subject": [{"digest": {"sha256": digest.removeprefix("sha256:")}}],
        "predicate": {
            "creationInfo": {"created": created},
            "packages": list(packages),
            "relationships": list(relationships),
        },
    }


class ImageVulnerabilities(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = pathlib.Path(tmp.name)
        for tool in ("grype", "cosign", "skopeo"):
            (self.dir / tool).symlink_to(HERE / "fake_scan_tools.py")
        self.fx = {
            "tags": {f"{IMAGE}:stable": D1, f"{IMAGE}:latest": D1},
            "keys": ["athanor-image-2.pub"],
            "errors": [],
            "advisories": {
                "fedora:45": {
                    "grub2-common": [match("FEDORA-1", "High", "1:2.12-84.fc45")],
                    "golang.org/x/net": [match("GO-1", "Critical", "0.60.0")],
                    "kernel": [match("FEDORA-2", "High", "7.2.7-300.fc45")],
                }
            },
        }
        self.sbom(RELEASE, AZOTH)

    def sbom(self, *packages, relationships=()):
        self.fx["attested"] = {
            f"{IMAGE}@{D1}": [statement(D1, packages, relationships)]
        }

    def scan(self, **environ):
        path = self.dir / "fx.json"
        path.write_text(json.dumps(self.fx))
        return subprocess.run(
            [sys.executable, "-B", str(SCRIPT), "--image", "athanor-system"],
            capture_output=True,
            text=True,
            env={
                **os.environ,
                "PATH": f"{self.dir}:{os.environ['PATH']}",
                "FAKE_SCAN": str(path),
                "REGISTRY": "registry.example/acme",
                "GITHUB_REPOSITORY": "acme/athanor",
                "RETRY_ATTEMPTS": "1",
                **environ,
            },
        )

    def green(self):
        r = self.scan()
        self.assertEqual(r.returncode, 0, r.stderr)
        return r.stdout

    def red(self, text):
        r = self.scan()
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn(text, r.stderr)
        return r.stdout

    def test_a_clean_image_passes_and_names_what_it_cannot_match(self):
        out = self.green()
        self.assertIn("Not matched, no Fedora advisory covers them: 1", out)
        self.assertIn("kernel 7.3.8-300.azoth.fc45", out)

    def test_one_digest_behind_two_tags_is_scanned_once(self):
        self.assertEqual(self.green().count("## athanor-system (stable, latest)"), 1)

    def test_both_published_digests_are_scanned(self):
        self.fx["tags"][f"{IMAGE}:latest"] = D2
        self.fx["attested"][f"{IMAGE}@{D2}"] = [
            statement(D2, [RELEASE, package("grub2-common", "2.12-83.fc45")])
        ]
        self.assertIn(
            "## athanor-system (stable)", self.red("(latest): 1 packages to update")
        )

    def test_a_fedora_package_with_a_fix_is_named_with_the_fixed_version(self):
        self.sbom(RELEASE, package("grub2-common", "2.12-83.fc45"))
        out = self.red("1 packages to update")
        self.assertIn(
            "- grub2-common 2.12-83.fc45: FEDORA-1 (high, fixed in 1:2.12-84.fc45)", out
        )

    def test_each_advisory_has_its_own_fixed_version(self):
        self.fx["advisories"]["fedora:45"]["curl"] = [
            match("FEDORA-7", "High", "2-1"),
            match("FEDORA-6", "Critical", "3-1"),
        ]
        self.sbom(RELEASE, package("curl", "1-1"))
        self.assertIn(
            "- curl 1-1: FEDORA-7 (high, fixed in 2-1), FEDORA-6 (critical, fixed in 3-1)",
            self.red("1 packages to update"),
        )

    def test_an_unrated_advisory_takes_the_severity_of_its_cves(self):
        advisory = match(
            "FEDORA-3",
            "Unknown",
            "2-1",
            related=[("CVE-1", "Medium"), ("CVE-2", "Critical")],
        )
        self.fx["advisories"]["fedora:45"]["curl"] = [advisory]
        self.sbom(RELEASE, package("curl", "1-1"))
        self.assertIn("FEDORA-3 (critical,", self.red("1 packages to update"))

    def test_a_finding_nobody_rated_alerts(self):
        for related in ((), [("CVE-1", "Unknown")]):
            with self.subTest(related):
                self.fx["advisories"]["fedora:45"]["curl"] = [
                    match("FEDORA-8", "Unknown", "2-1", related=related)
                ]
                self.sbom(RELEASE, package("curl", "1-1"))
                self.assertIn("FEDORA-8 (unknown,", self.red("1 packages to update"))

    def test_a_finding_without_a_fix_is_listed_only(self):
        for state in ("unknown", "not-fixed", "wont-fix"):
            with self.subTest(state):
                self.fx["advisories"]["fedora:45"]["curl"] = [
                    match("FEDORA-4", "Critical", state=state)
                ]
                self.sbom(RELEASE, package("curl", "1-1"))
                self.assertIn("- curl 1-1: FEDORA-4 (critical)\n", self.green())

    def test_a_fix_below_high_severity_is_listed_only(self):
        self.fx["advisories"]["fedora:45"]["curl"] = [
            match("FEDORA-5", "Medium", "2-1")
        ]
        self.sbom(RELEASE, package("curl", "1-1"))
        self.assertIn("- curl 1-1: FEDORA-5 (medium, fixed in 2-1)", self.green())

    def component(self, *suppliers):
        net = package("golang.org/x/net", "v0.50.0", "golang", OURS)
        rpms = [package(f"tool{n}", "1-1", supplier=s) for n, s in enumerate(suppliers)]
        self.sbom(RELEASE, net, *rpms, relationships=[owns(r, net) for r in rpms])

    def test_a_component_of_a_package_built_here_alerts(self):
        self.component(OURS)
        self.assertIn(
            "golang.org/x/net in tool0 v0.50.0", self.red("1 packages to update")
        )

    def test_a_component_of_a_package_built_elsewhere_waits(self):
        for supplier in (FEDORA, OTHER):
            with self.subTest(supplier):
                self.component(supplier)
                self.assertIn("waiting for the vendor of the package: 1", self.green())

    def test_a_component_of_two_packages_alerts_when_one_is_built_here(self):
        for suppliers in ((FEDORA, OURS), (OURS, FEDORA)):
            with self.subTest(suppliers):
                self.component(*suppliers)
                self.red("1 packages to update")

    def test_a_component_nothing_owns_alerts_unless_it_is_the_ostree_copy_of_an_owned_one(
        self,
    ):
        rpm = package("podman", "1-1")
        net = package("golang.org/x/net", "v0.50.0", "golang", OURS)
        where = "acquired package info from the following paths: "
        copy = package(
            "golang.org/x/net",
            "v0.50.0",
            "golang",
            OURS,
            at="copy",
            sourceInfo=f"{where}/sysroot/ostree/repo/objects/ab/cd.file",
        )
        self.sbom(RELEASE, rpm, net, copy, relationships=[owns(rpm, net)])
        self.green()
        self.sbom(RELEASE, rpm, copy)
        self.red("1 packages to update")
        stray = {**copy, "sourceInfo": f"{where}/usr/bin/stray"}
        self.sbom(RELEASE, rpm, net, stray, relationships=[owns(rpm, net)])
        self.red("1 packages to update")

    def test_an_sbom_that_would_match_nothing_fails(self):
        self.sbom(AZOTH)
        self.red("no package built by Fedora")
        self.sbom(package("grub2-common", "2.12-83.fc45"))
        self.red("does not tell the Fedora release")

    def test_a_fedora_release_without_advisories_fails(self):
        self.fx["advisories"]["fedora:46"] = {}
        self.sbom(package("fedora-release-common", "46-1"))
        self.red("no advisory for Fedora 46")

    def test_a_fixture_that_is_not_reported_fails_before_any_image(self):
        for name in ("grub2-common", "golang.org/x/net"):
            with self.subTest(name):
                advisories = self.fx["advisories"]["fedora:45"]
                kept = advisories.pop(name)
                self.assertNotIn(
                    "## ", self.red("the vulnerable fixture is not reported")
                )
                advisories[name] = kept

    def test_the_signature_of_a_project_key_is_required(self):
        self.fx["keys"] = []
        self.red("no matching signatures")
        self.assertNotIn("verify-attestation", (self.dir / "fx.json.log").read_text())

    def test_the_sbom_must_be_attested_by_the_image_workflow_for_this_digest(self):
        self.green()
        self.assertIn(
            r"^https://github\.com/acme/athanor/\.github/workflows/call\-system\-image\.yml"
            r"@refs/heads/(iso\-v0)$",
            (self.dir / "fx.json.log").read_text(),
        )
        self.fx["attested"] = {f"{IMAGE}@{D1}": [statement(D2, [RELEASE])]}
        self.red("not an SBOM of this digest")
        other = {**statement(D1, [RELEASE]), "predicateType": "https://slsa.dev/x"}
        self.fx["attested"] = {f"{IMAGE}@{D1}": [other]}
        self.red("not an SBOM of this digest")
        self.fx["attested"] = {}
        self.red("no matching attestations")

    def test_the_newest_attestation_of_a_digest_counts(self):
        old = statement(
            D1,
            [RELEASE, package("grub2-common", "2.12-83.fc45")],
            created="2026-01-01T00:00:00Z",
        )
        new = statement(D1, [RELEASE])
        for order in ([old, new], [new, old]):
            self.fx["attested"][f"{IMAGE}@{D1}"] = order
            self.green()

    def test_an_sbom_dated_in_the_future_fails(self):
        self.fx["attested"][f"{IMAGE}@{D1}"].append(
            statement(D1, [RELEASE], created="2999-01-01T00:00:00Z")
        )
        self.red("dated in the future")

    def test_every_trusted_branch_is_accepted(self):
        self.assertEqual(self.scan(TIER_TRUSTED_REFS="iso-v0 main").returncode, 0)
        self.assertIn(
            r"@refs/heads/(iso\-v0|main)$", (self.dir / "fx.json.log").read_text()
        )

    def test_no_trusted_branch_is_an_error(self):
        r = self.scan(TIER_TRUSTED_REFS="")
        self.assertEqual(r.returncode, 1)
        self.assertIn("names no branch", r.stderr)

    def test_a_missing_stable_is_named_and_a_missing_latest_fails(self):
        del self.fx["tags"][f"{IMAGE}:stable"]
        self.assertIn("athanor-system has no :stable", self.green())
        self.fx["tags"] = {}
        self.red(":latest does not exist")

    def test_what_cannot_be_read_fails(self):
        for text in (
            "db update",
            "db search",
            "sbom:",
            "inspect",
            "verify-attestation",
        ):
            with self.subTest(text):
                self.fx["errors"] = [text]
                self.assertIn("**Failed:** ", self.red("transport failure"))


if __name__ == "__main__":
    unittest.main()
