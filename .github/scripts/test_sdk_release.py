from pathlib import Path
import plistlib
import shutil
import tempfile
import subprocess
import sys
import unittest
from unittest.mock import patch
import zipfile

from package_sdk_release import package_sdk, probe_player, smoke_test, stage_steam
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
            "engine-docs/README.md", "engine-docs/scripting/lua/README.md",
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
            "rve-editor.exe", "rve-build.exe", "rve-player.exe", "rve-player-dev.exe", "rve-server.exe", "rve-player-debug.exe", "rve-server-debug.exe", "rve-crash-monitor.exe", "steam_api64.dll",
            "rve-sdk.toml", "rve-sdk/Cargo.toml", "rve-sdk/src/lib.rs", "docs/README.md",
            "toolchain/bin/cargo.exe", "toolchain/bin/rustc.exe",
            "toolchain/lib/rustlib/x86_64-pc-windows-gnu/bin/rust-lld.exe",
            "toolchain/lib/rustlib/x86_64-pc-windows-gnu/lib/self-contained/crt2.o",
        ]:
            target = self.sdk / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(relative.encode())

    def test_missing_steam_library_and_invalid_download_block_publication(self):
        import io
        library = self.sdk / "steam_api64.dll"
        library.unlink()
        with self.assertRaisesRegex(RuntimeError, "steam_api64"):
            package_sdk(self.sdk, self.archive)
        with patch("package_sdk_release.urllib.request.urlopen", return_value=io.BytesIO(b"bad")):
            with self.assertRaisesRegex(RuntimeError, "checksum"):
                stage_steam(self.sdk, "win32")
        self.assertFalse(library.exists())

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

    def test_missing_documentation_prevents_sdk_publication(self):
        (self.sdk / "docs/README.md").unlink()
        with self.assertRaisesRegex(RuntimeError, "docs/README.md"):
            package_sdk(self.sdk, self.archive)
        self.assertFalse(self.archive.exists())

    def test_missing_debug_template_prevents_sdk_publication(self):
        (self.sdk / "rve-server-debug.exe").unlink()
        with self.assertRaisesRegex(RuntimeError, "rve-server-debug.exe"):
            package_sdk(self.sdk, self.archive)
        self.assertFalse(self.archive.exists())

    def test_existing_archive_is_not_overwritten(self):
        self.archive.write_bytes(b"existing")
        with self.assertRaises(FileExistsError):
            package_sdk(self.sdk, self.archive)
        self.assertEqual(self.archive.read_bytes(), b"existing")


class ProfileProbeTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.bootstrap = self.root / "Engine/bootstrap.rves"
        self.bootstrap.parent.mkdir()
        self.bootstrap.write_bytes(b"WindowSizeX=640\r\n")
        self.player = self.root / "Custom Game.exe"
        self.cwd = self.root / "unrelated"
        self.cwd.mkdir()
        self.env = {"PATH": "no-project-no-system-rust"}

    def test_relocated_probes_profiles_and_never_require_a_project_for_play(self):
        for debug in [False, True]:
            messages = [b"WindowSizeX", b"missing-smoke-project" if debug else
                        "--debug-view доступен только в dev-player".encode()]
            def run(args, **kwargs):
                self.assertEqual(kwargs["cwd"], self.cwd)
                self.assertEqual(kwargs["env"], self.env)
                if len(args) == 1:
                    self.assertEqual(self.bootstrap.read_text(), "WindowSizeX=0\n")
                else:
                    self.assertEqual(self.bootstrap.read_bytes(), b"WindowSizeX=640\r\n")
                return subprocess.CompletedProcess(args, 2 if messages else 0,
                                                   b"", messages.pop(0) if messages else b"")
            with self.subTest(debug=debug), patch("package_sdk_release.subprocess.run", side_effect=run) as child:
                probe_player(self.player, self.root, self.cwd, self.env, debug, render=debug)
                calls = [call.args[0][1:] for call in child.call_args_list]
                self.assertEqual(calls, [[], ["--project", "missing-smoke-project", "--debug-view", "lit"]]
                                 + ([["--frames", "2"]] if debug else []))

    def test_bootstrap_restored_when_executable_cannot_launch(self):
        before = self.bootstrap.read_bytes()
        with patch("package_sdk_release.subprocess.run", side_effect=OSError("test launch failed")):
            with self.assertRaisesRegex(OSError, "test launch failed"):
                probe_player(self.player, self.root, self.cwd, self.env, True, render=False)
        self.assertEqual(self.bootstrap.read_bytes(), before)


@unittest.skipUnless(sys.platform == "darwin", "requires macOS codesign, clang and ditto")
class MacOSSDKArchiveTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.sdk = self.root / "sdk"
        self.binary_dir = self.sdk / "RVE Editor.app/Contents/MacOS"
        self.archive = self.root / "rve-macos.zip"
        self.binary_dir.mkdir(parents=True)
        (self.binary_dir.parent / "Info.plist").write_bytes(plistlib.dumps({
            "CFBundleIdentifier": "rve.game.editor", "CFBundlePackageType": "APPL",
            "CFBundleExecutable": "rve-editor", "CFBundleVersion": "0.25.0",
        }))
        # A real Mach-O with the editor's pre-window CLI error path and a stand-in builder.
        editor = self.binary_dir / "rve-editor"
        subprocess.run(["clang", "-x", "c", "-", "-o", editor], check=True, input=b"""
#include <stdio.h>
#include <string.h>
#include <unistd.h>
int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "--sdk-launch-probe")) {
        fputs(argv[1], stderr);
        return 2;
    }
    execv("RVE Editor.app/Contents/Resources/builder.sh", argv);
    return 1;
}
""")
        for name in ["rve-build", "rve-player", "rve-player-dev", "rve-server",
                     "rve-player-debug", "rve-server-debug", "rve-crash-monitor"]:
            shutil.copy(editor, self.binary_dir / name)
        subprocess.run(["clang", "-dynamiclib", "-x", "c", "-", "-o",
                        self.binary_dir / "libsteam_api.dylib"], input=b"int steam;", check=True)
        for relative in [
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
        docs = self.sdk / "RVE Editor.app/Contents/Resources/docs"
        docs.mkdir(parents=True)
        (docs / "README.md").write_text("# Docs")

    def test_app_archive_preserves_executables_symlinks_and_resources(self):
        package_sdk(self.sdk, self.archive, "darwin")
        extracted = self.root / "extracted"
        subprocess.run(["/usr/bin/ditto", "-x", "-k", str(self.archive), str(extracted)], check=True)
        app = extracted / "RVE Editor.app/Contents"
        binary = app / "MacOS/rve-editor"
        subprocess.run(["/usr/bin/codesign", "--verify", "--deep", "--strict", app.parent], check=True)
        for name in ["rve-sdk.toml", "rve-sdk", "toolchain"]:
            self.assertEqual((app / "MacOS" / name).readlink(), Path("../Resources") / name)
        self.assertEqual((app / "MacOS/rve-sdk/src/lib.rs").read_text(), "rve-sdk/src/lib.rs")
        self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
        link = app / "MacOS/toolchain/bin/rustdoc"
        self.assertTrue(link.is_symlink())
        self.assertEqual(link.read_text(), "toolchain/bin/rustc")
        self.assertEqual((app / "Resources/Engine/libMoltenVK.dylib").read_bytes(), b"vulkan")
        self.assertEqual((app / "Resources/docs/README.md").read_text(), "# Docs")

    def test_modified_resource_blocks_smoke_test_before_launch(self):
        package_sdk(self.sdk, self.archive, "darwin")
        with zipfile.ZipFile(self.archive, "a") as archive:
            archive.writestr("RVE Editor.app/Contents/Resources/unsealed.txt", "extra")
        with self.assertRaises(subprocess.CalledProcessError) as error:
            smoke_test(self.archive, self.root / "unused-template", "darwin")
        self.assertEqual(error.exception.cmd[0], "/usr/bin/codesign")

    def test_invalid_plist_blocks_archive(self):
        (self.binary_dir.parent / "Info.plist").write_bytes(b"invalid")
        with self.assertRaises(subprocess.CalledProcessError):
            package_sdk(self.sdk, self.archive, "darwin")
        self.assertFalse(self.archive.exists())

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
        builder = self.binary_dir.parent / "Resources/builder.sh"
        builder.write_text("""#!/bin/sh
set -eu
test "$PATH" = /usr/bin:/bin:/usr/sbin:/sbin
test -d "$2"
case "$1" in
  scripts) touch "$2/scripts-checked" ;;
  build)
    test -f "$2/scripts-checked"
    test "$3" = --output
    mkdir -p "$4/New Project.app/Contents/MacOS" "$4/New Project.app/Contents/Resources/Assets" "$4/New Project.app/Contents/Resources/Engine"
    touch "$4/New Project.app/Contents/MacOS/New Project" "$4/New Project.app/Contents/Resources/Assets/base.rvepak" "$4/New Project.app/Contents/Resources/Engine/libgame_scripts.dylib"
    if test "$#" -gt 4; then
      test "$5" = --debug && test "$6" = --with-server
      touch "$4/rve-server"
    fi
    ;;
  *) exit 1 ;;
esac
""")
        builder.chmod(0o755)
        template = self.root / "template"
        template.mkdir()
        package_sdk(self.sdk, self.archive, "darwin")
        with patch("package_sdk_release.probe_player") as probe:
            smoke_test(self.archive, template, "darwin")
        self.assertEqual([call.args[4] for call in probe.call_args_list], [False, True])


if __name__ == "__main__":
    unittest.main()
