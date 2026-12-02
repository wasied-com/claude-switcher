// @ts-check
// The "account full" notification, drawn as in the mockup (macOS banner or Windows toast), in its own window: the
// Basculer button works the same way on both systems. Parameters come in the query string, set by the core.
import { applyTheme, fontsReady, invoke, isMac, notifHTML, setHTML } from "./common.js";

const q = new URLSearchParams(location.search);
const box = /** @type {HTMLElement} */ (document.getElementById("toast"));
const kind = q.get("kind") === "win" || (!q.get("kind") && !isMac) ? "win" : "mac";
const target = q.get("target") ?? "";
const STAY_MS = 10_000;

applyTheme(q.get("theme"));
box.className = "stage";
setHTML(box, notifHTML(kind, q.get("full") ?? "", q.get("free") ?? "", Number(q.get("pct") ?? 0)));

let timer = setTimeout(() => invoke("toast_close"), STAY_MS);
const card = /** @type {HTMLElement} */ (box.firstElementChild);
card.addEventListener("mouseenter", () => clearTimeout(timer));
card.addEventListener("mouseleave", () => { timer = setTimeout(() => invoke("toast_close"), STAY_MS); });
document.addEventListener("click", e => {
  const t = /** @type {Element} */ (e.target);
  if (t.closest("[data-switch]")) invoke("toast_switch", { id: target });
  else if (t.closest("[data-close]")) invoke("toast_close");
  else if (t.closest("[data-open]")) invoke("toast_open");
});
fontsReady().then(() => invoke("toast_ready"));
