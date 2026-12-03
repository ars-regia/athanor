---
paths:
  - "**/*.rs"
---

# Rust

## Concurrency without panics

`panic = "abort"` is set on **both dev and release** (`Cargo.toml`). A panic does not unwind
and cannot be recovered: it ends the process. In a system daemon that means loss of service;
in a shell component (shelld, bar, dock, launcher, greeter) it means a broken session.

- Never `.unwrap()` or `.expect()` on `RwLock` / `Mutex`: a poisoned lock takes down
  everything that depends on the daemon. Propagate with `anyhow::Result`.
- Never `.unwrap()` on `Option` / `Result` in code that runs in a daemon or a shell
  component. Tests may. `python3 scripts/verify.py panics` holds the budget.
- Slice indexing and arithmetic: `release` has `overflow-checks = true`, so an overflow that
  passes silently elsewhere aborts here. Use `checked_*` / `saturating_*` where the input is
  not under your control.

## Errors

- `thiserror` for library error types, `anyhow` for propagation in binaries. Both are
  workspace dependencies.
- An `Err` is propagated or handled, never swallowed. A `let _ =` or `.ok()` on a `Result`
  in a security path is a defect.

## Dependencies

Versions live in `[workspace.dependencies]` in the root `Cargo.toml`. A dependency listed there
is used as `name = { workspace = true }`, with `features = [...]` for the features the crate
uses. A dependency outside the workspace, or a different version for a stated reason, goes in
the crate with a comment that says why; a different version of a workspace dependency also
needs its `OWN_VERSIONS` entry in `scripts/verify.py`. The normal and build dependencies of
the toolkit, `system/athanor-sal`, are exempt (ADR-0126). `verify.py workspace-deps` fails on
any other version of a workspace dependency.

Before introducing a new crate, check that no workspace dependency already does the same
job, and ask for confirmation: `deny.toml` enforces licence and source constraints.

## Before changing

If the symbol is shared between crates, find its users first (`rg -n '<symbol>'` over the
workspace members that `cargo metadata --offline --no-deps` lists): a changed signature
travels further across the workspace than it seems. For the same change at many sites, use a
structural tool such as `ast-grep` instead of repeated edits.

## Verification

`cargo test -p <crate>` on the crate you touched, then `just lint`.
