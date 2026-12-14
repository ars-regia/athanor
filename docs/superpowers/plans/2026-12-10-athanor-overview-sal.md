# athanor-overview in Sal, under athanor-sulphur: Implementation Plan

**Status:** the five-pull-request split and the choices below were decided by the maintainer on 2026-12-09 and 2026-12-10 (#1587). Each pull request has its acceptance criteria approved before its code is written. This plan replaces `docs/superpowers/plans/2026-10-28-athanor-overview.md`, which targets GTK4, cosmic-comp and revision 2 of the specification.

**Goal:** Athanor's own workspace overview, `athanor-overview`, replaces cosmic-workspaces in release 1.0, built in Sal for athanor-sulphur alone, and cosmic-workspaces leaves the image (#1587).

**Spec:** `docs/architecture/doc_overview.md`, revision 4 (approved 2026-11-21): section 9 (OV29 to OV35), which overrides sections 1 to 8 where they disagree, and the rules of sections 2 to 5 it keeps (OV1 to OV19, failure behaviour, acceptance items 1 to 14, and 15 to 17 of section 9). Also `docs/architecture/doc_own_stack.md` OS4, OS6, OS13 and OS16; `docs/architecture/doc_shell.md` SH8; `docs/architecture/doc_session.md` SN3 and SN6; ADR-0141 and ADR-0151.

## Decisions that hold for every pull request

- **Five pull requests,** the service disabled until the fourth (maintainer decision, 2026-12-09). Each is heavy under `.claude/rules/merging.md` and is audited until CLEAN.
- **Window geometry** comes from the workspace-window object of `athanor_workspace_manager_v1`, not from a new Sulphur event (OV3; 2026-12-09).
- **The hot corner** is a pinned 1×1 layer surface, as OV14 specifies (2026-12-09).
- **Default workspace mode only** in release 1.0. The global mode, spike S4, is filed as an issue of its own and is not built here (2026-12-09).
- **A 24-hour soak** (acceptance item 12) runs before the fifth pull request.
- **The allow-list line** is the full eight-interface line of OV31 and OV32, added once, in the second pull request with the crate and the unit, because `verify.py allow-list` and Sulphur's unit-file test refuse a line whose program the tree does not ship (2026-12-09, amended the same evening; 2026-12-10, D2).
- **No new Sal widget is written inside the overview's crate.** What the third pull request needs from Sal and Sal lacks is filed as an issue before that pull request starts: per-widget motion for the cards, submenus, a strip that scrolls along its axis, and drag sources and drop targets.

## Pull request 1: the compositor client (light)

`system/athanor-sulphur-client` gains the workspace calls and the capture of OV3 and OV32: activate, move a window, move and pin a workspace, the capabilities, the workspace's capture with its fallback to the windows' captures. One fixture test per call and per event; refusal without the grant and while locked; a just-closed window harmless (spike S5); no GTK; `rig.sh switcher-e2e` as regression. Client-only: the allow-list line moved to pull request 2 (2026-12-09).

## Pull request 2: the library, the unit, Landlock, the bus and the allow-list line (heavy)

The criteria were approved on 2026-12-10, with these choices:

- **D1.** Before the surfaces exist, `Show`, `Toggle` and `ShowApplication` answer `NotSupported` after the grant and lock checks, never a silent success.
- **D2.** The full eight-interface line, and `SHELL_CLIENTS` at 15 with a test that only the overview controls the workspaces.
- **D3.** The lock state is read as the window switcher reads it: a dedicated system-bus connection, a two-second bound, fail closed.
- **D4.** All three methods are refused while locked (an amendment of OV10, proposed with the pull request).
- **D5.** A malformed app id is refused with `InvalidArgs`.
- **D6.** The unit stays D-Bus-activated (`"activated"` in `SESSION_UNITS`). Pull request 4 moves it to a preset, with the OV17 amendment that this needs.
- **D7.** No Sal in pull request 2: Tokio, the Wayland client and GLib's main context only.
- **D8.** SH8's crash-loop counter, as the bar's (`Type=notify`, `--record-exit`).

Contents: the crate `forge/specs/athanor-overview` with the pure library (model, placement, navigation, indicator timer, hot-corner rule, shown or hidden state) and its tests, `os.athanor.Overview1`, Landlock and its confined test, the unit and its activation file, the spec, the registrations (workspace, `packages.json`, `components.toml`, `SESSION_UNITS`, `changes.py`, the panic and documentation budgets at zero, `no_gtk.sh`), `rig.sh build-overview` and `overview-e2e`, the `overview` job of `shell-surfaces.yml`, and the allow-list line with Sulphur's identity tests.

## Pull request 3: the surfaces (heavy)

Sal surfaces without the `gpu` feature (OV30): one pinned overview surface per output in the three states of OV4, the strip with miniatures from the workspace capture (OV32), the grid of the selected workspace with live thumbnails (OV6), click and keyboard to activate (OV7, OV8), Escape, the opening and closing motion (OV10), AT-SPI names and roles (OV8), and the `LockedHint` watch that hides and drops the thumbnails. `NotSupported` gives way to the real answers. The 84 surface cases (7 scenes by SH13's 12) become goldens, with an e2e recipe. Gate: the Sal widgets issue is resolved first.

## Pull request 4: workspace operations, feedback and reach (heavy)

The window and workspace menus, dragging windows and workspaces, two outputs (`RIG_HEADLESS_OUTPUTS=2`), `ShowApplication`'s grid, typing handed to the launcher (OV9), the indicator of OV12 and the hot corner of OV14 with its GNOME key. The unit moves to a user preset under `athanor-session.target`, since the indicator and the hot corner need the process before any call, with the amendment of OV17 that moves "enable by preset" from step 5 to this step.

## Pull request 5: the switch (heavy)

After the 24-hour soak: Super+W, `XF86LaunchA` and the three-finger swipe bound in Sulphur's default bindings (OV33), `Opener::Workspaces` calling `Show`, the bar's workspaces module and the dock's button shown, their entries out of the golden differences, and cosmic-workspaces out of `packages.json`, `own-allow.txt` and `compositor-acceptance.sh` (OV34; acceptance items 14 and 17).

## Verification, every pull request

Desktop: `cargo test` and `cargo clippy` through `heavy-retry.sh` and the rig. Laptop or desktop, one machine per scene: the `build-*` recipes a scene needs and the scenes. Then `python3 scripts/verify.py --known-red-base origin/iso-v0` with the checks of the area, and the auditor at the head until CLEAN.
