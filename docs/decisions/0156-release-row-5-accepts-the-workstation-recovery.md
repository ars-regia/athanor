---
id: ADR-0156
title: "Row 5 of the 1.0 plan accepts the documented workstation recovery while the github-release job is refused with HTTP 403"
date: 2026-12-13
status: accepted
issues: [1442]
areas: [release, process, build]
---

# 0156. Row 5 of the 1.0 plan accepts the documented workstation recovery while the github-release job is refused with HTTP 403

**Accepted** by the maintainer on 2026-12-13, in conversation, as option A of question 11 of the
decision briefs of that day (#1442).

## Context

Row 5 of `docs/operations/release-1.0.md` section 2 (the signed evidence bundle copied off GitHub at
promotion, D23) names, in its acceptance, `system/github-release.sh` and the job `github-release` of
`.github/workflows/promote-stable.yml`. [ADR-0131](0131-github-release-of-each-promotion.md) has that
job publish the GitHub Release of each promotion, with `contents: write` and in no environment.

The last promotion (run 44944210948, build run 44614591709, 2026-11-21) moved `:stable`, and the job
then failed three times on `gh release create` with `HTTP 403: Resource not accessible by
integration`. The same call had succeeded for 0.9 on 2026-10-24, and `system/github-release.sh` had not
changed since #776. The issue (#1442) rules out these causes:

- the job token's permissions, which the log shows as `Contents: write` and `Metadata: read`;
- organisation limits, which the maintainer checked;
- rulesets: `promotion-tags` holds only `update` and `deletion`, and no ruleset covers the creation of
  `refs/tags/promoted-*`;
- the tag: the maintainer created `promoted-44614591709` by hand before the third attempt, and the call
  still failed.

Immutable releases are off on the repository (read on 2026-12-13), and the default workflow permission is
`read`. The cause is not known. The maintainer published the Release from the workstation with
`system/github-release.sh publish` on the approved bundle of the run, after
`system/evidence-bundle.sh verify-dir`, and `docs/operations/github-settings.md` documents that
recovery ("Recovery from a `github-release` job refused with HTTP 403"). The 0.11 anchor promotion may
meet the same error.

`release-1.0.md` section 5 lets only a decision record change a row's acceptance.

## Decision

Decided by the maintainer on 2026-12-13, as recommended.

1. **For release 0.11 and release 1.0, row 5's acceptance is also met** when the job `github-release`
   of `promote-stable.yml` is refused with HTTP 403 and the maintainer publishes the Release by the
   recovery documented in `docs/operations/github-settings.md`. The acceptance still requires that
   `system/evidence-bundle.sh verify-dir` has verified the approved bundle before the publish, and that
   `system/github-release.sh publish` has accepted it.
2. **The Release's author is then the maintainer, not `github-actions[bot]`.** The maintainer accepts this.
3. **A GitHub support ticket about the 403 is the maintainer's action.** It is not a condition of this
   record, and #1442 stays open until the cause is found.
4. **Nothing else of row 5 changes.** The job, the script and the tests stay as the row names them.

## Alternatives rejected

- **Create the Release in the job with a GitHub App installation token** (`contents: write`). It costs a
  day and puts an App secret in the job, which is a CI credential change.
- **Investigate before 0.11**, for example by dispatching a scratch Release from a test workflow. It
  costs hours to days, and the cause may stay unknown.

## Consequences

- `docs/operations/release-1.0.md` row 5 takes the amendment in this pull request, marked with this record.
- `docs/operations/github-settings.md` gains a dated pointer to this record in its recovery paragraph.
- The evidence bundle and its signature are what row 5 protects, and `verify-dir` runs before the publish
  either way.
- The acceptance applies to 0.11 and 1.0 only. If the cause is found and fixed, the row's original
  acceptance applies again without a new record.
