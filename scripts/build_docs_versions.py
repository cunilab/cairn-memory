#!/usr/bin/env python3
"""Build the documentation of every release since 0.1.11 as one GitHub Pages site.

  /v0-1-23/docs/...   the docs of that release, built from its tag, with a version list on top
  /v0-2-0/docs/...    a draft for a planned release, built from apps/docs/draft-0.2.0 in this checkout
  /docs/...           each address from before versions: opens the newest release with that page
  /older/             links to the files of the releases that had no docs site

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
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SWITCH = ROOT / "apps" / "docs" / "scripts" / "version-switch.js"
REPOSITORY = "https://github.com/cunilab/cairn-memory"
BASE = os.environ.get("NEXT_PUBLIC_BASE_PATH", "/cairn-memory")
FIRST = (0, 1, 11)  # the first release with apps/docs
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
    """The versions with a docs site and the older ones without, both newest first."""
    found = sorted((tuple(map(int, m.groups())) for m in map(STABLE.fullmatch, tags) if m), reverse=True)
    names = [(v >= FIRST, ".".join(map(str, v))) for v in found]
    return [name for site, name in names if site], [name for site, name in names if not site]


def draft(versions):
    """The planned version with a draft folder, until it is released."""
    names = [path.name.removeprefix("draft-") for path in (ROOT / "apps" / "docs").glob("draft-*")]
    return next((name for name in names if name not in versions), None)


def build(version, out, ref, content=""):
    """Build and check one version with the code and the checks in its own commit."""
    with tempfile.TemporaryDirectory(prefix="cairn-docs-") as work:
        archive = Path(work, "source.tar")
        subprocess.run(["git", "-C", ROOT, "archive", "-o", archive, ref], check=True)
        subprocess.run(["tar", "-xf", archive, "-C", work], check=True)
        app = Path(work, "apps", "docs")
        env = {**os.environ, "NEXT_PUBLIC_BASE_PATH": f"{BASE}/{folder(version)}", "CAIRN_DOCS_CONTENT": content}
        for command in (["ci"], ["run", "build"], ["run", "check:export"]):
            done = subprocess.run(["npm", *command], cwd=app, env=env, capture_output=True, text=True)
            if done.returncode:
                raise SystemExit(f"{version}: npm {' '.join(command)} failed\n{done.stdout}\n{done.stderr}")
        shutil.copytree(app / "out", out / folder(version))
        print(f"{version}: {done.stdout.strip().splitlines()[-1]}", flush=True)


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


def older_page(versions):
    items = "".join(f'<li><a href="{REPOSITORY}/tree/v{v}/docs">Cairn {v}</a></li>' for v in versions)
    return (
        '<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Older releases | Cairn Memory</title>'
        '<meta name="viewport" content="width=device-width"><meta name="robots" content="noindex">'
        "<style>:root{color-scheme:light dark}body{max-width:40rem;margin:3rem auto;padding:0 1rem;"
        "font:1rem/1.7 system-ui,sans-serif}</style></head><body><h1>Older releases</h1>"
        f"<p>Releases before {'.'.join(map(str, FIRST))} had no docs site. Their docs are files on GitHub:</p>"
        f'<ul>{items}</ul><p><a href="{BASE}/">Read the newest docs</a></p></body></html>\n'
    )


def join(out, versions, planned=None, older=()):
    """Add the version list and the old addresses around the built versions."""
    latest = versions[0]
    built = ([planned] if planned else []) + versions
    pages = {version: routes(out / folder(version)) for version in built}
    for version in built:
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
    if older:
        (out / "older").mkdir()
        (out / "older" / "index.html").write_text(older_page(older), encoding="utf-8")
    shutil.copy(SWITCH, out / SWITCH.name)
    listed = [
        {"version": version, "folder": folder(version), "draft": version == planned, "pages": pages[version]}
        for version in built
    ]
    (out / "versions.json").write_text(
        json.dumps({"latest": latest, "older": bool(older), "versions": listed}), encoding="utf-8"
    )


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
    versions, older = releases(tags)
    if not versions:
        raise SystemExit("No release tag with a docs site in this checkout. Fetch the tags first.")
    planned = draft(versions)
    jobs = [(version, out, f"refs/tags/v{version}") for version in versions]
    if planned:
        jobs.append((planned, out, "HEAD", f"draft-{planned}"))
    with ThreadPoolExecutor(max_workers=4) as pool:
        for job in [pool.submit(build, *args) for args in jobs]:
            job.result()
    join(out, versions, planned, older)
    size = sum(path.stat().st_size for path in out.rglob("*") if path.is_file())
    print(f"{len(jobs)} versions: {size // 1_000_000} MB of the 1 GB that GitHub Pages allows.")


if __name__ == "__main__":
    main()
