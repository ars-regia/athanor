# athanor-sulphur

Athanor's own Wayland compositor on [Smithay](https://github.com/Smithay/smithay)
(`docs/architecture/doc_own_stack.md`, milestone C1; ADR-0121). The package
`athanor-sulphur` ships it as the greeter's one session (`docs/architecture/doc_session.md`,
SN14 and SN15, revision 4; `doc_own_stack.md` decision 28): `data/athanor-sulphur-session`
starts `data/athanor-sulphur.service`, which starts the desktop once the display is ready, and
runs the recovery console when it cannot (SN17).

## Smithay

| Field | Value |
| --- | --- |
| Repository | https://github.com/Smithay/smithay |
| Revision | `907cdaa774f9d7d62a2767a4de98bd4c6780df12` |
| Date | 2026-12-22 |

The revision is pinned in `Cargo.toml`; `deny.toml` admits this repository and no other git
source. A new revision changes both lines and this table in one commit.

## Running

Task 1 runs nested, on Smithay's winit backend, inside a parent Wayland compositor:

```
athanor-sulphur --scale 1.5
```

It opens one output the size of its window, at the given scale (1 by default), listens on the
next free `wayland-N` socket and logs that name. The shell rig runs
every scene on it (`forge/test/shell/session.sh`).

SIGTERM, which `systemctl --user stop` sends, and SIGINT, which Ctrl+C sends, end the event loop
as a closed nested window does (`src/shutdown.rs`). The compositor then stops xwayland-satellite
and removes the X11 display's lock and socket while they are still its own. It drops the Wayland
socket, releases the DRM device and the seat through the drops of the state and of the event
loop's sources, and exits 0. The
satellite runs in a scope of its own under the user manager, outside the service's cgroup, so
stopping the service does not end it: the compositor sends SIGTERM to the process it spawned,
which `systemd-run --scope` executes in place, and SIGKILL after two seconds. Xwayland exits by
itself when the satellite's connection closes. `tests/sigterm.rs` covers the Wayland socket and
its lock, and `xwayland.rs` the satellite's termination and the ownership of the X11 files; no
test covers the release of the DRM device and the seat.

The signals are blocked at the start of `run`, before the display, the backend and any thread,
so that every thread inherits the block, and are read once the loop runs. A signal sent while the compositor starts is honoured
when the loop begins, and a start that blocks inside a call (the seat, the DRM device) ends only
by SIGKILL. The same holds for a loop blocked in a call. Once the loop has returned, the source
is removed, and a second SIGTERM or Ctrl+C takes the default action and ends a stalled cleanup.
`doc_session.md` specifies `TimeoutStopSec=5s` for `athanor-sulphur.service`, which the
session's change (#704) ships, not this crate: systemd then sends SIGKILL after 5 s, and the
satellite's two seconds between SIGTERM and SIGKILL stay below it.

Task 2 adds the headless backend of OS6: virtual outputs of any number, size and scale, drawn
off screen.

```
athanor-sulphur --headless --render-node /dev/dri/renderD128 --output 1920x1080 --output 1280x800@1.5
```

A manual `--headless` run, like the shell rig's, also asks the session bus for the name
`org.freedesktop.a11y.Manager`, which Orca's keyboard commands need; if the session already has an
owner, the compositor logs it, runs without Orca's commands and asks again, so that it takes the
name if that owner leaves it.

On a render node it draws through GBM and GLES and offers `linux-dmabuf` (version 4, with
feedback naming the node) and, when the node can wait on a syncobj, `linux-drm-syncobj-v1`.
Without `--render-node` Pixman draws on the CPU and clients use `wl_shm`. Every 10 seconds it
logs the outputs' draw times and each client surface's commit intervals, with how many came
through dmabuf and with an acquire point. Without `--output` there is one 1920x1080 output at
scale 1.

The in-process fixture (`src/fixture.rs`) starts it on two virtual outputs with a client in the
same process and checks the globals, the window and the pixels read back. `cargo test` runs it
on Pixman; on a GPU:

```
ATHANOR_RENDER_NODE=/dev/dri/renderD128 cargo test -p athanor-sulphur -- --ignored
```

`forge/test/shell/rig.sh compositor-soak` runs it headless on Pixman in the rig for ten minutes,
under a GTK4 client (`gtk_animation.py`) and `eglgears_wayland` on llvmpipe.

Task 3 adds `wlr-layer-shell` (`src/layer.rs`): the four layers of each output, their exclusive
zones, which windows are placed inside, and `xdg_popup`s parented to a layer surface. The
keyboard follows `keyboard_interactivity`: an exclusive surface on the top or overlay layer
holds it while mapped, an on-demand one takes it on a click, and one with none never gets it.
A popup grab is honoured only for a client that already holds the pointer or the keyboard.
Since task 5 the top and overlay layers are a privileged client's.

Task 4 adds the standard protocols of a desktop. `ext-foreign-toplevel-list-v1` lists the
windows with their title and app id, and `ext-image-copy-capture-v1` copies one of them, named
through the toplevel capture source (an output since OS9 task 2), into a client's `wl_shm` buffer (`src/capture.rs`).
`ext-session-lock-v1` shows only the lock surfaces and gives them the keyboard and the pointer,
refuses every capture, and confirms the lock once every output has drawn it (`src/lock.rs`).
A lock withdrawn before that leaves the session locked, until a new one takes over.
`ext-idle-notify-v1` follows the input. Each output has its own dynamic workspaces
(`doc_own_stack.md` OS2, `src/workspace.rs`), as cosmic-comp keeps them: an empty one always
last, which a window placed on it turns into a new empty one after it, and a workspace emptied
that is neither the last nor the active one is removed. A window maps on the first output's
active workspace; the windows of an inactive one leave the space, keeping their place, and come
back there when it is activated, at once; they are drawn sliding in with `EaseInOutCubic` for
200 ms (`src/workspace/slide.rs`, doc_visual_language.md VL9), or shown at once under reduced motion. A window on an inactive workspace
can still be captured, and activating it from the dock, or restoring it, activates its workspace
first; an xdg-activation token switches no workspace. A client gets one while it has the
keyboard, for any serial from the one that gave it the keyboard to the latest input,
or, outside a security context, for a button press
delivered to its own surface while that press is the latest input, with no later key, button,
finger or pen press and no keyboard focus change; no client gets one while the session is locked,
when a token restores, raises and focuses nothing. A token lasts ten seconds, and ends before them
when a key other than a modifier, a button, finger or pen press goes to another program (an application instance with all its connections, or one connection outside a named instance), or when the user moves the focus: to another workspace, toward another window,
to a layer surface with Ctrl+Alt+Tab, or by activating, minimising or restoring a window from the shell; a focus
that moves on its own, as when a launcher closes, ends none, nor does a press that goes to no program, and the activation of a window ends only those of the program that loses the keyboard to it, unless that program made the token; a dialog that takes the keyboard of its parent, another program's window, ends that program's. Leaving a workspace or minimising a window dismisses its popups, and a popup of a
window on an inactive workspace, minimised or drawing nothing grabs nothing. A window
a move drops with its centre on another output joins that output's active workspace, and a
window its output no longer shows after the outputs change is centred on that output, on the
first when its output went, whose active workspace it then joins; a window is maximised to its
workspace's output, fitted to it again when the outputs change, and restored onto it when its
place there moved off the output. `ext-workspace-v1` sends each output as a group and its workspaces in order, named from 1,
their place as coordinates, the active one's state, and the `activate` capability, applied at the
manager's `commit` and refused while the session is locked. Since SN13 step 6 of `doc_session.md`, `idle-inhibit-unstable-v1`
holds the idle notifications off while an inhibitor's surface is shown, as cosmic-comp does: a
minimised window, a dead client or the lock lets them run (`src/idle_inhibit.rs`).
`zwp_primary_selection_device_manager_v1` is every client's and follows the keyboard focus as the
clipboard does; `ext_data_control_manager_v1` and `zwlr_data_control_manager_v1`, which read and set
both selections without the focus, are privileged and granted to no client yet (`src/clipboard.rs`).
`wp-security-context-v1` tags the clients a sandbox connects: they
see the standard globals, primary selection among them, and no privileged one, data control
included, nor the security context manager.
Decision 33's wave 2a adds standard globals, which a confined client sees as any other:
`wl_fixes`, and `wp_alpha_modifier_v1`, whose alpha Smithay applies to the client's own surfaces
and never to the border and outline drawn around its window.
`org_kde_kwin_server_decoration_manager` answers client-side to every request, as xdg-decoration
does (`src/decoration.rs`), and each toplevel keeps the icon `xdg_toplevel_icon_manager_v1` sets,
not yet forwarded to the shell; the compositor answers that manager itself, so that a change to an
icon already set, a buffer at a scale under 1 and a buffer past the sixteenth of an icon are
refused before they reach Smithay (`src/toplevel_icon.rs`).
`wp_fifo_manager_v1` and `wp_commit_timing_manager_v1` pace commits (`src/pacing.rs`): a FIFO
commit waits for a frame of the output that shows its surface, or of any output when none does,
and the commit that sets a barrier asks for that frame. A commit with a timestamp is held until
then, for at most a second; the compositor answers that manager itself, and a timestamp that is
not a time is the timer's `invalid_timestamp` error. Every commit a client has queued, on a fence,
a timestamp, a barrier or an earlier commit of its surface, counts against one bound of 64, past
which the client is disconnected; the commits a synchronised subsurface keeps for its parent's next
commit count against the same bound per subsurface, and against a bound of 1024 for all of a
client's subsurfaces together, and leave both with the subsurface. A destroyed surface's
timestamps are released at once, so that a parent's commit carrying them goes on.

Decision 33 of `doc_own_stack.md`, wave 2a, adds standard globals. With `xdg_wm_dialog_v1` a
window with a parent stays above it whatever its hint, and a click on a parent whose modal
dialog is shown raises the parent with its dialogs and gives the keyboard to the dialog, the
last of a chain of modal dialogs (`State::focus_clicked`, `src/fixture/parented.rs`).
`wp_pointer_warp_v1` moves the pointer only within the surface that has both the pointer's
focus, since the enter whose serial the warp names, and the keyboard: to a point on that
surface, and in the confined area under a confinement; never under a pointer lock, which keeps
the pointer still, nor while the session is locked. Ctrl+Alt+Tab's suspension of decision 30
refuses it, as it deactivates a pointer lock, until the user clicks or keys back to the client
(`src/constraints.rs`, `src/fixture/constraints.rs`).
`xdg_system_bell_v1` shows a bell on the focus outline of decision 31, and sounds nothing: from
the client of the window with the keyboard, at most one a second and never while the session
is locked, the outline is hidden for 250 ms and drawn again, with no transition, or, under
reduced motion (`doc_accessibility.md` AX9), drawn at twice its width for 500 ms. A bell is
dropped wherever decision 31 draws no outline: from any other client, without a surface, on a
maximised or full-screen window, with `active_hint` off or at a theme width of 0. Version 2
of `athanor_a11y_manager_v1` sets reduced motion with `set_reduced_motion`, and the flag
(`Bell::reduced_motion`) is read from it (`src/bell.rs`, `src/a11y.rs`, `src/fixture/marks.rs`).

Decision 33, wave 2b, adds `wl_drm`, standard, for the older Mesa clients that look for it
before linux-dmabuf (`src/wl_drm.rs`, `src/fixture/wave2b.rs`). It is offered on a render node
only, and its `device` names the node that linux-dmabuf's feedback names. A buffer comes only
from `create_prime_buffer`, checked as linux-dmabuf checks its parameters and imported by the
renderer as a dmabuf; a flink name is the `invalid_name` error, and `authenticate` is answered
without authenticating anything, as a render node needs no DRM authentication. The bindings
are generated from Mesa's description, `protocols/wayland-drm.xml`, copied unchanged from
[`mesa/mesa`](https://gitlab.freedesktop.org/mesa/mesa) at commit
`e74c9473592dafce4fb0005555ce9406b4200012` (2019-09-20, the last to change it, as on `main`
on 2026-11-15), path `src/egl/wayland/wayland-drm/wayland-drm.xml`, SHA-256
`15ca83d05ceae54b9b4c0e7fe0ceeeb3345b71cd3cb457811a55580ea182036f`. Its licence is in its
`<copyright>` element: HPND-sell-variant, 2008-2011 Kristian Høgsberg and 2010-2011 Intel
Corporation. No compositor's code was read for it (`doc_own_stack.md` OS3).

Decision 33, wave 2b, also adds `wp_tearing_control_manager_v1`, standard (`src/tearing.rs`,
`src/fixture/wave2b.rs`). A surface's presentation hint is applied with its next commit, and
destroying its object takes it back to vsync; a second object for a surface is the
`tearing_control_exists` error. The DRM backend reads decision 33's conditions from each frame
it draws (`tearing::conditions`): the surface is full-screen and alone on its output, with no
popup there, the input method's included, no layer surface drawn above it is mapped there (the
overlay layer, and the top layer unless the window is lifted above it), the session is not
locked, counting from the moment the lock is requested, and for a confined client every line of OS4's
border is in the frame and inside the output. A flip in flight when a condition stops holding
completes, and the next frame is vsync (amendment of 2026-11-16). Smithay's DRM backend has no asynchronous
page flip at the pinned revision, so every frame is presented with vsync, which the protocol
allows; the backend logs when the conditions change.

Decision 36 of `doc_own_stack.md` adds `wp_content_type_manager_v1`, standard: each surface keeps
the content type its client sets, applied with the surface's commit, and no behaviour reads it at
1.0 (`src/fixture/decision36.rs`). `xdg_toplevel_tag_manager_v1`, standard, keeps each toplevel's tag
and description, applied with the commit; a tag grants nothing, since no privilege, class,
allow-list line, border or trusted-prompt mark reads it (`src/toplevel_tag.rs`).
`wp_drm_lease_device_v1`, unconfined, exists on the udev backend only, for the GPU it draws on:
it offers the connectors the kernel marks `non-desktop`, such as a headset's, which never become
outputs. No lease is granted from the lock request to the unlock, from a switch of virtual
terminal the compositor starts or a pause to the resume, nor while a lease waits to end; a switch
that paused nothing, its session still active and its own terminal still shown, is over after two
seconds, and a lease granted since that is held into a late pause is logged as an error. A lease
ends at the lock request, before a switch the compositor makes, at the resume, on a GPU removal, an
unplug and a connector that stops being `non-desktop`: it is revoked, counted ended only once the
GPU's list of lessees no longer has it, and its CRTCs disabled. The types of `src/drm_lease.rs`
ensure only that `locked` needs a `Revoked`, which `Leases::proof` makes once every lease has been
handed to the closure the caller passes and that closure has reported it ended; the read of the
list of lessees is in that closure, `finish` in `src/udev.rs`, which every call there passes.
When a lease cannot be ended before a switch the compositor makes, the compositor keeps its
terminal and logs the lease's connectors as an error.
Until then the lock is shown and the leases tried again once a second, at each scan and at the
resume. While the session is paused the GPU is not touched.

Decision 37 adds `xdg_toplevel_drag_manager_v1`, standard: a toplevel a client attaches to a drag
it started with its own `wl_data_source` follows the pointer or the touch point of that drag, less
the offset the client gives, takes no part in choosing the drop target, is detached when it
unmaps, and stays where the drop or a lock's cancel leaves it (`src/toplevel_drag.rs`,
`src/fixture/dnd/toplevel_drag.rs`).

Task 5 grants the privileged globals of OS4 by identity (`src/identity.rs`). When a client
connects, the compositor reads the peer's pidfd through `SO_PEERPIDFD` (Linux 6.5, older than
every kernel Athanor ships; without it, nothing is granted: `SO_PEERCRED` would leave a pid-reuse
race open), the pidfd's pid from its fdinfo, then `/proc/<pid>/exe` and `/proc/<pid>/cgroup`, and
reads the pidfd's pid again: unless it still names the same process, nothing is granted. The
unit is the first component of the cgroup v2 path that is not a slice, below the user manager
for a user unit; the first, so that a unit with `Delegate=yes` cannot name a sub-cgroup after
another unit. The allow-list, `/usr/share/athanor/sulphur/privileged-clients`
(`data/privileged-clients`), has one grant per line, `<executable> <unit> <interface>...`; the
executable is a path under `/usr`, the unit a service, a scope or a family of template units, `<prefix>*@.service`, each interface one of the
privileged globals the compositor offers. A grant needs the executable's path, the unit, and
the file: `statx` of `/proc/<pid>/exe` and `statx` of the allow-list's path in the compositor's
mount namespace must name the same device and inode, since a sandbox whose own `/usr` holds a
file at the bar's path reads back the bar's path. Both run only for a client whose path and unit
match a line, and the pidfd's pid is read again after them. They pass `AT_STATX_DONT_SYNC`: the
device and inode are those the kernel holds, and a FUSE server that stalls is not asked
(`a_file_whose_server_stalls_is_read_at_once`). A
bar still running after an update of its
package runs a deleted file, and a connection it opens then is granted nothing until it
restarts. A missing, unreadable or malformed allow-list grants
nothing, and so does a peer whose identity cannot be read. Each connection logs its identity and
grants at debug level, and an identity that cannot be read as a warning. A client that connects through a
security context's listener is granted nothing, whatever its identity.

| Global | Granted to |
| --- | --- |
| `ext_foreign_toplevel_list_v1`, `ext_foreign_toplevel_image_capture_source_manager_v1`, `ext_output_image_capture_source_manager_v1`, `ext_image_copy_capture_manager_v1`, `ext_session_lock_manager_v1`, `ext_workspace_manager_v1`, `zwlr_output_manager_v1`, `zwlr_output_power_manager_v1`, `zwp_virtual_keyboard_manager_v1`, `zwlr_virtual_pointer_manager_v1`, `zwp_input_method_manager_v2`, `athanor_toplevel_manager_v1`, `athanor_toplevel_actions_v1`, `athanor_keyboard_group_manager_v1`, `athanor_a11y_manager_v1`, `ext_data_control_manager_v1`, `zwlr_data_control_manager_v1`, `athanor_workspace_tiling_manager_v1`, `athanor_workspace_manager_v1`, `athanor_dock_overlap_manager_v1`, `athanor_material_manager_v1`, `athanor_touchpad_switch_v1` | the allow-list's clients, each global by its own line |
| `zwlr_layer_shell_v1`, top and overlay layers | the allow-list's clients: another client's surface there is closed at the commit that puts it there, at creation or after `set_layer` |
| `zwlr_layer_shell_v1`, bottom and background layers | every client outside a security context |
| `wp_security_context_manager_v1`, `zwp_text_input_manager_v3` | every client outside a security context |

`data/globals` gives the class of every global the compositor can offer, and the fixture fails
on an offered global without a row (`os9_every_global_is_classified`). `ext_workspace_manager_v1`
and `zwlr_output_manager_v1` became privileged with OS9 (open questions 7 and 10 of the OS9
plan): the bar's line carries the workspaces, and the output manager is the control center's,
and cosmic-randr's in the units of Settings until it leaves the image.
`zwlr_output_power_manager_v1` turns a screen off and is the idle daemon's: a client it reached
could blank the session.
`athanor_toplevel_manager_v1` reads every window's state and `athanor_toplevel_actions_v1` acts
on windows: the control center is granted the first, the bar, the dock and the launcher both.
`athanor_keyboard_group_manager_v1` names the seat's layouts and follows and switches the
keyboard's layout group: the bar is granted it, for its input-source switch, the on-screen
display, for its layout notice (`doc_osd.md` OD6), and the session lock, for its layout chip
(`doc_lock_and_prompts.md` LP6). Only a line with the word `keyboard-group-set`, the bar's and
the lock's, switches the group; another client's `set_group` is ignored.
`athanor_touchpad_switch_v1` (`athanor-touchpad-v1.xml`, `doc_osd.md` K2) sends the state of the
touchpad key's switch when it is bound and at each change, and changes nothing: the on-screen
display alone is granted it. The switch is the session's, so nested or headless, with no
touchpad, the key still flips it and the global still tells it.
`athanor_workspace_tiling_manager_v1` reads and sets whether each workspace is tiled (OS12): the
bar alone is granted it, for its tiling switch.
`athanor_workspace_manager_v1` (`athanor-workspace-v1.xml`, decision 32) is the overview's: it
pins a workspace, which then stays when it empties, for the session and never on disk, and
moves a workspace before or after another of its output's, never after the empty one kept last,
which cannot move; it sends each window's workspace and its place on each output, and moves a
window to a workspace of the output named, refusing any other; and it makes the
`ext-image-copy-capture-v1` source of a workspace, whose frames are its output's mode with the
workspace's windows and their marks over transparency, never the pointer nor a layer surface.
Its requests do nothing while the session is locked, and the lock refuses its captures. No
shipped binary binds it yet, so `data/privileged-clients` grants it to no one; the fixture's
bar is its client.
`athanor_dock_overlap_manager_v1` (`athanor-dock-overlap-v1.xml`, decision 35) tells the dock
whether a mapped, not minimised window of the current workspace of its layer surface's output
intersects the rectangle the dock sent, in that output's logical coordinates, whatever the
surface's own geometry, and when that changes; nothing while the session is locked, and the
current answer at unlock. It tells nothing else about windows: the dock alone is granted it.
`athanor_material_manager_v1` (`athanor-material-v1.xml`, decision 35) sends each output's
material tier, M0, M1 or M2, to the shell surfaces granted it on their lines: the bar, the
launcher, the dock, the control center and the OSD. At each enable, mode change and GPU change
of an output a probe draws off screen on the output's GPU, on a thread and in a GL context of
its own (`material.rs`, `blur.rs`), and VL13's thresholds turn its 95th percentiles into the
tier; while an output is in M2 its damaged frames are timed to their sync points, and a median
over half the frame interval moves it to M1 until its next probe. Software rendering is M0
without a probe; a probe that fails or misses its 3 s deadline is M0, and so is an output until
its probe has run. The layouts, options and repeat come from
cosmic-comp's `cosmic/com.system76.CosmicComp/v1/xkb_config` under the configuration root, read
before the first client and again after each change of it (an inotify watch of its directory
and of every ancestor of it, along each link on the way). The seat keeps its group, clamped to the new layouts, and its
Caps Lock. A file that is malformed, lists more than four layouts, is not a regular file of at
most 64 KiB or does not compile leaves the last keymap, with a warning; without a file the
keymap is the environment's and the repeat 25 per second after 200 ms.
The input settings are Athanor's own `athanor/sulphur/input.toml` under the configuration root
(`src/input_settings.rs`, `doc_own_stack.md` decision 38), TOML with `schema = 1`, read at start
and after each change as `xkb_config` is: `[mouse]`, `[touchpad]`, one `[[device]]` per libinput
device by its `name`, and `[keyboard]`'s `numlock_state`, which sets Num Lock once, at the start.
Each libinput device takes them when it appears and again at each change; a key that is absent
takes libinput's default for the device and, for a touchpad, the values cosmic-comp shipped (click
method by finger count, two-finger scrolling, tap and tap-and-drag on, drag lock off). A file that
is not TOML, has another schema, or is not a regular file of at most 64 KiB leaves the settings as
they were, and a key that is unknown, of the wrong type or out of range is skipped alone; both
are logged. While the touchpad key holds the touchpads off, it wins over their `state`; with
`state = "disabled"`, the key cannot turn them on.
`athanor/sulphur/windows.toml` (`src/window_settings.rs`) is read and followed the same way. Of
SE14's keys it holds only `active_hint`, on by default, which turns decision 31's focus outline
off; every other key of SE14 is refused as unknown until the compositor applies it. The outline
is drawn while it is on and the theme's width is above 0; cosmic-comp's `active_hint` is no
longer read.

The keys and the values the two files accept, snake_case names after COSMIC's fields, flattened
from its nested settings
(`doc_own_stack.md` decision 38). This table is the single list `athanor_sulphur_client::input`
and `window_management` match.

| Key | Where | Accepted values |
| --- | --- | --- |
| `schema` | top level of both files | `1` |
| `speed` | `[mouse]`, `[touchpad]`, `[[device]]` | a number from -1 to 1 |
| `acceleration_profile` | `[mouse]`, `[[device]]` | `"flat"`, `"adaptive"` |
| `left_handed` | `[mouse]`, `[[device]]` (a tablet's orientation) | `true`, `false` |
| `natural_scroll` | `[mouse]`, `[touchpad]`, `[[device]]` | `true`, `false` |
| `scroll_factor` | `[mouse]`, `[[device]]` | a number from 0.1 to 10 |
| `middle_button_emulation` | `[mouse]`, `[[device]]` | `true`, `false` |
| `state` | `[touchpad]`, `[[device]]` | `"enabled"`, `"disabled"`, `"disabled_on_external_mouse"` |
| `tap_to_click`, `tap_drag`, `tap_drag_lock` | `[touchpad]`, `[[device]]` | `true`, `false` |
| `tap_button_map` | `[touchpad]`, `[[device]]` | `"left_right_middle"`, `"left_middle_right"` |
| `click_method` | `[touchpad]`, `[[device]]` | `"button_areas"`, `"clickfinger"` |
| `scroll_method` | `[touchpad]`, `[[device]]` | `"no_scroll"`, `"two_finger"`, `"edge"`, `"on_button_down"` |
| `disable_while_typing` | `[touchpad]`, `[[device]]` | `true`, `false` |
| `name` | `[[device]]`, required | the libinput device's name |
| `map_to_output` | `[[device]]` | the name of an output, such as `"eDP-1"` |
| `numlock_state` | `[keyboard]` | `"boot_on"`, `"boot_off"` |
| `active_hint` | top level of `windows.toml` | `true`, `false` |

`athanor/sulphur/appearance/appearance.toml` (`src/focus_theme.rs`, `doc_visual_language.md` VL4),
in a subdirectory of its own so that the processes that write it need no grant on the rest of the
store, is read and followed the same way, even before the subdirectory exists, and holds the values the focus outline and the windows' corners and divider
are drawn with, which `athanor_sulphur_client::theme` derives from the appearance of VL4 and
Calmo's built theme of the mode and contrast. A key that is absent takes the value of Calmo's
light, purple theme, the factory appearance: the accent `#9141ac`, a width of 3, corners of 8 and
the divider `#c3c5d1ff`; an absent
`window_hint` means the theme sets none, so the outline takes the accent. A key of the wrong type
or out of range is skipped alone, the last value staying (a refused `window_hint` too), and an
unknown key is skipped; both are logged. The corners are those of `radius_s`, which a window widens by 4 from 4 up, as cosmic-comp
does. `is_dark` chooses the colours of the shadows, light when it is absent; the other values are
those of that mode already.

| Appearance key | Accepted values |
| --- | --- |
| `schema` | `1` |
| `is_dark` | `true`, `false` |
| `accent` | a string `#rrggbb` |
| `window_hint` | a string `#rrggbb`; absent when the theme sets none |
| `active_hint` | an integer from 0 to 32, the outline's width in logical pixels |
| `radius_s` | an array of four numbers from 0 to 64 |
| `divider` | a string `#rrggbbaa` |

`athanor_a11y_manager_v1` (`athanor-a11y-v1.xml` of athanor-sulphur-client) switches the
magnifier and the colour inversion and filters (doc_accessibility.md AX10): the bar alone is
granted it. Its version 2 adds `set_reduced_motion`, which the bar sends from
`enable-animations` (AX9) to stop the bell blinking and the workspace slide; the compositor keeps it in memory only,
false until a bar sends it, and the last value sent stands after the bar exits. The inversion
and the filter are cosmic-comp's `cosmic-comp/a11y_screen_filter.ron` under the state root,
read at start and written atomically, in cosmic-comp's format, at each change; a file that cannot be read changes nothing and is written over only at the next change,
and a filter this compositor does not name is kept, sent as `unknown` and not drawn. The
magnifier's increment, how the view follows the pointer and the mouse zoom shortcuts are
cosmic-comp's `accessibility_zoom` under the configuration root, read at start and after each
change as `xkb_config` is. A step multiplies or divides the level by one plus the increment,
between 1 and 256; Super+= and Super+- step it, under a shortcut inhibitor too and never while
the session is locked, and so does Super with the scroll wheel when the mouse shortcuts are on.
The view follows the pointer, and the middle of the window or layer surface the keyboard goes
to until the pointer next moves. The output under the point followed is drawn scaled about the
view, the inversion and the filter as one
pass over each output's final frame; captures and screencopy get neither. While a pass is on,
nothing is scanned out directly. `src/screen_filter.rs` is the only reader and writer of these
two files.
The virtual keyboard and pointer of OS9 task 6 are granted to no shipped client. Their input
takes the hardware's path, so the compositor's keys and the layer focus apply to it. The
keymap follows the keyboard that sent the last key, as wlroots has it: a virtual keyboard's own
keymap is sent to the clients at its first key after another keyboard's, so a held virtual key
repeats under it, and a hardware key gives the seat its own keymap back first. A virtual
keyboard's modifiers apply to its own keys; a virtual pointer stays on the outputs, its absolute
motion spanning the output it names or all of them. While the session is locked, or paused on another
virtual terminal, a virtual key press reaches no client (open question 12), and neither does a virtual pointer's motion, button press
or scrolling, nor a virtual keyboard's keymap; the release of a key or button held from before
the lock still goes on, so that nothing stays held after unlock. The hardware keyboard and
pointer still reach the lock surface.
The input method of OS9 item 3 is granted to no shipped client; the rig grants its test input
method (`forge/test/shell/rig-privileged-clients`). Text input is offered outside a security
context only (open question 13). The compositor serves both protocols itself
(`src/input_method.rs`), one input method per seat; a second is told `unavailable`. Locking
ends the input method's keyboard grab. A grab it asks for while locked is never installed and
is sent nothing, neither the keymap, the repeat rate nor the modifiers held on the lock, and it
stays so after unlock: only a grab asked for while unlocked is sent the keymap, the repeat rate
and the current modifiers, then the keys. While locked the text inputs follow no surface, so
the input method is neither activated for the lock surface nor told its text, and what it
commits or pre-edits reaches no client. Releasing its grab ends that grab only, never one that
replaced it. A popup's grab replaces the input method's while it lasts, and an exclusive layer
surface taking the keyboard takes it off; neither ends it: it is back for the next key pressed
with no key held, without a new request, so that it serves the launcher's field and the window
after it. Only the lock and the input method's own release end it.
`src/output_management.rs` serves wlr-output-management, which the pinned Smithay lacks: the
heads, enabled or disabled, with their modes, position, transform, scale and adaptive sync,
and configurations that set any of them (doc_session_daemons.md SD23). One the outputs cannot
take, or one that leaves no output enabled, fails and changes nothing: a mode the monitor does
not offer, a scale outside 1 to 4, a position more than 2^24 from the origin, adaptive sync on
a monitor without it, and on the nested
output another transform, since its transform rights the backend's frame, another mode,
adaptive sync or a disable. Every head is checked before anything is applied, by `test` as by
`apply`, against what the backend can tell in advance; a monitor can still refuse a step at
`apply`, which then fails, and the steps taken are undone.
A disabled output leaves the space
and its `wl_output` global goes, and its lock surface is forgotten; a layer surface, a lock
surface or a power control asked for on a client's stale `wl_output` of it is refused, and a
full screen asked for on one goes to the window's own output. The global it gets when enabled again may take the name its old one had, since the
Wayland server hands out the lowest free name. Enabled again while locked,
it shows the background until the locker gives it a new one; while it is disabled its head
still follows the modes its monitor offers. An applied configuration is sent
to every manager. Positions are taken as given, overlapping or apart; an output a configuration
gives no position keeps its own, and one enabled again goes to the right of the others, or to
the origin, overlapping what is there, when that would take it past 2^24. A
monitor whose modes change while it stays plugged in keeps its place, and the mode it shows
while it still offers that mode, else it takes its preferred one.
`ext_output_image_capture_source_manager_v1` (OS9 task 2) names an output by its `wl_output`,
and `ext-image-copy-capture-v1` copies the output, drawn whole without the pointer, into a
client's `wl_shm` buffer; the lock refuses it as it refuses a window's capture. No shipped
binary binds it, so `data/privileged-clients` grants it to no one; the rig's capture is its
client.

`data/privileged-clients` grants the bar, the dock, the control center and the launcher the
interfaces each uses (`doc_session.md`, SN12); the test
`every_shipped_shell_client_on_the_upper_layers_or_privileged_globals_has_its_line` fails when
a crate under `forge/specs` draws on the top or overlay layer, or connects to the compositor's
globals, without a line. The greeter is outside the list: the greeter's
mode grants it the top layers (`src/greeter_mode.rs`). The fixture grants its clients every privileged global but the output manager as the bar, and the
output manager to its control center (`FIXTURE_ALLOW_LIST`). No client is granted `ext_session_lock_manager_v1` there: no locker
can lock the session until one is added.

What the check does not cover, and what revision 2 of `doc_own_stack.md` decided:

- **The identity is the one read at connect.** A client that `exec`s another program after
  connecting keeps what it connected as, and one that connected as another program gains
  nothing by `exec`ing the bar (`task5_exec_after_connect_keeps_the_connect_identity`). The
  same holds for a connection handed to another process. For programs under `/usr` revision 2
  accepts it, without a check at each bind (decision 17).
- **Unconfined code is out of scope** (OS4, first paragraph): a process running as the user can
  start a unit of any name with `systemd-run --user` and run the bar's executable in it.
- Input-method, data control and the private interface are not offered yet; each joins the
  allow-list's interfaces when it is.
- A granted client's exclusive overlay surface kept the keyboard while it lived, with no escape
  for the user, until task 8 added one (below).
- The rig has no systemd, and its cgroup tree is `0::/`, mounted read-only:
  `rig.sh compositor-globals` checks that `wayland-info`, outside any unit, is refused the
  privileged globals; the grant itself is checked by the fixture only, with the executable and
  the cgroup faked and the pidfd real.
- A kernel without `SO_PEERPIDFD` answers `ENOPROTOOPT`, and no client is granted anything;
  no tested kernel lacks it, so that answer itself is not exercised
  (`a_socket_with_no_peer_has_no_identity` checks the refusal on another error, `ENODATA`).

Task 6 runs it nested in a real session: on the desktop, inside cosmic-comp on NVIDIA's EGL, for
an hour, with the bar, the dock, a terminal and `gtk_animation.py`. The nested backend logs the
same frame-time report as the headless one, every 10 seconds; its draw time is the draw alone,
not the submit, which waits on the parent. A frame with nothing to draw is not presented, so the
parent does not pace the next one: the compositor waits a frame period before it asks for it.
`forge/test/shell/compositor_soak.sh` takes the clients that draw only when something changes
after `--idle`, and checks only that they stay up. The bar and the dock run there from outside
`/usr` and in no unit, so the allow-list does not grant them and their top-layer surfaces are
closed: the soak shows that they connect and stay up, not that they are drawn.

Task 7 reads the bar through AT-SPI under the compositor, in the rig:
`forge/test/shell/rig.sh atspi bar [it]`. The bar runs there as its unit
would: `session.sh` installs `data/privileged-clients` where the compositor reads it, the
container runs in podman's systemd mode, whose cgroup tree is writable, and
`bar_session.py --unit` starts `/usr/bin/athanor-bar` inside the cgroup `athanor-bar.service`, so
the grant of task 5 is the real one, through the pidfd, the executable and the cgroup. GTK keeps
exporting the tree of a surface the compositor closed: in one run of task 7 without `--unit` (an
observation, not a fixture), the walk passed while the compositor's log said it closed the bar's
surface and the capture was empty. The check therefore also fails when that log is missing or
says it closed the bar's surface. The bar
shows 7 interactive widgets, not cosmic-comp's 8: the tiling toggle needs
`zcosmic_workspace_manager_v2`, whose private replacement `docs/spikes/c1-protocols.md` proposes
and revision 2 specifies (decision 19); the input source follows
`athanor_keyboard_group_manager_v1`.

Orca and `org.freedesktop.a11y.KeyboardMonitor` (`doc_accessibility.md` AX4), which revision 2
requires (OS4), are served by `src/keyboard_monitor.rs` (#863):

- The interface (`GrabKeyboard`, `UngrabKeyboard`, `WatchKeyboard`, `UnwatchKeyboard`,
  `SetKeyGrabs`, the `KeyEvent` signal) lives at `/org/freedesktop/a11y/Manager` under
  `org.freedesktop.a11y.Manager` on the session bus, served through zbus on threads of its own
  that talk to calloop through channels. Its calls are handled one at a time, in the order the
  bus sent them, so that a grab and its release are never applied the wrong way round; each is
  answered once it is admitted. The admission asks the bus, and reads the changes of names, on
  a second connection: zbus stops reading a connection while one of its queues is full, so the
  calls waiting on the first never block the answers the admission waits for. The signal goes to
  its client alone. If the bus closes or the name's watch ends, every client is forgotten, logged:
  no stale grab outlives it. The monitor then starts again on a new connection, after a pause that
  grows to 5 seconds while the bus is away or the name has another owner.
- Every call is admitted before it changes anything: its sender owns
  `org.gnome.Orca.KeyboardMonitor`, runs in the cgroup of `orca.service`, and runs an
  executable under `/usr` that is the very file at its path, read through the pidfd of
  `GetConnectionCredentials`' `ProcessFD`, or, from a bus without it, the pid asked for twice
  and opened as a pidfd, with AX5's reuse check after the reads. `/usr/bin/orca` is a Python
  script, so the executable is the interpreter: the unit is what tells Orca apart. A refused
  call is answered `org.freedesktop.DBus.Error.AccessDenied` and changes nothing; a refused
  client is forgotten; the journal names a refusal at most once a minute. When Orca's name
  changes owner, or a connection comes or goes, every admitted client is admitted again, and
  one that fails is forgotten, logged: the interface has no signal to tell it. AX4 open doubt
  9: Athanor 43's session bus (dbus-broker 37) returns `ProcessFD` for an ordinary peer, and the
  reference laptop's bus returned it on 2026-10-30 (#863, with Orca running); the rig's bus is
  not observed. Changes of names queue one wake-up at most,
  so that a connection that comes and goes in a loop leaves room for Orca's call.
- In the keyboard path every key, the virtual keyboard's included, is sent to a watcher before
  the bindings, and the input method's forwarded keys are not sent twice. A protected key, one
  whose action no inhibitor takes from the compositor (`Action::never_inhibited`: lock, VT
  switch, terminate, reveal, the focus cycle, the screen reader's own key), is sent to no
  client, Orca included, press and release, as OS4 says of the reveal key: the maintainer's
  decision of 2026-10-30 (#863). After the bindings a key Orca grabs, its virtual modifiers
  (Insert, Caps Lock) or the whole keyboard is kept from the focused client; no grab takes a
  protected key. A grab matches the key as the keyboard reads it, and a capital letter matches
  the small one Orca grabs, since Caps Lock capitalizes it; the modifiers match exactly, all but
  the Lock that Caps Lock, held, sets. A virtual modifier is held by its key, not by the keysym the
  keyboard reads for it when it is let go. The monitor is not a binding: under a shortcuts inhibitor
  a watcher is still sent every key and a grab still takes its key (`doc_own_stack.md` decision
  30). A key is protected locked or not, though the lock leaves some protected keys to the lock
  surface. While the session is locked a watcher is still sent every key but the protected ones, the
  lock surface's included, as cosmic-comp does, so that Orca speaks during the unlock, and no
  grab or virtual modifier takes a key: the maintainer's decision of 2026-10-30 (#863), not an
  oversight. Caps Lock as Orca's modifier gives back the lock it found, on or off, and the
  focused client is told; a key a grab keeps from the client that changes the modifiers, as
  Caps Lock under a grab of the keyboard does, is told to the client as modifiers. `KeyEvent`
  is declared in the interface, so its introspection lists it.
- The fixture tests (`src/fixture/keyboard_monitor.rs`) cover the watcher, the grabs, the
  protected keys under a grab, under an inhibitor and while locked, Caps Lock's capital letters
  and its lock, a virtual modifier let go under Shift, the refused callers, the virtual keyboard, the shortcuts
  inhibitor and the lock. One test serves the interface on a private `dbus-daemon`: Orca is
  admitted before its answer, another client is answered `AccessDenied`, a key is addressed to
  its client alone, Orca is forgotten when it lets its name go, and every client when the bus
  goes. Not yet covered: the order of calls under load, `rig.sh orca` testing an Orca command
  in the shell rig, and a check on the laptop with Orca itself.

Task 8 adds the DRM backend (`src/udev.rs`, after Smithay's `anvil`): on a console, in a logind
session of the seat, it opens the seat's primary GPU through libseat, draws each connected
monitor at its preferred mode through GBM and GLES, and reads the input devices through
libinput. When sysfs lists no render node for the GPU, as for simpledrm when no GPU driver
loads, the backend draws on the primary node, and its outputs are measured as software, tier M0
(#1462). Mesa is expected to serve such a node in software, through kms_swrast and llvmpipe;
that has not been observed yet, and the development VM's boot on simpledrm checks it (#2095). A
render node that sysfs lists and `/dev/dri` does not hold, a sysfs directory that cannot be
read, and any other failure of the lookup stop the start.

```
athanor-sulphur --drm
```

Touchscreens come through the seat's `wl_touch`, with no global of their own (`doc_own_stack.md`
decision 33, wave 2a; `src/touch.rs`):

| Rule | How | Test (`src/fixture/touch.rs`) |
| --- | --- | --- |
| A touch reaches the surface under the finger | each finger keeps its own surface (`touch::Fingers`), where Smithay's default grab sends every later finger to the first one's | `a_touch_reaches_the_surface_under_each_finger` |
| Two touchscreens do not mix their fingers | a touch point is held by its device and the device's own slot, and the seat gives it a slot no other held touch has | `two_touchscreens_on_the_same_slot_touch_apart` |
| A release is framed, and a removed touchscreen lets go | the seat gives a released slot again only after the frame owed to its client, and frames the events before a cancel; a touchscreen removed with fingers on it cancels every touch the seat holds, as `wl_touch.cancel` ends every touch point of a client: a move or resize from a touch ends, every slot is free, and a finger left on another touchscreen reaches no one until it is put down again | `a_release_and_a_touch_in_one_frame_each_get_their_frame`, `a_release_before_a_cancel_keeps_its_frame`, `a_touchscreen_removed_cancels_its_touches`, `a_touchscreen_removed_during_a_touch_move_cancels_it`, `a_touchscreen_removed_cancels_the_touches_of_every_device` |
| A touch-down focuses by the rule of a click | the first finger goes through `click_focus`; a finger after it, or one while the pointer holds a grab (a button held, a popup), changes no focus | `a_touch_down_focuses_the_window_under_the_finger`, `a_touch_while_the_pointer_is_grabbed_changes_no_focus` |
| While locked, a touch off the lock surface is refused | the down never reaches the seat, nor do its motion and release | `a_touch_off_the_lock_surface_reaches_nothing` |
| A touch held at lock is cancelled | `lock` sends `wl_touch.cancel`; the later motion and release reach no one | `a_touch_held_at_lock_is_cancelled_and_its_release_reaches_no_one` |
| Each touchscreen spans its own output, under its transform | the output libinput names (udev's `WL_OUTPUT`), else the built-in panel (`eDP-`, `LVDS-`, `DSI-`), else the touch is dropped; never the first output | `a_touchscreen_maps_to_its_own_output` |
| A move or a resize starts from a touch serial | the serial is the first finger's, the one that starts the seat's touch grab, while that finger is down, and a later finger's is refused; the window grabs follow the finger that started them, and its release ends them; a window grab that ends while other fingers are held gives the seat back to the fingers' grab, under a serial no client was sent, so that a new finger is no first touch | `a_touch_moves_and_resizes_a_window`, `a_move_from_the_first_of_two_fingers`, `a_lifted_finger_starts_no_move`, `a_touch_move_ended_with_a_finger_held_keeps_the_fingers`, `a_window_leaving_its_touch_move_keeps_the_fingers` |
| A drag starts from a touch serial | as from a press: the source is cancelled, drag and drop not being offered yet | `a_drag_starts_from_a_touch` |

libinput reports no touch shape or orientation, so none is sent; the grabs pass them on should a
backend give them. Injected touch comes only through libei (wave 2c), not yet built. A touch on the
nested window names no output, so it is dropped.

It offers `linux-dmabuf` with feedback naming the render node and, when the GPU can wait on a
syncobj, `linux-drm-syncobj-v1`. A monitor plugged in gets an output and its `wl_output`. The make,
model and serial are those that `athanor-edid` reads from the connector's EDID blob (the
placeholder make `Athanor`, model `DRM` and no serial when there is none or it does not parse).
`wl_output` and `xdg_output` carry the make and model (and the description "<make> - <model>"),
not the serial; the serial reaches only wlr-output-management, which is privileged. A monitor
unplugged loses its output and its `wl_output`, and its layer surfaces are closed. When the
session is paused (another
virtual terminal) it stops drawing, and when it resumes it takes the devices back, scans the
monitors again and draws every output. An output draws only when something may have changed (a
client's request or commit, input, a monitor plugged in or out, the lock), at most once a
refresh, paced by its vblank, with presentation feedback from the hardware clock; idle, it does
not draw at all, and a surface no output shows still gets its frame callback once a second. The
lock is confirmed only once every output has presented a frame drawn locked: a frame that could
not be drawn, queued or presented is drawn whole again, and a draw with nothing new does not
count. The frame-time report of task 2 runs here too. A monitor that goes moves its windows to the first
output's active workspace, centred on the first output when it does not show them; the pointer moves across every output and stays on them.
Started with a monitor plugged in that cannot be set up, and no other, the compositor ends with
an error rather than show nothing; a monitor that cannot be set up later is logged as an error
and tried again at the next scan of the connectors.

The compositor draws two marks around windows (`src/marks.rs`, `doc_own_stack.md` decision 31):
the outline of the window with the keyboard focus, from `appearance.toml` and `windows.toml`,
which `src/focus_theme.rs` reads and follows, and a border of three fixed lines on every window and popup of a client in a
security context, and of xwayland-satellite. `marks::stack` builds the stack of a frame for
`draw_view` and for the DRM path alike.

It also draws the shadow of every floating window, and of every popup of a window, whose edge is
its own: a confined client's, and any other that shows nothing past its geometry
(`src/shadow.rs`, decision 31), within the limits below. A tiled, maximised, full-screen or
one-pixel window has none, nor has a popup of a layer surface. A shadow is a bitmap of the blurred rounded rectangle, in the measures and colours
of Calmo's tokens (`athanor_style::sal`), cut in nine pieces so that one bitmap draws every large
size. The bitmaps are shared and take at most 32 MiB; a small popup that finds no room for its
own takes the large one, darker, and a shadow that finds no room for that one either is not
drawn: at scale 4 the large one of a popup takes about 12 MiB, so of three large popups that the
output's edges cut each in its own way the third has none. Nor is one drawn over more than 256 straight sides of borders in
sight. Past 1024 such sides on an output, a side partly covered counting once for each part that
shows, the compositor keeps only the rectangle that encloses the others, and draws no shadow over
any part of it, even where no border is or where some of them have since been covered. Of each
opaque region that covers borders, its first 32 rectangles count. A shadow stays off the straight lines of the borders seen below it, which `marks.rs`
finds for each frame.

The compositor keeps the keys of its bindings (`src/bindings.rs`, `doc_own_stack.md` OS13),
which neither the focused client nor the input method's grab sees, press or release:
Ctrl+Alt+F1 to F12 switch the virtual terminal; Super+Alt+Escape ends the compositor, and the
session with it (`doc_lock_and_prompts.md` LP10); Super+Alt+T, the reveal key of OS4, is kept
and, while held, shows each window's name from its security context (`reveal.rs`, decision 31); Super+Q and Alt+F4 send `close` to the window with the
keyboard focus, and to nothing when a layer surface holds it; Super+Space steps the seat's
layout group, the first after the last; Super+1 to Super+9 activate the n-th workspace of the
focused window's output (the first output's when no window has the keyboard), its last when n is
past it, and Super+0 the last; Super+Shift with a digit moves the focused window there and the
workspace follows; Super+Ctrl with Left, Up, h or k, or Right, Down, j or l, steps one workspace
back or on, with no wrap, and Super+Shift+Ctrl with the same keys carries the focused window that
step (OV13); Ctrl+Alt+Tab gives the keyboard to the next surface of
the top layer that takes it on demand, those anchored to the top edge first and then the
others, in the order their layer surfaces were created within each group, and after the last to the window, never
from an exclusive surface or while locked, skipping the surfaces that wait for a click since
Super+Escape (a bar along the top comes before a dock along the bottom, but a side dock that hides
itself is anchored to the top too, and a bottom bar falls in the second group; from a window
the cycle reads the first output, and a popup of a layer surface restarts it); and **Super+Escape takes the keyboard back and locks
the session** (LP5), with Super alone. While the session is locked only the terminal switches,
Super+Alt+Escape, Super+Space and the volume, mute and brightness keys act (section 1), Super+Alt+T is kept and acts on
nothing, and every other key goes to the lock surface. Super+V, Super+N, Super+Alt+A and
COSMIC's other defaults reach the client.

Super pressed and released alone shows the launcher (`os.athanor.Launcher1.Show`), or runs the
user's `[system_actions] launcher` command; Super+A shows the library (`os.athanor.Library1.Show`), and Super+C
toggles the control center (`os.athanor.ControlCenter1.Toggle`); a key, a button, an axis or a
gesture while Super is held, or a lock, cancels the launcher. Both press and release of Super
reach the client. The calls go to the session bus from one thread, `session-calls`
(`src/session_calls.rs`), through a queue of eight: a full queue drops the call with a warning,
the loop never waits on the bus, and the bus starts each program at its first call. A call
asked before the session locked is dropped, and a press of Super, Super+A or Super+C repeated while its
first call waits is sent once. Alt+Tab and Alt+Shift+Tab call the window switcher's
`os.athanor.Switcher1.Next` and `Previous` (`doc_overview.md` OV21) through the same thread, every
press, a held Alt's Tabs included, and not while the session is locked. Super+W and
`XF86LaunchA` call the overview's `os.athanor.Overview1.Toggle`, coalesced as Super+C is, and a
three-finger swipe up its `Show` and down its `Hide` at the swipe's end (`doc_overview.md` OV33),
not while the session is locked; the compositor takes every three-finger swipe, and no client is
sent one.

The volume, brightness, keyboard-light, mute, microphone-mute, media and airplane keys,
Super+Shift+Escape and the power key call `os.athanor.Osd1` through the same thread
(`doc_osd.md` OD3): athanor-osd carries each out and shows it, and asks before a log out or a
shut down; a volume, brightness or track step is never coalesced. Super+Alt+S runs
`/usr/bin/athanor-a11y toggle screen-reader`, which flips the screen reader's key that
`athanor-a11y watch` follows (`doc_accessibility.md` AX3). A key
forks nothing: the same thread asks the user manager to run each fixed argument
vector as a transient unit, `app-athanor\x2dcompositor-<name>-<pid>x<n>.service` in
`app.slice` with `NoNewPrivileges` (`StartTransientUnit`, no shell). The touchpad key, alone or with Super+Ctrl, turns
the touchpads' events off for the session, and back to the `state` that `input.toml` gives them.
At Super+Escape's press, whatever follows, the keyboard leaves the exclusive top or overlay
surface that holds it, and that surface's popup grab ends, for the next exclusive surface or the
top window: no lock client need run, and logind may fail. Then the compositor asks logind to lock
its session (`org.freedesktop.login1.Session.Lock` on `session/auto`, what `loginctl
lock-session` calls, on its own thread, one request in flight at a time (a request older than ten seconds counts as gone), with a
method timeout of five seconds); the lock client reacts to logind's `Lock` signal (LP4). A lock the user asks for is
never refused. The escape holds for the identity the grant went to (executable and unit), not for
the connection: none of its exclusive surfaces, on any connection, mapped again or new, takes the
keyboard until the user clicks on one of its layer surfaces that takes the keyboard (not on its
windows, nor on a surface that takes none). It does not end when the identity's connections
go, so a client that exits and restarts does not take the keyboard again. Of an identity marked
`trusted-prompt`, the password agent's, only the surfaces open at the press are escaped, until the
same click, whether or not a lock follows: a request it opens later, as the one that comes back
after the unlock (`doc_lock_and_prompts.md` LP11), has the keyboard. Until its click a surface's
menus take the pointer alone; those of the client's windows take the keyboard as any window's
(`src/fixture/escaped_prompt.rs`). A lock taken by
anyone else (idle, before sleep, an administrator's) escapes nobody. Locked, the key is the lock
surface's like any other. The release of a kept key is kept too, and a pause of the session
forgets the keys kept before it.
`task8_super_escape_takes_the_keyboard_back_and_asks_for_the_lock` (`src/fixture.rs`) shows it,
with a popup grab, no lock client, a surface mapped again, a new one and a second connection;
nested or headless there is no logind session of the compositor's own, and the request is only
counted.

A session that comes back from another terminal with no input devices, or with a GPU it cannot
take back, and the removal of the GPU the compositor draws on, end the compositor with an
error; there is no dead session left to look alive. Nothing supervises the compositor (the
checks above start it with `systemd-run`): under greetd its exit ends the session and brings the
greeter back. A monitor whose modes change goes to its new preferred mode when the GPU accepts
it, and keeps the mode it has when it does not. A monitor that had no CRTC, or that could not be
set up, is remembered with the modes and the CRTC it failed with and tried again only when either
changes; its output is offered to the clients only once it works.

Checked in the development VM (virtio-gpu with virgl, KMS, 2 heads, the second disconnected),
over SSH: the compositor runs as the VM's user in a session of its own on VT 8, started with
`systemd-run --uid=<user> -p PAMName=login -p TTYPath=/dev/tty8 -p StandardInput=tty`, the
login PAM stack unchanged (VT 8, past the gettys logind starts on VTs 1 to 6). It logs its
lines under the session's scope, not the unit: `journalctl _PID=<pid>`. Seen there: the GPU and
`linux-drm-syncobj-v1`; `gtk_animation.py` drawing through dmabuf; the second head forced on and
off through its connector's sysfs `status`, with a `change` uevent written to the card (forcing
the status sends none), plugged in at 1024x768 and unplugged; `chvt 1` and `chvt 8` pausing and
resuming it, with the client still drawing after; Ctrl+Alt+F1 typed through QEMU's monitor
switching to VT 1. The frame-time report counted 0 draws in each 10 s with no client, and again
after the client ended, where the backend drew about 725 before it drew only when asked; with
`gtk_animation.py` committing about 46 frames a second, 322 to 548 draws in each 10 s.

What the backend does not do yet, each marked `ponytail:` in `src/udev.rs`:

- 8-bit colour formats only; a monitor that needs deep colour gets 8 bits.
- The primary GPU only; a second GPU, and its monitors, are not used.
- A change redraws every output, not only those it shows on: a second monitor draws empty frames
  while the first animates.

## X11

When `/usr/bin/xwayland-satellite` is installed, the compositor holds an X11 display
(`src/xwayland.rs`): the first free `:N`, its lock `/tmp/.X<N>-lock`, the socket
`/tmp/.X11-unix/X<N>`, and the abstract name of the same path bound but not listening: libxcb,
which tries it first, is refused and uses the file, so no other server answers under it and no
process outside the file's mount namespace, a sandboxed application's, reaches the display. The
first X11 client starts the satellite with the socket (`-listenfd`) and, as `WAYLAND_DISPLAY`, a
Wayland socket of its own, `$XDG_RUNTIME_DIR/athanor-x11-<N>`, whose every client is confined:
the standard globals only, no privilege and no identity, as inside a security context, whatever
its executable (OS4). Not `WAYLAND_SOCKET`: the satellite starts Xwayland before it connects, and
Xwayland, which inherits the variable and the descriptor, takes the connection. Under the user
manager (`NOTIFY_SOCKET` set) it runs in a scope of its own, `systemd-run --user --scope`. When it
exits, the X11 clients that came meanwhile are dropped and the next one starts it again, a second
after the last start at the soonest: a client that comes sooner waits for it. Without the
satellite there is no X11 display and the log says so. The display's number is logged with the
Wayland socket; announcing it to the session as `DISPLAY` is the session's readiness (#704,
doc_session.md SN13 step 6).

## Console sessions (C1 task 9, run by the maintainer)

Two machines, each from a text console, with the bar, the dock and a terminal:

| Machine | Run |
| --- | --- |
| Laptop (the reference laptop, Intel or AMD integrated graphics) | one hour of use, one suspend and resume, one output unplugged and plugged |
| NVIDIA desktop, three outputs | **one hour of use and nothing else** |

On the desktop, do not suspend and do not unplug an output. Maintainer decision of 2026-10-22:
there those two actions make the GPU fall off the bus (Xid 79) and hard-reset the machine
whatever compositor runs (issue #604, a known limit of the machine, not a defect of this
compositor), so they are not tests. Plug nothing in or out for the hour either.

The compositor ships in no image yet (task 9a does that), so it comes from a build and lives in
the home directory, not under `/usr`. The bar and the dock are the image's.

### 1. The binary, and the grants

On the laptop, from the repository root, build it (`rig.sh` needs podman; nothing else building
beside it):

```
forge/test/shell/rig.sh build-compositor
mkdir -p ~/c1 && install -m 0755 .scratch/shell-rig/bin/athanor-sulphur ~/c1/
```

On the desktop, copy it from the laptop (`<desktop>` is its SSH name):

```
ssh <desktop> mkdir -p c1 && scp .scratch/shell-rig/bin/athanor-sulphur <desktop>:c1/
```

The compositor grants the top layer only to the clients on its allow-list, by executable and
systemd unit (`/usr/share/athanor/sulphur/privileged-clients`, OS4). The image ships no list,
and its bar and dock run as `athanor-bar.service` and `athanor-dock.service`, which need the
COSMIC session. So this run starts them in units of their own and writes a list for those
names. `/usr` is read-only: `bootc usr-overlay` makes it writable until the next reboot, which
removes the list again.

```
[ "$(findmnt -no FSTYPE /usr)" = overlay ] || sudo bootc usr-overlay
sudo install -D -m 0644 /dev/stdin /usr/share/athanor/sulphur/privileged-clients <<'LIST'
/usr/bin/athanor-bar c1-bar.service zwlr_layer_shell_v1 ext_foreign_toplevel_list_v1 ext_foreign_toplevel_image_capture_source_manager_v1 ext_image_copy_capture_manager_v1
/usr/bin/athanor-dock c1-dock.service zwlr_layer_shell_v1 ext_foreign_toplevel_list_v1
LIST
```

The shipped `data/privileged-clients` grants the bar and the dock under their own units,
`athanor-bar.service` and `athanor-dock.service` (task 9a, #683). The `c1-*` lines above are only
for this run.

### 2. Start

Ctrl+Alt+F3 switches to a text console (logind starts the gettys of VTs 1 to 6); log in as the
usual user. The commands below run there. The compositor logs to stdout and stderr (`tracing`
at `info`; it reads no `RUST_LOG`), which goes to a file:

```
mkdir -p ~/c1/log && cd ~/c1/log
date '+%F %T' > ~/c1/log/start                             # the time window of step 5
log=$PWD/compositor-$(date +%F-%H%M).log; echo "$log"      # the log path to send back
~/c1/athanor-sulphur --drm &> "$log" &
for _ in $(seq 100); do
    sock=$(sed -n 's/.*listening.*"\(wayland-[0-9]*\)".*/\1/p' "$log" | head -n 1)
    [ -n "$sock" ] && break
    sleep 0.1
done
[ -n "$sock" ] || { cat "$log"; echo "the compositor never listened"; }
echo "$sock"
```

If the last message appears, stop here and send the log.

The dock is a unique application on the user's D-Bus (`os.athanor.Dock`): a second copy would
only wake the one running in the COSMIC session on VT 1 and exit, and nothing would be drawn
here. The bar, drawn with Sal, has no such name and a second copy would run, but it would share
the user's services with the first: NetworkManager keeps the secret agent `os.athanor.Bar` of
the first bar and refuses the second's. Stop those two units first; the graphical session loses
its bar and dock until step 6 or the end of the run:

```
systemctl --user stop athanor-bar.service athanor-dock.service
```

`--drm` takes no other option (`options` in `src/lib.rs`). Then the clients: the bar and the dock as user
units, so that the allow-list's unit names hold. Each keeps a crash record in the runtime
directory its unit names (`RUNTIME_DIRECTORY`, an entry named `athanor-bar` or `athanor-dock`;
`system/athanor-unit/src/dirs.rs`); the record is shared with the real units, and five failed
starts in ten minutes put the real bar or dock on the vendor layout. These starts therefore
keep their record under `~/c1/run`. The terminal is started apart from the COSMIC session's
Ptyxis (`--standalone`, an option the installed binary carries; its behaviour is not checked
here: if it opens a window on VT 1 instead, close every Ptyxis window there first):

```
mkdir -p ~/c1/run/athanor-bar ~/c1/run/athanor-dock
systemd-run --user --collect --unit=c1-bar  --setenv=WAYLAND_DISPLAY="$sock" --setenv=RUNTIME_DIRECTORY="$HOME/c1/run/athanor-bar" /usr/bin/athanor-bar
systemd-run --user --collect --unit=c1-dock --setenv=WAYLAND_DISPLAY="$sock" --setenv=GSK_RENDERER=cairo --setenv=RUNTIME_DIRECTORY="$HOME/c1/run/athanor-dock" /usr/bin/athanor-dock
WAYLAND_DISPLAY="$sock" ptyxis --standalone &> terminal.log &
```

The bar and the dock must be drawn; `systemctl --user status c1-bar c1-dock` shows whether they
run. A unit that failed is retried with the same command (`--collect` removes it). If a monitor
shows none while they run, `grep "was closed" "$log"`: the line "a surface on the top layers of a
client not granted them was closed" means the allow-list did not match (wrong unit name, or the
file is missing: redo step 1). If `status` shows a unit failed, read `journalctl --user -u
c1-bar`. The test units keep a `running` line in their record under `~/c1/run`, so five starts
in ten minutes put the test bar on its vendor layout; `rm -rf ~/c1/run` and its `mkdir` again
reset it. What is changed in the test goes to the real files: a pinned dock entry or the
high-contrast toggle stays after the run.

Ctrl+Alt+F1 returns to the graphical session, without its bar and dock until the `start` line
of step 6; Ctrl+Alt+F3 comes back to the compositor.

### 3. If the screen stays black

In this order, stopping at the first that works:

1. Super+Escape: takes the keyboard back from an exclusive surface and asks logind to lock the
   session. It frees a stuck keyboard, not a black output.
2. Ctrl+Alt+F1 (or F2): the compositor reserves Ctrl+Alt+F1 to F12 for the virtual terminals.
   The graphical session on F1 has no bar or dock: run the commands of item 3 from a console
   (Ctrl+Alt+F2) or over SSH.
3. From another machine over SSH (`ssh -t`, which `sudo` needs for its password), as the same
   user:
   ```
   systemctl --user stop c1-bar c1-dock
   pkill -TERM -f '^/[^ ]*athanor-sulphur --drm'
   sudo chvt 1
   systemctl --user start athanor-bar.service athanor-dock.service
   ```
   The compositor ends with an error and logs it when the session or the GPU is lost; that
   last line is the first thing to send back.
4. A frozen machine is a defect to report with the time it froze; restart it with the power
   button and keep the journal of the previous boot (`journalctl -b -1`).

### 4. The hour, and the laptop's extra checks

Use it as usual for an hour: open and close windows in the terminal, move the pointer over every
output, use the bar's menus and the dock. Note the time of anything odd.

Laptop only, after the hour, each noted with its time:

- Suspend: from the compositor's terminal, `systemctl suspend`; wake it with the power button.
  The outputs must draw again and the clients answer.
- Unplug an output (its cable), wait ten seconds, plug it in again. The windows that were on it
  move to the first output; plugging gives the output back.

### 5. What to send back

On the same machine, `since` being the local time written at the start:

```
since=$(cat ~/c1/log/start)       # written at the start, step 2
journalctl -b --since "$since" --no-pager > ~/c1/log/journal.txt
sudo dmesg --ctime | grep -iE 'drm|nvidia|NVRM|amdgpu|i915|xe |Xid' > ~/c1/log/dmesg-gpu.txt
tar -C ~/c1 -czf ~/c1/c1-task9-$(hostname).tar.gz log
```

Send `~/c1/c1-task9-<host>.tar.gz`: the compositor log (`~/c1/log/compositor-*.log`, which holds
the frame-time report every 10 seconds), `journal.txt` (the bar's and the dock's lines are under
`c1-bar.service` and `c1-dock.service`), `dmesg-gpu.txt`, and a few lines in your own words: the
machine, the times, what you saw.

### 6. Back to the graphical session

When the run ends, from the console (or over SSH with `ssh -t`), as the same user:

```
systemctl --user stop c1-bar c1-dock
pkill -TERM -f '^/[^ ]*athanor-sulphur --drm'
sudo chvt 1
systemctl --user start athanor-bar.service athanor-dock.service
```

The real bar and dock keep the crash record of their own runtime directory, which this run does
not touch. If the bar or the dock was started under `c1-bar` or `c1-dock` without the
`RUNTIME_DIRECTORY` above, the real record may count those starts and, after five in ten
minutes, put the real unit on the vendor layout; clear it before the `start` line with
`rm -f "$XDG_RUNTIME_DIR/athanor-bar/failures" "$XDG_RUNTIME_DIR/athanor-dock/failures"`.

### 7. How defects are recorded

The plan (task 9) puts every defect with its log lines into the results,
`docs/spikes/c1-own-compositor.md`: a session's defects in section 7.3, a row each with the
machine, what was seen and where its lines are in the session's archive (the compositor log, the
journal, `dmesg`, with the time); NVIDIA's defects also in section 8. The laptop's session is
recorded there; the desktop's rows wait for its session. Each defect also becomes an issue or goes
into the pull request that fixes it. A suspend or an unplug that resets the desktop is not a
defect of this work: it is #604.
