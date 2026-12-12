#!/usr/bin/env bash
# portal-screenshot-acceptance.sh [stage...]
# The non-interactive Screenshot of doc_portal.md PT8 through the real frontend, in the dev VM's
# Sulphur session (#1415, PR 1, criterion 2; acceptance 6). The shell rig ships no
# xdg-desktop-portal and its fake systemd cannot admit the frontend's unit (#1560), so this runs
# here, on the image's own xdg-desktop-portal.service and user manager.
#
# - deploy: installs the backend, athanor-portals.conf and athanor.portal of this checkout in the
#   guest's /usr overlay (deploy.sh; gone at the next guest boot), stops the backend and restarts
#   the frontend so that both read them. Fails when another portals.conf would take precedence,
#   or when Sulphur's allow-list has no line for the backend. Build the backend first with
#   forge/test/shell/rig.sh cargo build --locked --release -p xdg-desktop-portal-athanor.
# - granted: with the caller's `screenshot` permission `yes`, a request answers 0 with the URI
#   of a new PNG beneath the backend's runtime directory.
# - denied: with it `no`, a request answers 2 and no new PNG appears.
# - interactive: with the permission `yes`, an interactive request answers 2 (no overlay yet),
#   the backend logs its refusal, and no new PNG appears.
# - direct: the backend's Screenshot called by a peer that is not the frontend, with
#   permission_store_checked set, is refused with AccessDenied and no new PNG appears.
# - cleanup: the caller's permission back to its value before the run, and greetd's
#   configuration back to the image's own.
#
# The caller is portal_screenshot.py, run over SSH as the session's user: outside any
# app-*.scope, so the frontend gives it the empty app id, whose permission the stages set
# (xdg-desktop-portal 1.22.1, check_non_interactive_permission_in_thread). Before any stage it
# logs the guest user in on seat0 through greetd's initial_session with athanor-sulphur-session,
# the compositor whose allow-list grants the backend the capture globals; a session already on
# seat0 must be Sulphur's. With no argument it runs every stage in order; with arguments, only
# those. Prints PASS <stage> or FAIL <stage>: <what was read>, and exits non-zero on the first
# failure. Cleanup always runs on exit, through a trap.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"

# The rig's output, as rig.sh names it.
BIN=${ATHANOR_RIG_OUT:-$ROOT/.scratch/shell-rig}/target/release/xdg-desktop-portal-athanor
SOURCES=$ROOT/forge/specs/athanor-xdg-desktop-portal-athanor/xdg-desktop-portal-athanor-1.0.0
ALLOW_LIST=/usr/share/athanor/sulphur/privileged-clients
SESSION_COMMAND=/usr/bin/athanor-sulphur-session
GREETD_OWN=/usr/share/athanor-system-config/greetd.toml
PROBE=portal_screenshot.py
# Where xdg-desktop-portal looks before /usr/share for its configuration (portals.conf(5); the
# cosmic-defaults directory is prepended to XDG_DATA_DIRS by 60-athanor-cosmic-defaults.conf).
# shellcheck disable=SC2088 # the tilde is expanded by the guest's shell
CONF_DIRS='~/.config/xdg-desktop-portal /etc/xdg/xdg-desktop-portal /etc/xdg-desktop-portal ''/usr/share/athanor/cosmic-defaults/xdg-desktop-portal /usr/local/share/xdg-desktop-portal'
STAGES=(deploy granted denied interactive direct cleanup)
STAGE=
ORIGINAL=
CLEANED=0
GREETD_CHANGED=0

# Runs a command as the session user, with the session's bus.
in_session() {
    # shellcheck disable=SC2016 # expanded by the guest's shell
    guest_ssh "export XDG_RUNTIME_DIR=/run/user/\$(id -u) \
    DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/\$(id -u)/bus; $*"
}

fail() { # fail WHAT-WAS-READ
    echo "FAIL $STAGE: $*"
    exit 1
}

probe() { in_session timeout 60 python3 -I "/var/tmp/$PROBE" "$@"; }

# wait_until SECONDS COMMAND...: COMMAND succeeds within SECONDS.
wait_until() {
    local deadline=$((SECONDS + $1))
    shift
    until "$@"; do
        ((SECONDS < deadline)) || return 1
        sleep 1
    done
}

seat_session() {
    guest_ssh loginctl list-sessions --no-legend |
        awk -v user="$GUEST_USER" '$3 == user && $4 == "seat0" { found = 1 } END { exit !found }'
}

sulphur_active() { in_session "systemctl --user is-active --quiet athanor-sulphur.service"; }

# Logs the guest user in on seat0 into Sulphur's session unless a session is there:
# greetd's initial_session, which runs only on greetd's first start, so the runfile goes
# before the restart (greetd(5)).
start_session() {
    if ! seat_session; then
        guest_ssh test -x "$SESSION_COMMAND" || fail "$SESSION_COMMAND is missing from the guest's image"
        GREETD_CHANGED=1
        {
            guest_ssh cat "$GREETD_OWN"
            printf '\n[initial_session]\ncommand = "%s"\nuser = "%s"\n' "$SESSION_COMMAND" "$GUEST_USER"
        } | guest_ssh "sudo install -m 0644 /dev/stdin /etc/greetd/config.toml" ||
            fail "greetd's configuration with initial_session could not be written"
        guest_ssh "sudo rm -f /run/greetd.run && sudo systemctl restart greetd" || fail "greetd did not restart"
        wait_until 90 seat_session || fail "greetd's initial_session left no session of $GUEST_USER on seat0"
    fi
    wait_until 90 sulphur_active || fail "athanor-sulphur.service is not active in the session on seat0"
}

# The names of the PNGs in the backend's runtime directory, one per line.
pngs() {
    # shellcheck disable=SC2016 # expanded by the guest's shell
    in_session 'd=$XDG_RUNTIME_DIR/xdg-desktop-portal-athanor; if [ -d "$d" ]; then find "$d" -maxdepth 1 -name "*.png" -printf "%f\n" | sort; fi'
}

# The cursor of the user's journal now, from which since() reads what follows.
cursor() {
    in_session journalctl --user -n 1 -o export | sed -n 's/^__CURSOR=//p' | grep .
}

# since UNIT CURSOR: the messages UNIT logged after CURSOR.
since() {
    in_session journalctl --user -u "$1" -o cat --no-pager "--after-cursor=$(printf %q "$2")"
}

# frontend_logged CURSOR: xdg-desktop-portal.service has a line after CURSOR.
# Reads every line, so that no early exit breaks the pipe under pipefail.
frontend_logged() { (($(since xdg-desktop-portal.service "$1" | awk 'END { print NR }') > 0)); }

# no_new_png BEFORE: no PNG is listed now that BEFORE did not list.
no_new_png() {
    local new
    new=$(comm -13 <(printf '%s\n' "$1") <(pngs))
    [[ -z $new ]] || fail "a new PNG was written: $new"
}

stage_deploy() {
    local found mark lines fallbacks
    [[ -x $BIN ]] || fail "$BIN is missing: build it in the rig first"
    guest_ssh "grep -q '^/usr/libexec/xdg-desktop-portal-athanor xdg-desktop-portal-athanor.service ' $ALLOW_LIST" ||
        fail "$ALLOW_LIST has no line for the backend: the image predates #1559"
    found=$(guest_ssh "for d in $CONF_DIRS; do for n in athanor-portals.conf cosmic-portals.conf portals.conf; do if [ -e \"\$d/\$n\" ]; then echo \"\$d/\$n\"; fi; done; done")
    [[ -z $found ]] || fail "a portals.conf takes precedence over the shipped one: $found"
    "$HERE/deploy.sh" \
        "$BIN:/usr/libexec/xdg-desktop-portal-athanor" \
        "$SOURCES/athanor-portals.conf:/usr/share/xdg-desktop-portal/athanor-portals.conf" \
        "$SOURCES/athanor.portal:/usr/share/xdg-desktop-portal/portals/athanor.portal" ||
        fail "deploy.sh failed"
    mark=$(cursor) || fail "the user journal's cursor could not be read"
    in_session "systemctl --user stop xdg-desktop-portal-athanor.service && systemctl --user restart xdg-desktop-portal.service" ||
        fail "the portal units did not restart"
    echo "frontend: $(guest_ssh rpm -q xdg-desktop-portal)"
    # Criterion 3 (acceptance 1): the frontend chose every backend from athanor-portals.conf.
    # It resolves the backends before it takes its bus name, so before the restart's job ends; the
    # unit's lines since the mark, at least the user manager's own, are the positive control that
    # the unit and the cursor read the journal they mean.
    wait_until 10 frontend_logged "$mark" || fail "no line of xdg-desktop-portal.service reached the journal since its restart"
    lines=$(since xdg-desktop-portal.service "$mark" | awk 'END { print NR }') ||
        fail "the frontend's journal since its restart could not be read"
    fallbacks=$(since xdg-desktop-portal.service "$mark" | awk '/last-resort fallback|UseIn/ { n++ } END { print n + 0 }') ||
        fail "the frontend's journal since its restart could not be read"
    echo "criterion 3: $lines lines of the frontend's journal since its restart, $fallbacks of them last-resort fallback or UseIn"
    ((lines > 0)) || fail "the frontend's journal since its restart is empty"
    ((fallbacks == 0)) || fail "the frontend chose a backend outside athanor-portals.conf: $(since xdg-desktop-portal.service "$mark" | grep -E 'last-resort fallback|UseIn')"
}

stage_granted() {
    local reply code uri
    probe perm-set yes || fail "the permission could not be set to yes"
    reply=$(probe shot) || fail "the request through the frontend got no answer"
    read -r code uri <<< "$reply"
    echo "granted: $reply"
    [[ $code == 0 ]] || fail "answered $reply, not 0"
    [[ $uri =~ ^file:///run/user/[0-9]+/xdg-desktop-portal-athanor/[^/]+\.png$ ]] ||
        fail "the URI $uri is not a PNG beneath the backend's runtime directory"
    [[ $(guest_ssh "head -c 8 $(printf %q "${uri#file://}") | od -An -tx1 | tr -d ' \n'") == 89504e470d0a1a0a ]] ||
        fail "${uri#file://} is not a PNG"
}

stage_denied() {
    local before reply
    probe perm-set no || fail "the permission could not be set to no"
    before=$(pngs)
    reply=$(probe shot) || fail "the request through the frontend got no answer"
    echo "denied: $reply"
    [[ ${reply%% *} == 2 ]] || fail "answered $reply, not 2"
    no_new_png "$before"
}

# With the permission granted, so that the 2 cannot be the frontend's refusal: 1.22.1 checks the
# permission only for a non-interactive request (screenshot.c, handle_screenshot_in_thread_func),
# and the backend's journal line proves the answer is its own (screenshot.rs, Mode::Interactive).
stage_interactive() {
    local before reply mark refused
    probe perm-set yes || fail "the permission could not be set to yes"
    before=$(pngs)
    mark=$(cursor) || fail "the user journal's cursor could not be read"
    reply=$(probe shot-interactive) || fail "the request through the frontend got no answer"
    echo "interactive: $reply"
    [[ ${reply%% *} == 2 ]] || fail "answered $reply, not 2"
    sleep 1 # journald stores the line after the backend has answered
    refused=$(since xdg-desktop-portal-athanor.service "$mark" | awk '/an interactive Screenshot is refused/ { n++ } END { print n + 0 }') ||
        fail "the backend's journal since the request could not be read"
    echo "interactive: $refused backend journal lines \"an interactive Screenshot is refused\" since the request"
    ((refused == 1)) || fail "the backend logged $refused refusals of an interactive Screenshot, not 1: the 2 is not the backend's"
    no_new_png "$before"
}

stage_direct() {
    local before reply
    probe perm-set yes || fail "the permission could not be set to yes"
    before=$(pngs)
    reply=$(probe direct) || fail "the direct call failed in the probe (lines above)"
    echo "direct: $reply"
    [[ $reply == org.freedesktop.DBus.Error.AccessDenied ]] || fail "the direct call got $reply, not AccessDenied"
    no_new_png "$before"
}

# Restores greetd's configuration and the permission, and fails, so the run exits non-zero,
# when either is not restored.
stage_cleanup() {
    local failed=
    CLEANED=1
    if ((GREETD_CHANGED)) && ! guest_ssh sudo ln -sfn "$GREETD_OWN" /etc/greetd/config.toml; then
        failed="/etc/greetd/config.toml may still log $GUEST_USER in"
    fi
    if [[ -n $ORIGINAL ]] && ! probe perm-set "$ORIGINAL"; then
        failed+="${failed:+; }the screenshot permission is not back to $ORIGINAL"
    fi
    if ! guest_ssh rm -f "/var/tmp/$PROBE"; then
        failed+="${failed:+; }/var/tmp/$PROBE is left in the guest"
    fi
    [[ -z $failed ]] || fail "$failed"
}

cleanup() {
    ((CLEANED)) || stage_cleanup
}
trap cleanup EXIT

STAGE=session
start_session
guest_ssh "cat > /var/tmp/$PROBE" < "$HERE/$PROBE" || fail "$PROBE could not be uploaded to the guest"
ORIGINAL=$(probe perm-get) || fail "the permission store could not be read"
echo "the caller's screenshot permission before the run: $ORIGINAL"
stages=("$@")
((${#stages[@]})) || stages=("${STAGES[@]}")
for STAGE in "${stages[@]}"; do
    [[ " ${STAGES[*]} " == *" $STAGE "* ]] || {
        echo "unknown stage: $STAGE (${STAGES[*]})" >&2
        exit 2
    }
    "stage_$STAGE"
    echo "PASS $STAGE"
done
