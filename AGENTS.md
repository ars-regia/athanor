# Athanor: guide for agents and contributors

The entry point for people and coding agents (Claude Code, Codex and others) working in this repository. `forge/`,
`forge/specs/azoth/`, `system/` and `.github/workflows/` each carry a nested `AGENTS.md` with the rules of that area:
read it before you change files there. `docs/operations/repository-layout.md` maps the top-level directories.

## What Athanor is

Athanor is an immutable, zero-trust Linux operating system shipped as a bootc image built on Fedora `base-atomic`. Its
kernel, Azoth, is Fedora's kernel rebuilt with clang on the CachyOS base, with added hardening. The desktop runs on
Sulphur, Athanor's own Wayland compositor, with the shell on the Sal toolkit; the COSMIC compositor and Athanor's last
GTK4 programs leave before 1.0 (ADR-0141, `doc_session.md` revision 5). The forge builds Athanor's packages as RPMs;
the Rust crates of the shell and of the platform services form one Cargo workspace.

## Checks

`just check` is the gate every pull request passes (`Justfile`). It requires `actionlint`, `zizmor`, `shellcheck`,
`ruff`, `cargo-deny`, `cargo-machete`, `skopeo`, `cosign`, `registry` and, with `ATHANOR_INSTALL_SEMGREP=1`,
`semgrep`; `scripts/ci/install-tools.sh` installs them except `skopeo` and `podman`. Without `ksvalidator`
(pykickstart) `verify.py kickstart` only notes it on a workstation and fails in CI. It runs `just check-syntax`, every
`verify.py` check, Semgrep on `.semgrep/`, the kernel profile, the Calmo palette, every `test_*.py` directory, the
Rust workspace and `just check-deny` (`deny.toml`). Before a push, run what you changed:

| Check | Command |
| --- | --- |
| Project checks | `python3 scripts/verify.py <check>...`; `--list` names them |
| A crate | `cargo test -p <crate>`, which on the host needs mold and an x86-64-v3 CPU (`.cargo/config.toml`; the rig brings mold, not the CPU); one that links GTK: `forge/test/shell/rig.sh cargo test -p <crate>`, after `rig.sh build-image` |
| Python tests | `python3 -B -m unittest discover -s <dir>/tests`, e.g. `scripts/tests`, `system/tests` |
| Linters | `just lint`; `just format` rewrites, the `Justfile` through `just --unstable --fmt` |
| A kernel panic read from a QR code | `python3 scripts/decode-drm-panic.py '<url or payload>'` |

A check red on known debt is tolerated only while `scripts/ci/known-red.txt` lists its finding with an issue and an
expiry; the list only shrinks. `just all` runs the whole pipeline for hours: never use it as a check.

## Inviolable rules

- **Least privilege for services.** Every shipped service sets `NoNewPrivileges=yes` or a `CapabilityBoundingSet=`
  allow-list without `CAP_SYS_ADMIN`, `CAP_SYS_MODULE`, `CAP_DAC_OVERRIDE` or `CAP_SYS_PTRACE` (`doc_threat_model.md`
  TM8, checked by `verify.py services`). A confined application never writes the persistence paths of TM3. Never
  `chmod 777`, never run as root directly, never bypass the IPE policy or Landlock confinement.
- **No fake security.** Cryptography, token validation, hashes and attestation are real or absent. A placeholder or an
  unconditional `Ok(true)` in a security path is a defect: if you cannot build the real thing, stop and say so.
- **`panic = "abort"` in dev and release.** A panic ends the process; in a daemon that is a loss of service. No new
  `unwrap()`, `expect()`, `panic!`, `assert!`, `unreachable!` or `todo!` outside tests: `verify.py panics` holds a
  budget per construct that only goes down, and `verify.py implicit-panics` ratchets indexing, arithmetic and slicing.
- **No hidden failures.** No `|| true`, no `continue-on-error`, no `2>/dev/null` that hides an error;
  the existing ones are a budget that only goes down (`SHELL_BUDGETS`, `WORKFLOW_BUDGET`). Prefer the idiomatic fix to the minimal patch.
- **Comments are claims, not evidence.** Read the code to decide what it does and whether it is
  correct; a comment or commit message is never proof, and one the code contradicts is a defect.
- **English for everything committed**: code, comments, commit messages (Conventional Commits, as `git log` shows),
  pull requests, issues, workflow output and documentation, in an enterprise tone. The conversation follows the
  contributor's language. Published history is never rewritten to translate it.
- **Portable pipeline, GitHub as glue.** Logic lives in scripts in the repository; workflow YAML only checks out,
  calls them and uploads their output (`.github/workflows/AGENTS.md`). No hard-coded registry owner; prefer a standard
  mechanism (OCI, a file on disk) over one that exists only on GitHub. Every verifier outside the pipeline (a machine,
  the release) trusts only the project key; the keyless signature is a build record that only in-pipeline checks
  before the release signing step may verify (ADR-0096).
- **No attribution.** No model names, "Generated with" lines, co-author trailers or session links in code, commits,
  pull requests or documents.
- **One logical change per commit.** Report unrelated problems instead of fixing them in passing.
- **At most ten open pull requests** (ADR-0135); one whose diff stays under `docs/` does not count (ADR-0139). With
  ten open, finish before starting: a new pull request waits until one is merged or closed, and reviewers' findings on
  open ones are closed before new work begins. A branch without an open pull request is merged, archived as the tag
  `archive/<branch>` (ADR-0135), or deleted.
- **Every class of defect an audit finds becomes an automatic check** in the pull request that fixes it. ADR-0151
  freezes new `verify.py` and CI work until `forge/config/own-allow.txt` is empty (`verify.py own`), unless it blocks
  a merge: until then the defect becomes an issue that names the check to add. Audit reports stay outside the public
  repository. When audits run: `docs/operations/audits.md`.

## Stop and ask before editing

- Signing, keys, Secure Boot and MOK: `forge/specs/azoth/keys/`, `system/keys/`,
  `system/sign-images.sh`, `system/promote.sh`, `forge/scripts/sign_attest.sh`, and workflow
  jobs that use the `signing-kernel`, `signing-images` or `signing` environments.
- Polkit and authentication (ADR-0138): `system/athanor-bus-api/src/polkit.rs`, `*.policy`, `forge/specs/polkit`,
  `forge/specs/athanor-lock`, `forge/specs/athanor-polkit-agent`, PAM, the greeter's login path, token validation.
- Cryptography and attestation, any new code (two-person review, `docs/operations/contributing.md`).
- Migrations of data or on-disk state, and anything destructive: force push, history rewrite, `git reset --hard`,
  deleting branches, tags, releases or registry images.
- Never push to `iso-v0` or `main` directly: every change lands through a pull request.

Never read secrets: dotenv files (`.env`, `.env.*`), private keys, credential stores (`gh`, `containers/auth.json`,
`/etc/credstore*`). When a value is needed, ask for the variable's name, not its content.

## Read before editing

- The specification of the area, `docs/architecture/doc_<area>.md`. Only an approved revision may be implemented
  (ADR-0074); a small amendment (a corrected requirement, a renamed identifier, a narrowed rule) is approved in the
  pull request of its code (ADR-0145), never in the areas above or for a new component.
- The decision records that touch it, from `docs/decisions/README.md`.
- The component's entry in `docs/architecture/components.toml`.
- `docs/operations/contributing.md`: the unit of work, review, red CI.

## Names and generated files

Crates and packages are named `athanor-*`, with the exceptions of `repository-layout.md`; rename nothing on your own.
Never open `docs/architecture/graph-vaults/`, `docs/architecture/graph-pages/` or `.graphify/`: generated,
git-ignored, thousands of files; ask `graphify query "<question>"`. Temporary scripts and logs go in `.scratch/` at
the root, which is git-ignored.

