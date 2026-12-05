#!/usr/bin/env bash
# runner-watch.sh: keeps the dev VM off the host while a self-hosted runner runs a job (#1774).
# The 31 GB host does not run the 12 GB runner guest and the 8 GB dev VM together; the
# acceptance guard (acceptance/lib.sh, guard_no_ci) checks only the VM's start. start.sh runs
# this in a user unit bound to the VM's, on a host with the runner unit: every
# RUNNER_WATCH_INTERVAL seconds (default 30) it reads the runners, and when one is busy, or
# their state cannot be read three times in a row, it shuts the guest down through the QEMU
# monitor (ACPI, as the power button) and stops the VM's unit if the guest is still up after
# RUNNER_WATCH_GRACE seconds (default 120). It ends when the VM's unit does.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"

interval=${RUNNER_WATCH_INTERVAL:-30}
grace=${RUNNER_WATCH_GRACE:-120}
repo=${GITHUB_REPOSITORY:-ars-regia/athanor}

vm_up() { systemctl --user -q is-active "$UNIT"; }

stop_vm() {
  echo "runner-watch: $1; shutting the dev VM down" >&2
  if ! python3 -I -c 'import socket, sys
s = socket.socket(socket.AF_UNIX)
s.settimeout(5)
s.connect(sys.argv[1])
s.sendall(b"system_powerdown\n")' "$STATE/monitor.sock"; then
    echo "runner-watch: the QEMU monitor did not take the request; stopping $UNIT" >&2
    systemctl --user stop "$UNIT"
    exit 0
  fi
  local waited=0
  while vm_up; do
    if ((waited >= grace)); then
      echo "runner-watch: the guest is still up after ${grace}s; stopping $UNIT" >&2
      systemctl --user stop "$UNIT"
      break
    fi
    sleep 1
    waited=$((waited + 1))
  done
  exit 0
}

# A read that hangs counts as a failed one: timeout ends it.
unread=0
while vm_up; do
  if busy=$(timeout 20 gh api "repos/$repo/actions/runners" --jq '[.runners[] | select(.busy)] | length') &&
    [[ $busy =~ ^[0-9]+$ ]]; then
    unread=0
    [[ $busy -eq 0 ]] || stop_vm "$busy self-hosted runner(s) busy"
  else
    unread=$((unread + 1))
    echo "runner-watch: the runner state could not be read ($unread of 3): '${busy:-}'" >&2
    [[ $unread -lt 3 ]] || stop_vm "the runner state could not be read three times in a row"
  fi
  sleep "$interval"
done

# The loop ends when the VM's unit is no longer active. A state that is neither inactive nor
# failed is an error of the user manager, not a stopped VM: the watch fails, and says so.
if state=$(systemctl --user is-active "$UNIT"); then
  state=active
fi
case $state in
  inactive | failed) echo "runner-watch: $UNIT is $state; the watch ends" >&2 ;;
  *)
    echo "runner-watch: $UNIT is '$state', not stopped; the VM may be running unwatched" >&2
    exit 1
    ;;
esac
