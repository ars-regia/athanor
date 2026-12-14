%global debug_package %{nil}
%global sources forge/specs/%{name}/SOURCES
Name:           athanor-resolver
Version:        1.0.0
Release:        1%{?athanor_content}%{?dist}
Summary:        Applies the computer's resolver choice under polkit
License:        GPL-3.0-or-later
URL:            https://github.com/ars-regia/athanor

BuildRequires:  rust cargo gcc systemd-rpm-macros
# The drop-in overrides the default of athanor-system-tweaks' 50-athanor-dns.conf.
Requires:       systemd-resolved polkit athanor-system-tweaks

%description
The D-Bus activated system service os.athanor.Resolver1 (docs/architecture/doc_settings.md,
SE9 and decision 9). Its one method, Set, checks the polkit action os.athanor.resolver.set,
writes or removes /etc/systemd/resolved.conf.d/50-athanor-resolver.conf for Quad9,
Cloudflare, the network's own DNS or a custom resolver, and asks systemd to reload
systemd-resolved. Its unit may write that directory and nothing else.

%prep
# Built in place from the workspace checkout: nothing to unpack.

%build
%set_build_flags
cargo build --release --locked -p %{name}

%check
cargo test --release --locked -p %{name}
python3 -B -m unittest discover -s forge/specs/%{name}/tests

%install
install -D -m 0755 target/release/athanor-resolver %{buildroot}/usr/libexec/athanor-resolver
install -D -m 0644 %{sources}/usr/lib/systemd/system/athanor-resolver.service %{buildroot}/usr/lib/systemd/system/athanor-resolver.service
install -D -m 0644 %{sources}/usr/share/dbus-1/system-services/os.athanor.Resolver1.service %{buildroot}/usr/share/dbus-1/system-services/os.athanor.Resolver1.service
install -D -m 0644 %{sources}/usr/share/dbus-1/system.d/os.athanor.Resolver1.conf %{buildroot}/usr/share/dbus-1/system.d/os.athanor.Resolver1.conf
install -D -m 0644 %{sources}/usr/share/polkit-1/actions/os.athanor.resolver.policy %{buildroot}/usr/share/polkit-1/actions/os.athanor.resolver.policy
install -D -m 0644 %{sources}/usr/lib/tmpfiles.d/athanor-resolver.conf %{buildroot}/usr/lib/tmpfiles.d/athanor-resolver.conf

%files
/usr/libexec/athanor-resolver
/usr/lib/systemd/system/athanor-resolver.service
/usr/share/dbus-1/system-services/os.athanor.Resolver1.service
/usr/share/dbus-1/system.d/os.athanor.Resolver1.conf
/usr/share/polkit-1/actions/os.athanor.resolver.policy
/usr/lib/tmpfiles.d/athanor-resolver.conf

%changelog
* Sun Dec 13 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- First release: os.athanor.Resolver1 with Set, its polkit action, unit and bus files (#1622).
