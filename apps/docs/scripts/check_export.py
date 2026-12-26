#!/usr/bin/env python3
"""Check the static Pages routes, fragments, assets, sitemap and ZBSearch records of every docs version."""

import json
import os
import re
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urljoin, urlsplit
from xml.etree import ElementTree

APP = Path(__file__).resolve().parents[1]
OUT = APP / "out"
BASE = os.environ.get("NEXT_PUBLIC_BASE_PATH", "/cairn-memory")
ORIGIN = os.environ.get("NEXT_PUBLIC_SITE_ORIGIN", "https://cunilab.github.io")
SITE = ORIGIN + BASE


class Page(HTMLParser):
    def __init__(self, path):
        super().__init__()
        self.ids = set()
        self.links = set()
        self.version_links = set()
        self.in_version_bar = False
        self.feed(path.read_text(encoding="utf-8"))

    def handle_starttag(self, tag, attrs):
        if tag == "nav":
            self.in_version_bar = dict(attrs).get("class") == "version-bar"
        for attr, value in attrs:
            if attr == "id" and value:
                self.ids.add(value)
            if attr in {"href", "src", "poster", "xlink:href"} and value:
                self.links.add(value)
                if self.in_version_bar:
                    self.version_links.add(value)
            if attr == "srcset" and value and not value.startswith("data:"):
                self.links.update(part.strip().split()[0] for part in value.split(",") if part.strip())

    handle_startendtag = handle_starttag

    def handle_endtag(self, tag):
        if tag == "nav":
            self.in_version_bar = False


def route(path):
    if path.name == "index.html":
        return "/" + "/".join(path.parts[:-1]) + "/" if len(path.parts) > 1 else "/"
    return "/" + path.as_posix()


def expected_routes(content, folder):
    urls = set()
    for article in content.rglob("*"):
        if article.suffix not in {".md", ".mdx"}:
            continue
        path = article.relative_to(content).with_suffix("")
        segments = path.parts[:-1] if path.name == "index" else path.parts
        urls.add(f"/{folder}/docs/" + "/".join(segments) + "/" if segments else f"/{folder}/")
    return urls


def main():
    pages = {route(path.relative_to(OUT)): Page(path) for path in OUT.rglob("*.html")}
    errors = set()

    def check(href, source):
        target = urlsplit(urljoin(SITE + source, href))
        if target.scheme not in {"http", "https"} or target.netloc != urlsplit(ORIGIN).netloc:
            return
        if not target.path.startswith(BASE + "/"):
            errors.add(f"{source}: outside Pages base path: {href}")
            return
        path = unquote(target.path[len(BASE):])
        page = pages.get(path) or pages.get(path + "/")
        if page:
            if target.fragment and unquote(target.fragment) not in page.ids:
                errors.add(f"{source}: missing fragment: {href}")
        elif not (OUT / path.lstrip("/")).is_file():
            errors.add(f"{source}: missing route or asset: {href}")

    folders = {path.name.replace(".", "-"): path for path in (APP / "content").iterdir()}
    routes = {folder: expected_routes(content, folder) for folder, content in folders.items()}
    expected = set().union(*routes.values())
    articles = {path for path in pages if path.split("/")[1] in folders}
    if not expected or expected != articles:
        errors.add(f"Exported article routes differ from content: {sorted(expected ^ articles)}")

    for path, page in pages.items():
        own = path.split("/")[1]
        for link in page.links:
            check(link, path)
            # The version list on top is the only way from one version to another.
            other = re.match(rf"{BASE}/(v\d+-\d+-\d+)/docs/", link)
            if own in folders and other and other[1] != own and link not in page.version_links:
                errors.add(f"{path}: link into another version: {link}")

    for css in OUT.rglob("*.css"):
        path = "/" + css.relative_to(OUT).as_posix()
        for asset in re.findall(r"""url\(\s*['"]?([^'")]+)""", css.read_text(encoding="utf-8")):
            check(asset.strip(), path)

    sitemap = ElementTree.parse(OUT / "sitemap.xml")
    locations = {element.text for element in sitemap.findall(".//{*}loc")}
    # The address without a version opens the latest release, and only that one is in the sitemap.
    latest = re.search(rf"url={BASE}/([^/]+)/", (OUT / "index.html").read_text(encoding="utf-8"))[1]
    if locations != {SITE + path for path in routes[latest]}:
        errors.add(f"Sitemap URLs differ from the article routes of {latest}")

    # Every page of the latest release also opens at its address without a version.
    for path in routes[latest]:
        old = path[len(latest) + 1:]
        if old not in pages or BASE + path not in pages[old].links:
            errors.add(f"{old}: must open {path}")

    count = 0
    for folder, own in routes.items():
        index = json.loads((OUT / folder / "search-index.json").read_text(encoding="utf-8"))
        # These are ZBSearch's serialized records. Next Link adds the base path in the dialog.
        records = list(index["docs"]["docs"].values())
        count += len(records)
        indexed = {record["url"].rstrip("/") + "/" for record in records if record["type"] == "page"}
        if not records or indexed != own:
            errors.add(f"{folder}: the search index must include a page result for every article of this version only")
        for record in records:
            url = record["url"]
            if not url.startswith("/") or url.startswith("//"):
                errors.add(f"Search result must be a site route: {url}")
                continue
            check(BASE + url, f"/{folder}/search-index.json")

    if errors:
        raise SystemExit("\n".join(sorted(errors)))
    print(
        f"Checked {len(articles)} articles in {len(folders)} versions, internal links and assets, sitemap, "
        f"and {count} search records. {latest} is the latest."
    )


if __name__ == "__main__":
    main()
