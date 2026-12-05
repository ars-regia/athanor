#!/usr/bin/env bash
# start.sh: boots dev.qcow2 in the transient user unit athanor-devvm, waits for SSH and
# reports what the guest got for graphics. On a host with the runner unit it also starts
# runner-watch.sh, which shuts the guest down when a self-hosted runner takes a job (#1774).
# The guest outlives this script and the terminal; stop it with `ssh.sh sudo poweroff` (clean) or
# `systemctl --user stop athanor-devvm` (power cut). Serial console: STATE/console.log,
# also reachable live at STATE/console.sock (console.sh) when SSH is not, and a QEMU
# monitor at STATE/monitor.sock (`socat - unix:$STATE/monitor.sock` or any client that
# speaks the QEMU HMP) for typing at the greeter or forcing a hostfwd by hand.
#
# QEMU runs under the user manager rather than as a child of this shell because the
# graphical session started by greetd hands its processes a seccomp filter and read-only
# /proc/sys and cgroups; the user manager is outside that sandbox, and the unit gives the
# VM a lifecycle of its own (systemctl --user status/stop, journalctl --user -u).
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source-path=SCRIPTDIR
source "$HERE/devvm.env"

[[ -f $STATE/dev.qcow2 ]] || die "$STATE/dev.qcow2 missing: run create.sh"
! systemctl --user -q is-active "$UNIT" || die "already running"

# virtio-vga-gl hands the guest a virgl 3D GPU rendered by the host's own GPU; both
# backends need a GL context on the host, which gtk takes from the session and egl-headless
# from the render node. RENDERNODE (e.g. /dev/dri/renderD128) names that node on a host with
# two GPUs: QEMU otherwise takes the first it finds, which on a hybrid laptop can be a
# nouveau GPU that rejects virgl's command buffers and takes QEMU down with it.
case $DISPLAY_BACKEND in
  gtk) display=(-display "gtk,gl=on") ;;
  egl-headless) display=(-display "egl-headless${RENDERNODE:+,rendernode=$RENDERNODE}" -spice "addr=127.0.0.1,port=$SPICE_PORT,disable-ticketing=on") ;;
  *) die "DISPLAY_BACKEND must be gtk or egl-headless, not $DISPLAY_BACKEND" ;;
esac

# umask 077 applies to qemu-system-x86_64 itself (bash -c ... exec replaces the shell, so
# the umask survives into it) and so to every unix socket it creates below: monitor.sock
# and console.sock come out user-only, the state directory's own permissions notwithstanding.
systemd-run --user --unit="$UNIT" --collect --quiet \
  --setenv=WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-}" --setenv=DISPLAY="${DISPLAY:-}" \
  bash -c 'umask 077; exec "$@"' bash qemu-system-x86_64 -name athanor-devvm \
  -machine q35 -accel kvm -cpu host -smp "$CPUS" -m "$MEMORY" \
  -drive "if=pflash,format=raw,readonly=on,file=$(ovmf_code)" \
  -drive "if=pflash,format=raw,file=$STATE/dev-vars.fd" \
  -drive "if=virtio,format=qcow2,discard=unmap,file=$STATE/dev.qcow2" \
  -netdev "user,id=n0,hostfwd=tcp:127.0.0.1:$SSH_PORT-:22" \
  -device "virtio-net-pci,netdev=n0,$NIC_PCI_ADDR" \
  -device virtio-rng-pci -device qemu-xhci -device usb-kbd -device usb-tablet \
  -device "virtio-vga-gl,max_outputs=$GPU_OUTPUTS" "${display[@]}" \
  -chardev "socket,id=devvm-console,path=$STATE/console.sock,server=on,wait=off,logfile=$STATE/console.log,logappend=on" \
  -serial chardev:devvm-console \
  -monitor "unix:$STATE/monitor.sock,server,nowait"

# A host with the runner unit also runs the runner guest: runner-watch.sh shuts this VM down
# when a self-hosted runner takes a job, for the VM's whole life (#1774). BindsTo ends the
# watch with the VM, and a watch that fails is started again. The user manager does not pass
# this shell's environment on: the variables the watch reads are handed over by name. A VM
# whose watch cannot start does not stay up.
if systemctl is-active --quiet athanor-runner.service; then
  watch_env=()
  for var in GH_TOKEN GITHUB_TOKEN GITHUB_REPOSITORY RUNNER_WATCH_INTERVAL RUNNER_WATCH_GRACE; do
    [[ -z ${!var:-} ]] || watch_env+=(--setenv="$var")
  done
  if ! systemd-run --user --unit="${UNIT%.service}-runner-watch" --collect --quiet "${watch_env[@]}" \
    -p BindsTo="${UNIT%.service}.service" -p After="${UNIT%.service}.service" \
    -p Restart=on-failure -p RestartSec=10 bash "$HERE/runner-watch.sh"; then
    systemctl --user stop "$UNIT"
    die "cannot start ${UNIT%.service}-runner-watch beside the VM: the VM is stopped"
  fi
fi

echo "booting; serial console in $STATE/console.log, live at console.sh"
for _ in $(seq 180); do
  systemctl --user -q is-active "$UNIT" || die "QEMU exited: journalctl --user -u $UNIT"
  guest_ssh -q true 2> /dev/null && break
  sleep 2
done
guest_ssh -q true || die "no SSH on 127.0.0.1:$SSH_PORT after 6 minutes"
echo "up: ssh.sh, or ssh -p $SSH_PORT $GUEST_USER@127.0.0.1"

# athanor-idle's timers blank and lock the session after 15 minutes and suspend the
# guest after 30, which hides the shell from the checks or stops SSH mid-run (#558); QEMU's
# system_wakeup does not bring the guest back. The guest user's own keys turn the three
# timers off, as on the maintainer's desktop (doc_lock_and_prompts.md), and athanor-idle
# follows them as they change (doc_session_daemons.md, SD3).
# shellcheck disable=SC2016 # expanded by the guest's shell
guest_ssh 'dir=${XDG_CONFIG_HOME:-$HOME/.config}/cosmic/com.system76.CosmicIdle/v1 &&
  mkdir -p "$dir" && for key in screen_off_time suspend_on_ac_time suspend_on_battery_time; do
    printf None > "$dir/$key" || exit 1; done' || die "cannot turn off the guest's idle timers"

# The render node is what a compositor needs; the renderer says whether the guest really
# draws on the host GPU (virgl) or fell back to software (llvmpipe).
guest_ssh ls -l /dev/dri
guest_ssh python3 - < "$HERE/gl_renderer.py"
