"""Exercise SDK release notes against an isolated Git history."""

from pathlib import Path
import subprocess
import tempfile
import unittest

from sdk_release_notes import release_notes


class SdkReleaseNotesTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.git("init", "-q")
        self.git("config", "user.email", "sdk-tests@example.invalid")
        self.git("config", "user.name", "SDK tests")
        self.write("Cargo.toml", '''
[workspace]
members = ["editor", "engine/*"]
exclude = ["engine/excluded"]
[workspace.package]
version = "1.2.3"
[workspace.dependencies]
external-package = "1.0"
''')
        self.write("editor/Cargo.toml", '[package]\nname = "rve-editor"\nversion = "2.0.0"\n')
        self.write("engine/render/Cargo.toml",
                   '[package]\nname = "engine-render"\nversion.workspace = true\n')
        self.write("engine/excluded/Cargo.toml",
                   '[package]\nname = "excluded"\nversion = "8.0.0"\n')
        self.first = self.commit("Start engine")

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, text=True).strip()

    def write(self, relative, text):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def commit(self, subject):
        self.git("add", ".")
        self.git("commit", "-q", "--allow-empty", "-m", subject)
        return self.git("rev-parse", "HEAD")

    def test_first_release_uses_local_package_versions(self):
        title, body = release_notes(self.root, "Liis17/RVE", self.first)
        self.assertEqual(title, f"RVE SDK v2.0.0 ({self.first[:12]})")
        self.assertIn("Windows x64 and macOS Apple Silicon", body)
        self.assertIn("Start engine", body)
        self.assertIn("First SDK release", body)
        self.assertIn("| `engine-render` | `1.2.3` |", body)
        self.assertIn("| `rve-editor` | `2.0.0` |", body)
        self.assertNotIn("excluded", body)
        self.assertNotIn("external-package", body)

    def test_rerun_uses_previous_sdk_tag_not_current_or_unrelated_tag(self):
        self.git("tag", f"sdk-{self.first}")
        middle = self.commit("Fix UI for [Scene] <details> @example")
        self.git("tag", "unrelated", middle)
        final = self.commit("Build updater")
        self.git("tag", f"sdk-{final}")
        title, body = release_notes(self.root, "Liis17/RVE", final)
        self.assertTrue(title.endswith(f"({final[:12]})"))
        self.assertIn(f"/compare/sdk-{self.first}...{final}", body)
        self.assertIn(r"Fix UI for \[Scene\] &lt;details&gt; &#64;example", body)
        self.assertIn("Build updater", body)
        self.assertNotIn("Start engine", body)

    def test_rejects_a_checkout_that_does_not_match_the_release(self):
        self.commit("An unreleased change")
        with self.assertRaisesRegex(ValueError, "checked-out release commit"):
            release_notes(self.root, "Liis17/RVE", self.first)


if __name__ == "__main__":
    unittest.main()
