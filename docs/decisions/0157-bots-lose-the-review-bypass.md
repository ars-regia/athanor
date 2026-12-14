---
id: ADR-0157
title: "athanor-bots is no longer a bypass actor of product-review: every bot merge waits for the maintainer's review"
date: 2026-12-13
status: accepted
issues: [1457]
areas: [process, security, build]
---

# 0157. athanor-bots is no longer a bypass actor of product-review: every bot merge waits for the maintainer's review

**Accepted** by the maintainer on 2026-12-13, in conversation, as option A of question 12 of the
decision briefs of that day (#1457). The maintainer had decided the direction on 2026-11-22, with an
amending record first; this is that record.

## Context

[ADR-0108](0108-bots-github-app.md) decision 3 makes the administrator role and `athanor-bots`
bypass actors of the ruleset `product-review`, in pull request mode, so that the bots merge a pull
request of their own shape without a review once `forge/scripts/bot_merge.py` has checked every
changed line and the required checks. ADR-0108 rejected the alternative "no bypass, with the
maintainer approving every bot pull request", on the ground that the shape checks prove more about
a version bump than a click does.

Since then the maintainer's rule for the pull requests that Claude merges has gone the other way.
`.claude/rules/merging.md` (decision of 2026-11-19) requires, for every pull request opened by
`app/athanor-bots` (the system, kernel, spec, nixpkgs, Smithay and cosmic-comp bumps), an audit at its
head and then an `APPROVED` review by `hr-mes`, whatever its paths. The same file lets the bot merges
of `forge/scripts/bot_merge.py` "keep their own rules", and those rules already hold the review:
`forge/scripts/bot_merge.py#require_owner_approval` refuses to merge until a code owner has approved
at `HEAD_SHA`. `.github/CODEOWNERS` starts with `* @hr-mes`, so only `docs/superpowers/plans/` and
`docs/spikes/` have no owner (ADR-0107), and no bot touches them. `.github/settings/rulesets.json`
still lists the App (integration 5253226) among the bypass actors of `product-review`, a ruleset
power that the script does not use. The change therefore removes a latent power and closes the two
unowned paths; it alters no merge that happens today.

The same maintainer decision of 2026-11-22 covers #1456, the `signing` environment alias. It folds
into steps 3 and 4 of the image key rotation (`docs/operations/secrets.md` ENV6, section 4.1) and is
not part of this record.

## Decision

Decided by the maintainer on 2026-12-13, as recommended.

1. **`athanor-bots` is removed as a bypass actor of `product-review`.** The administrator role stays.
2. **Every system or spec bump that `forge/scripts/bot_merge.py` merges waits for the maintainer's
   review**, as the pull requests that Claude merges already do: an `APPROVED` review by the maintainer
   at the head the script merges, whatever the paths of the pull request.
3. **Nothing else of ADR-0108 decision 3 changes.** `product-branches` keeps its integrity rules with no
   bypass actor, and nothing lets the bots skip `gate`. The ruleset `bot-branches`, which lets only the
   App write the branches `bot_merge.py` merges, keeps its bypass actor: it covers writing those
   branches and not the review.

## Alternatives rejected

- **Keep the bypass** (ADR-0108 decision 3 as written). The App then keeps a ruleset power, to
  merge past the code-owner review, that `bot_merge.py` does not use and nothing needs, and the two
  unowned paths stay mergeable without a review, while the same kind of pull request, merged by
  Claude, needs the maintainer's review.

## Consequences

This record changes no code and no ruleset. The follow-up is:

- `forge/scripts/bot_merge.py` requires the maintainer's `APPROVED` review at `HEAD_SHA` for every pull
  request it merges, including one on paths with no code owner, and its header and the comment on the
  bypass actor are corrected. The script lands first.
- Then `.github/settings/rulesets.json` drops the App from the bypass actors of `product-review`, and the
  maintainer applies it with `scripts/github-settings/ghsettings.py`, as ADR-0108 prescribed for the
  original ruleset.
- The places that name the bots App as a bypass actor of `product-review`, or rely on it, are brought in
  line in those changes: `docs/architecture/doc_ci.md` line 78, `docs/architecture/doc_pipeline.md`
  line 218 (the kernel bump's `--auto` merge), `docs/architecture/doc_kernel_build.md` K5,
  `.github/workflows/kernel-bump.yml` lines 251 to 284, `docs/operations/github-settings.md` line 228
  (the `rulesets.json` row), and `.claude/rules/merging.md`, which lets the bot merges keep their own
  rules. `doc_pipeline.md` PL4 and PQ5 name only the Admin role and need no change.
- A kernel bump that `kernel-bump.yml` arms with `gh pr merge --auto` waits for the maintainer's review
  as well: ADR-0108 notes that whether GitHub applies the enabler's bypass to auto-merge is not
  documented, and without the bypass the question no longer arises.
- ADR-0108's `status` names this record as the one that amends its decision 3.
- #1456 is not part of this record; it follows the key rotation (`secrets.md` section 4.1, steps 3 and 4).
