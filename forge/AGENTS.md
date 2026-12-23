# forge: area rules

These rules add to the root `AGENTS.md`. `forge/README.md` maps this directory; the build
system is specified in `docs/architecture/doc_build_system.md` and package development in
`docs/architecture/doc_forge_development_guide.md`. The kernel has its own rules in
`forge/specs/azoth/AGENTS.md`.

- **The four golden rules** (development guide, section 2): no dynamic downloads in a spec,
  no `%pre` or `%post` that writes under `/usr` or `/etc`, no disabled security
  (`gpgcheck=0`, weakened hardening flags), no network during the build.
- **Never raise `Release` by hand** in a spec whose `Release` carries `%{?athanor_content}`.
  A DAG build appends `.h` and ten hex digits of the package's content hash
  (`doc_build_system.md`, section 5), so every payload change has its own version-release; no
  `%changelog` entry is needed either. The specs in `RELEASE_BY_HAND` of `scripts/verify.py`
  follow an upstream release instead: there a payload change raises `Release` and adds a
  `%changelog` entry in the spec's existing style, except `azoth-microvm`, whose release is the
  kernel's, and the directories of `RELEASE_UNPACKAGED`, which no package reads. `verify.py
  specs` holds every other spec to the macro.
- **Declare every runtime need** as `Requires:` or in `config/packages.json`. The image
  installs with `install_weak_deps=False`, so a `Recommends:` is not installed.
- **Enable units with a preset**, a system one under `/usr/lib/systemd/system-preset/` or a user
  one under `/usr/lib/systemd/user-preset/`, which `preset-all` applies. Use the `%systemd_post`,
  `%systemd_preun` and `%systemd_postun` macros only where a scriptlet is needed, and never
  start a unit from one.
- **`config/packages.json` decides what is built**: `custom_packages`, the tiers
  `custom_tier0` to `custom_tier3`, and the `upstream_*` lists that `system/Containerfile`
  installs from Fedora. It is not formatter-clean: change the lines you mean, never
  reformat the file.
- **Licences.** Own crates and specs declare `GPL-3.0-or-later`, except those in
  `OWN_LICENCE_EXCEPTIONS`; upstream specs a valid SPDX expression, and a new upstream spec
  joins `UPSTREAM_SPECS`.
- **Rust crates under `specs/`** take the versions they share from `[workspace.dependencies]` in
  the root `Cargo.toml` (`name = { workspace = true }`); a crate not listed there may have
  its own version. `verify.py workspace-deps` fails on any other version of a listed one without an
  `OWN_VERSIONS` entry, such as the zbus 5 of `athanor-layout-chooser`, which keeps tokio out.
- **Stop and ask** before editing `forge/scripts/sign_attest.sh`, `forge/specs/polkit`,
  `forge/specs/athanor-lock`, `forge/specs/athanor-polkit-agent`, `forge/specs/athanor-unlockd`,
  `forge/specs/athanor-greeter-ui` (the login path), PAM or token validation (signing, polkit and
  authentication, ADR-0138).
- **Registry retention** (`forge/scripts/clean_ghcr.sh`, `forge/specs/azoth/retention.sh`)
  goes by reachability from tagged manifests, never by "untagged": cosign v3 stores
  signatures as untagged manifests.

## Checks

```bash
python3 scripts/verify.py --known-red-base origin/iso-v0 shipped specs forge-rules licence \
    build-policy cargo-locks
python3 -B -m unittest discover -s forge/scripts/tests
bash forge/scripts/run_spec_build.sh <builder image> specs/<package>
```

The builder image comes from `forge/scripts/resolve_builder_image.sh`; the host needs x86-64-v3.

A package with Python tests keeps them in `forge/specs/<package>/tests/`. Crates that
link a system library, as `athanor-sal`, its dependents and `athanor-sulphur` do, build and test in the rig: `forge/test/shell/rig.sh cargo test -p <crate>`, after `forge/test/shell/rig.sh build-image`.
