# shellcheck shell=bash
# The dev VM acceptance scripts' one way to turn the accessibility bus on and put it back.
# Sourced after devvm.env, never run.
#
# A Sal client joins the AT-SPI bus, and publishes its tree, only while
# `org.a11y.Status IsEnabled` is true there, as a screen reader sets it. A stage that reads a
# Sal surface over AT-SPI calls `a11y_on` first; the script's EXIT path calls `a11y_restore`.
#   a11y_on [USER]       saves the bus's value once, then sets it true; run it again after the
#                        surface restarted. Returns 1 when the bus cannot be read or set.
#   a11y_restore [USER]  puts the saved value back, and forgets it. Does nothing when none was
#                        saved or when the bus socket is gone with its session; returns 1 when the
#                        bus is there and refuses, for the caller to report.
# USER names the account whose user bus it is (`greetd` for the greeter's); empty is the SSH
# user, the session user of the dock and launcher scripts. Each USER keeps its own saved value, in a file of a per-run
# directory, so a probe run in a subshell (`x=$(probe tree)`, `probe tree | jq`) saves and restores
# the same value as the script.
# Made here, not at the first a11y_on: a probe in a subshell must find the same directory.
A11Y_DIR=$(mktemp -d "${TMPDIR:-/tmp}/a11y-bus.XXXXXX")

# a11y_ctl USER get | a11y_ctl USER set true|false
a11y_ctl() {
    local who=${1:-} as=''
    [[ -z $who ]] || as="sudo -u $who "
    guest_ssh "${as}env DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/\$(id -u $who)/bus busctl --user $2-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled${3:+ b $3}"
}

# Whether USER has no bus socket in the guest: its session is over. /run/user/UID is 0700, so
# the test runs as the bus's owner, as a11y_ctl does.
a11y_gone() {
    local who=${1:-} as=''
    [[ -z $who ]] || as="sudo -u $who "
    guest_ssh "${as}test ! -S /run/user/\$(id -u $who)/bus"
}

a11y_on() {
    local file="$A11Y_DIR/${1:-session}" was
    if [[ ! -d $A11Y_DIR ]]; then
        mkdir -m 700 "$A11Y_DIR" || return 1
    fi
    if [[ ! -e $file ]]; then
        was=$(a11y_ctl "${1:-}" get) || return 1
        [[ $was == "b true" || $was == "b false" ]] || return 1
        echo "$was" > "$file" || return 1
    fi
    a11y_ctl "${1:-}" set true
}

a11y_restore() {
    local file="$A11Y_DIR/${1:-session}" was
    if [[ ! -e $file ]]; then
        return 0
    fi
    if ! a11y_gone "${1:-}"; then
        was=$(< "$file")
        [[ $was == "b true" || $was == "b false" ]] || return 1
        a11y_ctl "${1:-}" set "${was#b }" || return 1
    fi
    rm -f "$file"
    rmdir --ignore-fail-on-non-empty "$A11Y_DIR"
}
