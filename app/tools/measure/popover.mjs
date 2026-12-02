// Cold opening of the popover: the delay from the click to the window on screen, when its webview has been freed
// (the case of every click after a minute of rest).
//
//   node tools/measure/popover.mjs --app <app binary> [--out <file.json>] [--max-ms 1500] [--median-ms 700]
//                                  [--late] [--gap <seconds between the freeing and the opening, default 1.5>]
//                                  [--runs <openings, default 5>] [--hover <ms the pointer rests on the icon before
//                                  the click; the page is built at the hover>]
//
// The app starts in demo mode (`--demo list`, no backend) with `CLAUDE_SWITCHER_POPOVER_BENCH=<file>`: it frees the
// popover's webview and opens it `runs` times, writes the trace of each opening (core steps and page steps, ms since the
// click) and quits. Exit 1 when an opening did not finish, or when the slowest or the median opening misses its bound.
// The bounds are wide for the CI's virtual machines; the real figures come from the person's computer
// (`popover-trace.json` in the data folder of the app, one per opening).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";

const args = process.argv.slice(2);
const opt = (name, dflt) => { const i = args.indexOf(`--${name}`); return i >= 0 ? args[i + 1] : dflt; };
const app = opt("app");
const maxMs = Number(opt("max-ms", 1500));
const medianMs = Number(opt("median-ms", 700));
const outFile = path.resolve(opt("out", path.join(os.tmpdir(), "popover-bench.json")));
// `--late`: the macOS window stays hidden until its page has drawn (CLAUDE_SWITCHER_POPOVER_EARLY=0), the way of
// 0.1.8 and before, for comparison; by default it is on screen (transparent) while its page loads.
const late = args.includes("--late");
const gap = opt("gap");
const runs = opt("runs");
const hover = opt("hover");
if (!app) {
  console.error("usage: popover.mjs --app <binary> [--out file.json] [--max-ms 1500] [--median-ms 700]");
  process.exit(2);
}

const IDENTIFIER = "net.wasied.claudeswitcher";
const dataDir = process.platform === "darwin"
  ? path.join(os.homedir(), "Library/Application Support", IDENTIFIER)
  : path.join(process.env.APPDATA ?? path.join(os.homedir(), "AppData/Roaming"), IDENTIFIER);
fs.mkdirSync(dataDir, { recursive: true });
for (const flag of ["welcome-shown", "autostart-set"]) fs.writeFileSync(path.join(dataDir, flag), "1");
fs.rmSync(outFile, { force: true });

await new Promise((resolve, reject) => {
  const child = spawn(app, ["--demo", "list"], {
    stdio: "inherit",
    env: {
      ...process.env, CLAUDE_SWITCHER_POPOVER_BENCH: outFile, CLAUDE_SWITCHER_NO_UPDATE: "1",
      ...(late ? { CLAUDE_SWITCHER_POPOVER_EARLY: "0" } : {}), ...(gap ? { CLAUDE_SWITCHER_POPOVER_BENCH_GAP: gap } : {}),
      ...(runs ? { CLAUDE_SWITCHER_POPOVER_BENCH_RUNS: runs } : {}),
      ...(hover ? { CLAUDE_SWITCHER_POPOVER_BENCH_HOVER: hover } : {}),
    },
  });
  const limit = 120_000 + Number(runs ?? 5) * 1000 * Number(gap ?? 0);
  const timer = setTimeout(() => { child.kill(); reject(new Error(`the bench did not finish within ${limit / 1000} s`)); }, limit);
  child.on("exit", () => { clearTimeout(timer); resolve(undefined); });
  child.on("error", reject);
});

const traces = JSON.parse(fs.readFileSync(outFile, "utf8"));
const shown = traces.map(t => t?.steps?.find(s => s[0] === "shown")?.[1] ?? null);
for (const [i, t] of traces.entries()) {
  const steps = [...(t?.steps ?? [])].sort((a, b) => a[1] - b[1]).map(([n, ms]) => `${n} ${Math.round(ms)}`).join(", ");
  console.log(`opening ${i + 1}${t?.cold ? " (cold)" : ""}: ${shown[i] === null ? "NOT SHOWN" : `${Math.round(shown[i])} ms`}  [${steps}]`);
}
const done = shown.filter(v => v !== null).sort((a, b) => a - b);
const median = done.length ? done[Math.floor(done.length / 2)] : Infinity;
const worst = done.length ? done[done.length - 1] : Infinity;
const ok = done.length === traces.length && traces.length > 0 && worst <= maxMs && median <= medianMs;
console.log(`${ok ? "ok  " : "FAIL"} popover cold opening: median ${Math.round(median)} ms (bound ${medianMs}), slowest ${Math.round(worst)} ms (bound ${maxMs}), ${done.length}/${traces.length} shown`);
fs.writeFileSync(outFile, JSON.stringify({ median, worst, maxMs, medianMs, traces }, null, 2));
process.exit(ok ? 0 : 1);
