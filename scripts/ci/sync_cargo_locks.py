#!/usr/bin/env python3
"""Sync sub-workspace Cargo.lock files with the root Cargo.lock (#1719).

Workspaces of their own that depend on root crates by path (fuzz/ and
system/athanor-sal/gallery/) must hold the root Cargo.lock's version of every
shared crate (`verify.py lock-versions`). Dependabot only updates the root
Cargo.lock, so this script runs `cargo update` on each sub-workspace to bring
shared crates in line with the root Cargo.lock.

Usage:
    python3 -B scripts/ci/sync_cargo_locks.py [--commit-push BRANCH]
"""

import argparse
import importlib.util
import subprocess
import sys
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
    """Sync `sub_path` against `root_text`. Returns True if `sub_path` changed."""
    lock_file = root_dir / sub_path
    before = lock_file.read_text(encoding="utf-8")
    manifest = str(Path(sub_path).with_name("Cargo.toml"))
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
            res = run_cmd(cmd, cwd=root_dir, capture_output=True, text=True)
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


def commit_and_push(changed: list[str], branch: str, root_dir: Path = ROOT) -> None:
    if not changed:
        print("All sub-workspace Cargo.lock files are already in sync.")
        return
    subprocess.run(["git", "add", "--", *changed], cwd=root_dir, check=True)
    subprocess.run(
        ["git", "config", "user.name", "athanor-bump"], cwd=root_dir, check=True
    )
    subprocess.run(
        ["git", "config", "user.email", "kernel@athanor.os"], cwd=root_dir, check=True
    )
    subprocess.run(
        [
            "git",
            "commit",
            "-m",
            "chore(deps): sync sub-workspace Cargo.lock files",
            "-m",
            "Align fuzz/Cargo.lock and system/athanor-sal/gallery/Cargo.lock with Cargo.lock.",
        ],
        cwd=root_dir,
        check=True,
    )
    subprocess.run(
        ["git", "push", "origin", f"HEAD:{branch}"], cwd=root_dir, check=True
    )
    print(f"Synced and pushed {', '.join(changed)} to {branch}.")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--commit-push",
        metavar="BRANCH",
        help="Commit any updated sub-workspace Cargo.lock files and push to BRANCH.",
    )
    args = parser.parse_args(argv)
    changed = sync_all()
    if args.commit_push:
        commit_and_push(changed, args.commit_push)
    elif changed:
        print(f"Updated: {', '.join(changed)}")
    else:
        print("All sub-workspace Cargo.lock files are already in sync.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
