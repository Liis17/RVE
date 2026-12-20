"""Archive a Windows or macOS SDK and verify the extracted distribution without system Rust."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import zipfile


def sdk_binary_dir(sdk, platform):
    return sdk / "RVE Editor.app/Contents/MacOS" if platform == "darwin" else sdk


def package_sdk(sdk, archive, platform="win32"):
    binary_dir = sdk_binary_dir(sdk, platform)
    suffix = "" if platform == "darwin" else ".exe"
    required = [
        *(name + suffix for name in [
            "rve-editor", "rve-build", "rve-player", "rve-player-dev", "rve-crash-monitor",
        ]),
        "rve-sdk.toml", "rve-sdk/Cargo.toml", "rve-sdk/src/lib.rs",
        "toolchain/bin/cargo" + suffix, "toolchain/bin/rustc" + suffix,
    ]
    for relative in required:
        if not (binary_dir / relative).is_file():
            raise RuntimeError(f"SDK file missing: {relative}")
    if platform == "darwin":
        if archive.exists():
            raise FileExistsError(archive)
        # ditto preserves executable modes and toolchain symlinks in the app bundle.
        subprocess.run([
            "/usr/bin/ditto", "-c", "-k", "--sequesterRsrc", "--keepParent",
            str(sdk / "RVE Editor.app"), str(archive),
        ], check=True)
    else:
        with zipfile.ZipFile(archive, "x", compression=zipfile.ZIP_DEFLATED) as output:
            for path in sorted(sdk.rglob("*")):
                if path.is_file():
                    output.write(path, Path("sdk-verified") / path.relative_to(sdk))


def smoke_test(archive, template, platform=sys.platform):
    with tempfile.TemporaryDirectory(prefix="RVE SDK release ") as temporary:
        root = Path(temporary)
        if platform == "darwin":
            subprocess.run(["/usr/bin/ditto", "-x", "-k", str(archive), str(root)], check=True)
            binary_dir = sdk_binary_dir(root, platform)
            # Keep Apple build tools available, but exclude Homebrew and rustup.
            environment = {key: os.environ[key] for key in ["HOME", "TMPDIR"] if key in os.environ}
            environment["PATH"] = "/usr/bin:/bin:/usr/sbin:/sbin"
            player = root / "Player/New Project.app/Contents/MacOS/New Project"
            builder = binary_dir / "rve-build"
        else:
            with zipfile.ZipFile(archive) as source:
                source.extractall(root)
            system_root = Path(os.environ["SystemRoot"])
            environment = {
                key: os.environ[key]
                for key in ["SystemRoot", "WINDIR", "TEMP", "TMP", "USERPROFILE"]
                if key in os.environ
            }
            environment["PATH"] = os.pathsep.join([str(system_root / "System32"), str(system_root)])
            player = root / "Player/New Project.exe"
            builder = root / "sdk-verified/rve-build.exe"
        project = root / "Starter Project"
        shutil.copytree(template, project)
        for arguments in [
            ["scripts", str(project)],
            ["build", str(project), "--output", str(root / "Player")],
        ]:
            subprocess.run([str(builder), *arguments], cwd=root, env=environment, check=True)
        if not player.is_file():
            raise RuntimeError("SDK did not produce the starter player")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sdk", type=Path)
    parser.add_argument("archive", type=Path)
    args = parser.parse_args()
    package_sdk(args.sdk.resolve(), args.archive.resolve(), sys.platform)
    template = Path(__file__).resolve().parents[2] / "editor/templates/new_project"
    smoke_test(args.archive.resolve(), template)


if __name__ == "__main__":
    main()
