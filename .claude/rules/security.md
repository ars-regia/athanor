---
paths:
  - "**/polkit*.rs"
  - "**/*.policy"
  - "forge/scripts/sign_attest.sh"
  - "**/*bus-api*/**"
  - "**/*trust-state*/**"
  - "forge/specs/polkit/**"
  - "forge/specs/athanor-selinux/**"
  - "forge/specs/athanor-keylime/**"
  - "forge/specs/athanor-update/**"
---

# Security-critical paths

You are working on a security component. The areas of `AGENTS.md`, "Stop and ask before
editing", apply: confirm with the contributor before editing them.

## Cryptography

- No post-quantum crate is a workspace dependency. `pqc_dilithium`, a pre-standard
  Dilithium rather than FIPS 204 ML-DSA, left the tree with `athanor-attestation` (ADR-0103
  D10): add no new use. Propose a KEM or signature crate in a decision record.
- Hash with `sha2`, wipe secret material with `zeroize`, compare secrets in constant time
  with `subtle`. All three are workspace dependencies.

## Polkit and keys

- The polkit subject identifies **the caller**, not the bus connection, and every action the
  code checks is declared in an installed `.policy` file. `verify.py polkit` enforces the
  second; `verify.py polkit-subject` catches only `peer_creds` and uid-0 short-circuits, so
  the first is the reviewer's.
- Keys never enter the repository: `*.key` and `*.pem` are git-ignored except the public
  certificates under `forge/specs/azoth/keys/`, and `.claude/settings.json` denies reading
  them.

## Before delivering

A change here needs a second reviewer who checks it against a concrete failure scenario,
not an opinion (`docs/operations/contributing.md`, CT6).
