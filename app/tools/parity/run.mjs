// Parity bench: the real windows of the app against the validated mockup, pixel by pixel.
//
//   node tools/parity/run.mjs --app <app binary> --reference <dir> --fixture <fixture.json> [--out <dir>]
//                             [--mockup <design/mockup.html>] [--skip-capture]
//
// The reference of each window is the mockup itself, rendered by the very same webview as the app (same engine, same
// version, same scale): a browser driven by Playwright ships another WebKit or Chromium build, whose rounding of font
// metrics moves centred text by a device pixel, a gap of engines and not of design. The reference directory, made by
// reference.mjs (the mockup in Playwright's engine), only checks the sizes of the shots.
//
// 1. Serves the mockup (fonts from the app's own copy) on 127.0.0.1 and starts the app with
//    `--parity <out>/raw --fixture <file> --mockup <url>`: it renders the 6 popover states and the 2 notifications
//    of the mockup, light and dark, in its real webview (WKWebView on macOS, WebView2 on Windows) at a device scale
//    factor of 2, captures each one and draws its tray icons; then it opens the mockup page in the same webview and,
//    shot by shot, has it isolate the shot at the top left corner (the page reports the shot's box here), captures it
//    into `<out>/raw/mockup/`, and quits.
// 2. Compares each capture with the mockup shot of the same name, cropped to the shot's box, and the tray icon of
//    this OS with the mockup's bar item.
// 3. Writes `<out>/diff/<name>.png` (red = layout gap, yellow = glyph smoothing), `<out>/real/<name>.png` (the
//    capture, cropped like the shot), `<out>/mockup/<name>.png` (the reference, cropped) and `<out>/report.json`, prints one line per state, and fails if any state has a
//    layout gap. Glyph smoothing (each OS rasterises letters its own way) is reported, not failed.
import fs from "node:fs";
import path from "node:path";
import http from "node:http";
import { spawn } from "node:child_process";
import { PNG } from "pngjs";
import { compare, compareGlyphs, crop, place, readPng, writePng } from "./compare.mjs";

const args = process.argv.slice(2);
const opt = name => { const i = args.indexOf(`--${name}`); return i >= 0 ? args[i + 1] : undefined; };
const here = path.dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const out = path.resolve(opt("out") ?? path.join(here, "out"));
const reference = opt("reference") ?? process.env.PARITY_REFERENCE;
const fixture = opt("fixture") ?? process.env.PARITY_FIXTURE;
const app = opt("app") ?? process.env.PARITY_APP;
const appDir = path.resolve(here, "../..");
const mockup = path.resolve(opt("mockup") ?? path.join(appDir, "../design/mockup.html"));
if (!reference || (!args.includes("--skip-capture") && (!app || !fixture))) {
  console.error("usage: run.mjs --app <binary> --reference <reference dir> --fixture <fixture.json> [--out <dir>] [--skip-capture]");
  process.exit(2);
}

const SHOTS = ["1-liste", "2-bascule", "3-reussie", "4-mot-de-passe", "5-connexion", "6-erreur", "8-notif-mac", "8-notif-windows"];
const THEMES = ["light", "dark"];
const raw = path.join(out, "raw");
const boxesFile = path.join(out, "mockup-boxes.json");

/**
 * The page loads once, tells the bench (`/ready/__page`) once its fonts are in, and exposes `__shot(name)`, which the
 * app calls for each shot (one page for all shots: a navigation per shot let WKWebView hand back the paint of an
 * earlier page). `__shot` undoes the previous isolation, then isolates the named shot at the top left corner: every
 * element off its path is hidden and its ancestors lose their padding, margins and centring (nothing inside the shot
 * changes); it pins the animations at the same instant as the app (common.js `pinAnimations`) and, two frames later,
 * sends the shot's box to the bench (`/ready/<name>`). Animations are frozen as for the shots.
 */
const ISOLATE = `<style>*{animation-play-state:paused!important;animation-delay:-0.3s!important}html,body{overflow:hidden}
html.tray-light{background:#fff!important}html.tray-dark{background:#000!important}
html[class*=tray-] :is(body,.band,.stage.wall,.menubar,.mb-item.ours,.taskbar,.tb-btn.ours){background:transparent!important;
backdrop-filter:none!important;box-shadow:none!important;border-color:transparent!important}</style>
<script>
(() => {
  const touched = [];
  const keep = (el, style) => { touched.push([el, el.getAttribute("style")]); Object.assign(el.style, style); };
  const report = (name, box) => fetch("/ready/" + encodeURIComponent(name), { method: "POST", body: JSON.stringify(box) });
  window.__shot = async name => {
    for (const [el, old] of touched.splice(0).reverse()) old === null ? el.removeAttribute("style") : el.setAttribute("style", old);
    document.documentElement.className = "";
    // A tray icon: the item of the menu bar (macOS) or of the taskbar (Windows), alone on white or black.
    const tray = name.match(/^(light|dark)-7-tray-(mac|windows)$/);
    if (tray) document.documentElement.className = "tray-" + tray[1];
    const el = tray
      ? document.querySelector('[data-shot="' + tray[1] + "-7-barre-" + tray[2] + '"] ' + (tray[2] === "mac" ? ".mb-item.ours" : ".tb-btn.ours"))
      : document.querySelector('[data-shot="' + CSS.escape(name) + '"]');
    if (!el) return report(name, {});
    for (let n = el; n.parentElement; n = n.parentElement) {
      const p = n.parentElement;
      for (const s of p.children) if (s !== n && !["HEAD", "STYLE", "SCRIPT"].includes(s.tagName)) keep(s, { display: "none" });
      keep(p, { margin: "0", padding: "0", border: "0", gap: "0", justifyContent: "flex-start", alignItems: "flex-start",
        position: "static", transform: "none", height: "auto" });
    }
    keep(el, { margin: "0" });
    for (const a of document.getAnimations()) if ("animationName" in a) { a.pause(); a.currentTime = 0; }
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    const b = el.getBoundingClientRect();
    return report(name, { x: b.left, y: b.top, width: b.width, height: b.height });
  };
  addEventListener("load", async () => { await document.fonts.ready; report("__page", {}); });
})();
</script>`;

/** The mockup page, its fonts (the app's copy of the files Google Fonts served) and the boxes the page reports. */
function serve(boxes) {
  const page = fs.readFileSync(mockup, "utf8")
    .replace(/<link[^>]*fonts\.(googleapis|gstatic)\.com[^>]*>\n?/g, "")
    .replace("</head>", `<link href="/fonts.css" rel="stylesheet">\n</head>`)
    .replace("</body>", `${ISOLATE}\n</body>`);
  const server = http.createServer((req, res) => {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    const send = (status, type, body) => { res.writeHead(status, { "content-type": type, "cache-control": "no-store" }); res.end(body); };
    if (url.pathname.startsWith("/ready/")) {
      const name = decodeURIComponent(url.pathname.slice("/ready/".length));
      if (req.method === "POST") {
        let body = "";
        req.on("data", c => { body += c; });
        req.on("end", () => { boxes[name] = JSON.parse(body || "{}"); send(200, "text/plain", "ok"); });
        return;
      }
      return boxes[name] ? send(200, "text/plain", "ready") : send(404, "text/plain", "not yet");
    }
    if (url.pathname === "/mockup.html") return send(200, "text/html; charset=utf-8", page);
    if (url.pathname === "/fonts.css") return send(200, "text/css", fs.readFileSync(path.join(appDir, "src/fonts.css")));
    const font = url.pathname.match(/^\/fonts\/([\w.-]+\.woff2)$/);
    if (font && fs.existsSync(path.join(appDir, "src/fonts", font[1]))) {
      return send(200, "font/woff2", fs.readFileSync(path.join(appDir, "src/fonts", font[1])));
    }
    send(404, "text/plain", "not found");
  });
  return new Promise(resolve => server.listen(0, "127.0.0.1", () => resolve(server)));
}

async function capture() {
  fs.rmSync(raw, { recursive: true, force: true });
  fs.mkdirSync(raw, { recursive: true });
  const boxes = {};
  const server = await serve(boxes);
  const url = `http://127.0.0.1:${server.address().port}/mockup.html`;
  await new Promise((resolve, reject) => {
    const child = spawn(app, ["--parity", raw, "--fixture", path.resolve(fixture), "--mockup", url], { stdio: "inherit" });
    const timer = setTimeout(() => { child.kill(); reject(new Error("the app did not finish within 180 s")); }, 180_000);
    child.on("exit", code => { clearTimeout(timer); code === 0 ? resolve() : reject(new Error(`the app exited with ${code}`)); });
    child.on("error", reject);
  });
  server.close();
  fs.writeFileSync(boxesFile, JSON.stringify(boxes, null, 2));
}

/**
 * One window against its mockup shot, both rendered by the app's webview: the shot's box (CSS pixels, scale 2) is
 * cropped from both captures. The shot must sit at the top left corner and match the size of the Playwright shot.
 */
function compareShot(name, boxes) {
  const box = boxes[name];
  if (!box || box.width === undefined) throw new Error(`${name}: the mockup page never reported this shot`);
  if (box.x !== 0 || box.y !== 0) throw new Error(`${name}: the isolated shot sits at ${box.x},${box.y}, not 0,0`);
  const width = Math.round(box.width * 2), height = Math.round(box.height * 2);
  const playwright = path.join(reference, `${name}.png`);
  if (fs.existsSync(playwright)) {
    const p = readPng(playwright);
    if (p.width !== width || p.height !== height) {
      throw new Error(`${name}: shot ${width}x${height} in the webview, ${p.width}x${p.height} in Playwright`);
    }
  }
  const ref = crop(readPng(path.join(raw, "mockup", `${name}.png`)), 0, 0, width, height);
  const actual = crop(readPng(path.join(raw, `${name}.png`)), 0, 0, width, height);
  writePng(path.join(out, "mockup", `${name}.png`), ref);
  return { ...compare(ref, actual), actual };
}

/** Lays an image with alpha on an opaque background, so that light ink on transparency stays visible. */
function flatten(png, rgb) {
  const outPng = new PNG({ width: png.width, height: png.height });
  for (let i = 0; i < png.data.length; i += 4) {
    const a = png.data[i + 3] / 255;
    for (let k = 0; k < 3; k++) outPng.data[i + k] = Math.round(png.data[i + k] * a + rgb[k] * (1 - a));
    outPng.data[i + 3] = 255;
  }
  return outPng;
}

/**
 * Tray icon against the mockup's bar item, rendered by the same webview (on white or black): the item has 7 px of
 * padding on each side (macOS: 22 px high; Windows: 40 px); the app's image is its content, vertically centred in it
 * (macOS draws its status items centred in the bar, Windows its tray icons centred in their button). Two text
 * engines draw these small glyphs, so they are compared glyph by glyph (compare.mjs `compareGlyphs`): same place and
 * weight, edges free.
 */
function compareTray(name, boxes) {
  const box = boxes[name];
  const actFile = path.join(raw, `${name}.png`);
  if (!box || box.width === undefined || !fs.existsSync(actFile)) return null;
  if (box.x !== 0 || box.y !== 0) throw new Error(`${name}: the isolated tray item sits at ${box.x},${box.y}, not 0,0`);
  const ref = crop(readPng(path.join(raw, "mockup", `${name}.png`)), 0, 0, Math.round(box.width * 2), Math.round(box.height * 2));
  writePng(path.join(out, "mockup", `${name}.png`), ref);
  const icon = readPng(actFile);
  const placed = place(icon, ref.width, ref.height, 14, Math.round((ref.height - icon.height) / 2));
  const bg = name.startsWith("dark") ? [0, 0, 0] : [255, 255, 255];
  const actual = flatten(placed, bg);
  return { ...compareGlyphs(ref, actual), actual };
}

if (!args.includes("--skip-capture")) await capture();
for (const dir of ["diff", "real", "mockup"]) fs.mkdirSync(path.join(out, dir), { recursive: true });
const boxes = JSON.parse(fs.readFileSync(boxesFile, "utf8"));

const report = {};
const line = (name, r) => {
  report[name] = { width: r.width, height: r.height, layout: r.layout, smoothing: r.smoothing, ratio: r.ratio, ...(r.moved?.length && { moved: r.moved }) };
  writePng(path.join(out, "diff", `${name}.png`), r.diff);
  writePng(path.join(out, "real", `${name}.png`), r.actual);
  const pct = (r.ratio * 100).toFixed(3);
  console.log(`${r.layout === 0 ? "OK  " : "GAP "} ${name.padEnd(36)} layout ${String(r.layout).padStart(6)} px (${pct} %)  smoothing ${r.smoothing} px`
    + (r.moved?.length ? `  moved: ${r.moved.join("; ")}` : ""));
};

for (const theme of THEMES) {
  for (const shot of SHOTS) {
    const name = `${theme}-${shot}`;
    const actFile = path.join(raw, `${name}.png`);
    if (!fs.existsSync(actFile)) { console.log(`MISS ${name}: no capture`); report[name] = { missing: true }; continue; }
    line(name, compareShot(name, boxes));
  }
  // The icon of this OS only: the other OS's bar is drawn by the other runner's webview.
  const kind = process.platform === "darwin" ? "mac" : "windows";
  const trayName = `${theme}-7-tray-${kind}`;
  const r = compareTray(trayName, boxes);
  if (r) line(trayName, r);
  else { console.log(`MISS ${trayName}`); report[trayName] = { missing: true }; }
}
fs.writeFileSync(path.join(out, "report.json"), JSON.stringify(report, null, 2));
const gaps = Object.entries(report).filter(([, r]) => r.missing || r.layout > 0).map(([n]) => n);
console.log(gaps.length ? `\n${gaps.length} state(s) with a layout gap: ${gaps.join(", ")}` : "\nno layout gap");
process.exit(gaps.length ? 1 : 0);
