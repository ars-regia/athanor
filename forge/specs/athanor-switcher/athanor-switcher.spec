%global debug_package %{nil}
Name:           athanor-switcher
Version:        1.0.0
Release:        1%{?athanor_content}%{?dist}
Summary:        The Athanor window switcher
License:        GPL-3.0-or-later

BuildRequires:  rust cargo gcc pkgconf-pkg-config glib2-devel fontconfig-devel libxkbcommon-devel gettext binutils python3
# Inter, the interface font, and the icons of the applications' rows.
Requires:       athanor-calmo adwaita-icon-theme

%description
The window switcher on Alt+Tab, drawn with Athanor's own toolkit, Sal (doc_overview.md,
section 8). It serves os.athanor.Switcher1, Next and Previous, and shows every window of
every workspace by its application's icon and its title, in order of most recent use, on
one card on the output of the window used last; releasing the held modifier activates the
selected window, with its workspace. It is confined with Landlock at start. Nothing binds
a key to it yet: athanor-sulphur's binding of Alt+Tab and the preset that enables the unit
come with the next step (OV28 step 4).

%prep

%build
%set_build_flags
cargo build --release --locked -p %{name}

while IFS= read -r lang || [ -n "$lang" ]; do
    case "$lang" in ""|\#*) continue ;; esac
    mkdir -p "locale-build/$lang/LC_MESSAGES"
    msgfmt --check --output-file="locale-build/$lang/LC_MESSAGES/athanor-switcher.mo" \
        "forge/specs/athanor-switcher/athanor-switcher-1.0.0/po/$lang.po"
done < forge/specs/athanor-switcher/athanor-switcher-1.0.0/po/LINGUAS

%check
# Drawn with Sal: neither GTK nor its layer-shell shim may come back among DT_NEEDED.
python3 -B forge/scripts/check_shim_link_order.py --without-gtk target/release/athanor-switcher

%install
install -D -m 0755 target/release/athanor-switcher %{buildroot}/usr/bin/athanor-switcher
install -D -m 0644 forge/specs/athanor-switcher/athanor-switcher-1.0.0/data/athanor-switcher.service \
    %{buildroot}/usr/lib/systemd/user/athanor-switcher.service
install -D -m 0644 forge/specs/athanor-switcher/athanor-switcher-1.0.0/data/os.athanor.Switcher1.service \
    %{buildroot}/usr/share/dbus-1/services/os.athanor.Switcher1.service

mkdir -p %{buildroot}/usr/share/locale
cp -a locale-build/. %{buildroot}/usr/share/locale/
%find_lang athanor-switcher

%files -f athanor-switcher.lang
/usr/bin/athanor-switcher
/usr/lib/systemd/user/athanor-switcher.service
/usr/share/dbus-1/services/os.athanor.Switcher1.service

%changelog
* Fri Dec 04 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- doc_overview.md OV28 step 3: os.athanor.Switcher1 with Next and Previous, the order of
  use, the card on a Sal layer surface, Landlock at start, the user unit and its D-Bus
  activation; no key bound yet.
