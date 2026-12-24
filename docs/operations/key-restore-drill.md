# Key restore drill

| Field | Value |
| --- | --- |
| Purpose | How the maintainer restores the signing keys from the LUKS2 two-drive backup every six months, proves that the restored keys are the published ones, and records the result |
| Owner | the maintainer (`@hr-mes`) |
| Status | revision 1, 2026-12-13, proposed: the maintainer reviews this runbook before anyone runs it (signing and keys are a stop-and-ask area, `AGENTS.md`). *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* the root is two keys, and key 2 is retired |
| Depends on | [secrets.md](secrets.md) (SEC1 to SEC4, KC2, KC3, KC5, KC7, KC8), [ADR-0084](../decisions/0084-key-custody-model.md), [ADR-0128](../decisions/0128-row-7-and-key-2-in-1-0.md), [release-1.0.md](release-1.0.md) (row 7) |
| Defines | KR1 to KR8 |

[secrets.md](secrets.md) KC2 makes the two LUKS2 drives the only copy of the private keys that can be restored, because a GitHub
secret cannot be read back (section 3 of that file). KC3 proves the copies once, at the ceremony, and KC7 checks them every quarter.
Neither of them restores the keys onto a machine that holds nothing else of them and signs with the result. This drill does,
so that the day a drive is needed is not the day the backup is first read back.

This runbook holds steps and checks only. It names no secret, no passphrase, no key material, no fingerprint and no place
where a drive is kept; the places are written only in the sealed instructions of KC8.

## KR1. When

- **Every six months**, and after any event that moves a drive, changes the passphrase or changes the letter holder or the
  passphrase holder (KC6).
- **The first drill runs before key 2 signs 1.0.** 1.0 is the first release signed under the key hierarchy, with image key 2
  (ADR-0128 decision 5, row 7 of [release-1.0.md](release-1.0.md)), and the LUKS2 backup has not been restored since it was
  made (ADR-0128 decision 8). Signing 1.0 on a backup that has never been restored is not accepted.
  *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* 1.0 is signed with the first online
  key, ECDSA P-384, in place of key 2, and the first drill runs after the ceremony and before that key signs 1.0. In this
  runbook "image key 2" and "key 2" read as the online key in force, except in the row of image key 2 in KR5 and in the
  amendment of KR6: those hold for that key as long as its private half is on the drives ([secrets.md](secrets.md) section 4.1).
- It comes in addition to the quarterly check of KC7 and does not replace it.

## KR2. What the drill proves

For each drive in turn, on a machine that holds none of the keys beforehand:

1. the drive opens with the passphrase, as the person who holds the passphrase would produce it;
2. every file of the fingerprint inventory (KC7) is present, and the two drives hold the same files;
3. the public key derived from each restored private key equals the public key the repository publishes (KR5);
4. the restored cosign key signs and verifies a test blob.

A drive that fails any of the four is not a backup. KR7 says what follows.

## KR3. Before the drill

- The maintainer reads this runbook again and [secrets.md](secrets.md) section 2, and confirms that the checkout used for the
  comparison is at the current head of `iso-v0`.
- Use a machine the maintainer controls, with the network disconnected after the checkout is made. The scratch directory is a
  `tmpfs`, never a disk, a synchronised folder or a directory under the repository.
- The passphrase is obtained by the route of KC8 that the maintainer uses in normal life. The drill also asks the passphrase
  holder to confirm that they can still produce it (KC7); it does not open the sealed letter.
- No step puts a passphrase, a password or a key on a command line, in the shell history, in a log, in a screenshot, in a
  commit, in an issue or in a pull request. `COSIGN_PASSWORD` is read from the drive's record into the environment of the one
  command that needs it and unset after.

## KR4. Restore, one drive at a time

For the first drive, then again for the second:

1. Plug in the drive and open the LUKS2 volume with `cryptsetup open`, typing the passphrase. Mount it read-only.
2. List the files and compare the list with the fingerprint inventory of KC7: every key, every password record and the
   inventory itself are there, and nothing else.
3. Copy the files to the `tmpfs` scratch directory and compute the SHA-256 of each copy.
4. Compare each SHA-256 with the value for the same file on the other drive (second pass), and with the inventory for image
   key 1 (KR5).
5. Run the checks of KR5 and KR6 on the copies in the scratch directory.
6. Unmount the scratch `tmpfs`, `cryptsetup close` the volume and unplug the drive.

Do not copy one drive onto the other during the drill. A repair is KR7, and it is a separate act.

## KR5. The restored keys match the published ones

Derive each public key from the restored private key and compare it with the file in the checkout of KR3. The commands are
those of KC3 and KC7.

| Key | Derive | Compare with |
| --- | --- | --- |
| SEC1, Secure Boot signing key | `openssl pkey -pubout` on the private key | `openssl x509 -pubkey -noout` on `forge/specs/azoth/keys/secureboot/athanor-secureboot.pem` |
| SEC2, module signing key | `openssl pkey -pubout` on the private key | `openssl x509 -pubkey -noout` on `forge/specs/azoth/keys/modules/athanor-modules.pem` |
| SEC3, image key 2 (cosign) | `cosign public-key --key <key file>`, with its password in `COSIGN_PASSWORD` | `system/keys/athanor-image-2.pub`; the KC7 inventory once 0.11 removes that file (same amendment as the last two rows) |
| Image key 1 (archived, no password) | none can be derived | the SHA-256 of the file against the inventory; and `system/keys/athanor-image-1.pub` is still committed, until key 1 leaves ([secrets.md](secrets.md) section 4.1, step 4) |
| Root of the key hierarchy, two keys (*Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* `doc_update_trust.md` K8) | `openssl pkey -pubout` on each private key | `system/trust-root/athanor-root-p384.pub` and `system/trust-root/athanor-root-mldsa87.pub` |
| Online key in force, in place of image key 2 (same amendment) | as SEC3 | the public key in its statement, whose two root signatures verify |

The cosign key is in the encrypted sigstore format, which `openssl` cannot read. Every comparison is exact: a difference in one
byte is a failure. Only the result is recorded, never a key or a derived value copied by hand.

## KR6. The restored key signs

With the restored cosign key and its password, sign a test blob made for the drill and verify the signature with
`system/keys/athanor-image-2.pub`, as KC3 does at the ceremony. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, [ADR-0160](../decisions/0160-no-p256-in-the-image-trust.md)):* with key 2,
once 0.11 removes that file, verify with the public key derived in KR5, whose fingerprint matched the inventory; with the
online key, verify with the public key of its statement; each root key also signs and verifies a test blob with `openssl pkeyutl`. The test blob and its signature are deleted with the scratch
directory. Nothing is uploaded and no workflow runs: the drill never calls `gh secret set`, and it never touches the
environments of [secrets.md](secrets.md) section 1.2.

## KR7. A failure

- A drive that does not open, or whose files differ from the other drive's: the same day, rewrite it from the other drive,
  check it as KR4 to KR6 say, and destroy the failed drive (KC7). If neither drive opens, no restorable copy exists:
  stop signing and rotate the keys while the ones in GitHub still sign (RL8 of [secrets.md](secrets.md)). *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #2199, ADR-0160):*
  of those keys, only SEC1 and SEC2 are rotated: SEC3 is not, and the root of the hierarchy is not in GitHub. RL8 says why and
  gives the way out and its deadline.
- A key whose public half does not match the published one: treat it as compromised (KC5), and do not sign with it.
- The passphrase holder cannot produce the passphrase: renew it with KC6 and the letter with KC8, then repeat the drill.
- A failed drill is repeated until both drives pass, and the first release that key 2 signs waits for it.

## KR8. The record

The maintainer keeps the record in the private custody log of KC7, outside the repository. Per drill it holds:

- the date and the commit of `iso-v0` used for the comparison;
- per drive: opened, files match the inventory, files match the other drive, each key of KR5 matched, the test blob of KR6
  verified (yes or no);
- whether the passphrase holder produced the passphrase;
- every failure, the action taken (KR7) and the date the repair was checked;
- the date the next drill is due, six months on.

The repository learns only that a drill took place and passed, as a comment on #1285 with the date. #1285 closes after the first
drill.
