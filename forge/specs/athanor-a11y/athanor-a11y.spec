# repo-input: system/athanor-a11y
%global debug_package %{nil}
Name:           athanor-a11y
Version:        1.0.0
Release:        1%{?athanor_content}%{?dist}
Summary:        The Athanor screen reader's starter: Orca follows its GNOME key
License:        GPL-3.0-or-later

BuildRequires:  rust cargo gcc pkgconf-pkg-config glib2-devel
# orca.service, which the watcher starts and the drop-in confines; the schema of
# org.gnome.desktop.a11y.applications; dconf, the store GSettings reads and writes the key in.
Requires:       orca gsettings-desktop-schemas dconf

%description
Starts and stops Orca as org.gnome.desktop.a11y.applications screen-reader-enabled says
(doc_accessibility.md, AX3): athanor-a11y watch runs as a user unit of the session, enabled for
every user by a user preset, and athanor-a11y toggle screen-reader flips the key, except that it
leaves the key on while Orca's start job is pending. Orca's own unit gets a drop-in that
confines it without giving it a user namespace (AX4).

%prep

%build
%set_build_flags
cargo build --release --locked -p %{name}

%install
install -D -m 0755 target/release/athanor-a11y %{buildroot}/usr/bin/athanor-a11y
install -D -m 0644 forge/specs/athanor-a11y/athanor-a11y-1.0.0/data/athanor-a11y.service \
    %{buildroot}/usr/lib/systemd/user/athanor-a11y.service
install -D -m 0644 forge/specs/athanor-a11y/athanor-a11y-1.0.0/data/80-athanor-a11y.preset \
    %{buildroot}/usr/lib/systemd/user-preset/80-athanor-a11y.preset
install -D -m 0644 forge/specs/athanor-a11y/athanor-a11y-1.0.0/data/orca.service.d/athanor.conf \
    %{buildroot}/usr/lib/systemd/user/orca.service.d/athanor.conf

%files
/usr/bin/athanor-a11y
/usr/lib/systemd/user/athanor-a11y.service
/usr/lib/systemd/user-preset/80-athanor-a11y.preset
%dir /usr/lib/systemd/user/orca.service.d
/usr/lib/systemd/user/orca.service.d/athanor.conf

%changelog
* Thu Dec 10 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- First release (doc_accessibility.md, AX18 step 1): athanor-a11y watch for the screen reader's
  key and toggle screen-reader, the user unit and its preset, and Orca's drop-in.
