#!/usr/bin/env bash
# flatpak-update-acceptance.sh [stage...]
# Criteria 9 to 13 of #1646 (doc_software.md, SW15) on the dev VM, under the user manager of a
# new account: the timer is enabled for it by the user preset and for a second account too; the
# service runs as the account and succeeds; an application installed at an older commit is
# updated by the service; the unit's exposure stays at or under its ceiling; nothing failed.
# The accounts have lingering, so their user managers run without a sign-in. The update stage
# needs the network (Flathub). With no argument it runs every stage in order; prints
# PASS <stage> or FAIL <stage>: <what was read> and exits non-zero on the first failure.
# Cleanup (the accounts, their lingering and their data) always runs on exit.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"

STAGES=(enabled run update security)
USERS=(fpa fpb)
UNIT=athanor-flatpak-update-user
APP=org.gnome.Calculator
CEILING=7.1 # measured offline at 6.8 on 2026-12-13 (systemd 262), rounded up by 0.3
STAGE=
SINCE=

fail() { # fail WHAT-WAS-READ
    echo "FAIL $STAGE: $*"
    exit 1
}

as_user() { # as_user NAME COMMAND...: the command in the account's user manager environment
    local name=$1
    shift
    # shellcheck disable=SC2016 # expanded by the guest's shell
    guest_ssh "uid=\$(id -u $name); sudo -u $name env XDG_RUNTIME_DIR=/run/user/\$uid \
    DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/\$uid/bus $*"
}

wait_manager() { # wait_manager NAME
    local deadline=$((SECONDS + 60))
    until as_user "$1" systemctl --user is-system-running --wait > /dev/null; do
        ((SECONDS < deadline)) || return 1
        sleep 1
    done
}

cleanup() {
    local name
    guest_ssh "sudo systemctl --global disable $UNIT.timer" ||
        echo "cleanup: could not disable $UNIT.timer globally" >&2
    for name in "${USERS[@]}"; do
        guest_ssh "sudo loginctl disable-linger $name" ||
            echo "cleanup: could not disable lingering of $name" >&2
        guest_ssh "sudo loginctl terminate-user $name" ||
            echo "cleanup: could not end the sessions of $name" >&2
        guest_ssh "sudo userdel -r $name" ||
            echo "cleanup: could not remove $name; remove it by hand before the next run" >&2
    done
}
trap cleanup EXIT

setup() {
    local name
    STAGE=setup
    SINCE=$(guest_ssh "date '+%Y-%m-%d %H:%M:%S'")
    # No manager applies presets by itself: the image applies them at build time with
    # `systemctl --global preset-all` (system/Containerfile). A preset deployed into the guest's
    # /usr overlay needs the same step, which makes the link under /etc/systemd/user.
    guest_ssh "sudo systemctl --global preset $UNIT.timer" || fail "systemctl --global preset"
    for name in "${USERS[@]}"; do
        guest_ssh "sudo useradd -m $name && sudo loginctl enable-linger $name" ||
            fail "account $name"
        wait_manager "$name" || fail "no user manager for $name within 60 s"
    done
}

unit_journal() { # the last run's output, for a failure message
    guest_ssh "sudo journalctl _UID=\$(id -u ${USERS[0]}) _SYSTEMD_USER_UNIT=$UNIT.service \
        --since '$SINCE' --no-pager -q -o cat | tail -n 20"
}

pass_stage() { echo "PASS $STAGE"; }

stage_enabled() {
    local name state
    for name in "${USERS[@]}"; do
        # is-enabled exits non-zero for a disabled unit, and prints its state either way.
        state=$(as_user "$name" systemctl --user is-enabled $UNIT.timer) || [[ -n $state ]] || state=none
        [[ $state == enabled ]] || fail "$name: is-enabled read '$state'"
        as_user "$name" systemctl --user list-timers $UNIT.timer --no-pager |
            grep -q "$UNIT.timer" || fail "$name: no next run listed"
    done
    pass_stage
}

stage_run() {
    local name=${USERS[0]} result lines
    as_user "$name" systemctl --user start $UNIT.service || fail "start did not succeed"
    result=$(as_user "$name" systemctl --user show -p Result --value $UNIT.service)
    [[ $result == success ]] || fail "Result read '$result'"
    # A finished oneshot has no cgroup left to read. The journal records of the account's uid
    # under the user unit's name carry the run's own output: the script's skip or warning line, or
    # flatpak's. The manager's "Starting ..." line is not output of the run and does not count.
    lines=$(guest_ssh "sudo journalctl _UID=\$(id -u $name) _SYSTEMD_USER_UNIT=$UNIT.service \
        --since '$SINCE' --no-pager -q -o cat | grep -E 'Looking for updates|Nothing to do|Nothing to update|metered|NetworkManager did not answer|Updating|Installing' | wc -l")
    [[ ${lines:-0} -gt 0 ]] || fail "no output of the run (the script's or flatpak's) in the unit's journal"
    pass_stage
}

stage_update() {
    local name=${USERS[0]} old pending problems
    as_user "$name" flatpak remote-add --user --if-not-exists flathub \
        https://dl.flathub.org/repo/flathub.flatpakrepo || fail "remote-add flathub"
    as_user "$name" flatpak install --user -y --noninteractive flathub $APP > /dev/null ||
        fail "install $APP"
    # The second "Commit:" of the log is the one before the latest.
    old=$(as_user "$name" flatpak remote-info --user --log flathub $APP |
        awk '/^ *Commit:/ { n++; if (n == 2) { print $2; exit } }')
    [[ -n $old ]] || fail "no older commit of $APP in the remote's log"
    as_user "$name" flatpak update --user -y --noninteractive --commit="$old" $APP > /dev/null ||
        fail "pin $APP to $old"
    pending=$(as_user "$name" flatpak remote-ls --user --updates --columns=application)
    grep -qx $APP <<< "$pending" || fail "$APP at $old is not listed as pending"
    as_user "$name" systemctl --user start $UNIT.service ||
        fail "the update run failed (SystemCallFilter=@system-service excludes @mount: Flatpak's bubblewrap, in the triggers of a deploy or an apply_extra, may get EPERM): $(unit_journal)"
    problems=$(unit_journal | { grep -iE 'fail|error|denied|not permitted|trigger' || [[ $? -eq 1 ]]; })
    [[ -z $problems ]] || fail "the run printed: $problems"
    pending=$(as_user "$name" flatpak remote-ls --user --updates --columns=application)
    ! grep -qx $APP <<< "$pending" || fail "$APP is still pending after the run"
    pass_stage
}

stage_security() {
    local name=${USERS[0]} level failed status
    level=$(as_user "$name" systemd-analyze --user security --no-pager $UNIT.service |
        sed -n 's/.*Overall exposure level for [^:]*: \([0-9.]*\).*/\1/p')
    [[ -n $level ]] || fail "no exposure level read"
    echo "exposure $level (ceiling $CEILING)"
    awk -v l="$level" -v c="$CEILING" 'BEGIN { exit !(l <= c) }' ||
        fail "exposure $level is above $CEILING"
    failed=$(as_user "$name" systemctl --user --failed --no-legend --plain | wc -l)
    [[ $failed -eq 0 ]] || fail "$failed user unit(s) failed"
    guest_ssh "command -v coredumpctl > /dev/null" || fail "precondition: coredumpctl is not installed"
    # coredumpctl exits 0 when it lists a dump and 1 when there is none.
    status=0
    guest_ssh "sudo coredumpctl list --since '$SINCE' --no-pager --no-legend" || status=$?
    [[ $status -eq 1 ]] || fail "a core dump was written since the start, or coredumpctl failed (status $status)"
    pass_stage
}

setup
for STAGE in "${@:-${STAGES[@]}}"; do
    "stage_$STAGE"
done
