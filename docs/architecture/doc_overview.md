# Athanor workspace overview

Status: **revision 4 (2026-11-21), approved by the maintainer on 2026-11-21 with the pull request that records it.** Revision 4 places the overview, `athanor-overview`, and the retirement of cosmic-workspaces in release 1.0 ([ADR-0141](../decisions/0141-everything-own-in-1-0.md) decision 4), writes the overview in Sal and builds it for athanor-sulphur alone, takes its workspace miniatures from the compositor's workspace capture (#1133), and brings back the bar's workspaces module and the dock's workspaces button with it (#835), in section 9, which overrides sections 1 to 8 where they disagree. Its rules carry either "(ADR-0141)" or "(revision 4)", the second for what the maintainer decided with it on 2026-11-21: the overview built for athanor-sulphur alone (OV31), cosmic-workspaces leaving with cosmic-comp's session (OV34) and the window switcher's cosmic-comp half built only while that session ships (OV35), each as the draft recommended. Revision 3 (2026-11-06) was approved by the maintainer with the pull request that records it, #1020. Revision 3 designs the window switcher on Alt+Tab, `athanor-switcher`, which ADR-0138 (`docs/decisions/0138-own-components-in-1-0.md`, pull request #1017) places in release 1.0, in section 8, and points sections 1 to 7 at it; it changes nothing of the overview's behaviour, which stays in release 1.1 (ADR-0135). Its rules carry either "(maintainer decision, 2026-11-06)" or "(proposed, revision 3)". **Revision 2, approved by the maintainer on 2026-10-09.** Revision 1 was the draft of 2026-10-05; revision 2 applies the review of 2026-10-08 and the maintainer's decisions of that day (ADR-0099), and follows the specification template of ADR-0076 point 7: scope, non-goals and rationale (section 1), interfaces and failure behaviour (section 2), acceptance criteria (section 5). **Amended on 2026-10-06 by maintainer decision A2-24 (#159): this document owns the window switcher on Alt+Tab (section 7).** **Amended on 2026-10-31 by `doc_own_stack.md` decision 32, in the note below (#903).** This document specifies stage 7 of `doc_shell.md` (SH1, SH3): Athanor's own window and workspace overview, which replaces cosmic-workspaces. It covers the program and its use of the compositor client, the surfaces, contents and thumbnails, pointer and keyboard use, opening and closing (Super+W, the bar, the dock, a three-finger gesture and a hot corner that is off by default), feedback when the workspace changes, the confinement, the tests and the order of construction. The maintainer's decisions are in section 6: seven of 2026-10-05, one of 2026-10-08 and, in revision 3, four of 2026-11-06. Revision 2 was amended on 2026-11-04 by a name-only revision under ADR-0134, approved by the maintainer with #970, which renames the compositor to `athanor-sulphur` and its client crate to `athanor-sulphur-client` (`athanor_sulphur_client` in Rust paths). Only identifiers are renamed; the specified behaviour does not change. An amendment of 2026-11-26 records the Athanor preference store of ADR-0150 in OV21: its parts marked as the maintainer's decision of that day are ADR-0150's, and those marked proposed are to be approved by the maintainer with the pull request that records them. Amended on 2026-11-28, approved by the maintainer with the pull request that records it ([ADR-0151](../decisions/0151-own-allow-first-scope-of-1-0.md)): OV34 and OV35 retire the outgoing overview and fallback session in one train (#1587 to #1590, #1602), and none of the fallback session's halves is built. An amendment of 2026-12-23, proposed and to be approved by the maintainer with the pull request that records it (#1941), keeps a minimised fullscreen window from closing the hot corner (OV14). An amendment of 2026-12-24, proposed and to be approved by the maintainer with the pull request that records it (#2210), keeps the switcher off an output whose monitor has gone (OV22). An amendment of 2026-12-23, proposed and to be approved by the maintainer with the pull request that records it (#1602), records that the functions that wrote COSMIC's shortcuts have left the client crate (section 7, OV21). Amendments of 2026-12-22, proposed and to be approved by the maintainer with the pull requests that record them (#1602, #1590), record that the rig draws every case under `athanor-sulphur`, and that the files OV17 names open no COSMIC component. An amendment of 2026-12-26, proposed, to be approved by the maintainer with the pull request that records it, shows and says an action that cannot be done (OV8).

**Amendment of 2026-10-31** (`doc_own_stack.md` decision 32, the amendment approved by the maintainer with #903), in the first pull request of the implementation, as that document's decision 28 asks:

- **OV2.** Under athanor-sulphur the overview reaches its privileged globals through its line in the allow-list (`doc_own_stack.md` OS4), not through the main socket; the section on the main socket holds for cosmic-comp.
- **OV3.** `Client::move_window` is `WorkspaceControls::move_to_workspace`, on the object `Client::workspace_controls()` gives, which also carries a window's workspaces and geometry, pin and reorder; the other calls keep their names on `Client`. `Client::workspaces()` reports the compositor's order per output, ext-workspace `coordinates` and else the order of creation, and `Workspace` gains `coordinates: Vec<u32>`, which the strip and acceptance item 7 read. The workspace layout's axis of `move_before` and `move_after` is the axis along which the group's `coordinates` differ, read from the group. Under athanor-sulphur a window's workspaces and geometry are absent, and `Workspace.pinned` and the capabilities `pin` and `move` false, until that call, and only the overview makes it, so that the lifting of LA6's limit (section 2, `Window.workspaces`) holds under cosmic-comp and not under athanor-sulphur.
- **OV17 and OV19 step 5.** Under cosmic-comp, Super+W reaches the overview through the `WorkspaceOverview` entry of the `system_actions` file LN9 owns. Under athanor-sulphur, that change builds the three-finger swipe, binds it, Super+W and `XF86LaunchA` in OS13 to `os.athanor.Overview1`, shows the workspaces module of the bar and the workspaces button of the dock, measures acceptance items 5 and 9 again through them, tests the swipe in the fixture, which no acceptance item of section 5 covers, and raises each count of `doc_own_stack.md` OS19 item 2 by one.
- **OV18.** The two-output cases also run in the rig, through athanor-sulphur's headless outputs (`RIG_HEADLESS_OUTPUTS=2`), by hand on athanor-ref until a continuous-integration job runs `RIG_COMPOSITOR=athanor`. The scheduled job keeps the cosmic-comp run. *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it; #1602):* the rig draws every case under athanor-sulphur, with no variable to ask for it, and the scheduled job is removed.
- **OV19.** The click and Enter that activate a window land in step 3, with the pointer actions, not in step 2.
- **The patches of decisions 4 and 5 are not written.** The three-finger swipe and the reduced-motion switch are behaviour of the own compositor, and cosmic-comp's session keeps its four-finger switch and its 200 ms slide, so that `enable-animations` does not reach that slide, which is a departure from what this document promised through decision 5 and `doc_accessibility.md` AX9.

## 1. Scope, non-goals and rationale

### Scope

Stage 7 of `doc_shell.md`, as the status line lists it: the overview program `athanor-overview`, its surfaces, contents, thumbnails, pointer and keyboard use, the ways of opening and closing it, the workspace-change indicator, the hot corner, the confinement, the tests and the order of construction; and, since 2026-10-06, the ownership of the window switcher on Alt+Tab (section 7), whose design revision 3 brings in section 8.

### Non-goals

Renaming workspaces, Stage Manager, snap layouts and tiling zones, Activities, and the shells drawn over other compositors' overviews (OV15); a compositor of our own (`doc_compositor.md` CO1); the bar's workspace indicator (F-bar-20); the window switcher's thumbnails, which come after its first release, and an overview in release 1.0 (section 8; maintainer decision, 2026-11-06), which revision 4 reverses: the overview is in release 1.0 (section 9; ADR-0141 decision 4).

### Rationale: context and verified facts

- **What binds this document.**
  - `doc_shell_standard.md`: the gate (ST2) and the register with its written exclusions (ST3). ST1 puts "the workspace overview" in scope. The ST5 thresholds apply: a first complete frame within 100 ms, 99% of frames on time during every animation including a workspace change, recovery within 1 s, a 24-hour soak, and a memory budget set by each surface's own specification. Also binding: scenarios (ST6), accessibility and languages (ST7), and the maintainer's aesthetic signature (ST8).
  - `doc_shell.md`: of COSMIC only cosmic-comp stays (SH3, whose stage 7 row reads "cosmic-workspaces | overview | 7 | our overview"). `athanor-sulphur-client` is the only crate that knows COSMIC (SH2). Each program is GTK4 in its own crate, with its logic free of GTK types (SH4). SH8 sets the crash-loop policy and SH13 the test matrix.
  - `doc_launcher.md`: resident programs opened through a D-Bus `Show` with an activation file (LA1, LA8). Layer surfaces are pinned per output and are never unmapped (LA8). Super belongs to the launcher, written once per user into `system_actions` (LA8). The Alt+Tab window switcher is left to the launcher's plan 3c (LA12).
  - `doc_bar.md`: the bar's Workspaces module and the dock's workspaces button open cosmic-workspaces "until stage 7" (`doc_bar.md#BR3`). Popups go on the output of the active workspace (BR4). Launches follow BR2.
  - `doc_visual_language.md`: VL7 sets radii and the grid. VL9 sets motion: 300 ms for large changes including the switch between workspaces, one curve, and zero duration when `enable-animations` is off; surfaces are opaque. `doc_accessibility.md` AX9: with reduced motion nothing slides.
  - `doc_compositor.md` (revision 2, approved by the maintainer on 2026-10-08): no compositor of our own (CO1). Window-management features enter through the register (CO2). Patches stay few, are proposed upstream first, and each has an exit (CO3).
  - `doc_osd.md` excludes F-osd-12, the workspace-change indicator: "the overview specification (`doc_overview.md`) owns workspace feedback" (`doc_osd.md#OD14`). `doc_settings.md#SE14` leaves hot corners to this document.
- **What runs today** (cosmic-workspaces 1.8.0-1.fc43, source tag `epoch-1.8.0`, crate 1.0.12, GPL-3.0-only, iced and libcosmic; read 2026-10-05). The cosmic-comp spec in the tree is 1.9.0 (`forge/specs/cosmic-comp/cosmic-comp.spec`); every source line of cosmic-workspaces, cosmic-comp and cosmic-settings cited in this document is at `epoch-1.8.0`, to recheck at `epoch-1.9.0`. *Amended on 2026-12-03 (proposed, to be approved by the maintainer with the pull request that records it; #1717):* the outgoing compositor's spec in the tree is at 1.12.0 since #1691, and the recheck is at `epoch-1.12.0`:
  - **Surfaces.** One layer surface per output on the `top` layer, namespace `cosmic-workspace-overview`, exclusive keyboard (`src/main.rs:263-265`). The surfaces are destroyed on hide (`:321-364`).
  - **Contents.** Live window thumbnails only for the active workspaces, and a live thumbnail of every workspace (`src/main.rs:372-385`). Both are captured through cctk with dmabuf buffers allocated through GBM and a Vulkan instance (`src/backend/wayland/vulkan.rs:24`).
  - **Actions.**
    - Drag a window to a workspace, and drag to reorder workspaces.
    - Pin a workspace.
    - Close a window with its button or a middle click.
    - Scroll to switch workspace, limited to one switch per 200 ms (`src/main.rs:56`).
    - Escape closes the overview (`src/main.rs:1078`).
    - Typing a character starts cosmic-launcher or cosmic-app-library with no text, according to cosmic-comp's `action_on_typing`, so the character is lost (`src/main.rs:328-345`).
  - **Gaps.** New workspace and close workspace are commented-out code (`src/main.rs:803`, `:918`). There is no arrow-key navigation, and no accessibility at all: iced has no AT-SPI support, and libcosmic's text inputs emit no accessibility node (pop-os/libcosmic#1429, `doc_shell.md#1-context`).
  - **D-Bus.** It exports `com.system76.CosmicWorkspaces` with `Show` and `Hide` (`src/dbus.rs:18-29`).
  - **How it is opened.** cosmic-comp binds Super+W and `XF86LaunchA` to `System(WorkspaceOverview)` (`/usr/share/cosmic/com.system76.CosmicSettings.Shortcuts/v1/defaults:106,127`, owned by cosmic-comp-1.8.0-1.fc43.athanor1). The action runs `cosmic-workspaces` (`system_actions:57`, owned by cosmic-settings-daemon-1.8.0-1.fc43). The bar and the dock open it through `Opener::Workspaces` (`system/athanor-sulphur-client/src/launch.rs#Opener`, `#impl Opener`), with `Activate` on a cold start and `Show` on a warm one.
- **Its defects.**
  - **A crash on NVIDIA.** On the maintainer's desktop it dies with SIGSEGV about 30 ms after a cold start that is shown at once, which is the bar's path. Its backend thread calls `vkCreateInstance` while wgpu enumerates instance extensions in the same Vulkan loader, and NVIDIA's ICD calls a null entry. Shown one second later, it does not crash (observed by the maintainer on 2026-10-01; the check is item 9 of section 5).
  - **A crash in the dev VM.** It crashes there because cosmic-comp rejects its capture buffers on the virgl render node (observed during shell package 2a, PR #68, 01d100c1; the virgl VM is described in `scripts/devvm/README.md`).
- **What cosmic-comp offers** (cosmic-comp tag `epoch-1.8.0`, read 2026-10-05, to recheck at `epoch-1.9.0`). *Amended on 2026-12-03 (proposed, to be approved by the maintainer with the pull request that records it; #1717):* the recheck is at `epoch-1.12.0`, the outgoing compositor's spec in the tree being at 1.12.0 since #1691.
  - **Workspace actions.** Workspaces advertise Activate, SetTilingState, Pin and Move only, with no Rename, Create or Remove (`src/shell/mod.rs:404-409,444-449`). The handler implements exactly those five requests (`src/wayland/handlers/workspace.rs`).
  - **Moving a window.** `zcosmic_toplevel_manager_v1` version 4 moves a window to an `ext_workspace_handle_v1` on an output (`src/wayland/protocols/toplevel_management.rs:118,252-262`).
  - **Which workspace holds a window.** `zcosmic_toplevel_info_v1` version 3 reports each window's workspaces as `ext_workspace_enter`/`leave` and its per-output `geometry` (`toplevel_info.rs:320`; protocol XML at cosmic-protocols c0cff4db, vendored in the compositor client).
  - **Workspace settings.** `workspace_mode` (bound to an output by default), `workspace_layout` (vertical by default), `action_on_typing` and `workspace_wraparound` (`cosmic-comp-config/src/workspace.rs`).
  - **The workspace switch.** It is drawn by the compositor in 200 ms with `EaseInOutCubic` (`src/shell/mod.rs:124,601`). No setting changes it, and there is no reduced-motion path: no `animat*` key in `cosmic-comp-config`.
  - **Gestures.** Four-finger swipes switch workspace. Three-finger swipes are taken by the compositor and do nothing (`src/input/mod.rs:1154`, `:1195` "TODO: 3 finger gestures").
  - **No hot corner.** cosmic-comp has no hot-corner key or code. cosmic-settings 1.8.0 carries the string "Enable top-left hot corner for Workspaces" (`i18n/en/cosmic_settings.ftl:547-548`) and no code that uses it.
  - **A special case for the overview's namespace.** While a layer surface named `cosmic-workspace-overview` has a buffer on an output, cosmic-comp draws only layer surfaces there, hides fullscreen focus and excludes that surface from workspace captures (`src/utils/quirks.rs:10-25`, `src/backend/render/mod.rs:686`, `src/wayland/handlers/image_copy_capture/render.rs:405`). While any surface with that namespace exists on an output, workspace switches there are not animated (`src/shell/mod.rs:528-531`). The check looks at the namespace and the buffer, not at the layer.
- **What the compositor client offers today** (`system/athanor-sulphur-client`, worktree at c0ad0e90, 2026-10-05).
  - It reports windows (`Window { id, app_id, title, state, outputs }`) and workspaces (`Workspace { id, name, active, tiling, output }`) with a stream of events.
  - It can activate, minimise, unminimise and close a window, and set a workspace's tiling.
  - It captures a window into `wl_shm` through `ext-image-copy-capture-v1` (`src/capture.rs`, 500 ms timeout), built for the launcher's preview (LA6).
  - It does not report which workspace a window is on (LA6), and it cannot activate, move, reorder or pin a workspace.
- **The register** (`shell-features.md`, Workspace overview, rows `#workspace-overview`): 10 entries have, 7 are missing and 4 are proposed for exclusion. Three statuses are wrong:
  - F-overview-11, the hot corner, is marked have through "cosmic-settings hot corner option", which does not exist (above).
  - F-overview-12, gestures, is "not verified": four-finger workspace switching exists.
  - F-overview-09, search, depends on cosmic-launcher, which leaves at LA12.

### Why not upstream, and owners (SH3, scope budget A2-14)

The maintenance owner of each component below is the maintainer ([ADR-0097](../decisions/0097-owners-execution-firefox-processes.md)).

- **`athanor-overview`.** The upstream candidate is cosmic-workspaces. It falls short on facts above: no AT-SPI (iced), a crash on NVIDIA at a cold start shown at once, a capture path through GBM and Vulkan that the virgl VM rejects, no arrow-key navigation, new and close workspace as commented-out code, and the typed character lost on the way to the launcher. GNOME's overview belongs to gnome-shell, which is not on our stack. The compositor client already holds the typed calls the overview needs, so the program adds a surface and a model, not a protocol layer.
- **The hot corner.** cosmic-comp has no hot-corner key or code, and cosmic-settings 1.8.0 carries only the string. Drawing it in the shell (OV14) needs no compositor patch; a patch would be the alternative and CO3 asks for none when the shell can do it.

## 2. Interfaces and decisions

**OV1. One overview, replacing cosmic-workspaces.** On every output it shows that output's workspaces as a strip, and the windows of the selected workspace as a grid of thumbnails. This is the model of macOS Mission Control and GNOME's overview.

- **Super stays with the launcher** (LA8). The overview opens with Super+W, the `XF86LaunchA` key, the bar's Workspaces module, the dock's workspaces button, a three-finger swipe (OV13, decision 4, under the own compositor by the amendment of 2026-10-31) and the hot corner when the user turns it on (OV10, OV14).
- **The window switcher on Alt+Tab is owned by this document** (amended 2026-10-06, maintainer decision A2-24, #159; section 7). It is a surface of its own, not the overview's grid; F-overview-10. Revision 3 designs it in section 8: a Sal client of its own, `athanor-switcher`, not part of `athanor-overview` (maintainer decision, 2026-11-06).

**OV2. Programs and crates.**

| Crate                              | Unit                       | Role                                                                          |
| ---------------------------------- | -------------------------- | ----------------------------------------------------------------------------- |
| `forge/specs/athanor-overview`     | `athanor-overview.service` | the overview, the workspace-change indicator (OV12) and the hot corner (OV14) |
| `system/athanor-sulphur-client` | none, the existing library | gains the workspace calls and the window-to-workspace mapping of OV3          |

- **One crate, two targets,** as `athanor-bar`.
  - A library holds the logic: the model of windows and workspaces per output, the placement of window cards, keyboard navigation, the indicator's timing and the hot corner's rules. It has no GTK type and is tested without a display (SH4).
  - A binary holds the GTK4 surfaces of the overview. The window switcher is not in this crate and uses neither GTK4 nor gtk4-layer-shell: it is a Sal client (OV20; maintainer decision, 2026-11-06).
  - No new shared crate is created.
- **Resident and hidden,** as LA1 and CC2: a cold GTK4 start cannot meet ST5's 100 ms. The switcher is resident too, as a Sal client (OV20; proposed, revision 3).
  - It owns `os.athanor.Overview1` at `/os/athanor/Overview1`, with three methods: `Show()` (shows, and leaves it shown when it already is), `Toggle()` and `ShowApplication(s app_id)` (OV11). *Amended on 2026-12-19 (proposed, to be approved by the maintainer with the pull request that records it; #1587):* a fourth, `Hide()`, hides the overview and leaves it hidden when it already is, refused as the other three are; the three-finger swipe down of OV33 calls it.
  - A D-Bus activation file with `SystemdService=athanor-overview.service` starts the unit when it is down, so the program never runs outside its unit (LA8).
- **Renderer: Cairo,** pinned in code, as the other resident surfaces (SH4, LA1).
  - The process creates no Vulkan instance and links neither wgpu nor ash. The loader race of cosmic-workspaces therefore has nothing to race in this process.
  - If spike S3 shows that Cairo misses the smoothness threshold, the renderer and the memory budget return to the maintainer (section 4).
- **The main Wayland socket.** cosmic-comp offers the protocols the overview needs only to unsandboxed clients: window information and management, capture, and workspaces (`src/state.rs:647,688,690,736,748,760` at `epoch-1.8.0`, to recheck at `epoch-1.9.0`: capture, layer shell, window information and workspaces are created with `client_not_sandboxed`). So the overview keeps the main socket, as the launcher does (LA9) and as `doc_bar.md#BR2` allows for the shell's own components.
- **Crashes** follow SH8's policy, as the bar's do. After a restart the overview holds no state of its own beyond the cached thumbnails (OV6), which are lost. An overview that was open when the process was killed does not reopen (ST5, Recovery).

**OV3. What the compositor client gains.** Each addition is a typed call, a typed field or a typed event, with no COSMIC type crossing the boundary (SH2). Each one merges in its own change with its own tests, before the overview uses it (OV19, step 1).

- **`Window.workspaces: Vec<WorkspaceId>`,** from `ext_workspace_enter`/`leave` of `zcosmic_toplevel_handle_v1` version 3. A sticky window is on several workspaces. This also lifts LA6's limit: the launcher's preview may show a window's workspace.
- **`Window.geometry: Vec<(output, Rect)>`,** from the `geometry` event (version 2), used to draw workspace miniatures (OV5).
- **`Workspace.capabilities`:** whether cosmic-comp allows activate, move, pin and rename on that workspace. The overview hides an action the workspace does not allow; on 1.8.0, rename is never allowed.
- **`Workspace.pinned`,** from the cosmic workspace state.
- **The calls:**
  - `Client::activate_workspace(WorkspaceId)`, through `ext_workspace_handle_v1.activate` and a commit;
  - `Client::move_window(WindowId, WorkspaceId)`, through `move_to_ext_workspace` with the workspace's own output;
  - `Client::move_workspace(WorkspaceId, before: WorkspaceId)` and `after`, through `move_before`/`move_after` on the workspace layout's axis;
  - `Client::set_workspace_pinned(WorkspaceId, bool)`.
- **The `window_management` module** that `doc_settings.md` (section 3, SE14) adds already reads `workspace_layout` and `action_on_typing`. The overview reads and watches those two values through it and writes neither. That module's owner is the Settings specification.

**OV4. The surfaces.**

- **One overview surface per output.**
  - It is created the first time the output is seen and kept for the life of the output, pinned and never unmapped, as LA8 requires: cosmic-comp drops the connection of a gtk4-layer-shell client that destroys a mapped layer surface (lines 5-12 of the GTK bar's `ui/popups.rs`, removed by the port to the toolkit: `git show f2041a63:forge/specs/athanor-bar/athanor-bar-1.0.0/src/ui/popups.rs`). The rule is the overview's: the switcher opens and closes its Sal surface on demand, and OV27 item 1 checks that both compositors keep its connection (proposed, revision 3).
  - When the output leaves, the window is let go, as the bar's popups are.
  - The surface has three configurations, switched in place:

  | State     | Layer        | Anchors       | Size               | Input region | Keyboard  |
  | --------- | ------------ | ------------- | ------------------ | ------------ | --------- |
  | hidden    | `background` | none          | 1×1, no content    | empty        | none      |
  | indicator | `overlay`    | none, centred | the indicator card | empty        | none      |
  | shown     | `overlay`    | all four      | the output         | whole        | exclusive |

- **The namespace is `athanor-overview`,** not cosmic-comp's special one (decision 1). If spike S3 shows that the windows drawn underneath break the smoothness threshold, a cosmic-comp patch that counts the special namespace only on the overlay or top layer is written then, proposed upstream first (CO3), and the overview moves to that namespace.
  - The special namespace counts a surface as an open overview whenever it holds a buffer, whatever its layer (`quirks.rs:13-25`). The hidden 1×1 surface would therefore hide every window on the output for the whole session.
  - The consequences: cosmic-comp keeps drawing the windows under the opaque overview, a workspace switch made from the overview animates underneath it, and a workspace capture of the active workspace would include the overview. OV5 does not use workspace captures, and spike S3 measures the drawing cost.
- **The keyboard.**
  - Every shown surface asks for exclusive keyboard interactivity, as cosmic-workspaces does, and cosmic-comp gives the keyboard to one of them. Spike S1 confirms that it is the surface on the output of the active window.
  - Patch 0001 of Athanor's cosmic-comp, which makes layer-surface keyboard focus follow changes of `keyboard_interactivity`, is required, as it is for the launcher (LA8).
- **A hot-corner surface per output** (OV14, decision 6).

**OV5. What the overview shows.** The overview has an opaque `surface` background from the tokens (VL9) and no blur. On each output:

- **The workspace strip.**
  - It holds every workspace of the output's group in cosmic-comp's order, including the empty last one that cosmic-comp always keeps (F-overview-04). The empty last workspace is how a new workspace is made: a window dropped on it creates the workspace (F-overview-03), because cosmic-comp 1.8.0 offers no Create.
  - The strip runs along the top edge when `workspace_layout` is horizontal, and down the start edge when it is vertical, so that it matches the direction of the compositor's switch. *Amended on 2026-12-18 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision of 2026-12-18, #1587):* when the workspaces do not fit along that edge, the miniatures shrink until the strip fits the output; along a horizontal strip the gaps between them shrink with them, and a vertical strip keeps its labels and gaps while each miniature stays at least as tall as its label, and past that drops the labels and shrinks the gaps too, the miniatures keeping their names for assistive technology (OV8). The strip does not scroll; scrolling it is planned after 1.0.
  - Each item is a miniature of the workspace, composed from still window thumbnails at each window's geometry (decision 2); a window whose capture fails is drawn schematically, as its rectangle with its application's icon. Its label is "Workspace n", localised, where n is its position. A pinned workspace shows a pin icon.
  - The selected workspace has the accent ring. On opening, the selected workspace is the active one.
- **The window grid.**
  - It shows the windows of the selected workspace as cards. A card holds the thumbnail (OV6), the application's icon and the window's title, which is cleaned as BR4 and LA9 clean external text: control and bidirectional characters are removed.
  - Placement is a pure function in the library: windows are ordered by their position on the output, top to bottom and then start to end. They are laid out in the fewest rows that fit them all at the largest common scale not above 1. Relative sizes are kept.
  - Minimised windows come last, with the label "Minimised". Sticky windows appear on every workspace.
- **Geometry and type.** Cards use `radius.card` (12) and miniatures `radius.control` (9). Spacing is in multiples of 6 (VL7). Text uses the type scale of VL6. Icons are Adwaita symbolic icons (VL8).
- **Several outputs.** Each output shows its own group. In `Global` workspace mode, how cosmic-comp groups the workspaces is checked by spike S4.

**OV6. Thumbnails.**

- **The capture path.** Captures go through the compositor client's existing path (`capture.rs`, `ext-image-copy-capture-v1` into `wl_shm`). There is no dmabuf, no GBM and no Vulkan.
  - This path works where cosmic-workspaces' dmabuf path failed (the virgl VM). Spike S2 confirms it there and in the CI rig.
- **What is captured.**
  - When the overview shows, it captures every window of the output's selected workspace, one capture in flight at a time, so a single full-size buffer exists at once.
  - While shown, a visible window is captured again at most four times a second.
  - Windows of other workspaces are captured once per opening, for the miniatures (decision 2).
- **Each capture is scaled down once,** to the largest size at which it can appear on that output, and the full-size buffer is released. Only the scaled texture is kept.
- **The first frame does not wait for captures.** The overview draws at once with the thumbnails cached from its previous opening, or with the application's icon where none exists. New captures replace the cached thumbnails as they arrive. ST5's "first complete frame" is this frame: every card and miniature is in place, with cached thumbnails or icons (maintainer decision of 2026-10-08, ADR-0099). The overview draws with `wl_shm` and Cairo; GL and GBM are not used.
- **Thumbnails never leave the process.** They are not written to disk, `os.athanor.Overview1` does not expose them, and they are dropped for a window when it closes. When the session locks (OV10), every cached thumbnail is dropped.

**OV7. Pointer actions.**

| Input                                             | Effect                                                                                                                          |
| ------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| Click a card                                      | activates the window, which also activates its workspace, and hides the overview                                                |
| Click a miniature                                 | selects that workspace and activates it (`activate_workspace`); the overview stays open                                         |
| Double-click a miniature                          | activates it and hides the overview                                                                                             |
| Click empty space                                 | hides the overview                                                                                                              |
| Middle click, or the card's close button on hover | closes the window                                                                                       |
| Drag a card onto a miniature                      | moves the window to that workspace (`move_window`; F-overview-05); onto the empty last one, creates a workspace (F-overview-03) |
| Drag a miniature along the strip                  | reorders workspaces (`move_workspace`; F-overview-06), when both workspaces allow Move                                          |
| Scroll over the strip                             | selects and activates the next or previous workspace, at most one switch per 200 ms, as cosmic-workspaces does                  |
| Secondary click on a card, Menu key, Shift+F10    | the window menu (below)                                                                                                         |
| Secondary click on a miniature                    | the workspace menu: "Keep this workspace" (pin) or "Don't keep this workspace"                                                  |

- **The window menu** (F-overview-17). It offers "Move to workspace", a submenu with every workspace of the output and "New workspace" (the empty last one). It offers "Move to display", a submenu that moves the window to the active workspace of another output, present only with two or more outputs. It also offers "Close".
  - cosmic-comp's own window menu already offers "Move to previous workspace", "Move to next workspace" and "Sticky window" (`resources/i18n/en/cosmic_comp.ftl:17-18`, `src/shell/grabs/menu/default.rs`), so F-overview-17 is met in two places.
- **Drags stay inside one output.** Moving a window to another output uses the menu. A drag across outputs is a declared limit: it would need a drag between two layer surfaces of one client across outputs, which no spike has checked.

**OV8. Keyboard and accessibility** (ST7, AX).

- **Keys.**
  - Arrow keys move the selection between cards by position, and within the strip by order.
  - Tab and Shift+Tab move between the strip and the grid.
  - Enter activates the selection: a card as a click does, and a miniature as a double-click does.
  - Page Up and Page Down select the previous or next workspace. Ctrl+1 to Ctrl+9 select workspace n.
  - Delete does nothing; closing a window from the keyboard goes through the window menu, so that no single key closes a window by accident.
  - Escape, Super+W and the key that opened the overview hide it, and focus returns to the window that had it.
- **The focus ring** is the accent ring of VL7 on `:focus-visible`, as AX requires of every surface.
- **An action that cannot be done** *(amended on 2026-12-26; proposed, to be approved by the maintainer with the pull request that records it)* is said at once and shown in a line at the bottom of that output's surface, until a later action succeeds there, a menu opens or the overview opens again.
- **AT-SPI.**
  - Each output's surface has the role `window`, named "Overview".
  - The strip is a list. Each miniature is a list item named "Workspace n, k windows", with "current" or "kept" as its state.
  - The grid is a list. Each card is a button named "<title>, <application>", with "minimised" as its state.
  - On opening, the selected card is focused and announced. Moving a window and switching a workspace are announced politely.
- **Right-to-left.** Under right-to-left text the strip and the grid mirror, and "start" means right.

**OV9. Typing hands off to the launcher** (F-overview-09). A printable key typed in the overview hides it and passes the text on, following cosmic-comp's `action_on_typing` as read through the compositor client (OV3):

- `OpenLauncher` calls `os.athanor.Launcher1.Search(s query)`, and `OpenApplications` calls `os.athanor.Library1.Search(s query)`. Each opens the program with the text in its query field. Both methods are defined in `doc_launcher.md` (LA8, `#LA8`).
- `None` ignores the key.
- Until those methods are built, the overview calls `Show()` and the first character is lost, as it is with cosmic-workspaces today (`src/main.rs:328-345`).

**OV10. Opening and closing.**

- **The callers.**
  - Super+W and `XF86LaunchA` call `Toggle()` through cosmic-comp's `WorkspaceOverview` system action (OV19, the switch).
  - `Opener::Workspaces` calls `Show()`, as openers show rather than toggle (`doc_bar.md`, shell 2a).
  - The hot corner calls `Show()` (OV14).
- **Every output at once.** The overview shows and hides on every output together. A click on a card on one output hides it on all.
- **It hides on:**
  - activating a window;
  - Escape;
  - a second `Toggle()`;
  - logind's `LockedHint` turning true, which the lock specification sets (decided by the maintainer on 2026-10-05, USBGuard).
  - `Show()` while `LockedHint` is true is refused and logged at info. The lock covers every layer surface anyway (`ext-session-lock-v1`). *Amended on 2026-12-10 (proposed, to be approved by the maintainer with the pull request that records it; #1587):* `Toggle()` and `ShowApplication` are refused alike, each with `AccessDenied` and the same line at info, and a lock state that cannot be read within two seconds counts as locked, as the window switcher's calls are (OV24).
- **Motion** (VL9).
  - Opening and closing take 300 ms, a large change, on VL9's one curve: the overview fades in while the cards move from their windows' positions to their places in the grid, and the reverse on closing. *Amended on 2026-12-18 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision of 2026-12-18, #1587):* the overview fades its surface in and out instead of moving each card, since Sal has no motion of a single widget yet; the cards' travel waits for it (#2105). With `enable-animations` off the fade is removed.
  - With `enable-animations` off, both are instant.
  - The compositor's own workspace switch is outside this program (OV13).

**OV11. The windows of one application** (F-overview-13, App Exposé).

- `ShowApplication(app_id)` opens the overview with the grid limited to that application's windows across every workspace of each output, with the strip hidden.
- Clicking a card works as in OV7.
- The dock's application menu gains "Show all windows", which calls `ShowApplication`. Section 3 asks `doc_bar.md` for this; that change is the dock's.

**OV12. Feedback when the workspace changes** (F-osd-12, which `doc_osd.md#OD14` gives to this document). The overview draws its own indicator card (decision 3).

- **When it appears.** When an output's active workspace changes while the overview is hidden, that output's surface switches to the indicator state (OV4). The change may come from a key, a gesture, the bar, a window activation or any other cause.
- **The card.** It is centred on the output with `radius.panel`, the `float` shadow and the opaque surface. It shows one dot per workspace with the active one filled, and the label "Workspace n". The dots run horizontally or vertically as `workspace_layout` does.
- **Timing and accessibility.** The card stays 1 s and appears and leaves in 200 ms (`motion.normal`, as the on-screen display does); with reduced motion it appears and leaves at once. It takes no input and no focus. Its label is announced politely.
- **Repeated changes** within the second update the same card and restart its timer.
- **It never appears while the overview is shown,** or when the change came from the overview itself.
- **The bar's workspace indicator** (F-bar-20, missing) stays the bar's and is not designed here.

**OV13. Switching workspaces without the overview.**

- **Unchanged from COSMIC.** The compositor's shortcuts stay as COSMIC ships them: Super+1 to Super+9 and Super+0 to switch, Super+Shift with the same keys to move the window, Super+Ctrl with the arrows or h, j, k, l to step, and Super+Shift+Ctrl to carry the window (`defaults:28-61`).
- **Four-finger swipes** switch workspace, also unchanged (`src/input/mod.rs:1185-1260`).
- **Drawn by cosmic-comp.** The switch animation is the compositor's, in 200 ms with `EaseInOutCubic`; VL9 is amended to that duration (section 3).
- **Reduced motion reaches it through a patch** (decision 5). A cosmic-comp patch adds one boolean configuration key that makes the workspace switch instant. `athanor-sulphur-client` writes it from `enable-animations`, as `athanor-style` mirrors the other preferences (VL4). The patch changes no duration. It is proposed upstream first, and its exit is upstream adding a reduced-motion setting (CO3). Not written (amendment of 2026-10-31): the own compositor carries the switch once it has a slide (`doc_own_stack.md` decision 32).
- **A three-finger swipe opens the overview** (decision 4). A cosmic-comp patch maps a vertical three-finger swipe, which the compositor takes today and ignores (`src/input/mod.rs:1195`), to the `WorkspaceOverview` system action: up shows, down hides. No application loses a gesture. The patch is proposed upstream first, and its exit is upstream implementing that TODO (CO3). Not written (amendment of 2026-10-31): the own compositor carries the swipe (`doc_own_stack.md` decision 32).

**OV14. The hot corner** (F-overview-11). Drawn by the shell, off by default (decision 6).

- **The surface.** A second pinned layer surface on each output: `overlay` layer, anchored to the top corner on the start side (top-left, or top-right under right-to-left text), 1×1. It takes no keyboard. Entering it with the pointer calls `Show()`.
- **Its input region is empty:**
  - while the setting is off;
  - while the active workspace of that output holds a fullscreen window that is not minimised, read from `Window.state` and `Window.workspaces` (*amended on 2026-12-23, proposed, to be approved by the maintainer with the pull request that records it, #1941:* a minimised window keeps its fullscreen state and covers nothing, so it does not count);
  - while the overview is shown.
  - A drag never triggers it, because Wayland does not move pointer focus during a button grab.
- **The setting.** It is the GNOME key `org.gnome.desktop.interface enable-hot-corners` (maintainer decision of 2026-10-08, ADR-0099), whose vendor default in Athanor is `false` (GNOME's own is true); the default is set by an override shipped with the image's system configuration, not by this program. The overview reads the key and ships no schema of its own. The Settings app shows it on its Desktop page (`doc_settings.md` SE14). Turning it off empties the input region and never destroys the surface (OV4).
- **The bar's corner pixel.** With the bar at the top, the corner pixel belongs to the hot corner while the setting is on, as GNOME's Activities corner does.

**OV15. Register entries this document does not build.** Section 3 records each in the register.

- F-overview-07, renaming workspaces: excluded in release 1. cosmic-comp 1.8.0 neither advertises nor handles Rename (decision 7). The overview offers the action only on a workspace whose capabilities include Rename (OV3), so it appears when upstream adds it.
- F-overview-10, Alt+Tab: owned by this document since 2026-10-06 (A2-24, #159; section 7) and designed by revision 3 in section 8. It is not built by the overview: it is `athanor-switcher`, in release 1.0, while the overview stays in release 1.1 (ADR-0138, `docs/decisions/0138-own-components-in-1-0.md`, pull request #1017; maintainer decision, 2026-11-06). *Reversed by revision 4: the overview is in release 1.0 (section 9).*
- F-overview-14, Stage Manager: excluded. It is a window-management model of its own, which CO2 would bring in as a register entry of the Window management surface. Nothing in cosmic-comp supports it.
- F-overview-15, snap layouts and tiling zones: moved to the Window management surface that `doc_compositor.md` CO2 proposes. It is a compositor feature, not an overview feature.
- F-overview-16, Activities: excluded. It would add a second axis of separation over workspaces with no compositor support. Separate workspaces per output already cover the common use.
- F-overview-18 to F-overview-21: the proposed exclusions are confirmed. Each describes a shell drawn over the overview of another compositor (niri, Hyprland), which cosmic-comp does not have.

**OV16. Confinement and privacy.**

- **Landlock at start,** as BR1 and LA9.
  - Read access covers the icon and theme directories, the application directories for desktop entries, and dconf.
  - Write access covers only what GTK needs (the same list as the bar's: its runtime directory, dconf, its cache, `/tmp` and `/dev/dri`). The switcher is not a GTK program and has a list of its own (OV26; proposed, revision 3).
  - It has no read access to `$HOME` beyond its configuration.
  - It has no TCP: Landlock ABI 4 denies bind and connect, and the unit allows only `AF_UNIX`.
- **The unit** is confined as `athanor-shelld.service` is (`NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome=read-only`, `RestrictAddressFamilies=AF_UNIX`, which alone keeps it off the network, `SystemCallFilter=@system-service`; `athanor-shelld.service` sets no `IPAddressDeny`). Its `MemoryHigh` is set at 1.5 times the budget of section 4, item 4, the convention of `doc_accessibility.md` AX3.
- **No privilege.** The overview starts no application and has no polkit action, setuid program or system unit. Activating a window, moving it and switching workspaces are compositor requests made on the user's own session socket.
- **What a caller can do.** Any unconfined session peer can call `os.athanor.Overview1`, as with LA8. A call can only show or hide the overview on the user's own screen; nothing runs and nothing is returned. Squatting the name blocks the overview.
- **Window content.** Thumbnails show only the user's own windows, to the user. OV6 keeps them in memory only and drops them when the session locks.

**OV17. Retiring cosmic-workspaces.** In one change at the switch (OV19, step 5):

- remove the COSMIC overview's package from the `upstream_desktop` list of `forge/config/packages.json`;
- point `Opener::Workspaces` at `os.athanor.Overview1.Show` (`launch.rs#Opener`; the bar's module and the dock at `athanor-dock-1.0.0/src/ui/surface.rs#Surface::place` follow without change);
- set the `WorkspaceOverview` entry of the `system_actions` file under `/usr/share/athanor/cosmic-defaults` (LN9's bullet "The `system_actions` file", the single owner by the ruling of 2026-10-05) to a `gdbus call` of `os.athanor.Overview1.Toggle`, written as LA8 writes the launcher's;
- update `scripts/devvm/compositor-acceptance.sh`, which opens cosmic-workspaces;
- enable `athanor-overview.service` by preset.

The NVIDIA crash of cosmic-workspaces leaves with it. No interim fix to cosmic-workspaces is designed: the replacement is the fix. *Amended on 2026-12-18 (proposed, to be approved by the maintainer with the pull request that records it; #1587):* the last step, the preset that enables `athanor-overview.service`, comes before the switch, in the change that builds the workspace indicator (OV12) and the hot corner (OV14), which act before any call and so need the process started with the session; the unit stays D-Bus-activated as well (OV2). The switch's change keeps the other steps. *Amended on 2026-12-19 (proposed, to be approved by the maintainer with the pull request that records it; #1587):* the first step names the list without a symbol citation, since the change it orders leaves the list without the name; the third step is not taken, since that file serves a session the image no longer offers, and COSMIC's stock Super+W command is kept out of the import (`os13-bindings.toml`, `[cosmic]`) for as long as COSMIC settings are imported, whatever sessions the image ships; a `bindings.toml` of an earlier import that holds the command keeps the default, in the compositor and in Settings' list. *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it; #1590):* the second and fourth steps name their files without the function that showed a COSMIC component and without the stage that opened one: both left with the last COSMIC components the shell opened.

**OV18. Tests.**

- **Surface cases.** Each scene runs SH13's matrix of 12 cases (scale {1.0, 1.5} × theme {light, dark} × text {English, German, a right-to-left pseudo-locale}). There are 7 scenes, 84 cases:
  - no windows;
  - six windows over three workspaces;
  - twenty windows on one workspace;
  - a minimised and a sticky window;
  - the window menu open;
  - `ShowApplication`;
  - the indicator card.

  The windows are the rig's test clients with static content, so the thumbnails are reproducible. The two-output cases (OV5, OV7's menu, OV12) run in the KVM runner's scheduled job, as SH13 places them.

- **Without a display.** Unit tests in the library cover:
  - card placement (zero, one and forty windows, extreme aspect ratios, right-to-left);
  - keyboard navigation across rows of unequal length;
  - the indicator's timer under repeated changes;
  - the hot corner's input-region rule (fullscreen, overview shown, setting off);
  - the cleaning of titles.
- **The compositor client's additions** are tested against the fixture compositor the client already uses, one test per call and per event of OV3. The tests include a request for a window that has just closed (spike S5).
- **Accessibility** (ST7). Every card, miniature and menu item is reached with the keyboard alone and carries the name and state of OV8. This is checked by AT-SPI in the surface cases, skipping nodes destroyed during the walk (`doc_bar.md`, BR9).
- **Scenarios** (ST6) cover every register entry that this document meets (F-overview-01 to 06, 08, 09, 11, 13, 17; F-osd-12): each with a real pointer or keyboard input, the expected state read from the compositor client and the expected screen.

**OV19. Construction.** Each step merges on its own. `athanor-overview.service` stays disabled by default and cosmic-workspaces stays the overview until step 5. From step 2 on, the maintainer installs each build on the reference laptop and judges it on screen before it merges. The library's tests run on every change.

1. **Foundations, with nothing visible.** Each addition of OV3 to the compositor client merges in its own change, with its tests. The crate gets its library (placement, navigation, indicator timing, hot-corner rule), its unit, `os.athanor.Overview1`, the activation file and Landlock. Spike S1 proves the three surface states and the hot-corner surface on cosmic-comp 1.8.0-1.fc43.athanor1 (and 1.9.0, to recheck at `epoch-1.9.0`) before anything is drawn on them.
2. **The first overview the maintainer sees,** opened by hand with `gdbus`:
   - the strip, with miniatures composed from still captures (decision 2);
   - the grid of the active workspace with live thumbnails;
   - click and keyboard to activate;
   - Escape;
   - opening and closing motion.
3. **Workspace operations:**
   - dragging windows and workspaces;
   - the window and workspace menus;
   - two outputs;
   - `ShowApplication` (and the dock's entry once `doc_bar.md` adds it);
   - typing handed to the launcher.
4. **Feedback and reach:**
   - the indicator of OV12;
   - the hot corner of OV14 with its GNOME key;
   - the cosmic-comp patches of decisions 4 and 5, each in its own change under CO3, after its upstream proposal is filed. Not written (amendment of 2026-10-31).
5. **The gate and the switch.** The gate runs first: the measurement on the reference laptop, the scenarios, accessibility and languages, the 84 surface cases and the maintainer's aesthetic signature (ST2). Then the change of OV17 and the register updates of section 3 merge together.

### Failure behaviour

- **A crash** follows SH8's policy, as the bar's. The overview holds no state beyond the cached thumbnails, which are lost, and an overview that was open does not reopen (OV2).
- **A capture that fails** draws the window schematically, as its rectangle with its application's icon (OV5); the first frame never waits for captures (OV6).
- **A request for a window that has just closed** is harmless and tested (OV18, spike S5); a workspace that does not allow an action does not offer it (OV3).
- **`Show()` while the session is locked** is refused and logged at info; the overview hides when `LockedHint` turns true and drops every cached thumbnail (OV10).
- **An output that leaves** lets its window go; a hidden surface is never unmapped otherwise (OV4).
- **A squatted name** blocks the overview and nothing else (OV16).
- **Spike failures** send their rule back to the maintainer (section 4, item 1).

## 3. Changes to other documents

Applied with the approval of this document.

**Requirements of earlier drafts, met here.**

- `doc_osd.md` (`#OD14`), F-osd-12: workspace feedback belongs to the overview. Met by OV12 (decision 3, the overview's own card). F-osd-12 moves from the on-screen display's table to the overview's entries.
- `doc_settings.md` (`#SE14`), SE14: hot corners belong to the overview specification. Met by OV14 (decisions 6 and 8).
- `doc_shell.md` SH3 (`#SH3`): stage 7, "our overview". Met by OV1 and OV17.
- `doc_bar.md` (`#BR3`): the Workspaces module opens cosmic-workspaces until stage 7. Met by OV17, which repoints `Opener::Workspaces`.
- `doc_launcher.md` LA6: the window preview could not show a window's workspace. OV3 adds `Window.workspaces`, which the launcher may use; this is not required of it.

**Interfaces this document needs, and their owners.**

- **`athanor-sulphur-client`** (owner: `doc_shell.md`, SH2): the additions of OV3.
- **`athanor_sulphur_client::window_management`** (owner: `doc_settings.md`, section 3): read and watch of `workspace_layout` and `action_on_typing`.
- **`os.athanor.Launcher1` and `os.athanor.Library1`** (owner: `doc_launcher.md`, LA8, `#LA8`): the method `Search(s query)` on each, already defined there, which shows the program with `query` in its field and selects the first result as typing would. Only `athanor-overview.service` needs it; the same toggle rules as `Show` apply to an already shown launcher, except that `Search` never hides.
- **The `system_actions` file** (owner: `doc_languages.md` LN9, at `/usr/share/athanor/cosmic-defaults/cosmic/com.system76.CosmicSettings.Shortcuts/v1/system_actions`, by the ruling of 2026-10-05; no file is owned by two RPMs): a `WorkspaceOverview` entry calling `os.athanor.Overview1.Toggle`, added at OV19 step 5.
- **The dock** (owner: `doc_bar.md`): a "Show all windows" entry in an application's menu, calling `ShowApplication` (OV11).
- **The Settings app** (owner: `doc_settings.md`, SE14): a "Hot corner" switch on the Desktop page writing `org.gnome.desktop.interface enable-hot-corners` (decisions 6 and 8).
- **The lock** (owner: `doc_lock_and_prompts.md`): `LockedHint` set by our lock, which the maintainer's decision on USBGuard of 2026-10-05 already requires; the overview only reads it.
- **athanor-sulphur's key bindings** (owner: `doc_own_stack.md` OS13): Alt+Tab and Alt+Shift+Tab bound to `Action::Call` of `os.athanor.Switcher1.Next` and `Previous` (maintainer decision, 2026-11-06), through two calls that are not coalesced and do not act while locked, with the fixture test OS13 asks for (OV21; proposed, revision 3).
- **athanor-sulphur's allow-list** (owner: `doc_own_stack.md` OS4): the switcher's line of OV26 (proposed, revision 3).
- **athanor-sulphur's escape key** (owner: `doc_own_stack.md` OS4 and decision 30): Alt+Tab and Alt+Shift+Tab lift the escape of the switcher's identity before their call (OV24; proposed, revision 3).
- **cosmic-comp's system actions** (the user's copy, written once per user as LA8 writes the launcher's): `WindowSwitcher` and `WindowSwitcherPrevious` calling `os.athanor.Switcher1` (maintainer decision, 2026-11-06), written by the switcher (OV21; proposed, revision 3).
- **`athanor_sulphur_client::shortcuts`** (owner: `doc_shell.md` SH2): the exclusive `flock` beside `system_actions` around the read-modify-write, and one locked pass that binds several actions with one marker each, for every writer (OV21, OV28 step 5; proposed, revision 3).
- **Sal** (owner: `doc_own_stack.md` OS7): the prerequisites of OV27, in one pull request shared with the lock (`doc_lock_and_prompts.md` LP18) and the on-screen display (proposed, revision 3).

**Amendments to approved or pending documents.**

- **`shell-features.md`, Workspace overview:**
  - F-overview-11 goes from `have` to `missing`, with the reason (no hot corner in cosmic-comp or cosmic-settings 1.8.0), and back to `have` at OV19 step 4 (decision 6).
  - F-overview-12 becomes `partial`: four-finger workspace switching exists, and goes to `have` when the own compositor's three-finger swipe ships (amendment of 2026-10-31). *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it; #1587):* it stays `partial` after that swipe, until athanor-sulphur has the four-finger swipes of OV13 too.
  - F-overview-09's source becomes OV9 at the switch, replacing cosmic-launcher.
  - F-overview-13 goes to `have` at step 3.
  - F-overview-07, 14 and 16 become `excluded`, with the reasons of OV15.
  - F-overview-15 moves to Window management (CO2).
  - F-overview-10 names this document as owner (section 7).
  - F-overview-18 to 21 become `excluded`.
  - Every `cosmic-workspaces` source becomes `athanor-overview` at the switch.
- **`doc_visual_language.md` VL9** (ruling of 2026-10-05, on the PR #119 branch): the workspace slide takes the compositor's 200 ms with `EaseInOutCubic`, not 300 ms; the patch of decision 5, not written (amendment of 2026-10-31), only added the on/off switch.
- **`doc_accessibility.md` AX9:** reduced motion reaches the own compositor's workspace switch once it has a slide; the patch of decision 5 is not written (amendment of 2026-10-31).
- **`doc_accessibility.md` AX3** (ruling of 2026-10-05): its `ScreenReader` entry moves to the `system_actions` file under `/usr/share/athanor/cosmic-defaults`, not a file in the cosmic-comp package.
- **`doc_portal.md` section 3** (ruling of 2026-10-05): its `Screenshot` entry goes to the same file.
- **Amendments of 2026-10-08 (ADR-0099):** `doc_settings.md` SE14 writes the GNOME key of OV14 instead of a schema of this program; `doc_shell_standard.md` ST5 cites this document's memory budget as section 4, item 4.
- **`doc_compositor.md` CO3:** two patches, the three-finger swipe (decision 4) and the reduced-motion switch (decision 5), neither written (amendment of 2026-10-31); a third, the overview namespace on the overlay or top layer, only if spike S3 fails (decision 1).
- **Owed to revision 3** (the window switcher, section 8), each proposed in revision 3, in the pull request of OV28 step 1 unless it says otherwise:
  - `docs/operations/release-1.0.md`: amended by ADR-0138 (`docs/decisions/0138-own-components-in-1-0.md`, pull request #1017) itself (row 12, section 3); nothing more is owed here.
  - `doc_own_stack.md`: the 1.1 placement of the window switcher at the lines ADR-0138 lists (about 423, 666, 778, 917 to 920, 940 and 1205), and OS13's list of default bindings, which gains Alt+Tab and Alt+Shift+Tab.
  - `doc_session.md` SN16, gap 8 (`#SN16`): split into the overview, still absent under athanor-sulphur, and Alt+Tab, closed at OV28 step 4. Revision 5 of that document, approved with revision 4 of this one, places both in release 1.0, the overview by section 9.
  - `doc_launcher.md` LA12 (`#LA12`) and "Left for plan 3c" (`#6-state-after-plan-3a`): the switcher of this document exists in release 1.0, and the switch, with `athanor-launcher` rewritten in Sal and `athanor-library` (decisions 13 and 14), removes cosmic-launcher, pop-launcher and cosmic-app-library once OV28 steps 4, 5 and 6 have merged and section 8's acceptance holds.
  - `doc_shell.md` SH3, the row of cosmic-launcher (`#SH3`): its condition is met by OV28 step 7.
  - `shell-features.md` F-overview-10 (`#workspace-overview`): owned by this document, not by "the launcher's plan 3c"; its source becomes `athanor-switcher` at OV28 step 7.
  - `docs/architecture/components.toml`: an entry for `forge/specs/athanor-switcher`, status "specified", spec `doc_overview.md`, item OV20.
  - The README of athanor-sulphur, its paragraph on bindings: with OV28 step 4, not in the documentation pull request.

## 4. Open doubts

1. **The spikes,** each a short probe on the image as shipped, run in OV19 step 1 (S1, S5) or step 2 (S2 to S4). A spike that fails sends its rule back to the maintainer.
   - **S1. Surface states** (the overview's; the switcher's Sal surfaces are checked by OV27 item 1). Whether one gtk4-layer-shell surface switches between the three states of OV4, and whether the hot-corner surface empties and refills its input region, on cosmic-comp 1.8.0-1.fc43.athanor1 without the connection being dropped. Also: whether the overlay layer draws above a fullscreen window, which shown surface receives the keyboard, and that a drag reaching the corner does not enter the hot-corner surface.
   - **S2. Capture.**
     - Whether `ext-image-copy-capture-v1` returns content for a window on an inactive workspace and for a minimised window, and how old that content is.
     - How long one 1920×1080 `wl_shm` capture takes on the UHD 620.
     - Whether captures work in the hosted CI rig (llvmpipe) and in the virgl dev VM.
   - **S3. Drawing cost.**
     - Whether Cairo meets ST5's smoothness threshold for the 300 ms opening at 1920×1080 on the reference laptop, with cosmic-comp still drawing the windows underneath (decision 1). A failure brings the namespace patch of decision 1.
     - Whether GTK sets an opaque region that lets cosmic-comp skip those windows. This is unverified.
   - **S4. Global mode.** How cosmic-comp groups workspaces per output in `Global` workspace mode.
   - **S5. Stale windows.** Whether a request for a window that closed a moment earlier is harmless. The handle keeps a clone of the window (`toplevel_info.rs:105,675-679`), so no panic is expected, but `toplevel_management.rs:189-262` unwraps it; the probe confirms.
2. **The first complete frame** (ST5) is defined in OV6 as the frame with every card in place, with cached thumbnails or icons. Closed on 2026-10-08 (ADR-0099): the maintainer took that reading, so the overview keeps `wl_shm` and Cairo and brings back neither GL nor GBM.
3. **The four-per-second refresh** of live thumbnails (OV6) is a proposal. The step 2 measurement confirms or lowers it.
4. **Memory budgets.** These are proposals, not measurements; the first measurement confirms or corrects them.
   - `athanor-overview` at most 64 MB PSS at rest, hidden.
   - At most 128 MB PSS while shown with twelve windows at 1080p.
   - Back under the rest budget within 5 s of hiding.
   - Hidden surfaces cost about 3.4 MB each per output once shown, as the launcher measured (LA8).
5. **The Global mode** layout (S4) may need the strip to show workspaces that span outputs. The rule is written for the default mode, where workspaces are bound to an output.

## 5. Acceptance criteria

In CI (the hosted rig of SH13 and the KVM runner's scheduled job):

1. The library's tests and the compositor client's tests pass.
2. The 84 surface cases pass, and the AT-SPI walk finds the names, roles and states of OV8 in every case.
3. The two-output cases show each output's own workspaces, and the window menu's "Move to display" moves a window to the other output's active workspace.
4. `Show()` called while `LockedHint` is true leaves nothing above the lock, and a journal line at info records the refusal.

On the reference laptop athanor-ref, judged by the maintainer (and, for item 9, on the maintainer's desktop):

5. Super+W, `XF86LaunchA`, the bar's module and the dock's button open the overview. Its first complete frame arrives within 100 ms of the input at the 95th percentile, over 50 openings (ST5).
6. Opening, closing and a workspace switch made from the overview keep 99% of frames on time over 50 runs. With `enable-animations` off, the overview opens and closes with no intermediate frame.
7. Every action of OV7 and OV8 works:
   - a window moved by drag or menu reports its new workspace in the compositor client;
   - a reordered strip matches cosmic-comp's order;
   - a kept workspace survives being emptied.
8. A key or gesture switch shows the indicator on that output only, for 1 s. A switch made from the overview shows no indicator.
9. On the maintainer's NVIDIA desktop, 50 cold starts shown at once through `Opener::Workspaces` produce no crash. `athanor-overview` has no Vulkan instance: `/proc/<pid>/maps` maps no `libvulkan`.
10. Killed with SIGKILL, the overview is back within 1 s, and an overview that was open does not reopen.
11. With the hot corner on, the pointer in the start-top corner opens the overview, except over a fullscreen window and during a drag. With it off, the corner does nothing.
12. Memory stays within the budgets of section 4, item 4. The 24-hour soak of ST5 opens and closes the overview with twelve windows and records no crash, no restart and no growth above 10%.
13. Typing in the overview opens the launcher or the library as `action_on_typing` says. Once `Search` exists, the typed text is in the field.
14. After the switch, `rpm -q cosmic-workspaces` reports it absent, and every path that opened it opens `athanor-overview`.

## 6. Decisions taken

Decisions 1 to 7 were taken by the maintainer on 2026-10-05, and decision 8 on 2026-10-08. Each followed the recommendation put to the maintainer. Decisions 9 to 14 were taken by the maintainer on 2026-11-06 for revision 3 (ADR-0138, pull request #1017).

1. **Which layer namespace?** (OV4) Choice: the neutral namespace `athanor-overview` now, with pinned surfaces; a cosmic-comp patch counting the special namespace only on the overlay or top layer only if spike S3 fails. Reason: it needs no patch on cosmic-comp 1.8.0, and the cost it leaves (windows drawn under the overview) is measured before anything depends on it; the special namespace with pinned surfaces would hide every window all session (`quirks.rs:13-25`).
2. **What do the workspace miniatures show?** (OV5, OV6) Choice: still window captures composed at each window's geometry, with the schematic (rectangle and icon) as fallback per window. Reason: it meets F-overview-02 as written on the shm path, and the fallback keeps every window visible when a capture fails; cosmic-comp's workspace capture would contain the overview itself under a neutral namespace.
3. **What feedback does a workspace change give?** (OV12) Choice: the overview's own indicator card. Reason: the only option that gives feedback with reduced motion and in every layout, on surfaces that already exist, without reversing OD's exclusion.
4. **Does a touchpad gesture open the overview?** (OV13) Choice: a cosmic-comp patch mapping the vertical three-finger swipe to `WorkspaceOverview`, proposed upstream first. Reason: it closes F-overview-12 on laptops with the smallest patch, on a gesture the compositor already takes and ignores. Not written (`doc_own_stack.md` decision 32).
5. **Does reduced motion reach the workspace slide?** (OV13) Choice: a cosmic-comp patch adding an on/off key, written by the compositor client from `enable-animations`, proposed upstream first; the duration stays the compositor's 200 ms and VL9 is amended to it. Reason: reduced motion is an accessibility need and the workspace slide is the motion users meet most often. Not written (`doc_own_stack.md` decision 32).
6. **Is there a hot corner?** (OV14) Choice: drawn by the shell, one 1×1 overlay surface per output, off by default, switched on Settings' Desktop page. Reason: it meets F-overview-11 without a patch; off by default avoids accidental openings for new users.
7. **Can workspaces be renamed?** (OV15) Choice: excluded in release 1; the action shows only when the compositor advertises Rename. Reason: cosmic-comp 1.8.0 neither advertises nor handles it, the capability check brings the feature with upstream at no cost, and CO3 keeps window-management patches for entries that matter more.
8. **First frame and hot-corner key** (OV6, OV14; 2026-10-08, ADR-0099). Choice: the first complete frame is every card in place with cached thumbnails or icons, drawn with `wl_shm` and Cairo, without GL or GBM; the hot corner is `org.gnome.desktop.interface enable-hot-corners`, with Athanor's vendor default `false`, and the overview ships no schema. Reason: the first needs no fresh thumbnail to be a complete frame and keeps the renderer that cannot race on Vulkan; the second is the key GNOME users and tools already know, and A2-20 prefers an existing GNOME key to a new one.
9. **Is the window switcher in 1.0, and what is it?** (OV20, OV21) (maintainer decision, 2026-11-06) Choice: in release 1.0, a Sal client, `athanor-switcher`, owning `os.athanor.Switcher1` with `Next` and `Previous`, serving both sessions: athanor-sulphur binds Alt+Tab through `Action::Call`, and cosmic-comp through its `system_actions`. Reason: ADR-0138 decisions 2 and 6; a client keeps `doc_own_stack.md` decision 30 (the compositor draws no text), reaches Orca through AT-SPI as OS8 asks, and keeps Alt+Tab working in cosmic-comp's session once cosmic-launcher leaves.
10. **What does it show?** (OV22) (maintainer decision, 2026-11-06) Choice: every window of every workspace, by icon and title, in order of most recent use, on the focused output. Thumbnails come later.
11. **Which keys?** (OV21) (maintainer decision, 2026-11-06) Choice: Alt+Tab and Alt+Shift+Tab.
12. **What stays in 1.1?** (maintainer decision, 2026-11-06) Choice: the overview, `athanor-overview`, and the retirement of cosmic-workspaces (ADR-0135). *Reversed by ADR-0141 decision 4, which amends ADR-0135 decision 3 and ADR-0138 decision 2: both are in release 1.0 (section 9).*
13. **What leaves with cosmic-launcher?** (OV28 step 7) (maintainer decision, 2026-11-06) Choice: Athanor's own application library, `athanor-library` (`doc_launcher.md` LA1, LA7), is in 1.0, and cosmic-app-library leaves in the same change as cosmic-launcher and pop-launcher (ADR-0138 decision 2).
14. **Which launcher becomes the default?** (OV28 step 7) (maintainer decision, 2026-11-06) Choice: `athanor-launcher`, today a GTK4 program, is rewritten in Sal in 1.0, chosen over keeping it in GTK4 until 1.1 (ADR-0138 decisions 2 and 6); its design is `doc_launcher.md`'s.

Everything else in section 8 is marked "(proposed, revision 3)", and its approval decides it: the focused-output rule and the layout (OV22), the order of use kept in the client (OV23), the held modifier, the release of it or Enter to activate, Escape or a lost keyboard to cancel, and the lifting of the escape (OV24), the AT-SPI focus at map and the Orca transcript (OV25), the confinement and the one locked writer of `system_actions` (OV21, OV26), the Sal prerequisites (OV27), the order of the pull requests (OV28), the failure behaviour and the acceptance criteria.

## 7. Amendment of 2026-10-06: the window switcher on Alt+Tab

Maintainer decision A2-24 (#159), from specification audit 2 of 2026-10-05. It overrides sections 1 to 6 where they disagree.

- **The gap it closes.** Section 2 handed Alt+Tab to the launcher's plan 3c, and `doc_launcher.md` LA12 handed it back to plan 3c as well, so no document designed it. cosmic-launcher serves Alt+Tab today: cosmic-comp's `WindowSwitcher` action runs `cosmic-launcher alt-tab` (LA12).
- **Ownership.** This document owns the window switcher on Alt+Tab (F-overview-10). It switches between windows, which is the overview's domain, and it reads the same toplevel and workspace state the overview reads through the compositor client (OV2, OV3), so it adds no new source of truth.
- **Until it exists, cosmic-launcher stays.** LA12's switch may remove cosmic-app-library and pop-launcher with the launcher's own programs, but `cosmic-launcher` leaves the image only in the same change that binds Alt+Tab to the switcher of this document. Removing it earlier leaves Alt+Tab doing nothing. `doc_shell.md` SH3 carries the same condition in its table.
- **What is not decided here.** The switcher's layout, its keys (Alt+Tab, Alt+Shift+Tab and any others), whether it spans workspaces and outputs, its accessible names and its reduced-motion behaviour come in a later revision of this document, which states its "why not upstream" under the scope budget of `doc_shell.md` SH3 (cosmic-launcher's own switcher is the upstream candidate) and is reviewed like any revision. Release 1 of the overview (OV1 to OV19) does not build it. Revision 3 decides these in section 8, which overrides this section where they disagree.
- **Changes owed to other documents:** `doc_launcher.md` LA12 and its "Left for plan 3c" line name this document as the owner of the window switcher, and plan 3c keeps only the switch of the launcher's own programs; `shell-features.md` names this document as the owner of F-overview-10 (the bullet of section 3 above).

## 8. Revision 3: the window switcher on Alt+Tab

Proposed on 2026-11-06 and approved by the maintainer with #1020 (ADR-0074). It designs what section 7 left undecided and overrides section 7 where they disagree. ADR-0138 (`docs/decisions/0138-own-components-in-1-0.md`, pull request #1017) places the switcher in release 1.0 (decision 2) and writes it in Sal (decision 6). Each rule names its source: "(maintainer decision, 2026-11-06)", or "(proposed, revision 3)" for what the approval of this revision decides.

### Scope

The program `athanor-switcher`: its bus interface, the bindings of both sessions, what it shows and in which order, its keys, its accessibility, its confinement, the Sal prerequisites it needs, the order of the pull requests that build it, its failure behaviour and its acceptance. The switch of LA12 that it makes possible stays `doc_launcher.md`'s.

### Non-goals

- Window thumbnails: they come later (maintainer decision, 2026-11-06).
- The overview, `athanor-overview`, and the retirement of cosmic-workspaces: they stay in release 1.1 (ADR-0135; maintainer decision, 2026-11-06). *Reversed by revision 4: both are in release 1.0 (section 9; ADR-0141 decision 4).*
- Switching between the windows of one application (Alt+grave), and Super+Tab under athanor-sulphur: not bound (proposed, revision 3). Under cosmic-comp, COSMIC's defaults bind Super+Tab and Super+Shift+Tab to the same system actions as Alt+Tab, so they reach the switcher there, and Super is then the held modifier (OV24).
- A switcher drawn by the compositor (section 6, decision 9).

### Rationale: context and verified facts

Read on `origin/iso-v0` at 6e143d23 (2026-11-06) and, for COSMIC's files, on the maintainer's desktop. Line numbers corrected against `iso-v0` at b1f3e0bb on 2026-11-17 (#1089).

- **What binds it.** ADR-0138 decisions 2 and 6; section 7 (A2-24) and `doc_launcher.md` LA12, which remove cosmic-launcher only with this switcher bound to Alt+Tab; SH1's rule for replacing a surface (`doc_shell.md`); `doc_own_stack.md` OS8 (Orca's transcript), OS13 (every default binding has a fixture test) and decision 30 (the compositor draws no title bars, with their text, theme and accessibility work).
- **cosmic-comp's session today.** COSMIC's `defaults` bind Alt+Tab and Super+Tab to `System(WindowSwitcher)`, and Alt+Shift+Tab and Super+Shift+Tab to `System(WindowSwitcherPrevious)` (`/usr/share/cosmic/com.system76.CosmicSettings.Shortcuts/v1/defaults:109-112`, cosmic-comp-1.11.0-2.fc43.athanor1). `system_actions:53,55` run `cosmic-launcher alt-tab` and `cosmic-launcher shift-alt-tab` (cosmic-settings-daemon-1.11.0-2.fc43). The compositor client writes a user's system action once with `shortcuts::set_system_action_once` (`system/athanor-sulphur-client/src/shortcuts.rs`, until #1602), as the launcher does for `Launcher` (`forge/specs/athanor-launcher/athanor-launcher-1.0.0/src/main.rs#main`). *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #1602):* the function has left the crate with the outgoing compositor, and nothing of Athanor writes COSMIC's shortcuts.
- **athanor-sulphur today** (`forge/specs/athanor-sulphur/athanor-sulphur-1.0.0`, below `S`).
  - Alt+Tab is unbound: the fixture test `the_unnamed_cosmic_keys_reach_the_client` lists it among COSMIC's keys that reach the client (`S/src/fixture.rs#the_unnamed_cosmic_keys_reach_the_client`). *Amended on 2026-12-10 (proposed, to be approved by the maintainer with the pull request that records it):* OV28 step 4 binds Alt+Tab and Alt+Shift+Tab, and the row leaves that test for `S/src/fixture.rs#alt_tab_calls_the_switcher_at_every_press_and_not_while_locked`.
  - Bindings are rows of `DEFAULTS` (`S/src/bindings.rs#DEFAULTS`). `Action::Call` makes a call of `S/src/session_calls.rs`: a session-bus method without arguments, with `while_locked` and `coalesce` flags (`Call`, `#Call`); the launcher's is coalesced.
  - A bound key's press is intercepted whatever surface holds the keyboard; only an inhibitor changes that, for the actions that are not `never_inhibited` (`S/src/input.rs#typed`, `S/src/bindings.rs#never_inhibited`). So, while Alt is held, each further Tab reaches the bus as another call, not the switcher as a key.
  - Activating a window through `athanor_toplevel_actions_v1` activates its workspace first, or unminimises it, and then focuses it (`S/src/toplevel_state.rs#ToplevelActions::request`); `unminimise` activates the window's workspace too (`S/src/state.rs#State::unminimise`).
  - A layer surface created with no output goes to the first output (`S/src/layer.rs#State::new_layer_surface`). *Amended on 2026-12-03 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-03):* it goes to the active output instead: the output of the workspace of the window with the keyboard focus, else the output under the pointer, else the first output, an output turned off being passed over while another is on (`S/src/layer.rs#State::active_output`). A layer or lock surface with the keyboard is no window, so the pointer decides then. The switcher still opens its surface on an output it names (OV22). *Amended on 2026-12-15 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-15):* the active output is first the output the user last used while it is shown: the output under the pointer at its last press, or under the finger at its last touch-down, on any surface, the dock included, or the output of the window the user last activated through `athanor_toplevel_actions_v1` (`S/src/input.rs#State::button_input`, `S/src/toplevel_state.rs#ToplevelActions::request`). A client mapping or activating its own window does not change it. The focused window's output, the pointer and the first output follow, in that order. A new window is placed on the active output, on its active workspace, where it used to go to the first output (`S/src/workspace.rs#State::placement_workspace`).
  - Its globals include no COSMIC protocol (`S/data/globals`), so cosmic-launcher's switcher, a client of COSMIC's toplevel protocols, does not serve this session.
- **The compositor client.** `Window { id, app_id, title, state, outputs }`, with `activated` and `minimized` in `state` and the window's output connectors in `outputs` (`system/athanor-sulphur-client/src/model.rs#Window`). Neither compositor reports an order of use.
- **Sal today** (`system/athanor-sal`).
  - A layer surface is expressible: `Role::Layer(LayerOptions)` with layer, namespace, anchors, margin, exclusive zone, keyboard interactivity and input region (`src/driver.rs#LayerOptions`).
  - Surfaces open at start or one per output (`src/driver.rs#Application::start`, `src/driver.rs#Application::output`). When revision 3 was written, `Shell::open` and `close` were private, so no layer surface opened on a chosen output at run time; #1022 (2026-11-06) added the public `Shell::open_layer` (`src/driver.rs#Shell::open_layer`) and made `Shell::close` (`src/driver.rs#Shell::close`) public.
  - The keyboard handler (`src/driver.rs#impl KeyboardHandler for App`) takes from the keys held at `enter` only whether there are any, leaves `release_key` empty and keeps the modifiers to itself.
  - `sync_window_focus` (`src/driver.rs#sync_window_focus`) gives AccessKit window focus to the surface that holds the keys.
  - `Kind::List` is a list of rows of text, one Tab stop; Up on its first row and Down on its last leave it, as Shift+Tab and Tab do (`src/widget.rs#Ui::key`). `Image` carries a description for AT-SPI, and `IconTheme` resolves icons with a fallback (`src/icon.rs`). The toolkit dock is the Sal client in the tree (`forge/specs/athanor-dock/athanor-dock-1.0.0/src/toolkit/`). *Amended on 2026-11-25 (#1482):* Up on the first row of a `Kind::List` and Down on its last leave it in `Ui::key` (`system/athanor-sal/src/widget.rs#Ui::key`); the range cited for them above names the slot allocator, not the list.
- **Not verified.** The rule of OV4, that cosmic-comp drops a client that destroys a mapped layer surface, was observed with gtk4-layer-shell 1.3 and cosmic-comp 1.8.0; whether it holds for a Sal client is not known (OV27, item 1).

### Why not upstream, and owner (SH3, scope budget A2-14)

The upstream candidate is cosmic-launcher's switcher. It is iced and libcosmic, with no AT-SPI (section 1), it is a client of COSMIC's toplevel protocols, which athanor-sulphur does not offer, and it is the package LA12 removes; ADR-0138 decision 6 writes new surfaces in Sal. Drawing the switcher in athanor-sulphur is rejected in section 6, decision 9. The maintenance owner is the maintainer ([ADR-0097](../decisions/0097-owners-execution-firefox-processes.md)).

### Interfaces

**OV20. The program** (maintainer decision, 2026-11-06). `athanor-switcher` is a Sal client of its own, in `forge/specs/athanor-switcher`. It owns `os.athanor.Switcher1` at `/os/athanor/Switcher1`, with two methods without arguments, `Next()` and `Previous()`, and serves athanor-sulphur's session and cosmic-comp's.

- **Resident** (proposed, revision 3): a user unit, `athanor-switcher.service`, started by a D-Bus activation file with `SystemdService=athanor-switcher.service`, so the program never runs outside its unit; enabled by preset in OV28 step 4.
- **Restarts** (proposed, revision 3), as `athanor-launcher.service`'s: `Restart=on-failure` with `RestartSec=100ms` (SN6), and `StartLimitIntervalSec=600` with `StartLimitBurst=10`. The switcher keeps no failure counter of its own, unlike the launcher's five failures in ten minutes (SH8), so those 10 starts in 600 s are its only limit. These values are proposals, not measurements. What a crash loop leaves is in the failure behaviour below.

**OV21. The keys and the bindings.** Alt+Tab calls `Next()` and Alt+Shift+Tab calls `Previous()` (maintainer decision, 2026-11-06).

- **athanor-sulphur** binds them through `Action::Call` (maintainer decision, 2026-11-06), with two calls, `SWITCHER_NEXT` and `SWITCHER_PREVIOUS`, that are not coalesced, so that every press arrives, do not act while locked, and are not `never_inhibited`; the fixture row of Alt+Tab moves to a fixture test of the binding (OS13) (proposed, revision 3).
- **cosmic-comp** binds them through its `system_actions` (maintainer decision, 2026-11-06): at start the switcher sets `WindowSwitcher` and `WindowSwitcherPrevious` once per user, in one locked pass with one marker for each action, to a `gdbus call` of `Next` and `Previous`, and leaves alone a command the user chose (proposed, revision 3). The stock file stays as it is. *Amended on 2026-11-26 (maintainer decision, 2026-11-26, ADR-0150):* This one-time write leaves the image with COSMIC's compositor, as the launcher's does (`doc_launcher.md` LA8, as amended).
- **The writers of `system_actions`** (proposed, revision 3). One rule holds for every writer of the user's `system_actions` (the launcher, the application library and the switcher), as `doc_launcher.md` words it too: `athanor_sulphur_client::shortcuts` takes an exclusive `flock` on a lock file beside `system_actions` for the whole read-modify-write, and each writer binds all its actions in one locked pass, with one marker per action. Today `set_system_action_once` (`system/athanor-sulphur-client/src/shortcuts.rs`, until #1602) binds one action per marker, and `set_in` reads, changes and replaces the file with no lock, so two writers at the first login can lose an update for good. The change to `shortcuts.rs` is OV28 step 5. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #1602):* the function has left the crate with the outgoing compositor, and nothing of Athanor writes COSMIC's shortcuts.

**OV22. What it shows** (maintainer decision, 2026-11-06): every window of every workspace, by its application's icon and its title, in order of most recent use (OV23), on the focused output.

- **The focused output** (proposed, revision 3): the first output in `Window.outputs`, of those Sal reports, of the window activated last; with none, the first output Sal reports. *Amended on 2026-12-24 (#2210):* "of those Sal reports" is added: an output whose monitor has gone can stay in the list for a moment, and the card would open on none. The surface is opened on that output by name, never left to the compositor's choice (`S/src/layer.rs#State::new_layer_surface`).
- **The layout** (proposed, revision 3): one card centred on that output, on the overlay layer with exclusive keyboard, opaque, with `radius.panel` and the `float` shadow as OV12's card. It holds a list, one row per window: the icon, from the window's desktop entry with Sal's fallback icon, then the title, cleaned as OV5 cleans titles. A minimised window keeps its place with the label "Minimised". The list is at most 80% of the output's height and scrolls to keep the selection in view. Under right-to-left text the rows mirror.
- **Motion** (proposed, revision 3): none. The card appears and leaves at once, whatever `enable-animations` says.

**OV23. The order of use** (proposed, revision 3). The client keeps it. A window moves to the front when its state gains `activated`; a new window enters at the front when it is activated and second otherwise; a closed window leaves. At start the activated window comes first and the others follow in the order the compositor reported them. The order is not saved.

**OV24. Opening, choosing and closing** (proposed, revision 3).

- **Opening.** With no window, `Next()` and `Previous()` do nothing. Otherwise the first call selects the second window of the order (`Next`), or the last (`Previous`), or the only one, and opens the surface.
- **The held modifier.** It is read from the first `wl_keyboard.modifiers` event after `enter`, which the protocol sends right after it, never from `enter` alone: until that event the switcher decides nothing. The held modifier is Alt, or Super when only Super is held (Super+Tab under cosmic-comp, OV21). A modifier counts as held when it is in the depressed or the locked mask; a latched modifier was used by the Tab that called the switcher.
- **A quick press.** When that event shows neither Alt nor Super held, the selected window is activated at once and the surface closes. A held Alt+Tab therefore never becomes a quick press: the event that reports Alt held keeps the card open.
- **While shown,** each `Next()` or `Previous()` moves the selection by one and wraps. Tab, Shift+Tab, Up and Down do the same when they reach the surface; with Alt held they arrive as calls in both sessions (rationale). With Tab pressed n times while the modifier is held, the first press included, the selection is n places back in the order of use, counting the window in use as 0 and wrapping after the last.
- **Choosing.** Releasing the held modifier activates the selected window through the compositor client, which also activates its workspace or unminimises it, and closes the surface. Enter does the same, for a modifier that is locked (sticky keys' second tap) and for Orca's users; a latched Alt, sticky keys' first tap, gives a quick press: `Kind::List` raises `Event::Selected` on Enter (`system/athanor-sal/src/widget.rs#Kind`). Space does not choose, so that it never activates a window by accident. A click on a row does the same as Enter.
- **Cancelling.** Escape closes the surface and activates nothing; the window that had the keyboard keeps it.
- **Losing the keyboard.** A keyboard `leave` while the card is open cancels, as Escape does. The application learns it through `Application::keyboard(shell, id, focused)` with `focused` false (`system/athanor-sal/src/driver.rs#keyboard`, called from `keyboard_moved`, `#keyboard_moved`). This covers Super+Escape, which takes the keyboard from an exclusive surface (`escape_exclusive`, `S/src/layer.rs#escape_exclusive`), a session lock, and another exclusive surface mapped above the card.
- **After Super+Escape.** athanor-sulphur keeps the escape for the identity the grant went to, executable and unit, until the user clicks one of its layer surfaces that takes the keyboard (`S/src/layer.rs#State::escape_exclusive`, `S/src/input.rs#State::click_focus`), so a later opening of the switcher would get no keyboard. Later openings must still work: when the user presses Alt+Tab or Alt+Shift+Tab, athanor-sulphur lifts the escape of the identity its allow-list line names for `athanor-switcher` before it makes the call, as a click on its surface does. It does so only for a physical key, as Super alone arms only on one (`KeyboardSource::Physical`, `S/src/input.rs#State::typed`), so a virtual keyboard cannot lift it; only while the switcher has no mapped surface, so a card that hangs open cannot take the keyboard back; and never while the session is locked. That key is the user's own choice of the switcher, as deliberate as the click. The change lands with OV28 step 4. cosmic-comp has no such escape.
- **While locked,** a call is refused and logged at info, as OV10 refuses `Show()`.

**OV25. Accessibility** (ST7, AX; proposed, revision 3).

- **AT-SPI.** The surface has the role `window`, named "Window switcher". The list is a list named "Windows"; each row is a list item named "<title>, <application>", with "selected" and, when minimised, "minimised" as its states.
- **Focus at map.** The selected row is focused and reported when the surface first takes the keyboard, so Orca reads it with no key pressed, and each move of the selection is a focus change.
- **Orca's transcript** (OS8). There is no GTK version to compare with, so this revision defines the reference: with three windows, Alt+Tab held, Tab, Shift+Tab, Escape; then Alt+Tab held, Tab, Alt released; then Alt+Tab held, Tab, Enter; in English and in Italian. The transcript holds, at each step, the selected row's name, role, position ("n of m") and states. It is recorded at OV28 step 3 and kept.

**OV26. Confinement and privacy** (proposed, revision 3).

- **The unit** is confined as OV16's (`NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome=read-only`, `RestrictAddressFamilies=AF_UNIX`, `SystemCallFilter=@system-service`), with `MemoryHigh` at 1.5 times the budget below, the convention of `doc_accessibility.md` AX3 and a proposal, not a measurement.
- **The one write to cosmic-comp's shortcuts** (OV21), as `athanor-launcher.service` grants it for Super (LA8): the unit sets `ConfigurationDirectory=cosmic/com.system76.CosmicSettings.Shortcuts/v1`, which opens that directory under `ProtectHome=read-only`, and `StateDirectory=athanor/switcher`, which holds the two once-per-user markers, one for each action. The write is the one locked pass of OV21, made at start, before the Landlock ruleset, as the launcher's `forge/specs/athanor-launcher/athanor-launcher-1.0.0/src/main.rs#main` makes it; the ruleset then leaves the shortcuts read-only for the rest of the run. An action whose write fails is logged at warning and leaves no marker, so the next start tries it again. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #1602):* the launcher's unit and its start no longer make that write, and the switcher never did.
- **Landlock at start,** after that write: read access to the icon and theme directories, the application directories for desktop entries and the style's configuration; write access to its runtime directory only; no TCP.
- **Wayland.** Under athanor-sulphur, its line in the allow-list grants `zwlr_layer_shell_v1`, `ext_foreign_toplevel_list_v1`, `athanor_toplevel_manager_v1` and `athanor_toplevel_actions_v1`, and neither capture nor the workspace manager. Under cosmic-comp it keeps the main socket, as OV2 says of the overview.
- **No privilege.** It starts no application and has no polkit action, setuid program or system unit. Any session peer can call `Next()`, which can only show the switcher on the user's own screen; nothing is returned. Squatting the name blocks the switcher.
- **Memory budget,** a proposal and not a measurement: at most 48 MB PSS at rest, hidden, and 64 MB shown with twenty windows.

**OV27. Sal prerequisites** (proposed, revision 3), in one Sal pull request agreed with the lock (`doc_lock_and_prompts.md` LP18) and the on-screen display, which need items 1 to 3 too:

1. **Surfaces on demand.** A public call that opens a layer surface on a chosen output at run time, and a public `close` (today the private `Shell::open`, `src/driver.rs#open`, and `close`, `#App::close`; `Shell::open_layer`, `#open_layer`, and a public `close`, `#Shell::close`, have since landed). A test opens and closes a surface 100 times under each compositor without the connection being dropped.
2. **Modifiers and releases.** The keys held at `enter`, the depressed, latched and locked masks of the first `modifiers` event after it and of each later one, and the releases of the keys the application asks for, reach the application (`src/driver.rs#impl KeyboardHandler for App`). *Amended on 2026-12-10 (proposed, to be approved by the maintainer with the pull request that records it):* the releases of the modifiers the application holds are enough. Each comes as the next `modifiers` event without that modifier (`src/driver.rs#Application::modifiers`), and that is what the switcher uses: it activates on Alt's release (OV24, `forge/specs/athanor-switcher/athanor-switcher-1.0.0/src/surface.rs#Switcher::modifiers`). Sal has no hook for the release of any other key; a per-key release hook comes with the first application that needs one.
3. **Focus at map.** The focused widget is reported to AT-SPI when the surface first takes the keyboard, proven by an AT-SPI golden.
4. **The list.** A row that shows an icon before its text, and a selection the application moves and that wraps (`Kind::List` holds rows of text and leaves at its ends, `src/widget.rs#Kind`). Enter raises `Event::Selected` on the selected row, as it does today.

**OV28. Construction** (proposed, revision 3). Each step merges on its own, in this order, and each is judged on the reference laptop:

1. **docs:** this revision and the amendments of section 3 owed to it.
2. **Sal:** the prerequisites of OV27.
3. **The crate:** `athanor-switcher` with its unit, activation file, Landlock, its allow-list line, its entries in `forge/config/packages.json`, the rig's surface cases and the AT-SPI golden; disabled, opened by hand with `gdbus`. Its code does not write cosmic-comp's shortcuts: the unit's `ConfigurationDirectory=` and `StateDirectory=` and the write of the system actions come with step 6.
4. **athanor-sulphur's binding** (OV21), with its fixture test, the lifting of the escape of OV24, the README's paragraph on bindings and the preset that enables the unit. *Amended on 2026-12-19 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-18):* no preset enables the unit. It stays started by its D-Bus activation file at the first call (OV20), since nothing needs the process before the first Alt+Tab, and a preset would keep it resident for no gain.
5. **The compositor client's shortcuts:** the lock and the one locked pass of OV21 in `shortcuts.rs`, with the launcher moved onto them and a test of two writers at once that loses no action.
6. **cosmic-comp's binding:** the system actions of OV21 and the unit's grant for that one write (OV26), judged under cosmic-comp on its own.
7. **The launcher switch** of LA12 (`doc_launcher.md`), as ADR-0138 decision 2 places it: `athanor-launcher`, rewritten in Sal in 1.0, becomes the default, `athanor-library` takes the application library's place, and cosmic-launcher, pop-launcher and cosmic-app-library leave in that one change, only once the acceptance below holds and the launcher's and the library's own acceptance holds in `doc_launcher.md`.

### Failure behaviour

All proposed, revision 3.

- **No grant.** When a global the switcher needs is missing, as under athanor-sulphur without its allow-list line, it logs a warning at start naming the global, keeps its name, and answers every call with a D-Bus error, which the caller logs. It opens nothing and does not crash.
- **The compositor closes the surface,** for example because its output leaves: the switcher cancels as Escape does, and the next call opens it again.
- **The keyboard never arrives** within 500 ms of the opening, a proposal and not a measurement: the surface closes, nothing is activated, and a line at info records it.
- **The keyboard leaves while the card is open** (Super+Escape, a session lock, another exclusive surface): the switcher cancels as Escape does, activates nothing and logs a line at info (OV24).
- **A selected window closes:** it leaves the list and the next one is selected; when none is left, the surface closes. Activating a window that has just closed is harmless (OV18, spike S5).
- **A crash** restarts the unit (OV20). A switcher that was open does not reopen, and the order of use starts again as OV23 says.
- **A crash loop.** Past the unit's start limit (OV20) systemd leaves it down, so D-Bus activation of `os.athanor.Switcher1` fails and Alt+Tab does nothing. The user sees no card, and the window that had the keyboard keeps it. athanor-sulphur logs each failed call at warning ("a key's call on the session bus failed", `S/src/session_calls.rs#SessionBus::call`), and under cosmic-comp the failed `gdbus call` is the only trace in the journal. Windows still switch through the dock and the bar. Under athanor-sulphur, Ctrl+Alt+Tab (AX7, `Action::FocusCycle`) gives the keyboard to the bar, then the dock, then the window, so the dock is reached from the keyboard; it is not a window switch. cosmic-comp does not bind Ctrl+Alt+Tab, and there the dock and the bar are reached with the pointer. The switcher comes back when the start-limit window ends and the next call activates it, at `systemctl --user reset-failed athanor-switcher.service`, or at the next login.
- **A squatted name** blocks the switcher and nothing else (OV26).

### Acceptance criteria

All proposed, revision 3.

In CI (the hosted rig of SH13):

1. The crate's tests pass: the order of use (OV23), the selection, its wrapping, the quick press and the cancel (OV24), and the cleaning of titles.
2. Sal's tests of OV27 pass, including the AT-SPI golden of focus at map.
3. Three scenes (one window; five windows over three workspaces, one minimised; twenty windows) run SH13's 12 cases, 36 cases, and the AT-SPI walk finds the names, roles and states of OV25 in each.
4. athanor-sulphur's fixture shows that Alt+Tab and Alt+Shift+Tab send `Next` and `Previous`, every press, and nothing while locked (OS13).
5. Orca's transcript of OV25, in English and in Italian, matches the recorded reference.

On the reference laptop athanor-ref and on the maintainer's desktop, judged by the maintainer, in athanor-sulphur's session and in cosmic-comp's:

6. A quick Alt+Tab activates the previously used window, read from the compositor client. Alt held with Tab pressed n times, the first press included, activates the window n places back in the order of use at the release of Alt, counting the window in use as 0 and wrapping after the last (OV24); with Alt held, Enter activates the selected window as the release does; Alt+Shift+Tab moves back; Escape leaves the keyboard on the window that had it.
7. A window on another workspace, and a minimised window, are activated with their workspace.
8. Under cosmic-comp, Super+Tab held with Tab pressed again, then Super released, activates the window two places back, as Alt+Tab does (OV24).
9. With the card open, Super+Escape under athanor-sulphur, and a session lock in both sessions, close it with no window activated. After Super+Escape, the next Alt+Tab opens the card with the keyboard (OV24).
10. With two outputs, the switcher shows on the output of the window used last.
11. The first complete frame arrives within 100 ms of the key at the 95th percentile, over 50 openings (ST5).
12. 100 openings and closings leave the switcher's connection in place under both compositors (OV27, item 1).
13. Killed with SIGKILL, it is back within 1 s, ST5's recovery threshold, itself a reasoned proposal and not a measurement (`doc_shell_standard.md`), and a switcher that was open does not reopen.
14. Memory stays within OV26's budget.
15. SH1's rule holds in both sessions: the switcher passes `doc_shell_standard.md` (the gate of ST2, with scenarios, accessibility and languages and the maintainer's aesthetic signature) under athanor-sulphur and under cosmic-comp, before OV28 step 7.
16. After OV28 step 7, `rpm -q cosmic-launcher pop-launcher cosmic-app-library` reports all three absent, and Alt+Tab still switches windows in both sessions.

*Amended on 2026-12-19 (proposed, to be approved by the maintainer with the pull request that records it; #1588):* items 15 and 16 are not judged with the switcher's own pull requests. Item 15 is judged under athanor-sulphur alone (OV35), on the reference laptop with the other manual checks at the end of release 1.0 (#2095); item 16 is judged with the launcher switch of OV28 step 7 (#1590).

## 9. Revision 4: the overview in release 1.0, on athanor-sulphur and Sal

Approved by the maintainer on 2026-11-21 with the pull request that records it (ADR-0074). It
overrides sections 1 to 8 where they disagree. [ADR-0141](../decisions/0141-everything-own-in-1-0.md) brings the
overview and the retirement of cosmic-workspaces back to release 1.0 (decision 4), because
`doc_own_stack.md` decision 28 ties cosmic-comp's session leaving the greeter to the overview and to
the window switcher, and cosmic-comp leaves in 1.0 (decision 3). Each rule names its source:
"(ADR-0141)", or "(revision 4)" for what the maintainer decided with this revision on 2026-11-21:
OV31, OV34 and OV35 each as the draft recommended, and the other rules so marked as written.

### Scope

The overview's release, its toolkit, the compositor it is built for, its workspace miniatures, the
keys and openers that reach it under athanor-sulphur, the retirement of cosmic-workspaces, and what
of revision 3's window switcher is built once cosmic-comp's session leaves. Everything else of
sections 2 to 5 holds as written: the model and the placement (OV5), the pointer and keyboard use
(OV7, OV8), typing handed to the launcher (OV9), the hiding rules (OV10), the indicator (OV12), the
hot corner (OV14), the confinement (OV16), the tests (OV18) and the acceptance (section 5).

### Non-goals

- The overview under cosmic-comp: its clauses stay as the record of revisions 2 and 3 and are not
  built (OV31; revision 4).
- The window switcher's thumbnails, which still come after its first release (section 8).

### Interfaces

**OV29. Release 1.0** (ADR-0141 decision 4). The overview, `athanor-overview`, and the retirement
of cosmic-workspaces are in release 1.0. Both land before cosmic-comp's session leaves the greeter
(`doc_own_stack.md` decision 28), as the window switcher of section 8, which is in release 1.0
already (ADR-0138 decision 2), does.

**OV30. The toolkit is Sal** (ADR-0141 decisions 5 and 7). The binary of OV2 draws the overview's
surfaces with Sal, as the switcher does (OV20), not with GTK4 and Cairo; the library keeps OV2's
rules, with no toolkit type and its tests run without a display. The crate reaches no `gtk4` crate,
which `verify.py own` refuses for every crate built from the repository
(`scripts/verify.py#check_own`). It is built without Sal's `gpu` feature
(`system/athanor-sal/Cargo.toml`), so it draws on the CPU into `wl_shm` and creates no Vulkan
instance, which keeps decision 8 and acceptance item 9 as written. Where OV4, OV16 and OV18 name
GTK (gtk4-layer-shell, GTK's write paths, GTK's watches), the rule is Sal's equivalent, as OV26 and
OV27 set it for the switcher (revision 4).

**OV31. athanor-sulphur alone** (revision 4; ADR-0141 decision 3). The overview is built,
tested and judged under athanor-sulphur only, as `doc_lock_and_prompts.md` decision 39 does for the
lock. The clauses that hold for cosmic-comp only are not built, and stay in sections 2 to 6 as the
record of revisions 2 and 3: the main socket of OV2, the special namespace and patch 0001 of OV4,
the `WorkspaceOverview` system action of OV10 and OV17, the COSMIC shortcuts and patches of OV13,
spike S1 on cosmic-comp (OV19, step 1), and decisions 1, 4 and 5. Under athanor-sulphur the overview
reaches its privileged globals through its line in the allow-list (`doc_own_stack.md` OS4; the
amendment of 2026-10-31), keeps the namespace `athanor-overview`, and asks for the keyboard as OV4's
table says. Until cosmic-comp's session leaves the greeter, that session keeps cosmic-workspaces as
its overview (OV34).

**OV32. Workspace miniatures from the compositor's capture** (#1133; `doc_own_stack.md` decisions
32 and 33; revision 4). Each miniature of the strip (OV5) is a capture of one workspace
through `ext-image-copy-capture-v1`, from the source that `athanor_workspace_manager_v1` gives for
that workspace. That capture holds the workspace's windows and no layer surface, so the overview
never appears in its own miniatures, and decision 2's reason for composing them from window
captures does not hold under athanor-sulphur.

- The capture path is OV6's: into `wl_shm`, one capture in flight at a time, each workspace
  captured once per opening and scaled down once, the full-size buffer released, nothing kept on
  disk or across a lock.
- A workspace whose capture fails or is refused is drawn as decision 2 draws it, from its windows'
  captures and else schematically, so that every window stays visible.
- The grid's live thumbnails stay window captures (OV6).
- The source is granted by the overview's line in the allow-list and to no other client, and is
  refused while the session is locked (#1133; `doc_own_stack.md` OS16).
- *Amended on 2026-11-26, with #1133, by the maintainer's decision of that day:* the frame follows the
  workspace's output, its mode and its transform, and never draws the pointer. The confined
  border, the focus outline and the 1 px divider ring are drawn as on screen, except that a workspace
  that is left has no focus outline, since the session's focus is not on it. A workspace has no layer
  surface, so the frame is transparent behind its windows, and an empty workspace gives a transparent frame.
- Fixture test (`doc_own_stack.md` OS6): the overview's capture of the active workspace, taken while
  the overview is shown, holds the workspace's windows and not the overview's surface.

**OV33. Keys and openers under athanor-sulphur** (#835; the amendment of 2026-10-31;
revision 4). In the change of OV19, step 5:

- Super+W and `XF86LaunchA` become rows of the compositor's default bindings
  (`forge/specs/athanor-sulphur/athanor-sulphur-1.0.0/src/bindings.rs#DEFAULTS`) whose action calls
  `os.athanor.Overview1.Toggle`, coalesced and not while locked, as the launcher's call is; a
  vertical three-finger swipe up calls `Show()` and down hides the overview. Each has its fixture
  test (`doc_own_stack.md` OS13), and the keys that `doc_own_stack.md` decision 28 left unbound are
  bound then. *Amended on 2026-12-19 (proposed, to be approved by the maintainer with the pull request that records it; #1587):* the swipe down calls `Hide()` (OV2). The compositor takes
  every three-finger swipe from the clients, sideways ones included, and acts at its end: one that
  travelled far enough, mostly up or mostly down, calls the overview, and any other does nothing
  (`forge/specs/athanor-sulphur/athanor-sulphur-1.0.0/src/bindings.rs#swipe`). In the greeter's mode, where no
  overview runs, the compositor keeps the three-finger swipe as well: it is consumed and calls nothing.
- `Opener::Workspaces` (`system/athanor-sulphur-client/src/launch.rs#Opener`) calls
  `os.athanor.Overview1.Show` instead of starting cosmic-workspaces.
- The bar's workspaces module and the dock's workspaces button show again under athanor-sulphur.
  The entries of `forge/test/shell/golden/athanor-differences.toml` whose cause is that decision 28
  hides them, and their rule in `forge/test/shell/golden_report.py#HIDDEN`, leave in the same
  change, and the goldens are drawn with them shown.

**OV34. Retiring cosmic-workspaces** (ADR-0141 decisions 3 and 4; revision 4). OV17 holds
under athanor-sulphur through OV33. cosmic-workspaces itself leaves the image in the change that
takes cosmic-comp's session off the greeter, the last session that runs it, or in OV19 step 5's change
if that session has already left: its entry in `forge/config/packages.json`, its line in
`forge/config/own-allow.txt`, and its opening in `scripts/devvm/compositor-acceptance.sh` leave
together. Acceptance item 14 is read after that change. *Amended on 2026-11-28 (approved by the maintainer with the pull request that records it; ADR-0151):* The COSMIC overview leaves the image with #1587, in the one train of the overview, the window switcher, the application library, the launcher switch and the removal of the fallback session (#1588, #1589, #1590, #1602).

**OV35. The window switcher once cosmic-comp leaves** (ADR-0141 decision 3; revision 4).
Section 8 holds, with athanor-sulphur's binding (OV21). The binding under cosmic-comp, OV26's grant
for its one write, OV28 steps 5 and 6 and the cosmic-comp half of acceptance items 6 to 16 are
built and judged only while cosmic-comp's session is in the image; once it has left, they are not
built, and each acceptance item that names both sessions is judged under athanor-sulphur. *Amended on 2026-11-28 (approved by the maintainer with the pull request that records it; ADR-0151):* None of them is built: the fallback session leaves in the same train as the switcher (#1588, #1602), so OV28 steps 5 and 6, the binding and grant under the fallback compositor, and the lock of `athanor_sulphur_client::shortcuts` are not built.

### Construction

OV19 holds under athanor-sulphur, with these changes (revision 4):

- #1133's workspace source lands before step 2, which draws the first miniatures.
- Steps 1 to 4 build nothing for cosmic-comp (OV31); step 4's patches are not written (amendment of
  2026-10-31).
- Step 5 is the change of OV33. cosmic-workspaces leaves as OV34 says.

### Failure behaviour

As section 2's, with one addition: a workspace capture refused or failed falls back as OV32 says,
and is logged once per opening at debug.

### Acceptance criteria

Section 5 holds under athanor-sulphur, items 5 and 9 measured through the bar's module and the dock's
button as the amendment of 2026-10-31 asks, with three more:

15. The fixture test of OV32 passes, and a client without the overview's grant is refused the
    workspace source.
16. `rig.sh golden-report` passes with the bar's workspaces module and the dock's workspaces button
    shown under athanor-sulphur, and `athanor-differences.toml` holds no entry whose cause is that
    decision 28 hides them.
17. After the change of OV34, `python3 scripts/verify.py own` passes with no `cosmic-workspaces` line
    in `forge/config/own-allow.txt`.

### Changes to other documents

Owed, each by a revision of its own document:

- `doc_own_stack.md` decision 33: the capture of a workspace for the overview's thumbnails is for
  release 1.0, not 1.1 (#1133); decision 28 and OS13: Super+W, `XF86LaunchA` and the three-finger
  swipe are bound by OV33.
- `doc_session.md` SN16, gap 8: closed by this revision's overview and section 8's switcher (its
  revision 5).
- `doc_bar.md`, which specifies the bar and the dock: the workspaces module and button return under
  athanor-sulphur (OV33).
- `docs/architecture/components.toml`: entries for `athanor-overview` and `athanor-switcher`, which
  have none yet.
