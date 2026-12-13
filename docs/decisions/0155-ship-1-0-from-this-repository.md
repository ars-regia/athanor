---
id: ADR-0155
title: "Release 1.0 ships from this repository; the fresh repository waits until after 1.0"
date: 2026-12-13
status: accepted
issues: [1656]
areas: [process, security, build, signing]
---

# 0155. Release 1.0 ships from this repository; the fresh repository waits until after 1.0

**Accepted** by the maintainer on 2026-12-13, in conversation, as option A of question 15 of the
decision briefs of that day (#1656). It reverses the plan of 2026-10-08.

## Context

On 2026-10-08 the maintainer decided that the name `main` returns with a fresh repository at the 1.0
tag, and that the old repository stays as a read-only archive ([ADR-0098](0098-update-delivery-ci-operations-batch-4.md),
Branching; `docs/operations/branching.md` section 3). [ADR-0126](0126-toolkit-ready-to-leave-the-repository.md)
decision 1 assumes the same move. The move has no decision record of its own:
`doc_pipeline.md`, in the paragraph after PB4b, calls it "planned but not yet a decision record" and
says it "must settle its own baseline".

The pipeline's verifiers pin this repository in the identities they trust:

- `system/kernel-artifacts.sh` builds its workflow identity from `GITHUB_REPOSITORY`, default
  `ars-regia/athanor`, and trusts the refs of `KERNEL_TRUSTED_REFS`, default `iso-v0` (BRN6).
- `system/tier-digests.sh` builds the same identity for the system images and trusts the refs of
  `TIER_TRUSTED_REFS`, default `iso-v0`.
- `system/evidence-bundle.sh` verifies the evidence bundle with `--certificate-identity` set to
  `promote-stable.yml@refs/heads/${RELEASE_BRANCH:-iso-v0}` of the same repository.

A fresh repository at the 1.0 tag changes those identities, the registry owner and the baseline of the
key-2 markers (PB4b) in the release that is also the first signed with key 2 alone
([ADR-0128](0128-row-7-and-key-2-in-1-0.md); PB5b). Machines trust only the project key
([ADR-0096](0096-kernel-artefacts-project-key.md)), so the images' consumers are not affected by an
identity change; the in-pipeline verifiers are.

## Decision

Decided by the maintainer on 2026-12-13, as recommended.

1. **Release 1.0 ships from this repository**, `ars-regia/athanor`, from the product branch `iso-v0`.
2. **The fresh repository is deferred to after 1.0.** It is not part of 1.0 and has no date. When it is
   planned, its own decision record states what moves, the archive of this repository, the new
   identities in every verifier, the registry owner and the baseline of the key-2 markers.
3. **`iso-v0` stays the product branch.** The name `main` does not return at the 1.0 tag, and option A
   of `branching.md` section 3 (keep `iso-v0`; `main` archived as `archive/main-2026-08-31` and deleted)
   stands as the current state, not as a stage before the move.
4. **This reverses the plan of 2026-10-08** that the name `main` returns with a fresh repository at the
   1.0 tag.

## Alternatives rejected

- **The fresh repository at the 1.0 tag, as planned.** About a week of work, and the in-pipeline
  identities (`kernel-artifacts.sh`, `tier-digests.sh`, `evidence-bundle.sh`) would change at the release
  that also changes the key.
- **Drop the fresh repository for good, and rename `iso-v0` to `main` after 1.0.** It settles the
  question the maintainer chose to leave open, and the rename's work would still come later.

## Consequences

- The first key-2 release changes no signing identity, no registry owner and no marker baseline: one
  trust change, the key, lands at 1.0, and the identity change, if it comes, lands in a release of its
  own.
- Dated pointers, with no other change to their text, mark the documents that assume the move:
  ADR-0098 (Branching), ADR-0126 decision 1, `docs/operations/branching.md` section 3 and the paragraph
  of `doc_pipeline.md` after PB4b. The `status` of ADR-0098 and ADR-0126 names this record.
- ADR-0126's rule 7, the toolkit's own repository, is unchanged; only its sentence that a toolkit that
  meets the rule "by then" does not enter the fresh repository no longer has a 1.0 tag to refer to.
- The defaults of `KERNEL_TRUSTED_REFS`, `TIER_TRUSTED_REFS` and `RELEASE_BRANCH` stay `iso-v0`.
- This record closes #1656.
