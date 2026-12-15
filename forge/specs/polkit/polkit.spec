# Athanor's polkit: Fedora Rawhide's polkit 128 (dist-git rpms/polkit, branch rawhide, commit
# 994c3d95f850051c454e0f81b78b6ef984c76c79, the source of Koji build polkit-128-1.fc46)
# rebuilt for the image base. Fedora 43 still ships polkit 126 and Fedora 45 polkit 127-5;
# 128 fixes CVE-2026-85498 in the agent helper's input, a use-after-free in the agent's
# session handling, and revalidates the administrator behind auth_admin_keep.
#
# Why: polkit 127 brings polkit-agent-helper.socket, a socket-activated helper that runs
# as a system service and needs no setuid bit. The session's polkit agent, cosmic-osd then and
# athanor-polkit-agent since doc_lock_and_prompts.md LP18 step 5, runs under NoNewPrivileges=true
# and RestrictSUIDSGID=true, where the setuid polkit-agent-helper-1 of 126 cannot run, so every
# password prompt failed (issue #144).
# libpolkit-agent 127 connects to /run/polkit/agent-helper.socket when it exists.
#
# Differences from Fedora's spec:
#   - polkit-agent-helper-1 is installed 0755, not 4755 (pkexec stays setuid): the socket
#     is the only way to authenticate, and the preset below enables it;
#   - 80-athanor-polkit.preset enables polkit-agent-helper.socket (Fedora's presets do not
#     list it); %%systemd_post applies it;
#   - no -devel and -docs subpackages and no man pages or gtk-doc: the tier install leaves
#     -devel out, and polkit-docs requires polkit-devel; the builder has neither xsltproc
#     nor gtk-doc. The image carries no polkit-devel;
#   - the ldconfig scriptlets are spelled out, as the builder has no %%ldconfig_scriptlets;
#   - explicit meson commands instead of %%meson, which the builder does not define, as
#     forge/specs/athanor-ananicy does for cmake;
#   - Source0 is pinned in SOURCES/sources.sha256. The Release is Fedora's 128-1 with the
#     dist tag of the image base and .athanorN appended (1.fc45.athanorN on Fedora 45): it
#     sorts above every Fedora build of that base today (127-5.fc45), Fedora 44's
#     127-2.fc44.N and Fedora 43's 126-6.fc43.N, and below Rawhide's 128-1.fc46, any
#     128-2.fc45 and every later Fedora build, so a later Fedora build replaces this fork instead
#     of being hidden by it; a Fedora 128-1.fc45, which does not exist today, would sort
#     below it and would not replace it. A later Fedora build that lacks the two changes of the exit condition is
#     taken only after the fork is rebased onto it;
#     system/Containerfile fails the image build when the installed polkit is not this fork;
#   - drop-ins limit the agent helper socket to 8 connections per UID and end a helper
#     that has run for 5 minutes, so one local user cannot hold every helper;
#   - a drop-in lets the helper write /run/faillock, where system-auth's pam_faillock keeps
#     its tallies (issue #144);
#   - athanor-agent-helper-cancel-before-answer.patch ends the helper when the agent hangs
#     up before answering any prompt, so a cancelled dialog does not reach pam_faillock's
#     authfail (polkit-org/polkit#713, open upstream; issue #447); %%check drives the patched
#     conversation with agent-helper-hangup-check.c;
#   - os_type=redhat is set, as meson cannot detect the distribution in the builder.
#
# Exit condition: drop this fork (spec directory and the "polkit" entries of
# forge/config/packages.json) when Fedora's polkit for the image base carries both changes:
# polkit-agent-helper-1 installed without the setuid bit with polkit-agent-helper.socket
# enabled, and the helper ending on a hang-up before any answer (polkit-org/polkit#713,
# issue #447). The release of the image base does not decide it: Fedora 45's 127-5 and
# Rawhide's 128-1 (dist-git commit 994c3d9) still install the helper 4755 and carry neither
# change. The drop-ins and the preset are Athanor's and move to the image's configuration
# when the fork goes.
#
# License and the upstream changelog below are Fedora's.
%global debug_package %{nil}

Summary: An authorization framework
Name: polkit
Version: 128
Release: 1.fc45.athanor2
License: LGPL-2.0-or-later
URL: https://github.com/polkit-org/polkit
Source0: https://github.com/polkit-org/polkit/archive/refs/tags/%{version}.tar.gz#/polkit-%{version}.tar.gz
Source1: polkit.sysusers
Source2: 80-athanor-polkit.preset
Source3: polkit-agent-helper-socket-limits.conf
Source4: polkit-agent-helper-service-limits.conf
Source5: polkit-agent-helper-service-faillock.conf
Source6: agent-helper-hangup-check.c

Patch1: athanor-agent-helper-cancel-before-answer.patch

BuildRequires: gcc-c++
BuildRequires: glib2-devel >= 2.32
BuildRequires: expat-devel
BuildRequires: pam-devel
BuildRequires: gettext-devel
BuildRequires: gobject-introspection-devel
BuildRequires: systemd, systemd-devel, systemd-rpm-macros
BuildRequires: dbus-devel
BuildRequires: pkgconfig(duktape)
BuildRequires: meson >= 1.4.0

Requires: dbus
Recommends: polkit-pkla-compat
Requires: %{name}-libs%{?_isa} = %{version}-%{release}
%{?systemd_requires}

Obsoletes: PolicyKit <= 0.10
Provides: PolicyKit = 0.11

# polkit saw some API/ABI changes from 0.96 to 0.97 so require a
# sufficiently new polkit-gnome package
Conflicts: polkit-gnome < 0.97

Obsoletes: polkit-desktop-policy < 0.103
Provides: polkit-desktop-policy = 0.103

Obsoletes: polkit-js-engine < 0.120-5
Provides: polkit-js-engine = %{version}-%{release}

# when -libs was split out, handle multilib upgrade path -- rex
Obsoletes: polkit < 0.113-3

%description
polkit is a toolkit for defining and handling authorizations.  It is
used for allowing unprivileged processes to speak to privileged
processes.

%package libs
Summary: Libraries for polkit
# The builder has no gobject-introspection dependency generator.
Provides: typelib(Polkit) = 1.0
Provides: typelib(PolkitAgent) = 1.0

%description libs
Libraries files for polkit.

%prep
%autosetup -p1 -n polkit-%{version}

%build
%set_build_flags
# systemd.pc names the sysusers.d and tmpfiles.d directories; in the builder it is the Nix
# one, which points into /nix/store. pkgconf takes PKG_CONFIG_<PACKAGE>_<VARIABLE> first.
export PKG_CONFIG_SYSTEMD_SYSUSERS_DIR=%{_sysusersdir}
export PKG_CONFIG_SYSTEMD_TMPFILES_DIR=%{_tmpfilesdir}
meson setup build \
       --prefix=%{_prefix} --libdir=%{_libdir} --sysconfdir=%{_sysconfdir} \
       --localstatedir=%{_localstatedir} --buildtype=plain --wrap-mode=nodownload \
       -D b_pie=true \
       -D systemdsystemunitdir=%{_unitdir} \
       -D authfw=pam \
       -D examples=false \
       -D gtk_doc=false \
       -D introspection=true \
       -D os_type=redhat \
       -D man=false \
       -D session_tracking=logind \
       -D tests=false
meson compile -C build %{?_smp_mflags}

%install
DESTDIR=%{buildroot} meson install -C build --no-rebuild
install -Dpm 0644 %{SOURCE1} %{buildroot}%{_sysusersdir}/polkit.conf
install -Dpm 0644 %{SOURCE2} %{buildroot}/usr/lib/systemd/system-preset/80-athanor-polkit.preset
install -Dpm 0644 %{SOURCE3} %{buildroot}%{_unitdir}/polkit-agent-helper.socket.d/50-athanor-limits.conf
install -Dpm 0644 %{SOURCE4} %{buildroot}%{_unitdir}/polkit-agent-helper@.service.d/50-athanor-limits.conf
install -Dpm 0644 %{SOURCE5} %{buildroot}%{_unitdir}/polkit-agent-helper@.service.d/50-athanor-faillock.conf

rm -f %{buildroot}%{_libdir}/*.la

# Fedora's brp-strip, which the builder's rpm does not run: without it the binaries carry the
# DWARF and the /nix/store paths of the builder.
for f in $(find %{buildroot} -type f); do
    if [ "$(head -c4 "$f" | tail -c3)" = ELF ]; then
        llvm-strip --strip-unneeded "$f"
    fi
done

%find_lang polkit-1

%check
# Asserts on what is shipped what forge/config/rpmmacros promises and Fedora's setuid pkexec
# carries: RELRO with BIND_NOW (-z now), the stack protector (__stack_chk_fail), FORTIFY_SOURCE
# (*_chk imports), PIE (ET_DYN), and no builder paths from the DWARF.
fail=0
fortified=0
protected=0
for f in %{buildroot}%{_bindir}/pkexec \
         %{buildroot}%{_prefix}/lib/polkit-1/polkitd \
         %{buildroot}%{_prefix}/lib/polkit-1/polkit-agent-helper-1; do
    dyn=$(eu-readelf -d "$f")
    syms=$(eu-readelf --dyn-syms "$f")
    grep -q 'BIND_NOW' <<<"$dyn" || { echo "$f: no BIND_NOW (-z now)"; fail=1; }
    grep -q '__stack_chk_fail' <<<"$syms" && protected=1
    grep -q 'Type: *DYN' <<<"$(eu-readelf -h "$f")" || { echo "$f: not PIE"; fail=1; }
    grep -q '_chk\b' <<<"$syms" && fortified=1
    ! grep -aq '/nix/store' "$f" || { echo "$f: carries /nix/store paths"; fail=1; }
done
# -fstack-protector-strong instruments only functions with arrays or address-taken locals, so a
# small binary may legitimately import neither; the flags are proven applied when any binary does.
[ "$protected" = 1 ] || { echo "no stack protector (__stack_chk_fail) import in any binary"; fail=1; }
[ "$fortified" = 1 ] || { echo "no _FORTIFY_SOURCE (*_chk) import in any binary"; fail=1; }
# The agent helper's conversation, compiled from the patched source, ends the process on a
# hang-up before any answer and fails the conversation on one after it (Patch1).
gcc $CFLAGS $LDFLAGS -D_GNU_SOURCE -include build/config.h -D_POLKIT_COMPILATION \
    -Isrc/polkitagent -Isrc -Ibuild/src $(pkg-config --cflags glib-2.0) \
    -o build/agent-helper-hangup-check %{SOURCE6} $(pkg-config --libs glib-2.0) -lpam
build/agent-helper-hangup-check || fail=1
exit $fail

%post
# polkit.service has no [Install] section and is started on demand; the preset enables
# the agent helper socket.
%systemd_post polkit.service polkit-agent-helper.socket

%preun
%systemd_preun polkit.service polkit-agent-helper.socket

%postun
%systemd_postun_with_restart polkit.service

%files -f polkit-1.lang
%doc COPYING NEWS.md README.md
%{_datadir}/dbus-1/system.d/org.freedesktop.PolicyKit1.conf
%{_datadir}/dbus-1/system-services/*
%{_unitdir}/polkit.service
%{_unitdir}/polkit-agent-helper.socket
%{_unitdir}/polkit-agent-helper@.service
%dir %{_unitdir}/polkit-agent-helper.socket.d
%dir %{_unitdir}/polkit-agent-helper@.service.d
%{_unitdir}/polkit-agent-helper.socket.d/50-athanor-limits.conf
%{_unitdir}/polkit-agent-helper@.service.d/50-athanor-limits.conf
%{_unitdir}/polkit-agent-helper@.service.d/50-athanor-faillock.conf
/usr/lib/systemd/system-preset/80-athanor-polkit.preset
%dir %{_datadir}/polkit-1/
%dir %{_datadir}/polkit-1/actions
%dir %{_datadir}/polkit-1/rules.d
%{_datadir}/polkit-1/actions/org.freedesktop.policykit.policy
%{_datadir}/polkit-1/policyconfig-1.dtd
%{_datadir}/polkit-1/polkitd.conf
%dir %{_sysconfdir}/polkit-1
%{_datadir}/polkit-1/rules.d/50-default.rules
%attr(0750,root,polkitd) %dir %{_sysconfdir}/polkit-1/rules.d
%{_sysusersdir}/polkit.conf
%{_prefix}/lib/pam.d/polkit-1
%{_bindir}/pkaction
%{_bindir}/pkcheck
%{_bindir}/pkttyagent
%dir %{_prefix}/lib/polkit-1
%{_prefix}/lib/polkit-1/polkitd
%{_tmpfilesdir}/polkit-tmpfiles.conf

%attr(4755,root,root) %{_bindir}/pkexec
# Not setuid: socket-activated through polkit-agent-helper.socket, as a system service.
%attr(0755,root,root) %{_prefix}/lib/polkit-1/polkit-agent-helper-1

# What Fedora's -devel and -docs subpackages carry: not built here.
%exclude %{_libdir}/lib*.so
%exclude %{_libdir}/pkgconfig
%exclude %{_datadir}/gir-1.0
%exclude %{_includedir}
%exclude %{_datadir}/gettext

%post libs -p /sbin/ldconfig
%postun libs -p /sbin/ldconfig

%files libs
%{_libdir}/lib*.so.*
%{_libdir}/girepository-1.0/*.typelib

%changelog
* Tue Dec 15 2026 Athanor Forge <forge@athanor.os> - 128-1.fc45.athanor2
- The comment on the helper socket names athanor-polkit-agent, which replaced cosmic-osd as
  the session's agent (doc_lock_and_prompts.md LP18 step 5); the sources and patches are
  unchanged

* Wed Oct 21 2026 Athanor Forge <forge@athanor.os> - 128-1.fc45.athanor1
- Rebuild for the Fedora 45 base: the release takes the fc45 dist tag; the sources and patches
  are unchanged

* Mon Oct 19 2026 Athanor Forge <forge@athanor.os> - 128-1.fc43.athanor1
- Rebase onto Rawhide's polkit 128-1: CVE-2026-85498, the agent session use-after-free and
  the auth_admin_keep revalidation; upstream 128 carries Fedora's six 127 patches, so none
  is applied here
- Refresh the polkit-org/polkit#713 patch onto 128; its change is the same
- Drop the fork when Fedora's polkit carries the unprivileged agent helper and the
  polkit-org/polkit#713 change, not when the image base reaches a given Fedora release

* Thu Oct 15 2026 Jan Rybar <jrybar@redhat.com> - 128-1
- Rebase to polkit-128

* Wed Oct 14 2026 Athanor Forge <forge@athanor.os> - 127-2.fc43.2.athanor3
- End the agent helper when the agent hangs up before answering, so a cancelled polkit
  dialog no longer counts as a pam_faillock failure (polkit-org/polkit#713, #447)

* Wed Oct 14 2026 Athanor Forge <forge@athanor.os> - 127-2.fc43.2.athanor2
- Let the agent helper write /run/faillock, so a pam_faillock tally no longer fails every
  polkit prompt (#144)

* Wed Oct 07 2026 Athanor Forge <forge@athanor.os> - 127-2.fc43.2.athanor1
- Release sorts below every later Fedora 127 build, so a Fedora rebuild replaces it
- Limit the agent helper socket to 8 connections per UID and end a helper after 5 minutes
- Set os_type=redhat instead of relying on the distribution detection of meson

* Mon Oct 05 2026 Athanor Forge <forge@athanor.os> - 127-2.2.fc43.athanor1
- Fedora 44's polkit 127-2.2 rebuilt for Fedora 43: polkit-agent-helper-1 is not setuid and
  polkit-agent-helper.socket is enabled by preset; no -devel, -docs or man pages.
* Thu Jul 16 2026 Fedora Release Engineering <releng@fedoraproject.org> - 127-5
- Rebuilt for https://fedoraproject.org/wiki/Fedora_45_Mass_Rebuild

* Fri Mar 27 2026 Jan Rybar <jrybar@redhat.com> - 127-4
- CVE-2026-4897 aisle.com fix of unsanitized getline

* Wed Mar 04 2026 Jan Rybar <jrybar@redhat.com> - 127-3
- backport of significant upstream patches

* Sat Jan 17 2026 Fedora Release Engineering <releng@fedoraproject.org> - 127-2
- Rebuilt for https://fedoraproject.org/wiki/Fedora_44_Mass_Rebuild

* Fri Jul 25 2025 Fedora Release Engineering <releng@fedoraproject.org> - 126-6
- Rebuilt for https://fedoraproject.org/wiki/Fedora_43_Mass_Rebuild

* Fri Jun 06 2025 Jan Rybar <jrybar@redhat.com> - 126-5
- fix crash caused by nested XML .policy files

* Tue May 27 2025 Jan Rybar <jrybar@redhat.com> - 126-4
- backport of d6835b4, b2cfd85 - loglevel change on directory load failure
- Resolves: bz#2365418

* Tue Feb 11 2025 Zbigniew Jędrzejewski-Szmek <zbyszek@in.waw.pl> - 126-3
- Drop call to %sysusers_create_compat

* Sat Jan 18 2025 Fedora Release Engineering <releng@fedoraproject.org> - 126-2
- Rebuilt for https://fedoraproject.org/wiki/Fedora_42_Mass_Rebuild

* Mon Jan 13 2025 Vincent Mihalkovic <vmihalko@redhat.com> - 126-1
- Rebase to polkit-126

* Thu Oct 31 2024 Jan Rybar <jrybar@redhat.com> - 125-3
- Setting loglevels and target via LogControl now allowed to root only

* Mon Aug 19 2024 Jan Rybar <jrybar@redhat.com> - 125-2
- release bump containing %attr drop from datadir (Daan De Meyer)

* Thu Aug 08 2024 Vincent Mihalkovic <vmihalko@redhat.com> - 125-1
- Rebase to polkit-125

* Fri Jul 19 2024 Fedora Release Engineering <releng@fedoraproject.org> - 124-5
- Rebuilt for https://fedoraproject.org/wiki/Fedora_41_Mass_Rebuild

* Tue May 28 2024 Jan Rybar <jrybar@redhat.com> - 124-4
- pkla-compat is now recommends: pkla is obsolete and binaries are run every time
- polkitbackend watches only session changes to reduce cpu usage
- PolkitPermission: only sessions that really changed state send CheckAuthorization

* Fri Mar 15 2024 Jan Rybar <jrybar@redhat.com> - 124-3
- pkexec: no session for cookie error fixed
- pkttyagent: fix of generation of coredump if EOF (Ctrl+D) sent to password prompt

* Thu Jan 25 2024 Fedora Release Engineering <releng@fedoraproject.org> - 124-2
- Rebuilt for https://fedoraproject.org/wiki/Fedora_40_Mass_Rebuild

* Mon Jan 22 2024 Jan Rybar <jrybar@redhat.com> - 124-1
- rebase to polkit-124

* Sun Jan 21 2024 Fedora Release Engineering <releng@fedoraproject.org> - 123-5
- Rebuilt for https://fedoraproject.org/wiki/Fedora_40_Mass_Rebuild

* Wed Dec 06 2023 Jan Rybar <jrybar@redhat.com> - 123-4
- align sysusers implementation with Fedora guidelines, fixes upstream CI

* Mon Nov 20 2023 Jan Rybar <jrybar@redhat.com> - 123-3
- backport of removal of IPAddressDeny sandboxing option
- Resolves: bz#2248838

* Thu Sep 21 2023 Christian Glombek <cglombek@redhat.com> - 123-2
- Provide a sysusers.d file to get user() and group() provides
  (see https://fedoraproject.org/wiki/Changes/Adopting_sysusers.d_format).

* Tue Aug 01 2023 Jan Rybar <jrybar@redhat.com> - 123-1
- Rebase to version 123

* Fri Jul 21 2023 Fedora Release Engineering <releng@fedoraproject.org> - 122-7
- Rebuilt for https://fedoraproject.org/wiki/Fedora_39_Mass_Rebuild

* Tue Apr 11 2023 Lukáš Zaoral <lzaoral@redhat.com> - 122-6
- migrate to SPDX license format

* Thu Mar 30 2023 Jan Rybar <jrybar@redhat.com> - 122-5
- config file permission change to increase security of polkitd
- Resolves: bz#2182784

* Wed Feb 08 2023 Jan Rybar <jrybar@redhat.com> - 122-4
- Switch 'polkitd' to static UID/GID (fpc#1189) (on behalf of lucab)
- Resolves: https://bugzilla.redhat.com/show_bug.cgi?id=2104615


* Fri Jan 20 2023 Fedora Release Engineering <releng@fedoraproject.org> - 122-3
- Rebuilt for https://fedoraproject.org/wiki/Fedora_38_Mass_Rebuild

* Fri Dec 16 2022 František Zatloukal <fzatlouk@redhat.com> - 122-2
- Rebuilt for duktape 2.7.0

* Wed Oct 26 2022 Vincent Mihalkovic <vmihalko@redhat.com> - 122-1
- rebase to 122

* Mon Aug 15 2022 Jan Rybar <jrybar@redhat.com> - 121-4
- duktape re-enabled

* Tue Aug 02 2022 Jan Rybar <jrybar@redhat.com> - 121-3
- switched back to mozjs until problems with duktape are fixed
- Related: bz#2109145

* Fri Jul 22 2022 Fedora Release Engineering <releng@fedoraproject.org> - 121-2
- Rebuilt for https://fedoraproject.org/wiki/Fedora_37_Mass_Rebuild

* Tue Jul 12 2022 Jan Rybar <jrybar@redhat.com> - 121-1
- Rebase to v.121

* Sun Feb 20 2022 Frantisek Zatloukal <fzatlouk@redhat.com> - 0.120-5
- switch to mozjs91

* Wed Feb 16 2022 Jan Rybar <jrybar@redhat.com> - 0.120-4
- file descriptor exhaustion (GHSL-2021-077)
- Resolves: CVE-2021-4115

* Wed Jan 26 2022 Timothée Ravier <tim@siosm.fr> - 0.120-3
- Fix for CVE-2021-4034

* Fri Jan 21 2022 Fedora Release Engineering <releng@fedoraproject.org> - 0.120-2
- Rebuilt for https://fedoraproject.org/wiki/Fedora_36_Mass_Rebuild

* Wed Oct 06 2021 Pete Walter <pwalter@fedoraproject.org> - 0.120-1
- Update to 0.120

* Fri Jul 23 2021 Fedora Release Engineering <releng@fedoraproject.org> - 0.118-3
- Rebuilt for https://fedoraproject.org/wiki/Fedora_35_Mass_Rebuild

* Thu May 20 2021 Jan Rybar <jrybar@redhat.com> - 0.118-2
- CVE-2021-3560 mitigation
- Resolves: CVE-2021-3560

* Mon Apr 26 2021 Jan Rybar <jrybar@redhat.com> - 0.118-1
- rebase to 0.118

* Tue Mar 02 2021 Zbigniew Jędrzejewski-Szmek <zbyszek@in.waw.pl> - 0.117-4
- Rebuilt for updated systemd-rpm-macros
  See https://pagure.io/fesco/issue/2583.

* Wed Jan 27 2021 Fedora Release Engineering <releng@fedoraproject.org> - 0.117-3
- Rebuilt for https://fedoraproject.org/wiki/Fedora_34_Mass_Rebuild

* Wed Aug 12 2020 Jan Rybar <jrybar@redhat.com> - 0.117-2
- update dependency to mozjs78

* Fri Jul 31 2020 Jan Rybar <jrybar@redhat.com> - 0.117-1
- Rebased to polkit-0.117

* Tue Jul 28 2020 Fedora Release Engineering <releng@fedoraproject.org> - 0.116-9
- Rebuilt for https://fedoraproject.org/wiki/Fedora_33_Mass_Rebuild

* Wed Jul 22 2020 Tom Stellard <tstellar@redhat.com> - 0.116-8
- Use make macros
- https://fedoraproject.org/wiki/Changes/UseMakeBuildInstallMacro

* Thu Jan 30 2020 Fedora Release Engineering <releng@fedoraproject.org> - 0.116-7
- Rebuilt for https://fedoraproject.org/wiki/Fedora_32_Mass_Rebuild

* Fri Oct 25 2019 Jan Rybar <jrybar@redhat.com> - 0.116-6
- jsauthority memleak fix

* Fri Sep 27 2019 Jan Rybar <jrybar@redhat.com> - 0.116-5
- pkttyagent: unread input flushed on terminal restore

* Sun Sep 08 2019 Kalev Lember <klember@redhat.com> - 0.116-4
- Rebuilt for mozjs60 s390x fixes

* Fri Aug 02 2019 Jan Rybar <jrybar@redhat.com> - 0.116-3
- pkttyagent: backport patch, get SIGTTOU in background job

* Fri Jul 26 2019 Fedora Release Engineering <releng@fedoraproject.org> - 0.116-2
- Rebuilt for https://fedoraproject.org/wiki/Fedora_31_Mass_Rebuild

* Thu May 02 2019 Pete Walter <pwalter@fedoraproject.org> - 0.116-1
- Update to 0.116

* Thu Feb 14 2019 Jan Rybar <jrybar@redhat.com> - 0.115-11
- pkttyagent: PolkitAgentTextListener leaves echo tty disabled if SIGINT/SIGTERM

* Fri Feb 08 2019 Pete Walter <pwalter@fedoraproject.org> - 0.115-10
- Move to mozjs60

* Tue Feb 05 2019 Jan Rybar <jrybar@redhat.com> - 0.115-9
- Allow uid=-1 for PolkitUnixProcess

* Sat Feb 02 2019 Fedora Release Engineering <releng@fedoraproject.org> - 0.115-8
- Rebuilt for https://fedoraproject.org/wiki/Fedora_30_Mass_Rebuild

* Tue Jan 08 2019 Colin Walters <walters@verbum.org> - 0.115-7
- Add security fix for
  https://bugs.chromium.org/p/project-zero/issues/detail?id=1692

* Fri Dec 07 2018 Jan Rybar <jrybar@redhat.com> - 0.115-6
- Fix of CVE-2018-19788, priv escalation with high UIDs
- Resolves: rhbz#1655926

* Thu Sep 27 2018 Owen Taylor <otaylor@redhat.com> - 0.115-5
- Fix installation with prefix != /usr

* Mon Aug 13 2018 Jan Rybar <jrybar@redhat.com> - 0.115-4
- Leaking zombie processess started by rules

* Fri Jul 20 2018 Jan Rybar <jrybar@redhat.com> - 0.115-3
- Warning raised by polkit when disconnected from ssh
- polkitagentlistener: resource leak - pointer to 'server'
- Error message raised on every 'systemctl start' in emergency.target

* Fri Jul 13 2018 Fedora Release Engineering <releng@fedoraproject.org> - 0.115-2
- Rebuilt for https://fedoraproject.org/wiki/Fedora_29_Mass_Rebuild

* Tue Jul 10 2018 Miloslav Trmač <mitr@redhat.com> - 0.115-1
- Update to 0.115 (CVE-2018-1116)

* Tue Apr 03 2018 Ray Strode <rstrode@redhat.com> - 0.114-1
- Update to 0.114

* Fri Feb 09 2018 Fedora Release Engineering <releng@fedoraproject.org> - 0.113-16
- Rebuilt for https://fedoraproject.org/wiki/Fedora_28_Mass_Rebuild

* Thu Aug 03 2017 Fedora Release Engineering <releng@fedoraproject.org> - 0.113-15
- Rebuilt for https://fedoraproject.org/wiki/Fedora_27_Binutils_Mass_Rebuild

* Thu Jul 27 2017 Fedora Release Engineering <releng@fedoraproject.org> - 0.113-14
- Rebuilt for https://fedoraproject.org/wiki/Fedora_27_Mass_Rebuild

* Thu Apr 13 2017 Richard Hughes <rhughes@redhat.com> - 0.113-13
- Add the its files from upstream.

* Tue Apr 4 2017 Miloslav Trmač <mitr@redhat.com> - 0.113-12
- Fix a memory leak in PolkitPermission.
  Patch by Rui Matos <tiagomatos@gmail.com>
  Resolves: #1433915

* Tue Apr 4 2017 Miloslav Trmač <mitr@redhat.com> - 0.113-11
- Revert back to the state in 0.113-7, undoing the untested changes.

* Tue Apr  4 2017 Peter Robinson <pbrobinson@fedoraproject.org> 0.113-10
- Move to an upstream snapshot, rebase patches

* Fri Mar 31 2017 Rex Dieter <rdieter@fedoraproject.org> - 0.113-9
- restore Provides: polkit-desktop-policy polkit-js-engine

* Thu Mar 30 2017 Peter Robinson <pbrobinson@fedoraproject.org> 0.113-8
- Use %%license, license needs to be in -libs as it's the only guaranteed installed package
- Move to mozjs38
- Other upstream fixes
- Spec cleanups

* Mon Feb 13 2017 Miloslav Trmač <mitr@redhat.com> - 0.113-7
- Fix memory leaks when calling authentication agents
  Resolves: #1380166

* Sat Feb 11 2017 Fedora Release Engineering <releng@fedoraproject.org> - 0.113-6
- Rebuilt for https://fedoraproject.org/wiki/Fedora_26_Mass_Rebuild

* Thu Feb 04 2016 Fedora Release Engineering <releng@fedoraproject.org> - 0.113-5
- Rebuilt for https://fedoraproject.org/wiki/Fedora_24_Mass_Rebuild

* Tue Jul 14 2015 Miloslav Trmač <mitr@redhat.com> - 0.113-4
- Bump the Obsoletes: to < 0.113-3 to account for the non-split 0.113-2.fc21
  Resolves: #1243004

* Sun Jul 12 2015 Rex Dieter <rdieter@fedoraproject.org> 0.113-3
- Obsoletes: polkit < 0.112-8 (handle multilib upgrade path)

* Fri Jul 10 2015 Miloslav Trmač <mitr@redhat.com> - 0.113-2
- Add a fully versioned dependency from polkit to polkit-libs
  Resolves: #1241759
- Require polkit-libs, not polkit, in polkit-devel

* Thu Jul 2 2015 Miloslav Trmač <mitr@redhat.com> - 0.113-1
- Update to polkit-0.113 (CVE-2015-3218, CVE-2015-3255, CVE-2015-3256,
  CVE-2015-4625)
  Resolves: #910262, #1175061, #1177930, #1194391, #1228739, #1233810

* Fri Jun 19 2015 Miloslav Trmač <mitr@redhat.com> - 0.112-11
- Add BuildRequires: systemd so that %%{_unitdir} is defined, to fix the build.

* Thu Jun 18 2015 Fedora Release Engineering <rel-eng@lists.fedoraproject.org> - 0.112-10
- Rebuilt for https://fedoraproject.org/wiki/Fedora_23_Mass_Rebuild

* Sun Jan 25 2015 Rex Dieter <rdieter@fedoraproject.org>  - 0.112-9
- polkit doesn't release reference counters of GVariant data (#1180886)
- fix ldconfig scriptlets (move to -libs subpkg)

* Sat Nov 08 2014 Colin Walters <walters@redhat.com> - 0.112-8
- Split separate -libs package, so that NetworkManager can just depend on
  that, without dragging in the daemon (as well as libmozjs17).  This
  allows the creation of more minimal systems that want programs like NM,
  but do not need the configurability of the daemon; it would be ok if only
  root is authorized.

* Sun Aug 17 2014 Fedora Release Engineering <rel-eng@lists.fedoraproject.org> - 0.112-7
- Rebuilt for https://fedoraproject.org/wiki/Fedora_21_22_Mass_Rebuild

* Tue Jul 22 2014 Kalev Lember <kalevlember@gmail.com> - 0.112-6
- Rebuilt for gobject-introspection 1.41.4

* Sat Jun 07 2014 Fedora Release Engineering <rel-eng@lists.fedoraproject.org> - 0.112-5
- Rebuilt for https://fedoraproject.org/wiki/Fedora_21_Mass_Rebuild

* Thu Jun  5 2014 Kay Sievers <kay@redhat.com> - 0.112-4
- backport upstream D-Bus "user bus" changes

* Mon Feb 10 2014 Miloslav Trmač <mitr@redhat.com> - 0.112-3
- Fix a PolkitAgentSession race condition
  Resolves: #1063193

* Sat Dec  7 2013 Miloslav Trmač <mitr@redhat.com> - 0.112-2
- Workaround pam_systemd setting broken XDG_RUNTIME_DIR
  Resolves: #1033774
- Always use mozjs-17.0 even if js-devel is installed

* Wed Sep 18 2013 Miloslav Trmač <mitr@redhat.com> - 0.112-1
- Update to polkit-0.112
- Resolves: #1009538, CVE-2013-4288

* Sun Aug 04 2013 Fedora Release Engineering <rel-eng@lists.fedoraproject.org> - 0.111-3
- Rebuilt for https://fedoraproject.org/wiki/Fedora_20_Mass_Rebuild

* Wed May 29 2013 Tomas Bzatek <tbzatek@redhat.com> - 0.111-2
- Fix a race on PolkitSubject type registration (#866718)

* Wed May 15 2013 Miloslav Trmač <mitr@redhat.com> - 0.111-1
- Update to polkit-0.111
  Resolves: #917888
- Use SpiderMonkey from mozjs17 instead of js
- Ship the signature in the srpm
- Try to preserve timestamps in (make install)

* Fri May 10 2013 Miloslav Trmač <mitr@redhat.com> - 0.110-4
- Shut up rpmlint about Summary:
- Build with V=1
- Use %%{_unitdir} instead of hard-coding the path
- Use the new systemd macros, primarily to run (systemctl daemon-reload)
  Resolves: #857382

* Fri May 10 2013 Miloslav Trmač <mitr@redhat.com> - 0.110-4
- Make the JavaScript engine mandatory.  The polkit-js-engine package has been
  removed, main polkit package Provides:polkit-js-engine for compatibility.
- Add Requires: polkit-pkla-compat
  Resolves: #908808

* Wed Feb 13 2013 Miloslav Trmač <mitr@redhat.com> - 0.110-3
- Don't ship pk-example-frobnicate in the "live" configuration
  Resolves: #878112

* Fri Feb  8 2013 Miloslav Trmač <mitr@redhat.com> - 0.110-2
- Own %%{_docdir}/polkit-js-engine-*
  Resolves: #907668

* Wed Jan  9 2013 David Zeuthen <davidz@redhat.com> - 0.110-1%{?dist}
- Update to upstream release 0.110

* Mon Jan  7 2013 Matthias Clasen <mclasen@redhat.com> - 0.109-2%{?dist}
- Build with pie and stuff

* Wed Dec 19 2012 David Zeuthen <davidz@redhat.com> 0.109-1%{?dist}
- Update to upstream release 0.109
- Drop upstreamed patches

* Thu Nov 15 2012 David Zeuthen <davidz@redhat.com> 0.108-3%{?dist}
- Attempt to open the correct libmozjs185 library, otherwise polkit
  authz rules will not work unless js-devel is installed (fdo #57146)

* Wed Nov 14 2012 David Zeuthen <davidz@redhat.com> 0.108-2%{?dist}
- Include gmodule-2.0 to avoid build error

* Wed Nov 14 2012 David Zeuthen <davidz@redhat.com> 0.108-1%{?dist}
- Update to upstream release 0.108
- Drop upstreamed patches
- This release dynamically loads the JavaScript interpreter and can
  cope with it not being available. In this case, polkit authorization
  rules are not processed and the defaults for an action - as defined
  in its .policy file - are used for authorization decisions.
- Add new meta-package, polkit-js-engine, that pulls in the required
  JavaScript bits to make polkit authorization rules work. The default
  install - not the minimal install - should include this package

* Wed Oct 10 2012 Adam Jackson <ajax@redhat.com> 0.107-4
- Don't crash if initializing the server object fails

* Tue Sep 18 2012 David Zeuthen <davidz@redhat.com> 0.107-3%{?dist}
- Authenticate as root if e.g. the wheel group is empty (#834494)

* Fri Jul 27 2012 Fedora Release Engineering <rel-eng@lists.fedoraproject.org> - 0.107-2
- Rebuilt for https://fedoraproject.org/wiki/Fedora_18_Mass_Rebuild

* Wed Jul 11 2012 David Zeuthen <davidz@redhat.com> 0.107-1%{?dist}
- Update to upstream release 0.107

* Fri Jun 29 2012 David Zeuthen <davidz@redhat.com> 0.106-2%{?dist}
- Add forgotten Requires(pre): shadow-utils

* Thu Jun 07 2012 David Zeuthen <davidz@redhat.com> 0.106-1%{?dist}
- Update to upstream release 0.106
- Authorizations are no longer controlled by .pkla files - from now
  on, use the new .rules files described in the polkit(8) man page

* Tue Apr 24 2012 David Zeuthen <davidz@redhat.com> 0.105-1%{?dist}
- Update to upstream release 0.105
- Nuke patches that are now upstream
- Change 'PolicyKit' to 'polkit' in summary and descriptions

* Thu Mar 08 2012 David Zeuthen <davidz@redhat.com> 0.104-6%{?dist}
- Don't leak file descriptors (bgo #671486)

* Mon Feb 13 2012 Matthias Clasen <mclasen@redhat.com> - 0.104-5%{?dist}
- Make the -docs subpackage noarch

* Mon Feb 06 2012 David Zeuthen <davidz@redhat.com> 0.104-4%{?dist}
- Set error if we cannot obtain a PolkitUnixSession for a given PID (#787222)

* Sat Jan 14 2012 Fedora Release Engineering <rel-eng@lists.fedoraproject.org> - 0.104-3
- Rebuilt for https://fedoraproject.org/wiki/Fedora_17_Mass_Rebuild

* Tue Jan 03 2012 David Zeuthen <davidz@redhat.com> 0.104-2%{?dist}
- Nuke the ConsoleKit run-time requirement

* Tue Jan 03 2012 David Zeuthen <davidz@redhat.com> 0.104-1%{?dist}
- Update to upstream release 0.104
- Force usage of systemd (instead of ConsoleKit) for session tracking

* Tue Dec 06 2011 David Zeuthen <davidz@redhat.com> 0.103-1%{?dist}
- Update to upstream release 0.103
- Drop upstreamed patch
- Drop Fedora-specific policy, it is now upstream (fdo #41008)

* Wed Oct 26 2011 Fedora Release Engineering <rel-eng@lists.fedoraproject.org> - 0.102-3
- Rebuilt for glibc bug#747377

* Tue Oct 18 2011 David Zeuthen <davidz@redhat.com> 0.102-2%{?dist}
- Add patch to neuter the annoying systemd behavior where stdout/stderr
  is sent to the system logs

* Thu Aug 04 2011 David Zeuthen <davidz@redhat.com> 0.102-1
- Update to 0.102 release

* Fri May 13 2011 Bastien Nocera <bnocera@redhat.com> 0.101-7
- Allow setting the pretty hostname without a password for wheel,
  change matches systemd in git

* Mon May  2 2011 Matthias Clasen <mclasen@redhat.com> - 0.101-6
- Update the action id of the datetime mechanism

* Tue Apr 19 2011 David Zeuthen <davidz@redhat.com> - 0.101-5
- CVE-2011-1485 (#697951)

* Tue Mar 22 2011 Kevin Kofler <Kevin@tigcc.ticalc.org> - 0.101-4
- Also allow org.kde.kcontrol.kcmclock.save without password for wheel

* Thu Mar 17 2011 David Zeuthen <davidz@redhat.com> - 0.101-3
- Fix typo in pkla file (thanks notting)

* Thu Mar 17 2011 David Zeuthen <davidz@redhat.com> - 0.101-2
- Nuke desktop_admin_r and desktop_user_r groups - just use the
  wheel group instead (#688363)
- Update the set of configuration directives that gives users
  in the wheel group extra privileges

* Thu Mar 03 2011 David Zeuthen <davidz@redhat.com> - 0.101-1
- New upstream version

* Mon Feb 21 2011 David Zeuthen <davidz@redhat.com> - 0.100-1
- New upstream version

* Wed Feb 09 2011 Fedora Release Engineering <rel-eng@lists.fedoraproject.org> - 0.98-7
- Rebuilt for https://fedoraproject.org/wiki/Fedora_15_Mass_Rebuild

* Fri Jan 28 2011 Matthias Clasen <mclasen@redhat.com> - 0.98-6
- Own /usr/libexec/polkit-1

* Fri Nov 12 2010 Matthias Clasen <mclasen@redhat.com> - 0.98-5
- Enable introspection

* Thu Sep 02 2010 David Zeuthen <davidz@redhat.com> - 0.98-4
- Fix #629515 in a way that doesn't require autoreconf

* Thu Sep 02 2010 David Zeuthen <davidz@redhat.com> - 0.98-2
- Include polkitagentenumtypes.h (#629515)

* Mon Aug 23 2010 Matthias Clasen <mclasen@redhat.com> - 0.98-1
- Update to upstream release 0.98
- Co-own /usr/share/gtk-doc (#604410)

* Wed Aug 18 2010 Matthias Clasen <mclasen@redhat.com> - 0.97-5
- Rebuid to work around bodhi limitations

* Wed Aug 18 2010 Matthias Clasen <mclasen@redhat.com> - 0.97-4
- Fix a ConsoleKit interaction bug

* Fri Aug 13 2010 David Zeuthen <davidz@redhat.com> - 0.97-3
- Add a patch to make pkcheck(1) work the way libvirtd uses it (#623257)
- Require GLib >= 2.25.12 instead of 2.25.11
- Ensure polkit-gnome packages earlier than 0.97 are not used with
  these packages

* Mon Aug 09 2010 David Zeuthen <davidz@redhat.com> - 0.97-2
- Rebuild

* Mon Aug 09 2010 David Zeuthen <davidz@redhat.com> - 0.97-1
- Update to 0.97. This release contains a port from EggDBus to the
  GDBus code available in recent GLib releases.

* Fri Jan 15 2010 David Zeuthen <davidz@redhat.com> - 0.96-1
- Update to 0.96
- Disable introspection support for the time being

* Fri Nov 13 2009 David Zeuthen <davidz@redhat.com> - 0.95-2
- Rebuild

* Fri Nov 13 2009 David Zeuthen <davidz@redhat.com> - 0.95-1
- Update to 0.95
- Drop upstreamed patches

* Tue Oct 20 2009 Matthias Clasen <mclasen@redhat.com> - 0.95-0.git20090913.3
- Fix a typo in pklocalauthority(8)

* Mon Sep 14 2009 David Zeuthen <davidz@redhat.com> - 0.95-0.git20090913.2
- Refine how Obsolete: is used and also add Provides: (thanks Jesse
  Keating and nim-nim)

* Mon Sep 14 2009 David Zeuthen <davidz@redhat.com> - 0.95-0.git20090913.1
- Add bugfix for polkit_unix_process_new_full() (thanks Bastien Nocera)
- Obsolete old PolicyKit packages

* Sun Sep 13 2009 David Zeuthen <davidz@redhat.com> - 0.95-0.git20090913
- Update to git snapshot
- Drop upstreamed patches
- Turn on GObject introspection
- Don't delete desktop_admin_r and desktop_user_r groups when
  uninstalling polkit-desktop-policy

* Fri Sep 11 2009 David Zeuthen <davidz@redhat.com> - 0.94-4
- Add some patches from git master
- Sort pkaction(1) output
- Bug 23867 – UnixProcess vs. SystemBusName aliasing

* Thu Aug 13 2009 David Zeuthen <davidz@redhat.com> - 0.94-3
- Add desktop_admin_r and desktop_user_r groups along with a first cut
  of default authorizations for users in these groups.

* Wed Aug 12 2009 David Zeuthen <davidz@redhat.com> - 0.94-2
- Disable GObject Introspection for now as it breaks the build

* Wed Aug 12 2009 David Zeuthen <davidz@redhat.com> - 0.94-1
- Update to upstream release 0.94

* Sun Jul 26 2009 Fedora Release Engineering <rel-eng@lists.fedoraproject.org> - 0.93-3
- Rebuilt for https://fedoraproject.org/wiki/Fedora_12_Mass_Rebuild

* Mon Jul 20 2009 David Zeuthen <davidz@redhat.com> - 0.93-2
- Rebuild

* Mon Jul 20 2009 David Zeuthen <davidz@redhat.com> - 0.93-1
- Update to 0.93

* Tue Jun 09 2009 David Zeuthen <davidz@redhat.com> - 0.92-3
- Don't make docs noarch (I *heart* multilib)
- Change license to LGPLv2+

* Mon Jun 08 2009 David Zeuthen <davidz@redhat.com> - 0.92-2
- Rebuild

* Mon Jun 08 2009 David Zeuthen <davidz@redhat.com> - 0.92-1
- Update to 0.92 release

* Wed May 27 2009 David Zeuthen <davidz@redhat.com> - 0.92-0.git20090527
- Update to 0.92 snapshot

* Mon Feb  9 2009 David Zeuthen <davidz@redhat.com> - 0.91-1
- Initial spec file.
