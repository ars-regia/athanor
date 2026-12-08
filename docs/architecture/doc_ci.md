# CI: the GitHub Actions workflows

- **Purpose:** what every workflow in `.github/workflows/` does, what it reads and produces, and whether it works today.
- **Owner:** the maintainer.
- **Status:** revision 3 (2026-10-19), approved by the maintainer on 2026-11-21 with the pull request that records it (ADR-0074); it changes the tier tags of CI5 `build-repo` in section 1.2, and CI29 `maintenance.yml` gains the daily job `stable-promotions` (#405, read-only, no secret): it fails when `:stable`, `:stable-previous` or a dated tag departs from the chain of the promotion records. Revision 2 (2026-10-08) was approved by the maintainer on 2026-10-09. Workflow, script and settings facts were read on `origin/iso-v0` at `9587d06e`; the maintainer's decisions of 2026-10-08 are in [ADR-0098](../decisions/0098-update-delivery-ci-operations-batch-4.md). Revision 3 was amended on 2026-11-05, approved by the maintainer with the pull request that makes the change, to cut the number of workflow runs: CI22 runs on a pull request only as the `rust_audit` job of CI27, when `scripts/ci/changes.py` selects it, keeps its weekly run and runs on a push to `iso-v0` only for the same paths; CI32 starts only for the head branches `bot_merge.py` merges. Only the lines that describe CI22, its place in CI27 and the trigger of CI32 change; line (2)(a) of `docs/compliance/annex-i-mapping.md` follows CI22. It was also amended on 2026-11-05, the amendments approved by the maintainer with the pull requests for #971 and #954, in CI15: the job `toolkit-surfaces` runs the toolkit's surface cases, a change under `system/athanor-sal/` or `forge/specs/athanor-sulphur/` starts the workflow (#971), and the shell jobs compare Orca's speech with the transcripts in `forge/test/shell/golden/orca/`, the dock's and the launcher's under athanor-sulphur (#954). It was also amended on 2026-11-05, approved by the maintainer with the pull request for #401, in CI29: the daily job `evidence-copies` (read-only, no secret) fails when the evidence copy of a promotion is missing from `EVIDENCE_REGISTRY` or does not verify; the row of `EVIDENCE_REGISTRY` in section 5 follows. It was amended again on 2026-11-05, approved by the maintainer with the pull request that makes the change, in CI10: the job `alert` raises the `ci-alert` issue of PL51 (doc_pipeline.md) for each job of a scheduled run; no other scheduled workflow has that job yet, they gain it with PB2 of doc_pipeline.md. It was also amended on 2026-11-05, approved by the maintainer with the pull request that makes the change (#437, [ADR-0136](../decisions/0136-one-release-approval-per-promotion.md)): CI11 moves the ISO's `stable` in the last step of its `promote` job, and its `iso` job is gone, so a promotion asks for one `release` approval; only the lines of CI11, the `athanor-iso` row of the tag table and the `release` row of section 5 change. It was also amended on 2026-11-06, approved by the maintainer with the pull request that makes the change ([ADR-0137](../decisions/0137-merge-queue-on-iso-v0.md)): the ruleset `product-queue` puts a merge queue on `iso-v0`; only the sentence of section 1.4 on the merge queue changes. It was also amended on 2026-11-06, approved by the maintainer with the pull request that makes the change (#1037): change detection selects no build on `merge_group`, as `doc_pipeline.md` PL44 requires; only the outputs of the `changes` job in section 2 change. It was also amended on 2026-11-21, approved by the maintainer with the pull request that makes the change (#1353): every scheduled workflow but the Orchestrator ends with the `alert` job of PL51, as CI10 and CI29 already did (the Orchestrator's follows in a separate pull request), and `shell-surfaces.yml` ends with it on a push to `iso-v0`, since the merge queue does not build the shell (ADR-0146), and `verify.py workflows` checks it; the entries of the eight scheduled workflows that gain the job and of `shell-surfaces.yml` name the `GITHUB_TOKEN` with `issues: write` on the alert job, `scripts/ci/ci_alert.py` and the `ci-alert` issue as an output. It was also amended on 2026-11-21, approved by the maintainer with the pull request that makes the change (#1353): change detection selects `specs` on `merge_group` and neither `kernel` nor `shell`; only the outputs of the `changes` job in section 2 change. It was also amended on 2026-11-07, approved by the maintainer with the pull request that makes the change: a root `Cargo.toml` or `Cargo.lock` that only adds workspace members no longer selects `shell`; only the Shell surfaces row and the `pr.yml` jobs entry of section 2 change. It was also amended on 2026-11-13, approved by the maintainer with the pull request that makes the change: CI15 gains a concurrency group on push, so that a merge into `iso-v0` cancels the Shell surfaces run of the merge before it and the hosted runners go to pull requests; only the Concurrency entry of CI15 changes. It was also amended on 2026-11-14, approved by the maintainer with the pull request that makes the change: CI24 Athanor Nix Vanguard is deleted, as section 3.5 of doc_pipeline.md decides; only the entry of CI24 and its row in the table of pull request checks change. It was also amended on 2026-11-16, approved by the maintainer with the pull request that makes the change (#1191): the runner keeps no cache across jobs, so the CI8 row of the self-hosted table no longer names one; only that row changes. It was also amended on 2026-11-16, approved by the maintainer with the pull request that makes the change (#1205): CI3 signs the builder image keyless and hands its verified digest to the build jobs, CI22 runs the builder only by a verified digest, and CI21 runs without the builder container; only the entries of CI3, CI21 and CI22 and the `BUILDER_STABLE_TAG` row of section 5 change. It was also amended on 2026-11-21, approved by the maintainer with the pull request that makes the change: the Orchestrator, CI1, ends a scheduled run with the `alert` job of PL51, the last of the scheduled workflows to gain it; only the entry of CI1 and the Outputs of CI10, which called itself the only one, change.
- **Depends on:** [doc_build_system.md](doc_build_system.md) (packages and tiers), [doc_build_ordering.md](doc_build_ordering.md) (O1-O9, kernel and module order), [doc_kernel_build.md](doc_kernel_build.md), [doc_system_image.md](doc_system_image.md), [doc_update_trust.md](doc_update_trust.md) (D1, `:stable`), the secrets inventory `docs/operations/secrets.md`, the runner [README](../../scripts/runner/README.md).
- **Defines:** CI1-CI31 (one per workflow), CB1-CB4 (known broken workflows), CP1-CP5 (CP1 decided, CP2 and CP3 done, CP4 half done, CP5 open).
- **Enforced by:** `python3 scripts/verify.py ci`. It fails when a workflow file is missing here, when this document names a workflow file that does not exist, or when a secret or variable a workflow references is not named here.

**Target.** This document describes the workflows as they are. The architecture they converge on, and the plan that gets there, is [doc_pipeline.md](doc_pipeline.md) (ADR-0080).

There are 30 workflow files at `9587d06e`: CI1 to CI31, of which CI23 is retired and has no file. The count was 24 on 2026-10-06. Section 3.5 of [doc_pipeline.md](doc_pipeline.md) lists every workflow file, checked by `verify.py docs`.

## 1. The pipeline

### 1.1 Call graph

```text
push to forge/** or system/** (main, iso-v0) | daily 04:00 UTC | dispatch (Kernel Build, manual)
CI1 athanor-forge-orchestrator.yml        concurrency: one run per ref, the newest waits
 |- lint ............................ CI2 call-lint.yml
 |- orchestrator-brain .............. forge/scripts/dynamic-matrix.sh -> dag_packages, has_changes
 |- build-builder ................... CI3 call-build-builder.yml -> athanor-builder:<content_hash>
 |- kernel-artifacts ................ system/kernel-artifacts.sh resolve, cycle -> state, cycle, kernel_digest
 |   `- nvidia-kmod (modules-missing)  CI26 call-nvidia-kmod-prepare.yml -> CI7 nvidia-build.yml
 |      `- nvidia-kmod-sign ........... environment signing-kernel   [signing approval: sign-kernel]
 |         `- nvidia-kmod-publish ..... CI6 nvidia-kmod.yml: boot, publish
 |- kernel-artifacts-final .......... system/kernel-artifacts.sh require-ready -> artifact kernel-artifacts
 |- dag-compile ..................... CI4 call-dag-compile.yml: one matrix of every dirty package
 |- system-image .................... CI5 call-system-image.yml: build-repo -> dag-system-image
 `- request-release ................. scripts/ci/release_request.py -> artifact release-request; dispatches CI33 on iso-v0

Kernel path (doc_build_ordering.md, O1):
CI9 kernel-bump.yml (PR) -> merge -> CI8 kernel-build.yml (publish azoth) -> dispatches CI1
Release path: CI1 publishes :<run_id> and writes release-request -> CI33 release.yml (dispatched by CI1 on iso-v0) signs, verifies and moves :latest -> CI12 accept.yml (dispatched with the run id) -> CI11 promote-stable.yml (manual, on evidence and the release approval, :stable)
```

CI1 runs CI2 once, as its first job, and calls CI3, CI4 and CI5 only after it passed; they have no lint of their own. They used to repeat it, so one Orchestrator run linted four times, about 2 minutes each on the critical path (run 37384733899 lists the jobs `lint`, `build-builder / lint`, `dag-compile / lint`, `system-image / lint`). CI8 calls it as its first job.

### 1.2 Where things are built

| Stage | Runner | Workflow, job |
|---|---|---|
| Builder image (Nix) | GitHub-hosted `ubuntu-24.04` | CI3 `build-builder` |
| Forge RPMs, one matrix job per package | GitHub-hosted | CI4 `dag-build` |
| Tier repositories, system images, ISO | GitHub-hosted | CI5 `build-repo`, `dag-system-image` |
| Kernel RPMs (about an hour) | **self-hosted** | CI8 `build` |
| Kernel boot matrix, publication | GitHub-hosted with KVM (`.github/actions/kvm`) | CI8 `boot`, `publish` |
| NVIDIA modules | GitHub-hosted | CI7 `build`, CI1 `nvidia-kmod-sign`, CI6 `boot`, `publish` |
| Kernel bump prep, reproducibility, variant | **self-hosted** | CI9 `prep`, CI10 `repro`, `variant` |

### 1.3 Images and their registry paths

`REGISTRY` is `${{ vars.REGISTRY_HOST || 'ghcr.io' }}`; `<owner>` is `github.repository_owner`. The kernel images use `KERNEL_REGISTRY`, default `ghcr.io/<owner>` (`system/kernel-artifacts.sh:98`). Section 4 lists the files that still write `ghcr.io` literally.

| Image | Producer | Tags |
|---|---|---|
| `REGISTRY/<owner>/athanor-builder` | CI3 | `<content_hash>` when built; `latest` moved to the default branch's `<content_hash>` on every default-branch run, cache hit included (`forge/scripts/promote_builder_latest.sh`) |
| `REGISTRY/<owner>/athanor-forge-<package>`, `athanor-forge-rolling-<package>` | CI4 | `latest`, `<content hash>`; keyless signature and SPDX attestation (`forge/scripts/sign_attest.sh`) |
| `ghcr.io/<owner>/athanor-forge-tier0-repo` ... `tier3-repo`, `athanor-forge-rolling-repo` | CI5 `build-repo` | `latest` on `iso-v0` and `main`, and `branch-<name>` on any other ref (the ref without `refs/heads/` or `refs/`, lower-cased, each character outside `[a-z0-9._-]` replaced by `-`), so a branch run never moves a tier `latest`; pushed only when the RPM content hash of the tag it pushes changes; an unset or empty `GITHUB_REF` exits 2 and publishes nothing (`forge/scripts/publish_tiers.sh`, which `call-system-image.yml` hands `GITHUB_REF`); the digests the run used go to the image job in `tier-digests.json`, and no build reads `latest` |
| `ghcr.io/<owner>/athanor-system`, `athanor-system-nvidia`, `athanor-system-nvidia-legacy` | CI5 `dag-system-image` (`<run_id>`), CI33 `tag-latest` (`latest`) | `<run_id>`; keyless signature and SBOM, then the key-based signature of CI33 `sign-images` (`system/sign-images.sh`), of the digest the build job recorded, never of a tag; CI33 `verify-images` pulls each digest through the shipped policy without a key (`system/verify-images.sh`), and only then CI33 `tag-latest` moves `latest` to it (`system/tag-images.sh`, UD25). The release run fails when an image is not signed |
| `ghcr.io/<owner>/athanor-iso` | CI5 (`<run_id>`), CI11 (`stable`), `main`'s own CI1 (`latest`) | `<run_id>`; `stable` moved by the last step of the `promote` job of CI11, after `promote.sh`, to the ISO the promoted run's acceptance tested, the digest the promotion record names (`system/promote-iso.sh`, `system/tag-images.sh --iso`, ADR-0114), the ISO users are given; `latest` only on a hand release of the frozen `main`, through `main`'s own copy of CI1, after the default image it installs verified (`system/tag-images.sh --iso`; PL35 of [doc_pipeline.md](doc_pipeline.md)) |
| the three system images, tag `stable` | CI11 | moved by `system/promote.sh` |
| `KERNEL_REGISTRY/azoth`, `azoth-devel`, `azoth-debuginfo` | CI8 `publish` | `<nvr>`, `<nvr>-microvm` (guest kernel), `<nvr>-k<12 hex of the kernel digest>` and `<nvr>-k<12 hex>-microvm`, written before `<nvr>` moves and pruned by `retention.sh` fourteen days after `<nvr>` left them (#1208); a release whose signing is approved more than fourteen days after a republish of its NVR re-runs the Orchestrator, since the digest it pinned is pruned and cosign fails loudly on it; `latest` only on the default branch (`forge/specs/azoth/publish.sh`); the target has no kernel `latest`, since every consumer reads it by digest (doc_pipeline.md PL35). Keyless signature and attestation, the build record |
| `KERNEL_REGISTRY/azoth-nvidia` | CI6 `publish` | the tag `system/kernel-artifacts.sh` computes per driver branch (`forge/specs/azoth/nvidia-publish.sh:43`) |
| `KERNEL_REGISTRY/azoth-boot` | CI6 `publish` | `<nvr>-k<12 hex of the kernel digest>`: the vmlinuz signed for Secure Boot, keyless-signed and attested; `system/Containerfile` copies it in by digest |
| `KERNEL_REGISTRY/azoth-signer` | CI25 | `<12 hex of a sha256 over the Containerfile, the lock, lock.sh and sign-kernel.sh>`: the sign toolchain (sbsigntools, sign-file) and `sign-kernel.sh`, run by the digest committed in `forge/specs/azoth/signer/image.digest` |
| `KERNEL_REGISTRY/athanor-nvidia-rpms` | CI9 `system` | the locked NVIDIA RPMs (`system/nvidia/mirror.sh`) |

The kernel artefacts are signed only keylessly today. ADR-0096 decides that the project key signs them in CI33 `sign-images`, with the keyless signature kept as the build record, and [ADR-0098](../decisions/0098-update-delivery-ci-operations-batch-4.md) widens its scope to every artefact of the kernel cycle that a machine or the release consumes: `azoth`, `azoth-devel`, `azoth-debuginfo`, the MicroVM guest kernel, `azoth-boot`, `azoth-nvidia` and `azoth-signer`. CI33 `sign-images` signs them, from the list the `kernel-digests` job of CI1 writes, and CI33 `verify-images` verifies them.

The tier repositories are published as OCI images only; there is no DNF channel on GitHub Pages (ADR-0076, decision 2).

### 1.4 What a pull request runs

Branch protection on `iso-v0` requires one check, `gate` (`.github/settings/branch-protection.json`, applied with `scripts/github-settings/ghsettings.py` as soon as a change of the file is merged; `main` requires `Kernel gate` until it takes CI27). The file declares exactly what is applied. CI27 (`pr.yml`, doc_pipeline.md PL3) runs on every pull request to `iso-v0` and reports `gate`, so the required check always reports. With CP4, CI8 runs on pull requests to `main` only and CI14 only inside CI27, so a kernel change and a spec change are each built once on `iso-v0`, inside CI27. The bots' merges wait for the checks `branch-protection.json` requires on the base branch (`forge/scripts/bot_merge.py`), so they follow the file in every state. Everything else reports but does not block a merge.

Two rulesets (`.github/settings/rulesets.json`, active) apply on top of the branch protection, to `refs/heads/iso-v0` and `refs/heads/main`. `product-branches` holds the integrity rules: no deletion, no force push, linear history and the required check `gate` (not strict); it has no bypass actor. `product-review` holds the pull request rule: squash only, code-owner review and no other approval (stale reviews dismissed on push; the paths with no owner in `.github/CODEOWNERS` merge without a review, ADR-0107). Its bypass actors are the repository Admin role (`RepositoryRole` 5) and the bots GitHub App (`Integration`), both in the `pull_request` mode, so a bot merges its own pull request and nobody pushes past the integrity rules. A third ruleset, `bot-branches`, covers `refs/heads/chore/update-specs-zero-trust` and `refs/heads/bump/system-*`, the branches `forge/scripts/bot_merge.py` merges: creation, update and force push are refused to everyone but the bots App (`Integration`, bypass mode `always`), so only the App writes them, and deletion stays allowed because a merged branch is deleted. A fourth ruleset, `product-queue`, covers `refs/heads/iso-v0` alone and holds the merge queue, with no bypass actor ([ADR-0137](../decisions/0137-merge-queue-on-iso-v0.md)): a pull request lands when the `merge_group` run of CI27 for its queue entry passes `gate` on the base it lands on (squash, every entry green, at most five built and five merged together, 360 minutes for the checks to report); `main` has no queue, because `Kernel gate` does not report on `merge_group`. So `main` requires `Kernel gate` through the branch protection and `gate` through `product-branches`.

| Check | Workflow | Runs on a PR when | Required | Gates |
|---|---|---|---|---|
| `gate` | CI27 | every PR and merge group (no path filter) | yes | `just check` (actionlint, ruff, Justfile syntax, every `verify.py` check with `scripts/ci/known-red.txt`, Semgrep on the rules of `.semgrep/`, every Python test directory, `cargo test` over the root workspace and LN3's translation check in the rig's build stage through `just check-rust`); the kernel check (CI28), CI14, CI15 and CI22 when `scripts/ci/changes.py` selects them |
| `Kernel gate` | CI8 | every PR to `main` (no path filter); none to `iso-v0`, where CI27 runs the kernel check | on `main` only | lint (CI2), kernel prep/build, boot matrix, NVIDIA module build |
| System Image Check | CI13 | the image inputs change | no | the three images build as in the pipeline, without a key; package delta |
| Rust Security & FFI Audit | CI22 | through CI27 when `changes.json` selects `rust_audit`: a `.rs` file, a `Cargo.toml`, `Cargo.lock`, `rust-toolchain`, `rust-toolchain.toml`, `clippy.toml` or `.clippy.toml` in any directory, `.cargo/`, `deny.toml`, the builder (`forge/builder/`, `flake.nix`, `flake.lock`), `scripts/ci/security-audit.sh`, `scripts/ci/audited-lockfiles.txt` or `rust-security-audit.yml` changes | through `gate` | clippy, cargo-deny advisories (`deny.toml`) over the root lockfile, `cargo audit --deny yanked` over the vendored lockfiles of `scripts/ci/audited-lockfiles.txt`; licences, bans and sources run in CI27 (`just check-deny`) |
| Shell surfaces | CI15 | through CI27 when `changes.json` selects `shell`: a crate the rig draws, `forge/test/shell/**`, `Cargo.toml`, `Cargo.lock` or `.cargo/` changes, but not a root `Cargo.toml` that only adds workspace members or a root `Cargo.lock` that only adds packages of the workspace (no `source`); the push filter on `iso-v0` still lists both files | through `gate` | rig tests of the greeter, layout, compositor client, shelld, bar, dock, launcher, toolkit; also CI2 |

CI2 (actionlint, `scripts/verify.py`, the unit test suites) has no trigger of its own: on a PR to `iso-v0` it runs through CI15 and the `check-static`, `check-system` and `check-other` jobs of CI27; on a PR to `main` also through CI8, whose `Kernel gate` requires it. `just check` (the `check-*` jobs of CI27 together) covers what CI2 runs and adds the remaining `verify.py` checks and the four test directories CI2 leaves out (those of `scripts/ci`, the runner, session memory and the cosmic-comp rebase drill); CI2 goes once CI8 no longer runs on pull requests to `main` (doc_pipeline.md section 3.4).

## 2. The workflows

Health is not recorded here: a list of run ids is out of date as soon as it is written. Each workflow names the command that reads it, `gh run list --workflow <file> --branch iso-v0 --limit 5`; for a PR-only workflow, drop `--branch`, and for a reusable workflow, read its jobs inside the callers.

### CI1 Athanor Forge Orchestrator

- **File:** `athanor-forge-orchestrator.yml`.
- **Purpose:** builds the forge packages, the tier repositories, the three system images and the ISO (section 1.1).
- **Triggers:** push to `main`, `iso-v0` on `forge/**` (not `forge/test/**`, `forge/specs/azoth/**`), `system/**`, `Cargo.toml`, `flake.nix`, `flake.lock`, `call-*.yml`, the NVIDIA workflows; dispatch (`sha`); cron `0 4 * * *`.
- **Outputs:** artifacts `kernel-artifacts`, `kernel-digests`, `image-digests`, `package-sets` (`<image>.txt`, the installed RPMs of every built image) and `release-request`; images of CI3, CI4, CI5, CI6; on `iso-v0`, a run of CI33.
- **Secrets, variables:** `REGISTRY_HOST`, `KERNEL_REGISTRY`, `GITHUB_TOKEN` (the alert job also, with `issues: write`); `MODULE_SIGNING_KEY` and `SECUREBOOT_SIGNING_KEY` in `nvidia-kmod-sign`. No secret is passed to a called workflow. **PL51 alert:** on a scheduled or push run a final job, `alert`, runs after `request-release` and runs `scripts/ci/ci_alert.py` through `.github/actions/alert`; its output is the `ci-alert` issue of a failed job.
- **Environment:** `signing-kernel` on `nvidia-kmod-sign` (ADR-0064); the images are signed in CI33. It is a job of this workflow, not of CI6: a called workflow's job reads the secrets of its environment only when its caller passes `secrets: inherit` ([actions/runner#4453](https://github.com/actions/runner/issues/4453)), so the sign job of CI6, called without it, ran with both kernel keys empty in run 37598455557, and an inherit would hand every secret to every job of the called workflow (D43). The workflow sets no workflow-level `env:`, which D43 limits to plain values beside a signing job.
- **Runner:** hosted. **Concurrency:** `<workflow>-<ref>`, no cancel: the newest run waits (O6). The group stays at run level because it publishes the system images in commit order: a group on the image job alone is taken in arrival order, and clients order images by build time (doc_update_trust.md, UT9). It holds the signing approval of `nvidia-kmod-sign` when the modules are missing, so the next push waits for it (PQ15). The image signing, its verification and the move of `:latest` run in CI33, whose group is its own (PL57, CP5, ADR-0104). The last job, `request-release`, dispatches CI33 on `iso-v0` with `actions: write` (PL54).
- **Scripts:** `forge/scripts/dynamic-matrix.sh`, `system/kernel-artifacts.sh`, `forge/specs/azoth/signer/run.sh`, `system/sign-images.sh`, `system/verify-images.sh`, `system/tag-images.sh`; `scripts/ci/ci_alert.py` through `.github/actions/alert`.
- **Health:** `gh run list --workflow athanor-forge-orchestrator.yml --branch iso-v0 --limit 5`.

### CI2 Reusable Workflow Lint

- **File:** `call-lint.yml`. **Purpose:** actionlint with shellcheck, `scripts/verify.py workflows kickstart os-release boundary cmdline services polkit-model registry licence toolkit-boundary ci coverage`, and the Python unit test suites of the kernel profile, Azoth, Nix support, NVIDIA, build ordering, update, recovery, system config, ISO verdict, `scripts/tests`, Calmo, forge scripts and shell rig. `verify.py workflows` carries the D43 lint: it parses every workflow with PyYAML (installed by this job; the lint fails without it) and fails a signing secret read outside the sign step of a job of the environment that holds it, any read of the secrets context other than by name, a signing job with another action or input, a container, defaults, a runner that is not a GitHub-hosted ubuntu label, a `run:` that is not one of the exact allow-listed commands, a `shell:` or `working-directory:` of its own, an `env:` name (job, step or workflow) outside the secrets of its environment and a short list of plain values, or a download into the checkout, an environment named by an expression (names compare without regard to case), `pull_request_target` in any workflow, `secrets: inherit` into a workflow with a signing job, a signing job in a workflow with `workflow_call` among its triggers (its keys would be empty, actions/runner#4453), and any secret that neither `.github/settings/environments.json` (an environment holds it) nor `actions.json` (a repository secret, which no signing environment may hold) declares, `GITHUB_TOKEN` aside. It is a regression guard against drift in reviewed workflows, not a security boundary: the environment protection and the review of every workflow change are.
- **Triggers:** `workflow_call` only (CI1, CI8, CI11, CI15). **Inputs, outputs:** none.
- **Secrets, variables:** none. **Environment:** none. **Runner:** hosted. **Concurrency:** caller's.
- **Scripts:** `scripts/verify.py`, `forge/specs/athanor-kernel-profile/kernel_profile.py`, `forge/test/iso/test_verdict.py`, `system/athanor-style/calmo/contrast.py`, `generate.py`.
- **Health:** `gh run list --workflow call-lint.yml --branch iso-v0 --limit 5`.

### CI3 Reusable Build Builder Workflow

- **File:** `call-build-builder.yml`. **Purpose:** builds the builder OCI image from `flake.nix` (`.#builderImage`), pushes it and signs its digest keyless with the job's identity (issue #1205), when no digest of its content hash is published signed by a trusted run of this workflow.
- **Triggers:** `workflow_call` (CI1). **Outputs:** `content_hash`; `image`, the verified `athanor-builder@sha256:<hex>` the package and image jobs run; image `athanor-builder`.
- **Secrets, variables:** `GITHUB_TOKEN`, `REGISTRY_HOST`. **Environment:** none. **Runner:** hosted. **Concurrency:** caller's.
- **Scripts:** `forge/scripts/check_idempotency.sh`, `forge/scripts/verify_image.sh`, `forge/scripts/publish_builder.sh`, `forge/scripts/promote_builder_latest.sh`, `forge/scripts/retry.sh`.
- **Health:** `gh run list --workflow call-build-builder.yml --branch iso-v0 --limit 5`.

### CI4 Reusable DAG Compile Workflow

- **File:** `call-dag-compile.yml`. **Purpose:** builds every changed forge package in the builder image (fetch with network, build without), publishes it as a micro-container, SBOM, keyless signature.
- **Triggers:** `workflow_call` (CI1). **Inputs:** `dag_packages`, `builder_image`. **Outputs:** package images; artifact `crash-logs-<package>` on failure.
- **Secrets, variables:** `GITHUB_TOKEN`, `REGISTRY_HOST`. **Environment:** none. **Runner:** hosted, up to 20 parallel jobs in one matrix. **Concurrency:** caller's.
- **Scripts:** `forge/scripts/check_idempotency.sh`, `run_spec_build.sh`, `retry.sh`, `sign_attest.sh`.
- **Health:** `gh run list --workflow call-dag-compile.yml --branch iso-v0 --limit 5`.

### CI5 Call System Image

- **File:** `call-system-image.yml`. **Purpose:** aggregates the tier repositories, builds the three system images and the ISO, signs them keyless; CI33 `sign-images` signs them with the update key after the build.
- **Triggers:** `workflow_call` (CI1). **Input:** `builder_image`. **Outputs:** tier repository images, system images, ISO image; artifacts `image-digests`, `iso-digest` (the ISO digest and the system image digest it was built from, read by CI12) and `upgrade-bytes` (`artifacts/metrics/upgrade-bytes.json`, UD34).
- **Secrets, variables:** `GITHUB_TOKEN`.
- **Environment:** none. `dag-system-image` holds no key; the vmlinuz arrives signed, from `azoth-boot` by digest, and the key-based signature of the images is CI33 `sign-images`, one maintainer approval per release (D43), none once the job is in `signing-images` at the end of the key rotation, 1.0 included (ADR-0098 item 6, ADR-0104 item 8).
- **Runner:** hosted. **Concurrency:** caller's.
- **Scripts:** `scripts/fetch_repo_rpms.sh` (in `forge/`), `system/build-image.sh`, `system/rechunk-image.sh`, `system/shared-layers.sh`, `system/check-image-kernel.sh`, `system/check-image-rpms.sh`, `system/check-image-own.sh`, `system/check-image-contacts.sh`, `system/image-digests.sh`, `system/upgrade-bytes.sh`, `forge/scripts/sbom_rootfs.sh`, `sign_attest.sh`, `build_iso.sh`, `retry.sh`.
- **Health:** `gh run list --workflow call-system-image.yml --branch iso-v0 --limit 5`.

### CI6 NVIDIA kmod

- **File:** `nvidia-kmod.yml`. **Purpose:** the signing cycle of a kernel: builds the NVIDIA modules for the pinned kernel, signs them with the module key and the kernel's vmlinuz with the Secure Boot key, boots the modules and publishes both (doc_build_ordering.md, O3-O5), in three steps: CI26 (`artifacts`, `build`, `prepare`, key-less), the sign job of the workflow the event starts (CI1 `nvidia-kmod-sign`), then this file (`boot`, `publish`). The sign job is not in a called workflow because a called workflow's job reads the secrets of its environment only when its caller inherits every secret ([actions/runner#4453](https://github.com/actions/runner/issues/4453)), which D43 forbids. This file keeps its name because the keyless signatures of `publish` name it, and `system/kernel-artifacts.sh` trusts the modules and `azoth-boot` signed by `nvidia-kmod.yml` only.
- **Triggers:** `workflow_call` (CI1 job `nvidia-kmod-publish`), only after the sign job succeeded; a manual cycle dispatches CI1. **Inputs:** the run's artifacts `nvidia-kernel-artifacts`, `nvidia-open-unsigned`, `nvidia-mok-signed`, `nvidia-mokca-signed`, `nvidia-mokleaf-signed` (CI26) and `nvidia-signed`, `azoth-kernel-signed` (the sign job). **Outputs:** `azoth-nvidia`, `azoth-boot`; artifacts `nvidia-boot-logs`, `nvidia-attestations`.
- **Secrets, variables:** `GITHUB_TOKEN`, `KERNEL_REGISTRY`. **Environment:** none. The sign job of the cycle, the sign-kernel job of D43 in `signing-kernel` (CI1 `nvidia-kmod-sign`), runs checkout, artifact download and upload, and `forge/specs/azoth/signer/run.sh`, which runs the signer image by digest without network, with no part of the checkout mounted, the inputs and certificates read-only and only the output writable. The job signs only what it derives itself: its key-less step `run.sh inputs` resolves the kernel again with cosign (fetched by the sha256 in `signer/cosign.pin`, not by an action), requires the kernel digest the `artifacts` job of CI26 passed as an output, extracts the vmlinuz from that kernel-core, and allow-lists the module tree (names, paths, vermagic of the derived kver, no symlink); only then does `run.sh sign` see the keys, and it checks that the signed vmlinuz without its signature is the input. The key-less `prepare` job of CI26 builds the MOK-signed negative sample; `publish` verifies the signature with `sbverify` against `keys/secureboot/athanor-secureboot.pem` and that the signed vmlinuz is the one of the kernel-core RPM it resolved; before it builds a module image, `nvidia-publish.sh` runs `sign-kernel.sh check-signed` on the downloaded tree: the allow-list, the vermagic, and each module's CMS signature against `keys/modules/athanor-modules.pem`.
- **Runner:** hosted, KVM for `boot`. **Concurrency:** job `publish` in `azoth-nvidia-publish`.
- **Scripts:** `system/kernel-artifacts.sh`, `forge/specs/azoth/nvidia.sh`, `signer/run.sh`, `sign-kernel.sh`, `nvidia-publish.sh`, `boot.sh`, `retention.sh`.
- **Health:** `gh run list --workflow nvidia-kmod.yml --branch iso-v0 --limit 5`.

### CI7 NVIDIA kmod build

- **File:** `nvidia-build.yml`. **Purpose:** compiles the open and legacy NVIDIA modules against a kernel-devel, unsigned.
- **Triggers:** `workflow_call` (CI8 and CI28 job `kmod`, CI6 job `build`). **Inputs:** `devel-artifact`, `devel-digest`, `registry`. **Output:** artifacts `nvidia-<driver>-unsigned`.
- **Secrets, variables:** `GITHUB_TOKEN`. **Environment:** none. **Runner:** hosted. **Concurrency:** caller's.
- **Scripts:** `forge/specs/azoth/nvidia.sh`, `system/kernel-artifacts.sh`.
- **Health:** `gh run list --workflow nvidia-build.yml --branch iso-v0 --limit 5`.

### CI8 Kernel Build

- **File:** `kernel-build.yml`. **Purpose:** the Azoth kernel: lint (CI2), prep, RPM build (or, on a push to `iso-v0`, the promotion of the RPMs the merged pull request's CI28 run built, ADR-0110), boot matrix, NVIDIA module gate, publication of four OCI images, each keyless-signed and attested (the build record; the project-key signature of ADR-0096 is decided and not landed, section 1.3), dispatch of CI1 (doc_kernel_build.md).
- **Triggers:** `pull_request` to `main` only (CP4 removed it for `iso-v0`; `main` has no CI27); push to `main`, `iso-v0` on `forge/specs/azoth/**` and its two workflow files; dispatch (`stage`: `prep`, `build`). Its jobs `inputs`, `build`, `boot` and `kmod` are mirrored in CI28, and `scripts/ci/tests/test_call_kernel.py` fails when the two differ.
- **Outputs:** `azoth`, `azoth-devel`, `azoth-debuginfo` images; artifacts `kernel-<stage>`, `kernel-boot`, `kernel-devel`, `kernel-boot-logs`, `kernel-attestations`, and `kernel-promotion` (the decision `publish` attests) when the push promotes; check `Kernel gate`.
- **Secrets, variables:** `GITHUB_TOKEN`, `KERNEL_REGISTRY`. **Environment:** none.
- **Runner:** `build` self-hosted (`:125`), skipped for PRs from forks (`:124`); the rest hosted. **Concurrency:** `kernel-<ref>`, cancels in progress.
- **Scripts:** `forge/specs/azoth/build.sh`, `boot.sh`, `microvm/boot.sh`, `nvr.sh`, `build-inputs.py`, `publish.sh`, `retention.sh`, `system/kernel-artifacts.sh`, `scripts/ci/build-builder.sh`, `scripts/ci/kernel_promotion.py`, `scripts/ci/kernel_unchanged.py`.
- **Health:** `gh run list --workflow kernel-build.yml --branch iso-v0 --limit 5`.

### CI9 Kernel Bump

- **File:** `kernel-bump.yml`. **Purpose:** bump bot. Group `kernel` moves the kernel pins and opens a `kernel-bump` PR with auto-merge when prep is green, no NVIDIA lock moves and the kernel closes no Fedora security advisory (`doc_pipeline.md`, PL55); group `system` moves the base image pins and opens a `system-bump` PR; every run mirrors the locked NVIDIA RPMs (O7, O8).
- **Triggers:** cron `17 5 * * 1` (both groups) and `17 5 * * 0,2-6` (group `system` only, ADR-0109); dispatch; push of its own file. **Outputs:** PRs; artifacts `bump-pins`, `bump-prep`; image `KERNEL_REGISTRY/athanor-nvidia-rpms`.
- **Secrets, variables:** `BOT_APP_PRIVATE_KEY`, `BOT_APP_CLIENT_ID` (jobs `pr` and `system`: the PRs open with an App token, so that they start checks), `GITHUB_TOKEN` (the alert job also, with `issues: write`), `KERNEL_REGISTRY`. **PL51 alert:** its last job `alert` runs `scripts/ci/ci_alert.py` through `.github/actions/alert`; its output is the `ci-alert` issue of a failed job. **Environment:** `bots` (jobs `pr` and `system`).
- **Runner:** `prep` self-hosted (`:116`), the rest hosted. **Concurrency:** `kernel-bump`, no cancel.
- **Scripts:** `forge/specs/azoth/bump.py`, `build.sh`, `lock.sh`, `nvidia.sh`, `SOURCES/sources.sh`, `nvidia/sources.sh`, `system/nvidia/mirror.sh`, `mirror-locks.sh`, `forge/scripts/bot_merge.py`.
- **Health:** `gh run list --workflow kernel-bump.yml --branch iso-v0 --limit 5`.

### CI10 Kernel Weekly

- **File:** `kernel-weekly.yml`. **Purpose:** reproducibility rebuild of the published kernel (`repro`), optional `-O3` variant, QEMU benchmarks (`bench`). Blocks nothing.
- **Triggers:** cron `23 4 * * 0`; dispatch (`repro`, `bench`, `variant`); push of its own file. **Outputs:** artifacts `repro-report`, `repro-b-rpms`, `kernel-variant`, `bench-results`; on a scheduled run, the `ci-alert` issue of each job that failed or was cancelled, closed by its next success (`alert`, PL51 of doc_pipeline.md).
- **Secrets, variables:** `GITHUB_TOKEN`. **Environment:** none. **Runner:** `repro`, `variant` self-hosted; `bench` hosted with KVM; `alert` hosted, after the other jobs whatever their result, the only job with `issues: write`. **Concurrency:** `kernel-weekly-<ref>`, no cancel.
- **Scripts:** `forge/specs/azoth/repro.py`, `build.sh`, `nvr.sh`, `bench.sh`, `bench-report.py`; `scripts/ci/ci_alert.py` through `.github/actions/alert`.
- **Health:** `gh run list --workflow kernel-weekly.yml --branch iso-v0 --limit 5`.

### CI11 Promote a system image run to stable

- **File:** `promote-stable.yml`. **Purpose:** moves `:stable` of the system images of one build run on the evidence of UD4, by digest, after the signed evidence bundle was copied off GitHub and verified (D23) and after the `release` approval (PL60); the NVIDIA image only with the recorded hardware override (ADR-0106), `-nvidia-legacy` not before 0.9; then publishes the GitHub Release of PL42. No signing key: the bundle is signed keylessly.
- **Jobs:** `plan` (no environment; also chooses the GitHub Release, `system/github-release.sh plan`), `promote` (environment `release`, the one approval of a promotion: `system/promote.sh`, then, as its last step and while `athanor-system:stable` names the build the ISO installs, `system/promote-iso.sh` moves `athanor-iso:stable` to the ISO digest the record names, ADR-0114; a re-run after a failed ISO step finds the plan applied, moves no system image and retries the ISO, ADR-0136), `github-release` (after `promote`: verifies the approved bundle and publishes the Release with its evidence asset, ADR-0131). **Triggers:** dispatch (`run_id`, `hardware_override`, `dwell_hours`: 0 to 24, default 24, the shortened dwell UD5 allows the manual run). **Output:** tags `stable`, `stable-previous`, `stable-<day>`, `promoted-<run_id>`, the ISO's `stable`, artifact `promotion-<run_id>`, the image `athanor-evidence:<run_id>-<promotion run id>` in `EVIDENCE_REGISTRY`, the GitHub Release at the maintainer's `v0.x` tag or at `promoted-<run_id>` with the asset `evidence-<run_id>-<promotion run id>.tar`.
- **Secrets, variables:** `GITHUB_TOKEN`, `REGISTRY_HOST`, `EVIDENCE_REGISTRY`, `EVIDENCE_REGISTRY_USER`, `EVIDENCE_REGISTRY_TOKEN`, `MAINTAINER_TAG_EMAIL`. **Environment:** `release` (job `promote`); `github-release` has none and holds `contents: write` only. **Runner:** hosted. **Concurrency:** `promote-stable`, no cancel.
- **Scripts:** `system/fetch-evidence.sh`, `system/trusted-run.sh`, `scripts/ci/evidence.py`, `scripts/ci/promotion-plan.sh`, `scripts/ci/promotion-record.sh`, `system/evidence-bundle.sh`, `system/github-release.sh`, `system/promote-login.sh`, `system/promote.sh`, `system/promote-iso.sh`, `system/tag-images.sh`.
- **Health:** `gh run list --workflow promote-stable.yml --branch iso-v0 --limit 5`.

### CI12 Acceptance

- **File:** `accept.yml`. **Purpose:** installs the ISO of one build run in a KVM guest, reboots, logs in at the greeter and checks that a session starts, then does it again on OVMF with Secure Boot enforced, the Athanor certificate enrolled through MokManager, passing only when the installed system reports Secure Boot enabled; screenshots; writes the `iso-acceptance` evidence of UD4 for the run's `athanor-system` digest, a pass only when both cases pass. A second job, `upgrade-acceptance` (UD18, ADR-0130), installs the ISO of `:stable` on Secure Boot firmware, upgrades it to the run's `athanor-system` digest served from a registry on the runner, rolls back with `GoBack()`, and writes the `upgrade-acceptance` evidence of UD4.
- **Triggers:** dispatch (`run_id`, the build run). **Output:** artifacts `evidence-<run_id>-iso-acceptance`, `evidence-<run_id>-upgrade-acceptance`, `acceptance-<run_id>-<acceptance run id>` and `upgrade-acceptance-<run_id>-<acceptance run id>`.
- **Secrets, variables:** `GITHUB_TOKEN`, `REGISTRY_HOST`. **Environment:** none. **Runner:** hosted with KVM. **Concurrency:** `accept-<run_id>`, no cancel.
- **Scripts:** `forge/test/iso/run_iso_test.sh`, `fetch_iso.sh`, `serve_candidate.sh`, `screenshots.py`, `scripts/devvm/acceptance/run.sh`, `scripts/ci/install-tools.sh`, `scripts/ci/release_attestation.py`, `forge/scripts/retry.sh`, `system/accept-target.sh`, `system/trusted-run.sh`, `scripts/ci/evidence.py`.
- **Health:** `gh run list --workflow accept.yml --branch iso-v0 --limit 5`.

### CI13 System Image Check

- **File:** `system-image-check.yml`. **Purpose:** PR build of the system images as the pipeline builds them (no key reaches a build), without pushing, plus the package delta against the published image (O7). CI32 merges the bot's `bump/system-*` PRs once it ends.
- **Triggers:** `pull_request` on the image inputs (`system/Containerfile`, `system/nvidia/**`, `system/scripts/**`, `system/keys/**`, `forge/config/packages.json`, ...). **Output:** artifact `kernel-artifacts`.
- **Secrets, variables:** `GITHUB_TOKEN`, `KERNEL_REGISTRY`. **Environment:** none. **Runner:** hosted. **Concurrency:** `system-image-check-<PR>`, cancels in progress.
- **Scripts:** `system/kernel-artifacts.sh`, `tier-digests.sh`, `build-image.sh`, `rechunk-image.sh`, `package-delta.sh`, `nvidia/gate.sh`, `forge/specs/azoth/nvr.sh`, `retry.sh`. The tiers are the signed `latest` ones, or, for a pull request into another branch such as `rebase/*` (ADR-0125), that branch's `branch-<name>` tiers signed by its own runs, trusted as the base of a pull request when a ruleset on that branch requires a code owner's review of pull requests and forbids force pushes (decided by the maintainer on 2026-10-22); the branch's creation is not itself reviewed, and the trust affects only that pull request's check, never the tiers `publish_tiers.sh` reuses or anything pushed to `iso-v0` or `main` (UD44).
- **Health:** `gh run list --workflow system-image-check.yml --branch iso-v0 --limit 5`.

### CI14 Spec Build Check

- **File:** `spec-build-check.yml`. **Purpose:** PR build of changed forge specs in the builder image. CI32 merges the spec bot's PR once the run of CI27 that calls it ends, when every bump keeps its major version.
- **Triggers:** `workflow_call` from CI27 job `specs` only (CP4), part of the run of CI27, not a run of its own; its gate reports as `specs / Spec gate` there; `select_check_specs.py` picks the changed specs (not `azoth`), or all of them when `forge/config/rpmmacros`, the builder or the build scripts change. **Required check:** none of its own; `gate` of CI27 is red when the selected specs did not build.
- **Secrets, variables:** `REGISTRY_HOST`. **Environment:** none. **Runner:** hosted. **Concurrency:** the group of CI27.
- **Scripts:** `forge/scripts/build_changed_specs.sh`, `build_spec.sh`, `run_spec_build.sh`, `fetch_sources.sh`, `retry.sh`.
- **Health:** no run of its own: read the `specs / Spec gate` job of CI27, `gh run list --workflow pr.yml --limit 5`.

### CI15 Shell surfaces

- **File:** `shell-surfaces.yml`. **Purpose:** builds the shell programs in the rig image and runs their surface, AT-SPI and end-to-end tests (doc_shell.md, SH13); its job `control-center` builds the control center (`rig.sh build-control-center`), and its job `no-gtk` builds, lints and tests `athanor-apps`, `athanor-sulphur-client`, `athanor-style` and `athanor-dock` without their `gtk` feature and fails when their tree still names a GTK crate (`rig.sh no-gtk`), then runs the toolkit's GPU tests on llvmpipe (`rig.sh toolkit-gpu`), which fails when no adapter is found or no test ran; its job `toolkit-clipboard` builds the toolkit and runs its text field against `wl-copy` and `wl-paste` under cosmic-comp (`rig.sh toolkit-clipboard`), which fails when the rig image lacks `wl-clipboard`; its job `toolkit-surfaces` builds athanor-sulphur and the toolkit and runs the toolkit's gallery and chooser cases against their goldens under athanor-sulphur (`rig.sh surface toolkit-gallery`, `rig.sh surface toolkit-chooser`), and its layer surfaces, popups and a layer surface's motion on its frame callbacks under headless sway (`rig.sh toolkit-layer`, `rig.sh toolkit-popup`, `rig.sh toolkit-motion`) (maintainer decision, 2026-11-07). The jobs `greeter`, `layout`, `bar`, `dock`, `launcher` and `toolkit-surfaces` compare Orca's speech for a scripted walk of their surface, in English and in Italian, with the transcripts in `forge/test/shell/golden/orca/` (`rig.sh orca <surface> [it]`; the dock's and the launcher's under athanor-sulphur, which those jobs build); `forge/test/shell/tests/test_orca_workflow.py` fails when a transcript has no such step.
- **Triggers:** push to `iso-v0` on the shell crates (among them `system/athanor-controls`, `system/athanor-services` and `forge/specs/athanor-control-center`), the toolkit (`system/athanor-sal`) and athanor-sulphur (`forge/specs/athanor-sulphur`), `forge/test/shell/**` and the Cargo files; `workflow_call` from CI27 job `shell` when `changes.json` selects `shell` (the same paths, kept equal by `scripts/ci/tests/test_pr_workflow.py`); dispatch. **Outputs:** artifacts `shell-rig-<job>`.
- **Secrets, variables:** `GITHUB_TOKEN` (the `compositor` job passes it as `GH_TOKEN` to read the rules of a `rebase/*` base branch; the alert job also, with `issues: write`). **PL51 alert:** its last job `alert` runs only on a push to `iso-v0`, through `.github/actions/alert` with the `GITHUB_TOKEN` and `issues: write` on that job only (`pr.yml`'s `shell` job grants the same as a ceiling to the called workflow); it runs `scripts/ci/ci_alert.py`, and its output is the `ci-alert` issue of a failed job of the push run. **Environment:** none. **Runner:** hosted. **Concurrency:** on a push, `shell-surfaces-<ref>`, cancelling in progress, so a push to `iso-v0` cancels the run of the push before it; any other run, a dispatch or a call from CI27, is alone in `shell-surfaces-<run id>`, apart from CI27's `pr-<PR or ref>` and from the `<workflow>-<ref>` that CI22 takes when CI27 calls it.
- **Scripts:** `forge/test/shell/rig.sh`.
- **Health:** `gh run list --workflow shell-surfaces.yml --branch iso-v0 --limit 5`.

### CI16 Shell layout, two outputs

- **File:** `shell-layout-outputs.yml`. **Purpose:** the six two-output layout cases on vkms in a KVM guest (SH13). Blocks nothing.
- **Triggers:** cron `0 4 * * 1`; dispatch. **Output:** artifact `layout-two-outputs`.
- **Secrets, variables:** `GITHUB_TOKEN` (the alert job only). **PL51 alert:** its last job `alert` runs `scripts/ci/ci_alert.py` through `.github/actions/alert` with the `GITHUB_TOKEN` and `issues: write` on that job only; its output is the `ci-alert` issue of a failed job. **Environment:** none. **Runner:** hosted with KVM. **Concurrency:** none.
- **Scripts:** `forge/test/shell/rig.sh`, `forge/test/shell/kvm/guest.sh`, `forge/scripts/retry.sh`.
- **Health:** `gh run list --workflow shell-layout-outputs.yml --branch iso-v0 --limit 5`.

### CI17 cosmic-comp Bump

- **File:** `cosmic-comp-bump.yml`. **Purpose:** follows Fedora's stable cosmic-comp build and opens a PR, never auto-merged.
- **Triggers:** cron `43 5 * * *`; dispatch; push of its file. **Outputs:** PR, artifact `cosmic-comp-bump`.
- **Secrets, variables:** `BOT_APP_PRIVATE_KEY`, `BOT_APP_CLIENT_ID`, `GITHUB_TOKEN` (the alert job only). **PL51 alert:** its last job `alert` runs `scripts/ci/ci_alert.py` through `.github/actions/alert` with the `GITHUB_TOKEN` and `issues: write` on that job only; its output is the `ci-alert` issue of a failed job. **Environment:** `bots`. **Runner:** hosted. **Concurrency:** `cosmic-comp-bump`, no cancel.
- **Scripts:** `forge/specs/azoth/bump.py`, `open_bump_pr.sh`.
- **Health:** `gh run list --workflow cosmic-comp-bump.yml --branch iso-v0 --limit 5`.

### CI18 cosmic-comp rebase drill

- **File:** `cosmic-comp-rebase.yml`. **Purpose:** tries Athanor's cosmic-comp patches on the newest upstream tag and reports which apply (doc_compositor.md, CO3). Changes nothing.
- **Triggers:** cron `23 5 * * 1`; dispatch. **Output:** artifact `cosmic-comp-rebase`.
- **Secrets, variables:** `GITHUB_TOKEN` (the alert job only). **PL51 alert:** its last job `alert` runs `scripts/ci/ci_alert.py` through `.github/actions/alert` with the `GITHUB_TOKEN` and `issues: write` on that job only; its output is the `ci-alert` issue of a failed job. **Environment:** none. **Runner:** hosted. **Concurrency:** none.
- **Scripts:** `scripts/cosmic-comp-rebase/rebase.py`.
- **Health:** `gh run list --workflow cosmic-comp-rebase.yml --branch iso-v0 --limit 5`.

### CI19 nixpkgs Registry Bump

- **File:** `nix-registry-bump.yml`. **Purpose:** moves the nixpkgs pin of the system flake registry and opens a PR, never auto-merged.
- **Triggers:** cron `17 6 * * 1`; dispatch; push of its file. **Outputs:** PR, artifact `nix-registry-bump`.
- **Secrets, variables:** `BOT_APP_PRIVATE_KEY`, `BOT_APP_CLIENT_ID` (minted after the bump step, so that the step which runs a downloaded archive never sees the token), `GITHUB_TOKEN` (the `bump.py apply` step; the alert job also, with `issues: write`). **PL51 alert:** its last job `alert` runs `scripts/ci/ci_alert.py` through `.github/actions/alert` with the `GITHUB_TOKEN` and `issues: write` on that job only; its output is the `ci-alert` issue of a failed job. **Environment:** `bots`. **Runner:** hosted. **Concurrency:** `nix-registry-bump`, no cancel.
- **Scripts:** `forge/specs/athanor-nix-support/bump.py`, `forge/specs/azoth/open_bump_pr.sh`.
- **Health:** `gh run list --workflow nix-registry-bump.yml --branch iso-v0 --limit 5`.

### CI20 Forge Auto-Update Specs

- **File:** `forge-util-update-specs.yml`. **Purpose:** bumps the watched specs to their latest upstream releases and opens the PR `chore/update-specs-zero-trust`, which CI14 merges.
- **Triggers:** cron `0 2 * * *`; dispatch. **Output:** PR.
- **Secrets, variables:** `BOT_APP_PRIVATE_KEY`, `BOT_APP_CLIENT_ID`, `GITHUB_TOKEN` (the alert job also, with `issues: write`). **PL51 alert:** its last job `alert` runs `scripts/ci/ci_alert.py` through `.github/actions/alert`; its output is the `ci-alert` issue of a failed job. **Environment:** `bots`. **Runner:** hosted. **Concurrency:** `<workflow>-<ref>`, cancels in progress.
- **Scripts:** `forge/scripts/zero_trust_updater.py`.
- **Health:** `gh run list --workflow forge-util-update-specs.yml --branch iso-v0 --limit 5`.

### CI21 Forge GHCR Cleanup

- **File:** `forge-ghcr-cleanup.yml`. **Purpose:** pruning of old container package versions; `azoth*` excluded (O6). Dispatched by hand only until the janitor keeps the tier digests that kept system images name (#1275); then weekly.
- **Triggers:** dispatch only, until #1275 (then weekly, cron `0 0 * * 0`). **Output:** deleted package versions.
- **Secrets, variables:** `FORGE_PAT`, `REGISTRY_HOST`. **Environment:** none.
- **Runner:** hosted, with the `gh`, `jq` and `skopeo` of the hosted image and no job container (issue #1205). **Concurrency:** `<workflow>-<ref>`, cancels in progress.
- **Scripts:** `forge/scripts/clean_ghcr.sh`.
- **Health:** `gh run list --workflow forge-ghcr-cleanup.yml --branch iso-v0 --limit 5`.

### CI22 Rust Security & FFI Audit

- **File:** `rust-security-audit.yml`. **Purpose:** clippy over the root workspace and the advisory check of cargo-deny over its lockfile, and `cargo audit --deny yanked` over the vendored lockfiles of `scripts/ci/audited-lockfiles.txt`, which cargo-deny cannot read (no workspace). Licences, bans and sources of the same `deny.toml` policy run in the pull request gate (CI27, `just check-deny`), so there is one policy and no check runs twice; the frozen shell workspace left the tree with ADR-0073 wave 1. There is no cargo-vet, Kani or eBPF job (ADR-0075).
- **Triggers:** `workflow_call` from CI27, whose `rust_audit` job calls it when `changes.json` selects `rust_audit`, and daily from CI29, whose `rust-advisories` job calls it because the advisory database changes without a commit. A push to `iso-v0` runs it only when it touches the same paths, because two pull requests green on their own can merge into a red `iso-v0`; its `paths:` filter repeats the `rust_audit` area (`scripts/ci/tests/test_pr_workflow.py`). **Outputs:** artifact `security-audit-logs`.
- **Secrets, variables:** `REGISTRY_HOST`, `BUILDER_STABLE_TAG`. **Environment:** none. **Runner:** hosted; the audit runs under podman in the `athanor-builder` image, not as a job container, pulled by the digest of `:latest` (or `BUILDER_STABLE_TAG`) that `forge/scripts/resolve_builder_image.sh` verifies signed by a trusted run of CI3 (issue #1205); an unsigned builder fails the job. **Concurrency:** `<workflow>-<ref>`, cancels in progress; called from CI27, the workflow and the ref are CI27's, a group apart from CI27's own `pr-<PR or ref>`; called from CI29, the group is `Maintenance-refs/heads/iso-v0`.
- **Scripts:** `scripts/ci/security-audit.sh`, `scripts/ci/audited-lockfiles.txt`, `forge/scripts/resolve_builder_image.sh`.
- **Health:** `gh run list --workflow rust-security-audit.yml --branch iso-v0 --limit 5` for the push runs; the daily runs are CI29's `rust-advisories` job.

### CI23 Rust Security & Buffer Overflow Fuzzing (retired)

- **File:** none; the workflow was deleted. Its targets, `tests/fuzz`, were removed in `0c4e012f` (2026-08-14), and every run after 2026-08-16 failed. Fuzzing returned as CI30 (`fuzz.yml`) with real targets.

### CI24 Athanor Nix Vanguard

- **File:** none; the workflow was deleted, as section 3.5 of [doc_pipeline.md](doc_pipeline.md) decides: its triggers named only `main`, a branch without a release role, and `just check` covers the flake. It entered the flake dev shell and built `.#just-hermetic`, and it set no token permissions (CodeQL `actions/missing-workflow-permissions`).

### CI25 Azoth signer image

- **File:** `azoth-signer.yml`. **Purpose:** builds and publishes `azoth-signer`, the toolchain image the kernel sign job runs (CI1 `nvidia-kmod-sign`; `forge/specs/azoth/signer/`), from the Fedora digest and the locked RPMs; reuses a tag that exists only when this workflow signed its digest on `iso-v0` or `main`, and fails otherwise.
- **Triggers:** push to `main` or `iso-v0` on specific files only: `forge/specs/azoth/signer/Containerfile`, `toolchain.lock` and `publish.sh`, `forge/specs/azoth/lock.sh`, `forge/specs/azoth/sign-kernel.sh` and its own workflow file; dispatch. The job runs on `iso-v0` and `main` only, whatever the trigger. **Outputs:** `azoth-signer:<inputs hash>`, keyless-signed; the digest to commit, in the step summary.
- **Secrets, variables:** `GITHUB_TOKEN`, `KERNEL_REGISTRY`. **Environment:** none. **Runner:** hosted. **Concurrency:** job group `azoth-signer-publish`, never cancelled.
- **Scripts:** `forge/specs/azoth/signer/publish.sh`, `lock.sh`, `forge/scripts/retry.sh`.
- **Health:** `gh run list --workflow azoth-signer.yml --branch iso-v0 --limit 5`.

### CI26 Call NVIDIA kmod prepare

- **File:** `call-nvidia-kmod-prepare.yml`. **Purpose:** the key-less first step of the CI6 cycle: `artifacts` resolves the kernel of the pins and the module tags (`system/kernel-artifacts.sh resolve`) and, unless the modules are missing, ends the cycle with a notice; `build` calls CI7; `prepare` builds the MOK-signed negative sample of the boot job.
- **Triggers:** `workflow_call` (CI1 job `nvidia-kmod`). **Input:** `kernel_digest`. **Outputs:** `state` (the sign job runs only on `modules-missing`), `kernel_digest`; artifacts `nvidia-kernel-artifacts`, `nvidia-<driver>-unsigned` (CI7), `nvidia-mok-signed`, `nvidia-mokca-signed`, `nvidia-mokleaf-signed`.
- **Secrets, variables:** `GITHUB_TOKEN`, `KERNEL_REGISTRY`. **Environment:** none. **Runner:** hosted. **Concurrency:** caller's.
- **Scripts:** `system/kernel-artifacts.sh`, `forge/specs/azoth/signer/run.sh`.
- **Health:** `gh run list --workflow call-nvidia-kmod-prepare.yml --branch iso-v0 --limit 5`.

### CI27 Pull Request

- **File:** `pr.yml`. **Purpose:** the pull request gate (doc_pipeline.md section 3, PL3; ADR-0075): change detection, `just check`, the build checks the change selects, and `gate`, the one aggregate check.
- **Triggers:** every `pull_request` and `merge_group`, with no path filter. **Outputs:** artifact `changes` (`changes.json`: `kernel`, `specs`, `shell`, `rust_audit`, `docs_only`, from `git diff -z`, so any path name matches; on `merge_group` the builds `kernel` and `shell` are never selected and `specs` is, doc_pipeline.md PL44, ADR-0146); check `gate`.
- **Jobs:** `changes` (`scripts/ci/changes.py`), `check-static`, `check-system`, `check-other` and `check-rust`, which run in parallel on every change, each after `scripts/ci/install-tools.sh` (`check-static`: `just check-static <base>`, lint with actionlint and ruff, cargo-machete, every `verify.py` check, Semgrep, kernel profile, Calmo, `forge/test/iso`; `check-system`: `just check-unit system`, `system/tests`; `check-other`: `just check-unit other`, every other Python test directory; `check-rust`: `just check-rust`, `cargo test` over the root workspace and LN3's translation check (`rig.sh translations`) in the build stage of the shell rig, then `just check-deny`, `cargo deny check licenses bans sources` with the `deny.toml` policy), `kernel` (CI28, when the kernel is selected), `specs` (CI14, when the specs are selected), `shell` (CI15, when the shell is selected), `rust_audit` (CI22, when a Rust source, a Cargo manifest or lockfile, a toolchain or clippy file, `deny.toml`, the builder or the audit itself changes), `gate` (`scripts/ci/gate.py`: needs every other job, runs always, red when a job failed or was cancelled or a selected area did not run). The image is still checked by CI13; its area joins `changes.json` with its job (doc_pipeline.md blocks PB11, PB12). `check-deny` covers the root workspace only: the recovery kiosk and the attestation crate are excluded from it yet inherit its `[workspace.dependencies]`, so cargo cannot resolve them alone (*amended on 2026-11-28, proposed, to be approved by the maintainer with the pull request that records it; #1605: the recovery kiosk is deleted, so this no longer applies to it*). A change to `Cargo.toml` or `Cargo.lock` is compiled and tested by `check-rust` and selects `rust_audit`, and `shell` unless the root `Cargo.toml` only adds workspace members and the root `Cargo.lock` only adds packages of the workspace (no `source`). The wall time of the gate is the longest part, `check-rust`, about 11 minutes; the others take 2 to 4 minutes.
- *Amended on 2026-12-04 ([ADR-0153](../decisions/0153-fedora-base-image-release-checksum.md))* *(proposed, to be approved by the maintainer with the pull request that records it)*: the job `check-anchor` runs on every change, beside the other `check-*` jobs and needed by `gate`: when the change touches a Containerfile, a Dockerfile or `forge/specs/azoth/keys/upstream/`, `forge/specs/azoth/bump.py anchor --changed <base>` reads every Containerfile and Dockerfile of the tree, with line continuations joined and `ARG` defaults substituted, and fails when a `FROM`, `COPY --from` or `RUN --mount` reference to a release-anchored image does not pin the digest its anchor verifies to, names `fedora` or `fedora-minimal` under another registry, or leaves the image's name to a variable with no default; a `FROM` that is exactly one variable with no default, `${VAR}` or `$VAR`, names an image the build script gives and is accepted (maintainer's decision of 2026-12-04), while a variable inside a name, or one whose default names an image, is still checked. Limit kept: a `--build-arg` overrides a `FROM` variable, default or none, and no check reads what a build script passes: `system/build-image.sh` passes `SYSTEM_IMAGE`, the image ID of the `system` stage it built; `forge/test/shell/rig.sh` passes `RIG_BASE`, the published rig at the digest of `rig-image.digest`; `scripts/devvm/acceptance/images.sh` passes `BASE`, the system image under test.
- **Secrets, variables:** none of its own; CI28 reads `KERNEL_REGISTRY`, CI14 `REGISTRY_HOST`, CI22 `REGISTRY_HOST` and `BUILDER_STABLE_TAG`. **Environment:** none. **Runner:** hosted; CI28's `build` self-hosted. **Concurrency:** `pr-<PR or ref>`, cancels in progress.
- **Scripts:** `scripts/ci/changes.py`, `scripts/ci/gate.py`, `scripts/ci/install-tools.sh`, the `check`, `check-static`, `check-semgrep`, `check-unit`, `check-rust` and `check-deny` recipes of the `Justfile`, `forge/test/shell/rig.sh`.
- **Inputs not pinned yet:** `check-rust` runs cargo in the rig's build stage. Once `forge/test/shell/build-image.digest` is committed, it pulls the full reference that file holds (`<registry>/athanor-shell-rig-build@sha256:...`, as pushed) and resolves no package. Until then it builds the stage on every pull request with `dnf5 install` against the live Fedora mirrors, so a mirror outage or a new `rustc` or `-devel` package can turn `gate` red on a pull request that did not change it. **[M]** to close it: run `forge/test/shell/rig.sh publish-build-image` with a registry login, make the `athanor-shell-rig-build` package public, and commit the reference it writes to `build-image.ref`; CI30 does all of it. Fedora inputs in general get a lockfile and a bump bot later (PLAT-N10).
- **Health:** `gh run list --workflow pr.yml --branch iso-v0 --limit 5`.

### CI28 Reusable Kernel Check

- **File:** `call-kernel.yml`. **Purpose:** the check part of CI8 for CI27: inputs (reuse), build, boot matrix, NVIDIA modules (CI7), and a `Kernel verdict` job with the rule of `Kernel gate` without the lint. It publishes and signs nothing. A pull request whose kernel is not published, and whose kernel inputs (`build-inputs.py`) and boot and kmod inputs equal its base's, skips build, boot matrix and NVIDIA modules, and the verdict passes: the push build of the base builds and publishes that kernel (`scripts/ci/kernel_unchanged.py`; a failure to compare means build).
- **Triggers:** `workflow_call` from CI27 job `kernel`. **Inputs:** `stage` (default `build`). **Outputs:** artifacts `kernel-<stage>`, `kernel-boot`, `kernel-devel`, `kernel-boot-logs`.
- **Secrets, variables:** `GITHUB_TOKEN`, `KERNEL_REGISTRY`. **Environment:** none. **Runner:** `build` self-hosted, skipped for PRs from forks; the rest hosted. **Concurrency:** caller's.
- **Scripts:** as CI8, without `publish.sh` and `retention.sh`. Its jobs mirror CI8's until CI8 calls it (doc_pipeline.md block PB12).
- **Health:** `gh run list --workflow call-kernel.yml --branch iso-v0 --limit 5`.

### CI29 Maintenance

- **File:** `maintenance.yml`. **Purpose:** the scheduled maintenance of doc_pipeline.md section 3.1; today the daily settings drift check (PL52): `ghsettings.py diff` compares `.github/settings/*.json` with the live repository and fails on a drift (`docs/operations/github-settings.md` section 9); the daily check of the evidence copies off GitHub (#401, ADR-0106 item 4): `system/check_evidence_copies.py` lists every promotion, a run of CI11 whose `promote` job succeeded with a successful deployment in the environment `release` (a successful deployment there of any other job than `promote` and `iso`, of one that did not succeed, or whose log names no job of this repository fails, and so do a run with an `iso` deployment and no `promote` one, and finding no promotion), and fails, naming the promotion run, when its copy `athanor-evidence:<build run>-<promotion run>` is missing from `EVIDENCE_REGISTRY`, when the copy does not pass `evidence-bundle.sh verify-dir` against the `promotion.json` of its bundle on the GitHub Release (only the two promotions made before the Releases, named in the script, are verified against the copy's own signed plan; any other promotion with no bundle on a Release fails), or when its signed plan names another build run or promotion run. A registry, bundle or API that cannot be read fails the check; a deployment, promotion or copy that cannot be read is reported and the others are still checked; and the check that `:stable` was promoted (#405, PL54): `stable_promotions.py` reads `:stable`, `:stable-previous` and every `:stable-<day>` of each system image and fails, naming the digest, unless they follow the promotion records: a record is the `promotion.json` of a signed bundle in `athanor-evidence` whose promote job succeeded in the environment `release`. `:stable` must be the digest of the image's newest record (by promotion run), `:stable-previous` that record's `previous_stable` (itself the digest of an earlier record; a first record has none, and then the tag must not exist), the record's `:stable-<day>` must exist, and every dated tag must equal the last record of its day (a tag whose day has no record, is no date or lies in the future fails). An image with no record fails on any of these tags. A registry, bundle or API that cannot be read fails the check; and the daily rescan of the Rust advisories: the `rust-advisories` job calls CI22 over the three lockfiles, so an advisory or a yanked crate published against a lockfile nobody touched is found on the day, not by the next pull request; and the weekly CodeQL scan (PL28, PB8): the `codeql` job, a matrix over `rust`, `python` and `actions` with `build-mode: none`, uploads its results to the code scanning alerts of the repository, with `contents: read` and `security-events: write` only; it runs on the Monday cron and on dispatch, and the daily jobs skip the Monday run; and the weekly mutation test (PL28): the `mutants` job, a matrix with one job per crate (`athanor-sal` in eight shards) that runs `scripts/ci/mutants.sh` (cargo-mutants, installed with `ATHANOR_INSTALL_MUTANTS=1`) in the shell rig and uploads the missed, caught, timed-out and unviable mutants as an artifact, with `contents: read` only; it fails only when the run itself fails, not when mutants survive, and runs on the Monday cron and on dispatch. On a scheduled run the `alert` job, after every job but `mutants` whatever its result, and the `alert-mutants` job, after `mutants`, open, update or close each job's `ci-alert` issue (PL51).
- **Triggers:** cron `23 5 * * *` (daily jobs) and `23 6 * * 1` (CodeQL and the mutants); dispatch. **Outputs:** one line per drift in the log; in the `evidence-copies` job, one line per promotion whose copy verifies and one per copy that is missing or does not verify; in the `stable-promotions` job, one line per image whose tags follow the records and one line per tag that does not, naming its digest; CI22's artifact `security-audit-logs`; on a scheduled run, the `ci-alert` issue of each job that failed or was cancelled.
- **Secrets, variables:** `SETTINGS_APP_PRIVATE_KEY`, `SETTINGS_APP_CLIENT_ID`: a token of the settings GitHub App for this repository. It is not narrowed: it inherits the App's read-only permissions, because the token action cannot request the Variables permission by name (#330); the merge settings are read through GraphQL (`docs/operations/github-settings.md` section 9). `evidence-copies` holds no secret: `GITHUB_TOKEN` with `contents`, `actions` and `deployments` read, and the variable `EVIDENCE_REGISTRY`, whose repository it reads anonymously. `stable-promotions` holds no secret either, with the same permissions and the variables `REGISTRY_HOST` and `EVIDENCE_REGISTRY`. `rust-advisories` holds `contents: read` and CI22's variables; `alert` and `alert-mutants`, the only jobs with `issues: write`, hold `GITHUB_TOKEN`; `alert-mutants` does for the `mutants` job what `alert` does for the others, in a job of its own so that the alert does not wait for hours of mutation testing. **Environment:** none. **Runner:** hosted. **Concurrency:** none at workflow level; the `rust-advisories` job takes CI22's group, which cancels in progress.
- **Scripts:** `scripts/github-settings/ghsettings.py`, `system/check_evidence_copies.py`, `scripts/ci/stable_promotions.py`, CI22's `scripts/ci/security-audit.sh`, `scripts/ci/ci_alert.py`.
- **Health:** `gh run list --workflow maintenance.yml --branch iso-v0 --limit 5`.

### CI30 Publish the shell rig build image

- **File:** `publish-rig-build-image.yml`. **Purpose:** builds the build stage of the shell rig, pushes `athanor-shell-rig-build`, pulls it back by digest, checks that it can be pulled anonymously and opens the PR that commits the full reference (`<registry>/athanor-shell-rig-build@sha256:...`, the registry lowercased by `rig.sh`) as `forge/test/shell/build-image.digest`, so that `rig.sh` (CI15, CI27) pulls the stage instead of building it. The maintainer runs it when the build stage changes and makes the package public the first time: the first run fails at the step `Pull the reference anonymously` of job `pin` ("make the package athanor-shell-rig-build public, then re-run the failed jobs") until then. It refuses to run from a tag.
- **Triggers:** dispatch only. **Outputs:** artifact `rig-build-image-ref`, PR labelled `rig-build-image` (never auto-merged; a still-open PR of another digest fails the run naming it).
- **Secrets, variables:** `GITHUB_TOKEN` (job `publish`, `packages: write`), `BOT_APP_PRIVATE_KEY`, `BOT_APP_CLIENT_ID` (job `pin` only), `KERNEL_REGISTRY`. **Environment:** `bots` (job `pin`). **Runner:** hosted. **Concurrency:** `publish-rig-build-image`, no cancel.
- **Scripts:** `forge/test/shell/rig.sh publish-build-image`, `forge/test/shell/check_public.sh`, `forge/test/shell/pin_build_image.py`, `forge/specs/azoth/open_bump_pr.sh`.

### CI31 Fuzz

- **File:** `fuzz.yml`. **Purpose:** cargo-fuzz over the parsers that read untrusted input: `sigobj::claims`, `parse_status` and `parse_local` of athanor-update; the tray, dbusmenu, notification and PNG readers of the bar; the hints, image and icon readers of shelld; the shortcuts reader of the compositor client (amended 2026-10-17 by maintainer decision, #518: its theme reader left with the COSMIC theme files, which the shell no longer reads); the layout document and favourites files; the trust-state file. Each target runs `FUZZ_SECONDS` (default 240) on a copy of its committed corpus merged with the corpus earlier runs grew. `fuzz.sh` refuses a `FUZZ_SECONDS` that is not a positive integer, or one that makes the targets plus 30 minutes of builds exceed the 150-minute job timeout (at most 514 s with 14 targets).
- **Triggers:** cron `41 3 * * 0`; dispatch with the input `seconds`. **Outputs:** artifact `fuzz`, kept 7 days: `artifacts/<target>/` (the crashing inputs) and `logs/<target>.log`; and the grown corpus, saved with `actions/cache` under `fuzz-corpus-<run id>` and restored from the newest earlier entry (a run with a crash does not save, so the corpus of the last green run stays). The job is red when a target crashed; every target runs either way. The repository is public: the crash artifact is readable by anyone with read access until it expires, so a red run is fixed promptly, and the input moves to `fuzz/corpus/<target>/` with the fix.
- **Secrets, variables:** `GITHUB_TOKEN` (the alert job only). **PL51 alert:** its last job `alert` runs `scripts/ci/ci_alert.py` through `.github/actions/alert` with the `GITHUB_TOKEN` and `issues: write` on that job only; its output is the `ci-alert` issue of a failed job. **Environment:** none. **Runner:** hosted, `ubuntu-24.04`; the work runs in the build stage of the shell rig (the image that has the glib, Wayland and compositor libraries the fuzz entries link), with a nightly compiler pinned by date and cargo-fuzz pinned by version in `scripts/ci/fuzz-container.sh`. **Concurrency:** one run, never cancelled.
- **Scripts:** `scripts/ci/fuzz.sh`, `scripts/ci/fuzz-container.sh`, `forge/test/shell/rig.sh`.
- **Layout:** `fuzz/` is a cargo-fuzz project with its own workspace and lock file, excluded from the root workspace so that the gate needs no nightly. Its targets call `system/athanor-fuzz-entries`, a root-workspace crate on stable; its test `replay` feeds `fuzz/corpus/<target>/` through the same entry points, so `cargo test --workspace` in CI27 replays the corpus. A crash found here is committed to the corpus with its fix and stays a regression test.
- **Health:** `gh run list --workflow fuzz.yml --branch iso-v0 --limit 5`.

### CI32 Bot Merge

- **File:** `bot-merge.yml`. **Purpose:** merges the spec bot's pull request (branch `chore/update-specs-zero-trust`, from CI20) when CI27, which runs CI14, ends on it, and the system bump bot's (branch `bump/system-*`, from CI9) when CI13 ends on it, at the head the run checked and once the required checks pass. A pull request of another shape or a run that is not green is left for a person (`forge/scripts/bot_merge.py`).
- **Triggers:** `workflow_run` `completed` of `Pull Request` (CI27, for the spec bot, which also needs the `specs / Spec gate` job of that pull request's newest CI27 run green) and `System Image Check`, for `pull_request` runs of a branch of this repository only. The trigger's `branches:` filter, `chore/update-specs-zero-trust` and `bump/system-**`, starts no run for any other head branch; it is a pre-filter, and the job's `if:` and `bot_merge.py` still check the branch (`scripts/ci/tests/test_bot_merge_workflow.py` keeps the filter equal to `BRANCH` of `bot_merge.py`). The pull request is `workflow_run.pull_requests[0]`, the head `workflow_run.head_sha`; a run with no pull request fails the job. A `workflow_run` workflow runs the default branch's file, so the key of the `bots` environment is reachable only from a workflow file on `iso-v0` or `main`, never from one a pull request edits. **Outputs:** the merge, a summary.
- **Secrets, variables:** `BOT_APP_PRIVATE_KEY`, `BOT_APP_CLIENT_ID` (a merge made with an App token triggers the push workflows), `GITHUB_TOKEN` (read-only: the pull request, the runs). **Environment:** `bots`. **Runner:** hosted. **Concurrency:** none; the job waits up to 90 minutes for the required checks.
- **Scripts:** `forge/scripts/bot_merge.py`.
- **Health:** `gh run list --workflow bot-merge.yml --branch iso-v0 --limit 5`.

### CI33 Release

- **File:** `release.yml`. **Purpose:** releases one build of `iso-v0` to `:latest` (doc_pipeline.md section 4.10, PL54 to PL59): checks the build's `release-request` against the API's record of the run and the order of `:latest`, signs the images and the kernel artefacts with the project key, verifies them as a machine does, moves `:latest`, and dispatches CI12. Every job fails on a ref other than `refs/heads/iso-v0`.
- **Jobs:** `candidate`, `sign-images` (environment `signing`, the alias of `signing-images` during the image key rotation), `verify-images`, `tag-latest`, `request-acceptance`. **Triggers:** dispatch (`build_run_id`) by CI1's `request-release` on `iso-v0`, or by the maintainer to release a build again. The summary of `candidate` names the account that dispatched the run, so a hand dispatch shows who released the build again. **Outputs:** artifacts `release-candidate` and `evidence-<build_run_id>-signature`, the tag `latest` of the system images, a run of CI12.
- **Secrets, variables:** `GITHUB_TOKEN`, `COSIGN_PRIVATE_KEY`, `COSIGN_PASSWORD`, `KERNEL_REGISTRY`. **Environment:** `signing` (job `sign-images`). **Runner:** hosted. **Concurrency:** `Release`, one run at a time and a running release never cancelled (PL57); GitHub keeps only the newest waiting run.
- **Scripts:** `scripts/ci/release_candidate.py`, `scripts/ci/schema.py`, `system/trusted-run.sh`, `system/sign-images.sh`, `system/verify-images.sh`, `system/kernel-artifacts.sh`, `system/tag-images.sh`.
- **Health:** `gh run list --workflow release.yml --branch iso-v0 --limit 5`.

### CI34 Smithay Bump

- **File:** `smithay-bump.yml`. **Purpose:** moves Sulphur's Smithay pin to the head of Smithay's master, which publishes no release, and opens a PR, never auto-merged; one at a time, so while a PR with the label `smithay-bump` is open the run opens nothing (maintainer decision of 2026-11-11).
- **Triggers:** cron `17 6 * * 1`; dispatch; push of its file. **Outputs:** PR, artifact `smithay-bump`.
- **Secrets, variables:** `BOT_APP_PRIVATE_KEY`, `BOT_APP_CLIENT_ID`, `GITHUB_TOKEN` (the alert job only). **PL51 alert:** its last job `alert` runs `scripts/ci/ci_alert.py` through `.github/actions/alert` with the `GITHUB_TOKEN` and `issues: write` on that job only; its output is the `ci-alert` issue of a failed job. **Environment:** `bots`. **Runner:** hosted. **Concurrency:** `smithay-bump`, no cancel.
- **Scripts:** `scripts/bump/smithay.sh`, `forge/specs/azoth/open_bump_pr.sh`.
- **Health:** `gh run list --workflow smithay-bump.yml --branch iso-v0 --limit 5`.

### CI35 Dependabot Cargo Locks

- **File:** `dependabot-cargo-locks.yml`. **Purpose:** syncs sub-workspace `Cargo.lock` files (`fuzz/` and `system/athanor-sal/gallery/`) with the root `Cargo.lock` on failed `Pull Request` runs of `dependabot/cargo/**` branches so `verify.py lock-versions` passes (#1719).
- **Triggers:** `workflow_run` `completed` of `Pull Request` (CI27), filtered to `dependabot/cargo/**` branches of this repository when `conclusion == 'failure'`. **Outputs:** commit pushed to the pull request branch, triggering a fresh CI27 run.
- **Secrets, variables:** `BOT_APP_PRIVATE_KEY`, `BOT_APP_CLIENT_ID` (pushing with an App token triggers `Pull Request` on the updated branch). **Environment:** `bots`. **Runner:** hosted. **Concurrency:** `dependabot-cargo-locks-<head_branch>`, no cancel.
- **Scripts:** `scripts/ci/sync_cargo_locks.py`.
- **Health:** `gh run list --workflow dependabot-cargo-locks.yml --branch iso-v0 --limit 5`.

## 3. Known broken workflows

| Id | Workflow | Cause | Evidence |
|---|---|---|---|
| CB1 | CI22 | **Closed.** CI22 now runs the audit in the builder image under podman, not as a job container, so the runner's `node24` no longer loads inside the image (CI22), and `flake.nix` carries `/lib/x86_64-linux-gnu` in `LD_LIBRARY_PATH`. Section 3.5 of [doc_pipeline.md](doc_pipeline.md) deletes `rust-security-audit.yml`: `cargo deny` runs in `just check` (ADR-0075) and the daily rescan moves to `maintenance.yml`. The cause as found: every job runs in the Nix `athanor-builder` container, where the runner's `node24` cannot load `libstdc++.so.6`, so `actions/checkout` and every JavaScript action fail. The nixpkgs `ld.so` of the image searched neither `/lib/x86_64-linux-gnu` nor `/usr/lib64`, where `builder-fhs-compat` links `libstdc++.so.6`, and `LD_LIBRARY_PATH` did not name them. Fixed in `flake.nix` by adding `/lib/x86_64-linux-gnu` to `LD_LIBRARY_PATH`; it takes effect when the builder image is rebuilt. | Run 37436972597 (2026-10-06): `/__e/node24/bin/node: error while loading shared libraries: libstdc++.so.6`. Runs 33735152030, 33735141194, 33735127883, 33735106788 (2026-09-03) failed. Last success 31723735366 (2026-08-13). |
| CB2 | CI21 | Open until a run passes. The job ran in the `athanor-builder` container, CB1's cause; it now runs on the runner, with the runner's skopeo, gh and jq (#1205), and no run has proved it yet. Its schedule is removed until it keeps the tier digests that kept system images name: that is CP1's disabled state, and #1275 is its issue. A run by hand would delete those digests too, so nobody dispatches it before #1275. The rewritten `forge/scripts/clean_ghcr.sh` has never pruned in CI. The job has a 10-minute limit (`forge-ghcr-cleanup.yml:26`) against a backlog nobody has measured since. | Run 37173567085 (2026-10-04): same `libstdc++.so.6` error. Every run since 31918663684 (2026-08-16) failed; last success 31590170415 (2026-08-12). |
| CB3 | CI23 | Retired. The workflow ran in the same container as CB1 and its targets, `tests/fuzz`, were deleted in `0c4e012f` (2026-08-14); every run after 2026-08-16 failed (the last 30) and it was removed. | Last success 31924793226 (2026-08-16). |
| CB4 | CI24 | Deleted by section 3.5 of [doc_pipeline.md](doc_pipeline.md) (its triggers name a branch without a release role, and `just check` covers the flake). As found: green, but not reproducible: `cachix/install-nix-action@v25` is a tag, not a commit (the workflow's line 19); `nixos-unstable` floats (line 21). It builds `pkgs.just` (`flake.nix:127`), nothing of Athanor, and runs only for `main` (lines 5 and 7). | Runs 37436972430, 33735156990, 33735143255, 33735130648, 33735112511 success. |

- **CP1** _(Decided 2026-10-08, [ADR-0098](../decisions/0098-update-delivery-ci-operations-batch-4.md))_: a workflow that section 3.5 of [doc_pipeline.md](doc_pipeline.md) keeps is either green or disabled with an open issue that names the cause, disabled with `gh workflow disable` until it is fixed. The rule does not apply to a workflow that section 3.5 deletes: CB1 is closed and CB4 goes with its deletion. CB2, `forge-ghcr-cleanup.yml`, is merged into `maintenance.yml` as the weekly janitor, so its repair belongs to that block (PB9) and the rule applies to `maintenance.yml`.

## 4. Self-hosted runner

One runner is registered (`athanor-vm-<timestamp>`, labels `self-hosted`, `Linux`, `X64`, online on 2026-10-06 per `gh api repos/ars-regia/athanor/actions/runners`). It runs each job in an ephemeral KVM guest; [scripts/runner/README.md](../../scripts/runner/README.md) owns its design and installation.

| Job | Why self-hosted |
|---|---|
| CI8 `build` (`kernel-build.yml:198`) | the kernel RPM build takes about an hour |
| CI9 `prep` (`kernel-bump.yml:116`) | `build.sh --stage prep` of the new pins, in the same builder |
| CI10 `repro`, `variant` (`kernel-weekly.yml:54,128`) | full kernel rebuilds |

CI8 runs on every PR; its `build` job is skipped for PRs from forks (`kernel-build.yml:202`), so outside code never reaches the runner through it.

## 5. Secrets, variables and environments

Every name below is described in the secrets inventory, `docs/operations/secrets.md`. Where each is defined is read from the settings export, `.github/settings/actions.json` and `environments.json` (names only).

| Name | Kind | Defined in | Used by |
|---|---|---|---|
| `GITHUB_TOKEN` | automatic token | GitHub | CI1, CI3-CI9, CI10-CI13, CI20, CI25, CI26, CI30, CI32 |
| `KERNEL_BUMP_TOKEN` | secret (PAT), retired 2026-10-09 and replaced by `BOT_APP_PRIVATE_KEY`; the rename to `BOT_PR_TOKEN` of [ADR-0098](../decisions/0098-update-delivery-ci-operations-batch-4.md) is void | repository | none |
| `SPECS_UPDATE_TOKEN` | secret (PAT), retired 2026-10-09 and replaced by `BOT_APP_PRIVATE_KEY` | repository | none |
| `BOT_APP_PRIVATE_KEY` | secret (private key of the bots GitHub App) | environment `bots` | CI9, CI17, CI19, CI20, CI30, CI32, CI34, CI35 |
| `BOT_APP_CLIENT_ID` | variable, no default | environment `bots` | CI9, CI17, CI19, CI20, CI30, CI32, CI34, CI35 |
| `FORGE_PAT` | secret (PAT, delete:packages) | repository | CI21 |
| `SECUREBOOT_SIGNING_KEY` | secret | environments `signing-kernel` and `signing` | CI1 |
| `COSIGN_PRIVATE_KEY`, `COSIGN_PASSWORD` | secret | environments `signing-images` and `signing` | CI1 |
| `MODULE_SIGNING_KEY` | secret | environments `signing-kernel` and `signing` | CI1 |
| `REGISTRY_HOST` | variable, default `ghcr.io` | not set | CI1, CI3, CI4, CI11, CI12, CI14, CI21, CI22 |
| `KERNEL_REGISTRY` | variable, default `ghcr.io/<owner>` | not set | CI1, CI6, CI8, CI9, CI13, CI25, CI26, CI28, CI30 |
| `BUILDER_STABLE_TAG` | variable, default `latest` | not set | CI22 |
| `SETTINGS_APP_PRIVATE_KEY` | secret (GitHub App key, read-only App) | repository | CI29 |
| `SETTINGS_APP_CLIENT_ID` | variable, no default | repository | CI29 |
| `EVIDENCE_REGISTRY`, `EVIDENCE_REGISTRY_USER` | variable, no default: unset, promotion fails closed (ADR-0106 item 4) | repository, set by the maintainer on 2026-10-11 | CI11, CI29 (`EVIDENCE_REGISTRY` only) |
| `EVIDENCE_REGISTRY_TOKEN` | secret (push credential of `EVIDENCE_REGISTRY`) | repository, set by the maintainer on 2026-10-11; repository-wide because the `plan` job, which has no environment, publishes the bundle | CI11 |
| `MAINTAINER_TAG_EMAIL` | variable, no default: unset, the promotion of a commit carrying a `v*` tag fails closed (ADR-0131 decision 3) | repository, set by the maintainer | CI11 |

Environments (`gh api repos/ars-regia/athanor/environments`):

| Environment | Protection | Used by |
|---|---|---|
| `signing-kernel` | required reviewer `hr-mes`, no administrator bypass; branches `iso-v0`, `main`, both protected | CI1 (`nvidia-kmod-sign`) |
| `signing-images` | as `signing-kernel`; without the required reviewer once `sign-images` is in it at the end of the image key rotation, 1.0 included (ADR-0098 item 6, ADR-0104 item 8) | CI33 (`sign-images`, as `signing` during the image key rotation); `verify.py workflows` refuses it in any other workflow (PL56) |
| `signing` | required reviewer `hr-mes`, no administrator bypass; branches `iso-v0`, `main`; the alias of `signing-images` and `signing-kernel` during the image key rotation (`docs/operations/secrets.md` section 4.1) | CI33 (`sign-images`); `main`'s own copy of CI1 for a hand release of `main` |
| `release` | required reviewer `hr-mes`, no administrator bypass; branches `iso-v0`, `main`; no secret | CI11 (`promote`, one approval per promotion and per re-run, ADR-0136), so only a promotion asks for it, and the image signing does not wait for it ([ADR-0104](../decisions/0104-release-workflow-and-stable-gate.md), amending [ADR-0103](../decisions/0103-audit-5-decisions.md) D2, D25) |

## 6. Proposals

- **CP2** _(Done 2026-10-06)_: CI8 runs on every pull request and calls CI2 first; `Kernel gate`, the check required on `iso-v0`, is green only when CI2 is, so no PR merges into `iso-v0` unlinted. PRs into `main` are gated by `Kernel gate` (`branch-protection.json`) and by `gate` (the ruleset `product-branches`, section 1.4); PRs into a stacked branch are linted but not gated. The cost is accepted: a CI2 failure unrelated to the kernel (a red suite, a download that fails) also holds back the kernel build, its publication and the Orchestrator dispatch until a re-run.
- **CP3** _(Done 2026-10-07)_: call CI2 once in CI1 and drop the nested calls in CI3, CI4 and CI5; they lint the same commit four times per run.
- **CP4** _(Done: the kernel half on 2026-10-09, the specs half with the change that removes the `pull_request` trigger of CI14. It is the follow-up that PB1 of [doc_pipeline.md](doc_pipeline.md) names, for the `pull_request` triggers of `kernel-build.yml` and `spec-build-check.yml`)_: the kernel half limits the `pull_request` trigger of CI8 to `main` (which has no CI27 and requires `Kernel gate`) and removes `Kernel gate` from the `iso-v0` entry of `.github/settings/branch-protection.json`; the bots' merges follow the file, so a kernel bump PR waits for `gate`. `CHECK_WORKFLOWS` of `bot_merge.py` keeps `Kernel gate`, which `main` still requires. The specs half removes the `pull_request` trigger of CI14, `Spec gate` from the file and from `CHECK_WORKFLOWS`, and moves the spec bot merge onto CI27, whose `specs / Spec gate` job the bot also requires; `gate` is then the only required check of `iso-v0`, and a documentation-only pull request runs no kernel or spec job at all. For each half the maintainer applies the file from the pull request's checkout before merging it (`docs/operations/github-settings.md` section 8): the pull request no longer runs the workflow whose check it removes, so the old required check would never report.
- **CP5** _(Approved with revision 3 of [doc_pipeline.md](doc_pipeline.md) on 2026-10-11, [ADR-0111](../decisions/0111-pipeline-revision-3-approval.md); built by PB13, [ADR-0104](../decisions/0104-release-workflow-and-stable-gate.md))_: a new release workflow, started by `workflow_dispatch` from a last job `request-release` of CI1 with the build's run id, on `iso-v0` only (a hand release of the frozen `main` stays on its old jobs), takes over `sign-system-images`, `verify-system-images` and `tag-system-images` under a concurrency group of its own, and CI1 ends with the build. `:latest` is signed with no `release` approval; the promote job of CI11 runs in `release` (PL54-PL60). Built: the workflow is CI33 `release.yml`, and CI1 on `iso-v0` no longer has the three jobs.
