import json
import tempfile
import unittest
from pathlib import Path

from build_docs_versions import BASE, draft, folder, join, releases


class DocsVersionsTest(unittest.TestCase):
    def test_releases_split_at_the_first_docs_site_and_sort_by_number(self):
        tags = ["v0.1.9", "v0.1.11", "v0.1.100", "v0.2.0", "v0.2.0-rc.1", "v01.0.0", "docs", "v0.1.10"]
        self.assertEqual(releases(tags), (["0.2.0", "0.1.100", "0.1.11"], ["0.1.10", "0.1.9"]))

    def test_a_draft_ends_with_its_release(self):
        self.assertEqual(draft(["0.1.23"]), "0.2.0")
        self.assertIsNone(draft(["0.2.0", "0.1.23"]))

    def test_join(self):
        with tempfile.TemporaryDirectory() as work:
            out = Path(work)
            pages = {"0.2.0": ["", "docs/start/"], "0.1.24": ["", "docs/new/"], "0.1.23": ["", "docs/users/"]}
            for version, routes in pages.items():
                for page in [*routes, "_not-found/"]:
                    file = out / folder(version) / page / "index.html"
                    file.parent.mkdir(parents=True, exist_ok=True)
                    file.write_text(f"<head></head><body>{version}</body>")
                (out / folder(version) / "sitemap.xml").write_text(version)
            join(out, ["0.1.24", "0.1.23"], planned="0.2.0", older=["0.1.10"])

            def text(path):
                return (out / path).read_text()

            # An old address opens the newest release that has the page, and never the draft.
            for page, version in {"": "0.1.24", "docs/new/": "0.1.24", "docs/users/": "0.1.23"}.items():
                self.assertIn(f'location.replace("{BASE}/{folder(version)}/{page}"', text(page + "index.html"))
            self.assertFalse((out / "docs" / "start").exists())
            self.assertFalse((out / "_not-found").exists())
            self.assertEqual(text("sitemap.xml"), "0.1.24")
            self.assertIn("/tree/v0.1.10/docs", text("older/index.html"))
            listed = json.loads(text("versions.json"))
            self.assertEqual((listed["latest"], listed["older"]), ("0.1.24", True))
            self.assertEqual(
                listed["versions"],
                [
                    {"version": version, "folder": folder(version), "draft": version == "0.2.0", "pages": routes}
                    for version, routes in pages.items()
                ],
            )
            # Every page gets the list. Search engines get only the newest release.
            for path, hidden in {"v0-2-0/": True, "v0-1-24/": False, "v0-1-23/docs/users/": True}.items():
                page = text(path + "index.html")
                self.assertIn(f'data-folder="{path.split("/")[0]}"', page)
                self.assertEqual("noindex" in page, hidden)


if __name__ == "__main__":
    unittest.main()
