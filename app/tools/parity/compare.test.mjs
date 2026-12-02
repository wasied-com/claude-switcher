import { test } from "node:test";
import assert from "node:assert/strict";
import { PNG } from "pngjs";
import { compare, crop, place } from "./compare.mjs";

function solid(width, height, rgba) {
  const png = new PNG({ width, height });
  for (let i = 0; i < png.data.length; i += 4) png.data.set(rgba, i);
  return png;
}

test("identical images have no gap", () => {
  const a = solid(20, 10, [10, 20, 30, 255]);
  const r = compare(a, solid(20, 10, [10, 20, 30, 255]));
  assert.equal(r.layout, 0);
  assert.equal(r.ratio, 0);
});

test("a moved block is a layout gap", () => {
  const a = solid(40, 40, [255, 255, 255, 255]);
  const b = solid(40, 40, [255, 255, 255, 255]);
  for (let y = 10; y < 20; y++) for (let x = 10; x < 20; x++) a.data.set([0, 0, 0, 255], (y * 40 + x) * 4);
  for (let y = 10; y < 20; y++) for (let x = 12; x < 22; x++) b.data.set([0, 0, 0, 255], (y * 40 + x) * 4);
  const r = compare(a, b);
  assert.ok(r.layout >= 20, `layout ${r.layout}`);
});

test("a different size is refused", () => {
  assert.throws(() => compare(solid(2, 2, [0, 0, 0, 255]), solid(3, 2, [0, 0, 0, 255])));
});

test("crop and place keep the pixels", () => {
  const a = solid(4, 4, [0, 0, 0, 0]);
  a.data.set([1, 2, 3, 4], (2 * 4 + 3) * 4);
  const c = crop(a, 2, 1, 2, 2);
  assert.deepEqual([...c.data.subarray((1 * 2 + 1) * 4, (1 * 2 + 1) * 4 + 4)], [1, 2, 3, 4]);
  const p = place(c, 5, 5, 1, 1);
  assert.deepEqual([...p.data.subarray((2 * 5 + 2) * 4, (2 * 5 + 2) * 4 + 4)], [1, 2, 3, 4]);
});
