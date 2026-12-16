#!/usr/bin/env bash
# Run by .github/workflows/call-system-image.yml on the system image. Fails when a -symbolic icon
# name that Athanor's Rust sources look up does not resolve in Adwaita, AdwaitaLegacy or hicolor
# (#1604, forge/scripts/check_icon_names.py).
# Usage: check-image-icons.sh IMAGE
set -euo pipefail

[[ $# -eq 1 && -n $1 ]] || {
    echo "usage: ${0##*/} IMAGE" >&2
    exit 2
}
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

podman run --rm --network=none --volume "$ROOT/forge:/src/forge:ro,z" --volume "$ROOT/system:/src/system:ro,z" --entrypoint /usr/bin/python3 "$1" \
    -B /src/forge/scripts/check_icon_names.py /src
