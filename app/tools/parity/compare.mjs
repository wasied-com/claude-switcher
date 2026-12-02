// Pixel comparison of the real windows with the mockup shots.
//
// A capture of the app is cropped at the top left corner to the size of its mockup shot (the parity window lays
// every state out from that corner), then compared with pixelmatch. Anti-aliased pixels (glyph and curve edges, the
// part each OS smooths its own way) are counted apart: everything else (position, size, colour, spacing, radius,
// shadow) is a layout gap and must be zero.
import fs from "node:fs";
import { PNG } from "pngjs";
import pixelmatch from "pixelmatch";

export const readPng = file => PNG.sync.read(fs.readFileSync(file));
export const writePng = (file, png) => fs.writeFileSync(file, PNG.sync.write(png));

export function crop(png, x, y, width, height) {
  const out = new PNG({ width, height });
  for (let row = 0; row < height; row++) {
    const from = ((y + row) * png.width + x) * 4;
    png.data.copy(out.data, row * width * 4, from, from + width * 4);
  }
  return out;
}

/** Pixelmatch threshold: 0.1 is pixelmatch's default, a colour step a person sees. */
export const THRESHOLD = 0.1;

/**
 * Compares two images of the same size.
 * @returns {{width:number, height:number, layout:number, smoothing:number, ratio:number, diff: PNG}}
 *   layout = pixels that differ and are not anti-aliasing; smoothing = anti-aliased pixels that differ;
 *   ratio = layout / all pixels. In `diff`, layout gaps are red, smoothing differences yellow.
 */
export function compare(reference, actual) {
  if (reference.width !== actual.width || reference.height !== actual.height) {
    throw new Error(`size ${actual.width}x${actual.height} instead of ${reference.width}x${reference.height}`);
  }
  const { width, height } = reference;
  const diff = new PNG({ width, height });
  const layout = pixelmatch(reference.data, actual.data, diff.data, width, height, {
    threshold: THRESHOLD,
    includeAA: false,
    alpha: 0.15,
    aaColor: [255, 196, 0],
    diffColor: [230, 0, 0],
  });
  let smoothing = 0;
  for (let i = 0; i < diff.data.length; i += 4) {
    if (diff.data[i] === 255 && diff.data[i + 1] === 196 && diff.data[i + 2] === 0) smoothing++;
  }
  return { width, height, layout, smoothing, ratio: layout / (width * height), diff };
}

/** Largest centroid move (device pixels) of a glyph that still counts as the same place. */
export const GLYPH_MOVE = 0.25;

/**
 * Compares two images of glyphs drawn by two rasterisers (the tray icon: the app draws it with tiny-skia, the mockup
 * with the OS's text engine). pixelmatch tells anti-aliasing apart on large text but not on a 16-point letter whose
 * hinting snaps a bar to another row: so each glyph (a run of columns holding ink on either side) is measured, and
 * when its ink centroid has moved less than GLYPH_MOVE pixel and its ink weighs the same (within 5 %), its remaining
 * differing pixels that a sub-pixel displacement explains (within the range of the other image's 3x3 neighbourhood)
 * are glyph smoothing (yellow). A glyph that moved, grew or changed weight keeps every gap red, and is listed in
 * `moved`.
 * @returns {ReturnType<typeof compare> & {moved: string[]}}
 */
export function compareGlyphs(reference, actual) {
  const r = compare(reference, actual);
  const { width, height } = r;
  const lum = (png, i) => 0.299 * png.data[i] + 0.587 * png.data[i + 1] + 0.114 * png.data[i + 2];
  const bg = lum(reference, 0);
  const ink = (png, x, y) => Math.abs(lum(png, (y * width + x) * 4) - bg);
  const columns = [];
  for (let x = 0; x < width; x++) {
    let any = false;
    for (let y = 0; y < height && !any; y++) any = ink(reference, x, y) > 8 || ink(actual, x, y) > 8;
    columns.push(any);
  }
  const runs = [];
  for (let x = 0; x < width; x++) {
    if (!columns[x]) continue;
    const start = x;
    while (x + 1 < width && columns[x + 1]) x++;
    runs.push([start, x]);
  }
  const moved = [];
  for (const [x0, x1] of runs) {
    const centroid = png => {
      let w = 0, sx = 0, sy = 0;
      for (let y = 0; y < height; y++) for (let x = x0; x <= x1; x++) { const v = ink(png, x, y); w += v; sx += v * x; sy += v * y; }
      return { w, x: sx / (w || 1), y: sy / (w || 1) };
    };
    const a = centroid(reference), b = centroid(actual);
    const same = Math.abs(a.x - b.x) < GLYPH_MOVE && Math.abs(a.y - b.y) < GLYPH_MOVE && Math.abs(a.w - b.w) <= 0.05 * Math.max(a.w, b.w);
    if (!same) { moved.push(`columns ${x0}-${x1}: moved ${(b.x - a.x).toFixed(2)},${(b.y - a.y).toFixed(2)} px, ink ${(b.w / (a.w || 1)).toFixed(3)}`); continue; }
    for (let y = 0; y < height; y++) {
      for (let x = x0; x <= x1; x++) {
        const i = (y * width + x) * 4;
        if (!(r.diff.data[i] === 230 && r.diff.data[i + 1] === 0 && r.diff.data[i + 2] === 0)) continue;
        // Explained by a sub-pixel displacement: the value lies within the range of the other image's 3x3
        // neighbourhood (an edge drawn a fraction of a pixel away is a blend of its neighbours), give or take 10 %.
        const explained = (from, to) => {
          let lo = Infinity, hi = -Infinity;
          for (let dy = -1; dy <= 1; dy++) for (let dx = -1; dx <= 1; dx++) {
            const nx = x + dx, ny = y + dy;
            if (nx < 0 || ny < 0 || nx >= width || ny >= height) continue;
            const v = lum(to, (ny * width + nx) * 4);
            lo = Math.min(lo, v); hi = Math.max(hi, v);
          }
          const v = lum(from, i);
          return v >= lo - 0.1 * 255 && v <= hi + 0.1 * 255;
        };
        if (explained(reference, actual) && explained(actual, reference)) {
          r.diff.data.set([255, 196, 0], i);
          r.layout--;
          r.smoothing++;
        }
      }
    }
  }
  return { ...r, ratio: r.layout / (width * height), moved };
}

/** Compares a capture of the app with its mockup shot, cropping the capture to the shot. */
export function compareShot(referenceFile, actualFile) {
  const reference = readPng(referenceFile);
  const raw = readPng(actualFile);
  if (raw.width < reference.width || raw.height < reference.height) {
    throw new Error(`capture ${raw.width}x${raw.height} smaller than the shot ${reference.width}x${reference.height}`);
  }
  const actual = crop(raw, 0, 0, reference.width, reference.height);
  return { ...compare(reference, actual), actual };
}

/**
 * Lays an RGBA image (the tray icon, straight alpha) at (x, y) on a canvas of the given size, transparent elsewhere.
 * The mockup tray references are transparent images of the same geometry.
 */
export function place(icon, width, height, x, y) {
  const out = new PNG({ width, height });
  for (let row = 0; row < icon.height; row++) {
    for (let col = 0; col < icon.width; col++) {
      const tx = x + col, ty = y + row;
      if (tx < 0 || ty < 0 || tx >= width || ty >= height) continue;
      const s = (row * icon.width + col) * 4, d = (ty * width + tx) * 4;
      icon.data.copy(out.data, d, s, s + 4);
    }
  }
  return out;
}
