#!/usr/bin/env python3
"""Sync sub-workspace Cargo.lock files with the root Cargo.lock (#1719).

Workspaces of their own that depend on root crates by path (fuzz/ and
system/athanor-sal/gallery/) must hold the root Cargo.lock's version of every
shared crate (`verify.py lock-versions`). Dependabot only updates the root
Cargo.lock, so this script runs `cargo update` on each sub-workspace to bring
shared crates in line with the root Cargo.lock.

The workflow runs this file from a checkout of iso-v0 and passes the pull
request's tree as --root: that tree is data to it. Two jobs keep cargo away
from the App key. The first, which holds no secret, syncs and copies the
changed lockfiles out (--export); cargo runs from an empty directory, so no
.cargo/config.toml or rust-toolchain.toml of the tree applies. The second, in
the `bots` environment, never runs cargo: it takes those files back only at
the paths of the sub-workspace lockfiles, only when every entry they hold is
in the branch's lockfile at that path or in the root Cargo.lock, and only if
they agree with the root on the crates they share (--import); it commits them
(--commit) and pushes with the token it alone receives (--push). The push updates the branch only while it still points
at BASE, and never creates it.

Usage:
    python3 -B scripts/ci/sync_cargo_locks.py [--root DIR] [--export DIR]
    python3 -B scripts/ci/sync_cargo_locks.py --root DIR --import DIR --commit
    python3 -B scripts/ci/sync_cargo_locks.py --root DIR --push BRANCH --base SHA
"""

import argparse
import base64
import importlib.util
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MAX_PASSES = 5


def _load_verify():
    spec = importlib.util.spec_from_file_location("verify", ROOT / "scripts" / "verify.py")
    if spec is None or spec.loader is None:
        raise RuntimeError("could not load scripts/verify.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _held_packages(root_text: str) -> dict[str, set[tuple[str, str]]]:
    held: dict[str, set[tuple[str, str]]] = {}
    for package in tomllib.loads(root_text).get("package", []):
        source = package.get("source", "")
        held.setdefault(package["name"], set()).add(
            (package["version"], source if source.startswith("git+") else "registry")
        )
    return held


def _sync_commands(
    root_held: dict[str, set[tuple[str, str]]],
    sub_text: str,
    manifest: str,
    semver_compatible,
) -> tuple[list[list[str]], list[str]]:
    lock = tomllib.loads(sub_text)
    errors = [
        f"{manifest}: [[patch.unused]] {p.get('name')} {p.get('version')}: patch is not applied"
        for p in lock.get("patch", {}).get("unused", [])
    ]
    commands: list[list[str]] = []
    seen: set[tuple[str, ...]] = set()
    for package in lock.get("package", []):
        name, old, source = package["name"], package["version"], package.get("source")
        if source is None or name not in root_held:
            continue
        git = source.startswith("git+")
        if (old, source if git else "registry") in root_held[name]:
            continue
        versions = sorted({v for v, s in root_held[name] if s == "registry"})
        compatible = [v for v in versions if semver_compatible(old, v)]
        if git and any(k.startswith("git+") for _, k in root_held[name]):
            cmd = ["cargo", "update", "--manifest-path", manifest, "-p", name]
        elif git or not versions:
            errors.append(f"{manifest}: {name} {old} ({source}) has incompatible source with root")
            continue
        elif compatible:
            cmd = [
                "cargo",
                "update",
                "--manifest-path",
                manifest,
                "-p",
                f"{name}@{old}",
                "--precise",
                compatible[-1],
            ]
        else:
            cmd = ["cargo", "update", "--manifest-path", manifest, "-p", name]
        key = tuple(cmd)
        if key not in seen:
            seen.add(key)
            commands.append(cmd)
    return commands, errors


def sync_sub_lock(
    root_text: str,
    sub_path: str,
    verify_mod,
    run_cmd=subprocess.run,
    root_dir: Path = ROOT,
) -> bool:
    """Sync `sub_path` against `root_text`. Returns True if `sub_path` changed.

    cargo runs from an empty directory with an absolute --manifest-path: it looks for
    .cargo/config.toml and rust-toolchain.toml from its working directory, not from the
    manifest's, so a tree that is only data cannot make it run a program it names.
    """
    lock_file = root_dir / sub_path
    before = lock_file.read_text(encoding="utf-8")
    manifest = str(root_dir.resolve() / Path(sub_path).with_name("Cargo.toml"))
    root_held = _held_packages(root_text)

    for _ in range(MAX_PASSES):
        sub_text = lock_file.read_text(encoding="utf-8")
        problems = verify_mod.lock_version_problems(root_text, sub_text, sub_path)
        if not problems:
            return lock_file.read_text(encoding="utf-8") != before
        commands, errors = _sync_commands(
            root_held, sub_text, manifest, verify_mod.semver_compatible
        )
        if errors:
            raise RuntimeError("\n".join(errors))
        if not commands:
            raise RuntimeError("\n".join(problems))
        for cmd in commands:
            # An earlier update of this pass may have moved this crate too, as tracing moves
            # tracing-attributes: cargo then refuses the version it no longer holds.
            held = lock_file.read_text(encoding="utf-8")
            if cmd not in _sync_commands(root_held, held, manifest, verify_mod.semver_compatible)[0]:
                continue
            with tempfile.TemporaryDirectory() as neutral:
                res = run_cmd(cmd, cwd=neutral, capture_output=True, text=True)
            if res.returncode != 0:
                raise RuntimeError(
                    f"{' '.join(cmd)} failed ({res.returncode}): {res.stderr.strip()}"
                )
        if lock_file.read_text(encoding="utf-8") == sub_text:
            break

    remaining = verify_mod.lock_version_problems(
        root_text, lock_file.read_text(encoding="utf-8"), sub_path
    )
    if remaining:
        raise RuntimeError("\n".join(remaining))
    return lock_file.read_text(encoding="utf-8") != before


def discover_sub_locks(verify_mod, root_dir: Path = ROOT) -> list[str]:
    listed = subprocess.run(
        ["git", "ls-files", "-z", "--", "*Cargo.lock", "*Cargo.toml"],
        cwd=root_dir,
        capture_output=True,
        text=True,
        check=True,
    )
    files = [p for p in listed.stdout.split("\0") if p]
    locks = [p for p in files if p.endswith("Cargo.lock")]
    manifests = {
        p: (root_dir / p).read_text(encoding="utf-8")
        for p in files
        if p.endswith("Cargo.toml") and (root_dir / p).is_file()
    }
    return verify_mod.sub_locks(locks, manifests)


def sync_all(root_dir: Path = ROOT, run_cmd=subprocess.run) -> list[str]:
    verify_mod = _load_verify()
    root_text = (root_dir / "Cargo.lock").read_text(encoding="utf-8")
    subs = discover_sub_locks(verify_mod, root_dir)
    if not subs:
        raise RuntimeError("no sub-workspace lockfiles found")
    changed: list[str] = []
    for sub_path in subs:
        if sync_sub_lock(root_text, sub_path, verify_mod, run_cmd=run_cmd, root_dir=root_dir):
            changed.append(sub_path)
    return changed


COMMITTER = ["-c", "user.name=athanor-bump", "-c", "user.email=kernel@athanor.os"]
BRANCH_PREFIX = "dependabot/cargo/"


def _git(root_dir: Path, *args: str, env=None) -> str:
    done = subprocess.run(["git", *args], cwd=root_dir, capture_output=True, text=True, env=env)
    if done.returncode != 0:
        raise RuntimeError(f"git {args[0]} failed ({done.returncode}): {done.stderr.strip()}")
    return done.stdout.strip()


def export(changed: list[str], root_dir: Path, out: Path, environ=os.environ) -> None:
    """Copies the changed lockfiles to `out` at their paths, and tells the workflow whether any did."""
    for path in changed:
        target = out / path
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(root_dir / path, target)
    if environ.get("GITHUB_OUTPUT"):
        with open(environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            output.write(f"changed={'true' if changed else 'false'}\n")
    print(f"Exported: {', '.join(changed)}" if changed else "Nothing to export.")


_ABSENT = object()


def _entries(lock_text: str) -> dict[tuple[str, str, str], str | None]:
    """The packages of a lockfile, keyed by name, version and source, with their checksum."""
    return {
        (package["name"], package["version"], package.get("source", "")): package.get("checksum")
        for package in tomllib.loads(lock_text).get("package", [])
    }


def take(root_dir: Path, src: Path) -> list[str]:
    """Copies the lockfiles of `src` into `root_dir`, at their own paths only.

    A file is refused when it disagrees with Cargo.lock on a crate they share, or when it holds
    an entry (name, version, source, checksum) that neither the branch's lockfile at that path
    nor Cargo.lock holds: the sync only moves crates to the root's versions.
    """
    verify_mod = _load_verify()
    allowed = set(discover_sub_locks(verify_mod, root_dir))
    offered = sorted(p for p in src.rglob("*") if not p.is_dir())
    if not offered:
        raise RuntimeError(f"{src}: no lockfile to import")
    root_text = (root_dir / "Cargo.lock").read_text(encoding="utf-8")
    root_entries = _entries(root_text)
    taken: list[str] = []
    for file in offered:
        path = file.relative_to(src).as_posix()
        if path not in allowed or file.is_symlink():
            raise RuntimeError(f"{path}: not a sub-workspace lockfile of {root_dir}")
        text = file.read_text(encoding="utf-8")
        problems = verify_mod.lock_version_problems(root_text, text, path)
        current = _entries((root_dir / path).read_text(encoding="utf-8"))
        problems += [
            f"{path}: {name} {version} ({source}) is in neither the branch's lockfile nor Cargo.lock"
            for (name, version, source), checksum in _entries(text).items()
            if current.get((name, version, source), _ABSENT) != checksum
            and root_entries.get((name, version, source), _ABSENT) != checksum
        ]
        if problems:
            raise RuntimeError("\n".join(problems))
        (root_dir / path).write_text(text, encoding="utf-8")
        taken.append(path)
    return taken


def commit(changed: list[str], root_dir: Path) -> None:
    """Commits the synced lockfiles in `root_dir`; nothing to commit is not an error."""
    if not changed:
        print("All sub-workspace Cargo.lock files are already in sync.")
        return
    _git(root_dir, "add", "--", *changed)
    if not _git(root_dir, "diff", "--cached", "--name-only"):
        print("The imported lockfiles match the branch; nothing to commit.")
        return
    _git(
        root_dir,
        *COMMITTER,
        "commit",
        "-m",
        "chore(deps): sync sub-workspace Cargo.lock files",
        "-m",
        "Align " + ", ".join(changed) + " with Cargo.lock.",
    )
    print(f"Committed {', '.join(changed)}.")


def push(branch: str, base: str, root_dir: Path, environ=os.environ) -> bool:
    """Pushes the commit made by `commit` on top of `base` to `branch`; False when there is none."""
    if not branch.startswith(BRANCH_PREFIX):
        raise RuntimeError(f"{branch}: not a {BRANCH_PREFIX} branch")
    head = _git(root_dir, "rev-parse", "HEAD")
    if head == base:
        print("Nothing to push: the sub-workspace lockfiles were already in sync.")
        return False
    if _git(root_dir, "rev-parse", "HEAD^") != base:
        raise RuntimeError(f"HEAD {head} is not one commit on top of {base}")
    token = environ.get("ATHANOR_PUSH_TOKEN", "")
    repository = environ.get("GITHUB_REPOSITORY", "")
    if not token or not repository:
        raise RuntimeError("ATHANOR_PUSH_TOKEN and GITHUB_REPOSITORY are required to push")
    basic = base64.b64encode(f"x-access-token:{token}".encode()).decode()
    # The runner masks the token, not its base64 form: mask that too before git sees it.
    print(f"::add-mask::{basic}")
    # The header reaches git through its environment: never argv, never the checkout's config.
    env = {
        **environ,
        "GIT_CONFIG_COUNT": "1",
        "GIT_CONFIG_KEY_0": "http.https://github.com/.extraheader",
        "GIT_CONFIG_VALUE_0": f"AUTHORIZATION: basic {basic}",
    }
    # The lease updates the branch only while it still points at base, and never creates it.
    _git(
        root_dir,
        "push",
        f"--force-with-lease=refs/heads/{branch}:{base}",
        f"https://github.com/{repository}.git",
        f"HEAD:refs/heads/{branch}",
        env=env,
    )
    print(f"Pushed {head} to {branch}.")
    return True


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="The tree whose lockfiles are synced (default: this checkout).",
    )
    parser.add_argument("--export", type=Path, metavar="DIR", help="Copy the changed lockfiles to DIR.")
    parser.add_argument(
        "--import", dest="take", type=Path, metavar="DIR", help="Take the lockfiles of DIR instead of syncing."
    )
    parser.add_argument(
        "--commit", action="store_true", help="Commit any updated sub-workspace Cargo.lock files."
    )
    parser.add_argument("--push", metavar="BRANCH", help="Push the commit of --commit to BRANCH.")
    parser.add_argument("--base", metavar="SHA", help="The commit --commit started from.")
    args = parser.parse_args(argv)
    root = args.root.resolve()
    if args.push:
        if not args.base:
            parser.error("--push needs --base")
        push(args.push, args.base, root)
        return 0
    changed = take(root, args.take) if args.take else sync_all(root)
    if args.export:
        export(changed, root, args.export)
    if args.commit:
        commit(changed, root)
    elif changed:
        print(f"Updated: {', '.join(changed)}")
    else:
        print("All sub-workspace Cargo.lock files are already in sync.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
