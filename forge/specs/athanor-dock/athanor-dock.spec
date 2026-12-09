%global debug_package %{nil}
Name:           athanor-dock
Version:        1.0.0
Release:        13%{?athanor_content}%{?dist}
Summary:        The Athanor dock
License:        GPL-3.0-or-later

BuildRequires:  rust cargo gcc pkgconf-pkg-config glib2-devel fontconfig-devel libxkbcommon-devel binutils python3 gettext
# Inter, the interface font, and the symbolic icons the dock draws. athanor-bar ships the vendor
# favourites, /usr/share/athanor/favorites.toml, that both read.
Requires:       athanor-calmo adwaita-icon-theme athanor-bar

%description
One layer-shell surface per output, on the edge the user's layout document gives it:
the launcher, workspaces and application-library buttons and the running applications
with favourites, which a drag reorders. Visible, auto-hiding behind a strip on its
edge, or absent. Starts applications behind a Wayland security context, is confined
with Landlock, and falls back to the vendor layout after five failures in ten minutes.
Enabled for every user by a user preset under athanor-session.target.

%prep

%build
%set_build_flags
cargo build --release --locked -p %{name}

while IFS= read -r lang || [ -n "$lang" ]; do
    case "$lang" in ""|\#*) continue ;; esac
    mkdir -p "locale-build/$lang/LC_MESSAGES"
    msgfmt --check --output-file="locale-build/$lang/LC_MESSAGES/athanor-dock.mo" \
        "forge/specs/athanor-dock/athanor-dock-1.0.0/po/$lang.po"
done < forge/specs/athanor-dock/athanor-dock-1.0.0/po/LINGUAS

%install
install -D -m 0755 target/release/athanor-dock %{buildroot}/usr/bin/athanor-dock
install -D -m 0644 forge/specs/athanor-dock/athanor-dock-1.0.0/data/athanor-dock.service \
    %{buildroot}/usr/lib/systemd/user/athanor-dock.service
install -D -m 0644 forge/specs/athanor-dock/athanor-dock-1.0.0/data/80-athanor-dock.preset \
    %{buildroot}/usr/lib/systemd/user-preset/80-athanor-dock.preset

mkdir -p %{buildroot}/usr/share/locale
cp -a locale-build/. %{buildroot}/usr/share/locale/
%find_lang athanor-dock

%check
# Drawn with Sal (doc_bar.md, BR7): neither GTK nor its layer-shell shim may come back among DT_NEEDED.
python3 -B forge/scripts/check_shim_link_order.py --without-gtk target/release/athanor-dock

%files -f athanor-dock.lang
/usr/bin/athanor-dock
/usr/lib/systemd/user/athanor-dock.service
/usr/lib/systemd/user-preset/80-athanor-dock.preset

%changelog
* Wed Dec 09 2026 Athanor Forge <forge@athanor.os> - 1.0.0-13
- The dock is drawn with athanor-sal (doc_bar.md, BR7; #1585): the GTK dock, its gtk feature
  and its GTK, GDK and gtk4-layer-shell dependencies are gone, and %check fails when a GTK
  library is in the binary's DT_NEEDED. It requires the interface font (athanor-calmo) and the
  symbolic icons (adwaita-icon-theme) in place of gtk4 and gtk4-layer-shell, and builds against
  fontconfig and libxkbcommon in place of gtk4-devel and gtk4-layer-shell-devel.
- The unit sets no GSK_RENDERER and takes the bar's confinement: MemoryDenyWriteExecute=yes,
  SystemCallFilter=@system-service without @mount, and RestrictAddressFamilies=AF_UNIX
  without AF_NETLINK. Landlock no longer grants writes to /tmp or the DRM nodes. The preset
  and the package's files are unchanged.

* Sat Nov 07 2026 Athanor Forge <forge@athanor.os> - 1.0.0-12
- Landlock grants the dock's writes by descriptors athanor_unit::dirs opened and checked
  (#1052): a directory that is a link or another user's is left out with a warning, and the
  launch directory and dconf are private_dir's, mode 0700.

* Sat Nov 07 2026 Athanor Forge <forge@athanor.os> - 1.0.0-11
- Watch the windows at start: athanor-sulphur-client binds the window globals only for a
  client that asks for them, and this one reads the running windows, in the GTK and the
  toolkit dock.

* Thu Nov 05 2026 Athanor Forge <forge@athanor.os> - 1.0.0-10
- Follow the rename of athanor-toolkit to athanor-sal (ADR-0134): its crate dependency and
  the toolkit build's identifiers.

* Wed Nov 04 2026 Athanor Forge <forge@athanor.os> - 1.0.0-9
- Follow the rename of athanor-compositor to athanor-sulphur (ADR-0134): its crate,
  binaries, user unit, session script and data directory.

* Fri Oct 30 2026 Athanor Forge <forge@athanor.os> - 1.0.0-8
- Settings and its pages, from the image's desktop entries, start on the main socket until
  cosmic-settings leaves the image, since the output manager cosmic-randr waits on reaches no
  security context (doc_bar.md BR2, #880).

* Sat Oct 24 2026 Athanor Forge <forge@athanor.os> - 1.0.0-7
- The layout's directory watches are armed before the first read, so a layout written
  while the dock starts (the bar's first-session pick) is applied, never lost.

* Sat Oct 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-6
- The accent's focus rings, borders, indicators and slider highlights reach 3:1 on every
  surface, and a red accent's fill carries white text at 4.5:1 (#571).

* Sat Oct 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-5
- Built with the Calmo sheets of #570, which draw the shell's controls in the accent.

* Wed Sep 30 2026 Athanor Forge <forge@athanor.os> - 1.0.0-4
- Stage 2 switch (doc_bar.md, BR8): enabled for every user by
  /usr/lib/systemd/user-preset/80-athanor-dock.preset under athanor-session.target.

* Tue Sep 29 2026 Athanor Forge <forge@athanor.os> - 1.0.0-3
- The dock of doc_bar.md, BR7, replacing the GTK 0.7 program of the same name, whose
  library now lives in the athanor-shell-rs workspace: one surface per output on the
  edge of doc_shell.md SH7, visible, auto-hiding or absent, with the launcher,
  workspaces and application-library buttons and the running applications with
  favourites that a drag reorders; applications started behind a security context;
  Landlock; a crash loop falls back to the vendor layout.

* Sun Sep 06 2026 Athanor Forge <forge@athanor.os> - 1.0.0-2
- Package the athanor-dock executable; the static rlib shipped before has no
  use outside the build

* Wed Aug 05 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- Initial release of athanor-dock spec
