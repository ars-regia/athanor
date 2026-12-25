%global debug_package %{nil}
Name:           athanor-desktop-ui
Version:        1.0.0
Release:        17%{?athanor_content}%{?dist}
Summary:        Athanor OS Desktop UI configurations
License:        GPL-3.0-or-later
URL:            https://github.com/ars-regia/athanor
BuildArch:      noarch

Provides:       athanor-ags-config = 1.0.1-3
Obsoletes:      athanor-ags-config < 1.0.1-3

Requires: ddcutil
Requires: grim
Requires: slurp
Requires: wl-clipboard
Requires: brightnessctl
Requires: playerctl
Requires:       wireplumber nautilus ptyxis gnome-text-editor gnome-disk-utility firefox
Requires:       loupe
Requires:       papers-thumbnailer
Requires:       showtime
Requires:       gstreamer1-plugin-libav
Requires:       decibels
Requires:       gnome-calculator
Requires:       gnome-system-monitor
Requires:       gnome-font-viewer
Requires:       snapshot

%description
Runtime dependencies of the Athanor OS desktop (clipboard, screenshot, brightness,
media and audio tools, default applications), MIME defaults, and the Firefox policy.

%prep
# Nothing to prep

%build
# Nothing to build

%install
mkdir -p %{buildroot}/usr/lib/systemd/user

# Firefox policy (Fedora's package ships no policies.json, only distribution.ini)
mkdir -p %{buildroot}/usr/lib64/firefox/distribution
cp -p %{_sourcedir}/usr/lib64/firefox/distribution/policies.json %{buildroot}/usr/lib64/firefox/distribution/

mkdir -p %{buildroot}/usr/share/applications
cp -p %{_sourcedir}/usr/share/applications/athanor-mimeapps.list %{buildroot}/usr/share/applications/

mkdir -p %{buildroot}/usr/share/xdg-terminal-exec
cp -p %{_sourcedir}/usr/share/xdg-terminal-exec/athanor-xdg-terminals.list %{buildroot}/usr/share/xdg-terminal-exec/

%files
/usr/lib64/firefox/distribution/policies.json
/usr/share/applications/athanor-mimeapps.list
/usr/share/xdg-terminal-exec/athanor-xdg-terminals.list

%changelog
* Fri Dec 25 2026 Athanor Forge <forge@athanor.os> - 1.0.0-17
- Drop the requirement on cliphist, which nothing runs (ADR-0073)

* Tue Dec 08 2026 Athanor Forge <forge@athanor.os> - 1.0.0-16
- Require the RPM default applications of doc_software.md decision 7, and ship
  athanor-mimeapps.list and athanor-xdg-terminals.list (SWe, #1647)

* Wed Oct 14 2026 Athanor Forge <forge@athanor.os> - 1.0.0-15
- Drop 99-ddcutil-i2c.rules (doc_kernel_profile.md, section 14, boot ordering): it set
  GROUP="i2c", a group nothing defines, so udev logged "Unknown group 'i2c'" at every
  boot. ddcutil's own 60-ddcutil-i2c.rules grants the seat user access to the i2c
  devices of display adapters through uaccess

* Thu Oct 08 2026 Athanor Forge <forge@athanor.os> - 1.0.0-14
- Ship a Firefox policy that turns off telemetry, studies, the default-browser agent, Pocket
  and sponsored content, until Firefox moves to Flatpak (doc_software.md, section 6)

* Tue Oct 06 2026 Athanor Forge <forge@athanor.os> - 1.0.0-13
- Require Ptyxis, GNOME Text Editor and GNOME Disks, the default applications of
  doc_software.md decision 7, which replace cosmic-term, cosmic-edit and the COSMIC
  disk tools that leave the image.

* Tue Oct 06 2026 Athanor Forge <forge@athanor.os> - 1.0.0-12
- Point URL at the project repository
- Correct the %description to what the package ships

* Tue Oct 06 2026 Athanor Forge <forge@athanor.os> - 1.0.0-11
- Drop athanor-shell-rs and foot (doc_portal.md, PT14; doc_software.md). Nothing in the
  session starts either: the portal's file chooser is xdg-desktop-portal-gtk's, and the
  greeter runs athanor-greeter-ui.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-10
- Drop the athanor-settings-rs dependency: the application leaves the image and
  cosmic-settings takes its place.
- Drop lxpolkit and swayidle: nothing in the COSMIC session starts either of them.
  cosmic-osd is the session's polkit authentication agent, and idle handling belongs
  to cosmic-idle.
* Thu Sep 10 2026 Athanor Forge <forge@athanor.os> - 1.0.0-9
- Stop shipping the niri config: the desktop runs on cosmic-comp. The /etc/skel niri
  config.kdl and the legacy athanor-niri-session Provides/Obsoletes are gone; the ddcutil
  udev rule stays.
* Wed Jul 15 2026 Athanor Forge <forge@athanor.os> - 1.0.0-5
- Map Mod+D keyboard bind to athanor-shell-rs --dock single-instance toggle

* Mon Jul 13 2026 Athanor Forge <forge@athanor.os> - 1.0.0-4
- Shift Niri keyboard shortcuts from ags toggle to native pure Rust athanor-shell-rs and athanor-settings-rs.

* Sat Jul 11 2026 Athanor Forge <forge@athanor.os> - 1.0.0-2
- Implement instant greeter termination on login success (killall -9 greeter session) and PAM CancelSession retry.

* Tue Jul 07 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- Unified AGS and Niri configs into athanor-desktop-ui.
- Integrated smembrated AGS app.ts into state, modals, notifications.
- Added essential Wayland deps: lxpolkit, swayidle, ddcutil.
- Added UDEV rules for ddcutil i2c.
