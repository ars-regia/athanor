# GitHub settings as code

| Field | Value |
| --- | --- |
| Purpose | Which GitHub settings of the repository are kept in files, and how to export, compare and apply them |
| Owner | the maintainer (`@hr-mes`) |
| Status | revision 2, 2026-10-08. Sections 1 to 5 are fact; section 6 is decided ([ADR-0098](../decisions/0098-update-delivery-ci-operations-batch-4.md)) and its file changes and hand deletions are not made yet |
| Depends on | `docs/operations/secrets.md` for secret values (separate change) |
| Defines | GHS1 to GHS10 |

## 1. What is managed

The files under [.github/settings/](../../.github/settings/) are the desired state. One file per area, keys sorted, no ids, URLs, timestamps or counts. [ghsettings.py](../../scripts/github-settings/ghsettings.py) reads and writes them through `gh api`.

| Id | File | Content | Read from |
| --- | --- | --- | --- |
| GHS1 | `repository.json` | Default branch, visibility, merge methods and commit titles, auto-merge, update branch, delete branch on merge, features (issues, projects, wiki, discussions), template, sign-off, forking, description, homepage, topics, `security_and_analysis`, Dependabot alerts (`vulnerability_alerts`), private vulnerability reporting | `repos/{r}`, `repos/{r}/vulnerability-alerts` (204 or 404), `repos/{r}/private-vulnerability-reporting` |
| GHS2 | `branch-protection.json` | Classic branch protection of every protected branch, keyed by branch name, including required signatures | `repos/{r}/branches?protected=true`, `.../branches/{b}/protection` |
| GHS3 | `rulesets.json` | Repository rulesets keyed by name: target, enforcement, conditions, rules, bypass actors | `repos/{r}/rulesets`, `repos/{r}/rulesets/{id}` |
| GHS4 | `environments.json` | Environments keyed by name: wait timer, reviewers (by login or team slug), self-review, deployment branch policy and its branch list, admin bypass, and the NAMES of their secrets and variables | `repos/{r}/environments` and its `deployment-branch-policies`, `secrets`, `variables` |
| GHS5 | `labels.json` | Labels: name, colour, description | `repos/{r}/labels` |
| GHS6 | `pages.json` | Pages build type, source, custom domain, HTTPS; `null` when Pages is off | `repos/{r}/pages` |
| GHS7 | `actions.json` | Actions enabled, allowed actions (and the selected list), SHA pinning, default workflow token permissions, Actions approving pull requests, fork pull request approval policy, NAMES of repository secrets and variables | `repos/{r}/actions/permissions` and its `selected-actions`, `workflow`, `fork-pr-contributor-approval`; `repos/{r}/actions/secrets`, `.../variables` |

Secret values are never read, stored or written (GHS8). Variable values are not stored either: the files hold names only.

## 2. Commands

Run from the repository root. `--repo OWNER/NAME` defaults to the repository of the current checkout (`gh repo view`). `--dir` defaults to `.github/settings`.

`export` and `apply` first read `repos/{r}` and stop with exit code 2 and "insufficient rights" unless `permissions.admin` is true: without the admin role GitHub answers 404 on the admin endpoints, which would otherwise read as "off". A 404 counts as "off" only where GitHub documents it so: `vulnerability-alerts` and `pages`. Any other API failure (403, 404, 5xx), an answer that is not JSON, a missing `gh`, and a settings file that is missing, unreadable, not JSON or lacks a key of its area also exit 2 with a message, before the first write.

`diff` only reads and also runs with a read-only GitHub App token, whose answer to `repos/{r}` carries no `permissions.admin`. It first reads `repos/{r}/actions/permissions`, which answers only a token that can read the administration settings, and stops with exit code 2 otherwise, so no 404 of a token without those rights reads as "off".

| Command | Effect | Exit code |
| --- | --- | --- |
| `python3 scripts/github-settings/ghsettings.py export` | Writes the live state to the seven files | 0, or 2 on an error |
| `python3 scripts/github-settings/ghsettings.py diff` | Prints one line per drift, `drift <area> <path>: ...`, then a count. Objects compare by key; lists of names and lists of named entries (environments' reviewers and branch policies, ruleset rules by `type`, required checks by `context`, labels) compare by name, so their order is not drift; anything else compares as a whole value. Read-only: it calls `gh api` with GET only and reads secret and variable names, never values (GHS10) | 0 when equal, 1 on a drift, 2 on an error |
| `python3 scripts/github-settings/ghsettings.py apply` | Prints the plan: first one line per API call (`METHOD path body`, prefixed `DESTRUCTIVE` for a deletion, followed by the ruleset, branch, label or Pages note in parentheses), then one `MANUAL:` line per step only a human can take. Calls nothing that writes | 0, or 2 on an error |
| `python3 scripts/github-settings/ghsettings.py apply --yes` | Prints the same plan, calls and `MANUAL:` lines, then runs the calls in order. Refuses the whole plan, with nothing written, when it holds a `DESTRUCTIVE` call | 0, or 2 on an error or a refused plan |
| `python3 scripts/github-settings/ghsettings.py apply --yes --allow-destructive` | As `--yes`, and also runs the `DESTRUCTIVE` calls | 0, or 2 on an error |

GHS9 `apply` is idempotent: it compares the live state with the files first, so a second run plans no call. After `apply --yes`, run `diff` to confirm.

`apply` changes what the files say, area by area:

| Area | Calls |
| --- | --- |
| Repository | `PATCH repos/{r}` with the changed fields only; `PUT repos/{r}/topics`; `PUT` or `DELETE` on `vulnerability-alerts` and `private-vulnerability-reporting` |
| Branch protection | `PUT .../branches/{b}/protection`; `POST` or `DELETE .../required_signatures`; DESTRUCTIVE `DELETE` of the protection of a branch the file does not list or lists as `{}` or `null` |
| Rulesets | `POST` a new ruleset, `PUT` a changed one, DESTRUCTIVE `DELETE` of one the file does not list |
| Environments | `PUT repos/{r}/environments/{e}`; `POST` and `DELETE` deployment branch policies |
| Labels | `POST` a new label, `PATCH` a changed one, DESTRUCTIVE `DELETE` of one the file does not list |
| Pages | `POST` to enable, `PUT` to change, DESTRUCTIVE `DELETE` when the file holds `null` |
| Actions | `PUT` on `permissions`, `selected-actions`, `workflow` and `fork-pr-contributor-approval` |

Deleting a label removes it from every issue and pull request; deleting a protection or a ruleset opens the branch. Read the plan before `--yes`, and the `DESTRUCTIVE` lines before `--allow-destructive`.

The tests run against a stub `gh` on `PATH` that serves recorded API answers: `python3 -B -m unittest discover -s scripts/tests -p 'test_ghsettings*.py' -v`.

## 3. Token

| Token | Needed for |
| --- | --- |
| Classic token with `repo`, held by a user with the admin role on the repository | `export`, `diff` and `apply` |
| Fine-grained token on the repository: Administration read and write, Environments read and write, Pages read and write, Issues read and write (labels), Secrets read, Variables read, Metadata read | the same; mapping taken from the GitHub REST reference, not exercised |

Verified on 2026-10-06: `export` and `diff` ran with the owner's `gh` login (classic token, scopes `gist`, `read:org`, `repo`, `workflow`, `write:packages`). `apply --yes` has not been run against the live repository.

## 4. Settings the API cannot set

`apply` prints these as `MANUAL:` lines. They need a click in the web interface.

| Setting | UI path |
| --- | --- |
| Environment admin bypass (`can_admins_bypass` in `environments.json`): the REST endpoint takes only wait timer, self-review, reviewers and branch policy | Settings > Environments > _name_ > Deployment protection rules > "Allow administrators to bypass configured protection rules" > Save protection rules |
| Secret values of the repository and of each environment | Settings > Secrets and variables > Actions > Repository secrets, or Settings > Environments > _name_ > Environment secrets > Add secret. Which value goes in which name: `docs/operations/secrets.md` |
| Variable values | Settings > Secrets and variables > Actions > Variables tab, or Settings > Environments > _name_ > Environment variables |

These are listed but not acted on, by choice: an environment the files do not list, and a secret or variable name the files do not list. Deleting an environment destroys its secrets, so `apply` prints a `MANUAL:` line instead (Settings > Environments > _name_ > Delete environment).

Outside the files and left as they are: collaborators and teams, webhooks, deploy keys, autolinks, Actions runners, artifact and log retention, code scanning setup, the social preview image (Settings > General > Social preview, no API).

## 5. Live state at export (2026-10-06)

Facts read by `export`; each one is in the file named. `diff` against `hr-mes/athanor` printed "live state matches the files" and exited 0 right after export.

Since then the files have moved ahead of GitHub (2026-10-07, ADR-0064): the two signing environments of section 7 take over from `signing`, which stays until the image key rotation ends (section 7), and `main` is protected like `iso-v0`. `diff` lists these changes until the maintainer applies them (bootstrap: `docs/operations/secrets.md` section 4).

| Fact | File |
| --- | --- |
| Default branch `iso-v0`; all three merge methods on; auto-merge on; head branches deleted on merge | `repository.json` |
| Description is still `ermete-os` | `repository.json` |
| Dependabot alerts and Dependabot security updates are off; secret scanning and push protection are on; private vulnerability reporting is on | `repository.json` |
| Only `iso-v0` is protected: required checks `Kernel gate` and `Spec gate` (not strict), no review, `enforce_admins` off, force push and deletion off | `branch-protection.json` (now also `main`, section 7) |
| No repository ruleset | `rulesets.json` |
| Environment `signing`: reviewer `hr-mes`, branches `iso-v0` and `main`, admin bypass on, five secrets | `environments.json` until 2026-10-07 (now section 7) |
| Environment `github-pages`: branches `gh-pages` and `main`; no workflow deploys to it since the DNF channel was removed (ADR-0076, decision 2) | deleted by hand, absent from the export of 2026-10-09 |
| Environment `delete`: no rule, no secret | deleted by hand, absent from the export of 2026-10-09 |
| Pages: legacy build from `main:/docs`; `gh api repos/ars-regia/athanor/pages` reports `"status": "errored"` (status is volatile, not stored) | `pages.json`; off since 2026-10-09, when the file became `null` |
| Actions: all actions allowed, SHA pinning not required, default token read-only, Actions cannot approve pull requests, approval required for all external contributors | `actions.json` |

## 6. Open points (decided 2026-10-08, [ADR-0098](../decisions/0098-update-delivery-ci-operations-batch-4.md))

Each one is a change to a file followed by `apply`, or a deletion by hand followed by an export.

| Point | Decision |
| --- | --- |
| Description `ermete-os` | Set the Athanor description in `repository.json` (the file change follows this record) |
| Dependabot alerts off | Set `vulnerability_alerts` to `true` in `repository.json` _(The file changed on 2026-11-11; the alerts are on once the maintainer applies it)_ |
| Environment `delete` has no rule and no secret, and no workflow names it (`grep -rn "environment:" .github/workflows` finds only `signing-kernel` and `signing-images`) | _(Done, export of 2026-10-09)_ The maintainer deletes it by hand, then exports again |
| Pages builds `main:/docs` and errors, and nothing publishes to the `gh-pages` branch since the DNF channel was removed (ADR-0076, decision 2) | Turn Pages off in `pages.json`; the maintainer then deletes the `gh-pages` branch and the `github-pages` environment by hand and exports again _(Done: the maintainer deleted the branch, the environment and the Pages site by hand on 2026-10-09; the export of that day records it)_ |
| `enforce_admins` is off on `iso-v0` and `main`: the admin may push past the required check | Stays off while there is a single maintainer: turned on, it would block every merge, because nobody else can approve. Turn it on when a second maintainer joins. The signing environments bind the admin already (section 7) |
| No scheduled drift check | _(Done in PB2, section 9)_ `maintenance.yml` runs `diff` daily with a read-only token of a GitHub App, not an admin token |

## 7. Signing environments (ADR-0064)

Two environments hold the signing keys, so a release cycle asks for at most two approvals and
no job holds a key it does not use:

| Environment | Secrets | Job |
| --- | --- | --- |
| `signing-kernel` | `SECUREBOOT_SIGNING_KEY`, `MODULE_SIGNING_KEY` | `nvidia-kmod-sign` of `athanor-forge-orchestrator.yml`, only when a kernel or NVIDIA change leaves the signed vmlinuz or modules missing |
| `signing-images` | `COSIGN_PRIVATE_KEY`, `COSIGN_PASSWORD` | `sign-images` of `release.yml` |
| `signing` | the four keys it still holds; `MOK_PRIVATE_KEY`, a fifth that no workflow used, was deleted by the maintainer before the export of 2026-10-09 | `sign-images` of `release.yml`, during the image key rotation only, and `main`'s own copy of `athanor-forge-orchestrator.yml` for a hand release of `main` |

`signing` is the environment the split replaces. It holds image key 1, which signs the
transitional release of the image key rotation (`docs/operations/secrets.md` section 4.1), so
`environments.json` declares it as it is live until the rotation ends and `ghsettings.py diff`
does not report it. While `system/keys` holds both image keys, `scripts/verify.py` treats it as
an alias of `signing-images`: its protection rules apply, and its keys are not counted as held
twice. When `athanor-image-1.pub` leaves `system/keys`, the maintainer deletes `signing` and
its entry leaves `environments.json`; an entry left behind fails the lint, because its keys are
then held twice.

`release` holds no key and has the same protection as the signing environments: required
reviewer `hr-mes`, no administrator bypass, branches `iso-v0` and `main`. It gates only the
promotion to `:stable` ([ADR-0104](../decisions/0104-release-workflow-and-stable-gate.md),
amending [ADR-0103](../decisions/0103-audit-5-decisions.md) D2 and D25): the job that moves
`:stable` runs in it after the evidence and the dwell, and the image signing does not wait
for it. The `promote` job of `promote-stable.yml` runs in it (#399).

`signing-kernel` and `signing-images` have the same protection in `environments.json`: required reviewer `hr-mes`; administrator
bypass off (`can_admins_bypass: false`, set by hand: section 4); deployment branches `iso-v0` and
`main`, both protected by `branch-protection.json` (required check
`gate` on `iso-v0`, `Kernel gate` on `main`, section 8; no force push, no deletion). Once the
rotation of `secrets.md` section 4.1 ends, `signing-images` loses the required reviewer, which
does not return at the 1.0 tag (ADR-0098 item 6, amended by ADR-0104 item 8): the human gate
is the `release` approval of the promotion. `signing-kernel` keeps it.

`prevent_self_review` stays `false`, deferred until a second reviewer exists (secrets.md
KC1). GitHub refuses the approval of the person who triggered the run, and a release run, or a
re-run of one, is triggered by the maintainer, who is today the only reviewer: with it `true`,
every release the maintainer triggers or re-runs would wait for an approval nobody can give. An
App identity for agents does not change this, because the maintainer still starts and re-runs
releases. It turns `true` when a second required reviewer is added to the signing environments and to
`release`, which waits for the same reason.

`environments.json` is the one place that says which environment holds which key.
`scripts/verify.py workflows` reads it and fails a signing secret read by a job of any other
environment, a secret listed in two environments, a signing environment without a reviewer, with
administrator bypass, or deploying from a branch `branch-protection.json` does not protect by
name. It is a regression guard on the files, not a check of the live settings: `ghsettings.py
diff` is.

## 8. Switching the required check to gate

`branch-protection.json` declares exactly what is applied. On `iso-v0` it requires one check:
`gate`, the aggregate job of `pr.yml` (doc_pipeline.md PL3, ADR-0075); `main`
requires `Kernel gate` until it takes `pr.yml`. The bots wait for the checks this file requires
(`forge/scripts/bot_merge.py`), so they follow it in every state. Each follow-up that removes a
`pull_request` trigger from `iso-v0` removes the matching check from this file in the same
change: a check that is required but never reports would leave every pull request pending.

| Step | Who | Action |
| --- | --- | --- |
| 1 | maintainer | Merge the change that adds `pr.yml` into `iso-v0` |
| 2 | maintainer | Give every open pull request one new event (a push, or "Update branch"), so `pr.yml` runs on it; check that each shows a `gate` check (`gh pr checks <n>`) |
| 3 | **[M]** maintainer | `python3 scripts/github-settings/ghsettings.py apply`, read the plan (one `PUT .../branches/iso-v0/protection` adding `gate`, no `DESTRUCTIVE` line), then `apply --yes` and `diff`, which must print nothing for branch protection |
| 4a | **[M]** maintainer | Apply the kernel follow-up's `branch-protection.json` (doc_ci.md CP4, kernel half) before merging it: the plan drops `Kernel gate` from `iso-v0`. The pull request runs its own `kernel-build.yml`, which no longer triggers on `iso-v0`, so a required `Kernel gate` would never report and would hold it |
| 5a | maintainer | Merge the kernel follow-up: `kernel-build.yml` keeps its `pull_request` trigger for `main` only, and `Kernel gate` leaves the `iso-v0` entry of `branch-protection.json`. `CHECK_WORKFLOWS` of `bot_merge.py` keeps `Kernel gate`, which `main` still requires. Kernel changes are then built once |
| 4b | **[M]** maintainer | Apply the specs follow-up's `branch-protection.json` (doc_ci.md CP4, specs half) before merging it: the plan drops `Spec gate` from `iso-v0`. The pull request no longer runs `spec-build-check.yml` on its own, so a required `Spec gate` would never report and would hold it |
| 5b | maintainer | Merge the specs follow-up: `spec-build-check.yml` runs only as the `specs` job of `pr.yml`, `Spec gate` leaves `branch-protection.json` and `CHECK_WORKFLOWS` of `bot_merge.py`, and `bot-merge.yml` follows `pr.yml` for the spec bot. Spec changes are then built once |

To roll back step 3, remove `gate` from `branch-protection.json` and apply it again; steps 4a and
4b are rolled back by reverting their change and applying the file.

## 9. Drift check, rulesets and the GitHub App (doc_pipeline.md PB2)

GHS10 **Declared, not stored.** A settings file may hold keys GitHub does not store.
`export` keeps them from the file, `apply` never reads them, and `diff` acts on them. The
only one is `personal_tokens` in `actions.json`: the personal access tokens
`FORGE_PAT`, `KERNEL_BUMP_TOKEN` and `SPECS_UPDATE_TOKEN`, which the GitHub App identities
replace (doc_pipeline.md PL5). While `retired` is `false`, each one still set is an ordinary
entry of `secrets`, and each one already deleted leaves `secrets` (`KERNEL_BUMP_TOKEN` and
`SPECS_UPDATE_TOKEN` since 2026-10-09). Once the App has replaced them all, the maintainer sets `retired` to `true` and drops
them from `secrets`; from then on `diff` reports each of them still set as drift, which is
the PB2 gate "the three personal tokens are absent from the secrets list".

**Who applies.** Applying is a maintainer action: `ghsettings.py apply` runs from the
maintainer's machine with their own token. No workflow applies anything to GitHub, and the
settings App below holds no write permission, so the drift check reports and never repairs.

**Daily check.** `.github/workflows/maintenance.yml` runs `ghsettings.py diff` every day
(PL52) and on dispatch. It mints a token of the settings App with
`actions/create-github-app-token`, limited to this repository. The workflow requests no
narrower permissions (the action's v3.2.0 rejects `permission-variables`), so the token
carries exactly the App's permissions, and those permissions are the only control on what
it can do: read access on Actions, Administration, Environments, Pages, Secrets and
Variables (Metadata read is implied), and no write permission. Whoever edits the App
keeps it so; nothing in the repository enforces it. Its key, `SETTINGS_APP_PRIVATE_KEY`
(secrets.md SEC13), then mints nothing that changes the repository. The REST repository
object answers the merge settings (`allow_squash_merge` and the rest) as null to an App
installation token, so `ghsettings.py` reads those ten fields through GraphQL, which
answers them to both tokens. The same token reads a ruleset's bypass actors as null over
REST and each actor as null over GraphQL, which still counts them; reading them needs write
access to the administration settings, which the App does not get. `diff` therefore compares
their number and prints a `note` line saying who they are and their mode were not read, and
`export` refuses to write a ruleset without them; the maintainer's own `diff` compares them in
full (maintainer decision, 2026-10-08). Its client id is the variable
`SETTINGS_APP_CLIENT_ID` (VAR6). A drift fails the job; the `alert` action of PL51 that
turns a failed scheduled job into a `ci-alert` issue is not part of this change.

**Desired state ahead of GitHub.** The files now ask for:

| File | Desired | Live until the maintainer applies it |
| --- | --- | --- |
| `rulesets.json` | rulesets `product-branches` and `product-review`, both on `refs/heads/iso-v0` and `refs/heads/main`. `product-branches` holds the integrity rules: no deletion, no force push, linear history and the required check `gate` of GitHub Actions (integration 15368, not strict); it has no bypass actor. `product-review` holds the pull request rule: code-owner review and no other approval (squash only, stale approvals dismissed; the paths with no owner merge without a review, ADR-0107); its bypass actors are the repository admin role and the bots GitHub App (`Integration`), both in pull-request mode, so the maintainer and the bots merge their own pull requests without a second reviewer but nobody pushes past the integrity rules. `bot-branches` covers `refs/heads/chore/update-specs-zero-trust` and `refs/heads/bump/system-*`, the branches `bot_merge.py` merges: creation, update and force push are refused to everyone but the bots App (`Integration`, bypass mode `always`), and deletion stays allowed because a merged branch is deleted (PL1, PL2, PL4, PQ5). `rebase-branches` and `rebase-review` cover `refs/heads/rebase/*` (ADR-0125) as the product pair covers the product branches: `rebase-branches` holds no force push and the required check `gate`, not enforced on the push that creates the branch, with no bypass actor; `rebase-review` holds the pull request rule of `product-review` with one difference, a merge commit allowed beside the squash, so a sync of the product branch into a rebase branch keeps the product branch in its ancestry (`.claude/rules/workflow.md`, 2026-10-22), and has only the admin role as bypass actor in pull-request mode; neither has a deletion rule. Three tag rulesets protect the tags a GitHub Release names (ADR-0131 decision 8): `version-tags-create` on `refs/tags/v*` holds the rule `creation`, with the repository admin role (`RepositoryRole` 5) as its only bypass actor in mode `always`, so only the maintainer creates a `v*` tag; `version-tags-immutable` on `refs/tags/v*` holds `update` and `deletion`, with no bypass actor; `promotion-tags` on `refs/tags/promoted-*` holds `update` and `deletion`, with no bypass actor. A bypass actor bypasses every rule of its ruleset, so the one rule the admin may pass sits alone in its own ruleset, and the App is a bypass actor of none of them. `product-queue` covers `refs/heads/iso-v0` alone and holds the merge queue, with no bypass actor (see below) | no ruleset |
| `actions.json` | secret `SETTINGS_APP_PRIVATE_KEY` and variable `SETTINGS_APP_CLIENT_ID`; `personal_tokens` declared, not yet retired; `sha_pinning_required` stays `false` until PB3 (below); variable `MAINTAINER_TAG_EMAIL`, the tagger email a `v0.x` tag must carry (secrets.md VAR11, ADR-0131 decision 3) | both names set (`gh secret list`, `gh variable list`, 2026-10-11); `MAINTAINER_TAG_EMAIL` set by the maintainer on 2026-10-24 |

`gate` is the aggregate job of `pr.yml` (PB1, ADR-0075). It runs `just check`, which tolerates
the findings of `scripts/ci/known-red.txt` until their expiry, so the ruleset adds no
exception of its own for known red checks. `branch-protection.json` requires `gate` on
`iso-v0` and `Kernel gate` on `main` (section 8); the ruleset requires `gate` alone on
both branches. Classic branch protection and the ruleset both apply until the maintainer
decides to retire the former; section 8 steps 4a to 5b drop the legacy contexts of `iso-v0`, and
they must be done before a merge queue on `iso-v0` returns (see below).

The merge queue is the ruleset `product-queue`, on `refs/heads/iso-v0` alone, with no bypass
actor (maintainer decision of 2026-11-06, [ADR-0137](../decisions/0137-merge-queue-on-iso-v0.md)); it lifts
the deferral of 2026-10-08 (PIPE-N06) for `iso-v0`. A ruleset applies all its rules to every
branch it covers, so the queue cannot sit in `product-branches`: `main` requires `Kernel gate`,
which no `merge_group` run reports. The queue squashes; merges a group only when every entry
is green (`ALLGREEN`); builds at most five entries at once and merges up to five together;
merges a single entry without waiting for others (`min_entries_to_merge` 1, so the 5-minute
wait never applies); and
fails an entry whose required checks have not reported within 360 minutes, the most the API
accepts and the `timeout-minutes` of the kernel `build` job of `call-kernel.yml`, the longest
job `pr.yml` runs. `verify.py workflows` refuses a ruleset with a merge queue while a context
required on a branch it covers is reported by no workflow that runs on `merge_group`; `gate`
of `pr.yml` is the one context `iso-v0` requires. Applying it is one
`POST repos/{r}/rulesets` (ruleset `product-queue`) in the plan, with no `DESTRUCTIVE` line.
With the queue, `gh pr merge` on `iso-v0` enqueues the pull request, and the queue merges it. SHA pinning enforcement makes GitHub refuse every workflow that uses an action
by tag, so it is enabled only after every `uses:` is pinned by commit SHA (PB3,
`verify.py pinning`); on 2026-10-07 two references are still tags
(`actions/upload-artifact@v4`, `cachix/install-nix-action@v25`). The files declare only what
is meant to be applied now, and `apply` writes a whole area at a time: declaring
`sha_pinning_required: true` today would turn it on with the next `apply` of `actions.json`
and stop those workflows. It stays `false` until PB3 pins the two actions and flips it to
`true` (PL8).

The order of the maintainer's steps, each followed by `ghsettings.py diff`:

1. Protect `main` as `branch-protection.json` describes it (`ghsettings.py apply`), the step of
   the bootstrap (`docs/operations/secrets.md` section 4) still open.
2. Create the settings GitHub App, owned by the organisation, installed on this repository
   only, with the read permissions above; store its client id as `SETTINGS_APP_CLIENT_ID`
   and its private key as `SETTINGS_APP_PRIVATE_KEY` (secrets.md SEC13). Once, right after:
   dispatch `maintenance.yml` (`gh workflow run maintenance.yml --ref iso-v0`) and read its
   log. Confirm that `security_and_analysis` is readable with the App token, so secret
   scanning and push protection are not reported as drift for want of a permission, and that
   the ruleset parameters re-export cleanly (`export` into a scratch directory, then
   `git diff --no-index` against `rulesets.json` shows no change), so a default GitHub adds is
   not reported as drift. A difference in either is fixed in the files or in the App
   permissions before the daily run is trusted.
3. Check that `gate` reports on pull requests and merge groups (section 8, step 2), because
   the ruleset requires it.
4. Precondition: section 8 steps 4a to 5b are done, so `branch-protection.json` no longer
   requires `Kernel gate` and `Spec gate` on `iso-v0` and the live protection of `iso-v0` has
   dropped them (`main` keeps `Kernel gate` by design and does not matter for a queue on
   `iso-v0`). Only `pr.yml` has a `merge_group` trigger, so a merge group never gets the
   contexts of `kernel-build.yml` or the former direct run of `spec-build-check.yml`, and a
   queue enabled while they are still required cannot be satisfied. Check with
   `ghsettings.py diff` and by reading the required contexts of both branches, then apply
   the ruleset (`ghsettings.py apply`, then `--yes`), merge queue included, and
   re-export to record what GitHub stored.
5. Create the bot App of PL5, move the bots to it, delete the three personal tokens, then
   set `personal_tokens.retired` to `true` and drop them from `secrets`.
6. At the end of the image key rotation (`athanor-image-1.pub` leaves `system/keys`,
   `docs/operations/secrets.md` section 4.1, step 4): delete `signing` and remove its
   entry from `environments.json`.
7. Last: PB3 pins the two actions still referenced by tag and flips `sha_pinning_required`
   to `true` in `actions.json`; the maintainer then applies it.

`prevent_self_review` is not among these steps: it waits for a second reviewer (section 7).

**Recovery from a mistaken `v*` tag.** `version-tags-immutable` has no bypass actor, so a
wrong `v0.x.y` (lightweight, unsigned, or on the wrong commit) blocks every promotion plan of
that commit (`system/github-release.sh plan`, ADR-0131 decision 7) and cannot be removed as it
stands. The maintainer, from their own machine:

1. Sets `"enforcement": "disabled"` on `version-tags-immutable` in a local, uncommitted
   `rulesets.json`, runs `python3 scripts/github-settings/ghsettings.py apply` and reads the
   plan (one `PUT …/rulesets/<id>`, no `DESTRUCTIVE` line), then `apply --yes`.
2. If a Release exists at the tag (a valid tag on the wrong commit gets one published),
   deletes it first with `gh release delete v0.x.y -R ars-regia/athanor`. This is the one
   exception to the rule that a Release holding another run's `evidence-*` asset is never
   deleted.
3. Deletes the tag with `git push origin --delete v0.x.y`.
4. Restores the file with `git restore .github/settings/rulesets.json`, runs `apply --yes`
   again, then `diff`, which must print no drift for `rulesets`.
5. Pushes the corrected signed tag, which `version-tags-create` lets the admin create.

**Recovery from a wrong `promoted-*` tag.** `promotion-tags` blocks the update and deletion of
`refs/tags/promoted-*` but leaves their creation open, because the job token of the
`github-release` job creates them and a bypass for `GITHUB_TOKEN` is not verified. A
`promoted-<run>` tag created by anyone else on the wrong commit fails the promotion closed:
`system/github-release.sh` refuses a promotion tag that names another commit than the
revision. The maintainer, from their own machine:

1. Sets `"enforcement": "disabled"` on `promotion-tags` in a local, uncommitted
   `rulesets.json`, runs `python3 scripts/github-settings/ghsettings.py apply`, reads the plan,
   then `apply --yes`.
2. If a Release exists at the tag, deletes it first with
   `gh release delete promoted-<run> -R ars-regia/athanor`.
3. Deletes the tag with `git push origin --delete promoted-<run>`.
4. Restores the file with `git restore .github/settings/rulesets.json`, runs `apply --yes`
   again, then `diff`, which must print no drift for `rulesets`.
5. Re-runs the `github-release` job of the promotion run.

**Recovery from a promotion dispatched before its `v0.x` tag.** ADR-0131 decision 5 has the
maintainer push the signed tag first; a promotion dispatched without it publishes the build
as `promoted-<run>`. The maintainer pushes the signed `v0.x` tag on the build's revision, then
dispatches the same promotion again, with the same inputs. Every image is already stable at the build's digests,
so it moves no tag (`scripts/ci/promotion-record.sh`); it passes the same checks and the
release approval, and publishes the `v0.x` Release with its own bundle (decision 6). The
`promoted-<run>` Release stays, with the first bundle.

A tag on the right commit with a forged Release at it is no recovery case: `github-release.sh`
publishes only on a Release that is this promotion's approved one exactly (title, notes hash,
target, no prerelease, `latest`) and whose every other asset is a signed evidence bundle that
verifies for that tag and commit, and refuses any other, naming the recovery.

**Recovery from a `github-release` job refused with HTTP 403.** The job's `gh release create`
can answer 403 "Resource not accessible by integration" although the job token shows
`Contents: write` (run 44944210948, build run 44614591709); the cause is not known and
[#1442](https://github.com/ars-regia/athanor/issues/1442) tracks it. *Amended on 2026-12-13 (proposed, to be approved by the maintainer with the pull request that records it; [ADR-0156](../decisions/0156-release-row-5-accepts-the-workstation-recovery.md)):* for 0.11 and 1.0, row 5 of `release-1.0.md` accepts this recovery. The promotion itself is
done: `:stable` has moved and the approved bundle is on the run. The maintainer publishes the
Release from their own machine, in a checkout at the commit of the promotion run
(`gh run view <promotion run> -R ars-regia/athanor --json headSha`), because `publish` hashes
the Release notes of `docs/releases/` in the checkout against the approved ones; with `gh`
signed in and `cosign` on `PATH`, and the promotion run and the build run it promoted as
placeholders:

```sh
gh run download <promotion run> -R ars-regia/athanor -n promotion-<build run> -D approved
bash system/evidence-bundle.sh verify-dir approved approved
GITHUB_REPOSITORY=ars-regia/athanor GITHUB_SERVER_URL=https://github.com \
  GITHUB_RUN_ID=<promotion run> RUN_ID=<build run> \
  MAINTAINER_TAG_EMAIL="$(gh variable get MAINTAINER_TAG_EMAIL -R ars-regia/athanor)" \
  bash system/github-release.sh publish approved
```

The artifact is named `promotion-<build run>` (the `Keep the bundle on GitHub` step of
`.github/workflows/promote-stable.yml`). `verify-dir` checks the bundle against the workflow's
keyless signature (`system/evidence-bundle.sh`); `publish` checks that the bundle is this
promotion run's and that the approved choice still holds, then publishes the Release with the
job's deterministic asset `evidence-<build run>-<promotion run>.tar`
(`system/github-release.sh`). `MAINTAINER_TAG_EMAIL` is the repository variable the job
reads; `publish` needs it when the revision carries a `v0.x` tag. Do not skip `verify-dir`: `publish` relies on it. The Release is
then authored by the maintainer, not by `github-actions[bot]`.
