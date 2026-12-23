# Decision records

Each file in this directory records one decision taken by the maintainer, in the
order it was taken. The records replace the decision log that used to live outside
the repository (A2-34); [log.md](log.md) lists the maintainer's decisions by date, newest first, and points to where each
is recorded. It is an index of dates, not a record.

## When to write a record

Write a record when a decision fixes how Athanor is built, shipped, secured or run,
and a later reader would otherwise have to ask why. Typical cases are a choice between
options in a specification, a change of direction, an accepted risk, and a rule for
contributors. Do not write one for a bug fix or a change that follows from an existing
record.

## Template

Files are named `NNNN-<slug>.md`. `NNNN` is a global sequence in decision order. The
`id` is the stable citation used in specifications and issues; it never changes.

```markdown
---
id: A2-99
title: "Short imperative title"
date: 2026-01-31
status: accepted
issues: [123]
areas: [update, security]
---

# NNNN. Short imperative title

## Context

Only what the decision and the issues and specifications it names say.

## Decision

The decision text, faithful and complete. Bundled decisions stay in one record as
sub-items.

## Consequences

What it changes and where. Name the specification documents that apply it.
```

`status` is `accepted`, `superseded by <id>` or `amended by <id>` (several ids may be
listed, separated by commas).

## Superseding and amending

Never edit the decision text of an accepted record. To replace or amend a decision,
write a new record that names the old one in its Context, then change only the `status`
line of the old record to `superseded by <new id>` or `amended by <new id>`. A record
that amends only part of another says which part in its Consequences.

## Who owns which decision

A decision lives in one document, the one that owns its kind. Every other document cites it and
does not restate it.

| Kind of decision | Owner |
| --- | --- |
| A direction: what Athanor is, what it refuses, how it is built, shipped, secured or run | The decision record (ADR) |
| A contract: the interfaces, behaviour, limits and tests of a component | The specification, `docs/architecture/doc_<area>.md` |
| What is in which release | `docs/operations/release-1.0.md`, and only that document |

- **Release placement.** `docs/operations/release-1.0.md` is the only owner of release
  placement. The records decide the changes (for example ADR-0141 decisions 2 and 4, ADR-0138
  and ADR-0135) and `release-1.0.md` states the result (its sections 2 to 4). A record that
  moves something between releases is a decision of direction, and `release-1.0.md` takes its
  result in the same pull request; a specification that needs a placement cites that document
  and does not state one.
- **Amendments.** A record is never amended inside itself: an `## Amendment` heading in a
  decision record is refused, except in the three records that
  `forge/config/decision-amendment-kept.txt` names (ADR-0121, ADR-0122 and ADR-0126). That list
  only shrinks: against the base it adds no entry, and an entry whose record is gone or has
  lost the heading fails. An amendment is a new record that names the one it amends, and the old
  record's `status` then reads `amended by <new id>` ("Superseding and amending", above). A
  claim in a document under `docs/` outside this folder that "ADR-X amends ADR-Y" is true only while the status of
  ADR-Y names ADR-X, and a claim about a number that has no record fails.
  `scripts/verify.py decisions` checks all of it. The check knows a record by its front-matter
  id and by `ADR-NNNN`, its file number, reads each list item as a sentence of its own, and
  skips code fences. It reads "X amends ADR-Y", "amends item 2 of ADR-Y", "amends decision 3
  of ADR-Y", "amends D12 of ADR-Y", "ADR-Y as amended by ADR-X" and "ADR-Y item 6, amended by
  ADR-X", with a link (`[ADR-Y](path)` too), backticks or bold around the id and with "ADR 0044"
  spelled with a space; X is the subject of the clause: for "which amends" the nearest ADR
  before the pronoun, and when the clause names none or two joined by "and", the status of
  ADR-Y only has to read `amended by`. It does not read a negation ("never amends", "does not
  amend", "is not amended by", "or amend" after a negation), a modal form ("may", "would"), a
  hypothesis word followed by the id, then only auxiliaries or adverbs, then the verb ("If
  ADR-X amends", "whether ADR-X later amends", "if ADR-Y is ever amended by"), a second target
  after one `amends`, "amended" without `by ADR-X` (a date, or a specification item as in "VL8
  as amended by ADR-0077"), an id that is not `ADR-NNNN` (A2-1, W1-OLD) or that continues
  (ADR-00011, ADR-0001-x), "amends the text, the revision or the decision of ADR-Y", "which
  ADR-X amends", "amended by" more than 60 characters after the target, `amends "ADR-Y"` or
  `amended by "ADR-X"` in quotes, or `_ADR-Y_`. A relative clause reads "which" or "that" with
  at most three words before the verb. Any other shape is read as a claim with the first
  ungoverned ADR as its subject: a conditional or a relative clause that the check misreads
  passes only when the status of ADR-Y already names that subject, and otherwise fails and the
  sentence is reworded; it never passes unread. Without a base, and on the first pull request,
  when the base lacks the list file, the ratchet against the base is skipped with a note.

## Approval

The maintainer approves every record. Once CODEOWNERS defines areas, the owner of the
area approves records tagged with it.

## Checks

`python3 scripts/verify.py decisions` verifies the front matter of every record, that
ids are unique, that this index lists every record and nothing else, and that every
`superseded by` or `amended by` target exists. It also checks the two ways
a record is amended (see "Who owns which decision"): no `## Amendment` heading outside the
three kept records, and every "ADR-X amends ADR-Y" of a document under `docs/` outside this folder is
confirmed by the status of ADR-Y.

## Index

| Id | No. | Title | Status | Areas |
| --- | --- | --- | --- | --- |
| W1-ACCESSIBILITY | 0001 | [doc_accessibility decisions (wave 1)](0001-wave1-accessibility.md) | amended by ADR-0133 | accessibility, shell |
| W1-OSD | 0002 | [doc_osd decisions (wave 1)](0002-wave1-osd.md) | amended by A2-1 | shell, osd |
| W1-LOCK | 0003 | [doc_lock_and_prompts decisions (wave 1)](0003-wave1-lock-and-prompts.md) | amended by A2-1, A2-6, A2-7 | security, shell |
| W1-DISKS | 0004 | [doc_disks decisions (wave 1)](0004-wave1-disks.md) | amended by A2-14, A2-16 | storage, security |
| W1-LANGUAGES | 0005 | [doc_languages decisions (wave 1)](0005-wave1-languages.md) | accepted | shell, i18n |
| W1-FILES | 0006 | [doc_files decisions (wave 1)](0006-wave1-files.md) | accepted | shell, files |
| W1-RULINGS | 0007 | [Cross-document rulings after wave 1](0007-wave1-cross-document-rulings.md) | amended by A2-6, A2-7 | shell, security |
| W1-FOLLOWUP | 0008 | [Follow-up decisions after wave 1](0008-wave1-follow-up.md) | amended by ADR-0103 | shell, security, storage |
| W2-PORTAL | 0009 | [doc_portal decisions (wave 2)](0009-wave2-portal.md) | accepted | shell, portal |
| W2-SETTINGS | 0010 | [doc_settings decisions (wave 2)](0010-wave2-settings.md) | accepted | shell, settings, security |
| W2-FIRST-RUN | 0011 | [doc_first_run decisions (wave 2)](0011-wave2-first-run.md) | accepted | shell, installer, security |
| W2-RULINGS | 0012 | [Controller rulings on wave 2 conflicts](0012-wave2-controller-rulings.md) | accepted | shell |
| PHONE | 0013 | [No phone integration in release 1](0013-phone-no-release-1.md) | accepted | fleet, product |
| OVERVIEW | 0014 | [doc_overview decisions](0014-overview.md) | accepted | shell, compositor |
| SESSION-DAEMONS | 0015 | [doc_session_daemons decisions](0015-session-daemons.md) | accepted | shell, session, security |
| PUBLICATION | 0016 | [Publication of the wave 3 specifications](0016-publication-of-specifications.md) | accepted | docs, process |
| RA-1 | 0017 | [Dead documents deleted](0017-dead-documents-deleted.md) | accepted | docs |
| RA-2 | 0018 | [doc_cloud_mesh deleted now](0018-doc-cloud-mesh-deleted.md) | accepted | docs, fleet |
| RA-3 | 0019 | [Unsupported public claims removed](0019-public-claims-removed.md) | accepted | docs, security |
| RA-4 | 0020 | [NEXT.md replaced by a GitHub milestone](0020-next-md-leaves-the-repository.md) | accepted | process, docs |
| RA-5 | 0021 | [Old crates deleted](0021-old-crates-deleted.md) | accepted | shell, ci |
| RA-6 | 0022 | [athanor-updater-rs deleted](0022-updater-crate-deleted.md) | accepted | update |
| RA-7 | 0023 | [Cleanup of workflow, recipes, packages and bcachefs](0023-cleanup-four-items.md) | accepted | ci, packages |
| RA-8 | 0024 | [doc_core_daemons reduced to the Gatekeeper](0024-core-daemons-reduced.md) | superseded by RA-18 | security, docs |
| RA-9 | 0025 | [noexec exception for udisks mounts](0025-noexec-exception-for-udisks.md) | accepted | kernel, storage |
| RA-10 | 0026 | [Settings Firmware page uses fwupd directly](0026-settings-firmware-via-fwupd.md) | accepted | settings, update |
| RA-11 | 0027 | [Kernel :latest follows the default branch](0027-kernel-latest-follows-default-branch.md) | accepted | kernel, ci |
| RA-12 | 0028 | [ghcr.io/hr-mes literal: single documented exception](0028-ghcr-literal-single-exception.md) | accepted | ci |
| RA-13 | 0029 | [PR #120 brought onto iso-v0 by merge](0029-pr-120-onto-iso-v0.md) | accepted | docs, process |
| RA-14 | 0030 | [doc_build_system rewritten to the real pipeline](0030-build-system-doc-rewrite.md) | accepted | ci, docs |
| RA-15 | 0031 | [shell-features register check](0031-shell-features-register-check.md) | accepted | docs, shell |
| RA-16 | 0032 | [Project CLAUDE.md false statements fixed](0032-claude-md-false-statements.md) | accepted | docs, process |
| RA-17 | 0033 | [ebpf-sched stash dropped, leftovers removed](0033-ebpf-sched-stash-and-leftovers.md) | accepted | kernel, ci |
| RA-18 | 0034 | [Gatekeeper deleted entirely](0034-gatekeeper-deleted.md) | accepted | security |
| RA-DEFAULTS | 0035 | [Re-audit defaults kept without asking](0035-reaudit-defaults-kept.md) | accepted | docs |
| A2-1 | 0036 | [Shipped-image health block before stage 4](0036-shipped-image-health-block.md) | accepted | update, security |
| A2-2 | 0037 | [Secure Boot at 1.0 with a real MOK chain](0037-secure-boot-mok-chain.md) | accepted | signing, security |
| A2-3 | 0038 | [GPL-3.0-or-later for all own code](0038-licence-gpl-3-or-later.md) | accepted | docs, ci |
| A2-4 | 0039 | [Delivery repairs before 1.0](0039-delivery-repairs-before-1-0.md) | amended by ADR-0104 | update, ci |
| A2-5 | 0040 | [Security-class updates apply at the next shutdown](0040-security-updates-at-next-shutdown.md) | amended by ADR-0082 | update |
| A2-6 | 0041 | [Trusted path built on cosmic-comp PR #1441](0041-trusted-path-on-cosmic-comp.md) | amended by ADR-0092 | security, shell |
| A2-7 | 0042 | [SystemPrompter reuses the oo7 secret exchange](0042-system-prompter-reuses-oo7.md) | accepted | security, shell |
| A2-8 | 0043 | [bootc in two steps (D6 closed)](0043-bootc-in-two-steps.md) | amended by ADR-0076 | update, kernel, security |
| A2-9 | 0044 | [Three-tier threat model](0044-three-tier-threat-model.md) | amended by ADR-0086 | security, docs |
| A2-10 | 0045 | [Cleanup of dead packages, documents and units](0045-cleanup-of-dead-components.md) | amended by ADR-0073, ADR-0091 | packages, docs |
| A2-11 | 0046 | [DNS model: strict DNS over TLS](0046-dns-strict-dot.md) | amended by ADR-0079 | network, security |
| A2-12 | 0047 | [Fleet identity and transport](0047-fleet-transport-and-identity.md) | accepted | fleet, network |
| A2-10b | 0048 | [Tetragon made real](0048-tetragon-made-real.md) | amended by ADR-0103 | security, kernel |
| A2-10c | 0049 | [Keylime stays installed and disabled](0049-keylime-installed-disabled.md) | accepted | security, fleet |
| A2-13 | 0050 | [nixpkgs pin and Nix hardening](0050-nixpkgs-pin-and-nix-hardening.md) | accepted | nix, ci |
| A2-14 | 0051 | [Scope of the own applications](0051-own-apps-scope.md) | accepted | shell, packages |
| A2-15 | 0052 | [Firefox moves to Flatpak](0052-firefox-as-flatpak.md) | accepted | packages |
| A2-16 | 0053 | [Nix for every user](0053-nix-for-every-user.md) | amended by ADR-0103 | nix, packages, security |
| A2-17 | 0054 | [Audience and support window](0054-audience-and-support-window.md) | amended by ADR-0081 | product, update |
| A2-18 | 0055 | [Governance](0055-governance.md) | accepted | docs, security, process |
| A2-19 | 0056 | [No telemetry; report a problem](0056-no-telemetry.md) | accepted | security, shell |
| A2-20 | 0057 | [Session coherence](0057-session-coherence.md) | accepted | shell, session |
| A2-21 | 0058 | [Network privacy remainder of #143](0058-network-privacy-remainder.md) | accepted | network, security |
| A2-22 | 0059 | [Installer for 1.0: Anaconda web UI](0059-installer-anaconda-web-ui.md) | accepted | installer |
| A2-23 | 0060 | [authselect without nullok](0060-authselect-without-nullok.md) | accepted | security |
| A2-24 | 0061 | [Desktop minor decisions](0061-desktop-minor-decisions.md) | accepted | shell |
| A2-25 | 0062 | [Governance targets confirmed](0062-governance-targets-confirmed.md) | amended by ADR-0107 | security, process |
| A2-26 | 0063 | [Update policy](0063-update-policy.md) | amended by ADR-0082 | update |
| A2-27 | 0064 | [Signing approvals and MOK enrolment](0064-signing-approvals-and-mok-enrolment.md) | amended by A2-35, ADR-0080, ADR-0098 | signing, installer |
| A2-28 | 0065 | [Bazaar waits for the Fedora 45 base](0065-bazaar-waits-for-fedora-45.md) | accepted | packages, shell |
| A2-29 | 0066 | [Threat model path lists](0066-threat-model-path-lists.md) | accepted | security |
| A2-30 | 0067 | [Offline help with Yelp](0067-offline-help-yelp.md) | accepted | docs, shell |
| A2-31 | 0068 | [Session memory budget and prompter timing](0068-session-budget-and-prompter-timing.md) | accepted | session, security |
| A2-32 | 0069 | [Tetragon specification decisions](0069-tetragon-policy-decisions.md) | amended by ADR-0103 | security, kernel |
| A2-33 | 0070 | [Report-a-problem packaging](0070-report-a-problem-packaging.md) | accepted | shell, ci |
| A2-34 | 0071 | [Documentation and team model](0071-documentation-and-team-model.md) | amended by ADR-0074 | docs, process, ci |
| A2-35 | 0072 | [MOK enrolment page in the installer](0072-mok-enrolment-in-installer.md) | amended by ADR-0103 | signing, installer |
| ADR-0073 | 0073 | [Retire components without a product role](0073-component-verdicts.md) | amended by ADR-0087 | platform, security, build |
| ADR-0074 | 0074 | [Agent and contributor model](0074-agent-and-contributor-model.md) | amended by ADR-0145 | docs |
| ADR-0075 | 0075 | [Engineering gates](0075-engineering-gates.md) | amended by ADR-0143 | build, security |
| ADR-0076 | 0076 | [Platform scope for 1.0](0076-platform-scope-for-1-0.md) | amended by ADR-0148 | platform, security, build, docs |
| ADR-0077 | 0077 | [Desktop decisions from Audit 3](0077-desktop-decisions.md) | accepted | shell, apps, security |
| ADR-0078 | 0078 | [Fedora 45 is the next base, with Fedora 44 as the fallback](0078-fedora-release-target.md) | amended by ADR-0103 | platform |
| ADR-0079 | 0079 | [Captive portals under strict DNS over TLS](0079-captive-portals-under-strict-dot.md) | amended by ADR-0103 | network, security |
| ADR-0080 | 0080 | [Pipeline architecture](0080-pipeline-architecture.md) | amended by ADR-0088, ADR-0098, ADR-0104, ADR-0127 | build, signing, security |
| ADR-0081 | 0081 | [CRA compliance posture](0081-cra-compliance-posture.md) | amended by ADR-0103, ADR-0151 | security, update, product |
| ADR-0082 | 0082 | [Update control: postpone and opt-out](0082-update-control.md) | amended by ADR-0094 | update, security |
| ADR-0083 | 0083 | [One supported desktop; derived images stay open](0083-one-desktop-derived-images-open.md) | accepted | product, shell, update |
| ADR-0084 | 0084 | [The key custody model is definitive for the single-maintainer phase](0084-key-custody-model.md) | amended by ADR-0098 | security, process |
| ADR-0085 | 0085 | [Keyring prompter: the secret exchange comes from upstream oo7](0085-keyring-prompter-secret-exchange-source.md) | amended by ADR-0103 | security, shell |
| ADR-0086 | 0086 | [toolbox is not isolation; podman as container_t or the dev VM is](0086-toolbox-is-not-isolation.md) | accepted | security, apps |
| ADR-0087 | 0087 | [Keep athanor-attestation outside the workspace until its Keylime rewrite](0087-attestation-outside-the-workspace.md) | amended by ADR-0103 | security, build |
| ADR-0088 | 0088 | [Pipeline revision 2](0088-pipeline-revision-2.md) | amended by ADR-0098, ADR-0104, ADR-0137 | build, signing, security |
| ADR-0089 | 0089 | [Defaults that contact or listen are off until the person turns them on](0089-defaults-that-contact-or-listen.md) | amended by ADR-0103, ADR-0116, ADR-0142 | security, network |
| ADR-0090 | 0090 | [Account lockout through authselect's with-faillock](0090-account-lockout-faillock.md) | accepted | security |
| ADR-0091 | 0091 | [QEMU stays in the image for the runner and the development VM](0091-qemu-in-the-image.md) | accepted | packages |
| ADR-0092 | 0092 | [Carry cosmic-comp PR #1441 as our own patch; upstream first, never dependent on upstream](0092-carry-pr-1441-upstream-first.md) | accepted | security, shell |
| ADR-0093 | 0093 | [Desktop specifications, review batch 1, approved](0093-desktop-specs-batch-1.md) | amended by ADR-0103 | shell, session, security |
| ADR-0094 | 0094 | [Update control: the settled points of the postpone and the opt-out](0094-update-control-settled-points.md) | accepted | update, security |
| ADR-0095 | 0095 | [Specifications, review batches 2 and 3, approved](0095-specs-review-batches-2-3.md) | amended by ADR-0103 | kernel, session, security, storage, desktop |
| ADR-0096 | 0096 | [Kernel artefacts are signed with the project key, not the workflow's OIDC identity](0096-kernel-artefacts-project-key.md) | amended by ADR-0098 | security, pipeline |
| ADR-0097 | 0097 | [Component owners, 1.0 execution control, the Firefox switch and one process per surface](0097-owners-execution-firefox-processes.md) | amended by ADR-0148 | security, kernel, shell, apps, governance |
| ADR-0098 | 0098 | [Update delivery, CI and operations decisions (batch 4)](0098-update-delivery-ci-operations-batch-4.md) | amended by ADR-0103, ADR-0104, ADR-0107, ADR-0114, ADR-0125, ADR-0155 | update, build, signing, process |
| ADR-0099 | 0099 | [Desktop specs review (batch 4): accessibility, overview, visual language](0099-desktop-specs-batch-4.md) | amended by ADR-0124 | shell, session, security, desktop |
| ADR-0100 | 0100 | [Notification center revision 2: battery notices in the session daemon](0100-notification-center-rev2.md) | accepted | shell, session, desktop |
| ADR-0101 | 0101 | [One backup mechanism: athanor-backup, without athanor-timewarp](0101-backup-one-mechanism.md) | amended by ADR-0103 | software, backup |
| ADR-0102 | 0102 | [Audit calendar and audit types](0102-audit-calendar.md) | accepted | process, security |
| ADR-0103 | 0103 | [Audit 5 decisions and the scope of 1.0](0103-audit-5-decisions.md) | amended by ADR-0104, ADR-0107, ADR-0112, ADR-0113, ADR-0115, ADR-0117, ADR-0119, ADR-0121, ADR-0132, ADR-0138, ADR-0141, ADR-0142, ADR-0151 | platform, kernel, build, signing, security, shell, apps, docs |
| ADR-0104 | 0104 | [Sign :latest automatically in its own release workflow; approve only the promotion to :stable](0104-release-workflow-and-stable-gate.md) | accepted | build, signing |
| ADR-0105 | 0105 | [Four releases before 1.0: chain, base, defences, surface](0105-releases-before-1-0.md) | amended by ADR-0112, ADR-0115, ADR-0121, ADR-0123, ADR-0128 | platform, build, signing, security, shell, docs, process |
| ADR-0106 | 0106 | [Update chain decisions for release 0.3](0106-update-chain-decisions-2026-10-09.md) | amended by ADR-0115 | update, build, signing, security, kernel |
| ADR-0107 | 0107 | [Code-owner review with unowned low-risk paths](0107-code-owner-review-with-unowned-paths.md) | accepted | process, security |
| ADR-0108 | 0108 | [A GitHub App for the bump and merge bots, with a review-only bypass](0108-bots-github-app.md) | amended by ADR-0157 | process, security, build |
| ADR-0109 | 0109 | [Weekly kernel bumps](0109-weekly-kernel-bumps.md) | accepted | kernel, build, process |
| ADR-0110 | 0110 | [Promote the pull request's kernel build to the release](0110-kernel-artifact-promotion.md) | amended by ADR-0143 | kernel, build, signing, process |
| ADR-0111 | 0111 | [Approve pipeline revision 3 with its review fixes and four accepted risks](0111-pipeline-revision-3-approval.md) | accepted | build, signing, release, process |
| ADR-0112 | 0112 | [Pace to 0.9: the D3 freeze lifted, the open pull request limit suspended, S1 in 0.5](0112-pace-to-0-9.md) | amended by ADR-0115, ADR-0135 | process, docs, shell |
| ADR-0113 | 0113 | [Approve update trust revision 4 and software revision 3, aligned to ADR-0103](0113-update-trust-software-approval.md) | accepted | update, security, apps |
| ADR-0114 | 0114 | [Installed systems follow :stable with the signature policy, set by the kickstart's %post](0114-install-follows-stable-signed.md) | amended by ADR-0136 | update, build, release, security |
| ADR-0115 | 0115 | [Ship 0.9 within one week and move rows to 1.1](0115-zero-nine-in-one-week.md) | amended by ADR-0121, ADR-0123, ADR-0129, ADR-0131, ADR-0138, ADR-0147 | process, docs, platform, security, shell |
| ADR-0116 | 0116 | [Give the public firewall zone back to the image where the installer wrote it](0116-migrate-the-installer-firewall-zone.md) | accepted | security, network |
| ADR-0117 | 0117 | [Admit an internal USB device only when it settles, within three runs](0117-internal-usb-devices-admitted-when-they-settle.md) | accepted | security, storage |
| ADR-0118 | 0118 | [Approve pipeline revision 4: place bot-merge, fuzz and the rig build image](0118-pipeline-revision-4-approval.md) | accepted | build, process |
| ADR-0119 | 0119 | [An upgrade does not keep ssh in the installer's public zone, sshd enabled or not](0119-ssh-closes-in-the-public-zone-on-upgrade.md) | amended by ADR-0142 | security, network |
| ADR-0120 | 0120 | [Security-class updates ship in 1.0, not 0.9](0120-security-class-updates-in-1-0.md) | amended by ADR-0123 | security, update, process |
| ADR-0121 | 0121 | [Athanor writes its own compositor on Smithay and its own toolkit](0121-own-compositor-and-toolkit.md) | amended by ADR-0122, ADR-0126, ADR-0132, ADR-0135, ADR-0141 | shell, security, process |
| ADR-0122 | 0122 | [The own compositor ships as an optional session before 1.0, and takes the desktop first](0122-own-compositor-optional-session-and-desktop-first.md) | amended by ADR-0132, ADR-0135, ADR-0141 | shell, security, process |
| ADR-0123 | 0123 | [Name the Fedora rebase release 0.10 and place rows 7 and 25 in it](0123-rebase-release-0-10-rows-7-and-25.md) | amended by ADR-0128, ADR-0132, ADR-0135 | process, docs, platform, security, update, shell |
| ADR-0124 | 0124 | [Visual language revision 3: materials in tiers, the accent's measure, springs and the toolkit's surfaces](0124-visual-language-revision-3.md) | accepted | shell, accessibility |
| ADR-0125 | 0125 | [A change of the Fedora base lands through a protected rebase integration branch](0125-rebase-integration-branches.md) | accepted | process, build, security |
| ADR-0126 | 0126 | [The toolkit stays in this repository and is kept ready to leave it](0126-toolkit-ready-to-leave-the-repository.md) | amended by ADR-0134, ADR-0155 | shell, process, security |
| ADR-0127 | 0127 | [Settle the release attestation and the open details of security-class updates](0127-release-attestation-and-ut13-details.md) | accepted | update, security, build, release |
| ADR-0128 | 0128 | [Move row 7 and image key 2 to 1.0, with a transitional release 0.11](0128-row-7-and-key-2-in-1-0.md) | amended by ADR-0160 | process, docs, security, update, build |
| ADR-0129 | 0129 | [Release 0.9 ships without screenshot and screen share](0129-capture-leaves-0-9.md) | accepted | process, docs, shell |
| ADR-0130 | 0130 | [The upgrade acceptance seeds a file the image ships and requires the attestation](0130-upgrade-acceptance-seed-and-attestation.md) | accepted | update, security, process |
| ADR-0131 | 0131 | [The GitHub Release of each promotion, and release 0.9 without the VSA](0131-github-release-of-each-promotion.md) | accepted | build, release, process, security |
| ADR-0132 | 0132 | [The own compositor becomes the default session before its full acceptance](0132-own-compositor-default-before-full-acceptance.md) | amended by ADR-0135, ADR-0141 | shell, security, process |
| ADR-0133 | 0133 | [The own compositor takes the magnifier, the colour filters and the keyboard aids](0133-magnifier-filters-and-keyboard-aids-in-the-own-compositor.md) | accepted | accessibility, shell |
| ADR-0134 | 0134 | [The pillars of Athanor take alchemical names; every other package keeps a descriptive one](0134-alchemical-names-for-the-pillars.md) | accepted | shell, update, security, process |
| ADR-0135 | 0135 | [A faster road to 1.0: ten open pull requests, a scope freeze, and the own compositor's full acceptance in 1.1](0135-faster-road-to-1-0.md) | amended by ADR-0138, ADR-0139, ADR-0141 | process, docs, shell, security |
| ADR-0136 | 0136 | [A promotion asks for one release approval: the ISO step joins the promote job](0136-one-release-approval-per-promotion.md) | accepted | release, build, security |
| ADR-0137 | 0137 | [Pull requests land on iso-v0 through a merge queue with grouping](0137-merge-queue-on-iso-v0.md) | amended by ADR-0146 | process, build |
| ADR-0138 | 0138 | [Athanor's own polkit agent, lock, window switcher, session daemons and output management are placed in 1.0, written in Sal](0138-own-components-in-1-0.md) | amended by ADR-0141, ADR-0143, ADR-0147 | shell, security, process, docs |
| ADR-0139 | 0139 | [Pull requests that change only files under docs/ do not count against the open pull request limit](0139-docs-pull-requests-outside-the-limit.md) | accepted | process, docs |
| ADR-0140 | 0140 | [Cache the Rust builds of the shell jobs in CI through the rig's compiler cache](0140-cache-the-shell-jobs-rust-builds.md) | accepted | build, process, security |
| ADR-0141 | 0141 | [Release 1.0 is entirely Athanor's own: what counts as own, and the scope it sets](0141-everything-own-in-1-0.md) | amended by ADR-0143, ADR-0151 | shell, security, apps, process, docs |
| ADR-0142 | 0142 | [The move to Fedora 45 turns sshd off on upgraded machines, as Fedora's desktop preset does](0142-fedora-45-upgrade-turns-sshd-off.md) | accepted | security, network |
| ADR-0143 | 0143 | [Pre-1.0 audit decisions of 2026-11-20: the confined class, one build policy, the kernel and alerting gates, the firewall acceptance and the recovery console](0143-pre-1-0-audit-decisions.md) | amended by ADR-0151 | security, build, process, kernel, shell, docs |
| ADR-0144 | 0144 | [The QEMU guest agent is off until a person turns it on, and then answers an allow-list](0144-qemu-guest-agent-off-by-default.md) | accepted | security |
| ADR-0145 | 0145 | [A small amendment to an approved specification is approved in the pull request of its code](0145-small-spec-amendment-in-the-code-pull-request.md) | accepted | process, docs |
| ADR-0146 | 0146 | [The merge queue builds the specs, not the kernel or the shell, and the shell is covered by a push alert](0146-merge-queue-builds-the-specs-only.md) | accepted | process, build |
| ADR-0147 | 0147 | [The keyring prompter is in 1.0, and colour management and HDR come after it](0147-keyring-prompter-in-1-0-colour-after.md) | amended by ADR-0151 | security, shell, process, docs |
| ADR-0148 | 0148 | [Release 1.0 ships no noexec mount, and fs-verity only if btrfs takes it without a migration](0148-no-noexec-mounts-in-1-0.md) | accepted | security, kernel, platform |
| ADR-0149 | 0149 | [The forge's userspace binaries keep their symbols in a signed debuginfo artifact next to the image, never on it](0149-userspace-debuginfo-artifact.md) | accepted | build, signing, docs |
| ADR-0150 | 0150 | [One Athanor preference store before release 1.0, in place of the COSMIC stores](0150-athanor-preference-store.md) | accepted | shell, session, security, storage |
| ADR-0151 | 0151 | [The empty own allow-list is the first target of 1.0, and the file manager, the keyring prompter and the work that gates no release move to 1.1](0151-own-allow-first-scope-of-1-0.md) | amended by ADR-0158 | process, shell, apps, security, settings, docs |
| ADR-0152 | 0152 | [The bump bot verifies the signature of an upstream base image before it pins the image's digest](0152-upstream-base-image-signatures.md) | amended by ADR-0153 | security, pipeline |
| ADR-0153 | 0153 | [fedora:45 enters the builds at the digest of Fedora's release container, verified through its GPG-signed checksum](0153-fedora-base-image-release-checksum.md) | accepted | security, pipeline |
| ADR-0154 | 0154 | [A Sal surface that replaces a COSMIC component in 1.0 is enabled once it has every register entry COSMIC offers](0154-cosmic-replacements-enabled-at-cosmic-parity.md) | accepted | shell, process, docs |
| ADR-0155 | 0155 | [Release 1.0 ships from this repository; the fresh repository waits until after 1.0](0155-ship-1-0-from-this-repository.md) | accepted | process, security, build, signing |
| ADR-0156 | 0156 | [Row 5 of the 1.0 plan accepts the documented workstation recovery while the github-release job is refused with HTTP 403](0156-release-row-5-accepts-the-workstation-recovery.md) | accepted | release, process, build |
| ADR-0157 | 0157 | [athanor-bots is no longer a bypass actor of product-review: every bot merge waits for the maintainer's review](0157-bots-lose-the-review-bypass.md) | accepted | process, security, build |
| ADR-0158 | 0158 | [The session's agents leave the bar: the trusted prompt hosts the Wi-Fi secret agent and athanor-sessiond the Bluetooth agent, both in 1.0](0158-session-agents-leave-the-bar.md) | accepted | shell, security, network, release |
| ADR-0159 | 0159 | [Sulphur persists the applied output configuration by monitor identity; Settings keeps the 15-second revert](0159-sulphur-persists-the-output-configuration.md) | accepted | compositor, settings, display |
| ADR-0160 | 0160 | [No new ECDSA P-256 key in the image trust: a P-384 and ML-DSA-87 root, P-384 online keys, key 2 retired unused](0160-no-p256-in-the-image-trust.md) | accepted | security, update, release |
