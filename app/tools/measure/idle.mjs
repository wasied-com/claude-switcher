// Idle cost of the resident app: CPU and memory of the process over a quiet period, popover closed.
//
//   node tools/measure/idle.mjs --app <app binary> [--seconds 120] [--settle 20] [--out <file.json>]
//                               [--max-cpu 0.1] [--max-mb 60]
//
// The app starts as a person would have it after the first day (welcome already seen, start with the session already
// set: the two flags of its data folder are written first), with no backend configured (demo accounts), so that it
// idles with its tray icon, its 5 min refresh timer and no window. After `--settle` seconds, the CPU time and the
// memory of the process are read, again after `--seconds`, and:
//   cpu % = CPU time used during the period / wall time of the period (100 % = one core busy);
//   memory = resident set (macOS `ps` RSS) / the larger of working set and private bytes (Windows: the working set
//   alone can be trimmed by the system and look smaller than what the process holds), at the end, in MB (10^6 bytes).
// Webview processes are listed too (WebView2 children on Windows; on macOS WebKit runs its web content in XPC
// services owned by launchd, counted by name): with the popover closed there should be none.
// Exit 1 when the target is missed (default: < 0.1 % CPU, < 60 MB).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync, spawn } from "node:child_process";

const args = process.argv.slice(2);
const opt = (name, dflt) => { const i = args.indexOf(`--${name}`); return i >= 0 ? args[i + 1] : dflt; };
const app = opt("app");
const seconds = Number(opt("seconds", 120));
const settle = Number(opt("settle", 20));
const maxCpu = Number(opt("max-cpu", 0.1));
const maxMb = Number(opt("max-mb", 60));
const outFile = opt("out");
if (!app) {
  console.error("usage: idle.mjs --app <binary> [--seconds 120] [--settle 20] [--out file.json] [--max-cpu 0.1] [--max-mb 60]");
  process.exit(2);
}

const IDENTIFIER = "net.wasied.claudeswitcher";
const dataDir = process.platform === "darwin"
  ? path.join(os.homedir(), "Library/Application Support", IDENTIFIER)
  : path.join(process.env.APPDATA ?? path.join(os.homedir(), "AppData/Roaming"), IDENTIFIER);
fs.mkdirSync(dataDir, { recursive: true });
for (const flag of ["welcome-shown", "autostart-set"]) fs.writeFileSync(path.join(dataDir, flag), "1");

const sleep = ms => new Promise(r => setTimeout(r, ms));

/** {cpuSeconds, memBytes} of one process. */
function sample(pid) {
  if (process.platform === "win32") {
    const ps = `$p = Get-Process -Id ${pid}; "{0} {1} {2}" -f $p.TotalProcessorTime.TotalSeconds, $p.WorkingSet64, $p.PrivateMemorySize64`;
    const [cpu, ws, priv] = execFileSync("powershell", ["-NoProfile", "-Command", ps], { encoding: "utf8" }).trim().split(/\s+/);
    return { cpuSeconds: Number(cpu.replace(",", ".")), memBytes: Math.max(Number(ws), Number(priv)), workingSet: Number(ws), privateBytes: Number(priv) };
  }
  const [rss, time] = execFileSync("ps", ["-o", "rss=,time=", "-p", String(pid)], { encoding: "utf8" }).trim().split(/\s+/);
  const parts = time.split(":").map(Number);
  const cpuSeconds = parts.reduce((acc, v) => acc * 60 + v, 0);
  return { cpuSeconds, memBytes: Number(rss) * 1024 };
}

/** Webview processes that may belong to the app. */
function webviews(pid) {
  try {
    if (process.platform === "win32") {
      const ps = `@(Get-CimInstance Win32_Process -Filter "ParentProcessId=${pid}" | Select-Object -ExpandProperty Name) -join ","`;
      return execFileSync("powershell", ["-NoProfile", "-Command", ps], { encoding: "utf8" }).trim().split(",").filter(Boolean);
    }
    const list = execFileSync("ps", ["-axo", "comm="], { encoding: "utf8" });
    return list.split("\n").filter(l => /com\.apple\.WebKit\.(WebContent|GPU|Networking)/.test(l)).map(l => path.basename(l.trim()));
  } catch {
    return [];
  }
}

const before = process.platform === "win32" ? [] : webviews(-1);
const child = spawn(app, [], { stdio: "ignore", env: { ...process.env, CLAUDE_SWITCHER_NO_UPDATE: "1" } });
let exited = null;
child.on("exit", code => { exited = code; });
await sleep(settle * 1000);
if (exited !== null) { console.error(`the app exited with ${exited} during the settle time`); process.exit(1); }
const start = sample(child.pid);
const t0 = Date.now();
await sleep(seconds * 1000);
if (exited !== null) { console.error(`the app exited with ${exited} during the measure`); process.exit(1); }
const end = sample(child.pid);
const wall = (Date.now() - t0) / 1000;
const children = webviews(child.pid);
child.kill();

const cpuPct = ((end.cpuSeconds - start.cpuSeconds) / wall) * 100;
const memMb = end.memBytes / 1e6;
const result = {
  os: `${process.platform} ${os.release()}`,
  seconds: Math.round(wall),
  cpuPercent: Number(cpuPct.toFixed(4)),
  cpuSecondsUsed: Number((end.cpuSeconds - start.cpuSeconds).toFixed(3)),
  memoryMB: Number(memMb.toFixed(1)),
  memoryMBAtStart: Number((start.memBytes / 1e6).toFixed(1)),
  ...(end.workingSet !== undefined && {
    workingSetMB: Number((end.workingSet / 1e6).toFixed(1)), privateMB: Number((end.privateBytes / 1e6).toFixed(1)),
  }),
  webviewProcesses: children,
  webviewProcessesBeforeLaunch: before,
  target: { cpuPercent: maxCpu, memoryMB: maxMb },
};
result.ok = result.cpuPercent < maxCpu && result.memoryMB < maxMb;
console.log(JSON.stringify(result, null, 2));
if (outFile) fs.writeFileSync(outFile, JSON.stringify(result, null, 2));
process.exit(result.ok ? 0 : 1);
