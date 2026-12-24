# TrailTerm icon

[trailterm.svg](trailterm.svg) is the editable source. On 2026-12-22, Codex
authored the SVG directly for TrailTerm using geometric paths, rectangles and
gradients. The white prompt and mint path ending in a square represent a terminal
and a destination. No prior bitmap, font, stock artwork or external icon set
was used as input. The source and its generated renditions are included under
the repository [MIT license](../../../../LICENSE). This records provenance and
does not constitute trademark clearance.

## Regenerate on Windows

Run from the repository root after `npm --prefix apps/desktop ci`. Use the
locked Tauri CLI (2.13.0 when these files were generated).

```powershell
$icons = 'apps/desktop/src-tauri/icons'
$out = Join-Path 'reports' ('icon-' + [guid]::NewGuid())
node apps/desktop/node_modules/@tauri-apps/cli/tauri.js icon "$icons/trailterm.svg" -o $out
if ($LASTEXITCODE -ne 0) { throw 'Icon export failed' }
foreach ($file in 'icon.png', 'icon.ico', 'icon.icns') {
    Copy-Item -LiteralPath "$out/$file" -Destination "$icons/$file"
}
```

Only commit the SVG and the three desktop renditions alongside this note.
The PNG is 512 × 512 RGBA. The ICO includes 16, 24, 32, 48, 64 and 256 px.
The ICNS targets macOS app and DMG bundles.
The [desktop configuration](../tauri.conf.json) uses all three files. The
[web entry point](../../index.html) uses the PNG. Rebuild the frontend before
bundling. Existing executables and installers retain the artwork they shipped with.
