"""Build offline notices from locked, locally installed dependencies (Python 3.11+)."""
import argparse
import hashlib
from io import BytesIO
from zipfile import ZipFile, ZipInfo
import json
from pathlib import Path
import re
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[1]
FILENAME = "THIRD-PARTY-NOTICES.txt"
SOURCES = "MPL-SOURCES.zip"
PRODUCTS = ("desktop", "trailterm-db", "trailterm-ssh", "trailterm-jumpserver")
NOTICE = re.compile(r"^(?:licen[cs]e|copying|notice|copyright|unlicense|third.party.notices)(?:$|[._-])", re.I)


def read_json(path):
    return json.loads(path.read_bytes())


def license_texts(folder, key, supplement=None):
    texts = []
    for path in sorted(folder.rglob("*")):
        if not NOTICE.match(path.name) or not path.is_file():
            continue
        relative = path.relative_to(folder)
        if "node_modules" in relative.parts or path.suffix.lower() in (".rs", ".js", ".ts"):
            continue
        if not path.resolve().is_relative_to(folder.resolve()):
            raise ValueError(f"External license path in {key}")
        text = path.read_text("utf8").strip()
        if text:
            texts.append((relative.as_posix(), text))
    if supplement:
        path = ROOT / "third-party/licenses" / supplement["file"]
        data = path.read_bytes()
        if hashlib.sha256(data).hexdigest() != supplement["sha256"]:
            raise ValueError(f"Invalid supplement for {key}")
        texts.append((supplement["source"], data.decode("utf8").strip()))
    if not any(name.startswith("https://") or ("/" not in name and
               re.match(r"^(licen[cs]e|copying|unlicense)", name, re.I)) for name, _ in texts):
        raise ValueError(f"Missing license for {key}. Review its exact source before packaging.")
    return texts


def webview_loader(folder, key):
    spec = read_json(ROOT / "third-party/webview2.json")
    if key != spec["wrapper"]:
        raise ValueError(f"Review the WebView2 SDK bundled in {key}")
    for rel, digest in spec["binaries"].items():
        if hashlib.sha256((folder / rel).read_bytes()).hexdigest() != digest:
            raise ValueError(f"WebView2 loader changed: {rel}")
    texts = []
    for name, digest in spec["texts"].items():
        data = (ROOT / "third-party/licenses" / ("webview2-" + name)).read_bytes()
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f"WebView2 notice changed: {name}")
        texts.append((name, data.decode("utf8").strip()))
    version = spec["version"]
    return (f"Native Microsoft.Web.WebView2 Loader {version}", "Microsoft SDK license",
            f"https://www.nuget.org/packages/Microsoft.Web.WebView2/{version}", spec["archive"], texts)


def sqlite_notice(folder):
    with (folder / "sqlite3/sqlite3.c").open(encoding="utf8") as stream:
        header = stream.read(8192)
    version = re.search(r"version ([0-9.]+)\.  By combining", header)
    notice = re.search(r"The author disclaims copyright.*?May you share freely[^\n]+", header, re.S)
    if not version or not notice:
        raise ValueError("Review bundled SQLite source and notice")
    return version[1], notice[0].replace("\n**", "\n")


def checked_archive(crate, checksum):
    # Cargo extracts registry/src/<registry>/<crate> from registry/cache/<registry>/<crate>.crate.
    archive = crate.parents[2] / "cache" / crate.parent.name / (crate.name + ".crate")
    data = archive.read_bytes()
    if hashlib.sha256(data).hexdigest() != checksum:
        raise ValueError(f"Source checksum mismatch: {crate.name}")
    return data


def source_bundle(sources):
    output = BytesIO()
    with ZipFile(output, "w") as archive:
        for name, data in sorted(sources.items()):
            archive.writestr(ZipInfo(name), data)
    return output.getvalue()


def cargo_entries(product, sources):
    folder = ROOT if product in ("desktop", "trailterm-db") else ROOT / "plugins" / product
    packages = ["agent-editor-desktop", "ae-proxy"] if product == "desktop" else [product]
    flags = ["--locked", "--offline", "--manifest-path", str(folder / "Cargo.toml")]

    def cargo(command, *args):
        return subprocess.check_output(["cargo", command, *flags, *args], cwd=ROOT).decode("utf8")

    host = next(line.split(": ")[1] for line in subprocess.check_output(
        ["rustc", "-vV"], cwd=ROOT, encoding="utf8").splitlines() if line.startswith("host: "))
    # Native builds only. Include normal transitive dependencies and proc macros conservatively.
    tree = cargo("tree", "--edges", "normal", "--prefix", "none", "--format", "{p}",
                 "--target", host, *[arg for package in packages for arg in ("-p", package)],
                 *(["--features", "tauri/custom-protocol"] if product == "desktop" else []))
    selected = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
    metadata = cargo("metadata", "--format-version", "1", "--filter-platform", host)
    supplements = read_json(ROOT / "third-party/supplements.json")
    lock = tomllib.loads((folder / "Cargo.lock").read_text("utf8"))
    checksums = {(p["name"], p["version"], p["source"]): p["checksum"]
                 for p in lock["package"] if "checksum" in p}
    for pkg in json.loads(metadata)["packages"]:
        name, version = pkg["name"], pkg["version"]
        if (name, "v" + version) not in selected:
            continue
        selected.remove((name, "v" + version))
        if pkg["source"] is None:
            continue
        if pkg["source"] != "registry+https://github.com/rust-lang/crates.io-index":
            raise ValueError(f"Review non-crates.io dependency {name}")
        checksum = checksums[name, version, pkg["source"]]
        key = f"{name}-{version}"
        source = f"https://crates.io/api/v1/crates/{name}/{version}/download"
        crate = Path(pkg["manifest_path"]).parent
        if "MPL-2.0" in (pkg["license"] or ""):
            if product != "desktop":
                raise ValueError(f"Review new MPL source packaging requirement: {key}")
            sources[key + ".crate"] = checked_archive(crate, checksum)
        texts = license_texts(crate, key, supplements.get(key))
        if name == "webview2-com-sys":
            yield webview_loader(crate, key)
        if name == "libsqlite3-sys":
            sqlite_version, notice = sqlite_notice(crate)
            yield (f"Native SQLite {sqlite_version}", "SQLite public domain dedication",
                   source, checksum, [("sqlite3/sqlite3.c", notice)])
        yield f"Cargo {name} {version}", pkg["license"], source, checksum, texts
    if selected:
        raise ValueError(f"Unresolved Cargo packages: {sorted(selected)}")


def npm_entries():
    folder = ROOT / "apps/desktop"
    for rel, package in read_json(folder / "package-lock.json")["packages"].items():
        if not rel or package.get("dev"):
            continue
        name = package.get("name") or rel.split("node_modules/")[-1]
        version = package["version"]
        installed = read_json(folder / rel / "package.json")
        if (installed["name"], installed["version"]) != (name, version):
            raise ValueError(f"Run npm ci to restore {name}@{version}")
        source = f"https://registry.npmjs.org/{name}/-/{name.split('/')[-1]}-{version}.tgz"
        yield (f"npm {name} {version}", package["license"], source,
               package["integrity"], license_texts(folder / rel, name))


def generate(product, *, directory=None):
    if product not in PRODUCTS:
        raise ValueError(product)
    sources = {}
    entries = list(cargo_entries(product, sources))
    if product == "desktop":
        entries.extend(npm_entries())
    elif product in ("trailterm-ssh", "trailterm-jumpserver"):
        for file, digest in read_json(ROOT / "third-party/embedded.json").items():
            folder = ROOT / "plugins" / ("shared" if file.endswith(".txt") else product + "/assets")
            if hashlib.sha256((folder / file).read_bytes()).hexdigest() != digest:
                raise ValueError(f"Review embedded asset and license: {product}/{file}")
        for name, version in (("xterm", "6.0.0"), ("addon-fit", "0.11.0")):
            path = ROOT / "plugins/shared" / (name + "-LICENSE.txt")
            entries.append((f"Embedded @xterm/{name} {version}", "MIT",
                            f"https://www.npmjs.com/package/@xterm/{name}/v/{version}", "",
                            [(path.name, path.read_text("utf8").strip())]))
    lines = [f"TrailTerm / {product} — third-party notices",
             "This inventory includes normal dependency trees and may include unused components.",
             "For MPL-2.0 components, obtain the unmodified source archives at the exact URLs below.",
             "The listed license expressions are upstream declarations. Texts are indexed below."]
    if product == "desktop":
        if not sources:
            raise ValueError("Review desktop source bundle: no MPL archives found")
        bundle = source_bundle(sources)
        if directory is not None:
            (directory / SOURCES).write_bytes(bundle)
        lines.extend([f"Offline MPL sources: {SOURCES} (each .crate is a gzip-compressed tar archive).",
                      f"Source bundle SHA-256: {hashlib.sha256(bundle).hexdigest()}"])
    bodies = {}
    for name, license_id, source, checksum, texts in sorted(entries):
        if not license_id:
            raise ValueError(f"Missing license metadata for {name}")
        lines.extend(["", f"{name} [{license_id}]", f"Source: {source}"])
        if checksum:
            lines.append(f"Archive integrity: {checksum}")
        for label, body in texts:
            index = bodies.setdefault(body, len(bodies) + 1)
            lines.append(f"  [{index}] {label}")
    for body, index in bodies.items():
        lines.extend(["", f"===== [{index}] =====", body])
    return ("\n".join(lines) + "\n").encode("utf8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("product", choices=PRODUCTS)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    args.directory.mkdir(parents=True, exist_ok=True)
    content = generate(args.product, directory=args.directory)
    output = args.directory / FILENAME
    output.write_bytes(content)
    print(f"{output}: {len(content)} bytes")
