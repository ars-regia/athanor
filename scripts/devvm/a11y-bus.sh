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
#                        saved or when the bus is gone with its session; returns 1 when the
#                        bus is there and refuses, for the caller to report.
# USER names the account whose user bus it is (`greetd` for the greeter's); empty is the SSH
# user, the session user of the dock and launcher scripts. Each USER keeps its own saved value.
declare -A A11Y_WAS=()

# a11y_ctl USER get | a11y_ctl USER set true|false
a11y_ctl() {
    local who=${1:-} as=''
    [[ -z $who ]] || as="sudo -u $who "
    guest_ssh "${as}env DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/\$(id -u $who)/bus busctl --user $2-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled${3:+ b $3}"
}

a11y_on() {
    local key=${1:-session} was
    if [[ ! -v A11Y_WAS[$key] ]]; then
        was=$(a11y_ctl "${1:-}" get) || return 1
        A11Y_WAS[$key]=$was
    fi
    a11y_ctl "${1:-}" set true
}

a11y_restore() {
    local key=${1:-session}
    if [[ ! -v A11Y_WAS[$key] ]]; then
        return 0
    fi
    if a11y_ctl "${1:-}" get | read -r _; then
        a11y_ctl "${1:-}" set "${A11Y_WAS[$key]#b }" || return 1
    fi
    unset "A11Y_WAS[$key]"
}
