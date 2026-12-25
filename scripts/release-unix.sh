#!/usr/bin/env bash
# Reproducible offline macOS (.dmg) / Linux (.deb, .AppImage) Release bundler.
set -euo pipefail

VERSION=""
BUNDLES=""
SKIP_CHECKS=0
SKIP_SMOKE=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version)
      [[ $# -ge 2 ]] || { echo "Missing value for --version" >&2; exit 2; }
      VERSION="$2"
      shift 2
      ;;
    --bundles)
      [[ $# -ge 2 ]] || { echo "Missing value for --bundles" >&2; exit 2; }
      BUNDLES="$2"
      shift 2
      ;;
    --skip-checks)
      SKIP_CHECKS=1
      shift
      ;;
    --skip-smoke)
      SKIP_SMOKE=1
      shift
      ;;
    *)
      echo "Unknown argument: $1" >&2
      echo "Usage: $0 [--version VER] [--bundles LIST] [--skip-checks] [--skip-smoke]" >&2
      exit 2
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
DESKTOP_DIR="$REPO_ROOT/apps/desktop"
TAURI_DIR="$DESKTOP_DIR/src-tauri"

if [[ -z "$VERSION" ]]; then
  VERSION="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1], encoding="utf-8"))["version"])' "$TAURI_DIR/tauri.conf.json")"
fi

TARGET_TRIPLE="$(rustc -vV | awk '/^host:/ {print $2}')"
case "$TARGET_TRIPLE" in
  aarch64-apple-darwin)
    PLATFORM_LABEL="macos-arm64"
    OS_KIND="macos"
    DEFAULT_BUNDLES="dmg"
    ;;
  x86_64-apple-darwin)
    PLATFORM_LABEL="macos-x64"
    OS_KIND="macos"
    DEFAULT_BUNDLES="dmg"
    ;;
  x86_64-unknown-linux-gnu)
    PLATFORM_LABEL="linux-x64"
    OS_KIND="linux"
    DEFAULT_BUNDLES="deb,appimage"
    ;;
  aarch64-unknown-linux-gnu)
    PLATFORM_LABEL="linux-arm64"
    OS_KIND="linux"
    DEFAULT_BUNDLES="deb,appimage"
    ;;
  *)
    echo "Unsupported host target triple: $TARGET_TRIPLE" >&2
    exit 1
    ;;
esac

if [[ -z "$BUNDLES" ]]; then
  if [[ "$OS_KIND" == "macos" && -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]; then
    BUNDLES="app,dmg"
  else
    BUNDLES="$DEFAULT_BUNDLES"
  fi
fi

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print tolower($1)}'
  else
    shasum -a 256 "$1" | awk '{print tolower($1)}'
  fi
}

echo "=== Building TrailTerm v${VERSION} (${PLATFORM_LABEL} / ${TARGET_TRIPLE}, bundles=${BUNDLES}) ==="

pushd "$DESKTOP_DIR" >/dev/null
if [[ "$SKIP_CHECKS" -eq 0 ]]; then
  echo "=== Frontend typecheck ==="
  npm run typecheck
  echo "=== Frontend unit tests ==="
  npm run test:unit
fi
echo "=== Frontend production build ==="
npm run build
popd >/dev/null

pushd "$REPO_ROOT" >/dev/null
if [[ "$SKIP_CHECKS" -eq 0 ]]; then
  echo "=== Rust clippy (locked/offline) ==="
  cargo clippy --workspace --all-targets --locked --offline -- -D warnings
  echo "=== Rust workspace tests (locked/offline) ==="
  cargo test --workspace --locked --offline
fi

echo "=== Assemble desktop and proxy dependency notices ==="
python3 scripts/third_party.py desktop reports/desktop-licenses
[[ -f "$REPO_ROOT/reports/desktop-licenses/THIRD-PARTY-NOTICES.txt" ]] || { echo "Missing THIRD-PARTY-NOTICES.txt" >&2; exit 1; }
[[ -f "$REPO_ROOT/reports/desktop-licenses/MPL-SOURCES.zip" ]] || { echo "Missing MPL-SOURCES.zip" >&2; exit 1; }

echo "=== Build ae-proxy release (locked/offline) ==="
cargo build -p ae-proxy --release --locked --offline

PROXY_SRC="$REPO_ROOT/target/release/ae-proxy"
BIN_STAGE_DIR="$TAURI_DIR/binaries"
mkdir -p "$BIN_STAGE_DIR"
PROXY_STAGED="$BIN_STAGE_DIR/ae-proxy-${TARGET_TRIPLE}"
cp -f "$PROXY_SRC" "$PROXY_STAGED"
chmod +x "$PROXY_STAGED"
PROXY_HASH="$(sha256_file "$PROXY_SRC")"
STAGED_HASH="$(sha256_file "$PROXY_STAGED")"
if [[ "$PROXY_HASH" != "$STAGED_HASH" ]]; then
  echo "Staged ae-proxy SHA-256 mismatch!" >&2
  exit 1
fi
echo "Staged ae-proxy -> $PROXY_STAGED (sha256:${PROXY_HASH})"
popd >/dev/null

pushd "$DESKTOP_DIR" >/dev/null
TAURI_BIN="$DESKTOP_DIR/node_modules/.bin/tauri"
[[ -x "$TAURI_BIN" ]] || { echo "Local Tauri CLI not found at $TAURI_BIN" >&2; exit 1; }
echo "=== Tauri bundle ${PLATFORM_LABEL} (${BUNDLES}, locked/offline) ==="
TAURI_EXTRA_CONFIG=()
if [[ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]; then
  TAURI_EXTRA_CONFIG=(--config '{"bundle":{"createUpdaterArtifacts":true}}')
fi
if [[ "$OS_KIND" == "linux" ]]; then
  NO_STRIP=true "$TAURI_BIN" build --config src-tauri/tauri.bundle.conf.json --bundles "$BUNDLES" "${TAURI_EXTRA_CONFIG[@]}" -- --locked --offline
else
  "$TAURI_BIN" build --config src-tauri/tauri.bundle.conf.json --bundles "$BUNDLES" "${TAURI_EXTRA_CONFIG[@]}" -- --locked --offline
fi
popd >/dev/null

RELEASE_DIR="$REPO_ROOT/target/release"
DESKTOP_BIN="$RELEASE_DIR/TrailTerm"
PROXY_BIN="$RELEASE_DIR/ae-proxy"
[[ -f "$DESKTOP_BIN" && -f "$PROXY_BIN" ]] || { echo "Missing expected Release binaries in $RELEASE_DIR" >&2; exit 1; }

if [[ "$OS_KIND" == "macos" ]]; then
  APP_PROXY="$RELEASE_DIR/bundle/macos/TrailTerm.app/Contents/MacOS/ae-proxy"
  if [[ -f "$APP_PROXY" ]]; then
    echo "Verified bundled sidecar in .app: $APP_PROXY"
  else
    DMG_CHECK="$(find "$RELEASE_DIR/bundle/dmg" -maxdepth 1 -type f -name '*.dmg' 2>/dev/null | sort | tail -n 1 || true)"
    [[ -n "$DMG_CHECK" ]] || { echo "Missing .app and .dmg bundle under $RELEASE_DIR/bundle" >&2; exit 1; }
    DMG_MNT="$(mktemp -d)"
    hdiutil attach -nobrowse -readonly -mountpoint "$DMG_MNT" "$DMG_CHECK" >/dev/null
    DMG_OK=0
    if [[ -x "$DMG_MNT/TrailTerm.app/Contents/MacOS/TrailTerm" && -x "$DMG_MNT/TrailTerm.app/Contents/MacOS/ae-proxy" ]]; then
      DMG_OK=1
    fi
    hdiutil detach "$DMG_MNT" -quiet || hdiutil detach "$DMG_MNT" -force -quiet || true
    rmdir "$DMG_MNT" || true
    if [[ "$DMG_OK" -ne 1 ]]; then
      echo "Missing TrailTerm or ae-proxy sidecar inside $DMG_CHECK" >&2
      exit 1
    fi
    echo "Verified bundled sidecar inside DMG: $DMG_CHECK"
  fi
fi

if [[ "$SKIP_SMOKE" -eq 0 ]]; then
  echo "=== Smoke: ae-proxy --health ==="
  "$PROXY_BIN" --health
  echo "=== Smoke: TrailTerm --s1-03-smoke ae-proxy ==="
  "$DESKTOP_BIN" --s1-03-smoke "$PROXY_BIN"
fi

REPORT_DIR="$REPO_ROOT/reports/releases/v${VERSION}/${PLATFORM_LABEL}"
mkdir -p "$REPORT_DIR"

echo "=== Generate offline CycloneDX SBOM & notices ==="
node "$REPO_ROOT/scripts/generate-sbom.mjs" "$REPO_ROOT" "$REPORT_DIR" "$VERSION"

NOTICE_FILE="$REPORT_DIR/THIRD-PARTY-NOTICES-${PLATFORM_LABEL}.txt"
LICENSE_FILE="$REPORT_DIR/LICENSE.txt"
SOURCE_FILE="$REPORT_DIR/MPL-SOURCES-${PLATFORM_LABEL}.zip"
SBOM_FILE="$REPORT_DIR/sbom.cdx.json"
cp -f "$REPO_ROOT/reports/desktop-licenses/THIRD-PARTY-NOTICES.txt" "$NOTICE_FILE"
cp -f "$REPO_ROOT/LICENSE" "$LICENSE_FILE"
cp -f "$REPO_ROOT/reports/desktop-licenses/MPL-SOURCES.zip" "$SOURCE_FILE"

ARTIFACTS=("$DESKTOP_BIN" "$PROXY_BIN" "$LICENSE_FILE" "$NOTICE_FILE" "$SOURCE_FILE")
[[ -f "$SBOM_FILE" ]] && ARTIFACTS+=("$SBOM_FILE")

find_latest() {
  local dir="$1"
  local pattern="$2"
  find "$dir" -maxdepth 1 -type f -name "$pattern" 2>/dev/null | sort | tail -n 1 || true
}

IFS=',' read -r -a BUNDLE_LIST <<< "$BUNDLES"
for b in "${BUNDLE_LIST[@]}"; do
  case "$b" in
    app)
      PKG="$(find_latest "$RELEASE_DIR/bundle/macos" "*.app.tar.gz")"
      if [[ -n "$PKG" ]]; then
        ARTIFACTS+=("$PKG")
        [[ -f "${PKG}.sig" ]] && ARTIFACTS+=("${PKG}.sig")
      fi
      ;;
    dmg)
      PKG="$(find_latest "$RELEASE_DIR/bundle/dmg" "*.dmg")"
      [[ -n "$PKG" ]] || { echo "Missing .dmg bundle under $RELEASE_DIR/bundle/dmg" >&2; exit 1; }
      ARTIFACTS+=("$PKG")
      ;;
    deb)
      PKG="$(find_latest "$RELEASE_DIR/bundle/deb" "*.deb")"
      [[ -n "$PKG" ]] || { echo "Missing .deb bundle under $RELEASE_DIR/bundle/deb" >&2; exit 1; }
      ARTIFACTS+=("$PKG")
      ;;
    appimage)
      PKG="$(find_latest "$RELEASE_DIR/bundle/appimage" "*.AppImage")"
      [[ -n "$PKG" ]] || { echo "Missing .AppImage bundle under $RELEASE_DIR/bundle/appimage" >&2; exit 1; }
      ARTIFACTS+=("$PKG")
      [[ -f "${PKG}.sig" ]] && ARTIFACTS+=("${PKG}.sig")
      ;;
  esac
done

python3 - "$REPO_ROOT" "$REPORT_DIR" "$VERSION" "$PLATFORM_LABEL" "$TARGET_TRIPLE" "$TAURI_BIN" "${ARTIFACTS[@]}" <<'PY'
import datetime, hashlib, json, pathlib, subprocess, sys

repo_root = pathlib.Path(sys.argv[1]).resolve()
report_dir = pathlib.Path(sys.argv[2]).resolve()
version, platform_label, target_triple, tauri_bin = sys.argv[3:7]
artifacts = [pathlib.Path(p).resolve() for p in sys.argv[7:]]

def sha256(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()

def cmd_out(*args: str) -> str:
    return subprocess.check_output(args, cwd=repo_root, text=True).strip()

checksum_lines = []
artifact_records = []
for art in artifacts:
    digest = sha256(art)
    rel = art.relative_to(repo_root).as_posix()
    checksum_lines.append(f"{digest}  {rel}")
    artifact_records.append({
        "name": art.name,
        "path": rel,
        "sizeBytes": art.stat().st_size,
        "sha256": digest,
    })

checksum_path = report_dir / f"checksums-{platform_label}.txt"
checksum_path.write_text("\n".join(checksum_lines) + "\n", encoding="utf-8")

manifest = {
    "product": "TrailTerm",
    "version": version,
    "distributionClass": "UNSIGNED_INTERNAL_TEST",
    "signingNote": "No code-signing/notarization certificate configured; unsigned test candidate only.",
    "platform": target_triple,
    "platformLabel": platform_label,
    "builtAtUtc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "sourceCommit": cmd_out("git", "rev-parse", "HEAD"),
    "sourceDirty": bool(cmd_out("git", "status", "--porcelain")),
    "toolchains": {
        "rustc": cmd_out("rustc", "--version"),
        "cargo": cmd_out("cargo", "--version"),
        "node": cmd_out("node", "--version"),
        "tauriCli": cmd_out(tauri_bin, "--version"),
    },
    "lockfiles": {
        "cargoLockSha256": sha256(repo_root / "Cargo.lock"),
        "packageLockSha256": sha256(repo_root / "apps/desktop/package-lock.json"),
    },
    "embeddedMigrations": 9,
    "bundledExternalClis": [],
    "artifacts": artifact_records,
}
(report_dir / f"release-manifest-{platform_label}.json").write_text(
    json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
)
print(f"\n=== {platform_label.upper()} RELEASE BUNDLE READY ===")
for line in checksum_lines:
    print(f"  {line}")
print(f"Report directory: {report_dir}")
PY
