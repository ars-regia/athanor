#!/usr/bin/env bash
# Run by .github/workflows/call-system-image.yml on the system image. Fails when IMAGE lacks the
# session lock or the polkit agent (athanor-lock with athanor-unlockd's socket, LP18 step 3;
# athanor-idle; athanor-osd; athanor-polkit-agent on polkit's socket helper, LP18 step 5, ADR-0115), when anything would
# start the retired cosmic-settings-daemon (SD22 step 8), when mono audio's schema
# org.athanor.desktop.audio is missing, when athanor-portals.conf routes an interface to a
# backend that cannot serve it or gives FileChooser none (Open and Save in Flatpak applications,
# #144), when the root greeter daemon is enabled, when the GSettings schemas do not compile
# strictly or no longer read back the appearance defaults (#472), when a font directory has no
# valid system cache, or when the image's /etc/usbguard files are not Athanor's (#1948)
# (forge/scripts/check_image_session.py).
# Usage: check-image-session.sh IMAGE
set -euo pipefail

[[ $# -eq 1 && -n $1 ]] || {
    echo "usage: ${0##*/} IMAGE" >&2
    exit 2
}
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

podman run --rm --network=none --volume "$ROOT/forge:/forge:ro,z" --entrypoint /usr/bin/python3 "$1" \
    /forge/scripts/check_image_session.py /
