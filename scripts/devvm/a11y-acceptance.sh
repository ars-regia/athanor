#!/usr/bin/env bash
# a11y-acceptance.sh [stage...]
# athanor-a11y in the dev VM's real session, under the real user manager (doc_accessibility.md
# AX3, AX4; #1599, PR 1). The shell rig has no user manager, so these run here.
#
# - deploy: installs athanor-a11y, its unit and Orca's drop-in in the guest's /usr overlay
#   (deploy.sh; gone at the next guest boot) and starts athanor-a11y.service. Build the binary
#   first with forge/test/shell/rig.sh cargo build --locked --release -p athanor-a11y.
# - pending: from a cold start, two toggles GAP s apart, each run as a transient user unit as the
#   own compositor runs Super+Alt+S's command, in one guest command so that no SSH round trip
#   widens the gap: the second, made while orca.service's start job is still pending, is ignored
#   (#1944). orca.service becomes active within START s, the key stays
#   true, and the second unit's journal holds IGNORED; a third toggle once Orca is active makes
#   the key false and orca.service inactive within 1 s. Cold is as far as the run allows: it
#   follows deploy, so in a full run it is Orca's first start of the session, and it prints
#   whether it is the first of the boot. It fails, saying so, when orca.service is already
#   active before the second toggle, as a warm start can be (about 1.1 s in the dev VM).
# - key: setting screen-reader-enabled true makes orca.service leave inactive within REQUEST ms
#   of the key's write, by the guest's monotonic clock (acceptance 1: what athanor-a11y does);
#   false makes it inactive within 1 s. Orca's own start, from Starting to Started, is upstream's
#   and only printed, with START seconds as a sanity bound: in the dev VM on 2026-12-11, over
#   six fresh boots, its first start in a session took 2.13 to 2.57 s and a later one 1.04 to
#   1.12 s, with Orca's drop-in or without.
# - toggle: `athanor-a11y toggle screen-reader` twice flips the key true then false, and Orca
#   follows.
# - restart: after Orca's main process is killed with SIGKILL, systemd starts a new one within
#   RESPAWN ms, through the unit's Restart= and RestartSec=, by the guest's monotonic clock
#   (acceptance 2); the new Orca is active within START seconds, a sanity bound of the stage.
#   athanor-a11y killed with SIGKILL is restarted, and Orca's state follows the key afterwards.
# - confine: orca.service runs with NoNewPrivileges=yes, and a process of the same uid is refused
#   PTRACE_ATTACH on it, where AX4's former lines let it attach (a11y_attach_probe.py, which also
#   names the unit speech-dispatcher runs in); and a PNG and an SVG icon decode through glycin,
#   GdkPixbuf and GdkTexture under the drop-in's lines as under none, recording whether glycin
#   had its bubblewrap sandbox (a11y_decode_probe.py).
# - score: records the exposure score of `systemd-analyze --user security` for
#   athanor-a11y.service, athanor-shelld.service and orca.service (criterion 11). No threshold:
#   the units drop the lines that create a user namespace (AX3, AX4 as amended), so the score
#   is recorded for the pull request, not judged (maintainer decision, 2026-12-10). It fails
#   only when a score cannot be read.
# - memory: athanor-a11y.service's MemoryCurrent after 60 s is under 16 MB (open doubt 8).
# - shortcut: Super+Alt+S in the own compositor's session (AX3, revision 6; #1599, PR 2). It
#   deploys the rig's athanor-sulphur and athanor-a11y, signs in again with
#   /usr/bin/athanor-sulphur-session (the other stages' athanor-session is cosmic-comp's, where
#   the key starts no screen reader) and presses the key through a throwaway uinput keyboard
#   (keyboard_type.py). The first press: the key reads true and orca.service leaves inactive
#   within REQUEST ms of the key's write; the second: the key reads false and orca.service is
#   inactive within 1 s of the press (acceptance 1). The journal of each press's transient unit
#   holds "the screen reader's key flipped" and its successful end. The time from the press to
#   the key's write is printed, not bounded. Build both first with forge/test/shell/rig.sh cargo
#   build --locked --release -p athanor-sulphur -p athanor-a11y.
# - cleanup: the key back to its value before the run, Orca as the key says, and greetd's
#   configuration back to the image's own.
#
# Before any stage it logs the guest user in on seat0 when no session is there: the dev VM
# boots to the greeter, and without a graphical session Orca exits at once ("cannot connect to
# the Desktop"). It does so through greetd's initial_session, as switch-acceptance.sh does.
# Not covered here: Orca's debug log of a spoken control, Sulphur admitting Orca to the
# keyboard monitor, and KP_Enter (switch-acceptance.sh's orca stage drives keys through uinput).
# With no argument it runs every stage in order; with arguments, only those. Prints PASS <stage>
# or FAIL <stage>: <what was read>, and exits non-zero on the first failure. Cleanup always runs
# on exit, through a trap.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"

# The rig's output, as rig.sh names it.
BIN=${ATHANOR_RIG_OUT:-$ROOT/.scratch/shell-rig}/target/release/athanor-a11y
COMPOSITOR_BIN=${ATHANOR_RIG_OUT:-$ROOT/.scratch/shell-rig}/target/release/athanor-sulphur
OWN_SESSION=/usr/bin/athanor-sulphur-session
# The transient units of the key's command (session_calls.rs#unit_name), for journalctl.
KEY_UNITS='app-athanor\x2dcompositor-screen\x2dreader-*'
DATA=$ROOT/forge/specs/athanor-a11y/athanor-a11y-1.0.0/data
DROPIN=/usr/lib/systemd/user/orca.service.d/athanor.conf
SCHEMA=org.gnome.desktop.a11y.applications
KEY=screen-reader-enabled
STAGES=(deploy pending key toggle restart confine score memory shortcut cleanup)
REQUEST=200
LOGGED=50
RESPAWN=1000
START=5
GAP=1
IGNORED="the screen reader is still starting: the toggle is ignored"
STAGE=
ORIGINAL=
CLEANED=0
GREETD_OWN=/usr/share/athanor-system-config/greetd.toml
GREETD_CHANGED=0
OWN_SIGNED_IN=0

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

key() { in_session gsettings get "$SCHEMA" "$KEY"; }
set_key() { in_session gsettings set "$SCHEMA" "$KEY" "$1"; }
orca_state() { in_session systemctl --user show -P ActiveState orca.service; }
main_pid() { in_session systemctl --user show -P MainPID "$1"; }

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

# Logs the guest user in on seat0 unless a session is there: greetd's initial_session, which
# runs only on greetd's first start, so the runfile goes before the restart (greetd(5)).
start_session() {
    seat_session && return 0
    if ! guest_ssh "grep -qF '[initial_session]' $GREETD_OWN"; then
        # Set first: an install that fails midway can leave a partial file for cleanup to replace.
        GREETD_CHANGED=1
        {
            guest_ssh cat "$GREETD_OWN"
            printf '\n[initial_session]\ncommand = "/usr/bin/athanor-session"\nuser = "%s"\n' "$GUEST_USER"
        } | guest_ssh "sudo install -m 0644 /dev/stdin /etc/greetd/config.toml" ||
            fail "greetd's configuration with initial_session could not be written"
    fi
    guest_ssh "sudo rm -f /run/greetd.run && sudo systemctl restart greetd" || fail "greetd did not restart"
    wait_until 90 seat_session || fail "greetd's initial_session left no session of $GUEST_USER on seat0"
    wait_until 90 in_session "systemctl --user is-active --quiet athanor-bar.service" ||
        fail "athanor-bar.service is not active in the session"
}

# started_in: how long orca.service's last start took, from inactive to active, by the guest's clock.
started_in() {
    local left entered
    left=$(in_session systemctl --user show -P InactiveExitTimestampMonotonic orca.service)
    entered=$(in_session systemctl --user show -P ActiveEnterTimestampMonotonic orca.service)
    echo "$(((entered - left) / 1000)) ms"
}

# wait_state SECONDS STATE: orca.service reaches STATE within SECONDS.
wait_state() {
    local deadline=$((SECONDS + $1))
    while ((SECONDS <= deadline)); do
        [[ $(orca_state) == "$2" ]] && return 0
        sleep 0.2
    done
    return 1
}

stage_deploy() {
    [[ -x $BIN ]] || fail "no $BIN: run forge/test/shell/rig.sh cargo build --locked --release -p athanor-a11y"
    "$HERE/deploy.sh" \
        "$BIN:/usr/bin/athanor-a11y" \
        "$DATA/athanor-a11y.service:/usr/lib/systemd/user/athanor-a11y.service" \
        "$DATA/orca.service.d/athanor.conf:$DROPIN" > /dev/null
    in_session systemctl --user daemon-reload
    in_session systemctl --user restart athanor-a11y.service ||
        fail "athanor-a11y.service does not start"
}

# written_at VALUE: writes the key from the session and prints the guest's CLOCK_MONOTONIC, in
# microseconds, just before the write: the clock systemd's *TimestampMonotonic properties use.
written_at() {
    in_session "python3 - $1" << EOF
import sys, time
import gi
gi.require_version("Gio", "2.0")
from gi.repository import Gio
settings = Gio.Settings.new("$SCHEMA")
before = time.monotonic_ns() // 1000
settings.set_boolean("$KEY", sys.argv[1] == "true")
Gio.Settings.sync()
print(before)
EOF
}

stage_key() {
    local written left requested
    set_key false
    wait_state 1 inactive || fail "orca.service is $(orca_state) with the key false"
    written=$(written_at true) || fail "the key could not be written"
    wait_state "$START" active || fail "orca.service is $(orca_state) $START s after the key became true"
    left=$(in_session systemctl --user show -P InactiveExitTimestampMonotonic orca.service)
    requested=$(((left - written) / 1000))
    echo "orca.service left inactive $requested ms after the key's write, and started in $(started_in)"
    ((requested >= 0 && requested < REQUEST)) ||
        fail "orca.service left inactive $requested ms after the key's write, not within $REQUEST ms"
    set_key false
    wait_state 1 inactive || fail "orca.service is $(orca_state) 1 s after the key became false"
}

# toggle_command UNIT: the guest's command that runs `athanor-a11y toggle screen-reader` as the
# transient user unit UNIT and waits for its end, as the own compositor runs Super+Alt+S's command,
# so its lines reach the journal.
toggle_command() {
    echo "systemd-run --user --quiet --wait --collect --unit=$1 /usr/bin/athanor-a11y toggle screen-reader"
}

# toggled UNIT: runs toggle_command UNIT in the session.
toggled() { in_session "$(toggle_command "$1")"; }

# two_toggles: in one guest command, the first toggle, the key after it, orca.service's state GAP s
# later and the second toggle, so the second comes GAP s after the first by the guest's clock.
# Prints the key and the state, one a line; exits 11 when the first toggle fails, 12 when the second
# does, 13 when the key and 14 when the state cannot be read, at the step that failed.
two_toggles() {
    in_session "$(toggle_command a11y-pending-1) || exit 11; gsettings get $SCHEMA $KEY || exit 13; \
sleep $GAP; systemctl --user show -P ActiveState orca.service || exit 14; \
$(toggle_command a11y-pending-2) || exit 12"
}

stage_pending() {
    local first since log toggles status
    local -a lines
    set_key false
    wait_state 1 inactive || fail "orca.service is $(orca_state) with the key false"
    first=$(in_session systemctl --user show -P InactiveExitTimestampMonotonic orca.service) ||
        fail "orca.service's InactiveExitTimestampMonotonic could not be read"
    if [[ $first == 0 ]]; then
        echo "orca.service has not started before in this boot"
    else
        echo "orca.service has started before in this boot: this start is warmer than a cold one"
    fi
    since=$(guest_ssh date +%s)
    if toggles=$(two_toggles); then status=0; else status=$?; fi
    ((status == 0 || (status >= 11 && status <= 14))) ||
        fail "the guest command of the two toggles exited $status: $toggles"
    mapfile -t lines <<< "$toggles"
    ((status != 11)) || fail "the first toggle failed"
    ((status != 13)) || fail "the key could not be read after the first toggle"
    [[ ${lines[0]-} == true ]] || fail "the key is ${lines[0]-} after the first toggle"
    ((status != 14)) || fail "orca.service's state could not be read $GAP s after the first toggle"
    [[ ${lines[1]-} != active ]] ||
        fail "orca.service was active $GAP s after the first toggle, started in $(started_in): the case needs a colder start"
    ((status != 12)) || fail "the second toggle failed"
    [[ $(key) == true ]] || fail "the key is $(key) after the second toggle, made while orca.service was starting"
    wait_state "$START" active ||
        fail "orca.service is $(orca_state) $START s after the first toggle: $(orca_journal "$since")"
    [[ $(key) == true ]] || fail "the key is $(key) once orca.service is active"
    log=$(in_session "journalctl --user -u a11y-pending-2 --since @$since -o cat --no-pager") ||
        fail "the journal of a11y-pending-2 could not be read"
    [[ $log == *"$IGNORED"* ]] || fail "no \"$IGNORED\" in the journal of a11y-pending-2: $log"
    echo "orca.service started in $(started_in); the second toggle, $GAP s after the first, was ignored"
    toggled a11y-pending-3 || fail "the third toggle failed"
    [[ $(key) == false ]] || fail "the key is $(key) after the third toggle"
    wait_state 1 inactive || fail "orca.service is $(orca_state) after the third toggle"
}

stage_toggle() {
    set_key false
    wait_state 1 inactive || fail "orca.service is $(orca_state) with the key false"
    in_session athanor-a11y toggle screen-reader || fail "the first toggle failed"
    [[ $(key) == true ]] || fail "the key is $(key) after the first toggle"
    wait_state "$START" active || fail "orca.service is $(orca_state) after the first toggle"
    in_session athanor-a11y toggle screen-reader || fail "the second toggle failed"
    [[ $(key) == false ]] || fail "the key is $(key) after the second toggle"
    wait_state 1 inactive || fail "orca.service is $(orca_state) after the second toggle"
}

# killed_at PID: kills PID with SIGKILL in the session and prints the guest's CLOCK_MONOTONIC, in
# microseconds, just before the kill.
killed_at() {
    in_session "python3 - $1" << 'EOF'
import os, signal, sys, time
before = time.monotonic_ns() // 1000
os.kill(int(sys.argv[1]), signal.SIGKILL)
print(before)
EOF
}

# orca_back PID: orca.service is active with a main process other than PID.
orca_back() {
    local pid
    pid=$(main_pid orca.service)
    [[ $(orca_state) == active && $pid != "$1" && $pid != 0 ]]
}

stage_restart() {
    local before after killed started respawned
    set_key true
    wait_state "$START" active || fail "orca.service is $(orca_state) with the key true"
    before=$(main_pid orca.service)
    killed=$(killed_at "$before") || fail "Orca's main process $before could not be killed"
    wait_until "$START" orca_back "$before" ||
        fail "orca.service is $(orca_state), pid $(main_pid orca.service), $START s after SIGKILL of $before"
    started=$(in_session systemctl --user show -P ExecMainStartTimestampMonotonic orca.service)
    respawned=$(((started - killed) / 1000))
    echo "orca.service started a new Orca $respawned ms after SIGKILL of $before"
    ((respawned >= 0 && respawned < RESPAWN)) ||
        fail "orca.service started a new Orca $respawned ms after SIGKILL, not within $RESPAWN ms"
    before=$(main_pid athanor-a11y.service)
    in_session systemctl --user kill -s KILL athanor-a11y.service
    sleep 2
    after=$(main_pid athanor-a11y.service)
    [[ $after != "$before" && $after != 0 ]] ||
        fail "athanor-a11y.service was not restarted after SIGKILL (pid $before, then $after)"
    set_key false
    wait_state 1 inactive || fail "orca.service is $(orca_state) after the restarted watcher read false"
}

# Runs scripts/devvm/PROBE in the guest on Orca's drop-in, as the session's user: FAIL when it
# cannot be uploaded or exits non-zero, WARN when it cannot be removed afterwards.
run_probe() { # run_probe PROBE SECONDS
    local probe=$1 status=0
    guest_ssh "cat > /var/tmp/$probe" < "$HERE/$probe" || fail "$probe could not be uploaded to the guest"
    in_session timeout "$2" python3 -I "/var/tmp/$probe" "$DROPIN" || status=$?
    guest_ssh rm -f "/var/tmp/$probe" || echo "WARN $STAGE: /var/tmp/$probe is left in the guest"
    ((status == 0)) || fail "$probe exited $status (lines above)"
}

stage_confine() {
    local nnp
    set_key true
    wait_state "$START" active || fail "orca.service is $(orca_state) with the key true"
    nnp=$(in_session systemctl --user show -P NoNewPrivileges orca.service)
    [[ $nnp == yes ]] || fail "orca.service has NoNewPrivileges=$nnp"
    set_key false
    wait_state 1 inactive || fail "orca.service is $(orca_state) with the key false"
    run_probe a11y_attach_probe.py 300
    run_probe a11y_decode_probe.py 120
}

stage_score() {
    local unit line
    for unit in athanor-a11y.service athanor-shelld.service orca.service; do
        line=$(in_session systemd-analyze --user security --no-pager "$unit" | grep 'Overall exposure level') ||
            fail "systemd-analyze --user security $unit gave no score"
        echo "criterion 11: $line"
    done
}

stage_memory() {
    local current
    sleep 60
    current=$(in_session systemctl --user show -P MemoryCurrent athanor-a11y.service)
    echo "athanor-a11y.service MemoryCurrent after 60 s: $current bytes"
    if ! [[ $current =~ ^[0-9]+$ ]] || ((current >= 16 * 1024 * 1024)); then
        fail "MemoryCurrent is $current, not under 16 MB"
    fi
}

# The guest user's seat0 session, signed in again by greetd's initial_session with COMMAND.
greetd_initial() { # greetd_initial COMMAND
    GREETD_CHANGED=1
    {
        guest_ssh cat "$GREETD_OWN"
        printf '\n[initial_session]\ncommand = "%s"\nuser = "%s"\n' "$1" "$GUEST_USER"
    } | guest_ssh "sudo install -m 0644 /dev/stdin /etc/greetd/config.toml" ||
        fail "greetd's configuration with initial_session could not be written"
}

seat_session_id() {
    guest_ssh loginctl list-sessions --no-legend |
        awk -v user="$GUEST_USER" '$3 == user && $4 == "seat0" { print $1 }'
}

# no_seat_session: the guest's sessions were listed, and none of the guest user is on seat0.
no_seat_session() {
    local list
    list=$(guest_ssh loginctl list-sessions --no-legend) || return 1
    ! awk -v user="$GUEST_USER" '$3 == user && $4 == "seat0" { found = 1 } END { exit !found }' <<< "$list"
}

own_session() { in_session systemctl --user is-active --quiet athanor-sulphur.service; }
key_is() { [[ $(key) == "$1" ]]; }

# pressed: presses Super+Alt+S through keyboard_type.py, uploaded beside this helper, and
# prints the guest's CLOCK_MONOTONIC, in microseconds, just before S's key-down, the event the
# binding acts on (keyboard_type.py holds 30 ms after each earlier key-down).
pressed() {
    guest_ssh "sudo python3 -I - @super+alt+s" << 'EOF'
import sys, time
sys.path.insert(0, "/var/tmp")
import keyboard_type as kt
plain_press, plain_emit = kt.press, kt.emit
def press(fd, codes, *args, **kwargs):
    def emit(fd_, kind, code, value):
        if kind == kt.EV_KEY and code == codes[-1] and value == 1:
            print(time.monotonic_ns() // 1000, flush=True)
        plain_emit(fd_, kind, code, value)
    kt.emit = emit
    try:
        plain_press(fd, codes, *args, **kwargs)
    finally:
        kt.emit = plain_emit
kt.press = press
sys.exit(kt.main())
EOF
}

# key_journal SINCE: the JSON lines of the key's transient units since SINCE, in seconds.
key_journal() { in_session "journalctl --user -o json --since @$1 -u '$KEY_UNITS'"; }

# flipped_after PRESSED SINCE: the monotonic time, in microseconds, of the first "key flipped"
# line a transient unit logged after PRESSED; it follows the write.
flipped_after() {
    key_journal "$2" | jq -r --argjson after "$1" 'select((.MESSAGE | type) == "string"
        and (.MESSAGE | contains("key flipped"))
        and (.__MONOTONIC_TIMESTAMP | tonumber) > $after) | .__MONOTONIC_TIMESTAMP' | head -n 1 | grep .
}

# key_units_gone: no transient unit of the key is loaded: each ended and was collected
# (CollectMode=inactive-or-failed).
key_units_gone() {
    local units
    units=$(in_session "systemctl --user list-units --all --plain --no-legend '$KEY_UNITS'") || return 1
    [[ -z $units ]]
}

# ended_well SINCE: the key's units since SINCE ended, and none failed. The user manager logs a
# unit's successful end only at debug level, so success is the toggle's own line (logged only
# when the write succeeded, before it exits 0) with no failure line of the manager.
ended_well() {
    local journal messages
    wait_until 5 key_units_gone || return 1
    journal=$(key_journal "$1") || return 1
    messages=$(jq -r 'select((.MESSAGE | type) == "string") | .MESSAGE' <<< "$journal") || return 1
    grep -qF 'key flipped' <<< "$messages" || return 1
    ! grep -qE 'Failed with result|Main process exited' <<< "$messages"
}

# orca_journal SINCE: orca.service's last lines since SINCE, in seconds, for a failure message.
orca_journal() { in_session "journalctl --user -u orca.service --since @$1 -o cat --no-pager" | tail -n 15; }

# orca_stopped_after PRESSED SINCE: the monotonic time, in microseconds, of the user manager's
# "Stopped orca.service" line after PRESSED. The journal's stamp is read, not the unit's
# InactiveEnterTimestampMonotonic, which in the dev VM still held an earlier stop's time.
orca_stopped_after() {
    in_session "journalctl --user -u orca.service -o json --since @$2" |
        jq -r --argjson after "$1" 'select((.MESSAGE | type) == "string"
        and (.MESSAGE | startswith("Stopped orca.service"))
        and (.__MONOTONIC_TIMESTAMP | tonumber) > $after) | .__MONOTONIC_TIMESTAMP' | head -n 1 | grep .
}

stage_shortcut() {
    local id first since press written left requested entered stopped
    [[ -x $BIN ]] || fail "no $BIN: run forge/test/shell/rig.sh cargo build --locked --release -p athanor-a11y"
    [[ -x $COMPOSITOR_BIN ]] ||
        fail "no $COMPOSITOR_BIN: run forge/test/shell/rig.sh cargo build --locked --release -p athanor-sulphur"
    greetd_initial "$OWN_SESSION"
    OWN_SIGNED_IN=1
    id=$(seat_session_id)
    if [[ -n $id ]]; then
        guest_ssh sudo loginctl terminate-session "$id" || fail "the session $id could not be ended"
        wait_until 30 no_seat_session || fail "the session $id is still on seat0"
    fi
    guest_ssh sudo rm -f /run/greetd.run || fail "greetd's runfile could not be removed"
    "$HERE/deploy.sh" --restart-session \
        "$COMPOSITOR_BIN:/usr/bin/athanor-sulphur" \
        "$BIN:/usr/bin/athanor-a11y" > /dev/null
    wait_until 90 seat_session || fail "greetd's initial_session left no session of $GUEST_USER on seat0"
    wait_until 90 own_session || fail "athanor-sulphur.service is not active after $OWN_SESSION"
    in_session systemctl --user daemon-reload
    in_session systemctl --user restart athanor-a11y.service || fail "athanor-a11y.service does not start"
    guest_ssh "cat > /var/tmp/keyboard_type.py" < "$HERE/keyboard_type.py" ||
        fail "keyboard_type.py could not be uploaded to the guest"
    set_key false
    wait_state 1 inactive || fail "orca.service is $(orca_state) with the key false"

    since=$(guest_ssh date +%s)
    first=$since
    press=$(pressed) || fail "keyboard_type.py could not press Super+Alt+S"
    wait_until 5 key_is true || fail "the key is $(key) after the first Super+Alt+S"
    wait_state "$START" active || fail "orca.service is $(orca_state) after the first Super+Alt+S"
    wait_until 5 flipped_after "$press" "$since" > /dev/null ||
        fail "no \"key flipped\" in the journal of $KEY_UNITS after the first press"
    written=$(flipped_after "$press" "$since")
    left=$(in_session systemctl --user show -P InactiveExitTimestampMonotonic orca.service) ||
        fail "orca.service's InactiveExitTimestampMonotonic could not be read"
    if ! [[ $left =~ ^[0-9]+$ ]] || ((left <= press)); then
        fail "orca.service left inactive at '$left', not after the press at $press"
    fi
    # The journal's stamp follows the write, so the request can precede it by a little:
    # LOGGED ms at most, the time the toggle takes to log once the write returns.
    requested=$(((left - written) / 1000))
    echo "Super+Alt+S: the key written $(((written - press) / 1000)) ms after the press; orca.service left inactive $requested ms after the write"
    ((requested >= -LOGGED && requested < REQUEST)) ||
        fail "orca.service left inactive $requested ms after the key's write, not within -$LOGGED to $REQUEST ms"
    ended_well "$since" || fail "the first press's unit did not end successfully: $(key_journal "$since" | jq -r .MESSAGE)"

    [[ $(orca_state) == active ]] ||
        fail "orca.service is $(orca_state) before the second press: $(orca_journal "$first")"
    since=$(guest_ssh date +%s)
    press=$(pressed) || fail "keyboard_type.py could not press Super+Alt+S again"
    wait_until 5 key_is false || fail "the key is $(key) after the second Super+Alt+S"
    wait_state 2 inactive || fail "orca.service is $(orca_state) after the second Super+Alt+S"
    wait_until 5 orca_stopped_after "$press" "$since" > /dev/null ||
        fail "no \"Stopped orca.service\" after the second press: $(orca_journal "$first")"
    entered=$(orca_stopped_after "$press" "$since")
    stopped=$(((entered - press) / 1000))
    wait_until 5 flipped_after "$press" "$since" > /dev/null ||
        fail "no \"key flipped\" in the journal of $KEY_UNITS after the second press"
    written=$(flipped_after "$press" "$since")
    echo "Super+Alt+S again: the key written $(((written - press) / 1000)) ms after the press; orca.service inactive $stopped ms after the press"
    ((stopped >= 0 && stopped < 1000)) ||
        fail "orca.service was inactive $stopped ms after the press, not within 1 s: $(orca_journal "$first")"
    ended_well "$since" || fail "the second press's unit did not end successfully: $(key_journal "$since" | jq -r .MESSAGE)"
    guest_ssh rm -f /var/tmp/keyboard_type.py || echo "WARN $STAGE: /var/tmp/keyboard_type.py is left in the guest"
}

# Restores greetd's configuration and the key, and fails, so the run exits non-zero, when
# either is not restored.
stage_cleanup() {
    local failed=
    CLEANED=1
    if ((GREETD_CHANGED)) && ! guest_ssh sudo ln -sfn "$GREETD_OWN" /etc/greetd/config.toml; then
        failed="/etc/greetd/config.toml may still log $GUEST_USER in"
    fi
    if [[ -n $ORIGINAL ]] && ! set_key "$ORIGINAL"; then
        failed+="${failed:+; }the key is not back to $ORIGINAL"
    fi
    # The other stages expect cosmic-comp's athanor-session, and start_session keeps any
    # session it finds: the own compositor's session ends, and the greeter comes back.
    if ((OWN_SIGNED_IN)); then
        local id
        if ! id=$(seat_session_id); then
            failed+="${failed:+; }the guest's sessions could not be listed"
        elif [[ -n $id ]] && ! guest_ssh sudo loginctl terminate-session "$id"; then
            failed+="${failed:+; }the own compositor's session $id is still signed in"
        elif ! wait_until 30 no_seat_session; then
            failed+="${failed:+; }a session of $GUEST_USER is still on seat0"
        fi
    fi
    [[ -z $failed ]] || fail "$failed"
}

cleanup() {
    ((CLEANED)) || stage_cleanup
}
trap cleanup EXIT

STAGE=session
start_session
ORIGINAL=$(key)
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
