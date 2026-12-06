%global debug_package %{nil}
%global athanor_dir %{_datadir}/athanor/bazaar
%global commit 8367d53aa6f662335add7d8d38015f4f710db850

Name:           athanor-bazaar
Version:        0.10.1
Release:        1%{?athanor_content}%{?dist}
Summary:        Software store for Flatpak applications

License:        GPL-3.0-or-later
URL:            https://gitlab.gnome.org/World/bazaar
Source0:        git+https://gitlab.gnome.org/World/bazaar.git?tag=v%{version}&commit=%{commit}&prefix=bazaar-v%{version}#/bazaar-%{version}.tar.gz

BuildRequires:  gcc meson ninja-build vala blueprint-compiler gettext libxml2 pkgconf-pkg-config
BuildRequires:  gtk4-devel libadwaita-devel webkitgtk6.0-devel libdex-devel glycin-devel glycin-gtk4-devel
BuildRequires:  gtksourceview5-devel malcontent-devel libsecret-devel libproxy-devel libsoup3-devel
BuildRequires:  json-glib-devel md4c-devel flatpak-devel libappstream-devel libxmlb-devel libyaml-devel
BuildRequires:  systemd-devel dbus-devel python3-babel python3-gobject
Requires:       flatpak glycin-loaders
Provides:       bazaar = %{version}-%{release}

%description
Bazaar, the application store of the image (doc_software.md section 10.1): it finds, installs,
updates and removes Flatpak applications from the system's Flathub remote. Built from one
pinned upstream tag verified by SOURCES/sources.sha256. The package ships the image's
configuration, compiled in as the only main configuration: the curated page, a blocklist,
hide-auto-update-options and no hook. It starts no process at login: the session bus starts
bazaar-daemon when the launcher queries its search provider.

%prep
%autosetup -n bazaar-v%{version}

%build
%set_build_flags
# Bazaar's meson adds -Werror=format=2, which clang reads as -Werror=format-nonliteral: the
# C that valac generates for bz-app-permissions.vala calls g_strdup_printf (subfolder_format, ...)
# with a variable format. Only that diagnostic stays a warning; -Werror=format-security is kept.
export CFLAGS="$CFLAGS -Wno-error=format-nonliteral"
# The compiled-in path is the only main configuration Bazaar reads, so neither a user nor a
# Flatpak override changes the hooks, blocklist or curated lists. Explicit meson commands:
# the builder defines no %%meson, as in forge/specs/polkit.
meson setup build \
       --prefix=%{_prefix} --libdir=%{_libdir} --sysconfdir=%{_sysconfdir} \
       --localstatedir=%{_localstatedir} --buildtype=plain --wrap-mode=nodownload \
       -D b_pie=true \
       -D hardcoded_main_config_path=%{athanor_dir}/config.yaml
meson compile -C build %{?_smp_mflags}

%install
DESTDIR=%{buildroot} meson install -C build --no-rebuild
for f in config blocklist curated; do
    install -Dpm 0644 %{_sourcedir}/usr/share/athanor/bazaar/$f.yaml %{buildroot}%{athanor_dir}/$f.yaml
done

# libbge is Bazaar's own GTK extension library: bazaar links it, so the shared object ships. Its
# headers, bge.pc, the libbge.so development link and bge-demo have no user, and nothing builds
# against them on the image, so they are removed here and not left to the unpackaged-files rule.
rm -f %{buildroot}%{_includedir}/bge/* %{buildroot}%{_libdir}/pkgconfig/bge.pc \
      %{buildroot}%{_libdir}/libbge.so %{buildroot}%{_bindir}/bge-demo
rmdir --ignore-fail-on-non-empty %{buildroot}%{_includedir}/bge %{buildroot}%{_includedir} %{buildroot}%{_libdir}/pkgconfig

# Upstream's user unit has no sandboxing and no [Install] section, and nothing starts it: the
# D-Bus activation files start the daemon directly. Not shipping it keeps an unhardened unit
# out of the image (doc_threat_model.md TM8).
rm -f %{buildroot}%{_prefix}/lib/systemd/user/io.github.kolunmi.Bazaar.service

# Fedora's brp-strip, which the builder's rpm does not run (as forge/specs/polkit).
for f in $(find %{buildroot} -type f); do
    if [ "$(head -c4 "$f" | tail -c3)" = ELF ]; then
        llvm-strip --strip-unneeded "$f"
    fi
done

%find_lang bazaar

%check
# What the package promises: the compiled-in path names the shipped file, no builder path
# leaks into a binary, and no hook or autostart entry ships.
fail=0
grep -aq '%{athanor_dir}/config.yaml' %{buildroot}%{_bindir}/bazaar || { echo "bazaar: main configuration path not compiled in"; fail=1; }
for f in $(find %{buildroot}%{_bindir} %{buildroot}%{_libdir} -type f); do
    ! grep -aq '/nix/store' "$f" || { echo "$f: carries /nix/store paths"; fail=1; }
done
! grep -q '^hooks:' %{buildroot}%{athanor_dir}/config.yaml || { echo "config.yaml names hooks"; fail=1; }
test -z "$(find %{buildroot} -path '*/autostart/*')" || { echo "an autostart entry ships"; fail=1; }
test "$fail" = 0

%files -f bazaar.lang
%license COPYING
%{_bindir}/bazaar
%{_bindir}/bazaar-daemon
%{_bindir}/bazaar-dl-worker
%{_libdir}/libbge.so.0*
%{_libdir}/bazaar/
%{_datadir}/applications/io.github.kolunmi.Bazaar.desktop
%{_datadir}/metainfo/io.github.kolunmi.Bazaar.metainfo.xml
%{_datadir}/glib-2.0/schemas/io.github.kolunmi.Bazaar.gschema.xml
%{_datadir}/gnome-shell/search-providers/io.github.kolunmi.Bazaar.search-provider.ini
%{_datadir}/dbus-1/services/io.github.kolunmi.Bazaar.service
%{_datadir}/dbus-1/services/io.github.kolunmi.Bazaar.SearchProvider.service
%{_datadir}/icons/hicolor/
%dir %{_datadir}/athanor/bazaar
%{_datadir}/athanor/bazaar/blocklist.yaml
%{_datadir}/athanor/bazaar/config.yaml
%{_datadir}/athanor/bazaar/curated.yaml

%changelog
* Fri Dec 04 2026 Athanor Forge <forge@athanor.os> - 0.10.1-1
- Initial packaging: Bazaar v0.10.1 in place of cosmic-store (SW15, doc_software.md section 10.1)
