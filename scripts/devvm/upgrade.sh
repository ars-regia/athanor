#!/usr/bin/env bash
# upgrade.sh [--save]: switches the guest to the newest published system image and reboots
# into it. `bootc upgrade` cannot do this here: create.sh installs from an ISO whose kickstart
# pins `ostreecontainer` to the run-id tag it was built with (the osbuild-base.ks that bootc-image-builder generates and scripts/devvm/devvm.ks includes),
# and upgrade only re-pulls that same tag, never a newer one. This runs the equivalent
# `bootc switch` to `:latest` instead (scripts/switch-verified.sh), the way the dev VM
# verification reports did by hand. A guest that already boots the digest `:latest` names is
# left as it is.
#
# --save keeps the upgraded disk as STATE/upgraded.qcow2, for `reset.sh --upgraded`: the guest
# is powered off, the disk saved and the VM started again on a fresh overlay of it. Everything
# on the disk is saved, a deploy.sh change included: run it on a guest just reset.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"

save=0
case ${1:-} in
  --save) save=1 ;;
  '') ;;
  *) die "usage: upgrade.sh [--save]" ;;
esac

booted() { guest_ssh sudo bootc status --format json | jq -r .status.booted.image.imageDigest; }
# A fresh install boots the same digest from the run-id tag create.sh pinned: it must follow
# :latest too, or the signed origin of the channel is never recorded.
follows() { guest_ssh sudo bootc status --format json | jq -r .spec.image.image; }
latest() { skopeo inspect --format '{{.Digest}}' "docker://$SYSTEM_IMAGE:latest"; }

want=$(latest)
if [[ $(booted) == "$want" && $(follows) == "$SYSTEM_IMAGE:latest" ]]; then
  echo "already on $SYSTEM_IMAGE:latest ($want)"
else
  # Verified against the project key, with the signed origin recorded, as a shipped install
  # does: `--transport registry` recorded an unverified origin that every later pull inherited.
  # A guest installed before devvm.ks added it lacks the link that keeps sshd on across the switch
  # to an image whose preset turns it off (ADR-0142 point 3, #1677): added before the switch.
  guest_ssh sudo systemctl add-wants graphical.target sshd.service
  guest_ssh sudo bash -s -- "$SYSTEM_IMAGE:latest" < "$HERE/../switch-verified.sh"
  boot=$(guest_ssh cat /proc/sys/kernel/random/boot_id)
  # Scheduled two seconds ahead, as acceptance/lib.sh#reboot_guest does: a direct `systemctl
  # reboot` can drop the connection before ssh returns, and its 255 ended the script (#1976).
  guest_ssh sudo systemd-run --quiet --on-active=2 systemctl reboot
  echo "rebooting; waiting for the new boot"
  # A new boot_id, not any answer: the old boot keeps answering while ostree finalizes the
  # deployment on the way down. Until the guest is back every attempt fails by design: their
  # errors go to STATE/upgrade-wait.log, read it when the wait times out.
  : > "$STATE/upgrade-wait.log"
  deadline=$((SECONDS + 600))
  until now=$(guest_ssh -q cat /proc/sys/kernel/random/boot_id 2>> "$STATE/upgrade-wait.log") && [[ $now != "$boot" ]]; do
    ((SECONDS < deadline)) || die "the guest did not come back on a new boot within 10 minutes (ssh errors in $STATE/upgrade-wait.log)"
    sleep 2
  done
  # :latest may have moved during the pull: the guest then booted the newer digest.
  got=$(booted)
  [[ $got == "$want" || $got == "$(latest)" ]] || die "the guest booted $got, neither $want nor :latest"
  want=$got
  echo "up on $SYSTEM_IMAGE:latest ($want)"
fi

((save)) || exit 0
if [[ -f $STATE/upgraded.digest && $(< "$STATE/upgraded.digest") == "$want" ]]; then
  echo "upgraded.qcow2 already holds $want"
  exit 0
fi
guest_ssh sudo systemd-run --quiet --on-active=2 systemctl poweroff
for _ in $(seq 60); do
  systemctl --user -q is-active "$UNIT" || break
  sleep 2
done
! systemctl --user -q is-active "$UNIT" || die "the guest did not power off within 2 minutes"
[[ -f $STATE/known_hosts ]] || die "$STATE/known_hosts missing: the saved disk would have no host key to trust"
# convert -B copies only the top layer: a dev.qcow2 on an older upgraded.qcow2 is first rebased
# onto base.qcow2 (a safe rebase, which copies that layer's clusters into dev.qcow2).
if [[ $(qemu-img info --output=json "$STATE/dev.qcow2" | jq -r '."backing-filename"') != "$STATE/base.qcow2" ]]; then
  qemu-img rebase -f qcow2 -b "$STATE/base.qcow2" -F qcow2 "$STATE/dev.qcow2"
fi
# The changes over base.qcow2. Each file is written beside its name and renamed, the digest last.
qemu-img convert -O qcow2 -B "$STATE/base.qcow2" -F qcow2 "$STATE/dev.qcow2" "$STATE/upgraded.qcow2.new"
install -m 0644 "$STATE/dev-vars.fd" "$STATE/upgraded-vars.fd.new"
install -m 0600 "$STATE/known_hosts" "$STATE/upgraded-known_hosts.new"
mv "$STATE/upgraded.qcow2.new" "$STATE/upgraded.qcow2"
mv "$STATE/upgraded-vars.fd.new" "$STATE/upgraded-vars.fd"
mv "$STATE/upgraded-known_hosts.new" "$STATE/upgraded-known_hosts"
echo "$want" > "$STATE/upgraded.digest.new"
mv "$STATE/upgraded.digest.new" "$STATE/upgraded.digest"
echo "saved upgraded.qcow2 for $want"
"$HERE/reset.sh" --saved
"$HERE/start.sh"
