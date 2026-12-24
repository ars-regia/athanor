---
id: ADR-0160
title: "No new ECDSA P-256 key in the image trust: a P-384 and ML-DSA-87 root, P-384 online keys, key 2 retired unused"
date: 2026-12-23
status: accepted
issues: [2199, 1658, 1659]
areas: [security, update, release]
---

# 0160. No new ECDSA P-256 key in the image trust: a P-384 and ML-DSA-87 root, P-384 online keys, key 2 retired unused

*(Proposed, to be approved by the maintainer with the pull request that records it.)* The maintainer
asked for this proposal on 2026-12-23, in conversation. Approving this record approves the decisions
below.

## Context

Image key 1, image key 2 and the planned root of the key hierarchy (`doc_update_trust.md` K8) are
ECDSA P-256, and whoever forges one signature of theirs can ship a root process to every machine
that pulls the image.

- On 2026-12-02 ONCD, NSA and CISA stated that recent discoveries affect some cryptography in use
  and are not an immediate and widespread threat. They name no algorithm. No practical attack on
  P-256 is public; that P-256 is affected is an inference of cryptographers from the advisory. The
  statement was read through secondary sources: the publishers' sites did not answer.
- NIST asks for a much faster move to post-quantum cryptography and announces earlier deprecation
  dates ([statement of 2026-12-03](https://www.nist.gov/pqc/nist-statement-implications-recent-research-cryptographic-security)).
  Its report [IR 8547](https://csrc.nist.gov/pubs/ir/8547/final), final on 2026-10-27, deprecates ECDSA of every
  strength from 112 bits up after 2030 and disallows it after 2035.
- Chrome rejects TLS chains with a P-256 CA key from 2027-03-15 and recommends P-384, or RSA of at
  least 3072 bits, meanwhile ([announcement](https://groups.google.com/a/ccadb.org/g/public/c/E4M_IG6VT_o/m/F3coxh88BgAJ)).
- containers/image verifies no ML-DSA signature, and [Sigstore](https://blog.sigstore.dev/pqc-sigstore/)
  targets mid-2027 for its post-quantum instance.
- No root exists and no machine pins one. After 0.11 the anchor is on every machine, and its
  replacement goes through `recover-key` (K7).

## Decision

1. **The root is two keys, ECDSA P-384 and ML-DSA-87, and a statement needs both signatures.**
   `doc_update_trust.md` K8 states the rule, the encodings and where the pair is pinned.
2. **The ML-DSA verifier is the planned `ml-dsa` crate of RustCrypto,** which has never been
   independently audited, on the two conditions `doc_update_trust.md` sets in section 4: NIST's
   vectors and OpenSSL's signatures in the tests, and the P-384 signature always required.
3. **Online keys are ECDSA P-384** (K9). skopeo 1.25.1 accepts them on the `dir:` transport; the
   download gate of an installed machine is measured before the ceremony.
4. **Online keys move to ML-DSA in two releases, under the same root.** The first ships
   container tools and an `athanor-update` that verify ML-DSA; only the next is signed with such
   a key, since one ML-DSA key makes today's tools refuse every image (K9). No release is named,
   because containers/image has no date. The first is a mandatory stop, as 0.11 is (item 7), and so is
   the first release of a move to RSA (K9). How a machine that skipped it is moved, once the key that
   signed that image has expired, is decided before the move begins, within one limit: a machine that has
   passed the stop accepts no P-384 online key from the release after it, whatever is still certified for others.
5. **Key 2 is retired unused, and its private half is destroyed once 0.11 is promoted and booted.**
   Until then it stays on the two offline drives, if Task A2 of the row 7 plan can write it there: the
   backup is not made yet, and a key that cannot be written to it is lost. It is the only key that
   installed machines trust and that can be restored if key 1 is lost or leaks before 0.11 is signed. Task B1a of the row 7 plan writes
   that procedure or, if it finds none, has key 2 destroyed at the ceremony. The cost is a trusted
   P-256 private key kept offline for that time. This amends
   ADR-0128: "key 2" in its items 1 and 2 reads as the first online key the root certifies,
   and so it does in the context of ADR-0155. The order of its releases stands.
6. **0.11 ships the P-384 and ML-DSA verifier with the anchor,** which widens the scope item 4 of
   ADR-0128 gave it. A 0.10 machine reads P-256 alone. The anchor ships in `system/trust-root/`, beside
   the policy and not "in its policy", as that item and UT2 say: `containers-policy.json` cannot express it (K1).
7. **0.11 is a mandatory stop.** A machine that skipped it cannot verify 1.0, and goes through the
   promoted 0.11 image, which the registry never deletes (`secrets.md` section 4.1).
8. **0.11 is cut as soon as its content is ready.** It is the last anchor delivered under a P-256
   signature, so its value falls with time. It does not precede the LUKS2 backup, which stays before
   any ceremony (ADR-0128 item 8).
9. **P-256 left in place, and why.**
   - Key 1 signs up to 0.11, and 1.0 still trusts it: ADR-0128 item 5 retires it at the first
     release after 1.0. **The residual risk is that a forged signature of key 1 passes the gate of
     a 1.0 machine** until that release, which therefore follows 1.0 as soon as it can, and again
     while a machine that returned to a 1.0 deployment runs it.
   - Fedora's key for `base-atomic` is P-256 (ADR-0152 item 2) and is Fedora's to change. The
     build trusts it; machines do not.
   - The keyless signature is a build record that no machine trusts (ADR-0096).

## Alternatives rejected

- **Drop key 1 from the policy of 1.0.** It would close the residual risk one release earlier. It
  would also leave `recover-key` as the only way out if the hierarchy, in its first release,
  refused every image. The order of ADR-0128 is kept.
- **Rotate to P-384 at once, with key 1's trust and no hierarchy.** It needs a ceremony before the
  backup exists, and a second rotation when the hierarchy arrives.
- **Wait for ML-DSA in the container tools.** P-256 would sign 1.0.
- **A root of ML-DSA alone.** It would rest on one young algorithm and one unaudited implementation.
- **A root of P-384 alone.** Its replacement after quantum computers would need the out-of-band
  recovery on every machine.
- **A scheme of Athanor's own.** The two standard signatures are checked independently, over the
  standard DSSE encoding.

## Consequences

- `doc_update_trust.md` UT2, UT3, UT5, K1, K2, K4, K7, K8, K9 and items 10, 25 and 27 to 34, `release-1.0.md`
  row 7 and sections 4.1 and 4.2, `secrets.md`, `key-restore-drill.md`, `doc_pipeline.md` PB4b and
  PB5b and the plan of row 7 carry the change.
- The backup of ADR-0084 holds two root private keys and their passphrases in place of one, and
  losing either ends what the root can certify (K7).
- `RECOVERY.md` ships in the image and describes the code it ships with: it changes with that code,
  in 0.11, where its example no longer names key 2, and for the root pair. The commands for the machines that skipped
  0.11 carry its run id, so they enter the repository's copy once it is promoted.
- This record decides the algorithms and the rules of trust, not how the pipeline applies them. That
  takes a further revision (Task B1a of the row 7 plan), before the ceremony and before 0.11.
- The code, the ceremony and the signing change are separate, each a stop-and-ask.
- The Secure Boot chain is outside this record. The shim's ML-DSA support is in a release candidate
  (17.0-rc1).
