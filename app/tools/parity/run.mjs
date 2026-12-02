// Parity bench: the real windows of the app against the validated mockup, pixel by pixel.
//
//   node tools/parity/run.mjs --app <app binary> --reference <dir> --fixture <fixture.json> [--out <dir>]
//                             [--skip-capture]
//
// The reference directory is made by reference.mjs on the same machine (the mockup rendered by the browser engine of
// the OS: WebKit on macOS, Chromium on Windows), from the same fixture.
//
// 1. Starts the app with `--parity <out>/raw --fixture <file>`: it renders the 6 popover states and the 2
//    notifications of the mockup, light and dark, in its real webview (WKWebView on macOS, WebView2 on Windows) at a
//    device scale factor of 2, captures each one, draws its tray icons, and quits.
// 2. Compares each capture with the mockup shot of the same name, and each tray icon with the tray references
//    (`<reference>/tray/`).
// 3. Writes `<out>/diff/<name>.png` (red = layout gap, yellow = glyph smoothing), `<out>/real/<name>.png` (the
//    capture, cropped like the shot) and `<out>/report.json`, prints one line per state, and fails if any state has a
//    layout gap. Glyph smoothing (each OS rasterises letters its own way) is reported, not failed.
import fs from "node:fs";
import path from "node:path";
import { spawn } from "node:child_process";
import { PNG } from "pngjs";
import { compare, compareShot, place, readPng, writePng } from "./compare.mjs";

const args = process.argv.slice(2);
const opt = name => { const i = args.indexOf(`--${name}`); return i >= 0 ? args[i + 1] : undefined; };
const here = path.dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const out = path.resolve(opt("out") ?? path.join(here, "out"));
const reference = opt("reference") ?? process.env.PARITY_REFERENCE;
const fixture = opt("fixture") ?? process.env.PARITY_FIXTURE;
const app = opt("app") ?? process.env.PARITY_APP;
if (!reference || (!args.includes("--skip-capture") && (!app || !fixture))) {
  console.error("usage: run.mjs --app <binary> --reference <reference dir> --fixture <fixture.json> [--out <dir>] [--skip-capture]");
  process.exit(2);
}

const SHOTS = ["1-liste", "2-bascule", "3-reussie", "4-mot-de-passe", "5-connexion", "6-erreur", "8-notif-mac", "8-notif-windows"];
const THEMES = ["light", "dark"];
const raw = path.join(out, "raw");

async function capture() {
  fs.rmSync(raw, { recursive: true, force: true });
  fs.mkdirSync(raw, { recursive: true });
  await new Promise((resolve, reject) => {
    const child = spawn(app, ["--parity", raw, "--fixture", path.resolve(fixture)], { stdio: "inherit" });
    const timer = setTimeout(() => { child.kill(); reject(new Error("the app did not finish within 180 s")); }, 180_000);
    child.on("exit", code => { clearTimeout(timer); code === 0 ? resolve() : reject(new Error(`the app exited with ${code}`)); });
    child.on("error", reject);
  });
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
 * Tray icon against its mockup reference. The reference is the whole bar item (macOS: 7 px of padding on each side
 * and 22 px high; Windows: 7 px of padding, 40 px high); the app's image is the content, vertically centred in it
 * (macOS draws its status items centred in the bar, Windows its tray icons centred in their button).
 */
function compareTray(theme, kind) {
  const refFile = path.join(reference, "tray", `${theme}-7-tray-${kind}.png`);
  const actFile = path.join(raw, `${theme}-7-tray-${kind}.png`);
  if (!fs.existsSync(refFile) || !fs.existsSync(actFile)) return null;
  const ref = readPng(refFile);
  const icon = readPng(actFile);
  const x = 14;
  const y = Math.round((ref.height - icon.height) / 2);
  const placed = place(icon, ref.width, ref.height, x, y);
  const bg = theme === "dark" ? [0, 0, 0] : [255, 255, 255];
  const r = compare(flatten(ref, bg), flatten(placed, bg));
  return { ...r, actual: flatten(placed, bg) };
}

if (!args.includes("--skip-capture")) await capture();
for (const dir of ["diff", "real"]) fs.mkdirSync(path.join(out, dir), { recursive: true });

const report = {};
const line = (name, r) => {
  report[name] = { width: r.width, height: r.height, layout: r.layout, smoothing: r.smoothing, ratio: r.ratio };
  writePng(path.join(out, "diff", `${name}.png`), r.diff);
  writePng(path.join(out, "real", `${name}.png`), r.actual);
  const pct = (r.ratio * 100).toFixed(3);
  console.log(`${r.layout === 0 ? "OK  " : "GAP "} ${name.padEnd(36)} layout ${String(r.layout).padStart(6)} px (${pct} %)  smoothing ${r.smoothing} px`);
};

for (const theme of THEMES) {
  for (const shot of SHOTS) {
    const name = `${theme}-${shot}`;
    const refFile = path.join(reference, `${name}.png`);
    const actFile = path.join(raw, `${name}.png`);
    if (!fs.existsSync(actFile)) { console.log(`MISS ${name}: no capture`); report[name] = { missing: true }; continue; }
    line(name, compareShot(refFile, actFile));
  }
  for (const kind of ["mac", "windows"]) {
    const r = compareTray(theme, kind);
    if (r) line(`${theme}-7-tray-${kind}`, r);
    else { console.log(`MISS ${theme}-7-tray-${kind}`); report[`${theme}-7-tray-${kind}`] = { missing: true }; }
  }
}
fs.writeFileSync(path.join(out, "report.json"), JSON.stringify(report, null, 2));
const gaps = Object.entries(report).filter(([, r]) => r.missing || r.layout > 0).map(([n]) => n);
console.log(gaps.length ? `\n${gaps.length} state(s) with a layout gap: ${gaps.join(", ")}` : "\nno layout gap");
process.exit(gaps.length ? 1 : 0);
