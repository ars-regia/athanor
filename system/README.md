# system

`system/` assembles the Athanor system image and holds the Rust crates of the shell and of
the platform services. The image is specified in
[doc_system_image.md](../docs/architecture/doc_system_image.md); its kernel in
[doc_kernel_profile.md](../docs/architecture/doc_kernel_profile.md) and
[doc_kernel_build.md](../docs/architecture/doc_kernel_build.md); the order in which the
kernel, the NVIDIA modules and the image are built in
[doc_build_ordering.md](../docs/architecture/doc_build_ordering.md).

Crates listed in `experimental/EXEMPT` are workspace members that no package ships.

## Image

`Containerfile` builds three images from Fedora's `base-atomic:45`, pinned by digest. The
build argument `GPU` selects the variant:

| `GPU` | Image |
| --- | --- |
| `none` | `athanor-system` |
| `nvidia` | `athanor-system-nvidia` |
| `nvidia-legacy` | `athanor-system-nvidia-legacy` |

The Azoth kernel and the NVIDIA modules come from the kernel registry, by the digests that
`kernel-artifacts.sh` verified. `build-image.sh` builds one image, in CI and locally,
`FROM` the image of the `system` stage: `--system` builds that stage alone and writes its
image ID, `--system-image ID` builds a variant from it, and without it the stage is built
first. No key reaches the build: the vmlinuz comes signed for Secure Boot from `azoth-boot`,
by the digest `kernel-artifacts.sh` verified (D43).

## Pipeline

The Orchestrator (`.github/workflows/athanor-forge-orchestrator.yml`) calls
`.github/workflows/call-system-image.yml`, which:

1. aggregates the forge's tier repositories, publishes them and hands their digests to the
   image build in `tier-digests.json` (`forge/scripts/publish_tiers.sh`): the images take the
   tiers by digest, never by tag. A build outside the Orchestrator writes the file with
   `tier-digests.sh resolve`, which reads the published tiers once and checks that a trusted
   run signed them (UD44);
2. builds the `system` stage once and the three images `FROM` it with `build-image.sh`,
   checks in local storage that all three carry every layer of the system image
   (`shared-layers.sh`), then pushes them under the run id and `latest`;
3. records their digests (`image-digests.sh`), attaches an SPDX SBOM and a keyless cosign
   signature (`forge/scripts/sbom_rootfs.sh`, `forge/scripts/sign_attest.sh`);
4. builds the installer ISO with bootc-image-builder (`forge/scripts/build_iso.sh`) and
   publishes it as the OCI image `athanor-iso:<run id>`;
5. in a separate job that holds the project key, signs each image and verifies the
   signature through the policy an installed machine uses (`sign-images.sh`,
   [doc_update_trust.md](../docs/architecture/doc_update_trust.md)).

`promote.sh`, run by `.github/workflows/promote-stable.yml`, points the `stable` tag at an
image that is already signed.

## Installation and updates

`forge/scripts/build_iso.sh` builds the ISO from `system/disk_config/iso.toml`:
bootc-image-builder generates the kickstart that fixes the image, and `iso.toml` adds the
display configuration and the `%post` steps. `athanor-install.ks` is the equivalent kickstart for a manual
Anaconda installation. In both, the disk layout and the user account are chosen in
Anaconda's interactive screens, and the last `%post` leaves the machine following
`:stable` with the signature policy enforced (ADR-0114). Users take `athanor-iso:stable`,
the ISO of the promoted run.

An existing Fedora Atomic machine switches with:

```bash
sudo bootc switch ghcr.io/ars-regia/athanor-system:stable
```

Once the image's signature policy is in force, `athanor-update-migrate.service` moves the
machine to the signed reference, and `athanor-update` handles later updates
([doc_update_trust.md](../docs/architecture/doc_update_trust.md)).

### Firmware without the Microsoft UEFI CA 2023

With Secure Boot on, Fedora's `bootloader-update.service` updates shim and GRUB only when the
firmware's signature database (db) holds the Microsoft UEFI CA 2023. Where db lacks it, bootupd
refuses, the unit fails at every boot with "Secure Boot is enabled but the Microsoft UEFI CA 2023
certificate was not found in the firmware's signature database", and the machine keeps the boot
loader it has (#1912). Nothing masks the unit: no drop-in, no condition on it and never
`--skip-ms-2023-cert-check`. The firmware's db is updated instead, in this order:

1. **Before starting**, have the LUKS passphrase or the recovery key at hand. PCR 7 measures db
   and the certificate that verified shim, so a db update and a shim update can each change it.
   A TPM plus PIN keyslot that `athanor-uki-enroll` added then no longer unlocks, and the boot
   asks for the passphrase or the recovery key
   ([doc_platform_experience.md](../docs/architecture/doc_platform_experience.md), section 1).
2. **Check the firmware.** Each command shows what its comment says:

   ```bash
   mokutil --sb-state                            # SecureBoot enabled
   systemctl status bootloader-update.service    # the refusal above
   mokutil --db | grep 'Microsoft UEFI CA 2023'  # no output
   fwupdmgr get-updates                          # lists the UEFI db update
   ```

   If fwupd offers no db update, the procedure stops here: the machine keeps its boot loader,
   and the firmware's vendor is the way on.
3. **Apply the db update alone,** naming its device: the identifier `fwupdmgr get-updates`
   prints for the "UEFI CA" device.

   ```bash
   fwupdmgr update DEVICE-ID
   ```

   A bare `fwupdmgr update` would also apply every other update fwupd offers, the UEFI dbx update
   if it is offered. Leave dbx out here: revocations take their own decision. A refused KEK
   update is expected on some firmware, changes nothing and is not needed. On the reference
   laptop on 2026-12-12, `fwupdmgr get-history` records two updates: the KEK update, which the
   firmware refused ("Permission denied" from efivarfs), and the "UEFI CA" update, after which
   db held the Microsoft UEFI CA 2023 and the Microsoft Option ROM UEFI CA 2023. That db update
   alone was enough (#1912).
4. **Restart.** With a TPM plus PIN keyslot, the boot asks for the passphrase or the recovery
   key, because db changed. During this boot `bootloader-update.service` updates shim and GRUB;
   then `systemctl status bootloader-update.service` shows that it succeeded, and
   `mokutil --db | grep 'Microsoft UEFI CA 2023'` finds the CA.
5. **Restart once more, onto the new shim, then enrol the TPM PIN again:**

   ```bash
   sudo athanor-uki-enroll <device>
   ```

   `<device>` is the LUKS2 volume enrolled before. The new shim can change PCR 7 again, so this
   boot may also ask for the passphrase; a PIN enrolled before it would bind a value that no
   longer holds. A volume without a TPM plus PIN keyslot skips this step.
