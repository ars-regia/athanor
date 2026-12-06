#!/usr/bin/env bash
# Installs the pinned tools `just check` needs on a machine that lacks them (the GitHub
# runner of pr.yml): just, actionlint, zizmor, cargo-deny and cargo-machete from their release archives, each verified against
# its SHA-256 before it is unpacked, ruff the same way, cosign and the registry (distribution) that the real-cosign
# attest check runs against (scripts/ci/cosign-attest-check.sh), and pykickstart (ksvalidator) and PyYAML in a virtual
# environment, every Python package verified by the hashes of requirements-build.txt and
# requirements.txt. DIR becomes that environment: put DIR/bin first on PATH, and python3 then
# has PyYAML for the D43 lint of verify.py workflows. The archives stay in DIR/download.
# Semgrep CE, which only `just check-static` runs, joins them when ATHANOR_INSTALL_SEMGREP=1, in
# an environment of its own, DIR/semgrep, from the hashes of requirements-semgrep.txt, so that
# its dependencies cannot move those pins; DIR/bin/semgrep runs it.
#
# cargo-mutants joins them when ATHANOR_INSTALL_MUTANTS=1.
#
# --cosign-only installs DIR/bin/cosign alone, verified the same way, with no virtual environment
# and no other tool: the bump bot and Bot Merge verify upstream base images with it (ADR-0152), in
# jobs that hold a bots App token.
#
# Usage: [ATHANOR_INSTALL_SEMGREP=1] [ATHANOR_INSTALL_MUTANTS=1] install-tools.sh DIR
#        install-tools.sh --cosign-only DIR
#        install-tools.sh --print-cosign-installer
set -euo pipefail

cosign_only=0
print_cosign_installer=0
case "${1:-}" in
    --cosign-only)
        cosign_only=1
        shift
        ;;
    --print-cosign-installer)
        print_cosign_installer=1
        shift
        ;;
esac
here=$(dirname "$(realpath "$0")")

# Derive the cosign-installer commit from .github/workflows/*.yml so Dependabot bumps of the
# action do not drift from this script; fail closed unless every workflow agrees on one 40-char SHA.
derive_cosign_installer() {
    local workflows_dir="$here/../../.github/workflows"
    local pins
    if ! pins=$(grep -hEo 'sigstore/cosign-installer@[^[:space:]]+' "$workflows_dir"/*.yml); then
        echo "install-tools.sh: no sigstore/cosign-installer pin found in .github/workflows" >&2
        return 1
    fi
    pins=$(printf '%s\n' "$pins" | sed 's/^sigstore\/cosign-installer@//' | sort -u)
    if [ "$(printf '%s\n' "$pins" | wc -l)" -ne 1 ] || [[ ! $pins =~ ^[0-9a-f]{40}$ ]]; then
        echo "install-tools.sh: expected one 40-char sigstore/cosign-installer SHA in .github/workflows, got:" >&2
        printf '%s\n' "$pins" >&2
        return 1
    fi
    printf '%s\n' "$pins"
}

# shellcheck disable=SC2034 # fail-closed validation on every run; printed by --print-cosign-installer
COSIGN_INSTALLER=$(derive_cosign_installer)
if [ "$print_cosign_installer" = 1 ]; then
    printf '%s\n' "$COSIGN_INSTALLER"
    exit 0
fi
dir=${1:?usage: install-tools.sh [--cosign-only] DIR}

JUST_URL=https://github.com/casey/just/releases/download/1.57.0/just-1.57.0-x86_64-unknown-linux-musl.tar.gz
JUST_SHA256=45b548094283cb9739af8f13273b8cddeee869f5b4ef2bb631b1f311cb566155
ACTIONLINT_URL=https://github.com/rhysd/actionlint/releases/download/v1.7.9/actionlint_1.7.9_linux_amd64.tar.gz
ACTIONLINT_SHA256=233b280d05e100837f4af1433c7b40a5dcb306e3aa68fb4f17f8a7f45a7df7b4
ZIZMOR_URL=https://github.com/zizmorcore/zizmor/releases/download/v1.31.1/zizmor-x86_64-unknown-linux-gnu.tar.gz
ZIZMOR_SHA256=d185f726bdaf92df78273217dfdd24ebcd6b0ef48cf3ce776ff5762b6e138c99
CARGO_DENY_URL=https://github.com/EmbarkStudios/cargo-deny/releases/download/0.20.2/cargo-deny-0.20.2-x86_64-unknown-linux-musl.tar.gz
CARGO_DENY_SHA256=9f12ed4c49936e09b48bf862b595cde2fe64fcbd9d74dfacac6131ca824c8d5f
# The cosign the workflows install and the check runs: the version that sigstore/cosign-installer
# at COSIGN_INSTALLER (derived from .github/workflows/*.yml above) installs by default (its
# action.yml, cosign-release). A signing job may not set cosign-release (verify.py workflows, D43),
# so the installer commit pins the version; update COSIGN_VERSION and COSIGN_SHA256 when a
# cosign-installer bump changes the default cosign-release (#705, #1718).
COSIGN_VERSION=v3.1.5
COSIGN_URL=https://github.com/sigstore/cosign/releases/download/$COSIGN_VERSION/cosign-linux-amd64
COSIGN_SHA256=912502def4baf810eaf36b210a4f51e1da214f9f6d664e2a9a2154cfc67ee0d6
CARGO_MACHETE_URL=https://github.com/bnjbvr/cargo-machete/releases/download/v0.9.2/cargo-machete-v0.9.2-x86_64-unknown-linux-musl.tar.gz
CARGO_MACHETE_SHA256=48200087f54c55aabcd4db4af1e25742b49846c02a1b1bfa134711945b35b2e9
RUFF_URL=https://github.com/astral-sh/ruff/releases/download/0.17.3/ruff-x86_64-unknown-linux-musl.tar.gz
RUFF_SHA256=85e76bbb60e708a22624b31efb227e8bdaa6978177b93c146d352de4caf37ba1
REGISTRY_URL=https://github.com/distribution/distribution/releases/download/v3.0.0/registry_3.0.0_linux_amd64.tar.gz
REGISTRY_SHA256=61c9a2c0d5981a78482025b6b69728521fbc78506d68b223d4a2eb825de5ca3d
# cargo-mutants, which the weekly mutation job runs (scripts/ci/mutants.sh); it is not part of
# `just check`, so it is installed only when ATHANOR_INSTALL_MUTANTS=1. The digest matches the one
# GitHub reports for the release asset.
CARGO_MUTANTS_URL=https://github.com/sourcefrog/cargo-mutants/releases/download/v27.1.0/cargo-mutants-x86_64-unknown-linux-gnu.tar.gz
CARGO_MUTANTS_SHA256=dfe6dc37d0342c891d2829b5a695aa57c2d0edecef7e7d0399a30cc6e206411e

# fetch URL SHA256 FILE: downloads URL to FILE and fails unless FILE has digest SHA256.
# curl's own --retry gives up within seconds; a GitHub release download answered 504 for
# minutes on 2026-11-05 (runs 42044791243 and 42044817489), so retry.sh spaces the attempts.
fetch() {
    bash "$here/../../forge/scripts/retry.sh" curl -fsSL -o "$3" "$1"
    echo "$2  $3" | sha256sum -c -
}

if [ "$cosign_only" = 1 ]; then
    mkdir -p "$dir/download" "$dir/bin"
    fetch "$COSIGN_URL" "$COSIGN_SHA256" "$dir/download/cosign"
    install -m 0755 "$dir/download/cosign" "$dir/bin/cosign"
    exit 0
fi

python3 -m venv "$dir"
# pykickstart is published only as a source archive: its build backend is installed first, by
# hash, and the archive is built against it instead of a backend pip would fetch unverified.
"$dir/bin/pip" install --quiet --require-hashes --only-binary=:all: -r "$here/requirements-build.txt"
"$dir/bin/pip" install --quiet --require-hashes --no-build-isolation -r "$here/requirements.txt"
if [ "${ATHANOR_INSTALL_SEMGREP:-}" = 1 ]; then
    python3 -m venv "$dir/semgrep"
    "$dir/semgrep/bin/pip" install --quiet --require-hashes --only-binary=:all: -r "$here/requirements-semgrep.txt"
    ln -sf "$dir/semgrep/bin/semgrep" "$dir/bin/semgrep"
fi
mkdir -p "$dir/download"
fetch "$JUST_URL" "$JUST_SHA256" "$dir/download/just.tar.gz"
fetch "$ACTIONLINT_URL" "$ACTIONLINT_SHA256" "$dir/download/actionlint.tar.gz"
tar -xzf "$dir/download/just.tar.gz" -C "$dir/bin" just
tar -xzf "$dir/download/actionlint.tar.gz" -C "$dir/bin" actionlint
fetch "$ZIZMOR_URL" "$ZIZMOR_SHA256" "$dir/download/zizmor.tar.gz"
tar -xzf "$dir/download/zizmor.tar.gz" -C "$dir/bin" zizmor
fetch "$CARGO_DENY_URL" "$CARGO_DENY_SHA256" "$dir/download/cargo-deny.tar.gz"
tar -xzf "$dir/download/cargo-deny.tar.gz" -C "$dir/bin" --strip-components=1 \
    cargo-deny-0.20.2-x86_64-unknown-linux-musl/cargo-deny
fetch "$CARGO_MACHETE_URL" "$CARGO_MACHETE_SHA256" "$dir/download/cargo-machete.tar.gz"
tar -xzf "$dir/download/cargo-machete.tar.gz" -C "$dir/bin" --strip-components=1 \
    cargo-machete-v0.9.2-x86_64-unknown-linux-musl/cargo-machete
fetch "$RUFF_URL" "$RUFF_SHA256" "$dir/download/ruff.tar.gz"
tar -xzf "$dir/download/ruff.tar.gz" -C "$dir/bin" --strip-components=1 \
    ruff-x86_64-unknown-linux-musl/ruff
fetch "$COSIGN_URL" "$COSIGN_SHA256" "$dir/download/cosign"
install -m 0755 "$dir/download/cosign" "$dir/bin/cosign"
fetch "$REGISTRY_URL" "$REGISTRY_SHA256" "$dir/download/registry.tar.gz"
tar -xzf "$dir/download/registry.tar.gz" -C "$dir/bin" registry
if [ "${ATHANOR_INSTALL_MUTANTS:-}" = 1 ]; then
    fetch "$CARGO_MUTANTS_URL" "$CARGO_MUTANTS_SHA256" "$dir/download/cargo-mutants.tar.gz"
    tar -xzf "$dir/download/cargo-mutants.tar.gz" -C "$dir/bin" cargo-mutants
fi
