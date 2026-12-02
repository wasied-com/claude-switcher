// Writes the computed version into the files that carry it (tauri.conf.json, Cargo.toml and its lock), for the build only (never committed).
// Usage: node scripts/set-version.mjs 1.4.0
import { readFileSync, writeFileSync } from "node:fs";

import { parseVersion } from "./version.mjs";

const version = process.argv[2] ?? "";
parseVersion(version);
const confFile = new URL("../app/src-tauri/tauri.conf.json", import.meta.url);
const conf = JSON.parse(readFileSync(confFile, "utf8"));
conf.version = version;
writeFileSync(confFile, `${JSON.stringify(conf, null, 2)}\n`);
const cargoFile = new URL("../app/src-tauri/Cargo.toml", import.meta.url);
const cargo = readFileSync(cargoFile, "utf8");
const next = cargo.replace(/^version = "[^"]*"/m, `version = "${version}"`);
if (next === cargo && !cargo.includes(`version = "${version}"`)) throw new Error("no version line in Cargo.toml");
writeFileSync(cargoFile, next);
// The lock records the version of the package itself: it moves with it, so that `cargo build --locked` accepts it.
const lockFile = new URL("../app/src-tauri/Cargo.lock", import.meta.url);
const lock = readFileSync(lockFile, "utf8");
const locked = lock.replace(/(\[\[package\]\]\nname = "claude-switcher"\nversion = )"[^"]*"/, `$1"${version}"`);
if (locked === lock && !lock.includes(`name = "claude-switcher"\nversion = "${version}"`)) {
  throw new Error("claude-switcher is not in Cargo.lock");
}
writeFileSync(lockFile, locked);
console.log(`version ${version}`);
