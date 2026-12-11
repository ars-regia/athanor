%global debug_package %{nil}
Name:           athanor-overview
Version:        1.0.0
Release:        1%{?athanor_content}%{?dist}
Summary:        The Athanor workspace overview
License:        GPL-3.0-or-later

BuildRequires:  rust cargo gcc pkgconf-pkg-config glib2-devel binutils python3

%description
The workspace overview of doc_overview.md, which replaces cosmic-workspaces: on every output
its workspaces as a strip and the windows of one as a grid. This step of #1587 ships the
library of its rules, the service os.athanor.Overview1 with Show, Toggle and ShowApplication,
the user unit and its D-Bus activation, confined with Landlock at start. Its surfaces, drawn
with Athanor's own toolkit, Sal, come with the next step: until then every accepted call is
answered NotSupported, and nothing calls or enables the unit.

%prep

%build
%set_build_flags
cargo build --release --locked -p %{name}

%check
# Neither GTK nor its layer-shell shim may come among DT_NEEDED (doc_overview.md OV30).
python3 -B forge/scripts/check_shim_link_order.py --without-gtk target/release/athanor-overview

%install
install -D -m 0755 target/release/athanor-overview %{buildroot}/usr/bin/athanor-overview
install -D -m 0644 forge/specs/athanor-overview/athanor-overview-1.0.0/data/athanor-overview.service \
    %{buildroot}/usr/lib/systemd/user/athanor-overview.service
install -D -m 0644 forge/specs/athanor-overview/athanor-overview-1.0.0/data/os.athanor.Overview1.service \
    %{buildroot}/usr/share/dbus-1/services/os.athanor.Overview1.service

%files
/usr/bin/athanor-overview
/usr/lib/systemd/user/athanor-overview.service
/usr/share/dbus-1/services/os.athanor.Overview1.service

%changelog
* Thu Dec 10 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- doc_overview.md OV19 step 1 under section 9 (#1587, PR 2): the library, os.athanor.Overview1
  answering NotSupported until the surfaces come, Landlock at start, the user unit and its
  D-Bus activation; no surface, nothing calls or enables it.
