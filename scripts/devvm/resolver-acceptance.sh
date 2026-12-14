#!/usr/bin/env bash
# resolver-acceptance.sh [STAGE...] - the acceptance of athanor-resolver.service and its polkit
# action os.athanor.resolver.set (doc_settings.md SE9, decision 9; issue #1622, criteria 9 to 16)
# on the development VM, switched first to an image carrying the package:
#   scripts/devvm/local-image.sh --push-to-vm forge/specs/athanor-resolver
#
# Stages, in order: image activation authorisation choices invalid reboot probes.
#   image          the package, its six paths, the drop-in directory, no drop-in shipped (9)
#   activation     introspection activates the unit, which runs with no capability (10)
#   authorisation  the implicit defaults; the session user is asked to authenticate; a second,
#                  non-wheel user is refused and root is authorised by polkit (11)
#   choices        each choice reaches systemd-resolved through a reload, never a restart, and
#                  DNS over TLS stays opportunistic under every choice (12, 13)
#   invalid        three refused inputs sent over the bus leave the drop-in untouched (14)
#   reboot         a custom choice survives a reboot (15)
#   probes         the unit's exposure, no SELinux denial, no failed unit, no core dump (16)
# The authorisation stage needs a session of the guest user on seat0: without one, it logs the
# user in through greetd's initial_session and puts greetd's configuration back on exit.
# On exit the guest is reset to Quad9 and the second user removed. Every guest command runs
# under a timeout. Prints PASS <what> per check; exits non-zero on the first failure.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# guest_ssh, die, pass, boot_id, wait_reboot.
# shellcheck source-path=SCRIPTDIR
source "$HERE/acceptance/lib.sh"

STAGES=(image activation authorisation choices invalid reboot probes)
DEST=(os.athanor.Resolver1 /os/athanor/Resolver1 os.athanor.Resolver1)
DIR=/etc/systemd/resolved.conf.d
FILE=$DIR/50-athanor-resolver.conf
PROBE_USER=resolverprobe
SESSION_COMMAND=/usr/bin/athanor-sulphur-session
GREETD_OWN=/usr/share/athanor-system-config/greetd.toml
QUAD9="9.9.9.9#dns.quad9.net 149.112.112.112#dns.quad9.net 2620:fe::fe#dns.quad9.net 2620:fe::9#dns.quad9.net"
CLOUDFLARE="1.1.1.1#cloudflare-dns.com 1.0.0.1#cloudflare-dns.com 2606:4700:4700::1111#cloudflare-dns.com 2606:4700:4700::1001#cloudflare-dns.com"
GREETD_CHANGED=0
USER_ADDED=0

stages=("$@")
[[ ${#stages[@]} -gt 0 ]] || stages=("${STAGES[@]}")
for stage in "${stages[@]}"; do
    [[ " ${STAGES[*]} " == *" $stage "* ]] || die "${0##*/}: unknown stage $stage (stages: ${STAGES[*]})"
done

fail() { die "FAIL  $*"; }
# guest_ssh is a shell function, which timeout(1) cannot run: the 120 s bound runs in the guest,
# as run.sh's skopeo call does, and ssh's ConnectTimeout bounds the connection.
g() { guest_ssh "timeout 120 bash -c $(printf '%q' "$*")"; }
# Set CHOICE ADDRESS TLS_NAME as root, the reply or the error on stdout.
set_root() { g "sudo timeout 60 dbus-send --system --print-reply --dest=${DEST[0]} ${DEST[1]} ${DEST[2]}.Set string:'$1' string:'$2' string:'$3'" 2>&1; }
# The global servers of resolvectl dns, its continuation lines joined.
global_dns() { g "resolvectl dns --no-pager" | awk '/^[^ ]/ { if (l) print l; l = $0; next } { sub(/^ +/, " "); l = l $0 } END { print l }' | sed -n 's/^Global: *//p'; }
resolved_pid() { g systemctl show -p ExecMainPID --value systemd-resolved.service; }
global_is() { [[ $(global_dns) == "$1" ]]; }
seat_session() {
    local sessions
    sessions=$(g loginctl list-sessions --no-legend) || return 1
    awk -v user="$GUEST_USER" '$3 == user && $4 == "seat0" { print $1; exit }' <<< "$sessions"
}
has_seat_session() { [[ -n $(seat_session) ]]; }
wait_until() { # wait_until SECONDS COMMAND...
    local deadline=$((SECONDS + $1))
    shift
    until "$@"; do
        ((SECONDS < deadline)) || return 1
        sleep 1
    done
}

cleanup() {
    local status=$?
    if ! set_root quad9 "" "" > /dev/null || [[ $(g "sudo test -e $FILE && echo present") == present ]]; then
        echo "FAIL  cleanup: the guest is not back on Quad9 ($FILE)"
        status=1
    fi
    if ((USER_ADDED)) && ! g sudo userdel "$PROBE_USER"; then
        echo "FAIL  cleanup: the user $PROBE_USER is left in the guest"
        status=1
    fi
    if ((GREETD_CHANGED)) && ! g sudo ln -sfn "$GREETD_OWN" /etc/greetd/config.toml; then
        echo "FAIL  cleanup: /etc/greetd/config.toml may still log $GUEST_USER in"
        status=1
    fi
    exit "$status"
}
trap cleanup EXIT

stage_image() { # criterion 9, the parts the running guest shows
    g rpm -q athanor-resolver > /dev/null || fail "athanor-resolver is not installed"
    for path in /usr/libexec/athanor-resolver /usr/lib/systemd/system/athanor-resolver.service \
        /usr/share/dbus-1/system-services/os.athanor.Resolver1.service /usr/share/dbus-1/system.d/os.athanor.Resolver1.conf \
        /usr/share/polkit-1/actions/os.athanor.resolver.policy /usr/lib/tmpfiles.d/athanor-resolver.conf; do
        g test -f "$path" || fail "$path is missing"
    done
    pass "the package and its six paths"
    # One string: ssh joins separate arguments with spaces, and the format would lose its quotes.
    [[ $(g "stat -c '%F %a %U %G' $DIR") == "directory 755 root root" ]] || fail "$DIR is $(g "stat -c '%F %a %U %G' $DIR")"
    [[ -z $(g "sudo find /usr /etc -xdev -name 50-athanor-resolver.conf") ]] || fail "the image holds a 50-athanor-resolver.conf"
    pass "$DIR is root's, 0755, and holds no drop-in of the service"
}

stage_activation() { # criterion 10
    local introspection
    introspection=$(g "timeout 30 busctl introspect ${DEST[0]} ${DEST[1]}") || fail "introspection failed: $introspection"
    grep -q '\.Set ' <<< "$introspection" || fail "introspection shows no Set"
    [[ $(g systemctl is-active athanor-resolver.service) == active ]] || fail "athanor-resolver.service is not active: $(g systemctl status --no-pager athanor-resolver.service)"
    local verify pid status
    verify=$(g "systemd-analyze verify athanor-resolver.service 2>&1")
    [[ -z $verify ]] || fail "systemd-analyze verify: $verify"
    pid=$(g systemctl show -p MainPID --value athanor-resolver.service)
    status=$(g "sudo cat /proc/$pid/status")
    for line in "CapBnd:	0000000000000000" "CapEff:	0000000000000000" "NoNewPrivs:	1"; do
        grep -qF "$line" <<< "$status" || fail "/proc/$pid/status lacks '$line'"
    done
    pass "activated by introspection, active, verified, no capability and no new privileges"
}

stage_authorisation() { # criterion 11
    local defaults lines session pid out
    defaults=$(g pkaction --verbose --action-id os.athanor.resolver.set)
    # pkaction pads its values with spaces: compare whole lines with the spacing collapsed, so
    # that auth_admin cannot match auth_admin_keep.
    lines=$(sed 's/^ *//; s/  */ /g' <<< "$defaults")
    for line in "implicit any: auth_admin" "implicit inactive: auth_admin" "implicit active: auth_admin_keep"; do
        grep -qxF "$line" <<< "$lines" || fail "pkaction lacks '$line': $defaults"
    done
    pass "the implicit defaults"
    session=$(seat_session)
    if [[ -z $session ]]; then
        g test -x "$SESSION_COMMAND" || fail "$SESSION_COMMAND is missing from the guest's image"
        GREETD_CHANGED=1
        {
            g cat "$GREETD_OWN"
            printf '\n[initial_session]\ncommand = "%s"\nuser = "%s"\n' "$SESSION_COMMAND" "$GUEST_USER"
        } | g "sudo install -m 0644 /dev/stdin /etc/greetd/config.toml" || fail "greetd's initial_session could not be written"
        g "sudo rm -f /run/greetd.run && sudo systemctl restart greetd" || fail "greetd did not restart"
        wait_until 90 has_seat_session || fail "greetd's initial_session left no session of $GUEST_USER on seat0"
        session=$(seat_session)
    fi
    # A process of the guest user in the seat0 session's scope.
    # shellcheck disable=SC2016 # expanded by the guest's shell
    pid=$(g 'uid=$(id -u); for p in $(cat /sys/fs/cgroup/user.slice/user-$uid.slice/session-'"$session"'.scope/cgroup.procs); do [ "$(stat -c %u /proc/$p)" = "$uid" ] && { echo "$p"; exit 0; }; done; exit 1') ||
        fail "no process of $GUEST_USER in session $session"
    local rc=0
    out=$(g "timeout 30 pkcheck --action-id os.athanor.resolver.set --process $pid" 2>&1) || rc=$?
    [[ $rc -eq 2 ]] || fail "pkcheck for the session process $pid exited $rc, expected 2 (authentication required): $out"
    pass "the active session's user must authenticate"
    g "getent passwd $PROBE_USER > /dev/null" && fail "a user $PROBE_USER already exists in the guest"
    g sudo useradd -M -s /usr/sbin/nologin "$PROBE_USER" || fail "useradd $PROBE_USER"
    USER_ADDED=1
    out=$(g "id -nG $PROBE_USER") || fail "id -nG $PROBE_USER: $out"
    grep -qw wheel <<< "$out" && fail "$PROBE_USER is in wheel"
    # dbus-send, not busctl: busctl prints every AccessDenied as "Access denied", the service's
    # polkit refusal and the bus policy's alike, so only the message tells them apart.
    out=$(g "sudo -u $PROBE_USER timeout 60 dbus-send --system --print-reply --dest=${DEST[0]} ${DEST[1]} ${DEST[2]}.Set string:cloudflare string: string: 2>&1") &&
        fail "the call of $PROBE_USER succeeded: $out"
    grep -qxF 'Error org.freedesktop.DBus.Error.AccessDenied: not authorized' <<< "$out" ||
        fail "the call of $PROBE_USER failed otherwise: $out"
    g "sudo test ! -e $FILE" || fail "$FILE was written for $PROBE_USER"
    pass "a non-wheel user with no agent is refused, and nothing is written"
    out=$(g "sudo timeout 60 busctl call ${DEST[0]} ${DEST[1]} ${DEST[2]} Set sss cloudflare '' '' 2>&1") || fail "root's call failed: $out"
    pass "root is authorised by polkit"
}

# check_choice CHOICE ADDRESS TLS_NAME EXPECTED-GLOBAL-SERVERS EXPECTED-FILE
check_choice() {
    local before since after out
    before=$(resolved_pid)
    since=$(g date +%s)
    sleep 1
    out=$(set_root "$1" "$2" "$3") || fail "Set $1: $out"
    if [[ -n $5 ]]; then
        [[ $(g "cat $FILE") == "$5" ]] || fail "$FILE after $1 is: $(g "cat $FILE")"
        [[ $(g "stat -c '%a %U %G' $FILE") == "644 root root" ]] || fail "$FILE is $(g "stat -c '%a %U %G' $FILE")"
    else
        g "sudo test ! -e $FILE" || fail "$FILE is still there after $1"
    fi
    wait_until 30 global_is "$4" || fail "the global servers after $1 are '$(global_dns)', expected '$4'"
    out=$(g "sudo journalctl -u systemd-resolved.service --since @$since --no-pager") || fail "journalctl: $out"
    grep -Eq 'Reload(ing|ed)' <<< "$out" || fail "the journal of systemd-resolved shows no reload after $1"
    after=$(resolved_pid)
    [[ $after == "$before" ]] || fail "systemd-resolved was restarted by $1 ($before, then $after)"
    g "timeout 30 resolvectl query example.org" > /dev/null || fail "example.org does not resolve under $1"
    out=$(g "resolvectl status --no-pager") || fail "resolvectl status: $out"
    [[ $(awk '/Protocols:/ { print; exit }' <<< "$out") == *DNSOverTLS=opportunistic* ]] ||
        fail "DNS over TLS is not opportunistic under $1"
    pass "$1: the file, the global servers, a reload in place, resolution, DNS over TLS opportunistic"
}

stage_choices() { # criteria 12 and 13
    check_choice custom 9.9.9.11 dns11.quad9.net "9.9.9.11#dns11.quad9.net" $'[Resolve]\nDNS=\nDNS=9.9.9.11#dns11.quad9.net'
    check_choice cloudflare "" "" "$CLOUDFLARE" $'[Resolve]\nDNS=\nDNS='"$CLOUDFLARE"
    check_choice network "" "" "" $'[Resolve]\nDNS=\nDomains='
    local links
    links=$(g "resolvectl dns --no-pager") || fail "resolvectl dns: $links"
    grep -Eq '^Link [0-9]+ \([^)]*\): [0-9a-f]' <<< "$links" || fail "no link has a DNS server under network"
    check_choice quad9 "" "" "$QUAD9" ""
}

stage_invalid() { # criterion 14
    local before out
    set_root custom 9.9.9.11 dns11.quad9.net > /dev/null || fail "custom before the refusals"
    before=$(g "sha256sum $FILE")
    for args in "dhcp||" "custom|9.9.9.9:853|dns.example" "custom|9.9.9.9|a..example"; do
        IFS='|' read -r choice address tls_name <<< "$args"
        out=$(set_root "$choice" "$address" "$tls_name") && fail "Set $args was accepted"
        grep -q 'org.freedesktop.DBus.Error.InvalidArgs' <<< "$out" || fail "Set $args: $out"
        [[ $(g "sha256sum $FILE") == "$before" ]] || fail "$FILE changed after Set $args"
    done
    pass "three refused inputs are InvalidArgs and leave the drop-in as it was"
}

stage_reboot() { # criterion 15
    local boot
    set_root custom 9.9.9.11 dns11.quad9.net > /dev/null || fail "custom before the reboot"
    boot=$(boot_id)
    g sudo systemd-run --quiet --on-active=2 systemctl reboot
    wait_reboot "$boot" || fail "the guest did not come back from the reboot in 10 minutes"
    wait_until 60 global_is "9.9.9.11#dns11.quad9.net" || fail "after the reboot the global servers are '$(global_dns)'"
    g "timeout 30 resolvectl query example.org" > /dev/null || fail "example.org does not resolve after the reboot"
    pass "the custom choice stands after a reboot and resolution works"
}

stage_probes() { # criterion 16; run.sh probes is the full stage
    local exposure out rc failed
    exposure=$(g "systemd-analyze security --no-pager athanor-resolver.service" | sed -n 's/.*Overall exposure level for athanor-resolver.service: \([0-9.]*\).*/\1/p')
    [[ -n $exposure ]] || fail "systemd-analyze security printed no exposure"
    awk -v e="$exposure" 'BEGIN { exit !(e <= 1.0) }' || fail "the exposure is $exposure, above 1.0"
    # ausearch and coredumpctl exit 1 when they find nothing, and say so.
    rc=0
    out=$(g "sudo ausearch -m avc -ts boot 2>&1") || rc=$?
    [[ $rc -eq 0 || ($rc -eq 1 && $out == *"<no matches>"*) ]] || fail "ausearch exited $rc: $out"
    [[ -z $(awk '/athanor-resolver|systemd-resolve/' <<< "$out") ]] || fail "SELinux denials: $(awk '/athanor-resolver|systemd-resolve/' <<< "$out")"
    failed=$(g systemctl --failed --no-legend --plain)
    [[ -z $failed ]] || fail "failed units: $failed"
    rc=0
    out=$(g "sudo coredumpctl list --no-legend --since \"\$(uptime -s)\" 2>&1") || rc=$?
    [[ $rc -eq 1 && $out == *"No coredumps found"* ]] || fail "core dumps since boot (coredumpctl exited $rc): $out"
    pass "exposure $exposure, no SELinux denial, no failed unit, no core dump"
}

for stage in "${stages[@]}"; do
    "stage_$stage"
done
