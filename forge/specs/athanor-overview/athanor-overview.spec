%global debug_package %{nil}
Name:           athanor-overview
Version:        1.0.0
Release:        1%{?athanor_content}%{?dist}
Summary:        The Athanor workspace overview
License:        GPL-3.0-or-later

BuildRequires:  rust cargo gcc pkgconf-pkg-config glib2-devel fontconfig-devel libxkbcommon-devel gettext binutils python3

%description
The workspace overview of doc_overview.md: on every output its workspaces as a strip and the
windows of one as a grid, drawn with Athanor's own toolkit, Sal, with the workspace indicator
and the hot corner. It serves os.athanor.Overview1 with Show, Hide, Toggle and
ShowApplication, which Super+W, XF86LaunchA, the three-finger swipe and the bar's and the
dock's workspaces buttons call, is confined with Landlock at start, and its user preset
starts it with the session; the bus also starts it.

%prep

%build
%set_build_flags
cargo build --release --locked -p %{name}

while IFS= read -r lang || [ -n "$lang" ]; do
    case "$lang" in ""|\#*) continue ;; esac
    mkdir -p "locale-build/$lang/LC_MESSAGES"
    msgfmt --check --output-file="locale-build/$lang/LC_MESSAGES/athanor-overview.mo" \
        "forge/specs/athanor-overview/athanor-overview-1.0.0/po/$lang.po"
done < forge/specs/athanor-overview/athanor-overview-1.0.0/po/LINGUAS

%check
# Neither GTK nor its layer-shell shim may come among DT_NEEDED (doc_overview.md OV30).
python3 -B forge/scripts/check_shim_link_order.py --without-gtk target/release/athanor-overview

%install
install -D -m 0755 target/release/athanor-overview %{buildroot}/usr/bin/athanor-overview
install -D -m 0644 forge/specs/athanor-overview/athanor-overview-1.0.0/data/athanor-overview.service \
    %{buildroot}/usr/lib/systemd/user/athanor-overview.service
install -D -m 0644 forge/specs/athanor-overview/athanor-overview-1.0.0/data/os.athanor.Overview1.service \
    %{buildroot}/usr/share/dbus-1/services/os.athanor.Overview1.service
install -D -m 0644 forge/specs/athanor-overview/athanor-overview-1.0.0/data/80-athanor-overview.preset \
    %{buildroot}/usr/lib/systemd/user-preset/80-athanor-overview.preset
mkdir -p %{buildroot}/usr/share/locale
cp -a locale-build/. %{buildroot}/usr/share/locale/

%files
/usr/bin/athanor-overview
/usr/lib/systemd/user/athanor-overview.service
/usr/lib/systemd/user-preset/80-athanor-overview.preset
/usr/share/dbus-1/services/os.athanor.Overview1.service
/usr/share/locale/*/LC_MESSAGES/athanor-overview.mo

%changelog
* Sat Dec 19 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- doc_overview.md OV33 and OV34 (#1587, PR B): Hide for the three-finger swipe down; the
  overview is the only one, opened by athanor-sulphur's keys and swipe and by the shell's
  workspaces buttons, and the COSMIC overview leaves the image.

* Fri Dec 18 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- doc_overview.md OV4 to OV14 under section 9 (#1587, PR A): the Sal surfaces, one per output,
  with the strip, the grid, the thumbnails dropped at the lock, the menus, the drags, the
  workspace indicator and the hot corner; the calls are answered; the translations; the
  user preset that starts it with the session (OV17 as amended).

* Thu Dec 10 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- doc_overview.md OV19 step 1 under section 9 (#1587, PR 2): the library, os.athanor.Overview1
  answering NotSupported until the surfaces come, Landlock at start, the user unit and its
  D-Bus activation; no surface, nothing calls or enables it.
