---
id: ADR-0158
title: "The session's agents leave the bar: the trusted prompt hosts the Wi-Fi secret agent and athanor-sessiond the Bluetooth agent, both in 1.0"
date: 2026-12-17
status: accepted
issues: [1607, 2093]
areas: [shell, security, network, release]
---

# 0158. The session's agents leave the bar: the trusted prompt hosts the Wi-Fi secret agent and athanor-sessiond the Bluetooth agent, both in 1.0

**Accepted** by the maintainer with the pull request that records it. The maintainer took the
decisions below on 2026-12-17, in conversation, after the architecture audit of that day (finding
A2) and the audit of the pull request's first form. Approving this record approves the decisions
below.

## Context

The bar registers the session's NetworkManager secret agent and BlueZ default agent and owns the
adapter's `Pairable` (`doc_bar.md` BR3, `doc_control_center.md` CC2). The person can mask the bar
(`doc_bar.md` BR8) and it stops after five failures within ten minutes (`doc_shell.md` SH8), so a
singleton of the session lives in a process that does not always run. The decision of 2026-12-17
under #1607 also let Settings pair a Bluetooth device through the bar.

The first form of the change moved both agents to `athanor-sessiond`. Its audit found that a Wi-Fi
password would then pass through a process that is neither non-dumpable nor a unit kept apart from
the user, so it would lose the guarantees `doc_lock_and_prompts.md` LP1 gives a password typed in
the trusted prompt. `athanor-polkit-agent` has them (D42, D43) and already holds a system-bus
connection.

[ADR-0151](0151-own-allow-first-scope-of-1-0.md) decision 3 moved the keyring SystemPrompter (#1597),
with LP12 and spike L9, to release 1.1. `docs/operations/release-1.0.md` section 5 lets only a
decision record change the scope of 1.0.

## Decision

1. **The agents leave the bar.** The bar registers no agent, owns no D-Bus name, never writes
   `Pairable` and draws no password field. It draws the pairing prompts while it runs.
2. **`athanor-sessiond` hosts the BlueZ default agent and owns `Pairable`**, behind
   `os.athanor.Agents1` on the session bus, which is not D-Bus activatable. It serves `PairDevice`
   to Settings and the bar, asks the bar, or `athanor-osd` where the bar does not run, for the
   person's answer, and fails closed with `Error.Busy` and `Error.NoPrompt`. A press in the bar's
   Bluetooth popover is the yes, with no second confirmation. It holds no secret
   (`doc_session_daemons.md` SD24).
3. **The trusted prompt hosts the secret agent.** `athanor-polkit-agent` registers the session's
   NetworkManager secret agent on the system bus once it is non-dumpable, answers only the owner of
   `org.freedesktop.NetworkManager`, and draws the password field, so the password goes from the
   field to NetworkManager through no other process of Athanor's, as macOS's SecurityAgent does
   (`doc_lock_and_prompts.md` LP12).
4. **Every Wi-Fi password is typed only in the trusted prompt.** The bar, the control center and
   Settings activate a secured network without its password. First run (`doc_first_run.md` FR10) is
   the one exception, since it runs before any session.
5. **The network prompt shows the network's name**, as data, sanitised and bounded, an exception to
   LP11's rule that a name the caller controls does not appear in a trusted dialog. Its title names
   a Wi-Fi password, it offers no identity or account password, and it looks unlike the
   authentication dialog.
6. **D40 extends to the network secret's field**: it refuses a value set through AT-SPI. The polkit
   dialog's own field does not yet, a known gap tracked in #2093.
7. **The network prompt and the agents' move are in release 1.0.** This amends decision 3 of
   ADR-0151 for the network part of LP12 only; the keyring SystemPrompter, the rest of LP12 and spike
   L9 stay in release 1.1.

## Alternatives rejected

- **Both agents in `athanor-sessiond`, the prompt sending the password to it over a local channel.**
  The password then crosses a process that LP1 does not cover.
- **`athanor-sessiond` made a separated, non-dumpable unit.** It would keep the BlueZ agent, the
  dconf writer and the session's other roles under the confinement of a password holder, for one
  secret it need not see.
- **The agents stay in the bar.** Masking the bar, or its restart limit, leaves the session with no
  agent.

## Consequences

- `doc_lock_and_prompts.md` (LP2, LP11, LP12, LP13, LP17, D40 and the register table),
  `doc_session_daemons.md` (SD1, SD17, SD18, SD24, sections 3 and 5), `doc_bar.md` (BR1, BR3,
  sections 3 and 5), `doc_control_center.md` (CC2, CC5 and its table of privileges),
  `doc_settings.md` (SE8, SE9, sections 3 and 5), `doc_osd.md` (OD1, OD12, OD20),
  `doc_threat_model.md` (TM4), `doc_accessibility.md` (AX17), `doc_software.md`, `shell-features.md`
  and `components.toml` carry amendments for it in this pull request.
- `docs/operations/release-1.0.md` row 12 names this record. ADR-0151's status reads `amended by
  ADR-0158`; this record amends only the network part of LP12 in decision 3 of ADR-0151.
- The methods of `os.athanor.Agents1`, the transport of the pairing answer and any change to the
  agent's Landlock rules come with their code as full amendments (ADR-0074).
