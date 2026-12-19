%global debug_package %{nil}
Name:           athanor-base-config
Version:        45.0.0
Release:        6%{?athanor_content}%{?dist}
Summary:        Athanor OS Base Configuration (Systemd, Branding, GPG)

License:        GPL-3.0-or-later
URL:            https://github.com/ars-regia/athanor
BuildArch:      noarch

Provides:       fedora-logos = 45
Provides:       fedora-logos = %{version}-%{release}
Obsoletes:      fedora-logos < 45
Provides:       fedora-logos-httpd = 45
Provides:       fedora-logos-httpd = %{version}-%{release}
Obsoletes:      fedora-logos-httpd < 45
Provides:       system-logos = 45
Provides:       system-logos = %{version}-%{release}
Obsoletes:      system-logos < 45
Provides:       system-logos-httpd = 45
Provides:       system-logos-httpd = %{version}-%{release}
Obsoletes:      system-logos-httpd < 45
Provides:       fedora-release = 45
Provides:       fedora-release = %{version}-%{release}
Obsoletes:      fedora-release < 45
Provides:       fedora-release-systemd = 45
Provides:       fedora-release-systemd = %{version}-%{release}
Obsoletes:      fedora-release-systemd < 45
Provides:       fedora-release-identity = 45
Provides:       fedora-release-identity = %{version}-%{release}
Obsoletes:      fedora-release-identity < 45
Provides:       fedora-release-common = 45
Provides:       fedora-release-common = %{version}-%{release}
Obsoletes:      fedora-release-common < 45
Provides:       system-release = 45
Provides:       system-release = %{version}-%{release}
Provides:       system-release(45)
Obsoletes:      system-release < 45
%description
This package provides the foundational configuration for Athanor Base: os-release
and the fedora-release identity, Dracut configuration, systemd presets, units and
tmpfiles, sshd, coredump and journald drop-ins, SELinux mode,
Plymouth branding, repository definitions and GPG keys.

%prep
# No extraction needed, files are injected in install phase.

%build
# Nothing to build

%install
mkdir -p %{buildroot}
find %{_sourcedir} -mindepth 1 -maxdepth 1 ! -name "*.spec" -exec cp -a {} %{buildroot}/ \;
mkdir -p %{buildroot}/usr/lib/tmpfiles.d
mv %{buildroot}/etc/tmpfiles.d/* %{buildroot}/usr/lib/tmpfiles.d/
rm -rf %{buildroot}/etc/tmpfiles.d

# BEGIN SUPPORT_END
# The end of the support period in os-release (ADR-0081, #1662), from release 1.1 on (ADR-0151).
# The release build passes --define "athanor_release_version X.Y[.Z]" and either
# --define "athanor_support_end YYYY-MM-DD" or --define "athanor_market_date YYYY-MM-DD": the date
# the product line was placed on the market (1.0's for every 1.x, doc_pipeline.md PQ7), five years
# before the end. A build without a version, or before 1.1, writes none and refuses a date.
# The defines change the package but not athanor_content: the tooling that passes them must put
# them in the Release too, or two builds share one NEVRA.
release_version="%{?athanor_release_version}"
support_end="%{?athanor_support_end}"
market_date="%{?athanor_market_date}"
valid_date() {
    printf '%%s' "$1" | grep -Eq '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' && [ "$(date -u -d "$1" +%%F 2>&1)" = "$1" ]
}
writes_end=false
if [ -n "$release_version" ]; then
    if ! printf '%%s' "$release_version" | grep -Eq '^[0-9]+\.[0-9]+(\.[0-9]+)?$'; then
        echo "athanor-base-config: invalid athanor_release_version '$release_version' (expected X.Y or X.Y.Z)" >&2
        exit 1
    fi
    major=$(printf '%%s' "$release_version" | cut -d. -f1)
    minor=$(printf '%%s' "$release_version" | cut -d. -f2)
    if [ "$major" -gt 1 ] || { [ "$major" -eq 1 ] && [ "$minor" -ge 1 ]; }; then
        writes_end=true
    fi
fi
if [ "$writes_end" = false ]; then
    if [ -n "$support_end$market_date" ]; then
        echo "athanor-base-config: SUPPORT_END starts with release 1.1 (ADR-0151), not '${release_version:-no version}'" >&2
        exit 1
    fi
else
    if [ -n "$support_end" ] && [ -n "$market_date" ]; then
        echo "athanor-base-config: pass athanor_support_end or athanor_market_date, not both" >&2
        exit 1
    fi
    if [ -n "$market_date" ]; then
        if ! valid_date "$market_date"; then
            echo "athanor-base-config: invalid athanor_market_date '$market_date' (expected YYYY-MM-DD)" >&2
            exit 1
        fi
        year=$(printf '%%s' "$market_date" | cut -d- -f1)
        month_day=$(printf '%%s' "$market_date" | cut -d- -f2-)
        end_year=$((year + 5))
        # Five years after 29 February is 28 February when that year has no 29th.
        if [ "$month_day" = "02-29" ] && ! valid_date "$end_year-02-29"; then
            month_day="02-28"
        fi
        support_end="$end_year-$month_day"
    fi
    if [ -z "$support_end" ]; then
        echo "athanor-base-config: release $release_version needs athanor_support_end or athanor_market_date (ADR-0081)" >&2
        exit 1
    fi
    if ! valid_date "$support_end"; then
        echo "athanor-base-config: invalid athanor_support_end '$support_end' (expected YYYY-MM-DD)" >&2
        exit 1
    fi
    grep -v '^SUPPORT_END=' %{buildroot}/usr/lib/os-release > %{buildroot}/usr/lib/os-release.tmp
    printf 'SUPPORT_END=%%s\n' "$support_end" >> %{buildroot}/usr/lib/os-release.tmp
    mv %{buildroot}/usr/lib/os-release.tmp %{buildroot}/usr/lib/os-release
fi
# END SUPPORT_END

%files
/etc/pki/rpm-gpg/*
/etc/selinux/config
/etc/yum.repos.d/*
/etc/firewalld/zones/public.xml
/etc/systemd/system/rpm-ostree-countme.timer
/etc/systemd/system/debug-shell.service
/etc/ssh/sshd_config.d/*
/etc/systemd/coredump.conf.d/*
/usr/lib/systemd/system/*
%attr(0755,root,root) /usr/libexec/athanor-firewall-zone-migrate
/usr/lib/tmpfiles.d/*
/usr/lib/systemd/journald.conf.d/*
/usr/lib/fedora-release
/usr/lib/os-release
/usr/lib/dracut/dracut.conf.d/*
/usr/lib/systemd/system-preset/*
/usr/lib/systemd/system/scx_loader.service.d/*
/usr/lib/sysusers.d/*
/usr/lib/udev/rules.d/*
/usr/share/pixmaps/*
/usr/share/polkit-1/rules.d/40-athanor-locale1.rules
/usr/share/plymouth/themes/spinner/watermark.png

%changelog
* Sat Dec 19 2026 Athanor Forge <forge@athanor.os> - 45.0.0-6
- Ship 40-athanor-locale1.rules (doc_languages.md LN5, LN19 step 3): systemd-localed's set-locale and
  set-keyboard stay under an administrator's authorisation, kept for the polkit session, over the
  COSMIC rules that grant them to wheel without one

* Tue Dec 08 2026 Athanor Forge <forge@athanor.os> - 45.0.0-5
- Drop the Requires on glibc-langpack-it and glibc-langpack-en (doc_languages.md LN19 step 1):
  glibc-all-langpacks, which the image keeps, already ships their locales

* Fri Nov 20 2026 Athanor Forge <forge@athanor.os> - 45.0.0-4
- Turn the QEMU guest agent off until a person enables it (ADR-0144): a preset line disables it,
  and 99-zz-athanor-qemu-guest-agent.rules takes back the start that qemu-guest-agent's own udev
  rule asks for whenever the hypervisor offers the port. Once enabled, a drop-in limits it to an
  allow-list of RPCs, without commands, files, passwords or SSH keys, under NoNewPrivileges=yes

* Wed Nov 04 2026 Athanor Forge <forge@athanor.os> - 45.0.0-3
- rpmfusion.repo: back to the Fedora 45 GA layout now that the *-updates-released-45 metalinks
  answer with mirrors: the updates repos are enabled and the updates-testing repos removed (#802)

* Sun Oct 25 2026 Athanor Forge <forge@athanor.os> - 45.0.0-2
- rpmfusion.repo: Fedora 45 pre-release layout. The updates repos are disabled and the updates-testing
  repos enabled, because the *-updates-released metalinks answer 404 until GA; the switch back at GA
  is tracked in #802

* Wed Oct 21 2026 Athanor Forge <forge@athanor.os> - 45.0.0-1
- Fedora 45 base: os-release names release 45 (VERSION, VERSION_ID, PRETTY_NAME, CPE_NAME,
  PLATFORM_ID), and the fedora-release, system-release and logos provides follow it

* Thu Nov 05 2026 Athanor Forge <forge@athanor.os> - 43.0.0-20
- Mask debug-shell.service (/etc/systemd/system/debug-shell.service -> /dev/null): systemd ships
  a root shell on tty9 without a password, and no route, systemd's own included, may start it on
  a production image (doc_software.md, decision 1). A debug build can unmask it

* Thu Oct 15 2026 Athanor Forge <forge@athanor.os> - 43.0.0-19
- Ship athanor-firewall-zone-migrate.service, a oneshot that runs once before firewalld and
  gives back the public zone to the image where Anaconda's firewall-offline-cmd wrote it with
  ssh (and mdns) open; a zone edited by hand is left alone (ADR-0116)

* Thu Oct 08 2026 Athanor Forge <forge@athanor.os> - 43.0.0-18
- Presets: disable rpm-ostree-countme.timer (and mask it), and unbound-anchor.timer;
  Fedora's preset enabled both. sshd.service stays enabled by Fedora's preset: new installs turn it off
  in the kickstart, existing installs keep their state
- Ship firewalld's public zone without mdns and ssh; the home zone keeps both

* Wed Oct 07 2026 Athanor Forge <forge@athanor.os> - 43.0.0-17
- Drop SUPPORT_END from os-release until 1.0: the five-year support period runs from
  the date 1.0 is placed on the market, so the 1.0 release sets it (PQ7, ADR-0081)

* Wed Oct 07 2026 Athanor Forge <forge@athanor.os> - 43.0.0-16
- Drop org.containers.bootc.rules: no package of the image declares the action it grants

* Wed Oct 07 2026 Athanor Forge <forge@athanor.os> - 43.0.0-15
- Drop the comment lines from os-release: bootc-image-builder rejects any non-empty
  line without "=" ("readOSRelease: invalid input"), so the ISO could not be built.
  ADR-0081 records where SUPPORT_END comes from.

* Wed Oct 07 2026 Athanor Forge <forge@athanor.os> - 43.0.0-14
- Add SUPPORT_END to os-release: the end of the five-year support period of the product
  line (ADR-0081)

* Tue Oct 06 2026 Athanor Forge <forge@athanor.os> - 43.0.0-13
- Drop /etc/grub.d/01_athanor_grub_auth: it set the GRUB superuser "admin" with the placeholder
  hash CHANGE_THIS_PBKDF2_HASH_IN_PRODUCTION, so the shipped stanza was a placeholder in
  a security path. The GRUB menu is not password-protected in 1.0; whether and how to protect
  it belongs to the boot-chain decision.

* Tue Oct 06 2026 Athanor Forge <forge@athanor.os> - 43.0.0-12
- Point URL at the project repository
- Correct the %description: there is no GDM branding, list what the package ships

* Thu Oct 01 2026 Athanor Forge <forge@athanor.os> - 43.0.0-11
- Drop kargs.d 02-06: the base kernel command line now comes from athanor-kernel-profile,
  generated from profile.toml (doc_kernel_profile.md, section 6). Removed with them:
  wrong or invalid parameters (pti=on, amd_iommu=on, lam=on, arm64.mte=on), oops=panic
  (D19), parameters that only restate kernel defaults, and the capability-specific
  mem_encrypt, kvm_amd.sev and kvm_intel.tdx, which belong to roles.

* Thu Sep 24 2026 Athanor Forge <forge@athanor.os> - 43.0.0-10
- Drop the override of bootc-fetch-apply-updates.service: it called `bootc upgrade --stage`,
  a flag bootc 1.16 does not have. The stock timer stays disabled by athanor-update's preset.

* Fri Sep 18 2026 Athanor Forge <forge@athanor.os> - 43.0.0-9
- Rename 99-Athanor-Base.preset to 80-athanor-base.preset, so mcelog.service is really
  disabled. systemd takes the FIRST preset line that matches a unit, in lexicographic
  order of file name, and Fedora's 90-default.preset carries "enable mcelog.*": at 99
  this file was read after it and the disable line was never reached, so preset-all
  left the enablement symlink base-atomic ships and every installation booted a failing
  mcelog.service. The same shadowing hid "disable NetworkManager-wait-online.service",
  which 90-default.preset enables; both now take effect.
- Drop the preset lines for plymouth-quit-wait.service and systemd-udev-settle.service.
  Neither unit has an [Install] section, so neither can be enabled or disabled and the
  lines never did anything.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 43.0.0-8
- Disable mcelog.service, which base-atomic ships, through the preset. The kernel
  reports machine checks on every vendor; mcelog is deprecated upstream and fails on
  AMD family 17h and later.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 43.0.0-7
- Remove kargs.d/07-btrfs-root.toml. A rootflags=compress=zstd:1 applied to every
  installation would keep an ext4 or xfs root from mounting; the installer now adds the
  option to the installed deployment only when its root is btrfs.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 43.0.0-6
- Remove athanor-journal-seal.service, its preset line and Seal=yes from
  99-immutable.conf. Fedora builds systemd without gcrypt, so journalctl has no
  forward-secure sealing, --setup-keys fails and the unit failed on every boot while
  sealing was never in effect. Storage=persistent stays.
* Thu Sep 17 2026 Athanor Forge <forge@athanor.os> - 43.0.0-5
- Mount the btrfs root with compress=zstd:1 through rootflags= in
  kargs.d/07-btrfs-root.toml. The installer now removes the / line Anaconda writes to
  /etc/fstab, which systemd-remount-fs cannot apply to a composefs root, and that line
  was the only place the option lived; the initrd never applied it.
- Drop "disable systemd-remount-fs.service" from the preset: the unit has no [Install]
  section, so the line never had an effect.
* Wed Sep 16 2026 Athanor Forge <forge@athanor.os> - 43.0.0-4
- Drop the nvidia-powerd/nvidia-persistenced preset enables and the nvidia-persistenced
  sysusers entry: the vendor packages own them in the NVIDIA images, and the default image
  never installs the NVIDIA driver (doc_system_image.md, S3)
* Wed Sep 16 2026 Athanor Forge <forge@athanor.os> - 43.0.0-3
- Move the NVIDIA configuration and the negativo17 repository to athanor-nvidia-config (doc_system_image.md, S3)
* Fri Jul 31 2026 Athanor <athanor@customer.mlnnita1.isp.starlink.com> - 1.0.0-6
- Add Provides and Obsoletes for fedora-logos to avoid conflicts during system image build
* Thu Jul 30 2026 Athanor <athanor@customer.mlnnita1.isp.starlink.com> - 1.0.0-5
- Trigger rebuild to execute deduplication fix
* Tue Jul 14 2026 Athanor Forge <forge@athanor.os> - 1.0.0-3
- Require glibc-langpack-it and glibc-langpack-en to guarantee Bedrock locale availability across all apps when glibc-all-langpacks is pruned

* Mon Jul 06 2026 Athanor Forge <forge@athanor.os> - 1.0.0-2
- Add enable nvidia-persistenced.service to systemd preset for deterministic GPU node creation

* Wed Jul 01 2026 Athanor Forge <forge@athanor.os> - 1.0.0-1
- Initial encapsulation of raw files into RPM for Bedrock logic
