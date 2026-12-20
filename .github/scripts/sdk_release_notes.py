"""Generate the title and Markdown body for one RVE SDK release."""

from pathlib import Path
import re
import subprocess
import sys
import tomllib


def git(root, *args):
    return subprocess.check_output(
        ["git", *args], cwd=root, text=True, encoding="utf-8",
    ).strip()


def package_versions(root):
    workspace = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]
    excluded = {path / "Cargo.toml" for pattern in workspace.get("exclude", ())
                for path in root.glob(pattern)}
    manifests = {path / "Cargo.toml" for pattern in workspace["members"]
                 for path in root.glob(pattern)} - excluded
    versions = {}
    for manifest in sorted(manifests):
        if not manifest.is_file():
            continue
        package = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]
        version = package["version"]
        if version == {"workspace": True}:
            version = workspace["package"]["version"]
        versions[package["name"]] = version
    return dict(sorted(versions.items()))


def previous_sdk_tag(root, sha):
    # Check the parent, so reruns cannot accidentally compare the release to itself.
    find = subprocess.run(
        ["git", "describe", "--tags", "--first-parent", "--abbrev=0",
         "--match", "sdk-*", f"{sha}^"],
        cwd=root, capture_output=True, text=True, encoding="utf-8", check=False,
    )
    return find.stdout.strip() if find.returncode == 0 else None


def markdown_text(text):
    text = re.sub(r"([\\`*_\[\]~])", r"\\\1", text)
    return (text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
            .replace("@", "&#64;"))


def release_notes(root, repository, sha):
    sha = git(root, "rev-parse", "--verify", f"{sha}^{{commit}}")
    if sha != git(root, "rev-parse", "HEAD"):
        raise ValueError("release notes must use the checked-out release commit")
    versions = package_versions(root)
    title = f"RVE SDK v{versions['rve-editor']} ({sha[:12]})"
    previous = previous_sdk_tag(root, sha)
    revision = f"{previous}..{sha}" if previous else sha
    commits = git(root, "log", "--no-merges", "--format=%H%x09%s", revision)
    url = f"https://github.com/{repository}"
    lines = [
        "Verified SDK packages for Windows x64 and macOS Apple Silicon. Includes the editor, "
        "player, guest SDK and bundled Rust toolchain.",
        "",
        "## Changes",
        "",
    ]
    if commits:
        for row in commits.splitlines():
            commit, _, subject = row.partition("\t")
            lines.append(f"- {markdown_text(subject) or '(no subject)'} ([`{commit[:7]}`]({url}/commit/{commit}))")
    else:
        lines.append("- No non-merge commits in this range.")
    if previous:
        lines.extend(("", f"[Full comparison]({url}/compare/{previous}...{sha})"))
    else:
        lines.extend(("", "First SDK release in this branch history."))
    lines.extend(("", "## Internal component versions", "", "| Component | Version |", "| --- | --- |"))
    lines.extend(f"| `{name}` | `{version}` |" for name, version in versions.items())
    lines.extend(("", f"Source: [`{sha}`]({url}/commit/{sha})", ""))
    return title, "\n".join(lines)


if __name__ == "__main__":
    repo, sha, output = sys.argv[1:]
    title, body = release_notes(Path(__file__).resolve().parents[2], repo, sha)
    destination = Path(output)
    (destination / "title.txt").write_text(title + "\n", encoding="utf-8")
    (destination / "notes.md").write_text(body, encoding="utf-8")
