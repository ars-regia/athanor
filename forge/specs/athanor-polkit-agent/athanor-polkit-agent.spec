%global debug_package %{nil}
Name:           athanor-polkit-agent
Version:        1.0.0
Release:        1%{?athanor_content}%{?dist}
Summary:        The Athanor polkit authentication agent
License:        GPL-3.0-or-later

BuildRequires:  rust cargo gcc pkgconf-pkg-config glib2-devel fontconfig-devel libxkbcommon-devel gettext

%description
The polkit authentication agent of doc_lock_and_prompts.md (LP11), written in Athanor's own
toolkit, Sal, and run as a guard of the session: it registers with polkitd for the session,
shows each request in a dialog on the overlay layer and answers it through polkit's helper. Its
user preset starts it with every user's session (LP18 step 5, doc_osd.md OD17 step 5).

%prep

%build
%set_build_flags
cargo build --release --locked -p %{name}

while IFS= read -r lang || [ -n "$lang" ]; do
    case "$lang" in ""|\#*) continue ;; esac
    mkdir -p "locale-build/$lang/LC_MESSAGES"
    msgfmt --check --output-file="locale-build/$lang/LC_MESSAGES/athanor-polkit-agent.mo" \
        "forge/specs/athanor-polkit-agent/athanor-polkit-agent-1.0.0/po/$lang.po"
done < forge/specs/athanor-polkit-agent/athanor-polkit-agent-1.0.0/po/LINGUAS

%install
install -D -m 0755 target/release/athanor-polkit-agent %{buildroot}/usr/bin/athanor-polkit-agent
install -D -m 0644 forge/specs/athanor-polkit-agent/athanor-polkit-agent-1.0.0/data/athanor-polkit-agent.service \
    %{buildroot}/usr/lib/systemd/user/athanor-polkit-agent.service
install -D -m 0644 forge/specs/athanor-polkit-agent/athanor-polkit-agent-1.0.0/data/80-athanor-polkit-agent.preset \
    %{buildroot}/usr/lib/systemd/user-preset/80-athanor-polkit-agent.preset

mkdir -p %{buildroot}/usr/share/locale
cp -a locale-build/. %{buildroot}/usr/share/locale/
%find_lang athanor-polkit-agent

%files -f athanor-polkit-agent.lang
/usr/bin/athanor-polkit-agent
/usr/lib/systemd/user/athanor-polkit-agent.service
/usr/lib/systemd/user-preset/80-athanor-polkit-agent.preset

%changelog
* Tue Dec 08 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- The agent (LP18 step 5, P5): confined at start, non-dumpable once the compositor knows it,
  registered with polkitd, and a dialog on the overlay layer with a trusted password field; the
  English and Italian catalogs. No preset enables the unit.
* Fri Nov 27 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- First release (doc_lock_and_prompts.md, LP18 step 5, P2): the crate's toolkit-free core, the
  guard user unit confined as D43 asks, and the package. The program is not an agent yet and
  exits; no preset enables the unit.
