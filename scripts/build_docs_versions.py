#!/usr/bin/env python3
"""Build the documentation of every release since 0.1.23 as one GitHub Pages site.

  /v0-1-23/docs/...   the docs of that release, built from its tag, with a version list on top
  /docs/...           each address from before versions: opens the newest release with that page

Usage: build_docs_versions.py OUTPUT   (OUTPUT must be missing or empty)
"""

import html
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SWITCH = ROOT / "apps" / "docs" / "scripts" / "version-switch.js"
BASE = os.environ.get("NEXT_PUBLIC_BASE_PATH", "/cairn-memory")
FIRST = (0, 1, 23)
STABLE = re.compile(r"v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)")


# Room for the version list, there before the script runs. On a wide screen the list stays on top, and
# Fumadocs moves its own sticky parts down by --fd-banner-height. Its home page header doesn't, so it moves here.
SPACE = (
    "<style>body{padding-top:2.75rem}"
    "@media(min-width:48rem){:root{--fd-banner-height:2.75rem}#nd-nav{top:2.75rem}}</style>"
)


def folder(version):
    # Next.js takes a last part with a dot for a file and leaves out the closing slash.
    return "v" + version.replace(".", "-")


def releases(tags):
    """The versions to publish, newest first."""
    found = [tuple(map(int, m.groups())) for m in map(STABLE.fullmatch, tags) if m]
    return [".".join(map(str, v)) for v in sorted(found, reverse=True) if v >= FIRST]


def build(version, out):
    """Build and check one release with the code and the checks in its own tag."""
    with tempfile.TemporaryDirectory(prefix="cairn-docs-") as work:
        archive = Path(work, "source.tar")
        subprocess.run(["git", "-C", ROOT, "archive", "-o", archive, f"refs/tags/v{version}"], check=True)
        subprocess.run(["tar", "-xf", archive, "-C", work], check=True)
        app = Path(work, "apps", "docs")
        env = {**os.environ, "NEXT_PUBLIC_BASE_PATH": f"{BASE}/{folder(version)}"}
        for command in (["ci"], ["run", "build"], ["run", "check:export"]):
            subprocess.run(["npm", *command], cwd=app, env=env, check=True)
        shutil.copytree(app / "out", out / folder(version))


def routes(site):
    """The page addresses in one release: "" for the home page, else "docs/users/"."""
    found = (page.parent.relative_to(site).as_posix() for page in site.rglob("index.html"))
    return sorted("" if r == "." else r + "/" for r in found if not r.startswith(("404", "_not-found")))


def add_switch(site, version, latest):
    head = (
        SPACE + f'<script src="{BASE}/version-switch.js" data-version="{version}" data-folder="{folder(version)}" defer></script>'
    )
    if version != latest:
        head += '<meta name="robots" content="noindex">'
    for page in site.rglob("*.html"):
        text = page.read_text(encoding="utf-8")
        page.write_text(text.replace("</head>", head + "</head>", 1), encoding="utf-8")


def redirect(page, target):
    # GitHub Pages has no redirect rules. The script keeps the #section; the meta tag works without it.
    link = html.escape(target)
    page.parent.mkdir(parents=True, exist_ok=True)
    page.write_text(
        '<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Cairn Memory</title>'
        f'<link rel="canonical" href="{link}"><meta http-equiv="refresh" content="1;url={link}">'
        f"<script>location.replace({json.dumps(target)}+location.search+location.hash)</script></head>"
        f'<body><p>This page is now at <a href="{link}">{link}</a>.</p></body></html>\n',
        encoding="utf-8",
    )


def join(out, versions):
    """Add the version list and the old addresses around the built releases."""
    latest = versions[0]
    pages = {version: routes(out / folder(version)) for version in versions}
    for version in versions:
        add_switch(out / folder(version), version, latest)
    for version in reversed(versions):  # the newest release that has a page is written last
        for route in pages[version]:
            redirect(out / route / "index.html", f"{BASE}/{folder(version)}/{route}")
    # Files that had an address of their own, besides the pages.
    for name in ("404.html", "sitemap.xml", "cairn-logo.svg", "examples"):
        source = out / folder(latest) / name
        if source.is_dir():
            shutil.copytree(source, out / name)
        elif source.is_file():
            shutil.copy(source, out / name)
    shutil.copy(SWITCH, out / SWITCH.name)
    listed = [{"version": version, "folder": folder(version), "pages": pages[version]} for version in versions]
    (out / "versions.json").write_text(json.dumps(listed), encoding="utf-8")


def main():
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    out = Path(sys.argv[1]).resolve()
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        raise SystemExit(f"{out} is not empty")
    # Tags that the checked-out commit contains, so a stray tag is never published.
    tags = subprocess.run(
        ["git", "-C", ROOT, "tag", "--merged", "HEAD"], check=True, capture_output=True, text=True
    ).stdout.split()
    versions = releases(tags)
    if not versions:
        raise SystemExit("No release tag since 0.1.23 in this checkout. Fetch the tags first.")
    for version in versions:
        build(version, out)
    join(out, versions)
    size = sum(path.stat().st_size for path in out.rglob("*") if path.is_file())
    print(f"Built {', '.join(versions)}: {size // 1_000_000} MB of the 1 GB that GitHub Pages allows.")


if __name__ == "__main__":
    main()
