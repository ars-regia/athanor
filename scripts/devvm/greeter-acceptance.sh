#!/usr/bin/env bash
# greeter-acceptance.sh [stage...]
# Items 23 and 24 of docs/architecture/doc_lock_and_prompts.md section 5 (the greeter's
# account list and "Other user", LP19) on the dev VM's own greeter, as the image installs it.
# Items 18 to 22 are `cargo test -p athanor-greeter-ui`. Keys reach the greeter through a
# throwaway uinput keyboard and the greeter is read over AT-SPI, as greetd's user, by
# greeter_probe.py; the accounts' password is their name, as the dev VM's user's is. With no
# argument it runs every stage in order, once, on a freshly installed VM sitting at the
# greeter with nobody logged in; with arguments, only those, in the order given. Prints PASS
# <stage> or FAIL <stage>: <what was read>, and exits non-zero on the first failure.
# Screenshots go to .scratch/greeter-acceptance/; look at them.
#
# The list is read over AT-SPI, not off the screen. The VM's own user is a card too: the
# stages compare the order of the five test accounts and ignore other cards.
#
#   accounts  ada (1001), bea (1002, chage -E 0), cy (1003, passwd -l), dan (1005), svc (1004,
#             nologin) and run (63893), each with the password of its name
#   list      before any sign-in the test accounts are listed Ada, Bea, Cy, Dan; svc and run
#             are not (item 23, first clause). Valid only before `order`.
#   refused   bea sees PAM's expiry message and is not signed in; cy's password reaches PAM
#             and cy gets the ordinary failure text, the one a wrong password for dan gets
#   order     dan, then ada, sign in at the greeter and are logged out; after a reboot the
#             order is Ada, Dan, Bea, Cy and ada's card is the open one
#   fallback  lastlog2.db at mode 0600: the order is Ada, Bea, Cy, Dan and the journal holds
#             one line saying it fell back to the name order; the mode is put back
#   timing    under "Other user", nobody-here and dan with a wrong password, 20 attempts each in
#             batches of 4 with `faillock --user dan --reset` between, show the same prompt and
#             the same failure text; the difference of the medians of the seconds from submit
#             to failure text stays within the interquartile range of nobody-here's. The bound
#             is provisional until the first run measures it (item 23)
#   hidden    user-list = false in /etc/athanor/greeter.toml: no account name on screen (the
#             screenshot) or in the AT-SPI tree, "Other user"'s field alone (item 24, first
#             clause); the file is removed after
#   names     with the list shown, each card is named "full name, user name" (the name Orca
#             reads; Orca itself is not run: no athanor-a11y at the greeter yet), item 24
#   keyboard  the keyboard alone signs in as ada from the list and through "Other user", and
#             Escape from "Other user" returns to the list (item 24, last clause)
#   deadkeys  with the system keyboard set to us(intl) through localed, which the greeter takes
#             (doc_languages.md LN10), the greeter's layout chip names it, and eve, whose
#             password is "café", signs in through "Other user" with é typed as the dead acute
#             and e: the greeter composes dead keys (T8 of the plan of 2026-11-26, P3). The
#             keyboard is put back and greetd restarted, also when the stage fails; eve stays
#             until cleanup
#   stuck     a sign-in as ada that greetd does not answer: the clock goes on, the card says after
#             15 s that it is slow, Escape returns to the list and Restart restarts the guest
#             (LP19, the flow). Run only on request, with two commands for the guest's shell:
#             STUCK_SETUP makes sign-ins wait, STUCK_RESTORE undoes it, also when the stage fails
#   cleanup   removes the accounts, eve, the setting and the saved mode; run only on request
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"
# shellcheck source-path=SCRIPTDIR
source "$HERE/a11y-bus.sh"

SHOTS=$ROOT/.scratch/greeter-acceptance
STAGES=(accounts list refused order fallback timing hidden names keyboard deadkeys)
ACCOUNTS=(ada bea cy dan)
FULL_NAMES=(Ada Bea Cy Dan)
LASTLOG=/var/lib/lastlog/lastlog2.db
SETTING=/etc/athanor/greeter.toml
PROBE_DIR=/run/greeter-acceptance
ATTEMPTS=20
BATCH=4
# deadkeys' account and its password, as bytes: c, a, f and é in UTF-8.
DEAD_USER=eve
DEAD_NAME=Eve
DEAD_PASSWORD=$'caf\xc3\xa9'
STAGE=
WORK=$(mktemp -d)
# What a stage changed in the guest and must put back, even when it fails.
MODE_SAVED='' SETTING_WRITTEN='' KEYMAP_SAVED='' STUCK=''
finish() {
    if [[ -n $STUCK ]]; then
        guest_ssh "$STUCK_RESTORE" || echo "NOT RESTORED: sign-ins still wait; run STUCK_RESTORE in the guest"
    fi
    if [[ -n $KEYMAP_SAVED ]]; then
        guest_ssh "sudo localectl set-x11-keymap --no-convert $KEYMAP_SAVED && sudo systemctl restart greetd" ||
            echo "NOT RESTORED: the system keyboard; set it back with localectl set-x11-keymap --no-convert $KEYMAP_SAVED, then restart greetd"
    fi
    a11y_restore greetd || echo "NOT RESTORED: the accessibility bus of the greeter"
    rm -rf "$WORK"
    [[ -z $MODE_SAVED ]] || guest_ssh sudo chmod "$MODE_SAVED" "$LASTLOG"
    [[ -z $SETTING_WRITTEN ]] || guest_ssh sudo rm -f "$SETTING"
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

# Puts the probe and its key tables in the guest; /run is empty after every boot.
push_probe() {
    guest_ssh "sudo install -d -m 0755 $PROBE_DIR"
    local file
    for file in keyboard_type.py greeter_probe.py; do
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

# The greeter is up once its card shows the list or a field, and the layout chip: Sal's
# application joins the accessibility bus before the card's first frame, and the chip shows once
# the seat's keymap has come, before which a key typed is lost.
greeter_up() {
    probe tree | jq -e 'any(.[]; .showing and (.name == "Accounts" or .name == "User name"
        or .role == "password text")) and any(.[]; .showing and (.name | startswith("Keyboard layout: ")))' > /dev/null
}

# Reads the tree only: `cards` presses Escape when the list is not shown.
list_is_shown() { probe tree | jq -e 'any(.[]; .name == "Accounts" and .showing)' > /dev/null; }

# The cards as JSON: list, selected, open, list_shown.
cards() { probe cards; }

# The test accounts of a card list, in the order shown: "Ada Bea Cy Dan".
tested() { # tested JSON
    jq -r --argjson n "$(printf '%s\n' "${FULL_NAMES[@]}" | jq -R . | jq -s .)" \
        '[.list[] | split(", ")[0] | select(. as $x | $n | index($x))] | join(" ")' <<< "$1"
}

expect_order() { # expect_order JSON "Ada Bea Cy Dan"
    local order
    order=$(tested "$1")
    [[ $order == "$2" ]] || fail "the test accounts are listed '$order', not '$2'; the list: $1"
}

# The account has an active session: loginctl lists a session of its user.
# A failed read of the sessions fails the stage: it must not read as "not signed in".
signed_in() {
    local sessions
    sessions=$(guest_ssh loginctl list-sessions --no-legend) || fail "cannot list the guest's sessions"
    [[ -n $(awk -v u="$1" '$3 == u' <<< "$sessions") ]]
}

boot_id() { guest_ssh cat /proc/sys/kernel/random/boot_id; }
# Succeeds once the guest answers from a boot other than BOOT.
booted_since() { # booted_since BOOT
    local now
    now=$(boot_id) && [[ $now != "$1" ]]
}

# Signs in from the open greeter through the keyboard and logs out at once.
sign_in_and_out() { # sign_in_and_out USER FULL-NAME
    probe open-card "$2" || fail "no card of $2 to open"
    type_keys "$1" @enter
    wait_until 60 signed_in "$1" || fail "no session of $1 60 s after the password"
    guest_ssh sudo loginctl terminate-user "$1"
    wait_until 60 greeter_up || fail "no greeter 60 s after $1 logged out"
}

stage_accounts() {
    if guest_ssh getent passwd ada > /dev/null; then
        fail "ada exists: this stage wants a freshly installed VM; run cleanup first"
    fi
    local uids=(1001 1002 1003 1005) i name
    for i in 0 1 2 3; do
        guest_ssh "sudo useradd -m -u ${uids[i]} -c ${FULL_NAMES[i]} -s /bin/bash ${ACCOUNTS[i]}"
    done
    guest_ssh sudo useradd -m -u 1004 -c Svc -s /usr/sbin/nologin svc
    guest_ssh sudo useradd -m -u 63893 -c Run -s /bin/bash run
    for name in "${ACCOUNTS[@]}"; do
        guest_ssh "echo $name:$name | sudo chpasswd"
    done
    guest_ssh sudo chage -E 0 bea
    guest_ssh sudo passwd -l cy
    # The greeter read the accounts when it started: start it again.
    guest_ssh sudo systemctl restart greetd
    wait_until 60 greeter_up ||
        fail "no greeter on greetd's accessibility bus 60 s after restarting greetd: the journal says 'runs without accessibility' when the bus was missing at its start"
}

stage_list() {
    local json
    json=$(cards)
    expect_order "$json" "Ada Bea Cy Dan"
    grep -qE 'Svc|Run' <<< "$json" && fail "svc or run is listed: $json"
    grep -qF "Other user" <<< "$json" || fail "no Other user card: $json"
    shot list
}

# The passwords PAM refused since SINCE (seconds since the epoch), as greetd logged them. A
# failure text alone proves nothing: a greetd that refuses to create the session shows one too.
pam_refusals() { # pam_refusals SINCE
    guest_ssh sudo journalctl -q -u greetd --since "@$1" -o cat |
        awk '/pam_authenticate: AUTH_ERR/ { n++ } END { print n + 0 }'
}

stage_refused() {
    local alerts ordinary since
    probe open-card Bea
    type_keys bea @enter
    alerts=$(probe alerts 20) || fail "no failure text for bea"
    grep -qi 'expired' <<< "$alerts" || fail "bea saw no expiry message: $alerts"
    ! signed_in bea || fail "bea is signed in"
    shot expired
    # The ordinary failure text: dan's card with a wrong password.
    since=$(guest_ssh date +%s)
    probe open-card Dan
    type_keys wrong-password @enter
    ordinary=$(probe alerts 20) || fail "no failure text for dan's wrong password"
    guest_ssh sudo faillock --user dan --reset
    (($(pam_refusals "$since") == 1)) || fail "dan's wrong password did not reach PAM: $ordinary"
    since=$(guest_ssh date +%s)
    probe open-card Cy
    type_keys cy @enter
    alerts=$(probe alerts 20) || fail "no failure text for cy"
    (($(pam_refusals "$since") == 1)) || fail "cy's password did not reach PAM: $alerts"
    [[ $alerts == "$ordinary" ]] || fail "cy's refusal '$alerts' is not the ordinary text '$ordinary'"
    ! signed_in cy || fail "cy is signed in"
    shot locked
}

stage_order() {
    local json boot
    sign_in_and_out dan Dan
    sign_in_and_out ada Ada
    boot=$(boot_id)
    # Two seconds ahead, so that the SSH command returns before the connection drops.
    guest_ssh sudo systemd-run --quiet --on-active=2 systemctl reboot
    wait_until 180 booted_since "$boot" || fail "the guest did not answer from a new boot 180 s after the reboot"
    push_probe
    wait_until 120 greeter_up || fail "no greeter 120 s after the reboot"
    json=$(cards)
    expect_order "$json" "Ada Dan Bea Cy"
    [[ $(jq -r .open <<< "$json") == "Password for Ada" ]] || fail "ada's card is not the open one: $json"
    shot order
}

stage_fallback() {
    local since json log lines
    MODE_SAVED=$(guest_ssh sudo stat -c %a "$LASTLOG")
    guest_ssh sudo chmod 0600 "$LASTLOG"
    since=$(guest_ssh date +%s)
    guest_ssh sudo systemctl restart greetd
    wait_until 60 greeter_up || fail "no greeter 60 s after restarting greetd"
    json=$(cards)
    expect_order "$json" "Ada Bea Cy Dan"
    log=$(guest_ssh sudo journalctl -q -b --since "@$since" -o cat)
    mapfile -t lines < <(grep -F "the accounts follow the name order" <<< "$log")
    ((${#lines[@]} == 1)) || fail "the journal holds ${#lines[@]} lines about the name order since the restart, not one"
    guest_ssh sudo chmod "$MODE_SAVED" "$LASTLOG"
    MODE_SAVED=''
}

# Types the same sign-in failure COUNT times under "Other user", BATCH at a time, for NAME.
collect() { # collect NAME OUTFILE
    : > "$2"
    local done_=0
    while ((done_ < ATTEMPTS)); do
        probe attempts "$1" wrong-password "$BATCH" >> "$2" || fail "the attempts for $1 stopped after $done_"
        done_=$((done_ + BATCH))
        guest_ssh sudo faillock --user dan --reset
    done
}

stage_timing() {
    local alerts
    collect nobody-here "$WORK/nobody"
    collect dan "$WORK/dan"
    # The text: one more attempt each, read in full and compared.
    probe attempts nobody-here wrong-password 1 > /dev/null
    alerts=$(probe alerts 5) || fail "no failure text for nobody-here"
    probe attempts dan wrong-password 1 > /dev/null
    guest_ssh sudo faillock --user dan --reset
    [[ $(probe alerts 5) == "$alerts" ]] || fail "the failure texts differ: nobody-here '$alerts'"
    # The second column is the password question each attempt answered.
    [[ $(cut -f 2 "$WORK/nobody" "$WORK/dan" | sort -u | wc -l) == 1 ]] ||
        fail "the password questions differ: $(cut -f 2 "$WORK/nobody" "$WORK/dan" | sort | uniq -c)"
    python3 -B "$HERE/greeter_probe.py" compare "$WORK/nobody" "$WORK/dan" ||
        fail "the medians of nobody-here and dan differ by more than the delay's spread"
}

stage_hidden() {
    local tree name
    guest_ssh sudo install -d -m 0755 /etc/athanor
    SETTING_WRITTEN=1
    guest_ssh "echo 'user-list = false' | sudo tee $SETTING > /dev/null"
    guest_ssh sudo systemctl restart greetd
    wait_until 60 greeter_up || fail "no greeter 60 s after restarting greetd"
    tree=$(probe tree)
    # A whole word, so that "cy" is not found in "Privacy".
    for name in "${ACCOUNTS[@]}" "${FULL_NAMES[@]}" "$(guest_ssh id -un)"; do
        if jq -e --arg n "$name" 'any(.[]; .showing and ((.name + " " + .text) | test("(^|[^a-z])" + $n + "([^a-z]|$)"; "i")))' <<< "$tree" > /dev/null; then
            fail "'$name' is in the AT-SPI tree: $tree"
        fi
    done
    jq -e 'any(.[]; .showing and .name == "User name")' <<< "$tree" > /dev/null || fail "no name field: $tree"
    shot hidden
    guest_ssh sudo rm -f "$SETTING"
    SETTING_WRITTEN=''
    guest_ssh sudo systemctl restart greetd
    wait_until 60 greeter_up || fail "no greeter 60 s after restoring the list"
}

stage_names() {
    local json name i
    json=$(cards)
    for i in 0 1 2 3; do
        name="${FULL_NAMES[i]}, ${ACCOUNTS[i]}"
        jq -e --arg n "$name" '.list | index($n)' <<< "$json" > /dev/null || fail "no card named '$name': $json"
    done
    jq -e '.selected != null' <<< "$json" > /dev/null || fail "no card is selected: $json"
}

stage_keyboard() {
    # From the list: Escape, the letter, Enter, the password.
    probe open-card Ada
    type_keys ada @enter
    wait_until 60 signed_in ada || fail "ada did not sign in from the list"
    guest_ssh sudo loginctl terminate-user ada
    wait_until 60 greeter_up || fail "no greeter 60 s after ada logged out"
    # Through "Other user": the name, then PAM's password question.
    probe open-other
    type_keys ada @enter
    # PAM's question has no marker the stage could wait on from here; a fixed time.
    sleep 3
    type_keys ada @enter
    wait_until 60 signed_in ada || fail "ada did not sign in through Other user"
    guest_ssh sudo loginctl terminate-user ada
    wait_until 60 greeter_up || fail "no greeter 60 s after ada logged out"
    # Escape from "Other user" returns to the list.
    probe open-other
    type_keys @escape
    wait_until 10 list_is_shown || fail "Escape did not return to the list"
}

# PAM's password question is showing: under "Other user", once the name was sent.
password_asked() { probe tree | jq -e 'any(.[]; .role == "password text" and .showing)' > /dev/null; }

stage_deadkeys() {
    local layout
    guest_ssh getent passwd "$DEAD_USER" > /dev/null ||
        guest_ssh "sudo useradd -m -c $DEAD_NAME -s /bin/bash $DEAD_USER"
    printf '%s:%s\n' "$DEAD_USER" "$DEAD_PASSWORD" | guest_ssh sudo chpasswd
    KEYMAP_SAVED=$(guest_ssh "busctl get-property org.freedesktop.locale1 /org/freedesktop/locale1 \
org.freedesktop.locale1 X11Layout X11Model X11Variant X11Options" | sed 's/^s //' | paste -sd ' ') ||
        fail "cannot read the system keyboard from org.freedesktop.locale1"
    guest_ssh sudo localectl set-x11-keymap --no-convert us '""' intl
    guest_ssh sudo systemctl restart greetd
    wait_until 60 greeter_up || fail "no greeter 60 s after restarting greetd on us(intl)"
    layout=$(probe tree | jq -r '[.[] | .name | select(startswith("Keyboard layout: "))] | first // ""')
    [[ $layout == *intl* ]] || fail "the greeter's layout chip reads '$layout', not US-International"
    shot deadkeys
    probe open-other
    type_keys "$DEAD_USER" @enter
    wait_until 20 password_asked || fail "no password question for $DEAD_USER 20 s after the name"
    # c, a, f, then the dead acute and e, which compose é.
    type_keys "caf'e" @enter
    wait_until 60 signed_in "$DEAD_USER" ||
        fail "no session of $DEAD_USER 60 s after caf, the dead acute and e; the greeter shows: $(probe alerts 5 || echo 'no failure text')"
    guest_ssh sudo loginctl terminate-user "$DEAD_USER"
    wait_until 60 greeter_up || fail "no greeter 60 s after $DEAD_USER logged out"
    guest_ssh "sudo localectl set-x11-keymap --no-convert $KEYMAP_SAVED && sudo systemctl restart greetd"
    KEYMAP_SAVED=''
    wait_until 60 greeter_up || fail "no greeter 60 s after the system keyboard was put back"
}

# The time on the greeter's clock, as shown.
clock_text() { probe tree | jq -er 'first(.[] | select(.showing) | .name + .text | select(test("^[0-9]{1,2}:[0-9]{2}")))'; }

clock_moved() { # clock_moved TIME
    local now
    now=$(clock_text) && [[ $now != "$1" ]]
}

says_slow() {
    probe tree | jq -e 'any(.[]; .showing and (.name + .text | contains("This is taking longer than usual.")))' > /dev/null
}

# Moves the focus on by one unless it is on Restart already.
restart_focused() {
    probe tree | jq -e 'any(.[]; .focused and .name == "Restart")' > /dev/null || { type_keys @tab && return 1; }
}

stage_stuck() {
    local before boot
    [[ -n ${STUCK_SETUP:-} && -n ${STUCK_RESTORE:-} ]] ||
        fail "set STUCK_SETUP and STUCK_RESTORE, the guest commands that make sign-ins wait and undo it"
    STUCK=1
    guest_ssh "$STUCK_SETUP" || fail "STUCK_SETUP failed in the guest"
    probe open-card Ada
    type_keys ada @enter
    before=$(clock_text) || fail "no clock on the greeter"
    wait_until 40 says_slow || fail "the card does not say that the sign-in is slow"
    shot stuck
    wait_until 90 clock_moved "$before" || fail "the clock still reads $before after 90 s"
    ! signed_in ada || fail "ada is signed in: STUCK_SETUP made nothing wait"
    type_keys @escape
    wait_until 10 list_is_shown || fail "Escape did not leave the sign-in that waits"
    boot=$(boot_id)
    wait_until 60 restart_focused || fail "Tab never reached Restart"
    type_keys @enter
    # greetd may wait for its stop limit before the guest goes down.
    wait_until 300 booted_since "$boot" || fail "the guest did not answer from a new boot 300 s after Restart"
    guest_ssh "$STUCK_RESTORE" || fail "STUCK_RESTORE failed in the guest"
    STUCK=''
    push_probe
    wait_until 120 greeter_up || fail "no greeter 120 s after the restart"
}

stage_cleanup() {
    local name
    guest_ssh sudo rm -f "$SETTING"
    guest_ssh sudo rm -f "$PROBE_DIR/greeter_probe.py" "$PROBE_DIR/keyboard_type.py"
    guest_ssh sudo rmdir "$PROBE_DIR"
    # The mode the image ships, for a run that died between the two chmods of fallback.
    guest_ssh sudo chmod 0644 "$LASTLOG"
    for name in "${ACCOUNTS[@]}" svc run "$DEAD_USER"; do
        guest_ssh "if getent passwd $name > /dev/null; then sudo userdel -r $name; fi"
    done
}

run=("$@")
((${#run[@]})) || run=("${STAGES[@]}")
for STAGE in "${run[@]}"; do
    [[ " ${STAGES[*]} stuck cleanup " == *" $STAGE "* ]] || fail "unknown stage: one of ${STAGES[*]} stuck cleanup"
done
mkdir -p "$SHOTS"
# Once per run, since any stage may be the first after a boot; order pushes it again after its
# own reboot.
push_probe
# A stage that types from its first step, as keyboard does, needs the greeter ready to take keys.
[[ ${run[*]} == cleanup ]] || wait_until 120 greeter_up || fail "no greeter 120 s after the run began"
for STAGE in "${run[@]}"; do
    "stage_$STAGE"
    echo "PASS $STAGE"
done
