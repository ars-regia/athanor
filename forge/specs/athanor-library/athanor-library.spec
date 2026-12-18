%global debug_package %{nil}
Name:           athanor-library
Version:        1.0.0
Release:        1%{?athanor_content}%{?dist}
Summary:        The Athanor application library
License:        GPL-3.0-or-later

BuildRequires:  rust cargo gcc pkgconf-pkg-config glib2-devel libxkbcommon-devel gettext binutils python3
# localsearch's client library, which athanor-search links, and what Sal links.
BuildRequires:  tinysparql-devel fontconfig-devel
Requires:       athanor-calmo adwaita-icon-theme tinysparql

%description
A layer-shell surface on the active output, opened by os.athanor.Library1: every installed
application in a grid, alphabetical or ranked as the launcher ranks them while the user
types, with a sidebar of All, Frequent, the main categories and the user's groups. Each
application's menu opens it, a new window or one of its own actions, adds it to the
dock's favourites or to a group. Starts applications behind a Wayland security context,
is confined with Landlock (no writes outside its directories, no TCP), and runs without
groups, favourites and usage after five failures in ten minutes. Enabled by hand until
the switch.

%prep

%build
%set_build_flags
cargo build --release --locked -p %{name}

while IFS= read -r lang || [ -n "$lang" ]; do
    case "$lang" in ""|\#*) continue ;; esac
    mkdir -p "locale-build/$lang/LC_MESSAGES"
    msgfmt --check --output-file="locale-build/$lang/LC_MESSAGES/athanor-library.mo" \
        "forge/specs/athanor-library/athanor-library-1.0.0/po/$lang.po"
done < forge/specs/athanor-library/athanor-library-1.0.0/po/LINGUAS

%check
# Drawn with Sal: neither GTK nor its layer-shell shim may come back among DT_NEEDED.
python3 -B forge/scripts/check_shim_link_order.py --without-gtk target/release/athanor-library

%install
install -D -m 0755 target/release/athanor-library %{buildroot}/usr/bin/athanor-library
install -D -m 0644 forge/specs/athanor-library/athanor-library-1.0.0/data/athanor-library.service \
    %{buildroot}/usr/lib/systemd/user/athanor-library.service
install -D -m 0644 forge/specs/athanor-library/athanor-library-1.0.0/data/80-athanor-library.preset \
    %{buildroot}/usr/lib/systemd/user-preset/80-athanor-library.preset
install -D -m 0644 forge/specs/athanor-library/athanor-library-1.0.0/data/os.athanor.Library1.service \
    %{buildroot}/usr/share/dbus-1/services/os.athanor.Library1.service

mkdir -p %{buildroot}/usr/share/locale
cp -a locale-build/. %{buildroot}/usr/share/locale/
rm -rf locale-build
%find_lang athanor-library

%files -f athanor-library.lang
/usr/bin/athanor-library
/usr/lib/systemd/user/athanor-library.service
/usr/lib/systemd/user-preset/80-athanor-library.preset
/usr/share/dbus-1/services/os.athanor.Library1.service

%changelog
* Fri Dec 04 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- First release (doc_launcher.md, LA7, plan 3b): the application library on pinned layer
  surfaces, shown and hidden by os.athanor.Library1; a grid of every application with All,
  Frequent, the main categories and the user's groups; Landlock with no TCP; enabled by
  hand until the switch.
