%global debug_package %{nil}
Name:           athanor-osd
Version:        1.0.0
Release:        1%{?athanor_content}%{?dist}
Summary:        The Athanor on-screen display
License:        GPL-3.0-or-later

BuildRequires:  rust cargo gcc pkgconf-pkg-config glib2-devel fontconfig-devel libxkbcommon-devel pulseaudio-libs-devel gettext
# Inter, the interface font, and the symbolic icons the overlay draws; gdbus, which cosmic-comp's
# rebound system actions run (doc_osd.md OD3).
Requires:       athanor-calmo adwaita-icon-theme glib2
# It takes the indicators, the end-of-session dialogs and the client name of cosmic-osd, which
# leaves the image in the same change (doc_osd.md OD15, OD17 step 5).
Obsoletes:      cosmic-osd < 1:0

%description
The transient overlay that confirms what a hardware key did, drawn with Athanor's own
toolkit, Sal, on one layer surface per output (doc_osd.md). This release serves the volume,
mute, microphone-mute, screen and keyboard brightness, airplane, touchpad and media keys on
os.athanor.Osd1, carries each out through the audio, battery, network or media model, and
shows the level or the state at the bottom of the output of the active workspace, as it shows
a backlight change or a radio block the hardware made and each change of the keyboard layout
or of the compositor's touchpad switch. It asks before a log out, a restart or a shut down,
with a 60 second countdown and the inhibitors that would be interrupted, holds logind's
power-key inhibitor so the power key asks too, and numbers the outputs when asked or when the
enabled outputs change. In cosmic-comp's session it rebinds that compositor's system actions to
its methods once per user. It is confined with Landlock at start. Its user preset starts it
with the session, and the bus starts it on a key while it is down. /usr/bin/cosmic-osd is a
link to it: started under that name it is a one-shot client that numbers the outputs or
dismisses the numbers.

%prep

%build
%set_build_flags
cargo build --release --locked -p %{name}

while IFS= read -r lang || [ -n "$lang" ]; do
    case "$lang" in ""|\#*) continue ;; esac
    mkdir -p "locale-build/$lang/LC_MESSAGES"
    msgfmt --check --output-file="locale-build/$lang/LC_MESSAGES/athanor-osd.mo" \
        "forge/specs/athanor-osd/athanor-osd-1.0.0/po/$lang.po"
done < forge/specs/athanor-osd/athanor-osd-1.0.0/po/LINGUAS

%install
install -D -m 0755 target/release/athanor-osd %{buildroot}/usr/bin/athanor-osd
install -D -m 0644 forge/specs/athanor-osd/athanor-osd-1.0.0/data/athanor-osd.service \
    %{buildroot}/usr/lib/systemd/user/athanor-osd.service
install -D -m 0644 forge/specs/athanor-osd/athanor-osd-1.0.0/data/os.athanor.Osd1.service \
    %{buildroot}/usr/share/dbus-1/services/os.athanor.Osd1.service
install -D -m 0644 forge/specs/athanor-osd/athanor-osd-1.0.0/data/80-athanor-osd.preset \
    %{buildroot}/usr/lib/systemd/user-preset/80-athanor-osd.preset
# The client name any caller of cosmic-osd runs (OD3); athanor-sessiond calls ConfirmHeadset
# itself (OD19).
ln -s athanor-osd %{buildroot}/usr/bin/cosmic-osd

mkdir -p %{buildroot}/usr/share/locale
cp -a locale-build/. %{buildroot}/usr/share/locale/
%find_lang athanor-osd

%files -f athanor-osd.lang
/usr/bin/athanor-osd
/usr/bin/cosmic-osd
/usr/lib/systemd/user/athanor-osd.service
/usr/lib/systemd/user-preset/80-athanor-osd.preset
/usr/share/dbus-1/services/os.athanor.Osd1.service

%changelog
* Sat Nov 07 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- Step 1 of doc_osd.md OD17: the volume, mute and microphone-mute keys on os.athanor.Osd1,
  carried out through the audio model and shown on a Sal layer surface per output, with
  the level's 100 ms motion; Landlock at start; the user unit, which nothing starts yet.
