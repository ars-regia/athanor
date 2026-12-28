# repo-input: system/athanor-sessiond
%global debug_package %{nil}
Name:           athanor-sessiond
Version:        1.0.0
Release:        1%{?athanor_content}%{?dist}
Summary:        The Athanor session services, in place of cosmic-settings-daemon
License:        GPL-3.0-or-later

BuildRequires:  rust cargo gcc pkgconf-pkg-config glib2-devel gettext
# org.gnome.desktop.interface, whose keys the reset reads and resets through dconf's service.
Requires:       gsettings-desktop-schemas dconf
# wpctl, which applies WirePlumber's mono setting (SD15).
Requires:       wireplumber

%description
Replaces the roles of cosmic-settings-daemon (doc_session_daemons.md, SD2). At each start it
resets the GNOME appearance keys that still hold the values cosmic-settings-daemon wrote
(SD16), in place of athanor-appearance-reset.service. It raises the battery notices (SD14),
hosts the session's Bluetooth agent (SD24), asks athanor-osd what was plugged into a combo
jack and applies mono audio, the key of its schema org.athanor.desktop.audio (SD15). It is
confined with Landlock at start and runs as a guard that restarts for as long as the session
lasts, enabled for every user by a user preset.

%prep

%build
%set_build_flags
cargo build --release --locked -p %{name}
while IFS= read -r lang || [ -n "$lang" ]; do
    case "$lang" in ""|\#*) continue ;; esac
    mkdir -p "locale-build/$lang/LC_MESSAGES"
    msgfmt --check --output-file="locale-build/$lang/LC_MESSAGES/athanor-sessiond.mo" \
        "forge/specs/athanor-sessiond/athanor-sessiond-1.0.0/po/$lang.po"
done < forge/specs/athanor-sessiond/athanor-sessiond-1.0.0/po/LINGUAS

%install
install -D -m 0755 target/release/athanor-sessiond %{buildroot}/usr/bin/athanor-sessiond
install -D -m 0644 forge/specs/athanor-sessiond/athanor-sessiond-1.0.0/data/athanor-sessiond.service \
    %{buildroot}/usr/lib/systemd/user/athanor-sessiond.service
install -D -m 0644 forge/specs/athanor-sessiond/athanor-sessiond-1.0.0/data/80-athanor-sessiond.preset \
    %{buildroot}/usr/lib/systemd/user-preset/80-athanor-sessiond.preset
install -D -m 0644 forge/specs/athanor-sessiond/athanor-sessiond-1.0.0/data/org.athanor.desktop.audio.gschema.xml \
    %{buildroot}/usr/share/glib-2.0/schemas/org.athanor.desktop.audio.gschema.xml
mkdir -p %{buildroot}/usr/share/locale
cp -a locale-build/. %{buildroot}/usr/share/locale/
%find_lang athanor-sessiond

%files -f athanor-sessiond.lang
/usr/bin/athanor-sessiond
/usr/lib/systemd/user/athanor-sessiond.service
/usr/lib/systemd/user-preset/80-athanor-sessiond.preset
/usr/share/glib-2.0/schemas/org.athanor.desktop.audio.gschema.xml

%changelog
* Sun Dec 20 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- SD22 step 8: the battery notices start, the combo jack's question goes to athanor-osd's
  ConfirmHeadset, and mono audio is applied through pipewire-pulse and wpctl, with the
  schema org.athanor.desktop.audio (SD15, AX19). cosmic-settings-daemon leaves (#1600).
* Sat Nov 07 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- First release (doc_session_daemons.md, SD22 step 3): the package, the guard's user unit
  and its preset. The daemon resets COSMIC's appearance values at each start; its battery
  notices start at step 8 (S3).
