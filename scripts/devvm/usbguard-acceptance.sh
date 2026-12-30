#!/usr/bin/env bash
# usbguard-acceptance.sh [stage...]
# usbguard-dbus on the dev VM: criteria 5 to 15 of #1650 and spike S6 (a), (b), (d), (e) and
# (f) of docs/architecture/doc_disks.md section 4 item 9, on an image built from the branch
# (local-image.sh --push-to-vm forge/specs/athanor-system-config). S6 (c)
# has no stage: pkcheck answers the same for AUTH_SELF and auth_admin (#2095). The stick is a read-only raw image attached through QEMU's
# monitor to the guest's XHCI controller (drive_add, then device_add usb-storage), unplugged
# with device_del; QEMU drops the drive with the device, so every plug adds a new one. Calls
# of the session user run in transient units of its user manager, so polkit sees the active
# graphical session (acceptance/lib.sh#call_active_start); the password is the user's name.
# With no argument it runs every stage in order; with arguments, only those, in the order
# given. Prints PASS, EVIDENCE and RECORDED lines, and exits non-zero on the first FAIL;
# RECORDED lines are results the criteria record without gating. Screenshots go to
# .scratch/usbguard-acceptance/; look at them. With nobody signed in, the run first signs the
# VM's user in at the greeter, as `other` signs its account in, and fails if no session
# appears. The exit trap
# unplugs every device the run added, removes every rule naming its sticks, and unlocks the
# session, without its password, only when it was unlocked before the stages.
#
#   image      5: usbguard and usbguard-dbus of one version-release; the preset's wants link
#              and the dbus-org.usbguard.service alias; the drop-in of each in `systemctl cat`;
#              the polkit rule of DK21, and no other naming usbguard
#   s6a        6, S6 (a): the daemon's effective parameters and files (recorded); usbguard-dbus
#              active, its interface on the bus, back after a restart of usbguard.service
#              (recorded)
#   policy     7, S6 (b): pkaction against upstream's policy at tag usbguard-1.1.4; pkcheck of
#              applyDevicePolicy for a process of the wheel user's active session, then from an
#              SSH login
#   blocked    8: a stick is blocked, has no block device, and listDevices("block") lists it
#   once       9: applyDevicePolicy(id, 0, false) asks for the password, allows the stick,
#              writes no rule; a replug blocks it again
#   always     10, S6 (d): applyDevicePolicy(id, 0, true) writes one rule with the attributes
#              of DDK DK21, after the baseline's reject rules; a replug, on another port
#              too, is allowed unasked
#   noclass    11: no rule of /etc/usbguard allows class 08 as a class
#   locked     12, S6 (e): a stick plugged while locked stays blocked; a call left unanswered
#              for 30 s allows nothing; whether a prompt showed over the lock (recorded);
#              listDevices("block") lists it after the unlock
#   ipc        15: as the wheel user over SSH, `usbguard allow-device` (recorded, D-3)
#   lockedinput a QEMU usb-kbd and usb-hub are allowed when added to the unlocked session, and
#              stay blocked when added while it is locked
#   lockedreplug a usb-kbd and the usb-hub it is on, allowed before the lock, are allowed again
#              each time they come back while it is locked, by no rule; a mouse on that hub and
#              a hub without a keyboard, allowed before the lock, stay blocked when they come
#              back, and so do another keyboard, on the port of the first one too, the first one on
#              another port, or once root blocks it where it is, a mouse with its serial number
#              on its port, and a keyboard allowed and unplugged before the lock
#   daemoncrash a usbguard-daemon killed while locked, then one stopped and started, leaves
#              every device as it was: allowed before the lock, a stick allowed once included,
#              or blocked since; one plugged while it was stopped is blocked. Every state is
#              recorded before the first FAIL
#   controller a USB controller that comes back while usbguard-daemon is stopped authorises none
#              of its devices: a stick no rule allows has no block device then, nor after the
#              daemon starts again
#   hub        10: the permanent rule behind a QEMU usb-hub (recorded)
#   exposure   13, S6 (f): the measured exposure of usbguard-dbus.service, printed as MEASURED
#              and failed above the 2.0 target; CapBnd zero and NoNewPrivs 1. The drop-in holds
#              S6 (f)'s candidate list until this stage has run: after the VM run, an option that
#              breaks a stage is pruned from the drop-in and from test_usbguard_dbus.py, and the
#              measured value plus 0.3 becomes the recorded ceiling (#1650 criterion 13)
#   health     14: no SELinux denial naming usbguard, no failed unit, no core dump
#   reboot     10: after a reboot the stick is allowed, and so are a usb-hub and a usb-kbd on it,
#              while a stick on that hub that no rule allows is blocked; plugged at the greeter
#              the first stick is blocked; ends the session
#   other      7: at the greeter, a non-wheel account (uma, 1007, password uma) is created and
#              signed in through the greeter's card, as default-session-acceptance.sh signs
#              its account in; pkcheck of applyDevicePolicy for a process of her active
#              session; as her, listDevices("match") on the bus is answered (implicit active
#              yes) and appendRule is refused without an administrator, with no rule added; the
#              bus policy file of usbguard-dbus is printed as RECORDED lines; then her session
#              ends and the account is removed. Wants the VM at the
#              greeter with nobody signed in, as `reboot` leaves it
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# die, pass, guest_ssh, STATE, ROOT, boot_id, now_guest, type_keys, journal_since.
# shellcheck source-path=SCRIPTDIR
source "$HERE/acceptance/lib.sh"
# shellcheck source-path=SCRIPTDIR
source "$HERE/a11y-bus.sh"

SHOTS=$ROOT/.scratch/usbguard-acceptance
STAGES=(image s6a policy blocked once always noclass locked ipc lockedinput lockedreplug daemoncrash controller hub exposure health reboot health other)
# The target of criterion 13 (doc_disks.md DK20 D (3)), in tenths, as systemd-analyze's
# --threshold takes it. Not yet the ceiling: that is the exposure S6 (f) measures plus 0.3,
# recorded after the VM run, when the drop-in is pruned.
EXPOSURE_TARGET=20
STICK=$STATE/usbguard-acceptance-stick.img
SERIAL=ATH1650
SERIAL_LOCKED=ATH1650L
# The non-wheel account of `other`; the probes of greeter-acceptance.sh drive the greeter.
OTHER=uma
OTHER_UID=1007
OTHER_FULL=Uma
OTHER_CREATED=
PROBES_PUSHED=
PROBE_DIR=/run/greeter-acceptance
DEVICES='org.usbguard1 /org/usbguard1/Devices org.usbguard.Devices1'
# Upstream's org.usbguard1.policy at tag usbguard-1.1.4: the action, then its implicit any,
# inactive and active.
POLICY=(
    "org.usbguard.Devices1.listDevices no no yes"
    "org.usbguard.Policy1.listRules no no yes"
    "org.usbguard1.getParameter no no yes"
    "org.usbguard.Devices1.applyDevicePolicy no no auth_admin"
    "org.usbguard.Policy1.appendRule no no auth_admin"
    "org.usbguard.Policy1.removeRule no no auth_admin"
    "org.usbguard1.setParameter no no auth_admin"
)
STAGE=
PLUGGED=() # QEMU ids of the devices this run attached
STARTED=() # transient units of the user manager this run started
PLUGS=0
WAS_LOCKED=1 # until the session is seen unlocked before the stages: the exit trap unlocks only then
declare -A AT # the QEMU id of each plugged stick, by serial

fail() { die "FAIL  $STAGE: $*"; }
recorded() { echo "RECORDED  $STAGE: $*"; }
evidence() { echo "EVIDENCE  $STAGE: $*"; }

wait_until() { # wait_until SECONDS COMMAND...
    local deadline=$((SECONDS + $1))
    shift
    until "$@"; do
        ((SECONDS < deadline)) || return 1
        sleep 1
    done
}

shot() {
    sleep 2
    mkdir -p "$SHOTS"
    "$HERE/screenshot.sh" "$SHOTS/$1.png" > /dev/null || echo "note: no screenshot $1 (grim refused)" >&2
}

# --- QEMU's human monitor --------------------------------------------------------------------
monitor() { printf '%s\n' "$1" | socat - "unix:$STATE/monitor.sock"; }
# One command; its reply on stdout. HMP reports an error as text, so a reply naming one fails.
hmp() {
    local out
    out=$(monitor "$1") || fail "the QEMU monitor did not take '$1'"
    ! grep -q 'Error' <<< "$out" || fail "QEMU refused '$1': $out"
    printf '%s\n' "$out"
}
# QEMU's monitor ends every line with CRLF, so the line's end is found with the CR removed.
attached() { monitor 'info usb' | tr -d '\r' | grep -q "ID: $1\$"; }
detached() { ! attached "$1"; }

# plug SERIAL PORT: attaches a stick of serial SERIAL at PORT (4.1 is port 1 of a hub on 4).
plug() {
    local id
    PLUGS=$((PLUGS + 1))
    id=usbacc$PLUGS
    hmp "drive_add 0 if=none,id=$id-drive,format=raw,readonly=on,file=$STICK" | grep -q '^OK' ||
        fail "drive_add of $id did not answer OK"
    PLUGGED+=("$id")
    hmp "device_add usb-storage,id=$id,drive=$id-drive,serial=$1,port=$2" > /dev/null
    wait_until 20 attached "$id" || fail "$id is not attached 20 s after device_add"
    AT[$1]=$id
}
unplug_id() {
    local keep=() id
    hmp "device_del $1" > /dev/null
    wait_until 20 detached "$1" || fail "$1 is still attached 20 s after device_del"
    for id in "${PLUGGED[@]}"; do [[ $id == "$1" ]] || keep+=("$id"); done
    PLUGGED=("${keep[@]}")
}
unplug() { # unplug SERIAL
    [[ -n ${AT[$1]:-} ]] || fail "no stick $1 is plugged"
    unplug_id "${AT[$1]}"
    unset "AT[$1]"
}

# --- The daemon's view, as root ------------------------------------------------------------
device_line() { guest_ssh sudo usbguard list-devices | grep -F "serial \"$1\""; }
blocked() { device_line "$1" | grep -q '^[0-9]*: block '; }
allowed() { device_line "$1" | grep -q '^[0-9]*: allow '; }
device_id() { device_line "$1" | sed -n 's/^\([0-9]*\): .*/\1/p'; }
has_disk() { guest_ssh lsblk -dn -o SERIAL | grep -qx "$1"; }
rules() { guest_ssh sudo usbguard list-rules; }
# A polkit-agent-helper@ instance runs: the agent is asking for a password (lock-acceptance.sh).
helper_running() {
    local helpers
    helpers=$(guest_ssh systemctl list-units --no-legend --all --state=activating "'polkit-agent-helper@*'") &&
        [[ -n $helpers ]]
}
no_helper() { ! helper_running; }

# --- Calls of the session user, in transient units of its user manager ----------------------
user_unit() { printf 'usbguard-acc-%s.service' "$1"; }
user_out() { printf '/var/tmp/usbguard-acc-%s.out' "$1"; }
as_user_manager() { guest_ssh sudo systemctl --user --machine="$USER_NAME@.host" "$@"; }
# user_start NAME COMMAND: starts COMMAND as the session user; its output, then its exit
# status as a last line exit=N, go to user_out NAME.
user_start() {
    local cmd
    cmd=$(printf '%q' "$2 2>&1; echo exit=\$?")
    STARTED+=("$1")
    guest_ssh "sudo rm -f $(user_out "$1") && sudo systemd-run --quiet --user --machine=$USER_NAME@.host --collect" \
        "--unit=$(user_unit "$1") -p StandardOutput=file:$(user_out "$1") bash -c $cmd"
}
user_done() { guest_ssh grep -q '^exit=' "$(user_out "$1")"; }
user_result() { guest_ssh cat "$(user_out "$1")"; }
user_stop() { # stops the unit NAME if it is still loaded
    local state keep=() name
    state=$(as_user_manager show -p LoadState --value "$(user_unit "$1")") || return 1
    if [[ $state == loaded ]]; then as_user_manager stop "$(user_unit "$1")" || return 1; fi
    for name in "${STARTED[@]}"; do [[ $name == "$1" ]] || keep+=("$name"); done
    STARTED=("${keep[@]}")
}
# user_call NAME COMMAND SECONDS: runs COMMAND to its end and prints its output.
user_call() {
    user_start "$1" "$2"
    wait_until "$3" user_done "$1" || fail "$1 did not end in $3 s: $(user_result "$1")"
    user_result "$1"
}
# listDevices("block") from the session; the JSON reply on stdout.
list_blocked() {
    local out
    out=$(user_call list "busctl --json=short call $DEVICES listDevices s block" 30)
    [[ $out == *$'\n'exit=0 ]] || fail "listDevices failed: $out"
    printf '%s\n' "${out%exit=0}"
}
apply_call() { # apply_call NAME ID PERMANENT: starts applyDevicePolicy(ID, allow, PERMANENT)
    user_start "$1" "busctl --timeout=120 call $DEVICES applyDevicePolicy uub $2 0 $3"
}
# apply_with_password NAME ID PERMANENT: the call, the agent's prompt, the password, the reply.
apply_with_password() {
    apply_call "$1" "$2" "$3"
    wait_until 30 helper_running || fail "no polkit prompt 30 s after applyDevicePolicy: $(user_result "$1")"
    shot "$1-prompt"
    sleep 2 # the prompt takes the keys only once it is drawn
    type_keys "$USER_NAME" @enter
    wait_until 30 user_done "$1" || fail "no reply 30 s after the password"
    grep -qx 'exit=0' < <(user_result "$1") || fail "the call failed: $(user_result "$1")"
    evidence "reply: $(user_result "$1" | tr '\n' ' ')"
}

# --- The lock: athanor-lock's LockedHint (lock-acceptance.sh) ----
lock_state() {
    # shellcheck disable=SC2016 # expanded by the guest's shell
    guest_ssh "if [ \"\$(loginctl show-session $SESSION -p LockedHint --value)\" = yes ]; then echo locked; else echo unlocked; fi"
}
locked() { [[ $(lock_state) == locked ]]; }
unlocked() { [[ $(lock_state) == unlocked ]]; }

dbus_active() { [[ $(guest_ssh systemctl is-active usbguard-dbus.service) == active ]]; }

stage_image() {
    local versions rules
    versions=$(guest_ssh rpm -q --qf "'%{VERSION}-%{RELEASE}\n'" usbguard usbguard-dbus) || fail "rpm -q: $versions"
    [[ $(sort -u <<< "$versions" | wc -l) -eq 1 ]] || fail "usbguard and usbguard-dbus differ: $versions"
    evidence "usbguard and usbguard-dbus $(head -1 <<< "$versions")"
    guest_ssh test -L /etc/systemd/system/multi-user.target.wants/usbguard-dbus.service ||
        fail "no multi-user.target.wants link: the preset did not enable usbguard-dbus.service"
    guest_ssh test -L /etc/systemd/system/dbus-org.usbguard.service || fail "no dbus-org.usbguard.service alias"
    guest_ssh systemctl cat usbguard-dbus.service |
        grep -qx '# /usr/lib/systemd/system/usbguard-dbus.service.d/50-athanor-hardening.conf' ||
        fail "systemctl cat usbguard-dbus.service does not show the drop-in"
    guest_ssh systemctl cat usbguard.service |
        grep -qx '# /usr/lib/systemd/system/usbguard.service.d/50-athanor-start.conf' ||
        fail "systemctl cat usbguard.service does not show the drop-in"
    rules=$(guest_ssh sudo find /usr/share/polkit-1/rules.d /etc/polkit-1/rules.d -name "'*usbguard*'")
    [[ $rules == /usr/share/polkit-1/rules.d/20-athanor-usbguard.rules ]] || fail "the polkit rules naming usbguard: ${rules:-none}"
    pass "image"
}

stage_s6a() {
    local name out rc
    for name in ImplicitPolicyTarget InsertedDevicePolicy PresentDevicePolicy; do
        rc=0
        out=$(guest_ssh sudo usbguard get-parameter "$name" 2>&1) || rc=$?
        recorded "get-parameter $name: $out (exit $rc)"
    done
    rc=0
    out=$(guest_ssh sudo cmp /etc/usbguard/usbguard-daemon.conf /usr/share/athanor-system-config/usbguard-daemon.conf 2>&1) || rc=$?
    recorded "cmp of /etc/usbguard/usbguard-daemon.conf with Athanor's: exit $rc $out"
    recorded "$(guest_ssh sudo grep -n '^IPCAllowed' /etc/usbguard/usbguard-daemon.conf | tr '\n' ' ')"
    recorded "rules.conf: $(guest_ssh sudo wc -l /etc/usbguard/rules.conf)"
    dbus_active || fail "usbguard-dbus.service is not active after boot"
    guest_ssh systemctl show -p Requires --value usbguard-dbus.service | grep -qw usbguard.service ||
        fail "usbguard-dbus.service does not require usbguard.service"
    out=$(guest_ssh busctl introspect org.usbguard1 /org/usbguard1/Devices) || fail "busctl introspect: $out"
    for name in listDevices applyDevicePolicy; do
        grep -qw "$name" <<< "$out" || fail "org.usbguard.Devices1 lacks $name: $out"
    done
    guest_ssh sudo systemctl restart usbguard.service
    if wait_until 15 dbus_active; then
        recorded "usbguard-dbus.service is active 15 s after a restart of usbguard.service"
    else
        recorded "usbguard-dbus.service is $(guest_ssh systemctl is-active usbguard-dbus.service) 15 s after a restart of usbguard.service"
    fi
    pass "s6a"
}

stage_policy() {
    local line action any inactive active out pid=
    for line in "${POLICY[@]}"; do
        read -r action any inactive active <<< "$line"
        out=$(guest_ssh pkaction --verbose --action-id "$action") || fail "pkaction $action: $out"
        [[ $(awk '/implicit any:/ { print $3 }' <<< "$out") == "$any" &&
        $(awk '/implicit inactive:/ { print $3 }' <<< "$out") == "$inactive" &&
        $(awk '/implicit active:/ { print $3 }' <<< "$out") == "$active" ]] ||
            fail "$action differs from upstream's any $any, inactive $inactive, active $active: $out"
    done
    evidence "the seven actions of org.usbguard1.policy hold upstream's defaults"
    guest_ssh id -nG | grep -qw wheel || fail "$USER_NAME is not in wheel"
    [[ -n $SESSION ]] || fail "no session of $USER_NAME on seat0"
    action=org.usbguard.Devices1.applyDevicePolicy
    pid=$(scope_pid "$USER_NAME" "$SESSION") || fail "no process of $USER_NAME in session $SESSION"
    out=$(guest_ssh "sudo pkcheck --action-id $action --process $pid 2>&1; echo rc=\$?")
    [[ $out == *rc=2 ]] || fail "pkcheck for a process of the wheel user's session $SESSION: expected rc=2, got $out"
    # The later stages call from units of the user manager, which polkit places in the user's
    # Display, the graphical session once it exists: the same answer is expected there.
    pid=
    user_start hold 'exec sleep 600'
    for _ in $(seq 10); do
        pid=$(as_user_manager show -p MainPID --value "$(user_unit hold)")
        [[ $pid -gt 0 ]] && break
        sleep 1
    done
    [[ $pid -gt 0 ]] || fail "the holding unit did not start"
    out=$(guest_ssh "sudo pkcheck --action-id $action --process $pid 2>&1; echo rc=\$?")
    [[ $out == *rc=2 ]] || fail "pkcheck for a unit of the wheel user's manager: expected rc=2, got $out"
    user_stop hold
    # shellcheck disable=SC2016 # expanded by the guest's shell
    out=$(guest_ssh 'pkcheck --action-id '"$action"' --process $$ 2>&1; echo rc=$?')
    [[ $out == *rc=1 ]] || fail "pkcheck for an SSH login: expected rc=1, got $out"
    pass "policy: the active session of the wheel user is asked for a password, an SSH login not authorised"
}

stage_blocked() {
    local out
    [[ -f $STICK ]] || truncate -s 16M "$STICK"
    plug "$SERIAL" 3
    wait_until 20 blocked "$SERIAL" || fail "the stick is not listed blocked: $(device_line "$SERIAL")"
    ! has_disk "$SERIAL" || fail "the blocked stick has a block device"
    out=$(list_blocked)
    jq -e --arg s "serial \"$SERIAL\"" '[.data[0][] | select(.[1] | contains($s)) | .[1] |
        select(startswith("block ") and contains("with-interface") and contains("08:"))] | length == 1' \
        <<< "$out" > /dev/null || fail "listDevices(\"block\") does not list the stick blocked with class 08: $out"
    evidence "$(device_line "$SERIAL")"
    pass "blocked"
}

stage_once() {
    local before id
    before=$(rules)
    blocked "$SERIAL" || fail "the stick is not plugged and blocked: run blocked first"
    id=$(device_id "$SERIAL")
    apply_with_password once "$id" false
    wait_until 20 has_disk "$SERIAL" || fail "no block device 20 s after the allow"
    [[ $(rules) == "$before" ]] || fail "allow once wrote a rule: $(rules)"
    unplug "$SERIAL"
    plug "$SERIAL" 3
    wait_until 20 blocked "$SERIAL" || fail "after a replug the stick is not blocked: $(device_line "$SERIAL")"
    ! has_disk "$SERIAL" || fail "after a replug the stick has a block device"
    pass "once"
}

stage_always() {
    local after new id where n reject attr since
    blocked "$SERIAL" || fail "the stick is not plugged and blocked"
    id=$(device_id "$SERIAL")
    apply_with_password always "$id" true
    wait_until 20 has_disk "$SERIAL" || fail "no block device 20 s after the allow"
    after=$(rules)
    new=$(grep -F "serial \"$SERIAL\"" <<< "$after") || fail "no rule names the stick: $after"
    [[ $(wc -l <<< "$new") -eq 1 ]] || fail "more than one rule names the stick: $new"
    where=$(guest_ssh sudo grep -rlF "'serial \"$SERIAL\"'" /etc/usbguard) || fail "no file of /etc/usbguard holds the rule"
    recorded "the rule: $new"
    recorded "written to: $where"
    for attr in 'id ' "serial \"$SERIAL\"" 'name ' 'hash ' 'with-interface ' 'with-connect-type' 'parent-hash'; do
        [[ $new == *"$attr"* ]] || fail "the rule lacks $attr: $new"
    done
    [[ $new != *via-port* ]] || fail "the rule pins via-port: $new"
    n=$(grep -nF "serial \"$SERIAL\"" <<< "$after" | cut -d: -f1)
    reject=$(grep -n ': reject ' <<< "$after" | tail -1 | cut -d: -f1)
    [[ -z $reject || $reject -lt $n ]] || fail "the rule (line $n) precedes the baseline's last reject (line $reject): $after"
    unplug "$SERIAL"
    since=$(now_guest)
    plug "$SERIAL" 3
    wait_until 20 has_disk "$SERIAL" || fail "after a replug the stick has no block device: $(device_line "$SERIAL")"
    [[ -z $(journal_since "$since" 'polkit-agent-helper@*') ]] || fail "the replug started a polkit helper"
    unplug "$SERIAL"
    plug "$SERIAL" 4
    wait_until 20 has_disk "$SERIAL" || fail "on port 4 the stick has no block device: $(device_line "$SERIAL")"
    unplug "$SERIAL"
    plug "$SERIAL" 3
    wait_until 20 has_disk "$SERIAL" || fail "back on port 3 the stick has no block device: $(device_line "$SERIAL")"
    pass "always"
}

stage_noclass() {
    local rc=0 out
    out=$(guest_ssh sudo grep -rnE "'^[[:space:]]*allow.*08:\\*:\\*'" /etc/usbguard) || rc=$?
    case $rc in
    1) pass "noclass: no rule allows class 08 as a class" ;;
    0) fail "a rule allows class 08: $out" ;;
    *) fail "grep of /etc/usbguard failed: $out" ;;
    esac
}

stage_locked() {
    local id out helper=no
    [[ -n $SESSION ]] || fail "no graphical session"
    unlocked || fail "the session is locked before the stage"
    guest_ssh loginctl lock-session "$SESSION"
    wait_until 15 locked || fail "no lock 15 s after loginctl lock-session"
    sleep 5 # the locker's surfaces map
    [[ -f $STICK ]] || truncate -s 16M "$STICK"
    plug "$SERIAL_LOCKED" 4
    wait_until 20 blocked "$SERIAL_LOCKED" || fail "the stick plugged while locked is not blocked: $(device_line "$SERIAL_LOCKED")"
    ! has_disk "$SERIAL_LOCKED" || fail "the stick plugged while locked has a block device"
    id=$(device_id "$SERIAL_LOCKED")
    apply_call locked "$id" false
    sleep 30
    if helper_running; then helper=yes; fi
    shot locked-call
    recorded "a polkit prompt was open over the lock 30 s after the call: $helper (screenshot locked-call)"
    user_stop locked
    wait_until 20 no_helper || fail "a polkit prompt is still open after the call was stopped"
    ! has_disk "$SERIAL_LOCKED" || fail "the unanswered call allowed the stick"
    blocked "$SERIAL_LOCKED" || fail "the stick is not blocked after the unanswered call: $(device_line "$SERIAL_LOCKED")"
    # No prompt is open (checked above), so the password reaches the locker only.
    type_keys "$USER_NAME" @enter
    wait_until 15 unlocked || fail "still locked 15 s after the password"
    out=$(list_blocked)
    jq -e --arg s "serial \"$SERIAL_LOCKED\"" '[.data[0][] | select(.[1] | contains($s))] | length == 1' \
        <<< "$out" > /dev/null || fail "listDevices(\"block\") does not list the stick after the unlock: $out"
    pass "locked"
}

stage_ipc() {
    local id rc=0 out disk=no
    blocked "$SERIAL_LOCKED" || fail "the stick of the locked stage is not plugged and blocked"
    id=$(device_id "$SERIAL_LOCKED")
    out=$(guest_ssh usbguard allow-device "$id" 2>&1) || rc=$?
    sleep 3
    if has_disk "$SERIAL_LOCKED"; then disk=yes; fi
    recorded "usbguard allow-device $id as $USER_NAME over SSH: exit $rc $out; now $(device_line "$SERIAL_LOCKED"); block device: $disk"
    unplug "$SERIAL_LOCKED"
    pass "ipc"
}

inserted_policy_applies() { [[ $(guest_ssh sudo usbguard get-parameter InsertedDevicePolicy) == apply-policy ]]; }
inserted_policy_blocks() { [[ $(guest_ssh sudo usbguard get-parameter InsertedDevicePolicy) == block ]]; }
# add_input DEVICE SERIAL PORT: attaches a QEMU usb-kbd, usb-mouse or usb-hub; ADDED is its QEMU id.
add_input() {
    PLUGS=$((PLUGS + 1))
    ADDED=usbacc$PLUGS
    PLUGGED+=("$ADDED")
    hmp "device_add $1,id=$ADDED,serial=$2,port=$3" > /dev/null
    wait_until 20 attached "$ADDED" || fail "$ADDED is not attached 20 s after device_add"
}
stage_lockedinput() {
    local policy kbd hub serial
    [[ -n $SESSION ]] || fail "no graphical session"
    unlocked || fail "the session is locked before the stage"
    # Ports 3 and 4 are the free ones of the controller.
    for serial in "$SERIAL" "$SERIAL_LOCKED"; do
        if [[ -n ${AT[$serial]:-} ]]; then unplug "$serial"; fi
    done
    policy=$(guest_ssh sudo usbguard get-parameter InsertedDevicePolicy)
    [[ $policy == apply-policy ]] || fail "InsertedDevicePolicy of the unlocked session is $policy"
    add_input usb-kbd "${SERIAL}K1" 3
    kbd=$ADDED
    add_input usb-hub "${SERIAL}H1" 4
    hub=$ADDED
    for serial in "${SERIAL}K1" "${SERIAL}H1"; do
        wait_until 20 allowed "$serial" || fail "added unlocked, $serial is not allowed: $(device_line "$serial")"
    done
    unplug_id "$kbd"
    unplug_id "$hub"
    guest_ssh loginctl lock-session "$SESSION"
    wait_until 15 locked || fail "no lock 15 s after loginctl lock-session"
    wait_until 15 inserted_policy_blocks || fail "InsertedDevicePolicy is not block 15 s after the lock"
    add_input usb-kbd "${SERIAL}K2" 3
    kbd=$ADDED
    add_input usb-hub "${SERIAL}H2" 4
    hub=$ADDED
    for serial in "${SERIAL}K2" "${SERIAL}H2"; do
        wait_until 20 blocked "$serial" || fail "added while locked, $serial is not blocked: $(device_line "$serial")"
    done
    sleep 10
    for serial in "${SERIAL}K2" "${SERIAL}H2"; do
        blocked "$serial" || fail "$serial did not stay blocked: $(device_line "$serial")"
    done
    # Both ports are left free for the next stage.
    unplug_id "$kbd"
    unplug_id "$hub"
    type_keys "$USER_NAME" @enter
    wait_until 15 unlocked || fail "still locked 15 s after the password"
    pass "lockedinput"
}
# The daemon lists no device of serial SERIAL: the guest has seen it leave.
gone() {
    local list
    list=$(guest_ssh sudo usbguard list-devices) && ! grep -qF "serial \"$1\"" <<< "$list"
}
# comes_back SERIAL WHEN: allowed again, and still so once usbguard has applied its own policy.
comes_back() {
    wait_until 20 allowed "$1" || fail "$2, $1 is not allowed: $(device_line "$1")"
    sleep 5
    allowed "$1" || fail "$2, $1 did not stay allowed: $(device_line "$1")"
}
policy_service() { guest_ssh systemctl show -p MainPID --value athanor-usbguard-policy.service; }
stage_lockedreplug() {
    local hub kbd mouse empty other left before turn serial id service
    [[ -n $SESSION ]] || fail "no graphical session"
    unlocked || fail "the session is locked before the stage"
    for serial in "$SERIAL" "$SERIAL_LOCKED"; do
        if [[ -n ${AT[$serial]:-} ]]; then unplug "$serial"; fi
    done
    wait_until 15 inserted_policy_applies || fail "InsertedDevicePolicy of the unlocked session is not apply-policy"
    before=$(rules)
    service=$(policy_service)
    [[ $service -gt 0 ]] || fail "athanor-usbguard-policy.service does not run"
    add_input usb-hub "${SERIAL}H7" 4
    hub=$ADDED
    wait_until 20 allowed "${SERIAL}H7" || fail "added unlocked, the hub is not allowed: $(device_line "${SERIAL}H7")"
    add_input usb-kbd "${SERIAL}K7" 4.1
    kbd=$ADDED
    wait_until 20 allowed "${SERIAL}K7" || fail "added unlocked, the keyboard is not allowed: $(device_line "${SERIAL}K7")"
    add_input usb-mouse "${SERIAL}M7" 4.4
    mouse=$ADDED
    add_input usb-hub "${SERIAL}H8" 3
    empty=$ADDED
    for serial in "${SERIAL}M7" "${SERIAL}H8"; do
        wait_until 20 allowed "$serial" || fail "added unlocked, $serial is not allowed: $(device_line "$serial")"
    done
    # Allowed, then gone before the lock: not a keyboard the lock found connected.
    add_input usb-kbd "${SERIAL}K6" 4.2
    left=$ADDED
    wait_until 20 allowed "${SERIAL}K6" || fail "added unlocked, the second keyboard is not allowed: $(device_line "${SERIAL}K6")"
    sleep 5
    unplug_id "$left"
    wait_until 20 gone "${SERIAL}K6" || fail "unplugged, the second keyboard is still listed: $(device_line "${SERIAL}K6")"
    evidence "before the lock: $(device_line "${SERIAL}K7")"
    guest_ssh loginctl lock-session "$SESSION"
    wait_until 15 locked || fail "no lock 15 s after loginctl lock-session"
    wait_until 15 inserted_policy_blocks || fail "InsertedDevicePolicy is not block 15 s after the lock"
    sleep 10 # the service lists the keyboards after it sets block, in 5 s at most

    for turn in 1 2; do
        unplug_id "$kbd"
        wait_until 20 gone "${SERIAL}K7" || fail "unplugged, the keyboard is still listed: $(device_line "${SERIAL}K7")"
        add_input usb-kbd "${SERIAL}K7" 4.1
        kbd=$ADDED
        comes_back "${SERIAL}K7" "back while locked, time $turn"
    done
    for id in "$kbd" "$mouse" "$hub" "$empty"; do unplug_id "$id"; done
    for serial in "${SERIAL}K7" "${SERIAL}M7" "${SERIAL}H7" "${SERIAL}H8"; do
        wait_until 20 gone "$serial" || fail "unplugged, $serial is still listed: $(device_line "$serial")"
    done
    add_input usb-hub "${SERIAL}H7" 4
    hub=$ADDED
    comes_back "${SERIAL}H7" "back while locked"
    add_input usb-kbd "${SERIAL}K7" 4.1
    kbd=$ADDED
    comes_back "${SERIAL}K7" "back on its hub"
    evidence "after the hub: $(device_line "${SERIAL}K7")"
    add_input usb-kbd "${SERIAL}K6" 4.2
    left=$ADDED
    wait_until 20 blocked "${SERIAL}K6" || fail "unplugged before the lock, the keyboard is not blocked: $(device_line "${SERIAL}K6")"
    sleep 10
    blocked "${SERIAL}K6" || fail "unplugged before the lock, the keyboard did not stay blocked: $(device_line "${SERIAL}K6")"
    unplug_id "$left"
    wait_until 20 gone "${SERIAL}K6" || fail "unplugged, the second keyboard is still listed: $(device_line "${SERIAL}K6")"
    add_input usb-kbd "${SERIAL}K8" 4.2
    other=$ADDED
    wait_until 20 blocked "${SERIAL}K8" || fail "another keyboard on the hub is not blocked: $(device_line "${SERIAL}K8")"
    add_input usb-mouse "${SERIAL}M7" 4.4
    mouse=$ADDED
    add_input usb-hub "${SERIAL}H8" 3
    empty=$ADDED
    for serial in "${SERIAL}M7" "${SERIAL}H8"; do
        wait_until 20 blocked "$serial" || fail "back while locked, $serial is not blocked: $(device_line "$serial")"
    done
    id=$(device_id "${SERIAL}K7")
    guest_ssh sudo usbguard block-device "$id"
    sleep 10
    for serial in "${SERIAL}K7" "${SERIAL}K8" "${SERIAL}M7" "${SERIAL}H8"; do
        blocked "$serial" || fail "$serial did not stay blocked: $(device_line "$serial")"
    done
    for id in "$kbd" "$other"; do unplug_id "$id"; done
    wait_until 20 gone "${SERIAL}K7" || fail "unplugged, the keyboard is still listed: $(device_line "${SERIAL}K7")"
    add_input usb-kbd "${SERIAL}K7" 4.3
    kbd=$ADDED
    add_input usb-kbd "${SERIAL}K9" 4.1
    other=$ADDED
    for serial in "${SERIAL}K7" "${SERIAL}K9"; do
        wait_until 20 blocked "$serial" || fail "with another port or serial, $serial is not blocked: $(device_line "$serial")"
    done
    sleep 10
    for serial in "${SERIAL}K7" "${SERIAL}K9"; do
        blocked "$serial" || fail "with another port or serial, $serial did not stay blocked: $(device_line "$serial")"
    done
    for id in "$kbd" "$other"; do unplug_id "$id"; done
    wait_until 20 gone "${SERIAL}K7" || fail "unplugged, the keyboard is still listed: $(device_line "${SERIAL}K7")"
    add_input usb-mouse "${SERIAL}K7" 4.1
    other=$ADDED
    wait_until 20 blocked "${SERIAL}K7" || fail "a mouse with the keyboard's serial is not blocked: $(device_line "${SERIAL}K7")"
    sleep 10
    blocked "${SERIAL}K7" || fail "a mouse with the keyboard's serial did not stay blocked: $(device_line "${SERIAL}K7")"
    # The service still has its list: the devices above stayed blocked for what they are.
    unplug_id "$other"
    wait_until 20 gone "${SERIAL}K7" || fail "unplugged, the mouse is still listed: $(device_line "${SERIAL}K7")"
    add_input usb-kbd "${SERIAL}K7" 4.1
    kbd=$ADDED
    comes_back "${SERIAL}K7" "back on its own port"
    locked || fail "the session was unlocked during the stage"
    [[ $(rules) == "$before" ]] || fail "the rules changed: $(rules)"
    [[ $(policy_service) == "$service" ]] || fail "athanor-usbguard-policy.service restarted during the stage"

    # The ports are left free for the next stage.
    for id in "$kbd" "$mouse" "$hub" "$empty"; do unplug_id "$id"; done
    type_keys "$USER_NAME" @enter
    wait_until 15 unlocked || fail "still locked 15 s after the password"
    wait_until 15 inserted_policy_applies || fail "InsertedDevicePolicy is not apply-policy 15 s after the unlock"
    pass "lockedreplug"
}
daemon_pid() { guest_ssh systemctl show -p MainPID --value usbguard.service; }
# daemon_replaced OLD: another usbguard-daemon runs, and answers.
daemon_replaced() {
    local pid
    pid=$(daemon_pid) && [[ $pid != 0 && $pid != "$1" ]] && guest_ssh sudo usbguard list-devices > /dev/null
}
listed() { device_line "$1" > /dev/null; }
stage_daemoncrash() {
    local hub old new down id serial pid when state line wrong=()
    local -A want
    [[ -n $SESSION ]] || fail "no graphical session"
    unlocked || fail "the session is locked before the stage"
    for serial in "$SERIAL" "$SERIAL_LOCKED"; do
        if [[ -n ${AT[$serial]:-} ]]; then unplug "$serial"; fi
    done
    [[ -f $STICK ]] || truncate -s 16M "$STICK"
    # Ports 3 and 4 are the free ones of the controller: the keyboards share a hub.
    add_input usb-hub "${SERIAL}H3" 4
    hub=$ADDED
    wait_until 20 allowed "${SERIAL}H3" || fail "added unlocked, the hub is not allowed: $(device_line "${SERIAL}H3")"
    add_input usb-kbd "${SERIAL}K3" 4.1
    old=$ADDED
    wait_until 20 allowed "${SERIAL}K3" || fail "added unlocked, the keyboard is not allowed: $(device_line "${SERIAL}K3")"
    # As "Allow once" does: this connection only, by no rule.
    plug "$SERIAL" 4.4
    wait_until 20 blocked "$SERIAL" || fail "the stick is not blocked: $(device_line "$SERIAL")"
    guest_ssh sudo usbguard allow-device "$(device_id "$SERIAL")"
    wait_until 20 has_disk "$SERIAL" || fail "no block device 20 s after the allow"
    guest_ssh loginctl lock-session "$SESSION"
    wait_until 15 locked || fail "no lock 15 s after loginctl lock-session"
    wait_until 15 inserted_policy_blocks || fail "InsertedDevicePolicy is not block 15 s after the lock"
    add_input usb-kbd "${SERIAL}K4" 4.2
    new=$ADDED
    plug "$SERIAL_LOCKED" 3
    for serial in "${SERIAL}K4" "$SERIAL_LOCKED"; do
        wait_until 20 blocked "$serial" || fail "added while locked, $serial is not blocked: $(device_line "$serial")"
    done
    want=(["${SERIAL}H3"]=allow ["${SERIAL}K3"]=allow ["${SERIAL}K4"]=block ["$SERIAL_LOCKED"]=block ["$SERIAL"]=allow)

    for when in killed stopped; do
        pid=$(daemon_pid) || fail "cannot read the PID of usbguard-daemon"
        if [[ $when == killed ]]; then
            # SIGKILL restarts the unit as a crash does (Restart=on-failure) and leaves no core
            # dump for the health stage to find.
            guest_ssh sudo systemctl kill --kill-whom=main --signal=SIGKILL usbguard.service
        else
            guest_ssh sudo systemctl stop usbguard.service
            add_input usb-kbd "${SERIAL}K5" 4.3
            down=$ADDED
            want["${SERIAL}K5"]=block
            # usbguard-dbus requires the daemon, and stopped with it.
            guest_ssh sudo systemctl start usbguard.service usbguard-dbus.service
        fi
        wait_until 30 daemon_replaced "$pid" || fail "$when, usbguard-daemon is not back after 30 s"
        for serial in "${!want[@]}"; do
            wait_until 20 listed "$serial" || fail "$when, usbguard-daemon does not list $serial"
        done
        wait_until 15 inserted_policy_blocks || fail "$when, InsertedDevicePolicy is not block after 15 s"
        sleep 5
        for serial in "${!want[@]}"; do
            line=$(device_line "$serial") || fail "$when, usbguard-daemon no longer lists $serial"
            state=${line#*: }
            state=${state%% *}
            recorded "$when, $serial: $state, expected ${want[$serial]}"
            [[ $state == "${want[$serial]}" ]] || wrong+=("$when $serial $state")
        done
        has_disk "$SERIAL" || wrong+=("$when $SERIAL has no block device")
        ! has_disk "$SERIAL_LOCKED" || wrong+=("$when $SERIAL_LOCKED has a block device")
        wait_until 20 guest_ssh systemctl -q is-active usbguard-dbus.service ||
            fail "$when, usbguard-dbus is not active 20 s after the daemon"
        locked || fail "$when, the session is no longer locked"
    done

    # The ports are left free for the next stage, and the session unlocked.
    unplug "$SERIAL_LOCKED"
    unplug "$SERIAL"
    for id in "$old" "$new" "$down" "$hub"; do unplug_id "$id"; done
    type_keys "$USER_NAME" @enter
    wait_until 15 unlocked || fail "still locked 15 s after the password"
    add_input usb-kbd "${SERIAL}K6" 3
    wait_until 20 allowed "${SERIAL}K6" || fail "added after the unlock, the keyboard is not allowed: $(device_line "${SERIAL}K6")"
    unplug_id "$ADDED"
    ((${#wrong[@]} == 0)) || fail "devices changed state with the daemon's restart: ${wrong[*]}"
    pass "daemoncrash"
}

# Every USB controller leaves its driver and comes back, as one of a dock does.
controllers_again() {
    guest_ssh sudo bash -s << 'GUEST'
set -euo pipefail
cd /sys/bus/pci/drivers/xhci_hcd
found=(0000:*)
[[ -e ${found[0]} ]]
for controller in "${found[@]}"; do
    echo "$controller" > unbind
    echo "$controller" > bind
done
GUEST
}
# authorized SERIAL: what the kernel holds for that device, without asking the daemon.
authorized() {
    local file
    file=$(guest_ssh "grep -lx '$1' /sys/bus/usb/devices/*/serial") && guest_ssh cat "${file%/serial}/authorized"
}
present() { authorized "$1" > /dev/null; }
stage_controller() {
    local serial state
    [[ -n $SESSION ]] || fail "no graphical session"
    unlocked || fail "the session is locked before the stage"
    for serial in "$SERIAL" "$SERIAL_LOCKED"; do
        if [[ -n ${AT[$serial]:-} ]]; then unplug "$serial"; fi
    done
    [[ -f $STICK ]] || truncate -s 16M "$STICK"
    plug "$SERIAL_LOCKED" 3
    wait_until 20 blocked "$SERIAL_LOCKED" || fail "the stick is not blocked: $(device_line "$SERIAL_LOCKED")"
    guest_ssh sudo systemctl stop usbguard.service
    controllers_again || fail "the USB controllers did not come back"
    wait_until 20 present "$SERIAL_LOCKED" || fail "the stick is not back 20 s after its controller"
    sleep 5
    state=$(authorized "$SERIAL_LOCKED")
    recorded "with the daemon stopped, the stick is authorized=$state"
    guest_ssh sudo systemctl start usbguard.service usbguard-dbus.service
    wait_until 30 listed "$SERIAL_LOCKED" || fail "usbguard-daemon does not list the stick"
    sleep 5
    recorded "after the start: $(device_line "$SERIAL_LOCKED")"
    [[ $state == 0 ]] || fail "with the daemon stopped, the kernel authorised the stick"
    blocked "$SERIAL_LOCKED" || fail "after the start the stick is not blocked"
    ! has_disk "$SERIAL_LOCKED" || fail "after the start the stick has a block device"
    unplug "$SERIAL_LOCKED"
    # The devices the guest had are decided by the rules again, for the next stages.
    controllers_again || fail "the USB controllers did not come back for the next stage"
    pass "controller"
}
stage_hub() {
    local hub line disk=no
    if [[ -n ${AT[$SERIAL]:-} ]]; then unplug "$SERIAL"; fi
    PLUGS=$((PLUGS + 1))
    hub=usbacc$PLUGS
    PLUGGED+=("$hub")
    hmp "device_add usb-hub,id=$hub,port=4" > /dev/null
    wait_until 20 attached "$hub" || fail "the hub is not attached 20 s after device_add"
    sleep 5
    line=$(guest_ssh sudo usbguard list-devices | grep -F 'name "QEMU USB Hub"') || fail "the daemon does not list the hub"
    recorded "the hub: $line"
    if [[ $line == *": block "* ]]; then
        guest_ssh sudo usbguard allow-device "${line%%:*}"
        recorded "the hub allowed for this run, without a rule"
    fi
    plug "$SERIAL" 4.1
    sleep 10
    if has_disk "$SERIAL"; then disk=yes; fi
    recorded "the stick behind the hub: $(device_line "$SERIAL"); block device: $disk"
    unplug "$SERIAL"
    unplug_id "$hub"
    plug "$SERIAL" 3
    wait_until 20 has_disk "$SERIAL" || fail "back on port 3 the stick has no block device"
    pass "hub"
}

stage_exposure() {
    local out pid status
    local measured
    out=$(guest_ssh systemd-analyze security --no-pager usbguard-dbus.service) || fail "systemd-analyze security: $out"
    measured=$(tail -1 <<< "$out" | sed -n 's/.*: \([0-9][0-9.]*\) .*/\1/p')
    [[ -n $measured ]] || fail "no exposure in systemd-analyze's last line: $(tail -1 <<< "$out")"
    echo "MEASURED  exposure of usbguard-dbus.service with the drop-in: $measured (the ceiling to record is $measured + 0.3)"
    guest_ssh systemd-analyze security --no-pager --threshold="$EXPOSURE_TARGET" usbguard-dbus.service > /dev/null ||
        fail "the exposure $measured is above the 2.0 target: report it before the pull request merges"
    pid=$(guest_ssh systemctl show -p MainPID --value usbguard-dbus.service)
    [[ $pid -gt 0 ]] || fail "usbguard-dbus.service has no main process"
    status=$(guest_ssh sudo cat "/proc/$pid/status")
    grep -qx $'CapBnd:\t0000000000000000' <<< "$status" || fail "CapBnd is not zero: $(grep CapBnd <<< "$status")"
    grep -qx $'NoNewPrivs:\t1' <<< "$status" || fail "NoNewPrivs is not 1: $(grep NoNewPrivs <<< "$status")"
    pass "exposure"
}

stage_health() {
    local rc=0 out failed dumps
    out=$(guest_ssh sudo ausearch -m avc -ts boot 2>&1) || rc=$?
    if ((rc == 0)); then
        ! grep -qiE 'usbguard|ATH1650' <<< "$out" || fail "SELinux denials: $(grep -iE 'usbguard|ATH1650' <<< "$out")"
    elif [[ $out != *'<no matches>'* ]]; then
        fail "ausearch failed: $out"
    fi
    failed=$(guest_ssh systemctl --failed --no-legend --plain) || fail "systemctl --failed"
    [[ -z $failed ]] || fail "failed units: $failed"
    dumps=$(guest_ssh sudo journalctl -b -q -o cat MESSAGE_ID=fc2e22bc6ee647b6b90729ab34a250b1) || fail "cannot read the journal's core dumps"
    [[ -z $dumps ]] || fail "core dumps since boot: $dumps"
    pass "health"
}

# Not lib.sh's reboot_guest, which opens the registry tunnel this stage has no use for.
stage_reboot() {
    local boot now='' hub keyboard id
    allowed "$SERIAL" || fail "the stick is not plugged and allowed: run always first"
    add_input usb-hub "${SERIAL}H4" 4
    hub=$ADDED
    wait_until 20 allowed "${SERIAL}H4" || fail "the hub is not allowed: $(device_line "${SERIAL}H4")"
    add_input usb-kbd "${SERIAL}K7" 4.1
    keyboard=$ADDED
    plug "$SERIAL_LOCKED" 4.2
    wait_until 20 blocked "$SERIAL_LOCKED" || fail "the stick no rule allows is not blocked: $(device_line "$SERIAL_LOCKED")"
    boot=$(boot_id)
    guest_ssh sudo systemd-run --quiet --on-active=2 systemctl reboot
    for _ in $(seq 300); do
        sleep 2
        if now=$(guest_ssh -q cat /proc/sys/kernel/random/boot_id) && [[ $now != "$boot" ]]; then break; fi
    done
    [[ -n $now && $now != "$boot" ]] || fail "the guest did not come back from the reboot in 10 minutes"
    STARTED=()
    SESSION=
    wait_until 60 has_disk "$SERIAL" || fail "after the reboot the stick has no block device: $(device_line "$SERIAL")"
    for id in "${SERIAL}H4" "${SERIAL}K7"; do
        wait_until 20 allowed "$id" || fail "after the reboot $id is not allowed: $(device_line "$id")"
    done
    wait_until 20 blocked "$SERIAL_LOCKED" ||
        fail "after the reboot the stick no rule allows is not blocked: $(device_line "$SERIAL_LOCKED")"
    ! has_disk "$SERIAL_LOCKED" || fail "after the reboot the stick no rule allows has a block device"
    unplug "$SERIAL_LOCKED"
    unplug_id "$keyboard"
    unplug_id "$hub"
    # Nobody is signed in: what is plugged now is blocked, a permanent rule or not (LP4).
    unplug "$SERIAL"
    plug "$SERIAL" 3
    wait_until 20 blocked "$SERIAL" || fail "plugged at the greeter, the stick is not blocked: $(device_line "$SERIAL")"
    ! has_disk "$SERIAL" || fail "blocked at the greeter, the stick has a block device"
    pass "reboot: allowed after a reboot, unasked, and blocked when plugged at the greeter"
}

# The greeter's probes, as default-session-acceptance.sh puts them in the guest.
push_probes() {
    local file
    PROBES_PUSHED=1
    guest_ssh "sudo install -d -m 0755 $PROBE_DIR"
    for file in keyboard_type.py greeter_probe.py; do
        guest_ssh "sudo tee $PROBE_DIR/$file > /dev/null" < "$HERE/$file"
    done
}
# seat_session USER: the user's session on seat0, the greeter's; empty with none. Not loginctl's
# Display: with no graphical session logind elects an SSH login of the user as Display
# (logind-user.c, elect_display_filter), and every guest_ssh is one.
# Only the active one: during a logout and a new sign-in the closing session is listed too. A
# session that went between the two reads is gone once logind removed its state file; any other
# failed read fails the run, since it must not read as "not signed in". The stages run in a
# list, where set -e does not apply: every caller ends on a failure with `|| exit 1`.
seat_session() {
    local list ids
    list=$(guest_ssh loginctl list-sessions --no-legend) || die "FAIL  cannot list the guest's sessions"
    ids=$(awk -v u="$1" '$3 == u && $4 == "seat0" { print $1 }' <<< "$list")
    if [[ -z $ids ]]; then return 0; fi
    guest_ssh "for id in ${ids//$'\n'/ }; do
        if ! state=\$(loginctl show-session \$id -p State --value); then
            [ ! -e /run/systemd/sessions/\$id ] || exit 1
        elif [ \"\$state\" = active ]; then echo \$id; exit 0; fi
    done" || die "FAIL  cannot read the state of $1's seat0 sessions $ids"
}
user_session() { seat_session "$USER_NAME"; }
user_signed_in() {
    local s
    s=$(user_session) || exit 1
    [[ -n $s ]]
}
# scope_pid USER SESSION: a process of USER in the scope of SESSION.
scope_pid() {
    # shellcheck disable=SC2016 # expanded by the guest's shell
    guest_ssh 'uid=$(id -u '"$1"'); for p in $(cat /sys/fs/cgroup/user.slice/user-$uid.slice/session-'"$2"'.scope/cgroup.procs); do [ "$(stat -c %u /proc/$p)" = "$uid" ] && { echo "$p"; exit 0; }; done; exit 1'
}
# Signs the VM's user in through the greeter's card, with the dev VM's password, the user's name.
sign_in_user() {
    local card
    push_probes
    wait_until 60 greeter_up || die "FAIL  no greeter to sign $USER_NAME in at within 60 s"
    card=$(guest_ssh getent passwd "$USER_NAME" | cut -d: -f5 | cut -d, -f1)
    greeter_probe open-card "${card:-$USER_NAME}" || die "FAIL  no card of ${card:-$USER_NAME} at the greeter"
    type_keys "$USER_NAME" @enter
    wait_until 60 user_signed_in || die "FAIL  no graphical session of $USER_NAME 60 s after the password at the greeter"
    sleep 15 # the session's polkit agent registers after the compositor starts
}
# Sal joins greetd's accessibility bus once org.a11y.Status IsEnabled is true there, so each probe
# sets it first (a11y-bus.sh): a restarted greeter starts with it off.
greeter_probe() { a11y_on greetd && guest_ssh "sudo python3 $PROBE_DIR/greeter_probe.py $(printf '%q ' "$@")"; }
greeter_up() { greeter_probe tree > /dev/null; }
other_display() { seat_session "$OTHER"; }
other_signed_in() {
    local s
    s=$(other_display) || exit 1
    [[ -n $s ]]
}
other_user_down() { ! guest_ssh systemctl is-active --quiet "user@$OTHER_UID.service"; }
other_manager() { guest_ssh sudo systemctl --user --machine="$OTHER@.host" "$@"; }
# other_call NAME COMMAND: runs COMMAND to its end in her user manager, so in her active session
# for polkit, and prints its output, then exit=N.
other_call() {
    local out=/var/tmp/usbguard-acc-other-$1.out cmd
    cmd=$(printf '%q' "$2 2>&1; echo exit=\$?")
    guest_ssh "sudo rm -f $out && sudo systemd-run --quiet --user --machine=$OTHER@.host --collect" \
        "--unit=usbguard-acc-other-$1 -p StandardOutput=file:$out bash -c $cmd"
    wait_until 40 guest_ssh grep -q '^exit=' "$out" || fail "$OTHER's $1 call did not end in 40 s"
    guest_ssh cat "$out"
}
# Ends every session of the account, then removes it.
remove_other_account() {
    if [[ -n $(guest_ssh loginctl list-users --no-legend | awk -v u="$OTHER" '$2 == u') ]]; then
        guest_ssh sudo loginctl terminate-user "$OTHER" || return 1
    fi
    wait_until 60 other_user_down || { echo "FAIL  $OTHER's user manager still runs 60 s after terminate-user" >&2; return 1; }
    guest_ssh "if getent passwd $OTHER > /dev/null; then sudo userdel -r $OTHER; fi" || return 1
    OTHER_CREATED=
}

stage_other() {
    local display out file before pid='' now
    now=$(user_session) || exit 1
    [[ -z $now ]] ||
        fail "$USER_NAME is signed in: this stage wants the greeter with nobody signed in (run it after reboot)"
    ! guest_ssh getent passwd "$OTHER" > /dev/null || fail "$OTHER exists: remove her (userdel -r $OTHER) first"
    push_probes
    OTHER_CREATED=1
    guest_ssh "sudo useradd -m -u $OTHER_UID -c $OTHER_FULL -s /bin/bash $OTHER"
    guest_ssh "echo $OTHER:$OTHER | sudo chpasswd"
    if guest_ssh id -nG "$OTHER" | grep -qw wheel; then fail "$OTHER is in wheel"; fi
    guest_ssh sudo systemctl restart greetd
    wait_until 60 greeter_up || fail "no greeter 60 s after restarting greetd"
    greeter_probe open-card "$OTHER_FULL" || fail "no card of $OTHER_FULL to open"
    type_keys "$OTHER" @enter
    wait_until 60 other_signed_in || fail "no graphical session of $OTHER 60 s after the password"
    display=$(other_display) || exit 1
    [[ $(guest_ssh loginctl show-session "$display" -p Active --value) == yes ]] || fail "the session of $OTHER is not active"
    pid=$(scope_pid "$OTHER" "$display") || fail "no process of $OTHER in session $display"
    out=$(guest_ssh "sudo pkcheck --action-id org.usbguard.Devices1.applyDevicePolicy --process $pid 2>&1; echo rc=\$?")
    [[ $out == *rc=2 ]] || fail "pkcheck for a process of $OTHER's session $display: expected rc=2, got $out"
    evidence "pkcheck of applyDevicePolicy for a process of $OTHER's active session (not in wheel): $out"
    # Her calls below run in units of her user manager, which polkit places in her Display, the
    # graphical session: the same answer is expected there.
    pid=
    guest_ssh sudo systemd-run --quiet --user --machine="$OTHER@.host" --collect --unit=usbguard-acc-other sleep 600
    for _ in $(seq 10); do
        pid=$(other_manager show -p MainPID --value usbguard-acc-other.service)
        [[ $pid -gt 0 ]] && break
        sleep 1
    done
    [[ $pid -gt 0 ]] || fail "the holding unit of $OTHER did not start"
    out=$(guest_ssh "sudo pkcheck --action-id org.usbguard.Devices1.applyDevicePolicy --process $pid 2>&1; echo rc=\$?")
    [[ $out == *rc=2 ]] || fail "pkcheck for a unit of $OTHER's manager: expected rc=2, got $out"
    other_manager stop usbguard-acc-other.service
    # The bus policy file usbguard-dbus installs, which lets her reach the service at all.
    file=$(guest_ssh rpm -ql usbguard-dbus | grep '/dbus-1/system\.d/.*\.conf$') || fail "usbguard-dbus installs no bus policy file"
    recorded "$file:"
    guest_ssh cat "$file" | sed "s/^/RECORDED  $STAGE:   /"
    out=$(other_call list "busctl --json=short call $DEVICES listDevices s match")
    [[ $out == *$'\n'exit=0 ]] || fail "listDevices(\"match\") as $OTHER was refused: $out"
    evidence "listDevices(\"match\") as $OTHER answers: ${out%%$'\n'*}"
    before=$(rules)
    out=$(other_call append "busctl --allow-interactive-authorization=no call org.usbguard1 /org/usbguard1/Policy org.usbguard.Policy1 appendRule sub 'block serial \"${SERIAL}-other\"' 0 false")
    [[ $out != *$'\n'exit=0 ]] || fail "appendRule as $OTHER succeeded without an administrator: $out"
    [[ $(rules) == "$before" ]] || fail "appendRule as $OTHER added a rule: $(rules)"
    evidence "appendRule as $OTHER is refused without an administrator: $(tr '\n' ' ' <<< "$out")"
    remove_other_account || fail "$OTHER could not be removed"
    wait_until 60 greeter_up || fail "no greeter 60 s after $OTHER's session ended"
    pass "other: a non-wheel account's session lists devices, may ask for applyDevicePolicy and needs an administrator to append a rule"
}

# The lock, every device the run plugged, every unit it started, every rule naming its sticks.
# Each step runs; a failed one is reported and makes the run fail.
cleanup() {
    local rc=0 id name
    # A stage that failed half-way may have left the daemon stopped, and the rules are read from it.
    guest_ssh sudo systemctl start usbguard.service usbguard-dbus.service || rc=1
    if [[ -n ${SESSION:-} && -z $WAS_LOCKED ]] && ! unlocked; then
        if ! guest_ssh loginctl unlock-session "$SESSION" || ! wait_until 15 unlocked; then
            echo "FAIL  cleanup: the session is not unlocked" >&2
            rc=1
        fi
    fi
    for id in "${PLUGGED[@]}"; do
        if attached "$id"; then monitor "device_del $id" > /dev/null || rc=1; fi
    done
    for name in "${STARTED[@]}"; do user_stop "$name" || rc=1; done
    for id in $(guest_ssh sudo usbguard list-rules | sed -n "/serial \"$SERIAL/s/^\([0-9]*\): .*/\1/p"); do
        guest_ssh sudo usbguard remove-rule "$id" || rc=1
    done
    if guest_ssh sudo usbguard list-rules | grep -qF "serial \"$SERIAL"; then
        echo "FAIL  cleanup: a rule naming the stick is left" >&2
        rc=1
    fi
    guest_ssh sudo rm -f '/var/tmp/usbguard-acc-*.out' || rc=1
    if [[ -n $OTHER_CREATED ]]; then remove_other_account || rc=1; fi
    if [[ -n $PROBES_PUSHED ]]; then
        guest_ssh sudo rm -f "$PROBE_DIR/greeter_probe.py" "$PROBE_DIR/keyboard_type.py" || rc=1
    fi
    a11y_restore greetd || {
        echo "FAIL  cleanup: the accessibility bus of the greeter is not back" >&2
        rc=1
    }
    rm -f "$STICK"
    ((rc == 0)) || echo "FAIL  cleanup: the guest may hold a device, unit or rule of this run" >&2
    return $rc
}
# The trap's own status is ignored by bash: exit with the run's, or with 1 when only the
# cleanup failed.
on_exit() {
    local status=$?
    if ! cleanup && ((status == 0)); then status=1; fi
    exit "$status"
}

guest_ssh true || die "no SSH to the dev VM: start it (start.sh)"
USER_NAME=$(guest_ssh id -un)
if (($#)); then STAGES=("$@"); fi
trap on_exit EXIT
SESSION=$(user_session) || exit 1
if [[ ${STAGES[*]} != other && -z $SESSION ]]; then
    sign_in_user
    SESSION=$(user_session) || exit 1
fi
if [[ -n $SESSION ]] && unlocked; then WAS_LOCKED=; fi
for STAGE in "${STAGES[@]}"; do
    "stage_$STAGE"
done
