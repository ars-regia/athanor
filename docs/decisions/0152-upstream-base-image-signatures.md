---
id: ADR-0152
title: "The bump bot verifies the signature of an upstream base image before it pins the image's digest"
date: 2026-12-03
status: accepted
issues: [1724]
areas: [security, pipeline]
---

# 0152. The bump bot verifies the signature of an upstream base image before it pins the image's digest

**Accepted** by the maintainer with the pull request that records it. The maintainer decided on
2026-12-03, in conversation, the trust anchor of each upstream image and that this record comes
before the code (#1724); approving the record approves them.

## Context

[ADR-0096](0096-kernel-artefacts-project-key.md) decides how a verifier outside the pipeline
trusts what Athanor publishes: only through the project key. It says nothing about what Athanor
takes in. Two upstream images enter every build by digest:

- `quay.io/fedora-ostree-desktops/base-atomic:45`, the base of the system image
  (`system/Containerfile:80`).
- `registry.fedoraproject.org/fedora:45`, the base of the build stages of `system/Containerfile`,
  of Azoth's builder, NVIDIA and signer images and of the shell rig.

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
  `keyPath`, `matchRepository`). `cosign verify --key` with that key verifies the pinned digest
  `sha256:6425035b…2276`, its claim included in the transparency log. The README calls these
  images unofficial, and the project's history is rewritten with forced pushes, so the key
  cannot be fetched again as an anchor: it is pinned in this repository.
- **`fedora:45`** carries no sigstore signature: no `.sig` attachment for its digest on
  `registry.fedoraproject.org` or on `quay.io/fedora/fedora:45`, and `cosign verify` finds none.

## Decision

1. **Every upstream image the bump bot pins is listed in the repository with its trust anchor**:
   a public key, or `unsigned` with the reason. The list is the only place an upstream image is
   admitted; a `FROM` of an upstream image it does not list fails the bump.

2. **`base-atomic` is verified against Fedora's ostree-desktops key, pinned in the repository.**
   The file is `quay.io-fedora-ostree-desktops.pub` (ECDSA P-256; SHA-256 of the PEM file
   `16e8efd0da27327dc3bd6fc347822c6243dc0301a69ee43f931b00769baf8642`, of its DER key
   `c2596e2746a3659bee4766205b82ac9b356c044f43415f878fc57506593484a8`), committed only after the
   maintainer confirms that fingerprint. The verification checks the transparency log, as
   `cosign verify --key` does by default.

3. **The bot verifies before it writes.** `bump.py` verifies the signature of every new digest of
   a signed image before the digest enters a file. A failure stops the bump with the image and
   the reason, and opens no pull request: it fails closed.

4. **`bot_merge.py` verifies again.** A bot pull request whose `FROM` digest of a signed image does
   not verify is refused, so a branch changed after the bot wrote it cannot carry an unverified
   base.

5. **`fedora:45` is accepted unsigned and recorded as such.** Its mitigation is the merge card:
   every new digest merges only with the maintainer's approval at the card's head. When Fedora
   signs the image, a commit moves it to a key in the list of decision 1.

6. **The pinned key is a key of this repository for the rules of `AGENTS.md`.** Changing or
   rotating it is stop-and-ask, and a rotation upstream makes the bump fail until the maintainer
   approves the new key.

## Consequences

- `forge/specs/azoth/bump.py`, `forge/scripts/bot_merge.py` and their tests change; the test
  registry of `forge/scripts/tests/signed_registry.py` serves a signed and an unsigned image, and
  a digest whose signature does not verify fails both scripts.
- `doc_pipeline.md` records the verification in the bump bot's section, and `doc_threat_model.md`
  names the upstream base image as an input with its control, each by an amendment with its marker
  in the pull request that carries the code.
- Open for the maintainer: ADR-0151 decision 2 freezes new CI work until `forge/config/own-allow.txt`
  is empty, unless it blocks a merge. Whether this work waits for the list or is an exception is
  decided with this record.

Not taken:

- **Fetching the key from upstream at each run:** the project that publishes it rewrites its
  history, so the anchor would move without a commit here.
- **Keyless verification:** the image is not signed keyless.
- **Refusing `fedora:45` until Fedora signs it:** every builder and kernel bump would stop for an
  unknown time.
