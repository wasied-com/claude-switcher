# Parity bench

The real windows of the app against the validated mockup, pixel by pixel, on macOS (WKWebView) and Windows (WebView2).
The only accepted difference is glyph smoothing (each OS rasterises letter edges its own way): any gap of position,
size, colour, spacing, radius or shadow fails the bench.

## What runs

1. `reference.mjs --browser <webkit|chromium> --out <ref>`: opens `design/mockup.html` (the validated mockup with the
   fictional accounts of `src/demo-fixture.json`) in the browser engine of the OS under test (WebKit on macOS, Chromium
   on Windows), at a device scale factor of 2, and captures each `[data-shot]` element plus the tray icon alone
   (`<ref>/tray/`). Inter is served from the app's own copy (`src/fonts/`), so both sides draw the same font files.
2. `run.mjs --app <binary> --reference <ref> --fixture src/demo-fixture.json --out <out>`: starts the app with
   `--parity <out>/raw --fixture <file>`. The app renders the 6 popover states and the 2 notifications, light and dark,
   in its real webview at scale 2 (macOS: `_setOverrideDeviceScaleFactor:` then `takeSnapshotWithConfiguration`;
   Windows: `RasterizationScale = 2` then `CapturePreview`), draws its tray icons, and quits. Each capture is cropped to
   its reference and compared (`compare.mjs`, pixelmatch, threshold 0.1, anti-aliased pixels counted apart).
3. Output: `<out>/diff/<name>.png` (red = layout gap, yellow = glyph smoothing), `<out>/real/<name>.png`,
   `<out>/report.json`; exit 1 on any layout gap.

`tools/measure/idle.mjs --app <binary>` measures the idle CPU and memory of the resident process (target: < 0.1 % CPU,
< 60 MB).

## Where

The CI (`.github/workflows/ci.yml`, GitHub-hosted `macos-15` and `windows-2025`) runs all of it on every push and uploads
`parity-macOS` / `parity-Windows` artifacts (fictional data only: the repository is public). By hand, on either OS:

```
cd app && npm ci && npx tauri build --no-bundle
npx playwright-core install webkit        # chromium on Windows
node tools/parity/reference.mjs --browser webkit --out ../out/reference
node tools/parity/run.mjs --app src-tauri/target/release/claude-switcher --reference ../out/reference \
  --fixture src/demo-fixture.json --out ../out/parity
```

On Windows the binary is `src-tauri\target\release\claude-switcher.exe` and the screen must hold the 840x952 physical
pixel window (1920x1080 or larger).
