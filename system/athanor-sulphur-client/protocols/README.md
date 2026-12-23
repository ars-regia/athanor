# Vendored protocol descriptions

The COSMIC protocol descriptions this crate generates its bindings from, with
`wayland-scanner` at build time. They are copied unchanged from
[`pop-os/cosmic-protocols`](https://github.com/pop-os/cosmic-protocols) at commit
`c0cff4db14c37ed954983158e4055aa94c7741d9` (2026-09-11), path `unstable/<name>.xml`.
`SHA256SUMS` pins their content: `sha256sum -c SHA256SUMS` in this directory.

The crates published from that repository (`cosmic-protocols`, `cosmic-client-toolkit`)
are GPL-3.0-only and this crate does not link them. Each description carries its own
licence in its `<copyright>` element:

| File                                         | Licence           | Copyright                                                                    |
| -------------------------------------------- | ----------------- | ---------------------------------------------------------------------------- |
| `cosmic-a11y-unstable-v1.xml`                | MIT               | 2025 System76                                                                |
| `cosmic-keyboard-layout-unstable-v1.xml`     | HPND-sell-variant | 2026 System76, Inc                                                           |
| `cosmic-toplevel-info-unstable-v1.xml`       | HPND-sell-variant | 2018 Ilia Bozhinov, 2020 Isaac Freund, 2024 Victoria Brekenfeld              |
| `cosmic-toplevel-management-unstable-v1.xml` | HPND-sell-variant | 2018 Ilia Bozhinov, 2020 Isaac Freund, 2022 wb9688, 2024 Victoria Brekenfeld |
| `cosmic-workspace-unstable-v1.xml`           | HPND-sell-variant | 2019 Christopher Billington, 2020 Ilia Bozhinov, 2022 Victoria Brekenfeld    |
| `cosmic-workspace-unstable-v2.xml`           | HPND-sell-variant | 2025 System76                                                                |

To move to a newer commit: download the six files from that commit, check the licence
of each, update this table, the commit above and `SHA256SUMS`, then run the client's
tests and `forge/test/shell/rig.sh compositor-e2e`.

## Athanor's own descriptions

`athanor-toplevel-state-v1.xml` is Athanor's own protocol (doc_own_stack.md OS5, decision 19):
the state of each window the foreign toplevel list names, from its version 2 the fullscreen
state, read through `athanor_toplevel_manager_v1`, and the shell's actions on it, through
`athanor_toplevel_actions_v1`, two globals served by athanor-sulphur. It is MIT, 2026 Athanor Forge, and it is not in `SHA256SUMS`,
which pins the vendored files only. A published version does not change: a change is a new
interface version.

`athanor-keyboard-group-v1.xml` is Athanor's own protocol too (doc_own_stack.md OS5, decisions
19 and 27): the names of a seat's layouts and the active layout group of its keyboard, made by
`athanor_keyboard_group_manager_v1` for a `wl_keyboard`, and the request that switches the group,
served by athanor-sulphur. It is MIT,
2026 Athanor Forge, and it is not in `SHA256SUMS` either.

`athanor-a11y-v1.xml` is Athanor's own protocol too (doc_own_stack.md OS5, as amended on
2026-10-30; doc_accessibility.md AX10 and AX11, revision 3): the magnifier, the colour inversion
and filters and the keyboard aids of athanor-sulphur, through `athanor_a11y_manager_v1`, and
from its version 2 the reduced-motion setting (AX9, doc_own_stack.md decision 37) and from
its version 3 night light's colour temperature (decision 37). It
is MIT, 2026 Athanor Forge, and it is not in `SHA256SUMS` either. The client binds it in
`src/a11y.rs` when it is offered, else `cosmic_a11y_manager_v1`; the compositor serves it from
`src/a11y.rs`, and its RPM spec names it in a `# repo-input:` line.

`athanor-workspace-tiling-v1.xml` is Athanor's own protocol too (doc_own_stack.md OS5 and OS12):
whether a workspace of ext-workspace-v1 is tiled, made by `athanor_workspace_tiling_manager_v1`
for an `ext_workspace_handle_v1`, and the request that tiles it or floats it, served by
athanor-sulphur from `src/workspace_tiling.rs`. It is MIT, 2026 Athanor Forge, and it is not
in `SHA256SUMS` either. The client binds it in `src/workspace_tiling.rs` at the first
`Client::watch_tiling`, and only under athanor-sulphur (`Client::own_compositor`).

`athanor-workspace-v1.xml` is Athanor's own protocol too (doc_own_stack.md OS5, decision 32,
as amended on 2026-11-26): the overview's control of workspaces through
`athanor_workspace_manager_v1`, a workspace's pin and place among its output's workspaces,
each window's workspace and place and its move to another workspace, and the
ext-image-copy-capture-v1 source of a workspace, served by athanor-sulphur from
`src/workspace_manager.rs`. It is MIT, 2026 Athanor Forge, and it is not in `SHA256SUMS`
either.

`athanor-dock-overlap-v1.xml` is Athanor's own protocol too (doc_own_stack.md decision 35):
whether a window covers the rectangle the dock shows itself in, for its intellihide, made by
`athanor_dock_overlap_manager_v1` for the dock's layer surface, served by athanor-sulphur from
`src/dock_overlap.rs`. It is MIT, 2026 Athanor Forge, and it is not in `SHA256SUMS` either.

`athanor-material-v1.xml` is Athanor's own protocol as well (doc_own_stack.md decision 35,
doc_visual_language.md VL13): each output's material tier, M0, M1 or M2, made by
`athanor_material_manager_v1` for a `wl_output`, served by athanor-sulphur from
`src/material.rs`. It is MIT, 2026 Athanor Forge, and it is not in `SHA256SUMS` either.

`athanor-touchpad-v1.xml` is Athanor's own protocol as well (doc_own_stack.md OS5, doc_osd.md
K2): the state of the touchpad key's switch, sent by the global `athanor_touchpad_switch_v1` when
it is bound and at each change, with no request that changes it, served by athanor-sulphur from
`src/touchpad_switch.rs`. The client binds it in `src/touchpad.rs` at the first
`Client::watch_touchpad`. It is MIT, 2026 Athanor Forge, and it is not in `SHA256SUMS` either.
