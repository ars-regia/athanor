#!/usr/bin/env bash
# lock-ptrace-acceptance.sh
# The probe of doc_lock_and_prompts.md LP15, D43 (#1573): a process of the same uid, outside the
# unit, is refused PTRACE_ATTACH on the running athanor-lock in its shipped unit under the
# per-user manager, while the session is locked. The shell rig has neither a user manager nor
# logind, so this runs in the dev VM's Sulphur session, whose allow-list grants the lock the
# session-lock global.
#
# The image does not ship the lock before LP18 step 3: the binary of this checkout and its unit
# are installed in the guest's /usr overlay (deploy.sh; gone at the next guest boot). Build it
# first with forge/test/shell/rig.sh cargo build --locked --release -p athanor-lock.
#
# Steps: log the guest user in on seat0 into Sulphur's session through greetd's initial_session
# (unless a session is there); start athanor-lock.service; freeze cosmic-greeter's locker scope,
# which the session still runs and which would otherwise race the lock for the session lock;
# `loginctl lock-session` until LockedHint is yes; run lock_attach_probe.py over SSH, a sibling
# of the lock (its three rows: the lock refused, a dumpable control read, a control in a user
# namespace of its own attached); `loginctl unlock-session` until LockedHint is no. The lock's
# unit is never changed. On exit the session is unlocked if it is still locked, the locker's
# scope thawed, the lock stopped and greetd's configuration restored. Prints PASS <step> or
# FAIL <step>: <what was read>; exits non-zero on the first failure.
#
# What "locked" means here: the session's LockedHint, which the lock sets when it asks for the
# lock (D41). It is the lock's intent, not the compositor's state, which no step reads, as in
# lock-acceptance.sh. The unit that runs is checked, not assumed: its file must be
# /usr/lib/systemd/user/athanor-lock.service, and each drop-in must sit under
# /usr/lib/systemd/user/ and be owned by a package (`rpm -qf` in the guest), such as systemd's
# own service.d/10-timeout-abort.conf; a drop-in under /etc, /run or the home, or one no package
# owns, is a FAIL. The unlock is logind's, `loginctl unlock-session`, so the second half of
# #1573 is not covered: the lock kept up through a wrong password and a password unlock through
# athanor-unlockd and PAM, under the unit's second SystemCallFilter= line.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"

BIN=${ATHANOR_RIG_OUT:-$ROOT/.scratch/shell-rig}/target/release/athanor-lock
UNIT_FILE=$ROOT/forge/specs/athanor-lock/athanor-lock-1.0.0/data/athanor-lock.service
ALLOW_LIST=/usr/share/athanor/sulphur/privileged-clients
SESSION_COMMAND=/usr/bin/athanor-sulphur-session
GREETD_OWN=/usr/share/athanor-system-config/greetd.toml
LOCKER=cosmic-greeter-locker.scope
PROBE=lock_attach_probe.py
STEP=
GREETD_CHANGED=0
FROZEN=0

in_session() {
    # shellcheck disable=SC2016 # expanded by the guest's shell
    guest_ssh "export XDG_RUNTIME_DIR=/run/user/\$(id -u) \
    DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/\$(id -u)/bus; $*"
}

fail() { # fail WHAT-WAS-READ
    echo "FAIL $STEP: $*"
    exit 1
}

wait_until() { # wait_until SECONDS COMMAND...
    local deadline=$((SECONDS + $1))
    shift
    until "$@"; do
        ((SECONDS < deadline)) || return 1
        sleep 1
    done
}

# The id of the user's session on seat0; nothing when there is none.
seat_session() {
    guest_ssh loginctl list-sessions --no-legend |
        awk -v user="$GUEST_USER" '$3 == user && $4 == "seat0" { print $1; exit }'
}
has_seat_session() { [[ -n $(seat_session) ]]; }
locked_hint() { guest_ssh loginctl show-session -P LockedHint "$(seat_session)"; }
is_locked() { [[ $(locked_hint) == yes ]]; }
is_unlocked() { [[ $(locked_hint) == no ]]; }
sulphur_active() { in_session "systemctl --user is-active --quiet athanor-sulphur.service"; }

cleanup() {
    local status=$?
    if ((FROZEN)); then
        in_session systemctl --user thaw "$LOCKER" || echo "WARN cleanup: $LOCKER is still frozen"
    fi
    # A lock stopped while locked would leave the compositor's lock with no client (LP10).
    if is_locked; then
        guest_ssh sudo loginctl unlock-session "$(seat_session)" || echo "WARN cleanup: unlock-session failed"
        wait_until 30 is_unlocked || echo "WARN cleanup: LockedHint is $(locked_hint) after unlock-session"
    fi
    in_session systemctl --user stop athanor-lock.service || echo "WARN cleanup: athanor-lock.service still runs"
    guest_ssh rm -f "/var/tmp/$PROBE" || echo "WARN cleanup: /var/tmp/$PROBE is left in the guest"
    if ((GREETD_CHANGED)) && ! guest_ssh sudo ln -sfn "$GREETD_OWN" /etc/greetd/config.toml; then
        echo "FAIL cleanup: /etc/greetd/config.toml may still log $GUEST_USER in"
        status=1
    fi
    exit "$status"
}
trap cleanup EXIT

STEP=build
[[ -x $BIN ]] || fail "no $BIN: run forge/test/shell/rig.sh cargo build --locked --release -p athanor-lock"

STEP=session
if ! has_seat_session; then
    guest_ssh test -x "$SESSION_COMMAND" || fail "$SESSION_COMMAND is missing from the guest's image"
    GREETD_CHANGED=1
    {
        guest_ssh cat "$GREETD_OWN"
        printf '\n[initial_session]\ncommand = "%s"\nuser = "%s"\n' "$SESSION_COMMAND" "$GUEST_USER"
    } | guest_ssh "sudo install -m 0644 /dev/stdin /etc/greetd/config.toml" ||
        fail "greetd's configuration with initial_session could not be written"
    guest_ssh "sudo rm -f /run/greetd.run && sudo systemctl restart greetd" || fail "greetd did not restart"
    wait_until 90 has_seat_session || fail "greetd's initial_session left no session of $GUEST_USER on seat0"
fi
wait_until 90 sulphur_active || fail "athanor-sulphur.service is not active in the session on seat0"
is_unlocked || fail "the session's LockedHint is $(locked_hint) before the probe"
echo "PASS $STEP"

STEP=deploy
guest_ssh "grep -q '^/usr/bin/athanor-lock athanor-lock.service ext_session_lock_manager_v1' $ALLOW_LIST" ||
    fail "$ALLOW_LIST grants athanor-lock no session lock"
"$HERE/deploy.sh" "$BIN:/usr/bin/athanor-lock" "$UNIT_FILE:/usr/lib/systemd/user/athanor-lock.service" > /dev/null
in_session systemctl --user daemon-reload
in_session systemctl --user start athanor-lock.service || fail "athanor-lock.service does not start"
echo "PASS $STEP"

STEP=lock
if in_session systemctl --user -q is-active "$LOCKER"; then
    in_session systemctl --user freeze "$LOCKER" || fail "$LOCKER could not be frozen"
    FROZEN=1
fi
guest_ssh loginctl lock-session "$(seat_session)" || fail "loginctl lock-session failed"
wait_until 30 is_locked || fail "LockedHint is $(locked_hint) 30 s after the lock request"
echo "PASS $STEP"

STEP=probe
guest_ssh "cat > /var/tmp/$PROBE" < "$HERE/$PROBE" || fail "$PROBE could not be uploaded to the guest"
in_session timeout 120 python3 -I "/var/tmp/$PROBE" || fail "$PROBE failed (lines above)"
is_locked || fail "LockedHint is $(locked_hint) after the probe"
echo "PASS $STEP"

STEP=unlock
guest_ssh sudo loginctl unlock-session "$(seat_session)" || fail "loginctl unlock-session failed"
wait_until 30 is_unlocked || fail "LockedHint is $(locked_hint) 30 s after the unlock request"
echo "PASS $STEP"
