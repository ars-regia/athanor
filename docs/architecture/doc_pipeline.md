# Pipeline: target architecture of CI/CD

- **Purpose:** the target state of the pipeline that turns a commit into signed, attested,
  accepted and promoted artifacts, with the operations the EU Cyber Resilience Act expects
  of a manufacturer, and the ordered plan that reaches it. [doc_ci.md](doc_ci.md) describes
  the workflows as they are; this document describes what they become and why.
- **Owner:** the maintainer.
- **Status:** revision 4 (2026-10-15), approved by the maintainer on 2026-10-15
  ([ADR-0118](../decisions/0118-pipeline-revision-4-approval.md)): it places the three workflows that
  revision 3 left to #406, `bot-merge.yml` as a target entry of its own, `fuzz.yml` in
  `maintenance.yml` and the shell rig build image in `bots.yml` (section 3.5). PL42's GitHub
  Release is settled by [ADR-0131](../decisions/0131-github-release-of-each-promotion.md)
  (2026-10-24).
  Revision 3 (2026-10-09) was approved by the maintainer on 2026-10-11 with the fixes
  of its review, as an exception to the freeze of ADR-0103 D3 ([ADR-0111](../decisions/0111-pipeline-revision-3-approval.md)): it moves
  the image signing into `release.yml`, signs `:latest` with no approval and gates the
  promotion to `:stable` with the `release` approval (ADR-0104, section 15).
  Revision 2 was approved on 2026-10-07. Revision 2 applies the adversarial review
  of the accepted architecture, is rewritten on `iso-v0` at `e238b833` (after #265, #266 and
  #268), lists its changes in section 15, and the decisions it changes are recorded in
  ADR-0088. The maintainer approved revision 1 and
  answered PQ1-PQ12 as recommended on 2026-10-07; the blocks of section 12 are built in order. Measured figures come from the GitHub API run data of 2026-09-23 to
  2026-10-07 (784 runs) collected by the pipeline review of 2026-10-07; every other number is
  labelled as an estimate. Amended 2026-10-07 (#265): the target's two signing jobs are jobs of an entry workflow,
  not reusable stages (since revision 3, `sign-kernel` of `build.yml` and `sign-images` of
  `release.yml`), because a called workflow's job does not read its environment's secrets
  ([actions/runner#4453](https://github.com/actions/runner/issues/4453); section 3.2).
  Amended 2026-10-15 (#406), a factual correction and no new target decision: section 3.5
  lists the workflow files of `iso-v0` as they are (section 15).
  Amended 2026-10-21 ([ADR-0127](../decisions/0127-release-attestation-and-ut13-details.md)): the release attestation of PB4b, the class derivation of PL55
  and the cosign installer of `sign-images` (PL11, section 15).
  Amended 2026-11-01 (#655), by the maintainer's decision: PL55 takes the Azoth
  kernel out of the Fedora half, requires a `release-class.toml` file for a security fix of
  a package Athanor builds, and has `candidate` check that file for the kernel.
  Amended 2026-11-05 (#401), approved by the maintainer with the pull request that makes the
  change: PL42 names the daily check of the evidence copies off GitHub.
  Also amended 2026-11-05, approved by the maintainer with the pull request that makes the change:
  PL51 runs the `alert` action in a last job of each scheduled workflow, on a GitHub-hosted
  runner, rather than as the last step of each job, since a job whose self-hosted runner is
  lost never runs its last step (Kernel Weekly, 2026-11-01). Only `kernel-weekly.yml` carries
  that job today; the other scheduled workflows gain it with PB2.
  Also amended 2026-11-11, approved by the maintainer with the pull request that makes the change:
  `maintenance.yml` carries PL51's alert job too, and runs the daily rescan of the Rust advisories
  that `rust-security-audit.yml` ran weekly.
  Also amended 2026-11-05 (#437, [ADR-0136](../decisions/0136-one-release-approval-per-promotion.md)),
  approved by the maintainer with the pull request that makes the change: PL32 and PL35 name
  the last step of the `promote` job of `promote-stable.yml`, not an `iso` job, as the writer
  of the ISO's `:stable`, so a promotion asks for one `release` approval.
  Also amended 2026-11-06 ([ADR-0137](../decisions/0137-merge-queue-on-iso-v0.md)), approved by the maintainer
  with the pull request that makes the change: PL2's merge queue is on `iso-v0`, in the
  ruleset `product-queue`; only the deferral sentence of PL2 changes.
  Also amended 2026-11-06 (#1037), approved by the maintainer with the pull request that makes
  the change, a factual correction and no new target decision: PL44's sentence on today's
  `merge_group` run and the `changes.json` row of section 3.3 say that change detection selects
  no build on `merge_group`, as PL44 and M3 already require.
  Also amended 2026-11-21 (#1353), approved by the maintainer with the pull request that makes
  the change: PL51's alert job ends ten of the eleven scheduled workflows now, not only
  `kernel-weekly.yml` and `maintenance.yml`, without waiting for PB2; the Orchestrator's follows
  in a separate pull request and is a named exception in `verify.py workflows`, which checks
  the rest.
  *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199,
  [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* "key 2" reads as the online key in force under the root.
  Also amended 2026-11-21 (#1353, [ADR-0146](../decisions/0146-merge-queue-builds-the-specs-only.md)),
  approved by the maintainer with the pull request that makes the change: the `merge_group` run
  builds the specs a change selects, and not the kernel or the shell (a shell entry costs about 45-50 minutes of wall clock and about 240 runner minutes; the push run of `shell-surfaces.yml` covers it after the merge and alerts on failure); PL44, M3, the `pr.yml`
  row of section 3.5 and the `changes.json` row of section 3.3 follow. PL51's alert job also ends
  `shell-surfaces.yml` on a push to `iso-v0`, and every alert job runs only when its run was not
  cancelled (`always() && !cancelled() && github.event_name == '<event>'`, which `verify.py workflows`
  requires exactly), since a superseded run is not a failure; the issue of a push run says "run on
  `iso-v0` (push)" where a scheduled one keeps "scheduled run", so open issues keep their title.
  Also amended 2026-11-07, approved by the maintainer with the pull request that makes the
  change (maintainer decision, 2026-11-07): the `changes.json` row of section 3.3 says that a
  root `Cargo.toml` or `Cargo.lock` that only adds workspace members does not select `shell`.
  Also amended 2026-11-15 (#1174), approved by the maintainer with the pull request that makes
  the change, a correction of the current state and no new target decision: PL10 no longer
  records restored caches on the release path as debt, since `call-dag-compile.yml` restores
  none and `verify.py workflows` checks the release path for them (section 15).
  Also amended 2026-12-23 (#1602; proposed, to be approved by the maintainer with the pull
  request that records it): with the former compositor out of the image, `bots.yml` bumps it no more,
  `maintenance.yml` loses the patch rebase drill and the two-output layout, which
  `shell-surfaces.yml` runs, section 3.5 loses their three workflows, and the shell rig
  no longer loads the builder image.
  Also amended 2026-12-24 (#1173), approved by the maintainer with the pull request that makes the change:
  PL27 describes the daily scan that 1.0 ships, and PL17 names its exception to ADR-0096.
  Also amended 2026-11-16 (#1191), approved by the maintainer with the pull request that makes
  the change: PL10 and PQ3 say that the self-hosted guest keeps no cache volume across jobs,
  in place of a cache volume per trust level (section 15).
  Also amended 2026-11-28 ([ADR-0151](../decisions/0151-own-allow-first-scope-of-1-0.md)), approved by
  the maintainer with the pull request that records it: `SUPPORT_END` arrives in
  `/usr/lib/os-release` from release 1.1 (#1662).
  Also amended 2026-12-03 ([ADR-0152](../decisions/0152-upstream-base-image-signatures.md)) *(proposed, to be approved by the maintainer with the pull request that records it)*:
  the bump bot verifies the signature of an upstream base image before it pins the image's
  digest, and `bot-merge.yml` verifies it again (the `bots.yml` and `bot-merge.yml` rows of
  section 3.1).
  Also amended 2026-12-04 ([ADR-0153](../decisions/0153-fedora-base-image-release-checksum.md)) *(proposed, to be approved by the maintainer with the pull request that records it)*:
  `fedora` and `fedora-minimal` enter the builds at the manifest digest of Fedora's release
  container, verified through its GPG-signed checksum file; the bump bot no longer moves them
  (the `bots.yml` and `bot-merge.yml` rows of section 3.1).
- **Depends on:** [doc_update_delivery.md](doc_update_delivery.md) (UD1-UD44: channels,
  promotion, retention, pinning), [doc_update_trust.md](doc_update_trust.md) (UT1-UT13),
  [doc_build_ordering.md](doc_build_ordering.md) (O1-O9), [doc_build_system.md](doc_build_system.md),
  [doc_kernel_build.md](doc_kernel_build.md), [doc_system_image.md](doc_system_image.md),
  [doc_ci.md](doc_ci.md) (CI1-CI28), the secrets inventory
  [secrets.md](../operations/secrets.md), the settings record
  [github-settings.md](../operations/github-settings.md).
- **Binding decisions:** [ADR-0080](../decisions/0080-pipeline-architecture.md) (this
  architecture and the two signing environments), [ADR-0088](../decisions/0088-pipeline-revision-2.md)
  (its amendments by revision 2), [ADR-0081](../decisions/0081-cra-compliance-posture.md)
  (CRA posture, support period, archive), [ADR-0082](../decisions/0082-update-control.md)
  (update control), [ADR-0075](../decisions/0075-engineering-gates.md) (`just check`),
  [ADR-0076](../decisions/0076-platform-scope-for-1-0.md), [A2-4](../decisions/0039-delivery-repairs-before-1-0.md),
  [A2-27](../decisions/0064-signing-approvals-and-mok-enrolment.md),
  [ADR-0103](../decisions/0103-audit-5-decisions.md) (D2 and D25: the environment `release`,
  signing outside the builds' concurrency group),
  [ADR-0104](../decisions/0104-release-workflow-and-stable-gate.md) (`release.yml`, `:latest`
  signed with no approval, `release` gates `:stable`).
- **Defines:** PL1-PL60 (requirements), PB0-PB13 and PB5b (plan blocks), PQ1-PQ12 (decisions on the review questions), PQ13-PQ18 (decisions on the questions of revision 3).
- **Enforced by:** `python3 scripts/verify.py` once the checks of section 10 exist; until
  then, by review against this document.

Where this document and doc_update_delivery.md cover the same ground (channels, promotion,
retention, pinning), doc_update_delivery.md stays the owner and this document cites its UD
requirements instead of restating them. This document owns the shape of the workflows, the
end-to-end trust chain, the CRA operations, the performance budget, observability and
maintainability.

## 1. Principles

Each principle names the standard it comes from. The pipeline is judged against these, not
against convenience.

| #  | Principle                                                                                                                                                | Standard                                                                                                                                                                                                                                                                                                                        |
| -- | -------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1  | Every artifact a machine or another stage consumes and that is built on a GitHub-hosted runner reaches **SLSA Build L3**: hosted, isolated build, provenance generated by a reusable workflow whose identity is the signer. Artifacts built on the self-hosted runner claim **Build L2** (PL21). | SLSA v1.0 levels, https://slsa.dev/spec/v1.0/levels; GitHub, https://docs.github.com/en/actions/security-for-github-actions/using-artifact-attestations/using-artifact-attestations-and-reusable-workflows-to-achieve-slsa-v1-build-level-3 |
| 2  | Every claim about an artifact is an **in-toto attestation** bound to its digest; the acceptance outcome is a **Verification Summary Attestation** (VSA).  | in-toto attestation framework, https://github.com/in-toto/attestation; SLSA VSA, https://slsa.dev/spec/v1.0/verification_summary                                                                                                                                                                                          |
| 3  | The secure-development practices are traceable to **NIST SSDF** (SP 800-218): PO.3.2, PO.5.1, PS.2, PS.3, PW.4, PW.7, PW.8, RV.1.1.                     | https://csrc.nist.gov/pubs/sp/800/218/final                                                                                                                                                                                                                                                                                     |
| 4  | Repository and workflow hygiene meet the **OpenSSF Scorecard** checks (Token-Permissions, Pinned-Dependencies, Branch-Protection, Code-Review, Dangerous-Workflow, SAST, Signed-Releases, Vulnerabilities, Security-Policy). | https://github.com/ossf/scorecard/blob/main/docs/checks.md; GitHub hardening guide, https://docs.github.com/en/actions/security-for-github-actions/security-guides/security-hardening-for-github-actions |
| 5  | The product meets **CRA Annex I** Parts I and II as a manufacturer would, with the obligations that apply from 2027-12-11 (ADR-0081).                    | Regulation (EU) 2024/2847, https://eur-lex.europa.eu/eli/reg/2024/2847/oj                                                                                                                                                                                                                                                       |
| 6  | **GitHub as glue.** Logic lives in scripts under the repository; a workflow checks out, calls them and uploads their output. A `run:` block holds at most about five lines. | Standing rule of 2026-09-10 (CLAUDE.md)                                                                                                                                                                                                                                                                                         |
| 7  | **One gate, run locally and in CI.** `just check` is the gate a contributor runs and the gate a pull request must pass (ADR-0075).                       | SSDF PW.7, PW.8                                                                                                                                                                                                                                                                                                                 |
| 8  | **File contracts between stages.** Stages exchange typed files in a known directory, never only `$GITHUB_OUTPUT` or an artifact name.                   | Standing rule of 2026-09-10                                                                                                                                                                                                                                                                                                     |
| 9  | **Content-addressed consumption.** Inside the build chain every input is named by digest or content hash and verified before use; no mutable tag is read. | SLSA Build L3 (isolation of inputs), SSDF PS.2, UD28, UD43                                                                                                                                                                                                                                                                       |
| 10 | **Simplest design that meets the standard.** A tool that adds an operator, a cluster or a second build language must earn its place against a repository script. | Section 11                                                                                                                                                                                                                                                                                                                      |

## 2. Decisions this document records

These are the maintainer's, and this document does not reopen them.

1. **Two signing environments (D43).** `signing-kernel` holds the Secure Boot and module
   signing keys; its job signs the NVIDIA modules and `vmlinuz`, published as `azoth-boot`.
   `signing-images` holds the cosign key. Both deploy only from the protected branches
   `iso-v0` and `main`. A release cycle asks for **at most two approvals** (amends A2-27).
   A job that holds a key builds nothing and runs no third-party action but the pinned
   cosign installer of `sign-images` (ADR-0127), and `verify.py workflows` enforces it. `MOK_PRIVATE_KEY` is retired.
   [ADR-0088](../decisions/0088-pipeline-revision-2.md) amends ADR-0080: the plan gains PB5b
   and the stages gain `call-iso.yml` (section 3.2); Build L3 is claimed for artifacts built
   on GitHub-hosted runners and Build L2 for the self-hosted kernel and the signed derivatives
   (PL21), and a spike decides between a repository script and Conforma's `ec` CLI for the
   policy gate (PL30); `MOK_PRIVATE_KEY` is retired at the close of the image key rotation
   (PB5b); `prevent_self_review` waits for a second human reviewer (PL5); the security class
   is set and signed when the release is signed (PQ4); agents on the workstation push with a
   GitHub App identity, not a token (PL5); and SBOMs carry each ecosystem's strongest hash,
   with SHA-512 for what Athanor delivers and the gap a documented deviation (PL24).
2. **No compiler cache for the kernel** (PR #250).
3. **CRA: comply now, at manufacturer level** (ADR-0081). Support period of five years for
   the product line, with the Fedora base rebased forward and the end date published.
   Digests promoted to `:stable` are never deleted. A signed evidence bundle per release is
   copied to an OCI registry off GitHub (`EVIDENCE_REGISTRY`, ADR-0106) and, from release 0.5,
   attached to a GitHub Release. Updates are automatic by
   default, with a time-limited postpone and an opt-out with a warning (ADR-0082, amends
   A2-26 and A2-5). Full wipe follows 1.0; ADR-0076 stands and the gap is documented.
4. **Product priorities (2026-10-06):** update delivery first; the pipeline is the
   product; x86-64-v3 only.
5. **Secret scanning and push protection** are on (2026-10-07) and are part of the
   recorded settings (PL9).
6. **Image signing in `release.yml`, `:latest` without an approval, `:stable` approved**
   ([ADR-0104](../decisions/0104-release-workflow-and-stable-gate.md), 2026-10-09). The
   image signing, its verification and the move of `:latest` leave the build for
   `release.yml`, which has its own concurrency group. `:latest` is signed with no `release`
   approval once the build's tests are green. The `release` approval gates only the
   promotion to `:stable`, which also needs the evidence and the dwell of UD4 and UD5
   (A2-4). Until step 3 of the image key rotation the signing job runs in `signing`, which
   keeps its required reviewer; from step 3 in `signing-images`, without one, 1.0 included
   (ADR-0098 item 6, ADR-0104 item 8); `signing-kernel` keeps its reviewer. The LUKS2 key backup is made
   before the key hierarchy of ADR-0103 D5, in the week of 2026-10-09 (ADR-0105), and D25's prohibition of a key-2
   transitional release before that hierarchy stands. ADR-0104 amends ADR-0080 item 1
   (`release.yml` no longer builds), ADR-0103 D2, D3 and D25, ADR-0098 item 6 (the
   reviewer of `signing-images` does not return at 1.0), the rationale of ADR-0088 item 5,
   and A2-4 (the promotion is approved, not automatic). Section 4.10 specifies it.

Merged work is part of the system this document targets: PR #248 (packages consumed by
content hash, `hash-` tags written last from the signed digest), PR #249 (the `system`
stage built once, UD40), PR #250 (no kernel ccache), PR #253 (sign-only jobs, D43), and
since revision 1: PR #265 (the signing jobs run in the entry workflow, section 3.2), PR
#266 (`pr.yml`, `gate`, `just check` and the known-red list, PB1), PR #268 (one lint per
release run, one package matrix, PL48) and PR #274 (every installed RPM checked against its
spec in the system stage).

## 3. Target topology

This section describes the target. Of its files, only `pr.yml` and `call-kernel.yml` (PR
#266), `maintenance.yml` (PR #264, with the settings drift check of PL52 alone),
`accept.yml` (PR #364), `bot-merge.yml` (ADR-0108, PR #365), `release.yml` (PB13, PRs #408
and #409) and the `kvm` composite action exist on `iso-v0`; every other entry workflow, stage and composite action, and the
`sign-kernel` job, are proposed. Today the kernel signing job is `nvidia-kmod-sign`
(environment `signing-kernel`) of `athanor-forge-orchestrator.yml` (PR #265), and the image
signing job is `sign-images` of `release.yml` (environment `signing` during the image key
rotation of [secrets.md](../operations/secrets.md) section 4.1). Revision 3 splits the
release in two entries: `build.yml`, which builds, and `release.yml`, which signs the images
and moves `:latest` (section 4.10, ADR-0104). Section 3.5 maps each of today's workflows to
its target.

### 3.1 Entry workflows

Eight workflows have triggers. Everything else is a reusable stage they call, except the two
jobs that sign, which are jobs of the entry workflow that runs them: `sign-kernel` of
`build.yml` and `sign-images` of `release.yml` (section 3.2).

| Entry            | Triggers                                       | What it does                                                                                                                                                       |
| ---------------- | ---------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `pr.yml`         | `pull_request`, `merge_group`                  | change detection, the `check-*` jobs (together `just check`), the build checks the change selects (specs, kernel, image, shell surfaces; on `merge_group` the specs only, PL44), one aggregate job `gate`, the only required check |
| `build.yml`      | `push` to `iso-v0` and `main`, `workflow_dispatch` | plan, packages, kernel and modules when their inputs changed, signing of the kernel, images pushed by `:<run_id>`; its last job dispatches `release.yml` for the run (PL54) |
| `release.yml`    | `workflow_dispatch` only, from `build.yml` on `iso-v0` or by hand, input `build_run_id` (PL54) | the candidate and its order (PL55, PL58), signing of the images, `:latest`, ISO, release evidence; its last job dispatches `accept.yml` (PL56) |
| `accept.yml`     | `workflow_dispatch` with a run id, from the last job of `release.yml` or by hand (PL56) | ISO and upgrade acceptance on the run's own digests (UD17, UD18), evidence files, the VSA                                       |
| `promote.yml`    | hourly `schedule`, `workflow_dispatch`         | selects the candidate with complete evidence after the dwell (UD5), runs the policy check, promotes by digest after the `release` approval (PL60), publishes the evidence bundle; checks out `RELEASE_BRANCH` (VAR4), not the default branch the schedule runs on |
| `bots.yml`       | daily `schedule`, `workflow_dispatch`          | one matrix over the bump scripts (kernel, system image, nixpkgs registry, specs, NVIDIA locks; *amended on 2026-11-11 by the maintainer:* and Smithay, weekly); each opens or updates one pull request through one shared script; the signer image and the shell rig build image, each built by the content hash of its inputs, with the bump of its pin as one of those pull requests (PL19); the pin pull requests are never merged by `bot-merge.yml` and wait for the code owner's review (ADR-0107, CI30). *Amended on 2026-12-03 (ADR-0152)* *(proposed, to be approved by the maintainer with the pull request that records it)*: every upstream image a bump script pins is listed in `forge/specs/azoth/keys/upstream/images.toml` with its trust anchor, a public key or `unsigned` with the reason; a `FROM` of an image the list lacks, a new digest of a signed image that `cosign verify --key` does not verify with the transparency log, or a claim whose docker-reference is not the listed repository stops the bump, which writes nothing and opens no pull request. *Amended on 2026-12-04 (ADR-0153)* *(proposed, to be approved by the maintainer with the pull request that records it)*: an image anchored on a Fedora release (`registry.fedoraproject.org/fedora` and `fedora-minimal`) is listed with the pinned Fedora key, the release directory, its checksum file and the exact archive name, and is never moved by the bot; its digest is the single manifest of that archive, and a move is a hand edit of the list and of the `FROM` lines, which the `check-anchor` job of `pr.yml` checks: once a change touches a build file or the list, every reference of every Containerfile and Dockerfile to an anchored image must pin the digest the anchor verifies to  |
| `bot-merge.yml`  | `workflow_run`, after the checks of a bot pull request | merges two kinds of bot pull request through `forge/scripts/bot_merge.py` (CI32): the spec bot's (`chore/update-specs-zero-trust`) and the system bump's (`bump/system-*`), once the checks of the pull request end green. The kernel bump uses `gh pr merge --auto` when its preparation is green, no NVIDIA lock moves and the kernel closes no Fedora security advisory (PL55), and otherwise waits for a person (ADR-0108), and the pin pull requests of the signer and rig build images are not merged by it. It stays apart from `bots.yml` because it runs on `workflow_run`, the verdict of the checks of the pull request, and so from the default branch's file (ADR-0108 item 2): one file opens bot pull requests, another merges two kinds of them. *Amended on 2026-12-03 (ADR-0152)* *(proposed, to be approved by the maintainer with the pull request that records it)*: `bot_merge.py` verifies again every new `FROM` digest of a signed upstream image in a system bump, against the list and key of its own checkout; an image the list lacks or a claim for another repository leaves the pull request for a person, and a signature that does not verify, or a cosign that cannot run, fails the job. *Amended on 2026-12-04 (ADR-0153)* *(proposed, to be approved by the maintainer with the pull request that records it)*: a new `FROM` digest of an image anchored on a Fedora release is verified again from the archive, with the list and key of its own checkout: the checksum file verifies with `gpgv` against a keyring of the pinned key alone, the archive's SHA-256 is read from the verified payload and matches, and its `index.json` names one manifest, the `FROM` digest; a chain that does not hold fails the job, and a verified archive that names another digest leaves the pull request for a person |
| `maintenance.yml`| daily and weekly `schedule`, `workflow_dispatch` | vulnerability rescan, settings drift check, run statistics; weekly: janitor, reproducibility and benchmark, fuzzing of the parsers that read untrusted input, Scorecard, CodeQL, cargo-mutants (its own `alert-mutants` job) |

### 3.2 Reusable stages and composite actions

| Stage (reusable workflow) | Role                                                                                                    | Runs where                         |
| ------------------------- | ------------------------------------------------------------------------------------------------------- | ---------------------------------- |
| `call-builder.yml`        | the builder image, by content hash (UD42)                                                               | hosted                             |
| `call-packages.yml`       | one matrix over the dirty packages of `plan.json`; tier repositories by `hash-` tag (PR #248, UD44)      | hosted                             |
| `call-kernel.yml`         | Azoth, `azoth-devel`, the NVIDIA modules once per kernel or NVIDIA change, unsigned. Today it is the kernel check `pr.yml` calls (build, boot, modules, verdict), publishing nothing | self-hosted ephemeral guest (build), hosted (the rest) |
| `call-kernel-publish.yml` | after the `sign-kernel` job of `build.yml`: boots the signed modules, publishes `azoth-nvidia` and `azoth-boot` with the provenance of the signed derivatives (PL19) | hosted, KVM for the boot |
| `call-image.yml`          | the `system` stage once and the three variants from its digest (UD40), every installed RPM checked against its spec (`system/check-image-rpms.sh`, PR #274) and every enabled timer against `forge/config/contacts.toml` (`system/check-image-contacts.sh`, ADR-0089) and the vmlinuz of the image against the Secure Boot certificate (`system/check-image-kernel.sh`); pushes `:<run_id>` only (UD24) | hosted                             |
| `call-tag.yml`            | after the `sign-images` job of `release.yml`: verifies the key-based signature as a machine does, then moves the tags (UD25) | hosted |
| `call-iso.yml`            | after the `sign-images` job of `release.yml`: builds the ISO from the signed digest of the default image, signs its `SHA256SUMS` keylessly with build provenance beside it, moves the ISO's `:latest` (PL32, PL35). Today the ISO is built in `call-system-image.yml` | hosted |

The two jobs that hold a key are not stages: `sign-kernel` (environment `signing-kernel`) is
a job of `build.yml` and `sign-images` (environment `signing-images`, `signing` until step 3
of the image key rotation) a job of `release.yml`, each between
the stage that hands it digests and the stage that publishes what it signed, all of them
exchanging files through the run's artifacts. A job of a called workflow reads the secrets
of its environment only when its caller passes `secrets: inherit`
([actions/runner#4453](https://github.com/actions/runner/issues/4453)): in run 37598455557 the sign job of `nvidia-kmod.yml`, called
by the Orchestrator without it, ran with both kernel keys empty although `signing-kernel`
holds them. An inherit would hand every secret of the repository to every job of the
stage, which D43 forbids, so a signing job lives in the workflow the event starts, where
its environment resolves. `verify.py workflows` rejects a job of a signing environment in
a workflow that has `workflow_call` among its triggers.

The build stages generate SLSA provenance themselves, so the signer identity of every
attestation is the stage, not the caller (PL21).

Composite actions carry the repeated steps, never logic:

- `.github/actions/setup`: checkout and the pinned tools from the repository flake;
- `.github/actions/attest`: provenance and SBOM attestations for a digest file;
- `.github/actions/verify-input`: verifies a consumed digest against its expected signer
  identity and writes the verified digest file;
- `.github/actions/alert`: opens or updates the alert issue when a scheduled run or a push run on `iso-v0` fails (PL51;
  exists, used by `kernel-weekly.yml`);
- `.github/actions/kvm`: KVM access for the runner user on hosted runners, for the boot and
  acceptance jobs (exists).

### 3.3 File contracts

Every stage reads and writes files under `$RUNNER_TEMP/out/` and uploads that directory.
The schemas live in `scripts/ci/schemas/` and every writer validates against them.

| File                          | Writer                    | Readers                         | Content                                                                                             |
| ----------------------------- | ------------------------- | ------------------------------- | --------------------------------------------------------------------------------------------------- |
| `changes.json`                | `pr.yml` change detection | `pr.yml` jobs                   | the areas a change touches (specs, kernel, shell, docs only; the image joins with its `pr.yml` job in PB11, PB12). `just check` (its `check-*` jobs) compiles and tests the Rust workspace on every change, and `Cargo.toml`, `Cargo.lock` and `.cargo/` select `shell`, except a root `Cargo.toml` that only adds workspace members and a root `Cargo.lock` that only adds packages of the workspace (no `source`): a new crate that no surface uses yet, while a surface that starts using it changes its own `Cargo.toml` (2026-11-07). On `merge_group` the kernel and the shell are not selected and the specs are (PL44, ADR-0146). Known gap: `deny.toml` belongs to no area yet (follow-up) |
| `plan.json`                   | `build.yml` `plan`        | every build stage               | dirty packages with content hashes, whether kernel or modules change, the variants of `images.json` |
| `kernel-artifacts.env`        | `system/kernel-artifacts.sh` | image, signing                | kernel, devel, module and boot digests and their registry (O5)                                      |
| `tier-digests.json`           | `call-packages.yml`       | `call-image.yml`                | tier repository digests, verified (UD44)                                                            |
| `image-digests.txt`           | `call-image.yml`          | signing, ISO, accept, promote   | `REPOSITORY TAG DIGEST` per variant (UD3)                                                           |
| `release-request.json`        | `request-release` of `build.yml` (`scripts/ci/release_request.py`) | `candidate` of `release.yml` | the build run id and attempt, workflow path, ref, commit, builder content hash, SHA-256 of `image-digests.txt` and of the `kernel-digests` files (PL55) |
| `release-candidate.json`      | `candidate` of `release.yml` (`scripts/ci/release_candidate.py`) | every later job of `release.yml` | the checked request, the order verdict per repository, `superseded`, and from PB4b one entry per repository: `repository`, `baseline_digest`, `candidate_digest`, `class`, `advisories`, `class_reason`, `updateinfo_timestamp` (PL55, PL58); from PB4b, beside it in the artifact, one unsigned release statement per image, which `sign-images` attests (PB4b, ADR-0127) |
| `evidence/<gate>.<image>.json` | each acceptance gate; the `signature` gate by `verify-images` of `release.yml`, uploaded as `evidence-<build_run_id>-signature` (PL56) | promote                         | UD4 evidence                                                                                        |
| `vsa.intoto.json`             | `accept.yml`              | promote                         | SLSA VSA over the run's digests                                                                     |
| `promotion.json`              | `promote.sh`              | evidence bundle                 | UD6 record                                                                                          |
| `metrics/<stage>.json`        | every stage               | `maintenance.yml` statistics    | durations, cache use, bytes pushed (PL53)                                                           |

### 3.4 The flow

```mermaid
flowchart LR
  subgraph PR["pr.yml (required: gate)"]
    C[changes] --> K[just check]
    C --> SB[spec builds]
    C --> KB[kernel check]
    C --> IC[image check]
    C --> SH[shell surfaces]
    K & SB & KB & IC & SH --> G[gate]
  end
  PR -->|merge queue| B
  subgraph B["build.yml"]
    P[plan.json] --> PK[call-packages]
    P --> KE[call-kernel]
    KE --> SK[sign-kernel job<br/>env signing-kernel]
    SK --> KP[call-kernel-publish]
    PK & KP --> IM[call-image]
    IM --> RQ[request-release]
  end
  RQ -->|workflow_dispatch| CA
  subgraph R["release.yml (own concurrency group)"]
    CA[candidate<br/>order check] --> SI[sign-images job<br/>env signing-images]
    SI --> L["call-tag<br/>:latest"]
    SI --> ISO["call-iso<br/>ISO"]
  end
  R -->|workflow_dispatch| A["accept.yml<br/>evidence + VSA"]
  A --> PR2["promote.yml<br/>policy, dwell,<br/>env release, :stable"]
  PR2 --> GH["GitHub Release<br/>evidence bundle"]
  PR2 --> M["machines verify signature<br/>(+ signed release attestation from 1.0)"]
```

### 3.5 Today's 30 workflows

| Workflow                         | Target                                                                                             |
| -------------------------------- | -------------------------------------------------------------------------------------------------- |
| `accept.yml`                     | kept: the acceptance entry of section 3.1, dispatched with a build run id (UD17, PL56); it replaced `iso-acceptance.yml` (PR #364) |
| `athanor-forge-orchestrator.yml` | renamed `build.yml` in PB12; its `nvidia-kmod-sign` job (PR #265) becomes `sign-kernel`. Its `sign-system-images`, `verify-system-images` and `tag-system-images` jobs left it for `release.yml` in PB13 (PR #409), as `sign-images`, `verify-images` and `tag-latest` (PL56) |
| `azoth-signer.yml`               | merged into `bots.yml`: the signer image is built by the content hash of its inputs, with provenance (PL19), and the bump of `forge/specs/azoth/signer/image.digest` is a bot pull request, not a hand edit |
| `bot-merge.yml`                  | kept: the bot merge entry of section 3.1, apart from `bots.yml` because it runs on `workflow_run`, the verdict of the checks of the pull request (ADR-0108 item 2, PR #365; doc_ci.md CI32; ADR-0118) |
| `call-build-builder.yml`         | kept as `call-builder.yml`, consumed by digest                                                     |
| `call-dag-compile.yml`           | renamed `call-packages.yml`; it already builds every dirty package in one matrix (PR #268, PL48) |
| `call-kernel.yml`                | kept: today the kernel check of `pr.yml` (PR #266); it gains the release build of `kernel-build.yml` and the module build of `call-nvidia-kmod-prepare.yml` |
| `call-lint.yml`                  | deleted: `just check` in `pr.yml`; the release path does not lint again (PL44). Today the Orchestrator calls it once per run (PR #268) and `kernel-build.yml` once more |
| `call-nvidia-kmod-prepare.yml`   | merged into `call-kernel.yml`: since PR #265 it holds the artifacts, build and prepare jobs of the module cycle |
| `call-system-image.yml`          | split into `call-image.yml`, `call-tag.yml` and `call-iso.yml`, which takes over its ISO build; its signing job moved to the Orchestrator (PR #265), then to `release.yml` as `sign-images` (PR #409) |
| `dependabot-cargo-locks.yml`     | kept: syncs sub-workspace `Cargo.lock` files on Dependabot cargo PRs (`workflow_run`, doc_ci.md CI35) |
| `forge-ghcr-cleanup.yml`         | merged into `maintenance.yml` (weekly janitor, section 5)                                               |
| `forge-util-update-specs.yml`    | merged into `bots.yml`                                                                             |
| `fuzz.yml`                       | merged into `maintenance.yml` (weekly fuzz job, like the janitor and the reproducibility checks; doc_ci.md CI31, PR #310; ADR-0118) |
| `kernel-build.yml`               | split: the check into `pr.yml` (done through `call-kernel.yml`, PR #266; its own `pull_request` trigger goes with the PB1 follow-up), the build and the publication into `call-kernel.yml`. It signs nothing: `vmlinuz` is signed by the Orchestrator's `nvidia-kmod-sign`, which becomes `sign-kernel` |
| `kernel-bump.yml`                | merged into `bots.yml`                                                                             |
| `kernel-weekly.yml`              | merged into `maintenance.yml` (weekly)                                                             |
| `maintenance.yml`                | kept (PR #264, the daily settings drift check of PL52); gains the scheduled jobs merged into it (PB12) |
| `nix-registry-bump.yml`          | merged into `bots.yml`                                                                             |
| `nvidia-build.yml`               | merged into `call-kernel.yml`                                                                      |
| `nvidia-kmod.yml`                | since PR #265 the boot and publication of the signed modules and `azoth-boot`: becomes `call-kernel-publish.yml`, whose identity `system/kernel-artifacts.sh` then trusts (PL12, D43) |
| `pr.yml`                         | kept (PR #266); gains the image check and the shell surfaces (PB11, PB12)                         |
| `promote-stable.yml`             | replaced by `promote.yml`                                                                          |
| `publish-rig-build-image.yml`    | merged into `bots.yml`: the build image of the shell rig is built by the content hash of its inputs, with provenance (PL19), and the bump of its pin is a bot pull request that waits for the code owner's review, as the signer's does, not a manual publication (doc_ci.md CI30, PR #303; ADR-0118) |
| `release.yml`                    | kept: the release entry of section 3.1 (PB13, ADR-0104, PRs #408 and #409) |
| `rust-security-audit.yml`        | deleted: `cargo deny` in `just check` (ADR-0075), the daily rescan in `maintenance.yml`            |
| `shell-surfaces.yml`             | merged into `pr.yml`, selected by change detection, the bar built once (PL45)                      |
| `smithay-bump.yml`               | merged into `bots.yml`                                                                             |
| `spec-build-check.yml`           | merged into `pr.yml`, selected by change detection                                                 |
| `system-image-check.yml`         | merged into `pr.yml`, selected by change detection                                                 |

The target has 15 files (eight entries, seven stages) plus five composite actions. Every one of
today's 32 files maps onto them or is deleted.

## 4. The trust chain, end to end

### 4.1 Source and review

**PL1. The product branches are protected by rulesets kept as code.** `iso-v0` and `main`
reject force pushes and deletions, require a pull request, require the `gate` check of
`pr.yml` and linear history. The rulesets live in `.github/settings/rulesets.json`, as two
rulesets, because a bypass actor is exempt from every rule of the ruleset that names it: the
integrity ruleset (merge queue, required `gate`, linear history, no force push, no deletion)
has **no bypass actor**; the review ruleset (pull request, with a code-owner review and no other
approval, PL4, ADR-0107) is the only one with a bypass actor, in the "for pull requests
only" mode. The bypass actor is the repository Admin role (`RepositoryRole` 5), which the
maintainer alone holds today: a ruleset does not accept a single user as a bypass actor.
Today `rulesets.json` (PR #264) holds one ruleset, `product-branches`, whose bypass therefore
also covers the merge queue and `gate`; PB2 splits it in two.
(SSDF PS.1; Scorecard Branch-Protection.)

**PL2. Changes land through the merge queue.** The `gate` runs on the `merge_group` commit,
so what lands passed `just check` in its merged state, and its builds are proven on the pull
request and again by the release build (PL44; for the kernel, ADR-0110), and the required check stays `strict: false` without
losing that guarantee. (Scorecard Branch-Protection.) Deferred on 2026-10-08 (PIPE-N06) until every required context is reported on `merge_group`; returned on 2026-11-06 for `iso-v0` alone ([ADR-0137](../decisions/0137-merge-queue-on-iso-v0.md)), which requires only `gate` since #379, in a ruleset of its own, `product-queue`, with no bypass actor, because a ruleset applies its rules to every branch it covers and `main` requires `Kernel gate`, which no `merge_group` run reports. `main` has no queue: a pull request lands there by squash-merge once its checks are green on its head. `verify.py workflows` refuses a queue while a context required on a branch it covers is reported by no workflow that runs on `merge_group`.

**PL3. One required check, always reported.** `gate` depends on every job of `pr.yml`, runs
with `if: always()`, and fails when any job it needs failed or was cancelled; a skipped job
is a pass. Path filters never decide whether a required workflow runs: the change-detection
job decides which jobs run, so a required check is never left pending
(https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-protected-branches/troubleshooting-required-status-checks).

**PL4. CODEOWNERS names existing owners and existing paths,** and `verify.py` checks both.
Pull requests opened by an agent or a bot require the review of a code owner, and no other
approval, except on the paths `.github/CODEOWNERS` leaves without an owner
([ADR-0107](../decisions/0107-code-owner-review-with-unowned-paths.md), amending ADR-0062;
recorded in `.github/settings/`); the merge queue and `gate` are the controls on every pull request. The
repository Admin role, held by the maintainer alone, is the bypass actor of the review ruleset
only, in the "for pull requests only" mode, recorded in the settings file (PL1, PQ5): the maintainer's own pull requests merge without a second
review and still pass the merge queue and `gate`. No one pushes directly to a product
branch, in an emergency either: an urgent fix is a pull request whose change detection
selects the minimum.

**PL5. Agents and bots act through GitHub App identities, never personal tokens.** Tokens
come from `actions/create-github-app-token` per job, scoped to the repository and the
permissions the job needs, and expire within the hour. Personal access tokens are removed
from the repository secrets. There is one App per role, the bots and the agents. Agents on
the workstation push with their App identity, not with a fine-grained token: a token of the
maintainer would make an agent's pull request the maintainer's, which passes under the review
bypass and voids the code-owner review of PL4. The bots' App private keys live in environments
scoped to the job that mints their tokens, never as a repository secret; the agents' App private
key lives in the maintainer's secret store. Each key has a row in
`docs/operations/secrets.md` for its custody and rotation.

`prevent_self_review` stays off while the maintainer is the only required reviewer of the
signing environments. GitHub refuses the approval of the user who triggered the run
(https://docs.github.com/en/actions/managing-workflow-runs-and-deployments/managing-deployments/managing-environments-for-deployment),
and the maintainer triggers every release they merge, dispatch or re-run, so the switch
would leave those runs without a possible approver. Approval resting on one account is an
accepted risk, bounded by the deployment branch restriction to the protected branches, the
integrity ruleset without bypass (PL1), the key isolation of PL11 and the absence of an
administrator bypass (PL15). Which actor GitHub records for a push made by the merge queue,
and so who triggered the build run it starts, is measured in PB2's gate; the actor of the
`release.yml` run that a build dispatches is measured in PB13's gate (PL54).
`prevent_self_review` is switched on when a second human reviewer is listed in both
environments (D43, ADR-0088).

**PL6. Bot pull requests merge through the same queue and the same gate.** Auto-merge is
enabled by the bot's App identity from a default-branch run, never from a job that runs
pull-request code.

### 4.2 Workflow and build isolation

**PL7. Least privilege per job.** Every workflow declares `permissions: {}` at the top and
each job asks for exactly what it uses. No workflow uses `pull_request_target` or
`workflow_run` with pull-request code. `verify.py workflows` enforces both. (Scorecard
Token-Permissions, Dangerous-Workflow.)

**PL8. Everything executed is pinned.** Actions by full commit SHA (with
`sha_pinning_required: true` in the repository settings, switched on only once every action
is pinned by SHA, the action part of `verify.py pinning`, so no workflow fails at start in
between), container images by digest
(UD43), tools from the repository flake and its `flake.lock`, never from an unpinned
`nixpkgs#` reference. `verify.py` gains a `pinning` check. The self-hosted runner's release is pinned by SHA-256
(`scripts/runner/build-image.sh`), the runner is configured not to replace itself when a job
is assigned (verified on the runner VM in PB3), and a bot bumps the pin before GitHub's
support window for runner releases closes. (Scorecard Pinned-Dependencies; SSDF PS.2.)

**PL9. Repository security settings are code.** Secret scanning, push protection,
private vulnerability reporting, Dependabot alerts, Actions permissions and environments
are recorded under `.github/settings/`, and the drift check of PL52 compares them with the
live repository.

**PL10. Jobs of different trust levels never share writable state.** Pull-request jobs
and release jobs never read a cache, volume or runner state the other wrote. On the
self-hosted runner each job runs in an ephemeral guest (`scripts/runner/`) that keeps no
volume across jobs: `scripts/runner/vm.sh` recreates its cache and scratch disks empty for
every job (#1191). Any guest may take a pull request's job or a release's, and a pull request's
kernel build is the one the push may publish (ADR-0110), so a volume kept for pull requests
alone would still reach a release. A pull request from a fork never runs on it (PQ3).
Release-path builds restore no cache: a cache is an input the provenance does not name
(PL20), and any job of the default branch can write one; the kernel made the same choice
(PR #250). Pull-request builds may restore caches by prefix. `verify.py workflows` rejects a
cache step in a release-path job. *Amended on 2026-11-15 (#1174):* `call-dag-compile.yml`
no longer restores the Rust and sccache caches this paragraph recorded as debt, and the check
takes as the release path every workflow with a job in a signing environment or in `release`
(PL11, PL60) or a job whose token has `id-token: write` (a keyless signature, attestation or
provenance) or `packages: write` (a push to the registry with the job's token), from the job or
from the workflow, and every reusable workflow of the repository such a workflow calls. The
whole workflow counts, since its other jobs build what that job signs or pushes. A push to
another registry with a credential of its own is not seen. A release-path job uses only the
actions of an allow-list, `RELEASE_PATH_ACTIONS` in `verify.py`, each checked to restore and save
no cache and matched without regard to case or ref, and gives no build sccache on the Actions
cache (`SCCACHE_GHA_*`, `ACTIONS_CACHE_URL`, `type=gha`) or a `cache-from` or `cache-to` of any
type in a run step or an `env`; both hold for its steps and for those of a local composite
action they use. An action joins the list once it is checked to cache nothing. A job-level
`uses:` on the release path names a workflow of this repository as
`./.github/workflows/<file>`: a call to another repository, to this one by its qualified name
and a ref, or through `..` fails the check, which could not follow it. One store is mounted
from outside the build and the check does not see it: the self-hosted `build` job of `kernel-build.yml` mounts
`$HOME/.cache/azoth`, where the kernel sources are downloaded, on the guest's cache disk, which
starts every job empty (#1191). It holds verified inputs, not build outputs: `forge/specs/azoth/build.sh` checks every file listed in
`SOURCES/sources.sha256` against it, and the CachyOS and kernel.org tarballs and the Fedora SRPM
against their signatures, before it uses any. The `prep` job of
`kernel-bump.yml`, which writes that list for a new version, mounts an empty store made for the
run, `$RUNNER_TEMP/azoth`, so no file another build left on the cache disk enters a
manifest (#1181). The mount is a `-v`
in a shell step, and telling a host path that outlives the job from one that does not would
need to know each runner's disks, so the check does not try; `scripts/runner/tests/test_vm.py`
fails if a guest boots with a disk an earlier guest wrote.

**PL11. A job that holds a signing key builds nothing and runs no third-party action but the pinned cosign installer**
(D43). It runs the pinned signer image on the exact digests a build job handed over, and
`verify.py workflows` rejects any other step in a job that names an environment with a key,
and such a job in a reusable workflow (section 3.2). *Amended on 2026-10-21 (ADR-0127):* the
one exception is `sign-images`, which installs cosign with `sigstore/cosign-installer`, pinned
by full commit SHA, and runs `cosign attest` beside the image key to sign the release
attestation of PB4b (D43). `COSIGN_*` is set only on the steps that sign and attest, never at
the job level, so the installer step does not receive it.

### 4.3 Intermediate artifacts

**PL12. Every hop is consumed by digest and verified with an exact identity.** Each
artifact one stage hands to another (builder image, the `azoth-signer` image, the shell rig build image, package images
by `hash-` tag, tier repositories, kernel, devel, modules, boot image) is resolved to a digest once, verified
with `cosign verify` (or `gh attestation verify`) against the exact certificate identity
of the stage that produced it, and used only by that digest. An identity is matched as an
exact string, not a pattern. This extends UD44 from tier repositories to every hop. One
named exception: the shell rig image `athanor-shell-rig@<rig-image.digest>` that `rig.sh`
pulls is published by hand with `rig.sh publish-image`, no workflow publishes it, and so it
is not yet a verified hop (#505). A second named exception: on a builder miss, a builder built
from the checkout, unsigned and never published, serves a pull request's own test. Spec Build
Check hands it to its build jobs as a one-day artifact (`doc_build_system.md`, section 5).

**PL13. Tags inside the build chain are names, not inputs.** `hash-<h>` and `<run_id>` tags
are written once, after the signature of the digest they name verified (PR #248, UD25);
`latest` is never read by a build stage. A pull request builds against the digests its
own pins resolve to, never against a moving tag.

**PL14. The trusted namespace is one variable.** Every image reference is built from
`REGISTRY_HOST` and the repository owner, each with a default, from one script
(`scripts/ci/registry.sh`); the variant list comes from one file,
`forge/config/images.json`. RA-12's single literal stays the only exception. The key-isolation
lint of `verify.py workflows` reads the registry from the same variable instead of matching a
literal host, and recognises the runners a signing job may use from an explicit allow-list,
not from a pattern.

### 4.4 Signing

**PL15. Two key domains, two environments** (D43): `signing-kernel` (Secure Boot key for
`vmlinuz`, module key for the NVIDIA modules) and `signing-images` (cosign key). Each
deploys only from `iso-v0` and `main`, has `can_admins_bypass: false`, and lists required
reviewers, except `signing-images` from step 3 of the image key rotation on, 1.0 included
(ADR-0098 item 6, ADR-0104 item 8). A release that does not change the kernel asks for one approval until
step 3 and none after it; the promotion to `:stable` asks for the `release` approval (PL56,
PL60, ADR-0104).

**PL16. Sign, verify, then tag** (UD25). The signature the signing job wrote is verified
through the same policy a machine uses before any tag moves, by `verify-images` of
`release.yml` (PL56); `main`'s own copy of the Orchestrator keeps `verify-system-images` for a
hand release of `main`.

**PL17. Keyless signatures accompany key-based ones** (UT2): the keyless Sigstore
signature carries the workflow identity; the key-based one is what machines verify
offline. The kernel artefacts follow the same rule from the release signing step on
(ADR-0096); checks before that step keep verifying the keyless record. The one exception is the
scan of PL27, which reads the keyless SBOM of a digest it has verified with the project key.

**PL18. Key rotation and revocation are runbooks,** in `docs/operations/`, each a
sequence of releases (UD27): new key shipped in a promoted image, then used.

### 4.5 Provenance

**PL19. Every artifact has SLSA provenance:** packages, tier repositories, builder image,
the `azoth-signer` image, the shell rig build image, kernel, devel, modules, boot image, the three system images and the ISO. Provenance is the
`https://slsa.dev/provenance/v1` predicate, generated by `actions/attest-build-provenance`
inside the stage that built the artifact, in the job that built it, so the provenance's
runner environment is the build's. The signed derivatives are the one exception: the signed
`vmlinuz` of `azoth-boot` and the signed NVIDIA modules of `azoth-nvidia` are new bytes
written by the `sign-kernel` job, which runs no step but the signer (PL11). Their provenance
is generated by `call-kernel-publish.yml`, names the unsigned digest and the signing run as
its inputs, and claims Build L2 (PL21). The shell rig image `athanor-shell-rig` is outside
this list until a workflow publishes it (#505).

**PL20. Provenance names its inputs by digest:** source commit, builder digest, base image
digest, tier digests, kernel artifacts. A digest absent from the provenance is an input
the build must not have read.

**PL21. Build L3 is verified, not claimed.** `scripts/ci/verify_release.sh <run_id>` runs
`gh attestation verify --signer-workflow` for every digest of the run against the stage
that must have built it, and the release evidence records the result. Public statements claim the level this script
verifies and nothing higher (RA-3). The script passes `--deny-self-hosted-runners` for every
artifact claimed at Build L3 and records each attestation's runner environment in the
evidence. Artifacts built on the self-hosted runner (`azoth`, `azoth-devel`, the debuginfo
and MicroVM kernels) and the signed derivatives of PL19 (the signed `vmlinuz` of
`azoth-boot`, which carries that build's bytes, and the signed modules of `azoth-nvidia`)
claim Build L2. Build L3 for the kernel would need its build on a hosted runner, which is
not planned; for a signed derivative it would need provenance from the job that wrote its
bytes, which PL11 forbids.

### 4.6 SBOM

**PL22. One SBOM format: CycloneDX 1.6 JSON,** generated by the pinned syft for every
artifact of PL19 and attested with the CycloneDX predicate type. Why CycloneDX 1.6: BSI
TR-03183-2 v2.1.0, which is the most concrete technical reading of the CRA's SBOM duty
available, accepts CycloneDX 1.6 or later or SPDX 3.0.1 or later, with SHA-512 hashes
(https://www.bsi.bund.de/SharedDocs/Downloads/EN/BSI/Publications/TechGuidelines/TR03183/BSI-TR-03183-2_v2_1_0.pdf).
The pipeline emits SPDX 2.3 today, which that reading does not accept; CycloneDX 1.6 is
supported by the scanners of PL25 and by syft. SPDX 3 is reconsidered when the toolchain
emits it.

**PL23. The SBOM covers the top level and the inside.** The system images list every RPM
and, through `cargo auditable` metadata in the Rust binaries, every crate; the kernel SBOM
lists its configuration and patches; the ISO SBOM names the image digest it installs.

**PL24. The SBOM is checked, not only produced.** `scripts/ci/sbom_check.py` fails a
release whose SBOM lacks, for any component, a name, a version, a supplier, a licence, a
PURL, a dependency relation, or the strongest hash its ecosystem publishes (SHA-256 for RPMs
and crates). Every file Athanor builds and delivers (the images by digest, the ISO,
`vmlinuz`, the modules, the evidence bundle) also carries a SHA-512 hash. TR-03183-2 asks
for the SHA-512 of every component's deployable form; no tool in the chain produces it for
upstream RPMs and crates, so that gap is a documented deviation in `docs/compliance/`, not a
check relaxed at release time. `sbom_check.py` has a fixture test for each ecosystem (RPM,
crate, image, kernel).

### 4.7 Vulnerabilities

**PL25. Every candidate is scanned before promotion.** `scripts/vuln/scan.sh` runs grype
on the SBOM, osv-scanner on `Cargo.lock`, and `dnf updateinfo` against the image's RPM
database. Its report is an evidence file of UD4.

**PL26. Exploitability is recorded as VEX.** Statements live in
`security/vex/*.openvex.json` (OpenVEX, https://github.com/openvex/spec), are reviewed like
code, and are passed to the scanner. A finding of high or critical severity blocks promotion when
a fixed version is available in the enabled repositories and no VEX statement of
`not_affected` or `fixed` covers it (grype `--only-fixed`, or the equivalent filter of each
scanner). A finding without a fixed version is reported in the evidence and does not block;
a `not_affected` statement is written only with its analysis.

**PL27. Promoted digests are rescanned daily** by `maintenance.yml`. A new finding against
`:stable` with a fixed version available opens the CVD workflow of section 6 and raises the
alert of PL51; findings without a fix are listed in the weekly statistics.
In 1.0 the job `image-vulnerabilities` (`scripts/ci/image_vulnerabilities.py`, #1173) scans
`:stable` and `:latest` of every system image with grype. It verifies the digest with the
project key, then reads its SBOM (PL17). A high, critical or unrated finding fails the job when it
is in a Fedora RPM with a fixed build, or in a component that has a fixed version and sits inside a
package this repository builds or in no package at all; the failure raises the alert of PL51, and
the report names the package and the fixed version. The other findings are only listed: those with no fix, those below high,
and those in a component inside a package somebody else builds, which waits for that package.
The packages the scanner cannot match, such as the Azoth kernel, are named. The job also fails
when a signature, an SBOM or the vulnerability database cannot be read or verified, when no
Fedora package is recognised, when `:latest` is missing, and when a fixture with a known
vulnerability is not reported. A missing `:stable`, as of an image never promoted, is named and
does not fail it. The CVD workflow and the weekly statistics come with PB8.

**PL28. Static analysis runs on every pull request** through `just check` (clippy, ruff,
shellcheck, actionlint, cargo deny) and CodeQL runs weekly for Rust, Python and the
workflows; a weekly cargo-mutants job in `maintenance.yml` (`scripts/ci/mutants.sh`) reports
the mutants that the tests of `athanor-sal` and the platform crates under `system/` do not
catch, and fails only when the run itself fails. cargo-machete fails a pull request that declares a dependency no source uses.
`just check` also runs zizmor offline over the workflows and local actions, for
template injection, broad token permissions, persisted checkout credentials, unpinned actions
and dangerous triggers.
Semgrep CE runs in the same gate on the repository's own rules of `.semgrep/`, each
with its test, for invariants no `verify.py` check enforces, and with no registry, metrics or
network. (SSDF PW.7, PW.8; Scorecard SAST.)

### 4.8 Acceptance, VSA and promotion

**PL29. Acceptance produces a VSA.** `accept.yml` runs the ISO and upgrade acceptance on
the run's own digests (UD17, UD18) and writes a SLSA VSA
(`https://slsa.dev/verification_summary/v1`) whose `resourceUri` is each digest, whose
`policy` names the version of `scripts/ci/policy.json`, and whose `verifiedLevels` records
the SLSA level PL21 verified. The VSA is attested keylessly by `accept.yml`.

**PL30. Promotion verifies a policy, not a list of files.** `promote.sh` calls
`scripts/ci/policy_check.py`, which reads `policy.json` and verifies, for every digest:
the key-based signature, provenance from the expected stage, an SBOM that passes PL24, a
scan without blocking findings (PL26), the VSA, and the evidence of UD4. The `hardware`
evidence of the NVIDIA variants counts only as a signed statement (an in-toto predicate
signed by the maintainer's identity or by a key `policy.json` names) attached to the digest;
until `athanor-update report-evidence` produces one, an NVIDIA variant promotes only through
an explicit **[M]** override that the evidence bundle records. Before PB5 builds
`policy_check.py`, a spike runs Conforma's `ec validate image`, which runs standalone without
Kubernetes (https://conforma.dev/docs/user-guide/cli.html), against one release run: if it
evaluates these rules, PL30 is `ec` with a policy in the repository and `policy_check.py` is
a thin wrapper; if not, section 11 records the measured reason.

**PL31. Releases have one monotonic order.** Machines order releases by the build time of
UT9 (`org.opencontainers.image.created`), never by the version string; its serial is a
display value, since a CI run number restarts when a workflow file is renamed (PB12). The
build time is signed when the release is signed, in the key-signed attestation of the
`sign-images` job (environment `signing-images`) that also carries the security class (PQ4), so an offline machine
verifies it with the shipped key (UT2, UT3). A machine refuses an image whose signed build
time is older than the one it runs (UT5, UD7). This gives the rollback protection of TUF without a
TUF repository (section 11). Freeze protection, an expiry that machines enforce, needs a
signature renewed on a schedule, and so a key in a scheduled job; promotion holds no key
(PL42). An expiry is therefore not part of this design: it needs a new requirement in
doc_update_trust.md before any key is placed in a scheduled job.

### 4.9 Install path and machines

**PL32. The ISO is signed and names its image by digest.** The ISO is built after the
images are signed, so its `SHA256SUMS` is signed keylessly (Sigstore) by the stage that
built it, `call-iso.yml`, with build provenance beside it, and published with the ISO: no key and no
approval, and a user verifies it with `cosign verify-blob` against that exact workflow
identity (PQ2). The ISO users are given is the one `:stable` names: the last step of the
`promote` job of `promote-stable.yml` moves `athanor-iso:stable` to the digest of the ISO the promoted run's
acceptance tested, which the promotion record names (PL35). Its kickstart leaves the machine on
`:stable` through the signed transport (UD2, ADR-0114), and the installer carries the policy
of UT3 (UD22).

**PL33. Every machine verifies before it switches** (UD11, UD23): signature through the
shipped policy, and from 1.0 the key-signed release attestation of PL31 (build time and
security class).

**PL34. The maintainer's machines leave the unverified transport** by UD15's three steps,
onto `ostree-image-signed` under `ars-regia` (UD11), as block PB6 with a maintainer
action.

### 4.10 The release workflow

ADR-0104 moves the image signing, its verification and the move of `:latest` out of the
build into `release.yml`, and gates the promotion to `:stable` with the `release`
approval. PB13 builds it before PB12 renames the files: until then `build.yml` is
`athanor-forge-orchestrator.yml`, `call-tag.yml` is the `verify-images` and `tag-latest`
jobs of `release.yml`, and the ISO is still built in `call-system-image.yml`; its
`:latest` moves on `main` only, through `main`'s old jobs, never through `tag-latest` (PL35).

**PL54. `release.yml` starts on `workflow_dispatch` only, from the build it releases.** The
last job of `build.yml`, `request-release`, runs under `!cancelled()` only when every
other job concluded `success` or `skipped` and the image job `success`, an explicit list
of `needs.<job>.result` as `sign-system-images` has today (`!cancelled()` alone is true
after a failure too); `candidate` checks the same rule again (PL55). It writes
`release-request.json` (PL55). On `iso-v0`, the default branch, it then dispatches
`release.yml` on that ref with one input, `build_run_id`, after a push and after the
nightly schedule (04:00 UTC) alike (PQ18). On `main` it dispatches nothing: `main` is
frozen (PQ1), and `release.yml` releases only from `iso-v0`: every job checks that the
run's ref is `refs/heads/iso-v0` and fails, never skips, on any other ref, so such a run
shows red. The input `build_run_id` must match `^[0-9]+$`, and every job passes it to its
scripts through `env`, never interpolated into a `run:` line, as `promote-stable.yml`
does. A hand release of `main` remains possible only through
`main`'s own old jobs, which write no marker and leave `:latest` unlabelled, the fallback
of PL55. ADR-0098 option A archives and deletes `main` (`docs/operations/branching.md`
section 3), and after that this fallback disappears. This implements PQ1 and is part of this proposal, not a separate decision. That job and `request-acceptance` (PL56) alone have `actions:
write`. The permission also lets them dispatch any other workflow of the repository; the
candidate check of PL55 bounds what such a dispatch can get signed, and the environment
`release` on every job that moves `:stable` (PL60) bounds what the promotion moves. Neither
binds the registry: the `GITHUB_TOKEN` of any workflow run with `packages: write`, on any
branch, can push GHCR tags, so a contributor with write access can copy an already signed
digest onto `:stable` and skip the evidence, the dwell and the approval. Machines still
refuse an unsigned or older image (UT5). The maintainer accepted this risk on 2026-10-11
([ADR-0111](../decisions/0111-pipeline-revision-3-approval.md) item 5) until #405, which added the daily job `stable-promotions` of
`maintenance.yml` (`scripts/ci/stable_promotions.py`): it fails unless `:stable` is the digest of the newest
promotion record, `:stable-previous` that record's `previous_stable` and every `:stable-<day>` the last record of
its day (doc_ci.md CI29), so a copy no promotion made is detected. A dispatch made with
`GITHUB_TOKEN` starts a run, unlike the other events that token creates
(https://docs.github.com/en/actions/security-for-github-actions/security-guides/automatic-token-authentication).
The maintainer may dispatch `release.yml` by hand with a build run id, on `iso-v0`,
to release a build again. The security class, its advisory ids and the build time are never
dispatch inputs: `candidate` derives them from the difference between the current
`:latest` and the candidate, and the build time from the images (PL31, PL55, PQ4, PQ17). A failed dispatch fails the build. `verify.py
workflows` rejects any other trigger in `release.yml`. Rejected: `workflow_run`, which runs
the default branch's file with the default branch as `github.ref`, so neither the
environment's branch policy nor the concurrency group can tell `iso-v0` from `main`, and
which also fires for failed and cancelled builds; `workflow_call`, which runs in the
caller's concurrency group and leaves the environment's secrets empty (section 3.2).

**PL55. The candidate is the build's own output, checked against the API.**
`scripts/ci/release_request.py` writes `release-request.json`, validated against
`scripts/ci/schemas/release-request.schema.json`: the schema version, the build run id and
attempt, the workflow path, the ref, the commit, the builder content hash, the SHA-256 of
`image-digests.txt` and the SHA-256 of the two files of the artifact `kernel-digests`,
`kernel-digests.txt` and `kernel-unsigned.txt`, the second of which lists the kernel
artefacts that `sign-images` signs with the project key (ADR-0096). It is uploaded as the
artifact `release-request` beside `image-digests` and `kernel-digests`. The `candidate`
job of `release.yml` downloads the three artifacts through the API
(`actions: read`) and runs `scripts/ci/release_candidate.py`, which refuses the request
unless the API's record of the build run agrees with it: the workflow path is that of
`build.yml`; the run attempt is the request's; `head_branch` is the release run's ref, which
must be `iso-v0`: `candidate` refuses a build of any other branch itself, not only through the
environment's branch policy; the event is `push`,
`workflow_dispatch` or `schedule`; every job other than `request-release` concluded
`success` or `skipped`, and the image job `success`; `head_repository` is the repository
itself; `head_sha` is the request's commit and is on `iso-v0`: the tip is read from the
`branches` endpoint, and the `compare` endpoint between the two commit ids answers
`identical` or `ahead`, never a `git` lookup of a name that a tag called `iso-v0` can
shadow. `candidate` reuses `system/trusted-run.sh` for these checks, with a mode for a
build run still `in_progress` while its `request-release` job ends. The hashes of
`image-digests.txt` and of the `kernel-digests` files are the request's. It
lists, from the API, the successful builds of its own ref between `:latest` and the
candidate that were not released, as `superseded`.

The release's security class and advisory ids are derived from durable data only, the
difference between the current `:latest` and the candidate, never from per-build records
or images that expire (section 5), and never from a dispatch input:

- the `release-class.toml` files of ADR-0094 item 4 committed in the git range
  `<base>..<candidate>`, the commits reachable from the candidate's commit and not from
  `<base>`. Each file names one motivating change, at `release/class/<YYYY-MM-DD>-<slug>.toml`,
  with `class = "security"`, `advisories = ["CVE-…", "FEDORA-…"]` and an optional
  `repositories = [...]`, whose absence means every repository; a file added or modified in
  the range counts (ADR-0127). `<base>` is the commit of the `org.opencontainers.image.revision` label of
  `:latest` when it has one; otherwise it is the `revision` of the newest release marker
  of the repository, which section 5 keeps. From PB4b, `tag-latest` pushes the marker
  `released-<revision>-<build_run_id>` on each digest it moved `:latest` to, after the
  move, so a marker names a digest that `:latest` held and never an unreleased image. It is a tag
  written once, with no key, whose prefix no other tag scheme uses (`<run_id>`, `hash-<h>`,
  `sha256-<hex>`, `latest`, `stable*`, `main`), and whose run id keeps it unique when the
  nightly build releases the same commit again. Markers are ordered by the `revision` of
  the verified attestation on the digest they name, which must equal the revision in the
  tag name, or `candidate` fails. The newest marker is the one whose revision comes last in
  the history of `iso-v0`, ties going to the larger run id; build time does not order
  markers. A marker counts only when its attestation verifies with the keys of the
  checked-out tree, the tip of `iso-v0` that `release.yml` checks out: markers are registry
  tags that any workflow with `packages: write` can push, so one with no attestation, or
  one that does not verify, is ignored and named in the run summary, and never becomes
  the base ([ADR-0111](../decisions/0111-pipeline-revision-3-approval.md) item 4). A verified marker whose attested
  revision is not in the history of `iso-v0`, including a commit on no branch, fails
  `candidate`, as a missing label commit does. `release.yml` releases only from `iso-v0` (PL54), so such a marker cannot come
  from it, and if one appears, failing is correct. Only the PB4b attestation on the digest a marker names counts, so an image signed
  but never tagged, after a failed `verify-images` or `tag-latest` (PL59), is never the
  base and its commits stay in the range. A hand release of the frozen `main` in between,
  through `main`'s old jobs, costs nothing: the range starts at the last marked `iso-v0` release. The range is defined
  whether or not `<base>` is an ancestor of the candidate, as long as the commit exists in
  the repository; a `<base>` absent from the repository fails `candidate`. A `:latest` with a PB4b attestation and no marker, left by a `tag-latest`
  that moved the tag and stopped before the marker, never reaches `candidate`: the first
  job of `release.yml`, `mark-current`, writes its marker first (PL56);
- for each Fedora package whose NEVRA differs between the RPM databases of `:latest` and
  the candidate, the Fedora updateinfo advisories of `type="security"` whose fixed NEVRA is newer than the
  `:latest` one and not newer than the candidate's, so nothing outside the difference is
  claimed. The Azoth kernel takes no part: its packages keep Fedora's names, `kernel` and
  `kernel-*`, with an NEVRA of their own, so the comparison would be an inference (amended
  2026-11-01, #655). This is a use of its own, not the scan of PL25. An advisory published late can
  change the answer, so the record of the release pins the answer that was used, with the
  timestamp of the updateinfo metadata, for audit. An unavailable source fails; an empty
  result is valid and means no Fedora advisory. The source is the updateinfo of the `updates`
  repository of the candidate's `VERSION_ID`, reached through the Fedora metalink and checked
  against the `repomd.xml` checksum (ADR-0127); the spec names no other advisory
  source.

The class is security if any source says so, and the advisory ids are their union. A
release that carries a security fix to a package Athanor builds states it in a
`release-class.toml` file of the git half: the maintainer adds the file, and for the kernel
`candidate` checks it. The other packages Athanor builds under a Fedora name stay in the
Fedora half above, and nothing checks their file. With a labelled baseline and the
same `VERSION_ID`, a kernel change that closes a Fedora advisory of `type="security"` for
`kernel`, one whose upstream version is newer than the `:latest` one and not newer than the
candidate's, fails `candidate` unless a `security` file for that repository is in the range.
A Fedora advisory never sets the class of the kernel by itself: a release would apply
without confirmation on an inference from version numbers (amended 2026-11-01, #655). The
kernel bump reads the same advisories: one that closes an advisory names it in its pull
request and is not auto-merged, and the bot never writes the file (amended 2026-11-02). Each
reads the repository as it stands: an advisory listed after the bump still fails `candidate`,
and one dropped because a newer kernel update replaced it is seen by neither. The
content of a release whose pending run was replaced (PL49) is in that difference, so the
next release carries its class. The class is per repository: each image repository's own
`:latest` is its baseline. The revision label is a build check: an image without it fails
the image checks of its own build (PB13), so an unlabelled `:latest` is one published
before PB13 or a hand release of the frozen `main`, whose tree lacks the label. Two
bootstrap cases remain, and nowhere else does `candidate` fall back:

- `no-baseline`, the first release of a repository: there is nothing to compare and
  nothing to lose, so `candidate` records `class = feature`, `advisories = []`;
- `unlabelled-baseline`, an unlabelled `:latest` while the repository has no release marker
  yet, the true bootstrap: the git half is skipped, and the Fedora half still runs
  against the `:latest` image, its baseline in every case. If it finds advisories, the class
  is `security` with those advisories; otherwise it is `feature` with none.

A change of the Fedora release is no fallback but a third case that `class_reason` records:
when `VERSION_ID` differs between the baseline and the candidate, every build of the new
release compares later than the old one's, so the Fedora half counts no advisory and does not
fetch the updateinfo (`updateinfo_timestamp` is `null`); the release is classified from the git
half alone, and `class_reason` reads `base-change:<from>-><to>` (for example
`base-change:43->45`), after `unlabelled-baseline,` when the baseline is unlabelled
(maintainer decision of 2026-10-22, #681). A Fedora security fix that arrives with the change
of release is therefore not labelled `security`: across a base change only a `security`
`release-class.toml` in the git half yields `security`, and the release otherwise reads as
`feature`, the side that asks the user to confirm (ADR-0094 item 5).

In the two bootstrap cases, `class_reason` records the case. The fallback to `feature` extends the rule of
ADR-0094 item 5, that an unknown class reads as feature, the side that asks the user to
confirm, to a signed record that carries `class_reason`, as part of this proposal. It is
not silent: `class_reason` goes in the run summary and in the job summary the maintainer
approves for the promotion to `:stable` (PL60). Each repository's first marked release
ends its fallback, so the step needs no switch. At bootstrap, and on a
`base-change:*` reason, the maintainer does nothing on a `class_reason`; anywhere else it is
a defect to report. With a labelled
baseline, a missing or unavailable updateinfo source, or an unreadable image, fails
`candidate`, because the answer would otherwise be wrong.

The marker order holds through the image key rotation: PB4b depends on PB13, so once
markers exist every release runs through `release.yml`, and the gate of PB5b, a release
signed with key 2 alone and one more release after it, writes key-2 markers before
`athanor-image-1.pub` leaves the tree; if PB4b lands after PB5b, no marker is signed with
key 1. The move to a fresh repository at 1.0, planned but not yet a decision record, must
settle its own baseline, and is outside this revision. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* here and in PB4b and PB5b
"key 2" reads as the online key in force under the root (ADR-0128 item 1 as amended). *Amended on 2026-12-13 (proposed, to be approved by the maintainer with the pull request that records it; [ADR-0155](../decisions/0155-ship-1-0-from-this-repository.md), #1656):* the move waits until after 1.0, and its own record settles the baseline then.

PB13 builds `release_candidate.py` with the request check of this item, the order check of
PL58 and the `superseded` list. PB4b adds the class derivation and the release attestation. Row 25 of `release-1.0.md` (UT13) takes those two first; the markers, `mark-current`, the janitor's marker rule and the re-run rule stay with the rest of PB4b (ADR-0120), and until markers exist an unlabelled `:latest` is `unlabelled-baseline` (ADR-0127). `candidate` writes the checked request, the order verdict,
`superseded` and, from PB4b, one entry per repository with `repository`,
`baseline_digest`, `candidate_digest`, `class`, `advisories`, `class_reason` (empty unless
it fell back or the Fedora release changed) and `updateinfo_timestamp`, into `release-candidate.json` under
`$RUNNER_TEMP/out/`.
It uploads that file with `image-digests.txt`, `kernel-digests.txt` and
`kernel-unsigned.txt` as the artifact `release-candidate`, validated against
`scripts/ci/schemas/release-candidate.schema.json`, so a
cancelled release stays visible in the run that replaced it. Every later job reads only
that artifact of its own run (PL11). Every later job, and every re-run, reads the class back
only after checking each repository's entry: its `:latest` must equal the entry's
`baseline_digest` (not yet tagged) or its `candidate_digest` (tagged). Any other value
means another release moved `:latest`; the job fails, and a new dispatch goes through
PL58 again. `tag-latest` is idempotent per repository: one still at `baseline_digest` has
`:latest` moved, then its marker written; one already at `candidate_digest` with no marker
for this run gets the missing marker only. A partial `tag-latest` re-run therefore
completes the tag and the markers and never needs a re-run from `candidate`. When the
run is never re-run, the next release run's `mark-current` writes the missing marker
(PL59). The green tests before the automatic signing (ADR-0104
item 2) are therefore the build's own checks: the checks the plan selected and the image
checks of `call-image.yml` (installed RPMs, enabled units, `vmlinuz` against the Secure Boot
certificate, shared layers, the revision label). The ISO and upgrade acceptance (UD17, UD18) run after
`:latest` moves, outside `release.yml`, and are evidence for `:stable` (UD4), not a
precondition of `:latest` (PQ16).

**PL56. The jobs of `release.yml`, and the approvals of a release.**

| Job | Environment | What it does |
| --- | --- | --- |
| `mark-current` | none | from PB4b, with `packages: write` only and no key: for each repository whose `:latest` carries a PB4b release attestation that verifies with the keys of the checked-out tree and no marker on that digest, writes the marker `released-<revision>-<build_run_id>` from the attested `revision` and `build_run_id`, and nothing else; it is the marker's second writer (PL35). It takes no input and reads only verified registry data. An attestation that does not verify, or a revision not in the history of `iso-v0`, fails the job (PL55, PL59) |
| `candidate` | none | after `mark-current`: PL55, then the order check of PL58. *Amended on 2026-10-21 (ADR-0127):* it then writes the release statements of PB4b and installs cosign with the pinned `sigstore/cosign-installer`, without a key, to verify only: an image that already carries a verifying attestation that differs from its statement fails the run before anything is signed (`scripts/ci/release_attestation.py prior`), as D43, PL11 and ADR-0127 point 5 allow in a job that holds no key |
| `sign-images` | `signing` until step 3 of the image key rotation, `signing-images` after it | signs, with the cosign key, the image digests of `release-candidate` and the kernel artefacts of its `kernel-unsigned.txt` (`system/sign-images.sh --kernel-digests`, ADR-0096); from PB4b attests, with `cosign attest` and the same key, the release statements of `release-candidate` (PL31, PQ4, ADR-0127); builds nothing and runs no third-party action but the cosign installer (PL11) |
| `verify-images` | none | verifies the key-based signature of the images as a machine does (PL16) and of the kernel artefacts (`system/kernel-artifacts.sh verify-key`), then uploads the `signature` evidence of UD4 as `evidence-<build_run_id>-signature`, named by the build run and never by its own run, because `system/fetch-evidence.sh` and `promote.sh` look the evidence up by the build run (`system/verify-images.sh --build-run-id`). *Amended on 2026-10-21 (ADR-0127):* it installs cosign with the pinned `sigstore/cosign-installer`, without a key, to verify only, as D43, PL11 and ADR-0127 point 5 allow in a job that holds no key, and verifies the release attestation of each image against its statement (`system/verify-images.sh --attestations`) |
| `tag-latest` | none | runs the order check of PL58 again, then moves `:latest` of the system images (PL35); from PB4b it then pushes the marker `released-<revision>-<build_run_id>` on each digest it tagged, and a re-run writes only what is missing (PL55) |
| `request-acceptance` | none | dispatches `accept.yml` with the build run id (`actions: write`), so the acceptance runs outside the release group and its evidence feeds UD4 (UD17, UD18) |

| Period | `:latest`, no kernel or module change | `:latest`, kernel or module change | Promotion to `:stable` |
| --- | --- | --- | --- |
| Until step 3 of the image key rotation | one, `signing` | two, `signing-kernel` in the build and `signing` | one, `release` |
| From step 3 on, 1.0 included (PQ14) | none | one, `signing-kernel` in the build | one, `release` |

The ceiling of two approvals of section 2 item 1 counts the approvals of one build's
publication; the later promotion to `:stable` is a separate act and does not count (PQ13).

From step 3 of the image key rotation, `:latest` is signed with the project key with no
human approval. What reaches it then includes the pull requests that
`forge/scripts/bot_merge.py` merges without review (ADR-0108 item 3) and the nightly
build of the current Fedora packages. The maintainer accepted this on 2026-10-11
([ADR-0111](../decisions/0111-pipeline-revision-3-approval.md) item 6): `:latest` is the channel of the maintainer's
machines and of testers, and a machine that wants a reviewed image follows `:stable`,
which takes the evidence of UD4, the dwell of UD5 and the `release` approval (PL60). Until
step 3 the `signing` approval still gates `:latest` (ADR-0104 item 4).

No job of `release.yml` uses the environment `release`. `verify.py workflows` rejects a job
of `release.yml` that does not check that the run's ref is `refs/heads/iso-v0` (PL54), a
job in `signing` or `signing-images` outside `release.yml`, a second writer of `:latest`, and a
job that runs `system/promote.sh` or writes `:stable` outside the environment `release`
(PL60).

**PL57. Two concurrency groups, neither held by the other's approval.** `build.yml` keeps
one group per ref at workflow level with `cancel-in-progress: false` (O6) and releases it
when `request-release` ends. `release.yml` declares one group,
`${{ github.workflow }}`, at workflow level, also with `cancel-in-progress: false`, so
its releases, all from `iso-v0` (PL54), queue behind each other. Since only `iso-v0` requests a release by
itself (PL54), a pending release is replaced by the release of a newer `iso-v0` build,
whose commit descends from it and whose packages are at least as new, and whose difference from
`:latest` contains its content (PL55), or by a hand dispatch. Anyone with write access can
dispatch `release.yml` from any ref with any input: that run takes the pending place,
cancels the waiting release, then fails its ref or candidate check. The maintainer
accepted this on 2026-10-11 ([ADR-0111](../decisions/0111-pipeline-revision-3-approval.md) item 3): it needs write
access, which is trusted already, and costs time only. Nothing is lost: the replaced run shows as cancelled
in the run list, and the next `iso-v0` release, at the latest the 04:00 UTC nightly, is
computed against the then-current `:latest`, carries the difference and lists the replaced
`iso-v0` build as `superseded` (PL55). A release run that waits for the
image signing approval holds only the release group: the next build runs, and its release
run waits as the pending run of PL49. A build that changes the kernel or the modules still
holds the build group while `sign-kernel` waits for its approval; this is accepted until the
key hierarchy of ADR-0103 D5, when it is revisited (PQ15). `verify.py
workflows` checks both declarations.

**PL58. `:latest` never moves backwards.** `release_candidate.py order` compares, for each
repository of `image-digests.txt`, the candidate with the current `:latest`. For the order
alone, a missing `:latest` (the registry answers "manifest unknown") passes, and any other
registry error fails. An equal digest is a no-op. Otherwise the candidate's
`org.opencontainers.image.created` must be strictly later, and the commit that the
`org.opencontainers.image.revision` label of the `:latest` image names must be an ancestor
of the candidate's commit when that commit is on `iso-v0`; both are decided through the
`compare` endpoint between commit ids (`identical` or `ahead`), as in PL55, so the job
needs no full clone and no tag can stand for the branch. A label commit absent from the
repository fails the check, as in PL55. A `:latest` built from `main`, which only a hand release
through `main`'s old jobs produces (PL54), or without the label, is compared by build time alone. These
fallbacks are for the order only; the class derivation of PL55 has its own bootstrap cases,
in which an unlabelled baseline can still give `security` from the Fedora half. `system/build-image.sh` adds the label in PB13. The check runs in
`candidate` and again in `tag-latest`, just before the tag moves, because a release run may
wait for its approval or be re-run after a newer release moved `:latest`.
`system/promote.sh` already refuses an older candidate for `:stable` by build time.

**PL59. A rejected, expired or failed release leaves `:latest` consistent.** A rejected
approval, an approval GitHub stops waiting for after 30 days, or a failed job before
`tag-latest` ends the release run with `:latest` where it was. A failed `tag-latest` can
leave `:latest` moved in some repositories, and a moved one without its marker; a re-run
of `tag-latest` completes both, and otherwise the next release run's `mark-current`
completes the marker (PL55, PL56). The build's `:<run_id>` images age out under
section 5 unless a later release or promotion names them. A build is released again by
dispatching `release.yml` with its run id, which PL58 refuses once a newer build is on
`:latest`. Its security class and advisory ids are not lost: its content is in the next
release's difference from `:latest` (PL55). A failed release run alerts through `.github/actions/alert` (PL51)
once PB2 gives `release.yml` the alert job; until then the alert is the failed run's notification.

**PL60. The promotion to `:stable` waits for the `release` approval** (ADR-0104 item 3,
UD5). The job that moves `:stable`, in `promote-stable.yml` today and in `promote.yml` from
PB5, runs in the environment `release`, which holds no key and has a required reviewer, no
administrator bypass and the branches `iso-v0` and `main`; `verify.py workflows` fails a job
that runs `system/promote.sh` or writes `:stable` in any other environment (PL56). It starts
only for a candidate
whose evidence is complete (UD4) and whose dwell has passed (UD5). Before the approval, the
summary of a preceding job without an environment (`plan` of `promote-stable.yml`; an
environment's approval comes before its job starts) names the build run, the three digests, the evidence and, from PB4b, any `class_reason` of
the release (PL55); after it, the job
checks the evidence, the order (UD7) and the policy of PL30 again before it moves the tag.
The approval never replaces the evidence or the dwell, and a manual dispatch needs the same
approval. A rejected or expired approval leaves `:stable` unchanged, and the hourly schedule
offers the next candidate; a run waiting for the approval holds the promotion group, so the
schedule queues at most one more run. The promotion stays out of `release.yml`: a promotion
waiting for its dwell and its approval would hold the release group, and `:latest` would
wait with it. Promotion holds no key in any class (UD6).

## 5. Release channels and retention

**PL35. One rule per tag, one writer per tag** (UD1). `:<run_id>`, `hash-<h>` and the
marker `released-<revision>-<build_run_id>` are immutable names written once, the marker
only by the jobs `tag-latest` and `mark-current` of `release.yml` (PL55, PL56); `:latest`
is written by `release.yml` (PL56) only for a build of `iso-v0`: for the system images by
`call-tag.yml` after it verified the key-based signature as a machine does (UD25); the
kernel has no `:latest`, since every consumer reads it by digest (PL13). The ISO's
`:latest` moves on `main` only, through `main`'s old jobs, not `release.yml`: with `main`
frozen (PL54), it moves only on a hand release of `main`, which also moves the system
images' `:latest` without a marker (PL55). Those old jobs are outside this rule until
ADR-0098 option A deletes `main`; a later ISO release path names its writer (PL32).
Before this revision only `main` moved the ISO's `:latest` too, so this is no regression. `:stable`,
`:stable-previous`, `:stable-<YYYYMMDD>`, `:promoted-<run_id>` are written only by `promote.sh`; the ISO's
`:stable` only by `system/promote-iso.sh`, through `system/tag-images.sh --iso`, in the last
step of the `promote` job of `promote-stable.yml`, after `promote.sh` and only while the system's `:stable` names
the build the ISO installs (ADR-0114, ADR-0136). There is one
writer per tag and repository. Since PB13 `verify.py workflows` refuses a call of
`system/tag-images.sh` that moves `:latest` outside `tag-latest` of `release.yml`, and a call of
`promote.sh` or a move of `:stable` outside a job of the environment `release`; the full check is
a gain of section 10 (UD1 acceptance), over the workflows and the scripts they call
(`system/sign-images.sh`, `system/promote.sh`). It is to count writers per job: the marker has two, `tag-latest` and `mark-current`,
both in `release.yml`, and the check allows that pair.
Today the `dag-system-image` job of `call-system-image.yml` pushes the system images by
`:<run_id>` only, and `tag-latest` of `release.yml` moves their `:latest` after
`verify-images` verified the key-based signature; on `main`, `main`'s own copy of the
Orchestrator moves the ISO's `:latest` in its `tag-system-images` job; `call-build-builder.yml` moves the builder's `:latest` on default-branch runs
(`forge/scripts/promote_builder_latest.sh`, PR #228), only to a digest it verified signed by a
trusted run of `call-build-builder.yml` (PL12, issue #1205); no build stage reads it (PL13).

Retention, by ADR-0081 (this amends the 90-day figure of UT10 and UD8):

| What                                                                 | Kept                                                         |
| -------------------------------------------------------------------- | ------------------------------------------------------------ |
| digests ever promoted to `:stable`, their signatures and attestations | forever (never deleted from GHCR)                            |
| `hash-<h>` package and tier images named by the provenance of a promoted release | as long as that release: they are the inputs it rebuilds from |
| other `hash-<h>` images                                              | 30 days after the last run that referenced them              |
| referrers of a kept digest (signatures, attestations, SBOMs, VSAs)   | as long as the digest                                        |
| per repository, the digest `:latest` names                           | while `:latest` names it                                     |
| per repository, the image the newest release marker names, the marker and its PB4b attestation | until a newer marker exists (PL55)   |
| ISOs of promoted runs                                                | forever (UD8)                                                |
| `:<run_id>` images never promoted                                    | 90 days                                                      |
| untagged manifests not referenced by a kept index or signature       | 7 days                                                       |
| evidence bundle per promoted release                                 | copied to `EVIDENCE_REGISTRY` and, from 0.5, attached to its GitHub Release; never deleted |
| workflow artifacts                                                   | the repository default of 90 days, unless the upload sets fewer |

The two per-repository rows are part of this revision, at most two more digests per
repository. They close a gap in the rule: the reachability set of this section does not
protect the current `:latest`, which the janitor keeps today only through its `latest` tag
rule (`clean_ghcr.sh`, line 6). ADR-0081 item 3 sets what is never deleted and
does not limit the kept set to it.

The janitor (`forge/scripts/clean_ghcr.sh`, weekly in `maintenance.yml`) computes the kept
set by reachability from the promoted roots and the two per-repository roots above: the
promoted digests, the inputs their provenance names, and the referrers of each. It always runs its dry run first, refuses to
delete a member of that set, and has a unit test on a fixture graph. Today a tier image
carries only `latest` until UD44 adds its `hash-` and run tags, so the digest a system image
installed lives on as an untagged manifest once `latest` moves. The retention of the janitor
(PLAT-N01) must keep every tier digest that the `io.athanor.forge-tier<N>.digest` labels of
a kept system image name.

**The support period** is five years for the product line from the date it is placed on
the market, with the Fedora base rebased forward within the line (ADR-0081, amends
A2-17). The line is each major version, and its five years run from the date 1.0 is
placed on the market (PQ7). The end date is published in `SECURITY.md`, in the release
notes and as `SUPPORT_END` in `/usr/lib/os-release` (`athanor-base-config`). The 1.0
release adds `SUPPORT_END`; images before it carry none, because no support period is
promised for them. The acceptance of the 1.0 release asserts it
(`grep SUPPORT_END /usr/lib/os-release`), the check PB7 leaves to that release. *Amended on 2026-11-28 (approved by the maintainer with the pull request that records it; ADR-0151):* `SUPPORT_END` arrives with #1662, in 1.1. *Amended on 2026-12-03 (proposed, to be approved by the maintainer with the pull request that records it; ADR-0151, #1715):* the two sentences above that name the 1.0 release read as release 1.1, which adds `SUPPORT_END` and asserts it in its acceptance; images before 1.1 carry none, and the support period of the 1.0 line still stands; the five years still run from the date 1.0 is placed on the market, and only the field moves.

## 6. CRA operations

Items marked [LAWYER] need legal confirmation before they are relied on; the CRA review
of 2026-10-07 found that Athanor, distributed free of charge by a natural person, is
probably outside the CRA today [LAWYER], and the maintainer chose to meet the
manufacturer's obligations anyway (ADR-0081).

**PL36. Classification is recorded.** An operating system is an important product of
class I (Annex III, item 11). Each variant is a product. The conformity route for free
and open-source software under Art. 32(5) applies, with the technical documentation
public [LAWYER].

**PL37. Coordinated vulnerability disclosure.** `.github/SECURITY.md` is the CVD policy
(Annex I Part II(5)): the reporting channel (GitHub private vulnerability reporting, plus
an e-mail address, PQ8), what is in scope, the response times the maintainer commits to,
the support period and its end date, and how advisories are published.

**PL38. Art. 14 reporting runbook.** `docs/compliance/reporting-runbook.md` describes, for
an actively exploited vulnerability or a severe incident: the 24-hour early warning, the
72-hour notification, the final report (14 days after a fix for a vulnerability, one month
for an incident), through the ENISA single reporting platform
(https://portal.cra-srp.enisa.europa.eu/) to the coordinating CSIRT (CSIRT Italia
[LAWYER]), and the notice to users. Art. 14 applies from 2026-09-11 to products in scope.

**PL39. Advisories are CSAF 2.0 and GHSA.** Every fixed vulnerability gets a GitHub
security advisory and a CSAF 2.0 document
(https://docs.oasis-open.org/csaf/csaf/v2.0/os/csaf-v2.0-os.html) published as a provider
on the project's Pages site, with the VEX statements of PL26 as its product status. (Annex
I Part II(4), (6), (8).)

**PL40. Technical documentation exists in the repository.** `docs/compliance/` holds the
Annex VII skeleton: product description and intended use, design and development (links
to `docs/architecture/`), the cybersecurity risk assessment, the Annex I mapping (each
essential requirement to the requirement or check that meets it), the SBOM location, the
support period, the EU declaration of conformity template [LAWYER]. It is kept ten years
after the last product of the line is placed on the market (Art. 13(13)), which the git
history and the GitHub Releases provide.

**PL41. Security updates are separate and free.** The security class of UT13 is the CRA's
security update (Art. 13(8), (9); Annex I Part II(8)); it is never bundled behind a
feature confirmation, and update control follows ADR-0082: automatic by default, a
postpone limited in time, an opt-out in Settings with a warning (Annex I Part I(2)(c)).

**PL42. The evidence bundle.** From release 0.5, each promotion publishes a GitHub Release named after the
version (UT9), with the SBOMs, provenance, VSA, scan report, VEX, `promotion.json` and
the acceptance evidence, plus a `bundle.sha256` file that `promote.yml` signs keylessly (Sigstore, the workflow
identity), since the bundle exists only at promotion, long after the release's signing
jobs ended; promotion therefore holds no key. Each promotion also copies the bundle to an OCI registry
off GitHub named by the variable `EVIDENCE_REGISTRY`, which has no default: unset, promotion
fails closed (ADR-0106 item 4). In release 0.3 that copy is the only store; the GitHub Release
follows in 0.5 (ADR-0106 item 7). The daily job `evidence-copies` of `maintenance.yml`
(#401, `system/check_evidence_copies.py`) pulls the copy of every promotion and verifies it
against the plan on its GitHub Release, so a deleted or altered copy fails the next run.

Known gaps, documented in `docs/compliance/` rather than hidden: full wipe (LUKS
crypto-erase) after 1.0 (ADR-0076), the harmonised standards still in draft (ETSI EN
304 626 for operating systems, prEN 40000-1-3), the logging opt-out (Annex I Part I(2)(l))
[LAWYER].

## 7. Performance

### 7.1 Measured baselines

Wall time is `updated_at - created_at` of a run, which includes queue and approval waits;
p50/p90 over successful runs. Source: run data of 2026-09-23 to 2026-10-07, recomputed for
this document from the review's export.

| Path                            | Runs (success) | Wall p50 / p90 (min) | Notes                                                                                               |
| ------------------------------- | -------------- | -------------------- | --------------------------------------------------------------------------------------------------- |
| Kernel Build (every PR and push) | 216 of 321    | 10.9 / 77.1          | reuse path p50 9.9 min; compile 48-74 min, p50 65.8 min (21 builds)                                  |
| System Image Check              | 44 of 129      | 26.3 / 58.6          | 34% success over the window                                                                         |
| Shell surfaces                  | 56 of 70       | 17.5 / 36.0          | the bar is built in 14 jobs: 75.1 of 203 job-minutes per run, the largest job-hour consumer (128 h) |
| Spec Build Check                | 53 of 77       | 5.0 / 28.9           |                                                                                                     |
| Orchestrator, image runs        | 18             | 113 / 299            | about 62 min of work, 6.5 min of repeated lint, 38.7 min (34%) of approval wait                      |
| Orchestrator, all               | 22 of 95       | 108.9 / 298.9        | 50 of 95 cancelled; 25.9 h of self-hosted time on cancelled builds                                  |
| Docs-only PR gate               | 1 (run 37543730456) | 7.5             | a documentation change runs Kernel Build                                                            |

Other measured facts: the Actions cache held 10.78 GB against the 10 GB limit, with a
Rust cache no job restores; before PR #248, 89% of DAG job-minutes rebuilt nothing; the
declared timeouts are 5 to 20 times the longest observed run (kernel 360 min against a
74-minute maximum, system image 180 against 55, DAG levels 60 against about 3.3, modules
60 against 5).

### 7.2 Targets

Targets are estimates until PB11 measures them; each becomes a metric of PL53.

| Path                                    | Target wall p50                                       | How                                                                               |
| --------------------------------------- | ----------------------------------------------------- | --------------------------------------------------------------------------------- |
| PR, documentation only                  | 3 min (estimate)                                      | change detection selects only the documentation checks of `just check`            |
| PR, code without kernel                 | 25 min, p90 40 (estimate)                             | only selected builds; bar built once; kernel job skipped                           |
| Release without kernel change           | 60 min to a signed `:latest`, one approval until step 3 of the image key rotation, none after it (estimate) | no repeated lint; one package matrix; `system` once (UD40); `signing-images` only |
| Kernel bump                             | 100 min to a signed `:latest`, two approvals until step 3 of the image key rotation, one after it (estimate) | modules built once per kernel; compile on the self-hosted guest; no ccache (PR #250) |

**PL43. Kernel builds run only when kernel inputs change.** The change-detection job
decides; Kernel Build no longer runs on unrelated pull requests.

**PL44. The release path does not repeat what the merge queue proved, and an artifact is
built at most twice.** The pull-request run builds what the change selects; the
`merge_group` run repeats change detection and `just check` and builds the specs a change selects, on the base it lands on, but not the kernel (ADR-0110) or the shell (about 45-50 minutes of wall clock and about 240 runner minutes per entry; the push run of `shell-surfaces.yml` on `iso-v0` covers it and alerts on failure, ADR-0146). "At most twice" counts the release candidates: a
specs change is also built at the pull request and in the queue, on top of the build of the
release; `build.yml`
starts from the plan and builds once, and that build is the one signed, accepted on its own
digests (UD17) and promoted, so what is released is what was tested. Building the release
candidates in the `merge_group` run instead is not adopted now: the queue's ref is not a
protected branch, so its provenance identity is not one PL12 can match exactly, and the job
would publish from code not yet on the branch; PB11's measurements reopen it.
`build.yml` refuses a commit whose `gate` check is not green, and `release.yml` signs only a
build run that succeeded (PL55). The kernel is the exception (ADR-0110), once #368 and #373
are merged: the push to `iso-v0`
publishes the RPMs of the merged pull request's `pr.yml` kernel build when the four
conditions of `doc_kernel_build.md` section 7 hold, and builds otherwise. On `merge_group`,
`scripts/ci/changes.py` selects the specs as on a pull request, and neither the kernel nor the
shell (`QUEUE_SKIPS`, ADR-0110, ADR-0146), so `pr.yml` builds those on `pull_request` only (PB11).

**PL45. The bar is built once per run** and its output passed to the jobs that test it.

**PL46. NVIDIA modules are built once per kernel or NVIDIA change,** in `call-kernel.yml`,
and reused by digest everywhere else.

**PL47. Timeouts are sized from data.** Every job declares `timeout-minutes`, set to the
p95 of its last 30 successful runs times 1.5 (with fewer runs, the longest observed run
times 2), rounded up to five minutes, and reviewed
from the weekly statistics; `verify.py workflows` fails a job without one.

**PL48. One package matrix, with a cycle check.** The levels are removed: specs build
with `--nodeps` (`forge/scripts/build_spec.sh`, lines 68 and 70) and no build consumes
another's output (doc_build_system.md), so every dirty package builds in one matrix.
`forge/scripts/dag_orchestrator.py` keeps the graph for content hashes and runtime
requirements and runs `graphlib.TopologicalSorter.prepare()`, which raises `CycleError`
on a cycle; a cycle fails the plan. The graph had one, `update → recovery → update`,
made of a tier edge (every `custom_tier3` package depends on every `custom_tier2` one)
and the runtime `Requires: athanor-update` of `athanor-recovery` (PQ11). The same
requirement broke the image build, which installs each tier in a dnf transaction of its
own: `athanor-recovery` now ships in `custom_tier3`, and the plan fails on a runtime
requirement of a later tier (`tier_inversions`). `call-dag-compile.yml` has run the single
matrix, and the plan the cycle check, since PR #268.

**PL49. Concurrency does not waste builds or hold the queue.** Pull-request runs cancel
their predecessor. Build runs queue in the group of `build.yml` and are never cancelled
after packages started; no build waits for the image signing approval, which is a job of
`release.yml` (PL57). `release.yml` has a group of its own with `cancel-in-progress:
false`; GitHub keeps at most one running and one pending run per group and replaces the
pending one when a newer run queues
(https://docs.github.com/en/actions/writing-workflows/choosing-what-your-workflow-does/control-the-concurrency-of-workflows-and-jobs),
so the oldest release runs, every intermediate one is cancelled, the newest waits next, and
`:latest` only moves forward (PL58). The newest's difference from `:latest`
contains the cancelled ones, so it carries their security class, and it lists their builds
as `superseded` (PL55). Until step 3 of the image key rotation, approvals
therefore follow the maintainer's approval sessions, not the merges, and the maintainer
rejects a stale waiting run when a newer one is pending. Revision 2's job-level groups
inside one workflow are withdrawn (ADR-0104 item 1); PB13 measures that a release run
waiting for its approval holds the release group and not the build group. The approval
latency is a metric of PL53, reported and not gated. The nightly schedule (04:00 UTC)
stays on `build.yml`; on `iso-v0` its `request-release` job dispatches the release as after
a push (PL54, PQ18).

**PL50. Caches hold what is restored.** Release-path builds restore none (PL10). A cache
no job restores is removed, and the
`maintenance.yml` statistics report cache size against the limit.

## 8. Observability

**PL51. A scheduled run that fails is seen.** Every scheduled workflow ends with a job that
runs the `alert` composite action on a GitHub-hosted runner once the jobs it reports have ended
(every other job; the hours-long `mutants` job of `maintenance.yml` has an `alert-mutants` job of
its own). Its condition is exactly `always() && !cancelled() && github.event_name == '<event>'`:
a failed job alerts, a job whose runner was lost or that timed out alerts as well its result is `failure` or `cancelled`, both of which alert, since `!cancelled()` tests the run, not the job, and a cancelled run does not, since a superseded run is not a failure.
The action opens or updates one issue per workflow and job labelled `ci-alert`, and closes
it on the next success. No scheduled failure stays silent. `shell-surfaces.yml` ends with the same job
on a push to `iso-v0`, since the merge queue does not build the shell (ADR-0146);
`QUEUE_COVERED_BY` in `verify.py` maps each build the queue skips to the workflow that covers
it. `verify.py workflows` fails when another workflow lacks the job: a workflow with an
`on.schedule` trigger needs alert jobs on a hosted runner that use the action, with exactly the
condition above, no `if` or `continue-on-error` on the alert step or job, and, between them,
every other job as a need (#1353).

**PL52. Settings drift is detected daily.** `scripts/github-settings/ghsettings.py diff`,
which exists, is tested (`scripts/tests/test_ghsettings.py`) and exits 1 on drift, compares
`.github/settings/*.json` with the live repository (rulesets, environments, Actions
permissions, security features) using a read-only App token, and raises PL51's alert on a
difference. It is extended for what it does not cover yet, never duplicated by a second tool.

**PL53. Every stage records its metrics.** Each stage writes `metrics/<stage>.json`;
`maintenance.yml` aggregates the week's runs through the API (`scripts/ci/run_stats.py`)
into the figures of section 7.1, so the baselines of this document are regenerated, not
hand-copied. Its thresholds cover capacity too: hosted minutes, GHCR storage, the Actions
cache against its 10 GB limit, self-hosted CPU time against the desktop's budget, and the
approval latency of PL49. The weekly report lists the deprecation annotations of the week's
runs (Node runtime, action majors), so a deprecation has an owner before it breaks a run.

## 9. Maintainability by agents

- **Every standing rule is a check.** "GitHub as glue" becomes `verify.py workflows`
  rules: a `run:` block of at most five lines, no `|| true`, no `continue-on-error`, data
  between steps only through files under `$RUNNER_TEMP/out/`, no literal registry owner
  (exists: `registry`), pinning (PL8), permissions (PL7), timeouts (PL47), key isolation
  (PL11), one writer per tag (PL35).
- **`just check` runs every verify check** and the four test directories that no
  workflow runs today; the findings red at adoption are listed one by one in
  `scripts/ci/known-red.txt`, which `verify.py --known-red` reads (the finding text without
  line numbers, each with an issue and an expiry date), any finding not listed is red, and
  the list may only shrink (PQ12; PR #266).
- **doc_ci.md is checked against the tree** (`verify.py ci`, exists) and gains the
  stage and contract tables generated from the workflow files, so the description cannot
  drift. Until PB12, `verify.py docs` also fails when section 3.5 of this document and
  `ls .github/workflows` differ.
- **One home per kind of script.** New pipeline scripts live in `scripts/ci/`; registry
  resolution has one implementation (PL14), which shell and Python callers invoke as a CLI;
  settings go through `scripts/github-settings/ghsettings.py`.
- **Runbooks** in `docs/operations/ci-runbook.md`: a failed release, a stuck approval, a
  key rotation, a red scheduled job, a GHCR restore, a CRA report, and the loss of the
  self-hosted runner, of a GitHub App, of GHCR access or of an environment (rebuild from
  `scripts/runner/` and `.github/settings/`, then re-sign).
- **Settings as code** (PL9, PL52): a live change is made by editing the file and applying
  it, never the other way.
- **Bots are scripts.** Each bump is `scripts/bump/<name>.sh`, which writes the change; one
  script opens the pull request. Dependabot keeps only GitHub Actions and Cargo; the
  flake inputs move with the nixpkgs registry bump.

## 10. What verify gains

| Check              | Requirement                                                                 |
| ------------------ | --------------------------------------------------------------------------- |
| `workflows` (ext.) | PL3, PL7, PL10 (no cache on the release path), PL11, PL14, PL35 (one writer per tag and repository, counted per job: the marker's are `tag-latest` and `mark-current`), PL47, PL54, PL56 and PL57 (the release workflow), PL60 (every job that runs `promote.sh` or writes `:stable` runs in `release`), section 9 rules |
| `docs` (ext.)      | section 3.5 matches `.github/workflows` until PB12                          |
| `pinning` (new)    | PL8, PL13 (actions in PB2; containers and the flake in PB3)                  |
| `owners` (new)     | PL4                                                                          |
| `graph` (new)      | PL48 (`graphlib` cycle check on the package graph)                           |
| `images` (new)     | PL14 (one variant list, used by every workflow and script)                   |
| `settings` (new)   | PL9 (files present and well-formed; the live comparison is PL52's job)      |

## 11. Alternatives rejected

| Alternative                                   | Why not                                                                                                                                                                  |
| --------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Konflux, Tekton Chains, Conforma as a service | they need a Kubernetes cluster to operate; principle 6 puts the logic in scripts. Conforma's `ec` CLI runs standalone and is not rejected: the spike of PL30 decides between it and `policy_check.py` |
| A full TUF repository                         | rollback protection is what Athanor needs from TUF now; PL31 gives it with a version inside an attestation machines already verify. Freeze protection is deferred (PL31)                  |
| Bazel or Buck2                                | a second build language for one maintainer and agents; content addressing already comes from OCI digests and `hash-` tags                                                |
| Nix or Hydra as the CI driver                 | Nix stays the builder (A2-13); a second scheduler duplicates GitHub's without a gain the plan needs                                                                      |
| slsa-github-generator                         | `actions/attest-build-provenance` in reusable workflows reaches Build L3 for hosted builds with a maintained action                                                       |
| A compiler cache for the kernel               | decided against (PR #250)                                                                                                                                                |
| `paths:` filters on required workflows        | a filtered required workflow stays pending; PL3's change detection replaces them                                                                                         |
| An evidence copy outside GitHub               | Decided by ADR-0106: an OCI registry named by `EVIDENCE_REGISTRY`, required from the first promotion                                                                     |
| Job-level concurrency groups in one release workflow | ADR-0104 item 1: a separate `release.yml` with its own group keeps the order of `:latest` without a per-job refusal of older revisions (PL57) |
| One approval for every `:latest`              | ADR-0104 item 3: `:latest` is the testers' channel; new installs follow `:stable` (UD2), which the `release` approval gates (PL60) |
| An automatic `:stable` with only a veto       | ADR-0104 item 3: the promotion waits for the approval after the evidence and the dwell (PL60) |
| `workflow_run` or `workflow_call` to start `release.yml` | PL54: `workflow_run` cannot tell the release branches apart; `workflow_call` shares the caller's group and empties the environment's secrets |
| Signing RPMs                                  | RPMs reach a machine only inside the signed image, whose tier digests are verified (UD44, decision 6 of doc_update_delivery.md)                                          |

## 12. The plan in blocks

Each block ends at its gate; the next starts when the gate is green, unless the
dependency column says otherwise. Effort is an estimate in agent-days. **[M]** marks a
step only the maintainer can take.

| Block | Goal | Scope | Gate | Depends on | Effort |
| ----- | ---- | ----- | ---- | ---------- | ------ |
| **PB0** | Publication under `ars-regia` and the two signing environments (D43) | `.github/settings/environments.json`, `nvidia-kmod.yml` and `call-system-image.yml` (whose signing jobs PR #265 moved to `athanor-forge-orchestrator.yml`), `docs/operations/secrets.md` | `python3 scripts/verify.py workflows` green with the key-isolation rule; one release run on `iso-v0` publishes three signed `:<run_id>` images under `ars-regia` with at most two approvals; the live environments list `signing-kernel` and `signing-images`, plus `signing` while the image key rotation of secrets.md section 4.1 runs, which `environments.json` records during the rotation (secrets.md ENV6) and the D43 lint of `verify.py` treats as an alias of `signing-images` until `athanor-image-1.pub` leaves `system/keys/`; all deployable from `iso-v0` and `main` only | none | 2-3 (estimate) |
| | **[M]** create the two environments, move the secrets, approve the run; `signing` stays until PB5b (`MOK_PRIVATE_KEY`, which no workflow used, was deleted by the maintainer on 2026-10-09) | | | | |
| **PB1** | One gate (ADR-0075); built in PR #266 except the **[M]** step and its follow-up | `pr.yml`, `Justfile` (`check`), `scripts/ci/changes.py`, `scripts/ci/gate.py`, `scripts/ci/known-red.txt`, the `pull_request` triggers of `kernel-build.yml` and `spec-build-check.yml`, `.github/settings/branch-protection.json` | `just check` passes locally and in `pr.yml`; a documentation-only PR finishes with Kernel Build skipped and `gate` green; a PR with a failing selected job has `gate` red | PB0 | 3 (estimate) |
| | **[M]** apply `branch-protection.json`, which adds `gate` to `Kernel gate` and `Spec gate` on `iso-v0` (`docs/operations/github-settings.md` section 8); the follow-up that drops their `pull_request` triggers removes the two names from the file in the same change. The kernel half is done (doc_ci.md CP4): Kernel Build runs on pull requests to `main` only. Until the specs half, Spec Build Check still runs on a PR that selects no spec | | | | |
| **PB2** | Source, review and settings controls, alerting | `.github/settings/rulesets.json`, `actions.json`, `environments.json`, `CODEOWNERS`, `scripts/github-settings/ghsettings.py` (extended), `.github/actions/alert`, the three action references still pinned by tag (`call-dag-compile.yml`, `iso-acceptance.yml`, `nix-vanguard.yml`), `scripts/verify.py` (the action part of `pinning`) | `python3 scripts/github-settings/ghsettings.py diff` exits 0 against the live repository; the integrity ruleset (merge queue, `gate`, no bypass actor) and the review ruleset (the Admin role as bypass actor, for pull requests only) are live on both product branches; every action is pinned by full commit SHA (the action part of `verify.py pinning`; containers and the flake are PB3's) before SHA pinning is switched on; a release run triggered by the maintainer is approvable by the maintainer (PL5), and the actor GitHub records for a push made by the merge queue is measured on a live merge and written into PL5; the three personal tokens are absent from the secrets list; a forced failure of a scheduled job opens a `ci-alert` issue | PB1 | 2 (estimate) |
| | **[M]** create one GitHub App per role, each private key in an environment scoped to its token-minting job with a row in secrets.md; create the agents' App, its private key in the maintainer's secret store (PL5); apply the two rulesets; enable the merge queue; enable SHA pinning once every action is pinned by SHA | | | | |
| **PB3** | Pinned inputs, verified hops (PL8, PL12-PL14) | `.github/actions/verify-input`, `scripts/ci/registry.sh`, `forge/config/images.json`, the key-isolation constants of `scripts/verify.py`, `scripts/runner/` (PL8) | `python3 scripts/verify.py pinning images workflows` green, with no literal registry host in the key-isolation lint; a release run's logs show a verification for every hop of PL12 that a release run consumes (the shell rig build image is not one: PB4); the runner VM does not replace its pinned runner release | PB1 | 3-4 (estimate) |
| **PB4** | SLSA provenance (Build L3 hosted, L2 self-hosted, PL21) and CycloneDX SBOM for every artifact | the seven stages, the `azoth-signer` image, the shell rig build image (signed by the workflow that publishes it at that time, and pulled by `forge/test/shell/rig.sh` after a `cosign verify` with an exact identity, PL12; the shell rig image `athanor-shell-rig`, published by hand, is not yet a verified hop, #505), `.github/actions/attest`, `scripts/ci/verify_release.sh`, `scripts/ci/sbom_check.py`, `docs/compliance/` (the SHA-512 deviation record of PL24) | `scripts/ci/verify_release.sh <run_id>` exits 0 for a release run, covering every digest in `image-digests.txt` and `kernel-artifacts.env`, the signed `vmlinuz` and modules with provenance from `call-kernel-publish.yml` naming the unsigned digest and the signing run (PL19), and refuses an L3 claim on an attestation from a self-hosted runner or for a signed derivative; the `sbom_check.py` fixture tests pass for each ecosystem; the pin pull request of a rig build image published after its signing step has merged (`forge/test/shell/build-image.digest` does not exist on `iso-v0` yet, and until it does `rig.sh` builds the stage locally, doc_ci.md CI27); `cosign verify` with the exact identity of the rig image's publisher passes on the pinned rig build image, and a `pr.yml` run's logs show that verification before the image is used; `grep -ril sha-512 docs/compliance` names the deviation record of PL24 | PB3 | 3 (estimate) |
| | **[M]** once the signing step has merged, dispatch the workflow that publishes the rig build image (`publish-rig-build-image.yml`, or `bots.yml` if PB12 came first), make its package public on the first publication and approve its pin pull request (CI27, CI30); a pin merged before the signing step names an unsigned digest and is published and pinned again; the change that makes `rig.sh` verify the image merges after the pin of a signed image, or its own `pr.yml` run fails on the unsigned pin | | | | |
| **PB4b** | Release attestation (PQ4, PL31, ADR-0094): the key-signed in-toto statement with `class`, `advisories`, `class_reason`, `build_time`, `revision` (the candidate's commit), `build_run_id` and `updateinfo_timestamp` (PL55, ADR-0127), produced under `scripts/ci/` and signed in `sign-images` | settled by [ADR-0127](../decisions/0127-release-attestation-and-ut13-details.md): an in-toto Statement in a DSSE envelope (*amended on 2026-10-21 by the maintainer:* v0.1, as cosign 3.0.6 writes it, or v1, and the client accepts exactly these two `_type` values), predicate type `https://github.com/ars-regia/athanor/blob/iso-v0/docs/architecture/doc_pipeline.md#pb4b`, subject `[{name: <repository>, digest: {sha256: <hex>}}]`, predicate `class` (`security` or `feature`), `advisories` (sorted, unique ids), `class_reason`, `build_time` (RFC 3339), `revision` (40-hex commit), `build_run_id` (decimal string) and `updateinfo_timestamp` (integer or `null`); `sign-images` attaches it with `cosign attest --key … --type <predicate type> --tlog-upload=false --new-bundle-format=false` as `<repo>:sha256-<hex>.att`, layer media type `application/vnd.dsse.envelope.v1+json`, signed with the image key the policy in force trusts for the repository (key 1, then key 2 after PB5b); `scripts/ci/`, `system/sign-images.sh`, `system/verify-images.sh` and the `candidate`, `sign-images` and `verify-images` jobs of `release.yml`. Row 25 of `release-1.0.md` takes the class derivation and the attestation; the markers, `mark-current`, the janitor's marker rule and the re-run rule stay with the rest of PB4b (PL55) | the class and advisory ids a client verifies before UT13 acts, derived by `candidate` as in PL55; `test_release_candidate.py`: a missing baseline `:latest` gives `class = feature`, `advisories = []` and `class_reason` `no-baseline`; an unlabelled one takes `<base>` from the newest release marker in the history of `iso-v0`, ties to the larger run id; an image signed but never tagged has no marker and is never the base; a verified marker whose attested revision is not in the history of `iso-v0` fails; a marker whose tag-name revision differs from its attestation's fails; `mark-current` writes the missing marker of a `:latest` with a verified PB4b attestation and nothing else, and fails on an unverifiable attestation or a revision not in the history of `iso-v0`; a `tag-latest` re-run at `candidate_digest` with no marker writes the marker only, and one at `baseline_digest` moves `:latest` before writing it; with no marker it skips the git half and records `unlabelled-baseline`, with `security` when the Fedora half finds an advisory and `feature` otherwise; a marker whose attestation is missing or does not verify with the keys of the checked-out tree is ignored and named in the run summary, and never becomes the base; `tag-latest` pushes the marker on each digest it tags; the janitor's dry run keeps the `:latest` digest and the newest marker's image, marker and attestation of each repository; a labelled baseline whose commit is not an ancestor uses the range `<label>..<candidate>`; a label commit absent from the repository fails; with a labelled baseline, a missing or unavailable updateinfo source fails; a security `release-class.toml` in the commit range, or a Fedora advisory whose fixed NEVRA lies after the `:latest` one and at or before the candidate's, sets the class; an advisory fixed at or before the `:latest` NEVRA, or after the candidate's, is not claimed; an empty updateinfo result gives no Fedora advisory; a re-run reads the recorded result only while each repository's `:latest` equals its `baseline_digest` or its `candidate_digest`, and any other value fails; a partial `tag-latest` re-run retags only the repositories still at their baseline | PB4, PB13 | not estimated |
| **PB5** | Evidence, VSA and the policy gate | the Conforma `ec` spike first (PL30), `accept.yml`, `promote.yml` (its promote job in the environment `release`, PL60), `system/promote.sh`, `scripts/ci/policy_check.py`, `scripts/ci/policy.json` | doc_update_delivery.md phases P1 and P2 gates, plus: `policy_check.py` refuses a candidate with each single piece of evidence removed (unit test), and the first promotion approved in `release` carries a VSA (PL60) | PB4 | 4 (estimate) |
| **PB5b** | Close of the image key rotation (secrets.md section 4.1) | `system/keys/`, `.github/settings/environments.json`, the `sign-system-images` job of `athanor-forge-orchestrator.yml` (`sign-images` of `release.yml` after PB13), `docs/operations/secrets.md`, the `signing` alias of `scripts/verify.py` | a release signed with key 2 alone was promoted to `:stable` and one more release followed; `athanor-image-1.pub` is gone from `system/keys/`; the live environments and `environments.json` list `signing-kernel`, `signing-images` and `release` only; `MOK_PRIVATE_KEY` is absent | PB5 | 0.5 (estimate) |
| | **[M]** decide that the machines meant to keep updating have booted a key-2 release (secrets.md section 4.1, step 2), then delete `signing` | | | | |
| **PB6** | Signed install path, machines on the signed transport | keyless ISO signing in `call-iso.yml` (PL32), `system/athanor-install.ks`, UD15 | the ISO acceptance asserts `ostree-image-signed` and a digest reference; the desktop and laptop origin files name `ostree-image-signed` under `ars-regia` | PB5 | 2 (estimate) |
| | **[M]** UD15 on the desktop and laptop (needs `sudo`) | | | | |
| **PB7** | CVD, support period, documentation | `.github/SECURITY.md`, `docs/compliance/` (Annex VII skeleton, Annex I mapping, reporting runbook), `os-release` `SUPPORT_END` | `python3 scripts/verify.py docs` green with the new files; no `SUPPORT_END` in the images before 1.0 (`forge/specs/athanor-base-config/SOURCES/usr/lib/os-release` carries none); the `grep SUPPORT_END /usr/lib/os-release` check moves to the acceptance of the 1.0 release (section 5) *Amended on 2026-12-03 (proposed, to be approved by the maintainer with the pull request that records it; ADR-0151, #1715):* it moves to the acceptance of release 1.1 | PB0 (parallel with PB1-PB6) | 2 (estimate) |
| | **[M][LAWYER]** e-mail channel, coordinating CSIRT, the declaration template | | | | |
| **PB8** | Scanning, VEX, advisories | `scripts/vuln/scan.sh`, `security/vex/`, CSAF provider on Pages, CodeQL in `maintenance.yml` | a candidate with a critical finding that has a fixed version available and no VEX statement is refused by `policy_check.py`, and one whose finding has no fixed version promotes with the finding reported; the daily rescan of `:stable` runs green or alerts; one CSAF document validates against the CSAF 2.0 schema | PB5 | 3 (estimate) |
| **PB9** | Retention and the evidence archive | `forge/scripts/clean_ghcr.sh`, `promote.yml` (GitHub Release), UT10 and UD8 text | the janitor's unit test on a fixture graph keeps every member of the reachable set of section 5 and ages out the rest; its dry run on the live registry deletes no member; the first promotion has a GitHub Release with the bundle and a verifying `bundle.sha256` signature | PB5 | 2 (estimate) |
| **PB10** | Update control (ADR-0082) | `athanor-update`, Settings, doc_update_trust.md (UT13) | dev-VM harness: a security update applies at the next shutdown by default; postpone holds it until its limit, then it applies; the opt-out stops automatic application, shows the warning, and still notifies | PB5 | 3 (estimate) |
| **PB11** | Performance | `pr.yml` selections, the bar job, timeouts, concurrency, caches, NVIDIA modules once | the section 7.2 targets measured by `scripts/ci/run_stats.py` over five runs per path, driven by `workflow_dispatch` with a forced selection where a path is rare, and timed from the start of the first job, so approval waits are reported (PL49) and not gated | PB1 | 3 (estimate) |
| **PB12** | Topology consolidation | the workflows of section 3.5 to the 15 of section 3, the Orchestrator renamed `build.yml`, `bots.yml`, `maintenance.yml`, `dag_orchestrator.py` (PL48), `forge/test/shell/rig.sh` (the hand-over of the rig build image's publisher: see the maintainer step below), `bot-merge.yml` and `forge/scripts/bot_merge.py` (when `system-image-check.yml` and `spec-build-check.yml` fold into `pr.yml`, they read the verdicts of the system bump and of the spec bot from `gate` and stop filtering the runs by the names `Pull Request` and `System Image Check`), the trusted workflow paths of `system/fetch-evidence.sh`, `system/accept-target.sh` and `system/trusted-run.sh`, doc_ci.md, `docs/operations/ci-runbook.md` | `ls .github/workflows` matches section 3; `python3 scripts/verify.py` green with the checks of section 10; `system/fetch-evidence.sh` finds the evidence of a run of `build.yml`; a release run dispatched with a fixture spec at graph depth 3 or more builds it in the single matrix | PB3, PB11 | 5 (estimate) |
| | **[M]** hand over the rig build image's publisher: dispatch the rig build image job of `bots.yml`, then merge one pull request, opened by an agent and not by the bot, that sets `forge/test/shell/build-image.digest` to that digest, removes `publish-rig-build-image.yml` and, if PB4 has landed, changes `rig.sh`'s expected identity to `bots.yml`, so the digest and the identity it is checked against change together, and close the pin pull request `bots.yml` opens for the same digest, which changes the pin alone; if PB4 has not landed, PB4 signs from `bots.yml` | | | | |
| **PB13** | Release workflow (ADR-0104, section 4.10) | two pull requests, since a workflow whose only trigger is `workflow_dispatch` cannot run before it is merged. The first adds `release.yml` and the `request-release` job of `athanor-forge-orchestrator.yml`, which writes and uploads the request but does not dispatch yet. The only planned run of `release.yml` in between is one hand dispatch, by the maintainer, of the build now on `:latest` in every repository of its `image-digests.txt`, one that ran after the first pull request merged and so has a `release-request`: `tag-latest` finds `:latest` at the candidate digest and moves nothing, `sign-images` adds a second signature with the same key, and `request-acceptance` runs one more acceptance of that build. Until the second pull request, a hand dispatch of a newer build would make `tag-latest` a second writer of `:latest` beside the old jobs, bounded by its PL58 check; the `verify.py workflows` rule against a second writer comes with the second pull request. The second, after that run is green, removes the Orchestrator's `sign-system-images`, `verify-system-images` and `tag-system-images` jobs, turns the dispatch on and adds the `verify.py workflows` rules; `scripts/ci/release_request.py`, `scripts/ci/release_candidate.py` and the schemas of `release-request.json` and `release-candidate.json` (section 3.3); the `in_progress` mode of `system/trusted-run.sh` (PL55), `system/sign-images.sh`, `system/verify-images.sh` and `system/tag-images.sh` as `release.yml` calls them (`system/fetch-evidence.sh` already trusts `release.yml` for the `signature` gate, and its build path changes with PB12); the `org.opencontainers.image.revision` label in `system/build-image.sh` and its image check in `call-image.yml`; the rules of PL54 (`request-release` dispatches only on `iso-v0`; `build_run_id` numeric and passed through `env`), PL56, PL57 and PL60 in `scripts/verify.py workflows`; `.github/settings/environments.json`, doc_ci.md, doc_update_delivery.md (UD25), secrets.md | `python3 scripts/verify.py workflows ci` green with the rules of PL54, PL56, PL57 and PL60, and a fixture that each rule rejects: a trigger other than `workflow_dispatch`, a job without the ref check, `build_run_id` interpolated into `run:`, a job in `signing` or `signing-images` outside `release.yml`, a second writer of `:latest`, a job that runs `system/promote.sh` or writes `:stable` outside `release`, another concurrency group; `python3 -B -m unittest discover -s scripts/tests` green with `test_release_candidate.py` (a request whose commit, run attempt, ref, workflow, image digest hash or kernel digest hash differs; a ref other than `iso-v0`, which it refuses; an event other than `push`, `workflow_dispatch` and `schedule`; a failed or cancelled job; a `head_repository` other than the repository; a `head_sha` not on `iso-v0`, and one that only a tag named `iso-v0` reaches; an older candidate; an unreleased build of its ref between `:latest` and the candidate, which it lists as `superseded`; a missing `:latest`, which the order passes; a `:latest` without the revision label (a hand release of `main` through its old jobs), ordered by build time; a labelled `:latest` whose commit is not an ancestor; an equal digest; no class field before PB4b); an image built without the revision label fails the image checks of its build; after the first pull request, the hand-dispatched release run of the build on `:latest` is green and leaves `:latest` unchanged; after the second, the first push to `iso-v0` dispatches its release run through `request-release` with `GITHUB_TOKEN`, and on `iso-v0` `gh run view <build run> --json jobs --jq '.jobs[].name'` lists no image signing, verification or tagging job; after the release run, for each repository of the build's `image-digests.txt`, `skopeo inspect --format '{{.Digest}}' docker://<repository>:latest` equals its digest and the key-based signature verifies as a machine verifies it, and the kernel artefacts of `kernel-digests` verify with the project key (`system/kernel-artifacts.sh verify-key`); `system/fetch-evidence.sh <build run>` finds the `signature` evidence the release run wrote; a scheduled (nightly) build on `iso-v0` dispatches a release run; a second build completes while a release run waits for its approval; a dispatch of an older build fails in `candidate` and leaves `:latest` unchanged; until step 3, a rejected signing approval leaves `:latest` unchanged; a `:latest` moved by another release between `candidate` and `tag-latest` fails `tag-latest` and stays where that release put it; a re-run of a `tag-latest` stopped after its first repository completes the others (`system/tests`, a fake registry); the summary of a dispatched release run names the actor who dispatched it (`triggering_actor`) | PB0; the alert of PL59 comes with PB2 | 2-3 (estimate) |
| | **[M]** create the environment `release` (ADR-0103); approve the first release runs in `signing` and the first promotion in `release` | | | | |

## 13. Decisions on the review questions

The maintainer answered PQ1-PQ12 as recommended on 2026-10-07. Items marked
[LAWYER] stand as decided and are confirmed with counsel before the CRA obligations apply.
The maintainer answered PQ13-PQ18, the questions of revision 3, on 2026-10-09
(ADR-0104 items 7 to 12).

| #    | Question | Decision |
| ---- | -------- | -------------- |
| PQ1  | Does `main` keep a release role, now that `iso-v0` is the default branch? | Keep it protected by the same ruleset and frozen, since D43 allows it to deploy; decide its future with the 1.0 branch model. |
| PQ2  | How is the ISO signed? | Keylessly, by the stage that builds it, `call-iso.yml` (PL32): the ISO is built after the images are signed, so signing it with the cosign key would need a second `signing-images` job and a third approval. A key-based signature for offline verification is reconsidered if users ask for it. |
| PQ3  | Where do kernel builds of pull requests run? | Same-repository pull requests on the ephemeral self-hosted guest, which keeps no cache volume across jobs (amended 2026-11-16, #1191: a pull request's build may be published, ADR-0110); forks never on self-hosted. |
| PQ4  | Who signs the security class of a release? Today a security-class promotion goes through `promote.sh` in a signing environment (doc_update_delivery.md, decision 3), which can make three approvals in a cycle. | Set the class, with its advisory ids, when the release is signed, since the class is never taken from a dispatch input (PL55; ADR-0088, rationale updated by ADR-0104 item 11), and sign it in `signing-images` with the images; `promote.yml` then holds no key. |
| PQ5  | Review on the maintainer's own pull requests | The repository Admin role, held by the maintainer alone, is the recorded bypass actor of the review ruleset only, in the "for pull requests only" mode; the integrity ruleset has none (PL1, PL4, ADR-0088). Agent and bot pull requests require a code-owner review, except on the unowned paths of ADR-0107 (PL4); agents push with their own App identity (PL5). `prevent_self_review` is switched on when a second human reviewer is listed in both signing environments (PL5). |
| PQ6  | Length of the postpone (ADR-0082) | One postpone per update, up to seven days, then the update applies at the next shutdown. |
| PQ7  | What is the "product line" whose five years run, and from when? | Each major version (1.x), from the date 1.0 is placed on the market; `SUPPORT_END` set from it. *Amended on 2026-12-03 (proposed, to be approved by the maintainer with the pull request that records it; ADR-0151, #1715):* `SUPPORT_END` arrives in 1.1 (#1662); the five years still run from the date 1.0 is placed on the market. |
| PQ8  | The CVD contact besides GitHub private reporting | A project e-mail alias owned by the maintainer, named in `SECURITY.md` [LAWYER for the CSIRT]. |
| PQ9  | Are the SBOMs public? | Yes, in the evidence bundle: the product is open source and publication costs nothing. |
| PQ10 | Visibility of `azoth-nvidia` | Public for the open-module branch; the legacy branch only after a licence check [LAWYER]. |
| PQ11 | Which edge of the `update → recovery` cycle is wrong? | Drop the synthetic all-to-all tier edges and build the graph from the specs' requirements only; tiers stay as publication groups. The edge removal lands with the `graph` check, in PB12. |
| PQ12 | Red verify checks when `just check` becomes the gate | Adopt with `known-red.txt` (one entry per finding, not per check, with issue and expiry; only shrinking) rather than blocking PB1 on fixing them all first. |
| PQ13 | During the image key rotation a build that changes the kernel asks for `signing-kernel` and `signing`, and its promotion for `release`: three approvals for one build that reaches `:stable`. Does the ceiling of two approvals of a release cycle (section 2 item 1, A2-27) count the promotion? | It counts the approvals of one build's publication; the later promotion to `:stable` is a separate act and does not count (ADR-0104 item 7). |
| PQ14 | At the 1.0 tag ADR-0098 item 6 returns the required reviewer of `signing-images`. Does it return beside the `release` approval of the promotion, or does ADR-0104 make it unnecessary? | It does not return: the human gate is the `release` approval of the promotion (ADR-0104 item 8, amending ADR-0098 item 6). |
| PQ15 | A build that changes the kernel or the modules holds the build group while `sign-kernel` waits for `signing-kernel` (PL57). Is that accepted, or does the kernel signing also leave the build? | It stays in the build and holds its group for now; revisited with the key hierarchy of ADR-0103 D5 (ADR-0104 item 9). |
| PQ16 | The green tests before the automatic `:latest` signing are the build's own checks (PL55). Do the ISO and upgrade acceptance, which run after `:latest` moves (UD17, UD18), also run before the signing? | No: `:latest` is signed after the build's own checks, and the acceptance stays evidence for `:stable` (UD4) (ADR-0104 item 10). |
| PQ17 | PQ4 and ADR-0088 item 5 rest on releases that run on push and are not dispatched; `release.yml` is dispatched, with the build run id as its only input (PL54). Does ADR-0088 item 5 need an amending record? | The class and advisory ids are read from the build run's recorded data, never from a dispatch input; ADR-0088 item 5 holds in substance and ADR-0104 item 11 updates its rationale.<br>*(Mechanism confirmed by the maintainer on 2026-10-11, [ADR-0111](../decisions/0111-pipeline-revision-3-approval.md): the class is derived from the difference between the current `:latest` and the candidate, see PL55.)* |
| PQ18 | PL49 removes the nightly schedule of the build (04:00 UTC today), which also rebuilds the images on Fedora updates without a merge. Is it removed, kept, or moved to another entry? | Kept as a schedule of the build entry workflow, which requests the release as a push does (ADR-0104 item 12).<br>*(Mechanism confirmed by the maintainer on 2026-10-11, [ADR-0111](../decisions/0111-pipeline-revision-3-approval.md): on `iso-v0` the build's `request-release` job dispatches the release, see PL54.)* |

## 14. Changes to other documents

- doc_ci.md: points to this document as the target (done with this revision); its tables
  become generated in PB12.
- doc_update_delivery.md: UD8's 90-day figure and UT10 follow section 5; UD5's promotion
  gains the policy check of PL30.
- doc_update_delivery.md: UD6 and decision 3 of section 15 follow PQ4. The security class
  and the build time that orders releases (UT9) are signed by the `sign-images` job
  (environment `signing-images`) with the images; `promote.sh` holds no key, and promotion is keyless
  in every class. UD6's workflow identity `promote-stable.yml` becomes `promote.yml` (PB5).
- doc_update_trust.md: UT13 follows ADR-0082 (postpone and opt-out). Its security-class
  marker and test 18 read the class from the key-signed attestation of the `sign-images`
  job, not from a promotion attestation (PQ4).
- `docs/operations/secrets.md`: the two environments and the Apps replace the personal
  tokens and `signing` (PB5b); each App key gets a row with its custody and rotation (PL5).
- doc_update_delivery.md: UD4's `hardware` evidence becomes a signed statement (PL30).
- doc_update_delivery.md: UD5's promotion waits for the `release` approval after the
  evidence and the dwell, and the gate of phase P2 counts an approved promotion (PL60,
  ADR-0104; applied with revision 3).
- doc_ci.md, doc_update_trust.md, `docs/operations/secrets.md`,
  `docs/operations/github-settings.md`, `docs/operations/release-1.0.md`: the environment
  `release` gates the promotion, not the image signing; doc_ci.md gains the proposal CP5
  (ADR-0104; applied with revision 3).

## 15. Revision history

**Revision 1 (2026-10-07).** First approved version; PQ1-PQ12 answered as recommended.

**Revision 2 (2026-10-07), approved 2026-10-07.** Applies the adversarial review of the accepted architecture
(4 blockers, 18 majors, 16 minors). Every finding was checked against the tree at
`62909b0a` and, for claims about GitHub, against GitHub's documentation.

Applied:

- B1: the retirement of `MOK_PRIVATE_KEY`, `signing` and `athanor-image-1.pub` moves out of
  PB0's gate into the new block PB5b, after a key-2 release is promoted.
- B2: the switch of the required check to `gate` is a PB1 [M] step (its order as PR #266
  wrote it, see below).
- B3: `prevent_self_review` stays off until a second human reviewer exists, as an accepted
  risk with its compensating controls (PL5, PQ5, ADR-0088).
- B4: PL24 asks each ecosystem's strongest published hash and SHA-512 for what Athanor
  delivers, with the TR-03183-2 gap documented; fixture tests per ecosystem (PB4).
- M1: two rulesets, the integrity one without a bypass actor; no direct pushes (PL1, PL4,
  PL44, PB2).
- M2: `azoth-signer.yml` in section 3.5, in PL12 and PL19, its digest bumped
  by a bot (PB4, PB12).
- M3 (in part): a release candidate is built at most twice (a specs change is also built at the pull request and in the queue); the `merge_group` run builds the specs a change selects, and not the kernel or the shell.
  Release candidates built in the merge queue are not adopted now (PL44).
- M4: Build L3 for hosted builds, L2 for the self-hosted kernel, `--deny-self-hosted-runners`
  in the verification (principle 1, PL19, PL21, PB4, ADR-0088).
- M5: release-path builds restore no cache (PL10, PL50, section 10).
- M6: one order, the signed build time of UT9; the serial is a display value (PL31, PQ4,
  section 14).
- M7: machines verify the signature and, from 1.0, the key-signed release attestation of
  PL31, not the VSA (section 3.3, diagram, PL33).
- M8: `:latest` per repository: system images by `call-tag.yml`, the ISO by its own stage,
  none for the kernel (PL35).
- M9 (in part): PL49 states GitHub's concurrency semantics and the approval latency metric.
  A separate release-train job is not adopted: with one pending job per group, approvals
  already follow the maintainer's sessions, not the merges.
- M10: blocking only on findings with a fixed version available (PL26, PL27, PB8).
- M11: a Conforma `ec` spike precedes `policy_check.py` (PL30, section 11, PB5,
  ADR-0088).
- M12 (in part): PL52 is `ghsettings.py diff`, extended; one home per kind of script
  (section 9). A `verify.py` rule on script roots is not added.
- M13 (in part): the key-isolation lint reads the registry variable and a runner allow-list
  (PL14, PB3).
- M14: `hardware` evidence counts only as a signed statement; until then an [M] override
  recorded in the bundle (PL30, section 14).
- M15: PB11 and PB12 gates run on dispatched runs and exclude approval waits.
- M16: retention by reachability from promoted roots, referrers included (section 5, PB9).
- M17: one App per role, keys in scoped environments with secrets.md rows; agents on the
  workstation push with their own App identity, whose key lives in the maintainer's secret
  store (PL5, PB2, ADR-0088).
- M18: actions pinned and `verify.py pinning` green in PB2, before SHA pinning is switched on
  (PL8, PB2, PB3).
- Minors 3, 4, 5, 7, 8, 9, 11, 12, 13, 14, 15: promotion reads `RELEASE_BRANCH`, p95 over
  30 runs (PL47), tag writers in scripts (PL35), `.github/actions/kvm`, the doc_ci.md range,
  a docs check of section 3.5, the runner release pin (PL8), pipeline recovery runbooks, capacity
  thresholds and deprecation reporting (PL53), workflow artifact retention (section 5).

Rejected:

- Minor 2 (`main` deployable): PQ1 keeps `main` protected and deployable until the 1.0
  branch model.
- Minor 10 (tiers after rechunking): PQ11 already keeps tiers as publication groups, not
  layer boundaries.
- Minor 16 (baselines): no correction; PL53 regenerates section 7.1.

Rewritten on `iso-v0` at `e238b833` (2026-10-07). Where revision 2 proposed what `iso-v0`
already did differently, `iso-v0` wins:

- PR #265: the target's signing jobs are the `sign-kernel` and `sign-images` jobs of
  `release.yml`, followed by `call-kernel-publish.yml` and `call-tag.yml`, instead of the
  `call-sign-*` stages (sections 3.2, 3.4, 3.5, PL11, PL35); today's jobs are
  `nvidia-kmod-sign` and `sign-system-images` of the Orchestrator (section 3, PB0, PB5b).
  `environments.json` records `signing` during the rotation (PR #264, secrets.md ENV6), and
  the D43 lint treats it as an alias of `signing-images` (B1, PB0).
- PR #266: `changes.json` lists only the areas `pr.yml` consumes, with the dependency-file
  gap recorded (section 3.3). The known-red list is `scripts/ci/known-red.txt`, one entry
  per finding, read by `verify.py --known-red`; revision 2's allow-list inside the verifier
  (minor 6) is withdrawn (section 9, PQ12). PB1's [M] step adds `gate` beside `Kernel gate`
  and `Spec gate`, and the follow-up that drops their `pull_request` triggers removes both
  names; revision 2's replace-then-drop order (B2) is withdrawn.
- PR #268 (one package matrix, one lint per release run), PR #274 (installed RPMs checked
  against their specs) and PR #228 (the builder's `:latest`) are described as today's state
  (sections 3.2, 3.5, PL35, PL48); section 3.5 counts 29 workflows with `pr.yml`,
  `call-kernel.yml`, `call-nvidia-kmod-prepare.yml` and `maintenance.yml` (PR #264); doc_ci.md defines CI1-CI28.
- PR #261 (PB7) shipped `SUPPORT_END=2031-12-31`, five years from 2026. The maintainer
  decided PQ7 on 2026-10-07: the five years run from 1.0, so `SUPPORT_END` leaves
  `os-release` until the 1.0 release sets it (section 5, PB7). *Amended on 2026-12-03 (proposed, to be approved by the maintainer with the pull request that records it; ADR-0151, #1715):* until release 1.1 sets it.
- ADR-0107 turns on "Require review from Code Owners" with no other approval, amending
  ADR-0062 (A2-25): agent and bot pull requests need the code owner's review except on the
  unowned paths (PL1, PL4, PQ5).
- Self-review: section 2 names the amendments of ADR-0080 that ADR-0088 records; PL33 and the diagram
  name the key-signed release attestation of PL31, which PQ4 chose over a promotion
  attestation; the obsolete note on doc_ci.md's range leaves section 14.

Approved by the maintainer on 2026-10-07, with the review delegated. The approval decided
M17 (agents on the workstation push with a GitHub App identity, PL5, PB2) and kept B3, B4,
M1, M3 and M4 as written; ADR-0088 records the amendments of ADR-0080. Fixes applied with the
approval:

- The provenance of the signed derivatives (`azoth-boot`, `azoth-nvidia`) is generated by
  `call-kernel-publish.yml` at Build L2, naming the unsigned digest and the signing run
  (PL19, PL21, PB4).
- The ISO stage is `call-iso.yml` (sections 3.2, 3.4, 3.5, PL32, PL35, PQ2, PB6); the target
  has seven stages.
- `maintenance.yml` exists since PR #264: section 3 and section 3.5 count 29 workflows.
- `environments.json` records `signing` during the rotation (PB0).
- PB2's gate asks for actions pinned by SHA, the action part of `verify.py pinning`; PB3 keeps
  containers and the flake (PL8, PB2). Three actions are still pinned by tag, not five.
- PB2's gate measures the actor GitHub records for a push made by the merge queue (PL5).
- The rulesets: today one ruleset, `product-branches`, split in PB2; the bypass actor is the
  repository Admin role (PL1, PL4, PQ5).
- PB4's scope and gate include the SHA-512 deviation record in `docs/compliance/` (PL24).
- PB7's gate before 1.0 is the absence of `SUPPORT_END`; its presence is checked by the 1.0
  release (section 5). *Amended on 2026-12-03 (proposed, to be approved by the maintainer with the pull request that records it; ADR-0151, #1715):* its presence is checked by release 1.1, and the absence holds through 1.0.
- PR #249 is merged and leaves PB0's scope and dependencies.

**Revision 3 (2026-10-09), approved on 2026-10-11 ([ADR-0111](../decisions/0111-pipeline-revision-3-approval.md)).** Applies the
maintainer's decisions of 2026-10-09 recorded in ADR-0104, written on `iso-v0` at
`74ad7fa1`:

- The image signing, its verification and the move of `:latest` leave the Orchestrator for
  `release.yml`, dispatched by the build with its run id and holding its own concurrency
  group (section 4.10, PL54-PL59). The build entry becomes `build.yml`; the target counts
  seven entries and 14 files (sections 3.1, 3.4, 3.5, PL44, PB12).
- `:latest` is signed with no `release` approval; the `release` approval gates the
  promotion to `:stable`, after the evidence and the dwell of UD4 and UD5 (PL60, PB5).
- PL49's job-level groups are withdrawn; PL15 and section 7.2 count the approvals of each
  period of the image key rotation (PL56).
- New block PB13; PB5b's gate lists `release`; open questions PQ13-PQ18.

Amended on 2026-10-09, still proposed: the maintainer answered PQ13-PQ18 (ADR-0104 items 7
to 12), and the review of the revision is applied. The release group is one group for
`iso-v0` and `main` (PL57), and the order of `:latest` across the two refs falls back to the
build time (PL58). The acceptance leaves `release.yml` for a dispatched run (PL56, sections
3.1 and 3.4). `candidate` also compares the run attempt and refuses any ref other than the
release refs (PL55). PL54 states what `actions: write` allows. `verify.py workflows` keeps
every job that moves `:stable` in `release` (PL56, PL60, section 10, PB13). The
`signing-images` reviewer stays off after 1.0 (section 2, PL15, PL56), the nightly build stays
(PL49, PL54), and PL35 and the header are aligned.

Amended on 2026-10-09, still proposed: only `iso-v0` requests a release by itself; a release
of `main`, which is frozen (PQ1), is a hand dispatch (PL54). A pending release is then
replaced only by a newer `iso-v0` build, the release covers the content of the builds it
replaced (derived as in the next entry), and it records their run ids as `superseded`
(PL49, PL55, PL57-PL59, PB13).

Amended on 2026-10-09, still proposed: the security class and advisory ids are derived
from durable data, the difference between `:latest` and the candidate (`release-class.toml`
in the commit range, `dnf updateinfo` over the changed Fedora packages) (PL55, PB4b). Section 3.3 records `class`, `advisories` and `superseded`. PL57 covers a hand
release of `main` replacing an `iso-v0` release. PL35 states that the ISO's `:latest` moves
only on a hand release of `main`. PQ4, PQ17 and PQ18 follow the dispatch model.

Amended on 2026-10-09, still proposed: releases carry no class until the class
derivation of PB4b exists, as today (PL55, PB4b). Fedora advisories are counted only
between the two NEVRAs, recorded once per release run, and read back on a re-run. PL58's
fallbacks are for the order only. PL55 states what PB13 and PB4b each build. PL57 no
longer has a `main` release list an `iso-v0` build, and PL35 is repaired. The PQ17 and
PQ18 rows and ADR-0104 items 11 and 12 again give the maintainer's answers as given; the
derivation and the dispatch mechanism are marked as proposed in review on 2026-10-09,
awaiting the maintainer's confirmation.

Amended on 2026-10-09, still proposed: the class record binds the digests of the baseline
`:latest` and of the candidate, and is read back only while both match; a late Fedora
advisory can change the answer, and the record pins the one used, with its updateinfo
timestamp, for audit (PL55, section 3.3, PB4b).

Amended on 2026-10-09, still proposed: no switch file. The class is per repository. A
missing or unlabelled baseline `:latest` falls back with a `class_reason` (narrowed in the
next entry), extending ADR-0094 item 5's rule, shown in the run summary and
in the promotion's job summary. With a known baseline, an unavailable updateinfo source
fails `candidate` (PL55, PL58, PL60, section 3.3, PB4b).

Amended on 2026-10-09, still proposed: the fallback covers bootstrap only. The git range
`<label>..<candidate>` is defined for a non-ancestor baseline, so `baseline-not-ancestor`
is dropped, and a label commit absent from the repository fails. The revision label is a
build check (PB13), so an unlabelled `:latest` predates PB13 or comes from `main` (see the
next entries); for it the Fedora half still
runs and can give `security`. The fallback extends ADR-0094 item 5's rule to a signed record
with `class_reason`. The record holds one entry per repository, and its digest match applies
before `tag-latest` (PL55, section 3.3, PB4b, PB13).

Amended on 2026-10-09, still proposed: the digest check is per repository. `:latest` must
equal the entry's `baseline_digest` or `candidate_digest`, and a partial `tag-latest`
re-run retags only the repositories still at their baseline (PL55, PB4b). PL58 and the
history no longer say that an unlabelled baseline always gives the feature class.

Amended on 2026-10-09, still proposed: the PB4b attestation records `revision`. The git
half's lower bound is the `:latest` label, or else the `revision` of the newest attested
image, so a hand release of `main` costs nothing, and only a true bootstrap skips the git
half. Section 5 keeps, per repository, the digest `:latest` names and the newest attested
image with its attestation, which fixes a kept set that protected no unpromoted image
(PL55, section 5, PB4b).

Amended on 2026-10-09, still proposed: "the newest attested image" is replaced by the
newest release marker, `released-<revision>-<build_run_id>`, which `tag-latest` pushes
with no key and which is ordered by the revision's place in the history of `iso-v0`. An
image signed but never released is never the base. Bootstrap means no marker, and a marker
whose attestation does not verify with the candidate tree's keys fails `candidate`. The
marker order holds through the key rotation of PB5b. Section 5 keeps the newest marker's
image and attestation, and states that its reachability set did not protect `:latest`
(PL35, PL55, PL56, section 5, PB4b).

Amended on 2026-10-09, still proposed: `tag-latest` writes a marker after the move and
is idempotent per repository on a re-run. A `:latest` with an attestation and no marker
fails the next `candidate` until that re-run. Markers are ordered by their verified
attestation's `revision`, which must match the tag name. A marker revision absent from the
repository fails. The 1.0 repository move settles its own baseline. The spliced sentence of
PL55 is restored (PL55, PL56, PB4b).

Amended on 2026-10-09, still proposed: a key-free first job of `release.yml`,
`mark-current`, writes the missing marker of an attested `:latest` from verified registry
data, in place of failing `candidate`; PL59 says a failed `tag-latest` can leave
`:latest` moved. The PB4b attestation records `build_run_id`. Every marker counts, and one
whose attested revision is not in the history of `iso-v0` fails (PL55, PL56, PL59, PB4b).

Amended on 2026-10-09, still proposed: `release.yml` releases only from `iso-v0`. Every
job checks the run's ref, `candidate` refuses a build of another branch, and the hand
dispatch of `main` in an earlier entry is withdrawn: a hand release of `main` runs only
through `main`'s old jobs, without a marker, until ADR-0098 option A deletes `main`. The
marker has two writers, the jobs `tag-latest` and `mark-current`, counted per job (PL35,
PL54-PL58, section 10).

Amended on 2026-10-09 and approved by the maintainer with ADR-0110, independently of the rest
of revision 3: the push to `iso-v0` may publish the kernel RPMs
built by the merged pull request's run instead of building them again, under four conditions
and with a rebuild as the fallback, once #368 and #373 are merged (PL44, ADR-0110;
`doc_kernel_build.md` section 7).

Approved by the maintainer on 2026-10-11 ([ADR-0111](../decisions/0111-pipeline-revision-3-approval.md)), as an exception to the
freeze of ADR-0103 D3, with the fixes of an adversarial review on `iso-v0` at `4801cb81`.
`candidate` binds the build to `iso-v0` through the `branches` and `compare` endpoints and
checks `head_repository`, reusing `system/trusted-run.sh` (PL55); the release request and
the candidate carry and hash the `kernel-digests` artefact, which `sign-images` signs and
`verify-images` verifies (ADR-0096); `verify-images` uploads the `signature` evidence under
the build run id (PL56, section 3.3); `request-release` runs on `!cancelled()`, a job on
another ref fails, and `build_run_id` is numeric and passed through `env` (PL54); PL58
decides ancestry through the `compare` endpoint; PL60's summary comes from a preceding
job; PL16 names the separate verify job; the ISO's `:latest` moves on `main` only
(section 4.10). Four risks are accepted: a hand dispatch can cancel a pending release
(PL57); a marker that does not verify is ignored (PL55, PB4b); a signed digest can be
copied onto `:stable` outside the promotion until #405, whose daily check now detects it (PL54); `:latest` is signed with no
human approval from step 3 (PL56). PB13 lands in two pull requests and its gate gains the
negative cases; PB12 lists the trusted workflow paths. The mechanisms of PQ17 and PQ18 are
confirmed. The out-of-date inventory of section 3.5 is left to #406.

Amended on 2026-10-15 (#406), a correction of the inventory and not a new target decision:
section 3.5 lists the 32 workflow files of `iso-v0` at `0ffc78df`. It gains `accept.yml` and
`release.yml`, which section 3.1 places, and `bot-merge.yml`, `fuzz.yml` and
`publish-rig-build-image.yml`, which this revision does not place and whose target is left to
#406; it drops `fuzzing.yml` and `iso-acceptance.yml`, which no longer exist, and records
that the image signing left the Orchestrator for `release.yml` in PB13 (PR #409). The opening
of section 3 names `accept.yml` and `release.yml` among the target files that exist, and the
count line and PB12 follow the table. `verify.py docs` checks section 3.5 against
`.github/workflows` in both directions (section 10).

**Revision 4 (2026-10-15), approved on 2026-10-15 ([ADR-0118](../decisions/0118-pipeline-revision-4-approval.md)).**
Places the three workflows that section 3.5 marked "not placed by this revision; see #406",
written on `iso-v0` at `1cb53d25`. The maintainer decided on 2026-10-15 that `bot-merge.yml` stays a separate entry, that `fuzz.yml` joins the weekly run of `maintenance.yml`, and that the rig build image is built by content hash with its pin bumped from `bots.yml`. The rest follows from those decisions or from the review of this revision:

- `bot-merge.yml` becomes an eighth target entry, apart from `bots.yml`: it runs on
  `workflow_run`, the verdict of the checks of the pull request, so one file opens bot pull
  requests and another merges two kinds of them, the spec bot's and the system bump's
  (ADR-0108 item 2, CI32). The target counts eight entries and 15 files (sections 3, 3.1,
  3.5, PB12). When `system-image-check.yml` and `spec-build-check.yml` fold into `pr.yml`,
  PB12 moves its verdicts to `gate`.
- `fuzz.yml` joins `maintenance.yml` as its weekly fuzz job, like the janitor and the
  reproducibility checks (CI31).
- `publish-rig-build-image.yml` goes away as a manual step: the build image of the shell rig is
  built by the content hash of its inputs, with provenance and a pin bump that `bots.yml`
  opens as a pull request that waits for the code owner's review, as for the `azoth-signer`
  image (PL19) and the builder image (UD42) (CI30). PL12, PL19 and PB4 name the image beside
  the signer image. Until the pin pull request merges, a change to the inputs is checked
  with the image the pin names, as the consumers of the signer image use the pin until its
  bump merges; the document gives neither image a staleness check. PB3's gate verifies
  every hop a release run consumes, which covers the signer image and not the rig build
  image, which `pr.yml` will consume once its first pin has merged (no pin exists on `iso-v0`
  yet, and `rig.sh` builds the stage locally until then) and which nothing signs before PB4:
  PB4 signs it at the workflow that publishes it and makes `rig.sh` verify it, and its gate
  reads a `pr.yml` run after that first pin. PB12's maintainer step hands the publisher over
  to `bots.yml` in one pull request that changes the pin, removes the old workflow and, after
  PB4, the expected identity, so digest and identity change together. The shell rig image
  `athanor-shell-rig`, which `rig.sh` also pulls and which is published by hand, is a named
  exception: not yet a verified hop, because no workflow publishes it (#505).
- Section 3.5 now places every one of the 32 workflow files of `iso-v0`; the statements of
  the amendments of 2026-10-15 above and in revision 3 that these three are left to #406 are
  superseded by this entry. The opening of section 3 lists `bot-merge.yml` among the files
  that exist and no longer says that a workflow is left unplaced. Closes #406.

**Amended on 2026-10-21 ([ADR-0127](../decisions/0127-release-attestation-and-ut13-details.md)),** the maintainer's answers to the open points of
security-class updates (UT13, #543). PB4b names its predicate type, envelope, transport,
fields and key; PL55 names the form of `release-class.toml`, the advisory type and the
updateinfo source of the Fedora half; section 3.3 adds the release statements to
`release-candidate`; PL11 and PL56 let `sign-images` install cosign and run `cosign attest`
beside the image key (D43). The markers, `mark-current`, the janitor's marker rule and the
re-run rule stay with the rest of PB4b.

**Amended on 2026-11-15 (#1174),** approved by the maintainer with the pull request that makes
the change, a correction of the current state and not a new target decision.
`call-dag-compile.yml`, which builds, signs, attests and publishes the forge packages, no longer
restores a Rust cache (`Swatinem/rust-cache`) or an sccache cache (`actions/cache`), so PL10
drops the sentence that recorded them as debt left to PB11. `verify.py workflows` gains the
check PL10 and section 10 already named, on the release path: every workflow with a job in a
signing environment or in `release`, or with a job whose token has `id-token: write` or
`packages: write`, and every reusable workflow of the repository that such a workflow calls,
which so includes `azoth-signer.yml` and `kernel-build.yml`. A job there fails it when it uses
an action outside the allow-list `RELEASE_PATH_ACTIONS`, in its own steps or in a local
composite action; when a run step or an `env` gives a build sccache on the Actions cache or a
`cache-from` or `cache-to`; or when its job-level `uses:` is not `./.github/workflows/<file>`.
PL10 records the one store the check does not see, `$HOME/.cache/azoth`, mounted by the `build`
job of `kernel-build.yml`, which checks the sources in it before use. It also records that the
runner's cache volumes are not yet separate per trust level (issue #1191).

**Amended on 2026-11-16 (#1191),** approved by the maintainer with the pull request that makes
the change. PL10 asked for the self-hosted runner's cache volumes to be separate per trust
level, and PQ3 for a pull-request-only cache volume. Every guest is registered with the same
labels and takes whichever self-hosted job comes first, so a guest cannot know its trust level
when its disks are attached; and a pull request's kernel build is the one the push to `iso-v0`
may publish (ADR-0110), so a volume kept for pull requests alone would still reach a release.
`scripts/runner/vm.sh` now recreates the cache disk empty for every job, as it already did the
scratch disk, and PL10 and PQ3 say that the guest keeps no cache volume across jobs.
`scripts/runner/tests/test_vm.py` fails if a guest boots with a disk an earlier guest wrote.

**Amended on 2026-12-24 (#1173),** approved by the maintainer with the pull request that makes
the change. The daily scan of the published images moves from PB8 into 1.0 (ADR-0151 decision 3),
and PL27 states what it reads, when it fails and what it only lists. PL17 names the scan as the
one check after the release signing step that reads a keyless record, the SBOM, once the image's
digest has verified with the project key (ADR-0096 decision 2). The scan before promotion, the
VEX statements and the CSAF advisories stay in PB8.
