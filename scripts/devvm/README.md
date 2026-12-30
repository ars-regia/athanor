# Development VM

Shell and application work does not need an image build and a desktop reboot for every
change. Pick the fastest tier that can show the change:

| Tier | Where                                                       | Turnaround | For                                                                                                   |
| ---- | ----------------------------------------------------------- | ---------- | ----------------------------------------------------------------------------------------------------- |
| A    | `nested.sh`: athanor-sulphur in a window on the host        | seconds    | an application's window (settings, the toolkit's examples) against the real compositor                |
| B    | this VM: the published image under KVM, `deploy.sh` into it | minutes    | anything that needs the real system: greetd and the session, units, sandboxing, polkit, `/usr` layout |
| C    | CI image build, `bootc upgrade` on the desktop              | hours      | the image itself, the kernel, drivers, what only real hardware shows                                  |

## Tier A

```sh
scripts/devvm/nested.sh ./target/debug/athanor-settings
```

athanor-sulphur detects the parent Wayland session and opens its own socket (`wayland-2`);
the script starts the command with that `WAYLAND_DISPLAY` and ends the compositor with it. The
client talks to the host's session bus and user services, not to an Athanor session. The
compositor grants the layer shell only to the units of its allow-list, so the bar, the dock and
the other surfaces of the shell need tier B or the shell rig (`forge/test/shell/rig.sh`).

## Tier B

```sh
scripts/devvm/create.sh            # once: fetch the newest ISO (5 GB), install it unattended (~5 min)
scripts/devvm/start.sh             # boot (~20 s to SSH), report the guest GL renderer, turn off the idle timers
scripts/devvm/ssh.sh               # a shell; ssh.sh CMD runs CMD
scripts/devvm/deploy.sh --restart-session \
  target/release/athanor-bar:/usr/bin/athanor-bar
scripts/devvm/ssh.sh sudo poweroff # stop (or: systemctl --user stop athanor-devvm)
scripts/devvm/reset.sh             # back to the freshly installed system
scripts/devvm/reset.sh --upgraded  # or to the saved disk on today's :latest (upgrade.sh --save)
```

- `create.sh [TAG]` installs `athanor-iso:TAG` (default `newest`, the highest run id in
  `$REGISTRY`) the way `forge/test/iso` does: the ISO unchanged, `devvm.ks` on a disk
  labelled `ATHANORKS`, selected with `inst.ks=` typed at GRUB's command line. The
  installed disk is `base.qcow2`, read-only from then on; the VM boots `dev.qcow2`, a
  qcow2 overlay on it that `reset.sh` recreates.
- The account is the host user's name, password equal to the name (for the greeter),
  passwordless sudo, and SSH with `~/.ssh/id_ed25519` (or a key generated in the state
  directory). This is a development VM only: SSH listens on `127.0.0.1:2222` alone.
  `devvm.ks` binds the host, `10.0.2.2` inside the guest, to the firewall's `home` zone,
  because `public` has no `ssh` (ADR-0089, ADR-0116). A base created before that binding
  loses SSH at the first boot of an image that carries ADR-0116's migration: once after
  every `reset.sh`, run `ssh.sh sudo firewall-cmd --permanent --zone=home --add-source=10.0.2.2`
  before booting such an image, or recreate the base with `create.sh`.
- `deploy.sh SRC:DEST...` installs local files at guest paths. `/usr` is read-only, so the
  first deploy of a boot runs `bootc usr-overlay`: **files under `/usr` vanish when the
  guest reboots**. `--restart-session` restarts greetd (you log in again),
  `--restart-unit U` restarts a system unit.
- QEMU runs in the user unit `athanor-devvm` (`journalctl --user -u athanor-devvm`), outside
  the sandbox greetd puts on the graphical session. The serial console goes to
  `console.log`, and live to `console.sock` (`scripts/devvm/console.sh`, a real
  bidirectional terminal for when SSH is unreachable -- a hung boot, a dead network,
  typing at a boot menu). QEMU's own monitor is at `monitor.sock`
  (`socat - unix:$STATE/monitor.sock`, or any client that speaks the QEMU HMP), for
  things the guest OS cannot do for itself, such as typing at the greeter with no
  keyboard focus or adding a one-off `hostfwd_add` if the network ever needs it. Both
  sockets are created user-only (`start.sh` sets `umask 077` on the QEMU process itself).
- Graphics: `virtio-vga-gl`, a virgl GPU rendered by the host GPU, shown in a GTK window.
  `DISPLAY_BACKEND=egl-headless` renders without a window and serves the screen with SPICE
  on `127.0.0.1:5930`; that is what an agent verifying the image uses, because it has no
  graphical session, and the screen is then watched with a SPICE client
  (`nix profile add nixpkgs#virt-viewer`, `remote-viewer spice://127.0.0.1:5930`). `start.sh` prints the guest's OpenGL renderer (`gl_renderer.py`,
  surfaceless EGL, since the greeter runs without Xwayland): `virgl (zink ...)` is the
  host GPU, `llvmpipe` would be software. On a host with two GPUs, `RENDERNODE` names
  the render node egl-headless draws on (`RENDERNODE=/dev/dri/renderD128 start.sh`): a
  hybrid laptop whose second GPU runs nouveau crashed QEMU when virgl drew on it.
- `screenshot.sh [DEST]` saves a PNG of the logged-in session (default `./screenshot.png`).
  QEMU's `screendump` monitor command does not work with `virtio-vga-gl`
  (`Error: no surface`); the working way is `grim`, already in the image, run inside the
  guest as the session user against its own compositor socket and streamed back over SSH
  -- `screenshot.sh` is exactly that. To shoot the greeter instead (before login, a
  different user and compositor), run `grim` as `greetd`, e.g.
  `ssh.sh sudo -u greetd env XDG_RUNTIME_DIR=/run/user/967 WAYLAND_DISPLAY=wayland-1 grim /tmp/greeter.png`
  then copy it off with `ssh.sh cat /tmp/greeter.png > greeter.png` (the greeter's uid can
  differ; `ssh.sh id -u greetd` confirms it).
- `upgrade.sh` switches the guest to `$SYSTEM_IMAGE:latest` (`$REGISTRY/athanor-system` by
  default) and reboots into it, then waits for a new boot id; a guest already on the digest
  `:latest` names is left as it is. The reboot is scheduled two seconds ahead, as
  `acceptance/lib.sh#reboot_guest` does, because a direct `systemctl reboot` could drop SSH
  before it returned (#1976). `upgrade.sh --save` then keeps the upgraded disk as
  `upgraded.qcow2`, with its UEFI variables, its `known_hosts` and the digest, and
  `reset.sh --upgraded` starts the next run from it while `:latest` names the same digest,
  so a run pulls the system image (about 2.8 GB) and reboots for it only when a new one
  was published. `--save` powers the guest off, saves everything on its disk, a `deploy.sh`
  change included, and starts it again on a fresh overlay of the saved disk: run it on a
  guest just reset. `create.sh` deletes the saved disk with the base it replaces. `bootc upgrade` cannot do the switch on its own: the ISO's
  kickstart (`osbuild-base.ks`, generated by bootc-image-builder and included by `devvm.ks`) pins the guest to the run-id tag it was installed from, and upgrade only
  re-pulls that same tag.
  Unlike a product install, where sshd is off and the switch to Fedora 45 turns off an sshd
  the image's default `/etc` enabled (ADR-0142), the guest keeps SSH across every switch:
  `devvm.ks` and, for a guest installed before it did, `upgrade.sh` and `local-image.sh
  --push-to-vm` add `graphical.target.wants/sshd.service`, a link the image's default `/etc`
  lacks and bootc's merge therefore keeps (ADR-0142 point 3, #1677). The tooling needs SSH;
  the image is not changed for it.
- `a11y-bus.sh` is sourced by every script that reads a Sal surface over AT-SPI, which joins the
  accessibility bus only while `org.a11y.Status IsEnabled` is true: `a11y_on [USER]` saves the
  bus's value once and sets it true, `a11y_restore [USER]` puts it back (nothing saved or the bus
  gone: nothing to do), and each script calls the second from its exit path. `USER` is the
  account of the bus (`greetd` for the greeter's); empty is the SSH user. No script of `scripts/devvm` sets the
  property any other way. A run killed with SIGKILL leaves it true until the guest reboots.
- `layout-acceptance.sh [stage...]` deploys the stage 1c layout crates from
  `.scratch/shell-rig/bin` (build them with `forge/test/shell/rig.sh build-layout`) and runs
  acceptance item 10 of `doc_shell.md` in the VM's session: the first-session default,
  rotation, live presets, a rejected document, a mandatory key added mid-session, memory,
  and the crash loop. Screenshots land in `.scratch/layout-acceptance/`; the script checks
  the panel configuration, so look at them: they are the only check of what the panel draws.
- `bar-acceptance.sh [stage...]`: athanor-bar under its real unit (package 2b.2):
  Type=notify, the confinement against glycin's sandbox, PSS within 64 MB, an output that
  comes and goes (needs `GPU_OUTPUTS=2`, the default), and the crash-loop fallback to the
  vendor layout. It also deploys the dock, whose band the scheme and accent stages read, and
  `cosmic-variants.json`. Build the binaries first with `forge/test/shell/rig.sh build-bar`
  and `build-dock`.
- `dock-acceptance.sh [stage...]`: athanor-dock under its real unit (package 2c):
  Type=notify, its confinement (MemoryDenyWriteExecute, `@system-service`, AF_UNIX only,
  Landlock without `/tmp` or `/dev/dri`) and the favourites file, PSS within 48 MB, a
  pinned entry launched from the dock behind a security context (item 8, pressed through
  `dock_press.py`; the session's favourites are restored afterwards), an output that comes
  and goes (needs `GPU_OUTPUTS=2`, the default), and the crash-loop fallback to
  the vendor layout. Build the binary first with
  `forge/test/shell/rig.sh build-dock`. COSMIC's own dock keeps running beside it.
- `notifications-acceptance.sh [stage...]`: athanor-bar and athanor-shelld under their real
  units on a private bus (package 2b.3): the daemon admits the bar's List, a notification
  sent while the bar is down shows after its restart (item 9), popups across an output that
  comes and goes (needs `GPU_OUTPUTS=2`), and PSS within 64 MB with notifications held.
  Build both binaries first with `forge/test/shell/rig.sh build-bar` and `build-shelld`.
  Screenshots land in `.scratch/notifications-acceptance/`; look at them.
- `shield-acceptance.sh [stage...]`: the trust shield of athanor-bar under its real unit
  (package 2b.5), on fixed trust states from `forge/test/shell/trust_state.py` with the
  update units masked for the run: the sheet opens and closes (`sheet`), the bar trusts the
  state athanor-update answers with (`state`), the sheet offers "Restart to update" and
  "Go back to the previous version" only when the state allows them (`actions`), and a
  machine with no check for 15 days reads "Not verified yet" (`stale`). `deploy` installs a
  locally built athanor-bar and athanor-update (`forge/test/shell/rig.sh build-bar`, and
  `rig.sh cargo build --locked --release -p athanor-update`); without it the stages read the
  image's. `cleanup` unmasks the units and republishes the real state.
  Screenshots land in `.scratch/shield-acceptance/`.
- `compositor-acceptance.sh [stage...]` deploys `cc-probe` from `.scratch/shell-rig/bin`
  (build it with `forge/test/shell/rig.sh build-compositor-client`) and checks, in the VM's
  session, the launch of package 2a (`doc_bar.md`, BR2 and BR3): an application on its own
  restricted socket in a transient unit, and a `Terminal=true` entry through
  `xdg-terminal-exec`, whose screenshot lands in `.scratch/compositor-acceptance/`.
- `lock-acceptance.sh [stage...]` checks the session lock of LP18 step 3,
  `athanor-lock.service`, and the polkit agent of release 0.9 on the image as installed
  (`doc_lock_and_prompts.md`, ADR-0115): the unit and its presets, the sleep inhibitor,
  `loginctl lock-session` and Super+Escape, a wrong password (seen in PAM's journal line) and a
  right one over athanor-unlockd's socket, the four style variants, logind's Unlock, ten
  crashes while locked, a stop and a start, refused peers of the helper, the idle lock, no
  typed password in the journals and no core dump, the compositor's grants (after
  `debug-on` and a new sign-in), `pkexec true` answered in athanor-polkit-agent's dialog with the user's pam_faillock tally
  present, and six cancelled prompts that must record no failure (the stage refuses to start
  within two failures of `deny=`, so it never locks the account). Before each cancel it
  checks only that a helper is alive, 2 s after the prompt opened: no state or log line shows
  that the helper is asking for the password. "Locked" is logind's LockedHint, which the lock
  sets at the request, and the lock's `locked` journal line, which it logs when the compositor
  confirms the lock; the screenshots in `.scratch/lock-acceptance/` are the only check of what
  the compositor draws; look at them. `lockout` (about 12 min) runs only when named.
  The login creates the tally, so `polkit` fails on images built before #445 merged
  (#144), and `cancel` fails until #447 is fixed. `lock-acceptance.sh polkit` is the polkit
  criterion of #144. Log in at the greeter first.
- `usbguard-acceptance.sh [stage...]` checks usbguard-dbus (#1650; `doc_disks.md` DK20 D and
  spike S6) on an image built with `local-image.sh --push-to-vm forge/specs/athanor-system-config`:
  the package, its preset and its hardening drop-in, upstream's polkit defaults, a QEMU
  `usb-storage` stick attached through `monitor.sock` blocked, allowed once and always after
  the password, blocked while locked, a `usb-kbd` and a `usb-hub` allowed when added unlocked
  and blocked when added while locked, a keyboard and its hub allowed again when they come back
  while locked, every device as it was after the daemon restarts while locked, a stick behind a
  `usb-hub`, the unit's exposure, and after a reboot, which ends the session; then, at the greeter, a non-wheel account (`uma`, 1007) is
  signed in and removed again. RECORDED lines are results the criteria keep without gating;
  the exit trap unplugs the devices it added, removes the rules of the sticks and the account,
  and unlocks the session, without its password, only when it was unlocked before the stages.
  Screenshots land in `.scratch/usbguard-acceptance/`. With nobody signed in, it signs the VM's
  user in at the greeter itself.
- `usbguard-config-acceptance.sh [stage...]` checks that Athanor's `usbguard-daemon.conf` and
  `rules.conf` are in force (#1948): `before` records, on the published image, what the daemon
  runs on; on an image built with `local-image.sh --push-to-vm forge/specs/athanor-system-config`, the files
  equal Athanor's, the daemon blocks a `usb-kbd` and a `usb-hub` added at the greeter and allows
  them after the wheel user signs in, a permanent decision on either is refused with the rule
  files unchanged, and `upgrade` records which files an update replaced (run twice, the
  second time after `edit`). The script's header gives both runs. It signs accounts in at the
  greeter itself; the exit trap removes the devices and the account it added.
- `session-acceptance.sh [stage...]` checks the other two criteria of #144 and the
  libadwaita criterion of #157 in the real session. `volume`: athanor-osd is active and the retired
  cosmic-settings-daemon is not, and on a null sink the script makes with `pactl`
  (the VM has no sound device) three volume-up presses raise and three volume-down presses
  lower the volume `wpctl` reads, with no "panicked" in athanor-osd's journal. `portal`:
  Flatpak org.gnome.TextEditor (installed from Flathub on the first run), its host access
  dropped by a user override that the cleanup resets (the stage refuses to start over an
  existing one), opens a file of the home directory through the file chooser, which the
  document portal must export under `$XDG_RUNTIME_DIR/doc/by-app/<app id>/`, and a typed
  character saved with Ctrl+S must change the file. Keys come from `keyboard_type.py`, which knows
  `@volup`, `@voldown` and `@mute`. The chooser has no log line, so the stage waits a fixed
  time for it; the screenshots in `.scratch/session-acceptance/` are the only check of what
  is drawn. `scheme`: with `color-scheme` set to `default`, `prefer-dark` and `default`
  again, the Settings portal answers 0, 1 and 0, and a libadwaita window (`adw_scheme.py`,
  copied into `$XDG_RUNTIME_DIR`) turns light, dark and light again. The window runs with
  `GSETTINGS_BACKEND=memory`, so only the portal can turn it dark; the user's value is
  restored. Log in at the greeter first.
- `greeter-acceptance.sh [stage...]` checks items 23 and 24 of `doc_lock_and_prompts.md`
  section 5 on the greeter itself (LP19), by typing through `keyboard_type.py` and reading
  the greeter's AT-SPI tree as `greetd` (`greeter_probe.py`). It wants a freshly installed
  VM at the greeter with nobody logged in, and it reboots and restarts greetd. `accounts`
  creates `ada`, `bea` (expired), `cy` (locked), `dan`, `svc` (nologin) and `run` (uid 63893),
  each with the password of its name; `list` and `order` read the order of the cards before
  and after `dan` and `ada` sign in and out and the guest reboots; `fallback` sets
  `lastlog2.db` to mode 0600 and expects the journal's one line about the name order;
  `refused` reads PAM's expiry message for `bea` and the ordinary failure for `cy`; `timing`
  runs 20 wrong passwords each as `nobody-here` and `dan` under "Other user", 4 at a time with
  `faillock --user dan --reset` between, and compares the failure text and the medians of the
  seconds to it against the interquartile range of the first (the bound is provisional until
  the first run measures it); `hidden`, `names` and `keyboard` are item 24. `deadkeys` sets the system keyboard to
  `us(intl)` through localed, reads the greeter's layout chip, and signs `eve`, whose password is
  "café", in through "Other user" with é typed as the dead acute and e (T8 of the plan of
  2026-11-26); it puts the keyboard back and restarts greetd, also when it fails. The other cards
  of the list, the VM's own user among them, are ignored. Orca is not run: the greeter has no
  `athanor-a11y` yet, so `names` reads the cards' accessible names, which Orca would read.
  The list is read from the AT-SPI tree, so it needs the greeter on greetd's accessibility
  bus, which Sal joins once `org.a11y.Status IsEnabled` is true there: each probe sets it first (`a11y-bus.sh`, which the cleanup undoes); the screenshots in `.scratch/greeter-acceptance/` are the only check of what is drawn.
  `cleanup` removes the accounts and the settings the stages made, and is not part of a run.
- `default-session-acceptance.sh [stage...]` checks items 9 to 15 and 17 to 19 of
  `doc_session.md` section 5 (the own compositor's session, the greeter's only one) and answers section 4, questions 11 and 13. It signs a test account, `pia`,
  in at the greeter through `keyboard_type.py` and `greeter_probe.py`;
  `session_window.py` is the GTK4 field item 14 types into, the window holding item 10's
  idle inhibitor and the windows question 11 activates. `default` checks that the
  greeter shows no session menu, starts the session and checks its units and the end state; `kill`, `exit`,
  `gate`, `ready`, `magnifier`, `filter` and `localed` break the start with SIGKILL, a
  drop-in under `/run/systemd/user`, a GNOME key, a dconf mode, a screen filter record, a
  bind mount or a masked `systemd-localed`, and time the greeter's return or the hand-off to
  the recovery console; `keyboard` sets the system keyboard and puts it back; `linger`
  kills the session's script and checks the next sign-in's cleanup; `boot` reboots. The trap puts
  back every change a stage made, and names any it could not. Item 17's case of the greeter's
  magnifier is not run while the greeter sends no `ATHANOR_A11Y`. `cleanup` removes the
  account and is not part of a run.
- `resolver-acceptance.sh [stage...]` checks athanor-resolver.service and its polkit action
  `os.athanor.resolver.set` (`doc_settings.md` SE9, decision 9; #1622, criteria 9 to 16) on
  an image built with `local-image.sh --push-to-vm forge/specs/athanor-resolver`: the
  package, activation with no capability, the polkit defaults and refusals, each choice
  reloaded into systemd-resolved without a restart, refused inputs, a reboot and the probes.
  It may log the guest user in through greetd's `initial_session`; the trap puts greetd
  back, removes its second user and resets the guest to Quad9.
- Settings are in `devvm.env` and are overridden from the environment: `CPUS=4`,
  `MEMORY=8G`, `DISK_GIB=40`, `GPU_OUTPUTS=2` (the second head starts disconnected, so
  every other stage sees one output; `bar-acceptance.sh hotplug` is the one that needs
  it), `SSH_PORT`, `ISO_TAG`, `REGISTRY`. State (ISO, disks, logs)
  is in `${XDG_DATA_HOME:-~/.local/share}/athanor-devvm`: about 6 GB of ISO and up to
  `DISK_GIB` of disk.
- Needs `qemu-system-x86_64` with the virtio-gpu-gl device, `qemu-img`, OVMF, `skopeo`,
  `jq`, `mkfs.ext4`. OVMF is looked up in `OVMF_DIR` first, then under `/usr/share`: on an
  image-based host, such as an Athanor laptop, QEMU and the firmware can come from Nix:
  `nix profile add nixpkgs#qemu_kvm`, then
  `export OVMF_DIR=$(nix build --no-link --print-out-paths nixpkgs#OVMF.fd)/FV` in the shell
  that runs `create.sh` and `start.sh`, since both look the firmware up. Nix's QEMU loads
  Nix's Mesa, which looks for its drivers where NixOS keeps them. Outside NixOS, the commands
  below hand that Mesa to QEMU through the user manager and clear it once QEMU runs, so no
  other user service inherits it:

  ```sh
  m=$(nix build --no-link --print-out-paths nixpkgs#mesa)
  vars=(GBM_BACKENDS_PATH=$m/lib/gbm LIBGL_DRIVERS_PATH=$m/lib/dri
    __EGL_VENDOR_LIBRARY_DIRS=$m/share/glvnd/egl_vendor.d)
  systemctl --user set-environment "${vars[@]}"
  scripts/devvm/start.sh
  systemctl --user unset-environment "${vars[@]%%=*}"
  ```

### Resources

The self-hosted runner guest takes 8 vCPUs and 12 GB (`scripts/runner/runner.env`), this
VM 4 vCPUs and 8 GB: both together leave the desktop about 11 GB on a 31 GB host. On a host
where `athanor-runner.service` is active, `start.sh` also starts `runner-watch.sh` in the user
unit `athanor-devvm-runner-watch`: when a self-hosted runner takes a job, or the runners' state
cannot be read three times in a row, it shuts the guest down through the QEMU monitor, and
stops `athanor-devvm` if the guest is still up two minutes later (#1774). Its log is
`journalctl --user -u athanor-devvm-runner-watch`. A runner unit started after the VM is not
watched: start the runner first, or restart the VM.

### What the VM can and cannot show

Verifiable in the VM: boot, greetd and the greeter, the session and its units, the
applications, D-Bus and polkit, systemd sandboxing, SELinux and Landlock denials, updates
of `/usr` content, Mesa on a virtual GPU (virgl).

Hardware only (tier C): NVIDIA and nouveau drivers and GPU-specific rendering,
Bluetooth, Wi-Fi, audio devices, suspend and power management, firmware and Secure Boot
with the project keys, TPM-bound secrets, multi-monitor and HiDPI panels, the kernel's
behaviour on the real CPU and disks.
