# Image Key Hierarchy and Rotation (Row 7, Release 1.0) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task; the tasks are sequential and most stop at a maintainer checkpoint. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Row 7 of `docs/operations/release-1.0.md` in release 1.0, as the maintainer decided on 2026-10-22: release 0.10 stays on image key 1, and key 2 and the key hierarchy of ADR-0103 D5 (the offline root, short-lived online keys, their not-after date and revocation, with the not-after date and revocation of the MOK interim key set) arrive together in 1.0, through a single rotation from key 1 to the hierarchy. The maintainer fixed its order on 2026-10-22: the last 0.x release before 1.0 is the transitional release, signed with key 1 and carrying the new trust anchor; 1.0 is the first release signed under the hierarchy; key 1 is retired, and `doc_pipeline.md` PB5b closes, at the first release after 1.0. ADR-0103 D25 stays as written: "No transitional release signed with key 2 is cut before the key hierarchy of D5 exists." The row's check, `cargo test -p athanor-update` cases for an expired and a revoked key, exists when part B is done. **Part A**, before the Fedora 44 decision point of 2026-11-16, moves row 7 and key 2 out of 0.10 in the release plan and makes the LUKS2 key backup; 0.10 carries nothing else of row 7. **Part B** is the hierarchy and the rotation, from the last 0.x release to the first release after 1.0.

**Why** (maintainer, 2026-10-22): the containers/image `policy.json` that UT3 uses has no field for a not-after date or a revocation, so the hierarchy needs an approved amendment of UT2, new verification code and a key ceremony, which do not fit before 2026-11-16; and D25 keeps key 2 from signing a release before the hierarchy exists.

**Architecture:** Nothing in this plan designs cryptography. ADR-0103 D5 and UT2 state what the hierarchy is: an offline root, kept in the custody kit of ADR-0084, signs a short-lived online signing key with a not-after date and a timestamp; machines pin the root, not the online key; the root revokes an online key, and a machine stops trusting one at its not-after date at the latest; for the Machine Owner Key the interim is a signed key set with a not-after date and revocation; the out-of-band recovery of UT2 (`forge/specs/athanor-update/RECOVERY.md`) stays the path for a compromised root. UT2 leaves the mechanism to "the revision that builds it", which specifies how the policy of UT3 and the service read it, with acceptance cases for an expired and a revoked key (ADR-0113, ADR-0115 item 6). Task B1 writes that revision; every later task takes its formats and states from it. The rotation follows UT3: the new trust anchor ships in the policy of a release signed with key 1, and key 1 leaves one release after the first release signed under the hierarchy (`docs/operations/secrets.md` section 4.1, as Task B1 amends it).

**Tech Stack:** Rust 2021 (`athanor-update`: p256 ECDSA, serde, chrono), Bash for `system/` and the dev-VM harness, cosign and skopeo for signing, containers/image policy files, GitHub environments.

**Spec:** `docs/architecture/doc_update_trust.md` revision 4 (UT2, UT3, UT5, the key succession of section 4, acceptance items 4, 6 and 10); `docs/decisions/0103-audit-5-decisions.md` D5 and D25; `docs/decisions/0084-key-custody-model.md`; `docs/decisions/0113-update-trust-software-approval.md`; `docs/decisions/0115-zero-nine-in-one-week.md` item 6; `docs/decisions/0123-rebase-release-0-10-rows-7-and-25.md` items 2 and 4; `docs/operations/release-1.0.md` sections 4.2 and 5; `docs/architecture/doc_pipeline.md` PB5b and PL18; `docs/operations/secrets.md` sections 1.4, 2 (KC1 to KC8), 3 (RL5, RL8) and 4.1; `docs/architecture/doc_kernel_profile.md` D41 and its key lifecycle table (MOK).

## Global Constraints

- English for everything committed, enterprise tone, Conventional Commits; no attribution, no model names, no co-author trailers.
- Base every worktree on `origin/iso-v0` and report its commit; never push to `iso-v0` or `main`; one logical change per commit.
- Stop-and-ask areas (`AGENTS.md`): signing, keys, Secure Boot and MOK (`forge/specs/azoth/keys/`, `system/keys/`, `system/sign-images.sh`, `system/promote.sh`, `forge/scripts/sign_attest.sh`, jobs that use `signing-kernel`, `signing-images` or `signing`), and the verification path of `athanor-update`. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* `system/trust-root/` too; the pull request that creates it adds the path to `scripts/merge_card_categories.json` and `system/AGENTS.md`. Every task that touches one of them starts with a **maintainer checkpoint** step and does not go past it until the maintainer approves in the conversation.
- The agent never sees, lists or reads key material: no file under `forge/specs/azoth/keys/` or `system/keys/` is opened, no private key, no `.env*`, no credential store. Key generation, the backup and `gh secret set` are the maintainer's, offline (`doc_update_trust.md` D3, `secrets.md` KC3). Tests use throwaway keys derived inside the test, as `check.rs` `key_lifecycle` does, or created and deleted by `tests/vectors/make.sh`.
- No fake security: a not-after date or a revocation is checked by real signature verification over the root's statement, or the key is not trusted. Never an unconditional `Ok`.
- No `|| true`, no `continue-on-error`, no `2>/dev/null` that hides an error; no new `unwrap()`, `expect()` or `panic!` outside tests (`verify.py panics`).
- Docs under `docs/`, `scripts/verify.py` and `forge/config/packages.json` change only through an exact-match replacement script, then `git diff --numstat`.
- Builds at most 4 CPU threads (`taskset -c 0-3 cargo test -j 4`), cargo targets under `/var/tmp`, and only with at least 6 GiB of `MemAvailable`; one VM at a time.
- **Row 7 is ready** (maintainer's decision of 2026-10-22, applied to the whole row in 1.0) when Tasks A1 to B6 and Steps 1 to 3 of Task B7 are done (Tasks B4b and B6 run inside Step 3), the release steps of Tasks B4a, B4b and B7 are merged, the dev-VM acceptance of Task B6 is green on the 1.0 candidate, and the 1.0 release run signs under the hierarchy with the key Task B1 names. Steps 4 to 6 of Task B7 follow at the first release after 1.0.

## State on 2026-10-22

- `cargo test -p athanor-update key_lifecycle` (commit `test(update): image key rotation and removal from the policy (row 7)`), with throwaway keys derived in the test:
  - a key the policy names at the check verifies the booted image (`verified`, reason `signature`) and its release attestation (security class): UT2, UT5;
  - during a rotation either key in the policy verifies: UT3;
  - a key removed from the policy verifies nothing it signed before (`verified` false, reason `key-not-in-policy`; the attestation reads as feature class): UT2, UT3. This is the withdrawal of trust a rotation relies on, and the one the retirement of key 1 relies on (Task B7). The other one UT2 defines while the hierarchy does not exist, the out-of-band `athanor-update recover-key` (acceptance item 10), is covered by the dev-VM stage `recover`.
- Not written: a key past its not-after date, and a key revoked by the root (Task B3). See "Gap in UT2".
- Key 2 exists: `secrets.md` section 4.1 step 1 says it was generated into the KC2 backup, `signing-images` holds it as SEC3 and SEC4, and its public half is committed as `system/keys/athanor-image-2.pub` (`git ls-files system/keys`). It is used as it is and never regenerated; no release has been signed with it. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* key 2 is retired unused, so this line, Task B2 and its check no longer hold for it: Task B2 generates the root pair and the first online key, P-384, with the commands of `secrets.md` section 1.4, signs the online key's statement with both root keys, commits the root's public halves to `system/trust-root/` and the statement where Task B1a decides, and uploads the online key to `signing-images`. If Task A2 can write the private half of key 2 to the drives, it stays there until Task B7 Step 2 is met, and is then destroyed.
- The LUKS2 key backup of KC2 is not made yet (maintainer, 2026-10-22), although `secrets.md` section 4.1 step 1 says key 2 was generated into it. Task A2 makes the backup and settles that discrepancy.
- Release 0.10 is signed with key 1 (maintainer, 2026-10-22); `release-1.0.md` still places row 7 and key 2 in 0.10 until Task A1 merges.

## Gap in UT2 (part B, Task B1)

UT2 does not define enough to test an expired or a revoked key without guessing:

1. **Where the not-after date is read.** UT2 says the root signs the online key "with a not-after date, and a timestamp". It names no file, format or field. The policy of UT3 lists keys as `sigstoreSigned` requirements with `keyPaths`, and that requirement carries no not-after date and no revocation list; `athanor-update` reads keys from the same `keyPaths` (`policy.rs` `scopes`, `check.rs` `policy_keys`).
2. **Where the revocation is read**, and how a machine receives a revocation the root signed after its image was built: UT2 says only "the root revokes an online key".
3. **Which clock decides.** "Stops trusting one at its not-after date at the latest" leaves open whether the date is compared with the check time (`Context::now`), the image's build time, or the timestamp the root signed, and what a machine whose clock is wrong does.
4. **What the result is.** No reason of the closed list of the trust state (`athanor-trust-state` `Reason`) and no `ErrorCode` names an expired or a revoked key. Today a key outside the policy gives `key-not-in-policy` for the booted image and `refused` with the error code `policy` for a download (acceptance item 4); UT2 does not say whether an expired or revoked key gives the same states or new ones.
5. **Who enforces it.** The download gate is containers/image, through `bootc --enforce-container-sigpolicy` and the policy of UT3; `athanor-update` recomputes "verified" (UT5) and the class of the attestation (UT13) afterwards. UT2 does not say whether an expired or revoked key must already be refused by the download gate, or only by `athanor-update`.
6. **The MOK interim key set.** "A signed key set with a not-after date and revocation" names no signer, format, reader (shim, the kernel, a userspace check) or result.

Task B1 closes these points; Task B3 turns each answer into a test before any code.

## Review Focus

1. **The rotation order** (secrets.md section 4.1 as amended): a machine that skipped the transitional release is moved with `athanor-update recover-key`, and the dev-VM stages `rotate` and `recover` prove it. Test in Task B6. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* `recover-key` of 0.10 accepts P-256 keys alone, so 0.11 is a mandatory stop: the machine is moved to the retained 0.11 image as `secrets.md` section 4.1 states (`doc_update_trust.md` item 32).
2. **A machine whose clock is wrong** (RTC reset to 1970, set years ahead). Expected: whatever Task B1 decides, a clock set back never makes an expired key trusted again without the root's statement, and the result is a named state, not a silent pass. Test in Task B3.
3. **A revocation that reaches the machine after the image it revokes was staged.** Expected per Task B1; the staged deployment is not applied on a key the machine knows is revoked. Test in Task B3.

---

## Part A: before 2026-11-16, out of 0.10

### Task A1: Move row 7 and key 2 to 1.0 in the release plan (maintainer checkpoint: approved document, release points)

`release-1.0.md` section 5: "only a decision record changes its order or its release points". ADR-0123 item 4 moves a row only when it "is not ready by the Fedora 44 decision point"; this move is a decision taken before that point, and it reverses ADR-0123 item 2 ("0.10 is the key-2 release on `:stable`"). So a short decision record amends ADR-0123 item 2, and the pull request names it and ADR-0123. 0.10 is the last 0.x row of `release-1.0.md` today, so the transitional release is a new 0.x row after it; section 5 reserves release points to a decision record, so the same record adds that row.

**Files:**
- Create: `docs/decisions/<next number>-row-7-and-key-2-in-1-0.md`, short: decision of the maintainer of 2026-10-22; 0.10 stays on key 1; row 7 and key 2 move to 1.0 with a single rotation from key 1 to the hierarchy; the last 0.x release before 1.0 is the transitional release, signed with key 1 and carrying the new trust anchor; 1.0 is the first release signed under the hierarchy; key 1 is retired and PB5b closes at the first release after 1.0; the transitional release is a new 0.x row after 0.10 (for example 0.11), whose name and scope the maintainer chooses at Step 1, and it carries only the new trust anchor signed with key 1 plus whatever else the maintainer assigns to it; 0.10 is untouched apart from dropping row 7; ADR-0103 D25 kept; amends ADR-0123 item 2, which closes PB5b with 1.0; the reason (no not-after or revocation field in `policy.json`, the UT2 amendment, code and ceremony do not fit before 2026-11-16)
- Modify (exact-match script): `docs/decisions/README.md` (the index), `docs/decisions/0123-rebase-release-0-10-rows-7-and-25.md` (an "amended by" note on item 2, if the index convention asks for one), `docs/operations/release-1.0.md` (the status line; the release counts and lists of sections 1, 4, 4.2 and 5; row 4 and row 7 of section 2, the sentence on the LUKS2 backup in section 4, the 0.10 row, a new transitional 0.x row and the 1.0 row of section 4.1, the row 7 entry of section 4.2)

- [ ] **Step 1: Maintainer checkpoint.** Draft the record and the exact replacement text in this task, not before. Ask the maintainer for the name and scope of the transitional 0.x release. In `release-1.0.md`, first grep the file for every count and list of the releases before 1.0 (`grep -n -i -E 'three|four|third|fourth|0\.10' docs/operations/release-1.0.md`) and update each; on 2026-10-22 they are: the status line (revision 4, the releases it names); section 1, "Release 0.9 ships on Fedora 43; the rebase ships as release 0.10" and "Until 1.0, each later Fedora rebase ships as a release 0.x of its own", which must not read as if a rebase were the only 0.x after 0.10; section 4, "Three releases lead to 1.0: 0.3, then 0.9 … then 0.10", which becomes four with the transitional release named; section 4.2, row 13's "cosmic-comp with patches 1 and 2 is 0.9 and 0.10", which gains the transitional release; and section 5, "[ADR-0121] and [ADR-0123] added 0.10, the third of section 4", which gains the new record adding the transitional release, the fourth. Then: row 7 drops "in 0.10"; row 4's ":latest signed with no approval from step 3 of the image key rotation" says that step 3 is the switch of Task B4b, merged after the transitional release and before 1.0 is signed; the sentence that the key hierarchy "waits for the maintainer's LUKS2 key backup, which is done in the week of 2026-10-09" says the backup is not made yet and is Task A2; the 0.10 row drops "row 7 (key hierarchy, not-after and revocation) with the image key rotation (PB5b), its key ceremony and key 2" and the mention of row 7 in its check, and changes nothing else; a new 0.x row after 0.10 is the transitional release (signed with key 1, the new trust anchor in its policy, and only what else the maintainer assigns); the 1.0 row carries row 7, key 2 and the first release signed under the hierarchy, and its "PB5b closes here when an earlier release carried key 2" becomes "PB5b closes at the first release after 1.0"; section 4.2 states that 0.10 stays on key 1, that key 2 arrives with the hierarchy in 1.0, and that key 1 is retired and PB5b closes at the first release after 1.0, citing the record and D25. All of it in the same pull request. Show the draft and stop until the maintainer approves it.
- [ ] **Step 2: Write** the record and the approved text with an exact-match replacement script under `.scratch/`.
- [ ] **Step 3: Check.** Run `python3 scripts/verify.py docs decisions paths` and `git diff --numstat`. Expected: all pass; only the replaced lines changed.
- [ ] **Step 4: Commit** `docs(release): move row 7 and image key 2 to 1.0 (ADR-0123 item 2 amended)`. The pull request names the new record and ADR-0123 and needs the maintainer's approval.

### Task A2: Make and prove the LUKS2 key backup (maintainer only)

UT2 and ADR-0103 D5: the hierarchy depends on the LUKS2 backup of the keys (maintainer, 2026-10-22: made now). It comes before any ceremony and any rotation.

- [ ] **Step 1: Maintainer, offline.** Make both drives of `secrets.md` KC2: each a LUKS2 volume holding the private keys and passphrases of section 1.4 that KC2 lists, key 2 and its password among them, and image key 1 as section 4.1 step 1 describes, with the KC7 fingerprint inventory. `secrets.md` section 4.1 step 1 says key 2 "was generated into the KC2 backup", but the backup does not exist yet: if key 2's private half, or any key KC2 lists, cannot be written to the drives, stop and tell the agent which, by name only, before any other task. For key 2 that means it is unrecoverable: a GitHub secret cannot be read back (`secrets.md` RL8), so the copy in `signing-images` is no backup. Task B1 then decides, with open question 1, between generating a new key under the hierarchy in the ceremony of Task B2 and rotating key 2 as RL8 says, while it still signs. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* key 2 is retired and is not rotated. If it cannot be written to the drives, it is lost, and Task B1a records that nothing replaces key 1 before 0.11.
- [ ] **Step 2: Maintainer.** Open each drive on another machine than the one that wrote it, with the passphrase typed, and compare each file by SHA-256 with the inventory (KC3, KC7).
- [ ] **Step 3: Maintainer.** Write the KC7 inventory and record the date in the private custody log; place the drives as KC2 says and write the sealed letter of KC8. Nothing is committed.
- **Check:** the maintainer states in the conversation that both drives opened on another machine and matched the inventory. No task of part B that uses a key starts without it.

## Part B: release 1.0, the key hierarchy and the rotation

### Task B1: Amend UT2 with the mechanism of the hierarchy (maintainer checkpoint: approved document, signing, keys)

**Files:**
- Modify (exact-match script): `docs/architecture/doc_update_trust.md` (UT2, UT3, section 6), `docs/operations/secrets.md` (sections 1.4, 2, 4.1, including step 1 on where key 2 is kept), `docs/architecture/doc_pipeline.md` (PB5b, if its close changes), `docs/architecture/doc_kernel_profile.md` (the MOK rows of the key lifecycle table, D41) if the MOK key set is specified there
- Create: a decision record under `docs/decisions/` if the amendment changes a decision

**Decided input** (maintainer, 2026-10-22): an online key lives 180 days; the maintainer renews it with the offline root at 90 days.

- [ ] **Step 1: Maintainer checkpoint.** Present the six points of "Gap in UT2" and open question 1. Write nothing until the maintainer has answered each in the conversation. The amendment takes the answers and the decided input verbatim; it does not choose a format for the maintainer.
- [ ] **Step 2: Write the amendment** with an exact-match replacement script under `.scratch/`: the online key's lifetime and renewal, the role of key 2, the order of the rotation as decided on 2026-10-22 (transitional last 0.x release, 1.0 under the hierarchy, key 1 retired and PB5b closed at the first release after 1.0), where the not-after date and the revocation are read, which clock decides, the reason and error code of each outcome, who enforces it, the MOK key set, and acceptance items for an expired key, a revoked key and a key valid at the check time.
- [ ] **Step 3: Check.** Run `python3 scripts/verify.py docs decisions` and `git diff --numstat`. Expected: both pass; only the replaced lines changed.
- [ ] **Step 4: Commit** `docs(update): specify the image key hierarchy and the MOK key set (UT2)`. The pull request needs the maintainer's approval as any approved-document change does; no later task of part B starts before it merges (ADR-0115 item 6).

### Task B1a: Settle the hierarchy in the pipeline and the runbooks (maintainer checkpoint: approved document, signing, keys)

*Added on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160).* A revision of `doc_update_trust.md` K8, of `secrets.md` and of `doc_pipeline.md`, approved before Tasks B2, B3, B4a, B5 and B6 start and before release 0.11. It answers each point below against the code, and each answer names its files, its test and the task that builds it. Tasks B2 to B7 are then aligned with it.

- [ ] **Statements.** Where the statements, the revocation list and the record of the digests an old key signed are committed, and their format. The command that writes and signs a statement or a revocation list with both root keys, offline, and the one that verifies it, which tool verifies ML-DSA-87, and in which jobs.
- [ ] **Readers.** What `system/verify-images.sh`, `system/kernel-artifacts.sh`, `scripts/ci/release_attestation.py` (`prior`, `verify`, and `class`, which `forge/test/iso/serve_candidate.sh` calls) and `scripts/ci/promotion-record.sh` receive. A flat directory of keys cannot say that a key verifies some digests only; two of them select files by name; the record of a promotion must cover every file the verification reads.
- [ ] **An empty `system/keys/`.** Key 2 leaves in 0.11 and key 1 after 1.0, and the directory then holds no key. What replaces it in `system/sign-images.sh`, `system/Containerfile`, `render-policy`, `scripts/verify.py` (`shipped`, and `image_key_rotation` of the D43 lint), `scripts/switch-verified.sh`, `.github/workflows/release.yml` and the path filter of `.github/workflows/system-image-check.yml`. Which task removes key 2 before 0.11.
- [ ] **Key 1 leaked after 0.11 is promoted.** How a machine up to 0.10 is moved when the release that answers the leak carries no key it knows (KC5), and which image it moves to, since the retained 0.11 is signed with the leaked key.
- [ ] **Key 1 lost or leaked before 0.11.** Which job signs 0.11 with key 2 restored from a drive, which keys that image carries, and how the drill proves key 2 can be restored; or that there is no such procedure, and key 2 is destroyed at the ceremony.
- [ ] **Publishing outside a release.** How a statement and a revocation reach machines when no release runs, and how digests already published, `:stable` and `stable-previous` included, are signed again with a new key. KC5 receives the commands.
- [ ] **`recover-key` for the root pair** (K7, item 34): the task that builds it, before release 0.11, which ships it.
- [ ] **P-256 leaves `athanor-update`** with key 1: the task that removes it, after Task B7 Step 5.

### Task B2: Key ceremony for the offline root and the first online key (maintainer only: keys, signing)

Key 2 is used as it is and never regenerated (`secrets.md` section 4.1 step 1). What is new is what Task B1 and open question 1 decide: expected, the offline root and the first online key. Needs the backup of Task A2.

*Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* the steps below change as follows.

- It starts once Task B1a is approved and its signing and verifying commands have merged, with tests on throwaway keys. The measurements of "What precedes the ceremony" in `doc_update_trust.md` section 4 use them.
- Step 2 also generates the root pair (`secrets.md` section 1.4), signs the first online key's statement and verifies it before anything is uploaded. KC3 then compares SEC3 with that statement.
- Step 3: each renewal also signs and commits the new key's statement, and records the digests the old key signed that the pipeline still reads (`doc_update_trust.md` K8, rule 4).
- Step 4 commits the root's two public halves under `system/trust-root/`, the statement where Task B1a decides, and nothing under `system/keys/`.
- Check: the verifying command accepts the committed statement and refuses it with either root signature removed, in place of the comparison with key 2 and of the new files under `system/keys/`.

- [ ] **Step 1: Maintainer checkpoint.** Name what is generated, from Task B1's text and the answer to open question 1, and the role key 2 takes. Stop until approved.
- [ ] **Step 2: Maintainer, offline.** Generate on tmpfs with the preamble of `secrets.md` section 1.4 and follow KC3 in order: write each key to both drives, close, unplug, reopen with the passphrase, compare by SHA-256; derive each public key (`cosign public-key --key <file>` with `COSIGN_PASSWORD`) and compare it with the file to be committed; sign and verify a test blob. Only then, and only for a new key that Task B1 says signs in CI, `gh secret set COSIGN_PRIVATE_KEY --env signing-images --repo ars-regia/athanor < <file>` and `gh secret set COSIGN_PASSWORD --env signing-images --repo ars-regia/athanor`; then shred the plaintext. If key 2 stays the signing key, nothing is uploaded. The root's private half is never uploaded (UT2: offline root).
- [ ] **Step 3: Maintainer.** Record the fingerprints in the KC7 inventory, and renew the sealed letter of KC8 if a drive moved. Put the renewal of the online key, at 90 days with the offline root, in the maintainer's calendar; each renewal repeats Steps 2 and 3 for the new online key.
- [ ] **Step 4: Commit** the public halves only, in the place Task B1 names (`system/keys/` today), as `feat(keys): add the image key root (UT2)`, with the names Task B1 gives. The maintainer commits or names the files; the agent does not open them.
- **Check:** `gh api repos/ars-regia/athanor/environments/signing-images/secrets --jq '.secrets[].name'` lists `COSIGN_PRIVATE_KEY` and `COSIGN_PASSWORD`; `python3 -B -m unittest discover -s forge/specs/athanor-update/tests` (`test_render_policy.py`) and `python3 scripts/verify.py shipped` pass with the new public files; key 2's fingerprint in the KC7 inventory is unchanged.

### Task B3: Read the not-after date and the revocation in `athanor-update` (maintainer checkpoint: verification path)

**Files:** from Task B1; expected `forge/specs/athanor-update/athanor-update-1.0.0/src/policy.rs`, `check.rs`, `sigobj.rs`, `attestation.rs`, and `athanor-trust-state` if a reason is added.

- [ ] **Step 1: Maintainer checkpoint.** Name the files and the rules from Task B1. Stop until approved: this is the verification path.
- [ ] **Step 2: Write the failing tests** in `check.rs` `key_lifecycle`, beside the three of 2026-10-22, with keys derived in the test: an image and an attestation signed with an online key past its not-after date; one signed with a revoked key; the boundary, a key whose not-after date is the check time and one second after it (the inclusive side as Task B1 states); a root statement that does not verify; and each clock case of Review Focus 2. Each test name cites the UT2 item; each asserts the reason and error code Task B1 names.
- [ ] **Step 3: Run** `CARGO_TARGET_DIR=/var/tmp/athanor-wt/target-row7 taskset -c 0-3 cargo test -j 4 -p athanor-update key_lifecycle`. Expected: the new cases FAIL, the three existing ones PASS.
- [ ] **Step 4: Implement** exactly the rules of Task B1.
- [ ] **Step 5: Run** the Step 3 command, `cargo test -j 4 -p athanor-update -p athanor-trust-state`, `cargo clippy -p athanor-update --all-targets -- -D warnings`, `python3 scripts/verify.py panics`. Expected: PASS.
- [ ] **Step 6: Commit** `feat(update): stop trusting an expired or revoked image key (UT2)`. Then update the check column of row 7 in `release-1.0.md`: the cases exist, "to add" goes (a pull request that only turns a "to add" into a check needs no record, section 5).

### Task B4a: Prepare signing under the hierarchy, no switch (maintainer checkpoint: signing)

Merges before the transitional release, and changes nothing that release is signed or verified with: `sign-images` still runs with key 1, and `sign-images.sh` and `promote.sh` still verify against the keys of the checkout (`secrets.md` section 4.1 step 2).

- [ ] **Step 1: Maintainer checkpoint.** Name `system/sign-images.sh`, `system/verify-images.sh`, the `sign-images` job of `.github/workflows/release.yml`, `.github/settings/environments.json` and the D43 lint of `scripts/verify.py`, and what Task B1 requires the release to publish (a root-signed statement of the online key, a revocation list). Stop until approved. No step uses a key; the first real signature happens in a release run the maintainer dispatches.
- [ ] **Step 2: Write the failing tests** in `system/tests/test_sign_images.py` and `scripts/tests/test_verify_signing.py` for what Task B1 requires the release to publish, and that a release signed with key 1 still passes `sign-images.sh` and `promote.sh`.
- [ ] **Step 3: Implement** the publishing and the verification of the hierarchy behind the switch of Task B4b, keeping UT2's rule that the key is alone in its job.
- [ ] **Step 4: Run** `python3 -B -m unittest discover -s system/tests`, `python3 -B -m unittest discover -s scripts/tests`, `python3 scripts/verify.py workflows`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(release): prepare signing under the image key hierarchy (UT2)`.

### Task B4b: Switch signing to the hierarchy (maintainer checkpoint: signing)

*Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* here and in Task B4a, `sign-images.sh` signs and verifies nothing. Step 2 below therefore tests `system/verify-images.sh`, which refuses an image signed with key 1 in its own job and before any tag moves (`doc_update_trust.md` K8, item 33). This task also commits the record of the digests key 1 signed that the pipeline still reads.

`secrets.md` section 4.1 step 3. Merges inside Task B7 Step 3: after the transitional release is promoted and the machines meant to keep updating have booted it (Task B7 Step 2), and before 1.0 is signed. Merged earlier, it makes `sign-images.sh` and `promote.sh` refuse the transitional release.

- [ ] **Step 1: Maintainer checkpoint.** Confirm that Task B7 Step 2 is done. Name the `sign-images` job of `.github/workflows/release.yml`, `system/sign-images.sh` and `.github/settings/environments.json`. Stop until approved.
- [ ] **Step 2: Write the failing tests** in `system/tests/test_sign_images.py`: an image signed with key 1 fails `sign-images.sh`'s own verification, which checks against the trust anchor Task B1 names alone.
- [ ] **Step 3: Implement** the switch: `sign-images` signs with the key Task B1 names, in `signing-images`.
- [ ] **Step 4: Run** `python3 -B -m unittest discover -s system/tests`, `python3 scripts/verify.py workflows`, `python3 scripts/github-settings/ghsettings.py diff`. Expected: PASS, and the diff shows only the environment change.
- [ ] **Step 5: Commit** `ci(release): sign the system images under the image key hierarchy (secrets.md 4.1 step 3)`.

### Task B5: The MOK interim key set (maintainer checkpoint: Secure Boot, MOK, keys)

- [ ] **Step 1: Maintainer checkpoint.** Name the files Task B1 points at (expected under `forge/specs/azoth/` and `doc_kernel_profile.md` D41). Stop until approved. The agent does not open `forge/specs/azoth/keys/`.
- [ ] **Step 2: Write the failing tests** for an expired and a revoked entry of the key set, with throwaway certificates generated in the test.
- [ ] **Step 3: Implement** exactly the rules of Task B1.
- [ ] **Step 4: Run** the checks `forge/specs/azoth/AGENTS.md` names for the area. Expected: PASS.
- [ ] **Step 5: Commit** `feat(kernel): MOK key set with a not-after date and revocation (D5)`.

### Task B6: Dev-VM acceptance for the rotation, an expired and a revoked key

Step 1 can land any time after Task B1 (*amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* after Task B1a; its stages also cover items 27, 29, 31, 32 and 34 of `doc_update_trust.md`, and run a first time on the 0.11 candidate, before Task B7 Step 2, as the row of 0.11 in `release-1.0.md` requires); Step 2 runs inside Task B7 Step 3, after Task B4b merges, on the 1.0 candidate built with Task B4b merged. The harness signs and verifies with its own throwaway key pair, as stages `rotate` and `recover` do today; the release key first signs in the 1.0 release run of Task B7 Step 3, after this step.

- [ ] **Step 1: Add stages** to `scripts/devvm/acceptance/run.sh` for the acceptance items Task B1 adds (an expired key, a revoked key), with a throwaway key pair made in the harness as stages `rotate` and `recover` do today.
- [ ] **Step 2: Run** `scripts/devvm/acceptance/run.sh` (stages `rotate`, `recover` and the new ones; acceptance items 6 and 10 of `doc_update_trust.md` and those of Task B1; *amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* item 34 in place of item 10) on the 1.0 candidate, one VM, no runner build beside it, and `CARGO_TARGET_DIR=/var/tmp/athanor-wt/target-row7 taskset -c 0-3 cargo test -j 4 -p athanor-update key_lifecycle`. Expected: every stage prints `PASS`, and every case passes.
- [ ] **Step 3: Commit** `test(update): dev-VM acceptance for an expired and a revoked image key (UT2)`.

### Task B7: The rotation and the close of PB5b (maintainer: `signing-images`, `release`)

The single rotation from key 1 to the hierarchy, in the order of UT3 and `secrets.md` section 4.1 as Task B1 amends it, in the order the maintainer decided on 2026-10-22, then `doc_pipeline.md` PB5b: a release signed under the new key alone was promoted to `:stable` and one more release followed; `athanor-image-1.pub` is gone from `system/keys/`; the live environments and `environments.json` list `signing-kernel`, `signing-images` and `release` only; `MOK_PRIVATE_KEY` is absent.

- [ ] **Step 1: Maintainer checkpoint.** Confirm that Tasks A1, A2, B1 to B3, B4a, B5 and Step 1 of Task B6 are done, and that the transitional release is the 0.x row Task A1 added. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* confirm also that Task B1a is approved and the tasks it adds for 0.11 are done, `recover-key` for the root pair and the removal of `athanor-image-2.pub` among them, and that the stages of Task B6 pass on the 0.11 candidate.
- [ ] **Step 2: Transitional release, the last 0.x before 1.0.** That release, signed with key 1, whose policy carries the trust anchor Task B1 names is promoted to `:stable`, and the maintainer decides that the machines meant to keep updating have booted it (`promote.sh` cannot tell). D25 holds: no release is signed with key 2 before this point. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* once this step is met, the maintainer destroys the private half of key 2 on both drives, unless Task B1a had it destroyed at the ceremony. Maintainer: approve `sign-images` and the promotion in `release` (`gh run list -R ars-regia/athanor --workflow release.yml --limit 3`, the approval in the run's page, and `gh workflow run promote-stable.yml -R ars-regia/athanor` per its inputs).
- [ ] **Step 3: 1.0, the first release under the hierarchy.** Merge Task B4b; run Step 2 of Task B6 on the 1.0 candidate; then the 1.0 release run signs with the key Task B1 names; the promotion to `:stable` takes the `release` approval. Check: `system/verify-images.sh` with the new trust anchor alone on its digests, and the evidence of UD4 on the same digests.
- [ ] **Step 4: Maintainer checkpoint.** Removing key 1 and deleting `signing` are signing and destructive changes. Stop until approved.
- [ ] **Step 5: Retire key 1** at the first release after 1.0, which closes PB5b: the maintainer removes `system/keys/athanor-image-1.pub` or names the commit; drop the `signing` alias of `scripts/verify.py`; update `environments.json`; commit `chore(keys): retire image key 1 (secrets.md 4.1 step 4, PB5b)`.
- [ ] **Step 6: Maintainer.** Delete the environment: `gh api -X DELETE repos/ars-regia/athanor/environments/signing`.
- **Check:** `python3 scripts/github-settings/ghsettings.py diff` reports no drift; `gh api repos/ars-regia/athanor/environments --jq '.environments[].name'` prints `signing-kernel`, `signing-images`, `release` and the non-signing environments only; `gh secret list -R ars-regia/athanor --env signing-kernel` has no `MOK_PRIVATE_KEY`; `python3 scripts/verify.py shipped` and the `rotate` stage pass without key 1.

## Open questions for the maintainer

1. **What role does key 2 take in the 1.0 hierarchy?** (Task B1.) Key 2 exists and is not regenerated: `secrets.md` 4.1 makes it a plain cosign key in `signing-images`, listed in `keyPaths`. UT2 has machines pin an offline root and trust short-lived online keys under it. Is key 2 the root, the first online key, or a key the hierarchy replaces? If Task A2 finds key 2 cannot be written to the backup, it is unrecoverable (RL8), and the answer is a new key under the hierarchy or a rotation of key 2 per RL8. *Answered on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):* the hierarchy replaces key 2, which signs nothing (ADR-0160 item 5).
2. **Decided (maintainer, 2026-10-22): the order of the rotation.** The last 0.x release before 1.0 is the transitional release, signed with key 1 and carrying the new trust anchor; 1.0 is the first release signed under the hierarchy; key 1 is retired, and PB5b closes, at the first release after 1.0 (Tasks A1, B1, B7). The transitional release is a new 0.x row after 0.10, named at Task A1.
3. **The six points of "Gap in UT2"** (Task B1): where the not-after date and the revocation are read, which clock decides, the reason and error code of each outcome, whether the containers/image download gate or only `athanor-update` enforces them, and the MOK key set's signer, format and reader.
