#!/usr/bin/env bash
# =============================================================================
# ATHANOR FORGE - fetch_sources.sh
# Downloads the remote sources a spec declares (Source*/Patch* with a URL) into
# <sourcedir> and verifies their checksums against SOURCES/sources.sha256.
#
# Replaces `spectool -g -R`: it is not in nixpkgs and it verifies nothing.
# Dependencies: rpmspec, curl, sha256sum, git, gzip (all in the builder).
#
# Usage: fetch_sources.sh [--pin] <spec-dir> <sourcedir>
#
# --pin downloads every remote source again and rewrites the manifest from what it
# downloaded: the spec updater runs it after it moves Version, so the new hashes come
# from the same URL and file-name rules the build verifies against.
#
# Conventions:
#   - A URL with a fragment `#/name.tar.gz` (Fedora style): the local file takes
#     that name; otherwise the basename of the URL.
#   - A `git+https://<repo>?tag=<tag>&commit=<sha40>[&prefix=<dir>]#/<file>` URL
#     fetches the tag, verifies it resolves to the exact pinned commit (and verifies
#     the tag signature if SOURCES/upstream-signing-key.asc or SOURCES/allowed_signers
#     is present), and builds a deterministic `git archive | gzip -n` tarball.
#   - Sources without a URL are files tracked in git, already copied into
#     <sourcedir> by the caller: they are not touched.
#   - Manifest: lines `sha256  filename`, the format of `sha256sum`.
#
# Exits with an error if rpmspec cannot parse the spec, if a URL cannot be
# downloaded, if a file is missing from the manifest or if a checksum does not
# match. No failure is silent.
# =============================================================================
set -euo pipefail

pin=false
if [[ ${1:-} == --pin ]]; then
  pin=true
  shift
fi
SPEC_DIR="${1:?usage: fetch_sources.sh [--pin] <spec-dir> <sourcedir>}"
SOURCE_DIR="${2:?usage: fetch_sources.sh [--pin] <spec-dir> <sourcedir>}"
MANIFEST="$SPEC_DIR/SOURCES/sources.sha256"

spec=$(find "$SPEC_DIR" -maxdepth 1 -name '*.spec' | head -n 1)
if [[ -z "$spec" ]]; then
  echo "fetch_sources: no .spec in $SPEC_DIR" >&2
  exit 1
fi
mkdir -p "$SOURCE_DIR"

# Command substitutions, not `mapfile < <(...)`: a process substitution hides the exit
# status of its command, and a spec that does not parse would read as one without sources.
if ! expanded=$(rpmspec -P "$spec"); then
  echo "fetch_sources: rpmspec cannot parse $(basename "$spec")" >&2
  exit 1
fi
urls=$(sed -nE 's/^(Source|Patch)[0-9]*:[[:space:]]*(((git\+https?|https?|ftp):\/\/)[^[:space:]]+).*/\2/p' <<<"$expanded")
remote=()
if [[ -n $urls ]]; then
  mapfile -t remote <<<"$urls"
fi

fetch_git_source() {
  local url="$1" dest="$2"
  local raw="${url#git+}"
  if [[ "$raw" != https://* || "$raw" != *\?* ]]; then
    echo "fetch_sources: git source must be git+https://<repo>?tag=...&commit=...: $url" >&2
    return 1
  fi
  local repo="${raw%%\?*}"
  local query="${raw#*\?}"
  local tag="" commit="" prefix=""
  local IFS='&'
  local -a params
  read -ra params <<<"$query"
  for kv in "${params[@]}"; do
    case "$kv" in
      tag=*) tag="${kv#tag=}" ;;
      commit=*) commit="${kv#commit=}" ;;
      prefix=*) prefix="${kv#prefix=}" ;;
      *)
        echo "fetch_sources: unknown git source parameter '$kv' in $url" >&2
        return 1
        ;;
    esac
  done
  if [[ -z "$tag" || "$tag" == -* || "$tag" =~ [[:space:]] ]]; then
    echo "fetch_sources: invalid git tag '$tag' in $url" >&2
    return 1
  fi
  if [[ ! "$commit" =~ ^[0-9a-f]{40}$ ]]; then
    echo "fetch_sources: git source must pin a 40-char lowercase commit SHA, got '$commit'" >&2
    return 1
  fi
  if [[ -n "$prefix" ]]; then
    prefix="${prefix%/}"
    if [[ -z "$prefix" || "$prefix" == */* || "$prefix" == .* ]]; then
      echo "fetch_sources: invalid archive prefix '$prefix' in $url" >&2
      return 1
    fi
  else
    prefix="$(basename "$dest" .tar.gz)"
  fi

  local workdir
  workdir=$(mktemp -d)
  local repo_dir="$workdir/repo"
  git init -q "$repo_dir"
  if ! git -C "$repo_dir" fetch --depth=1 --no-tags "$repo" "refs/tags/$tag:refs/tags/$tag"; then
    rm -rf "$workdir"
    echo "fetch_sources: failed to fetch tag $tag from $repo" >&2
    return 1
  fi

  local resolved
  if ! resolved=$(git -C "$repo_dir" rev-parse --verify "refs/tags/${tag}^{commit}"); then
    rm -rf "$workdir"
    echo "fetch_sources: failed to resolve tag $tag to a commit" >&2
    return 1
  fi
  if [[ "$resolved" != "$commit" ]]; then
    rm -rf "$workdir"
    echo "fetch_sources: tag $tag resolved to $resolved, expected $commit" >&2
    return 1
  fi

  if [[ -f "$SPEC_DIR/SOURCES/upstream-signing-key.asc" ]]; then
    local gnupghome="$workdir/gnupg"
    mkdir -p "$gnupghome"
    chmod 700 "$gnupghome"
    if ! GNUPGHOME="$gnupghome" gpg --batch --quiet --import "$SPEC_DIR/SOURCES/upstream-signing-key.asc" ||
       ! GNUPGHOME="$gnupghome" git -C "$repo_dir" verify-tag "$tag"; then
      rm -rf "$workdir"
      echo "fetch_sources: PGP tag signature verification failed for $tag" >&2
      return 1
    fi
  elif [[ -f "$SPEC_DIR/SOURCES/allowed_signers" ]]; then
    if ! git -C "$repo_dir" -c gpg.format=ssh \
        -c "gpg.ssh.allowedSignersFile=$SPEC_DIR/SOURCES/allowed_signers" \
        verify-tag "$tag"; then
      rm -rf "$workdir"
      echo "fetch_sources: SSH tag signature verification failed for $tag" >&2
      return 1
    fi
  fi

  if ! git -C "$repo_dir" archive --format=tar --prefix="${prefix}/" "$commit" | gzip -n > "$dest.tmp"; then
    rm -rf "$workdir" "$dest.tmp"
    echo "fetch_sources: failed to create deterministic archive for $tag ($commit)" >&2
    return 1
  fi
  mv "$dest.tmp" "$dest"
  rm -rf "$workdir"
}

fetch_one() {
  local url="$1" dest="$2" file="$3"
  if [[ "$url" == git+* ]]; then
    echo "fetch_sources: archiving $file from $url"
    fetch_git_source "$url" "$dest"
  else
    echo "fetch_sources: downloading $file from $url"
    curl -fsSL --retry 3 --retry-delay 5 -o "$dest" "$url"
  fi
}

if [[ ${#remote[@]} -eq 0 ]]; then
  echo "fetch_sources: no remote source in $(basename "$spec")"
  exit 0
fi
if [[ $pin == true ]]; then
  mkdir -p "$(dirname "$MANIFEST")"
  pinned=$(mktemp)
  trap 'rm -f "$pinned"' EXIT
elif [[ ! -f "$MANIFEST" ]]; then
  echo "fetch_sources: $(basename "$spec") declares remote sources but the manifest is missing: $MANIFEST" >&2
  exit 1
fi

for entry in "${remote[@]}"; do
  url="${entry%%#*}"
  if [[ "$entry" == *'#/'* ]]; then
    file="${entry##*#/}"
  else
    file=$(basename "$url")
  fi
  # The name comes from a free fragment of the spec: it must stay a single path
  # component inside <sourcedir>, never "..", never a path.
  if [[ -z "$file" || "$file" == */* || "$file" == .* ]]; then
    echo "fetch_sources: invalid file name derived from $entry: '$file'" >&2
    exit 1
  fi

  if [[ $pin == true ]]; then
    fetch_one "$url" "$SOURCE_DIR/$file" "$file"
    (cd "$SOURCE_DIR" && sha256sum -- "$file") >> "$pinned"
    continue
  fi

  expected=$(awk -v f="$file" '$2 == f { print $1 }' "$MANIFEST")
  if [[ -z "$expected" ]]; then
    echo "fetch_sources: $file is not in the manifest $MANIFEST" >&2
    exit 1
  fi

  if [[ ! -f "$SOURCE_DIR/$file" ]]; then
    fetch_one "$url" "$SOURCE_DIR/$file" "$file"
  fi

  if ! echo "$expected  $SOURCE_DIR/$file" | sha256sum -c --quiet -; then
    echo "fetch_sources: checksum mismatch for $file (expected $expected)" >&2
    exit 1
  fi
  echo "fetch_sources: $file verified"
done

if [[ $pin == true ]]; then
  mv "$pinned" "$MANIFEST"
  chmod 644 "$MANIFEST"
  trap - EXIT
  echo "fetch_sources: $MANIFEST rewritten"
fi
