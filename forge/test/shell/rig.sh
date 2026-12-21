#!/usr/bin/env bash
# rig.sh - the one entry point of the shell test rig. Workflows call this and nothing
# else, so every gate runs the same way on a laptop and on the hosted runner.
#
#   rig.sh build-image      build the rig and build stages locally, layered on the published rig;
#                           with the build stage pinned (build-image.digest, a full reference), pull it instead
#   rig.sh build-image-ref  print the reference of the build stage that rig.sh runs: the pinned one, an explicit one or the local build
#   rig.sh build-inputs     print the hash of the build stage's inputs (build-inputs.sh), the label of the published stage
#   rig.sh publish-image    push the rig stage and print its digest (needs a registry login)
#   rig.sh publish-build-image  push the build stage and print its digest (needs a registry login)
#   rig.sh probe-sandbox    prove that bubblewrap, and with it glycin, works in the rig
#   rig.sh cosmic-comp-version   the rig runs the cosmic-comp the session ships: Athanor's build at the Version-Release of forge/specs/cosmic-comp (a build of the spec needs cosign on PATH, which verifies the builder)
#                           (when the published rig holds another, the spec is built as the forge builds it, in the signed builder or else in one built here from the checkout, never pushed, and later recipes run a rig with it installed)
#   rig.sh css-parse        GTK parse gate over the generated stylesheets
#   rig.sh cosmic-keys      every key COSMIC ships exists in our overlay
#   rig.sh cosmic-preview   capture COSMIC Settings' appearance page under the Calmo defaults
#   rig.sh build-greeter    release build of athanor-greeter-ui into <out>/bin
#   rig.sh build-layout     clippy, tests and release build of athanor-layout, the chooser and athanor-unit into <out>/bin
#   rig.sh build-compositor-client  clippy, tests and release build of cc-probe and cc-launch, into <out>/bin
#   rig.sh no-gtk           athanor-apps, the compositor client, athanor-style, athanor-dock, athanor-osd and athanor-switcher: no GTK crate in their tree, clippy and tests
#   rig.sh build-shelld     clippy, tests and release build of athanor-shelld into <out>/bin
#   rig.sh build-compositor clippy, tests and release build of athanor-sulphur into <out>/bin
#   rig.sh build-toolkit    clippy, tests and release build of athanor-sal's chooser, text field, test input method, layer surfaces, popups, test pointer, picture, solid layer, resident windows and gallery, and Settings' resident probe, into <out>/bin,
#                           with and without the gpu feature; the binaries carry it, so ATHANOR_SAL_RENDERER=gpu works
#   rig.sh compositor-globals   the globals athanor-sulphur offers, read by wayland-info under it, the privileged ones refused (run build-compositor first)
#   rig.sh compositor-soak  athanor-sulphur headless on Pixman, a GTK4 client and eglgears_wayland on llvmpipe, for RIG_SOAK seconds (600; run build-compositor first)
#   rig.sh seal-bin <name>...  record the sha256 of <out>/bin/<name> and the checked-out commit in <out>/bin/SEALED, for another job to consume
#   rig.sh verify-bin <name>...  refuse <out>/bin/<name> unless SEALED names this commit and the sha256 matches; the build recipes' stand-in
#   rig.sh build-bar        clippy, tests and release build of athanor-bar (and athanor-apps and athanor-controls) into <out>/bin, with the check that no GTK library is in its DT_NEEDED
#   rig.sh build-control-center   clippy, tests and release build of athanor-control-center (with athanor-services and the Sal pages of athanor-controls) into <out>/bin, with the check that no GTK library is in its DT_NEEDED
#   rig.sh build-settings   clippy, tests and release build of athanor-settings (and athanor-settings-core) into <out>/bin, with the DT_NEEDED check (no GTK)
#   rig.sh toolkit-gpu      the toolkit's GPU tests on llvmpipe; fails when no adapter is found or no test ran
#   rig.sh translations     verify.py translations (LN3) in the build stage, where msgfmt and xgettext >= 0.24 are required
#   rig.sh cargo <args>     any cargo command in the build stage (read-only checkout); passes ATHANOR_REQUIRE_QALC through;
#                           RIG_CARGO_MUTANTS=<path> mounts that cargo-mutants binary (scripts/ci/mutants.sh)
#   rig.sh build-dock       clippy, tests and release build of athanor-dock (and athanor-apps) into <out>/bin, with the DT_NEEDED check (no GTK)
#   rig.sh build-launcher   clippy, tests (qalc required) and release build of athanor-launcher and athanor-preview-render into <out>/bin, with the DT_NEEDED check (no GTK)
#   rig.sh build-library    clippy, tests and release build of athanor-library into <out>/bin, with the DT_NEEDED check (no GTK)
#   rig.sh dock-roundtrip   the dock's surface off screen and back, three times, under cosmic-comp (BR7)
#   rig.sh shelld-e2e       athanor-shelld on a session bus: names, notifications, refusal of the private interface, tray watcher, memory
#   rig.sh bar-e2e          athanor-bar in a scene: READY, live layout, mandatory keys, running windows, the favourites import and pinning, the power menu against a fake logind, memory
#   rig.sh bar-modules-e2e  athanor-bar's network, Bluetooth, audio and battery modules against dbusmock, PipeWire and an MPRIS player; memory with every module loaded
#   rig.sh dock-e2e         athanor-dock in a scene: READY, openers, running windows, pinning, the favourites followed live, the knob and presets live, memory
#   rig.sh notifications-e2e  athanor-bar against a fake of athanor-shelld's private interface: popups, list, actions, do not disturb, hostile input, restart, memory
#   rig.sh shield-e2e       athanor-bar's trust shield against trust_state.py's files and a fake os.athanor.Update1: seal, sheet, Restart to update, Go back, refusals, hostile strings
#   rig.sh tray-e2e         athanor-bar as the tray host of athanor-shelld (run build-shelld first): items, dbusmenu menu, activation, the refused List, the watcher's restart, memory;
#                           RIG_COMPOSITOR=athanor runs it under athanor-sulphur, the bar as its unit (run build-compositor first)
#   rig.sh bar-idle         athanor-bar and athanor-dock on two outputs of athanor-sulphur, at rest and with a window retitled once a second: in each report the bar shows at most one interval between commits, the dock none, and both name a node with the window's title (#1765, #2034; run build-compositor and build-dock first)
#   rig.sh compositor-e2e   the compositor client against cosmic-comp, and against sway without the COSMIC globals
#                           RIG_COMPOSITOR=athanor runs it against athanor-sulphur, the probe as its unit, and checks that a client run as athanor-lock's line keeps the session lock only when it turns non-dumpable after connecting (D42; run build-compositor first)
#   rig.sh greeter-preview  one capture of the greeter per variant, for the eye
#   rig.sh bar-preview      one capture of the bar per factory layout, for the eye
#   rig.sh atspi <greeter|greeter-sessions|chooser|bar|bar-<popover>|bar-modules|dock|launcher|library|switcher|control-center|settings-<page>|toolkit-chooser|gallery>   every interactive widget has a role and a name
#   rig.sh atspi <greeter|greeter-sessions|chooser|bar|bar-<popover>|dock|launcher|library|switcher|control-center> it   the same in Italian, with the shipped catalog
#                           (library: RIG_COMPOSITOR=athanor only, after build-library and build-compositor; switcher: nested under athanor-sulphur, after build-switcher, build-compositor and build-compositor-client)
#                           greeter-sessions: the greeter with the own compositor's session script installed, so with its session menu (doc_session.md SN14)
#                           ATHANOR_GREETER_BIN runs another greeter in `atspi greeter[-sessions]` and `orca greeter[-sessions]`
#   rig.sh atspi <bar|bar-<popover>|bar-modules|dock|launcher|control-center> --matrix   AX17: the walk in light, dark and both high-contrast
#                           appearances at text scales 1.0, 1.25 and 1.5 (twelve runs), stopping at the first
#                           problem with the variant's name; extents, password text and ring contrast included
#                           bar: RIG_COMPOSITOR=athanor runs it under athanor-sulphur, as its unit (run build-compositor first)
#   rig.sh atspi gallery [it]   each page's tree holds all of golden/atspi's, the GTK twin's; ATHANOR_GALLERY_BIN runs another gallery
#                           chooser: the transcript must hold all of golden/atspi's; ATHANOR_CHOOSER_BIN runs another chooser
#   rig.sh orca <chooser|dock|gallery|bar|bar-<popover>|launcher|library|switcher|greeter|greeter-sessions|control-center> [it]   Orca's speech for a scripted walk holds the GTK surface's (OS8; RIG_COMPOSITOR=athanor runs it under athanor-sulphur)
#   RIG_COMPOSITOR=athanor rig.sh orca lock [it]   the locked screen's speech holds its names, the switched layout and the menu's rows, and no password character (orca_lock.py), and the recorded transcript's
#                           gallery: one walk per page, ATHANOR_GALLERY_BIN runs another gallery
#                           control-center: the panel's walk, then one walk per detail page, against system_fixtures.py
#   rig.sh measure-chooser  stripped size, start-up time to the first frame and memory after a minute of the GTK chooser and of the toolkit's with each renderer, and the toolkit's lines (T1 task 7; run build-layout and build-toolkit first)
#   rig.sh measure-dock     stripped size, start-up time to the first frame, memory after a minute and CPU while hidden of the dock (dock plan task 8; run build-dock and build-compositor first)
#   rig.sh input-method     athanor-sal's text field takes a preedit and a commit from a test input method (run build-toolkit first)
#                           RIG_COMPOSITOR=athanor runs it under athanor-sulphur, the input method as its rig unit (run build-compositor first)
#   rig.sh toolkit-clipboard   athanor-sal's text field copies, cuts and pastes through wl-clipboard, with its keys and its context menu, under cosmic-comp, never athanor-sulphur (run build-toolkit first; needs a rig image with wl-clipboard)
#   rig.sh toolkit-layer    athanor-sal's layer surfaces under headless sway: one per output as outputs are added, removed, added again and scaled to 1.5 (run build-toolkit first)
#   rig.sh toolkit-lock     athanor-sal's session lock under headless sway: one lock surface per output as outputs are added, removed, added again and scaled to 1.5, and unlock_and_destroy before the surfaces go (LP18; run build-toolkit first)
#   rig.sh toolkit-motion   athanor-sal's layer surface moves in, out and in with reduced motion on its frame callbacks under headless sway, each motion settling in its time (Sal's S3; run build-toolkit first)
#   rig.sh toolkit-picture  athanor-sal's picture on a full-size background layer surface under headless sway: the output's size at each mode and scale, on each output (SD6; run build-toolkit first)
#   rig.sh toolkit-solid    athanor-sal's solid-colour layer surface under athanor-sulphur: one single-pixel buffer per output scaled to the output, the client's peak memory on two 3840x2160 outputs within 8 MiB of one 1280x800 output, and each surface destroyed in order once Shell::close closes it and, under headless sway, once its output is unplugged (toolkit_solid_check.py; run build-compositor and build-toolkit first)
#   rig.sh toolkit-space    athanor-sal activates at Space's release, once while held, from wtype's keyboard, read on the accessibility bus (#1578; run build-toolkit first)
#   rig.sh toolkit-foreign  athanor-sal's xdg-foreign under athanor-sulphur: a window's handle exported, a dialog of another client on it takes the keyboard as its child where one on an unknown handle does not, stays open when the parent closes, and a handle of 257 bytes is refused (SL9; run build-compositor and build-toolkit first)
#   rig.sh toolkit-a11y     athanor-sal's root roles, radios, announcements and a surface out of the AT-SPI tree, read on the accessibility bus (Sal's S2; run build-toolkit first)
#   rig.sh toolkit-popup    athanor-sal's tooltip and menu popups of a layer surface under headless sway: placement, grab, dismissal, keys and activation; under athanor-sulphur, the grab of a menu whose items change (run build-compositor and build-toolkit first)
#   rig.sh toolkit-window   athanor-sal's windows opened and closed at run time under headless sway, and a run that outlives its last window; by default a window's close ends the run; an open window raised with an xdg-activation token; Settings' window closed and opened again in its process (SL1, SL2; run build-toolkit first)
#   rig.sh launcher-e2e     athanor-launcher in seven scenes, confined: READY, calculator, toggle, show time, memory, frozen provider, hostile names, no localsearch, accessible tree, a command and a refused one;
#                           RIG_COMPOSITOR=athanor runs them under athanor-sulphur, the launcher as its unit (run build-compositor first)
#   rig.sh launcher-window-preview   the window row's preview carries the window's thumbnail (RIG_COMPOSITOR=athanor: as launcher-e2e)
#   rig.sh chooser-e2e      press a preset in the chooser and wait until the bar and the dock draw it (run build-bar and build-dock first)
#   rig.sh surface <greeter|layout (run build-bar and build-dock first)|chooser|bar|bar-power|bar-input|bar-calendar|bar-accessibility|bar-tiling|bar-popups|bar-notifications|bar-tray|bar-network|bar-bluetooth|bar-audio|bar-battery|bar-shield|dock|launcher (run build-launcher first)|library (run build-library and build-compositor first)|control-center|control-center-network|control-center-bluetooth|control-center-audio|control-center-battery (run build-control-center first)|settings-<page> (a page of cases.py's SETTINGS_PAGES; run build-settings and build-compositor first)|toolkit-chooser (run build-compositor and build-toolkit first)|toolkit-gallery (the same)|gtk-gallery|lock (run build-lock and build-compositor first; its lock-menu cases too)>  capture every case of a surface and compare with the goldens
#   rig.sh update-goldens <name>   replace the goldens with a fresh capture, deliberately
#   rig.sh golden-report [surface...]   RIG_COMPOSITOR=athanor only: every case of the surfaces (all but the toolkit's, and the layout cases) under
#                           athanor-sulphur against cosmic-comp's goldens, into <out>/golden-report.md with each difference's cause and issue;
#                           fails on a difference without an explanation in golden/athanor-differences.toml, and on an explanation without a difference
#   rig.sh build-lock       clippy, tests and release build of athanor-lock into <out>/bin
#   rig.sh build-switcher   clippy, tests and release build of athanor-switcher into <out>/bin
#   rig.sh switcher-e2e     athanor-switcher under athanor-sulphur as its unit, called with gdbus: quick presses activate by the order of use, 100 openings make and destroy their layer surface without a protocol error, and a call is refused while a fake logind reports the session locked or before it answers; then nested in sway, Alt+Tab and Alt+Shift+Tab pressed on sway's keyboard call it through athanor-sulphur's bindings (switcher_e2e.py; run build-switcher, build-compositor and build-compositor-client first)
#   rig.sh build-overview   clippy, tests and release build of athanor-overview into <out>/bin
#   rig.sh overview-e2e     athanor-overview under athanor-sulphur as its unit, called with gdbus: it owns its name and binds the workspace manager without a protocol error, every call is refused before a fake logind answers and while it reports the session locked, and answered otherwise, opening its layer surfaces and the hot corner; a second instance exits non-zero; as a unit with no line of the allow-list it keeps its name and refuses every call naming the missing globals; no libvulkan is mapped (overview_e2e.py; run build-overview and build-compositor first)
#   rig.sh build-polkit-agent   clippy, tests and release build of athanor-polkit-agent into <out>/bin
#   rig.sh polkit-agent-e2e athanor-polkit-agent under athanor-sulphur as its unit, against a fake logind, polkitd and polkit helper at their real paths: READY=1 after polkitd accepts the registration, no same-uid attach, a wrong then a right password typed through wtype, Escape answered Cancelled, and the overlay layer refused to the binary run from another unit (polkit_agent_e2e.py; run build-polkit-agent and build-compositor first)
#   rig.sh lock-e2e         athanor-lock under athanor-sulphur on two outputs, as its unit, against a fake logind at the real system bus: Lock, a lock surface per output, LockedHint, no same-uid attach to the running lock (#1558), a relock after kill -9, and unlock_and_destroy on logind's Unlock; then nested in sway, whose keys it reads as physical, PAM's text for a wrong password and unlock_and_destroy for the right one, with the status's privacy against NetworkManager and UPower mocks, Super+Alt+A's menu, and the layout switched from the chip and by Super+Space and restored at unlock (lock_e2e.py; run build-lock, build-compositor and build-compositor-client first); `rig.sh lock-timing` runs its headless scene alone for RIG_LOCK_TIMING (20) cycles of Lock and Unlock, each after a write to a key the lock never reads or, with RIG_LOCK_TIMING_CHANGE=1, after a change of the variant, timed from logind's Lock to locked, the 95th percentile in <out>/lock-timing-timing.txt (LP14, amended 2026-12-12); `rig.sh lock-memory` runs it on two 3840x2160 outputs at scale 1.0 and 2.0 for RIG_LOCK_MEMORY (20) cycles in each variant and writes the lock's PSS and its cgroup's memory.current at rest and locked, and the cgroup's memory.peak and memory.stat, to <out>/lock-memory-<scale>-memory.json (spike L5, LP15)
#                           (run build-greeter, build-layout, build-bar, build-dock, build-launcher, build-shelld and build-compositor first)
#
# RIG_COMPOSITOR=athanor runs a scene under athanor-sulphur on its headless backend, with
# RIG_HEADLESS_OUTPUTS (default 1) outputs side by side in each capture; `surface layout` sets
# it from RIG_LAYOUT_OUTPUTS. RIG_STABLE applies under both compositors. Under it every capture
# client runs as its unit (bar_session.py --unit, in-unit.sh), for the compositor's allow-list.
#
# ATHANOR_RIG_SCCACHE=<absolute directory> caches the rustc calls of every cargo run in the build
# stage there through sccache, bounded by ATHANOR_RIG_SCCACHE_SIZE (20G), so a new worktree
# compiles only what changed. It turns incremental compilation off, which sccache cannot cache.
# Unset, cargo runs without a wrapper. Nothing built here ships: the RPMs build in the forge.
# Build scripts and proc macros run with the directory writable, and binaries of this rig reach
# development machines (scripts/devvm/*-acceptance.sh, scripts/shell-bench/deploy.py), so a
# directory serves one trust level: never point a build of an untrusted branch at the directory
# of trusted ones. Concurrent runs on one directory each start their own sccache server, which
# counts and evicts on its own, so together they can exceed the bound while they run.
set -euo pipefail
# in_rig's RIG_PTRACE comes from a recipe's own prefix alone, never from the caller's environment.
unset RIG_PTRACE

root=$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)
rig=$root/forge/test/shell
out=${ATHANOR_RIG_OUT:-$root/.scratch/shell-rig}
# The greeter the atspi and orca scenes run, as a path inside the rig. Its file name is the
# application's name on the accessibility bus, which the scenes look for.
greeter_bin=${ATHANOR_GREETER_BIN:-/out/bin/athanor-greeter-ui}
if [ "${greeter_bin##*/}" != athanor-greeter-ui ]; then
    echo "rig.sh: ATHANOR_GREETER_BIN must end in athanor-greeter-ui, not '$greeter_bin'" >&2
    exit 2
fi
registry=${ATHANOR_REGISTRY:-ghcr.io/ars-regia}
registry=${registry,,} # OCI references are lowercase; an owner such as "Ars-Regia" is not
local_image=localhost/athanor-shell-rig
build_label=org.athanor.rig.build-inputs

# The image: an explicit one, else the published one pinned by digest, else the local build.
pinned_rig_image() {
    if [ -n "${ATHANOR_RIG_IMAGE:-}" ]; then
        echo "$ATHANOR_RIG_IMAGE"
    elif [ -s "$rig/rig-image.digest" ]; then
        echo "$registry/athanor-shell-rig@$(cat "$rig/rig-image.digest")"
    else
        echo "$local_image:rig"
    fi
}

# The Version-Release of forge/specs/cosmic-comp, or nothing (spec_nevr.awk).
cosmic_comp_nevr() {
    awk -f "$rig/spec_nevr.awk" "$root/forge/specs/cosmic-comp/cosmic-comp.spec"
}

# The rig the recipes run: the image `rig.sh cosmic-comp-version` derived from the pinned rig
# with forge/specs/cosmic-comp's own build installed, while it is derived from that same rig and
# the spec still names the build it holds and the image is still here; else the pinned rig.
# $spec_rig holds "<pinned rig's image id> <Version-Release> <image id>": the id, not the name,
# so a rig rebuilt under the same name (build-image) leaves the derived rig unused.
spec_rig=$out/cosmic-comp-spec/rig
rig_image() {
    local base derived_from nevr id
    base=$(pinned_rig_image)
    if [ -s "$spec_rig" ] && read -r derived_from nevr id < "$spec_rig" &&
        [ "$nevr" = "$(cosmic_comp_nevr)" ] && podman image exists "$id" &&
        podman image exists "$base" && [ "$(image_id "$base")" = "$derived_from" ]; then
        echo "$id"
    else
        echo "$base"
    fi
}

# The id of a local image, without its sha256: prefix.
image_id() {
    local id
    id=$(podman image inspect --format '{{.Id}}' "$1")
    echo "${id#sha256:}"
}

# Builds the builder of this checkout into the archive $1 with builder_image.sh, loads it into the
# local podman and leaves its image ID in $builder. The ID is the digest of the config file the
# archive's manifest.json names, which is what podman takes for the ID of a docker archive; it is
# read from the archive before the load, and the load must leave an image of that ID, so another
# load that moves the local tag meanwhile cannot change which builder the spec builds in. Nothing
# is retagged.
load_local_builder() {
    local archive=$1 manifest config
    bash "$root/forge/scripts/builder_image.sh" build "$archive" || return $?
    manifest=$(tar -xOf "$archive" manifest.json) || return $?
    config=$(jq -er '.[0].Config' <<< "$manifest") || return $?
    builder=$(tar -xOf "$archive" "$config" | sha256sum | cut -d' ' -f1) || return $?
    bash "$root/forge/scripts/builder_image.sh" resolve "$archive" > /dev/null || return $?
    if ! podman image inspect --format '{{.Id}}' "$builder" > /dev/null; then
        echo "rig.sh: the load left no image of ID $builder, the config digest of the builder archive" >&2
        return 1
    fi
}

# Builds forge/specs/cosmic-comp the way the forge does and derives from the pinned rig an image
# with that RPM installed, recorded in $spec_rig: build_spec_rig <pinned rig> <Version-Release>.
# run_spec_build.sh is the DAG's and Spec Build Check's path: the sources checked against
# SOURCES/sources.sha256, rpmbuild without network, sccache in a volume removed at the end, so
# no cache is restored or kept (doc_pipeline.md, PL10). The builder is this checkout's, by its
# content hash, as Spec Build Check takes it, never latest: the published one when a trusted run
# of call-build-builder.yml signed it, else the one forge/scripts/builder_image.sh builds from this
# checkout (doc_build_system.md, section 5). That one is unsigned (the exception to PL12 of
# doc_pipeline.md, for this recipe), loaded into the local podman only, under the archive's own
# local tag and run by its image ID, never pushed, signed or cached under its hash, and used for
# the RPM installed in the test rig. The RPM is a
# pull-request test artifact: it stays in forge/RPMS and the local image, and nothing pushes it.
build_spec_rig() {
    local base=$1 want=$2 idemp builder rpm ctx id archive status
    # retry.sh, as Spec Build Check asks: a transient registry error is asked again, one that
    # outlasts the attempts fails the recipe. A failed attempt prints nothing on stdout.
    idemp=$(cd "$root/forge" && bash scripts/retry.sh bash scripts/check_idempotency.sh --package builder \
        --registry "${registry%%/*}" --owner "${registry#*/}" --image-name athanor-builder)
    # The digest check_idempotency.sh verified, never the tag again: the tag can move after it.
    builder=$(sed -n 's/^IMAGE=//p' <<< "$idemp")
    if grep -qx 'CACHE_HIT=true' <<< "$idemp" && [ -n "$builder" ]; then
        bash "$root/forge/scripts/retry.sh" podman pull -q "$builder" > /dev/null
    else
        # No signed builder for this checkout's inputs: build it here, for this test only.
        if ! command -v nix > /dev/null; then
            echo "rig.sh: the builder of this checkout (content hash $(sed -n 's/^CONTENT_HASH=//p' <<< "$idemp") in $registry) is not published, or not signed by a trusted run of call-build-builder.yml," \
                "and nix, which builds it here, is not on PATH: install nix, or land the change to the builder's inputs (flake.nix, flake.lock, forge/builder) first" >&2
            exit 1
        fi
        echo "rig.sh: no signed builder for this checkout: building it with builder_image.sh, unsigned, for this test only" >&2
        # Outside $out/cosmic-comp-spec, which is the build context of the derived image.
        mkdir -p "$out/builder-local"
        archive=$out/builder-local/athanor-builder.tar.gz
        # A run killed outright leaves the archive read-only, as the nix store copies it.
        rm -f "$archive"
        # The archive goes on every way out of this step, a signal included (bash runs the trap
        # once the foreground nix build or podman load returns); the errors of the build and the
        # load stay on stderr, and so does their exit status.
        trap 'rm -f "$archive"; exit 130' INT
        trap 'rm -f "$archive"; exit 143' TERM
        status=0
        load_local_builder "$archive" || status=$?
        rm -f "$archive"
        trap - INT TERM
        if [ "$status" -ne 0 ]; then
            echo "rig.sh: the builder of this checkout could not be built or loaded" >&2
            exit "$status"
        fi
    fi
    rpm=$root/forge/RPMS/cosmic-comp-$want.x86_64.rpm
    rm -f "$rpm"
    bash "$root/forge/scripts/run_spec_build.sh" "$builder" specs/cosmic-comp
    if [ ! -f "$rpm" ]; then
        echo "rig.sh: the build of forge/specs/cosmic-comp produced no ${rpm##*/}" >&2
        exit 1
    fi
    ctx=$out/cosmic-comp-spec
    mkdir -p "$ctx"
    cp "$rpm" "$ctx/cosmic-comp.rpm"
    # rpm -U, not dnf: no repository is read, and a requirement the rig lacks fails the install.
    # --oldpackage: a spec may also name an older build than the rig's. A bind mount, so the RPM
    # itself stays out of the image's layers. --nosignature: the RPM was built a few lines above,
    # in this run, and the forge signs only what it publishes; from Fedora 45, rpm 6 refuses an
    # unsigned package by default (%_pkgverify_level all). Its digests are still checked.
    printf '%s\n' "FROM $base" \
        'RUN --mount=type=bind,source=cosmic-comp.rpm,target=/tmp/cosmic-comp.rpm rpm -U --oldpackage --nosignature /tmp/cosmic-comp.rpm' \
        > "$ctx/Containerfile"
    podman build --network=none --pull=never --iidfile "$ctx/iid" -t "$local_image:cosmic-comp-spec" \
        -f "$ctx/Containerfile" "$ctx"
    id=$(cat "$ctx/iid")
    echo "$(image_id "$base") $want ${id#sha256:}" > "$spec_rig"
}

# The build stage, where cargo runs: an explicit one, else the published one pinned by digest,
# else the local build. Pinned, no recipe resolves packages against the Fedora mirrors.
build_image() {
    if [ -n "${ATHANOR_RIG_BUILD_IMAGE:-}" ]; then
        echo "$ATHANOR_RIG_BUILD_IMAGE"
    elif [ -e "$rig/build-image.digest" ]; then
        # An empty pin is a mistake, not a request for a local build.
        [ -s "$rig/build-image.digest" ] || { echo "rig.sh: $rig/build-image.digest is empty" >&2; exit 2; }
        cat "$rig/build-image.digest" # the full reference that was pushed, see publish-build-image
    else
        echo "$local_image:build"
    fi
}

# The podman options of the compiler cache, empty unless ATHANOR_RIG_SCCACHE asks for it; the
# recipes that run cargo set them up before they start. A relative path would reach podman as the
# name of a volume, so it is refused, and a build stage without sccache would fail every rustc
# call with an error that does not name the cache, so it is refused before cargo starts.
cargo_cache=()
cargo_cache_setup() {
    if [ -z "${ATHANOR_RIG_SCCACHE:-}" ]; then
        return 0
    fi
    case $ATHANOR_RIG_SCCACHE in
    /*) ;;
    *)
        echo "rig.sh: ATHANOR_RIG_SCCACHE must be an absolute path, not '$ATHANOR_RIG_SCCACHE'" >&2
        exit 2
        ;;
    esac
    local image
    image=$(build_image)
    if ! podman run --rm --network=none "$image" sh -c 'command -v sccache > /dev/null'; then
        echo "rig.sh: ATHANOR_RIG_SCCACHE is set, but the build stage $image has no sccache;" \
            "publish the stage (publish-rig-build-image.yml) and commit its pin, or unset the variable" >&2
        exit 2
    fi
    mkdir -p "$ATHANOR_RIG_SCCACHE"
    cargo_cache=(-v "$ATHANOR_RIG_SCCACHE:/sccache" -e RUSTC_WRAPPER=sccache -e SCCACHE_DIR=/sccache
        -e "SCCACHE_CACHE_SIZE=${ATHANOR_RIG_SCCACHE_SIZE:-20G}" -e CARGO_INCREMENTAL=0)
}

# The base of the fixtures' layer: the published rig when there is one (see the Containerfile),
# and the registry of the forge's tier 2 repository, where the rig's cosmic-comp comes from.
rig_base=(--build-arg "FORGE_REGISTRY=$registry")
if [ -s "$rig/rig-image.digest" ]; then
    rig_base+=(--build-arg "RIG_BASE=$registry/athanor-shell-rig@$(cat "$rig/rig-image.digest")")
fi

# label=disable: under SELinux's container_t bubblewrap cannot mount devpts, glycin's
# loaders die, and GTK draws every SVG icon blank without reporting anything.
# RIG_OUTPUTS=2 runs only in the throwaway guest of kvm/guest.sh, as root: scene.sh drives
# the vkms card on cosmic-comp's KMS backend, which needs the DRM devices and the udev database.
# RIG_COMPOSITOR=athanor reaches scene.sh, which runs athanor-sulphur headless in place of
# cosmic-comp (session.sh) on RIG_HEADLESS_OUTPUTS outputs, and runs the container in systemd
# mode, whose cgroup tree is writable: bar_session.py --unit and in-unit.sh put a client in its
# unit's cgroup there, for the compositor's allow-list (OS4). A recipe that always runs under
# athanor-sulphur sets RIG_COMPOSITOR for in_rig itself (RIG_COMPOSITOR=athanor in_rig ...),
# never in the container's command alone: there scene.sh would start athanor-sulphur in a
# container without systemd mode, and in-unit.sh could not make grim's cgroup (#971).
# ATHANOR_SAL_RENDERER reaches athanor-sal's clients: cpu (the default) or gpu, which
# draws through wgpu on the rig's llvmpipe, as the rig has no render node.
# RIG_PTRACE=1 gives the container CAP_SYS_PTRACE, so the rig reads the smaps_rollup of a
# non-dumpable client (D42), and athanor-sulphur the greeter's identity ($greeter_ptrace); only
# lock-memory's prefix and the greeter's scenes under athanor-sulphur set it (rig.sh unsets it at
# its start), and no scene that checks a refused attach.
in_rig() { # in_rig <image> <command...>
    local image=$1 opts=()
    shift
    if [ "${RIG_OUTPUTS:-1}" = 2 ]; then
        opts=(--device /dev/dri -v /run/udev:/run/udev:ro -e RIG_OUTPUTS)
    fi
    if [ -n "${RIG_COMPOSITOR:-}" ]; then
        opts+=(-e RIG_COMPOSITOR)
        if [ -n "${RIG_HEADLESS_OUTPUTS:-}" ]; then
            opts+=(-e RIG_HEADLESS_OUTPUTS)
        fi
    fi
    if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
        opts+=(--systemd=always)
    fi
    if [ -n "${ATHANOR_SAL_RENDERER:-}" ]; then
        opts+=(-e ATHANOR_SAL_RENDERER)
    fi
    if [ "${RIG_PTRACE:-0}" = 1 ]; then
        opts+=(--cap-add SYS_PTRACE)
    fi
    mkdir -p "$out"
    podman run --rm --memory 6g --security-opt label=disable "${opts[@]}" \
        -v "$root:/repo:ro" -v "$out:/out" "$image" "$@"
}

# The seal icons ship inside the athanor-calmo RPM, laid out under
# /usr/share/icons/hicolor/scalable/status the way its %install does; the rig has no
# such package, so the overlay reproduces that one directory, not the whole RPM.
# The greeter captures hand the overlay to scene.sh as RIG_DATA_OVERLAY=/out/greeter-icons.
# The bar's runs see both the COSMIC theme overlay and the seal icons of its shield.
bar_overlay=/repo/system/athanor-style/calmo/generated/cosmic:/out/greeter-icons
stage_greeter_icons() {
    mkdir -p "$out/greeter-icons/icons/hicolor/scalable/status"
    install -m 0644 "$root"/system/athanor-style/calmo/generated/icons/*.svg \
        "$out/greeter-icons/icons/hicolor/scalable/status/"
}

# The greeter lists the accounts NSS returns (doc_lock_and_prompts.md, LP19), and the rig
# image has none in the human range: each greeter run first adds `rig`, uid 1000, to the
# container's /etc/passwd, so the default card is Rig's. The polkit agent's scenes use it too.
with_account=(bash -c 'echo "rig:x:1000:1000:Rig:/home/rig:/bin/bash" >> /etc/passwd && exec "$@"' with-account)
# The greeter's scenes also install the hearth stage_hearth made where the greeter reads it
# (HEARTH_DIR); only they call stage_hearth, so only they install it.
with_greeter=(bash -c 'echo "rig:x:1000:1000:Rig:/home/rig:/bin/bash" >> /etc/passwd &&
    install -D -m 0644 -t /usr/share/backgrounds/athanor /out/hearth/hearth-light.png /out/hearth/hearth-dark.png &&
    exec "$@"' with-greeter)
# The greeter offers its session menu only where the own compositor's session script is
# installed (doc_session.md SN14), which the rig image is not: the greeter-sessions scenes add,
# besides the account, an empty /usr/bin/athanor-sulphur-session to the container, which the
# greeter tests by its presence alone.
with_sessions=(bash -c 'echo "rig:x:1000:1000:Rig:/home/rig:/bin/bash" >> /etc/passwd &&
    install -D -m 0644 -t /usr/share/backgrounds/athanor /out/hearth/hearth-light.png /out/hearth/hearth-dark.png &&
    install -m 0755 /dev/null /usr/bin/athanor-sulphur-session && exec "$@"' with-sessions)
# The greeter draws the hearth under its card, the picture athanor-calmo's %build makes and installs
# in /usr/share/backgrounds/athanor; the rig has no such package, so each greeter scene makes the
# two pictures the same way into /out/hearth, which with_greeter and with_sessions install.
stage_hearth() {
    in_rig "$(rig_image)" bash -c 'set -euo pipefail
        mkdir -p /out/hearth
        for scheme in light dark; do
            python3 -B /repo/system/athanor-style/calmo/generate.py wallpaper "$scheme" 3840 2160 "/out/hearth/hearth-$scheme.png"
        done'
}
# The lock names the account it runs as, root in the container, from its GECOS field (LP6): each
# lock run first gives root a person's name, with its comma-separated fields after it.
lock_account=(bash -c 'sed -i "s/^root:x:0:0:[^:]*:/root:x:0:0:Ada Lovelace,,,:/" /etc/passwd && exec "$@"' lock-account)

# Under athanor-sulphur a client runs as its unit (OS4): the flag of bar_session.py, and
# unit_words <binary> [args...], which sets UNIT_CMD to the command that runs a binary the scene
# starts itself.
session_unit=()
if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
    session_unit=(--unit)
fi
# The greeter turns non-dumpable before it connects (athanor-greeter-ui's sandbox.rs). In the image
# athanor-sulphur reads its identity as the owner of bubblewrap's user namespace (doc_own_stack.md
# decision 41, G2(a)); the rig runs it without bubblewrap, so its scenes take RIG_PTRACE under
# athanor-sulphur only, never under cosmic-comp, which reads no identity.
greeter_ptrace=0
if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
    greeter_ptrace=1
fi
unit_words() {
    UNIT_CMD=("$@")
    if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
        UNIT_CMD=(/repo/forge/test/shell/in-unit.sh "${1##*/}.service" "$@")
    fi
}

# Each capture_<surface> runs every case of its surface and appends the tags to $tags.
capture_greeter() {
    # Test-only catalogs: German for length, the pseudo-language for right-to-left.
    in_rig "$(rig_image)" bash -c '
        set -euo pipefail
        mkdir -p /out/locale
        msgfmt --check -o /out/locale/de.mo /repo/forge/test/shell/locale/de.po
        python3 /repo/forge/test/shell/locale/make_pseudo_rtl.py \
            /repo/forge/specs/athanor-greeter-ui/athanor-greeter-ui-1.0.0/po/athanor-greeter-ui.pot /out/pseudo-rtl.po
        msgfmt -o /out/locale/rtl.mo /out/pseudo-rtl.po'
    stage_greeter_icons
    stage_hearth
    # The password field's caret blinks, so a capture shows it or not by the moment it is taken
    # (#955): the seed holds GTK's cursor-blink off, and the caret stays steady in every case.
    mkdir -p "$out/seed-greeter"
    echo "org.gnome.desktop.interface cursor-blink false" > "$out/seed-greeter.gsettings"
    while IFS=$'\t' read -r tag variant scale locale catalog; do
        tags+=("$tag")
        override=()
        if [ "$catalog" != - ]; then
            override=(ATHANOR_I18N_CATALOG="/out/locale/$catalog")
        fi
        RIG_PTRACE=$greeter_ptrace in_rig "$(rig_image)" "${with_greeter[@]}" env ATHANOR_GREETER_VARIANT="$variant" RIG_LOCALE="$locale" \
            RIG_DATA_OVERLAY=/out/greeter-icons RIG_CONFIG_SEED=/out/seed-greeter "${override[@]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1920 1080 "$scale" "$tag" -- \
            python3 /repo/forge/test/shell/bar_session.py --client athanor-greeter-ui "${session_unit[@]}"
    done < <(python3 -B "$rig/cases.py" greeter)
}

# The seed of a layout case: the user document, as a user who picked it would have it.
seed_layout() { # seed_layout <dir> <preset> <panel> <dock or ->
    mkdir -p "$1/athanor/bar"
    {
        printf 'schema = 1\n\n[output."*"]\npreset = "%s"\npanel = "%s"\n' "$2" "$3"
        if [ "$4" != - ]; then printf 'dock = "%s"\n' "$4"; fi
    } > "$1/athanor/bar/layout.toml"
}

# The seed of a bar case: the layout document, two keyboard layouts so the input source
# shows, one favourite the rig has installed, and COSMIC's mode (SH5).
seed_scheme() { # seed_scheme <dir> <light|dark>: COSMIC's mode, for cosmic-comp, and the
    # GNOME colour scheme, which the shell reads (doc_visual_language.md, VL4); scene.sh sets
    # the second from <dir>.gsettings
    mkdir -p "$1/cosmic/com.system76.CosmicTheme.Mode/v1"
    if [ "$2" = dark ]; then printf true; else printf false; fi \
        > "$1/cosmic/com.system76.CosmicTheme.Mode/v1/is_dark"
    if [ "$2" = dark ]; then
        echo "org.gnome.desktop.interface color-scheme prefer-dark"
    else
        echo "org.gnome.desktop.interface color-scheme default"
    fi > "$1.gsettings"
    # Pins the 24-hour clock the scenes' goldens show: en_US and ar_EG would otherwise
    # switch to 12 hours by locale.
    echo "org.gnome.desktop.interface clock-format 24h" >> "$1.gsettings"
}

variant_env=()
atspi_variant() { # atspi_variant <seed dir> [ring]: the appearance and text scale of RIG_ATSPI_VARIANT
    # (<light|dark|hc-light|hc-dark>@<scale>), set on a seed after seed_bar, as the user's
    # choice would be; the keys the shell reads (athanor-style appearance.rs) and GTK's scale
    if [ -z "${RIG_ATSPI_VARIANT:-}" ]; then return 0; fi
    local appearance=${RIG_ATSPI_VARIANT%@*} scale=${RIG_ATSPI_VARIANT#*@} mode=light contrast=false
    case $appearance in
    light) ;;
    dark) mode=dark ;;
    hc-light) contrast=true ;;
    hc-dark) mode=dark contrast=true ;;
    *) echo "RIG_ATSPI_VARIANT: unknown appearance '$appearance'" >&2; exit 2 ;;
    esac
    seed_scheme "$1" "$mode"
    {
        echo "org.gnome.desktop.a11y.interface high-contrast $contrast"
        echo "org.gnome.desktop.interface text-scaling-factor $scale"
    } >> "$1.gsettings"
    # The ring is asked for only where the scene gives a control the focus (AX8)
    variant_env=()
    if [ "${2:-}" = ring ]; then variant_env=(ATSPI_RING=1); fi
    if [ "$contrast" = true ]; then variant_env+=(ATSPI_HIGH_CONTRAST=1); fi
}

# Two keyboard layouts, us and it, so the input source shows: keyboard.toml of the preference
# store for athanor-sulphur (ADR-0150 P2), and cosmic-comp's own record for cosmic-comp, which
# reads no other.
seed_keyboard() { # seed_keyboard <configuration dir>
    mkdir -p "$1/athanor/sulphur/keyboard" "$1/cosmic/com.system76.CosmicComp/v1"
    printf 'schema = 1\nmodel = "pc105"\nlayout = "us,it"\nvariant = ","\nrepeat_delay = 600\nrepeat_rate = 25\n' \
        > "$1/athanor/sulphur/keyboard/keyboard.toml"
    printf '(rules: "", model: "pc105", layout: "us,it", variant: ",", options: None, repeat_delay: 600, repeat_rate: 25)' \
        > "$1/cosmic/com.system76.CosmicComp/v1/xkb_config"
}

seed_bar() { # seed_bar <dir> <preset> <panel> <dock or -> <light|dark>
    seed_layout "$1" "$2" "$3" "$4"
    seed_keyboard "$1"
    seed_scheme "$1" "$5"
    printf 'schema = 1\nfavorites = ["com.system76.CosmicSettings.desktop"]\n' > "$1/athanor/bar/favorites.toml"
}

# The layout cases: the bar and the dock as the session runs them, drawing the seeded preset.
# Under athanor-sulphur the case's outputs are its headless outputs, captured until stable.
capture_layout() {
    local compositor=()
    require athanor-bar build-bar
    require athanor-dock build-dock
    if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
        require athanor-sulphur build-compositor
        compositor=(RIG_HEADLESS_OUTPUTS="${RIG_LAYOUT_OUTPUTS:-1}" RIG_STABLE=5)
    fi
    stage_greeter_icons
    while IFS=$'\t' read -r tag preset panel dock scale width height; do
        tags+=("$tag")
        seed_layout "$out/seed-$tag" "$preset" "$panel" "$dock"
        in_rig "$(rig_image)" env "${compositor[@]}" RIG_SETTLE=8 RIG_LOCALE=en_US.UTF-8 RIG_CONFIG_SEED="/out/seed-$tag" \
            RIG_DATA_OVERLAY="$bar_overlay" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh "$width" "$height" "$scale" "$tag" -- \
            python3 /repo/forge/test/shell/bar_session.py --log --beside athanor-dock "${session_unit[@]}"
    done < <(python3 -B "$rig/cases.py" layout --outputs "${RIG_LAYOUT_OUTPUTS:-1}")
}

# The chooser's test catalogs, German and the right-to-left pseudo-language, made from the
# chooser's: the shipped chooser and the T1 example read them.
stage_chooser_catalogs() {
    in_rig "$(rig_image)" bash -c '
        set -euo pipefail
        mkdir -p /out/locale/chooser
        msgfmt --check -o /out/locale/chooser/de.mo /repo/forge/test/shell/locale/chooser-de.po
        python3 /repo/forge/test/shell/locale/make_pseudo_rtl.py \
            /repo/forge/specs/athanor-layout-chooser/athanor-layout-chooser-1.0.0/po/athanor-layout-chooser.pot \
            /out/chooser-pseudo-rtl.po
        msgfmt -o /out/locale/chooser/rtl.mo /out/chooser-pseudo-rtl.po'
}

# The chooser draws with athanor-sal since its port; golden/athanor-differences.toml records
# how it differs from the GTK chooser it replaced ([[gtk-difference]]). ATHANOR_CHOOSER_BIN runs
# another chooser in the same scenes.
capture_chooser() {
    unit_words "${ATHANOR_CHOOSER_BIN:-/out/bin/athanor-layout-chooser}"
    stage_chooser_catalogs
    while IFS=$'\t' read -r tag variant scale locale catalog; do
        tags+=("$tag")
        seed_scheme "$out/seed-$tag" "$variant"
        override=()
        if [ "$catalog" != - ]; then
            override=(ATHANOR_I18N_CATALOG="/out/locale/chooser/$catalog")
        fi
        in_rig "$(rig_image)" env RIG_LOCALE="$locale" RIG_CONFIG_SEED="/out/seed-$tag" \
            RIG_DATA_OVERLAY=/repo/system/athanor-style/calmo/generated/cosmic "${override[@]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 "$scale" "$tag" -- \
            "${UNIT_CMD[@]}"
    done < <(python3 -B "$rig/cases.py" chooser)
}

# doc_own_stack.md, C1 task 1 and T1 task 4: athanor-sal's chooser under
# athanor-sulphur, in the GTK chooser's catalogs, mirrored by the right-to-left one. At 1.5
# the toolkit draws at 1.5 itself, through wp_fractional_scale_v1 and wp_viewporter.
capture_toolkit_chooser() {
    require athanor-sulphur build-compositor
    require athanor-sal-chooser build-toolkit
    stage_chooser_catalogs
    while IFS=$'\t' read -r tag _ scale locale catalog; do
        tags+=("$tag")
        override=()
        if [ "$catalog" != - ]; then
            override=(ATHANOR_I18N_CATALOG="/out/locale/chooser/$catalog")
        fi
        RIG_COMPOSITOR=athanor in_rig "$(rig_image)" env RIG_LOCALE="$locale" "${override[@]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 "$scale" "$tag" -- \
            /out/bin/athanor-sal-chooser
    done < <(python3 -B "$rig/cases.py" toolkit-chooser)
}

# The gallery's pages in English, left to right and right to left, at both scales: the toolkit's
# under athanor-sulphur, and its GTK twin (forge/test/shell/gallery_gtk.py) under cosmic-comp,
# whose captures are the references to match. Each case passes its page and direction to the
# binary as arguments.
capture_gallery() { # capture_gallery <toolkit-gallery|gtk-gallery>
    local surface=$1 bin=/repo/forge/test/shell/gallery_gtk.py
    if [ "$surface" = toolkit-gallery ]; then
        require athanor-sulphur build-compositor
        require athanor-sal-gallery build-toolkit
        local -x RIG_COMPOSITOR=athanor
        bin=/out/bin/athanor-sal-gallery
    fi
    while IFS=$'\t' read -r tag variant scale locale _ page direction; do
        tags+=("$tag")
        seed_scheme "$out/seed-$tag" "$variant"
        args=(--page "$page")
        if [ "$direction" = rtl ]; then args+=(--rtl); fi
        in_rig "$(rig_image)" env RIG_LOCALE="$locale" RIG_CONFIG_SEED="/out/seed-$tag" \
            RIG_DATA_OVERLAY=/repo/system/athanor-style/calmo/generated/cosmic \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 "$scale" "$tag" -- \
            "$bin" "${args[@]}"
    done < <(python3 -B "$rig/cases.py" "$surface")
}

require() { # require <binary> <recipe>: a scene that runs one of our binaries
    if [ ! -x "$out/bin/$1" ]; then
        echo "rig.sh: $out/bin/$1 is missing; run rig.sh $2 first" >&2
        exit 1
    fi
}

# bar_scene <surface> sets the scene of a bar surface for capture_bar, `atspi` and `orca`: the
# popover to open (open, an id of ATHANOR_BAR_OPEN), the seeded preset, panel edge and dock, the
# settle, and bar_session.py's flags (scene_args). The caller declares them, with their defaults.
# bar-running is the bar preset with one running window, whose entry's menu `orca` opens.
bar_scene() {
    case "$1" in
    bar | bar-running) preset=bar panel=bottom dock=- scene_args+=(--window) ;;
    bar-power) open=power ;;
    bar-input) open=input-source ;;
    bar-calendar) open=clock ;;
    bar-accessibility) open=accessibility ;;
    bar-tiling) open=tiling ;;
    bar-popups) scene_args+=(--notifications) ;;
    bar-notifications) open=notifications scene_args+=(--notifications) ;;
    bar-tray)
        require athanor-shelld build-shelld
        open=tray scene_args+=(--tray)
        ;;
    # The system modules against the fixtures, which start before the bar: a longer settle.
    bar-network) open=network settle=12 scene_args+=(--fixtures) ;;
    # The adapter already discovers, so the popover opens at its final size: cosmic-comp
    # at a fractional scale leaves the edge column of a popover drawn before it grew. Its
    # bottom edge was still settling at 1.5 right-to-left (#545): capture until it is stable.
    bar-bluetooth) open=bluetooth settle=12 stable=10 scene_args+=(--fixtures --discovering) ;;
    bar-audio) open=audio settle=12 scene_args+=(--fixtures) ;;
    bar-battery) open=battery settle=12 scene_args+=(--fixtures) ;;
    # The shield's sheet above a bottom panel (item 13's third condition), with a downloaded
    # update so Restart to update and every row of the sheet show.
    bar-shield) preset=bar panel=bottom dock=- open=shield scene_args+=(--trust-state downloaded) ;;
    *) echo "rig.sh: '$1' is no surface of the bar" >&2; exit 2 ;;
    esac
}

# doc_bar.md, BR9: the bar under its own preset with one running window, the five
# popovers the bar owns in 2b.2, opened by ATHANOR_BAR_OPEN over the float preset,
# 2b.3's notification popups (four waiting notifications: three show), the notification
# list and a tray menu, the popovers of the four system modules against
# system_fixtures.py, and the shield's sheet over a downloaded update.
capture_bar() { # capture_bar <surface>
    local surface=$1 open="" preset=float panel=top dock=visible settle=8 stable="" scene_args=()
    local session=(python3 /repo/forge/test/shell/bar_session.py --client /out/bin/athanor-bar)
    bar_scene "$surface"
    session+=("${scene_args[@]}" "${session_unit[@]}")
    in_rig "$(rig_image)" bash -c '
        set -euo pipefail
        mkdir -p /out/locale/bar
        msgfmt --check -o /out/locale/bar/de.mo /repo/forge/test/shell/locale/bar-de.po
        python3 /repo/forge/test/shell/locale/make_pseudo_rtl.py \
            /repo/forge/specs/athanor-bar/athanor-bar-1.0.0/po/athanor-bar.pot /out/bar-pseudo-rtl.po
        msgfmt -o /out/locale/bar/rtl.mo /out/bar-pseudo-rtl.po'
    stage_greeter_icons
    while IFS=$'\t' read -r tag variant scale locale catalog; do
        tags+=("$tag")
        seed_bar "$out/seed-$tag" "$preset" "$panel" "$dock" "$variant"
        override=()
        if [ "$catalog" != - ]; then
            override+=(ATHANOR_I18N_CATALOG="/out/locale/bar/$catalog")
        fi
        if [ -n "$open" ]; then
            override+=(ATHANOR_BAR_OPEN="$open")
        fi
        in_rig "$(rig_image)" env RIG_LOCALE="$locale" RIG_SETTLE="$settle" RIG_STABLE="$stable" RIG_CONFIG_SEED="/out/seed-$tag" \
            RIG_DATA_OVERLAY="$bar_overlay" "${override[@]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 "$scale" "$tag" -- "${session[@]}"
    done < <(python3 -B "$rig/cases.py" "$surface")
}

# doc_bar.md, BR9: the dock with one running window, beside a bottom panel so that it
# stands on the start edge: the left one, the right one in the right-to-left cases.
capture_dock() {
    in_rig "$(rig_image)" bash -c '
        set -euo pipefail
        mkdir -p /out/locale/dock
        msgfmt --check -o /out/locale/dock/de.mo /repo/forge/test/shell/locale/dock-de.po
        python3 /repo/forge/test/shell/locale/make_pseudo_rtl.py \
            /repo/forge/specs/athanor-dock/athanor-dock-1.0.0/po/athanor-dock.pot /out/dock-pseudo-rtl.po
        msgfmt -o /out/locale/dock/rtl.mo /out/dock-pseudo-rtl.po'
    while IFS=$'\t' read -r tag variant scale locale catalog; do
        tags+=("$tag")
        seed_bar "$out/seed-$tag" float bottom visible "$variant"
        override=()
        if [ "$catalog" != - ]; then
            override+=(ATHANOR_I18N_CATALOG="/out/locale/dock/$catalog")
        fi
        in_rig "$(rig_image)" env RIG_LOCALE="$locale" RIG_SETTLE=8 RIG_CONFIG_SEED="/out/seed-$tag" \
            RIG_DATA_OVERLAY=/repo/system/athanor-style/calmo/generated/cosmic "${override[@]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 "$scale" "$tag" -- \
            python3 /repo/forge/test/shell/bar_session.py --client /out/bin/athanor-dock --window "${session_unit[@]}"
    done < <(python3 -B "$rig/cases.py" dock)
}

# doc_launcher.md, LA11: the launcher shown at start over the float layout with the query
# "cc window": the CC Window application on top, its preview (icon, name, description,
# "System image"), the settings pages and the web row. The rig has no localsearch, so no
# file group; the launcher runs without libfaketime and paints no time, and usage is empty,
# so the order is the ranking's alone.
capture_launcher() {
    in_rig "$(rig_image)" bash -c '
        set -euo pipefail
        mkdir -p /out/locale/launcher
        msgfmt --check -o /out/locale/launcher/de.mo /repo/forge/test/shell/locale/launcher-de.po
        python3 /repo/forge/test/shell/locale/make_pseudo_rtl.py \
            /repo/forge/specs/athanor-launcher/athanor-launcher-1.0.0/po/athanor-launcher.pot /out/launcher-pseudo-rtl.po
        msgfmt -o /out/locale/launcher/rtl.mo /out/launcher-pseudo-rtl.po'
    while IFS=$'\t' read -r tag variant scale locale catalog; do
        tags+=("$tag")
        seed_bar "$out/seed-$tag" float top visible "$variant"
        # cosmic-comp 1.11 focuses the launcher at map, so its search field's caret blinks and a
        # capture shows it at whatever opacity the blink had reached (#955). A blink that stops
        # after a second leaves the caret fully drawn by the capture. The greeter's cursor-blink
        # false left it here at a partial opacity GTK keeps once the blink is turned off.
        echo "org.gnome.desktop.interface cursor-blink-timeout 1" >> "$out/seed-$tag.gsettings"
        override=()
        if [ "$catalog" != - ]; then
            override+=(ATHANOR_I18N_CATALOG="/out/locale/launcher/$catalog")
        fi
        in_rig "$(rig_image)" env RIG_LOCALE="$locale" RIG_SETTLE=8 RIG_CONFIG_SEED="/out/seed-$tag" \
            RIG_DATA_OVERLAY=/repo/system/athanor-style/calmo/generated/cosmic \
            ATHANOR_LAUNCHER_SHOW="cc window" "${override[@]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 "$scale" "$tag" -- \
            bash -c "python3 /repo/forge/test/shell/launcher_fixtures.py \
                     && exec python3 /repo/forge/test/shell/bar_session.py --client athanor-launcher --log ${session_unit[*]}"
    done < <(python3 -B "$rig/cases.py" launcher)
}

# doc_launcher.md, LA11: the library shown at start on All, under athanor-sulphur, its unit's
# grant being Sulphur's alone (LA12, Sulphur alone): the rig's applications, CC Window and a Flatpak's
# entry in the grid, the last two labelled with their origin (F-launcher-33), the group "Work" in the sidebar. The rig has no usage, so Frequent is empty; the
# library paints no time, so it runs without libfaketime as the launcher does.
capture_library() {
    in_rig "$(rig_image)" bash -c '
        set -euo pipefail
        mkdir -p /out/locale/library
        msgfmt --check -o /out/locale/library/de.mo /repo/forge/test/shell/locale/library-de.po
        python3 /repo/forge/test/shell/locale/make_pseudo_rtl.py \
            /repo/forge/specs/athanor-library/athanor-library-1.0.0/po/athanor-library.pot /out/library-pseudo-rtl.po
        msgfmt -o /out/locale/library/rtl.mo /out/library-pseudo-rtl.po'
    while IFS=$'\t' read -r tag variant scale locale catalog; do
        tags+=("$tag")
        seed_bar "$out/seed-$tag" float top visible "$variant"
        echo "org.gnome.desktop.interface cursor-blink-timeout 1" >> "$out/seed-$tag.gsettings"
        override=()
        if [ "$catalog" != - ]; then
            override+=(ATHANOR_I18N_CATALOG="/out/locale/library/$catalog")
        fi
        RIG_COMPOSITOR=athanor in_rig "$(rig_image)" env RIG_LOCALE="$locale" RIG_SETTLE=8 RIG_CONFIG_SEED="/out/seed-$tag" \
            RIG_DATA_OVERLAY=/repo/system/athanor-style/calmo/generated/cosmic:/var/lib/flatpak/exports/share \
            ATHANOR_LIBRARY_SHOW= "${override[@]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 "$scale" "$tag" -- \
            bash -c "python3 /repo/forge/test/shell/launcher_fixtures.py --group --flatpak \
                     && exec python3 /repo/forge/test/shell/bar_session.py --client athanor-library --log --unit"
        RIG_COMPOSITOR=athanor surface_not_closed surface library "$tag"
    done < <(python3 -B "$rig/cases.py" library)
}

# doc_lock_and_prompts.md, LP11 and LP18 step 5: the agent's dialog for pkexec's request, with
# its two identities, under athanor-sulphur, which grants the overlay layer to the agent's unit
# alone (polkit_agent_session.py). The agent takes Sal's own theme, which has no dark variant
# yet: light only (cases.py).
capture_polkit_agent() {
    in_rig "$(rig_image)" bash -c '
        set -euo pipefail
        mkdir -p /out/locale/polkit-agent
        msgfmt --check -o /out/locale/polkit-agent/de.mo /repo/forge/test/shell/locale/polkit-agent-de.po
        python3 /repo/forge/test/shell/locale/make_pseudo_rtl.py \
            /repo/forge/specs/athanor-polkit-agent/athanor-polkit-agent-1.0.0/po/athanor-polkit-agent.pot /out/polkit-agent-pseudo-rtl.po
        msgfmt -o /out/locale/polkit-agent/rtl.mo /out/polkit-agent-pseudo-rtl.po'
    while IFS=$'\t' read -r tag _variant scale locale catalog; do
        tags+=("$tag")
        override=()
        if [ "$catalog" != - ]; then
            override+=(ATHANOR_I18N_CATALOG="/out/locale/polkit-agent/$catalog")
        fi
        RIG_COMPOSITOR=athanor in_rig "$(rig_image)" "${with_account[@]}" env RIG_LOCALE="$locale" RIG_SETTLE=6 \
            "${override[@]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 "$scale" "$tag" -- \
            python3 -B /repo/forge/test/shell/polkit_agent_session.py
        RIG_COMPOSITOR=athanor surface_not_closed surface polkit-agent "$tag"
    done < <(python3 -B "$rig/cases.py" polkit-agent)
}

# doc_control_center.md, CC13: the panel with every tile its fixtures provide, and each detail
# page, against system_fixtures.py, opened by Show(page) as the bar's button and the shell do
# (cc_show.py). The float layout puts the bar at the top, so the panel stands under it at the
# end edge, the left one in the right-to-left cases. No bar runs: the panel keeps the gap the
# bar's exclusive zone would leave out of its own placement.
capture_control_center() { # capture_control_center <surface>
    local page=${1#control-center-}
    if [ "$page" = control-center ]; then page=panel; fi
    in_rig "$(rig_image)" bash -c '
        set -euo pipefail
        mkdir -p /out/locale/control-center
        msgfmt --check -o /out/locale/control-center/de.mo /repo/forge/test/shell/locale/control-center-de.po
        python3 /repo/forge/test/shell/locale/make_pseudo_rtl.py \
            /repo/forge/specs/athanor-control-center/athanor-control-center-1.0.0/po/athanor-control-center.pot /out/control-center-pseudo-rtl.po
        msgfmt -o /out/locale/control-center/rtl.mo /out/control-center-pseudo-rtl.po'
    stage_greeter_icons
    while IFS=$'\t' read -r tag variant scale locale catalog; do
        tags+=("$tag")
        seed_bar "$out/seed-$tag" float top visible "$variant"
        override=()
        if [ "$catalog" != - ]; then
            override+=(ATHANOR_I18N_CATALOG="/out/locale/control-center/$catalog")
        fi
        in_rig "$(rig_image)" env RIG_LOCALE="$locale" RIG_SETTLE=12 RIG_CONFIG_SEED="/out/seed-$tag" \
            RIG_DATA_OVERLAY="$bar_overlay" "${override[@]}" \
            RIG_HOLD="python3 /repo/forge/test/shell/cc_show.py $page" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 "$scale" "$tag" -- \
            python3 /repo/forge/test/shell/bar_session.py --client athanor-control-center --fixtures "${session_unit[@]}"
    done < <(python3 -B "$rig/cases.py" "$1")
}

# The seed of a Settings case, the configuration tree settings-seed/: the keyboard record, so the
# Accessibility page shows a known repeat (doc_settings.md SE18) and the Keyboard page two layouts
# (SE15), and a binding of the user's, which the Keyboard page lists first; set after
# atspi_variant, which writes the seed's appearance. A tree copied whole, so that only the
# compositor client's code names the preference store (ADR-0150).
seed_settings() { # seed_settings <dir>
    cp -R "$rig/settings-seed/." "$1/"
}

# doc_settings.md SE18 and SE25: Settings on a page, opened by Show as the bar and the shell open
# it (settings_show.py), in the user's four variants as GSettings holds them when the window opens,
# under athanor-sulphur, run as its unit. Its window is at least 860x560, which a 1280x800 output
# at 1.5 does not hold: the scenes are 1920x1080.
capture_settings() { # capture_settings <surface>
    # settings-keyboard-recording and -refused are the Keyboard page after a step of settings_show.py.
    # The step drives the page through AT-SPI, and Sal exports its tree only once a screen reader
    # sets IsEnabled, as the atspi cases do.
    local page=${1#settings-} step=() client="exec python3 /repo/forge/test/shell/bar_session.py --client athanor-settings --unit"
    case "$page" in
    keyboard-*)
        step=(--do "${page#keyboard-}") page=keyboard
        client="busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true && $client"
        ;;
    esac
    in_rig "$(rig_image)" bash -c '
        set -euo pipefail
        mkdir -p /out/locale/settings
        msgfmt --check -o /out/locale/settings/de.mo /repo/forge/test/shell/locale/settings-de.po
        python3 /repo/forge/test/shell/locale/make_pseudo_rtl.py \
            /repo/forge/specs/athanor-settings/athanor-settings-1.0.0/po/athanor-settings.pot /out/settings-pseudo-rtl.po
        msgfmt -o /out/locale/settings/rtl.mo /out/settings-pseudo-rtl.po'
    while IFS=$'\t' read -r tag variant scale locale catalog; do
        tags+=("$tag")
        RIG_ATSPI_VARIANT="$variant@1.0" atspi_variant "$out/seed-$tag"
        seed_settings "$out/seed-$tag"
        override=()
        if [ "$catalog" != - ]; then
            override+=(ATHANOR_I18N_CATALOG="/out/locale/settings/$catalog")
        fi
        RIG_COMPOSITOR=athanor in_rig "$(rig_image)" env RIG_LOCALE="$locale" RIG_SETTLE=4 \
            RIG_CONFIG_SEED="/out/seed-$tag" "${override[@]}" \
            RIG_HOLD="python3 /repo/forge/test/shell/settings_show.py $page ${step[*]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1920 1080 "$scale" "$tag" -- \
            bash -c "$client"
        RIG_COMPOSITOR=athanor surface_not_closed surface "$1" "$tag"
    done < <(python3 -B "$rig/cases.py" "$1")
}

# doc_lock_and_prompts.md, LP6 and LP14: the lock, locked by the fake logind of lock_e2e.py, in
# each of the user's four variants as GSettings holds them at the lock. Sulphur refuses every
# capture of its own while the session is locked, so it runs nested in sway's window, at the
# case's scale, and sway captures it (lock_session.py). The account is Ada Lovelace (lock_account).
# The lock-menu cases are the same with the accessibility menu Super+Alt+A opens (LP6), their
# goldens beside the others in golden/lock/.
capture_lock() {
    in_rig "$(rig_image)" bash -c '
        set -euo pipefail
        mkdir -p /out/locale/lock
        msgfmt --check -o /out/locale/lock/de.mo /repo/forge/test/shell/locale/lock-de.po
        python3 /repo/forge/test/shell/locale/make_pseudo_rtl.py \
            /repo/forge/specs/athanor-lock/athanor-lock-1.0.0/po/athanor-lock.pot /out/lock-pseudo-rtl.po
        msgfmt -o /out/locale/lock/rtl.mo /out/lock-pseudo-rtl.po'
    while IFS=$'\t' read -r tag variant scale locale catalog; do
        tags+=("$tag")
        menu=0
        if [[ $tag == lock-menu-* ]]; then
            menu=1
        fi
        RIG_ATSPI_VARIANT="$variant@1.0" atspi_variant "$out/seed-$tag"
        override=()
        if [ "$catalog" != - ]; then
            override+=(ATHANOR_I18N_CATALOG="/out/locale/lock/$catalog")
        fi
        RIG_COMPOSITOR=athanor in_rig "$(rig_image)" "${lock_account[@]}" env RIG_LOCALE="$locale" RIG_SETTLE=6 \
            RIG_NESTED=1 RIG_CONFIG_SEED="/out/seed-$tag" RIG_LOCK_MENU="$menu" "${override[@]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 "$scale" "$tag" -- \
            python3 -B /repo/forge/test/shell/lock_session.py
    done < <(python3 -B "$rig/cases.py" lock && python3 -B "$rig/cases.py" lock-menu)
}

capture_surface() { # capture_surface <surface>: every case of it, its tags appended to $tags
    case "$1" in
    greeter) capture_greeter ;;
    layout) capture_layout ;;
    chooser) capture_chooser ;;
    bar | bar-power | bar-input | bar-calendar | bar-accessibility | bar-tiling | bar-popups | bar-notifications | bar-tray | bar-network | bar-bluetooth | bar-audio | bar-battery | bar-shield) capture_bar "$1" ;;
    dock) capture_dock ;;
    launcher) capture_launcher ;;
    library) capture_library ;;
    polkit-agent) capture_polkit_agent ;;
    settings-*) python3 -B "$rig/cases.py" "$1" > /dev/null && capture_settings "$1" ;; # a page cases.py names

    lock) capture_lock ;;
    control-center | control-center-network | control-center-bluetooth | control-center-audio | control-center-battery) capture_control_center "$1" ;;
    toolkit-chooser) capture_toolkit_chooser ;;
    toolkit-gallery | gtk-gallery) capture_gallery "$1" ;;
    *)
        echo "rig.sh: unknown surface '$1'" >&2
        exit 2
        ;;
    esac
}

# GTK keeps exporting the tree of a surface the compositor closed, so an atspi walk alone passes
# a client that is not on screen; the compositor's log says when it closed a surface (src/layer.rs).
# A missing or empty log fails too: grep would find nothing in it.
surface_not_closed() { # surface_not_closed <recipe> <surface> <scene tag>: only under athanor-sulphur
    local log="$out/$3-compositor.log"
    if [ "${RIG_COMPOSITOR:-}" != athanor ]; then
        return 0
    fi
    if [ ! -s "$log" ]; then
        echo "$1 $2: no compositor log at $log" >&2
        exit 1
    fi
    if grep -q "not granted them was closed" "$log"; then
        echo "$1 $2: athanor-sulphur closed the surface of $2; see $log" >&2
        exit 1
    fi
}

# The binaries a surface's cases run, built by the recipes the usage names.
require_for() { # require_for <surface>
    case "$1" in
    greeter) require athanor-greeter-ui build-greeter ;;
    chooser) require athanor-layout-chooser build-layout ;;
    layout) require athanor-layout-chooser build-layout ;;
    bar-tray) require athanor-bar build-bar && require athanor-shelld build-shelld ;;
    dock) require athanor-dock build-dock ;;
    launcher) require athanor-launcher build-launcher ;;
    library) require athanor-library build-library && require athanor-sulphur build-compositor ;;
    polkit-agent) require athanor-polkit-agent build-polkit-agent && require athanor-sulphur build-compositor ;;
    lock) require athanor-lock build-lock && require athanor-sulphur build-compositor ;;
    control-center*) require athanor-control-center build-control-center ;;
    settings-*) require athanor-settings build-settings && require athanor-sulphur build-compositor ;;
    bar*) require athanor-bar build-bar ;;
    esac
}

# A host below x86-64-v3 fails here with a named cause (#1508), before any workspace binary runs.
# The subcommands this skips are pinned by forge/test/shell/tests/test_rig_v3_guard.py.
case "${1:-}" in
build-image | build-image-ref | build-inputs) ;;
build-* | no-gtk | cargo | cosmic-comp-version | compositor-* | *-e2e | lock-timing | lock-memory | toolkit-* | dock-roundtrip | greeter-preview | bar-preview | bar-idle | launcher-window-preview | atspi | orca | measure-chooser | measure-dock | input-method | surface | update-goldens | golden-report | cosmic-preview)
    bash "$root/scripts/ci/check-x86-64-v3.sh"
    ;;
esac

case "${1:-}" in
build-image | build-image-ref | build-inputs) ;;
build-* | no-gtk | cargo) cargo_cache_setup ;;
esac

case "${1:-}" in
build-image-ref)
    build_image
    ;;
build-image)
    build_ref=$(build_image)
    if [ "$(pinned_rig_image)" = "$local_image:rig" ] || [ "$build_ref" = "$local_image:build" ]; then
        podman build "${rig_base[@]}" --target rig -t "$local_image:rig" -f "$rig/Containerfile" "$rig"
    fi
    if [ "$build_ref" = "$local_image:build" ]; then
        podman build "${rig_base[@]}" --target build -t "$local_image:build" -f "$rig/Containerfile" "$rig"
    elif [ -n "${ATHANOR_RIG_BUILD_IMAGE:-}" ] && podman image exists "$build_ref"; then
        : # an explicit image already here, perhaps one that exists only locally: nothing to pull
    else
        podman pull "$build_ref"
        if [ -z "${ATHANOR_RIG_BUILD_IMAGE:-}" ]; then
            want=$(bash "$rig/build-inputs.sh")
            have=$(podman image inspect --format '{{ index .Labels "'"$build_label"'" }}' "$build_ref")
            if [ "$have" != "$want" ]; then
                echo "rig.sh: the pinned build stage $build_ref is stale: its $build_label label is '${have:-absent}', the Containerfile and rig-image.digest hash to '$want'." >&2
                echo "Run the workflow publish-rig-build-image.yml and merge the pin it opens." >&2
                exit 1
            fi
        fi
    fi
    ;;
build-inputs)
    bash "$rig/build-inputs.sh"
    ;;
publish-image)
    mkdir -p "$out"
    podman build "${rig_base[@]}" --target rig -t "$local_image:rig" -f "$rig/Containerfile" "$rig"
    podman push --digestfile "$out/rig-image.digest" "$local_image:rig" "docker://$registry/athanor-shell-rig:latest"
    echo "published $registry/athanor-shell-rig@$(cat "$out/rig-image.digest")"
    echo "commit that digest as forge/test/shell/rig-image.digest together with the goldens it changes"
    ;;
publish-build-image)
    # The build stage only compiles and runs unit tests, so it is published on its own: the rig's
    # digest, and with it the pixels of the goldens, stay where they are.
    mkdir -p "$out"
    # Provenance from the GitHub environment, else from the checkout. `created` is the commit's
    # time, not the build's, so a rebuild of the same commit carries the same label.
    revision=${GITHUB_SHA:-$(git -C "$root" rev-parse HEAD)}
    source_url=${GITHUB_SERVER_URL:+$GITHUB_SERVER_URL/$GITHUB_REPOSITORY}
    source_url=${source_url:-$(git -C "$root" remote get-url origin)}
    podman build "${rig_base[@]}" --target build --label "$build_label=$(bash "$rig/build-inputs.sh")" \
        --label "org.opencontainers.image.revision=$revision" --label "org.opencontainers.image.source=$source_url" \
        --label "org.opencontainers.image.created=$(git -C "$root" show -s --format=%cI "$revision")" \
        -t "$local_image:build" -f "$rig/Containerfile" "$rig"
    podman push --digestfile "$out/build-image.digest" "$local_image:build" "docker://$registry/athanor-shell-rig-build:latest"
    echo "$registry/athanor-shell-rig-build@$(cat "$out/build-image.digest")" > "$out/build-image.ref"
    echo "published $(cat "$out/build-image.ref")"
    echo "commit that reference as forge/test/shell/build-image.digest together with the Containerfile change it builds"
    echo "the pin trusts this run: the digest is unsigned, and rig.sh checks only the inputs label against the checkout"
    ;;
cosmic-comp-version)
    # The cosmic goldens and compositor-e2e test the compositor users run only while the rig
    # carries the session's build (#965). The published rig installs it from the tier 2
    # repository the Containerfile pins by TIER2_DIGEST, and the forge publishes a new build there
    # only after the change lands on iso-v0. So when the rig holds another build than the spec
    # names, as on a pull request that changes forge/specs/cosmic-comp, this recipe builds the
    # spec as the forge does and installs it into an image derived from the rig, which every
    # later recipe runs (build_spec_rig, rig_image). Either way it passes only when the rig runs
    # exactly the spec's Version-Release: the Release a change to the spec raises (the spec is one
    # of verify.py's RELEASE_BY_HAND) is what tells its build from the rig's. The spec's Release is a macro and rpmbuild is not on the
    # host: spec_nevr.awk expands it and prints nothing for anything it cannot expand, which fails
    # the check.
    want=$(cosmic_comp_nevr)
    if [ -z "$want" ]; then
        echo "rig.sh: spec_nevr.awk cannot read the Version-Release of forge/specs/cosmic-comp/cosmic-comp.spec" >&2
        exit 1
    fi
    base=$(pinned_rig_image)
    rm -f "$spec_rig"
    if ! published=$(in_rig "$base" rpm -q --qf '%{VERSION}-%{RELEASE}' cosmic-comp); then
        echo "rig.sh: the rig $base has no cosmic-comp package: $published" >&2
        exit 1
    fi
    if [ "$published" = "$want" ]; then
        echo "the rig runs cosmic-comp $want, the build forge/specs/cosmic-comp ships"
        exit 0
    fi
    echo "the rig holds cosmic-comp $published and forge/specs/cosmic-comp names $want: building the spec as the forge does"
    build_spec_rig "$base" "$want"
    if ! have=$(in_rig "$(rig_image)" rpm -q --qf '%{VERSION}-%{RELEASE}' cosmic-comp); then
        echo "rig.sh: the rig built from forge/specs/cosmic-comp has no cosmic-comp package: $have" >&2
        exit 1
    fi
    if [ "$have" != "$want" ]; then
        echo "rig.sh: the rig built from forge/specs/cosmic-comp runs cosmic-comp $have, not the $want the spec names" >&2
        exit 1
    fi
    echo "the rig runs cosmic-comp $want, built here from forge/specs/cosmic-comp"
    echo "rig.sh: the published rig still holds cosmic-comp $published, so every run builds $want again until it moves:" \
        "once the forge has published $want to tier 2 from iso-v0, point TIER2_DIGEST in forge/test/shell/Containerfile" \
        "at that tier 2 repository, republish the rig (rig.sh publish-image) and commit rig-image.digest" >&2
    ;;
probe-sandbox)
    in_rig "$(rig_image)" bwrap --unshare-all --ro-bind /usr /usr --symlink usr/lib64 /lib64 --dev /dev /usr/bin/true
    echo "bubblewrap works inside the rig: glycin can decode icons"
    ;;
css-parse)
    in_rig "$(rig_image)" bash -c 'python3 /repo/forge/test/shell/css_parse_gate.py --self-test /repo/system/athanor-style/calmo/generated/css/*.css'
    ;;
cosmic-keys)
    # Every key file COSMIC ships must exist in our overlay: resolution is per directory,
    # so a key we do not carry falls back to a compiled-in default, not to COSMIC's file.
    # shellcheck disable=SC2016  # the body is expanded by the shell inside the rig.
    in_rig "$(rig_image)" bash -c '
        status=0
        overlay=/repo/system/athanor-style/calmo/generated/cosmic/cosmic
        for dir in "$overlay"/*/v*; do
            stock=/usr/share/cosmic/${dir#"$overlay"/}
            [ -d "$stock" ] || { echo "not shipped by COSMIC: $stock"; status=1; continue; }
            for key in "$stock"/*; do
                [ -e "$dir/$(basename "$key")" ] || { echo "missing in the overlay: ${dir#"$overlay"/}/$(basename "$key")"; status=1; }
            done
        done
        exit $status'
    ;;
cosmic-preview)
    seed_scheme "$out/seed-dark" dark
    overlay=/repo/system/athanor-style/calmo/generated/cosmic
    in_rig "$(rig_image)" env RIG_DATA_OVERLAY="$overlay" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1920 1080 1.0 cosmic-preview-light -- cosmic-settings appearance
    in_rig "$(rig_image)" env RIG_DATA_OVERLAY="$overlay" RIG_CONFIG_SEED=/out/seed-dark \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1920 1080 1.0 cosmic-preview-dark -- cosmic-settings appearance
    echo "look at $out/cosmic-preview-light.png and $out/cosmic-preview-dark.png"
    ;;
build-greeter)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'set -euo pipefail
                 cargo clippy --locked -p athanor-greeter-ui -p athanor-i18n --all-targets -- -D warnings
                 cargo clippy --locked -p athanor-style --no-default-features --all-targets -- -D warnings
                 cargo test --locked -p athanor-greeter-ui -p athanor-i18n
                 cargo build --release --locked -p athanor-greeter-ui
                 install -m 0755 /out/target/release/athanor-greeter-ui /out/bin/
                 # Drawn with Sal alone: no GTK, GLib or GIO crate in its tree, and no such library
                 # among the binary'"'"'s DT_NEEDED (the plan of 2026-11-26, P3).
                 tree=$(cargo tree --locked -p athanor-greeter-ui -e normal,build --prefix none --format "{p}")
                 if grep -E "^(gtk4|gdk4|glib|gio|gobject|gtk4-layer-shell)[-a-z0-9]* " <<<"$tree"; then
                     echo "build-greeter: the greeter still depends on the crates above" >&2
                     exit 1
                 fi
                 needed=$(readelf -d /out/bin/athanor-greeter-ui | grep NEEDED)
                 if grep -E "lib(gtk|gdk|glib|gio|gobject|gtk4-layer-shell)" <<<"$needed"; then
                     echo "build-greeter: the greeter still links the libraries above" >&2
                     exit 1
                 fi'
    ;;
build-layout)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-layout -p athanor-layout-chooser -p athanor-unit --all-targets -- -D warnings \
                 && cargo test --locked -p athanor-layout -p athanor-layout-chooser -p athanor-unit \
                 && cargo build --release --locked -p athanor-layout-chooser \
                 && install -m 0755 /out/target/release/athanor-layout-chooser /out/bin/'
    ;;
build-compositor-client)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-sulphur-client --features calloop --all-targets -- -D warnings \
                 && cargo test --locked -p athanor-sulphur-client --features calloop \
                 && cargo build --release --locked -p athanor-sulphur-client --example cc-probe \
                 && install -m 0755 /out/target/release/examples/cc-probe /out/bin/ \
                 && cargo build --release --locked -p athanor-sulphur-client --features calloop --example cc-launch \
                 && install -m 0755 /out/target/release/examples/cc-launch /out/bin/'
    ;;
no-gtk)
    mkdir -p "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" bash forge/test/shell/no_gtk.sh
    ;;
build-shelld)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-unit -p athanor-shelld --all-targets -- -D warnings \
                 && cargo test --locked -p athanor-unit -p athanor-shelld \
                 && cargo build --release --locked -p athanor-shelld \
                 && install -m 0755 /out/target/release/athanor-shelld /out/bin/'
    ;;
build-compositor)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-sulphur --all-targets -- -D warnings \
                 && cargo test --locked -p athanor-sulphur \
                 && cargo build --release --locked -p athanor-sulphur \
                 && install -m 0755 /out/target/release/athanor-sulphur /out/bin/'
    ;;
build-toolkit)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-sal --all-targets -- -D warnings \
                 && cargo clippy --locked -p athanor-sal --all-targets --features gpu -- -D warnings \
                 && cargo rustdoc --locked -p athanor-sal --all-features -- --document-private-items -D warnings \
                 && cargo test --locked -p athanor-sal \
                 && cargo test --locked -p athanor-sal --features gpu \
                 && cargo build --release --locked -p athanor-sal --features gpu --example chooser --example field --example input_method --example layer --example lock --example popup --example pointer --example a11y \
                 && cargo build --release --locked -p athanor-sal --features gpu --example picture --example resident --example solid --example foreign \
                 && install -m 0755 /out/target/release/examples/chooser /out/bin/athanor-sal-chooser \
                 && install -m 0755 /out/target/release/examples/field /out/bin/athanor-sal-field \
                 && install -m 0755 /out/target/release/examples/input_method /out/bin/athanor-sal-input-method \
                 && install -m 0755 /out/target/release/examples/layer /out/bin/athanor-sal-layer \
                 && install -m 0755 /out/target/release/examples/lock /out/bin/athanor-sal-lock \
                 && install -m 0755 /out/target/release/examples/popup /out/bin/athanor-sal-popup \
                 && install -m 0755 /out/target/release/examples/pointer /out/bin/athanor-sal-pointer \
                 && install -m 0755 /out/target/release/examples/a11y /out/bin/athanor-sal-a11y \
                 && install -m 0755 /out/target/release/examples/picture /out/bin/athanor-sal-picture \
                 && install -m 0755 /out/target/release/examples/resident /out/bin/athanor-sal-resident \
                 && install -m 0755 /out/target/release/examples/solid /out/bin/athanor-sal-solid \
                 && install -m 0755 /out/target/release/examples/foreign /out/bin/athanor-sal-foreign \
                 && cargo build --release --locked -p athanor-settings --example resident_probe \
                 && install -m 0755 /out/target/release/examples/resident_probe /out/bin/athanor-settings-resident \
                 && cargo clippy --locked --manifest-path system/athanor-sal/gallery/Cargo.toml --all-targets -- -D warnings \
                 && cargo build --release --locked --manifest-path system/athanor-sal/gallery/Cargo.toml \
                 && install -m 0755 /out/target/release/athanor-sal-gallery /out/bin/athanor-sal-gallery'
    ;;
compositor-globals)
    # doc_own_stack.md, C1 tasks 1, 4 and 5 and OS9 tasks 1, 2 and 6: what a client of athanor-sulphur binds.
    # session.sh installs the shipped allow-list and the rig's lines, but wayland-info is listed
    # in neither and runs in no unit, so it is granted none of the privileged globals of task 5;
    # the fixture checks the grant. The compositor runs headless: linux-dmabuf is offered with a
    # render node and never without one, when Pixman draws and clients draw into wl_shm
    # (headless.rs); its log says which.
    require athanor-sulphur build-compositor
    rm -f "$out/compositor-globals.txt" "$out/compositor-globals-compositor.log"
    RIG_COMPOSITOR=athanor in_rig "$(rig_image)" env RIG_SETTLE=2 \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 compositor-globals -- \
        bash -c 'wayland-info > /out/compositor-globals.txt && exec sleep 60'
    missing=()
    standard=(wl_compositor wl_shm wl_seat wl_output xdg_wm_base wp_viewporter
        wp_fractional_scale_manager_v1 wp_presentation wp_cursor_shape_manager_v1 xdg_activation_v1
        wl_data_device_manager zwp_primary_selection_device_manager_v1 zwlr_layer_shell_v1
        wp_security_context_manager_v1 ext_idle_notifier_v1
        zwp_tablet_manager_v2 zwp_pointer_gestures_v1 zxdg_decoration_manager_v1 zxdg_exporter_v2
        zxdg_importer_v2)
    # Decision 30's three.
    standard+=(zwp_pointer_constraints_v1 zwp_relative_pointer_manager_v1 zwp_keyboard_shortcuts_inhibit_manager_v1)
    # Decision 33, wave 2a.
    standard+=(wl_fixes wp_alpha_modifier_v1 wp_fifo_manager_v1 wp_commit_timing_manager_v1
        org_kde_kwin_server_decoration_manager xdg_toplevel_icon_manager_v1)
    # Decision 35.
    standard+=(ext_background_effect_manager_v1)
    # Decision 36.
    standard+=(wp_content_type_manager_v1 xdg_toplevel_tag_manager_v1)
    # Decision 37.
    standard+=(xdg_toplevel_drag_manager_v1)
    # Decision 33, wave 2b.
    standard+=(wp_tearing_control_manager_v1)
    standard+=(xdg_wm_dialog_v1 wp_pointer_warp_v1 xdg_system_bell_v1)
    if grep -q 'explicit sync: none, Pixman draws without a render node' "$out/compositor-globals-compositor.log"; then
        dmabuf="no linux-dmabuf nor wl_drm, as Pixman draws without a render node"
        ! grep -q "interface: 'zwp_linux_dmabuf_v1'" "$out/compositor-globals.txt" || missing+=("absence of zwp_linux_dmabuf_v1")
        ! grep -q "interface: 'wl_drm'" "$out/compositor-globals.txt" || missing+=("absence of wl_drm")
    elif grep -q 'explicit sync: .* render node' "$out/compositor-globals-compositor.log"; then
        dmabuf="linux-dmabuf and wl_drm on the render node"
        standard+=(zwp_linux_dmabuf_v1 wl_drm)
    else
        echo "compositor-globals: $out/compositor-globals-compositor.log names no renderer" >&2
        exit 1
    fi
    # Decision 36: the lease device exists only on the udev backend, never headless.
    ! grep -q "interface: 'wp_drm_lease_device_v1'" "$out/compositor-globals.txt" || missing+=("absence of wp_drm_lease_device_v1")
    for interface in "${standard[@]}"; do
        grep -q "interface: '$interface'" "$out/compositor-globals.txt" || missing+=("$interface")
    done
    for capability in pointer keyboard; do
        grep -Eq "capabilities:.*\b$capability\b" "$out/compositor-globals.txt" || missing+=("wl_seat $capability")
    done
    privileged=(ext_foreign_toplevel_list_v1 ext_image_copy_capture_manager_v1
        ext_foreign_toplevel_image_capture_source_manager_v1 ext_output_image_capture_source_manager_v1
        ext_session_lock_manager_v1 ext_workspace_manager_v1 zwlr_output_manager_v1
        zwlr_output_power_manager_v1 zwp_virtual_keyboard_manager_v1 zwlr_virtual_pointer_manager_v1
        zwp_input_method_manager_v2 athanor_toplevel_manager_v1 athanor_toplevel_actions_v1
        athanor_keyboard_group_manager_v1 athanor_a11y_manager_v1 ext_data_control_manager_v1
        zwlr_data_control_manager_v1 athanor_workspace_tiling_manager_v1 athanor_dock_overlap_manager_v1
        athanor_material_manager_v1 athanor_workspace_manager_v1 athanor_touchpad_switch_v1)
    for interface in "${privileged[@]}"; do
        ! grep -q "interface: '$interface'" "$out/compositor-globals.txt" || missing+=("refusal of $interface")
    done
    if [ "${#missing[@]}" != 0 ]; then
        echo "compositor-globals: missing ${missing[*]}; see $out/compositor-globals.txt" >&2
        exit 1
    fi
    echo "compositor-globals: the ${#standard[@]} standard globals, $dmabuf, a seat with pointer and keyboard, and none of the ${#privileged[@]} privileged ones"
    ;;
compositor-soak)
    # doc_own_stack.md, C1 task 2: the headless backend under two clients drawing without pause;
    # the rig has no render node, so the compositor draws on Pixman and the clients on llvmpipe.
    # mesa-demos installs eglgears_wayland under /usr/lib64/mesa, off PATH.
    # compositor_soak.sh rewrites its logs in /out/compositor-soak.
    require athanor-sulphur build-compositor
    in_rig "$(rig_image)" dbus-run-session -- /repo/forge/test/shell/compositor_soak.sh \
        /out/compositor-soak "${RIG_SOAK:-600}" \
        /out/bin/athanor-sulphur --headless --output 1280x800 --output 800x600@1.5 -- \
        'GDK_BACKEND=wayland exec python3 /repo/forge/test/shell/gtk_animation.py' 'exec /usr/lib64/mesa/eglgears_wayland'
    ;;
cargo)
    shift
    mkdir -p "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        ${RIG_CARGO_MUTANTS:+-v "$RIG_CARGO_MUTANTS:/usr/local/bin/cargo-mutants:ro"} \
        -e CARGO_TARGET_DIR=/out/target -e ATHANOR_REQUIRE_QALC -w /repo "$(build_image)" cargo "$@"
    ;;
translations)
    # LN3's checks with the build image's gettext; missing tools fail here instead of being skipped.
    podman run --rm --security-opt label=disable -v "$root:/repo:ro" \
        -e ATHANOR_REQUIRE_GETTEXT=1 -e ATHANOR_RELEASE_BRANCH -e GITHUB_REF -e GITHUB_BASE_REF \
        -w /repo "$(build_image)" python3 -B scripts/verify.py translations
    ;;
toolkit-gpu)
    bash "$0" cargo test --locked -p athanor-sal --features gpu --lib -- --ignored | tee "$out/toolkit-gpu.log"
    # Cargo exits 0 when no test ran: a renamed test must not leave a green run of nothing.
    grep -q 'test result: ok\. [1-9]' "$out/toolkit-gpu.log"
    ;;
seal-bin)
    shift
    [ "$#" -gt 0 ] || { echo "rig.sh: seal-bin needs a binary name" >&2; exit 2; }
    for f in "$@"; do require "$f" "the build recipe of $f"; done
    {
        echo "commit $(git -C "$root" rev-parse HEAD)"
        (cd "$out/bin" && sha256sum -- "$@")
    } > "$out/bin/SEALED"
    ;;
verify-bin)
    shift
    [ "$#" -gt 0 ] || { echo "rig.sh: verify-bin needs a binary name" >&2; exit 2; }
    if [ ! -s "$out/bin/SEALED" ]; then
        echo "rig.sh: $out/bin/SEALED is missing; download the artifact of the build job" >&2
        exit 1
    fi
    sealed=$(head -n 1 "$out/bin/SEALED")
    if [ "$sealed" != "commit $(git -C "$root" rev-parse HEAD)" ]; then
        echo "rig.sh: the binaries were sealed at '$sealed', not at this commit" >&2
        exit 1
    fi
    for f in "$@"; do
        grep -q -- "  $f\$" "$out/bin/SEALED" || { echo "rig.sh: $f is not sealed" >&2; exit 1; }
    done
    # Artifacts drop the mode bits, so the check runs on the content and the mode is restored after.
    (cd "$out/bin" && tail -n +2 SEALED | sha256sum --check --strict -)
    for f in "$@"; do chmod 0755 "$out/bin/$f"; done
    ;;
build-bar)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-apps -p athanor-controls --all-targets -- -D warnings \
                 && cargo clippy --locked -p athanor-bar --all-targets -- -D warnings \
                 && cargo test --locked -p athanor-apps \
                 && cargo test --locked -p athanor-controls \
                 && cargo test --locked -p athanor-bar \
                 && cargo build --release --locked -p athanor-bar \
                 && install -m 0755 /out/target/release/athanor-bar /out/bin/ \
                 && needed=$(readelf -d /out/bin/athanor-bar) \
                 && if grep -E "\(NEEDED\).*lib(gtk|gdk|adwaita)" <<<"$needed"; then \
                        echo "rig.sh: athanor-bar links GTK (doc_own_stack.md OS8)" >&2; exit 1; \
                    fi'
    ;;
build-control-center)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-services -p athanor-control-center --all-targets -- -D warnings \
                 && cargo clippy --locked -p athanor-controls --no-default-features --features sal --all-targets -- -D warnings \
                 && cargo test --locked -p athanor-services -p athanor-control-center \
                 && cargo test --locked -p athanor-controls --no-default-features --features sal \
                 && cargo build --release --locked -p athanor-control-center \
                 && install -m 0755 /out/target/release/athanor-control-center /out/bin/ \
                 && needed=$(readelf -d /out/bin/athanor-control-center) \
                 && if grep -E "\(NEEDED\).*lib(gtk|gdk|adwaita)" <<<"$needed"; then \
                        echo "rig.sh: athanor-control-center links GTK (doc_own_stack.md OS8)" >&2; exit 1; \
                    fi'
    ;;
build-settings)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-settings-core -p athanor-settings --all-targets -- -D warnings \
                 && cargo test --locked -p athanor-settings-core -p athanor-settings \
                 && cargo build --release --locked -p athanor-settings \
                 && install -m 0755 /out/target/release/athanor-settings /out/bin/ \
                 && needed=$(readelf -d /out/bin/athanor-settings) \
                 && if grep -E "\(NEEDED\).*lib(gtk|gdk|adwaita)" <<<"$needed"; then \
                        echo "rig.sh: athanor-settings links GTK (doc_settings.md SE2)" >&2; exit 1; \
                    fi'
    ;;
build-dock)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-apps -p athanor-dock --all-targets -- -D warnings \
                 && cargo test --locked -p athanor-apps -p athanor-dock \
                 && cargo build --release --locked -p athanor-dock \
                 && install -m 0755 /out/target/release/athanor-dock /out/bin/ \
                 && python3 -B forge/scripts/check_shim_link_order.py --without-gtk /out/bin/athanor-dock'
    ;;
build-launcher)
    mkdir -p "$out/bin" "$out/target"
    # ATHANOR_REQUIRE_QALC: the calculator's test runs the real qalc and may not skip here.
    # The decoder is built on its own: the workspace enables zbus' tokio runtime for the
    # shell, and glycin runs on zbus' async-io. Cargo unifies features within one command,
    # so a command that holds both packages does not compile glycin-core. The decoder's own
    # spec builds with -p, as here.
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -e ATHANOR_REQUIRE_QALC=1 -w /repo "$(build_image)" \
        bash -c 'set -euo pipefail
                 for packages in "-p athanor-search -p athanor-preview -p athanor-launcher" "-p athanor-preview-render"; do
                     cargo clippy --locked $packages --all-targets -- -D warnings
                     cargo test --locked $packages
                     cargo build --release --locked $packages
                 done
                 install -m 0755 /out/target/release/athanor-launcher /out/target/release/athanor-preview-render /out/bin/
                 python3 -B forge/scripts/check_shim_link_order.py --without-gtk /out/bin/athanor-launcher'
    ;;
build-library)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'set -euo pipefail
                 cargo clippy --locked -p athanor-library --all-targets -- -D warnings
                 cargo test --locked -p athanor-library
                 cargo build --release --locked -p athanor-library
                 install -m 0755 /out/target/release/athanor-library /out/bin/
                 python3 -B forge/scripts/check_shim_link_order.py --without-gtk /out/bin/athanor-library'
    ;;
dock-roundtrip)
    # BR7's knob none and the bar preset take the surface off screen, and visible brings it
    # back: cosmic-comp must keep the dock's connection across every round trip.
    seed_bar "$out/seed-dock-roundtrip" float top visible light
    in_rig "$(rig_image)" env GTK_A11Y=atspi RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=8 RIG_CONFIG_SEED=/out/seed-dock-roundtrip \
        RIG_DATA_OVERLAY=/repo/system/athanor-style/calmo/generated/cosmic \
        RIG_HOLD="python3 /repo/forge/test/shell/dock_roundtrip.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 dock-roundtrip -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec /out/bin/athanor-dock"
    ;;
shelld-e2e)
    rm -f "$out/shelld-e2e.log"
    in_rig "$(rig_image)" dbus-run-session -- python3 /repo/forge/test/shell/shelld_e2e.py
    ;;
bar-e2e)
    stage_greeter_icons
    seed_bar "$out/seed-bar-e2e" float top visible light
    # No favourites file: the first start imports the favourites and saves them (BR7).
    rm "$out/seed-bar-e2e/athanor/bar/favorites.toml"
    rm -f "$out/bar-e2e-logind.log"
    in_rig "$(rig_image)" env GTK_A11Y=atspi RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=8 RIG_CONFIG_SEED=/out/seed-bar-e2e \
        RIG_DATA_OVERLAY="$bar_overlay" \
        RIG_HOLD="python3 /repo/forge/test/shell/bar_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 bar-e2e -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec python3 /repo/forge/test/shell/bar_session.py --hang CanReboot --window --pinnable --respawn"
    ;;
bar-modules-e2e)
    stage_greeter_icons
    seed_bar "$out/seed-bar-modules-e2e" float top visible light
    rm -f "$out"/bar-modules-e2e-*.log
    in_rig "$(rig_image)" env GTK_A11Y=atspi RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=8 RIG_CONFIG_SEED=/out/seed-bar-modules-e2e \
        RIG_DATA_OVERLAY="$bar_overlay" \
        RIG_HOLD="python3 /repo/forge/test/shell/bar_modules_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 bar-modules-e2e -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec python3 /repo/forge/test/shell/bar_session.py --fixtures"
    ;;
dock-e2e)
    seed_bar "$out/seed-dock-e2e" float top visible light
    in_rig "$(rig_image)" env GTK_A11Y=atspi RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=8 RIG_CONFIG_SEED=/out/seed-dock-e2e \
        RIG_DATA_OVERLAY=/repo/system/athanor-style/calmo/generated/cosmic \
        RIG_HOLD="python3 /repo/forge/test/shell/dock_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 dock-e2e -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec python3 /repo/forge/test/shell/bar_session.py --client /out/bin/athanor-dock --window --pinnable ${session_unit[*]}"
    ;;
notifications-e2e)
    stage_greeter_icons
    seed_bar "$out/seed-notifications-e2e" float top visible light
    rm -f "$out/notifications-e2e-notifications.log"
    in_rig "$(rig_image)" env GTK_A11Y=atspi RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=8 \
        RIG_CONFIG_SEED=/out/seed-notifications-e2e \
        RIG_DATA_OVERLAY="$bar_overlay" \
        RIG_HOLD="python3 /repo/forge/test/shell/notifications_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 notifications-e2e -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec python3 /repo/forge/test/shell/bar_session.py --notifications --respawn"
    ;;
shield-e2e)
    stage_greeter_icons
    seed_bar "$out/seed-shield-e2e" float top visible light
    rm -f "$out/shield-e2e-logind.log"
    in_rig "$(rig_image)" env GTK_A11Y=atspi RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=8 \
        RIG_CONFIG_SEED=/out/seed-shield-e2e \
        RIG_DATA_OVERLAY="$bar_overlay" \
        RIG_HOLD="python3 /repo/forge/test/shell/shield_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 shield-e2e -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec python3 /repo/forge/test/shell/bar_session.py --notifications --trust-state downloaded"
    ;;
tray-e2e)
    require athanor-shelld build-shelld
    # Under athanor-sulphur the bar runs as its unit, whose layer surface the allow-list admits.
    unit=""
    if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
        require athanor-sulphur build-compositor
        unit=--unit
    fi
    stage_greeter_icons
    seed_bar "$out/seed-tray-e2e" float top visible light
    rm -f "$out/tray-e2e-tray.log" "$out/tray-e2e-shelld.log"
    in_rig "$(rig_image)" env GTK_A11Y=atspi RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=8 \
        RIG_CONFIG_SEED=/out/seed-tray-e2e ATHANOR_BAR_OPEN=tray \
        RIG_DATA_OVERLAY="$bar_overlay" \
        RIG_HOLD="python3 /repo/forge/test/shell/tray_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 tray-e2e -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec python3 /repo/forge/test/shell/bar_session.py $unit --tray --respawn"
    ;;
bar-idle)
    # #1765: a bar that redraws at every frame callback commits about 60 times a second and
    # keeps a CPU busy all day; #2034: a window's new title rebuilt and redrew the bar and the
    # dock. athanor-sulphur counts each client's commits (bar_idle.py).
    require athanor-sulphur build-compositor
    require athanor-dock build-dock
    stage_greeter_icons
    # Float shows the running entries in the dock, not in the bar, which no change of the
    # windows draws again; the bar preset shows them in the bar, with no dock. The button of
    # the client that shows them must follow the title (bar_idle.py's clients). Both presets
    # run; either failing fails the case.
    failed=()
    for preset in float bar; do
        named=athanor-dock
        if [ "$preset" = bar ]; then named=athanor-bar; fi
        seed_bar "$out/seed-bar-idle-$preset" "$preset" top visible light
        RIG_COMPOSITOR=athanor RIG_HEADLESS_OUTPUTS=2 in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 \
            RIG_SETTLE=8 RIG_CONFIG_SEED="/out/seed-bar-idle-$preset" RIG_DATA_OVERLAY="$bar_overlay" \
            RIG_HOLD="python3 /repo/forge/test/shell/bar_idle.py $named" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 "bar-idle-$preset" -- \
            bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                     && exec python3 /repo/forge/test/shell/bar_session.py --unit --window --beside athanor-dock" \
            || failed+=("$preset")
    done
    if [ "${#failed[@]}" -gt 0 ]; then
        echo "rig.sh bar-idle: FAIL under the preset(s) ${failed[*]}" >&2
        exit 1
    fi
    ;;
compositor-e2e)
    if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
        require athanor-sulphur build-compositor
    fi
    # The keyboard layouts from the configuration: two, so the switch shows.
    seed_keyboard "$out/compositor-e2e-seed"
    in_rig "$(rig_image)" env RIG_CONFIG_SEED=/out/compositor-e2e-seed \
        RIG_HOLD="python3 /repo/forge/test/shell/compositor_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 compositor-e2e -- \
        python3 /repo/forge/test/shell/cc_window.py 1
    ;;
launcher-e2e)
    # Every stage is its own scene: the fixtures differ, and each launcher starts fresh.
    # RIG_COMPOSITOR=athanor runs them under athanor-sulphur, the launcher as its unit (OS4).
    require athanor-launcher build-launcher
    if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
        require athanor-sulphur build-compositor
    fi
    for stage in e2e frozen-provider hostile no-localsearch tree command command-refused; do
        query="cc window" fixtures=""
        case $stage in
        e2e) query="2+2*3" ;;
        frozen-provider) fixtures=--frozen ;;
        hostile) query=gnp fixtures=--hostile ;;
        command) query=">ls" ;;
        command-refused) query='>"unclosed' ;;
        esac
        # bar_session.py appends to the launcher log: a run must not count the last one's lines.
        rm -f "$out/launcher-$stage-athanor-launcher.log"
        seed_bar "$out/seed-launcher-$stage" float top visible light
        in_rig "$(rig_image)" env GTK_A11Y=atspi RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=8 \
            RIG_CONFIG_SEED="/out/seed-launcher-$stage" \
            RIG_DATA_OVERLAY=/repo/system/athanor-style/calmo/generated/cosmic \
            ATHANOR_LAUNCHER_SHOW="$query" \
            RIG_HOLD="python3 /repo/forge/test/shell/launcher_e2e.py $stage" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 "launcher-$stage" -- \
            bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                     && python3 /repo/forge/test/shell/launcher_fixtures.py $fixtures \
                     && exec python3 /repo/forge/test/shell/bar_session.py --client athanor-launcher --log ${session_unit[*]}"
    done
    ;;
launcher-window-preview)
    # doc_launcher.md, LA6: a window's preview carries its thumbnail (Task 10's capture).
    require athanor-launcher build-launcher
    if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
        require athanor-sulphur build-compositor
    fi
    seed_bar "$out/seed-launcher-window-preview" float top visible light
    in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=8 RIG_CONFIG_SEED=/out/seed-launcher-window-preview \
        RIG_DATA_OVERLAY=/repo/system/athanor-style/calmo/generated/cosmic \
        ATHANOR_LAUNCHER_SHOW=cc-window-1 GTK_A11Y=atspi \
        RIG_HOLD="python3 /repo/forge/test/shell/launcher_e2e.py window-preview" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 launcher-window-preview -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec python3 /repo/forge/test/shell/bar_session.py --client athanor-launcher --window --log ${session_unit[*]}"
    in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/compare.py \
        /repo/forge/test/shell/golden/launcher-window-preview /out launcher-window-preview
    ;;
greeter-preview)
    stage_greeter_icons
    stage_hearth
    for variant in light dark light-hc dark-hc; do
        in_rig "$(rig_image)" "${with_greeter[@]}" env ATHANOR_GREETER_VARIANT="$variant" RIG_LOCALE=en_US.UTF-8 \
            RIG_DATA_OVERLAY=/out/greeter-icons \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1920 1080 1.0 "greeter-preview-$variant" -- \
            /out/bin/athanor-greeter-ui
    done
    echo "look at $out/greeter-preview-*.png"
    ;;
bar-preview)
    stage_greeter_icons
    # The three factory layouts, for the eye; the goldens are `surface bar`.
    while read -r preset panel dock; do
        seed_layout "$out/seed-bar-preview-$preset" "$preset" "$panel" "$dock"
        in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_CONFIG_SEED="/out/seed-bar-preview-$preset" \
            RIG_DATA_OVERLAY="$bar_overlay" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 "bar-preview-$preset" -- \
            /out/bin/athanor-bar
    done << 'EOF'
float top visible
bar bottom -
minimal top none
EOF
    echo "look at $out/bar-preview-*.png"
    ;;
atspi)
    if [ "${3:-}" = --matrix ]; then
        case ${2:-} in
        bar | bar-* | dock | launcher | control-center) ;;
        *) echo "rig.sh atspi: --matrix runs on bar, bar-<popover>, bar-modules, dock, launcher or control-center, not '${2:-}'" >&2; exit 2 ;;
        esac
        for appearance in light dark hc-light hc-dark; do
            for scale in 1.0 1.25 1.5; do
                if ! RIG_ATSPI_VARIANT=$appearance@$scale "${BASH_SOURCE[0]}" atspi "$2"; then
                    echo "rig.sh atspi $2 --matrix: FAIL in the variant $appearance@$scale" >&2
                    exit 1
                fi
            done
        done
        exit 0
    fi
    # A screen reader announces itself by setting IsEnabled; GTK exports its tree then.
    enable='busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true'
    # In Italian as well as English (doc_shell.md, section 7 item 3 and section 8 item 6): the
    # shipped catalog, and a node that must carry its Italian name, so an English tree fails.
    lang=(RIG_LOCALE=en_US.UTF-8)
    required=
    case "${3:-}" in
    '' | it) ;;
    *) echo "atspi: the language is 'it' or none, not '$3'" >&2; exit 2 ;;
    esac
    if [ "${3:-}" = it ] && [ "${2:-}" = gallery ]; then
        # The gallery takes its language from --lang; "Pulsanti" is its Italian page.
        required=Pulsanti
        lang=(RIG_LOCALE=it_IT.UTF-8)
    elif [ "${3:-}" = it ]; then
        declare -A italian=([greeter]="athanor-greeter-ui Immagine di sistema verificata"
            [greeter-sessions]="athanor-greeter-ui Immagine di sistema verificata"
            [chooser]="athanor-layout-chooser Isola" [bar]="athanor-bar Alimentazione"
            [bar-audio]="athanor-bar Audio" [bar-battery]="athanor-bar Batteria"
            [bar-network]="athanor-bar Modalità aereo" [bar-bluetooth]="athanor-bar Dispositivi vicini"
            [dock]="athanor-dock Avvio applicazioni" [launcher]="athanor-launcher Cerca"
            [library]="athanor-library Cerca applicazioni"
            [switcher]="athanor-switcher Selettore delle finestre"
            [polkit-agent]="athanor-polkit-agent Autenticazione richiesta"
            [settings-accessibility]="athanor-settings Tasti permanenti"
            [settings-keyboard]="athanor-settings Tasto Compose"
            [settings-mouse]="athanor-settings Tocca per fare clic"
            [lock]="athanor-lock Sospendi"
            [control-center]="athanor-control-center Centro di controllo")
        key=${2:-}
        # A popover's own name where it has one, else the bar's, which its tree holds too.
        case "$key" in bar-*) [ -n "${italian[$key]:-}" ] || key=bar ;; esac
        [ -n "${italian[$key]:-}" ] || { echo "atspi ${2:-} has no Italian check" >&2; exit 2; }
        read -r component required <<< "${italian[$key]}"
        in_rig "$(rig_image)" bash -c "mkdir -p /out/locale/it &&
            msgfmt --check -o /out/locale/it/$component.mo /repo/forge/specs/$component/$component-1.0.0/po/it.po"
        lang=(RIG_LOCALE=it_IT.UTF-8 ATHANOR_I18N_CATALOG="/out/locale/it/$component.mo")
    fi
    case "${2:-}" in
    greeter | greeter-sessions)
        # 7 interactive widgets: back to the list, password, sign in, contrast, three power
        # chips; and the seal, which names the badge a verified state backs (doc_shell.md,
        # section 7, item 3). greeter-sessions adds the session menu, an eighth (SN14).
        prefix=("${with_greeter[@]}") controls=7
        if [ "$2" = greeter-sessions ]; then
            prefix=("${with_sessions[@]}") controls=8
        fi
        stage_hearth
        RIG_PTRACE=$greeter_ptrace in_rig "$(rig_image)" "${prefix[@]}" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE=6 \
            ATSPI_REQUIRED_NAME="${required:-System image verified}" ATSPI_TRANSCRIPT="/out/atspi-$2${3:+-$3}.json" \
            RIG_HOLD="python3 /repo/forge/test/shell/atspi_check.py athanor-greeter-ui $controls" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 "atspi-$2" -- \
            bash -c "$enable && exec python3 /repo/forge/test/shell/bar_session.py --client $greeter_bin ${session_unit[*]}"
        surface_not_closed atspi "$2" "atspi-$2"
        in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/atspi_compare.py \
            "/repo/forge/test/shell/golden/atspi/atspi-$2${3:+-$3}.json" "/out/atspi-$2${3:+-$3}.json"
        ;;
    chooser)
        # 8 interactive widgets under the float preset: three styles, two panel edges, three docks.
        # ATHANOR_CHOOSER_BIN runs another chooser in the same scene. The transcript, every
        # node's role, name, states and value, must hold all the reference holds: the GTK
        # chooser's, recorded before the chooser was ported to athanor-sal (OS8). GTK's chooser
        # is gone, so the reference is not recorded again; a change of the chooser's tree
        # changes it by hand, in the pull request that says why.
        bin=${ATHANOR_CHOOSER_BIN:-/out/bin/athanor-layout-chooser}
        unit_words "$bin"
        transcript=atspi-chooser${3:+-$3}.json
        in_rig "$(rig_image)" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE=6 \
            ATSPI_REQUIRED_NAME="$required" ATSPI_TRANSCRIPT="/out/$transcript" \
            RIG_HOLD="python3 /repo/forge/test/shell/atspi_check.py ${bin##*/} 8" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 atspi-chooser -- \
            bash -c "$enable && exec $(printf '%q ' "${UNIT_CMD[@]}")"
        surface_not_closed atspi chooser atspi-chooser
        in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/atspi_compare.py \
            "/repo/forge/test/shell/golden/atspi/$transcript" "/out/$transcript"
        ;;
    gallery)
        # One tree per page of cases.py gallery-pages, read with the gallery started on that page
        # (--page): a hidden page exposes no node. Each holds the page toggles, at least one per
        # page, the page's controls and, in the toolkit's, the title bar's two buttons.
        # ATHANOR_GALLERY_BIN runs the GTK twin (forge/test/shell/gallery_gtk.py), or the toolkit's
        # gallery by default; each page's transcript must hold all its reference holds, the GTK
        # twin's, recorded (OS8), and a page with no transcript or no reference fails.
        # To record them again, copy <out>/atspi-gallery-<page>[-it].json of a GTK run into golden/atspi/.
        bin=${ATHANOR_GALLERY_BIN:-/out/bin/athanor-sal-gallery}
        if [ -z "${ATHANOR_GALLERY_BIN:-}" ]; then require athanor-sal-gallery build-toolkit; fi
        # An assignment, so that set -e stops on a failure of cases.py; no page would compare the
        # transcripts of an earlier run.
        listing=$(python3 -B "$rig/cases.py" gallery-pages)
        if [ -z "$listing" ]; then
            echo "rig.sh atspi gallery: cases.py gallery-pages lists no page" >&2
            exit 1
        fi
        mapfile -t pages < <(cut -f1 <<<"$listing")
        for page in "${pages[@]}"; do
            transcript=atspi-gallery-$page${3:+-$3}.json
            rm -f "$out/$transcript"
            in_rig "$(rig_image)" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE=6 \
                ATSPI_REQUIRED_NAME="$required" ATSPI_TRANSCRIPT="/out/$transcript" \
                RIG_HOLD="python3 /repo/forge/test/shell/atspi_check.py ${bin##*/} ${#pages[@]}" \
                dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 "atspi-gallery-$page" -- \
                bash -c "$enable && exec $bin --page $page --lang ${3:-en}"
        done
        in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/atspi_compare.py \
            --gallery /repo/forge/test/shell/golden/atspi /out "${3:-en}"
        ;;
    toolkit-chooser)
        # The same 8 choices in athanor-sal's chooser, under athanor-sulphur, through
        # AccessKit (doc_own_stack.md, C1 task 1).
        require athanor-sulphur build-compositor
        require athanor-sal-chooser build-toolkit
        RIG_COMPOSITOR=athanor in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=6 \
            RIG_HOLD="python3 /repo/forge/test/shell/atspi_check.py athanor-sal-chooser 8" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 atspi-toolkit-chooser -- \
            bash -c "$enable && exec /out/bin/athanor-sal-chooser"
        ;;
    bar-modules)
        # 12 interactive widgets under float with every fixture: the 8 of `bar`, and audio,
        # Bluetooth, network and battery. The fixtures start first, so the settle is longer.
        # Under athanor-sulphur 11: as in `bar`, workspaces is hidden.
        widgets=12
        if [ "${RIG_COMPOSITOR:-}" = athanor ]; then widgets=11; fi
        stage_greeter_icons
        seed_bar "$out/seed-atspi-bar-modules" float top visible light
        atspi_variant "$out/seed-atspi-bar-modules"
        in_rig "$(rig_image)" env GTK_A11Y=atspi "${variant_env[@]}" RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=12 RIG_CONFIG_SEED=/out/seed-atspi-bar-modules \
            RIG_DATA_OVERLAY="$bar_overlay" \
            RIG_HOLD="python3 /repo/forge/test/shell/atspi_check.py athanor-bar $widgets" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 atspi-bar-modules -- \
            bash -c "$enable && exec python3 /repo/forge/test/shell/bar_session.py --fixtures ${session_unit[*]}"
        surface_not_closed atspi bar-modules atspi-bar-modules
        ;;
    bar | bar-*)
        # 8 interactive widgets under float: workspaces, applications, clock, input source,
        # accessibility, tiling, power, the shield. Under athanor-sulphur the bar runs as its
        # unit, or the compositor closes its surface on the top layer (OS4, C1 task 7), and shows
        # 7: tiling through athanor_workspace_tiling_v1, and decision 28 of doc_own_stack.md
        # hides workspaces (#835). bar-<popover>, any bar surface of
        # capture_bar's but bar-popups, opens that popover in bar_scene's scene, whose tree the
        # Orca walk of `bar` never reaches; at least the same widgets, and the popover's. The
        # clock's is bar-calendar.
        # To record it again, copy <out>/atspi-<surface>[-it].json of a GTK run into golden/atspi/.
        unit='' widgets=8 own=() open='' preset=float panel=top dock=visible settle=8 stable='' scene_args=()
        if [ "$2" != bar ]; then bar_scene "$2"; fi
        # A popover whose tree holds a name of its own requires it, as the Italian check does.
        case "$2" in
        bar-network) required=${required:-Airplane mode} ;;
        bar-bluetooth) required=${required:-Nearby devices} ;;
        esac
        if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
            require athanor-sulphur build-compositor
            unit=--unit widgets=7 own=(--own-compositor "$preset" - "${3:-en}")
        fi
        opened=()
        if [ -n "$open" ]; then opened=(ATHANOR_BAR_OPEN="$open"); fi
        stage_greeter_icons
        seed_bar "$out/seed-atspi-$2" "$preset" "$panel" "$dock" light
        atspi_variant "$out/seed-atspi-$2"
        in_rig "$(rig_image)" env GTK_A11Y=atspi "${variant_env[@]}" "${lang[@]}" RIG_SETTLE="$settle" RIG_STABLE="$stable" \
            RIG_CONFIG_SEED="/out/seed-atspi-$2" RIG_DATA_OVERLAY="$bar_overlay" ATSPI_REQUIRED_NAME="$required" "${opened[@]}" \
            ATSPI_TRANSCRIPT="/out/atspi-$2${3:+-$3}.json" \
            RIG_HOLD="python3 /repo/forge/test/shell/atspi_check.py athanor-bar $widgets" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 "atspi-$2" -- \
            bash -c "$enable && exec python3 /repo/forge/test/shell/bar_session.py $unit --client /out/bin/athanor-bar ${scene_args[*]}"
        surface_not_closed atspi "$2" "atspi-$2"
        # The tree must hold all the reference holds, the cosmic-comp bar's, recorded; under
        # athanor-sulphur the buttons decision 28 hides are exempt under its float preset (`own`).
        in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/atspi_compare.py \
            "/repo/forge/test/shell/golden/atspi/atspi-$2${3:+-$3}.json" "/out/atspi-$2${3:+-$3}.json" "${own[@]}"
        ;;
    dock)
        # 4 interactive widgets under float: launcher, workspaces, the pinned COSMIC
        # Settings of the seed, applications. Under athanor-sulphur 3: decision 28 hides
        # workspaces (#835). The reference, athanor-sal's dock under
        # cosmic-comp, holds all the GTK dock's held (dock plan task 7); to record it again,
        # copy <out>/atspi-dock[-it].json of a cosmic-comp run into golden/atspi/.
        transcript=atspi-dock${3:+-$3}.json widgets=4 own=()
        if [ "${RIG_COMPOSITOR:-}" = athanor ]; then widgets=3 own=(--own-compositor - visible "${3:-en}"); fi
        seed_bar "$out/seed-atspi-dock" float top visible light
        atspi_variant "$out/seed-atspi-dock"
        in_rig "$(rig_image)" env GTK_A11Y=atspi "${variant_env[@]}" "${lang[@]}" RIG_SETTLE=8 RIG_CONFIG_SEED=/out/seed-atspi-dock \
            ATSPI_REQUIRED_NAME="$required" ATSPI_TRANSCRIPT="/out/$transcript" \
            RIG_HOLD="python3 /repo/forge/test/shell/atspi_check.py athanor-dock $widgets" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 atspi-dock -- \
            bash -c "$enable && exec python3 /repo/forge/test/shell/bar_session.py --client /out/bin/athanor-dock ${session_unit[*]}"
        surface_not_closed atspi dock atspi-dock
        in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/atspi_compare.py \
            "/repo/forge/test/shell/golden/atspi/$transcript" "/out/$transcript" "${own[@]}"
        ;;
    launcher)
        # 1 interactive widget by atspi_check.py's list of roles: the entry, named "Search".
        # The list ("Results") and its rows are not in that list; GTK's header row has no
        # name, while Sal's heading is named; launcher_e2e.py reads the rows' names from the tree.
        # To record it again, copy <out>/atspi-launcher[-it].json of a cosmic-comp run into golden/atspi/.
        seed_bar "$out/seed-atspi-launcher" float top visible light
        # The entry takes the focus on show under athanor-sulphur; cosmic-comp leaves it
        # unfocused (the recorded reference holds no "focused" on it), so no ring is asked for.
        if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
            atspi_variant "$out/seed-atspi-launcher" ring
        else
            atspi_variant "$out/seed-atspi-launcher"
        fi
        in_rig "$(rig_image)" env GTK_A11Y=atspi "${variant_env[@]}" "${lang[@]}" RIG_SETTLE=8 RIG_CONFIG_SEED=/out/seed-atspi-launcher \
            ATHANOR_LAUNCHER_SHOW="cc window" ATSPI_REQUIRED_NAME="$required" ATSPI_TRANSCRIPT="/out/atspi-launcher${3:+-$3}.json" \
            RIG_HOLD="python3 /repo/forge/test/shell/atspi_check.py athanor-launcher 1" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 atspi-launcher -- \
            bash -c "$enable && python3 /repo/forge/test/shell/launcher_fixtures.py \
                     && exec python3 /repo/forge/test/shell/bar_session.py --client athanor-launcher ${session_unit[*]}"
        surface_not_closed atspi launcher atspi-launcher
        in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/atspi_compare.py \
            "/repo/forge/test/shell/golden/atspi/atspi-launcher${3:+-$3}.json" "/out/atspi-launcher${3:+-$3}.json"
        ;;
    library)
        # 1 interactive widget by atspi_check.py's list of roles: the search field, named
        # "Search applications", focused at show. The sidebar ("Views"), the grid
        # ("Applications") and their rows are lists, outside that list; the transcript holds them.
        # It has no GTK version, so the reference is its own first run under athanor-sulphur
        # (doc_launcher.md LA7, "Its reference transcript"): copy <out>/atspi-library[-it].json
        # into golden/atspi/ to record it again.
        if [ "${RIG_COMPOSITOR:-}" != athanor ]; then
            echo "rig.sh atspi library: runs under athanor-sulphur only (RIG_COMPOSITOR=athanor; doc_launcher.md LA12, Sulphur alone)" >&2
            exit 2
        fi
        seed_bar "$out/seed-atspi-library" float top visible light
        atspi_variant "$out/seed-atspi-library" ring
        in_rig "$(rig_image)" env "${variant_env[@]}" "${lang[@]}" RIG_SETTLE=8 RIG_CONFIG_SEED=/out/seed-atspi-library RIG_DATA_OVERLAY=/var/lib/flatpak/exports/share \
            ATHANOR_LIBRARY_SHOW= ATSPI_REQUIRED_NAME="$required" ATSPI_TRANSCRIPT="/out/atspi-library${3:+-$3}.json" \
            RIG_HOLD="python3 /repo/forge/test/shell/atspi_check.py athanor-library 1" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 atspi-library -- \
            bash -c "$enable && python3 /repo/forge/test/shell/launcher_fixtures.py --group --flatpak \
                     && exec python3 /repo/forge/test/shell/bar_session.py --client athanor-library ${session_unit[*]}"
        surface_not_closed atspi library atspi-library
        in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/atspi_compare.py \
            "/repo/forge/test/shell/golden/atspi/atspi-library${3:+-$3}.json" "/out/atspi-library${3:+-$3}.json"
        ;;
    switcher)
        # doc_overview.md OV25 and OV28 step 3: the card held open by Alt+Tab, on cc-window-2 of
        # three windows, with the selected row focused at map; its rows are list items, outside
        # atspi_check.py's list of roles, so the window's name is required instead. Nested in
        # sway, whose keyboard Sulphur reads as physical: an Alt held on wtype's does not reach
        # the card (switcher_e2e.py). It has no GTK version, so the reference is its own first
        # run: copy <out>/atspi-switcher[-it].json into golden/atspi/ to record it again.
        export RIG_COMPOSITOR=athanor
        require athanor-switcher build-switcher
        require athanor-sulphur build-compositor
        require cc-probe build-compositor-client
        in_rig "$(rig_image)" env "${lang[@]}" RIG_SETTLE=2 RIG_NESTED=1 \
            ATSPI_REQUIRED_NAME="${required:-Window switcher}" ATSPI_TRANSCRIPT="/out/atspi-switcher${3:+-$3}.json" \
            RIG_HOLD="python3 -B /repo/forge/test/shell/switcher_e2e.py --hold python3 -B /repo/forge/test/shell/atspi_check.py athanor-switcher 0" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 atspi-switcher -- \
            bash -c "$enable && exec python3 /repo/forge/test/shell/cc_window.py 1"
        in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/atspi_compare.py \
            "/repo/forge/test/shell/golden/atspi/atspi-switcher${3:+-$3}.json" "/out/atspi-switcher${3:+-$3}.json"
        ;;
    polkit-agent)
        # doc_lock_and_prompts.md, LP11, and doc_accessibility.md, AX11 and AX13: the dialog of
        # polkit_agent_session.py, an alert dialog described by the action's message, with 5
        # interactive widgets: the identity drop-down, the password field, Details, Cancel and
        # Authenticate. atspi_check.py fails a password field that gives out more than the
        # invisible character. It has no GTK version, so the reference is its own first run under
        # athanor-sulphur: copy <out>/atspi-polkit-agent[-it].json into golden/atspi/ to record it
        # again.
        # Under athanor-sulphur alone, whose allow-list grants the agent its layer.
        export RIG_COMPOSITOR=athanor
        require athanor-polkit-agent build-polkit-agent
        require athanor-sulphur build-compositor
        in_rig "$(rig_image)" "${with_account[@]}" env "${lang[@]}" RIG_SETTLE=6 \
            ATSPI_REQUIRED_NAME="$required" ATSPI_TRANSCRIPT="/out/atspi-polkit-agent${3:+-$3}.json" \
            RIG_HOLD="python3 /repo/forge/test/shell/atspi_check.py athanor-polkit-agent 5" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 atspi-polkit-agent -- \
            bash -c "$enable && exec python3 -B /repo/forge/test/shell/polkit_agent_session.py"
        surface_not_closed atspi polkit-agent atspi-polkit-agent
        in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/atspi_compare.py \
            "/repo/forge/test/shell/golden/atspi/atspi-polkit-agent${3:+-$3}.json" "/out/atspi-polkit-agent${3:+-$3}.json"
        ;;
    settings-*)
        # doc_settings.md SE25: Settings opened on a page by Show (settings_show.py), with at
        # least the page's interactive widgets and a name its tree holds in English, from the
        # table below; a page without a line has no AT-SPI check. Accessibility (SE18,
        # doc_accessibility.md AX2): 15, the search, ten switches, the text and cursor sizes and
        # the two delays. Keyboard (SE15): 158, the search, the layouts, the compose key, the two
        # repeat sliders, the system keyboard and the shortcuts; its recording and refused states
        # are English only. Mouse and Touchpad (SE16): 17, the search, six mouse rows and ten
        # touchpad rows. Sal's alone: copy <out>/atspi-<surface>[-it].json into golden/atspi/ to
        # record it again.
        declare -A settings_atspi=([accessibility]="15 Sticky keys" [keyboard]="158 Compose key"
            [mouse]="17 Tap to click")
        page=${2#settings-} step=()
        case "$page" in
        keyboard-recording | keyboard-refused) step=(--do "${page#keyboard-}") page=keyboard ;;
        esac
        if [ -z "$page" ] || [ -z "${settings_atspi[$page]:-}" ]; then
            echo "rig.sh atspi: no AT-SPI check for '$2'; usage: rig.sh atspi settings-<page>, a page of settings_atspi, or keyboard-recording or keyboard-refused" >&2
            exit 2
        fi
        read -r least english <<< "${settings_atspi[$page]}"
        export RIG_COMPOSITOR=athanor
        require athanor-settings build-settings
        require athanor-sulphur build-compositor
        seed_settings "$out/seed-atspi-settings"
        in_rig "$(rig_image)" env "${lang[@]}" RIG_SETTLE=4 RIG_CONFIG_SEED=/out/seed-atspi-settings \
            ATSPI_REQUIRED_NAME="${required:-$english}" ATSPI_TRANSCRIPT="/out/atspi-$2${3:+-$3}.json" \
            RIG_HOLD="python3 /repo/forge/test/shell/settings_show.py $page ${step[*]} -- python3 /repo/forge/test/shell/atspi_check.py athanor-settings $least" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1920 1080 1.0 "atspi-$2" -- \
            bash -c "$enable && exec python3 /repo/forge/test/shell/bar_session.py --client athanor-settings --unit"
        surface_not_closed atspi "$2" "atspi-$2"
        in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/atspi_compare.py \
            "/repo/forge/test/shell/golden/atspi/atspi-$2${3:+-$3}.json" "/out/atspi-$2${3:+-$3}.json"
        ;;
    lock)
        # doc_lock_and_prompts.md, LP6 and LP11, and doc_accessibility.md, AX13: the locked
        # screen of lock_session.py, with 6 interactive widgets: the password field, the layout
        # chip, the accessibility menu's button, Suspend, Restart and Power Off; the status's
        # labels are not. atspi_check.py fails a password field that gives out more than
        # the invisible character. Sal's alone: copy <out>/atspi-lock[-it].json into
        # golden/atspi/ to record it again. Nested in sway, as its goldens are (capture_lock).
        export RIG_COMPOSITOR=athanor
        require athanor-lock build-lock
        require athanor-sulphur build-compositor
        in_rig "$(rig_image)" "${lock_account[@]}" env "${lang[@]}" RIG_SETTLE=6 RIG_NESTED=1 \
            ATSPI_REQUIRED_NAME="$required" ATSPI_TRANSCRIPT="/out/atspi-lock${3:+-$3}.json" \
            RIG_HOLD="python3 /repo/forge/test/shell/atspi_check.py athanor-lock 6" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 atspi-lock -- \
            bash -c "$enable && exec python3 -B /repo/forge/test/shell/lock_session.py"
        in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/atspi_compare.py \
            "/repo/forge/test/shell/golden/atspi/atspi-lock${3:+-$3}.json" "/out/atspi-lock${3:+-$3}.json"
        ;;
    control-center)
        # One tree per page, read with the control center opened on it by Show(page) as the
        # bar's button and the shell do (cc_show.py), against system_fixtures.py: the panel
        # (doc_control_center.md, CC13), then the network, Bluetooth, sound and battery pages
        # (CC5). Each page's minimum is the count of cases.py control-center-pages; the panel's
        # root group carries "Control center", the name the Italian run requires translated.
        # ATHANOR_CONTROL_CENTER_BIN runs another control center, athanor-sal's, whose trees
        # must hold all the GTK control center's hold (OS8).
        # To record them again, copy <out>/atspi-control-center-<page>[-it].json of a GTK run
        # into golden/atspi/.
        bin=${ATHANOR_CONTROL_CENTER_BIN:-athanor-control-center}
        stage_greeter_icons
        listing=$(python3 -B "$rig/cases.py" control-center-pages)
        while IFS=$'\t' read -r page widgets _tabs; do
            transcript=atspi-control-center-$page${3:+-$3}.json
            rm -f "$out/$transcript"
            seed_bar "$out/seed-atspi-control-center" float top visible light
            atspi_variant "$out/seed-atspi-control-center"
            in_rig "$(rig_image)" env GTK_A11Y=atspi "${variant_env[@]}" "${lang[@]}" RIG_SETTLE=12 \
                RIG_CONFIG_SEED=/out/seed-atspi-control-center RIG_DATA_OVERLAY="$bar_overlay" \
                ATSPI_REQUIRED_NAME="$([ "$page" = panel ] && echo "$required")" ATSPI_TRANSCRIPT="/out/$transcript" \
                RIG_HOLD="python3 /repo/forge/test/shell/cc_show.py $page -- python3 /repo/forge/test/shell/atspi_check.py ${bin##*/} $widgets" \
                dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 "atspi-control-center-$page" -- \
                bash -c "$enable && exec python3 /repo/forge/test/shell/bar_session.py --client $(printf %q "$bin") --fixtures ${session_unit[*]}"
            surface_not_closed atspi control-center "atspi-control-center-$page"
            # The variant says the scheme the Dark mode tile reports (atspi_compare.for_variant).
            in_rig "$(rig_image)" env ATSPI_VARIANT="${RIG_ATSPI_VARIANT:-}" \
                python3 -B /repo/forge/test/shell/atspi_compare.py \
                "/repo/forge/test/shell/golden/atspi/$transcript" "/out/$transcript"
        done <<<"$listing"
        ;;
    *)
        echo "rig.sh atspi: unknown surface '${2:-}'" >&2
        exit 2
        ;;
    esac
    ;;
orca)
    # doc_own_stack.md, OS8: Orca's speech transcript for a scripted walk through a surface, in
    # English and in Italian, must hold every utterance of the GTK surface's, recorded first in
    # golden/orca/; the chooser's was recorded before its port to athanor-sal and is not recorded
    # again. ATHANOR_CHOOSER_BIN runs another chooser, athanor-sal's. The rig stage installs
    # Orca and wtype; the published rig carries them since the image pinned by #974, and
    # shell-surfaces.yml compares every transcript (#954).
    # To record it again, copy <out>/orca-<surface>[-it].txt of a GTK run into golden/orca/.
    # The reference is the cosmic-comp transcript, but for the launcher's and the dock's (see
    # their walks): under RIG_COMPOSITOR=athanor the same command runs the walk under athanor-sulphur, the clients
    # with a grant as their units and orca_walk.py's wtype as rig-wtype.service, and
    # orca_compare.py names each poorer line. The chooser and the gallery are windows, which need
    # no grant, so they run as they are.
    case "${2:-}" in
    chooser) component=athanor-layout-chooser ;;
    dock) component=athanor-dock ;;
    gallery) component= ;;
    bar | bar-*) component=athanor-bar ;;
    launcher) component=athanor-launcher ;;
    library) component=athanor-library ;;
    switcher) component=athanor-switcher ;;
    polkit-agent) component=athanor-polkit-agent ;;
    greeter | greeter-sessions) component=athanor-greeter-ui ;;
    control-center) component=athanor-control-center ;;
    lock) component=athanor-lock ;;
    *) echo "rig.sh orca: the surface is 'chooser', 'dock', 'gallery', 'bar', 'bar-<popover>', 'launcher', 'library', 'switcher', 'polkit-agent', 'greeter', 'greeter-sessions', 'control-center' or 'lock', not '${2:-}'" >&2; exit 2 ;;
    esac
    unit=
    if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
        require athanor-sulphur build-compositor
        unit=--unit
    fi
    lang=(RIG_LOCALE=en_US.UTF-8)
    case "${3:-}" in
    '') ;;
    it)
        if [ -z "$component" ]; then
            lang=(RIG_LOCALE=it_IT.UTF-8)
        else
            in_rig "$(rig_image)" bash -c "mkdir -p /out/locale/it && msgfmt --check -o /out/locale/it/$component.mo \
                /repo/forge/specs/$component/$component-1.0.0/po/it.po"
            lang=(RIG_LOCALE=it_IT.UTF-8 ATHANOR_I18N_CATALOG="/out/locale/it/$component.mo")
        fi
        ;;
    *) echo "rig.sh orca: the language is 'it' or none, not '$3'" >&2; exit 2 ;;
    esac
    if ! in_rig "$(rig_image)" rpm -q orca wtype; then
        echo "rig.sh orca: $(rig_image) has no Orca; build the Containerfile's rig stage and name it in ATHANOR_RIG_IMAGE" >&2
        exit 1
    fi
    enable='busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true'
    reference=orca-$2${3:+-$3}.txt own=()
    transcript=$reference
    case "$2" in
    chooser)
        bin=${ATHANOR_CHOOSER_BIN:-/out/bin/athanor-layout-chooser}
        # Ten controls, Minimize, Close and the eight choices; the eleventh Tab comes back round.
        in_rig "$(rig_image)" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE=6 \
            RIG_HOLD="python3 /repo/forge/test/shell/orca_walk.py /out/$transcript Tab*11" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 orca-chooser -- \
            bash -c "$enable && exec $bin"
        ;;
    gallery)
        # One walk per page, started on that page (--page), whose toggle holds the focus in both
        # galleries: Space selects the page, then one Tab for each page toggle after it and for
        # each control of the page (cases.py gallery-pages; from the menus page's button, past
        # the page row, no toggle: GALLERY_WALKS_FROM_A_CONTROL). The walks follow one another in
        # the transcript, in the order of the pages. ATHANOR_GALLERY_BIN runs the GTK twin.
        # The toolkit's walks make one Tab more, which leaves the page for its title bar's
        # Minimize, where every walk must end (orca_compare.py --walks): a control added to a
        # page without its count, or a count without its control, ends a walk elsewhere. The
        # GTK twin's cannot: Tab steps through its flow box's tiles (differing by design from
        # Sal's single-Tab-stop grid, doc_launcher.md LA7, #1768) and its list's rows, and wraps
        # to the first page toggle, whose state is read with it.
        bin=${ATHANOR_GALLERY_BIN:-/out/bin/athanor-sal-gallery}
        extra=0
        if [ -z "${ATHANOR_GALLERY_BIN:-}" ]; then
            require athanor-sal-gallery build-toolkit
            extra=1
        fi
        rm -f "$out/$transcript"
        while IFS=$'\t' read -r page tabs; do
            tabs=$((tabs + extra))
            in_rig "$(rig_image)" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE=6 \
                RIG_HOLD="python3 /repo/forge/test/shell/orca_walk.py /out/orca-gallery-$page.txt space Tab*$tabs" \
                dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 orca-gallery -- \
                bash -c "$enable && exec $bin --page $page --lang ${3:-en}"
            cat "$out/orca-gallery-$page.txt" >> "$out/$transcript"
        done < <(python3 -B "$rig/cases.py" gallery-pages)
        if [ "$extra" = 1 ]; then
            in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/orca_compare.py --walks "/out/$transcript"
        fi
        ;;
    lock)
        # doc_lock_and_prompts.md, LP6, and doc_accessibility.md, AX13: the locked screen, nested
        # in sway as capture_lock runs it, since Sulphur reads no virtual keyboard while locked
        # and the lock has no GTK twin. orca_lock.py presses the keys on sway's keyboard and
        # checks the transcript against the lock's own names; orca_compare.py then holds it to
        # its first run's, golden/orca/orca-lock[-it].txt: copy <out>/orca-lock[-it].txt there
        # to record it again. Two layouts, us and it, so the chip switches.
        if [ -z "$unit" ]; then
            echo "rig.sh orca lock: run it as RIG_COMPOSITOR=athanor rig.sh orca lock" >&2
            exit 2
        fi
        require athanor-lock build-lock
        seed_keyboard "$out/seed-orca-lock"
        in_rig "$(rig_image)" "${lock_account[@]}" env "${lang[@]}" RIG_SETTLE=6 RIG_NESTED=1 \
            RIG_CONFIG_SEED=/out/seed-orca-lock \
            RIG_HOLD="python3 -B /repo/forge/test/shell/orca_lock.py /out/$transcript" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 orca-lock -- \
            bash -c "$enable && exec sleep 600"
        ;;
    dock)
        # The reference is athanor-sal's dock under athanor-sulphur less Orca's key echoes, which
        # holds all the GTK dock's transcript held but the button decision 28 hides (dock
        # plan task 7); cosmic-comp 1.11 does not
        # speak the dock's Shift+F10 menu, so the walk runs under athanor-sulphur only.
        if [ -z "$unit" ]; then
            echo "rig.sh orca dock: run it as RIG_COMPOSITOR=athanor rig.sh orca dock" >&2
            exit 2
        fi
        # orca_dock.py runs the test window and a minimised second app, then starts the dock
        # again. A layer surface takes the keyboard on a click or on Ctrl+Alt+Tab (AX7), not
        # when it maps, so the walk starts with that key. The dock shows five buttons (Workspaces
        # is hidden, decision 28, and the reference does not hold it): Tab*7 goes
        # round to the test window, whose menu Shift+F10 opens, the arrows walk, and Escape
        # closes, and orca_dock.py fails the walk unless the first button Orca says after Escape
        # is the one whose menu closed (AX7). KP_Enter, "where am I", is Orca's own command,
        # which reaches Orca through the keyboard monitor; orca_dock.py fails the walk when Orca
        # does not answer.
        seed_bar "$out/seed-orca-dock" float top visible light
        walk=(ctrl+alt+Tab Tab*7 KP_Enter shift+F10 Down*4 Escape)
        in_rig "$(rig_image)" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE=8 RIG_CONFIG_SEED=/out/seed-orca-dock \
            RIG_HOLD="python3 /repo/forge/test/shell/orca_dock.py athanor-dock /out/$transcript ${walk[*]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 orca-dock -- \
            bash -c "$enable && exec python3 /repo/forge/test/shell/bar_session.py $unit --client /out/bin/athanor-dock --window --pinnable --respawn"
        surface_not_closed orca dock orca-dock
        ;;
    bar)
        # Eight modules under float, one button each: Workspaces, Applications, Clock, Input
        # source, Accessibility, Tiling, Power, the Shield (as `atspi bar`; under athanor-sulphur
        # decision 28 hides Workspaces, exempt through `own`). Under cosmic-comp the seven Tabs go
        # from the first to the eighth. Under athanor-sulphur Ctrl+Alt+Tab reaches Applications and
        # the seven Tabs go round the seven buttons left, Input source among them.
        stage_greeter_icons
        seed_bar "$out/seed-orca-bar" float top visible light
        walk=(Tab*7)
        if [ -n "$unit" ]; then
            own=(--own-compositor float - "${3:-en}")
            walk=(ctrl+alt+Tab "${walk[@]}")
        fi
        in_rig "$(rig_image)" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE=8 RIG_CONFIG_SEED=/out/seed-orca-bar \
            RIG_DATA_OVERLAY="$bar_overlay" \
            RIG_HOLD="python3 /repo/forge/test/shell/orca_walk.py /out/$transcript ${walk[*]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 orca-bar -- \
            bash -c "$enable && exec python3 /repo/forge/test/shell/bar_session.py $unit"
        # As `atspi bar`: GTK keeps exporting the tree of a surface the compositor closed, so
        # the walk alone would read a bar that is not on screen.
        surface_not_closed orca bar orca-bar
        ;;
    bar-*)
        # bar-<popover>: the popover of `atspi bar-<popover>`, open in bar_scene's scene, holds
        # the keyboard on its first control; the walk takes one Tab for each control, the last
        # coming back round to the first, and the arrows within a group of radios (the GTK
        # references' controls: the calendar's four arrows and its grid, the input sources'
        # two radios, four switches and the five colour filters, five actions). bar-running:
        # the bar preset's running window; Tab reaches its entry after the openers, Shift+F10
        # opens the entry's menu, the arrows walk it and Escape closes it, back on the entry
        # (AX7). A module's walk is one line here; under athanor-sulphur the surface takes the
        # keyboard on Ctrl+Alt+Tab (AX7), which the walk starts with.
        open='' preset=float panel=top dock=visible settle=8 stable='' scene_args=()
        bar_scene "$2"
        case "$2" in
        bar-calendar) walk=(Tab*5) ;;
        bar-input) walk=(Down*2) ;;
        bar-accessibility) walk=(Tab*4 Down*4 Tab) ;;
        bar-tiling) walk=(Tab) ;;
        bar-power) walk=(Tab*5) ;;
        # The output's slider, mute switch and two devices, the input's slider and mute
        # switch, and the three media buttons.
        bar-audio) walk=(Tab*9) ;;
        # The power modes, one stop as a group of radios, and the brightness.
        bar-battery) walk=(Tab*2) ;;
        # Wi-Fi, the three access points it joins (Campus needs Settings and takes no focus),
        # Office VPN and Airplane mode.
        bar-network) walk=(Tab*6) ;;
        # Its switch, the paired Headphones and Keyboard, and the nearby Phone and Speaker.
        bar-bluetooth) walk=(Tab*5) ;;
        bar-running) walk=(Tab*3 shift+F10 Down*4 Escape) ;;
        *) echo "rig.sh orca: $2 has no walk; name its keys here" >&2; exit 2 ;;
        esac
        # No exemption of decision 28: a popover's walk, and bar-running's, which starts on the
        # launcher, reach none of the buttons it hides, and orca_compare refuses an exemption
        # that names no utterance of the reference.
        if [ -n "$unit" ]; then walk=(ctrl+alt+Tab "${walk[@]}"); fi
        opened=()
        if [ -n "$open" ]; then opened=(ATHANOR_BAR_OPEN="$open"); fi
        stage_greeter_icons
        seed_bar "$out/seed-orca-$2" "$preset" "$panel" "$dock" light
        in_rig "$(rig_image)" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE="$settle" RIG_STABLE="$stable" \
            RIG_CONFIG_SEED="/out/seed-orca-$2" RIG_DATA_OVERLAY="$bar_overlay" "${opened[@]}" \
            RIG_HOLD="python3 /repo/forge/test/shell/orca_walk.py /out/$transcript ${walk[*]}" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 "orca-$2" -- \
            bash -c "$enable && exec python3 /repo/forge/test/shell/bar_session.py $unit --client /out/bin/athanor-bar ${scene_args[*]}"
        surface_not_closed orca "$2" "orca-$2"
        ;;
    launcher)
        # One control, the entry (the rows are not focusable and Tab opens the result menu, so
        # the walk is the arrows): "cc window" lists two results under a header, CC Window and
        # the web search; Down goes down them, Up back to the first. The reference is the GTK
        # launcher's transcript under athanor-sulphur, which spoke no result, as cosmic-comp in the
        # rig never activated that launcher (#751), with the count of the results and the two rows
        # that athanor-sal's launcher (#1154) speaks (doc_launcher.md LA5, need 6), so a walk that
        # hears no result fails. That launcher is activated under both compositors, and Orca says
        # each row the arrows select through the entry's active descendant, the focus staying on
        # the entry (doc_launcher.md LA7).
        seed_bar "$out/seed-orca-launcher" float top visible light
        in_rig "$(rig_image)" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE=8 RIG_CONFIG_SEED=/out/seed-orca-launcher \
            ATHANOR_LAUNCHER_SHOW="cc window" \
            RIG_HOLD="python3 /repo/forge/test/shell/orca_walk.py /out/$transcript Down*2 Up*2" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 orca-launcher -- \
            bash -c "$enable && python3 /repo/forge/test/shell/launcher_fixtures.py \
                     && exec python3 /repo/forge/test/shell/bar_session.py $unit --client athanor-launcher"
        surface_not_closed orca launcher orca-launcher
        ;;
    library)
        # Shown on All with the focus in the search field: Down selects the grid's first tile,
        # which Orca says through the field's active descendant, the focus staying in the field;
        # then Tab goes to the sidebar of views, and a second Tab to the grid (doc_launcher.md
        # LA7, need 3, and its amendment of 2026-12-04). The reference is the
        # library's own first transcript, as it has no GTK version (LA7, "Its reference
        # transcript"): copy <out>/orca-library[-it].txt into golden/orca/ to record it again.
        if [ "${RIG_COMPOSITOR:-}" != athanor ]; then
            echo "rig.sh orca library: runs under athanor-sulphur only (RIG_COMPOSITOR=athanor; doc_launcher.md LA12, Sulphur alone)" >&2
            exit 2
        fi
        require athanor-library build-library
        seed_bar "$out/seed-orca-library" float top visible light
        in_rig "$(rig_image)" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE=8 RIG_CONFIG_SEED=/out/seed-orca-library RIG_DATA_OVERLAY=/var/lib/flatpak/exports/share \
            ATHANOR_LIBRARY_SHOW= \
            RIG_HOLD="python3 /repo/forge/test/shell/orca_walk.py /out/$transcript Down Tab*2" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 orca-library -- \
            bash -c "$enable && python3 /repo/forge/test/shell/launcher_fixtures.py --group --flatpak \
                     && exec python3 /repo/forge/test/shell/bar_session.py $unit --client athanor-library"
        surface_not_closed orca library orca-library
        ;;
    switcher)
        # doc_overview.md OV25: with three windows, Alt+Tab held, Tab, Shift+Tab, Escape; then
        # Alt+Tab held, Tab, Alt released; then Alt+Tab held, Tab, Enter; pressed on sway's
        # keyboard, nested, as `rig.sh atspi switcher` does (switcher_e2e.py --orca). The
        # reference is the switcher's own first transcript, as it has no GTK version: copy
        # <out>/orca-switcher[-it].txt into golden/orca/ to record it again.
        if [ "${RIG_COMPOSITOR:-}" != athanor ]; then
            echo "rig.sh orca switcher: runs under athanor-sulphur only (RIG_COMPOSITOR=athanor; doc_overview.md OV21)" >&2
            exit 2
        fi
        require athanor-switcher build-switcher
        require cc-probe build-compositor-client
        in_rig "$(rig_image)" env "${lang[@]}" RIG_SETTLE=2 RIG_NESTED=1 \
            RIG_HOLD="python3 -B /repo/forge/test/shell/switcher_e2e.py --orca /out/$transcript" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 orca-switcher -- \
            bash -c "$enable && exec python3 /repo/forge/test/shell/cc_window.py 1"
        ;;
    polkit-agent)
        # The dialog opens with the focus in the password field: Shift+Tab goes back to the
        # identity drop-down, Tab to the field again, then Details and Cancel (doc_lock_and_prompts.md
        # LP11, doc_accessibility.md AX11). The reference is the agent's own first transcript, as
        # it has no GTK version: copy <out>/orca-polkit-agent[-it].txt into golden/orca/ to record
        # it again.
        # Under athanor-sulphur alone, whose allow-list grants the agent its layer.
        export RIG_COMPOSITOR=athanor
        require athanor-polkit-agent build-polkit-agent
        require athanor-sulphur build-compositor
        in_rig "$(rig_image)" "${with_account[@]}" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE=6 \
            RIG_HOLD="python3 /repo/forge/test/shell/orca_walk.py /out/$transcript shift+Tab Tab*3" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 orca-polkit-agent -- \
            bash -c "$enable && exec python3 -B /repo/forge/test/shell/polkit_agent_session.py"
        surface_not_closed orca polkit-agent orca-polkit-agent
        ;;
    greeter | greeter-sessions)
        # The card of the rig's one account opens with the password focused. Seven controls are
        # focusable: Back to the list, the password, Sign in, High contrast, Suspend, Restart,
        # Shut down (the seal and the layout chip take no focus), so seven Tabs end on the password.
        # greeter-sessions has the session menu after the password (doc_session.md SN14): Tab
        # reaches it, Return opens it on its first entry, Down reads the second and Return
        # chooses it, as WAI-ARIA's menu button does (maintainer decision, 2026-12-04).
        prefix=("${with_greeter[@]}") keys=Tab*7
        if [ "$2" = greeter-sessions ]; then
            prefix=("${with_sessions[@]}") keys="Tab Return Down Return"
        fi
        stage_greeter_icons
        stage_hearth
        RIG_PTRACE=$greeter_ptrace in_rig "$(rig_image)" "${prefix[@]}" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE=6 \
            RIG_DATA_OVERLAY=/out/greeter-icons \
            RIG_HOLD="python3 /repo/forge/test/shell/orca_walk.py /out/$transcript $keys" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 "orca-$2" -- \
            bash -c "$enable && exec python3 /repo/forge/test/shell/bar_session.py $unit --client $greeter_bin"
        surface_not_closed orca "$2" "orca-$2"
        ;;
    control-center)
        # One walk per page of cases.py control-center-pages, each with the control center
        # opened on that page by Show(page) once Orca runs (orca_control_center.py), against
        # system_fixtures.py: Orca hears the panel announced and the focus on its first
        # control, then one Tab for each other control of the page and one more, which comes
        # back round to the first. The walks follow one another in the transcript, in the order of the
        # pages. ATHANOR_CONTROL_CENTER_BIN runs another control center, athanor-sal's.
        bin=${ATHANOR_CONTROL_CENTER_BIN:-athanor-control-center}
        stage_greeter_icons
        seed_bar "$out/seed-orca-control-center" float top visible light
        rm -f "$out/$transcript"
        listing=$(python3 -B "$rig/cases.py" control-center-pages)
        while IFS=$'\t' read -r page _widgets tabs; do
            in_rig "$(rig_image)" env GTK_A11Y=atspi "${lang[@]}" RIG_SETTLE=12 \
                RIG_CONFIG_SEED=/out/seed-orca-control-center RIG_DATA_OVERLAY="$bar_overlay" \
                RIG_HOLD="python3 /repo/forge/test/shell/orca_control_center.py $page /out/orca-control-center-$page.txt Tab*$tabs" \
                dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 "orca-control-center-$page" -- \
                bash -c "$enable && exec python3 /repo/forge/test/shell/bar_session.py $unit --client $(printf %q "$bin") --fixtures"
            surface_not_closed orca control-center "orca-control-center-$page"
            cat "$out/orca-control-center-$page.txt" >> "$out/$transcript"
        done <<<"$listing"
        ;;
    esac
    in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/orca_compare.py \
        "/repo/forge/test/shell/golden/orca/$reference" "/out/$transcript" "${own[@]}"
    ;;
measure-chooser)
    # doc_own_stack.md, T1 task 7: the GTK chooser and athanor-sal's, with vello_cpu and with
    # vello_gpu, in the same scene under cosmic-comp, one after the other; measure_chooser.py
    # launches each, so the scene's own client only holds it open. The tables go to
    # <out>/measure/report.md.
    require athanor-layout-chooser build-layout
    require athanor-sal-chooser build-toolkit
    mkdir -p "$out/measure"
    runs=(athanor-layout-chooser: athanor-sal-chooser:cpu athanor-sal-chooser:gpu)
    for run in "${runs[@]}"; do
        bin=${run%%:*} renderer=${run#*:}
        name=$bin${renderer:+-$renderer}
        ATHANOR_SAL_RENDERER=$renderer in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=2 \
            RIG_DATA_OVERLAY=/repo/system/athanor-style/calmo/generated/cosmic \
            RIG_HOLD="python3 -B /repo/forge/test/shell/measure_chooser.py run /out/bin/$bin /out/measure/$name.json" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 "measure-$name" -- sleep 600
    done
    in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/measure_chooser.py report /repo/system/athanor-sal \
        /out/measure/athanor-layout-chooser.json /out/measure/athanor-sal-chooser-cpu.json \
        /out/measure/athanor-sal-chooser-gpu.json > "$out/measure/report.md"
    cat "$out/measure/report.md"
    ;;
measure-dock)
    # The dock plan's task 8 (docs/superpowers/plans/2026-10-18-toolkit-dock.md): the dock under
    # cosmic-comp, measured as measure-chooser measures the choosers; the GTK dock's figures are
    # in docs/spikes/t1-own-toolkit.md. Seeded with the dock visible: the start-up time to the
    # first frame of its layer surface, its memory after a minute and the CPU it takes at rest.
    # The scene's own client only holds it open; measure_chooser.py launches the dock. Then the
    # dock in auto-hide as its unit under athanor-sulphur, where intellihide hides it under a
    # maximised window, through athanor_dock_overlap_v1, which cosmic-comp lacks (dock_e2e.py).
    # The accessibility bus is on, as measure_chooser.py fails the scene unless the dock is
    # hidden, read on it before and after the CPU is; the visible scene runs without it. The
    # records go to <out>/measure/dock-<visible|hidden>.json, the captures beside them.
    require athanor-dock build-dock
    require athanor-sulphur build-compositor
    mkdir -p "$out/measure"
    seed_bar "$out/seed-measure-dock-visible" float top visible light
    in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=2 RIG_CONFIG_SEED=/out/seed-measure-dock-visible \
        RIG_HOLD="python3 -B /repo/forge/test/shell/measure_chooser.py run /out/bin/athanor-dock /out/measure/dock-visible.json" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 measure-dock-visible -- sleep 600
    seed_bar "$out/seed-measure-dock-hidden" float top auto-hide light
    RIG_COMPOSITOR=athanor in_rig "$(rig_image)" env GTK_A11Y=atspi RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=8 \
        RIG_CONFIG_SEED=/out/seed-measure-dock-hidden \
        RIG_HOLD="python3 -B /repo/forge/test/shell/measure_chooser.py hidden /out/measure/dock-hidden.json" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 measure-dock-hidden -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec python3 /repo/forge/test/shell/bar_session.py --unit --client /out/bin/athanor-dock"
    ;;
input-method)
    # doc_own_stack.md, T1 task 6 (OS9 item 3): the test input method pre-edits and commits into
    # athanor-sal's text field. cosmic-comp offers zwp_input_method_v2 to the scene's clients
    # because none is behind a security context; under RIG_COMPOSITOR=athanor the input method
    # runs as rig-input-method.service, which rig-privileged-clients grants the protocol
    # (input_method_check.py).
    require athanor-sal-field build-toolkit
    require athanor-sal-input-method build-toolkit
    if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
        require athanor-sulphur build-compositor
    fi
    in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=4 \
        RIG_HOLD="python3 /repo/forge/test/shell/input_method_check.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 input-method -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec /out/bin/athanor-sal-field"
    echo "look at $out/input-method-preedit.png (the preedit underlined) and $out/input-method-commit.png"
    ;;
toolkit-clipboard)
    # #719: Ctrl+C, Ctrl+X and Ctrl+V of athanor-sal's field, its context menu's items and
    # its primary selection, read and set with wl-paste and wl-copy (toolkit_clipboard_check.py).
    # wl-clipboard reaches the selection through wlr-data-control, which athanor-sulphur does
    # not offer: there it hangs, so the scene runs under cosmic-comp only.
    if [ "${RIG_COMPOSITOR:-}" = athanor ]; then
        echo "rig.sh: toolkit-clipboard runs under cosmic-comp: wl-clipboard hangs under athanor-sulphur" >&2
        exit 2
    fi
    require athanor-sal-field build-toolkit
    in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=4 \
        RIG_HOLD="python3 /repo/forge/test/shell/toolkit_clipboard_check.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 toolkit-clipboard -- \
        /out/bin/athanor-sal-field
    ;;
toolkit-space)
    # #1578: Space from wtype's keyboard activates a check of the gallery at its release, once
    # however long it is held, and the shortcut capture, whose activation raises no event,
    # still reaches the accessibility bus, as a menu that Space opens (toolkit_space_check.py).
    require athanor-sal-gallery build-toolkit
    in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=4 \
        RIG_HOLD="python3 /repo/forge/test/shell/toolkit_space_check.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 toolkit-space -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec /out/bin/athanor-sal-gallery --page choices --lang en"
    ;;
toolkit-layer)
    # The dock plan, task 3: the driver keeps one layer surface per output. sway's headless
    # backend adds and removes outputs, which athanor-sulphur's fixture cannot yet (C1 task 8).
    require athanor-sal-layer build-toolkit
    in_rig "$(rig_image)" env XDG_RUNTIME_DIR=/run/user/1000 python3 /repo/forge/test/shell/toolkit_layer_check.py
    ;;
toolkit-lock)
    # doc_lock_and_prompts.md LP18: the driver's ext-session-lock-v1 role, one lock surface per
    # output, under sway's headless backend, which adds and removes outputs.
    require athanor-sal-lock build-toolkit
    in_rig "$(rig_image)" env XDG_RUNTIME_DIR=/run/user/1000 python3 /repo/forge/test/shell/toolkit_lock_check.py
    ;;
build-lock)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-lock --all-targets -- -D warnings \
                 && cargo test --locked -p athanor-lock \
                 && cargo build --release --locked -p athanor-lock \
                 && install -m 0755 /out/target/release/athanor-lock /out/bin/'
    ;;
build-polkit-agent)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-polkit-agent --all-targets -- -D warnings \
                 && cargo test --locked -p athanor-polkit-agent \
                 && cargo build --release --locked -p athanor-polkit-agent \
                 && install -m 0755 /out/target/release/athanor-polkit-agent /out/bin/'
    ;;
polkit-agent-e2e)
    # doc_lock_and_prompts.md LP11 and LP18 step 5: the agent as the image runs it, under the
    # compositor whose allow-list grants it the overlay layer, against fakes of logind, polkitd
    # and polkit's helper at their real paths (polkit_agent_e2e.py). The scene's own client only
    # holds the scene open.
    require athanor-polkit-agent build-polkit-agent
    require athanor-sulphur build-compositor
    RIG_COMPOSITOR=athanor in_rig "$(rig_image)" "${with_account[@]}" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=2 \
        RIG_HOLD="python3 -B /repo/forge/test/shell/polkit_agent_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 polkit-agent-e2e -- sleep 600
    ;;
build-switcher)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-switcher --all-targets -- -D warnings \
                 && cargo test --locked -p athanor-switcher \
                 && cargo build --release --locked -p athanor-switcher \
                 && install -m 0755 /out/target/release/athanor-switcher /out/bin/'
    ;;
switcher-e2e)
    # doc_overview.md OV28 step 3: the switcher as the image runs it, under the compositor whose
    # allow-list grants it its globals (switcher_e2e.py). The scene's client is the first of the
    # windows it switches between.
    require athanor-switcher build-switcher
    require athanor-sulphur build-compositor
    require cc-probe build-compositor-client
    RIG_COMPOSITOR=athanor in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=2 \
        RIG_HOLD="python3 -B /repo/forge/test/shell/switcher_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 switcher-e2e -- \
        python3 /repo/forge/test/shell/cc_window.py 1
    # OV21: Alt+Tab and Alt+Shift+Tab through Sulphur's bindings, nested in sway, whose keyboard
    # Sulphur reads as physical (switcher_e2e.py).
    RIG_COMPOSITOR=athanor in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=2 RIG_NESTED=1 \
        RIG_HOLD="python3 -B /repo/forge/test/shell/switcher_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 switcher-e2e-nested -- \
        python3 /repo/forge/test/shell/cc_window.py 1
    ;;
build-overview)
    mkdir -p "$out/bin" "$out/target"
    podman run --rm --memory 6g --security-opt label=disable \
        -v "$root:/repo:ro" -v "$out:/out" -v athanor-cargo-registry:/root/.cargo/registry "${cargo_cache[@]}" \
        -e CARGO_TARGET_DIR=/out/target -w /repo "$(build_image)" \
        bash -c 'cargo clippy --locked -p athanor-overview --all-targets -- -D warnings \
                 && cargo test --locked -p athanor-overview \
                 && cargo build --release --locked -p athanor-overview \
                 && install -m 0755 /out/target/release/athanor-overview /out/bin/'
    ;;
overview-e2e)
    # doc_overview.md OV19 steps 1 to 4 under section 9 (#1587): the overview as the image runs
    # it, under the compositor whose allow-list grants it its globals (overview_e2e.py). The
    # scene's client is a window for the overview to follow.
    require athanor-overview build-overview
    require athanor-sulphur build-compositor
    RIG_COMPOSITOR=athanor in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=2 \
        RIG_HOLD="python3 -B /repo/forge/test/shell/overview_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 overview-e2e -- \
        python3 /repo/forge/test/shell/cc_window.py 1
    ;;
lock-e2e)
    # doc_lock_and_prompts.md LP18 step 2: the lock as the image runs it, under the compositor
    # whose allow-list grants it the session lock (lock_e2e.py). The scene's own client only
    # holds the scene open.
    require athanor-lock build-lock
    require athanor-sulphur build-compositor
    require cc-probe build-compositor-client
    RIG_COMPOSITOR=athanor RIG_HEADLESS_OUTPUTS=2 in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=2 \
        RIG_HOLD="python3 -B /repo/forge/test/shell/lock_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 lock-e2e -- sleep 600
    # The steps that type: Sulphur nested in sway, whose keys it reads from its winit backend as
    # physical, as it does not read a virtual keyboard's while locked. Two layouts, us and it,
    # for the chip and Super+Space (LP14).
    seed_keyboard "$out/lock-e2e-seed"
    RIG_COMPOSITOR=athanor in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=2 RIG_NESTED=1 \
        RIG_CONFIG_SEED=/out/lock-e2e-seed RIG_HOLD="python3 -B /repo/forge/test/shell/lock_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 lock-e2e-nested -- sleep 600
    ;;
lock-timing)
    # LP14, amended 2026-12-12, and LP15: RIG_LOCK_TIMING (20) cycles of logind's Lock and Unlock in
    # lock-e2e's headless scene, each Lock after a write to a key the lock never reads or, with
    # RIG_LOCK_TIMING_CHANGE=1, after a change of the variant, timed from the fake logind's Lock to
    # the compositor's `locked` on the wall clock that stamps the lock's trace (lock_e2e.py); the
    # times and their 95th percentile go to <out>/lock-timing-timing.txt. Run it with each build of
    # the lock in <out>/bin to compare them.
    require athanor-lock build-lock
    require athanor-sulphur build-compositor
    RIG_COMPOSITOR=athanor RIG_HEADLESS_OUTPUTS=2 in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=2 \
        RIG_LOCK_TIMING="${RIG_LOCK_TIMING:-20}" RIG_LOCK_TIMING_CHANGE="${RIG_LOCK_TIMING_CHANGE:-0}" RIG_HOLD="python3 -B /repo/forge/test/shell/lock_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 lock-timing -- sleep 600
    ;;
lock-memory)
    # Spike L5 (LP15): the lock's memory on two 4K outputs, the largest the budget names, at scale
    # 1.0 and 2.0, over RIG_LOCK_MEMORY (20) cycles of logind's Lock and Unlock in each of the four
    # variants (lock_e2e.py): its PSS at rest and locked against LP15's budgets, read with
    # CAP_SYS_PTRACE as the lock is not dumpable (D42), and its cgroup's memory.current and
    # memory.peak, which the unit's MemoryMax= caps, in <out>/lock-memory-<scale>-memory.json.
    # A cgroup gets a memory controller only from its parent's subtree_control, which the kernel
    # refuses to set while the container's root cgroup holds a process: the command first moves
    # itself into the leaf /sys/fs/cgroup/rig, so in-unit.sh's athanor-lock.service is charged.
    require athanor-lock build-lock
    require athanor-sulphur build-compositor
    for scale in 1.0 2.0; do
        # shellcheck disable=SC2016 # $$ and $@ expand in the container's shell
        RIG_COMPOSITOR=athanor RIG_HEADLESS_OUTPUTS=2 RIG_PTRACE=1 in_rig "$(rig_image)" bash -c \
            'mkdir /sys/fs/cgroup/rig && echo $$ > /sys/fs/cgroup/rig/cgroup.procs && echo +memory > /sys/fs/cgroup/cgroup.subtree_control && exec "$@"' lock-memory \
            env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=2 \
            RIG_LOCK_MEMORY="${RIG_LOCK_MEMORY:-20}" RIG_HOLD="python3 -B /repo/forge/test/shell/lock_e2e.py" \
            dbus-run-session -- /repo/forge/test/shell/scene.sh 3840 2160 "$scale" "lock-memory-$scale" -- sleep 600
    done
    ;;
toolkit-motion)
    # Sal's requirement S3 (doc_osd.md OD10): a motion advances on the surface's frame callbacks
    # and settles in its time, with and without reduced motion (toolkit_motion_check.py).
    require athanor-sal-layer build-toolkit
    in_rig "$(rig_image)" env XDG_RUNTIME_DIR=/run/user/1000 python3 /repo/forge/test/shell/toolkit_motion_check.py
    ;;
toolkit-picture)
    # doc_session_daemons.md SD6, pull request W2: the wallpaper's surface, anchored on all four
    # edges, takes the size sway configures as its outputs change mode and scale and as one is added.
    require athanor-sal-picture build-toolkit
    in_rig "$(rig_image)" env XDG_RUNTIME_DIR=/run/user/1000 python3 /repo/forge/test/shell/toolkit_picture_check.py
    ;;
toolkit-solid)
    # The polkit agent's dimmed overlays (#1842): a solid layer surface is one pixel scaled to the
    # output, so the client's memory does not grow with the outputs' size or number. Its close
    # at an unplugged output runs under sway, whose headless backend removes outputs.
    require athanor-sulphur build-compositor
    require athanor-sal-solid build-toolkit
    in_rig "$(rig_image)" env XDG_RUNTIME_DIR=/run/user/1000 \
        dbus-run-session -- python3 /repo/forge/test/shell/toolkit_solid_check.py
    ;;
toolkit-window)
    # doc_settings.md section 7, SL1: windows opened and closed at run time, and a run that
    # outlives its last window, for Settings' resident process (SE5), and that process's own;
    # SL2: an open window raised with an xdg-activation token, for Show on it (SE4).
    require athanor-sal-resident build-toolkit
    require athanor-settings-resident build-toolkit
    in_rig "$(rig_image)" env XDG_RUNTIME_DIR=/run/user/1000 python3 /repo/forge/test/shell/toolkit_window_check.py
    ;;
toolkit-foreign)
    # doc_settings.md section 7, SL9: a window exported through xdg-foreign, and a dialog of
    # another client parented to it by its handle, under athanor-sulphur (toolkit_foreign_check.py).
    require athanor-sulphur build-compositor
    require athanor-sal-foreign build-toolkit
    in_rig "$(rig_image)" env XDG_RUNTIME_DIR=/run/user/1000 \
        dbus-run-session -- python3 /repo/forge/test/shell/toolkit_foreign_check.py
    ;;
toolkit-a11y)
    # Sal's requirement S2 (doc_osd.md OD11, OD18, OD19): what an on-screen display and its
    # dialogs need of the accessibility tree, read through AT-SPI (toolkit_a11y_check.py).
    require athanor-sal-a11y build-toolkit
    in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=4 \
        RIG_HOLD="python3 /repo/forge/test/shell/toolkit_a11y_check.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 toolkit-a11y -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec /out/bin/athanor-sal-a11y"
    ;;
toolkit-popup)
    require athanor-sulphur build-compositor
    # The dock plan, task 4: a menu and a tooltip in xdg-popups of a layer surface, under sway's
    # headless backend with a virtual pointer and wtype's keyboard.
    require athanor-sal-popup build-toolkit
    require athanor-sal-pointer build-toolkit
    in_rig "$(rig_image)" env XDG_RUNTIME_DIR=/run/user/1000 python3 /repo/forge/test/shell/toolkit_popup_check.py
    # #2169: a menu whose items change keeps the grab of the click that opened it, under
    # athanor-sulphur nested in sway, whose virtual pointer it reads as a mouse, beside a
    # window of another client (toolkit_popup_grab_check.py).
    RIG_COMPOSITOR=athanor in_rig "$(rig_image)" env RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=4 RIG_NESTED=1 \
        RIG_HOLD="python3 -B /repo/forge/test/shell/toolkit_popup_grab_check.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 toolkit-popup-grab -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && { WAYLAND_DEBUG=client python3 /repo/forge/test/shell/cc_window.py 1 2> /out/toolkit-popup-grab-window.log & } \
                 && WAYLAND_DEBUG=1 exec /out/bin/athanor-sal-popup"
    ;;
chooser-e2e)
    # The bar and the dock as in a session, the chooser beside them; the check presses a
    # preset and waits until both have drawn it. The capture shows the result.
    require athanor-bar build-bar
    require athanor-dock build-dock
    stage_greeter_icons
    in_rig "$(rig_image)" env GTK_A11Y=atspi RIG_LOCALE=en_US.UTF-8 RIG_SETTLE=8 \
        RIG_DATA_OVERLAY="$bar_overlay" \
        RIG_HOLD="python3 /repo/forge/test/shell/layout_e2e.py" \
        dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 chooser-e2e -- \
        bash -c "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true \
                 && exec python3 /repo/forge/test/shell/bar_session.py --log --beside athanor-dock --beside /out/bin/athanor-layout-chooser"
    # The bar at the depth a fresh start gives the pressed preset: the bottom 40 rows of the
    # capture, below where float's dock stood, against their golden. A live change once kept
    # float's 56px surface under the bar's 36px strip.
    in_rig "$(rig_image)" magick /out/chooser-e2e.png -gravity south -crop x40+0+0 +repage /out/chooser-e2e-bar.png
    in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/compare.py \
        /repo/forge/test/shell/golden/chooser-e2e /out chooser-e2e-bar
    ;;
surface | update-goldens)
    surface=${2:?usage: rig.sh $1 <surface>}
    golden=$rig/golden/$surface
    if [ "$1" = update-goldens ] && [ -n "$(git -C "$root" status --porcelain -- "$golden")" ]; then
        echo "rig.sh: $golden has uncommitted changes; commit or discard them first" >&2
        exit 1
    fi
    tags=()
    capture_surface "$surface"
    if [ "$1" = update-goldens ]; then
        mkdir -p "$golden"
        for tag in "${tags[@]}"; do
            cp "$out/$tag.png" "$golden/$tag.png"
            echo "golden replaced: forge/test/shell/golden/$surface/$tag.png"
        done
        echo "review every image above before committing; say in the commit why they changed"
    else
        # compare.py's own tests need ImageMagick 7, which only the rig image has: here they run,
        # in CI too (shell-surfaces.yml), and a missing magick fails them instead of skipping.
        in_rig "$(rig_image)" env ATHANOR_REQUIRE_MAGICK=1 \
            python3 -B -m unittest discover -s /repo/forge/test/shell/tests -p test_compare.py
        in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/compare.py \
            "/repo/forge/test/shell/golden/$surface" /out "${tags[@]}"
        # LP14, amended 2026-12-12: the variant read again at each lock, on `surface lock` alone.
        # Each lock-reread case is seeded with the opposite variant and set to its own with
        # gsettings between the fake logind's Unlock and Lock (lock_session.py); its capture must
        # match that variant's golden at 1.0 in en, so it is staged in <out>/reread under that
        # golden's name. hc-dark's runs with dconf-service stopped from before that Lock.
        if [ "$surface" = lock ]; then
            reread=()
            mkdir -p "$out/reread"
            for pair in light:hc-dark dark:hc-light hc-light:dark hc-dark:light; do
                variant=${pair%%:*} tag=lock-reread-${pair%%:*} stop=0
                if [ "$variant" = hc-dark ]; then stop=1; fi
                RIG_ATSPI_VARIANT="${pair#*:}@1.0" atspi_variant "$out/seed-$tag"
                RIG_COMPOSITOR=athanor in_rig "$(rig_image)" "${lock_account[@]}" env RIG_LOCALE=en_US.UTF-8 \
                    RIG_SETTLE=12 RIG_NESTED=1 RIG_CONFIG_SEED="/out/seed-$tag" RIG_LOCK_MENU=0 \
                    RIG_LOCK_REREAD="$variant" RIG_LOCK_DCONF_STOP="$stop" \
                    dbus-run-session -- /repo/forge/test/shell/scene.sh 1280 800 1.0 "$tag" -- \
                    python3 -B /repo/forge/test/shell/lock_session.py
                cp "$out/$tag.png" "$out/reread/lock-$variant-1.0-en.png"
                reread+=("lock-$variant-1.0-en")
            done
            in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/compare.py \
                "/repo/forge/test/shell/golden/lock" /out/reread "${reread[@]}"
        fi
    fi
    ;;
golden-report)
    # Every case runs in a scene of its own, about 20 seconds each: the whole report takes more than an hour.
    if [ "${RIG_COMPOSITOR:-}" != athanor ]; then
        echo "rig.sh golden-report: run it as RIG_COMPOSITOR=athanor rig.sh golden-report" >&2
        exit 2
    fi
    mapfile -t known < <(python3 -B "$rig/golden_report.py" surfaces)
    if [ "$#" -gt 1 ]; then
        surfaces=("${@:2}")
        for surface in "${surfaces[@]}"; do
            if ! printf '%s\n' "${known[@]}" | grep -qxF -- "$surface"; then
                echo "rig.sh golden-report: not a surface of the report: $surface (known: ${known[*]})" >&2
                exit 2
            fi
        done
    else
        surfaces=("${known[@]}")
    fi
    require athanor-sulphur build-compositor
    started=$SECONDS
    since=$(date +%s)
    tags=()
    for surface in "${surfaces[@]}"; do
        require_for "$surface"
        if [ "$surface" = layout ]; then
            # The 21 one-output cases and the 6 two-output ones.
            for outputs in 1 2; do
                RIG_LAYOUT_OUTPUTS=$outputs capture_layout
            done
        else
            capture_surface "$surface"
        fi
    done
    in_rig "$(rig_image)" python3 -B /repo/forge/test/shell/golden_report.py report \
        --out /out --since "$since" --elapsed "$((SECONDS - started))" "${@:2}"
    ;;
*)
    sed -n '2,/^set -euo pipefail$/{/^#/p}' "${BASH_SOURCE[0]}" >&2
    exit 2
    ;;
esac
