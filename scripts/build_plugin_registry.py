"""Generate TrailTerm plugins-registry.json (v1) from verified release ZIPs and .sha256 files."""
import argparse
import hashlib
import json
from pathlib import Path
import re

OFFICIAL_PLUGINS = ("trailterm-db", "trailterm-ssh", "trailterm-jumpserver")
SUPPORTED_PLATFORMS = ("windows", "macos", "linux")
REPO_RE = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")
TAG_RE = re.compile(r"^[0-9A-Za-z._-]+$")


def _validate_repo_and_tag(repo: str, tag: str) -> None:
    if not REPO_RE.fullmatch(repo):
        raise ValueError(f"Invalid repository slug: {repo!r}")
    if not TAG_RE.fullmatch(tag):
        raise ValueError(f"Invalid release tag: {tag!r}")


def _verify_companion_sha256(zip_path: Path) -> str:
    checksum_path = Path(f"{zip_path}.sha256")
    if not checksum_path.is_file():
        raise ValueError(f"Missing checksum file: {checksum_path.name}")
    digest = hashlib.sha256(zip_path.read_bytes()).hexdigest()
    tokens = checksum_path.read_text("ascii").split()
    if tokens != [digest, zip_path.name]:
        raise ValueError(f"Checksum mismatch for {zip_path.name}")
    return digest


def build_registry(
    assets_dir: Path,
    repo: str,
    tag: str,
    plugins_dir: Path = Path("plugins"),
) -> dict:
    _validate_repo_and_tag(repo, tag)
    entries = []
    for plugin_id in OFFICIAL_PLUGINS:
        manifest_path = plugins_dir / plugin_id / "plugin.json"
        manifest = json.loads(manifest_path.read_bytes())
        if manifest.get("id") != plugin_id:
            raise ValueError(f"Manifest ID mismatch in {manifest_path}")
        version = manifest.get("version")
        if not isinstance(version, str) or not version.strip():
            raise ValueError(f"Missing version in {manifest_path}")
        entry_map = manifest.get("entry")
        if not isinstance(entry_map, dict):
            raise ValueError(f"Missing entry map in {manifest_path}")

        packages = {}
        prefix = f"{plugin_id}-"
        for zip_path in sorted(assets_dir.glob(f"{prefix}*.zip")):
            platform = zip_path.name.removeprefix(prefix).split("-", 1)[0]
            if platform not in SUPPORTED_PLATFORMS or platform not in entry_map:
                raise ValueError(f"Unsupported platform {platform!r} for {plugin_id}: {zip_path.name}")
            if platform in packages:
                raise ValueError(f"Duplicate package for {plugin_id} ({platform}): {zip_path.name}")
            digest = _verify_companion_sha256(zip_path)
            packages[platform] = {
                "url": f"https://github.com/{repo}/releases/download/{tag}/{zip_path.name}",
                "sha256": digest,
            }

        if not packages:
            raise ValueError(f"No release packages found for {plugin_id} in {assets_dir}")

        entries.append({
            "id": plugin_id,
            "name": manifest["name"],
            "version": version,
            "description": manifest.get("description", ""),
            "permissions": list(manifest.get("permissions", [])),
            "workspaceAccess": manifest.get("workspaceAccess", "none"),
            "packages": packages,
        })

    return {"version": 1, "plugins": entries}


def main() -> None:
    parser = argparse.ArgumentParser(description="Build plugins-registry.json for TrailTerm.")
    parser.add_argument("--assets-dir", required=True, type=Path)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--plugins-dir", default=Path("plugins"), type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()

    doc = build_registry(args.assets_dir, args.repo, args.tag, args.plugins_dir)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(doc, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
