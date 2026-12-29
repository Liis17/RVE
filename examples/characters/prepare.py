"""Assemble a loose Characters project without overwriting an existing one."""
import argparse
import filecmp
from pathlib import Path
import shutil


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def project_files():
    for name in ("bootstrap.rves", "project.rveproject"):
        yield HERE / name, Path(name)
    for source in (HERE / "Assets").rglob("*"):
        if source.is_file():
            yield source, source.relative_to(HERE)
    mika = ROOT / "editor/resources/characters/mika"
    yield mika / "Mika.fbx", Path("Assets/Characters/Mika/Mika.fbx")
    for clip in (mika / "motions").glob("*.fbx"):
        yield clip, Path("Assets/Characters/Mika/motions") / clip.name
    yield ROOT / "editor/templates/new_project/Assets/models/cube.fbx", Path("Assets/models/cube.fbx")
    yield ROOT / "examples/sword-effects/Assets/models/block.gltf", Path("Assets/models/block.gltf")


def prepare(output):
    files = list(project_files())
    output.mkdir(parents=True, exist_ok=True)
    if any(output.iterdir()):
        for source, name in files:
            target = output / name
            if not target.is_file() or not filecmp.cmp(source, target, shallow=False):
                raise SystemExit(f"{output} is not empty and {name} differs or is missing. "
                                 "Choose an empty directory with --output.")
        return
    for source, name in files:
        target = output / name
        target.parent.mkdir(parents=True, exist_ok=True)
        with source.open("rb") as src, target.open("xb") as dst:
            shutil.copyfileobj(src, dst)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "build/characters")
    args = parser.parse_args()
    prepare(args.output)
    print(f"Ready: {args.output.resolve()}")
