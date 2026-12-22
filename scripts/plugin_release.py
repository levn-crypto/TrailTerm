"""Publish immutable plugin assets with Python 3.11+ and gh."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib
import zipfile

import third_party


def validate(plugin, tag):
    folder = Path("plugins", plugin)
    manifest = json.loads((folder / "plugin.json").read_bytes())
    package = tomllib.loads((folder / "Cargo.toml").read_text("utf8"))["package"]
    version = package["version"]
    if version == {"workspace": True}:
        version = tomllib.loads(Path("Cargo.toml").read_text("utf8"))["workspace"]["package"]["version"]
    expected = f"plugin-{plugin.removeprefix('trailterm-')}-v{version}"
    if (manifest["id"], manifest["version"], package["name"], tag) != (plugin, version, plugin, expected):
        raise ValueError(f"Expected {expected} and matching Cargo and plugin manifests")
    return manifest


def check_zip(path, manifest):
    expected_notices = third_party.generate(manifest["id"])
    platform = path.name.removeprefix(manifest["id"] + "-").split("-")[0]
    binary = manifest["entry"][platform]
    notices = []
    if manifest["id"] in ("trailterm-ssh", "trailterm-jumpserver"):
        notices = ["xterm-LICENSE.txt", "addon-fit-LICENSE.txt"]
    with zipfile.ZipFile(path) as archive:
        if (sorted(archive.namelist()) != sorted(["plugin.json", binary, "LICENSE", third_party.FILENAME, *notices])
                or archive.read(third_party.FILENAME) != expected_notices
                or archive.read("LICENSE") != Path("LICENSE").read_bytes()
                or any(archive.read(name) != Path("plugins/shared", name).read_bytes() for name in notices)
                or json.loads(archive.read("plugin.json")) != manifest
                or not archive.getinfo(binary).file_size or archive.testzip()):
            raise ValueError(f"Invalid package: {path}")
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    checksum = Path(str(path) + ".sha256")
    if checksum.read_text("ascii").split() != [digest, path.name]:
        raise ValueError(f"Invalid checksum: {checksum}")
    return path, checksum


def gh(*args):
    return subprocess.check_output(["gh", "release", *args], encoding="utf8")


def assets(tag):
    return {item["name"] for item in json.loads(gh("view", tag, "--json", "assets"))["assets"]}


def compare(tag, files):
    with tempfile.TemporaryDirectory() as directory:
        for path in files:
            gh("download", tag, "--pattern", path.name, "--dir", directory)
            if (Path(directory) / path.name).read_bytes() != path.read_bytes():
                raise ValueError(f"Release asset differs: {path.name}. Publish a new version.")


def publish(tag, title, files):
    try:
        existing = assets(tag)
    except subprocess.CalledProcessError:
        try:
            gh("create", tag, "--verify-tag", "--title", f"{title} ({tag})",
               "--notes", "Verify SHA-256 checksums before updating plugins-registry.json.")
        except subprocess.CalledProcessError:
            # Another platform may have won creation. Require a successful re-read.
            print("Release creation failed, checking for concurrent creation", file=sys.stderr)
        existing = assets(tag)
    compare(tag, [p for p in files if p.name in existing])
    missing = [p for p in files if p.name not in existing]
    if missing:
        gh("upload", tag, *map(str, missing))
        compare(tag, missing)
    print(f"Verified {tag}: {files[0].name}")


if __name__ == "__main__":
    # Candidate snapshots can only validate local archives.
    plugin_id, asset = sys.argv[1:]
    version = json.loads(Path("plugins", plugin_id, "plugin.json").read_bytes())["version"]
    tag = f"plugin-{plugin_id.removeprefix('trailterm-')}-v{version}"
    check_zip(Path("dist-release", asset), validate(plugin_id, tag))
    print(f"Verified {asset} without publishing")
