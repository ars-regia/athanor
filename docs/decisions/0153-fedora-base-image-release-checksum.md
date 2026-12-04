---
id: ADR-0153
title: "fedora:45 enters the builds at the digest of Fedora's release container, verified through its GPG-signed checksum"
date: 2026-12-04
status: accepted
issues: [1724]
areas: [security, pipeline]
---

# 0153. fedora:45 enters the builds at the digest of Fedora's release container, verified through its GPG-signed checksum

**Accepted** by the maintainer with the pull request that records it. The maintainer decided on
2026-12-04, in conversation, that the trust in `fedora:45` is anchored on Fedora's signed release
checksum rather than on the registry; approving this record approves the decisions below,
including the exception of decision 7.

## Context

[ADR-0152](0152-upstream-base-image-signatures.md) admits `registry.fedoraproject.org/fedora:45`
unsigned (its decision 5) and names the merge card as the mitigation: every new digest merges only
with the maintainer's approval. That approval is not a control on what the digest points to. The
card shows a new hexadecimal digest, and reading it cannot tell Fedora's image from a substituted
one. What the bump actually trusts is the registry and the HTTPS connection the bot reads the
digest over. Under the rule "No fake security" of `AGENTS.md`, a record must not present the
approval as a check.

`fedora:45` is the base of Azoth's builder, boot and NVIDIA images, of the `nvidia-rpms` stage of
`system/Containerfile`, of Azoth's signer image and of the shell rig. Read on 2026-12-04:

- **The registry image is unsigned and moves daily.** There is no `.sig` tag for the index or for
  the amd64 manifest of `fedora:45`, on `registry.fedoraproject.org` or on `quay.io/fedora/fedora`.
  The OCI referrers API of quay.io returns an empty index for both digests. By contrast,
  `quay.io/fedora-ostree-desktops/base-atomic` carries 6492 `.sig` tags. The `45` tag was rebuilt
  that morning.
- **Fedora signs its release containers through a checksum file.**
  `pub/fedora/linux/releases/45/Container/x86_64/images/` holds
  `Fedora-Container-Base-Generic-45-1.4.x86_64.oci.tar.xz` and
  `Fedora-Container-Base-Generic-Minimal-45-1.4.x86_64.oci.tar.xz`, together with
  `Fedora-Container-45-1.4-x86_64-CHECKSUM`. That file is clearsigned by the Fedora 45 primary
  key: RSA 4096, fingerprint `4F50 A611 4CD5 C697 6A7F 1179 655A 4B02 F577 861E`, the
  fingerprint `fedoraproject.org/security/` publishes. `gpgv` verifies it, and the SHA-256 it
  gives for the Base-Generic archive matches the downloaded file. The archive's `index.json` names
  one manifest, `sha256:5dab15dabf50442527c7564bcc07f7cefdd45d709d5b358c6ad349fafe43e3a3`.
  `registry.fedoraproject.org/fedora` still serves that digest, untagged.
- **The same key already anchors the kernel.** `FEDORA_KEY_FPR` in `forge/specs/azoth/pins.env`
  is this fingerprint, against which `build.sh` and `lock.sh` check the kernel SRPM; each
  `toolchain.lock` names it in its `# key:` header, which `lock.sh` checks every locked RPM
  against, using the key file inside the base image.

## Decision

1. **A `fedora` base image is admitted only at the manifest digest of a Fedora release container
   whose checksum verifies.** The chain is:
   - the `CHECKSUM` file verifies with `gpgv` against the pinned key of decision 2;
   - the SHA-256 of the archive is read from the verified payload (`gpg --output`), never from
     the clearsigned text, for the exact file name;
   - the archive hashes to that value;
   - the digest of the single manifest in its `index.json` equals the `FROM` digest.

   The image is pulled from `registry.fedoraproject.org` by that digest. The digest addresses its
   content, so the registry and the connection need not be trusted.

2. **The Fedora 45 primary key is pinned in the repository** as
   `forge/specs/azoth/keys/upstream/fedora-45-primary.asc`. Its fingerprint is
   `4F50A6114CD5C6976A7F1179655A4B02F577861E` and the SHA-256 of the file
   `/usr/share/pki/rpm-gpg/RPM-GPG-KEY-fedora-45-primary` it copies is
   `846912c73a910dab32da8ef0c0d68cb89d11ff514f598d2d1dd96d04d58b2425`. The check compares the
   whole key file, not only its fingerprint, so the anchor does not rest on SHA-1. A revocation or
   a new key from Fedora does not reach the pinned file: either is a reviewed change. The maintainer confirms the fingerprint against Fedora's page before the
   file is committed. Like the key of ADR-0152, it is stop-and-ask under `AGENTS.md`.

3. **`images.toml` lists `registry.fedoraproject.org/fedora` with this anchor in place of
   `unsigned`:** the pinned key, the release directory and the exact archive name. `bump.py`
   checks the chain of decision 1 before it writes a digest. `bot_merge.py` checks it again from
   the archive, on its own, reading `images.toml` and the key from the base branch, never from the
   pull request's head, so no bot run's word is the anchor and a branch cannot change it. `gpgv`
   and the extraction of the payload run on one download, with a keyring that holds only the
   pinned key, and a payload that names the archive more than once is refused. A failure stops the
   bump or refuses the merge, with the image and the reason.

4. **The bump bot no longer moves `fedora:45`.** The anchor names one archive of
   `releases/45/` (compose 1.4 on 2026-12-04), so the digest stays until Athanor moves to the next
   Fedora release. That move,
   or a new release container Fedora publishes for 45, is a hand edit of `images.toml`, asked
   before it is made, and takes the same check.

5. **Every `fedora:45` pin moves to the release digest:**
   - the four stages the bot moves (builder, boot, NVIDIA, and `nvidia-rpms` in
     `system/Containerfile`);
   - the rig's pin, by hand;
   - the signer's pin, by hand, in a pull request of its own, asked before it is edited because
     the signer is a signing area.

   `fedora-minimal` (`forge/build/Containerfile`) moves the same way, to the Base-Generic-Minimal
   archive of the same checksum file: the `runtime` stage, pinned today by digest, and the
   `builder` stage, which today pulls `fedora-minimal:latest` without one.

6. **Packages newer than the release come only from signed RPMs.** The release's packages are
   frozen at its date.
   - A stage with a `toolchain.lock` keeps installing the exact RPMs the lock lists, checked
     against the key as today.
   - A stage without a lock that installs packages runs `dnf upgrade` first, with `gpgcheck`
     left on.
   - No Containerfile sets `--nogpgcheck` or `gpgcheck=0`. A check of the code pull request
     enforces this.

7. **The code is an exception to [ADR-0151](0151-own-allow-first-scope-of-1-0.md) decision 2**, as
   ADR-0152's was. Until it lands, `fedora:45` stays admitted unsigned, trusted through the
   registry and its HTTPS connection, and the merge card is not a check on its content.

## Consequences

- This record amends decision 5 of ADR-0152, and its `status` reads `amended by ADR-0153`.
  It also extends decision 1 of ADR-0152, whose list gains an anchor kind beside `key` and
  `unsigned`. Decisions 2 to 4 and 6 of ADR-0152 stand.
- The code pull request changes `bump.py`, `bot_merge.py`, `images.toml`, their tests, the
  Containerfiles of decision 5 and the toolchain locks their new base needs. Since the builder's
  base changes, the kernel is rebuilt, and that run needs the `signing-kernel` approval.
  `doc_pipeline.md` and `doc_threat_model.md` are corrected by amendments marked proposed.
- **Limits kept:**
  - Fedora's repository metadata is not signed (`repo_gpgcheck=0`), so a mirror can serve
    signed packages that are older than the newest. The metalink over HTTPS narrows this
    without closing it.
  - An older checksum file signed by the same key also verifies. The anchor names the exact
    archive and the release directory, so only that archive is accepted.
  - Fedora may stop serving the untagged digest. The pull then fails rather than taking another
    image, and the image would have to come from the archive itself.
  - Stages with a lock keep the release's packages that their lock does not name, glibc,
    OpenSSL and GnuPG among them, for the life of the release: `lock.sh` upgrades only the base
    packages its install pulls in, never runs a general upgrade. The signer is one of these stages. Today's daily image is fresher, so this trades
    freshness for a verified base.

Not taken:

- **Trusting the registry over HTTPS**, which was ADR-0152 decision 5: it checks the transport,
  not the content.
- **Copying the image to a registry of the project:** the digest already addresses the content,
  and a copy adds a registry write the bots are not given.
- **Checking the installed RPMs of the daily image** (`rpm -Va`): it misses files outside RPMs.
- **Building the base from RPMs:** a larger change, left to the own stack.
