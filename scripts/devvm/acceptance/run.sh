#!/usr/bin/env bash
# The acceptance of docs/architecture/doc_update_trust.md, section 6, items 1 to 20, on the
# development VM, against the registry and keys of images.sh. Repeatable: `reset.sh` first.
# Every bootc call is made by the units themselves (item 14): this script only starts units
# and calls the bus. Usage: run.sh [START_AT]   (a stage name below; default: the first)
#
# run.sh --ci [START_AT] runs instead the upgrade and rollback of doc_update_delivery.md UD18
# (ADR-0130) on the VM of forge/test/iso/run_iso_test.sh, which calls it in CI and passes the
# candidate, its mirror, the forwarded SSH port and the key of the run in the environment.
set -euo pipefail
ACC_CI=''
if [[ ${1:-} == --ci ]]; then
  [[ ${CI:-} == true ]] || {
    echo "run.sh --ci runs only in CI (CI=true), on the VM of forge/test/iso/run_iso_test.sh" >&2
    exit 2
  }
  ACC_CI=1
  shift
fi
# shellcheck source-path=SCRIPTDIR
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

if [[ -n $ACC_CI ]]; then
  # A hosted runner: the self-hosted runner's guard does not apply.
  STAGES=(seed upgrade check goback check-back)
  start=${1:-seed}
else
  guard_no_ci
  STAGES=(install migrate metered download sessions apply security postpone optout class securitygreenboot featurehold refuse older goback rotate recover console greenboot podman probes removable report)
  start=${1:-install}
fi
[[ " ${STAGES[*]} " == *" $start "* ]] || die "unknown stage '$start': one of ${STAGES[*]}"

stage_install() { # the machine starts from v1, on a reference that verifies nothing
  point_stable v1 # where images.sh left it; an earlier run moved it on
  wait_ssh
  know_acc_registry
  guest_ssh sudo bootc switch --transport registry "$REPO:v1"
  reboot_guest
  [[ $(marker) == v1 ]] || die "the guest did not boot v1"
}

staged_digest() { guest_ssh sudo bootc status --format json | jq -r '.status.staged.image.imageDigest // empty'; }
staged_signature() { guest_ssh sudo bootc status --format json | jq -r '.status.staged.image.image.signature // empty'; }

stage_migrate() { # items 7 and 8
  expect "7: not verified before the migration" .verified.reason media
  expect "7: and nothing is downloaded meanwhile" .update none
  guest_ssh 'systemctl is-active athanor-update-migrate.service || sudo journalctl -u athanor-update-migrate.service -n 5 --no-pager'
  # The switch is staged with the policy enforced; the stamp follows the boot of it.
  for _ in $(seq 60); do [[ $(staged_signature) == containerPolicy ]] && break; sleep 10; done
  [[ $(staged_signature) == containerPolicy ]] || die "FAIL  the migration did not stage the signed reference in 10 minutes"
  reboot_guest
  for _ in $(seq 30); do guest_ssh test -e /var/lib/athanor-update/migrated && break; sleep 10; done
  guest_ssh test -e /var/lib/athanor-update/migrated || die "FAIL  the migration did not complete after the boot of the signed reference"
  [[ $(marker) == v1 ]] || die "FAIL  7: the migration changed the version"
  expect "7: verified after the migration, with no update in between" .verified.reason signature
  [[ $(guest_ssh sudo bootc status --format json | jq -r .status.booted.image.image.signature) == containerPolicy ]] || die "FAIL  8: the reference does not enforce the policy"
  pass "8: the machine follows the signed reference"
}

# The device of the default route, and NetworkManager's verdict on the network the check reads.
default_device() { guest_ssh "ip route show default | awk '{ print \$5; exit }'"; }
nm_metered() { guest_ssh busctl --system get-property org.freedesktop.NetworkManager /org/freedesktop/NetworkManager org.freedesktop.NetworkManager Metered; }

# `nmcli device modify` changes the applied connection, not the profile on disk: reapplying the
# profile drops the mark, and so does a reboot.
ACC_METERED_DEV=''
metered_cleanup() {
  [[ -n $ACC_METERED_DEV ]] || return 0
  guest_ssh sudo nmcli device reapply "$ACC_METERED_DEV" || { echo "FAIL  the cleanup of the metered stage could not reapply $ACC_METERED_DEV" >&2; return 1; }
  ACC_METERED_DEV=''
}

# The check is started by hand, and a start of the service moves the timer's next run six hours
# on: the stage stops the timer for its duration and ends with a reboot, whose timer run two
# minutes after boot is the one the download stage waits for.
stage_metered() { # UT12; doc_shell.md section 7, item 4: on a metered network the check runs and the download does not
  local before metered
  guest_ssh sudo systemctl stop athanor-update-check.timer
  ACC_METERED_DEV=$(default_device)
  [[ -n $ACC_METERED_DEV ]] || die "FAIL  UT12: the guest has no default route"
  trap metered_cleanup EXIT
  guest_ssh sudo nmcli device modify "$ACC_METERED_DEV" connection.metered yes > /dev/null
  metered=$(nm_metered)
  [[ $metered == 'u 1' ]] || die "FAIL  UT12: NetworkManager reads Metered '$metered' after the mark, expected 'u 1'"
  before=$(state .last_successful_check)
  point_stable v2
  check_now
  expect "UT12: on a metered network the check finds the update" .update available
  # A download that failed also leaves the update available: only no error shows that none was tried.
  expect "UT12: with no error" .last_error none
  [[ $(state .last_successful_check) != "$before" ]] || die "FAIL  UT12: the check did not reach the registry"
  [[ $(guest_ssh sudo bootc status --format json | jq -c .status.staged) == null ]] || die "FAIL  UT12: a deployment was staged on a metered network"
  pass "UT12: and nothing is downloaded"
  metered_cleanup
  trap - EXIT
  metered=$(nm_metered)
  [[ $metered == 'u 4' ]] || die "FAIL  UT12: NetworkManager reads Metered '$metered' after the cleanup, expected 'u 4' (guessed no)"
  reboot_guest
}

stage_download() { # item 1
  point_stable v2
  expect_until "1: downloaded by the timer with no user action" .update downloaded 20
  power_cycle
  [[ $(marker) == v1 ]] || die "FAIL  1: a poweroff applied the update"
  pass "1: a poweroff boots the old version"
  expect_until "8: and it keeps updating" .update downloaded 20
}

# What the stage `sessions` leaves behind is taken away on every exit, a failed one included.
ACC_SSH_HELD=''
ACC_OTHER_MADE=''
sessions_cleanup() {
  local failed=() unit
  end_call || failed+=(end_call)
  tunnel || failed+=(tunnel)
  end_units || failed+=(end_units)
  if [[ -n $ACC_SSH_HELD ]]; then
    end_ssh_session || failed+=(end_ssh_session)
    ACC_SSH_HELD=''
  fi
  for unit in acc-second-count acc-inhibit-second "$ACC_INHIBITOR"; do
    stop_system_unit "$unit.service" || failed+=("stop $unit")
  done
  unmount_wrapper || failed+=(unmount_wrapper)
  polkit_log_restore || failed+=(polkit_log_restore)
  if [[ -n $ACC_OTHER_MADE ]]; then
    remove_other || failed+=(remove_other)
    ACC_OTHER_MADE=''
  fi
  ((${#failed[@]} == 0)) || { echo "FAIL  the cleanup of the sessions stage failed at: ${failed[*]}" >&2; return 1; }
}

stage_sessions() { # item 2, the other-session rule of UT6 (ADR-0103 D22, #433); nothing is applied
  local since log since_agent m
  # A run that starts here boots cold, and the boot's check ran before the tunnel was up.
  [[ $(state .update) == downloaded ]] || check_now
  expect_until "2: a downloaded update to ask about" .update downloaded 20
  polkit_pattern_selfcheck
  trap sessions_cleanup EXIT
  polkit_log_info
  untunnel
  # A run killed before its trap ran leaves the user behind: take it away first.
  if guest_ssh getent passwd "$ACC_OTHER" > /dev/null; then remove_other; fi
  guest_ssh "sudo useradd -m -p '*' $ACC_OTHER"
  ACC_OTHER_MADE=1
  # Every call below ends at this inhibitor if it is authorised, so none can reboot the guest
  # (the order of Apply() is the polkit check, then the inhibitor query, then the unlock). It
  # is not one of ACC_UNITS, which end_units empties, and each call checks that it is held.
  guest_ssh sudo systemd-run --quiet "--unit=$ACC_INHIBITOR" systemd-inhibit --what=shutdown --mode=block --who=acceptance --why=ut6 sleep 3600

  expect_no_prompt "2: a caller launched from a user unit, its user's session the only one: no administrator prompt"

  class_session greeter
  class_session lock-screen
  class_session background
  expect_no_prompt "2: only greeter, lock-screen and background sessions besides the caller's: no password"
  end_units

  # A second user left logged in: the state a fast user switch leaves, a session of another
  # uid. The greeter's way of making it is not driven here.
  class_session user
  expect_prompts "2: a second user's session: Apply() asks for administrator authentication" os.athanor.update.apply-multi-session 1
  end_units

  ssh_session
  ACC_SSH_HELD=1
  expect_prompts "2: a second session of the same user, over SSH: it asks for administrator authentication" os.athanor.update.apply-multi-session 1
  # The session is kept for the next case: with it open, nothing is kept between two calls.
  expect_prompts "2: with another session open, two consecutive calls each ask: nothing is kept" os.athanor.update.apply-multi-session 2
  end_ssh_session
  ACC_SSH_HELD=''

  # A counting session that opens after the unlock and before the reboot. The sessions inhibitor
  # would end the call before the unlock, so second-count.sh drops it once the wrapper is seen
  # from the update service's own mount namespace, takes its own when bootc is held at the
  # unlock, and the administrator is then refused by stopping the agent.
  guest_ssh "sudo tee /var/tmp/acc-second-count.sh > /dev/null" < "$ACC_HERE/second-count.sh"
  since=$(now_guest)
  ACC_UNITS+=(acc-class-user)
  guest_ssh sudo systemd-run --quiet --unit=acc-second-count --collect -E "ACC_USER=$GUEST_USER" -E "ACC_OTHER=$ACC_OTHER" -E "ACC_DELAY=$ACC_CALL_DELAY" -E "ACC_INHIBITOR=$ACC_INHIBITOR" -E ACC_LOG=/var/tmp/acc-second-count.log bash /var/tmp/acc-second-count.sh
  # No SSH login until the script has opened its session and bootc has gone on, so that the
  # session the second count sees is the one made on purpose (the script checks the rest).
  sleep $((ACC_CALL_DELAY + 60))
  for _ in $(seq 60); do
    prompted "$since" && break
    sleep 1
  done
  log=$(guest_ssh cat /var/tmp/acc-second-count.log)
  prompted "$since" || die "FAIL  2: no administrator prompt after the session opened between the unlock and the reboot (second-count.sh logged: $log)"
  grep -q 'bootc held' <<< "$log" || die "FAIL  2: bootc was not held at the unlock: $log"
  grep -q 'opened a session' <<< "$log" || die "FAIL  2: the session did not open while bootc was held: $log"
  deployment_locked || die "FAIL  2: the deployment was unlocked while the second prompt waited"
  pass "2: a session opened after the unlock: the deployment is locked again while the second prompt waits"
  # The refusal: the agent goes away, polkitd cancels the pending check and the service gets
  # an answer other than a grant. (Stopping the dbus-send would leave the check pending.)
  since_agent=$(now_guest)
  guest_ssh pkill -x cosmic-osd
  call_says Apply os.athanor.Update1.Error.NotAuthorized 30 || die "FAIL  2: the refused prompt did not end as NotAuthorized: $(guest_ssh cat "$(call_out Apply)")"
  deployment_locked || die "FAIL  2: the deployment was unlocked after the prompt was refused"
  [[ $(marker) == v1 ]] || die "FAIL  2: the guest rebooted after the prompt was refused"
  ! polkit_grants "$since" "action os.athanor.update.apply-multi-session for" > /dev/null || die "FAIL  2: polkitd granted the second prompt"
  echo "EVIDENCE  second count: second-count.sh logged: $(tr '\n' ';' <<< "$log")"
  echo "EVIDENCE  second count: polkit-agent-helper@ lines: $(journal_since "$since" 'polkit-agent-helper@*' | head -n 3 | tr '\n' ';')"
  pass "2: and it stays locked, with no reboot, when the prompt is refused"
  # SIGTERM is a clean exit, which the unit does not restart: bring the agent back.
  guest_ssh sudo systemctl --user --machine="$GUEST_USER@.host" restart cosmic-osd.service
  for _ in $(seq 30); do
    polkit_grants_agent "$since_agent" && break
    sleep 1
  done
  polkit_grants_agent "$since_agent" || die "FAIL  cosmic-osd did not register as the polkit agent again in 30 s"
  guest_ssh sudo systemctl --user --machine="$GUEST_USER@.host" is-active --quiet cosmic-osd.service || die "FAIL  cosmic-osd is not active"
  for m in /usr/bin/bootc /run/acc-bootc-real; do
    guest_ssh "findmnt -n $m; test \$? -eq 1" || die "FAIL  $m is still a mount point: the wrapper of second-count.sh was not removed"
  done

  sessions_cleanup || die "FAIL  the cleanup of the sessions stage"
  trap - EXIT
  [[ $(state .update) == downloaded ]] || die "FAIL  2: the update is no longer downloaded"
}

# doc_shell.md section 7, item 5: after the restart into the update, the notifier names the
# running version in one notification. Its log line carries the digest and the version it named;
# two more polls of the notifier (30 seconds each) must not announce it again.
running_notice() { # running_notice DESCRIPTION
  # The notifier colours its fields even in the journal; the colour codes are dropped first.
  local digest version journal lines=''
  digest=$(state .booted.digest)
  version=$(state .booted.version)
  for _ in $(seq 36); do
    journal=$(guest_ssh sudo journalctl -q -b -o cat _SYSTEMD_USER_UNIT=athanor-update-notify.service) || die "FAIL  $1: the notifier's journal could not be read"
    lines=$(awk '/running version announced/ { gsub(/\033\[[0-9;]*m/, ""); print }' <<< "$journal")
    [[ -n $lines ]] && break
    sleep 5
  done
  [[ -n $lines ]] || die "FAIL  $1: the notifier announced no running version in three minutes"
  sleep 65
  journal=$(guest_ssh sudo journalctl -q -b -o cat _SYSTEMD_USER_UNIT=athanor-update-notify.service) || die "FAIL  $1: the notifier's journal could not be read"
  lines=$(awk '/running version announced/ { gsub(/\033\[[0-9;]*m/, ""); print }' <<< "$journal")
  [[ $(wc -l <<< "$lines") == 1 ]] || die "FAIL  $1: announced more than once: $lines"
  # images.sh labels plain versions (43.<date>.0), which the notifier's display() leaves as they are.
  [[ $lines == *"digest=$digest version=$version" ]] || die "FAIL  $1: it named another version than $version ($digest): $lines"
  pass "$1"
}

stage_apply() { # items 2, 3 and 14; doc_shell.md section 7, item 5
  expect_error "2: from an SSH session it asks for administrator authentication" "$(call_ssh Apply)" os.athanor.Update1.Error.NotAuthorized
  for member in "org.freedesktop.DBus.Properties GetAll s os.athanor.Update1" "org.freedesktop.DBus.Peer Ping"; do
    # shellcheck disable=SC2086  # the member and its arguments are separate words
    expect_error "2: busctl cannot reach $member" "$(guest_ssh busctl --system call os.athanor.Update1 /os/athanor/Update1 $member 2>&1)" "ccess denied"
  done
  guest_ssh "sudo systemd-run --quiet --unit=acc-inhibit systemd-inhibit --what=shutdown --mode=block --who=acceptance --why=item-2 sleep 600"
  expect_error "2: with a reboot inhibitor held it refuses" "$(call_active Apply)" os.athanor.Update1.Error.Blocked
  [[ $(guest_ssh sudo bootc status --format json | jq -r .status.staged.downloadOnly) == true ]] || die "FAIL  2: the deployment was unlocked"
  pass "2: and nothing is unlocked"
  guest_ssh sudo systemctl stop acc-inhibit.service
  request_and_reboot call_active Apply v2 "2: Apply() from the active session reboots into the new version with no password"
  pass "14: both bootc calls succeeded under the units' own hardening"
  running_notice "doc_shell.md 7.5: after the restart one notification names the running version"
  expect "3: verified after the reboot" .verified.reason signature
  # The timer's check runs two minutes after the boot and holds the store meanwhile, so a
  # request answers Busy (#547).
  quiesce_checks
  expect_error "2: with nothing downloaded it refuses" "$(call_active Apply)" os.athanor.Update1.Error.NothingDownloaded
  guest_ssh "sudo cp --remove-destination /dev/stdin /etc/containers/policy.json" <<< '{"default":[{"type":"insecureAcceptAnything"}]}'
  check_now
  expect "3: a permissive local policy reads not verified" .verified.reason policy-not-in-force
  guest_ssh sudo ln -sfn /usr/share/athanor/containers/policy.json /etc/containers/policy.json
  check_now
  expect "3: and the link restores it" .verified.reason signature
  for unit in athanor-update.service athanor-update-check.service; do
    guest_ssh systemd-analyze security --no-pager "--threshold=$([[ $unit == athanor-update.service ]] && echo 55 || echo 60)" "$unit" > /dev/null || die "FAIL  11: $unit is above its exposure threshold"
  done
  pass "11: both services are below the stated exposure"
}

stage_refuse() { # items 4 and 12
  local body
  for tag in v3 v3w v3b; do
    point_stable "$tag"
    check_now
    expect "4/12: $tag is refused" .update refused
    expect "4/12: with the error code policy" .last_error policy
    # The deployments' image references are schema fields; every other value must be free of
    # registry text and URLs.
    body=$(guest_ssh cat /run/athanor-update/state.json | jq -c 'del(.booted.image, .downloaded.image, .previous.image)')
    ! grep -Eiq "signature was required|cryptographic|http|$ACC_PORT/" <<< "$body" || die "FAIL  4: registry text in the state file: $body"
  done
  pass "4: no registry text appears in the state file"
}

stage_older() { # item 9
  point_stable old
  check_now
  expect "9: an older signed digest is published as older-than-booted" .update older-than-booted
  [[ $(guest_ssh sudo bootc status --format json | jq -r .status.staged) == null ]] || die "FAIL  9: something was downloaded"
  pass "9: and nothing is downloaded"
  booted=$(state .booted.digest)
  # images.sh copied v2 to the nvidia repository and sign-images.sh signed it there: the
  # same digest, under a signature made for another repository.
  other=$(skopeo inspect --tls-verify=false --format '{{.Digest}}' "docker://$ACC_REGISTRY/athanor-system-nvidia:v2")
  [[ $booted == "$other" ]] || die "the nvidia copy of v2 must share the digest of the booted image"
  guest_ssh "sudo rm -rf /var/lib/athanor-update/signatures/${booted#sha256:} && sudo skopeo copy --policy /usr/share/athanor/containers/attachments-policy.json docker://$ACC_REGISTRY/athanor-system-nvidia:sha256-${other#sha256:}.sig dir:/var/lib/athanor-update/signatures/${booted#sha256:}"
  # The unit stays active (RemainAfterExit=yes): only a restart publishes again.
  guest_ssh sudo systemctl restart athanor-update-state.service
  expect "9: a valid signature object copied from another of our repositories reads no-signature" .verified.reason no-signature
  guest_ssh "sudo rm -rf /var/lib/athanor-update/signatures/${booted#sha256:}"
  point_stable v2
  check_now
  expect "9: the next check fetches the right object again" .verified.reason signature
  # The same image under a repository the policy does not scope.
  skopeo copy --src-tls-verify=false --dest-tls-verify=false "docker://$REPO:v2" "docker://${ACC_REGISTRY%/*}/elsewhere/athanor-system:v2"
  guest_ssh sudo bootc switch --enforce-container-sigpolicy --transport registry "${ACC_REGISTRY%/*}/elsewhere/athanor-system:v2"
  reboot_guest
  expect "9: a deployment outside the policy reads reference-out-of-scope" .verified.reason reference-out-of-scope
  # Back at v1, not v2: this round trip leaves v2 in both deployments, and goback needs a
  # previous deployment that holds another digest.
  point_stable v1
  guest_ssh sudo bootc switch --enforce-container-sigpolicy --transport registry "$REPO:stable"
  reboot_guest
  # Earlier stages' checks pruned v1's signature object (#926 keeps only the booted, staged,
  # rollback and candidate digests'); the boot-time publication never fetches, so the first
  # check back at v1 does.
  check_now
  expect "9: and back inside it reads verified" .verified.reason signature
}

stage_goback() { # items 5 and 13
  point_stable v2
  check_now
  expect "5: v2 is downloaded over v1" .update downloaded
  request_and_reboot call_root Apply v2 "5: and applied, so the previous deployment holds v1"
  expect_error "5: GoBack() asks for administrator authentication from an SSH session" "$(call_ssh GoBack)" os.athanor.Update1.Error.NotAuthorized
  guest_ssh pkaction --verbose --action-id os.athanor.update.rollback | grep -c auth_admin$ | grep -qx 3 || die "FAIL  5: the rollback action is not auth_admin for every kind of session"
  pass "5: and the action is auth_admin for every kind of session (the prompt in the session is looked at by hand: screenshot.sh)"
  left=$(state .booted.digest)
  request_and_reboot call_root GoBack v1 "5: GoBack() boots the previous digest"
  [[ $(guest_ssh cat /var/lib/athanor-update/held) == "$left" ]] || die "FAIL  5: the digest left is not held"
  for n in 1 2 3; do
    check_now
    expect "5/13: check $n does not download the held digest" .update held
    [[ $(guest_ssh sudo bootc status --format json | jq -r .status.staged) == null ]] || die "FAIL  13: the held digest was staged"
  done
  point_stable v4
  check_now
  expect "5: a newer digest is offered" .update downloaded
}

stage_rotate() { # item 6
  request_and_reboot call_root Apply v4 "6: an image that ships a second key and is signed with the first is accepted"
  point_stable v5
  check_now
  expect "6: the next image, signed with the second key, is accepted" .update downloaded
  request_and_reboot call_root Apply v5 "6: and it boots"
  expect "6: and reads verified" .verified.reason signature
}

stage_recover() { # item 10
  guest_ssh "sudo cp /dev/stdin /root/acc-3.pub" < "$ACC_STATE/keys/acc-3.pub"
  guest_ssh sudo athanor-update recover-key begin /root/acc-3.pub
  point_stable v6
  check_now
  expect "10: after the recovery an image signed with the old key is refused" .update refused
  point_stable v7
  check_now
  expect "10: and one signed with the new key is downloaded" .update downloaded
  guest_ssh sudo athanor-update recover-key finish && die "FAIL  10: finish must wait for an image that ships the new key"
  request_and_reboot call_root Apply v7 "10: the image signed with the new key boots"
  guest_ssh sudo athanor-update recover-key finish
  check_now
  expect "10: the machine is on the new key with the old one removed" .verified.reason signature
  [[ $(guest_ssh readlink /etc/containers/policy.json) == /usr/share/athanor/containers/policy.json ]] || die "FAIL  10: the policy link was not restored"
}

# What agetty prints above the login of tty1: /etc/issue and /etc/issue.d (doc_recovery.md, R3).
# agetty reads the attributes of its terminal even to show the issue, so SSH allocates one
# (-tt), whose line ends carry a carriage return that the needles do not.
issue_text() { guest_ssh -q -tt sudo agetty --show-issue < /dev/null | tr -d '\r'; }
expect_text() { # expect_text DESCRIPTION TEXT NEEDLE...: every NEEDLE is a fixed string of TEXT
  local needle
  for needle in "${@:3}"; do
    grep -qF -- "$needle" <<< "$2" || die "FAIL  $1: '$needle' is not in: $2"
  done
}

# doc_recovery.md section 6, acceptance 1 (and 5, which the reboot at its end gives): the
# greeter fails three times in a minute. The failing greeter is a drop-in in /run (ExecStart
# is /usr/bin/false, restarted every 2 s); StartLimitBurst and OnFailure are the image's own.
# Looked at by hand: the framebuffer of tty1 (the VM's serial console is not tty1).
# The drop-in, the failed greetd and /run/athanor-recovery all live in /run: a failure
# midway reboots, so that the next run starts from a normal boot.
console_cleanup() { reboot_guest; }
stage_console() { # recovery items 1 and 5
  local dropin=/run/systemd/system/greetd.service.d/50-acceptance-fail.conf text health
  guest_ssh test ! -e /run/athanor-recovery || die "FAIL  recovery 5: /run/athanor-recovery exists on a normal boot"
  text=$(issue_text) || die "FAIL  agetty --show-issue failed in the guest"
  ! grep -qF "The desktop did not start." <<< "$text" || die "FAIL  recovery 5: the plain banner carries the recovery message"
  # greenboot's required check waits for greetd: breaking greetd while it runs fails the boot's
  # health check and queues a rollback. Wait until greenboot has passed this boot.
  for _ in $(seq 60); do
    health=$(guest_ssh systemctl show -p ActiveState --value greenboot-healthcheck.service) || die "FAIL  recovery 1: cannot read greenboot's state"
    [[ $health == activating || $health == inactive ]] || break
    sleep 5
  done
  [[ $health == active ]] || die "FAIL  recovery 1: greenboot did not pass this boot before the stage (state $health)"
  trap console_cleanup EXIT
  printf '[Service]\nExecStart=\nExecStart=/usr/bin/false\nRestart=on-failure\nRestartSec=2s\n' |
    guest_ssh "sudo mkdir -p ${dropin%/*} && sudo tee $dropin > /dev/null"
  guest_ssh "sudo systemctl daemon-reload && sudo systemctl --no-block restart greetd.service"
  # The target wants the getty without ordering against it: wait for both.
  for _ in $(seq 45); do
    guest_ssh 'systemctl is-active --quiet athanor-recovery.target && systemctl is-active --quiet getty@tty1.service' && break
    sleep 2
  done
  guest_ssh systemctl is-active --quiet athanor-recovery.target || die "FAIL  recovery 1: athanor-recovery.target is not active 90 s after greetd failed"
  pass "recovery 1: three failures of greetd in a minute start athanor-recovery.target"
  guest_ssh systemctl is-active --quiet getty@tty1.service || die "FAIL  recovery 1: no getty on tty1"
  text=$(issue_text) || die "FAIL  agetty --show-issue failed in the guest"
  expect_text "recovery 1: tty1 has a login and, above it, the message in both languages" "$text" \
    "The desktop did not start." "Il desktop non si è avviato." "sudo athanor-update go-back" "journalctl -b -u greetd"
  ! grep -qF "failed its health check" <<< "$text" || die "FAIL  recovery 1: a boot that passed its health check says it failed it"
  # The drop-in is in /run, so the reboot takes it back; the plain banner must come back too.
  trap - EXIT
  reboot_guest
  guest_ssh test ! -e /run/athanor-recovery || die "FAIL  recovery 5: /run/athanor-recovery exists after the reboot"
  text=$(issue_text) || die "FAIL  agetty --show-issue failed in the guest"
  ! grep -qF "The desktop did not start." <<< "$text" || die "FAIL  recovery 5: the recovery message survived the reboot"
  guest_ssh systemctl is-active --quiet greetd.service || die "FAIL  recovery 5: greetd is not active after the reboot"
  pass "recovery 5: a normal boot shows the plain banner and /run/athanor-recovery does not exist"
}

# doc_recovery.md section 6, acceptance 7 (R5, A2-26): a deployment whose greetd.service runs
# /usr/bin/false (the image `bad` of images.sh) is applied and booted. It is signed with the
# key of the stage `recover`, so this stage follows it. It runs once per guest: the
# digest of `bad` stays held afterwards, as UT6 wants (README); the digest `goback` holds
# is another one, and the service replaces it.
stage_greenboot() { # recovery item 7
  local prev left boot boots text bad held
  bad=$(skopeo inspect --tls-verify=false --format '{{.Digest}}' "docker://$REPO:bad") || die "cannot read the digest of $REPO:bad"
  held=$(guest_ssh 'test ! -e /var/lib/athanor-update/held || cat /var/lib/athanor-update/held') ||
    die "cannot read the guest's held digest"
  [[ $held != "$bad" ]] ||
    die "stage greenboot runs once per guest and the digest of bad is already held: reset.sh, then run.sh from install"
  prev=$(marker)
  [[ $prev != bad ]] || die "the guest is booted on bad from an earlier run: reset.sh, then run.sh from install"
  point_stable bad
  check_now
  expect "recovery 7: the image whose greeter does not start is downloaded" .update downloaded
  request_and_reboot call_root Apply bad "recovery 7: and booted"
  left=$(state .booted.digest) || die "FAIL  recovery 7: the update service's state is unreadable after the boot"
  # greenboot's check waits up to two minutes for greetd; the mark is the queued rollback.
  for _ in $(seq 60); do
    [[ $(guest_ssh sudo bootc status --format json | jq -r .status.rollbackQueued) == true ]] && break
    sleep 5
  done
  [[ $(guest_ssh sudo bootc status --format json | jq -r .status.rollbackQueued) == true ]] || die "FAIL  recovery 7: the deployment was not marked (rollbackQueued) 5 minutes after the boot"
  text=$(guest_ssh sudo journalctl -b -u greenboot-healthcheck.service -o cat --no-pager)
  expect_text "recovery 7: greenboot's required check 10-greetd-running.sh failed and queued the rollback" "$text" \
    "required script /etc/greenboot/check/required.d/10-greetd-running.sh failed!" \
    "Greenboot check: greetd has failed." "Rollback successful"
  guest_ssh systemctl is-active --quiet athanor-recovery.target || die "FAIL  recovery 7: the recovery console did not start"
  guest_ssh systemctl is-active --quiet getty@tty1.service || die "FAIL  recovery 7: no getty on tty1"
  text=$(issue_text) || die "FAIL  agetty --show-issue failed in the guest"
  expect_text "recovery 7: tty1 says, in both languages, that this version failed its health check" "$text" \
    "The desktop did not start." "Il desktop non si è avviato." "failed its health check" "non ha superato il controllo di salute" "sudo systemctl reboot"
  ! grep -qF "sudo athanor-update go-back" <<< "$text" || die "FAIL  recovery 7: the console of a marked deployment sends the person to go-back, which would undo the queued return"
  # The service learns of the mark from a check and holds the booted digest (UT6); the timer
  # would run one two minutes after the boot.
  check_now
  [[ $(guest_ssh cat /var/lib/athanor-update/held) == "$left" ]] || die "FAIL  recovery 7: the digest of the marked deployment is not held"
  pass "recovery 7: the marked digest is held"
  # Nothing reboots by itself: ten minutes later it is the same boot, on the same deployment.
  boot=$(boot_id)
  boots=$(guest_ssh journalctl --list-boots --no-pager | wc -l) || die "FAIL  recovery 7: journalctl --list-boots failed"
  sleep 600
  [[ $(boot_id) == "$boot" ]] || die "FAIL  recovery 7: the guest rebooted by itself within ten minutes"
  [[ $(guest_ssh journalctl --list-boots --no-pager | wc -l) == "$boots" ]] || die "FAIL  recovery 7: journalctl --list-boots shows a new boot"
  [[ $(guest_ssh sudo bootc status --format json | jq -r .status.booted.image.imageDigest) == "$left" ]] || die "FAIL  recovery 7: bootc status no longer shows the marked deployment booted"
  pass "recovery 7: ten minutes later the machine has not rebooted and the marked deployment is still booted"
  guest_ssh sudo systemd-run --quiet --on-active=2 systemctl reboot
  wait_reboot "$boot" || die "FAIL  recovery 7: the guest did not come back from the restart in 10 minutes"
  [[ $(marker) == "$prev" ]] || die "FAIL  recovery 7: after the restart $(marker) is booted, expected the previous deployment $prev"
  pass "recovery 7: after the restart the previous deployment is booted"
  for n in 1 2 3; do
    check_now
    expect "recovery 7: check $n does not download the marked digest" .update held
    [[ $(guest_ssh sudo bootc status --format json | jq -r .status.staged) == null ]] || die "FAIL  recovery 7: the marked digest was staged"
  done
  point_stable "$prev"
}


# --- UT13: security-class updates (doc_update_trust.md section 6, items 16 to 20) ---
# They run after `apply`, on v2, over the images vsec1 to vsec7, v8, v9, vsec-bad, vsec-noclass and vsec-gb
# of images.sh (all built on 2026-09-15, so the stages after them still find their images newer than
# the newest build the guest booted), and end on v2 again, where the stages after them expect it.

# The default device marked metered, as the stage metered does; meter_off takes the mark back.
meter_on() {
  ACC_METERED_DEV=$(default_device)
  [[ -n $ACC_METERED_DEV ]] || die "FAIL  UT12: the guest has no default route"
  trap metered_cleanup EXIT
  guest_ssh sudo nmcli device modify "$ACC_METERED_DEV" connection.metered yes > /dev/null
  [[ $(nm_metered) == 'u 1' ]] || die "FAIL  UT12: NetworkManager reads Metered '$(nm_metered)' after the mark, expected 'u 1'"
}
meter_off() {
  metered_cleanup
  trap - EXIT
  [[ $(nm_metered) == 'u 4' ]] || die "FAIL  UT12: NetworkManager reads Metered '$(nm_metered)' after the cleanup, expected 'u 4' (guessed no)"
}

# The guest's clock seven days ahead, for the postpone's expiry; restored (with NTP as it was) after the
# boot that follows, and by the EXIT trap when a stage fails in between.
ACC_CLOCK_NTP=''
ACC_CLOCK_MOVED=''
clock_ahead() {
  ACC_CLOCK_NTP=$(guest_ssh timedatectl show -p NTP --value)
  ACC_CLOCK_MOVED=1
  guest_ssh sudo timedatectl set-ntp false
  # shellcheck disable=SC2016 # the guest's shell expands the date
  guest_ssh 'sudo date -s @$(( $(date +%s) + 7 * 86400 ))' > /dev/null
}
# timesyncd saves its clock file when it stops, with the time of the moved clock: touched to the
# restored time, so that no later boot starts seven days ahead.
clock_restore() {
  local now present mtime
  if [[ -z $ACC_CLOCK_MOVED ]]; then return; fi
  now=$(date +%s)
  guest_ssh "sudo date -s @$now" > /dev/null || return 1
  # test exits 1 when the file is absent; any other status (255: ssh failed) is a failure.
  present=0
  guest_ssh test -e /var/lib/systemd/timesync/clock || present=$?
  case $present in
    0)
      guest_ssh "sudo touch -d @$now /var/lib/systemd/timesync/clock" || return 1
      mtime=$(guest_ssh stat -c %Y /var/lib/systemd/timesync/clock) || return 1
      [[ $mtime =~ ^[0-9]+$ && $mtime -le $(($(date +%s) + 60)) ]] || return 1
      ;;
    1) ;;
    *) return 1 ;;
  esac
  if [[ $ACC_CLOCK_NTP == yes ]]; then guest_ssh sudo timedatectl set-ntp true || return 1; fi
  ACC_CLOCK_MOVED=''
}

# The trust shield's sheet in the guest's session, driven as shield-acceptance.sh does: the bar is
# restarted so that it reads the state afresh, the shield pressed, and a row asked for by its exact
# name. The rows depend on the sheet of BR6 items 6 and 7 (plan Task 10).
SHIELD_HEADERS='System image verified|Not verified yet|Update refused'
# The bar's accessibility tree (athanor-sal's AccessKit) exists only while the accessibility bus
# says it is enabled, and from at-spi2-core 2.61 nothing turns it on without a screen reader
# (doc_accessibility.md). The probe reads that tree, so the run turns the bus on, as
# launcher-acceptance.sh does, marks it, and turns it off again at its end (#1312). A reboot
# starts the session with the bus off again, so every probe checks it. The stages own the EXIT
# trap, so a run that dies after a probe leaves the bus on and the mark kept: the next run that
# reaches its end turns it off, and reset.sh starts the guest afresh.
A11Y_MARK=$ACC_STATE/a11y-enabled
a11y_bus() { # a11y_bus get | a11y_bus set true|false
  # shellcheck disable=SC2016 # expanded by the guest's shell
  guest_ssh "export DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/\$(id -u)/bus; busctl --user $1-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled${2:+ b $2}"
}
require_a11y() {
  [[ $(a11y_bus get) == "b true" ]] && return
  touch "$A11Y_MARK"
  a11y_bus set true || die "FAIL  the accessibility bus cannot be enabled"
}
release_a11y() {
  if [[ -e $A11Y_MARK ]]; then
    a11y_bus set false || die "FAIL  the accessibility bus cannot be turned off again"
    rm "$A11Y_MARK"
  fi
}
shield_sheet() {
  require_a11y
  guest_ssh sudo systemctl --user --machine="$GUEST_USER@.host" restart athanor-bar.service
  session_probe press "$SHIELD_HEADERS" > /dev/null || die "FAIL  no showing shield named any of '$SHIELD_HEADERS'"
}
session_probe() { # session_probe showing|hidden|press NAME
  # shellcheck disable=SC2016 # expanded by the guest's shell
  guest_ssh "export XDG_RUNTIME_DIR=/run/user/\$(id -u) WAYLAND_DISPLAY=wayland-1 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/\$(id -u)/bus; python3 - $1 athanor-bar $(printf '%q' "$2")" < "$ACC_HERE/../shield_probe.py"
}
sheet_shows() { session_probe showing "$2" || die "FAIL  $1: the sheet does not show '$2'"; }
# `hidden` passes on a sheet that is not drawn yet: the switch, or its label, which the sheet always
# has, is waited for first.
sheet_hides() {
  session_probe showing "Automatic security updates" || die "FAIL  $1: the sheet is not populated (no 'Automatic security updates')"
  session_probe hidden "$2" || die "FAIL  $1: the sheet shows '$2'"
}

# A request the check or the user manager must have refused or accepted: dbus-send prints no
# "Error" for a reply.
# Postpone() and SetAutomaticSecurityUpdates() return nothing: the reply is dbus-send's single
# "method return" line, with no value after it.
expect_reply() { # expect_reply DESCRIPTION OUTPUT
  [[ $2 != *Error* ]] || die "FAIL  $1: $2"
  [[ $2 == "method return"* && $(grep -c . <<< "$2") -eq 1 ]] || die "FAIL  $1: the reply is not empty: $2"
  pass "$1"
}
# A call as root with the streams apart: the reply is stdout, and what sudo or dbus-send wrote to
# stderr is printed to the run's stderr as evidence, never dropped. A failed call returns its stderr
# as the reply, so that expect_reply names it.
call_root_reply() { # call_root_reply METHOD [ARG...]
  local err out status=0
  err=$(mktemp)
  out=$(guest_ssh sudo dbus-send --system --print-reply --dest="${UPDATE1[0]}" "${UPDATE1[1]}" "${UPDATE1[2]}.$1" "${@:2}" 2> "$err") || status=$?
  if [[ -s $err ]]; then echo "EVIDENCE  stderr of $1: $(tr '\n' ';' < "$err")" >&2; fi
  if ((status != 0)); then out+=" (exit $status) $(< "$err")"; fi
  rm -f "$err"
  printf '%s\n' "$out"
}
# The postpone's length (POSTPONE_SECS of athanor-trust-state): the expiry is first_notice_at plus it.
POSTPONE_SECS=$((7 * 86400))

# Waits for the next boot of the digest DIGEST to be counted as applied at an online check: the
# lineage's anchor (lineage.json) moves to it and no lineage is open.
expect_applied() { # expect_applied DESCRIPTION DIGEST
  for _ in $(seq 12); do
    check_now
    [[ $(lineage_anchor) == "$2" ]] && break
    sleep 10
  done
  [[ $(lineage_anchor) == "$2" ]] || die "FAIL  $1: the lineage's anchor is '$(lineage_anchor)', expected $2"
  expect "$1: and no lineage is open" .postpone null
}

# greenboot-success.target active on this boot, waited for as long as expect_applied waits.
wait_boot_healthy() {
  for _ in $(seq 12); do
    guest_ssh systemctl is-active --quiet greenboot-success.target && return 0
    sleep 10
  done
  die "FAIL  greenboot-success.target is not active two minutes after the boot"
}

stage_security() { # items 16 and 17; doc_shell.md section 7, item 4
  local boot digest1 digest2 notice
  [[ $(marker) == v2 ]] || die "stage security starts on v2, where apply leaves the guest: it boots $(marker)"
  digest1=$(image_digest vsec1)
  digest2=$(image_digest vsec2)
  quiesce_checks
  notify_watch
  meter_on
  point_stable vsec1
  check_now
  expect "16/UT13: on a metered network a security digest is downloaded and unlocked for the next shutdown" .update will-apply-at-next-shutdown
  expect "16: with no error" .last_error none
  deployment_unlocked || die "FAIL  16: the staged deployment is still locked"
  expect "17: the lineage is open and not postponed" .postpone.postponed false
  expect "17: with seven boots to go" .postpone.boots_remaining 7
  expect "17: the opt-out is off" .automatic_security_updates true
  meter_off
  # Plan Task 9: the notice has a "Postpone" action and no "Later".
  notice=$(wait_notice "17: the security notice" postpone)
  jq -e '.ids | index("later") | not' <<< "$notice" > /dev/null || die "FAIL  17: the security notice offers Later: $notice"
  jq -e '.summary == "A security update is ready"' <<< "$notice" > /dev/null || die "FAIL  17: the security notice is titled otherwise: $notice"
  pass "17: the notice offers Postpone and no Later"
  # UT6: Apply() refuses unless the state is `downloaded`, so the sheet offers Postpone and no
  # Restart to update. The digest applies at the restart the user starts, as item 16 checks.
  shield_sheet
  sheet_shows "17: a security digest is waiting" Postpone
  sheet_hides "17: a security digest is waiting" "Restart to update"
  boot=$(boot_id)
  sleep 600
  [[ $(boot_id) == "$boot" && $(marker) == v2 ]] || die "FAIL  16: the guest rebooted by itself within ten minutes"
  expect "16: and the digest still waits for the next shutdown" .update will-apply-at-next-shutdown
  pass "16: nothing reboots by itself"
  reboot_guest
  [[ $(marker) == vsec1 ]] || die "FAIL  16: the restart the user started booted $(marker), expected vsec1"
  pass "16: a restart the user starts boots the security update"
  quiesce_checks
  expect_applied "17: once a security digest is applied the budget is new" "$digest1"
  request_and_reboot call_root GoBack v2 "16: one GoBack() returns to the previous version"
  quiesce_checks
  check_now
  expect "16: the digest left is held" .update held
  [[ $(lineage_anchor) == "$digest1" ]] || die "FAIL  17: GoBack() moved the lineage's anchor"
  pass "17: and GoBack() does not reset the budget"
  # Item 16, a shutdown the user starts, not through the postpone's expiry: the unlocked digest is
  # applied by a power-off. A soft reboot is not driven: Update1 has no soft-reboot path (UD35 is not
  # in the daemon), and a bare `systemctl soft-reboot` prepares no /run/nextroot, so it would not
  # boot the new deployment.
  point_stable vsec2
  check_now
  expect "16: a newer security digest is unlocked" .update will-apply-at-next-shutdown
  power_cycle
  [[ $(marker) == vsec2 ]] || die "FAIL  16: a power-off the user starts booted $(marker), expected vsec2"
  pass "16: a shutdown the user starts applies the unlocked digest"
  quiesce_checks
  expect "16: and the booted digest is the one attested" .booted.digest "$digest2"
  expect_applied "17: vsec2 is applied and is the lineage's anchor" "$digest2"
  # 2026-10-22 amendment: a security digest built before the anchor never counts as applied, so a
  # return to vsec1 (built an hour before vsec2) leaves the anchor where it is. The guest follows the
  # tag vsec1 for that one boot, and :stable again afterwards.
  guest_ssh sudo bootc switch --enforce-container-sigpolicy --transport registry "$REPO:vsec1"
  reboot_guest
  [[ $(marker) == vsec1 ]] || die "FAIL  17: the guest did not boot vsec1: it boots $(marker)"
  quiesce_checks
  # A boot counts as applied only when greenboot's required checks passed (`boot_healthy`): the
  # anchor would stay put on an unhealthy boot whatever the build times say. The control that it does
  # move for a healthy boot of a digest built later is vsec2's `expect_applied` above.
  wait_boot_healthy
  for n in 1 2; do
    check_now
    expect "17: the check after booting vsec1 ran with no error" .last_error none
    [[ $(lineage_anchor) == "$digest2" ]] || die "FAIL  17: booting the earlier vsec1 moved the anchor to '$(lineage_anchor)', expected $digest2"
  done
  expect "17: vsec1 is the booted digest" .booted.digest "$digest1"
  pass "17: an earlier security digest does not reset the budget"
  point_stable vsec2
  guest_ssh sudo bootc switch --enforce-container-sigpolicy --transport registry "$REPO:stable"
  reboot_guest
  [[ $(marker) == vsec2 ]] || die "FAIL  the guest did not return to vsec2: it boots $(marker)"
  quiesce_checks
  notify_unwatch
}

stage_postpone() { # item 17
  local first expiry digest4
  [[ $(marker) == vsec2 ]] || die "stage postpone follows security: the guest boots $(marker), expected vsec2"
  digest4=$(image_digest vsec4)
  quiesce_checks
  point_stable vsec3
  check_now
  expect "17: a security digest is unlocked" .update will-apply-at-next-shutdown
  first=$(state .postpone.first_notice_at)
  expect_reply "17: Postpone() as the active user asks for no password and returns nothing" "$(call_active Postpone)"
  expect "17: the digest is downloaded again" .update downloaded
  expect "17: the lineage is postponed" .postpone.postponed true
  expect "17: and first_notice_at did not move" .postpone.first_notice_at "$first"
  deployment_locked || die "FAIL  17: the deployment was not locked again"
  # Plan Task 10: the sheet carries the expiry in place of the button.
  expiry=$(guest_ssh "LC_ALL=en_US.UTF-8 date -d @$((first + POSTPONE_SECS)) +'%-d %B, %H:%M'")
  shield_sheet
  sheet_shows "17: postponed" "The security update is postponed, at most until $expiry; then it installs at the next shutdown or restart."
  sheet_hides "17: postponed" Postpone
  power_cycle
  [[ $(marker) == vsec2 ]] || die "FAIL  17: a shutdown applied a postponed update"
  pass "17: a shutdown keeps the old version"
  quiesce_checks
  [[ $(state .postpone.boots_remaining) -lt 7 ]] || die "FAIL  17: the boot was not counted: $(state .postpone.boots_remaining) remain"
  expect_error "17: a second Postpone() is refused" "$(call_active Postpone)" os.athanor.Update1.Error.AlreadyPostponed
  expect "17: and first_notice_at did not move" .postpone.first_notice_at "$first"
  point_stable vsec4
  check_now
  expect "17: a newer digest of the lineage stays locked" .update downloaded
  deployment_locked || die "FAIL  17: the newer digest was unlocked during the postpone"
  expect_error "17: and Postpone() after it is published is refused" "$(call_active Postpone)" os.athanor.Update1.Error.AlreadyPostponed
  expect "17: with first_notice_at unmoved" .postpone.first_notice_at "$first"
  # The seven days pass: the shutdown that would apply unlocks the deployment (Task 7).
  trap 'clock_restore || echo "FAIL  the guest clock was not restored" >&2' EXIT
  clock_ahead
  power_cycle
  clock_restore
  trap - EXIT
  [[ $(marker) == vsec4 ]] || die "FAIL  17: the shutdown after seven days booted $(marker), expected vsec4"
  pass "17: after seven days the shutdown boots the newer digest"
  quiesce_checks
  expect_applied "17: and a new lineage starts" "$digest4"
  echo "EVIDENCE  postpone: athanor-update-state.service at shutdown: $(guest_ssh sudo journalctl -q -b -1 -u athanor-update-state.service -o cat --no-pager | tail -n 3 | tr '\n' ';')"
}

stage_optout() { # item 17
  local notice first
  [[ $(marker) == vsec4 ]] || die "stage optout follows postpone: the guest boots $(marker), expected vsec4"
  quiesce_checks
  expect_error "17: SetAutomaticSecurityUpdates(false) from an SSH session asks for an administrator" "$(call_ssh SetAutomaticSecurityUpdates boolean:false)" os.athanor.Update1.Error.NotAuthorized
  expect "17: and nothing changed" .automatic_security_updates true
  expect_reply "17: an administrator turns it off" "$(call_root_reply SetAutomaticSecurityUpdates boolean:false)"
  expect "17: the state publishes the opt-out" .automatic_security_updates false
  [[ $(guest_ssh sudo cat /var/lib/athanor-update/automatic-security-updates) == off ]] || die "FAIL  17: the opt-out file does not read off"
  notify_watch
  meter_on
  point_stable vsec5
  check_now
  expect "17: on a metered network a security digest is not downloaded with the opt-out on" .update available
  expect "17: with no error" .last_error none
  [[ $(guest_ssh sudo bootc status --format json | jq -c .status.staged) == null ]] || die "FAIL  17: a deployment was staged on a metered network"
  meter_off
  check_now
  expect "17: unmetered, the digest stays downloaded" .update downloaded
  deployment_locked || die "FAIL  17: the digest was unlocked with the opt-out on"
  expect "17: and no lineage opens" .postpone null
  # Plan Task 10: the persistent warning row.
  shield_sheet
  sheet_shows "17: the opt-out is on" "Automatic security updates are off: security fixes wait until someone installs them."
  sheet_shows "17: the opt-out is on" "Automatic security updates"
  # The notice still arrives (Task 9: the notice of UT11, with Later and no Postpone).
  notice=$(wait_notice "17: with the opt-out on the notice still arrives" apply)
  jq -e '.ids | (index("later") != null) and (index("postpone") == null)' <<< "$notice" > /dev/null || die "FAIL  17: the notice of an opted-out machine is not the one of UT11: $notice"
  pass "17: the notice still arrives"
  expect_reply "17: an administrator turns it back on" "$(call_root_reply SetAutomaticSecurityUpdates boolean:true)"
  expect "17: the waiting digest is unlocked" .update will-apply-at-next-shutdown
  deployment_unlocked || die "FAIL  17: turning the switch on did not unlock the digest"
  expect "17: and the lineage clock starts" .postpone.postponed false
  expect "17: with a new budget" .postpone.boots_remaining 7
  first=$(state .postpone.first_notice_at)
  (($(now_guest) - first < 600)) || die "FAIL  17: first_notice_at $first is not the time the switch was turned on"
  shield_sheet
  sheet_hides "17: the opt-out is off" "Automatic security updates are off: security fixes wait until someone installs them."
  notify_unwatch
  reboot_guest
  [[ $(marker) == vsec5 ]] || die "FAIL  17: the restart booted $(marker), expected vsec5"
  quiesce_checks
  expect_applied "17: vsec5 is applied" "$(image_digest vsec5)"
}

stage_class() { # item 18
  local tag
  [[ $(marker) == vsec5 ]] || die "stage class follows optout: the guest boots $(marker), expected vsec5"
  quiesce_checks
  for tag in v8 vsec-bad vsec-noclass; do
    point_stable "$tag"
    check_now
    expect "18: $tag waits for a confirmation" .update downloaded
    deployment_locked || die "FAIL  18: $tag was unlocked"
    expect "18: and opens no lineage" .postpone null
    check_now
    expect "18: and still waits at the next check" .update downloaded
    [[ $(marker) == vsec5 ]] || die "FAIL  18: the guest rebooted"
  done
  request_and_reboot call_root Apply vsec-noclass "18: Apply() installs the image whose attestation has no class"
}

stage_securitygreenboot() { # item 19
  local prev anchor left gb held boot
  [[ $(marker) == vsec-noclass ]] || die "stage securitygreenboot follows class: the guest boots $(marker), expected vsec-noclass"
  gb=$(image_digest vsec-gb)
  held=$(guest_ssh 'test ! -e /var/lib/athanor-update/held || cat /var/lib/athanor-update/held') || die "cannot read the guest's held digest"
  [[ $held != "$gb" ]] || die "stage securitygreenboot runs once per guest and the digest of vsec-gb is already held: reset.sh, then run.sh from install"
  prev=$(marker)
  anchor=$(lineage_anchor)
  quiesce_checks
  point_stable vsec-gb
  check_now
  expect "19: the security image whose greeter does not start is unlocked" .update will-apply-at-next-shutdown
  reboot_guest
  [[ $(marker) == vsec-gb ]] || die "FAIL  19: the restart booted $(marker), expected vsec-gb"
  left=$(state .booted.digest) || die "FAIL  19: the update service's state is unreadable after the boot"
  for _ in $(seq 60); do
    [[ $(guest_ssh sudo bootc status --format json | jq -r .status.rollbackQueued) == true ]] && break
    sleep 5
  done
  [[ $(guest_ssh sudo bootc status --format json | jq -r .status.rollbackQueued) == true ]] || die "FAIL  19: greenboot did not queue the rollback 5 minutes after the boot"
  expect_text "19: greenboot's required check failed" "$(guest_ssh sudo journalctl -b -u greenboot-healthcheck.service -o cat --no-pager)" \
    "required script /etc/greenboot/check/required.d/10-greetd-running.sh failed!"
  quiesce_checks
  check_now
  [[ $(guest_ssh cat /var/lib/athanor-update/held) == "$left" ]] || die "FAIL  19: the digest greenboot returned from is not held"
  [[ $(lineage_anchor) == "$anchor" ]] || die "FAIL  19: a boot greenboot returned from counted as applied"
  pass "19: the digest is held and the boot did not count as applied"
  boot=$(boot_id)
  guest_ssh sudo systemd-run --quiet --on-active=2 systemctl reboot
  wait_reboot "$boot" || die "FAIL  19: the guest did not come back from the restart in 10 minutes"
  [[ $(marker) == "$prev" ]] || die "FAIL  19: after the restart $(marker) is booted, expected the previous deployment $prev"
  quiesce_checks
  for n in 1 2 3; do
    check_now
    expect "19: check $n does not download the held security digest" .update held
    [[ $(guest_ssh sudo bootc status --format json | jq -r .status.staged) == null ]] || die "FAIL  19: the held digest was staged"
  done
  # The stages after these expect v2, whose digest the older stage compares with its nvidia copy.
  # The guest already follows :stable: a switch to it changes nothing, whatever the tag names.
  point_stable v2
  guest_ssh sudo bootc upgrade
  reboot_guest
  [[ $(marker) == v2 ]] || die "FAIL  the guest did not return to v2 after the security stages: it boots $(marker)"
}

# A bootc that fails `upgrade --from-downloaded`, the unlock of a security digest, while
# /run/acc-unlock-fail exists, as second-count.sh wraps it: the real one is bind-mounted aside, and the
# update service, which builds its mount namespace when it starts, is stopped so that it reads the
# mounts afresh. unmount_wrapper takes both mounts away.
unlock_fails() {
  guest_ssh sudo tee /run/acc-bootc-wrapper > /dev/null << 'WRAPPER'
#!/bin/bash
if [[ ${1:-} == upgrade && ${2:-} == --from-downloaded && -e /run/acc-unlock-fail ]]; then
  echo "acc wrapper: the unlock fails" >&2
  exit 1
fi
exec /run/acc-bootc-real "$@"
WRAPPER
  guest_ssh 'sudo chmod 0755 /run/acc-bootc-wrapper && sudo chcon --reference=/usr/bin/bootc /run/acc-bootc-wrapper && sudo touch /run/acc-bootc-real &&
    sudo mount --bind /usr/bin/bootc /run/acc-bootc-real && sudo mount --make-private /run/acc-bootc-real &&
    sudo mount --bind /run/acc-bootc-wrapper /usr/bin/bootc && sudo touch /run/acc-unlock-fail && sudo systemctl stop athanor-update.service'
}
unlock_works() {
  guest_ssh sudo rm -f /run/acc-unlock-fail
}
# The flag goes first: a mount that cannot be undone then lets bootc through.
unlock_wrapper_gone() {
  guest_ssh sudo rm -f /run/acc-unlock-fail || return 1
  unmount_wrapper || return 1
  guest_ssh sudo rm -f /run/acc-bootc-wrapper /run/acc-bootc-real || return 1
  guest_ssh sudo systemctl stop athanor-update.service
}
featurehold_cleanup() {
  local failed=()
  clock_restore || failed+=(clock_restore)
  unlock_wrapper_gone || failed+=(unlock_wrapper_gone)
  ((${#failed[@]} == 0)) || { echo "FAIL  the cleanup of the featurehold stage failed at: ${failed[*]}" >&2; return 1; }
}

# The one check that matters: a feature digest is published while a security digest waits, and
# the staged digest, the state and the lock stay as they were. The situations of item 20, in order:
# unlocked, held by the opt-out, waiting for a retried unlock, postponed.
# The stage starts inside the lineage that `securitygreenboot` left open (vsec-gb was unlocked and
# returned from, and no security digest was applied since vsec5): the stage reads its first_notice_at
# and asserts nothing about its boots, which is the one inherited state it depends on.
stage_featurehold() { # item 20
  local d6 d7 d9 first n
  [[ $(marker) == v2 ]] || die "stage featurehold follows securitygreenboot: the guest boots $(marker), expected v2"
  d6=$(image_digest vsec6)
  d7=$(image_digest vsec7)
  d9=$(image_digest v9)
  quiesce_checks
  trap 'featurehold_cleanup' EXIT
  point_stable vsec6
  check_now
  expect "20: a security digest is unlocked" .update will-apply-at-next-shutdown
  [[ $(staged_digest) == "$d6" ]] || die "FAIL  20: vsec6 is not the staged digest"
  expect "20: in a lineage that is open and not postponed" .postpone.postponed false
  first=$(state .postpone.first_notice_at)
  # Unlocked. An unlocked deployment returns at the top of `online_update` (the early return on
  # `local == WillApplyAtNextShutdown`), before the guard this item added: these checks cover the
  # unlocked situation through that existing path; the situations below exercise the guard itself.
  point_stable v9
  for n in 1 2; do
    check_now
    expect "20: unlocked, check $n with a newer feature digest published (through the existing early return)" .update will-apply-at-next-shutdown
    [[ $(staged_digest) == "$d6" ]] || die "FAIL  20: the feature digest replaced the unlocked security digest: staged $(staged_digest)"
    deployment_unlocked || die "FAIL  20: the unlocked security digest was locked again"
  done
  # Held by the opt-out: turning it off relocks the unlocked digest (set_automatic), and the check
  # leaves it downloaded and locked (`settle_security` with `automatic` false).
  expect_reply "20: an administrator turns the opt-out on" "$(call_root_reply SetAutomaticSecurityUpdates boolean:false)"
  expect "20: the security digest is held by the opt-out" .update downloaded
  deployment_locked || die "FAIL  20: the opt-out did not lock the security digest"
  check_now
  expect "20: held by the opt-out, a newer feature digest published leaves it downloaded" .update downloaded
  expect "20: with no error" .last_error none
  [[ $(staged_digest) == "$d6" ]] || die "FAIL  20: the feature digest replaced the security digest the opt-out holds: staged $(staged_digest)"
  deployment_locked || die "FAIL  20: the opt-out's digest was unlocked by the check"
  # Waiting for a retried unlock: the opt-out is turned off again while the unlock fails. The
  # failed unlock leaves the digest downloaded and locked, with the error published, and each check
  # tries again (`settled_security`), still without taking the feature digest.
  unlock_fails
  expect_reply "20: an administrator turns the opt-out off while the unlock fails" "$(call_root_reply SetAutomaticSecurityUpdates boolean:true)"
  for n in 1 2; do
    check_now
    expect "20: unlock failing, check $n leaves the security digest downloaded" .update downloaded
    [[ $(state .last_error) != none ]] || die "FAIL  20: the failed unlock is published with no error"
    [[ $(staged_digest) == "$d6" ]] || die "FAIL  20: the feature digest replaced the security digest waiting for its unlock: staged $(staged_digest)"
    deployment_locked || die "FAIL  20: the digest was unlocked in spite of the failure"
  done
  unlock_works
  check_now
  expect "20: the retried unlock succeeds at the next check" .update will-apply-at-next-shutdown
  expect "20: with no error" .last_error none
  [[ $(staged_digest) == "$d6" ]] || die "FAIL  20: the retry staged $(staged_digest), expected the security digest $d6"
  deployment_unlocked || die "FAIL  20: the retried unlock left the deployment locked"
  unlock_wrapper_gone || die "FAIL  20: the bootc wrapper could not be removed"
  # Postponed: the state in which the guard of `online_update` reads `downloaded`.
  expect_reply "20: Postpone() as the active user" "$(call_active Postpone)"
  expect "20: the security digest is postponed" .postpone.postponed true
  expect "20: and first_notice_at did not move" .postpone.first_notice_at "$first"
  check_now
  expect "20: postponed, a newer feature digest published leaves the state downloaded" .update downloaded
  expect "20: with no error" .last_error none
  [[ $(staged_digest) == "$d6" ]] || die "FAIL  20: the feature digest replaced the postponed security digest: staged $(staged_digest)"
  deployment_locked || die "FAIL  20: the postponed deployment was unlocked"
  expect "20: and the lineage still describes the staged digest" .postpone.postponed true
  # A newer security digest replaces it and inherits the lineage.
  point_stable vsec7
  check_now
  [[ $(staged_digest) == "$d7" ]] || die "FAIL  20: a newer security digest did not replace the staged one: staged $(staged_digest)"
  expect "20: the newer security digest is staged and still postponed" .postpone.postponed true
  expect "20: inheriting the lineage's first notice" .postpone.first_notice_at "$first"
  deployment_locked || die "FAIL  20: the replacing digest was unlocked during the postpone"
  point_stable v9
  check_now
  [[ $(staged_digest) == "$d7" ]] || die "FAIL  20: the feature digest replaced the newer security digest: staged $(staged_digest)"
  pass "20: the feature digest is not staged while a security digest waits"
  # The seven days pass, as in stage postpone; vsec7 is applied.
  clock_ahead
  power_cycle
  clock_restore
  trap - EXIT
  [[ $(marker) == vsec7 ]] || die "FAIL  20: the shutdown after seven days booted $(marker), expected vsec7"
  quiesce_checks
  expect_applied "20: the security digest is applied" "$d7"
  check_now
  expect "20: at the next check the feature digest waits for a confirmation" .update downloaded
  [[ $(staged_digest) == "$d9" ]] || die "FAIL  20: the feature digest is not staged after the security digest is applied: staged $(staged_digest)"
  deployment_locked || die "FAIL  20: the feature digest was unlocked"
  expect "20: and opens no lineage" .postpone null
  # As stage securitygreenboot ends: the stages after these expect v2.
  # The guest already follows :stable: a switch to it changes nothing, whatever the tag names.
  point_stable v2
  guest_ssh sudo bootc upgrade
  reboot_guest
  [[ $(marker) == v2 ]] || die "FAIL  the guest did not return to v2 after stage featurehold: it boots $(marker)"
}

stage_podman() { # item 15
  guest_ssh 'podman pull docker.io/library/busybox:latest && podman save -o /var/tmp/acc-busybox.tar busybox && podman rmi busybox && podman load -i /var/tmp/acc-busybox.tar && printf "FROM busybox\nRUN true\n" | podman build -t acc-build - && rm /var/tmp/acc-busybox.tar'
  pass "15: podman pull from another registry, podman load and podman build work with the policy in force"
}

stage_probes() { # the runtime audit probes (issue #312), against expectations.toml
  local facts=$ACC_STATE/probes-facts.json signed
  guest_ssh python3 - collect < "$ACC_HERE/probes.py" > "$facts"
  # The guest must boot the digest the registry serves, signed, for the reference it follows (#508).
  signed=$(skopeo inspect --tls-verify=false --format '{{.Digest}}' "docker://$REPO:stable")
  # The verdict names each check; a failure stops the run, and the facts stay in $ACC_STATE.
  python3 -B "$ACC_HERE/probes.py" check "$facts" "$ACC_HERE/expectations.toml" "$ROOT/forge/config/contacts.toml" "$ACC_PORT" "$REPO:stable" "$signed" || die "FAIL  runtime probes (facts: $facts)"
}

# ADR-0025, doc_disks.md DK20 B (issue #1458): a filesystem mounted through udisks is nodev, nosuid
# and noexec, and a program on it does not run. A vfat image on a loop device stands for a stick.
# vfat's own defaults must survive the global `defaults` key: the options must still show
# shortname=mixed, showexec, utf8 and flush (the kernel omits uid= and gid= for root, the caller
# through sudo), and showexec gives run.bat an x bit, so a refusal is noexec's and nothing else's. The positive control mounts the same image
# with `-o exec`: if that does not run, the refusal under the default mount would prove nothing.
# Every cleanup step runs on its own; a failed one is reported on stderr and fails the stage.
stage_removable() {
  local out opt
  # shellcheck disable=SC2016 # the script expands on the guest
  out=$(guest_ssh 'set -u
img=$(mktemp /var/tmp/acc-removable.XXXXXX) || exit 1
loop=
fail=0
step() { "$@" || { echo "cleanup step failed: $*" >&2; fail=1; }; }
cleanup() {
  rc=$?
  if [ -z "$loop" ]; then
    loop=$(sudo losetup -j "$img" -O NAME -n) || { echo "cleanup: no loop device lookup for $img" >&2; fail=1; }
  fi
  if [ -n "$loop" ]; then
    if findmnt -n -S "$loop" > /dev/null; then step sudo udisksctl unmount -b "$loop" > /dev/null; fi
    step sudo udisksctl loop-delete -b "$loop" > /dev/null
  fi
  step rm -f "$img"
  echo "CLEANUP_FAILED $fail"
  if [ "$rc" -ne 0 ] || [ "$fail" -ne 0 ]; then exit 1; fi
}
trap cleanup EXIT
probe() { # probe LABEL: the options of the mount, and whether a script on it runs
  mnt=$(findmnt -n -o TARGET -S "$loop") || exit 1
  printf "#!/bin/sh\nexit 0\n" | sudo tee "$mnt/run.bat" > /dev/null || exit 1
  echo "OPTIONS $1 $(findmnt -n -o OPTIONS -S "$loop")"
  if sudo "$mnt/run.bat"; then echo "EXEC_RAN $1"; else echo "EXEC_REFUSED $1"; fi
}
truncate -s 16M "$img" || exit 1
mkfs.vfat -n ACCNOEXEC "$img" > /dev/null || exit 1
made=$(sudo udisksctl loop-setup -f "$img") || exit 1
loop=$(printf "%s\n" "$made" | sed -n "s/^Mapped file .* as \(\/dev\/loop[0-9]*\)\.$/\1/p")
if [ -z "$loop" ]; then echo "loop-setup answered: $made" >&2; exit 1; fi
sudo udisksctl mount -b "$loop" > /dev/null || exit 1
probe default
sudo udisksctl unmount -b "$loop" > /dev/null || exit 1
sudo udisksctl mount -b "$loop" -o exec > /dev/null || exit 1
probe exec') || die "FAIL  removable: the mount, a probe or the cleanup failed: $out"
  for opt in noexec nodev nosuid shortname=mixed showexec utf8 flush; do
    grep -Eq "^OPTIONS default (.*,)?$opt(,|$)" <<< "$out" || die "FAIL  removable: the default udisks mount lacks $opt: $out"
  done
  grep -q '^EXEC_REFUSED default$' <<< "$out" || die "FAIL  removable: a file ran from the default udisks mount: $out"
  grep -q '^EXEC_RAN exec$' <<< "$out" || die "FAIL  removable: the control mounted with exec did not run the file, so the refusal proves nothing: $out"
  grep -q '^CLEANUP_FAILED 0$' <<< "$out" || die "FAIL  removable: the cleanup failed: $out"
  pass "DK20 B: a udisks mount carries noexec, nodev and nosuid, keeps vfat's own defaults, and runs nothing; with exec the same file runs"
}

stage_report() {
  guest_ssh "systemctl --user --machine=$GUEST_USER@.host is-active athanor-update-notify.service" || die "FAIL  the notifier is not running under its Landlock ruleset"
  pass "UT11: the notifier runs confined; its notifications are looked at by hand (scripts/devvm/screenshot.sh)"
  echo "acceptance complete"
}

# --- The upgrade acceptance of doc_update_delivery.md UD18, in CI (run.sh --ci) ---
# The file seeded in /etc is one the image ships with fixed content (ADR-0130): the candidate
# shipping the same bytes is what makes the three-way merge of /etc the thing tested.
ETC_PROBE=/etc/security/pwquality.conf.d/50-athanor.conf
VAR_PROBE=/var/lib/athanor-upgrade-probe/seed
MIRROR_DROPIN=/etc/containers/registries.conf.d/99-upgrade-acceptance.conf
# containers/image reads the signatures of a pull from the registry it pulled from, and decides
# whether to look for sigstore attachments there by that registry's registries.d scope, not by
# the image's: without this entry the mirror's .sig is never read and the pull is refused.
MIRROR_ATTACHMENTS=/etc/containers/registries.d/99-upgrade-acceptance.yaml
# A message of check.rs candidate_class: in /usr/bin/athanor-update it marks the attestation
# reader (#784). A message stays in a release binary; a constant only compared, such as the
# DSSE media type, can be compiled into immediates and leave no string behind.
ATTESTATION_READER="release attestation could not be fetched"
PHASES=${ACC_CI_OUT:-}/upgrade-phases.txt

# Records the runner's free space and stops under four gigabytes, before a stage fills it.
disk_floor() {
  local free
  { echo "== $(date -u +%FT%TZ) before ${FUNCNAME[1]}"; df -h; } >> "$ACC_CI_OUT/df.txt"
  free=$(df --output=avail -B1G "$ACC_CI_OUT" | tail -n 1)
  ((free >= 4)) || die "FAIL  ${free// /} GB free on the runner, under the floor of 4 GB"
}

# The probes of forge/test/iso/console.py, run over SSH: the answers become phases under
# PREFIX in upgrade-phases.txt, which verdict.py judges as it judges the first boot's. The
# greeter's password is typed on the guest's keyboard, as the console types it.
probe() { # probe NAME PREFIX
  python3 "$ROOT/forge/test/iso/console.py" --print-probe "$1" | guest_ssh bash -s |
    python3 "$ROOT/forge/test/iso/console.py" --classify "$2" >> "$PHASES"
}
# SESSION is the strict probe, for the candidate. SESSION_HELD is the probe for the published
# :stable image, after GoBack(): it skips a session unit that image cannot ship yet.
session_probes() { # session_probes PREFIX SESSION|SESSION_HELD
  probe MOK "$1"
  probe GREETER "$1"
  type_keys "$GUEST_USER" @enter
  probe "$2" "$1"
  probe SETTINGS "$1"
}
# The lock stage of the ISO acceptance (doc_lock_and_prompts.md LP18 step 3), on the candidate:
# the lock, a wrong password and, after the 2 s hold, the password, typed on the guest's
# keyboard. A candidate without the lock's preset answers lock-absent to the first probe, and
# one whose preset left the lock disabled lock-failed;
# each later step runs only once the one before it passed, and the verdict names what is
# missing. No screendump here: these stages do not reach QEMU's monitor.
lock_probes() { # lock_probes PREFIX
  probe LOCK "$1"
  if grep -q "^$1lock-locked " "$PHASES"; then
    type_keys wrong @enter
    probe LOCK_WRONG "$1"
  fi
  if grep -q "^$1lock-wrong-ok " "$PHASES"; then
    sleep 3
    type_keys "$GUEST_USER" @enter
    probe LOCK_UNLOCK "$1"
  fi
}

# The seeds of ci_stage_seed, all still there.
seeds_kept() { # seeds_kept DESCRIPTION
  local nonce
  nonce=$(< "$ACC_STATE/nonce")
  [[ $(guest_ssh cat upgrade-probe) == "$nonce" ]] || die "FAIL  $1: the seed in /home is gone"
  [[ $(guest_ssh sudo cat "$VAR_PROBE") == "$nonce" ]] || die "FAIL  $1: the seed in /var is gone"
  [[ $(guest_ssh sudo tail -n 1 "$ETC_PROBE") == "# upgrade-acceptance $nonce" ]] || die "FAIL  $1: the edit of $ETC_PROBE is gone"
  pass "$1: the seeds in /home, /var and $ETC_PROBE are kept"
}

ci_stage_seed() { # UD18 2
  local from nonce reason
  disk_floor
  from=$(booted_digest)
  [[ $from =~ ^sha256:[0-9a-f]{64}$ ]] || die "FAIL  UD18 2: the booted digest reads '$from'"
  [[ $from != "$ATHANOR_UPDATE_TO" ]] || die "FAIL  UD18 2: the candidate is :stable already: there is nothing to upgrade from"
  # doc_update_trust.md section 6 item 7, before any update (#787): the installer's digest reads
  # no-signature until a check reaches the registry, media once it has, signature after the restart.
  reason=$(state .verified.reason)
  [[ $reason == no-signature || $reason == media || $reason == signature ]] ||
    die "FAIL  UD18 2: the machine installed from the ISO reads '$reason' before any update"
  pass "UD18 2: the machine installed from the ISO reads $reason before any update"
  echo "$from" > "$ACC_STATE/from-digest"
  guest_ssh sha256sum "/usr$ETC_PROBE" | cut -d' ' -f1 > "$ACC_STATE/shipped-sum"
  nonce=$(od -An -tx1 -N16 /dev/urandom | tr -d ' \n')
  echo "$nonce" > "$ACC_STATE/nonce"
  guest_ssh "echo $nonce > upgrade-probe && sudo mkdir -p ${VAR_PROBE%/*} && echo $nonce | sudo tee $VAR_PROBE > /dev/null && echo '# upgrade-acceptance $nonce' | sudo tee -a $ETC_PROBE > /dev/null"
  pass "UD18 2: $from seeded in /home, /var and $ETC_PROBE"
}

# What the check saw, for a failure of UD18 3: the guest and its journal are gone after the run.
# Beyond the client's state, it records whether the check ran in the window (the unit's result
# and start), the unit's last journal lines of this boot, and two reads of :stable from the
# guest: the mirror itself, and the repository through the registries configuration the client
# uses. A 'network' failure then names the route to the mirror, the drop-in, or the run.
check_seen() { # check_seen JOURNAL
  local unit boot
  unit=$(guest_ssh systemctl show -p Result,ExecMainStatus,ExecMainStartTimestamp athanor-update-check.service 2>&1) ||
    unit+=" (systemctl show exited $?)"
  boot=$(guest_ssh sudo journalctl -q -b -o short-iso -n 40 -u athanor-update-check.service 2>&1) ||
    boot+=" (journalctl exited $?)"
  printf "update '%s', last_error '%s' from '%s'; the unit: %s; %s; %s; the check's journal:\n%s\nthe unit's last 40 lines of this boot:\n%s" \
    "$(state .update)" "$(state .last_error)" "$(state .last_error_host)" "${unit//$'\n'/, }" \
    "$(seen_pull "$ATHANOR_UPDATE_MIRROR:stable" --tls-verify=false)" "$(seen_pull "$ATHANOR_UPDATE_REPOSITORY:stable")" "$1" "$boot"
}
# Whether the guest reads the manifest of REFERENCE, with skopeo's error when it does not.
seen_pull() { # seen_pull REFERENCE [SKOPEO OPTION...]
  local out status=0
  out=$(guest_ssh sudo timeout 90 skopeo inspect --raw "${@:2}" "docker://$1" 2>&1 > /dev/null) || status=$?
  if ((status == 0)); then
    printf 'the guest reads %s' "$1"
  else
    printf 'the guest cannot read %s: skopeo exited %s: %s' "$1" "$status" "$out"
  fi
}

ci_stage_upgrade() { # UD18 3 and 4
  local since journal class settled=downloaded ttys reader=0
  disk_floor
  printf '[[registry]]\nprefix = "%s"\nlocation = "%s"\n\n[[registry.mirror]]\nlocation = "%s"\ninsecure = true\n' \
    "$ATHANOR_UPDATE_REPOSITORY" "$ATHANOR_UPDATE_REPOSITORY" "$ATHANOR_UPDATE_MIRROR" |
    guest_ssh sudo tee "$MIRROR_DROPIN" > /dev/null
  printf 'docker:\n  %s:\n    use-sigstore-attachments: true\n' "$ATHANOR_UPDATE_MIRROR" |
    guest_ssh sudo tee "$MIRROR_ATTACHMENTS" > /dev/null
  quiet_checks "UD18 4"
  since=$(now_guest)
  check_now
  # Required since ADR-0130: without the attestation the client only warns and goes on.
  journal=$(journal_since "$since" athanor-update-check.service)
  # The client of a :stable built before UT13 task 4 (#659) reads no attestation and leaves
  # every candidate downloaded for Apply(). The reader is required where the booted client
  # has it: required everywhere, the job could not pass until a build with it was promoted
  # (#784). It is found by ATTESTATION_READER, which test_acceptance_ci.py holds to a message
  # of check.rs, and which UD18 5 requires in the candidate's client.
  guest_ssh "grep -qaF '$ATTESTATION_READER' /usr/bin/athanor-update" || reader=$?
  ((reader <= 1)) || die "FAIL  UD18 3: the booted client could not be read: grep exited $reader"
  if ((reader == 1)); then
    [[ $ATHANOR_UPDATE_CLASS == feature ]] ||
      die "FAIL  UD18 3: the booted client predates the release attestation (#784), and the unlock of a $ATHANOR_UPDATE_CLASS candidate would go untested"
    echo "NOTE  UD18 3: the booted client predates the release attestation (#784): the candidate's is verified on the runner, not read by the guest"
    class=feature
  else
    [[ $journal != *"release attestation could not be fetched"* ]] ||
      die "FAIL  UD18 3: the candidate's attestation was not read: $(check_seen "$journal")"
    guest_ssh sudo test -d "/var/lib/athanor-update/attestations/${ATHANOR_UPDATE_TO#sha256:}" ||
      die "FAIL  UD18 3: the candidate's attestation was not stored: $(check_seen "$journal")"
    # A stored attestation is not a verified one: the client reads an attestation no key of its
    # policy verifies as the feature class. Its class is held to the one serve_candidate.sh
    # verified on the runner, read from the lines of check.rs, as the state does not keep it.
    if [[ $journal == *"the candidate is of the feature class"* ]]; then
      class=feature
    elif [[ $journal == *"security update unlocked for the next shutdown"* ]]; then
      class=security
    else
      die "FAIL  UD18 3: the check's journal names no class for the candidate: $(check_seen "$journal")"
    fi
    [[ $class == "$ATHANOR_UPDATE_CLASS" ]] ||
      die "FAIL  UD18 3: the guest settled the candidate as the $class class; its attestation, verified on the runner, says $ATHANOR_UPDATE_CLASS"
    pass "UD18 3: the guest reads the candidate as the $class class, as its attestation verified on the runner says"
  fi
  # UT13: with automatic updates on, the default, the check unlocks a security candidate for
  # the next shutdown itself (check.rs settle_security); a feature candidate waits for Apply().
  [[ $class == feature ]] || settled=will-apply-at-next-shutdown
  [[ $(state .update) == "$settled" && $(state .downloaded.digest) == "$ATHANOR_UPDATE_TO" ]] ||
    die "FAIL  UD18 4: the check did not settle the $class candidate as $settled: update '$(state .update)', digest '$(state .downloaded.digest)', last_error '$(state .last_error)' from '$(state .last_error_host)'"
  pass "UD18 4: the client's own check downloads the $class candidate from the mirror and settles it as $settled"
  if [[ $class == security ]]; then
    # Apply() unlocks a download-only deployment, and refuses this one, unlocked already, as
    # NothingDownloaded (requests.rs): the shutdown applies it.
    reboot_into_digest guest_ssh "sudo systemd-run --quiet --on-active=2 systemctl reboot" "$ATHANOR_UPDATE_TO" \
      "UD18 4: the security candidate boots at the next shutdown"
    return
  fi
  # A login on the serial console is a second session of the user: Apply() would ask.
  ttys=$(guest_ssh loginctl list-sessions --json=short | jq -r '[.[].tty // empty] | join(" ")')
  [[ " $ttys " != *" ttyS0 "* ]] || die "FAIL  UD18 4: a session on ttyS0 is open, and Apply() would ask for an administrator"
  reboot_into_digest call_active Apply "$ATHANOR_UPDATE_TO" "UD18 4: Apply() from the active session boots the candidate"
}

ci_stage_check() { # UD18 5
  local status image signature sum
  disk_floor
  expect "UD18 5: the candidate is verified" .verified.reason signature
  status=$(guest_ssh sudo bootc status --format json)
  image=$(jq -r .status.booted.image.image.image <<< "$status")
  signature=$(jq -r .status.booted.image.image.signature <<< "$status")
  [[ $image == *:stable && $signature == containerPolicy ]] || die "FAIL  UD18 5: the machine follows $image ($signature), not :stable under the policy"
  pass "UD18 5: the machine still follows :stable under the signature policy"
  # The candidate is the :stable the next run upgrades from: a client without the reader would
  # turn UD18 3 of that run into a NOTE (#784).
  guest_ssh "grep -qaF '$ATTESTATION_READER' /usr/bin/athanor-update" ||
    die "FAIL  UD18 5: the candidate's client has no attestation reader: $ATTESTATION_READER is not in /usr/bin/athanor-update"
  pass "UD18 5: the candidate's client reads release attestations"
  sum=$(guest_ssh sha256sum "/usr$ETC_PROBE" | cut -d' ' -f1)
  [[ $sum == "$(< "$ACC_STATE/shipped-sum")" ]] || die "FAIL  UD18 5: the candidate changed the shipped probe file: the merge is not tested"
  seeds_kept "UD18 5"
  session_probes upgraded- SESSION
  lock_probes upgraded-
}

ci_stage_goback() { # UD18 6
  disk_floor
  reboot_into_digest call_root GoBack "$(< "$ACC_STATE/from-digest")" "UD18 6: GoBack() boots the from digest"
}

ci_stage_check_back() { # UD18 6
  local stable
  disk_floor
  guest_ssh test -e "$MIRROR_DROPIN" -a -e "$MIRROR_ATTACHMENTS" ||
    die "FAIL  UD18 6: the mirror drop-ins are gone after GoBack"
  # The mirror still offers the candidate as :stable, so a check meets it again.
  stable=$(skopeo inspect --tls-verify=false --format '{{.Digest}}' "docker://127.0.0.1:${ATHANOR_UPDATE_MIRROR#*:}:stable")
  [[ $stable == "$ATHANOR_UPDATE_TO" ]] || die "FAIL  UD18 6: the mirror's :stable is $stable, not the candidate"
  quiet_checks "UD18 6"
  check_now
  expect "UD18 6: the client holds the candidate it went back from" .update held
  [[ $(guest_ssh sudo cat /var/lib/athanor-update/held) == "$ATHANOR_UPDATE_TO" ]] || die "FAIL  UD18 6: the held digest is not the candidate"
  seeds_kept "UD18 6"
  session_probes rolled-back- SESSION_HELD
}

if [[ -n $ACC_CI ]]; then
  wait_ssh
  prefix=ci_stage_
else
  # stage_install waits for the guest itself; a later start needs its SSH and the registry tunnel.
  [[ $start == install ]] || wait_ssh
  prefix=stage_
fi
run=''
for stage in "${STAGES[@]}"; do
  [[ $stage == "$start" ]] && run=1
  [[ -n $run ]] || continue
  echo "== $stage"
  "$prefix${stage//-/_}"
done
release_a11y
