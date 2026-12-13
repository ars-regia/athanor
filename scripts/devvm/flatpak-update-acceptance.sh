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
    until as_user "$1" systemctl --user is-system-running --wait > /dev/null 2>&1; do
        ((SECONDS < deadline)) || return 1
        sleep 1
    done
}

cleanup() {
    local name
    guest_ssh "sudo systemctl --global disable $UNIT.timer" > /dev/null 2>&1 || true
    for name in "${USERS[@]}"; do
        guest_ssh "sudo loginctl disable-linger $name; sudo loginctl terminate-user $name; \
            sudo userdel -r $name" > /dev/null 2>&1 || true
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

pass_stage() { echo "PASS $STAGE"; }

stage_enabled() {
    local name state
    for name in "${USERS[@]}"; do
        state=$(as_user "$name" systemctl --user is-enabled $UNIT.timer) || true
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
    lines=$(guest_ssh "sudo journalctl _UID=\$(id -u $name) --since '$SINCE' --no-pager | \
        grep -c '$UNIT'") || true
    [[ ${lines:-0} -gt 0 ]] || fail "the user journal has no line of the unit"
    # The unit runs under the account's own manager, not as root.
    as_user "$name" systemctl --user show -p ControlGroup --value $UNIT.service |
        grep -q "user@" || fail "the unit's cgroup is not under user@UID.service"
    pass_stage
}

stage_update() {
    local name=${USERS[0]} old pending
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
    as_user "$name" systemctl --user start $UNIT.service || fail "the update run failed"
    pending=$(as_user "$name" flatpak remote-ls --user --updates --columns=application)
    ! grep -qx $APP <<< "$pending" || fail "$APP is still pending after the run"
    pass_stage
}

stage_security() {
    local name=${USERS[0]} level failed cores
    level=$(as_user "$name" systemd-analyze --user security --no-pager $UNIT.service |
        sed -n 's/.*Overall exposure level for [^:]*: \([0-9.]*\).*/\1/p')
    [[ -n $level ]] || fail "no exposure level read"
    echo "exposure $level (ceiling $CEILING)"
    awk -v l="$level" -v c="$CEILING" 'BEGIN { exit !(l <= c) }' ||
        fail "exposure $level is above $CEILING"
    failed=$(as_user "$name" systemctl --user --failed --no-legend --plain | wc -l)
    [[ $failed -eq 0 ]] || fail "$failed user unit(s) failed"
    cores=$(guest_ssh "sudo coredumpctl list --since '$SINCE' --no-pager 2> /dev/null | \
        grep -c . || true")
    [[ ${cores:-0} -eq 0 ]] || fail "a core dump was written since the start"
    pass_stage
}

setup
for STAGE in "${@:-${STAGES[@]}}"; do
    "stage_$STAGE"
done
