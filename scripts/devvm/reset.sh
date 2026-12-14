#!/usr/bin/env bash
# reset.sh [--upgraded|--saved]: discards everything done in the VM since create.sh by recreating
# dev.qcow2, and its UEFI variables, empty on top of base.qcow2.
#
# --upgraded starts from the disk `upgrade.sh --save` kept instead, when it holds the digest
# `$SYSTEM_IMAGE:latest` names now, so the next `upgrade.sh` has nothing to pull; otherwise it
# says so and starts from base.qcow2. --saved starts from that disk whatever :latest names now
# (upgrade.sh --save, right after saving it), and fails without it.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"

# The saved disk counts only with its UEFI variables and known_hosts beside it.
saved() { [[ -f $STATE/upgraded.qcow2 && -f $STATE/upgraded-vars.fd && -f $STATE/upgraded-known_hosts ]]; }
from=base
case ${1:-} in
  --upgraded)
    want=$(skopeo inspect --format '{{.Digest}}' "docker://$SYSTEM_IMAGE:latest")
    if [[ -f $STATE/upgraded.digest && $(< "$STATE/upgraded.digest") == "$want" ]] && saved; then
      from=upgraded
    else
      echo "reset: no saved disk on $want; from base.qcow2"
    fi
    ;;
  --saved)
    saved || die "no complete saved disk in $STATE: run upgrade.sh --save"
    from=upgraded
    ;;
  '') ;;
  *) die "usage: reset.sh [--upgraded|--saved]" ;;
esac

need_qemu_img
[[ -f $STATE/base.qcow2 ]] || die "$STATE/base.qcow2 missing: run create.sh"
! systemctl --user -q is-active "$UNIT" || die "the VM is running: stop it first (ssh.sh sudo poweroff)"
qemu-img create -q -f qcow2 -F qcow2 -b "$STATE/$from.qcow2" "$STATE/dev.qcow2"
install -m 0644 "$STATE/$from-vars.fd" "$STATE/dev-vars.fd"
# The guest's SSH host keys are generated on its first boot: in the overlay over base.qcow2,
# and kept in upgraded.qcow2 together with the known_hosts that names them.
if [[ $from == upgraded ]]; then
  install -m 0600 "$STATE/upgraded-known_hosts" "$STATE/known_hosts"
else
  rm -f "$STATE/known_hosts"
fi
echo "reset: $STATE/dev.qcow2 on $from.qcow2"
