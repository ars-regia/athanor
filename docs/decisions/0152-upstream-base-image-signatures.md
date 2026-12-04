---
id: ADR-0152
title: "The bump bot verifies the signature of an upstream base image before it pins the image's digest"
date: 2026-12-03
status: amended by ADR-0153
issues: [1724]
areas: [security, pipeline]
---

# 0152. The bump bot verifies the signature of an upstream base image before it pins the image's digest

**Accepted** by the maintainer with the pull request that records it. The maintainer decided on
2026-12-03, in conversation, the trust anchor of each upstream image, that this record comes
before the code (#1724), and that the code is an exception to ADR-0151's freeze of new CI work
(decision 7); approving the record approves them.

## Context

[ADR-0096](0096-kernel-artefacts-project-key.md) decides how a verifier outside the pipeline
trusts what Athanor publishes: only through the project key. It says nothing about what Athanor
takes in. Upstream images enter the builds by digest, and the bump bot moves two of them, in the
Containerfiles of `GROUP_CONTAINERFILES` (`forge/specs/azoth/bump.py`):

- `quay.io/fedora-ostree-desktops/base-atomic:45`, the base of the system image
  (`system/Containerfile:80`).
- `registry.fedoraproject.org/fedora:45`, the base of the build stages of `system/Containerfile`
  and of Azoth's builder, boot and NVIDIA images.

Others are pinned by hand and change only through a reviewed pull request: `fedora:45` in Azoth's
signer image and in the shell rig, each at a digest of its own, `fedora-minimal` in
`forge/build/Containerfile:49`, and `bootc-image-builder` in `forge/scripts/build_iso.sh:22` and
`system/scripts/build_bib.sh:7`. This record is about the images the bot moves.

The bump bot reads each new digest from the registry's manifest header and checks only its form
(`forge/specs/azoth/bump.py:428-440`, `image_digest`). `bot_merge.py` checks only that the
changed lines of `system/Containerfile` are `FROM` digests of the same images and stages
(`forge/scripts/bot_merge.py:154-168`, `check_system`). Nothing reads what a digest points to,
so the maintainer's approval of the merge card is today the only control on a new base image.

What upstream signs, read on 2026-12-03:

- **`base-atomic`** carries a cosign signature made with a key, not a keyless certificate:
  `cosign verify` with a certificate identity fails with "empty key". The key is
  `quay.io-fedora-ostree-desktops.pub`, published at the root of the GitLab project
  `fedora/ostree/ci-test`, whose README gives the matching containers policy (`sigstoreSigned`,
  `keyPath`, `matchRepository`). `cosign verify --key` with that key verifies the digest pinned
  at `system/Containerfile:80`, `sha256:15904a05…8d24`, with the claim's `docker-reference`
  `quay.io/fedora-ostree-desktops/base-atomic`, its claim included in the transparency log. The
  README calls these
  images unofficial, and the project's history is rewritten with forced pushes, so the key
  cannot be fetched again as an anchor: it is pinned in this repository.
- **`fedora:45`** carries no sigstore signature: no `.sig` attachment for its digest on
  `registry.fedoraproject.org` or on `quay.io/fedora/fedora:45`, and `cosign verify` finds none.

## Decision

1. **Every upstream image the bump bot pins is listed in the repository with its trust anchor**,
   in `forge/specs/azoth/keys/upstream/images.toml`: a public key in the same directory, or
   `unsigned` with the reason. The list is the only place an upstream image is admitted; a `FROM`
   of an upstream image it does not list fails the bump.

2. **`base-atomic` is verified against Fedora's ostree-desktops key, pinned in the repository.**
   The file is `forge/specs/azoth/keys/upstream/quay.io-fedora-ostree-desktops.pub` (ECDSA P-256;
   SHA-256 of the PEM file
   `16e8efd0da27327dc3bd6fc347822c6243dc0301a69ee43f931b00769baf8642`, of its DER key
   `c2596e2746a3659bee4766205b82ac9b356c044f43415f878fc57506593484a8`), a fingerprint the
   maintainer confirmed on 2026-12-03. The verification checks the transparency log, as
   `cosign verify --key` does by default, and requires the claim's `docker-reference` to be the
   listed repository, since the key signs every image of the namespace.

3. **The bot verifies before it writes.** `bump.py` verifies the signature of every new digest of
   a signed image before the digest enters a file. A failure stops the bump with the image and
   the reason, and opens no pull request: it fails closed.

4. **`bot_merge.py` verifies again**, in the job of `.github/workflows/bot-merge.yml` that runs it.
   A bot pull request whose `FROM` digest of a signed image does not verify is refused, so a
   branch changed after the bot wrote it cannot carry an unverified base.

5. **`fedora:45` is accepted unsigned and recorded as such.** Its mitigation is the merge card:
   every new digest merges only with the maintainer's approval at the card's head. When Fedora
   signs the image, a commit moves it to a key in the list of decision 1.

6. **The pinned key is a key of this repository for the rules of `AGENTS.md`.** It lives, with the
   list of decision 1, under `forge/specs/azoth/keys/`, which `AGENTS.md` already lists as
   stop-and-ask, so changing the key or marking an image `unsigned` is asked before it is edited.
   The directory is not `system/keys/`, whose keys the image ships and trusts as image keys, and
   which `verify.py` keeps to `*.pub` files; a rotation upstream makes the bump fail until the
   maintainer approves the new key.

7. **The code is an exception to [ADR-0151](0151-own-allow-first-scope-of-1-0.md) decision 2.** That
   decision freezes new CI work until `forge/config/own-allow.txt` is empty; this work goes ahead
   now, since until it lands the merge card is the only control on a new base image.

## Consequences

- `forge/specs/azoth/bump.py`, `forge/scripts/bot_merge.py` and their tests change; the test
  registry of `forge/scripts/tests/signed_registry.py` serves a signed and an unsigned image, and
  a digest whose signature does not verify fails both scripts.
- `doc_pipeline.md` records the verification in the bump bot's section, and `doc_threat_model.md`
  names the upstream base image as an input with its control, each by an amendment with its marker
  in the pull request that carries the code.
- `scripts/ci/kernel_unchanged.py` compares `forge/specs/azoth/keys` as one tree, so a change to
  the key or the list would count as a kernel change and rebuild the kernel; the code pull request
  leaves `keys/upstream/` out of that comparison.
- Limits kept: the check sets no bound on how old a signature may be, so a registry that serves
  an older digest the key signed passes it, and the card shows the digest for the maintainer to
  judge. The transparency log is trusted through the Sigstore root built into cosign, whose
  version and SHA-256 `scripts/ci/install-tools.sh` pins.

Not taken:

- **Fetching the key from upstream at each run:** the project that publishes it rewrites its
  history, so the anchor would move without a commit here.
- **Keyless verification:** the image is not signed keyless.
- **Refusing `fedora:45` until Fedora signs it:** every builder and kernel bump would stop for an
  unknown time.
