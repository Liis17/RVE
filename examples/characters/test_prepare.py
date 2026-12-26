"""Run with python -B examples/characters/test_prepare.py from the repository root."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from prepare import prepare


class PreparationTests(unittest.TestCase):
    def test_repeat_and_protect_edits(self):
        with TemporaryDirectory() as directory:
            project = Path(directory) / "My project"
            prepare(project)
            mika = project / "Assets/Characters/Mika"
            self.assertTrue((mika / "Mika.fbx").is_file())
            self.assertEqual(len(list((mika / "motions").glob("*.fbx"))), 29)
            self.assertTrue((project / "Assets/scenes/main.rvenav").is_file())
            scene = project / "Assets/scenes/main.rvescene"
            original = scene.stat().st_mtime_ns
            prepare(project)
            self.assertEqual(scene.stat().st_mtime_ns, original)
            scene.write_bytes(b"local edits")
            with self.assertRaisesRegex(SystemExit, "main.rvescene"):
                prepare(project)
            self.assertEqual(scene.read_bytes(), b"local edits")

    def test_unrelated_directory_is_untouched(self):
        with TemporaryDirectory() as directory:
            project = Path(directory)
            local = project / "notes.txt"
            local.write_bytes(b"keep")
            with self.assertRaisesRegex(SystemExit, "not empty"):
                prepare(project)
            self.assertEqual(list(project.iterdir()), [local])
            self.assertEqual(local.read_bytes(), b"keep")


if __name__ == "__main__":
    unittest.main()
