%global debug_package %{nil}
Name:           athanor-lock
Version:        1.0.0
Release:        1%{?athanor_content}%{?dist}
Summary:        The Athanor session lock
License:        GPL-3.0-or-later

BuildRequires:  rust cargo gcc pkgconf-pkg-config glib2-devel fontconfig-devel libxkbcommon-devel gettext

%description
The session lock of doc_lock_and_prompts.md (LP2), written in Athanor's own toolkit, Sal, and
run as a guard of the session that restarts without limit (LP10). This release is LP18 step 2
in progress: the program confines itself, locks the session on logind's Lock and before sleep,
shows the time and the date on every output and the password field on the first, and unlocks
through athanor-unlockd or on logind's Unlock. The unit is installed and not enabled; LP18
step 3 adds its preset.

%prep

%build
%set_build_flags
cargo build --release --locked -p %{name}

for catalog in forge/specs/athanor-lock/athanor-lock-1.0.0/po/*.po; do
    lang=$(basename "$catalog" .po)
    mkdir -p "locale-build/$lang/LC_MESSAGES"
    msgfmt --check --output-file="locale-build/$lang/LC_MESSAGES/athanor-lock.mo" "$catalog"
done

%install
install -D -m 0755 target/release/athanor-lock %{buildroot}/usr/bin/athanor-lock
install -D -m 0644 forge/specs/athanor-lock/athanor-lock-1.0.0/data/athanor-lock.service \
    %{buildroot}/usr/lib/systemd/user/athanor-lock.service

mkdir -p %{buildroot}/usr/share/locale
cp -a locale-build/. %{buildroot}/usr/share/locale/

%files
/usr/bin/athanor-lock
/usr/lib/systemd/user/athanor-lock.service
%lang(it) /usr/share/locale/it/LC_MESSAGES/athanor-lock.mo
%lang(en) /usr/share/locale/en/LC_MESSAGES/athanor-lock.mo

%changelog
* Thu Nov 19 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- First release (doc_lock_and_prompts.md, LP18 step 2, task 1): the crate, the guard user unit
  with the confinement of LP15, and the package. The program locks nothing yet and exits; no
  preset enables the unit.
