#!/usr/bin/env python3
"""Validate Cairn's Phase 0 documentation and contract fixtures."""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path


LINK_PATTERN = re.compile(r"\[[^\]]+\]\(([^)]+)\)")
ID_PATTERN = re.compile(r"^id:\s*(\S+)", re.MULTILINE)
TITLE_PATTERN = re.compile(r'^title:\s*"(.*)"\s*$', re.MULTILINE)
H1_PATTERN = re.compile(r"^# (.+)$", re.MULTILINE)
VERSION_PATTERN = re.compile(r"v(\d+)\.(\d+)\.(\d+)")
OTHER_VERSION = re.compile(r"cairn-memory/(?:v|(?:blob|tree)/[^/]+/apps/docs/content/v)(\d+[.-]\d+[.-]\d+)/")
CARGO_VERSION = re.compile(r'^version = "(.+)"$', re.MULTILINE)


def version_folders(root: Path) -> list[Path]:
    """Every docs version, newest first."""
    folders = [path for path in (root / "apps" / "docs" / "content").iterdir() if VERSION_PATTERN.fullmatch(path.name)]
    return sorted(folders, key=lambda path: tuple(map(int, VERSION_PATTERN.fullmatch(path.name).groups())), reverse=True)


def validate_versions(root: Path) -> list[str]:
    """Each version is one complete folder, and the version in Cargo.toml has one."""
    errors: list[str] = []
    content = root / "apps" / "docs" / "content"
    folders = version_folders(root)
    for path in content.iterdir():
        if path not in folders:
            errors.append(f"{path.relative_to(root)}: docs belong in a version folder, such as v0.1.24/")
    for folder in folders:
        for name in ("version.json", "meta.json", "index.mdx"):
            if not (folder / name).is_file():
                errors.append(f"{folder.relative_to(root)}: missing {name}")
        for path in folder.rglob("*"):
            if path.is_symlink():
                errors.append(f"{path.relative_to(root)}: a version holds its own files, not links to others")
    version = CARGO_VERSION.search((root / "Cargo.toml").read_text(encoding="utf-8"))[1]
    current = content / f"v{version}"
    if not current.is_dir():
        errors.append(f"No docs for {version}. Run: python3 scripts/new_docs_version.py {version}")
    elif json.loads((current / "version.json").read_text(encoding="utf-8")).get("draft"):
        errors.append(f"{current.relative_to(root)}: finish the docs, then take \"draft\" out of version.json")
    print(f"Docs versions: {len(folders)}")
    return errors


def validate_markdown(root: Path) -> list[str]:
    errors: list[str] = []
    content = root / "apps" / "docs" / "content"
    folders = version_folders(root)
    # Released versions name files of their own tag. Only the newest folders must match the files here.
    released = {
        folder
        for folder in folders[1:]
        if not json.loads((folder / "version.json").read_text(encoding="utf-8")).get("draft")
    }
    newest = next((folder for folder in folders if folder in released or folder == folders[0]), None)
    indexes = [root / "README.md", root / "docs" / "README.md"]
    files = indexes + sorted(
        path for path in content.rglob("*") if path.suffix in {".md", ".mdx"}
    )
    ids: dict[tuple[Path | None, str], str] = {}

    for path in files:
        text = path.read_text(encoding="utf-8")
        relative = path.relative_to(root)
        folder = next((item for item in folders if item in path.parents), None)

        if path not in indexes:
            parts = text.split("---\n", 2)
            if not text.startswith("---\n") or len(parts) < 3:
                errors.append(f"{relative}: malformed YAML header")
            else:
                header = parts[1]
                for key in ("id:", "title:", "status:"):
                    if key not in header:
                        errors.append(f"{relative}: missing {key[:-1]}")
                match = ID_PATTERN.search(header)
                if match:
                    document_id = match.group(1)
                    if (folder, document_id) in ids:
                        errors.append(
                            f"{relative}: duplicate id {document_id} also in {ids[folder, document_id]}"
                        )
                    ids[folder, document_id] = str(relative)
                title = TITLE_PATTERN.search(header)
                heading = H1_PATTERN.search(parts[2])
                # Step specs extend the H1 after " — ", so only the part before it must match.
                if (
                    title is None
                    or heading is None
                    or title.group(1).split(" — ")[0] != heading.group(1).strip().split(" — ")[0]
                ):
                    errors.append(f"{relative}: title does not match the H1")

        for target in LINK_PATTERN.findall(text):
            target = target.split("#", 1)[0]
            if not target or target.startswith("mailto:"):
                continue
            if "://" in target:
                other = OTHER_VERSION.search(target)
                if folder and other and "v" + other[1].replace("-", ".") != folder.name:
                    errors.append(f"{relative}: link into another version {target}")
                continue
            linked = (path.parent / target).resolve()
            if folder and content in linked.parents and folder not in linked.parents:
                errors.append(f"{relative}: link into another version {target}")
            elif not linked.exists() and (folder not in released or folder == newest or folder in linked.parents):
                errors.append(f"{relative}: broken link {target}")

    print(f"Markdown: {len(files)} files, {len(ids)} document IDs")
    return errors


def validate_fixtures(root: Path) -> list[str]:
    errors: list[str] = []
    fixture_dir = root / "docs" / "fixtures" / "phase-0"
    count = 0

    for path in sorted(fixture_dir.rglob("*.jsonl")):
        count += 1
        for line_number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if not line.strip():
                continue
            try:
                json.loads(line)
            except json.JSONDecodeError as exc:
                errors.append(f"{path.relative_to(root)}:{line_number}: invalid JSONL: {exc}")

    for path in sorted(fixture_dir.rglob("*.json")):
        count += 1
        try:
            json.loads(path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as exc:
            errors.append(f"{path.relative_to(root)}: invalid JSON: {exc}")

    print(f"Fixtures: {count} JSON/JSONL files")
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="Cairn workspace root (defaults to the parent of scripts/)",
    )
    args = parser.parse_args()
    root = args.root.resolve()

    errors = validate_versions(root) + validate_markdown(root) + validate_fixtures(root)
    if errors:
        print("Phase 0 validation failed:", file=sys.stderr)
        print("\n".join(errors), file=sys.stderr)
        return 1

    print("Phase 0 validation passed: headers, IDs, links, JSON, and JSONL are valid")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
