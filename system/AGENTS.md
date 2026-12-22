# system: area rules

These rules add to the root `AGENTS.md`. `system/README.md` describes the image, its
pipeline and installation; the image is specified in
`docs/architecture/doc_system_image.md`.

- **Stop and ask** before editing `athanor-bus-api/` (the whole crate,
  `docs/architecture/doc_bus_api.md` section 4, choice 2), `keys/`, `secureboot/`,
  `secureboot-pin.sha256`, `sign-images.sh`, `promote.sh`, `promote-*.sh`, PAM, the greeter's
  login path or token validation. `Containerfile` and `build-image.sh` are reviewed by their
  code owner (`.github/CODEOWNERS`).
- **Services** never get `CAP_SYS_ADMIN`, `CAP_SYS_MODULE`, `CAP_DAC_OVERRIDE` or
  `CAP_SYS_PTRACE` in their `CapabilityBoundingSet=` (`doc_threat_model.md` TM8).
- **Panic and failure budgets.** `verify.py panics` also holds `assert!`, `unreachable!`,
  `todo!` and others, `implicit-panics` ratchets indexing, arithmetic and slicing, and
  `SHELL_BUDGETS` and `WORKFLOW_BUDGET` cap the `|| true` and `continue-on-error` left.
- **Enable units with a preset file, never `systemctl enable` in the `Containerfile`.** The
  `Containerfile` runs `systemctl preset-all` after it and again in the GPU stages, and
  Fedora's `99-default-disable.preset` (`disable *`) then disables every unit no preset
  names (`docs/architecture/doc_tetragon.md`). One line of the `Containerfile` still enables
  two units that way (`grep -n 'systemctl enable' system/Containerfile`): known debt, tracked
  in `doc_tetragon.md`, not a pattern to copy.
- **A workspace crate ships in a package** or is listed in `experimental/EXEMPT`
  (`verify.py shipped`).
- **No runtime path into the build tree or `/tmp`.** Load artefacts from installed paths,
  never `target/`; privileged state goes under `/run/athanor`, not `/tmp` (`verify.py paths`).
- **Only `athanor-sulphur-client` depends on COSMIC** or reads its configuration
  (`verify.py boundary`), besides `forge/tools/calmo-cosmic-theme/`. The other exceptions are
  two files of athanor-sulphur under `forge/specs/athanor-sulphur/athanor-sulphur-1.0.0/`,
  which depend on no COSMIC crate (`doc_shell.md` SH2): `src/xkb_config.rs` reads cosmic-comp's
  keyboard layouts (`doc_own_stack.md` decision 27) and `src/screen_filter.rs` its colour filter
  (decision 28); the volume and brightness keys call `os.athanor.Osd1` since `doc_osd.md`
  OD17 step 5. Both leave as their families move to the preference store under `$XDG_CONFIG_HOME/athanor/sulphur/` (ADR-0150), which only `athanor-sulphur-client` writes; `src/focus_theme.rs` already has, and reads the store.
- **The polkit subject identifies the caller**, not the bus connection, and every action the
  code checks is declared in a `.policy` file (`verify.py polkit polkit-subject`).
- **A crate listed in `[workspace.dependencies]`** of the root `Cargo.toml` is used as
  `{ workspace = true }`; `verify.py workspace-deps` fails on any other version, except for
  `OWN_VERSIONS` and the normal and build dependencies of `athanor-sal` (ADR-0126).
- **`system/.gitignore` hides, among others, `output`, `test_*/`, `*.log`, `logs_*`, `mnt_*/` and
  `ctr_id` at any depth.** After adding files, run `git status --porcelain --ignored -- <dir>` and
  add a narrow negation for anything it hides.
- **System Image Check on a pull request** mounts the published tier overlays, not the pull
  request's specs: prove a spec change with a rebuilt tier overlay.
- **The image signs nothing.** The `Containerfile` takes the vmlinuz signed for Secure Boot
  in the kernel cycle from `azoth-boot`, pinned by digest, and fails when its kernel is not
  `AZOTH_NVR` (D43). Never add a signing step or a key to the image build.

## Checks

```bash
python3 scripts/verify.py paths shipped polkit polkit-subject boundary panics
python3 -B -m unittest discover -s system/tests
bash -n <script>   # every system/*.sh you change
cargo test -p <crate>   # the host needs mold and an x86-64-v3 CPU (`.cargo/config.toml`)
python3 scripts/verify.py kickstart   # a missing ksvalidator is only noted locally, a failure in CI
python3 scripts/decode-drm-panic.py '<url or payload>'   # a kernel panic read from a QR code
```

Crates that link a system library, as `athanor-sal` and its dependents do, build and test in the rig:
`forge/test/shell/rig.sh cargo test -p <crate>`, after `forge/test/shell/rig.sh build-image`.
