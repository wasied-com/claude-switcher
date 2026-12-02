// The references of the parity bench, rendered from the mockup itself on the machine that runs the bench.
//
//   node tools/parity/reference.mjs --browser <webkit|chromium> [--mockup <design/mockup.html>] --out <dir>
//
// The repository's copy of the validated mockup (design/mockup.html: the same file with the fictional accounts of
// src/demo-fixture.json in place of the real ones) is opened by Playwright with the engine of the OS under test
// (WebKit on macOS, against WKWebView; Chromium on Windows, against WebView2), at a device scale factor of 2, and:
// - every `[data-shot]` element is captured as `<out>/<shot>.png`, exactly as the mockup shots were made
//   (same viewport, same animation freeze as the capture script of the validated shots);
// - the tray icon of the mockup (`.mb-item.ours`, macOS menu bar item; `.tb-btn.ours`, Windows taskbar button) is
//   captured alone on a transparent background as `<out>/tray/<theme>-7-tray-<mac|windows>.png`.
// The mockup asks Google Fonts for Inter: the request is answered with the copy the app embeds (src/fonts.css and
// src/fonts/, the files Google Fonts served to the mockup), so that both sides draw the very same font files.
import fs from "node:fs";
import path from "node:path";
import { chromium, webkit } from "playwright-core";

const args = process.argv.slice(2);
const opt = name => { const i = args.indexOf(`--${name}`); return i >= 0 ? args[i + 1] : undefined; };
const here = path.dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const appDir = path.resolve(here, "../..");
const mockup = path.resolve(opt("mockup") ?? path.join(appDir, "../design/mockup.html"));
const out = opt("out");
const engineName = opt("browser") ?? (process.platform === "darwin" ? "webkit" : "chromium");
if (!out || !["webkit", "chromium"].includes(engineName)) {
  console.error("usage: reference.mjs --browser <webkit|chromium> [--mockup <mockup.html>] --out <dir>");
  process.exit(2);
}

const FONT_HOST = "https://fonts.gstatic.com/claude-switcher/";
const fontsCss = fs.readFileSync(path.join(appDir, "src/fonts.css"), "utf8").replaceAll("url(fonts/", `url(${FONT_HOST}`);

async function open(browser) {
  const context = await browser.newContext({ viewport: { width: 1360, height: 900 }, deviceScaleFactor: 2 });
  await context.route("https://fonts.googleapis.com/**", route =>
    route.fulfill({ status: 200, contentType: "text/css", headers: { "access-control-allow-origin": "*" }, body: fontsCss }));
  await context.route("https://fonts.gstatic.com/**", route => {
    const name = path.basename(new URL(route.request().url()).pathname);
    const file = path.join(appDir, "src/fonts", name);
    if (!fs.existsSync(file)) return route.fulfill({ status: 404, body: "" });
    return route.fulfill({
      status: 200, contentType: "font/woff2", headers: { "access-control-allow-origin": "*" }, body: fs.readFileSync(file),
    });
  });
  const page = await context.newPage();
  const url = new URL("file://");
  url.pathname = mockup.replaceAll("\\", "/").replace(/^([A-Za-z]:)/, "/$1");
  await page.goto(url.href);
  await page.evaluate(() => document.fonts.ready);
  await page.waitForFunction(() => ["400", "500", "600", "700"].every(w => document.fonts.check(`${w} 13px Inter`)));
  return page;
}

fs.mkdirSync(path.join(out, "tray"), { recursive: true });
const browser = await (engineName === "webkit" ? webkit : chromium).launch();

// 1. The shots, as the validated mockup shots were made.
let page = await open(browser);
await page.addStyleTag({ content: "*{animation-play-state:paused!important;animation-delay:-0.3s!important}" });
// A real window starts at a whole pixel; a shot of the mockup page may not (its place depends on the text around it),
// and WebKit and Chromium snap glyph baselines to device pixels on their own, so the same text can land one device
// pixel apart. Each shot is moved by its fraction of a pixel (relative offset, layout untouched) to a whole pixel.
const moved = await page.$$eval("[data-shot]", els => els.map(el => {
  const r = el.getBoundingClientRect();
  const x = r.left + scrollX, y = r.top + scrollY;
  const dx = Math.round(x) - x, dy = Math.round(y) - y;
  if (getComputedStyle(el).position === "static") el.style.position = "relative";
  el.style.left = `${(parseFloat(getComputedStyle(el).left) || 0) + dx}px`;
  el.style.top = `${(parseFloat(getComputedStyle(el).top) || 0) + dy}px`;
  return dx || dy ? `${el.getAttribute("data-shot")} ${dx.toFixed(3)},${dy.toFixed(3)}` : null;
}).filter(Boolean));
console.log(`shots moved to a whole pixel: ${moved.length ? moved.join("; ") : "none"}`);
const shots = await page.$$("[data-shot]");
for (const el of shots) {
  const name = await el.getAttribute("data-shot");
  await el.screenshot({ path: path.join(out, `${name}.png`) });
}
console.log(`${engineName} ${browser.version()}: ${shots.length} shots`);
await page.context().close();

// 2. The tray icons alone, on a transparent background.
page = await open(browser);
await page.addStyleTag({
  content: `html, body, .band, .stage.wall, .menubar, .mb-item.ours, .taskbar, .tb-btn.ours {
    background: transparent !important; backdrop-filter: none !important; box-shadow: none !important; border-color: transparent !important; }`,
});
for (const theme of ["light", "dark"]) {
  for (const [selector, kind] of [[".mb-item.ours", "mac"], [".tb-btn.ours", "windows"]]) {
    const el = await page.$(`[data-shot="${theme}-7-barre-${kind}"] ${selector}`);
    if (!el) throw new Error(`${theme} ${kind}: no tray item in the mockup`);
    await el.screenshot({ path: path.join(out, "tray", `${theme}-7-tray-${kind}.png`), omitBackground: true });
  }
}
await browser.close();
