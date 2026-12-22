#!/usr/bin/env bash
# nested.sh CMD [ARGS...]: tier A. Runs athanor-sulphur as a window of the current Wayland
# session and CMD inside it, with the WAYLAND_DISPLAY of the compositor's own socket. The
# compositor ends with CMD. ATHANOR_SULPHUR names another build of it.
set -euo pipefail

[[ $# -ge 1 ]] || { echo "usage: nested.sh CMD [ARGS...]" >&2; exit 2; }
[[ -n ${WAYLAND_DISPLAY:-} ]] || { echo "error: no WAYLAND_DISPLAY: run it from a Wayland session" >&2; exit 1; }
log=$(mktemp)
"${ATHANOR_SULPHUR:-athanor-sulphur}" > "$log" 2>&1 &
compositor=$!
trap '[[ -z $(jobs -pr) ]] || kill "$compositor"; rm -f "$log"' EXIT
# The compositor logs `socket="wayland-N" ... listening` once it accepts clients.
socket=
for _ in $(seq 100); do
    socket=$(sed -n '/listening/s/.*"\(wayland-[0-9]*\)".*/\1/p' "$log")
    [[ -z $socket && -n $(jobs -pr) ]] || break
    sleep 0.1
done
[[ -n $socket ]] || { echo "error: athanor-sulphur does not listen:" >&2; cat "$log" >&2; exit 1; }
WAYLAND_DISPLAY=$socket "$@"
