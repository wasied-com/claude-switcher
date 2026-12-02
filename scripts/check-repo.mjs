// Static checks of the repository, run by the CI before any build:
//   - the pages of the app load no inline script or style (the CSP of the windows forbids them) and name existing files;
//   - no long dash (U+2013, U+2014) in any text of the repository;
//   - no e-mail address and no secret-looking value in any text of the repository (it is public);
//   - every action of a workflow is pinned to a commit;
//   - the release workflow stores no file in the artifact storage of GitHub (capped for the organisation): jobs hand
//     files over through the draft release instead (the CI workflow may upload its captures).
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const problems = [];

const pages = path.join(root, "app", "src");
for (const name of readdirSync(pages).filter((n) => n.endsWith(".html"))) {
  const page = readFileSync(path.join(pages, name), "utf8");
  if (/<script(?![^>]*\bsrc=)[^>]*>/i.test(page)) problems.push(`app/src/${name}: inline <script>`);
  if (/<style\b|\sstyle="/i.test(page)) problems.push(`app/src/${name}: inline style`);
  for (const [, ref] of page.matchAll(/\b(?:src|href)="([^"#:]+)"/g)) {
    if (!existsSync(path.join(pages, ref))) problems.push(`app/src/${name} names a missing file: ${ref}`);
  }
}

const SKIP = new Set([".git", "node_modules", "target", "dist", "icons", "fixtures", "gen", "design", "out"]);
const TEXT = /\.(rs|toml|json|mjs|js|css|html|md|yml|yaml|svg|py|ps1|ts|plist)$/;
// Addresses that are allowed: documentation and test domains, and the noreply form of GitHub.
const MAIL = /[A-Za-z0-9._%+-]+@([A-Za-z0-9-]+\.)+[A-Za-z]{2,}/g;
const MAIL_OK = /@(([a-z0-9-]+\.)*test|example\.(com|org|net)|users\.noreply\.github\.com|localhost|\dx\.png)$/i;
// Built from pieces so that this file never matches its own patterns.
const SECRET = new RegExp("-----BEGIN [A-Z ]*PRIVATE " + "KEY-----|\\bghp_[A-Za-z0-9]{20,}|\\bAKIA[0-9A-Z]{16}\\b|\\bsk-[A-Za-z0-9]{32,}");
function walk(dir) {
  for (const name of readdirSync(dir)) {
    if (SKIP.has(name)) continue;
    const full = path.join(dir, name);
    if (statSync(full).isDirectory()) {
      walk(full);
      continue;
    }
    if (!TEXT.test(name) || name === "package-lock.json" || name === "Cargo.lock") continue;
    const text = readFileSync(full, "utf8");
    const rel = path.relative(root, full);
    if (/[\u2013\u2014]/.test(text)) problems.push(`${rel}: long dash (use "-")`);
    if (SECRET.test(text)) problems.push(`${rel}: looks like a secret`);
    for (const m of text.matchAll(MAIL)) {
      if (!MAIL_OK.test(m[0])) problems.push(`${rel}: e-mail address ***${m[0].replace(/^[^@]*/, "")}`);
    }
  }
}
walk(root);

// Split so that this file never matches its own pattern.
const ARTIFACT_ACTION = new RegExp("actions/(upload|download)-" + "artifact");
const workflows = path.join(root, ".github", "workflows");
for (const name of readdirSync(workflows)) {
  const text = readFileSync(path.join(workflows, name), "utf8");
  if (name === "release.yml" && ARTIFACT_ACTION.test(text)) {
    problems.push(`.github/workflows/${name}: GitHub artifact action (keep files on the runner or in the release)`);
  }
  for (const [, ref] of text.matchAll(/^\s*-?\s*uses:\s*(\S+)/gm)) {
    if (ref.startsWith("./")) continue;
    if (!/@[0-9a-f]{40}$/.test(ref)) problems.push(`.github/workflows/${name}: ${ref} is not pinned to a commit`);
  }
}

for (const problem of problems) console.error(`FAIL ${problem}`);
console.log(problems.length === 0 ? "ok   repository checks" : `${problems.length} problem(s)`);
process.exit(problems.length === 0 ? 0 : 1);
