"""Generate Tauri v2 updater latest.json from signed release assets."""
import argparse
import datetime
import json
from pathlib import Path
import re

REPO_RE = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")
TAG_RE = re.compile(r"^[0-9A-Za-z._-]+$")
PLATFORM_PATTERNS = (
    ("windows-x86_64", "*-setup.exe"),
    ("darwin-aarch64", "*.app.tar.gz"),
    ("linux-x86_64", "*.AppImage"),
)


def _validate(repo: str, tag: str, version: str) -> None:
    if not REPO_RE.fullmatch(repo):
        raise ValueError(f"Invalid repository slug: {repo!r}")
    if not TAG_RE.fullmatch(tag):
        raise ValueError(f"Invalid release tag: {tag!r}")
    if not version.strip():
        raise ValueError("Missing version")


def build_manifest(
    assets_dir: Path,
    repo: str,
    tag: str,
    version: str,
    notes: str,
    pub_date: str | None = None,
) -> dict:
    _validate(repo, tag, version)
    platforms: dict[str, dict[str, str]] = {}
    for target, pattern in PLATFORM_PATTERNS:
        matches = sorted(p for p in assets_dir.glob(pattern) if p.is_file())
        if not matches:
            continue
        if len(matches) > 1:
            raise ValueError(f"Multiple updater bundles for {target}: {[m.name for m in matches]}")
        asset = matches[0]
        sig_path = Path(f"{asset}.sig")
        if not sig_path.is_file():
            continue
        sig = sig_path.read_text(encoding="utf-8").strip()
        if not sig:
            raise ValueError(f"Empty signature file: {sig_path.name}")
        platforms[target] = {
            "signature": sig,
            "url": f"https://github.com/{repo}/releases/download/{tag}/{asset.name}",
        }

    if not platforms:
        raise ValueError(f"No signed updater artifacts found in {assets_dir}")

    timestamp = pub_date or datetime.datetime.now(datetime.timezone.utc).strftime(
        "%Y-%m-%dT%H:%M:%SZ"
    )
    return {
        "version": version.strip(),
        "notes": notes,
        "pub_date": timestamp,
        "platforms": platforms,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description="Build Tauri v2 updater latest.json.")
    parser.add_argument("--assets-dir", required=True, type=Path)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--notes", default="")
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()

    doc = build_manifest(args.assets_dir, args.repo, args.tag, args.version, args.notes)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(doc, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
