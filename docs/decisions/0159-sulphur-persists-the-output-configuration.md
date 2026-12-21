---
id: ADR-0159
title: "Sulphur persists the applied output configuration by monitor identity; Settings keeps the 15-second revert"
date: 2026-12-18
status: accepted
issues: [2076, 1610]
areas: [compositor, settings, display]
---

# 0159. Sulphur persists the applied output configuration by monitor identity; Settings keeps the 15-second revert

*(Proposed, to be approved by the maintainer with the pull request that records it.)* The
maintainer took the decision below on 2026-12-18, in conversation. Approving this record approves the decisions below.

## Context

cosmic-comp persisted the result of `zwlr_output_manager_v1` in
`$XDG_STATE_HOME/cosmic-comp/outputs.ron` (`doc_settings.md` SE12). Sulphur applies a
configuration (`forge/specs/athanor-sulphur/athanor-sulphur-1.0.0/src/output_management.rs#OutputManagement`)
and writes and reads no output file, so a mode, scale or arrangement the person sets in Settings is
lost at the next start of the session. `doc_session_daemons.md` open doubt S11 asks whether Sulphur
keeps it, and names `doc_own_stack.md` (OS14) as the owner; issue #2076 asks who owns persistence
and the revert deadline. SE12 specifies the 15-second revert in Settings, with its state in
`$XDG_RUNTIME_DIR/athanor-settings/display-revert`, and says Settings writes no output file.
`doc_own_stack.md` decision 38 and ADR-0150 keep the compositor's reads of the user's settings to
files of the preference store; screen filters are the precedent for a state file the compositor
reads and writes itself (`src/screen_filter.rs`).

## Decision

The maintainer's decision (2026-12-18, #2076): Sulphur persists the last applied output
configuration per set of outputs, keyed by EDID, in its own state file and reads it at start;
Settings keeps SE12's 15-second revert; a deadline held by the compositor is after 1.0. On
2026-12-19 the maintainer accepted the risk of item 5, on the condition stated there. The items
below carry that decision; the details marked *design* are this specification's proposal, for the
pull request that records this record, not decisions the maintainer took.

1. **Sulphur owns the persistence.** After every output configuration it applies, Sulphur writes
   the last applied configuration of the set of outputs then plugged in to a state file of its own,
   `$XDG_STATE_HOME/athanor-sulphur/outputs`, and reads the file at start. *Design:* mode 0600,
   replaced by a rename of a temporary file in the same directory; read before the first frame;
   one record per set of outputs, holding for each head its enabled state, mode, position, scale,
   transform and adaptive sync.
   *Amended on 2026-12-19 by the maintainer (#1610):* the file is read once Sulphur's first scan
   of the outputs has built them, before the first client connects, not before the first frame,
   which that scan draws (`doc_own_stack.md` OS14, as amended).
2. **The key of a set** (*design*). Each monitor is identified by its EDID's manufacturer, product
   and serial. A monitor with no EDID is identified by its connector's name, as a distinct kind of
   identity, so that it can never equal an EDID's. The set is a multiset of identities: identical
   monitors that share make, model and serial (many EDIDs carry serial 0) are told apart, within the
   set, by the connector's name, in order. The record's key is the sorted list of identities.
3. **When a record applies** (*design*). A record is applied at start, and again when the set of
   outputs changes after start (docking, a monitor plugged in) to a set that has a record; a set
   with no record keeps today's defaults. A record is refused whole, logged and changes nothing
   when any of these holds: it names a mode that the monitor does not list, other than a custom
   mode of refresh 0 at the size of the current mode, which OS14 allows and which is applied as
   OS14 applies it; a position beyond 2^24 pixels of the origin; no head enabled; or the file is
   larger than 64 KiB or does not parse. Sulphur never applies half of a record, as it takes a
   configuration whole or not at all (OS14).
   *Amended on 2026-12-20 (proposed, to be approved by the maintainer with the pull request that
   records it; maintainer decision, 2026-12-20, #2156):* a set the file has no record of takes,
   when it returns, the arrangement it last had in the same session, its outputs' positions
   only, kept in memory when the set of outputs changed away from it and never written; each
   output keeps the mode, scale, transform and state it has, and the positions apply only when
   the outputs' modes, scales and transforms are unchanged since they were kept, else the outputs
   stay where they are. A set with neither keeps today's
   defaults (`doc_own_stack.md` OS14, as amended).
4. **Settings keeps the revert.** The keep-or-revert dialog, its 15-second countdown and
   `$XDG_RUNTIME_DIR/athanor-settings/display-revert` stay as SE12 specifies them. Settings writes
   no output file; to revert it applies the previous configuration, which Sulphur persists as any
   other.
5. **Accepted risk.** Sulphur cannot tell a trial apply from a kept one, so it persists the trial
   too. The trial stays in place when Settings freezes during the countdown, and also when the
   session restarts or the machine reboots during the 15 seconds, because `display-revert` lives in
   `$XDG_RUNTIME_DIR` and is gone with the session. The maintainer accepted this on 2026-12-19 on
   the condition that Sulphur applies only modes the monitor lists, or a custom mode of refresh 0 at the size of the current mode, which OS14 allows (OS14, item 3). Recovery, for a
   picture the person cannot see: the text console, then deleting
   `$XDG_STATE_HOME/athanor-sulphur/outputs`.
6. **The greeter's mode keeps the defaults.** In `--greeter` mode the compositor neither reads nor
   writes the file: it opens none of the `greetd` user's configuration or state files
   (`doc_own_stack.md` OS21), so the greeter shows its outputs at the defaults.
7. **A compositor-held deadline is after 1.0:** a private request for a trial apply that Sulphur
   reverts itself, as Mutter's temporary `ApplyMonitorsConfig` does. It needs a decision of
   `doc_own_stack.md` and a protocol. The repository tracks after-1.0 work as issues in the
   milestone "After 1.0" (`docs/operations/release-1.0.md`, section 4), not as lines of that
   document; the issue is opened with this record's pull request.

## Alternatives rejected

- **A deadline held by the compositor now**, through a new protocol request for a trial apply. It
  closes the cases of item 5, but needs a new protocol and a decision of `doc_own_stack.md`.
- **Settings writes the output file and Sulphur reads it.** It contradicts SE12, and a
  configuration made by another client would be lost.

## Consequences

- `doc_own_stack.md` OS14 states the persistence, and `doc_session_daemons.md` S11 is answered.
  `doc_settings.md` SE12 replaces its open sentence and its "Settings writes no output file" stays.
- The code is a separate pull request: the file, its parser and writer in Sulphur with unit tests
  on the fixture, and the check that the unit may write `$XDG_STATE_HOME/athanor-sulphur`.
- Settings' Displays page (#1610) is written against this record.
- The persisted EDID identities are written to the user's own state directory and leave it only
  with the user's backup.
