%global debug_package %{nil}
Name:           athanor-layout-chooser
Version:        1.0.0
Release:        7%{?athanor_content}%{?dist}
Summary:        The Athanor layout chooser
License:        GPL-3.0-or-later

# Sal links fontconfig and, for its keyboard, libxkbcommon; the appearance store is GIO's.
BuildRequires:  rust cargo gcc pkgconf-pkg-config glib2-devel fontconfig-devel libxkbcommon-devel gettext
# Calmo's font, Inter, comes with athanor-calmo.
Requires:       athanor-calmo athanor-bar

%description
A small window with three presets (Island, Bar, Essential) and two knobs (panel
position, dock). It writes the user's layout document; athanor-bar and
athanor-dock watch it and apply it without restarting the session. Keys the
administrator marks mandatory are shown greyed.

%prep

%build
%set_build_flags
cargo build --release --locked -p %{name}

while IFS= read -r lang || [ -n "$lang" ]; do
    case "$lang" in ""|\#*) continue ;; esac
    mkdir -p "locale-build/$lang/LC_MESSAGES"
    msgfmt --check --output-file="locale-build/$lang/LC_MESSAGES/athanor-layout-chooser.mo" \
        "forge/specs/athanor-layout-chooser/athanor-layout-chooser-1.0.0/po/$lang.po"
done < forge/specs/athanor-layout-chooser/athanor-layout-chooser-1.0.0/po/LINGUAS

%install
install -D -m 0755 target/release/athanor-layout-chooser %{buildroot}/usr/bin/athanor-layout-chooser
install -D -m 0644 forge/specs/athanor-layout-chooser/athanor-layout-chooser-1.0.0/data/os.athanor.Layout.desktop \
    %{buildroot}/usr/share/applications/os.athanor.Layout.desktop

mkdir -p %{buildroot}/usr/share/locale
cp -a locale-build/. %{buildroot}/usr/share/locale/
rm -rf locale-build
%find_lang athanor-layout-chooser

%files -f athanor-layout-chooser.lang
/usr/bin/athanor-layout-chooser
/usr/share/applications/os.athanor.Layout.desktop

%changelog
* Wed Nov 04 2026 Athanor Forge <forge@athanor.os> - 1.0.0-7
- Follow the rename of athanor-compositor to athanor-sulphur (ADR-0134): its crate,
  binaries, user unit, session script and data directory.

* Sat Oct 24 2026 Athanor Forge <forge@athanor.os> - 1.0.0-6
- Built with the athanor-layout that arms the layout watches before the first read; the
  chooser does not watch the layout, and behaves as before.

* Sat Oct 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-5
- The accent's focus rings, borders, indicators and slider highlights reach 3:1 on every
  surface, and a red accent's fill carries white text at 4.5:1 (#571).

* Sat Oct 17 2026 Athanor Forge <forge@athanor.os> - 1.0.0-4
- Built with the Calmo sheets of #570, which draw the shell's controls in the accent.

* Fri Oct 16 2026 Athanor Forge <forge@athanor.os> - 1.0.0-3
- Grant the NVIDIA driver's nodes to the Landlock ruleset next to /dev/dri, so the chooser
  renders on the GPU on the -nvidia images instead of in software (#535).

* Wed Sep 30 2026 Athanor Forge <forge@athanor.os> - 1.0.0-2
- Requires athanor-bar, which applies the layout with athanor-dock since the switch of
  stage 2.

* Thu Sep 24 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- First release (doc_shell.md, stage 1c): three presets and two knobs, mandatory keys
  greyed, degraded documents explained, a newer document kept before it is replaced;
  confined with Landlock to the directory of the layout document.
