# Athanor's cosmic-comp: the upstream release at Fedora's version, built from upstream's
# archive with five patches of ours; Fedora's own downstream patches are not carried, and
# License and Requires were copied from Fedora's spec, so a bump diffs them by hand. Same
# Name so that it replaces Fedora's build instead of sitting beside it (like
# forge/specs/just). The release spells out Fedora's, so that 1.8.0-1.fc45.athanor1 sorts
# above 1.8.0-1.fc45 and below 1.8.0-2.fc45: the Nix builder defines no %%dist.
%global fedora_release 2.fc45
# The commit of upstream's tag epoch-%{version}, embedded as GIT_HASH.
%global commit 0681eaf68324d2afd8cac175d1e10a22b7d34cdf
%global cosmic_minver 1.8.0

Name:           cosmic-comp
Version:        1.12.0
Release:        %{fedora_release}.athanor1
Summary:        Wayland compositor of the COSMIC desktop, with Athanor's focus fix

# Fedora's full expression: the binary statically links the crates. GPL-3.0-only is cosmic-comp's own.
License:        (0BSD OR Apache-2.0 OR MIT) AND (Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT) AND (Apache-2.0 OR BSD-2-Clause OR MIT) AND (Apache-2.0 OR BSD-3-Clause OR MIT) AND (Apache-2.0 OR BSD-3-Clause) AND (Apache-2.0 OR CC0-1.0 OR MIT) AND (Apache-2.0 OR GPL-2.0-only) AND (Apache-2.0 OR LGPL-2.1-or-later OR MIT) AND (Apache-2.0 OR MIT OR Zlib) AND (Apache-2.0 OR MIT) AND (LGPL-3.0-or-later OR MIT) AND (MIT OR Unlicense) AND Apache-2.0 AND BSD-2-Clause AND BSD-3-Clause AND BSL-1.0 AND CC0-1.0 AND GPL-3.0-only AND ISC AND MIT AND MPL-2.0 AND Unicode-3.0 AND Zlib
URL:            https://github.com/pop-os/cosmic-comp
Source0:        https://github.com/pop-os/cosmic-comp/archive/epoch-%{version}/cosmic-comp-%{version}.tar.gz
# The wayland-backend that Source0's Cargo.lock resolves, its checksum the lock's, unpacked
# under vendor/ for Patch4.
%global wayland_backend_version 0.3.17
Source1:        https://static.crates.io/crates/wayland-backend/wayland-backend-%{wayland_backend_version}.crate
# Patch0 and Patch1 are submitted upstream; drop each when a release carries it.
Patch0:         0001-shell-focus-Reconcile-focus-when-a-layer-surface-cha.patch
Patch1:         0002-build-Take-the-commit-hash-from-GIT_HASH-when-it-is-.patch
# A command makes cosmic-comp a kiosk with no key bindings; athanor-session starts the
# desktop as that command and passes --keep-shortcuts to keep them (#144). Not submitted yet.
Patch2:         0003-main-Add-keep-shortcuts-to-keep-the-key-bindings-wit.patch
# Patch3 (0004-shell-focus-Focus-the-lock-surface-when-nothing-hold.patch) was merged upstream
# in epoch-1.12.0 (`shell.session_lock.is_none()` in `refresh_focus`), so it is dropped from
# this release.
#
# wayland-backend's wire parser accepted nulls the signature forbids; Patch4 rejects them as
# libwayland does and answers a malformed request with a protocol error. Its hunks are those of
# changes 1 and 2 that Sulphur carries on wayland-backend 0.3.17, applied to the spec's copy
# (forge/specs/athanor-sulphur/athanor-sulphur-1.0.0/vendor/wayland-backend/PATCHES.md). Not
# submitted. Drop it with a wayland-backend release that rejects these nulls.
Patch4:         0005-wayland-backend-Reject-nulls-the-wire-signature-forb.patch

BuildRequires:  cargo rust

Requires:       libseat%{?_isa}
Requires:       libwayland-server%{?_isa}
Requires:       xorg-x11-server-Xwayland
Requires:       cosmic-icon-theme >= %{cosmic_minver}

%description
The compositor of the COSMIC desktop, built from the upstream release archive with the crates
pinned by its Cargo.lock, plus a patch that reconciles the keyboard focus when a layer surface
changes its keyboard interactivity. Athanor's launcher needs it.

%prep
%autosetup -N -n cosmic-comp-epoch-%{version}
mkdir vendor
tar -xzf %{SOURCE1} -C vendor
%autopatch -p1

%build
%set_build_flags
# Patch1 makes build.rs record this commit instead of asking git, which a source archive lacks.
export GIT_HASH=%{commit}
# Upstream's release profile (no cargo-rpm-macros; rpmbuild runs with --nodeps), with the flags
# forge/config/rpmmacros exported for every %build until #1350, unchanged (ADR-0143 decision 2).
RUSTFLAGS="-C target-cpu=x86-64-v3 -C opt-level=3 -C codegen-units=16 -C strip=symbols -C link-arg=-fuse-ld=mold" CARGO_PROFILE_RELEASE_LTO=thin CARGO_PROFILE_RELEASE_PANIC=abort CARGO_PROFILE_RELEASE_STRIP=symbols cargo build --release --locked

%install
# What the `install` recipe of upstream's justfile installs.
install -Dm0755 target/release/cosmic-comp %{buildroot}%{_bindir}/cosmic-comp
install -Dm0644 data/keybindings.ron \
    %{buildroot}%{_datadir}/cosmic/com.system76.CosmicSettings.Shortcuts/v1/defaults
install -Dm0644 data/tiling-exceptions.ron \
    %{buildroot}%{_datadir}/cosmic/com.system76.CosmicSettings.WindowRules/v1/tiling_exception_defaults

%files
%license LICENSE
%{_bindir}/cosmic-comp
%{_datadir}/cosmic/com.system76.CosmicSettings.Shortcuts/v1/defaults
%{_datadir}/cosmic/com.system76.CosmicSettings.WindowRules/v1/tiling_exception_defaults

%changelog
* Sat Nov 28 2026 Athanor Forge <forge@athanor.os> - 1.12.0-2.fc45.athanor1
- Fedora's cosmic-comp 1.12.0-2.fc45; drop Patch3 (merged upstream), bump vendored
  wayland-backend to 0.3.17, and rebase Patch0, Patch2 and Patch4.

* Wed Nov 25 2026 Athanor Forge <forge@athanor.os> - 1.11.0-2.fc45.athanor3
- State in the spec the Rust flags that the forge's RPM macros exported for every build
  (#1350): the same flags, the same payload.

* Mon Nov 16 2026 Athanor Forge <forge@athanor.os> - 1.11.0-2.fc45.athanor2
- Build against wayland-backend 0.3.15 with a wire parser that rejects a null its signature
  forbids, as libwayland does, and answers a malformed request with a protocol error.

* Sun Nov 15 2026 Athanor Forge <forge@athanor.os> - 1.11.0-2.fc43.athanor2
- Build against wayland-backend 0.3.15 with a wire parser that rejects a null its signature
  forbids, as libwayland does, and answers a malformed request with a protocol error.

* Sun Nov 01 2026 Athanor Forge <forge@athanor.os> - 1.11.0-2.fc45.athanor1
- Fedora's cosmic-comp 1.11.0-2.fc45.

* Fri Oct 30 2026 Athanor Forge <forge@athanor.os> - 1.11.0-2.fc43.athanor1
- Fedora's cosmic-comp 1.11.0-2.fc43.

* Sun Oct 25 2026 Athanor Forge <forge@athanor.os> - 1.10.0-2.fc45.athanor2
- Focus the lock surface when the session locks with no window and no keyboard focus: the
  locker's password field took no keys until a click (pop-os/cosmic-greeter#474).

* Sat Oct 24 2026 Athanor Forge <forge@athanor.os> - 1.10.0-2.fc43.athanor3
- Focus the lock surface when the session locks with no window and no keyboard focus: the
  locker's password field took no keys until a click (pop-os/cosmic-greeter#474).

* Wed Oct 21 2026 Athanor Forge <forge@athanor.os> - 1.10.0-2.fc45.athanor1
- Fedora's cosmic-comp 1.10.0-2.fc45.

* Thu Oct 15 2026 Athanor Forge <forge@athanor.os> - 1.10.0-2.fc43.athanor2
- Add --keep-shortcuts: with a command on the command line cosmic-comp ran as a kiosk and
  loaded no key bindings, so the desktop session had no shortcuts, volume keys included (#144).

* Fri Oct 09 2026 Athanor Forge <forge@athanor.os> - 1.10.0-2.fc43.athanor1
- Fedora's cosmic-comp 1.10.0-2.fc43.

* Thu Oct 08 2026 Athanor Forge <forge@athanor.os> - 1.9.0-1.fc43.athanor1
- Fedora's cosmic-comp 1.9.0-1.fc43; both patches still apply.

* Fri Oct 02 2026 Athanor Forge <forge@athanor.os> - 1.8.0-1.fc43.athanor1
- Fedora's cosmic-comp 1.8.0-1.fc43 built from the upstream archive, with the layer-surface
  focus patch.
