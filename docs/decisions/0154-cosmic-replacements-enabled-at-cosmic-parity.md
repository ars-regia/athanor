---
id: ADR-0154
title: "A Sal surface that replaces a COSMIC component in 1.0 is enabled once it has every register entry COSMIC offers"
date: 2026-12-13
status: accepted
issues: [1657]
areas: [shell, process, docs]
---

# 0154. A Sal surface that replaces a COSMIC component in 1.0 is enabled once it has every register entry COSMIC offers

**Accepted** by the maintainer on 2026-12-13, in conversation, as option A of question 1 of the
decision briefs of that day (#1657).

## Context

`doc_shell_standard.md` ST2 enables a surface by default "only when it has every entry of the
register that names it (ST3) and passes ST5 to ST8", and ST3 counts an `excluded (proposed)` row as
missing until the maintainer decides it. No record waives ST2 for the surfaces that replace COSMIC
components in 1.0, and three approved specifications require the gate before the switch:
`doc_lock_and_prompts.md` acceptance 14, `doc_osd.md` acceptance 16 and `doc_overview.md` step 5.

The practice so far is the maintainer's decision of 2026-10-18 (`docs/superpowers/plans/2026-10-18-toolkit-dock.md`,
global constraints): a surface rebuilt on Sal does what its GTK twin does and nothing more, and a
behaviour the twin lacks is a separate change after the switch. It replaces its twin once it passes
the accessibility gate of `doc_own_stack.md` OS8 (goldens and Orca parity). The dock did so in #1868
(#1585). The bar, the dock and the control center were enabled before ST2 existed and carry 22, 25
and 36 `missing` entries. No surface that replaces a COSMIC component has been through the ST2 gate.

[ADR-0151](0151-own-allow-first-scope-of-1-0.md) decision 1 makes an empty `forge/config/own-allow.txt`
the first target of 1.0. The register (`shell-features.md`, read at `origin/iso-v0` 23e8056eb) holds
162 entries with Athanor status `missing`. Of those, 63 sit on the six surfaces whose switch removes
a line of `own-allow.txt`:

| Surface | Missing | Of those, with COSMIC as a source | Waits on | Line it removes |
| --- | --- | --- | --- | --- |
| Session lock and authentication dialogs | 18 | 0 | #1592 | `cosmic-greeter` |
| Greeter | 15 | 9 | #1602 | `cosmic-greeter` |
| Launcher and application library | 16 | 0 | #1590 | `cosmic-launcher`, `pop-launcher` |
| Settings | 8 | 1 | #1624 | `cosmic-settings`, `cosmic-randr` |
| Workspace overview | 4 | 1 | #1587 | `cosmic-workspaces` |
| On-screen display | 2 | 0 | #1596 | `cosmic-osd` |
| Total | 63 | 11 | | |

The other 99 `missing` entries are on the bar (22), the dock (25), the control center (36),
notifications and the calendar (15) and window management (1); no `own-allow.txt` line waits on
them. A further 31 `excluded (proposed)` rows sit on the six surfaces above and count as missing
until decided (ST3). One of them, F-osd-07, names COSMIC as a source; the exclusions are decided in
their own record (#1425). Some `missing` statuses are stale and #1426 corrects them (for example, the
Sal greeter already lists users), so the counts above are the register's at the base, not a measure of
the work left.

## Decision

Decided by the maintainer on 2026-12-13, as recommended.

1. **The parity practice of 2026-10-18 extends to the COSMIC replacements of 1.0.** A Sal surface
   that replaces a COSMIC component in 1.0 is enabled by default once it has every register entry
   that COSMIC offers (a row whose Sources column names COSMIC; 11 on the six surfaces above, before
   #1426) and passes ST5 to ST8 on the reference machine. The six surfaces are those of the table.
2. **Its other missing entries become issues in 1.1**, the "After 1.0" milestone. Until each is
   built, the surface lacks it, and the register keeps the entry `missing`.
3. **ST2 holds unchanged from 1.1.** Decision 1 applies to the surfaces of 1.0 that replace a COSMIC
   component, and to no surface after it.
4. **Nothing else of ST2 and ST3 changes.** The thresholds, the maintainer's aesthetic signature
   (ST8) and the rule that a failing measurement is never relaxed inside the change that fails it
   stand. The register's entries are not edited by this record.

## Alternatives rejected

- **Triage now, surface by surface**: build or exclude each of the 63 entries before any switch.
  It costs weeks, and the empty list that ADR-0151 puts first slips with it.
- **Keep ST2 as written for all 162 entries.** It costs months and makes 1.0 wait for the bar, the
  dock and the control center, which no `own-allow.txt` line needs.

## Consequences

- The default switch of #1587 (overview), #1590 (launcher), #1592 (lock), #1596 (OSD and polkit
  agent), #1602 (greeter) and #1624 (Settings) is gated by ST5 to ST8 and by the entries that COSMIC
  offers, not by the other `missing` entries. Together these remove up to nine of the fourteen lines
  of `forge/config/own-allow.txt`, counted from the table plus `cosmic-comp` and `cosmic-app-library`.
- The 1.0 surfaces can lack features that macOS, Windows, GNOME or Plasma offer. This is accepted.
- `doc_shell_standard.md` ST2 gains a dated pointer to this record (a proposed amendment, approved
  with the pull request that records it). `doc_lock_and_prompts.md` acceptance 14, `doc_osd.md`
  acceptance 16 and `doc_overview.md` step 5 name the ST2 gate and are read with it; their text is
  not changed here.
- The 1.1 issues of decision 2 follow this record; it does not open them.
- ST3's counting of `excluded (proposed)` rows is unchanged: the 31 proposals on the six surfaces
  stay open until #1425 and the pass that follows it.
