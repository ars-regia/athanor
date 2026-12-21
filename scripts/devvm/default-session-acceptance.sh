#!/usr/bin/env bash
# default-session-acceptance.sh [stage...]
# Items 9 to 15 and 17 to 19 of docs/architecture/doc_session.md section 5 (revision 4, SN13
# step 6) on the dev VM with athanor-sulphur installed: the greeter's default session on
# the own compositor, cosmic-comp's session as the second entry, the hand-offs of
# athanor-sulphur-session to cosmic-comp's session, the session lock's unit
# (athanor-lock.service, LP18 step 3), the idle daemon's unit, and the cleanup at the end of
# a session. The sessions are a
# test account's, signed in at the greeter through a throwaway uinput keyboard and read over
# AT-SPI by greeter_probe.py, as greeter-acceptance.sh does; the account's password is its
# name. The session menu is driven by the keyboard: from the password field, Tab reaches the
# menu, Enter opens it, Tab reaches cosmic-comp's entry and Space checks it. With no argument
# it runs every stage in order, once, on a VM sitting at the greeter; with arguments, only
# those, in the order given. Prints PASS <stage> or FAIL <stage>: <what was read>, and exits
# non-zero on the first failure. Screenshots of the greeter go to
# .scratch/default-session-acceptance/; look at them.
#
# The drop-ins of items 11 to 13 and of the debug logs are written as root under
# /run/systemd/user/<unit>.d/, which outlives the account's sessions; the trap removes them,
# with every other change a stage made in the guest. "Locked" is logind's LockedHint of
# the account's session, which athanor-lock sets (D41), and the lock's `locked` line in its
# journal, as in lock-acceptance.sh. The end-state checks also find no session-components
# process and no cosmic-greeter-locker.scope. They read REMOVED below: what
# athanor-sulphur-session removes.
#
#   account    pia (1006, "Pia"), password pia, her idle timers off; the greeter restarted
#   default    items 9 and 10: the menu shows both entries, "Athanor" checked and cosmic-comp's
#              with its line; a sign-in that leaves it alone starts the own compositor's
#              session: the compositor, the gate, shelld, the bar, the dock, athanor-osd,
#              athanor-polkit-agent, cosmic-settings-daemon, athanor-lock.service and
#              athanor-idle.service active,
#              athanor-control-center-shortcut inactive with its condition unmet; an X11 client
#              (x11_handshake.py) completes the connection setup through DISPLAY; with lingering, the bar's logout brings the
#              greeter back with the default checked and the end state of item 10 (the
#              session's units inactive, its variables gone, ATHANOR_OWN_COMPOSITOR and
#              XKB_DEFAULT_* included), no unit failed and no core dump since the sign-in
#   portal     item 10 with xdg-desktop-portal running (#1939): a Settings ReadOne on the
#              portal starts xdg-desktop-portal.service on D-Bus, as any client's first call
#              does, and it is listed among the units that need graphical-session.target; the
#              bar's logout then brings the greeter back within 60 s in the end state of
#              `default`, the portal and graphical-session.target inactive, no unit failed and
#              no core dump since the sign-in
#   cosmic     items 9 and 10: with cosmic-comp's entry checked, athanor-session starts,
#              athanor-sulphur.service inactive, ATHANOR_OWN_COMPOSITOR unset, athanor-lock.service
#              (NRestarts 0) and athanor-idle.service active, the shortcut unit run with its condition
#              met; the lock and the idle lock hold as in `lock`; locked, a wrong password leaves it
#              locked, and after a SIGKILL of the lock the session stays locked, a new lock
#              confirms and the password unlocks (D-1)
#   grants     item 10: with the compositor's debug log on, a line granting something to the
#              bar, the dock, the launcher (Super), the control center (the bar's button),
#              athanor-lock, athanor-idle, athanor-osd and athanor-polkit-agent; no top or
#              overlay surface closed
#   lock       item 10: a GTK window holding an inhibitor through zwp_idle_inhibit_manager_v1,
#              seen under WAYLAND_DEBUG=1, keeps the session unlocked past a one-minute idle
#              time; once it closes, athanor-idle locks within 90 s; `loginctl lock-session`
#              locks; the password unlocks each time
#   dock       item 10 and question 11: a press on the dock's pinned, running entry, and
#              Ctrl+Alt+Tab to the dock then Enter on it, each activate its window from under
#              another, the dock's journal under WAYLAND_DEBUG=1 (set in the manager's
#              environment: a drop-in would void the dock's grants) holding an `activate` of
#              athanor_toplevel_actions_v1 for each
#   activation doc_bar.md BR2.4 (#1878): with lingering and another window active, the dock's
#              entry of a pinned application that is not running, reached by Ctrl+Alt+Tab and
#              Tab and started by Enter, starts a unit holding XDG_ACTIVATION_TOKEN and an equal
#              DESKTOP_STARTUP_ID, and its window takes the focus; started through the entry's
#              AT-SPI action, whose request names the dock's last key press, no longer the
#              seat's latest input once another window took the focus, its unit holds a token
#              too, which Sulphur did not grant, and its window opens without the focus; Enter
#              again gives it the focus; no unit failed and no core dump since the sign-in
#   kill       item 11: with lingering, SIGKILL of athanor-sulphur.service brings the greeter
#              back within 20 s in the end state, the compositor failed with Result=signal,
#              no session of the account and no cosmic-comp of hers
#   exit       item 11: a compositor that exits at once hands the sign-in to cosmic-comp's
#              session within 10 s, the journal naming the unit's result
#   gate       item 12: a failing readiness gate hands it off within 10 s, one that never
#              answers within 30 s; the journal shows the gate's failure, the compositor's
#              failed ExecStartPost=, then the hand-off
#   ready      item 13: a compositor that never sends READY=1 hands it off within 75 s, the
#              journal showing the start timeout, then the hand-off
#   keyboard   item 14: US-International types é from the dead acute and e; US types an
#              apostrophe at once and leaves XKB_DEFAULT_VARIANT out of the compositor's
#              environment
#   linger     item 15: with lingering, SIGKILL of athanor-sulphur-session brings the
#              greeter back, which draws and takes keys while the compositor still runs, no
#              session-components process left; a sign-in to
#              cosmic-comp's entry stops the compositor in athanor-session's cleanup before
#              cosmic-comp starts, and runs the shortcut unit; after a second SIGKILL, a sign-in
#              to the default stops the compositor in step 1 before it starts it again
#   a11y       items 17 and 18 left with #864 (SN15 step 2): with the magnifier's GNOME key
#              true and a11y_screen_filter.ron holding the inversion, the default starts, the
#              compositor's journal shows the magnifier turned on by the bar and the shader
#              compiled, and the bar has copied the inversion into org.athanor.desktop.a11y
#              once (ADR-0150 P3); a frame's pixels are not looked at
#   localed    item 19: systemd-localed masked and stopped hands the sign-in off, the journal
#              naming the failed read of X11Layout
#   absent     item 9: with the compositor's files removed under `bootc usr-overlay`, no menu,
#              and a sign-in starts athanor-session, its cleanup passing over the absent unit;
#              reboots to put /usr back
#   boot       item 10: after a reboot, the first sign-in reaches the own compositor's session
#              with athanor-lock.service and athanor-idle.service active
#   cleanup    removes the account and the probes; run only on request
#
# Not here: that the screen stays lit under the
# inhibitor, which only the console shows (the stage reads the lock, not the output power);
# the lines of athanor-lock, athanor-idle, athanor-osd and athanor-polkit-agent against SN12's
# derivation run, and
# `verify.py allow-list`, which are read from the pull request and the tree; question 12's
# lock on PrepareForSleep; item 16, which is the maintainer's. The dock's entry is pressed
# through its AT-SPI action, as a click is handled, not with the pointer.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"
# shellcheck source-path=SCRIPTDIR
source "$HERE/a11y-bus.sh"

SHOTS=$ROOT/.scratch/default-session-acceptance
STAGES=(account default portal cosmic grants lock dock activation kill exit gate ready keyboard linger a11y localed absent boot)
USER_NAME=pia
FULL_NAME=Pia
USER_UID=1006
RUNTIME=/run/user/$USER_UID
HOME_DIR=/home/$USER_NAME
CONFIG=$HOME_DIR/.config
FAVORITES=$CONFIG/athanor/bar/favorites.toml
LAYOUT=$CONFIG/athanor/bar/layout.toml
IDLE_DIR=$CONFIG/cosmic/com.system76.CosmicIdle/v1
FILTER=$HOME_DIR/.local/state/cosmic-comp/a11y_screen_filter.ron
PROBE_DIR=/run/greeter-acceptance
DEFAULT_TITLE=Athanor
COSMIC_TITLE="Athanor on cosmic-comp"
COSMIC_LINE="Workspace overview and Alt+Tab"
SCRIPT=/usr/bin/athanor-sulphur-session
READER=/usr/bin/athanor-sulphur
COMPOSITOR=athanor-sulphur.service
GATE=athanor-desktop.service
SHORTCUT=athanor-control-center-shortcut.service
LOCK=athanor-lock.service
LOCKED_LINE='athanor-lock: locked'
IDLE=athanor-idle.service
DROP_IN=default-session-acceptance.conf
WINDOW_UNIT=default-session-acceptance-window
APP_A=os.athanor.SessionAcceptanceA
APP_B=os.athanor.SessionAcceptanceB
APP_C=os.athanor.SessionAcceptanceC
# The dock entry the activation stage pins.
C_ENTRY=$HOME_DIR/.local/share/applications/$APP_C.desktop
# What the session's end removes from the user manager: the names of the display (SN2), and
# what only the own compositor's session sets.
REMOVED=(WAYLAND_DISPLAY DISPLAY XDG_SESSION_TYPE XDG_SESSION_CLASS ATHANOR_OWN_COMPOSITOR
    XKB_DEFAULT_LAYOUT XKB_DEFAULT_VARIANT XKB_DEFAULT_OPTIONS)
# The session's units, none of which is active once it ended (item 2).
PORTAL=xdg-desktop-portal.service
SESSION_UNITS=(athanor-session.target "$COMPOSITOR" "$GATE" athanor-shelld.service
    athanor-bar.service athanor-dock.service "$LOCK" "$IDLE")
# systemd-coredump's MESSAGE_ID for a core dump.
COREDUMP_ID=fc2e22bc6ee647b6b90729ab34a250b1
STAGE=
WORK=$(mktemp -d)
# What a stage changed in the guest and must put back, even when it fails.
DROP_INS=() KEYMAP_SAVED='' LINGER_SET='' FAVORITES_SAVED='' USR_STRIPPED='' IDLE_SET=''
FILTER_SET='' LOCALED_MASKED='' ACTIVATION_SET='' DEBUG_ENV_SET='' LAYOUT_SAVED=''
# The unit launch_c started last.
LAUNCHED=''
# Set by sign_in: the guest's second, and this host's $SECONDS, at the password's Enter.
SIGN_IN_SINCE='' SIGN_IN_AT=''
# Every restore is tried, whatever failed before it, and each one that fails is named.
finish() {
    set +e
    rm -rf "$WORK"
    local unit
    for unit in "${DROP_INS[@]}"; do
        guest_ssh "sudo rm -f /run/systemd/user/$unit.d/$DROP_IN" ||
            echo "NOT RESTORED: /run/systemd/user/$unit.d/$DROP_IN is still there"
    done
    if ((${#DROP_INS[@]})) && user_up; then
        in_session systemctl --user daemon-reload || echo "NOT RESTORED: $USER_NAME's user manager did not reload"
    fi
    if [[ -n $LOCALED_MASKED ]]; then
        guest_ssh sudo systemctl unmask --runtime systemd-localed.service ||
            echo "NOT RESTORED: systemd-localed.service is still masked in /run"
    fi
    if [[ -n $KEYMAP_SAVED ]]; then
        guest_ssh "sudo localectl set-x11-keymap --no-convert $KEYMAP_SAVED" ||
            echo "NOT RESTORED: the system keyboard; set it back with localectl set-x11-keymap --no-convert $KEYMAP_SAVED"
    fi
    if [[ -n $FILTER_SET ]]; then
        guest_ssh "sudo rm -f $FILTER" || echo "NOT RESTORED: $FILTER is still there"
    fi
    if [[ -n $IDLE_SET ]]; then
        idle_set None || echo "NOT RESTORED: $IDLE_DIR/screen_off_time is not None"
    fi
    if [[ -n $ACTIVATION_SET ]]; then
        guest_ssh "sudo rm -f $C_ENTRY" || echo "NOT RESTORED: $C_ENTRY is still there"
        local units=("$WINDOW_UNIT-b")
        if [[ -n $LAUNCHED ]]; then units+=("$LAUNCHED"); fi
        if user_up; then
            for unit in "${units[@]}"; do
                if is_active "$unit"; then
                    in_session systemctl --user stop "$unit" || echo "NOT RESTORED: $unit still runs"
                fi
            done
        fi
    fi
    if [[ -n $DEBUG_ENV_SET ]] && user_up; then
        in_session systemctl --user unset-environment WAYLAND_DEBUG ||
            echo "NOT RESTORED: WAYLAND_DEBUG is still set in $USER_NAME's user manager"
    fi
    if [[ -n $FAVORITES_SAVED ]]; then
        favorites_restored || echo "NOT RESTORED: $FAVORITES ($FAVORITES_SAVED by the dock stage)"
    fi
    if [[ -n $LAYOUT_SAVED ]]; then
        layout_restored || echo "NOT RESTORED: $LAYOUT ($LAYOUT_SAVED by the dock stage)"
    fi
    a11y_restore "$USER_NAME" || echo "NOT RESTORED: the accessibility bus of $USER_NAME"
    a11y_restore greetd || echo "NOT RESTORED: the accessibility bus of the greeter"
    if [[ -n $LINGER_SET ]]; then
        guest_ssh sudo loginctl disable-linger "$USER_NAME" || echo "NOT RESTORED: lingering is still enabled for $USER_NAME"
    fi
    [[ -z $USR_STRIPPED ]] || echo "NOT RESTORED: /usr stays without the compositor until the guest reboots"
}
trap finish EXIT

fail() { # fail WHAT-WAS-READ
    echo "FAIL $STAGE: $*"
    exit 1
}

# Polls COMMAND once a second until it succeeds; returns 1 after SECONDS, printing what the
# last attempt wrote to stderr.
wait_until() { # wait_until SECONDS COMMAND...
    local deadline=$((SECONDS + $1))
    shift
    until "$@" 2> "$WORK/wait.err"; do
        if ((SECONDS >= deadline)); then
            cat "$WORK/wait.err" >&2
            return 1
        fi
        sleep 1
    done
}

# Runs a command as the test account, on its user manager's bus. sudo opens no logind
# session, so it neither keeps the user manager running nor counts as a sign-in.
in_session() {
    guest_ssh "sudo -u $USER_NAME env XDG_RUNTIME_DIR=$RUNTIME \
DBUS_SESSION_BUS_ADDRESS=unix:path=$RUNTIME/bus $*"
}

# Whether the account's GSettings key SCHEMA KEY holds VALUE.
in_session_is() { # in_session_is SCHEMA KEY VALUE
    local value
    value=$(in_session gsettings get "$1" "$2") || return 1
    [[ $value == "$3" ]]
}

# Puts the probes and their key tables in the guest; /run is empty after every boot.
push_probe() {
    guest_ssh "sudo install -d -m 0755 $PROBE_DIR"
    local file
    for file in keyboard_type.py greeter_probe.py session_window.py dock_press.py x11_handshake.py; do
        guest_ssh "sudo tee $PROBE_DIR/$file > /dev/null" < "$HERE/$file"
    done
}

# Sal joins greetd's accessibility bus once org.a11y.Status IsEnabled is true there, so each probe
# sets it first (a11y-bus.sh): a restarted greeter starts with it off.
probe() { a11y_on greetd && guest_ssh "sudo python3 -B $PROBE_DIR/greeter_probe.py $(printf '%q ' "$@")"; }

type_keys() { guest_ssh "sudo python3 - $(printf '%q ' "$@")" < "$HERE/keyboard_type.py"; }

shot() { # shot NAME: the greeter, as greetd's user, against its own compositor
    sleep 2
    # shellcheck disable=SC2016 # expanded by the guest's shell
    guest_ssh 'sudo -u greetd env XDG_RUNTIME_DIR=/run/user/$(id -u greetd) WAYLAND_DISPLAY=wayland-1 grim -' \
        > "$SHOTS/$1.png" || fail "no screenshot $1: grim refused"
}

greeter_up() { probe tree > /dev/null; }

# The ids of the test account's user sessions that are not closing, in SESSIONS; not the
# session logind lists for a lingering user manager (class manager, systemd 256).
# `list-sessions --json` carries no state, so each session's is read; one that ends between
# the two reads is gone once logind removed its state file. A failed read fails the stage:
# it must not read as "not signed in".
SESSIONS=''
read_sessions() {
    local list ids
    list=$(guest_ssh loginctl list-sessions --json=short) || fail "cannot list the guest's sessions"
    ids=$(jq -r --arg u "$USER_NAME" \
        '.[] | select(.user == $u and ((.class // "user") | startswith("user"))) | .session' <<< "$list") ||
        fail "cannot parse the guest's sessions: $list"
    SESSIONS=$(guest_ssh "for id in ${ids//$'\n'/ }; do
        if ! state=\$(loginctl show-session \$id -p State --value); then
            [ ! -e /run/systemd/sessions/\$id ] || exit 1
        elif [ \"\$state\" != closing ]; then echo \$id; fi
    done") || fail "cannot read the state of $USER_NAME's sessions $ids"
}

signed_in() {
    read_sessions
    [[ -n $SESSIONS ]]
}

greeter_back() { ! signed_in && greeter_up; }

user_up() { guest_ssh systemctl is-active --quiet "user@$USER_UID.service"; }

is_active() { in_session systemctl --user is-active --quiet "$1"; }

cosmic_running() { guest_ssh pgrep -u "$USER_NAME" -x cosmic-comp > /dev/null; }

# The user manager's environment, one NAME=VALUE per line, in ENVIRONMENT.
ENVIRONMENT=''
read_environment() {
    ENVIRONMENT=$(in_session systemctl --user show-environment) || fail "systemctl --user show-environment failed"
}

user_down() { ! user_up; }

# The session menu's accessible description: the title of the checked entry.
menu_checked() {
    probe tree | jq -r 'first(.[] | select(.name == "Session" and .showing) | .description) // ""'
}

# The menu is on the card's page, which the greeter shows once a card is open.
expect_default_checked() {
    local checked
    probe open-card "$FULL_NAME" || fail "no card of $FULL_NAME to open"
    checked=$(menu_checked)
    [[ $checked == "$DEFAULT_TITLE" ]] || fail "the menu has '$checked' checked, not the default"
}

# The journal of the boot since SINCE (seconds since the epoch), as root, every source.
journal() { # journal SINCE [journalctl argument...]
    local since=$1
    shift
    guest_ssh "sudo journalctl -q -b --since @$since $(printf '%q ' "$@")"
}

# The entries of the account's user unit UNIT since SINCE: its own output and its manager's
# messages about it. Matched by field, since --user-unit under sudo matches root's units.
unit_journal() { # unit_journal SINCE UNIT [journalctl argument...]
    local since=$1 unit=$2
    shift 2
    journal "$since" "$@" _UID="$USER_UID" USER_UNIT="$unit" + _UID="$USER_UID" _SYSTEMD_USER_UNIT="$unit"
}

now() { guest_ssh date +%s; }

# A drop-in for the account's user unit UNIT, written as root under /run/systemd/user, where
# it outlives her sessions; read by a manager that starts afresh or reloads.
drop_in() { # drop_in UNIT TEXT
    guest_ssh "sudo install -d -m 0755 /run/systemd/user/$1.d"
    printf '%s\n' "$2" | guest_ssh "sudo tee /run/systemd/user/$1.d/$DROP_IN > /dev/null"
    DROP_INS+=("$1")
    ! user_up || in_session systemctl --user daemon-reload
}

drop_in_removed() { # drop_in_removed UNIT
    guest_ssh "sudo rm -f /run/systemd/user/$1.d/$DROP_IN"
    local kept=() unit
    for unit in "${DROP_INS[@]}"; do
        [[ $unit == "$1" ]] || kept+=("$unit")
    done
    DROP_INS=("${kept[@]}")
    ! user_up || in_session systemctl --user daemon-reload
}

linger_on() {
    guest_ssh sudo loginctl enable-linger "$USER_NAME"
    LINGER_SET=1
}

# The Power page's screen-off time, which athanor-idle follows, in cosmic-settings' RON form: None, or Some(<milliseconds>).
idle_set() { # idle_set VALUE
    printf '%s\n' "$1" | guest_ssh "sudo -u $USER_NAME tee $IDLE_DIR/screen_off_time > /dev/null"
}

# Checks cosmic-comp's entry from the open card's password field, and goes back to the field.
check_cosmic() {
    type_keys @tab @enter
    sleep 1
    type_keys @tab ' ' @escape
    [[ $(menu_checked) == "$COSMIC_TITLE" ]] || fail "the keyboard did not check cosmic-comp's entry: '$(menu_checked)'"
    type_keys @shift+tab
}

# Signs in as the test account from the open greeter, with SESSION's entry checked, and
# waits for her session. SIGN_IN_SINCE and SIGN_IN_AT mark the password's Enter.
sign_in() { # sign_in own|cosmic
    probe open-card "$FULL_NAME" || fail "no card of $FULL_NAME to open"
    [[ $1 == own ]] || check_cosmic
    SIGN_IN_SINCE=$(now)
    SIGN_IN_AT=$SECONDS
    type_keys "$USER_NAME" @enter
    wait_until 60 signed_in || fail "no session of $USER_NAME 60 s after the password"
}

# The compositor's main process, 0 when it has none.
compositor_pid() { in_session systemctl --user show -p MainPID --value "$COMPOSITOR"; }

# The compositor is active with a main process other than BEFORE.
compositor_restarted() { # compositor_restarted BEFORE
    local pid
    pid=$(compositor_pid) || return 1
    [[ $pid != 0 && $pid != "$1" ]] && is_active "$COMPOSITOR"
}

# Signs in to the default and waits for a compositor this sign-in started, which a
# compositor left running by a killed script is not, the session target, the lock and athanor-idle.service.
own_up() {
    local before=0 unit
    if user_up; then
        before=$(compositor_pid) || fail "cannot read the MainPID of $COMPOSITOR"
    fi
    sign_in own
    wait_until 60 compositor_restarted "$before" ||
        fail "no $COMPOSITOR started 60 s after the sign-in: $(in_session systemctl --user --failed --no-legend)"
    wait_until 60 is_active athanor-session.target ||
        fail "athanor-session.target is not active 60 s after the sign-in: $(in_session systemctl --user --failed --no-legend)"
    for unit in "$LOCK" "$IDLE"; do
        wait_until 20 is_active "$unit" || fail "$unit is not active in the default session"
    done
}

# cosmic-comp's session started from a sign-in to the default within LIMIT seconds of the
# password, the journal naming CAUSE in the hand-off under athanor-sulphur-session at
# warning, the compositor inactive and ATHANOR_OWN_COMPOSITOR unset.
handed_off() { # handed_off LIMIT CAUSE
    local log
    wait_until "$1" cosmic_running || fail "no cosmic-comp of $USER_NAME $1 s after the password"
    echo "cosmic-comp's session started $((SECONDS - SIGN_IN_AT)) s after the password"
    ((SECONDS - SIGN_IN_AT <= $1)) || fail "cosmic-comp's session started later than $1 s after the password"
    log=$(journal "$SIGN_IN_SINCE" -o cat -p warning -t athanor-sulphur-session)
    grep -F "starting cosmic-comp's session" <<< "$log" | grep -F -- "$2" > /dev/null ||
        fail "no hand-off naming '$2' under athanor-sulphur-session: $log"
    ! is_active "$COMPOSITOR" || fail "$COMPOSITOR is active in cosmic-comp's session"
    read_environment
    ! grep -q '^ATHANOR_OWN_COMPOSITOR=' <<< "$ENVIRONMENT" ||
        fail "ATHANOR_OWN_COMPOSITOR is set in cosmic-comp's session"
}

# Ends the account's sessions as root and waits for the greeter.
terminated() {
    guest_ssh sudo loginctl terminate-user "$USER_NAME"
    wait_until 60 greeter_back || fail "no greeter 60 s after terminate-user"
}

# The bar's Log Out: StopUnit of graphical-session.target on the session bus (athanor-bar,
# src/logind.rs), made here without its confirmation dialog.
log_out() { in_session busctl --user call org.freedesktop.systemd1 /org/freedesktop/systemd1 \
    org.freedesktop.systemd1.Manager StopUnit ss graphical-session.target replace > /dev/null; }

# The end of the own compositor's session: the greeter back within SECONDS-ALLOWED of
# STARTED-AT with the default checked, no session of the account, and, while her user manager
# still runs, none of the session's units active, none of REMOVED left in the manager and
# XDG_CURRENT_DESKTOP still environment.d's value.
ended() { # ended SECONDS-ALLOWED STARTED-AT(SECONDS)
    wait_until "$1" greeter_back || fail "no greeter $1 s after the session's end"
    echo "the greeter came back after $((SECONDS - $2)) s"
    ((SECONDS - $2 <= $1)) || fail "the greeter came back later than $1 s after the session's end"
    expect_default_checked
    no_old_locker
    if ! user_up; then
        echo "the user manager had stopped: nothing of the session is left to read"
        return
    fi
    local unit name
    for unit in "${SESSION_UNITS[@]}" cosmic-greeter-locker.scope; do
        ! is_active "$unit" || fail "$unit is still active"
    done
    read_environment
    for name in "${REMOVED[@]}"; do
        ! grep -q "^$name=" <<< "$ENVIRONMENT" || fail "$name is left in the user manager"
    done
    grep -q '^XDG_CURRENT_DESKTOP=Athanor:COSMIC$' <<< "$ENVIRONMENT" ||
        fail "XDG_CURRENT_DESKTOP is not environment.d's Athanor:COSMIC"
}

# No unit of the account failed, and no core dump since SINCE; needs her user manager.
no_failures() { # no_failures SINCE
    local failed dumps
    user_up || fail "the user manager stopped: lingering is not on"
    failed=$(in_session systemctl --user list-units --failed --no-legend --plain) || fail "systemctl --user list-units --failed"
    [[ -z $failed ]] || fail "units failed: $failed"
    dumps=$(journal "$1" -o cat MESSAGE_ID="$COREDUMP_ID") || fail "cannot read the journal's core dumps"
    [[ -z $dumps ]] || fail "core dumps since the sign-in: $dumps"
}

# systemd's MESSAGE_ID for a unit's start job beginning, its "Starting" line.
UNIT_STARTING_ID=7d4958e842da4a758f6c1cdc7b36dcc5
# The guest's second just before the logout of stage_default and stage_cosmic.
LOGOUT_SINCE=''

# No locker crash and no respawn at the logout (#1908): since the sign-in, no core dump of the
# lock, no panic line of it and no line of the old supervisor; since LOGOUT_SINCE, no start of
# the lock's unit.
no_respawn() {
    local log
    log=$(journal "$SIGN_IN_SINCE" -o cat MESSAGE_ID="$COREDUMP_ID") || fail "cannot read the journal's core dumps"
    ! grep -q athanor-lock <<< "$log" || fail "a core dump of the lock since the sign-in: $log"
    log=$(unit_journal "$SIGN_IN_SINCE" "$LOCK" -o cat) || fail "cannot read the lock's journal"
    ! grep -q panicked <<< "$log" || fail "the lock panicked since the sign-in"
    log=$(journal "$SIGN_IN_SINCE" -o cat) || fail "cannot read the journal"
    ! grep -q session-components <<< "$log" || fail "a session-components line since the sign-in"
    log=$(journal "$LOGOUT_SINCE" -o short-unix _UID="$USER_UID" USER_UNIT="$LOCK" MESSAGE_ID="$UNIT_STARTING_ID") ||
        fail "cannot read the user manager's journal"
    [[ -z $log ]] || fail "$LOCK started again after the logout began: $log"
}

# Fails the stage when a session-components process of the old locker's supervisor runs; the
# bracket keeps pgrep from finding the SSH login's own command line. pgrep exits 1 when it
# finds nothing.
no_old_locker() {
    local out
    out=$(guest_ssh "pgrep -a -f '[s]ession-components'; echo \"status=\$?\"") || fail "cannot run pgrep"
    [[ ${out##*status=} == 1 ]] || fail "a session-components process runs, or pgrep failed: ${out%status=*}"
}

# Prints yes or no, logind's LockedHint of the account's session, which athanor-lock sets;
# nothing when the read fails, so that neither predicate holds then.
lock_state() {
    local id
    read_sessions
    id=${SESSIONS%%$'\n'*}
    [[ -n $id ]] || return 0
    guest_ssh loginctl show-session "$id" -p LockedHint --value
}
# Locked: the hint, and the lock's journal line since the epoch second LOCK_SINCE.
locked() {
    local log
    [[ $(lock_state) == yes ]] &&
        log=$(guest_ssh sudo journalctl -q -b --since "@$LOCK_SINCE" -o cat "_SYSTEMD_USER_UNIT=$LOCK") &&
        grep -qF -- "$LOCKED_LINE" <<< "$log"
}
unlocked() { [[ $(lock_state) == no ]]; }
LOCK_SINCE=0

# Types the password into the lock and waits for the unlock.
unlock() {
    # The field takes keys once the lock holds; on a virgl VM its surfaces take a moment to map.
    sleep 5
    type_keys "$USER_NAME" @enter
    wait_until 10 unlocked || fail "still locked 10 s after the password"
}

# `loginctl lock-session` locks the session, the password unlocks it, and a one-minute idle
# time locks it again, which the password unlocks.
lock_holds() {
    unlocked || fail "the session is locked, or its lock cannot be read, before the lock"
    read_sessions
    [[ -n $SESSIONS ]] || fail "no session of $USER_NAME to lock"
    LOCK_SINCE=$(guest_ssh date +%s)
    guest_ssh sudo loginctl lock-session "${SESSIONS%%$'\n'*}"
    wait_until 10 locked || fail "no lock 10 s after loginctl lock-session"
    unlock
    LOCK_SINCE=$(guest_ssh date +%s)
    IDLE_SET=1
    idle_set 'Some(60000)'
    wait_until 90 locked || fail "no lock 90 s after a one-minute idle time"
    idle_set None
    IDLE_SET=''
    unlock
}

# D-1: locked, a wrong password leaves the session locked; the lock killed with SIGKILL
# leaves it locked and a new lock confirms; the password then unlocks it.
lock_survives() {
    local since
    read_sessions
    LOCK_SINCE=$(guest_ssh date +%s)
    guest_ssh sudo loginctl lock-session "${SESSIONS%%$'\n'*}"
    wait_until 10 locked || fail "no lock 10 s after loginctl lock-session"
    sleep 5
    since=$(guest_ssh date +%s)
    type_keys lockacceptance7319 @enter
    wait_until 10 in_journal "$since" "pam_unix(athanor-lock:auth): authentication failure" ||
        fail "no PAM failure of athanor-lock 10 s after a wrong password"
    [[ $(lock_state) == yes ]] || fail "a wrong password unlocked the session"
    LOCK_SINCE=$(guest_ssh date +%s)
    in_session systemctl --user kill -s KILL "$LOCK"
    [[ $(lock_state) == yes ]] || fail "the hint fell when the lock died"
    wait_until 10 locked || fail "no new lock 10 s after the SIGKILL of the lock"
    unlock
}

# Whether the system journal holds, since the epoch second SINCE, a line containing TEXT.
in_journal() { # in_journal SINCE TEXT
    local log
    log=$(guest_ssh sudo journalctl -q -b --since "@$1" -o cat) && grep -qF -- "$2" <<< "$log"
}

window_up() { # window_up APP-ID UNIT [COMMAND [systemd-run argument...]]
    local app=$1 unit=$2 command=${3:-window}
    shift $(($# < 3 ? $# : 3))
    in_session systemd-run --user --quiet --collect --unit="$unit" "$@" \
        python3 "$PROBE_DIR/session_window.py" "$command" "$app" || fail "systemd-run $unit"
    sleep 3
}

# What the processes of the account's transient unit UNIT wrote since SINCE.
window_journal() { # window_journal SINCE UNIT [journalctl argument...]
    local since=$1 unit=$2
    shift 2
    journal "$since" -o cat "$@" _UID="$USER_UID" _SYSTEMD_USER_UNIT="$unit.service"
}

app_active() { in_session python3 - active "$1" < "$HERE/session_window.py"; }

# What `activate` requests the dock sent on athanor_toplevel_actions_v1 since SINCE.
activations() { # activations SINCE
    unit_journal "$1" athanor-dock.service -o cat |
        # libwayland logs interface#id, wayland-rs (the Sal dock) interface@id.
        grep -cE -- '-> athanor_toplevel_actions_v1[@#][0-9]+\.activate\(' || [[ $? == 1 ]]
}

stage_account() {
    if guest_ssh getent passwd "$USER_NAME" > /dev/null; then
        fail "$USER_NAME exists: this stage wants a VM without her; run cleanup first"
    fi
    guest_ssh "sudo useradd -m -u $USER_UID -c $FULL_NAME -s /bin/bash $USER_NAME"
    guest_ssh "echo $USER_NAME:$USER_NAME | sudo chpasswd"
    # athanor-idle's timers, which follow the Power page, would blank, lock and suspend the guest in a long stage,
    # as start.sh says for the VM's own user; `lock` sets the screen-off time it reads.
    guest_ssh "sudo -u $USER_NAME mkdir -p $IDLE_DIR && for key in screen_off_time suspend_on_ac_time suspend_on_battery_time; do
        printf None | sudo -u $USER_NAME tee $IDLE_DIR/\$key > /dev/null || exit 1; done"
    guest_ssh sudo systemctl restart greetd
    wait_until 60 greeter_up || fail "no greeter 60 s after restarting greetd"
}

stage_default() {
    local tree unit result display xauthority started
    linger_on
    expect_default_checked
    type_keys @tab @enter
    sleep 1
    tree=$(probe tree)
    jq -e --arg d "$DEFAULT_TITLE" --arg c "$COSMIC_TITLE" --arg l "$COSMIC_LINE" '
        def entries($t): [.[] | select(.name == $t and .showing and .role == "radio menu item")];
        (entries($d) | length > 0 and all(.checked))
        and (entries($c) | length > 0 and all((.checked | not) and .description == $l))' \
        <<< "$tree" > /dev/null || fail "the menu does not show both entries with the default checked: $tree"
    shot menu
    type_keys @escape @shift+tab @escape
    own_up
    for unit in "$GATE" athanor-shelld.service athanor-bar.service athanor-dock.service athanor-osd.service \
        athanor-polkit-agent.service cosmic-settings-daemon.service; do
        wait_until 20 is_active "$unit" || fail "$unit is not active in the default session"
    done
    result=$(in_session systemctl --user show -p ActiveState -p ConditionResult "$SHORTCUT" | sort | paste -sd ' ') ||
        fail "systemctl --user show $SHORTCUT failed"
    [[ $result == "ActiveState=inactive ConditionResult=no" ]] || fail "$SHORTCUT: '$result', not inactive with its condition unmet"
    read_environment
    display=$(sed -n 's/^DISPLAY=//p' <<< "$ENVIRONMENT")
    [[ -n $display ]] || fail "no DISPLAY in the user manager"
    xauthority=$(sed -n 's/^XAUTHORITY=//p' <<< "$ENVIRONMENT")
    in_session env DISPLAY="$display" ${xauthority:+XAUTHORITY="$xauthority"} python3 -B "$PROBE_DIR/x11_handshake.py" ||
        fail "no X11 connection setup through DISPLAY=$display"
    started=$SECONDS
    LOGOUT_SINCE=$(now)
    log_out
    ended 60 "$started"
    no_failures "$SIGN_IN_SINCE"
    no_respawn
}

stage_portal() {
    local deps started unit
    linger_on
    own_up
    in_session busctl --user call org.freedesktop.portal.Desktop /org/freedesktop/portal/desktop \
        org.freedesktop.portal.Settings ReadOne ss org.freedesktop.appearance color-scheme > /dev/null ||
        fail "the Settings portal did not answer"
    wait_until 20 is_active "$PORTAL" || fail "$PORTAL is not active after the portal call"
    deps=$(in_session systemctl --user list-dependencies --reverse --plain graphical-session.target) ||
        fail "systemctl --user list-dependencies failed"
    grep -q "$PORTAL" <<< "$deps" || fail "$PORTAL does not need graphical-session.target: $deps"
    started=$SECONDS
    log_out
    ended 60 "$started"
    for unit in "$PORTAL" graphical-session.target; do
        ! is_active "$unit" || fail "$unit is still active after the logout"
    done
    no_failures "$SIGN_IN_SINCE"
}

stage_cosmic() {
    local unit result
    sign_in cosmic
    wait_until 60 cosmic_running || fail "no cosmic-comp of $USER_NAME 60 s after the password"
    [[ -n $(journal "$SIGN_IN_SINCE" -o cat -t athanor-session) ]] || fail "no athanor-session line in the journal"
    ! is_active "$COMPOSITOR" || fail "$COMPOSITOR is active in cosmic-comp's session"
    read_environment
    ! grep -q '^ATHANOR_OWN_COMPOSITOR=' <<< "$ENVIRONMENT" || fail "ATHANOR_OWN_COMPOSITOR is set in cosmic-comp's session"
    for unit in "$LOCK" "$IDLE"; do
        wait_until 20 is_active "$unit" || fail "$unit is not active in cosmic-comp's session"
    done
    [[ $(in_session systemctl --user show -P NRestarts "$LOCK") == 0 ]] || fail "$LOCK restarted in cosmic-comp's session"
    wait_until 20 in_session "systemctl --user show -p ConditionResult --value $SHORTCUT | grep -qx yes" ||
        fail "$SHORTCUT did not run with its condition met"
    lock_holds
    lock_survives
    LOGOUT_SINCE=$(now)
    log_out
    wait_until 60 greeter_back || fail "no greeter 60 s after the logout"
    expect_default_checked
    no_respawn
}

# The clients the allow-list grants something, by executable under /usr/bin.
GRANTED=(athanor-bar athanor-dock athanor-launcher athanor-control-center athanor-lock athanor-idle athanor-osd
    athanor-polkit-agent)
GRANTS_LOG=''

# Reads the compositor's journal since the sign-in into GRANTS_LOG and holds once each of
# GRANTED has a connection line.
all_connected() {
    local name
    # tracing's fmt colours its fields when it is not told otherwise: read them without.
    GRANTS_LOG=$(unit_journal "$SIGN_IN_SINCE" "$COMPOSITOR" -o cat | sed 's/\x1b\[[0-9;]*m//g') || return 1
    for name in "${GRANTED[@]}"; do
        grep -F "executable: \"/usr/bin/$name\"" <<< "$GRANTS_LOG" | grep 'a client connected' > /dev/null || {
            echo "no connection of /usr/bin/$name in the compositor's debug log" >&2
            return 1
        }
    done
}

stage_grants() {
    local name line closed
    drop_in "$COMPOSITOR" $'[Service]\nEnvironment=RUST_LOG=athanor_sulphur=debug'
    own_up
    type_keys @super
    sleep 3
    type_keys @escape
    in_session python3 - athanor-bar "'Control center'" < "$HERE/dock_press.py" ||
        fail "no showing 'Control center' button on the bar"
    wait_until 20 all_connected || fail "a client did not connect within 20 s"
    for name in "${GRANTED[@]}"; do
        line=$(grep -F "executable: \"/usr/bin/$name\"" <<< "$GRANTS_LOG" | grep 'a client connected')
        # tracing prints the compositor's Grants with Debug: both parts empty is a grant of nothing.
        ! grep -qF 'grants=Grants { exempt: [], by_origin: [] }' <<< "$line" || fail "/usr/bin/$name was granted nothing: $line"
    done
    closed=$(grep -c 'not granted them was closed' <<< "$GRANTS_LOG" || [[ $? == 1 ]])
    ((closed == 0)) || fail "the compositor closed $closed top or overlay surfaces"
    log_out
    ended 60 "$SECONDS"
    drop_in_removed "$COMPOSITOR"
}

# The inhibiting window's WAYLAND_DEBUG log holds its create_inhibitor request.
inhibitor_sent() {
    window_journal "$SIGN_IN_SINCE" "$WINDOW_UNIT-inhibit" |
        grep -E -- '-> zwp_idle_inhibit_manager_v1#[0-9]+\.create_inhibitor\(' > /dev/null
}

stage_lock() {
    own_up
    window_up "$APP_A" "$WINDOW_UNIT-inhibit" inhibit --setenv=WAYLAND_DEBUG=1
    wait_until 10 inhibitor_sent || fail "no create_inhibitor in the window's WAYLAND_DEBUG log"
    IDLE_SET=1
    idle_set 'Some(60000)'
    sleep 90
    unlocked || fail "the session locked, or its lock cannot be read, under the inhibitor"
    LOCK_SINCE=$(guest_ssh date +%s)
    in_session systemctl --user stop "$WINDOW_UNIT-inhibit"
    wait_until 90 locked || fail "no lock 90 s after the inhibiting window closed, with a one-minute idle time"
    idle_set None
    IDLE_SET=''
    unlock
    lock_holds
    log_out
    ended 60 "$SECONDS"
}

# Leaves APP_B's window active and APP_A's under it. A window opened without an activation
# token does not take the focus from another (handlers::place), so no window may hold it
# when APP_B opens, and APP_A opens after it: the order a user cannot tell from the other.
a_under_b() {
    local unit
    for unit in "$WINDOW_UNIT-a" "$WINDOW_UNIT-b"; do
        if is_active "$unit"; then
            in_session systemctl --user stop "$unit"
        fi
    done
    window_up "$APP_B" "$WINDOW_UNIT-b"
    app_active "$APP_B" || fail "$APP_B is not active"
    window_up "$APP_A" "$WINDOW_UNIT-a"
    ! app_active "$APP_A" || fail "$APP_A is active under $APP_B"
}

# Puts the favorites back: the saved file, or none when the stage created it.
favorites_restored() {
    if [[ $FAVORITES_SAVED == moved ]]; then
        guest_ssh "sudo -u $USER_NAME mv -f $FAVORITES.acceptance $FAVORITES"
    else
        guest_ssh "sudo rm -f $FAVORITES"
    fi
}

# Puts the layout back: the saved file, or none when the stage created it.
layout_restored() {
    if [[ $LAYOUT_SAVED == moved ]]; then
        guest_ssh "sudo -u $USER_NAME mv -f $LAYOUT.acceptance $LAYOUT"
    else
        guest_ssh "sudo rm -f $LAYOUT"
    fi
}

# Shows the dock and puts it on the accessibility bus, before the stage restarts it. The VM's
# 640x480 output makes the first-session pick the bar, whose dock knob is off: a 1x1
# placeholder with no entries. A layout file of the user takes the pick's place
# (athanor-layout first_session.rs), and a Sal client joins the accessibility bus only while
# org.a11y.Status IsEnabled is true, as a screen reader sets it.
dock_on() {
    if guest_ssh "sudo test -e $LAYOUT"; then
        in_session cp -p "$LAYOUT" "$LAYOUT.acceptance"
        LAYOUT_SAVED=moved
    else
        in_session mkdir -p "${LAYOUT%/*}"
        LAYOUT_SAVED=created
    fi
    printf 'schema = 1\n[output."*"]\npreset = "float"\ndock = "visible"\n' | in_session tee "$LAYOUT" > /dev/null
    a11y_on "$USER_NAME" || fail "cannot set the accessibility bus"
}

# Moves the keyboard to the dock's entry NAME. Ctrl+Alt+Tab cycles the bar, the dock and the
# window (AX7): at most three to the dock, then Tab along it to the entry.
dock_focus() { # dock_focus NAME
    local name i
    for i in 1 2 3; do
        type_keys @ctrl+alt+tab
        sleep 1
        if name=$(in_session python3 - focused athanor-dock < "$HERE/session_window.py"); then
            break
        fi
        ((i < 3)) || fail "the dock has no focus after three Ctrl+Alt+Tab"
    done
    for i in $(seq 1 12); do
        # An entry with windows is labelled "NAME: title" or "NAME (N windows)", as dock_press.py matches.
        [[ $name != "$1" && $name != "$1: "* && $name != "$1 ("* ]] || break
        ((i < 12)) || fail "Tab did not reach $1's entry on the dock; the focus is on '$name'"
        type_keys @tab
        sleep 0.5
        name=$(in_session python3 - focused athanor-dock < "$HERE/session_window.py") || fail "the dock lost the focus"
    done
}

stage_dock() {
    local entries=$HOME_DIR/.local/share/applications since pressed
    own_up
    # The manager's environment, not a drop-in: Sulphur refuses a client whose unit has one.
    in_session systemctl --user set-environment WAYLAND_DEBUG=1
    DEBUG_ENV_SET=1
    if guest_ssh "sudo test -e $FAVORITES"; then
        in_session cp -p "$FAVORITES" "$FAVORITES.acceptance"
        FAVORITES_SAVED=moved
    else
        in_session mkdir -p "${FAVORITES%/*}"
        FAVORITES_SAVED=created
    fi
    in_session mkdir -p "$entries"
    printf '[Desktop Entry]\nType=Application\nName=%s\nExec=python3 %s/session_window.py window %s\n' \
        "$APP_A" "$PROBE_DIR" "$APP_A" | in_session tee "$entries/$APP_A.desktop" > /dev/null
    printf 'schema = 1\nfavorites = ["%s.desktop"]\n' "$APP_A" | in_session tee "$FAVORITES" > /dev/null
    dock_on
    in_session systemctl --user restart athanor-dock.service
    a_under_b
    since=$(now)
    in_session python3 - athanor-dock "$APP_A" < "$HERE/dock_press.py" || fail "no $APP_A button on the dock"
    wait_until 5 app_active "$APP_A" || fail "a press on the dock's running entry did not activate $APP_A"
    pressed=$(activations "$since")
    ((pressed >= 1)) || fail "the dock's log holds no activate on athanor_toplevel_actions_v1 for the press"
    a_under_b
    dock_focus "$APP_A"
    type_keys @enter
    wait_until 5 app_active "$APP_A" || fail "Enter on the dock's running entry did not activate $APP_A"
    (($(activations "$since") > pressed)) || fail "the dock's log holds no activate on athanor_toplevel_actions_v1 for Enter"
    in_session systemctl --user stop "$WINDOW_UNIT-a" "$WINDOW_UNIT-b"
    in_session rm -f "$entries/$APP_A.desktop"
    favorites_restored
    FAVORITES_SAVED=''
    layout_restored
    LAYOUT_SAVED=''
    a11y_restore "$USER_NAME" || fail "cannot put the accessibility bus back"
    in_session systemctl --user unset-environment WAYLAND_DEBUG
    DEBUG_ENV_SET=''
    log_out
    ended 60 "$SECONDS"
}

# The units the launch path started for APP_C, one per line (doc_bar.md BR2.3).
c_units() {
    in_session systemctl --user list-units --all --plain --no-legend "'app-athanor-$APP_C@*.service'" |
        awk '{print $1}'
}

# Prints the one unit of APP_C that is not in BEFORE, a list of c_units; fails without one.
new_c_unit() { # new_c_unit BEFORE
    local unit
    unit=$(comm -13 <(sort <<< "$1") <(c_units | sort))
    [[ -n $unit && $unit != *$'\n'* ]] || return 1
    echo "$unit"
}

# The value of NAME in the Environment property of the account's UNIT.
unit_variable() { # unit_variable UNIT NAME
    in_session systemctl --user show -p Environment --value "$1" | tr ' ' '\n' | sed -n "s/^$2=//p"
}

# Starts APP_C from its dock entry, by `keys` (Ctrl+Alt+Tab, Tab, then Enter through the uinput
# keyboard) or by `atspi` (the entry's accessible action, whose request names the dock's last
# key press, a serial no longer the seat's latest input once another window has the focus), and
# sets LAUNCHED to the unit it started, which must hand the application a token as both
# variables toolkits read (BR2.4). A token is sent whether or not the compositor granted it.
launch_c() { # launch_c keys|atspi
    local before token startup
    before=$(c_units)
    if [[ $1 == keys ]]; then
        dock_focus "$APP_C"
        type_keys @enter
    else
        in_session python3 - athanor-dock "$APP_C" < "$HERE/dock_press.py" || fail "no $APP_C button on the dock"
    fi
    wait_until 10 new_c_unit "$before" > /dev/null || fail "no new unit of $APP_C 10 s after the $1 launch"
    LAUNCHED=$(new_c_unit "$before")
    token=$(unit_variable "$LAUNCHED" XDG_ACTIVATION_TOKEN)
    startup=$(unit_variable "$LAUNCHED" DESKTOP_STARTUP_ID)
    [[ -n $token ]] || fail "$LAUNCHED has no XDG_ACTIVATION_TOKEN"
    [[ $startup == "$token" ]] || fail "$LAUNCHED's DESKTOP_STARTUP_ID '$startup' is not its XDG_ACTIVATION_TOKEN"
}

# Whether APP_C's window shows in the accessibility tree, active or not.
c_shown() {
    local status=0
    app_active "$APP_C" || status=$?
    ((status < 2))
}

# Restarts APP_B's window while no window holds the keyboard, so that it takes it. Its
# transient unit is collected once stopped, and stopping an unloaded unit fails.
b_alone() {
    if is_active "$WINDOW_UNIT-b"; then
        in_session systemctl --user stop "$WINDOW_UNIT-b"
    fi
    window_up "$APP_B" "$WINDOW_UNIT-b"
    app_active "$APP_B" || fail "$APP_B is not active"
}

stage_activation() {
    local i
    linger_on
    own_up
    if guest_ssh "sudo test -e $FAVORITES"; then
        in_session cp -p "$FAVORITES" "$FAVORITES.acceptance"
        FAVORITES_SAVED=moved
    else
        in_session mkdir -p "${FAVORITES%/*}"
        FAVORITES_SAVED=created
    fi
    in_session mkdir -p "${C_ENTRY%/*}"
    ACTIVATION_SET=pinned
    printf '[Desktop Entry]\nType=Application\nName=%s\nExec=python3 %s/session_window.py window %s\n' \
        "$APP_C" "$PROBE_DIR" "$APP_C" | in_session tee "$C_ENTRY" > /dev/null
    printf 'schema = 1\nfavorites = ["%s.desktop"]\n' "$APP_C" | in_session tee "$FAVORITES" > /dev/null
    dock_on
    in_session systemctl --user restart athanor-dock.service
    # Another window holds the keyboard, so that a new window takes it only with a token
    # (handlers::place).
    b_alone
    launch_c keys
    wait_until 5 app_active "$APP_C" || fail "$APP_C, started by Enter on the dock, did not take the focus from $APP_B"
    ! app_active "$APP_B" || fail "$APP_B is still active under $APP_C"
    in_session systemctl --user stop "$LAUNCHED"
    # The dock's last press is no longer the seat's latest input: the focus moved since, so
    # the accessible action's token is refused, and the window opens behind APP_B's.
    b_alone
    launch_c atspi
    wait_until 10 c_shown || fail "$APP_C's window did not show 10 s after its unit started"
    for i in 1 2 3 4 5; do
        ! app_active "$APP_C" || fail "$APP_C, started through its accessible action, took the focus"
        app_active "$APP_B" || fail "$APP_B lost the focus to $APP_C, started through its accessible action"
        sleep 1
    done
    in_session systemctl --user stop "$LAUNCHED"
    b_alone
    launch_c keys
    wait_until 5 app_active "$APP_C" || fail "$APP_C, started again by Enter on the dock, did not take the focus"
    in_session systemctl --user stop "$LAUNCHED" "$WINDOW_UNIT-b"
    in_session rm -f "$C_ENTRY"
    ACTIVATION_SET=''
    favorites_restored
    FAVORITES_SAVED=''
    layout_restored
    LAYOUT_SAVED=''
    a11y_restore "$USER_NAME" || fail "cannot put the accessibility bus back"
    log_out
    ended 60 "$SECONDS"
    no_failures "$SIGN_IN_SINCE"
}

stage_kill() {
    local started state
    linger_on
    own_up
    started=$SECONDS
    in_session systemctl --user kill -s SIGKILL "$COMPOSITOR"
    ended 20 "$started"
    state=$(in_session systemctl --user show -p ActiveState -p Result "$COMPOSITOR" | sort | paste -sd ' ') ||
        fail "systemctl --user show $COMPOSITOR failed"
    [[ $state == "ActiveState=failed Result=signal" ]] || fail "$COMPOSITOR: '$state', not failed with Result=signal"
    ! cosmic_running || fail "a cosmic-comp of $USER_NAME runs: another session started"
}

stage_exit() {
    drop_in "$COMPOSITOR" $'[Service]\nExecStart=\nExecStart=/usr/bin/false'
    sign_in own
    handed_off 10 "Result=exit-code"
    terminated
    drop_in_removed "$COMPOSITOR"
}

# The journal since SINCE holds a line containing each FRAGMENT, the first of each in order.
in_order() { # in_order SINCE FRAGMENT...
    local since=$1
    shift
    journal "$since" -o cat | awk -v list="$(printf '%s\n' "$@")" '
        BEGIN { n = split(list, want, "\n") }
        { for (i = 1; i <= n; i++) if (!seen[i] && index($0, want[i])) seen[i] = NR }
        END { for (i = 1; i <= n; i++) if (!seen[i] || (i > 1 && seen[i] < seen[i - 1])) exit 1 }'
}

gate_handed_off() { # gate_handed_off LIMIT
    sign_in own
    handed_off "$1" "the session did not start"
    in_order "$SIGN_IN_SINCE" "$GATE: Failed with result" "$COMPOSITOR: Control process exited" \
        "the session did not start" ||
        fail "the journal does not show the gate's failure, the compositor's failed ExecStartPost=, then the hand-off"
    terminated
}

stage_gate() {
    # shellcheck disable=SC2016 # the variable is the user manager's, read by systemd and sh
    drop_in "$GATE" $'[Service]\nExecStartPre=/bin/sh -c \'[ -z "$ATHANOR_OWN_COMPOSITOR" ]\''
    gate_handed_off 10
    # shellcheck disable=SC2016 # the same
    drop_in "$GATE" $'[Service]\nExecStartPre=/bin/sh -c \'[ -z "$ATHANOR_OWN_COMPOSITOR" ] || exec sleep infinity\''
    gate_handed_off 30
    drop_in_removed "$GATE"
}

stage_ready() {
    drop_in "$COMPOSITOR" $'[Service]\nExecStart=\nExecStart=/usr/bin/sleep infinity'
    sign_in own
    handed_off 75 "the session did not start"
    in_order "$SIGN_IN_SINCE" "$COMPOSITOR: start operation timed out" "the session did not start" ||
        fail "the journal does not show the start timeout of $COMPOSITOR, then the hand-off"
    terminated
    drop_in_removed "$COMPOSITOR"
}

# Types KEYS into a fresh window of the session and prints what its field holds.
typed() { # typed KEY...
    local since
    since=$(now)
    window_up "$APP_A" "$WINDOW_UNIT"
    type_keys "$@"
    sleep 1
    window_journal "$since" "$WINDOW_UNIT" -n 1
    in_session systemctl --user stop "$WINDOW_UNIT"
}

stage_keyboard() {
    local text pid environ
    KEYMAP_SAVED=$(guest_ssh "busctl get-property org.freedesktop.locale1 /org/freedesktop/locale1 \
org.freedesktop.locale1 X11Layout X11Model X11Variant X11Options" | sed 's/^s //' | paste -sd ' ') ||
        fail "cannot read the system keyboard from org.freedesktop.locale1"
    guest_ssh sudo localectl set-x11-keymap --no-convert us '""' intl
    own_up
    text=$(typed "'" e) || fail "the typing window failed"
    [[ $text == é ]] || fail "US-International: the dead acute and e typed '$text', not é"
    log_out
    ended 60 "$SECONDS"
    guest_ssh sudo localectl set-x11-keymap --no-convert us
    own_up
    text=$(typed "'") || fail "the typing window failed"
    [[ $text == "'" ]] || fail "US: the apostrophe key typed '$text' at once, not an apostrophe"
    pid=$(compositor_pid) || fail "cannot read the MainPID of $COMPOSITOR"
    [[ $pid =~ ^[1-9][0-9]*$ ]] || fail "$COMPOSITOR has no main process: '$pid'"
    environ=$(guest_ssh "sudo cat /proc/$pid/environ" | tr '\0' '\n') || fail "cannot read /proc/$pid/environ"
    ! grep -q '^XKB_DEFAULT_VARIANT=' <<< "$environ" ||
        fail "XKB_DEFAULT_VARIANT is in the compositor's environment under US"
    log_out
    ended 60 "$SECONDS"
    guest_ssh "sudo localectl set-x11-keymap --no-convert $KEYMAP_SAVED"
    KEYMAP_SAVED=''
}

# The start of a process in microseconds since boot, the clock of the journal's
# __MONOTONIC_TIMESTAMP.
started_us() { # started_us PID
    guest_ssh "echo \$(( \$(cut -d ' ' -f 22 /proc/$1/stat) * 1000000 / \$(getconf CLK_TCK) ))"
}

# SIGKILL of the session's script, the oldest process of that command line: its supervisor
# and their jobs are subshells with the same one. Prints the guest's clock at the kill, in
# microseconds since the epoch, the clock of the journal's __REALTIME_TIMESTAMP.
script_killed() {
    local pid
    pid=$(guest_ssh "pgrep -o -u $USER_NAME -f 'sh $SCRIPT\$'") || fail "no $SCRIPT process"
    guest_ssh "sudo sh -c 'date +%s%6N && kill -KILL $pid'"
}

# The greeter back after a SIGKILL of the script, drawing and taking keys while the
# compositor still runs.
greeter_beside_compositor() { # greeter_beside_compositor STARTED-AT(SECONDS)
    wait_until 20 greeter_back || fail "no greeter 20 s after the SIGKILL of $SCRIPT"
    echo "the greeter came back after $((SECONDS - $1)) s"
    is_active "$COMPOSITOR" || fail "$COMPOSITOR stopped: the stage needs it running beside the greeter"
    shot "greeter-beside-compositor-$1"
    probe open-card "$FULL_NAME" || fail "the greeter took no keys while $COMPOSITOR runs"
    type_keys @escape
}

stage_linger() {
    local started stopped_us comp log first_stop first_start
    linger_on
    own_up
    started=$SECONDS
    script_killed > /dev/null
    greeter_beside_compositor "$started"
    # Since LP18 step 3 nothing of the session runs outside the user manager's units.
    no_old_locker
    sign_in cosmic
    comp=$(wait_until 60 guest_ssh pgrep -n -u "$USER_NAME" -x cosmic-comp) || fail "no cosmic-comp in cosmic-comp's session"
    stopped_us=$(unit_journal "$SIGN_IN_SINCE" "$COMPOSITOR" -o json | jq -rs \
        'first(.[] | select(.MESSAGE | strings | test("^Stopped")) | .__MONOTONIC_TIMESTAMP) // ""') ||
        fail "cannot read the journal of $COMPOSITOR"
    [[ -n $stopped_us ]] || fail "the journal shows no stop of $COMPOSITOR since the sign-in"
    ((stopped_us < $(started_us "$comp"))) || fail "$COMPOSITOR stopped after cosmic-comp started"
    wait_until 20 in_session "systemctl --user show -p ConditionResult --value $SHORTCUT | grep -qx yes" ||
        fail "$SHORTCUT did not run with its condition met"
    terminated
    own_up
    started=$SECONDS
    script_killed > /dev/null
    greeter_beside_compositor "$started"
    own_up
    log=$(unit_journal "$SIGN_IN_SINCE" "$COMPOSITOR" -o cat) || fail "cannot read the journal of $COMPOSITOR"
    first_stop=$(awk '/^Stopped /{ print NR; exit }' <<< "$log")
    first_start=$(awk '/^Starting /{ print NR; exit }' <<< "$log")
    if [[ -z $first_stop || -z $first_start ]] || ((first_stop > first_start)); then
        fail "the journal does not show step 1 stopping $COMPOSITOR before it starts again"
    fi
    log_out
    ended 60 "$SECONDS"
}

# A sign-in to the default that is handed off naming CAUSE, then the end of that session.
handed_off_for() { # handed_off_for CAUSE
    sign_in own
    handed_off 60 "$1"
    terminated
}

# Writes TEXT to cosmic-comp's filter record as the account, or removes it with `absent`: the
# bar copies it into org.athanor.desktop.a11y while that schema's `migrated` is false.
filter_set() { # filter_set TEXT|absent
    FILTER_SET=1
    if [[ $1 == absent ]]; then
        guest_ssh "sudo rm -f $FILTER"
    else
        guest_ssh "sudo -u $USER_NAME mkdir -p ${FILTER%/*}"
        printf '%s\n' "$1" | guest_ssh "sudo -u $USER_NAME tee $FILTER > /dev/null"
    fi
}

# The compositor's journal of this sign-in has, without its colours, a line matching PATTERN.
compositor_logged() { # compositor_logged PATTERN
    local log
    log=$(unit_journal "$SIGN_IN_SINCE" "$COMPOSITOR" -o cat | sed 's/\x1b\[[0-9;]*m//g') || return 1
    grep -q "$1" <<< "$log"
}

stage_a11y() {
    local key=org.gnome.desktop.a11y.applications filters=org.athanor.desktop.a11y
    own_up
    in_session gsettings set "$key" screen-magnifier-enabled true
    in_session gsettings reset "$filters" color-inversion
    in_session gsettings reset "$filters" migrated
    log_out
    ended 60 "$SECONDS"
    filter_set '(inverted: true, color_filter: None)'
    own_up
    wait_until 30 compositor_logged 'magnifier on=true' ||
        fail "the key is true and the compositor did not turn the magnifier on 30 s after the session"
    wait_until 30 in_session_is "$filters" migrated true ||
        fail "the bar did not mark cosmic-comp's colour filter copied 30 s after the session"
    in_session_is "$filters" color-inversion true ||
        fail "the bar did not copy the stored inversion into $filters"
    ! compositor_logged "the colour filter's shader did not compile" ||
        fail "the inversion is stored and the compositor cannot draw it"
    in_session gsettings reset "$key" screen-magnifier-enabled
    in_session gsettings reset "$filters" color-inversion
    in_session gsettings reset "$filters" migrated
    log_out
    ended 60 "$SECONDS"
    filter_set absent
    FILTER_SET=''
}

stage_localed() {
    LOCALED_MASKED=1
    guest_ssh sudo systemctl mask --runtime --now systemd-localed.service
    handed_off_for "busctl get-property org.freedesktop.locale1 X11Layout failed"
    guest_ssh sudo systemctl unmask --runtime systemd-localed.service
    LOCALED_MASKED=''
}

# Reboots the guest and waits for SSH from the new boot and for the greeter.
rebooted() {
    local boot
    boot=$(guest_ssh cat /proc/sys/kernel/random/boot_id)
    guest_ssh sudo systemd-run --quiet --on-active=2 systemctl reboot
    wait_until 180 guest_ssh "[ \"\$(cat /proc/sys/kernel/random/boot_id)\" != $boot ]" ||
        fail "the guest did not answer from a new boot 180 s after the reboot"
    push_probe
    wait_until 60 greeter_up || fail "no greeter 60 s after the reboot"
}

stage_absent() {
    local tree
    # shellcheck disable=SC2016 # expanded by the guest's shell
    guest_ssh '[ "$(findmnt -no FSTYPE /usr)" = overlay ] || sudo bootc usr-overlay'
    USR_STRIPPED=1
    guest_ssh sudo rm -f "$SCRIPT" "$READER" "/usr/lib/systemd/user/$COMPOSITOR"
    guest_ssh sudo systemctl restart greetd
    wait_until 60 greeter_up || fail "no greeter 60 s after restarting greetd"
    probe open-card "$FULL_NAME" || fail "no card of $FULL_NAME to open"
    tree=$(probe tree)
    ! jq -e 'any(.[]; .name == "Session")' <<< "$tree" > /dev/null || fail "the menu shows without the compositor: $tree"
    shot absent
    sign_in own
    wait_until 60 cosmic_running || fail "no cosmic-comp in the session: athanor-session's cleanup ended it"
    [[ -n $(journal "$SIGN_IN_SINCE" -o cat -t athanor-session) ]] || fail "no athanor-session line in the journal"
    terminated
    # The overlay goes with the boot: the compositor's files come back.
    rebooted
    guest_ssh test -x "$SCRIPT" || fail "$SCRIPT is still missing after the reboot"
    USR_STRIPPED=''
}

stage_boot() {
    rebooted
    own_up
    log_out
    ended 60 "$SECONDS"
}

stage_cleanup() {
    guest_ssh sudo loginctl disable-linger "$USER_NAME"
    if signed_in; then
        guest_ssh sudo loginctl terminate-user "$USER_NAME"
    fi
    wait_until 60 user_down || fail "$USER_NAME's user manager still runs 60 s after her sessions ended"
    guest_ssh "if getent passwd $USER_NAME > /dev/null; then sudo userdel -r $USER_NAME; fi"
    guest_ssh "sudo rm -f $PROBE_DIR/session_window.py $PROBE_DIR/dock_press.py $PROBE_DIR/x11_handshake.py"
}

run=("$@")
((${#run[@]})) || run=("${STAGES[@]}")
for STAGE in "${run[@]}"; do
    [[ " ${STAGES[*]} cleanup " == *" $STAGE "* ]] || fail "unknown stage: one of ${STAGES[*]} cleanup"
done
mkdir -p "$SHOTS"
push_probe
for STAGE in "${run[@]}"; do
    "stage_$STAGE"
    echo "PASS $STAGE"
done
