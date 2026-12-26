#!/usr/bin/env python3
"""Runs new_docs_version.py and the version checks of validate_phase0.py against a small temp tree."""

import json
import tempfile
import unittest
from pathlib import Path

from new_docs_version import create
from validate_phase0 import validate_markdown, validate_versions


def page(name, body=""):
    return f'---\nid: {name}\ntitle: "{name}"\nstatus: draft\n---\n\n# {name}\n\n{body}\n'


class DocsVersions(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.content = self.root / "apps/docs/content"
        (self.root / "docs").mkdir()
        (self.root / "README.md").write_text("# Cairn\n")
        (self.root / "docs/README.md").write_text("[Docs](../apps/docs/content/v0.1.2/index.mdx)\n")
        (self.root / "opencode.jsonc").write_text('["apps/docs/content/v0.1.2/index.mdx"]\n')
        self.cargo("0.1.2")
        self.version("v0.1.2")
        self.version("v0.2.0", draft=True)

    def cargo(self, version):
        (self.root / "Cargo.toml").write_text(f'[workspace.package]\nversion = "{version}"\n')

    def version(self, name, **settings):
        folder = self.content / name
        folder.mkdir(parents=True)
        (folder / "version.json").write_text(json.dumps(settings))
        (folder / "meta.json").write_text("{}")
        (folder / "index.mdx").write_text(page("Home", "[Use](use.md)"))
        (folder / "use.md").write_text(page("Use"))

    def errors(self):
        return validate_versions(self.root) + validate_markdown(self.root)

    def test_a_new_version_is_a_copy_of_the_newest_release(self):
        create(self.root, "0.1.3")
        self.cargo("0.1.3")
        self.assertEqual(self.errors(), [])
        self.assertNotIn("draft", (self.content / "v0.1.3/version.json").read_text())
        self.assertIn("v0.1.3", (self.root / "docs/README.md").read_text())
        (self.content / "v0.1.3/use.md").write_text(page("Changed"))
        self.assertIn("# Use", (self.content / "v0.1.2/use.md").read_text())
        with self.assertRaises(SystemExit):
            create(self.root, "0.1.3")

    def test_a_link_into_another_version_fails(self):
        for link in (
            "../v0.2.0/use.md",
            "https://cunilab.github.io/cairn-memory/v0-2-0/docs/use/",
            "https://github.com/cunilab/cairn-memory/blob/main/apps/docs/content/v0.2.0/use.md",
        ):
            (self.content / "v0.1.2/use.md").write_text(page("Use", f"[Other]({link})"))
            self.assertEqual(self.errors(), [f"apps/docs/content/v0.1.2/use.md: link into another version {link}"])

    def test_every_version_is_complete(self):
        self.cargo("0.1.3")
        (self.content / "loose.md").write_text(page("Loose"))
        (self.content / "v0.1.2/version.json").rename(self.root / "version.json")
        found = "\n".join(validate_versions(self.root))
        self.assertIn("loose.md: docs belong in a version folder", found)
        self.assertIn("v0.1.2: missing version.json", found)
        self.assertIn("No docs for 0.1.3. Run: python3 scripts/new_docs_version.py 0.1.3", found)

    def test_a_release_cannot_have_draft_docs(self):
        self.cargo("0.2.0")
        self.assertIn('take "draft" out of version.json', "\n".join(self.errors()))


if __name__ == "__main__":
    unittest.main()
