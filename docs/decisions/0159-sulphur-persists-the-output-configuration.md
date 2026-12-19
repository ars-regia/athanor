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
maintainer took decision 1 below on 2026-12-18, in conversation, as option (a) of question 1 of
the Settings batch 2 criteria. Approving this record approves the decisions below.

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

1. **Sulphur owns the persistence.** After every output configuration it applies, Sulphur writes
   the last applied configuration of the set of outputs then plugged in to a state file of its own,
   `$XDG_STATE_HOME/athanor-sulphur/outputs` (mode 0600, replaced by a rename of a temporary file in
   the same directory), and reads the file at start, before the first frame. The file holds one
   record per set of outputs, keyed by the monitors' identities from their EDID (manufacturer,
   product and serial; the connector's name where the monitor has no EDID), and for each head its
   enabled state, mode, position, scale, transform and adaptive sync.
2. **A record that no longer fits is ignored.** A set of outputs with no record keeps today's
   defaults. A record naming a mode a monitor no longer lists, or a file Sulphur cannot parse, is
   refused whole, logged, and changes nothing: Sulphur never applies half of a record, as it takes a
   configuration whole or not at all (OS14).
3. **Settings keeps the revert.** The keep-or-revert dialog, its 15-second countdown and
   `$XDG_RUNTIME_DIR/athanor-settings/display-revert` stay as SE12 specifies them. Settings writes no
   output file; to revert it applies the previous configuration, which Sulphur persists as any other.
4. **Accepted risk.** Sulphur cannot tell a trial apply from a kept one, so it persists the trial
   too. A Settings that freezes, not crashes, during the 15 seconds leaves the trial configuration
   in place, and it comes back at the next start. A configuration takes only a mode the monitor
   lists (OS14), which bounds the risk; a Settings that crashes still reverts on time, since its
   state file is in the runtime directory.
5. **After 1.0:** a deadline held by the compositor, a protocol extension or private request for a
   trial apply that Sulphur reverts itself, as Mutter's temporary `ApplyMonitorsConfig` does. It
   needs a decision of `doc_own_stack.md` and a protocol.

## Alternatives rejected

- **Option (b) now: the deadline in the compositor.** Closes the frozen-Settings case, but needs a
  new protocol and a decision of `doc_own_stack.md`; recorded as after 1.0.
- **Option (c): Settings writes the output file and Sulphur reads it.** Contradicts SE12, and the
  settings would then be lost whenever the configuration comes from another client.

## Consequences

- `doc_own_stack.md` OS14 states the persistence, and `doc_session_daemons.md` S11 is answered.
  `doc_settings.md` SE12 replaces its open sentence and its "Settings writes no output file" stays.
- The code is a separate pull request: the file, its parser and writer in Sulphur with unit tests
  on the fixture, and the check that the unit may write `$XDG_STATE_HOME/athanor-sulphur`.
- Settings' Displays page (#1610) is written against this record.
- The persisted EDID identities are written to the user's own state directory and leave it only
  with the user's backup.
