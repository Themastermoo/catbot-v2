#!/usr/bin/env bash
# Safely prune stale Cargo 1.101+ build-dir hash folders and incremental caches in target/.
# Refuses to prune if any cargo or rustc process is active in this repository or holds a
# Cargo lock in target/<profile>/.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

exec python3 - "$REPO_ROOT" "$@" <<'PY'
import argparse
import fcntl
import os
import shutil
import sys
from collections import defaultdict
from pathlib import Path


def parse_args(argv):
    repo_root = Path(argv[0]).resolve()
    p = argparse.ArgumentParser(description="Prune stale Cargo build/<pkg>/<hash> and incremental dirs.")
    p.add_argument("--target-dir", type=Path, default=repo_root / "target")
    p.add_argument("--profile", default="debug")
    p.add_argument("--keep", type=int, default=1, help="Newest hash dirs to keep per (package, unit) (default: 1)")
    p.add_argument("--dry-run", action="store_true")
    p.add_argument("--quiet", action="store_true")
    args = p.parse_args(argv[1:])
    return repo_root, args


def active_cargo_for_repo(repo_root: Path, target_dir: Path) -> list[str]:
    """Return descriptions of any active cargo/rustc processes working in this repo/target."""
    hits = []
    repo_s = str(repo_root)
    target_s = str(target_dir)
    my_pid = os.getpid()
    proc = Path("/proc")
    if not proc.is_dir():
        return hits
    for entry in proc.iterdir():
        if not entry.name.isdigit():
            continue
        pid = int(entry.name)
        if pid == my_pid:
            continue
        try:
            comm = (entry / "comm").read_text(errors="ignore").strip()
        except OSError:
            continue
        if comm not in ("cargo", "rustc", "rustdoc"):
            continue
        try:
            cwd = os.readlink(entry / "cwd")
        except OSError:
            cwd = ""
        try:
            cmdline = (entry / "cmdline").read_bytes().replace(b"\x00", b" ").decode("utf-8", "ignore")
        except OSError:
            cmdline = ""
        if (
            cwd == repo_s
            or cwd.startswith(repo_s + os.sep)
            or repo_s in cmdline
            or target_s in cmdline
        ):
            hits.append(f"pid {pid} ({comm})")
    return hits


def acquire_cargo_locks(profile_dir: Path) -> list:
    """Try non-blocking exclusive locks on Cargo's lockfiles so we never race a running build."""
    fds = []
    for name in (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"):
        lock_path = profile_dir / name
        if not lock_path.exists():
            continue
        fd = os.open(lock_path, os.O_RDWR)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            fds.append(fd)
        except BlockingIOError:
            os.close(fd)
            for opened in fds:
                os.close(opened)
            return []
    return fds


def dir_size_bytes(path: Path) -> int:
    total = 0
    stack = [path]
    while stack:
        cur = stack.pop()
        try:
            with os.scandir(cur) as it:
                for e in it:
                    try:
                        if e.is_symlink():
                            continue
                        if e.is_dir(follow_symlinks=False):
                            stack.append(Path(e.path))
                        else:
                            total += e.stat(follow_symlinks=False).st_size
                    except OSError:
                        pass
        except OSError:
            pass
    return total


def newest_mtime(hash_dir: Path) -> float:
    best = 0.0
    for sub in (hash_dir, hash_dir / "fingerprint", hash_dir / "out"):
        try:
            st = sub.stat()
            if st.st_mtime > best:
                best = st.st_mtime
        except OSError:
            continue
        if sub.is_dir():
            try:
                with os.scandir(sub) as it:
                    for e in it:
                        try:
                            mt = e.stat(follow_symlinks=False).st_mtime
                            if mt > best:
                                best = mt
                        except OSError:
                            pass
            except OSError:
                pass
    return best


def workspace_integration_tests(repo_root: Path) -> dict[str, set[str]]:
    """Map workspace package name -> set of existing integration test target names."""
    result: dict[str, set[str]] = {}
    for group in ("crates", "bricks", "foundation"):
        base = repo_root / group
        if not base.is_dir():
            continue
        for pkg_dir in base.iterdir():
            manifest = pkg_dir / "Cargo.toml"
            if not manifest.is_file():
                continue
            pkg_name = pkg_dir.name
            try:
                for line in manifest.read_text(errors="ignore").splitlines():
                    s = line.strip()
                    if s.startswith("name") and "=" in s:
                        val = s.split("=", 1)[1].strip().strip('"').strip("'")
                        if val:
                            pkg_name = val
                        break
            except OSError:
                pass
            tests_dir = pkg_dir / "tests"
            names: set[str] = set()
            if tests_dir.is_dir():
                for item in tests_dir.iterdir():
                    if item.is_file() and item.suffix == ".rs":
                        names.add(item.stem)
                    elif item.is_dir() and (item / "main.rs").is_file():
                        names.add(item.name)
            result[pkg_name] = names
    return result


def classify_hash_dir(hash_dir: Path) -> tuple[str | None, bool]:
    """Return (unit_key, is_empty_skeleton)."""
    fp_dir = hash_dir / "fingerprint"
    out_dir = hash_dir / "out"
    jsons = []
    if fp_dir.is_dir():
        try:
            jsons = sorted(p.stem for p in fp_dir.iterdir() if p.is_file() and p.suffix == ".json")
        except OSError:
            jsons = []

    out_files = []
    if out_dir.is_dir():
        try:
            out_files = [p for p in out_dir.iterdir() if not p.is_symlink()]
        except OSError:
            out_files = []

    if not jsons:
        if not out_files:
            return None, True
        return None, False

    stem = jsons[0]
    if stem.startswith("lib-"):
        has_archive = any(p.suffix in (".rlib", ".so", ".a", ".dylib", ".dll") for p in out_files)
        return (f"{stem}:rlib" if has_archive else f"{stem}:rmeta"), False
    return stem, False


def format_bytes(n: int) -> str:
    for unit in ("B", "KiB", "MiB", "GiB"):
        if n < 1024 or unit == "GiB":
            return f"{n:.1f} {unit}" if unit != "B" else f"{n} B"
        n /= 1024.0
    return f"{n:.1f} GiB"


def main() -> int:
    repo_root, args = parse_args(sys.argv[1:])
    target_dir = args.target_dir.resolve()
    profile_dir = target_dir / args.profile
    if not profile_dir.is_dir():
        return 0

    active = active_cargo_for_repo(repo_root, target_dir)
    if active:
        if not args.quiet:
            print(f"prune-target: skipping (active build/test: {', '.join(active)})")
        return 0

    locks = acquire_cargo_locks(profile_dir)
    if not locks and any((profile_dir / n).exists() for n in (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock")):
        if not args.quiet:
            print("prune-target: skipping (Cargo lock is currently held)")
        return 0

    try:
        removed_dirs = 0
        removed_files = 0
        reclaimed_bytes = 0
        ws_tests = workspace_integration_tests(repo_root)
        active_test_stems = {t for names in ws_tests.values() for t in names}

        build_dir = profile_dir / "build"
        if build_dir.is_dir():
            for pkg_dir in sorted(build_dir.iterdir()):
                if not pkg_dir.is_dir() or pkg_dir.is_symlink():
                    continue
                pkg_name = pkg_dir.name
                grouped: dict[str, list[tuple[float, Path]]] = defaultdict(list)

                for hash_dir in pkg_dir.iterdir():
                    if not hash_dir.is_dir() or hash_dir.is_symlink():
                        continue

                    # Remove crashed-linker *.tmp* files inside out/
                    out_dir = hash_dir / "out"
                    if out_dir.is_dir():
                        for item in out_dir.iterdir():
                            if item.is_file() and not item.is_symlink() and ".tmp" in item.name:
                                sz = item.stat().st_size
                                if not args.dry_run:
                                    item.unlink(missing_ok=True)
                                removed_files += 1
                                reclaimed_bytes += sz

                    unit_key, is_empty = classify_hash_dir(hash_dir)
                    if is_empty:
                        reclaimed_bytes += dir_size_bytes(hash_dir)
                        if not args.dry_run:
                            shutil.rmtree(hash_dir, ignore_errors=True)
                        removed_dirs += 1
                        continue

                    if unit_key is None:
                        continue

                    # Prune integration test units for tests that no longer exist in this workspace package.
                    if pkg_name in ws_tests and unit_key.startswith("test-integration-test-"):
                        test_name = unit_key.removeprefix("test-integration-test-")
                        if test_name not in ws_tests[pkg_name]:
                            reclaimed_bytes += dir_size_bytes(hash_dir)
                            if not args.dry_run:
                                shutil.rmtree(hash_dir, ignore_errors=True)
                            removed_dirs += 1
                            continue

                    grouped[unit_key].append((newest_mtime(hash_dir), hash_dir))

                for unit_key, entries in grouped.items():
                    if len(entries) <= args.keep:
                        continue
                    entries.sort(key=lambda pair: pair[0], reverse=True)
                    for _, stale in entries[args.keep :]:
                        reclaimed_bytes += dir_size_bytes(stale)
                        if not args.dry_run:
                            shutil.rmtree(stale, ignore_errors=True)
                        removed_dirs += 1

        inc_dir = profile_dir / "incremental"
        if inc_dir.is_dir():
            inc_groups: dict[str, list[tuple[float, Path]]] = defaultdict(list)
            for item in inc_dir.iterdir():
                if not item.is_dir() or item.is_symlink():
                    continue
                if "-" not in item.name:
                    continue
                crate_prefix = item.name.rsplit("-", 1)[0]
                inc_groups[crate_prefix].append((newest_mtime(item), item))

            for crate_prefix, entries in inc_groups.items():
                if len(entries) <= args.keep:
                    continue
                entries.sort(key=lambda pair: pair[0], reverse=True)
                for _, stale in entries[args.keep :]:
                    reclaimed_bytes += dir_size_bytes(stale)
                    if not args.dry_run:
                        shutil.rmtree(stale, ignore_errors=True)
                    removed_dirs += 1

        if not args.quiet:
            prefix = "prune-target (dry-run)" if args.dry_run else "prune-target"
            print(
                f"{prefix}: removed {removed_dirs} stale dirs, {removed_files} crash tmp files "
                f"({format_bytes(reclaimed_bytes)} reclaimed)"
            )
    finally:
        for fd in locks:
            try:
                fcntl.flock(fd, fcntl.LOCK_UN)
            finally:
                os.close(fd)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
PY
