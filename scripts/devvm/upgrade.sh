#!/usr/bin/env bash
# upgrade.sh: switches the guest to the newest published system image and reboots into
# it. `bootc upgrade` cannot do this here: create.sh installs from an ISO whose kickstart
# pins `ostreecontainer` to the run-id tag it was built with (the osbuild-base.ks that bootc-image-builder generates and scripts/devvm/devvm.ks includes),
# and upgrade only re-pulls that same tag, never a newer one. This runs the equivalent
# `bootc switch` to `:latest` instead (scripts/switch-verified.sh), the way the dev VM
# verification reports did by hand.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"

# Verified against the project key, with the signed origin recorded, as a shipped install
# does: `--transport registry` recorded an unverified origin that every later pull inherited.
# A guest installed before devvm.ks added it lacks the link that keeps sshd on across the switch
# to an image whose preset turns it off (ADR-0142 point 3, #1677): added before the switch.
guest_ssh sudo systemctl add-wants graphical.target sshd.service
guest_ssh sudo bash -s -- "$SYSTEM_IMAGE:latest" < "$HERE/../switch-verified.sh"
guest_ssh sudo systemctl reboot
echo "rebooting; waiting for SSH"
sleep 5 # give the reboot time to actually drop the current SSH session
for _ in $(seq 180); do
  guest_ssh -q true 2> /dev/null && break
  sleep 2
done
guest_ssh -q true || die "no SSH on 127.0.0.1:$SSH_PORT after 6 minutes"
echo "up on $SYSTEM_IMAGE:latest"
