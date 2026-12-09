from pathlib import Path
import tempfile
import subprocess
import sys
import unittest
import zipfile

from package_sdk_release import package_sdk, smoke_test
from select_sdk_release import needs_sdk_release
from test_affected_packages import ROOT, package


class SDKReleaseSelectionTests(unittest.TestCase):
    def setUp(self):
        packages = [
            package("core"),
            package("render", ["core"]),
            package("rve-editor", ["render"], directory="editor"),
            package("rve-player", ["core"]),
            package("rve-build", directory="tools/rve-build"),
            package("rve-sdk"),
            package("sandbox", ["render"]),
            package("rvepak", directory="tools/rvepak"),
        ]
        self.metadata = {
            "workspace_root": str(ROOT), "packages": packages,
            "workspace_members": [entry["id"] for entry in packages],
        }

    def test_distribution_and_transitive_dependency_changes_release(self):
        for path in [
            "editor/src/app.rs", "editor/templates/new_project/Assets/models/cube.fbx",
            "engine/core/src/lib.rs", "engine/render/Cargo.toml",
            "engine/rve-player/src/main.rs", "engine/rve-sdk/src/lib.rs",
            "tools/rve-build/src/sdk.rs",
        ]:
            with self.subTest(path=path):
                self.assertTrue(needs_sdk_release(self.metadata, [path]))

    def test_unrelated_changes_skip_release(self):
        for paths in [
            [], ["README.md"], ["editor/README.md"], ["AGENTS.md"],
            ["Obsidian/RVEVault/Architecture.md"],
            ["examples/demo-game/Assets/scenes/demo.rvescene"],
            ["engine/sandbox/src/main.rs"], ["tools/rvepak/src/main.rs"],
            [".github/scripts/test_sdk_release.py"],
            ["tools/unrelated.py"], [".gitignore"],
        ]:
            with self.subTest(paths=paths):
                self.assertFalse(needs_sdk_release(self.metadata, paths))

    def test_shared_build_and_release_inputs_release(self):
        for path in [
            "Cargo.toml", "Cargo.lock", ".cargo/config.toml", "rust-toolchain.toml",
            ".github/workflows/ci.yml", ".github/scripts/select_sdk_release.py",
            ".github/scripts/affected_packages.py", ".github/scripts/package_sdk_release.py",
        ]:
            with self.subTest(path=path):
                self.assertTrue(needs_sdk_release(self.metadata, [path]))

    def test_unavailable_base_and_mixed_changes_release(self):
        self.assertTrue(needs_sdk_release(self.metadata, None))
        self.assertTrue(needs_sdk_release(self.metadata, ["README.md", "editor/src/app.rs"]))
        self.assertTrue(needs_sdk_release(self.metadata, ["engine/deleted/src/lib.rs"]))


class SDKArchiveTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.sdk = self.root / "sdk"
        self.archive = self.root / "sdk-verified.zip"
        for relative in [
            "rve-editor.exe", "rve-build.exe", "rve-player.exe", "rve-player-dev.exe", "rve-crash-monitor.exe",
            "rve-sdk.toml", "rve-sdk/Cargo.toml", "rve-sdk/src/lib.rs",
            "toolchain/bin/cargo.exe", "toolchain/bin/rustc.exe",
            "toolchain/lib/rustlib/x86_64-pc-windows-gnu/bin/rust-lld.exe",
            "toolchain/lib/rustlib/x86_64-pc-windows-gnu/lib/self-contained/crt2.o",
        ]:
            target = self.sdk / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(relative.encode())

    def test_archive_preserves_layout_toolchain_and_contents(self):
        package_sdk(self.sdk, self.archive)
        with zipfile.ZipFile(self.archive) as archive:
            self.assertIsNone(archive.testzip())
            self.assertEqual(
                set(archive.namelist()),
                {"sdk-verified/" + path.relative_to(self.sdk).as_posix()
                 for path in self.sdk.rglob("*") if path.is_file()},
            )
            self.assertEqual(archive.read("sdk-verified/rve-editor.exe"), b"rve-editor.exe")

    def test_incomplete_sdk_is_not_archived(self):
        (self.sdk / "toolchain/bin/rustc.exe").unlink()
        with self.assertRaisesRegex(RuntimeError, "rustc.exe"):
            package_sdk(self.sdk, self.archive)
        self.assertFalse(self.archive.exists())

    def test_existing_archive_is_not_overwritten(self):
        self.archive.write_bytes(b"existing")
        with self.assertRaises(FileExistsError):
            package_sdk(self.sdk, self.archive)
        self.assertEqual(self.archive.read_bytes(), b"existing")


@unittest.skipUnless(sys.platform == "darwin", "requires macOS ditto")
class MacOSSDKArchiveTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.sdk = self.root / "sdk"
        self.binary_dir = self.sdk / "RVE Editor.app/Contents/MacOS"
        self.archive = self.root / "rve-macos.zip"
        for relative in [
            "rve-editor", "rve-build", "rve-player", "rve-player-dev", "rve-crash-monitor",
            "rve-sdk.toml", "rve-sdk/Cargo.toml", "rve-sdk/src/lib.rs",
            "toolchain/bin/cargo", "toolchain/bin/rustc",
        ]:
            target = self.binary_dir / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(relative)
            target.chmod(0o755)
        (self.binary_dir / "toolchain/bin/rustdoc").symlink_to("rustc")
        resources = self.sdk / "RVE Editor.app/Contents/Resources/Engine"
        resources.mkdir(parents=True)
        (resources / "libMoltenVK.dylib").write_bytes(b"vulkan")

    def test_app_archive_preserves_executables_symlinks_and_resources(self):
        package_sdk(self.sdk, self.archive, "darwin")
        extracted = self.root / "extracted"
        subprocess.run(["/usr/bin/ditto", "-x", "-k", str(self.archive), str(extracted)], check=True)
        app = extracted / "RVE Editor.app/Contents"
        binary = app / "MacOS/rve-editor"
        self.assertEqual(binary.read_text(), "rve-editor")
        self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
        link = app / "MacOS/toolchain/bin/rustdoc"
        self.assertTrue(link.is_symlink())
        self.assertEqual(link.read_text(), "toolchain/bin/rustc")
        self.assertEqual((app / "Resources/Engine/libMoltenVK.dylib").read_bytes(), b"vulkan")

    def test_incomplete_app_is_not_archived(self):
        (self.binary_dir / "toolchain/bin/rustc").unlink()
        with self.assertRaisesRegex(RuntimeError, "rustc"):
            package_sdk(self.sdk, self.archive, "darwin")
        self.assertFalse(self.archive.exists())

    def test_existing_archive_is_not_overwritten(self):
        self.archive.write_bytes(b"existing")
        with self.assertRaises(FileExistsError):
            package_sdk(self.sdk, self.archive, "darwin")
        self.assertEqual(self.archive.read_bytes(), b"existing")

    def test_smoke_test_runs_extracted_builder_with_system_only_path(self):
        # Stand-in builder checks the invocation contract without compiling or opening a window.
        (self.binary_dir / "rve-build").write_text("""#!/bin/sh
set -eu
test "$PATH" = /usr/bin:/bin:/usr/sbin:/sbin
test -d "$2"
case "$1" in
  scripts) touch "$2/scripts-checked" ;;
  build)
    test -f "$2/scripts-checked"
    test "$3" = --output
    mkdir -p "$4/New Project.app/Contents/MacOS"
    touch "$4/New Project.app/Contents/MacOS/New Project"
    ;;
  *) exit 1 ;;
esac
""")
        template = self.root / "template"
        template.mkdir()
        package_sdk(self.sdk, self.archive, "darwin")
        smoke_test(self.archive, template, "darwin")


if __name__ == "__main__":
    unittest.main()
