#!/usr/bin/env bash
# lock-acceptance.sh [stage...]
# The session lock of LP18 step 3 (docs/architecture/doc_lock_and_prompts.md) and the polkit
# agent of release 0.9 (ADR-0115) in the dev VM's real session: athanor-lock.service, the guard
# unit athanor-session.target wants, unlocking through athanor-unlockd's socket, athanor-idle,
# and athanor-polkit-agent on polkit's socket helper (LP18 step 5), as the image ships them. Keys reach the
# compositor through a throwaway uinput keyboard (keyboard_type.py); the password is the dev
# VM's, the user's name (README.md). With no argument it runs every stage of STAGES in order;
# with arguments, only those, in the order given. Prints PASS <stage> or FAIL <stage>: <what
# was read>, and exits non-zero on the first failure. Screenshots go to
# .scratch/lock-acceptance/; look at them.
#
# What "locked" means here: logind's LockedHint of the graphical session, which the lock sets
# at the request (D41), and the lock's own journal line `athanor-lock: locked`, which it logs
# when the compositor confirms the lock (LP3). A stage that sees the hint without the line
# fails: the hint is the lock's intent, the line the compositor's answer.
#
#   units      athanor-lock.service active, NRestarts 0, active before the bar; athanor-unlockd.socket
#              enabled and the lock enabled for every user; no cosmic-greeter, no session-components
#   inhibitor  the lock holds logind's delay sleep inhibitor, so suspend and a closed lid lock
#   lock       `loginctl lock-session` locks the session, the password unlocks it, and Super+Escape
#              locks it again (LP4)
#   wrong      a wrong password, seen failing in PAM's journal line, leaves it locked and the lock up;
#              the lock's journal holds no EPERM and the audit log no AVC of the helper's processes
#   unlock     the password unlocks it, over one more connection to athanor-unlockd's socket
#   variants   five lock and unlock cycles in each of the four style variants, set with gsettings
#   ssh-unlock `loginctl unlock-session` from an SSH login opens the lock (item 7)
#   crash      ten times, after 60 s of healthy run, the lock killed with SIGKILL while locked: the
#              hint stays true and a new lock confirms within 1 s; the password unlocks (item 4)
#   stopped    the lock stopped while locked leaves the hint true; its start from SSH locks again
#   hung       the lock suspended with SIGSTOP while locked: within WatchdogSec=60s and the time
#              systemd takes to end it the unit fails with result watchdog, the hint stays true and
#              a new lock confirms; the password unlocks (doc_session.md SN6). `secret`, after it,
#              finds no core dump of the SIGABRT
#   peer       a connection to the helper's socket from the user's own transient unit and from the
#              pia account (default-session-acceptance.sh account) is refused and logged (item 5)
#   idle       athanor-idle locks within 30 s of a 5 s blank-after (the user's value is restored)
#   unanswered an order to lock given while the lock is stopped, by logind's Lock and by
#              Super+Escape, reaches the lock that starts 5 s later: athanor-idle repeats it (SD4)
#   secret     the wrong password of `wrong` occurs in no journal, and no core dump since sign-in
#              (item 2; the dev VM's password is the user's name, which every journal names)
#   grant      with Sulphur's debug log on (debug-on, then sign out and in): the lock's connection
#              is granted the session lock, a hand-run wayland-info, which no line names, is granted
#              nothing, and a second athanor-lock.service is refused
#   polkit     the login left the user's pam_faillock tally, /run/faillock/$USER, and with it
#              present `pkexec true` from the session succeeds once the password is typed into
#              the agent. Fails on images built before #445 merged: polkit-agent-helper@.service
#              could not write /run/faillock (#144).
#   cancel     six polkit requests cancelled while the agent's dialog is open leave no failure
#              in the tally. Fails on images with a polkit before 127-2.fc43.2.athanor3, which
#              patches polkit-org/polkit#713 (#447). polkit-cancel.sh runs it in the guest in
#              one SSH login, because every new login clears the tally. It cancels by
#              stopping pkexec, which makes polkitd cancel the request at the agent; the
#              dialog has no key for Cancel. Each cancel first checks that pkexec still runs
#              and a helper instance is alive, after the 2 s of the screenshot. That shows a
#              helper started and has not exited, not that it is asking for the password: no
#              state or log line marks that. It refuses to start unless the user's recorded
#              failures are at least two below faillock.conf's deny=, so it can never lock
#              the account.
#
# Run only when named:
#   lockout    item 6, about 12 min: deny= wrong passwords lock the account; the right password
#              typed in that window leaves the session locked, and the right password after
#              unlock_time unlocks it; the tally is reset at the end. Everything runs in one SSH
#              login and one sudo, because each login and each sudo clears the tally. sudo is
#              passwordless for the dev VM's user, so `sudo -k; sudo true` proves nothing here:
#              the lock refusing the right password stands for it.
#   debug-on   puts Sulphur's debug log on from the next sign-in (a drop-in under /run)
#   debug-off  takes it off again
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"

SHOTS=$ROOT/.scratch/lock-acceptance
STAGES=(units inhibitor lock wrong unlock variants ssh-unlock crash stopped hung peer idle unanswered secret grant polkit cancel)
OPT_IN=(lockout debug-on debug-off)
LOCK=athanor-lock.service
SOCKET=athanor-unlockd.socket
SOCKET_PATH=/run/athanor/unlockd.socket
COMPOSITOR=athanor-sulphur.service
DEBUG_DROP_IN=/run/systemd/user/$COMPOSITOR.d/lock-acceptance.conf
LOCKED_LINE='athanor-lock: locked'
# A wrong password no journal could hold by chance; `secret` looks for it.
WRONG=lockacceptance7319
IDLE_SCHEMA=org.athanor.desktop.idle
SCHEME=(org.gnome.desktop.interface color-scheme)
CONTRAST=(org.gnome.desktop.a11y.interface high-contrast)
PKEXEC_UNIT=lock-acceptance-pkexec
STAGE=

# Runs a command as the session user, with the session's bus and compositor.
in_session() {
    # shellcheck disable=SC2016 # expanded by the guest's shell
    guest_ssh "export XDG_RUNTIME_DIR=/run/user/\$(id -u) WAYLAND_DISPLAY=wayland-1 \
    DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/\$(id -u)/bus; $*"
}

# Polls COMMAND once a second until it succeeds; returns 1 after SECONDS. What COMMAND writes
# to stderr goes through, so a broken SSH connection shows beside the FAIL line.
wait_until() { # wait_until SECONDS COMMAND...
    local deadline=$((SECONDS + $1))
    shift
    until "$@"; do
        ((SECONDS < deadline)) || return 1
        sleep 1
    done
}

fail() { # fail WHAT-WAS-READ
    echo "FAIL $STAGE: $*"
    exit 1
}

shot() {
    sleep 2
    "$HERE/screenshot.sh" "$SHOTS/$1.png" > /dev/null || echo "note: no screenshot $1 (grim refused)" >&2
}

# keyboard_type.py with its tokens set in the program it reads on stdin, never on its command
# line: sudo logs each command line to the journal, which `secret` searches for the password.
typing_program() { # typing_program TOKEN...
    printf 'import sys\nsys.argv[1:] = ['
    printf '"%s", ' "$@"
    printf ']\n'
    cat "$HERE/keyboard_type.py"
}
# A token is set between double quotes, so one holding a double quote or a backslash is refused,
# here and not in the pipeline, whose output goes to the guest.
type_keys() {
    [[ $* != *[\"\\]* ]] || fail "a token to type holds a double quote or a backslash"
    typing_program "$@" | guest_ssh "sudo python3 -"
}

USER_NAME=$(guest_ssh id -un)
SESSION=$(guest_ssh loginctl show-user "$USER_NAME" -p Display --value) || SESSION=
[[ -n $SESSION ]] || fail "no graphical session for $USER_NAME: log in at the greeter first"
# The sign-in, in epoch seconds: logind's timestamp of the session.
SIGN_IN=$(guest_ssh "date -d \"\$(loginctl show-session $SESSION -p Timestamp --value)\" +%s")
TALLY=/run/faillock/$USER_NAME

# The user manager's value of PROPERTY for UNIT.
user_unit() { in_session systemctl --user show -P "$2" "$1"; } # user_unit UNIT PROPERTY

# Prints yes or no, logind's LockedHint; nothing when SSH fails, so that no predicate holds then.
hint() { guest_ssh loginctl show-session "$SESSION" -p LockedHint --value; }

# The guest's time in epoch seconds, with its fraction.
now() { guest_ssh date +%s.%N; }

# What the lock logged since SINCE (epoch seconds, the fraction dropped), one line each, its
# time in epoch seconds first.
lock_journal() { # lock_journal SINCE
    guest_ssh sudo journalctl -q -b --since "@${1%.*}" -o short-unix "_SYSTEMD_USER_UNIT=$LOCK"
}

# The epoch time of the lock's first `locked` line since SINCE, or nothing.
first_locked() { # first_locked SINCE
    local log
    log=$(lock_journal "$1") || return 1
    awk -v since="$1" -v line="$LOCKED_LINE" 'index($0, line) && $1 >= since { print $1; exit }' <<< "$log"
}

# Whether the hint is true and the lock confirmed a lock since SINCE.
locked_since() { # locked_since SINCE
    local at
    [[ $(hint) == yes ]] && at=$(first_locked "$1") && [[ -n $at ]]
}
unlocked() { [[ $(hint) == no ]]; }
lock_state_of() { in_session systemctl --user show -P ActiveState "$LOCK"; }
lock_active() { [[ $(lock_state_of) == active ]]; }

# Whether the system journal holds, since the epoch second SINCE, a line containing TEXT.
journal_has() { # journal_has SINCE TEXT
    local log
    log=$(guest_ssh sudo journalctl -q -b --since "@${1%.*}" -o cat) && grep -qF -- "$2" <<< "$log"
}

# Locks with logind's Lock and waits for the lock's confirmation.
lock_now() {
    local since
    unlocked || fail "the session is locked, or its hint cannot be read, before the lock"
    since=$(now)
    guest_ssh loginctl lock-session "$SESSION"
    wait_until 10 locked_since "$since" || fail "no hint and no '$LOCKED_LINE' 10 s after loginctl lock-session $SESSION"
    # The field takes input once the lock holds; on a virgl VM its surfaces take a moment to map.
    sleep 2
}

# Types the password and waits for the hint to fall.
unlock_now() {
    type_keys "$USER_NAME" @enter
    wait_until 10 unlocked || fail "still locked 10 s after the password"
}

# Holds when `pgrep ARGS...` in the guest finds nothing; fails the stage when it finds a
# process, and when pgrep cannot run (status 2 or 3, or SSH's 255).
none_running() { # none_running WHAT PGREP-ARGS...
    local what=$1 out status
    shift
    out=$(guest_ssh "pgrep -a $(printf '%q ' "$@"); echo \"status=\$?\"") || fail "cannot run pgrep for $what"
    status=${out##*status=}
    [[ $status == 1 ]] || fail "$what runs, or pgrep failed (status $status): ${out%status=*}"
}

stage_units() {
    local state restarts lock_at bar_at
    state=$(user_unit "$LOCK" ActiveState) || fail "cannot read $LOCK's state"
    [[ $state == active ]] || fail "$LOCK $state"
    restarts=$(user_unit "$LOCK" NRestarts)
    [[ $restarts == 0 ]] || fail "$LOCK restarted $restarts times since the sign-in"
    lock_at=$(user_unit "$LOCK" ActiveEnterTimestampMonotonic)
    bar_at=$(user_unit athanor-bar.service ActiveEnterTimestampMonotonic)
    ((lock_at > 0 && bar_at > 0)) || fail "no start time: $LOCK $lock_at, athanor-bar.service $bar_at"
    ((lock_at < bar_at)) || fail "$LOCK became active at $lock_at us, after the bar at $bar_at us"
    state=$(guest_ssh systemctl is-enabled "$SOCKET") || fail "$SOCKET is $state"
    [[ $state == enabled ]] || fail "$SOCKET is $state, not enabled"
    state=$(guest_ssh systemctl --global is-enabled "$LOCK") || fail "$LOCK is $state for the users"
    [[ $state == enabled ]] || fail "$LOCK is $state for the users, not enabled"
    none_running cosmic-greeter -x cosmic-greeter
    # The bracket keeps pgrep from finding the SSH login's own command line.
    none_running session-components -f '[s]ession-components'
}

stage_inhibitor() {
    local list
    # --list prints every inhibitor whatever --what and --mode say: match the row's columns.
    list=$(guest_ssh systemd-inhibit --list --no-legend)
    grep -w athanor-lock <<< "$list" | grep -w sleep | grep -qw delay || fail "no delay sleep inhibitor from athanor-lock: $list"
}

stage_lock() {
    local since
    lock_now
    shot locked
    unlock_now
    since=$(now)
    type_keys @super+escape
    wait_until 10 locked_since "$since" || fail "no hint and no '$LOCKED_LINE' 10 s after Super+Escape"
    sleep 2
    shot locked-by-key
}

stage_wrong() {
    local since restarts log avc status
    [[ $(hint) == yes ]] || fail "the session is not locked"
    since=$(now)
    type_keys "$WRONG" @enter
    # The lock's PAM service is athanor-lock; pam_unix logs the refused password under it.
    wait_until 10 journal_has "$since" "pam_unix(athanor-lock:auth): authentication failure" ||
        fail "no PAM failure of athanor-lock in the journal 10 s after the keys: they did not reach the lock"
    [[ $(hint) == yes ]] || fail "a wrong password unlocked the session"
    restarts=$(user_unit "$LOCK" NRestarts)
    [[ $restarts == 0 ]] || fail "the lock restarted $restarts times"
    log=$(lock_journal "$SIGN_IN") || fail "cannot read the lock's journal"
    ! grep -q EPERM <<< "$log" || fail "the lock's journal holds an EPERM: $(grep EPERM <<< "$log")"
    # ausearch exits 1 with `<no matches>` when the log holds no such record.
    avc=$(guest_ssh "sudo ausearch -m AVC -ts recent -i 2>&1; echo \"status=\$?\"") || fail "cannot run ausearch"
    status=${avc##*status=}
    [[ $status == 0 || $status == 1 ]] || fail "ausearch failed (status $status): ${avc%status=*}"
    ! grep -Eq 'comm=(unix_chkpwd|athanor-unlockd)' <<< "$avc" ||
        fail "AVC denials of the helper's processes: $(grep -E 'comm=(unix_chkpwd|athanor-unlockd)' <<< "$avc")"
}

stage_unlock() {
    local before after
    [[ $(hint) == yes ]] || fail "the session is not locked"
    before=$(guest_ssh systemctl show -P NAccepted "$SOCKET")
    unlock_now
    after=$(guest_ssh systemctl show -P NAccepted "$SOCKET")
    ((after == before + 1)) || fail "$SOCKET accepted $((after - before)) connections for one password, not 1"
    shot unlocked
}

restore_variant() {
    in_session gsettings set "${SCHEME[@]}" "$SCHEME_BEFORE"
    in_session gsettings set "${CONTRAST[@]}" "$CONTRAST_BEFORE"
}

stage_variants() {
    local scheme contrast cycle
    SCHEME_BEFORE=$(in_session gsettings get "${SCHEME[@]}")
    CONTRAST_BEFORE=$(in_session gsettings get "${CONTRAST[@]}")
    trap restore_variant EXIT
    for scheme in default prefer-dark; do
        for contrast in false true; do
            in_session gsettings set "${SCHEME[@]}" "$scheme"
            in_session gsettings set "${CONTRAST[@]}" "$contrast"
            for cycle in 1 2 3 4 5; do
                lock_now
                ((cycle > 1)) || shot "variant-$scheme-$contrast"
                unlock_now
            done
        done
    done
    restore_variant
    trap - EXIT
}

stage_ssh-unlock() {
    local since log
    lock_now
    since=$(now)
    guest_ssh loginctl unlock-session "$SESSION"
    wait_until 10 unlocked || fail "still locked 10 s after loginctl unlock-session from SSH"
    log=$(lock_journal "$since") || fail "cannot read the lock's journal"
    grep -qF "athanor-lock: logind's Unlock for the session" <<< "$log" || fail "the lock logged no notice of logind's Unlock"
}

stage_crash() {
    local round killed at took
    lock_now
    for round in 1 2 3 4 5 6 7 8 9 10; do
        # Past HEALTHY_RUN (60 s) the lock has sent RESTART_RESET=1, so its next restart is again
        # at RestartSec=100ms (doc_session.md, SN6).
        sleep 65
        # The time and the kill in one guest command, so no SSH round trip counts against 1 s.
        killed=$(in_session "date +%s.%N && systemctl --user kill -s KILL $LOCK") || fail "round $round: the SIGKILL failed"
        [[ $(hint) == yes ]] || fail "round $round: the hint fell when the lock died"
        wait_until 10 locked_since "$killed" || fail "round $round: no new '$LOCKED_LINE' 10 s after the SIGKILL"
        at=$(first_locked "$killed")
        took=$(awk -v a="$killed" -v b="$at" 'BEGIN { printf "%.3f", b - a }')
        awk -v t="$took" 'BEGIN { exit !(t <= 1.0) }' ||
            fail "round $round: the new lock confirmed $took s after the SIGKILL, not within 1 s"
        # A lock stuck activating would be killed at its start timeout while the session is locked.
        wait_until 10 lock_active || fail "round $round: $LOCK is $(lock_state_of) after the relock"
    done
    sleep 3
    shot crashed
    unlock_now
}

stage_stopped() {
    local since
    lock_now
    in_session systemctl --user stop "$LOCK"
    sleep 2
    [[ $(hint) == yes ]] || fail "the hint fell when the lock was stopped"
    since=$(now)
    in_session systemctl --user start "$LOCK"
    wait_until 10 locked_since "$since" || fail "no '$LOCKED_LINE' 10 s after the lock's start from SSH"
    wait_until 10 lock_active || fail "$LOCK is $(lock_state_of) after its start on a locked session"
    sleep 2
    unlock_now
}

# Whether the user manager's journal holds, since the epoch second SINCE, the lock's failure
# with result watchdog. The unit's Result is the next run's 100 ms later, so it is not read.
ended_by_watchdog() { # ended_by_watchdog SINCE
    local log
    log=$(in_session "journalctl --user -q -b --since @${1%.*} -o cat -u $LOCK") &&
        grep -qF "Failed with result 'watchdog'" <<< "$log"
}

stage_hung() {
    local since pid
    [[ $(user_unit "$LOCK" WatchdogUSec) == 1min ]] || fail "WatchdogUSec is '$(user_unit "$LOCK" WatchdogUSec)', not 1min"
    lock_now
    pid=$(user_unit "$LOCK" MainPID)
    since=$(now)
    in_session systemctl --user kill --kill-whom=main -s STOP "$LOCK" || fail "the SIGSTOP failed"
    wait_until 120 ended_by_watchdog "$since" || fail "$LOCK did not fail with result watchdog 120 s after SIGSTOP"
    [[ $(hint) == yes ]] || fail "the hint fell when the watchdog ended the lock"
    wait_until 40 locked_since "$since" || fail "no new '$LOCKED_LINE' 40 s after the watchdog ended the lock"
    wait_until 10 lock_active || fail "$LOCK is $(lock_state_of) after the relock"
    [[ $(user_unit "$LOCK" MainPID) != "$pid" ]] || fail "MainPID is still $pid"
    sleep 2
    unlock_now
}

# Connects to the helper's socket, names the lock's PAM service and prints what came back
# before the helper closed the connection. A helper that keeps it open fails on the timeout.
PEER_PROBE="import socket
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(10)
s.connect('$SOCKET_PATH')
got = b''
# The helper refuses before it reads a byte, and closing with the line unread resets the stream.
try:
    s.sendall(b'athanor-lock\n')
    while True:
        part = s.recv(4096)
        if not part:
            break
        got += part
except (ConnectionResetError, BrokenPipeError) as error:
    got += b' closed: ' + type(error).__name__.encode()
print(repr(got))"

# The refusal of one peer: no prompt came back, and the helper logged the refusal.
refused() { # refused WHO OUTPUT SINCE
    local log
    ! grep -q PAM_PROMPT <<< "$2" || fail "$1 was prompted: $2"
    log=$(guest_ssh sudo journalctl -q -b --since "@$3" -o cat -u "'athanor-unlockd@*'") || fail "cannot read the helper's journal"
    grep -q 'refused: ' <<< "$log" || fail "the helper logged no refusal of $1: $log"
}

stage_peer() {
    local since out
    since=$(guest_ssh date +%s)
    out=$(in_session systemd-run --user --pipe --quiet python3 -c "$(printf '%q' "$PEER_PROBE")") ||
        fail "the probe in a transient unit of the user failed: $out"
    refused "a transient unit of $USER_NAME" "$out" "$since"
    guest_ssh id pia > /dev/null || fail "no pia account: run default-session-acceptance.sh account first"
    since=$(guest_ssh date +%s)
    out=$(guest_ssh sudo -u pia python3 -c "$(printf '%q' "$PEER_PROBE")") || fail "the probe as pia failed: $out"
    refused pia "$out" "$since"
}

restore_idle() { in_session gsettings set "$IDLE_SCHEMA" blank-after "$IDLE_BEFORE"; }

stage_idle() {
    local since
    unlocked || fail "the session is locked before the stage"
    IDLE_BEFORE=$(in_session gsettings get "$IDLE_SCHEMA" blank-after)
    IDLE_BEFORE=${IDLE_BEFORE#uint32 }
    # Restored on every exit, a failed one included; the user's lock stays theirs to open.
    trap restore_idle EXIT
    since=$(now)
    in_session gsettings set "$IDLE_SCHEMA" blank-after 5
    # athanor-idle asks for the lock only after the blank's fade, 5 s
    # (system/athanor-idle/src/sequence.rs#FADE), and its lock delay, 0.5 s
    # (system/athanor-idle/src/sequence.rs#LOCK_DELAY): 10.5 s after the idle time begins at the
    # earliest, then the lock's confirmation. 30 s, as the stage waited before LP18 step 3.
    wait_until 30 locked_since "$since" || fail "no lock 30 s after a 5 s blank-after"
    restore_idle
    trap - EXIT
    # A key wakes the blanked outputs first.
    type_keys @shift
    sleep 2
    unlock_now
}

start_lock() { in_session systemctl --user start "$LOCK"; }

# Starts the lock 5 s after an order it was not there to hear, and waits for it to lock.
# athanor-idle repeats the order after 2, 4, 8 and 16 s (doc_session_daemons.md, SD4): one of
# the repeats comes at most 30 s after the order.
reaches_a_late_lock() { # reaches_a_late_lock WHAT
    local since
    sleep 5
    unlocked || fail "$1: the session is locked, or its hint cannot be read, with no lock running"
    since=$(now)
    start_lock
    wait_until 40 locked_since "$since" || fail "$1: no lock 40 s after the start of $LOCK"
    wait_until 10 lock_active || fail "$1: $LOCK is $(lock_state_of) after the lock"
    sleep 2
    unlock_now
}

stage_unanswered() {
    unlocked || fail "the session is locked before the stage"
    # A failed stage does not leave the session without its lock.
    trap start_lock EXIT
    in_session systemctl --user stop "$LOCK"
    guest_ssh loginctl lock-session "$SESSION"
    reaches_a_late_lock "logind's Lock"
    in_session systemctl --user stop "$LOCK"
    type_keys @super+escape
    reaches_a_late_lock "Super+Escape"
    trap - EXIT
}

stage_secret() {
    local log out status
    log=$(guest_ssh sudo journalctl -q -b -o cat) || fail "cannot read the system journal"
    ! grep -qF "$WRONG" <<< "$log" || fail "the system journal holds the typed password"
    log=$(in_session journalctl --user -q -b -o cat) || fail "cannot read the user's journal"
    ! grep -qF "$WRONG" <<< "$log" || fail "the user's journal holds the typed password"
    # coredumpctl exits 1 when it finds no core dump.
    out=$(guest_ssh "sudo coredumpctl list --no-legend --since @$SIGN_IN 2>&1; echo \"status=\$?\"") || fail "cannot run coredumpctl"
    status=${out##*status=}
    [[ $status == 1 ]] || fail "core dumps since the sign-in (status $status): ${out%status=*}"
}

stage_debug-on() {
    # The unit's UnsetEnvironment= holds RUST_LOG and is applied last: emptied first.
    guest_ssh "sudo mkdir -p ${DEBUG_DROP_IN%/*} &&
        printf '[Service]\nUnsetEnvironment=\nEnvironment=RUST_LOG=athanor_sulphur=debug\n' | sudo tee $DEBUG_DROP_IN > /dev/null"
    in_session systemctl --user daemon-reload
    echo "note: sign out and in again: the compositor reads its log level when it starts" >&2
}

stage_debug-off() {
    guest_ssh sudo rm -- "$DEBUG_DROP_IN"
    in_session systemctl --user daemon-reload
}

# The compositor's journal since its start, without tracing's colours.
compositor_log() {
    local started
    started=$(user_unit "$COMPOSITOR" ActiveEnterTimestamp) || return 1
    # pipefail: a journal that cannot be read fails the function.
    guest_ssh "sudo journalctl -q -b --since \"$started\" -o cat _SYSTEMD_USER_UNIT=$COMPOSITOR" |
        sed 's/\x1b\[[0-9;]*m//g'
}

# The last connection line of PATH in LOG, or nothing. awk, not a grep pipeline: under pipefail a
# grep that finds nothing would end the script in `line=$(connection ...)`, with no FAIL line.
connection() { # connection LOG PATH
    awk -v path="executable: \"$2\"" 'index($0, "a client connected") && index($0, path) { last = $0 } END { if (last != "") print last }' <<< "$1"
}

connected_stranger() {
    local log
    log=$(compositor_log) && [[ -n $(connection "$log" /usr/bin/wayland-info) ]]
}

stage_grant() {
    local log line out status
    log=$(compositor_log) || fail "cannot read the compositor's journal"
    grep -qF 'a client connected' <<< "$log" ||
        fail "the compositor's debug log is off: run lock-acceptance.sh debug-on, then sign out and in"
    line=$(connection "$log" /usr/bin/athanor-lock)
    [[ -n $line ]] || fail "no connection line of /usr/bin/athanor-lock"
    grep -q SessionLock <<< "$line" || fail "the lock's connection is not granted the session lock: $line"
    # The negative control: a client the allow-list does not name.
    in_session wayland-info > /dev/null || fail "cannot run wayland-info in the session"
    wait_until 10 connected_stranger || fail "no connection of the hand-run wayland-info in 10 s"
    log=$(compositor_log) || fail "cannot read the compositor's journal"
    line=$(connection "$log" /usr/bin/wayland-info)
    grep -qF 'grants=Grants { exempt: [], by_origin: [] }' <<< "$line" ||
        fail "the hand-run wayland-info was granted something: $line"
    out=$(in_session "systemd-run --user --unit=$LOCK /usr/bin/true 2>&1; echo \"status=\$?\"") || fail "cannot run systemd-run"
    status=${out##*status=}
    [[ $status != 0 ]] || fail "systemd-run started a second $LOCK"
    grep -qF "$LOCK" <<< "$out" || fail "systemd-run refused for another reason: ${out%status=*}"
}

# What polkit-agent-helper@ instances logged since the epoch second SINCE; fails when nothing.
helper_log() { # helper_log SINCE
    local log
    log=$(guest_ssh sudo journalctl -q -b --since "@$1" -o cat -u "'polkit-agent-helper@*'")
    [[ -n $log ]] && echo "$log"
}

# Whether pkexec's unit has finished: `exited` after status 0, `failed` after any other.
finished() {
    local state
    state=$(in_session systemctl --user show -p SubState --value "$1") && [[ $state == exited || $state == failed ]]
}

# Whether a polkit-agent-helper@ instance runs. The unit is Type=oneshot, so it stays
# `activating` while the helper runs, from before pam_start to its exit. The journal cannot
# tell: the helper logs nothing before its conversation ends, and on a fresh boot
# `journalctl -u` with the unit glob fails until an instance has logged.
helper_running() {
    local helpers
    helpers=$(guest_ssh systemctl list-units --no-legend --all --state=activating "'polkit-agent-helper@*'") &&
        [[ -n $helpers ]]
}

# Starts `pkexec true` in a transient user unit: in the user manager, outside the SSH session,
# so polkit reaches the agent of the graphical session. Returns once the agent has started a
# helper, with the unit in PROMPT and its start in PROMPT_SINCE.
open_prompt() {
    unlocked || fail "the session is locked before the stage"
    PROMPT=$PKEXEC_UNIT-$RANDOM
    PROMPT_SINCE=$(guest_ssh date +%s)
    in_session systemd-run --user --unit="$PROMPT" -p RemainAfterExit=yes pkexec /usr/bin/true
    if ! wait_until 15 helper_running; then
        in_session systemctl --user stop "$PROMPT"
        fail "the agent started no helper in 15 s"
    fi
}

# Types the password into a new prompt and checks pkexec's exit status.
authenticate() {
    local status
    open_prompt
    shot prompt
    type_keys "$USER_NAME" @enter
    if ! wait_until 15 finished "$PROMPT"; then
        in_session systemctl --user stop "$PROMPT"
        fail "pkexec still waiting 15 s after the password; the helper logged: $(helper_log "$PROMPT_SINCE")"
    fi
    status=$(in_session systemctl --user show -p ExecMainStatus --value "$PROMPT")
    in_session systemctl --user stop "$PROMPT"
    [[ $status == 0 ]] || fail "pkexec exited $status; the helper logged: $(helper_log "$PROMPT_SINCE")"
}

stage_polkit() {
    # The account phase of pam_faillock creates the tally at login (pam_faillock.c:527-560).
    guest_ssh sudo test -f "$TALLY" || fail "no $TALLY after the login"
    authenticate
}

# The value of KEY= in /etc/security/faillock.conf; DEFAULT, pam_faillock's own, when it sets none.
faillock_value() { # faillock_value KEY DEFAULT
    local conf value
    conf=$(guest_ssh cat /etc/security/faillock.conf) || fail "/etc/security/faillock.conf is unreadable"
    value=$(sed -n "s/^[[:space:]]*$1[[:space:]]*=[[:space:]]*\([0-9][0-9]*\).*/\1/p" <<< "$conf" | tail -n 1)
    echo "${value:-$2}"
}

stage_cancel() {
    local reason status=0 deny
    deny=$(faillock_value deny 3)
    unlocked || fail "the session is locked before the stage"
    reason=$(guest_ssh bash -s -- "$deny" 6 < "$HERE/polkit-cancel.sh") || status=$?
    # shellcheck disable=SC2016 # expanded by the guest's shell
    guest_ssh 'tar -C "/run/user/$(id -u)/lock-acceptance" -cf - .' | tar -C "$SHOTS" -xf - ||
        echo "note: the cancel screenshots did not arrive" >&2
    ((status == 0)) || fail "${reason:-polkit-cancel.sh exited $status}"
}

# The guest's half of `lockout`, in one SSH login: its arguments are the session, deny=,
# unlock_time=, the right password and the keyboard tool's path (session deny unlock right
# tool); the wrong password comes as `wrong=` on stdin, ahead of the script. Sudo types the
# wrong passwords and the right one inside the lockout, spaced by taps of Shift, which types
# nothing; the helper's verdict on that right password, its deny+1-th since the stage began,
# is waited for, with a deadline, and must be a failure with the session still locked. The
# right password is typed again once unlock_time is over, and its verdict and the unlock are
# waited for the same way. It prints what it found and exits 1 on the first failure.
# shellcheck disable=SC2016 # expanded by the guest's shell
LOCKOUT_GUEST='set -euo pipefail
# $wrong is set by the line before this script, on stdin: no command line holds it.
session=$1 deny=$2 unlock=$3 right=$4 tool=$5
since=$(date +%s)
hint() { loginctl show-session "$session" -p LockedHint --value; }
# The helper'\''s verdict lines since the stage began, colours stripped; status 2 when the
# journal cannot be read.
verdicts() {
    local log
    log=$(sudo journalctl -q -b --since "@$since" -o cat -t athanor-unlockd) || return 2
    echo "$log" | sed "s/\x1b\[[0-9;]*m//g" | grep "verdict=" || [[ $? == 1 ]]
}
# Prints the COUNT-th verdict once the helper has given that many, within SECONDS.
verdict_n() { # verdict_n COUNT SECONDS
    local deadline=$((SECONDS + $2)) lines
    while :; do
        lines=$(verdicts) || return 2
        if (($(grep -c . <<< "$lines" || [[ $? == 1 ]]) >= $1)); then
            sed -n "$1p" <<< "$lines"
            return 0
        fi
        ((SECONDS < deadline)) || return 1
        sleep 1
    done
}
# The tokens in the program on stdin, as type_keys sets them: sudo logs its command line.
program() { printf "import sys\nsys.argv[1:] = ["; printf "\"%s\", " "$@"; printf "]\n"; cat "$tool"; }
typed() { program "$@" | sudo python3 -; }
tokens=()
for _ in $(seq "$deny"); do tokens+=("$wrong" @enter "@shift*2:3"); done
typed "${tokens[@]}" "@shift*2:10" "$right" @enter
inside=$(verdict_n $((deny + 1)) 60) || { echo "no verdict on the right password inside the lockout 60 s after it: $(verdicts)"; exit 1; }
grep -q "verdict=Failure" <<< "$inside" || { echo "the right password inside the lockout was not refused: $inside"; exit 1; }
[[ $(hint) == yes ]] || { echo "the right password unlocked inside the lockout"; exit 1; }
failures=$(faillock --user "$USER" | awk '\''$NF == "V" { n++ } END { print n + 0 }'\'')
((failures >= deny)) || { echo "the tally holds $failures valid failures, not $deny"; exit 1; }
# unlock_time is the lockout itself: Shift is tapped once a minute through it and a minute past.
program "@shift*$(((unlock + 60) / 60 + 1)):60" "@shift*2:2" "$right" @enter | timeout $((unlock + 300)) sudo python3 -
after=$(verdict_n $((deny + 2)) 60) || { echo "no verdict on the right password after unlock_time 60 s after it: $(verdicts)"; exit 1; }
grep -q "verdict=Success" <<< "$after" || { echo "the right password was refused after unlock_time: $after"; exit 1; }
for _ in $(seq 30); do [[ $(hint) == no ]] && break; sleep 1; done
[[ $(hint) == no ]] || { echo "the session stayed locked 30 s after the helper accepted the password"; exit 1; }
faillock --user "$USER" --reset'

stage_lockout() {
    local deny unlock tool reason
    deny=$(faillock_value deny 3)
    unlock=$(faillock_value unlock_time 600)
    lock_now
    # shellcheck disable=SC2016 # expanded by the guest's shell
    tool=$(guest_ssh 'echo "/run/user/$(id -u)/keyboard_type.py"')
    guest_ssh "cat > $tool" < "$HERE/keyboard_type.py"
    reason=$(guest_ssh bash -s -- "$SESSION" "$deny" "$unlock" "$USER_NAME" "$tool" <<< "wrong=$(printf '%q' "$WRONG")
$LOCKOUT_GUEST") ||
        fail "${reason:-the lockout script in the guest exited non-zero}"
    shot lockout-over
}

run=("$@")
((${#run[@]})) || run=("${STAGES[@]}")
for STAGE in "${run[@]}"; do
    [[ " ${STAGES[*]} ${OPT_IN[*]} " == *" $STAGE "* ]] || fail "unknown stage: one of ${STAGES[*]} ${OPT_IN[*]}"
done
mkdir -p "$SHOTS"
for STAGE in "${run[@]}"; do
    "stage_$STAGE"
    echo "PASS $STAGE"
done
