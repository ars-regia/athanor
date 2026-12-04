# Azoth kernel: area rules

These rules add to the root and `forge/` `AGENTS.md` files. The build is specified in
`docs/architecture/doc_kernel_build.md` and the profile in
`docs/architecture/doc_kernel_profile.md`; `KERNEL.md` describes every file here and the
local commands.

- **Stop and ask before touching `keys/`, `SOURCES/keys/`, `signer/` or `sign-kernel.sh`**: the
  Secure Boot and module signing certificates, the revoked ones compiled into the kernel's
  blacklist, and the signer. The private keys
  live only in the `signing-kernel` environment (and `signing` during the image key rotation,
  `docs/operations/secrets.md`).
- **Pins move through `bump.py`.** `bump.py check --group kernel` shows a bump; `apply` rewrites
  `pins.env` and `KERNEL.md`'s pin table and regenerates the NVIDIA locks. `fedora:45` moves by hand
  (ADR-0153): name the release in `keys/upstream/images.toml`, pin each kernel `FROM` to what
  `bump.py anchor registry.fedoraproject.org/fedora` prints, run `lock.sh generate`. The `system`
  group goes in its own pull request. Fedora and CachyOS sources move together at one patch level
  (the CachyOS diff fits no newer Fedora tree). A bump closing a Fedora kernel advisory needs a
  `security` file in `release/class/`, or `candidate` refuses the release (`doc_pipeline.md`, PL55).
- **The kernel bump** (`kernel-bump.yml`) is opened by the bots App, which arms `--auto` only
  when prep is green, no NVIDIA lock moved and no advisory closed. A pin bump whose kernel is
  not yet published carries only the kernel's pins, patches and configuration (`check_plan` of
  `system/kernel-artifacts.sh`). `bump.py` never rewrites `FEDORA_KEY_FPR`: set it by hand when
  the Fedora release changes.
- **`cmdline` is generated** from `forge/specs/athanor-kernel-profile/profile.toml` by
  `kernel_profile.py generate`: edit the manifest, never the file.
- **Patches apply without fuzz.** When `build.sh --stage prep` stops with
  `refresh needed`, run `--stage refresh`, review the hunks it applied, and commit the copies
  where `doc_kernel_build.md`, section 8, places them, with every new line of the CachyOS
  locks it rewrites (`derived.config`, `cachyos-protected.sha256`, `cachyos-files.list`). Athanor's own patches are git-format
  files in `patches/`; those in `patches/redhat/` touch the Fedora tree only, never Kconfig.
- **Configuration decisions go in `kernel-local`.** Normalise `=n` to
  `# CONFIG_X is not set` before comparing configs: both spellings mean the same.
- **Locks are regenerated, never edited**: `lock.sh generate`, checked by `lock.sh check`.
- **Every build path exports `KBUILD_BUILD_TIMESTAMP`**; without it the build is not
  reproducible.
- **`cfi=warn` is for one diagnostic boot only**, never a shipped argument: it turns kCFI
  enforcement off. To hunt kCFI faults, build with
  `-Wincompatible-function-pointer-types-strict`: enum-versus-int pointer mismatches compile
  cleanly and trap at runtime.

## Traps already seen

- Koji deletes `data/signed/` of non-latest builds but keeps `src/` and `data/sigcache/`:
  rebuild the signed SRPM with `koji.splice_rpm_sighdr`, which is byte-identical.
- In Fedora 45 `rt-tests` is Request Tracker: hackbench and cyclictest are in
  `realtime-tests`.
- keys.openpgp.org serves kernel.org signing keys without user IDs: fetch them from the
  git.kernel.org `pgpkeys` repository.
- `nm ... | grep -q` under `pipefail` dies of SIGPIPE when grep exits early
  (`forge/specs/azoth/nvidia.sh`): capture the output first, then test it, or use a process
  substitution, as `nvidia.sh` does.
- A push to `kernel-build.yml` while a Kernel Build runs cancels that build.

## Checks

`python3 -B -m unittest discover -s forge/specs/azoth/tests`. The kernel build needs the
builder container and about an hour on 16 cores. On `iso-v0` the `kernel` job of `pr.yml`
(`call-kernel.yml`) runs it under `gate`; `Kernel gate` of `kernel-build.yml` runs only on
pushes to `iso-v0` that touch its paths, and on `workflow_dispatch`.
