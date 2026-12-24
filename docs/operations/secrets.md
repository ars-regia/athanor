# Secrets and key custody

| | |
| --- | --- |
| Purpose | Inventory of every secret, variable and environment the pipeline uses, how to make each one again from zero, and who holds the keys |
| Owner | Maintainer |
| Status | Revision 1, 2026-10-06; section 4 added 2026-10-07; SEC5, SEC6 and RL2 removed on 2026-10-07 with RPM signing (ADR-0076, decision 2). Sections 1, 3 and 4 are facts. Section 2 is decided for the single-maintainer phase (ADR-0084). SEC12 and the rename of `KERNEL_BUMP_TOKEN` are decided on 2026-10-08 ([ADR-0098](../decisions/0098-update-delivery-ci-operations-batch-4.md)); the lines marked _(Proposal)_ in section 2 take effect when a second maintainer joins. VAR9 (section 1.2) and SEC16 (section 1.4) are amended on 2026-11-05, approved by the maintainer with the pull request for #401: the daily job `evidence-copies` of `maintenance.yml` reads `EVIDENCE_REGISTRY` and detects a deleted copy. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* sections 1.1, 1.4, 2, 3 and 4.1 follow the P-384 and ML-DSA-87 key hierarchy, and section 2.1 is new |
| Depends on | `doc_kernel_build.md` section 6 (key design), `doc_kernel_profile.md` D43 and section 9 (custody, key table), `doc_update_trust.md` UT2, UT3 (image key), decisions A2-27, A2-35, ADR-0062, ADR-0076, ADR-0084 |
| Defines | SEC1-SEC14 (secrets), VAR1-VAR7 (variables), ENV1-ENV7 (environments), KC1-KC8 (custody), RL1-RL8 (recovery) |
| Facts checked with | `git grep` on `origin/iso-v0` at `e238b833`; `gh secret list`, `gh variable list`, `gh api repos/ars-regia/athanor/environments` and its `secrets`, `variables` and `deployment-branch-policies` endpoints, names only; the branches of open PRs #115 (`sign-vmlinuz`), #180 (`a2/delivery`) and #185 (`a2/rpm-sign-job`). The repository was then `hr-mes/athanor`; after the transfer the same `gh` queries on `ars-regia/athanor` on 2026-10-06 return the same names, reviewers and deployment branches |

No value of any secret appears here or was read to write this. Commands below use
`REPO=<owner>/<name>` so they work on a new organisation; today it is `ars-regia/athanor`.

## 1. Inventory

### 1.1 Secrets

Workflow references are `file:line` under `.github/workflows/` at `e238b833` (`origin/iso-v0`).

| Id | Name | Scope | Material | Used by (workflow, job) | Public half in the repository |
| --- | --- | --- | --- | --- | --- |
| SEC1 | `SECUREBOOT_SIGNING_KEY` | environment `signing-kernel` | X.509 private key, RSA 4096, PEM, unencrypted | `athanor-forge-orchestrator.yml` `nvidia-kmod-sign` (:190, environment :203), the sign-kernel job of D43, through `forge/specs/azoth/signer/run.sh sign`: written to a 0600 file for the one command, mounted read-only into the signer image run by digest without network, `sign-kernel.sh vmlinuz` signs the kernel's vmlinuz (`azoth-boot`). No image build sees it; 1.0 has no UKI (A2-8) | `forge/specs/azoth/keys/secureboot/athanor-secureboot.pem` and `.der` (the form `mokutil --import` takes) |
| SEC2 | `MODULE_SIGNING_KEY` | environment `signing-kernel` | X.509 private key, RSA 4096, PEM, unencrypted | `athanor-forge-orchestrator.yml` `nvidia-kmod-sign`, as SEC1, through `forge/specs/azoth/signer/run.sh sign`, as SEC1; `sign-kernel.sh modules` signs the NVIDIA modules | `forge/specs/azoth/keys/modules/athanor-modules.pem`, compiled into Azoth (`kernel-local:42`, `CONFIG_SYSTEM_TRUSTED_KEYS`) |
| SEC3 | `COSIGN_PRIVATE_KEY` | environment `signing-images` | cosign key pair, ECDSA P-256, private half encrypted with SEC4 | `release.yml` `sign-images` (PB13) through `system/sign-images.sh:34-49`; the key-based image signature of UT2 | `system/keys/athanor-image-1.pub`, rendered into the image policy (UT3). *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* today the secret of `signing-images` is key 2, whose public half is `system/keys/athanor-image-2.pub` (section 4.1 step 1); from the ceremony it is the first online key, ECDSA P-384, whose public half travels in the root's statement (`doc_update_trust.md` K1, K4) |
| SEC4 | `COSIGN_PASSWORD` | environment `signing-images` | passphrase of SEC3 | as SEC3 (:335) | none |
| SEC7 | retired 2026-10-09 (replaced by SEC15; the maintainer deletes `KERNEL_BUMP_TOKEN`, then sets `retired` in `personal_tokens` of `actions.json`) | | | | |
| SEC8 | retired 2026-10-09 (replaced by SEC15; the maintainer deletes `SPECS_UPDATE_TOKEN`, as for SEC7) | | | | |
| SEC9 | `FORGE_PAT` | repository | personal access token (classic) | `forge-ghcr-cleanup.yml` `cleanup-janitor` (:35, :42) through `forge/scripts/clean_ghcr.sh`, which deletes container package versions | none |
| SEC10 | `GITHUB_TOKEN` | automatic, per job | GitHub App installation token | most workflows; its scopes are each workflow's `permissions:` block | none |
| SEC12 | runner credential `github-token` | host of the self-hosted runner, not GitHub | GitHub token read by `install.sh` from standard input | `scripts/runner/install.sh:30,52-53` encrypts it with `systemd-creds` (host key and TPM2) into `/etc/credstore.encrypted/athanor-runner.github-token`; `athanor-runner.service:22` loads it; `vm.sh:29,102` uses it only to create a just-in-time runner configuration per job | none |

| SEC13 | `SETTINGS_APP_PRIVATE_KEY` | repository | private key of the settings GitHub App, which holds read permissions only (`github-settings.md` section 9) | `maintenance.yml` `settings-drift`, through `actions/create-github-app-token`, which mints a token for this repository with the App's own permissions, read-only only as long as the App is (`github-settings.md` section 9) | none |
| SEC14 | removed 2026-10-09 (ADR-0103 D4) | | | | |
| SEC15 | `BOT_APP_PRIVATE_KEY` | environment `bots` | private key of the bots GitHub App (PEM, generated by GitHub), with Contents write, Pull requests write, Actions read, Checks read, Statuses read and Metadata read on this repository and nothing else | `kernel-bump.yml` `pr` and `system`; `cosmic-comp-bump.yml` `bump`; `nix-registry-bump.yml` `bump`; `smithay-bump.yml` `bump`; `publish-rig-build-image.yml` `pin`; `forge-util-update-specs.yml` `update-specs`; `bot-merge.yml` `merge`, as `MERGE_TOKEN` for `forge/scripts/bot_merge.py`; that workflow starts on `workflow_run`, so GitHub runs the file of the default branch and the key is reachable only from a workflow file on `iso-v0` or `main`. Each job mints an installation token with `actions/create-github-app-token`, scoped to this repository and to the permissions the job needs, valid for an hour. An App token, not `GITHUB_TOKEN`, because pull requests opened with `GITHUB_TOKEN` start no checks (`doc_kernel_build.md:457`) and a merge made with it triggers no push workflow | none |
| SEC16 | `EVIDENCE_REGISTRY_TOKEN` | repository (the `plan` job, which has no environment, publishes the bundle) | push credential of `EVIDENCE_REGISTRY` (VAR9), user VAR10; created by the maintainer (ADR-0106 item 4) | `promote-stable.yml` `plan` and `promote` through `system/promote-login.sh` (`podman login`, token on standard input) | none |

Keyless signatures (`forge/scripts/sign_attest.sh`, `cosign sign --yes`) use the workflow's
OIDC identity and need no secret.

*Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* the root of the key hierarchy is two
private keys, ECDSA P-384 and ML-DSA-87 (`doc_update_trust.md` K8). They are never a GitHub secret and have
no row above: they exist only on the drives of KC2, and their public halves are in `system/trust-root/`.

### 1.2 Variables and environments

The repository variables set are `SETTINGS_APP_CLIENT_ID`, `EVIDENCE_REGISTRY` and `EVIDENCE_REGISTRY_USER` (`gh variable list`, 2026-10-11); every other default below is in force.

| Id | Name | Default | Used by |
| --- | --- | --- | --- |
| VAR1 | `REGISTRY_HOST` | `ghcr.io` | orchestrator (:111), `accept.yml:49,181`, `call-build-builder.yml:15`, `call-dag-compile.yml:19`, `forge-ghcr-cleanup.yml:37,44`, `maintenance.yml:103`, `promote-stable.yml:52,88,152`, `rust-security-audit.yml:47`, `spec-build-check.yml:62` |
| VAR2 | `KERNEL_REGISTRY` | `ghcr.io/<owner>` (`system/kernel-artifacts.sh:63`) | orchestrator (:153, :206, :268), `kernel-build.yml:55`, `kernel-bump.yml:61,259`, `nvidia-kmod.yml:45`, `call-nvidia-kmod-prepare.yml:37`, `system-image-check.yml:53` |
| VAR3 | `BUILDER_STABLE_TAG` | `latest` | `rust-security-audit.yml:48` |
| VAR4 | `RELEASE_BRANCH` | `iso-v0` | PR #180 only: orchestrator, `call-system-image.yml`, `accept.yml`, `promote-stable.yml` |
| VAR5 | `PROMOTE_DWELL_HOURS` | `24` | not a repository variable: `promote-stable.yml` sets it from its `dwell_hours` input (0 to 24, UD5), and `scripts/ci/promotion-record.sh` records it in `promotion.json` and the approval summary |
| VAR6 | `SETTINGS_APP_CLIENT_ID` | none; set by the maintainer | `maintenance.yml` `settings-drift`: client id of the settings GitHub App (SEC13) |
| VAR7 | removed 2026-10-09 (ADR-0103 D4) | | |
| VAR9 | `EVIDENCE_REGISTRY` | none: unset, promotion fails closed (ADR-0106 item 4); set by the maintainer on 2026-10-11 to `quay.io/ars-regia` | `promote-stable.yml` `plan` and `promote`, through `system/promote-login.sh` and `system/evidence-bundle.sh`: the OCI registry off GitHub that keeps the evidence bundle of every promotion; `maintenance.yml` `evidence-copies`, through `system/check_evidence_copies.py`, which reads it anonymously (#401) |
| VAR10 | `EVIDENCE_REGISTRY_USER` | none; set by the maintainer on 2026-10-11 | as VAR9: the user of SEC16 |
| VAR11 | `MAINTAINER_TAG_EMAIL` | none; set by the maintainer | `promote-stable.yml` `plan` and `github-release`, through `system/github-release.sh`: the tagger email a `v0.x` tag must carry (ADR-0131 decision 3) |
| VAR8 | `BOT_APP_CLIENT_ID` | none | environment `bots`: client id of the bots GitHub App `athanor-bots` (SEC15), read as `vars.BOT_APP_CLIENT_ID` by the jobs of SEC15 |

| Id | Environment | Secrets | Protection (`.github/settings/environments.json`; `signing` stays beside the split until the image key rotation of section 4.1 ends) | Referenced by |
| --- | --- | --- | --- | --- |
| ENV1 | `signing-kernel` | SEC1, SEC2 | required reviewer `hr-mes`, self-review allowed (`prevent_self_review` false, see `github-settings.md` section 7), no administrator bypass; deployment branches `iso-v0` and `main`, both protected (required check `gate` on `iso-v0`, `Kernel gate` on `main`; no force push, no deletion) | `athanor-forge-orchestrator.yml:203` (`nvidia-kmod-sign`, the sign-kernel job; a manual cycle dispatches the Orchestrator). `scripts/verify.py workflows` fails a signing secret outside a job of the environment that holds it in `environments.json`, a signing job that builds or uses an action other than checkout and artifact transfer, a step that hands a signing secret to anything but a sign script, a signing job in a workflow with `workflow_call` among its triggers, whose keys would be empty unless the caller inherits every secret (actions/runner#4453), and a signing environment with administrator bypass or a deployment branch that `branch-protection.json` does not protect (D43) |
| ENV2 | `stable-override` | none | **missing on GitHub** | PR #180 only (`promote-stable.yml`, checked by `system/require-review.sh`); `doc_update_trust.md` on that branch asks for required reviewers, the release branch only and no administrator bypass |
| ENV3 | `delete` | none | deleted by the maintainer; absent from the export of 2026-10-09 | nothing |
| ENV4 | `github-pages` | none | deleted with the `gh-pages` branch; absent from the export of 2026-10-09 | nothing; it served the DNF channel, removed by ADR-0076 decision 2 |
| ENV5 | `signing-images` | SEC3, SEC4 | required reviewer `hr-mes`, self-review allowed (`prevent_self_review` false, see `github-settings.md` section 7), no administrator bypass; deployment branches `iso-v0` and `main`, both protected (required check `gate` on `iso-v0`, `Kernel gate` on `main`; no force push, no deletion) | `release.yml` `sign-images` (PB13), in `signing` during the rotation of section 4.1, which moves it to `signing-images`; `verify.py workflows` refuses both environments outside `release.yml` (PL56) |
| ENV7 | removed 2026-10-09 (ADR-0103 D4) | | | |
| ENV6 | `signing` | SEC1 to SEC4 (`MOK_PRIVATE_KEY`, which no workflow used, deleted by the maintainer; absent from the export of 2026-10-09) | as ENV5; declared in `environments.json` only during the image key rotation (section 4.1), as an alias of ENV5 for `scripts/verify.py` | `release.yml` `sign-images` (PB13) until step 3 of section 4.1, and `main`'s own copy of the Orchestrator for a hand release of `main`; deleted at step 4 |
| ENV8 | `release` | none | required reviewer `hr-mes`, self-review allowed, no administrator bypass; deployment branches `iso-v0` and `main` | `promote-stable.yml` `promote`, so only a promotion asks for it, and the image signing does not wait for it ([ADR-0104](../decisions/0104-release-workflow-and-stable-gate.md), amending [ADR-0103](../decisions/0103-audit-5-decisions.md) D2, D25) |
| ENV9 | `bots` | SEC15, VAR8 | no reviewer, no wait timer, no administrator bypass; deployment branches `iso-v0` and `main`. The environment is on the jobs that mint a token and on no other (PL5) | the jobs of SEC15 |

### 1.3 Drift between code and GitHub

| Direction | Item | Effect | Action |
| --- | --- | --- | --- |
| files ahead of GitHub | ENV1, ENV5, protection of `main` | the split and the protection exist only in `.github/settings`; GitHub still has `signing` with every key (it stays until section 4.1 ends), and the workflows name the new environments, so a signing job fails to find its keys until they move | the bootstrap of section 4 |
| used, missing | ENV2 | PR #180's override path fails by design until the environment exists | create it when PR #180 merges |
| other | SEC9 | `forge-ghcr-cleanup.yml` fails on every run (37173567085, 36288233693, 35483291172) | outside this runbook |
| other | `system/cosign.pub` | an old public key (2026-07-24, blob `ef686642`), not the image key (`athanor-image-1.pub`, blob `48cdddb2`). `system/athanor-store/src/main.rs:39` reads `/etc/athanor/keys/cosign.pub`, and `git grep` finds nothing that installs that file | maintainer to decide: retire it or make the store use the image key |

### 1.4 Generation, rotation and holders

Generate every private key on tmpfs (`$XDG_RUNTIME_DIR`), never on the btrfs disk, where
copy-on-write makes `shred` ineffective. Record the fingerprints the commands print.
Every block below starts by running this preamble in the same shell; it fails if
`XDG_RUNTIME_DIR` or `REPO` is unset, and every path uses `${KEYDIR:?}` so none can resolve to `/`:

```bash
umask 077
: "${REPO:?set REPO=<owner>/<name>}"
KEYDIR=$(mktemp -d -p "${XDG_RUNTIME_DIR:?}" athanor-keys.XXXXXX)
```

When done: `shred -u "${KEYDIR:?}"/*.key` and `rm -r "${KEYDIR:?}"` (tmpfs: the pages are freed).
Upload with `gh secret set NAME --env ENVIRONMENT --repo "$REPO" < FILE` into the environment section 1.2 names for the secret, which never echoes the value.
Today every key and token is held by the maintainer alone (`hr-mes`).

**SEC1, Secure Boot key.** Parameters: `forge/specs/azoth/keys/profiles/secureboot.cnf`
(CN "Athanor Secure Boot Signing Key", not a CA, `codeSigning`), RSA 4096, SHA-256, 3650 days
(`keys/generate.sh:39`). `generate.sh` refuses to overwrite a certificate, so remove the old
one first.

```bash
# preamble of section 1.4 first
git rm forge/specs/azoth/keys/secureboot/athanor-secureboot.pem forge/specs/azoth/keys/secureboot/athanor-secureboot.der
bash forge/specs/azoth/keys/generate.sh secureboot --key-dir "${KEYDIR:?}"
gh secret set SECUREBOOT_SIGNING_KEY --env signing-kernel --repo "$REPO" < "${KEYDIR:?}/athanor-secureboot.key"
```

Consequences of a rotation:

- Every machine with Secure Boot on trusts the old certificate through MokList. It must enrol the new one (`mokutil --import athanor-secureboot.der`, then MokManager at the console at the next boot) **before** it boots an image signed with the new key, or shim refuses that boot.
- The installer enrols the certificate of the image it installs (A2-35), so new installations need nothing.
- The repository holds one Secure Boot certificate (`forge/specs/azoth/signer/run.sh` signs and verifies against it, `nvidia-publish.sh` attests its hash and `system/kernel-artifacts.sh` checks that hash). A staged rotation, where release N ships the new certificate for enrolment and release N+1 is the first one it signs, needs a change there first. _(Proposal)_
- Disk unlock at 1.0: a passphrase is not affected. A TPM plus PIN keyslot from `athanor-uki-enroll` (A2-27 as amended on 2026-10-08) is bound to PCR 7, where shim measures the certificate that verified the kernel: the first boot of a kernel signed with the new key asks for the passphrase or the recovery key, and the administrator runs the tool again. From P4b the PCR policy key decides it (`doc_kernel_profile.md` section 9).

**SEC2, module signing key.** Parameters: `profiles/modules.cnf` (CN "Athanor Kernel Module
Signing Key", not a CA, `digitalSignature`), RSA 4096, SHA-256, 3650 days. `build.sh:290-293`
requires exactly one certificate in `keys/modules/` and at least one in `keys/revoked/`.

```bash
# preamble of section 1.4 first
git mv forge/specs/azoth/keys/modules/athanor-modules.pem forge/specs/azoth/keys/revoked/athanor-modules-$(date -I).pem
bash forge/specs/azoth/keys/generate.sh modules --key-dir "${KEYDIR:?}"
gh secret set MODULE_SIGNING_KEY --env signing-kernel --repo "$REPO" < "${KEYDIR:?}/athanor-modules.key"
```

Consequences: the certificate is compiled into Azoth, so a rotation is a kernel rebuild. Order:
merge, Kernel Build publishes, NVIDIA kmod re-signs, the Orchestrator rebuilds the images. No
machine needs any action, because the kernel and its modules always arrive in the same image.
The old certificate moves to `keys/revoked/`, so the new kernel refuses anything it signed.

**SEC3 and SEC4, image signing key** (`doc_update_trust.md` UT2, D3).

*Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* the first block below is no longer
run, and never after an exposure (section 2.1): `cosign generate-key-pair` makes P-256 keys, and the upload overwrites the
key `signing-images` holds. An online key of the hierarchy is generated with OpenSSL and imported, as in the second
block, and its public half is not committed to `system/keys/`: the root's statement carries it and is committed where
Task B1a of the row 7 plan decides. The commands of the second block are run with throwaway keys before the ceremony
(`doc_update_trust.md`, "What precedes the ceremony"); they have not been measured. Its files carry a name of their own,
with the date of the key's not-after, so that copying them to a drive replaces neither key 2, whose file is `cosign.key`, nor an
earlier online key; `online.key` is not encrypted and is never copied to a drive. Where another section loads SEC3 and
SEC4 with the commands of this one (KC4, RL7, section 4), only the two `gh secret set` lines of the first block are run,
on the file read from the backup, whose path replaces `"${KEYDIR:?}/cosign.key"` in the first of them: `cosign.key`,
key 2, before the ceremony; the file of the online key in force, `online-<yyyy-mm-dd>.key`, after it. After the ceremony
these sections never load `cosign.key`, even while a drive still holds it; only a case Task B1a writes in section 2.1 may.

```bash
# preamble of section 1.4 first
cosign generate-key-pair --output-key-prefix "${KEYDIR:?}/cosign"   # prompts for the password: that is COSIGN_PASSWORD
cp "${KEYDIR:?}/cosign.pub" system/keys/athanor-image-<n>.pub
gh secret set COSIGN_PRIVATE_KEY --env signing-images --repo "$REPO" < "${KEYDIR:?}/cosign.key"
gh secret set COSIGN_PASSWORD --env signing-images --repo "$REPO"   # prompts, nothing echoed
```

```bash
# preamble of section 1.4 first
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-384 -out "${KEYDIR:?}/online.key"
cosign import-key-pair --key "${KEYDIR:?}/online.key" --output-key-prefix "${KEYDIR:?}/online-<yyyy-mm-dd>"   # prompts for the password
```

The root pair is generated in the same ceremony, on the machine and under the rules of KC3, each file encrypted with a
passphrase typed at the prompt, and never uploaded. ML-DSA needs OpenSSL 3.5 or later: `openssl version` is read before
the ceremony. The directory `system/trust-root/` is created first:

```bash
# preamble of section 1.4 first
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-384 -aes-256-cbc -out "${KEYDIR:?}/root-p384.key"
openssl genpkey -algorithm ML-DSA-87 -aes-256-cbc -out "${KEYDIR:?}/root-mldsa87.key"
openssl pkey -in "${KEYDIR:?}/root-p384.key" -pubout -out system/trust-root/athanor-root-p384.pub
openssl pkey -in "${KEYDIR:?}/root-mldsa87.key" -pubout -out system/trust-root/athanor-root-mldsa87.pub
```

Rotation follows UT3: key n+1 ships in the policy of an image signed with key n, and key n
leaves one release after the first image signed with n+1. There is no revocation: after a
compromise, recovery is out of band (`forge/specs/athanor-update/RECOVERY.md`,
`athanor-update recover-key`), see KC5. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* that
holds on the machines up to 0.10, whose `recover-key` takes one image key. An online key of the hierarchy
is renewed and revoked by a statement of the root (`doc_update_trust.md` K4, K8), and from 0.11
`recover-key` is for the root pair alone (K7); how key 1 is withdrawn on those machines is a point of Task B1a.

**SEC7, SEC8, SEC9, SEC12, tokens.** A token is made again in the GitHub settings of the account
that owns it, then stored with `gh secret set NAME --repo "$REPO"` (SEC12: piped into `sudo
scripts/runner/install.sh --image <golden image>`, `scripts/runner/README.md:65-74`). A rotation
has no consequence beyond the runs that fail while the secret is stale. The type and scopes of
the stored tokens cannot be read back from GitHub; the minimum each needs, from what the code does:

| Id | Minimum permissions on this repository only | Why |
| --- | --- | --- |
| SEC15 | the App's permissions, set when the App is created and narrowed again per job by `permission-*` inputs: Contents write (branch push, merge), Pull requests write (`gh pr create`, `gh pr merge --auto` in `kernel-bump.yml`, and merges in `bot_merge.py`), and, live on the App and not requested by any job, Actions read, Checks read, Statuses read and Metadata read; no job asks for Issues | the App is installed on this repository only; its private key is generated in the App settings, stored with `gh secret set BOT_APP_PRIVATE_KEY --env bots`, and rotated by generating a second key, storing it, then deleting the old one in the App settings; a rotation has no consequence beyond the runs that fail while the secret is stale |
| SEC16 | push and pull of the repository `athanor-evidence` in `EVIDENCE_REGISTRY`: on quay.io, a robot account with Write on that repository only. Quay's Write also deletes tags and manifests, and quay.io offers no tag immutability, so a stolen token can delete the copy; the maintainer accepted that risk on 2026-10-11 until #401. Since #401 the daily job `evidence-copies` of `maintenance.yml` (`system/check_evidence_copies.py`) fails when the copy of a promotion is missing or does not verify; the deletion itself stays possible | the bundle of a promoted release is never deleted (`doc_pipeline.md` retention table). A deleted copy cannot be replaced by a forged one: the bundle digest is signed keylessly and recorded in Rekor. The daily check of #401 detects a deleted copy; a second copy that cannot be deleted is still to be decided under #401 |
| SEC9 | classic: `read:packages`, `delete:packages` (`clean_ghcr.sh:16`) | GitHub Packages accepts only classic tokens |
| SEC12 | decided 2026-10-08 ([ADR-0098](../decisions/0098-update-delivery-ci-operations-batch-4.md)), the maintainer creates it: a dedicated fine-grained token with Administration read and write on this repository only, used for nothing else | `generate-jitconfig` (`vm.sh:102`) is the only call it serves |

`KERNEL_BUMP_TOKEN` and `SPECS_UPDATE_TOKEN` are retired (2026-10-09, SEC15): the bots mint an App token per job, and the rename to `BOT_PR_TOKEN` decided on 2026-10-08 ([ADR-0098](../decisions/0098-update-delivery-ci-operations-batch-4.md)) is void.

## 2. Key custody

The custody model is definitive for the single-maintainer phase (ADR-0084, 2026-10-07): two
LUKS2 USB drives, a sealed letter, and a separate holder of the passphrase. It is revisited
when a second maintainer joins. KC1-KC8 apply as written.
*Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* KC2, KC3, KC5 and KC7 also cover the
two private keys of the root. KC2: each drive holds both with their passphrases, since losing either key or its passphrase ends what the root can
certify (K7). KC3 and
KC7: `openssl pkey -pubout` of each equals its file in `system/trust-root/`, and at the ceremony each signs and verifies a
test blob; the public half of SEC3 is compared with the key in its committed statement, as no `.pub` of it exists. KC5: a drive out of control compromises both halves at once, and the way out is a new pair and
`athanor-update recover-key` on every machine; the two algorithms protect against a broken algorithm, not a stolen drive.
Lines marked _(Proposal)_ take effect when a second maintainer joins.

Today: one maintainer holds every key. `signing-kernel` and `signing-images` each have one
required reviewer, who may approve their own runs, because no second signing reviewer is named
(ADR-0062). Decision A2-27 keeps two approvals per release cycle (`sign-kernel` in
`signing-kernel`, then `sign-images` of `release.yml` in `signing-images`; ADR-0064). `sign-kernel` is the
`nvidia-kmod-sign` job of the Orchestrator (a manual cycle dispatches the Orchestrator), which
runs only when a kernel or NVIDIA change leaves the signed modules or vmlinuz missing; any other
cycle asks for `sign-images` alone.

| Id | Rule |
| --- | --- |
| KC1 | **One holder.** The maintainer holds every private key and is the only required reviewer of `signing-kernel`, of `signing` until step 3 of the rotation of section 4.1, and of `release`, which gates the promotion to `:stable` (ADR-0104), with self-review allowed. `signing-images` has no required reviewer from step 3 on, 1.0 included (ADR-0098 item 6, ADR-0104 item 8). Every approval is therefore the maintainer's: until step 3 at most two for the publication of one build (A2-27), `signing-kernel` and `signing`; from step 3 one, `signing-kernel`, and only when the kernel or the modules change. The `release` approval of a promotion is a separate act (ADR-0104 item 7). _(Proposal)_ With a second maintainer, the deputy becomes a holder and a required reviewer of `signing-kernel`, `signing-images` and `stable-override`, and `prevent_self_review` is set: each approval then comes from the holder who did not start the run. |
| KC2 | **Offline backup on two encrypted USB drives.** Each drive is a LUKS2 volume that holds the private keys and passphrases of section 1.4 (SEC1-SEC4) and the fingerprint inventory of KC7. Tokens are not backed up: they are made again (RL1). The LUKS passphrase is long, used for nothing else, and stored on neither drive. The two drives are kept in two separate places, so that one theft, fire or loss cannot take both. Where they are is written only in the sealed instructions of KC8, never in this repository. A drive that is lost, stolen or out of the maintainer's control for any time is a compromise (KC5). _(Proposal)_ With a second maintainer, the keys move to hardware tokens, and the backup becomes an archive encrypted to both holders' OpenPGP keys, one copy kept by each holder. |
| KC3 | **Generation ceremony.** Keys are generated on tmpfs as in section 1.4, and nothing is uploaded until the backup is proven. For each drive in turn: write the keys, `cryptsetup close` the volume, unplug the drive and plug it in again, reopen it by typing the passphrase, and compare each file by SHA-256 with the tmpfs copy. Then prove that the copies work: the public key derived from each private key equals the committed one (X.509 keys, SEC1 and SEC2: `openssl pkey -pubout` against `openssl x509 -pubkey -noout` of the certificate to be committed; cosign key, SEC3: `cosign public-key --key cosign.key` with `COSIGN_PASSWORD`, which `openssl` cannot read, against the `.pub` to be committed), and `cosign.key` signs and verifies a test blob with `COSIGN_PASSWORD`. Only after that does `gh secret set` run, and only after the upload is the plaintext shredded. This changes the order of the blocks of section 1.4, which upload right after generating. The fingerprints go into the inventory (KC7), and the committed certificate or public key is the public record of what was generated. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* for an online key of the hierarchy, `online-<yyyy-mm-dd>.key` stands wherever this rule names `cosign.key`, and its derived public key is compared with the one the root's statement carries, not with a committed `.pub`. _(Proposal)_ With two holders, both are present, in person or on a call. |
| KC4 | **Maintainer unavailable.** Only the maintainer can approve `signing-kernel`, `release`, which gates the promotion to `:stable` (ADR-0104), and `signing` until step 3 of the rotation of section 4.1. Until step 3 nothing is signed and nothing is promoted until the drives reach someone who can continue; after it `:latest` is still signed with no approval, but no kernel is signed and nothing is promoted to `:stable` (ADR-0098 item 6, ADR-0104 item 8). The repository belongs to the organisation `ars-regia` since 2026-10-06 (`gh api repos/ars-regia/athanor --jq .owner.type` is `Organization`), but the maintainer is its only owner, so nobody else can administer it. The successor is the person KC8 names to receive the drives. _(Proposal)_ Make the successor an owner of the organisation. To rebuild elsewhere, the successor opens a drive with the passphrase (KC8), creates the new `signing-kernel` and `signing-images` environments (RL7) and loads the secrets with the commands of section 1.4. A new owner changes the workflow identity (`https://github.com/<owner>/athanor/...`) that the keyless checks of the CI expect (`system/kernel-artifacts.sh` and its tests) and the registry path of the published images, so it is planned as a signing change. |
| KC5 | **Compromise.** A key counts as compromised when it leaks, when a backup drive is lost, stolen or out of control (KC2), or when a fingerprint check fails (KC7); a lost drive compromises every key it held (SEC1-SEC4). 1. Stop: `gh workflow disable` the workflows that sign, `gh secret delete` the exposed secret. 2. Rotate the key as in section 1.4. 3. Revoke: SEC2, the old certificate goes to `keys/revoked/`; SEC1, MokListX entry or `mokutil --delete` of the old certificate on each machine (D41); SEC3, public notice, then the recovery command of `RECOVERY.md` on each machine (UT2); tokens, revoke in the GitHub settings. 4. Audit: list the deployments of the environment that held the key since the suspected exposure (`gh api "repos/$REPO/deployments?environment=signing-kernel"`, or `signing-images`; before the split, `signing`) and every digest signed in that window. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* steps 1 to 3 are for SEC1, SEC2 and the tokens. An exposed image key, a key of the hierarchy or a lost drive is answered by its case in section 2.1, which is read before step 1. Step 4 holds for every case. |
| KC6 | **The trusted people change.** When the letter holder or the passphrase holder of KC8 changes, set a new LUKS passphrase on both drives, give it to the new passphrase holder, and renew the letter. A passphrase change does not re-encrypt the LUKS master key, so if anyone may have seen the old passphrase together with a drive, treat it as KC5. _(Proposal)_ With two holders, when a holder leaves: a private key cannot be taken back, so rotate every key that holder could decrypt, then re-encrypt the backup to the new pair of holders. |
| KC7 | **Quarterly check.** Once a quarter, open both drives. Derive the public key of each private key and check it against the inventory and the committed certificate or public key: `openssl pkey -pubout` for the X.509 keys (SEC1, SEC2), `cosign public-key --key <file>` with the key's password in `COSIGN_PASSWORD` for the cosign keys (SEC3; they are in the encrypted sigstore format, which `openssl` cannot read). Image key 1 is archived without its password (section 4.1), so no public key can be derived from it: record the SHA-256 of its file in the inventory and compare it, and check that `system/keys/athanor-image-1.pub` is still committed. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* key 2, while its private half is on the drives, is compared with the inventory and with `system/keys/athanor-image-2.pub`, and with the inventory alone once 0.11 removes that file; an online key is compared with its statement. Confirm that the letter holder still has the letter and that the passphrase holder of KC8 can still produce the passphrase. Record the date in the private custody log. A drive that does not open is rewritten from the other one the same day, checked again the same way, and the failed drive is destroyed: flash memory fails without warning. A key whose fingerprint does not match is treated as KC5. |
| KC8 | **Sealed instructions.** A sealed letter, kept by a person the maintainer trusts, names the successor (KC4), says where the two drives are, and says who holds the LUKS passphrase. The passphrase is held by a different person or a notary, who gives it only to the successor and only once the maintainer is declared unavailable. The conditions for that declaration are written in the letter. Neither holder alone can open a drive. The letter contains no key and no passphrase, and it is renewed whenever a drive moves, the passphrase changes or one of the people changes (KC6). |

### 2.1 An exposed image key or a lost drive

*Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):*
the cases below hold until the ceremony of the hierarchy (Task B2 of the row 7 plan). The ceremony changes what the drives and
`signing-images` hold, so none of them holds after it: Task B1a writes the cases that replace them, and the
ceremony does not start before they are approved here. Find the case, then follow it from top to bottom. In no case is a key made with
`cosign generate-key-pair` (section 1.4), and nothing is uploaded unless the case says so. Of the environment `signing`,
`COSIGN_PRIVATE_KEY` and `COSIGN_PASSWORD` are key 1, whose password exists nowhere else: they are neither deleted nor
replaced. Its copies of SEC1 and SEC2 are deleted when those keys are exposed.

| Case | What is exposed | What answers it |
| --- | --- | --- |
| A | Key 2 | It is withdrawn, not rotated: the machines up to 0.10 trust it, and read no key but P-256. 1. Disable `release.yml` and delete the two secrets of `signing-images`. 2. Publish a notice: a machine accepts what key 2 signs until it boots the release of step 4, and again while it runs an older deployment, after a return to the previous version. 3. Remove `system/keys/athanor-image-2.pub`, with the change of the D43 lint of section 4.1. 4. Enable `release.yml` again and promote at once an ordinary release signed with key 1. |
| B | A drive. It holds SEC1, SEC2, key 2 with its password, and key 1 without its password | 1. Delete SEC1 and SEC2 from `signing-kernel` and `signing`. 2. Case A, in full, from a kernel and modules that are already signed: the Orchestrator stays enabled, and its signing job, which runs only when they are missing, has no key to use. If the pinned kernel or modules are not signed yet, a pull request first returns their pins to the last signed ones. 3. Only then rotate SEC1 and SEC2 (section 1.4) and revoke the old certificates (KC5 step 3). In the other order the withdrawal would wait for a new kernel, and a machine with Secure Boot that has not enrolled the new certificate could not boot it. The cost is that the old certificates stay trusted until step 3. |
| C | Key 1 with its password | 1. Disable `release.yml` and publish a notice at once (`doc_update_trust.md` UT2): the machines accept any image this key signs, and no release withdraws that trust by itself, since whoever holds the key can sign one too. 2. Delete, upload and rotate nothing: key 2, if it can be restored, is the only other key the machines trust. 3. The notice gives each machine's administrator the way out, in this order and before the machine is shut down or restarted, since an image already downloaded as a security update starts at the next boot. First, stop the updates: `sudo systemctl mask --now athanor-update-check.service athanor-update-migrate.service`. Second, discard what was downloaded: `sudo rpm-ostree cleanup --pending`; `rpm-ostree status` then lists no deployment above the booted one. Third, the first command of `RECOVERY.md`, `sudo athanor-update recover-key begin athanor-image-2.pub`, after which the machine refuses what key 1 signs, and `sudo systemctl unmask athanor-update-check.service athanor-update-migrate.service`. It then gets no update until an image is signed with key 2. All three parts hold only in the deployment they were run in, since each has its own `/etc`: the notice says not to return to the previous version, neither with the update service, nor with `bootc rollback`, nor from the boot menu, and to repeat the parts at once on a machine that did, or that returned by itself after a failed start. The notice also says not to go on to the last command of `RECOVERY.md`, `recover-key finish`, while the booted image still ships `athanor-image-1.pub`: `finish` checks only that the shipped policy names key 2, which today's images do beside key 1, so it would succeed at once and restore the trust in key 1. If key 2 is exposed too, the notice leaves out the third part: the updates stay masked and the machine is reinstalled from the new ISO of step 4. A machine that was started since the exposure from an image installed after it is reinstalled as well. The commands of the first two parts have not been tried. 4. `release.yml` stays disabled until the maintainer decides how the next image is signed: with key 2, an exception to ADR-0103 D25, by the procedure Task B1a writes, and that image ships no `athanor-image-1.pub`, so that `recover-key finish` after it does not bring key 1 back; or, if there is none, with a new key that reaches the machines by a new ISO (UT2). |

## 3. Recovery after a loss

A loss here means no copy is left, neither on GitHub nor in a backup. A secret on GitHub cannot be
read back, so the backup of KC2 is the only copy that can be restored.

| Id | Lost | Can it be made again? | What the loss forces |
| --- | --- | --- | --- |
| RL1 | SEC9, SEC12 | yes, in the GitHub settings | nothing beyond the failed runs |
| RL3 | SEC2 | yes | a kernel rebuild (section 1.4); no machine action |
| RL4 | SEC1 | a new key, never the old one | every machine with Secure Boot on re-enrols, with someone at the console for MokManager. Images signed with the old key keep booting where it is enrolled. Machines with Secure Boot off need nothing |
| RL5 | SEC3 or SEC4 | a new key, never the old one | the new key cannot reach machines in an image signed with the old one (UT3 needs the old key), so every installed machine stops accepting updates. Each one is recovered out of band: `athanor-update recover-key` (`RECOVERY.md`) or a reinstall from a new ISO. This is the costliest loss. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* once SEC3 is an online key of the hierarchy, its loss costs a new key and a statement signed with the root, which machines fetch (`doc_update_trust.md` K4), and no recovery. The costliest loss is then either half of the root (K7) |
| RL6 | the private key of the MOK of 2026-09-04, retired and held by no environment | not needed | nothing for its loss. A **leak** still matters: shim on a machine that still has the 2026-09-04 MOK enrolled boots what it signs, and kernels built before its revocation (2026-09-13) accept modules it signs. Its exposure stays relevant until that MOK is deleted (`mokutil --delete`) or listed in MokListX on every machine that enrolled it |
| RL7 | an environment (ENV1, ENV2, ENV5) | yes | recreate it with its reviewers and deployment branches as in section 1.2, then load its secrets from the backup |
| RL8 | the backup itself, with the GitHub secrets still in place | yes, for the backup | a GitHub secret cannot be exported, so rotate SEC1, SEC2 and SEC3 at a planned date while their old keys still sign, and back up the new keys (KC2). *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* SEC3 is not rotated and nothing is uploaded to `signing-images`. Before the ceremony its key 2 is retired, and with the backup it is lost as a replacement for key 1 (Task A2 of the row 7 plan). After the ceremony it holds the only online key that is certified, and overwriting it would stop every release. The root of the hierarchy is on the drives alone, so losing both loses it: no online key can be certified or revoked any more. The online key in force signs until its not-after date; before that date a new root pair is generated and every machine is moved with `recover-key` (`doc_update_trust.md` K7) |

## 4. Bootstrap after merge

The merge of the sign-only signing cycle (D43, ADR-0064) leaves the pipeline waiting on five
steps, in this order. Until step 4 is done, System Image Check fails every system pull request:
`system/kernel-artifacts.sh check-plan` finds no `azoth-boot` for the pinned kernel and stops,
because the Orchestrator, not a pull request, publishes the signed vmlinuz.

1. **The maintainer creates the secrets of the two environments.** Create `signing-kernel` and
   `signing-images` as `.github/settings/environments.json` describes them
   (`docs/operations/github-settings.md` section 7: reviewer, branches `iso-v0` and `main`,
   administrator bypass off by hand), then load SEC1 and SEC2 into `signing-kernel` and SEC3 and
   SEC4 into `signing-images` with the commands of section 1.4, from the backup of KC2. Keep
   `signing`: it signs the transitional release with image key 1 and is deleted only at step 4
   of section 4.1.
2. **`azoth-signer.yml` publishes the signer image.** It runs on the push of the merge
   (`forge/specs/azoth/signer/**`, `lock.sh` and `sign-kernel.sh` are in its paths), or by hand:
   `gh workflow run azoth-signer.yml --ref iso-v0 --repo "$REPO"`. It needs no key and no
   approval.
3. **Commit the digest into `forge/specs/azoth/signer/image.digest`.** The run's step summary
   names it (`sha256:` and 64 hex digits, alone on the line). The file does not exist when the
   cycle merges, and until it is committed `signer/run.sh` fails closed in every stage before
   any container runs: NVIDIA kmod `prepare` fails, so `sign` never asks for the approval and
   nothing is signed. Every stage also verifies, before the pull, that `azoth-signer.yml`
   signed that digest on `iso-v0` or `main`. A run started before this commit, the one the
   merge itself starts included, fails that way; start the Orchestrator again once the digest
   is on the branch.
4. **The Orchestrator runs, `nvidia-kmod-sign` is approved, and `azoth-boot` is published.** The
   Orchestrator finds the signed vmlinuz missing and runs the NVIDIA kmod cycle. Its
   `nvidia-kmod-sign` job waits for the `signing-kernel` approval; once approved, `publish` of
   NVIDIA kmod verifies the signed vmlinuz and publishes `azoth-boot` beside the modules.
5. **The system images build.** In the same Orchestrator run, the system stage copies the signed
   vmlinuz from `azoth-boot` by digest; the run then dispatches `release.yml`, whose `sign-images`
   waits for the `signing-images` approval. From then on a cycle without a kernel or NVIDIA change asks only for that approval.

### 4.1 Image key rotation, October 2026

The password of image key 1 (SEC4) was lost before the bootstrap (RL5). Key 1 still signs
from the old `signing` environment, so the rotation of `doc_update_trust.md` UT3 replaces it
before that environment is deleted, and no installed machine needs the out-of-band recovery.
*Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* in the steps
below, the first online key that the root certifies, ECDSA P-384, takes the place of key 2 in steps 2
to 4. Key 2 signs nothing; `signing-images` receives the new key in its place at the ceremony, and
`system/keys/athanor-image-2.pub` leaves in release 0.11. If Task A2 of the row 7 plan can write the private half of key 2
to the two drives, it stays there alone until 0.11 is promoted and the machines meant to keep updating have booted it, and is then destroyed on both: machines on 0.10 or
earlier still trust its public half, so a copy kept after that is a risk that serves nothing. Until then it is the only key
they trust that could be restored, should key 1 be lost or leak before 0.11 is signed; Task B1a of the row 7 plan writes that
procedure or, if it finds none, has key 2 destroyed at the ceremony. What steps 2 and 3 say `sign-images.sh`
verifies is the work of `system/verify-images.sh`, in its own job: `sign-images.sh` verifies nothing. The D43 lint of step 2
infers the rotation from the two public files: the pull request that removes key 2 makes it last while
`athanor-image-1.pub` is present, and `athanor-image-2.pub` no longer counts.

1. **Key 2 exists.** It was generated into the KC2 backup with a random password that lives only
   there and in `signing-images`, which holds key 2 as SEC3 and SEC4. Key 1 is archived without
   its password. `system/keys/athanor-image-2.pub` is committed, so every image built from then
   on trusts both keys.
2. **A transitional release is signed with key 1.** `sign-images` runs in `signing` until
   a release that carries key 2 is promoted to `stable` and the machines meant to keep updating
   without recovery have booted it: bootc checks an image against the policy of the booted
   deployment. `promote.sh` and `sign-images.sh` verify against the keys of the checkout, which
   already holds both, so they cannot tell when this holds: the maintainer decides it. Until
   step 4, the D43 lint of `scripts/verify.py` treats `signing` as `signing-images`; the
   environment has the same reviewer, branches and no administrator bypass.
3. **The images are signed with key 2.** `sign-images` moves to `signing-images`, and
   `sign-images.sh` verifies the signature against `athanor-image-2.pub` alone, so an image still
   signed with key 1 fails there instead of passing a policy that trusts both keys.
4. **Key 1 leaves.** One release after the first image signed with key 2,
   `system/keys/athanor-image-1.pub` is removed, and `signing` is deleted.

A machine that skips the transitional release still trusts key 1 only and refuses the images
signed with key 2: it is moved with `athanor-update recover-key` (`RECOVERY.md`).

*Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* that last paragraph does not hold
for the hierarchy. A machine that skips 0.11 trusts keys 1 and 2, knows no root, and its `recover-key` accepts P-256 keys
alone, so 0.11 is a mandatory stop. Its image is signed with key 1, which such a machine trusts, and is never deleted: the
registry keeps every promoted image under its tag `promoted-<run_id>` (doc_update_delivery.md UD8). An administrator moves the
machine to that tag with `bootc switch --enforce-container-sigpolicy`, restarts, runs an update check, which fetches the
statements newer than the image (K4), and returns to `stable` with the same command; 0.11 then verifies the online key.
If the root pair was replaced after 0.11, the retained image pins the old pair and reads at boot the statements it ships
(K1, K4), so until it is moved it trusts an online key of the old pair. No image may be fetched in that window: the
administrator masks `athanor-update-check.service` and `athanor-update-migrate.service`, which timers otherwise start after
the boot, before the switch to the retained image, runs `recover-key` with the new pair (K7) as the first command after the restart, and then unmasks them.
The deployment it left has its own `/etc`, where they stay masked: a machine that returns to it starts again from the switch,
or unmasks them there, since otherwise it looks for no update.
The commands, with the run id, enter the repository's copy of `RECOVERY.md` when 0.11 is promoted (row 7 plan, Task B7
Step 2), and item 32 of `doc_update_trust.md` tests both variants; they have not been tried.
