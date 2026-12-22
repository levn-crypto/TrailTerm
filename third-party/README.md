# Distribution notices

TrailTerm code uses the [MIT license](../LICENSE). The files under `licenses/` retain their upstream terms. Keep the copyright, attribution, license and applicable source information with each distribution.

## Generate from a native build

Use Python 3.11+, the repository Rust toolchain, a populated Cargo cache and, for desktop, a clean `npm ci --ignore-scripts` in `apps/desktop`. Run these commands from the repository root on the same host and target as the release build.

```powershell
python scripts/third_party.py desktop reports/desktop-licenses
python scripts/third_party.py trailterm-db reports/plugin-db
python scripts/third_party.py trailterm-ssh reports/plugin-ssh
python scripts/third_party.py trailterm-jumpserver reports/plugin-jumpserver
python -B -m unittest discover -s scripts -p test_plugin_release.py
```

Each directory receives `THIRD-PARTY-NOTICES.txt`. The Windows release script stages the desktop and proxy notices for the Tauri bundle and includes them in the release checksums. Distribute LICENSE.txt, THIRD-PARTY-NOTICES.txt and MPL-SOURCES.zip alongside loose desktop executables. The source ZIP contains the original gzip-compressed Cargo archives, verified against Cargo.lock. Generation requires the standard Cargo registry cache. The DB packaging script and all plugin release workflows include the plugin-specific file. The publisher regenerates it before upload and compares the bytes inside the ZIP.

## Scope

* The generator follows normal Cargo edges for each native target and includes release features for the desktop. It includes proc macros conservatively. The desktop also includes the proxy and locked production npm dependencies. DB and desktop include the SQLite source notice. SSH and JumpServer include pinned xterm assets.
* The desktop inventory includes Microsoft WebView2 Loader license and notice files from [Microsoft.Web.WebView2 1.0.3800.47](https://www.nuget.org/packages/Microsoft.Web.WebView2/1.0.3800.47). The static libraries in the Rust wrapper were compared to the NuGet archive. See [recorded hashes](webview2.json).
* Each Cargo entry links to an exact source archive. For [MPL-2.0](https://www.mozilla.org/en-US/MPL/2.0/) dependencies, keep matching sources available and check the links before shipping. Publish the corresponding modified covered source if shipping local changes. The current inventory assumes unmodified upstream packages.
* The separate CycloneDX inventory includes development and other platform packages. Neither inventory determines the exact linked bytes or covers every external installer dependency. Review generated code, additional native libraries, bundled runtimes and installer components when changing the build.

## Review upgrades

1. Read the upstream package metadata, actual license files, additional notices and nested material. Review AND and OR expressions and record the applicable terms. Multiple texts can be included for a dual-licensed package.
2. For missing root texts, check the release archive and its recorded upstream revision. [Supplements](supplements.json) map exact versions to sources and SHA-256 of the local text. The selectors source header specifies MPL-2.0. The standard text here comes from cssparser 0.38.0. The delegate supplement uses its MIT option.
3. For embedded assets, compare both plugins against the locked npm packages and their licenses before updating [embedded hashes](embedded.json). Recheck the SDK archive, library hashes and notice texts for WebView2 upgrades.
4. Regenerate the notices, inspect the packaged files, verify source availability and test the final ZIP or installer. Use a new release version whenever the bytes change.
