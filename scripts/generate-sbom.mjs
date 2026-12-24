#!/usr/bin/env node
// Offline CycloneDX 1.5 SBOM + NOTICE generator from locked Cargo.lock & package-lock.json (DEV-25-08).
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { execFileSync } from "node:child_process";

const [repoRootArg, outDirArg, versionArg = "0.1.0"] = process.argv.slice(2);
if (!repoRootArg || !outDirArg) {
  console.error("Usage: node scripts/generate-sbom.mjs <repoRoot> <outDir> [version]");
  process.exit(2);
}

const repoRoot = path.resolve(repoRootArg);
const outDir = path.resolve(outDirArg);
fs.mkdirSync(outDir, { recursive: true });

function sha256File(filePath) {
  const h = crypto.createHash("sha256");
  h.update(fs.readFileSync(filePath));
  return h.digest("hex");
}

function parseCargoLock(lockPath) {
  const raw = fs.readFileSync(lockPath, "utf8");
  const blocks = raw.split(/\r?\n\[\[package\]\]\r?\n/).slice(1);
  const items = [];
  for (const block of blocks) {
    const get = (k) => block.match(new RegExp(`^${k} = "([^"]+)"`, "m"))?.[1] ?? "";
    const name = get("name");
    const version = get("version");
    const source = get("source");
    const checksum = get("checksum");
    if (!name || !version) continue;
    items.push({
      type: "library",
      name,
      version,
      purl: source ? `pkg:cargo/${name}@${version}` : `pkg:generic/trailterm-workspace/${name}@${version}`,
      scope: "required",
      ...(checksum ? { hashes: [{ alg: "SHA-256", content: checksum }] } : {}),
      properties: [
        { name: "trailterm:ecosystem", value: "cargo" },
        { name: "trailterm:origin", value: source || "workspace" },
      ],
    });
  }
  return items;
}

function parseNpmLock(lockPath) {
  const lock = JSON.parse(fs.readFileSync(lockPath, "utf8"));
  const items = [];
  for (const [pkgPath, meta] of Object.entries(lock.packages ?? {})) {
    if (!pkgPath) continue;
    const name = meta.name || pkgPath.replace(/^.*node_modules\//, "");
    const version = meta.version || "0.0.0";
    const license = typeof meta.license === "string" ? meta.license : "";
    items.push({
      type: "library",
      name,
      version,
      purl: `pkg:npm/${name.startsWith("@") ? name.replace("@", "%40") : name}@${version}`,
      scope: meta.dev ? "optional" : "required",
      ...(license ? { licenses: [{ expression: license }] } : {}),
      properties: [
        { name: "trailterm:ecosystem", value: "npm" },
        { name: "trailterm:devOnly", value: String(Boolean(meta.dev)) },
      ],
    });
  }
  return items;
}

const manifest = fs.readFileSync(path.join(repoRoot, "Cargo.toml"), "utf8");
const workspace = manifest.split("[workspace.package]")[1]?.split(/^\[/m)[0];
const license = workspace?.match(/^license\s*=\s*"([^"]+)"/m)?.[1];
const cargoLock = path.join(repoRoot, "Cargo.lock");
const npmLock = path.join(repoRoot, "apps", "desktop", "package-lock.json");
const pluginLocks = ["ssh", "jumpserver"].map(name => `plugins/trailterm-${name}/Cargo.lock`);
const crates = new Map();
for (const rel of ["Cargo.lock", ...pluginLocks]) {
  for (const item of parseCargoLock(path.join(repoRoot, rel))) {
    const previous = crates.get(item.purl);
    if (previous && JSON.stringify(previous.hashes) !== JSON.stringify(item.hashes)) {
      throw new Error(`Conflicting Cargo checksums for ${item.purl}`);
    }
    const component = previous ?? item;
    component.properties.push({ name: "trailterm:lockfile", value: rel });
    crates.set(item.purl, component);
  }
}
const cargoComponents = [...crates.values()];
const npmComponents = parseNpmLock(npmLock);

const nativeResources = [
  { rel: "apps/desktop/src-tauri/icons/icon.ico", role: "app-icon-windows" },
  { rel: "apps/desktop/src-tauri/icons/icon.icns", role: "app-icon-macos" },
  { rel: "apps/desktop/src-tauri/icons/icon.png", role: "app-icon-png" },
  ...["ssh", "jumpserver"].flatMap(plugin =>
    ["xterm.js", "xterm.css", "addon-fit.js"].map(file => ({
      rel: `plugins/trailterm-${plugin}/assets/${file}`, role: "embedded-terminal",
    }))),
].map((r) => ({
  type: "file",
  name: r.rel,
  version: versionArg,
  hashes: [{ alg: "SHA-256", content: sha256File(path.join(repoRoot, r.rel)) }],
  properties: [{ name: "trailterm:resourceRole", value: r.role }],
}));

const components = [...cargoComponents, ...npmComponents, ...nativeResources].sort((a, b) =>
  `${a.type}:${a.name}:${a.version}`.localeCompare(`${b.type}:${b.name}:${b.version}`),
);

function resolveDeterministicTimestamp(repoRoot) {
  const epoch = process.env.SOURCE_DATE_EPOCH?.trim();
  if (epoch && /^\d+$/.test(epoch)) {
    return new Date(Number(epoch) * 1000).toISOString();
  }
  try {
    const raw = execFileSync("git", ["-C", repoRoot, "log", "-1", "--format=%cI", "HEAD"], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
    const parsed = new Date(raw);
    if (!Number.isNaN(parsed.getTime())) {
      return parsed.toISOString();
    }
  } catch {
    // Fall back to wall clock when invoked outside a Git checkout.
  }
  return new Date().toISOString();
}

const sbom = {
  bomFormat: "CycloneDX",
  specVersion: "1.5",
  version: 1,
  metadata: {
    timestamp: resolveDeterministicTimestamp(repoRoot),
    component: {
      type: "application",
      name: "TrailTerm",
      version: versionArg,
      ...(license && license !== "UNLICENSED" ? { licenses: [{ expression: license }] } : {}),
    },
    properties: [
      { name: "trailterm:cargoLockSha256", value: sha256File(cargoLock) },
      ...pluginLocks.map(rel => ({ name: `trailterm:sha256:${rel}`, value: sha256File(path.join(repoRoot, rel)) })),
      { name: "trailterm:npmLockSha256", value: sha256File(npmLock) },
      { name: "trailterm:bundledExternalClis", value: "none (DEV-25-07)" },
      { name: "trailterm:windowsPackagers", value: "Tauri 2.13.0 (NSIS + WiX 3.14 cached locally)" },
      { name: "trailterm:unixPackagers", value: "Tauri 2.13.0 (macOS DMG; Linux deb + AppImage)" },
    ],
  },
  components,
};

fs.writeFileSync(path.join(outDir, "sbom.cdx.json"), JSON.stringify(sbom, null, 2) + "\n", "utf8");

const noticeLines = [
  `TrailTerm ${versionArg} — Third-Party Software & Resource Notices (DEV-25-08)`,
  `Generated offline from workspace and plugin Cargo locks (${cargoComponents.length} crates) and package-lock.json (${npmComponents.length} npm packages).`,
  "Inventory for review. Check the licenses of distributed components before release.",
  `External AI CLIs / LSPs / runtimes bundled: NONE (DEV-25-07).`,
  "",
  "=== Rust Crates (Cargo.lock, including tree-sitter grammars, rusqlite/SQLite, portable-pty, Tauri) ===",
  ...cargoComponents.map((c) => `- ${c.name} ${c.version} (${c.properties[1].value})`),
  "",
  "=== Frontend Packages (apps/desktop/package-lock.json, including @xterm/xterm, CodeMirror, Sigma, React) ===",
  ...npmComponents.map((c) => {
    const lic = c.licenses?.[0]?.expression ?? "see package metadata";
    const scope = c.properties[1].value === "true" ? "dev" : "runtime";
    return `- ${c.name} ${c.version} [${scope}] (${lic})`;
  }),
  "",
  "=== Application icons and embedded plugin assets ===",
  ...nativeResources.map((r) => `- ${r.name} sha256:${r.hashes[0].content}`),
  ...["xterm", "addon-fit"].map(pkg =>
    `\n=== @xterm/${pkg} ===\n${fs.readFileSync(path.join(repoRoot, "plugins/shared", pkg + "-LICENSE.txt"), "utf8")}`),
  "",
];

fs.writeFileSync(path.join(outDir, "notices.txt"), noticeLines.join("\n"), "utf8");
console.log(
  `SBOM generated: ${cargoComponents.length} Cargo + ${npmComponents.length} npm + ${nativeResources.length} assets -> ${outDir}`,
);
