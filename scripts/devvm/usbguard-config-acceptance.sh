#!/usr/bin/env bash
# usbguard-config-acceptance.sh [stage...]
# Criteria 9 to 14 of #1948 on the dev VM: Athanor's usbguard-daemon.conf and rules.conf in
# force. `before` runs on the published image; the others on an image built from the branch
# (local-image.sh --push-to-vm forge/specs/athanor-system-config), which reboots the guest to the
# greeter. QEMU devices are attached through the monitor with a serial of their own and removed
# with device_del; the dev VM's password is the user's name. Stages run in the order given; with
# no argument, the stages of the branch's image. Prints PASS, EVIDENCE and RECORDED lines and
# exits non-zero on the first FAIL; RECORDED lines are results the criteria keep without gating.
# The exit trap removes every device and account the run added. Screenshots go to
# .scratch/usbguard-config-acceptance/.
#
#   before    9, recorded, on the published image: the daemon's IPC and policy lines and rules
#   edit      13: appends a comment line to /etc/usbguard/usbguard-daemon.conf, before the switch
#   upgrade   13, recorded, after the switch: whether each file equals Athanor's, and whether the
#             edit is still there
#   inforce   10: before any sign-in, both files equal Athanor's, their SELinux labels are the
#             policy's, the daemon applies InsertedDevicePolicy=block and ImplicitPolicyTarget=block,
#             lists the hub rule twice first, then the baseline in order, and logged no permission error;
#             stopped, it leaves every controller blocking new devices (#1955); it is started again
#   hotplug   11: at the greeter a usb-kbd and a usb-hub are blocked; signed in as the wheel user,
#             InsertedDevicePolicy turns apply-policy and a second usb-kbd and usb-hub are allowed
#   nonwheel  12: InsertedDevicePolicy is block at the greeter and turns apply-policy once a
#             non-wheel account has signed in (#1649); a usb-kbd added then is allowed
#   permanent S6 (d) of doc_disks.md: at the greeter, a permanent decision on a usb-kbd and on a
#             usb-hub is refused and changes neither the device nor a rule file; one for this
#             connection only is taken
#   health    14: no SELinux denial naming usbguard, no failed unit
#
# Run 1, the unedited machine (the guest on the published image, nobody signed in):
#   usbguard-config-acceptance.sh before
#   local-image.sh --push-to-vm forge/specs/athanor-system-config
#   usbguard-config-acceptance.sh upgrade inforce hotplug nonwheel permanent health
# Run 2, the edited machine: reset.sh, start.sh and upgrade.sh, then
#   usbguard-config-acceptance.sh edit
#   local-image.sh --push-to-vm forge/specs/athanor-system-config
#   usbguard-config-acceptance.sh upgrade
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
# die, guest_ssh, STATE.
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"
# shellcheck source-path=SCRIPTDIR
source "$HERE/a11y-bus.sh"

SOURCES=$ROOT/forge/specs/athanor-system-config/SOURCES/etc/usbguard
FILES=(usbguard-daemon.conf rules.conf)
# rules.conf's rule, there twice, `allow with-interface equals { 09:*:* }`, as `usbguard list-rules`
# prints it: the daemon writes a one-value `equals` set in its short form (dev VM, 2026-12-13).
HUB_RULE='allow with-interface 09:*:*'
EDIT_MARK='# edited by usbguard-config-acceptance.sh'
SHOTS=$ROOT/.scratch/usbguard-config-acceptance
PROBE_DIR=/run/greeter-acceptance
OTHER=uma
OTHER_UID=1007
OTHER_FULL=Uma
STAGES=(upgrade inforce hotplug nonwheel permanent health)
STAGE=
PLUGGED=()
PLUGS=0
OTHER_CREATED=
PROBES_PUSHED=

fail() { die "FAIL  $STAGE: $*"; }
pass() { echo "PASS  $STAGE"; }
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

# --- QEMU's human monitor ----------------------------------------------------------------------
monitor() { printf '%s\n' "$1" | socat - "unix:$STATE/monitor.sock"; }
hmp() { # one command; a reply naming an error fails
    local out
    out=$(monitor "$1") || fail "the QEMU monitor did not take '$1'"
    ! grep -q 'Error' <<< "$out" || fail "QEMU refused '$1': $out"
}
# QEMU's monitor ends every line with CRLF, so the line's end is found with the CR removed.
attached() { monitor 'info usb' | tr -d '\r' | grep -q "ID: $1\$"; }
detached() { ! attached "$1"; }
plug() { # plug DEVICE SERIAL PORT: a QEMU usb-kbd or usb-hub
    local id
    PLUGS=$((PLUGS + 1))
    id=usbcfg$PLUGS
    PLUGGED+=("$id")
    hmp "device_add $1,id=$id,serial=$2,port=$3"
    wait_until 20 attached "$id" || fail "$id is not attached 20 s after device_add"
}
unplug_all() {
    local id
    for id in "${PLUGGED[@]}"; do
        hmp "device_del $id"
        wait_until 20 detached "$id" || fail "$id is still attached 20 s after device_del"
    done
    PLUGGED=()
}

# --- The daemon, as root -----------------------------------------------------------------------
parameter() { guest_ssh sudo usbguard get-parameter "$1"; }
applying() { [[ $(parameter InsertedDevicePolicy) == apply-policy ]]; }
blocking() { [[ $(parameter InsertedDevicePolicy) == block ]]; }
device_line() { guest_ssh sudo usbguard list-devices | grep -F "serial \"$1\""; }
target_is() { device_line "$1" | grep -q "^[0-9]*: $2 "; }
# Whether /etc/usbguard/NAME equals Athanor's source.
same() { guest_ssh "sudo cmp -s - /etc/usbguard/$1" < "$SOURCES/$1"; }

# --- Sign-ins at the greeter, as default-session-acceptance.sh makes them ----------------------
push_probes() {
    local file
    guest_ssh "sudo install -d -m 0755 $PROBE_DIR"
    for file in keyboard_type.py greeter_probe.py; do
        guest_ssh "sudo tee $PROBE_DIR/$file > /dev/null" < "$HERE/$file"
    done
    PROBES_PUSHED=1
}
# Sal joins greetd's accessibility bus once org.a11y.Status IsEnabled is true there, so each probe
# sets it first (a11y-bus.sh): a restarted greeter starts with it off.
probe() { a11y_on greetd && guest_ssh "sudo python3 $PROBE_DIR/greeter_probe.py $(printf '%q ' "$@")"; }
type_keys() { guest_ssh "sudo python3 - $(printf '%q ' "$@")" < "$HERE/keyboard_type.py"; }
greeter_up() { probe tree > /dev/null; }
display_of() { guest_ssh loginctl show-user "$1" -p Display --value; }
signed_in() { [[ -n $(display_of "$1") ]]; }
# No session of seat0 but the greeter's, which runs as greetd.
nobody_signed_in() {
    local sessions
    sessions=$(guest_ssh loginctl list-sessions --no-legend) || return 1
    [[ -z $(awk '$4 == "seat0" && $3 != "greetd"' <<< "$sessions") ]]
}
shot() { # the greeter, as greetd's user
    sleep 2
    mkdir -p "$SHOTS"
    # shellcheck disable=SC2016 # expanded by the guest's shell
    guest_ssh 'sudo -u greetd env XDG_RUNTIME_DIR=/run/user/$(id -u greetd) WAYLAND_DISPLAY=wayland-1 grim -' \
        > "$SHOTS/$1.png" || echo "note: no screenshot $1 (grim refused)" >&2
}
sign_in() { # sign_in USER CARD
    [[ -n $PROBES_PUSHED ]] || push_probes
    wait_until 60 greeter_up || fail "no greeter"
    probe open-card "$2" || fail "no card of $2 to open"
    type_keys "$1" @enter
    wait_until 60 signed_in "$1" || fail "no graphical session of $1 60 s after the password"
}
# sign_out USER: ends USER's seat0 sessions only. terminate-user would also end the SSH login
# that runs it, since on the development VM the wheel user is the SSH user.
sign_out() {
    local sessions s ids
    sessions=$(guest_ssh loginctl list-sessions --no-legend) || fail "cannot list the guest's sessions"
    mapfile -t ids < <(awk -v u="$1" '$3 == u && $4 == "seat0" { print $1 }' <<< "$sessions")
    for s in "${ids[@]}"; do
        guest_ssh sudo loginctl terminate-session "$s" || fail "cannot end session $s of $1"
    done
    wait_until 60 nobody_signed_in || fail "a seat0 session is left 60 s after $1's seat0 sessions were ended"
    wait_until 60 greeter_up || fail "no greeter 60 s after $1 signed out"
}
other_user_down() { ! guest_ssh systemctl is-active --quiet "user@$OTHER_UID.service"; }
create_other() {
    ! guest_ssh getent passwd "$OTHER" > /dev/null || fail "$OTHER exists: remove her (userdel -r $OTHER) first"
    OTHER_CREATED=1
    guest_ssh "sudo useradd -m -u $OTHER_UID -c $OTHER_FULL -s /bin/bash $OTHER"
    guest_ssh "echo $OTHER:$OTHER | sudo chpasswd"
    if guest_ssh id -nG "$OTHER" | grep -qw wheel; then fail "$OTHER is in wheel"; fi
}
remove_other() {
    if [[ -n $(guest_ssh loginctl list-users --no-legend | awk -v u="$OTHER" '$2 == u') ]]; then
        guest_ssh sudo loginctl terminate-user "$OTHER" || return 1
    fi
    wait_until 60 other_user_down || {
        echo "FAIL  $OTHER's user manager still runs 60 s after terminate-user" >&2
        return 1
    }
    guest_ssh "if getent passwd $OTHER > /dev/null; then sudo userdel -r $OTHER; fi" || return 1
    OTHER_CREATED=
}

stage_before() {
    recorded "$(guest_ssh sudo grep -E "'^(IPC|InsertedDevicePolicy|ImplicitPolicyTarget|PresentDevicePolicy|RestoreControllerDeviceState)'" /etc/usbguard/usbguard-daemon.conf | tr '\n' ' ')"
    recorded "rules: $(guest_ssh sudo usbguard list-rules | tr '\n' ' ')"
    pass
}

stage_edit() {
    guest_ssh "echo '$EDIT_MARK' | sudo tee -a /etc/usbguard/usbguard-daemon.conf > /dev/null"
    guest_ssh sudo grep -qxF "'$EDIT_MARK'" /etc/usbguard/usbguard-daemon.conf || fail "the edit is not in the file"
    pass
}

stage_upgrade() {
    local name edited=no
    for name in "${FILES[@]}"; do
        if same "$name"; then recorded "/etc/usbguard/$name equals Athanor's"; else recorded "/etc/usbguard/$name is not Athanor's"; fi
    done
    if guest_ssh sudo grep -qxF "'$EDIT_MARK'" /etc/usbguard/usbguard-daemon.conf; then edited=yes; fi
    recorded "the edit line is in /etc/usbguard/usbguard-daemon.conf: $edited"
    pass
}

stage_inforce() {
    local name out rules expected line i=0
    nobody_signed_in || fail "someone is signed in: this stage reads the daemon before any sign-in"
    for name in "${FILES[@]}"; do
        same "$name" || fail "/etc/usbguard/$name is not Athanor's"
    done
    evidence "$(guest_ssh sudo ls -Z /etc/usbguard | tr '\n' ' ')"
    out=$(guest_ssh sudo restorecon -R -n -v /etc/usbguard) || fail "restorecon: $out"
    [[ -z $out ]] || fail "restorecon would relabel: $out"
    [[ $(parameter InsertedDevicePolicy) == block ]] || fail "InsertedDevicePolicy is $(parameter InsertedDevicePolicy)"
    [[ $(parameter ImplicitPolicyTarget) == block ]] || fail "ImplicitPolicyTarget is $(parameter ImplicitPolicyTarget)"
    rules=$(guest_ssh sudo usbguard list-rules | sed 's/^[0-9]*: //')
    [[ $(head -2 <<< "$rules") == "$HUB_RULE"$'\n'"$HUB_RULE" ]] || fail "the first two rules are not the hub rule: $rules"
    # The baseline's rules, in order, after it; the first boot's internal devices may follow.
    # list-rules leaves out `equals`, the default operator, and the braces of a single value.
    expected=$(grep -vE '^[[:space:]]*(#|$)' "$SOURCES/rules.d/10-athanor-baseline.conf" |
        sed -E 's/ equals \{ ([^ ]+) \}$/ \1/; s/ equals \{/ {/')
    while IFS= read -r line; do
        i=$((i + 1))
        [[ $(sed -n "$((i + 2))p" <<< "$rules") == "$line" ]] || fail "rule $((i + 2)) is not the baseline's '$line': $rules"
    done <<< "$expected"
    out=$(guest_ssh sudo journalctl -b -q -o cat -u usbguard.service) || fail "cannot read usbguard's journal"
    ! grep -qi 'permission' <<< "$out" || fail "usbguard logged a permission error: $(grep -i permission <<< "$out")"
    # RestoreControllerDeviceState=false (#1955): the daemon's IPC does not give this setting, so
    # read what a stopped daemon leaves. usbguard-dbus stops with the daemon and starts it
    # again; athanor-usbguard-policy, wanted by the daemon, comes back with it.
    guest_ssh sudo systemctl stop usbguard.service || fail "cannot stop usbguard.service"
    out=$(guest_ssh "cat /sys/bus/usb/devices/usb*/authorized_default") || fail "cannot read authorized_default: $out"
    guest_ssh sudo systemctl start usbguard-dbus.service || fail "cannot start usbguard-dbus.service"
    [[ $(sort -u <<< "$out") == 0 ]] || fail "a controller admits devices with the daemon stopped: $(tr '\n' ' ' <<< "$out")"
    evidence "authorized_default of every controller is 0 with the daemon stopped"
    pass
}

stage_hotplug() {
    local wheel card
    nobody_signed_in || fail "someone is signed in: this stage starts at the greeter"
    plug usb-kbd ATHKBD1 3
    plug usb-hub ATHHUB1 4
    wait_until 20 target_is ATHKBD1 block || fail "the keyboard at the greeter is not blocked: $(device_line ATHKBD1)"
    wait_until 20 target_is ATHHUB1 block || fail "the hub at the greeter is not blocked: $(device_line ATHHUB1)"
    evidence "$(device_line ATHKBD1); $(device_line ATHHUB1)"
    unplug_all
    wheel=$(guest_ssh id -un)
    card=$(guest_ssh getent passwd "$wheel" | cut -d: -f5 | cut -d, -f1)
    sign_in "$wheel" "${card:-$wheel}"
    wait_until 30 applying ||
        fail "InsertedDevicePolicy is $(parameter InsertedDevicePolicy) 30 s after $wheel signed in"
    plug usb-kbd ATHKBD2 3
    plug usb-hub ATHHUB2 4
    wait_until 20 target_is ATHKBD2 allow || fail "the keyboard after the sign-in is not allowed: $(device_line ATHKBD2)"
    wait_until 20 target_is ATHHUB2 allow || fail "the hub after the sign-in is not allowed: $(device_line ATHHUB2)"
    evidence "$(device_line ATHKBD2); $(device_line ATHHUB2)"
    unplug_all
    sign_out "$wheel"
    pass
}

stage_nonwheel() {
    nobody_signed_in || fail "someone is signed in: this stage starts at the greeter"
    create_other
    guest_ssh sudo systemctl restart greetd
    wait_until 30 blocking || fail "InsertedDevicePolicy is $(parameter InsertedDevicePolicy) at the greeter"
    sign_in "$OTHER" "$OTHER_FULL"
    wait_until 30 applying ||
        fail "InsertedDevicePolicy is $(parameter InsertedDevicePolicy) 30 s after $OTHER signed in"
    plug usb-kbd ATHKBD3 3
    wait_until 20 target_is ATHKBD3 allow || fail "the keyboard in $OTHER's session is not allowed: $(device_line ATHKBD3)"
    evidence "$(device_line ATHKBD3)"
    unplug_all
    remove_other || fail "$OTHER could not be removed"
    wait_until 60 greeter_up || fail "no greeter 60 s after $OTHER signed out"
    pass
}

rule_files() { guest_ssh "sudo sha256sum /etc/usbguard/rules.conf /etc/usbguard/rules.d/10-athanor-baseline.conf"; }

stage_permanent() {
    local serial id before after out
    nobody_signed_in || fail "someone is signed in: this stage starts at the greeter"
    before=$(rule_files) || fail "cannot read the rule files: $before"
    plug usb-kbd ATHKBD4 3
    plug usb-hub ATHHUB4 4
    for serial in ATHKBD4 ATHHUB4; do
        wait_until 20 target_is "$serial" block || fail "$serial at the greeter is not blocked: $(device_line "$serial")"
        id=$(device_line "$serial" | cut -d: -f1)
        ! out=$(guest_ssh "sudo usbguard allow-device --permanent $id 2>&1") || fail "a permanent decision on $serial was taken: $out"
        [[ $out == *'multiple matching rules'* ]] || fail "the permanent decision on $serial failed for another reason: $out"
        target_is "$serial" block || fail "$serial changed target: $(device_line "$serial")"
        after=$(rule_files) || fail "cannot read the rule files: $after"
        [[ $after == "$before" ]] || fail "a rule file changed: $before, then $after"
        evidence "$serial: $out"
        guest_ssh sudo usbguard allow-device "$id" || fail "a decision for this connection on $serial was refused"
        wait_until 20 target_is "$serial" allow || fail "$serial is not allowed: $(device_line "$serial")"
    done
    unplug_all
    pass
}

stage_health() {
    local rc=0 out failed
    out=$(guest_ssh sudo ausearch -m avc -ts boot 2>&1) || rc=$?
    if ((rc == 0)); then
        ! grep -qi usbguard <<< "$out" || fail "SELinux denials: $(grep -i usbguard <<< "$out")"
    elif [[ $out != *'<no matches>'* ]]; then
        fail "ausearch failed: $out"
    fi
    failed=$(guest_ssh systemctl --failed --no-legend --plain) || fail "systemctl --failed"
    [[ -z $failed ]] || fail "failed units: $failed"
    pass
}

# Every device and account the run added; each step runs, and a failed one fails the run.
cleanup() {
    local rc=0 id
    for id in "${PLUGGED[@]}"; do
        if attached "$id"; then monitor "device_del $id" > /dev/null || rc=1; fi
    done
    if [[ -n $OTHER_CREATED ]]; then remove_other || rc=1; fi
    if [[ -n $PROBES_PUSHED ]]; then
        guest_ssh sudo rm -f "$PROBE_DIR/greeter_probe.py" "$PROBE_DIR/keyboard_type.py" || rc=1
    fi
    a11y_restore greetd || {
        echo "FAIL  cleanup: the accessibility bus of the greeter is not back" >&2
        rc=1
    }
    ((rc == 0)) || echo "FAIL  cleanup: the guest may hold a device or account of this run" >&2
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
if (($#)); then STAGES=("$@"); fi
trap on_exit EXIT
for STAGE in "${STAGES[@]}"; do
    "stage_$STAGE"
done
