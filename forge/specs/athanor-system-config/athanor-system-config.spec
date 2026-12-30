%global debug_package %{nil}
%global __requires_exclude ^kernel-rt$
Name:           athanor-system-config
Version:        1.0.0
Release:        %{?autorelease}%{!?autorelease:76.fc45%{?athanor_content}}
Summary:        Athanor OS athanor-system-config
License:        GPL-3.0-or-later
URL:            https://github.com/ars-regia/athanor
BuildArch:      noarch

Requires: greetd greenboot systemd-ukify nodejs
# athanor-greeter-session execs athanor-sulphur --greeter (doc_own_stack.md OS21), which a
# build of athanor-sulphur without the greeter's mode refuses: every boot would end at R1.
Requires: athanor-sulphur(greeter-mode)
# athanor-greeter-client builds the greeter's sandbox with bwrap and filters its system
# bus through xdg-dbus-proxy.
Requires: bubblewrap xdg-dbus-proxy
# The session lock and the idle daemon are guard units of the session that
# athanor-session.target wants (doc_lock_and_prompts.md, LP18 step 3; doc_session_daemons.md,
# SD22).
Requires: athanor-lock athanor-idle
# Core UI andDaemons
Requires: athanor-greeter-ui
Requires: athanor-calmo
Requires: xdg-desktop-portal-athanor
Requires: usbguard usbguard-dbus bolt
# athanor-usbguard-policy reads logind through Gio.
Requires: python3-gobject-base
# athanor-uki-enroll reads the LUKS2 header, the Secure Boot state and PCR 7.
Requires: cryptsetup mokutil python3 systemd
# athanor-flatpak-update runs flatpak against the Flathub remote this package ships.
Requires: flatpak
# The appearance store: the GNOME schemas the vendor defaults override, and the icon theme
# they name (doc_visual_language.md, VL4; doc_session_daemons.md, SD16).
Requires: gsettings-desktop-schemas adwaita-icon-theme
# 90_athanor-network.gschema.override sets a key of gvfs's org.gnome.system.wsdd schema.
Requires: gvfs

%description
Provides athanor-system-config for Athanor OS.

%prep
# Nothing to prep

%build
# Nothing to build

%install
mkdir -p %{buildroot}
cp -a %{_sourcedir}/usr %{buildroot}/
cp -a %{_sourcedir}/etc %{buildroot}/

mkdir -p %{buildroot}/usr/share/athanor-system-config/flatpak-no-triggers
mv %{buildroot}/etc/usbguard/usbguard-daemon.conf %{buildroot}/usr/share/athanor-system-config/usbguard-daemon.conf
# The usbguard package owns /etc/usbguard/rules.conf: system/Containerfile installs Athanor's (#1948).
rm %{buildroot}/etc/usbguard/rules.conf
mv %{buildroot}/etc/greenboot/greenboot.conf %{buildroot}/usr/share/athanor-system-config/greenboot.conf

%files
%dir /usr/share/athanor-system-config
/usr/share/athanor/i18n/LINGUAS
%attr(0755,root,root) /usr/bin/athanor-greeter-session
%attr(0755,root,root) /usr/bin/athanor-uki-enroll
%attr(0755,root,root) /usr/libexec/athanor-greeter-client
%attr(0755,root,root) /usr/libexec/athanor-flatpak-update
%attr(0755,root,root) /usr/libexec/athanor-flatpak-triggers
%attr(0755,root,root) /usr/libexec/athanor-usbguard-internal
%attr(0755,root,root) /usr/libexec/athanor-usbguard-policy
%attr(0755,root,root) /usr/libexec/athanor-usbguard-start
%dir /usr/libexec/athanor
/usr/libexec/athanor/session-import-names
/usr/libexec/athanor/session-environment
/usr/lib/systemd/system/athanor-usbguard-internal.service
/usr/lib/systemd/system/athanor-usbguard-policy.service
%dir /usr/lib/systemd/system/usbguard.service.d
/usr/lib/systemd/system/usbguard.service.d/50-athanor-start.conf
%dir /usr/lib/systemd/system/usbguard-dbus.service.d
/usr/lib/systemd/system/usbguard-dbus.service.d/50-athanor-hardening.conf
%dir /usr/share/athanor-system-config/flatpak-no-triggers
/usr/lib/systemd/system/athanor-flatpak-triggers.service
/usr/lib/tmpfiles.d/athanor-flatpak.conf
/usr/lib/tmpfiles.d/athanor-usbguard.conf
/usr/lib/systemd/system/athanor-flatpak-update.service
/usr/lib/systemd/system/athanor-flatpak-update.timer
/usr/lib/systemd/user/athanor-flatpak-update-user.service
/usr/lib/systemd/user/athanor-flatpak-update-user.timer
/usr/lib/systemd/user-preset/80-athanor-system-config.preset
/usr/share/flatpak/remotes.d/flathub.flatpakrepo
%dir /usr/lib/systemd/system/greetd.service.d
/usr/lib/systemd/system/greetd.service.d/10-athanor-wantedby.conf
/usr/lib/systemd/system-preset/80-athanor-system.preset
/usr/lib/tmpfiles.d/10-athanor-greetd.conf
/usr/lib/environment.d/50-athanor-desktop.conf
/usr/share/glib-2.0/schemas/org.athanor.desktop.a11y.gschema.xml
/usr/share/glib-2.0/schemas/org.athanor.desktop.appearance.gschema.xml
/usr/share/glib-2.0/schemas/org.athanor.desktop.background.gschema.xml
/usr/share/glib-2.0/schemas/org.athanor.desktop.idle.gschema.xml
/usr/share/glib-2.0/schemas/org.athanor.desktop.night-light.gschema.xml
/usr/share/glib-2.0/schemas/90_athanor-appearance.gschema.override
/usr/share/glib-2.0/schemas/90_athanor-network.gschema.override
/usr/share/athanor-system-config/greetd.toml
/usr/share/athanor-system-config/session-import
/usr/share/athanor-system-config/usbguard-daemon.conf
/usr/share/athanor-system-config/greenboot.conf
%attr(0755,root,root) /etc/greenboot/check/required.d/10-greetd-running.sh
%config(noreplace) /etc/security/limits.d/99-athanor-realtime.conf
%config(noreplace) %attr(0600,root,root) /etc/usbguard/rules.d/10-athanor-baseline.conf

%changelog
* Sat Dec 19 2026 Athanor Forge <forge@athanor.os> - 1.0.0-80
- Installs /usr/share/athanor/i18n/LINGUAS, the languages Athanor's own surfaces are translated into,
  which athanor_i18n::shipped_languages reads (doc_languages.md LN16; #1617)

* Sat Dec 19 2026 Athanor Forge <forge@athanor.os> - 1.0.0-79
- Ships the GSettings schema org.athanor.desktop.night-light with enabled, temperature, from, to
  and until, which the bar reads and sends to athanor-sulphur as the colour transform
  (doc_session_daemons.md, SD3; doc_own_stack.md, decision 37; #136).

* Fri Dec 18 2026 Athanor Forge <forge@athanor.os> - 1.0.0-78
- Sets the vendor default of org.gnome.desktop.interface enable-hot-corners to false, which the
  overview's hot corner reads (doc_overview.md OV14, decision 8; #1587).

* Sun Dec 13 2026 Athanor Forge <forge@athanor.os> - 1.0.0-77
- Ships athanor-flatpak-update-user.timer and its service, enabled for every user by a user
  preset (doc_software.md, SW15, #1646). The service runs athanor-flatpak-update --user, which
  skips a metered connection as the system run does; the script defaults to --system.

* Wed Nov 04 2026 Athanor Forge <forge@athanor.os> - 1.0.0-76
- Fedora 45 base: the release takes the fc45 dist tag, and the cosmic-comp requirement names
  Athanor's fc45 build, which Fedora's own 1.11.0-2.fc45 does not satisfy.
- Follow the rename of athanor-compositor to athanor-sulphur (ADR-0134): its crate,
  binaries, user unit, session script and data directory.

* Sun Nov 01 2026 Athanor Forge <forge@athanor.os> - 1.0.0-75
- The comments of the import list and of athanor-desktop say that the end of the session
  unsets only the names of the display (doc_session.md, SN2, #825).

* Thu Oct 29 2026 Athanor Forge <forge@athanor.os> - 1.0.0-74
- The supervisor of the screen locker and the idle daemon moves out of athanor-desktop into
  /usr/libexec/athanor/session-components, which athanor-desktop and the own compositor's
  session source (doc_session.md, SN15). It runs cosmic-greeter in
  cosmic-greeter-locker.scope and cosmic-idle in cosmic-idle.scope, checks its anchor every
  200 ms and stops both scopes once the anchor is gone.
- athanor-session stops athanor-compositor.service, where its package is installed, and
  both scopes, and removes ATHANOR_OWN_COMPOSITOR and XKB_DEFAULT_* from the user manager:
  what a session on the own compositor killed before its exit handler leaves (SN15).
- athanor-desktop reads the import list through the function of
  /usr/libexec/athanor/session-import-names, which the own compositor's session sources too,
  so that both sessions parse and refuse the list the same way (doc_session.md, SN2 and SN15).
- athanor-session's exports of the user's language, region and cursor move into the function
  of /usr/libexec/athanor/session-environment, which the own compositor's session sources
  too, so that both sessions export the same values (doc_session.md, SN2 and SN15 step 4).

* Thu Oct 29 2026 Athanor Forge <forge@athanor.os> - 1.0.0-73
- athanor-session exports LANG and LANGUAGE from the user's AccountsService languages,
  the LC_* formats of the GSettings region when it differs from LANG, and XCURSOR_SIZE and
  XCURSOR_THEME from the GNOME interface keys; the import list carries them into the user
  manager (doc_session.md SN2 and SN13 step 2; doc_languages.md LN6 and LN7;
  doc_accessibility.md AX9). Each AccountsService call is bounded to 2 s. LN7's
  athanor-first-run apply-handoff comes with that command (doc_first_run.md, step 4).

* Thu Oct 29 2026 Athanor Forge <forge@athanor.os> - 1.0.0-72
- The variables athanor-desktop imports into the user manager are listed in one file,
  /usr/share/athanor-system-config/session-import, which the readiness gate of
  athanor-system-services reads to unset them at the end of the session
  (doc_session.md, SN2 and SN13 step 1). The list is unchanged. athanor-desktop skips blank,
  whitespace-only and indented comment lines, drops a CRLF ending, validates each name and
  refuses an empty list, so systemctl never imports the whole environment.

* Sat Oct 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-71
- athanor-greeter-client masks nvidia-modprobe with /usr/bin/true instead of /dev/null:
  bwrap's read-only remount of devtmpfs is refused to xdm_t, and the greeter never started
  on the -nvidia images.

* Sat Oct 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-70
- athanor-usbguard-internal reads a device's interfaces from its raw descriptors, every
  alternate setting and configuration included, as USBGuard matches them: its rules admitted no
  Bluetooth adapter or webcam, and a root hub never settled (#567).

* Fri Oct 16 2026 Athanor Forge <forge@athanor.os> - 1.0.0-69
- athanor-greeter-client binds /sys/module/nvidia and masks nvidia-modprobe in the greeter's
  sandbox: without the module directory the NVIDIA driver ran the setuid helper, which
  no-new-privileges refuses, and the greeter rendered in software (#535).

* Thu Oct 15 2026 Athanor Forge <forge@athanor.os> - 1.0.0-68
- Turn off gvfs's WS-Discovery browsing: org.gnome.system.wsdd display-mode defaults to
  disabled, so opening the Network location no longer starts wsdd listening on UDP 3702. The
  image ships no gvfs-smb, and gvfs's network backends are not used (doc_files.md, FM15; #509).
  Requires gvfs, whose schema the override sets.

* Thu Oct 15 2026 Athanor Forge <forge@athanor.os> - 1.0.0-67
- athanor-session starts cosmic-comp with --keep-shortcuts. With athanor-desktop as its
  command cosmic-comp ran as a kiosk and loaded no key bindings: no launcher on Super, no
  volume keys, no custom shortcut (#144).

* Thu Oct 15 2026 Athanor Forge <forge@athanor.os> - 1.0.0-66
- athanor-usbguard-internal records a USB device only when two consecutive passes read the
  same configuration, interfaces and interface classes, so a device reconfigured while it is
  read is read again rather than skipped (#490). A device that does not settle within the
  ten-second bound, unreadable, unconfigured or changing, is recorded as pending in
  /var/lib/athanor/usbguard-internal.pending by port, ids and serial: the next boots read only
  that port and admit only the same device, never one connected since. After three runs the
  marker is written and the journal names the devices left blocked.
  athanor-usbguard-internal.service bounds its start at 30 seconds, so a driver probe that
  holds a device lock cannot hold back the greeter indefinitely. The first run keeps the
  pending file as it sees the devices, so a first run stopped by that bound is continued at the
  ports it saw; one stopped before it read any device's ids admits nothing at the next boot.
  The unit no longer runs `udevadm settle` first: under NoNewPrivileges= SELinux denied it
  udev's socket, so the unit failed at every boot before the script ran.
  A later run waits until the bound for a pending port that has not enumerated yet.
  A rules file that cannot be read fails the run and is kept as it is.
  A pending device read with no serial is recorded as such and matches only a device with
  none; the serial is read on its own, so a device not configured at the bound has it on
  record, and only a device whose serial could never be read matches by port and ids alone.
  A device whose serial a rule cannot carry is left blocked, named, and kept out of pending.
  A device that leaves the bus during the first run is named in the journal too.
  An invalid pending file or an unreadable rules file fails the unit at every boot, admitting
  nothing, and the journal tells the administrator how to end it.
  The bound is measured on the time since boot, which a step of the wall clock does not move.
  A later run that cannot read the rules file is not counted among the three.
  A serial such as -n is recorded as it reads, no longer taken for an option of echo.
  A device admitted before it leaves the bus is no longer named as left blocked.

* Thu Oct 15 2026 Athanor Forge <forge@athanor.os> - 1.0.0-65
- %install copies the usr and etc source trees without hiding a failure (AGENTS.md,
  "No hidden failures", #223): both directories ship with the package, so a missing one now fails the build
  instead of producing an RPM without them. The payload does not change.

* Thu Oct 15 2026 Athanor Forge <forge@athanor.os> - 1.0.0-64
- Drops the %post that copied the video and tty groups into /etc/group and added greetd to
  them (forge rule 2, #223). logind grants the greeter's session its devices through ACLs,
  so the membership was not needed; systemd-sysusers cannot express it on this image, where
  both groups live only in /usr/lib/group. Machines installed earlier keep their /etc/group
  entries.

* Thu Oct 15 2026 Athanor Forge <forge@athanor.os> - 1.0.0-63
- Hardens athanor-flatpak-update.service from an exposure of 6.6 to 3.2 (#478): address
  families, a system call allow-list that fails with EPERM, private devices, and the kernel,
  clock, hostname and /proc protections. It still runs as root, reaches the network and
  writes /var/lib/flatpak.

* Thu Oct 15 2026 Athanor Forge <forge@athanor.os> - 1.0.0-62
- Ships the GSettings schema org.athanor.desktop.appearance with the two keys GNOME has no
  key for, accent-mode (fixed or wallpaper) and accent-computed (doc_visual_language.md,
  VL4; ADR-0057, A2-20). The variant, the contrast and the fixed accent stay in the GNOME
  keys, which are the store.
- Ships the vendor defaults of that store as a GSettings override: accent-color purple,
  icon-theme Adwaita and button-layout ':minimize,maximize,close' (VL4;
  doc_session_daemons.md, SD16). Requires gsettings-desktop-schemas and adwaita-icon-theme.

* Wed Oct 14 2026 Athanor Forge <forge@athanor.os> - 1.0.0-61
- athanor-greeter-client binds /var/lib/lastlog read-only into the greeter's sandbox, so
  that the account list puts the latest greetd sign-in first (doc_lock_and_prompts.md,
  LP19). Nothing in it is writable; a machine without the directory skips the bind.

* Wed Oct 14 2026 Athanor Forge <forge@athanor.os> - 1.0.0-60
- Ships athanor-usbguard-internal.service, a root oneshot that runs once at the first boot,
  before usbguard.service and the greeter, and writes an allow rule for each USB device then
  connected, except those with a mass-storage interface, into
  /etc/usbguard/rules.d/50-athanor-internal.conf (ADR-0103 D12, doc_disks.md DK21). The baseline
  and ImplicitPolicyTarget=block do not change. A machine upgraded to this image takes the
  snapshot at its first boot of it.

* Wed Oct 14 2026 Athanor Forge <forge@athanor.os> - 1.0.0-59
- Ships the Flathub system remote (flathub.flatpakrepo with its GPG key embedded, signature
  verification on) and athanor-flatpak-update.timer, a daily system oneshot that updates the
  system Flatpak applications and skips a metered connection (doc_software.md, decision 6
  and SW15, as amended on 2026-10-14). The preset enables the timer.
  athanor-flatpak-triggers.service refreshes the exports caches under systemd sandboxing, since
  Flatpak's own bubblewrap triggers cannot run without CAP_SYS_ADMIN; tmpfiles.d creates
  /var/lib/flatpak and its exports directory.

* Wed Oct 14 2026 Athanor Forge <forge@athanor.os> - 1.0.0-58
- athanor-greeter-client's system bus filter lets one more method through, State of
  os.athanor.Update1 on /os/athanor/Update1, for the greeter's seal (doc_shell.md, SH12,
  package 1d; doc_update_trust.md, UT7). Apply and GoBack stay out of reach.

* Thu Oct 08 2026 Athanor Forge <forge@athanor.os> - 1.0.0-57
- athanor-session, athanor-greeter-session and 50-athanor-desktop.conf set
  GTK_IM_MODULE=simple: GTK 4.20's wayland module dropped dead keys and Compose
  sequences with no input method running (doc_languages.md LN11).

* Thu Oct 08 2026 Athanor Forge <forge@athanor.os> - 1.0.0-56
- %post no longer creates /etc/usbguard: the usbguard package owns it and
  tmpfiles.d/10-athanor-greetd.conf creates it at boot (verify.py rule 2).

* Thu Oct 08 2026 Athanor Forge <forge@athanor.os> - 1.0.0-55
- athanor-uki-enroll enrols a TPM2 keyslot that needs a PIN and is bound to the value of
  PCR 7 only, instead of PCRs 0, 4, 7 and 11, which firmware and kernel updates change
  (A2-27 as amended on 2026-10-08, D42). It refuses when Secure Boot does not verify the
  boot chain. A systemd-pcrlock policy arrives with the UKI (P4b); until then the
  enrolment turns off systemd-cryptenroll's own pick-up of pcrlock.json. The script
  enrols a recovery key first when the volume has no recovery token with a keyslot,
  never wipes a passphrase slot, and replaces earlier TPM2 keyslots only after the new
  one is enrolled. Requires cryptsetup, mokutil and python3, which it runs.

* Wed Oct 07 2026 Athanor Forge <forge@athanor.os> - 1.0.0-54
- Drop /usr/share/athanor-system-config/athanor-forge.repo. It pointed at a GitHub
  Pages DNF channel that ADR-0076 retires, and nothing installed it into
  /etc/yum.repos.d: packages reach a machine only inside the signed system image.

* Wed Oct 07 2026 Athanor Forge <forge@athanor.os> - 1.0.0-53
- 80-athanor-system.preset disables systemd-homed.service and
  systemd-homed-activate.service: Fedora's 90-systemd.preset enables them and preset-all
  applied it. Accounts stay classic.

* Wed Oct 07 2026 Athanor Forge <forge@athanor.os> - 1.0.0-52
- Drop the weak dependencies on athanor-sysmon-ebpf and athanor-cloud-rs: both packages
  are retired (ADR-0073).

* Wed Oct 07 2026 Athanor Forge <forge@athanor.os> - 1.0.0-51
- Configure greenboot not to reboot (doc_recovery.md, R5): GREENBOOT_AUTO_REBOOT=false, so a
  required check that fails after an update makes the previous deployment the default for
  the next restart instead of restarting the machine. Disable 01_repository_dns_check.sh and
  01_update_platforms_check.sh: they check OSTree remotes and rpm-ostree platforms, which
  Athanor does not update from, and the DNS check fails every boot that starts offline. The
  file is linked to /etc/greenboot/greenboot.conf by tmpfiles.d, as greenboot owns it.
- 10-greetd-running.sh, now able to queue a rollback, waits up to two minutes for greetd and
  asks one run of it to stay active for ten seconds; it fails at once when systemd has given
  up on greetd. The 15-second window could fail a good update on a slow first boot, and a
  greetd in a crash loop passed.

* Tue Oct 06 2026 Athanor Forge <forge@athanor.os> - 1.0.0-50
- Point URL at the project repository.

* Tue Oct 06 2026 Athanor Forge <forge@athanor.os> - 1.0.0-49
- Set XDG_CURRENT_DESKTOP=Athanor:COSMIC for the user manager through
  /usr/lib/environment.d/50-athanor-desktop.conf. athanor-desktop published it only
  after cosmic-comp started, so a portal activated earlier never read
  athanor-portals.conf and fell back to other backends for the whole session.

* Fri Oct 02 2026 Athanor Forge <forge@athanor.os> - 1.0.0-48
- athanor-desktop publishes XDG_SESSION_CLASS, read from logind, to the user manager:
  localsearch's unit requires it and never started.

* Fri Oct 02 2026 Athanor Forge <forge@athanor.os> - 1.0.0-47
- Bind /sys into the greeter's sandbox by the device-tree directories (block, bus,
  class, dev, devices), the set Flatpak exposes, instead of whole. The recursive bind
  carried efivarfs, securityfs, tracefs, bpffs, pstore and the cgroup tree into the
  sandbox, and SELinux refused xdm_t the remount that makes each of them read-only.

* Thu Sep 24 2026 Athanor Forge <forge@athanor.os> - 1.0.0-46
- Stop enabling bootc-fetch-apply.timer: no unit of that name exists, so no update ever
  ran by itself. athanor-update ships the timer that does (doc_update_trust.md, UT1).

* Thu Sep 24 2026 Athanor Forge <forge@athanor.os> - 1.0.0-45
- Stop binding /dev/nvidia-uvm and /dev/nvidia-uvm-tools into the greeter's sandbox.
  They serve CUDA only, and on the -nvidia variants they can appear with the generic
  device_t label that xdm_t may not stat: --dev-bind-try skips a missing node but not an
  unreadable one, so bwrap failed, greetd hit its start limit and the machine stayed at
  a black screen.
* Sat Sep 19 2026 Athanor Forge <forge@athanor.os> - 1.0.0-44
- The greeter session exports the locale of /etc/locale.conf: greetd passes only PAM's
  environment, which left GTK and the date in the C locale.
  The file is parsed, not sourced: only the locale variables, and only values made of
  locale-name characters, are taken from it.
* Sat Sep 19 2026 Athanor Forge <forge@athanor.os> - 1.0.0-43
- The greeter is athanor-greeter-ui: athanor-greeter-client execs
  /usr/bin/athanor-greeter-ui and no longer binds theme.css, which that program does
  not read.
* Sat Sep 19 2026 Athanor Forge <forge@athanor.os> - 1.0.0-42
- athanor-session puts /usr/share/athanor/cosmic-defaults first in XDG_DATA_DIRS, so
  that cosmic-comp and the session components it parents read Athanor's default theme
  and wallpaper; the user manager gets the same value from athanor-calmo's
  environment.d file. Require athanor-calmo.
* Fri Sep 18 2026 Athanor Forge <forge@athanor.os> - 1.0.0-41
- greetd.service.d/10-athanor-wantedby.conf still explained itself by naming
  99-Athanor.preset, which no longer exists. Name the file that does.
* Fri Sep 18 2026 Athanor Forge <forge@athanor.os> - 1.0.0-40
- Rename 99-Athanor.preset to 80-athanor-system.preset. systemd takes the first preset
  line that matches a unit, in lexicographic order of file name, so a file numbered 99
  only decides units Fedora's 81-atomic-desktop, 85-display-manager, 90-default and
  90-systemd left undecided. Nothing this file enables was being shadowed, but the
  number said the opposite of what it meant; 80 is where our decisions belong, next to
  80-athanor-display-manager.preset.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-39
- Bind only the AT-SPI bus socket into the greeter sandbox, and only when
  org.a11y.Bus places it directly in $XDG_RUNTIME_DIR/at-spi/. Binding the directory
  named by the address could have exposed the unfiltered session bus socket, since a
  read-only bind still accepts connections; any other address leaves the greeter
  without accessibility and is logged.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-38
- athanor-desktop's supervisor survives its own failures: errexit is off inside it,
  run times come from /proc/uptime through a shell builtin, and the err entry falls
  back to stderr when systemd-cat fails. Under the inherited set -e a failing
  systemd-cat or date ended the supervisor, and the locker was never restarted.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-37
- athanor-desktop resets a component's failure count and restart delay only after a
  run that lasted longer than 60 seconds. The window used to restart 60 seconds after
  its first failure, so a crash loop cycled back to one-second restarts and logged
  again every time instead of settling at the 60-second delay.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-36
- Narrow the greeter's system bus from all of logind to the three methods its power
  buttons call: org.freedesktop.login1.Manager Suspend, Reboot and PowerOff on
  /org/freedesktop/login1. With --talk the unauthenticated greeter could also have
  chosen the next boot entry or firmware setup, taken inhibitors or locked sessions
  under polkit's defaults for an active local session.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-35
- athanor-desktop no longer restarts a failing locker or idle daemon every second
  forever: the fifth exit within 60 seconds is logged at err priority under
  athanor-desktop, naming the component, and the restart delay then doubles up to 60
  seconds, starting over once a minute passes without five exits.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-34
- Give the sandboxed greeter back what it used. The session bus of the greetd user is
  filtered through the same xdg-dbus-proxy (own os.athanor.Greeter, talk to
  org.a11y.Bus) and the AT-SPI bus socket directory is bound read-only, so a screen
  reader can reach the greeter; without a session bus the greeter starts without
  accessibility and logs it. Also bound when present: the udev database, the NVIDIA
  device nodes of the -nvidia variants (nvidiactl, nvidia-modeset, nvidia-uvm,
  nvidia-uvm-tools, nvidia<N>) and theme.css from the greeter's configuration
  directory and /var/lib/athanor.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-33
- Filter the greeter's system bus. The sandbox bound the real system bus socket, so the
  process that reads the password could make every call polkit grants an active local
  session. athanor-greeter-client now starts xdg-dbus-proxy outside the sandbox with
  --filter --talk=org.freedesktop.login1, the only system service the greeter calls,
  binds its socket in place of the bus, waits for the proxy's readiness byte on --fd
  and refuses to start the greeter when the proxy or its socket is missing. The proxy
  exits with the sandbox, which holds the other end of that descriptor (--sync-fd).
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-32
- Lock the session on idle. cosmic-idle was installed and never started, and no screen
  locker was installed. athanor-desktop now runs cosmic-greeter, which is COSMIC's
  locker when run as the user, and cosmic-idle as its children and restarts them while
  the session lasts, the way cosmic-session does: the locker finds its logind session
  through its parent process, which a systemd user unit would not provide. cosmic-idle
  turns the screens off after 15 minutes by default and then locks the session with
  loginctl lock-session; the locker also locks before suspend.
- 80-athanor-display-manager.preset disables cosmic-greeter's system units, which
  Fedora's 85-display-manager.preset would otherwise enable next to greetd.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-31
- Confine the greeter UI from outside it. cosmic-comp now runs
  /usr/libexec/athanor-greeter-client, which execs athanor-shell-rs --greeter under
  bubblewrap: no capabilities, no_new_privs, private user, PID, IPC, UTS, cgroup and
  network namespaces, read-only /usr and /etc, private /tmp, $HOME and
  $XDG_RUNTIME_DIR, and only the compositor's Wayland socket, greetd's socket, the
  system bus socket, the DRM nodes and the AccountsService avatars bound in. The
  compositor stays unconfined in the logind session, and the wrapper refuses to start
  the greeter when the sandbox cannot be built. This replaces the greetd.service
  drop-in athanor-scudo shipped, whose restrictions reached every child of greetd.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-30
- Drop the athanor-store-rs dependency: the store daemon installed Flatpaks for any
  D-Bus caller without checking its polkit action and verified signatures against a
  key the caller supplied. It leaves the image; cosmic-store is the store.
- Drop the athanor-settings-rs dependency: it signed CRDT writes with a key generated
  for each write and put a Cloudflare API token on curl's command line. It leaves the
  image; cosmic-settings is the settings application.
- Drop the athanor-daemon-rs dependency: its only live entry point was session-bus
  activation, which ran it with none of its unit's sandboxing. It leaves the image.
* Sun Sep 13 2026 Athanor Forge <forge@athanor.os> - 1.0.0-29
- Ship a USBGuard baseline policy in /etc/usbguard/rules.d. The preset enables
  usbguard.service and the only rule ever shipped, the rules.conf tmpfiles writes,
  admits hubs alone, so the implicit block policy, applied to present devices too, cut
  off the USB keyboard and mouse on the first install on real hardware. The baseline
  admits hubs and HID-only devices and rejects devices that pair HID with storage or
  networking; everything else remains blocked until admitted. usbguard-daemon.conf
  now names RuleFolder: the daemon reads no rule directory unless the setting is
  present, and it refuses a rule file readable by others, hence mode 0600.
* Fri Sep 11 2026 Athanor Forge <forge@athanor.os> - 1.0.0-28
- The session announces XDG_CURRENT_DESKTOP=Athanor:COSMIC, so the COSMIC desktop
  components that now make up the session (see athanor-system-services 1.0.1-10)
  and the portals recognise it.

* Thu Sep 10 2026 Athanor Forge <forge@athanor.os> - 1.0.0-27
- Drop the cage and niri runtime dependencies. Greeter and session are on cosmic-comp;
  neither cage nor niri is on the desktop boot path any more. cage stays out of this
  package but remains a dependency of athanor-recovery, whose pre-boot GUI is a cage kiosk.
* Thu Sep 10 2026 Athanor Forge <forge@athanor.os> - 1.0.0-26
- The session runs on cosmic-comp. athanor-session clears the user manager of what the
  previous session left, sets the desktop name and execs cosmic-comp with
  /usr/bin/athanor-desktop as its client; athanor-desktop publishes the display to the
  user manager and holds the session open by waiting on athanor-session.target, so
  stopping the target is the logout. niri-session is no longer started. The USB policy
  hook the session calls, /usr/bin/athanor-usbguard-hook, is finally in %files: it was
  never packaged, and the old session's "|| true" hid the missing file. The greetd.toml
  comment about choosing a renderer, left over from the cage probe, is corrected.
* Wed Sep 09 2026 Athanor Forge <forge@athanor.os> - 1.0.0-25
- Draw the greeter on cosmic-comp instead of cage. cosmic-comp takes a client program
  as its argument the way cage does, hands it its own WAYLAND_DISPLAY and exits when the
  client exits, which is all greetd needs; unlike cage it implements wlr-layer-shell, so
  the greeter is a layer surface again and no longer a decorated toplevel. The GLES2
  probe goes with cage: cosmic-comp has no switch like WLR_RENDERER=pixman to flip, so a device
  it cannot render on is a failure to read in the journal, not one to route around.
  First step of the move of the whole session to cosmic-comp; cage stays in the image
  until the session follows.
* Wed Sep 09 2026 Athanor Forge <forge@athanor.os> - 1.0.0-24
- Drop the greeter PAM stack override and greetd-seat.env added in -21. greetd 0.10.3
  already hands pam_systemd XDG_SEAT=seat0 and XDG_VTNR before it opens the session
  (session/worker.rs), so the two pam_env lines set what was already set. Fedora's own
  greetd-greeter file, pam_systemd included, is the one in force again.
* Wed Sep 09 2026 Athanor Forge <forge@athanor.os> - 1.0.0-23
- Start the greeter through /usr/bin/athanor-greeter-session, which probes for a working
  GLES2 renderer with a headless cage before starting the compositor and forces pixman
  when there is none. wlroots falls back to pixman by itself only on a device with no
  render node, so a GPU with a render node and no working driver -- the acceptance VM's
  virtio-gpu without virgl, run 34365841089 -- left the greeter with no renderer at all.
* Tue Sep 09 2026 Athanor Forge <forge@athanor.os> - 1.0.0-22
- Run the greeter session under systemd-cat, so the compositor's own errors reach the
  journal instead of being lost. Until now a failed greeter left only greetd's
  "greeter exited without creating a session", which names no cause.
* Tue Sep 09 2026 Athanor Forge <forge@athanor.os> - 1.0.0-21
- Give the greeter PAM stack XDG_SEAT and XDG_VTNR. greetd sets neither, so pam_systemd
  registered the session with no seat and libseat could not open one for the compositor.
  The video and tty groups added in -20 were not the cause and are kept: a session that
  owns a screen needs them either way.
* Tue Sep 09 2026 Athanor Forge <forge@athanor.os> - 1.0.0-20
- Add greetd to the video and tty groups from %post. The sysusers.d
  attempt in -19 had no effect: video and tty live in /usr/lib/group on this image and
  systemd-sysusers only writes /etc/group, so an m line finds the group already
  existing and makes no membership.
* Tue Sep 09 2026 Athanor Forge <forge@athanor.os> - 1.0.0-19
- Put the greetd user in the video and tty groups. Fedora creates it with no
  supplementary groups, so its logind session had no seat, libseat could not open one
  and cage never started a compositor.
* Mon Sep 08 2026 Athanor Forge <forge@athanor.os> - 1.0.0-18
- Pull greetd into graphical.target with a drop-in. Fedora's unit declares only
  Alias=display-manager.service and no WantedBy=, so the preset created the alias
  and left default.target.wants empty: the installed system booted to a text getty
  on tty1 and the greeter never started.
* Mon Sep 08 2026 Athanor Forge <forge@athanor.os> - 1.0.0-17
- Run the greeter as greetd, the user that exists: the greeter configuration and
  the tmpfiles rules both named "greeter", which no package creates, so greetd
  refused to start with "configured default session user 'greeter' not found"
  and systemd-tmpfiles could not resolve the owner of its state directories

* Sun Sep 07 2026 Athanor Forge <forge@athanor.os> - 1.0.0-16
- Recommend athanor-sysmon-ebpf and athanor-cloud-rs instead of requiring them:
  the v0 image ships neither

* Fri Jul 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-15
- Fix DNF file conflicts: removed %dir ownerships for /etc/yum.repos.d and /etc/security/limits.d
- Fix usbguard-daemon.conf RPM file conflict by copying it in %post instead of packaging it in /etc

* Thu Jul 16 2026 Athanor Forge <forge@athanor.os> - 1.0.0-14
- Enforce PREEMPT_RT scheduling limits for sub-5ms latency and add kernel-rt requirement

* Thu Jul 16 2026 Athanor Forge <forge@athanor.os> - 1.0.0-12
- Add systemd-ukify dependency and athanor-uki-enroll script for UKI generation and TPM2 LUKS enrollment

* Thu Jul 16 2026 Athanor Forge <forge@athanor.os> - 1.0.0-11
- Add /etc/yum.repos.d/athanor-forge.repo for live DNF rolling release updates

* Tue Jul 14 2026 Athanor Forge <forge@athanor.os> - 1.0.0-10
- Encapsulate /usr/bin/athanor-session native script and add %post symlink for /etc/greetd/config.toml

* Tue Jul 14 2026 Athanor Forge <forge@athanor.os> - 1.0.0-9
- Add Requires: cage greetd athanor-shell-rs and remove obsolete niri-greeter.kdl and greeter-bundle.js

* Mon Jul 13 2026 Athanor Forge <forge@athanor.os> - 1.0.0-8
- Remove direct /etc/greetd/config.toml to eliminate RPM transaction file conflict with greetd package (using tmpfiles L+ symlink override)

* Mon Jul 13 2026 Athanor Forge <forge@athanor.os> - 1.0.0-7
- Configure default_session command for cage Wayland kiosk executing athanor-shell-rs --greeter

* Sat Jul 11 2026 Athanor Forge <forge@athanor.os> - 1.0.0-6
- Fix %install source path expansion to copy directly from %{_sourcedir}/usr.

* Sat Jul 11 2026 Athanor Forge <forge@athanor.os> - 1.0.0-5
- Package updated greeter-bundle.js and shadow tmpfiles overrides for instant greeter transitions.

* Wed Jul 01 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- Initial Bedrock encapsulation
