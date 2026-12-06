"""Unit test of the two bump groups of bump.py (python3 -B -m unittest discover -s forge/specs/azoth/tests -v)."""

import hashlib
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

import yaml

AZOTH = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(AZOTH))
import bump  # noqa: E402

sys.path.insert(0, str(AZOTH.parents[1] / "scripts" / "tests"))
from signed_registry import RELEASE_ARCHIVE, fedora_release, release_anchor, release_key, stub_cosign  # noqa: E402

OLD, NEW = "sha256:" + "a" * 64, "sha256:" + "b" * 64
FEDORA = "registry.fedoraproject.org/fedora:43"
ATOMIC_REPO = "quay.io/fedora-ostree-desktops/base-atomic"
ATOMIC = ATOMIC_REPO + ":43"
PINS = """KERNEL_CHANNEL=stable
FEDORA_KERNEL_NVR=7.2.5-100.fc43
CACHYOS_RELEASE=cachyos-7.2.5-1
CACHYOS_CONFIG_COMMIT={c}
CACHYOS_PATCHES_COMMIT={p}
NVIDIA_OPEN_VERSION=615.71.09
NVIDIA_OPEN_COMMIT={o}
NVIDIA_LEGACY_VERSION=580.178.04
""".format(c="c" * 40, p="1" * 40, o="0" * 40)


class ClosedAdvisories(unittest.TestCase):
    """Upstream versions decide, in the repository of the image's Fedora release, as in the
    release's `candidate`."""

    INFO = (
        b'<updates><update type="security"><id>FEDORA-2026-aaaa</id><pkglist><package name="kernel"'
        b' version="7.2.8" release="100.fc43"/></pkglist></update></updates>'
    )

    def closes(self, old, new):
        pins, moved = {"FEDORA_KERNEL_NVR": old}, {"FEDORA_KERNEL_NVR": new} if new else {}
        with (
            mock.patch.object(bump, "fedora_version", lambda: 43),
            mock.patch.object(bump.release_class.PodmanSources, "updateinfo_of", lambda s, v: (None, self.INFO)),
        ):
            return bump.closed_advisories(pins, moved)

    def test_only_a_move_past_the_fixed_version_closes_it(self):
        self.assertEqual(self.closes("7.2.5-100.fc43", "7.2.8-100.fc43"), ["FEDORA-2026-aaaa"])
        self.assertEqual(self.closes("7.2.5-100.fc43", "7.2.7-100.fc43"), [])
        self.assertEqual(self.closes("7.2.8-100.fc43", "7.2.9-100.fc43"), [])
        self.assertEqual(self.closes("7.2.5-100.fc43", None), [])

    def test_an_unreadable_repository_fails_the_bump(self):
        self.INFO = b"not xml"
        with self.assertRaises(SystemExit):
            self.closes("7.2.5-100.fc43", "7.2.8-100.fc43")


class BumpGroups(unittest.TestCase):
    """A fake checkout: the open lock was republished at its pin (a system change), the legacy
    pin moves to a packaged release (a kernel change), the kernel pair moves to 7.2.8 and
    every base image has a new digest. fedora, anchored on its release (ADR-0153), never moves
    and is never fetched."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = pathlib.Path(tmp.name)
        self.pins = root / "pins.env"
        self.pins.write_text(PINS)
        self.kernel_md = root / "KERNEL.md"
        self.kernel_md.write_text("<!-- pins:begin -->\nold\n<!-- pins:end -->\n")
        self.kernel_cfs = []
        for name in ("builder", "boot", "nvidia"):
            cf = root / f"{name}.Containerfile"
            cf.write_text(f"FROM {FEDORA}@{OLD}\n")
            self.kernel_cfs.append(cf)
        self.system_cf = root / "system.Containerfile"
        self.system_cf.write_text(
            f"FROM {FEDORA}@{OLD} AS nvidia-rpms\nFROM {ATOMIC}@{OLD} AS system\n"
        )
        self.generated = []
        patches = {
            "PINS": self.pins,
            "KERNEL_MD": self.kernel_md,
            "GROUP_CONTAINERFILES": {
                "kernel": self.kernel_cfs,
                "system": [self.system_cf],
            },
            "lock_py": self.lock_py,
            "kernel_pair": lambda pins, notes: (
                "7.2.8",
                "7.2.8-100.fc43",
                "cachyos-7.2.8-1",
                "2026-09-30T00:00:00Z",
            ),
            "head_commit": lambda repo, path, until=None: (
                "c" * 40 if until else "2" * 40
            ),
            "maintained_series": lambda: {"7.2", "6.18"},
            "nvidia_open": lambda current: (current, "0" * 40),
            "toolkit_version": lambda: "1.20.1",
            "image_digest": self.image_digest,
            "closed_advisories": lambda pins, new: [],
            "download": self.download,
        }
        for name, value in patches.items():
            patcher = mock.patch.object(bump, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        # A stub cosign whose signature of base-atomic verifies with the right claim, as the
        # real one does at the digest system/Containerfile pins (ADR-0152).
        bin_dir, self.answers = root / "bin", root / "answers"
        bin_dir.mkdir()
        self.answers.mkdir()
        stub_cosign(bin_dir)
        (self.answers / "signer").write_text(ATOMIC_REPO + "\n")
        env = mock.patch.dict(os.environ, PATH=f"{bin_dir}:{os.environ['PATH']}", ANSWER_DIR=str(self.answers))
        env.start()
        self.addCleanup(env.stop)

    def image_digest(self, image, tag):
        self.assertNotEqual(image, "registry.fedoraproject.org/fedora")
        return NEW

    def download(self, url, out):
        raise AssertionError(f"the bump fetched {url}")

    def lock_py(self, command, branch, *rest, allowed=(0,)):
        code, stdout = 0, ""
        if command == "latest":
            stdout = "1.20.1\n" if branch == "container-toolkit" else "580.190.01\n"
        elif command == "verify" and branch == "open":
            code = bump.LOCK_STALE
        elif command == "generate":
            self.generated.append((branch, rest[-1]))
        return subprocess.CompletedProcess([], code, stdout=stdout, stderr="")

    def snapshot(self):
        return {
            p: p.read_text()
            for p in [self.pins, self.kernel_md, *self.kernel_cfs, self.system_cf]
        }

    def apply(self, group):
        before = self.snapshot()
        result = bump.compute(group)
        bump.apply(result)
        after = self.snapshot()
        return result, {p for p in before if before[p] != after[p]}

    def test_kernel_group_touches_only_its_files(self):
        result, touched = self.apply("kernel")
        self.assertEqual(touched, {self.pins, self.kernel_md})
        self.assertEqual(result["images"], {})
        self.assertIn("FEDORA_KERNEL_NVR=7.2.8-100.fc43", self.pins.read_text())
        self.assertEqual(result["locks"], {"legacy": "580.190.01"})
        self.assertEqual(self.generated, [("legacy", "580.190.01")])

    def test_a_closed_advisory_names_the_class_file_and_no_other_bump_does(self):
        result = bump.compute("kernel")
        self.assertNotIn("## Release class", bump.body(result))
        body = bump.body({**result, "closes": ["FEDORA-2026-aaaa", "FEDORA-2026-bbbb"]})
        self.assertIn(f"\n{bump.RELEASE_CLASS}\n", body)
        self.assertIn('advisories = ["FEDORA-2026-aaaa", "FEDORA-2026-bbbb"]\n', body)

    def test_the_workflow_stops_the_auto_merge_on_the_same_heading(self):
        workflow = AZOTH.parents[2] / ".github/workflows/kernel-bump.yml"
        self.assertIn(f"grep -q '^{bump.RELEASE_CLASS}$' body.md", workflow.read_text())

    def test_a_pair_from_another_fedora_release_says_the_key_must_move(self):
        self.assertFalse([n for n in bump.compute("kernel")["notes"] if "FEDORA_KEY_FPR" in n])
        pair = ("7.2.8", "7.2.8-100.fc44", "cachyos-7.2.8-1", "2026-09-30T00:00:00Z")
        with mock.patch.object(bump, "kernel_pair", lambda pins, notes: pair):
            notes = bump.compute("kernel")["notes"]
        self.assertIn(
            "kernel: 7.2.8-100.fc44 is a Fedora 44 build and FEDORA_KEY_FPR still names the Fedora 43 key, "
            "so prep fails; on this branch set it to the Fedora 44 key, make sure the base image ships that "
            "key's file, and run the steps of the prep job again by hand (doc_kernel_build.md, section 8)",
            notes,
        )

    def resolve_srpm_checksig(self, nvr, pinned_fpr, signer_fpr):
        """Runs the SRPM signature line of `lock.sh resolve` against a fake rpmkeys that imports
        any key file and reports the SRPM as signed by signer_fpr. The prep's lock step reaches
        that line after a bump because the `# kernel:` header of builder/toolchain.lock names
        FEDORA_KERNEL_NVR, so a moved NVR leaves that lock stale; this test does not check that part."""
        lock_sh = AZOTH / "lock.sh"
        line = [
            row.strip()
            for row in lock_sh.read_text().splitlines()
            if row.strip().startswith('checksig "$(release_key "${FEDORA_KERNEL_NVR')
        ]
        self.assertEqual(len(line), 1, "lock.sh resolve: the SRPM signature line moved")
        with tempfile.TemporaryDirectory() as tmp:
            tmp = pathlib.Path(tmp)
            (tmp / "bin").mkdir()
            rpmkeys = tmp / "bin" / "rpmkeys"
            rpmkeys.write_text(
                "#!/usr/bin/env bash\n"
                'if [[ $1 == --import ]]; then echo "$2" >> "$IMPORTED"; exit 0; fi\n'
                'echo "${*: -1}:"\n'
                'echo "    Header OpenPGP V4 RSA/SHA256 signature, key fingerprint: $SIGNER: OK"\n'
            )
            rpmkeys.chmod(0o755)
            script = (
                "set -euo pipefail; "
                f"eval \"$(sed -n '/^die()/,/^}}/p;/^release_key()/,/^}}/p;/^checksig()/,/^}}/p' {lock_sh})\"; "
                + line[0]
            )
            env = {
                "PATH": f"{tmp / 'bin'}:/usr/bin:/bin",
                "IMPORTED": str(tmp / "imported"),
                "SIGNER": signer_fpr,
                "FEDORA_KERNEL_NVR": nvr,
                "FEDORA_KEY_FPR": pinned_fpr,
                "work": str(tmp),
            }
            r = subprocess.run(
                ["bash", "-c", script], capture_output=True, text=True, env=env
            )
            return r, (tmp / "imported").read_text()

    def test_a_pair_from_another_fedora_release_fails_closed_on_the_pinned_key(self):
        # The note above says prep fails: the lock step checks the SRPM of the bumped NVR
        # against the key file of its release and the pinned FEDORA_KEY_FPR, so an fc46 pair
        # under the Fedora 45 key stops there, even when the builder ships the Fedora 46 key.
        f45, f46 = "4f50a6114cd5c6976a7f1179655a4b02f577861e", "6" * 40
        r, imported = self.resolve_srpm_checksig("7.4.1-300.fc46", f45, f46)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn(
            f"lock.sh: not signed by the Fedora key {f45}: kernel-7.4.1-300.fc46.src.rpm",
            r.stderr,
        )
        self.assertEqual(imported, "/usr/share/pki/rpm-gpg/RPM-GPG-KEY-fedora-46-primary\n")
        # Control: the same release under its own key passes.
        r, imported = self.resolve_srpm_checksig("7.3.3-300.fc45", f45, f45)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(imported, "/usr/share/pki/rpm-gpg/RPM-GPG-KEY-fedora-45-primary\n")

    def test_a_failed_lock_is_a_failed_prep_so_the_pull_request_still_opens(self):
        jobs = yaml.safe_load((AZOTH.parents[2] / ".github/workflows/kernel-bump.yml").read_text())["jobs"]
        steps = {step.get("name"): step for step in jobs["prep"]["steps"]}
        lock = steps["Toolchain lock for the new pins"]
        self.assertEqual(lock["id"], "lock")
        self.assertIn("lock.sh generate 2>&1 | tee prep.log || locked=false", lock["run"])
        self.assertIn('echo "locked=${locked}" >> "$GITHUB_OUTPUT"', lock["run"])
        for name in ("Build the kernel builder image", "Manifests for the new pins"):
            self.assertEqual(steps[name]["if"], "${{ steps.lock.outputs.locked == 'true' }}", name)
        prep = steps["Prep (signatures, patches, config gate)"]
        self.assertEqual(prep["env"]["LOCKED"], "${{ steps.lock.outputs.locked }}")
        self.assertRegex(prep["run"], r"if \[\[ \$LOCKED != true \]\]; then\s+outcome=FAIL")
        self.assertEqual(jobs["pr"]["needs"], ["kernel", "prep"])

    def test_the_manifests_and_prep_read_a_store_made_for_the_run(self):
        # The persistent store is written by other jobs; a manifest hashed from it could take
        # in a file no pinned URL served (#1179).
        jobs = yaml.safe_load((AZOTH.parents[2] / ".github/workflows/kernel-bump.yml").read_text())["jobs"]
        steps = {step.get("name"): step for step in jobs["prep"]["steps"]}
        for name in ("Manifests for the new pins", "Prep (signatures, patches, config gate)"):
            self.assertIn('-v "$RUNNER_TEMP/azoth:/var/cache/azoth"', steps[name]["run"], name)
        self.assertIn('mkdir "$RUNNER_TEMP/azoth"', steps["Manifests for the new pins"]["run"])
        for job in jobs.values():
            for step in job.get("steps", []):
                self.assertNotIn(".cache/azoth", step.get("run", ""), step.get("name"))

    def test_system_group_touches_only_its_files(self):
        result, touched = self.apply("system")
        self.assertEqual(touched, {self.system_cf})
        self.assertEqual(self.system_cf.read_text(), f"FROM {FEDORA}@{OLD} AS nvidia-rpms\nFROM {ATOMIC}@{NEW} AS system\n")
        self.assertEqual(result["new"], {})
        self.assertEqual(result["locks"], {"open": "615.71.09"})
        self.assertEqual(self.generated, [("open", "615.71.09")])

    def test_nvidia_pins_alone_leave_the_kernel_base_images_for_the_next_run(self):
        pair = ("7.2.5", "7.2.5-100.fc43", "cachyos-7.2.5-1", "2026-09-30T00:00:00Z")
        with (
            mock.patch.object(bump, "kernel_pair", lambda pins, notes: pair),
            mock.patch.object(bump, "head_commit", lambda repo, path, until=None: "c" * 40 if until else "1" * 40),
        ):
            result, touched = self.apply("kernel")
        self.assertEqual(result["new"], {"NVIDIA_LEGACY_VERSION": "580.190.01"})
        self.assertEqual(result["images"], {})
        self.assertEqual(touched, {self.pins, self.kernel_md})

    def cosign_calls(self):
        log = self.answers / "cosign.log"
        return log.read_text().splitlines() if log.exists() else []

    def refused(self, group, *reasons):
        """The bump stops naming every reason, and writes nothing."""
        before = self.snapshot()
        with self.assertRaises(SystemExit) as raised:
            bump.apply(bump.compute(group))
        for reason in reasons:
            self.assertIn(reason, str(raised.exception.code))
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(self.generated, [])

    def test_a_new_digest_of_a_signed_image_is_verified_by_its_key_first(self):
        self.apply("system")
        key = bump.UPSTREAM / "quay.io-fedora-ostree-desktops.pub"
        # The transparency log stays on: no flag but the key. The release-anchored fedora runs no cosign.
        self.assertEqual(self.cosign_calls(), [f"verify --key {key} {ATOMIC_REPO}@{NEW}"])

    def test_a_signature_that_does_not_verify_stops_the_bump(self):
        (self.answers / "signer").unlink()
        self.refused("system", f"{ATOMIC}@{NEW}", "the signature does not verify", "no signatures found")

    def test_a_trust_root_outage_stops_the_bump(self):
        (self.answers / "cosign_error").write_text("")
        self.refused("system", f"{ATOMIC}@{NEW}", "the signature does not verify", "502 Bad Gateway")

    def test_a_claim_for_another_repository_stops_the_bump(self):
        (self.answers / "signer").write_text("quay.io/fedora-ostree-desktops/silverblue\n")
        self.refused("system", f"{ATOMIC}@{NEW}", "docker-reference", "silverblue")

    def test_a_missing_cosign_stops_the_bump(self):
        with mock.patch.dict(os.environ, PATH=str(self.answers)):
            self.refused("system", f"{ATOMIC}@{NEW}", "cosign could not run")

    def test_a_cosign_that_hangs_stops_the_bump(self):
        hang = subprocess.TimeoutExpired(["cosign"], bump.COSIGN_TIMEOUT)
        with mock.patch.object(bump.subprocess, "run", side_effect=hang) as run:
            self.refused("system", f"{ATOMIC}@{NEW}", "cosign could not run", "timed out")
        self.assertEqual(run.call_args.kwargs["timeout"], 120)

    def test_an_empty_claim_list_stops_the_bump(self):
        (self.answers / "claims").write_text("[]\n")
        self.refused("system", f"{ATOMIC}@{NEW}", "cosign verified no claim")

    def test_one_claim_for_another_repository_among_good_ones_stops_the_bump(self):
        claim = '{{"critical":{{"identity":{{"docker-reference":"{}"}}}}}}'
        (self.answers / "claims").write_text(f"[{claim.format(ATOMIC_REPO)},{claim.format('quay.io/fedora-ostree-desktops/silverblue')}]\n")
        self.refused("system", f"{ATOMIC}@{NEW}", "docker-reference", "silverblue")

    def test_an_unlisted_upstream_image_stops_the_bump(self):
        for group, cf in (("system", self.system_cf), ("kernel", self.kernel_cfs[0])):
            with self.subTest(group=group):
                cf.write_text(cf.read_text() + f"FROM quay.io/evil/image:1@{OLD} AS evil\n")
                self.refused(group, "quay.io/evil/image is not listed in images.toml")
        self.assertEqual(self.cosign_calls(), [])

    def test_a_ref_at_two_digests_across_groups_is_not_an_error(self):
        for cf in self.kernel_cfs:
            cf.write_text(f"FROM {FEDORA}@{NEW}\n")
        # fedora:43 is at NEW in the kernel group and at OLD in the system group.
        self.assertEqual(bump.compute("system")["images"], {ATOMIC: {"old": OLD, "new": NEW}})

    def test_a_ref_at_two_digests_within_a_group_is_an_error(self):
        self.kernel_cfs[0].write_text(f"FROM {FEDORA}@{NEW}\n")
        with self.assertRaises(SystemExit):
            bump.compute("kernel")

    def test_the_command_line_requires_a_group(self):
        for argv in (["apply"], ["check", "--group"], ["apply", "--group", "all"]):
            with (
                self.subTest(argv=argv),
                mock.patch.object(sys, "argv", ["bump.py", *argv]),
            ):
                with self.assertRaises(SystemExit) as raised:
                    bump.main()
                self.assertIn("--group kernel|system", str(raised.exception.code))


class UpstreamImages(unittest.TestCase):
    """keys/upstream/images.toml lists every upstream image the bot pins, with the key the
    maintainer confirmed (ADR-0152)."""

    def test_every_image_the_bump_pins_is_listed(self):
        for group, containerfiles in bump.GROUP_CONTAINERFILES.items():
            for ref in bump.base_images(containerfiles):
                with self.subTest(group=group, ref=ref):
                    self.assertIsNone(bump.upstream_problem(ref))

    def test_base_atomic_has_the_confirmed_key_and_fedora_its_release_anchor(self):
        with open(bump.UPSTREAM_IMAGES, "rb") as f:
            images = bump.tomllib.load(f)
        self.assertEqual(images[ATOMIC_REPO], {"key": "quay.io-fedora-ostree-desktops.pub"})
        pem = (bump.UPSTREAM / images[ATOMIC_REPO]["key"]).read_bytes()
        self.assertEqual(hashlib.sha256(pem).hexdigest(), "16e8efd0da27327dc3bd6fc347822c6243dc0301a69ee43f931b00769baf8642")
        release = "https://dl.fedoraproject.org/pub/fedora/linux/releases/45/Container/x86_64/images/"
        minimal = "Fedora-Container-Base-Generic-Minimal-45-1.4.x86_64.oci.tar.xz"
        for repo, archive in (("fedora", RELEASE_ARCHIVE), ("fedora-minimal", minimal)):
            entry = images[f"registry.fedoraproject.org/{repo}"]
            self.assertTrue(bump.is_release(entry))
            self.assertEqual(entry, {"key": "fedora-45-primary.asc", "release": release,
                                     "checksum": "Fedora-Container-45-1.4-x86_64-CHECKSUM", "archive": archive})
        # The whole key file, not its SHA-1 fingerprint, is the anchor (ADR-0153, decision 2).
        key = (bump.UPSTREAM / "fedora-45-primary.asc").read_bytes()
        self.assertEqual(hashlib.sha256(key).hexdigest(), "846912c73a910dab32da8ef0c0d68cb89d11ff514f598d2d1dd96d04d58b2425")


class ReleaseAnchor(unittest.TestCase):
    """fedora is admitted only at the single manifest of the release archive that Fedora's
    clearsigned checksum file names (ADR-0153, decision 1), against a release directory on disk."""

    FEDORA = "registry.fedoraproject.org/fedora"

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = pathlib.Path(tmp.name)
        self.real_download = bump.download
        self.home = release_anchor(self, self.root, bump)

    def problem(self, digest=NEW, home=None, manifests=(NEW,), **release):
        fedora_release(self.root, home or self.home, manifests, **release)
        return bump.upstream_problem(f"{self.FEDORA}:45", digest)

    def test_the_release_digest_is_admitted(self):
        self.assertIsNone(self.problem())
        self.assertIsNone(bump.upstream_problem(f"{self.FEDORA}:45"))

    def test_a_checksum_file_changed_after_signing_is_refused(self):
        kind, reason = self.problem(tamper=True)
        self.assertEqual(kind, bump.SIGNATURE)
        self.assertIn("does not verify against fedora-45-primary.asc", reason)

    def test_a_checksum_file_signed_by_another_key_is_refused(self):
        other = self.root / "other"
        release_key(self, other)
        kind, reason = self.problem(home=other)
        self.assertEqual(kind, bump.SIGNATURE)
        self.assertIn("does not verify against fedora-45-primary.asc", reason)

    def test_an_archive_that_does_not_hash_to_the_signed_value_is_refused(self):
        kind, reason = self.problem(claimed="e" * 64)
        self.assertEqual(kind, bump.SIGNATURE)
        self.assertIn(f"{RELEASE_ARCHIVE} hashes to", reason)

    def test_a_payload_that_names_the_archive_twice_is_refused(self):
        kind, reason = self.problem(duplicate=True)
        self.assertEqual(kind, bump.SIGNATURE)
        self.assertIn("on 2 lines, not one", reason)

    def test_the_hash_is_read_from_the_verified_payload_not_from_the_file(self):
        problem = self.problem(outside=True)
        self.assertIsNotNone(problem, "the archive's line was read from unsigned text")
        self.assertEqual(problem[0], bump.SIGNATURE)
        self.assertIn("on 0 lines, not one", problem[1])

    def test_an_index_with_two_manifests_is_refused(self):
        kind, reason = self.problem(manifests=(NEW, OLD))
        self.assertEqual(kind, bump.SIGNATURE)
        self.assertIn("index.json names 2 manifests, not one", reason)

    def test_a_digest_other_than_the_archive_manifest_is_refused(self):
        kind, reason = self.problem(digest=OLD)
        self.assertEqual(kind, bump.REFERENCE)
        self.assertIn(f"names {NEW}, not {OLD}", reason)

    def test_a_missing_release_directory_is_refused(self):
        self.assertEqual(bump.upstream_problem(f"{self.FEDORA}:45", NEW)[0], bump.SIGNATURE)

    def problems(self, text, name="x.Containerfile"):
        fedora_release(self.root, self.home, (NEW,))
        cf = self.root / name
        cf.write_text(text)
        return bump.anchor_problems([cf])

    def test_a_from_at_the_anchor_digest_passes_and_stages_are_not_images(self):
        text = f"FROM {self.FEDORA}:45@{NEW} AS a\nFROM quay.io/other/image:1@{OLD}\nFROM a\nCOPY --from=a /x /x\nCOPY --from=0 /y /y\n"
        self.assertEqual(self.problems(text), [])

    def test_a_from_off_the_anchor_or_unpinned_is_refused(self):
        problems = self.problems(f"FROM {self.FEDORA}:45@{OLD} AS a\nFROM --platform=linux/amd64 {self.FEDORA}:latest AS b\n")
        self.assertEqual(len(problems), 2)
        self.assertIn(f"{self.FEDORA}:45@{OLD}: {self.FEDORA} is admitted only at {NEW}", problems[0])
        self.assertIn(f"{self.FEDORA}:latest: {self.FEDORA} is admitted only at {NEW}", problems[1])

    def test_an_indented_from_is_read(self):
        self.assertEqual(len(self.problems(f"   from {self.FEDORA}:45@{OLD}\n")), 1)

    def test_a_from_split_by_a_continuation_is_read(self):
        self.assertEqual(len(self.problems(f"FROM \\\n  {self.FEDORA}:45@{OLD} \\\n  AS a\n")), 1)

    def test_a_comment_inside_a_continuation_is_dropped(self):
        self.assertEqual(len(self.problems(f"FROM \\\n# the base\n  {self.FEDORA}:45@{OLD}\n")), 1)

    def test_onbuild_copy_from_an_image_is_read(self):
        self.assertEqual(len(self.problems(f"FROM scratch\nONBUILD COPY --from={self.FEDORA}:45@{OLD} /a /b\n")), 1)
        self.assertEqual(len(self.problems(f"FROM scratch\nonbuild RUN --mount=type=bind,from={self.FEDORA}:45,target=/f true\n")), 1)

    def test_an_arg_default_is_substituted(self):
        for ref in ("${B}", "$B", "${C:-" + f"{self.FEDORA}:45@{OLD}" + "}"):
            with self.subTest(ref=ref):
                self.assertEqual(len(self.problems(f"ARG B={self.FEDORA}:45@{OLD}\nFROM {ref}\n")), 1)
        self.assertEqual(self.problems(f"ARG B={self.FEDORA}:45@{NEW}\nFROM ${{B}}\n"), [])

    def test_a_from_that_is_one_variable_with_no_default_is_the_build_script_s(self):
        for text in ("ARG B\nFROM ${B}\n", "ARG B\nFROM $B AS b\n", "FROM ${B}\n"):
            with self.subTest(text=text):
                self.assertEqual(self.problems(text), [])

    def test_a_variable_inside_a_name_is_refused(self):
        for text in ("ARG REG\nFROM ${REG}/fedora:45\n", "ARG REG\nFROM quay.io/${REG}:45\n", "ARG N\nFROM registry.fedoraproject.org/${N}\n"):
            with self.subTest(text=text):
                self.assertEqual(len(self.problems(text)), 1)
        self.assertEqual(self.problems(f"ARG REG\nFROM ${{REG}}/athanor-forge-tier1-repo@{OLD}\n"), [])

    def test_a_variable_whose_default_names_fedora_is_read(self):
        for text in ("ARG B=fedora:45\nFROM ${B}\n", "ARG B=quay.io/fedora/fedora-minimal:45\nFROM $B\n", "FROM ${B:-fedora:45}\n"):
            with self.subTest(text=text):
                self.assertEqual(len(self.problems(text)), 1)

    def test_an_unresolvable_reference_outside_from_is_refused(self):
        for text in ("ARG B\nFROM scratch\nCOPY --from=${B} /a /b\n", "ARG B\nFROM scratch\nRUN --mount=type=bind,from=$B,target=/f true\n"):
            with self.subTest(text=text):
                self.assertEqual(len(self.problems(text)), 1)

    def test_copy_from_an_image_is_read(self):
        self.assertEqual(len(self.problems(f"FROM scratch\nCOPY --from={self.FEDORA}:45@{OLD} /etc/os-release /x\n")), 1)
        self.assertEqual(len(self.problems(f"FROM scratch\nADD --chown=0 --from={self.FEDORA}:45 /a /b\n")), 1)

    def test_run_mount_from_an_image_is_read(self):
        text = f"FROM scratch\nRUN --mount=type=bind,from={self.FEDORA}:45@{OLD},target=/f true\n"
        self.assertEqual(len(self.problems(text)), 1)

    def test_a_repository_in_upper_case_is_read(self):
        self.assertEqual(len(self.problems(f"FROM {self.FEDORA.upper()}:45@{OLD}\n")), 1)

    def test_fedora_from_another_registry_is_refused(self):
        for ref in ("quay.io/fedora/fedora:45", "fedora:45", "docker.io/library/fedora-minimal:45"):
            with self.subTest(ref=ref):
                self.assertIn("is admitted only from", self.problems(f"FROM {ref}\n")[0])

    def test_dockerfiles_and_suffixed_names_are_build_files(self):
        for name in ("Dockerfile", "Containerfile", "Containerfile.rig", "x.containerfile", "a/b/y.Dockerfile"):
            with self.subTest(name=name):
                self.assertTrue(bump.is_build_file(name))
        for name in ("test_containerfile_gpgcheck.py", "containerfiles.md"):
            with self.subTest(name=name):
                self.assertFalse(bump.is_build_file(name))

    def files_to_check(self, changed):
        tree = "Dockerfile\0forge/x.containerfile\0system/Containerfile\0system/build.sh\0.github/workflows/pr.yml\0README.md\0"
        answers = {"diff": "\0".join(changed) + "\0", "ls-files": tree}

        def run(argv, **kw):
            return subprocess.CompletedProcess(argv, 0, stdout=answers[argv[3]], stderr="")

        with mock.patch.object(bump.subprocess, "run", side_effect=run):
            return bump.build_files_to_check("base")

    def test_every_build_file_is_checked_when_one_or_the_anchors_change(self):
        root = AZOTH.parents[2]
        every = [root / "Dockerfile", root / "forge/x.containerfile", root / "system/Containerfile"]
        scripts = [root / "system/build.sh", root / ".github/workflows/pr.yml"]
        with mock.patch.object(bump, "UPSTREAM", root / "forge/specs/azoth/keys/upstream"):
            self.assertEqual(self.files_to_check(["forge/x.containerfile"]), (every, scripts))
            self.assertEqual(self.files_to_check(["system/build.sh"]), (every, scripts))
            self.assertEqual(self.files_to_check([".github/workflows/pr.yml"]), (every, scripts))
            self.assertEqual(self.files_to_check(["forge/specs/azoth/keys/upstream/images.toml"]), (every, scripts))
            self.assertEqual(self.files_to_check(["README.md"]), ([], []))

    def test_the_changed_command_fails_on_a_reference_off_the_anchor(self):
        fedora_release(self.root, self.home, (NEW,))
        cf = self.root / "Dockerfile"
        cf.write_text(f"FROM {self.FEDORA}:45@{OLD}\n")
        argv = ["bump.py", "anchor", "--changed", "base"]
        with mock.patch.object(sys, "argv", argv), mock.patch.object(bump, "build_files_to_check", lambda base: ([cf], [])):
            with self.assertRaises(SystemExit) as raised:
                bump.main()
        self.assertIn(f"is admitted only at {NEW}", raised.exception.code)
        cf.write_text(f"FROM {self.FEDORA}:45@{NEW}\n")
        with mock.patch.object(sys, "argv", argv), mock.patch.object(bump, "build_files_to_check", lambda base: ([cf], [])):
            bump.main()

    def test_build_arg_for_a_from_variable_is_checked(self):
        fedora_release(self.root, self.home, (NEW,))
        cf = self.root / "Containerfile"
        cf.write_text("ARG BASE\nFROM ${BASE}\n")
        script = self.root / "build.sh"

        def check(body):
            script.write_text(body)
            return bump.anchor_problems([cf], [script], root=self.root)

        self.assertEqual(check(f'podman build --build-arg "BASE={self.FEDORA}:45@{NEW}" .\n'), [])
        self.assertEqual(check('podman build --build-arg "OTHER=$FROM_ENV" .\n'), [])
        self.assertEqual(check('# podman build --build-arg "BASE=fedora:45"\n'), [])
        for bad in (
            f'podman build --build-arg "BASE={self.FEDORA}:45" .\n',
            f'podman build --build-arg=BASE={self.FEDORA}:45@{OLD} .\n',
            "podman build --build-arg 'BASE=fedora:45' .\n",
            'podman build --build-arg "BASE=$ACC_BASE" .\n',
            'podman build --build-arg BASE=${ENV_IMAGE} .\n',
            'podman build "--build-arg" "BASE=$(cat image.txt)" .\n',
        ):
            with self.subTest(bad=bad):
                self.assertEqual(len(check(bad)), 1)

    def test_build_arg_for_stage_selector_is_not_treated_as_image(self):
        fedora_release(self.root, self.home, (NEW,))
        cf = self.root / "Containerfile"
        cf.write_text(
            f"ARG GPU=none\nFROM {self.FEDORA}:45@{NEW} AS gpu-none\nFROM gpu-${{GPU}} AS final\n"
        )
        script = self.root / "build.sh"
        script.write_text('podman build --build-arg "GPU=$GPU" .\n')
        self.assertEqual(bump.anchor_problems([cf], [script], root=self.root), [])

    def test_build_arg_allow_list_has_no_stale_entry_and_only_shrinks(self):
        self.assertLessEqual(len(bump.BUILD_ARG_ALLOWED), 3)
        root = AZOTH.parents[2]
        tracked = subprocess.run(
            ["git", "-C", str(root), "ls-files", "-z"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout.split("\0")
        from_vars = set()
        for name in tracked:
            if name and bump.is_build_file(name):
                from_vars.update(bump.from_variables((root / name).read_text()))
        found = set()
        for name in tracked:
            if name and bump.is_build_arg_source(name):
                for var, _ in bump.build_arg_references((root / name).read_text(), from_vars):
                    found.add((name, var))
        self.assertEqual(sorted(set(bump.BUILD_ARG_ALLOWED) - found), [])

    def test_a_short_transfer_is_fetched_again_and_then_refused(self):
        class Response:
            headers = {"Content-Length": "4"}

            def __init__(self, body):
                self.body = [body]

            def read(self, _):
                return self.body.pop() if self.body else b""

            def __enter__(self):
                return self

            def __exit__(self, *_):
                return False

        out = self.root / "file"
        bodies = [b"abc", b"abcd"]
        with mock.patch.object(bump.urllib.request, "urlopen", lambda url, timeout: Response(bodies.pop(0))):
            self.assertEqual(self.real_download("u", out), hashlib.sha256(b"abcd").hexdigest())
        with mock.patch.object(bump.urllib.request, "urlopen", lambda url, timeout: Response(b"abc")):
            with self.assertRaises(OSError) as raised:
                self.real_download("u", out)
        self.assertIn("3 of 4 bytes received, 3 times", str(raised.exception))

    def test_the_anchor_command_prints_the_verified_digest_or_fails(self):
        fedora_release(self.root, self.home, (NEW,))
        with mock.patch.object(sys, "argv", ["bump.py", "anchor", self.FEDORA]), mock.patch("builtins.print") as printed:
            bump.main()
        printed.assert_called_once_with(NEW)
        fedora_release(self.root, self.home, (NEW,), tamper=True)
        with mock.patch.object(sys, "argv", ["bump.py", "anchor", self.FEDORA]):
            with self.assertRaises(SystemExit) as raised:
                bump.main()
        self.assertIn(f"{self.FEDORA}: the release anchor does not verify", raised.exception.code)


if __name__ == "__main__":
    unittest.main()
