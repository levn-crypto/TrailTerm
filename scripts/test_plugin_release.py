import hashlib
import json
from pathlib import Path
from subprocess import CalledProcessError
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

import build_plugin_registry as registry
import build_updater_manifest as updater_manifest
import plugin_release as release


class NoticeTests(unittest.TestCase):
    def test_source_archives_are_pinned_and_reproducible(self):
        with tempfile.TemporaryDirectory() as tmp:
            crate = Path(tmp, "src/registry/example-1.0.0")
            cached = Path(tmp, "cache/registry/example-1.0.0.crate")
            cached.parent.mkdir(parents=True)
            cached.write_bytes(b"source")
            checksum = hashlib.sha256(b"source").hexdigest()
            self.assertEqual(release.third_party.checked_archive(crate, checksum), b"source")
            cached.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                release.third_party.checked_archive(crate, checksum)
            self.assertEqual(release.third_party.source_bundle({"a": b"A", "b": b"B"}),
                             release.third_party.source_bundle({"b": b"B", "a": b"A"}))

    def test_nested_and_notice_files_do_not_replace_package_license(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "nested").mkdir()
            (root / "nested/LICENSE").write_text("nested license")
            (root / "NOTICE").write_text("attribution")
            with self.assertRaisesRegex(ValueError, "Missing license"):
                release.third_party.license_texts(root, "fixture")
            (root / "LICENSE-MIT").write_text("primary license")
            texts = release.third_party.license_texts(root, "fixture")
            self.assertEqual(dict(texts), {"nested/LICENSE": "nested license",
                                          "NOTICE": "attribution", "LICENSE-MIT": "primary license"})

    def test_corrupt_supplement_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaisesRegex(ValueError, "Invalid supplement"):
                release.third_party.license_texts(Path(tmp), "fixture",
                    {"file": "MPL-2.0.txt", "sha256": "0" * 64})

    def test_supplements_match_pinned_checksums(self):
        root = Path("third-party")
        for entry in json.loads((root / "supplements.json").read_bytes()).values():
            self.assertEqual(hashlib.sha256((root / "licenses" / entry["file"]).read_bytes()).hexdigest(),
                             entry["sha256"])


class ReleaseTests(unittest.TestCase):
    def test_versions(self):
        for short in ("ssh", "db", "jumpserver"):
            plugin = "trailterm-" + short
            version = json.loads(Path("plugins", plugin, "plugin.json").read_bytes())["version"]
            release.validate(plugin, f"plugin-{short}-v{version}")
            with self.assertRaises(ValueError):
                release.validate(plugin, f"plugin-{short}-v0.0.0")

    def setUp(self):
        generator = patch.object(release.third_party, "generate", return_value=b"expected notices")
        generator.start()
        self.addCleanup(generator.stop)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name, "trailterm-ssh-windows-x64.zip")
        self.meta = json.loads(Path("plugins/trailterm-ssh/plugin.json").read_bytes())
        with ZipFile(self.path, "w") as archive:
            archive.writestr("plugin.json", json.dumps(self.meta))
            archive.writestr("trailterm-ssh.exe", b"test")
            archive.write("LICENSE", "LICENSE")
            archive.writestr(release.third_party.FILENAME, b"expected notices")
            for name in ("xterm-LICENSE.txt", "addon-fit-LICENSE.txt"):
                archive.writestr(name, Path("plugins/shared", name).read_bytes())
        digest = hashlib.sha256(self.path.read_bytes()).hexdigest()
        Path(str(self.path) + ".sha256").write_text(f"{digest}  {self.path.name}", "ascii")
        self.files = release.check_zip(self.path, self.meta)
        self.remote = {p.name: p.read_bytes() for p in self.files}
        self.uploads = []

    def test_all_plugin_archives_require_exact_project_license(self):
        for short in ("db", "ssh", "jumpserver"):
            plugin = "trailterm-" + short
            manifest = json.loads(Path("plugins", plugin, "plugin.json").read_bytes())
            for platform, binary in manifest["entry"].items():
                path = self.path.parent / f"{plugin}-{platform}-x64.zip"
                for valid in (True, False):
                    with ZipFile(path, "w") as archive:
                        archive.writestr("plugin.json", json.dumps(manifest))
                        archive.writestr(binary, b"test")
                        archive.writestr("LICENSE", Path("LICENSE").read_bytes() if valid else b"wrong")
                        archive.writestr(release.third_party.FILENAME, b"expected notices")
                        if short != "db":
                            for name in ("xterm-LICENSE.txt", "addon-fit-LICENSE.txt"):
                                archive.write(Path("plugins/shared", name), name)
                    digest = hashlib.sha256(path.read_bytes()).hexdigest()
                    Path(str(path) + ".sha256").write_text(f"{digest}  {path.name}", "ascii")
                    if valid:
                        release.check_zip(path, manifest)
                    else:
                        with self.assertRaisesRegex(ValueError, "Invalid package"):
                            release.check_zip(path, manifest)

    def test_outdated_dependency_notices_rejected_even_with_matching_hash(self):
        with patch.object(release.third_party, "generate", return_value=b"updated notices"):
            with self.assertRaisesRegex(ValueError, "Invalid package"):
                release.check_zip(self.path, self.meta)

    def test_missing_notices_rejected_before_hash_check(self):
        with ZipFile(self.path, "w") as archive:
            archive.writestr("plugin.json", json.dumps(self.meta))
            archive.writestr("trailterm-ssh.exe", b"test")
            archive.write("LICENSE", "LICENSE")
        with self.assertRaisesRegex(ValueError, "Invalid package"):
            release.check_zip(self.path, self.meta)

    def test_invalid_package_and_checksum(self):
        with self.assertRaises(ValueError):
            release.check_zip(self.path, dict(self.meta, version="wrong"))
        self.files[1].write_text("bad", "ascii")
        with self.assertRaises(ValueError):
            release.check_zip(self.path, self.meta)

    def fake_gh(self, command, tag, *args):
        if command == "view":
            return json.dumps({"assets": [{"name": n} for n in self.remote]})
        if command == "download":
            Path(args[3], args[1]).write_bytes(self.remote[args[1]])
        elif command == "upload":
            for path in map(Path, args):
                self.assertNotIn(path.name, self.remote)
                self.uploads.append(path.name)
                self.remote[path.name] = path.read_bytes()
        else:
            self.fail(command)

    def publish(self, handler=None):
        with patch.object(release, "gh", side_effect=handler or self.fake_gh):
            release.publish("test", "test", self.files)

    def test_partial_then_identical(self):
        del self.remote[self.files[1].name]
        self.publish()
        self.publish()
        self.assertEqual(self.uploads, [self.files[1].name])

    def test_conflict_blocks_even_missing_companion(self):
        for path in self.files:
            self.remote = {path.name: b"other"}
            with self.assertRaises(ValueError):
                self.publish()
        self.assertFalse(self.uploads)

    def test_racing_creation(self):
        calls = []
        self.remote.clear()

        def race(command, *args):
            calls.append(command)
            if len(calls) <= 2:
                raise CalledProcessError(1, command)
            return self.fake_gh(command, *args)

        self.publish(race)
        self.assertEqual(calls, ["view", "create", "view", "upload", "download", "download"])

    def test_failed_creation_stops(self):
        with self.assertRaises(CalledProcessError):
            self.publish(CalledProcessError(1, "gh"))

    def test_corrupt_upload_fails_readback(self):
        self.remote.clear()

        def corrupt(command, *args):
            result = self.fake_gh(command, *args)
            if command == "upload":
                self.remote[self.path.name] = b"corrupt"
            return result

        with self.assertRaises(ValueError):
            self.publish(corrupt)


class RegistryTests(unittest.TestCase):
    def _write_pkg(self, assets_dir: Path, name: str, payload: bytes = b"zip-bytes", sha_override: str | None = None):
        zip_path = assets_dir / name
        zip_path.write_bytes(payload)
        digest = sha_override if sha_override is not None else hashlib.sha256(payload).hexdigest()
        Path(f"{zip_path}.sha256").write_text(f"{digest}  {name}\n", "ascii")
        return digest

    def _write_all_default_pkgs(self, assets_dir: Path) -> dict[str, str]:
        names = [
            "trailterm-db-windows-x64.zip",
            "trailterm-db-macos-arm64.zip",
            "trailterm-db-linux-x64.zip",
            "trailterm-ssh-windows-x64.zip",
            "trailterm-ssh-macos-arm64.zip",
            "trailterm-ssh-linux-x64.zip",
            "trailterm-jumpserver-windows-x64.zip",
            "trailterm-jumpserver-macos-arm64.zip",
            "trailterm-jumpserver-linux-x64.zip",
        ]
        return {name: self._write_pkg(assets_dir, name, name.encode("ascii")) for name in names}

    def test_build_registry_produces_expected_schema_urls_and_hashes(self):
        with tempfile.TemporaryDirectory() as tmp:
            assets_dir = Path(tmp)
            digests = self._write_all_default_pkgs(assets_dir)
            doc = registry.build_registry(assets_dir, "levn-crypto/TrailTerm", "plugins-v0.1.0")
            self.assertEqual(doc["version"], 1)
            by_id = {item["id"]: item for item in doc["plugins"]}
            self.assertEqual(sorted(by_id), sorted(registry.OFFICIAL_PLUGINS))
            for plugin_id in registry.OFFICIAL_PLUGINS:
                self.assertEqual(sorted(by_id[plugin_id]["packages"]), ["linux", "macos", "windows"])
            self.assertEqual(by_id["trailterm-db"]["workspaceAccess"], "none")
            self.assertEqual(
                by_id["trailterm-db"]["packages"]["windows"],
                {
                    "url": "https://github.com/levn-crypto/TrailTerm/releases/download/plugins-v0.1.0/trailterm-db-windows-x64.zip",
                    "sha256": digests["trailterm-db-windows-x64.zip"],
                },
            )

    def test_build_registry_rejects_missing_corrupt_duplicate_and_unsupported_packages(self):
        with tempfile.TemporaryDirectory() as tmp:
            assets_dir = Path(tmp)
            with self.assertRaisesRegex(ValueError, "No release packages"):
                registry.build_registry(assets_dir, "levn-crypto/TrailTerm", "plugins-v0.1.0")

            self._write_all_default_pkgs(assets_dir)
            Path(assets_dir, "trailterm-db-linux-x64.zip.sha256").unlink()
            with self.assertRaisesRegex(ValueError, "Missing checksum"):
                registry.build_registry(assets_dir, "levn-crypto/TrailTerm", "plugins-v0.1.0")

            self._write_pkg(assets_dir, "trailterm-db-linux-x64.zip", b"linux", sha_override="0" * 64)
            with self.assertRaisesRegex(ValueError, "Checksum mismatch"):
                registry.build_registry(assets_dir, "levn-crypto/TrailTerm", "plugins-v0.1.0")

            self._write_pkg(assets_dir, "trailterm-db-linux-x64.zip", b"linux")
            self._write_pkg(assets_dir, "trailterm-db-linux-arm64.zip", b"linux-arm")
            with self.assertRaisesRegex(ValueError, "Duplicate package"):
                registry.build_registry(assets_dir, "levn-crypto/TrailTerm", "plugins-v0.1.0")

            Path(assets_dir, "trailterm-db-linux-arm64.zip").unlink()
            Path(assets_dir, "trailterm-db-linux-arm64.zip.sha256").unlink()
            self._write_pkg(assets_dir, "trailterm-ssh-freebsd-x64.zip", b"ssh-freebsd")
            with self.assertRaisesRegex(ValueError, "Unsupported platform"):
                registry.build_registry(assets_dir, "levn-crypto/TrailTerm", "plugins-v0.1.0")


class UpdaterManifestTests(unittest.TestCase):
    def test_build_manifest_collects_signed_platforms_and_rejects_empty_sig(self):
        with tempfile.TemporaryDirectory() as tmp:
            assets_dir = Path(tmp)
            with self.assertRaisesRegex(ValueError, "No signed updater artifacts"):
                updater_manifest.build_manifest(assets_dir, "levn-crypto/TrailTerm", "v0.1.1", "0.1.1", "notes")

            for name in ("TrailTerm_0.1.1_x64-setup.exe", "TrailTerm.app.tar.gz", "TrailTerm_0.1.1_amd64.AppImage"):
                Path(assets_dir, name).write_bytes(b"bundle")
                Path(assets_dir, f"{name}.sig").write_text(f"sig-for-{name}\n", encoding="utf-8")

            doc = updater_manifest.build_manifest(
                assets_dir,
                "levn-crypto/TrailTerm",
                "v0.1.1",
                "0.1.1",
                "Release notes",
                pub_date="2026-12-25T00:00:00Z",
            )
            self.assertEqual(doc["version"], "0.1.1")
            self.assertEqual(doc["pub_date"], "2026-12-25T00:00:00Z")
            self.assertEqual(
                sorted(doc["platforms"]),
                ["darwin-aarch64", "linux-x86_64", "windows-x86_64"],
            )
            self.assertEqual(
                doc["platforms"]["windows-x86_64"]["url"],
                "https://github.com/levn-crypto/TrailTerm/releases/download/v0.1.1/TrailTerm_0.1.1_x64-setup.exe",
            )
            self.assertEqual(doc["platforms"]["darwin-aarch64"]["signature"], "sig-for-TrailTerm.app.tar.gz")

            Path(assets_dir, "TrailTerm_0.1.1_x64-setup.exe.sig").write_text("   \n", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "Empty signature"):
                updater_manifest.build_manifest(assets_dir, "levn-crypto/TrailTerm", "v0.1.1", "0.1.1", "notes")
