# ==============================================================================
# 🌋 Athanor OS - Main Workspace Task Runner (Justfile)
# Centralized entrypoint for Forge build system, System image builder, and QA/CI pipeline
# Declarative, Nix-like hermetic target graph connecting all repository scripts
# ==============================================================================

mod forge 'forge/Justfile'
mod system 'system/Justfile'

# Default: List all available workspace targets
[private]
default:
    @just --list

# ------------------------------------------------------------------------------
# 📦 TOP-LEVEL BUILD PIPELINE (Nix-like Declarative Graph)
# ------------------------------------------------------------------------------

# Complete pipeline: Matrix -> Forge RPMs -> Kernel -> System Image
[group('Pipeline')]
all: matrix rpms kernel system-build

# Evaluates package dynamic matrix
[group('Pipeline')]
matrix:
    just forge/dynamic-matrix

# Builds custom & upstream RPM packages
[group('Pipeline')]
rpms package="":
    #!/usr/bin/env bash
    if [ -n "{{ package }}" ]; then \
        just forge/build-rolling "{{ package }}"; \
    else \
        just forge/fetch-repo-rpms; \
    fi

# Builds the Azoth kernel
[group('Pipeline')]
kernel stage="build":
    just forge/kernel-build "{{ stage }}"

# Builds System bootc container image
[group('Pipeline')]
system-build target_image=env('IMAGE_NAME', 'athanor-system') tag=env('DEFAULT_TAG', 'latest'):
    just system/build "{{ target_image }}" "{{ tag }}"

# Builds system bootc container image locally in offline fallback mode (GH Actions outage fallback)
[group('Pipeline')]
build-offline target_image="localhost/athanor-system" tag="offline":
    ./forge/scripts/build-offline.sh "{{ target_image }}" "{{ tag }}"

# Builds QCOW2 VM disk image from system bootc container
[group('Pipeline')]
disk-qcow2 target_image=("localhost/" + env('IMAGE_NAME', 'athanor-system')) tag=env('DEFAULT_TAG', 'latest'):
    just system/build-vm "qcow2" "{{ target_image }}" "{{ tag }}"

# Builds Anaconda ISO image from system bootc container
[group('Pipeline')]
disk-iso target_image=("localhost/" + env('IMAGE_NAME', 'athanor-system')) tag=env('DEFAULT_TAG', 'latest'):
    just system/build-iso "{{ target_image }}" "{{ tag }}"

# ------------------------------------------------------------------------------
# 🛡️ QA, AUDIT & HERMETIC BENCHMARK (Nix Paradigm)
# ------------------------------------------------------------------------------

# Runs hermetic build inside bubblewrap sandbox without network (Nix paradigm)
[group('QA & Security')]
hermetic-build lockfile="athanor-build.lock":
    just forge/hermetic-build "{{ lockfile }}"

# Check idempotency of a package build against GHCR SHA-256 digest
[group('QA & Security')]
check-idempotency package registry="ghcr.io" owner="ars-regia" image_name="" base_digest="":
    just forge/check-idempotency "{{ package }}" "{{ registry }}" "{{ owner }}" "{{ image_name }}" "{{ base_digest }}"

# Runs full Rust security suite (Clippy policies, Cargo Vet, Cargo Deny)
[group('QA & Security')]
audit:
    just forge/audit

# Runs AWS Kani formal verification proofs on Rust spec targets
[group('QA & Security')]
verify component:
    just forge/verify "{{ component }}"

# Validates NVIDIA kernel module loading and GPU device nodes
[group('QA & Security')]
test-nvidia:
    just forge/test-nvidia-modules

# Runs documentation sync via OpenWiki
[group('Documentation')]
openwiki-sync:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -d "openwiki" ]; then \
        openwiki --update --print; \
    else \
        openwiki --init --print; \
    fi

# Runs all workspace linters (ShellCheck, shfmt, Just syntax)
[group('QA & Security')]
lint:
    just forge/lint
    just system/lint
    just check-syntax

# The pull request gate (ADR-0075, doc_pipeline.md PL3): a contributor runs this before pushing,
# and the jobs of pr.yml run its parts in parallel, one recipe each: check-static,
# `check-unit system`, `check-unit other`, check-rust and check-deny. Workflow lint (actionlint,
# with shellcheck on every run: block), Justfile syntax, every verify.py check with the findings
# listed in scripts/ci/known-red.txt excused (the list may only shrink against BASE), every Python
# test directory of the repository, `cargo test` over the root workspace and LN3's translation
# check in the rig (check-rust) and the
# licence, ban and source policy of deny.toml (check-deny).
[group('QA & Security')]
check base="HEAD":
    just check-static "{{ base }}"
    just check-unit system
    just check-unit other
    just check-rust
    just check-deny

# The static half of the gate: workflow lint (actionlint, zizmor), ruff check (ruff.toml), Justfile
# syntax, unused dependencies (cargo-machete), every verify.py check, Semgrep on the rules of
# .semgrep/ (check-semgrep), the kernel profile, the Calmo palette and the suites of
# forge/test/iso (about 2 minutes on a runner).
[group('QA & Security')]
check-static base="HEAD":
    #!/usr/bin/env bash
    set -euo pipefail
    command -v actionlint >/dev/null || { echo "check: actionlint is not on PATH (scripts/ci/install-tools.sh)" >&2; exit 1; }
    command -v shellcheck >/dev/null || { echo "check: shellcheck is not on PATH; actionlint would skip the run: blocks" >&2; exit 1; }
    actionlint -no-color -pyflakes=
    command -v zizmor >/dev/null || { echo "check: zizmor is not on PATH (scripts/ci/install-tools.sh)" >&2; exit 1; }
    # Offline: the online audits would call the GitHub API, and the gate must not depend on it.
    zizmor --offline --no-progress --config .github/zizmor.yml .github/workflows .github/actions
    command -v ruff >/dev/null || { echo "check: ruff is not on PATH (scripts/ci/install-tools.sh)" >&2; exit 1; }
    ruff check --no-cache
    just check-syntax
    just check-machete
    python3 -B scripts/verify.py --known-red scripts/ci/known-red.txt --known-red-base "{{ base }}"
    just check-semgrep
    python3 -B forge/specs/athanor-kernel-profile/kernel_profile.py check
    python3 -B system/athanor-style/calmo/contrast.py
    python3 -B system/athanor-style/calmo/generate.py --check
    # These suites hold no TestCase: their own main() runs the cases, and discovery would find none.
    python3 -B forge/test/iso/test_verdict.py
    python3 -B forge/test/iso/test_report.py

# Semgrep CE on the local rules of .semgrep/ (doc_pipeline.md PL28): the project invariants no
# verify.py check enforces. Their own tests run first, then the scan of the repository, red on
# any finding. Only local rules, no metrics and no version check: semgrep reaches no network.
# No per-file timeout either, so that a slow file is scanned instead of skipped.
[group('QA & Security')]
check-semgrep:
    #!/usr/bin/env bash
    set -euo pipefail
    command -v semgrep >/dev/null || { echo "check: semgrep is not on PATH (scripts/ci/install-tools.sh)" >&2; exit 1; }
    # semgrep --test passes a rule that has no test file, so every rule needs one beside it.
    for rule in .semgrep/rules/*.yaml; do
        tests=("${rule%.yaml}".*)
        [ "${#tests[@]}" -gt 1 ] || { echo "check: $rule has no test file (${rule%.yaml}.<ext>)" >&2; exit 1; }
    done
    semgrep --test --metrics=off --disable-version-check .semgrep/
    semgrep scan --metrics=off --disable-version-check --error --timeout 0 --config .semgrep/ .

# Dependencies a Cargo.toml declares and no source uses (cargo-machete), over every manifest the
# repository tracks but the vendored crates, which are not ours to edit. A dependency used only
# through a macro, a rename or a feature goes in that manifest's [package.metadata.cargo-machete]
# ignored list, with the reason beside it.
[group('QA & Security')]
check-machete:
    #!/usr/bin/env bash
    set -euo pipefail
    command -v cargo-machete >/dev/null || { echo "check-machete: cargo-machete is not on PATH (scripts/ci/install-tools.sh)" >&2; exit 1; }
    git ls-files -z -- ':(glob)**/Cargo.toml' | grep -zv '/vendor/' | xargs -0 cargo-machete

# The Python unit tests, in two shards that together cover every test directory of the
# repository: `system` is system/tests (about 3 minutes on a runner), `other` is every other
# directory with a test_*.py file but forge/test/iso, which check-static runs. A new
# directory falls into `other`, so no test is left out.
[group('QA & Security')]
check-unit shard:
    #!/usr/bin/env bash
    set -euo pipefail
    all=$(git ls-files -- ':(glob)**/test_*.py' | xargs -n1 dirname | sort -u | grep -vx 'forge/test/iso')
    case "{{ shard }}" in
        system) dirs=system/tests ;;
        other) dirs=$(grep -vx 'system/tests' <<<"$all") ;;
        *) echo "check-unit: the shard is 'system' or 'other', not '{{ shard }}'" >&2; exit 1 ;;
    esac
    for dir in $dirs; do
        echo "check: unit tests in $dir"
        python3 -B -m unittest discover -s "$dir"
    done

# The layout of the Rust crates of ours, with rustfmt's defaults (#2056). The three manifests are
# workspaces of their own; the crates carried with a patch are no member of any and stay as
# published. Files no crate declares as a module are not read: the generated palettes of
# system/athanor-style/calmo/generated and the fixtures of .semgrep/rules.
[group('QA & Security')]
check-rust-format:
    #!/usr/bin/env bash
    set -euo pipefail
    cargo fmt --all --check
    for manifest in fuzz/Cargo.toml system/athanor-sal/gallery/Cargo.toml forge/tools/calmo-cosmic-theme/Cargo.toml; do
        cargo fmt --check --manifest-path "$manifest"
    done

# The Rust half of the gate: the tests of every crate of the root workspace, in the build stage
# of the shell rig (forge/test/shell/Containerfile), which carries the GTK, glycin, PAM, TPM and
# D-Bus headers the workspace links, and the tests of the toolkit's gallery, a workspace of its
# own. athanor-preview-render runs in a second cargo command:
# glycin needs zbus on async-io while the workspace enables zbus' tokio runtime, and cargo
# unifies features within one command (CODE-N06). The visual shell tests are not here: pr.yml
# runs them when changes.json selects `shell`.
[group('QA & Security')]
check-rust:
    #!/usr/bin/env bash
    set -euo pipefail
    just check-rust-format
    # fuzz/ is outside the workspace and no other job reads its lockfile: scripts/ci/fuzz-container.sh
    # runs this same command, so a drifted fuzz/Cargo.lock stops the weekly fuzz job unless it fails here,
    # first, before the rig build.
    cargo metadata --locked --format-version 1 --manifest-path fuzz/Cargo.toml >/dev/null
    # A [patch.crates-io] entry that no crate resolves to drops its fix with only a warning: a lock
    # that moves past the patched version (accesskit_unix 0.24.1 in #1084) fails here.
    for manifest in Cargo.toml system/athanor-sal/gallery/Cargo.toml; do
        warnings=$(cargo metadata --locked --format-version 1 --manifest-path "$manifest" 2>&1 >/dev/null) || {
            printf '%s\n' "$warnings" >&2
            exit 1
        }
        if grep 'was not used in the crate graph' <<<"$warnings"; then
            echo "check-rust: $manifest resolves past a [patch.crates-io] entry" >&2
            exit 1
        fi
    done
    bash forge/test/shell/rig.sh build-image
    bash forge/test/shell/rig.sh translations
    # The calculator's test runs the real qalc of the rig and may not skip here.
    export ATHANOR_REQUIRE_QALC=1
    bash forge/test/shell/rig.sh cargo test --locked --workspace --exclude athanor-preview-render
    bash forge/test/shell/rig.sh cargo test --locked -p athanor-preview-render
    # The portal takes athanor-sulphur-client's capture without calloop; the workspace unifies
    # calloop in, so only a command of its own builds that combination.
    bash forge/test/shell/rig.sh cargo test --locked -p athanor-sulphur-client --features capture
    bash forge/test/shell/rig.sh cargo rustdoc --locked -p athanor-sal --all-features -- --document-private-items -D warnings
    bash forge/test/shell/rig.sh cargo test --locked --manifest-path system/athanor-sal/gallery/Cargo.toml

# The dependency policy of deny.toml over every lockfile that resolves a shipped binary:
# licences, bans and sources. Advisories are not here: they depend on a database that changes
# without a commit, so rust-security-audit.yml runs them (scripts/ci/security-audit.sh) on the pull
# requests and iso-v0 pushes that change a Rust input, and daily. The calmo theme tool
# is a build-time derive tool that no spec installs and pins libcosmic to a git revision.
[group('QA & Security')]
check-deny:
    #!/usr/bin/env bash
    set -euo pipefail
    command -v cargo-deny >/dev/null || { echo "check-deny: cargo-deny is not on PATH (scripts/ci/install-tools.sh)" >&2; exit 1; }
    for manifest in Cargo.toml system/athanor-sal/gallery/Cargo.toml; do
        echo "check-deny: $manifest"
        cargo deny --locked --manifest-path "$manifest" --config deny.toml check licenses bans sources
    done

# Formats all Rust, shell scripts and Justfiles across workspace
[group('QA & Security')]
format:
    cargo fmt --all
    cargo fmt --manifest-path fuzz/Cargo.toml
    cargo fmt --manifest-path system/athanor-sal/gallery/Cargo.toml
    cargo fmt --manifest-path forge/tools/calmo-cosmic-theme/Cargo.toml
    just forge/format
    just system/fix
    just --unstable --fmt -f Justfile

# ------------------------------------------------------------------------------
# 🧹 UTILITY & MAINTENANCE
# ------------------------------------------------------------------------------

# Cleans build artifacts (cargo target, RPMS_OUT, System outputs); never removes tracked files
[group('Utility')]
clean:
    just system/clean
    cargo clean
    rm -rf RPMS_OUT/
    rm -f idemp.out

# Checks syntax of all Justfiles in repository
[group('Utility')]
check-syntax:
    just --unstable --fmt --check -f Justfile
    just forge/check-syntax
    just system/check

# Auto-updates spec versions from upstream releases
[group('Utility')]
update-specs:
    just forge/update-specs

# Cleans old and untagged GHCR container images
[group('Utility')]
clean-ghcr owner="ars-regia":
    just forge/clean-ghcr "{{ owner }}"

# Runs the entire CI pipeline locally via Act for rapid debugging
[group('Utility')]
test-ci-local:
    act -W .github/workflows/athanor-forge-orchestrator.yml --container-architecture linux/amd64
