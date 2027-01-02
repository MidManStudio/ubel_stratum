#!/usr/bin/env python3
"""Bundle single-file fixtures and multi-file package fixtures for the playground.

Copies:
  - Every `*.ubl` from `--fixtures-dir` into `--out-dir/` and writes `manifest.json`.
  - Every multi-file package under `--modules-dir` (default: sibling `tests/modules/`)
    and `--self-hosted-dir` (default: repo `self-hosted/`) into
    `--out-dir/packages/<id>/<relpath>` and writes `packages.json`.

The existing `pipeline-dashboard.yml` invocation keeps working without changes.
"""

import argparse
import json
import shutil
from pathlib import Path


def pick_entry(files: list[str]) -> str:
    if "main.ubl" in files:
        return "main.ubl"
    return files[0]


def copy_package_tree(src_dir: Path, dest_dir: Path) -> list[str]:
    copied: list[str] = []
    for path in sorted(src_dir.rglob("*.ubl")):
        rel = path.relative_to(src_dir).as_posix()
        target = dest_dir / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(path, target)
        copied.append(rel)
    return copied


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixtures-dir", required=True, help="Source directory of .ubl fixtures")
    parser.add_argument("--out-dir", required=True, help="Destination directory (created if missing)")
    parser.add_argument(
        "--modules-dir",
        default=None,
        help="Optional directory of multi-file module fixtures (defaults to ../modules)",
    )
    parser.add_argument(
        "--self-hosted-dir",
        default=None,
        help="Optional self-hosted multi-file project directory (defaults to ../../self-hosted)",
    )
    args = parser.parse_args()

    fixtures_dir = Path(args.fixtures_dir)
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    names = sorted(p.name for p in fixtures_dir.glob("*.ubl"))
    if not names:
        raise SystemExit(f"no .ubl fixtures found under {fixtures_dir}")

    for name in names:
        shutil.copy2(fixtures_dir / name, out_dir / name)

    manifest_path = out_dir / "manifest.json"
    manifest_path.write_text(json.dumps(names, indent=2) + "\n")

    modules_dir = Path(args.modules_dir) if args.modules_dir else fixtures_dir.parent / "modules"
    self_hosted_dir = (
        Path(args.self_hosted_dir)
        if args.self_hosted_dir
        else fixtures_dir.parent.parent / "self-hosted"
    )

    packages_out = out_dir / "packages"
    packages: list[dict] = []

    if modules_dir.is_dir():
        for pkg_dir in sorted(p for p in modules_dir.iterdir() if p.is_dir()):
            pkg_id = pkg_dir.name
            files = copy_package_tree(pkg_dir, packages_out / pkg_id)
            if not files:
                continue
            kind = "ok" if pkg_id.startswith("ok_") else ("err" if pkg_id.startswith("err_") else "project")
            packages.append(
                {
                    "id": pkg_id,
                    "label": f"modules/{pkg_id}",
                    "kind": kind,
                    "entry": pick_entry(files),
                    "files": files,
                }
            )

    if self_hosted_dir.is_dir():
        files = copy_package_tree(self_hosted_dir, packages_out / "self-hosted")
        if files:
            packages.append(
                {
                    "id": "self-hosted",
                    "label": "self-hosted",
                    "kind": "project",
                    "entry": pick_entry(files),
                    "files": files,
                }
            )

    packages_path = out_dir / "packages.json"
    packages_path.write_text(json.dumps(packages, indent=2) + "\n")

    print(f"{len(names)} fixtures and {len(packages)} package fixtures bundled into {out_dir}")


if __name__ == "__main__":
    main()
