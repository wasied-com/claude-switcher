// The way from a click to the popover on screen carries nothing but the page: a guard on the source of the page.
// Before it tells the core it has drawn (`popover_ready`), the live page may only render from the state the core put
// in it (or, without it, ask for that state once) and wait for its fonts: no backend, keychain or other command
// on the way, and no wait for an event listener. (The speed itself is bounded by tools/measure/popover.mjs.)
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";

const here = path.dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const source = fs.readFileSync(path.join(here, "../../src/popover.js"), "utf8").replace(/\r\n/g, "\n");

function liveUntilReady() {
  const start = source.indexOf("async function live()");
  assert.ok(start >= 0, "live() is in popover.js");
  const ready = source.indexOf('invoke("popover_ready"', start);
  assert.ok(ready > start, "live() calls popover_ready");
  return source.slice(start, ready);
}

test("before popover_ready, the only command is the fallback snapshot", () => {
  const body = liveUntilReady()
    // Handlers declared on the way run later, on a click or a key: they are not on the way.
    .replace(/document\.addEventListener\([\s\S]*?\n {2}\}\);\n/g, "")
    .replace(/document\.addEventListener\([^\n]*\n/g, "");
  const calls = [...body.matchAll(/invoke\("([a-z_]+)"/g)].map(m => m[1]);
  assert.deepEqual(calls, ["snapshot"], `commands before popover_ready: ${calls.join(", ")}`);
  assert.match(body, /__SWITCHER_SNAPSHOT__\s*\?\?\s*await invoke\("snapshot"\)/, "the snapshot is asked only without the injected state");
});

test("before popover_ready, nothing waits for an event listener", () => {
  const body = liveUntilReady();
  assert.doesNotMatch(body, /await\s+listen\(/);
  const awaits = [...body.matchAll(/await\s+([A-Za-z_.]+)\(/g)].map(m => m[1]);
  for (const name of awaits) assert.ok(["invoke", "fontsReady"].includes(name), `await ${name}() on the way to the screen`);
});
