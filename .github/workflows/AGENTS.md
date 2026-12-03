# .github/workflows: area rules

These rules add to the root `AGENTS.md`. Every workflow, secret and variable is described
in `docs/architecture/doc_ci.md`: `python3 scripts/verify.py ci` fails when one is missing
there, or when the document names a workflow file that does not exist. Section 3.5 of
`docs/architecture/doc_pipeline.md` gives every workflow file one row: a pull request that
adds, deletes or renames one, PB12's included, edits that table in the same pull request
(`python3 scripts/verify.py docs`).

- **YAML is glue.** Logic lives in scripts under the repository (`system/*.sh`, `forge/scripts/`, `scripts/`); a
  `run:` block is a few lines that call them, and one over about 10 lines or with a loop belongs in a script. The
  kernel and bump workflows (`kernel-build.yml`, `call-kernel.yml`, `kernel-bump.yml`) are known exceptions, not a
  model. Steps exchange data through files in a known directory, not only through `$GITHUB_OUTPUT` or artifacts.
  Prefer a standard mechanism (OCI, a file on disk) to one that exists only on GitHub.
- **No literal registry owner.** Images come from `REGISTRY_HOST` and the repository owner, never
  `ghcr.io/ars-regia` written out (`verify.py registry`).
- **Stop and ask** before changing a job that uses the `signing-kernel`, `signing-images`, `signing` or `release`
  environment (`promote-stable.yml`), or the secrets they hold (`docs/operations/secrets.md`).
- **Signing secrets go by name, never `secrets: inherit`.** A signing job reads its secret only in the `env` of the
  step that runs a sign script, in a workflow an event starts, never a `workflow_call` one: `nvidia-kmod-sign` is
  in `athanor-forge-orchestrator.yml` and `sign-images` in `release.yml` (`verify.py workflows`, D43).
- **Never hide a failure.** No `|| true`, no `continue-on-error`. The existing `|| true` are known debt, not a
  model (`grep -n '|| true' .github/workflows/*.yml`).
- **`verify.py workflows` enforces four more rules:** a top-level `permissions:` in every workflow an event starts;
  actions pinned by full commit sha; no cache restored or saved on a release path (PL10); self-hosted runners only
  for this repository's code, never a fork's pull request (PQ3).
- **A step with only `name:`** makes GitHub reject the whole file, and an empty `if ...; then` / `fi` is a bash
  syntax error. `verify.py workflows` catches both.
- **Never send logs to an external service.** Use `actions/upload-artifact` and `$GITHUB_STEP_SUMMARY`.
- **Keep the required checks running on every pull request.** `iso-v0`: `gate` of `pr.yml` (the `product-branches`
  ruleset and `branch-protection.json`), also on every merge group of the `product-queue` ruleset (ADR-0137). `main`:
  `gate`, and `Kernel gate`, which no pull request produces until #1377 retires the branch.
- **A workflow on a non-default branch is not registered** until a push matches its trigger; `gh workflow run`
  answers 404 before that.

## Traps already seen

- A run waiting on a signing environment holds its concurrency group and blocks newer runs:
  ask the maintainer to approve or cancel it.
- A push to `kernel-build.yml` while a Kernel Build runs cancels that build (its concurrency
  group cancels in progress).
- A squash of a stacked pull request can silently revert commits outside the stack: after a
  synthetic merge, diff those commits.
- The Nix builder runs under podman, not as the job container: the runner's `node24` does not load in it.
- System Image Check on a pull request mounts the published tier overlays, not the pull
  request's specs: prove a spec change with a rebuilt tier overlay.

## Checks

A push is not a test. Before committing:

```bash
actionlint
python3 scripts/verify.py workflows ci docs registry
```

`verify.py workflows` runs `actionlint` only when it is on `PATH`; without it the check
passes with a note; `just check` requires it. CI installs actionlint 1.7.9
(`scripts/ci/install-tools.sh`). Check every pipeline script a workflow calls with `bash -n`.
