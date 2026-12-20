"""Check the public engine-docs tree: relative links, anchors, folder indexes, private paths."""

import re
import sys
from pathlib import Path

FENCE = re.compile(r"^```.*?^```", re.M | re.S)
LINK = re.compile(r"\]\(([^)\s]+)\)")
HEADING = re.compile(r"^#{1,6}\s+(.*?)\s*#*\s*$", re.M)
# Public docs must not point readers at engine sources, the agent vault or developer machines.
FORBIDDEN = re.compile(r"engine/engine-|engine/rve-|tools/rve-build/src|editor/src/|Obsidian|[A-Za-z]:\\|/Users/")


def anchor(heading):
    # GitHub-style slug: lowercase, drop punctuation except '-' and '_', spaces become '-'.
    text = re.sub(r"[^\w\- ]", "", heading.strip().lower())
    return text.replace(" ", "-")


def anchors(text):
    seen = {}
    result = set()
    for heading in HEADING.findall(FENCE.sub("", text)):
        slug = anchor(heading)
        count = seen.get(slug, 0)
        seen[slug] = count + 1
        result.add(slug if count == 0 else f"{slug}-{count}")
    return result


def local_targets(page, text):
    for target in LINK.findall(FENCE.sub("", text)):
        if not re.match(r"[a-z][a-z0-9+.-]*:", target):
            path, _, fragment = target.partition("#")
            yield target, (page.parent / path).resolve() if path else page, fragment


def check(root):
    root = Path(root).resolve()
    texts = {}
    errors = []
    for page in sorted(root.rglob("*.md")):
        try:
            texts[page] = page.read_text(encoding="utf-8")
        except UnicodeDecodeError as error:
            errors.append(f"{page.relative_to(root).as_posix()}: not UTF-8 ({error.reason} at byte {error.start})")
            texts[page] = page.read_bytes().decode("utf-8", errors="replace")
    for page, text in texts.items():
        name = page.relative_to(root).as_posix()
        for match in FORBIDDEN.finditer(FENCE.sub("", text)):
            errors.append(f"{name}: private path or source reference '{match.group(0)}'")
        for target, resolved, fragment in local_targets(page, text):
            if not resolved.is_relative_to(root):
                errors.append(f"{name}: link leaves engine-docs: {target}")
            elif not resolved.exists():
                errors.append(f"{name}: broken link: {target}")
            elif fragment and resolved.suffix == ".md" and fragment not in anchors(texts[resolved]):
                errors.append(f"{name}: missing anchor: {target}")
    # Every page is listed by the README.md of its folder; every folder README by its parent README.
    for page in texts:
        if page == root / "README.md":
            continue
        index = page.parent / "README.md" if page.name != "README.md" else page.parent.parent / "README.md"
        name = page.relative_to(root).as_posix()
        if index not in texts:
            errors.append(f"{name}: missing {index.relative_to(root).as_posix()}")
        elif page not in {resolved for _, resolved, _ in local_targets(index, texts[index])}:
            errors.append(f"{name}: not listed in {index.relative_to(root).as_posix()}")
    return errors


def main():
    root = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[2] / "engine-docs"
    errors = check(root)
    for error in errors:
        print(error)
    print(f"engine-docs: {len(errors)} problem(s)")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
