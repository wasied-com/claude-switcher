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
