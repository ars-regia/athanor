# repo-input: system/athanor-state-migrate
%global debug_package %{nil}
Name:           athanor-state-migrate
Version:        1.0.0
Release:        1%{?athanor_content}%{?dist}
Summary:        The Athanor move of the shell's state out of its configuration directory
License:        GPL-3.0-or-later

BuildRequires:  rust cargo gcc

%description
On an account made before Athanor shipped its user tmpfiles entry, systemd linked
$XDG_STATE_HOME/athanor to $XDG_CONFIG_HOME/athanor, so the shell's state lives in its
configuration and a Landlock grant through the link is refused. This package moves the
entries that are state into a real directory and gives it the link's name. The user unit
runs before basic.target of the user manager, only while the link exists, confines itself
with Landlock at start, and is enabled for every user by a user preset.

%prep

%build
%set_build_flags
cargo build --release --locked -p %{name}

%install
install -D -m 0755 target/release/athanor-state-migrate \
    %{buildroot}/usr/bin/athanor-state-migrate
install -D -m 0644 forge/specs/athanor-state-migrate/athanor-state-migrate-1.0.0/data/athanor-state-migrate.service \
    %{buildroot}/usr/lib/systemd/user/athanor-state-migrate.service
install -D -m 0644 forge/specs/athanor-state-migrate/athanor-state-migrate-1.0.0/data/80-athanor-state-migrate.preset \
    %{buildroot}/usr/lib/systemd/user-preset/80-athanor-state-migrate.preset

%files
/usr/bin/athanor-state-migrate
/usr/lib/systemd/user/athanor-state-migrate.service
/usr/lib/systemd/user-preset/80-athanor-state-migrate.preset

%changelog
* Sat Dec 05 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- First release (#1380): the binary, its user unit, run before basic.target of the user
  manager while the state directory is a link, and its preset.
