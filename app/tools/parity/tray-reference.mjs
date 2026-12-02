// Draws the tray references from the mockup itself: the `.mb-item.ours` (macOS menu bar item: ring + usage) and
// `.tb-btn.ours` (Windows taskbar button: ring) of mockup.html, at a device scale factor of 2, on a transparent
// background (the bars and the walls are made transparent), so that only the drawing of the icon is compared.
// The popover and notification references are the mockup shots themselves; the tray icon is drawn by the system bar
// around it, so its own drawing is isolated here.
//
// node tools/parity/tray-reference.mjs --mockup <design/mockup.html> --out <dir> [--chromium <executable>]
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { chromium } from "playwright-core";

const args = process.argv.slice(2);
const opt = name => { const i = args.indexOf(`--${name}`); return i >= 0 ? args[i + 1] : undefined; };
const mockup = opt("mockup");
const out = opt("out");
if (!mockup || !out) {
  console.error("usage: tray-reference.mjs --mockup <mockup.html> --out <dir> [--chromium <executable>]");
  process.exit(2);
}

/** The newest headless Chromium of the Playwright cache (what `chromium.launch()` uses, as for the mockup shots). */
function findChromium() {
  const explicit = opt("chromium") ?? process.env.PARITY_CHROMIUM;
  if (explicit) return explicit;
  const cache = process.env.PLAYWRIGHT_BROWSERS_PATH ?? (process.platform === "darwin"
    ? path.join(os.homedir(), "Library/Caches/ms-playwright")
    : process.platform === "win32"
      ? path.join(process.env.LOCALAPPDATA ?? "", "ms-playwright")
      : path.join(os.homedir(), ".cache/ms-playwright"));
  const builds = fs.readdirSync(cache)
    .filter(d => /^chromium_headless_shell-\d+$/.test(d))
    .sort((a, b) => Number(b.split("-")[1]) - Number(a.split("-")[1]));
  for (const b of builds) {
    for (const dir of fs.readdirSync(path.join(cache, b))) {
      for (const exe of ["chrome-headless-shell", "chrome-headless-shell.exe", "headless_shell", "headless_shell.exe"]) {
        const p = path.join(cache, b, dir, exe);
        if (fs.existsSync(p)) return p;
      }
    }
  }
  throw new Error(`no headless Chromium in ${cache}: pass --chromium`);
}

fs.mkdirSync(out, { recursive: true });
const browser = await chromium.launch({ executablePath: findChromium() });
const page = await browser.newPage({ viewport: { width: 1360, height: 900 }, deviceScaleFactor: 2 });
await page.goto("file://" + path.resolve(mockup));
await page.evaluate(() => document.fonts.ready);
await page.waitForFunction(() => document.fonts.check("700 13px Inter"));
await page.addStyleTag({
  content: `html, body, .band, .stage.wall, .menubar, .mb-item.ours, .taskbar, .tb-btn.ours {
    background: transparent !important; backdrop-filter: none !important; box-shadow: none !important; border-color: transparent !important; }`,
});
for (const theme of ["light", "dark"]) {
  const items = [
    [`[data-shot="${theme}-7-barre-mac"] .mb-item.ours`, `${theme}-7-tray-mac.png`],
    [`[data-shot="${theme}-7-barre-windows"] .tb-btn.ours`, `${theme}-7-tray-windows.png`],
  ];
  for (const [selector, file] of items) {
    const el = await page.$(selector);
    const box = await el.boundingBox();
    await el.screenshot({ path: path.join(out, file), omitBackground: true });
    console.log(file, `${box.width}x${box.height} css px`);
  }
}
await browser.close();
