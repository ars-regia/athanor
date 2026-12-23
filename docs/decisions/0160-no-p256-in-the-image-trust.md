---
id: ADR-0160
title: "No ECDSA P-256 in the image trust of 1.0: a P-384 and ML-DSA-87 root, P-384 online keys, key 2 retired unused"
date: 2026-12-23
status: accepted
issues: [2199, 1658, 1659]
areas: [security, update, release]
---

# 0160. No ECDSA P-256 in the image trust of 1.0: a P-384 and ML-DSA-87 root, P-384 online keys, key 2 retired unused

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
  Its report IR 8547, final in October 2026, deprecated ECDSA after 2030 and disallowed it after 2035.
- Chrome rejects TLS chains with a P-256 CA key from 2027-03-15 and recommends P-384, or RSA of at
  least 3072 bits, meanwhile ([announcement](https://groups.google.com/a/ccadb.org/g/public/c/E4M_IG6VT_o/m/F3coxh88BgAJ)).
- containers/image verifies no ML-DSA signature, and [Sigstore](https://blog.sigstore.dev/pqc-sigstore/)
  targets mid-2027 for its post-quantum instance.
- No root exists and no machine pins one. After 0.11 the anchor is on every machine, and its
  replacement goes through `recover-key` (K7).

## Decision

1. **The root is two keys, ECDSA P-384 and ML-DSA-87, and a statement needs both signatures.**
   `doc_update_trust.md` K8 states the rule and the verifier.
2. **Online keys are ECDSA P-384** (K9): the download gate was measured to accept them, and it is
   the interim type that Chrome's programme recommends. They move to ML-DSA at a renewal, under the
   same root, once containers/image verifies it.
3. **Key 2 is retired unused.** This amends ADR-0128: "key 2" in its items 1, 2 and 7 reads as the
   first online key the root certifies. The order of its releases stands.
4. **0.11 ships the P-384 and ML-DSA verifier with the anchor,** which widens the scope item 4 of
   ADR-0128 gave it. A 0.10 machine reads P-256 alone.
5. **0.11 is cut as soon as its content is ready.** It is the last anchor delivered under a P-256
   signature, so its value falls with time. It does not precede the LUKS2 backup, which stays before
   any ceremony (ADR-0128 item 8).
6. **P-256 left in place, and why.** Key 1 signs until 1.0, since installed machines trust nothing
   else. The keyless signature is a build record that no machine trusts (ADR-0096).

## Alternatives rejected

- **Rotate to P-384 at once, with key 1's trust and no hierarchy.** It needs a ceremony before the
  backup exists, and a second rotation when the hierarchy arrives.
- **Wait for ML-DSA in the container tools.** P-256 would sign 1.0.
- **A root of ML-DSA alone.** It would rest on one young algorithm and one unaudited implementation.
- **A root of P-384 alone.** Its replacement after quantum computers would need the out-of-band
  recovery on every machine.
- **A scheme of Athanor's own.** The two standard signatures are checked independently, over the
  standard DSSE encoding.

## Consequences

- `doc_update_trust.md` UT2, UT5, K2, K8, K9 and items 27 to 30, `release-1.0.md` row 7 and section
  4.2, and `secrets.md` section 4.1 carry the change.
- The backup and the sealed letter of ADR-0084 hold two root private keys in place of one.
- The code, the ceremony and the signing change are separate, each a stop-and-ask.
- The Secure Boot chain is outside this record. The shim's ML-DSA support is in a release candidate
  (17.0-rc1).
