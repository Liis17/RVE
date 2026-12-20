"""Archive a Windows or macOS SDK and verify the extracted distribution without system Rust."""

import argparse
import hashlib
import io
import tarfile
import urllib.request
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import zipfile


def sdk_binary_dir(sdk, platform):
    return sdk / "RVE Editor.app/Contents/MacOS" if platform == "darwin" else sdk


def sdk_docs_dir(sdk, platform):
    # Documentation stays outside Contents/MacOS, which codesign treats as nested code.
    return sdk / "RVE Editor.app/Contents/Resources/docs" if platform == "darwin" else sdk / "docs"


def steam_library(platform):
    return "libsteam_api.dylib" if platform == "darwin" else "steam_api64.dll"


def stage_steam(sdk, platform):
    # Pin the complete crates.io package and extract only the native redistributable.
    version = Path(__file__).resolve().parents[2] / "engine/engine-input/steamworks-sys.version"
    name = "steamworks-sys-" + version.read_text(encoding="utf-8").strip()
    url = f"https://static.crates.io/crates/steamworks-sys/{name}.crate"
    with urllib.request.urlopen(url, timeout=60) as response:
        data = response.read()
    if hashlib.sha256(data).hexdigest() != "ae139f051204a4af015d4f0ed3a1f7a51020d03a44c7cf249168c543d88131e9":
        raise RuntimeError("Steamworks archive checksum mismatch")
    folder = "osx" if platform == "darwin" else "win64"
    library = steam_library(platform)
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as source:
        with source.extractfile(f"{name}/lib/steam/redistributable_bin/{folder}/{library}") as stream:
            (sdk_binary_dir(sdk, platform) / library).write_bytes(stream.read())


def verify_macos_app(app):
    subprocess.run(["/usr/bin/codesign", "--verify", "--deep", "--strict", "--verbose=2", app],
                   check=True)


def archive_macos_app(source, archive, helpers):
    # Work on a copy: codesign rewrites the binaries, and the SDK may be packaged again.
    with tempfile.TemporaryDirectory(prefix="RVE SDK signing ") as temporary:
        app = Path(temporary) / source.name
        subprocess.run(["/usr/bin/ditto", source, app], check=True)
        binaries = app / "Contents/MacOS"
        # codesign treats items in MacOS as nested code. Keep the lookup paths used by
        # the editor and builder, but seal the mixed Rust toolchain and SDK as resources.
        for name in ["rve-sdk.toml", "rve-sdk", "toolchain"]:
            path = binaries / name
            path.rename(app / "Contents/Resources" / name)
            path.symlink_to(Path("../Resources") / name)

        # Ad-hoc bundle signing binds Info.plist and resources. It does not confer Developer ID.
        for name in helpers:
            subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", binaries / name], check=True)
        subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", app], check=True)
        verify_macos_app(app)
        subprocess.run([
            "/usr/bin/ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", app, archive,
        ], check=True)


def package_sdk(sdk, archive, platform="win32"):
    binary_dir = sdk_binary_dir(sdk, platform)
    suffix = "" if platform == "darwin" else ".exe"
    helpers = [
        "rve-build", "rve-player", "rve-player-dev", "rve-server",
        "rve-player-debug", "rve-server-debug", "rve-crash-monitor",
    ]
    required = [
        steam_library(platform),
        *(name + suffix for name in ["rve-editor", *helpers]),
        "rve-sdk.toml", "rve-sdk/Cargo.toml", "rve-sdk/src/lib.rs",
        "toolchain/bin/cargo" + suffix, "toolchain/bin/rustc" + suffix,
    ]
    for relative in required:
        if not (binary_dir / relative).is_file():
            raise RuntimeError(f"SDK file missing: {relative}")
    if not (sdk_docs_dir(sdk, platform) / "README.md").is_file():
        raise RuntimeError("SDK file missing: docs/README.md")
    if platform == "darwin":
        if archive.exists():
            raise FileExistsError(archive)
        archive_macos_app(sdk / "RVE Editor.app", archive, [*helpers, steam_library(platform)])
    else:
        with zipfile.ZipFile(archive, "x", compression=zipfile.ZIP_DEFLATED) as output:
            for path in sorted(sdk.rglob("*")):
                if path.is_file():
                    output.write(path, Path("sdk-verified") / path.relative_to(sdk))


def probe_player(player, resources, cwd, env, debug, render):
    """Run the shipped executable, not cargo/Play, from an unrelated empty directory."""
    bootstrap = resources / "Engine/bootstrap.rves"
    original = bootstrap.read_bytes()
    # The bad width reaches bootstrap loading in the ordinary no-argument distribution path.
    # It stops before renderer initialization, including on CI runners with no desktop/GPU.
    try:
        bootstrap.write_text("WindowSizeX=0\n", encoding="utf-8")
        run = subprocess.run(
            [str(player)], cwd=cwd, env=env, capture_output=True, timeout=30,
        )
        if run.returncode != 2 or b"WindowSizeX" not in run.stderr:
            raise RuntimeError(f"standalone bootstrap probe failed: {run.returncode}, {run.stderr!r}")
    finally:
        bootstrap.write_bytes(original)

    # A nonexistent loose project lets us test the *compiled* dev-console gate before any GUI.
    # Release must reject the dev view; Debug must reach the subsequent project path check.
    run = subprocess.run(
        [str(player), "--project", "missing-smoke-project", "--debug-view", "lit"],
        cwd=cwd, env=env, capture_output=True, timeout=30,
    )
    expected = b"missing-smoke-project" if debug else "--debug-view доступен только в dev-player".encode()
    if run.returncode != 2 or expected not in run.stderr:
        raise RuntimeError(f"standalone profile probe failed: {run.returncode}, {run.stderr!r}")
    if render:
        # For a native machine with a working Vulkan display.
        subprocess.run([str(player), "--frames", "2"], cwd=cwd, env=env, check=True, timeout=90)


def smoke_test(archive, template, platform=sys.platform, render=False):
    with tempfile.TemporaryDirectory(prefix="RVE SDK release ") as temporary:
        root = Path(temporary)
        if platform == "darwin":
            subprocess.run(["/usr/bin/ditto", "-x", "-k", str(archive), str(root)], check=True)
            verify_macos_app(root / "RVE Editor.app")
            binary_dir = sdk_binary_dir(root, platform)
            # Keep Apple build tools available, but exclude Homebrew and rustup.
            environment = {key: os.environ[key] for key in ["HOME", "TMPDIR"] if key in os.environ}
            environment["PATH"] = "/usr/bin:/bin:/usr/sbin:/sbin"
            player_relative = Path("New Project.app/Contents/MacOS/New Project")
            resources_relative = Path("New Project.app/Contents/Resources")
            # Reach the actual editor CLI before window and Vulkan initialization.
            probe = subprocess.run(
                [binary_dir / "rve-editor", "--sdk-launch-probe"], cwd=root, env=environment,
                capture_output=True, timeout=30,
            )
            if probe.returncode != 2 or b"--sdk-launch-probe" not in probe.stderr:
                raise RuntimeError(f"editor launch probe failed: {probe.returncode}, {probe.stderr!r}")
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
            player_relative = Path("New Project.exe")
            resources_relative = Path(".")
            builder = root / "sdk-verified/rve-build.exe"
        project = root / "Starter Project"
        shutil.copytree(template, project)
        subprocess.run([str(builder), "scripts", str(project)], cwd=root, env=environment, check=True)
        for debug in [False, True]:
            destination = root / ("Debug" if debug else "Release")
            build = [str(builder), "build", str(project), "--output", str(destination)]
            if debug:
                build.extend(["--debug", "--with-server"])
            subprocess.run(build, cwd=root, env=environment, check=True)
            if debug and not (destination / ("rve-server" if platform == "darwin" else "rve-server.exe")).is_file():
                raise RuntimeError("SDK did not produce the debug server")
        # Remove the original source/SDK from their original paths. Only the new, relocated
        # package may provide the runtime, archives, project configuration and script library.
        project.rename(root / "source-not-at-original-path")
        sdk_root = root / ("RVE Editor.app" if platform == "darwin" else "sdk-verified")
        sdk_root.rename(root / "sdk-not-at-original-path")
        cwd = root / "unrelated cwd"
        cwd.mkdir()
        for debug in [False, True]:
            destination = root / ("Debug" if debug else "Release")
            relocated = destination.rename(root / ("Testers" if debug else "Players"))
            player = relocated / player_relative
            resources = relocated / resources_relative
            script = "libgame_scripts.dylib" if platform == "darwin" else "game_scripts.dll"
            for required in [player, resources / "Assets/base.rvepak", resources / "Engine" / script]:
                if not required.is_file():
                    raise RuntimeError(f"SDK did not produce {required}")
            probe_player(player, resources, cwd, environment, debug, render)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sdk", type=Path)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--run-player", action="store_true", help="also render two frames (requires a native Vulkan desktop)")
    args = parser.parse_args()
    stage_steam(args.sdk.resolve(), sys.platform)
    package_sdk(args.sdk.resolve(), args.archive.resolve(), sys.platform)
    template = Path(__file__).resolve().parents[2] / "editor/templates/new_project"
    smoke_test(args.archive.resolve(), template, render=args.run_player)


if __name__ == "__main__":
    main()
