import json
import tempfile
import unittest
from pathlib import Path

from build_docs_versions import BASE, folder, join, releases


class DocsVersionsTest(unittest.TestCase):
    def test_releases_start_at_the_first_version_and_sort_by_number(self):
        tags = ["v0.1.9", "v0.1.22", "v0.1.23", "v0.1.100", "v0.2.0", "v0.2.0-rc.1", "v01.0.0", "docs"]
        self.assertEqual(releases(tags), ["0.2.0", "0.1.100", "0.1.23"])

    def test_join(self):
        with tempfile.TemporaryDirectory() as work:
            out = Path(work)
            for version, pages in {"0.2.0": ["", "docs/new/"], "0.1.23": ["", "docs/users/"]}.items():
                for page in [*pages, "_not-found/"]:
                    file = out / folder(version) / page / "index.html"
                    file.parent.mkdir(parents=True, exist_ok=True)
                    file.write_text(f"<head></head><body>{version}</body>")
                (out / folder(version) / "sitemap.xml").write_text(version)
            join(out, ["0.2.0", "0.1.23"])

            def text(path):
                return (out / path).read_text()

            # An old address opens the newest release that has the page.
            for page, version in {"": "0.2.0", "docs/new/": "0.2.0", "docs/users/": "0.1.23"}.items():
                self.assertIn(f'location.replace("{BASE}/{folder(version)}/{page}"', text(page + "index.html"))
            self.assertFalse((out / "_not-found").exists())
            self.assertEqual(text("sitemap.xml"), "0.2.0")
            self.assertEqual(
                json.loads(text("versions.json")),
                [
                    {"version": "0.2.0", "folder": "v0-2-0", "pages": ["", "docs/new/"]},
                    {"version": "0.1.23", "folder": "v0-1-23", "pages": ["", "docs/users/"]},
                ],
            )
            # Every page gets the list. Search engines get only the latest release.
            old, new = text("v0-1-23/docs/users/index.html"), text("v0-2-0/index.html")
            self.assertIn('data-version="0.1.23"', old)
            self.assertIn("noindex", old)
            self.assertIn('data-version="0.2.0"', new)
            self.assertNotIn("noindex", new)


if __name__ == "__main__":
    unittest.main()
