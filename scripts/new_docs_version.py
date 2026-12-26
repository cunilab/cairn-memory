#!/usr/bin/env python3
"""Start the docs of a new version as a full copy of the newest one.

Usage: new_docs_version.py 0.1.25

Then change only the files in apps/docs/content/v0.1.25/. Every other version stays as it is.
"""

import json
import re
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
# Files that must name one version folder. Other places write apps/docs/content/v{version}/.
POINTERS = ("docs/README.md", "opencode.jsonc")


def number(name):
    return tuple(map(int, name.removeprefix("v").split(".")))


def create(root, version):
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise SystemExit(__doc__)
    content = root / "apps" / "docs" / "content"
    new = content / f"v{version}"
    if new.exists():
        raise SystemExit(f"{new.relative_to(root)} is already there.")
    # A draft describes code that isn't built, so it is never the start of a release.
    folders = [
        path
        for path in content.glob("v*")
        if number(path.name) < number(version)
        and not json.loads((path / "version.json").read_text(encoding="utf-8")).get("draft")
    ]
    newest = max(folders, key=lambda path: number(path.name))
    shutil.copytree(newest, new)
    for name in POINTERS:
        path = root / name
        text = path.read_text(encoding="utf-8")
        path.write_text(text.replace(f"content/{newest.name}/", f"content/{new.name}/"), encoding="utf-8")
    return newest, new


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    source, target = create(ROOT, sys.argv[1])
    print(f"{target.relative_to(ROOT)} is a copy of {source.name}. Change only this folder.")
