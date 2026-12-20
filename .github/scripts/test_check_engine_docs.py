import tempfile
import unittest
from pathlib import Path

from check_engine_docs import check

ROOT = Path(__file__).resolve().parents[2]


class EngineDocsCheckTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name) / "engine-docs"
        self.write("README.md", "# Docs\n\n[Lua](lua/README.md)\n")
        self.write("lua/README.md", "# Lua\n\n[Math](math.md)\n")
        self.write("lua/math.md", "# Math\n\n## Vector `lerp`\n\n[Docs](../README.md)\n")

    def write(self, relative, text):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def test_valid_tree_has_no_problems(self):
        self.write("lua/README.md", "# Lua\n\n[Math](math.md) [lerp](math.md#vector-lerp)\n")
        self.assertEqual(check(self.root), [])

    def test_broken_links_anchors_and_escapes_are_reported(self):
        self.write("lua/README.md", "# Lua\n\n[Math](math.md) [Gone](gone.md) "
                                     "[Bad](math.md#missing) [Out](../../AGENTS.md)\n")
        errors = check(self.root)
        self.assertIn("lua/README.md: broken link: gone.md", errors)
        self.assertIn("lua/README.md: missing anchor: math.md#missing", errors)
        self.assertIn("lua/README.md: link leaves engine-docs: ../../AGENTS.md", errors)

    def test_pages_and_folders_must_be_indexed(self):
        self.write("lua/extra.md", "# Extra\n")
        self.write("rust/README.md", "# Rust\n")
        self.write("audio/page.md", "# Page\n")
        errors = check(self.root)
        self.assertIn("lua/extra.md: not listed in lua/README.md", errors)
        self.assertIn("rust/README.md: not listed in README.md", errors)
        self.assertIn("audio/page.md: missing audio/README.md", errors)

    def test_private_paths_are_rejected_outside_code_blocks(self):
        self.write("lua/math.md", "# Math\n\nSee engine/engine-script/src/lite.rs.\n\n"
                                  "```text\nC:\\Users\\example\n```\n")
        errors = check(self.root)
        self.assertEqual(
            errors, ["lua/math.md: private path or source reference 'engine/engine-'"])

    def test_non_utf8_page_is_reported(self):
        (self.root / "lua/math.md").write_bytes(b"# Math \x97 vectors\n")
        self.assertEqual(check(self.root),
                         ["lua/math.md: not UTF-8 (invalid start byte at byte 7)"])

    def test_external_links_and_code_blocks_are_ignored(self):
        self.write("lua/math.md", "# Math\n\n[Site](https://example.com)\n\n"
                                  "```lua\nlocal t = {}\nt[1](x)\n```\n")
        self.assertEqual(check(self.root), [])

    def test_repository_engine_docs_are_valid(self):
        self.assertEqual(check(ROOT / "engine-docs"), [])


if __name__ == "__main__":
    unittest.main()
