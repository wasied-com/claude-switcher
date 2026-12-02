// @ts-check
// The popover: list of the accounts, switch in progress, success, first sign-in, error, password.
// Three modes: live (driven by the Rust core), demo (`?demo=<state>`, fixed data, plays the switch like the mockup)
// and parity (`?parity`, renders every state of the mockup one after the other and asks the core to capture them).
import {
  applyTheme, fontsReady, freezeAnimations, invoke, listen, notifHTML, pinAnimations, popHTML, setHTML, settled, tauri, toView,
} from "./common.js";

const params = new URLSearchParams(location.search);
const pop = /** @type {HTMLElement} */ (document.getElementById("pop"));

/**
 * The six popover screens of the mockup, built from the scenario of a fixture. `shot` is the file name of the matching
 * mockup capture (design/shots/<theme>-<shot>.png), the reference of the parity bench.
 */
const SCREENS = {
  list: { shot: "1-liste", make: (/** @type {any} */ sc) => ({ state: "list", active: sc.active }) },
  switching: { shot: "2-bascule", make: (/** @type {any} */ sc) => ({ state: "switching", active: sc.active, target: sc.target }) },
  success: { shot: "3-reussie", make: (/** @type {any} */ sc) => ({ state: "success", active: sc.target, target: sc.target }) },
  password: { shot: "4-mot-de-passe", make: () => ({ state: "lock", typed: false }) },
  "first-login": { shot: "5-connexion", make: (/** @type {any} */ sc) => ({ state: "firstlogin", active: sc.active, target: sc.target, left: 40, progress: 34 }) },
  error: { shot: "6-erreur", make: (/** @type {any} */ sc) => ({ state: "error", active: sc.active, target: sc.target }) },
};
/** `?demo=tray` and `?demo=notification` drive the tray icon and the notification; the popover shows the list. */
const screenOf = (/** @type {string} */ name) => SCREENS[/** @type {keyof typeof SCREENS} */ (name)] ?? SCREENS.list;

/** @type {import("./common.js").View[]} */
let accounts = [];
/** @type {import("./common.js").PopState} */
let state = { state: "list" };
/** @type {Date|null} fixed clock of the demo and parity modes */
let frozenNow = null;
const now = () => frozenNow ?? new Date();

function render() {
  setHTML(pop, popHTML(state, accounts, now()));
}

async function fixture() {
  if (tauri) return invoke("demo_fixture");
  const res = await fetch("demo-fixture.json");
  return res.json();
}

// ---------- Demo: fixed data, the switch plays as in the mockup ----------
async function demo(/** @type {string} */ name) {
  const fx = await fixture();
  frozenNow = new Date(fx.now);
  accounts = fx.accounts.map(toView);
  state = screenOf(name).make(fx.scenario);
  applyTheme(params.get("theme"));
  render();
  document.addEventListener("click", e => {
    const t = /** @type {HTMLElement} */ (e.target);
    if (t.closest("[data-retry]")) return play(state.target ?? "");
    const row = /** @type {HTMLElement|null} */ (t.closest(".row"));
    if (row && state.state === "list" && row.dataset.id !== state.active) play(row.dataset.id ?? "");
  });
  document.addEventListener("submit", e => {
    e.preventDefault();
    state = { state: "list", active: fx.scenario.active };
    render();
  });
}

function play(/** @type {string} */ id) {
  if (state.busy) return;
  const before = state;
  state = { ...before, state: "switching", target: id, busy: true };
  render();
  setTimeout(() => {
    state = { ...before, state: "success", target: id, active: id, busy: true };
    render();
    setTimeout(() => { state = { state: "list", active: id }; render(); }, 1300);
  }, 1700);
}

// ---------- Parity: every mockup state, captured by the core ----------
async function parity() {
  const fx = await fixture();
  frozenNow = new Date(fx.now);
  accounts = fx.accounts.map(toView);
  document.documentElement.classList.add("parity");
  freezeAnimations();
  await fontsReady();
  await invoke("parity_begin");
  const stage = /** @type {HTMLElement} */ (pop.parentElement);
  const byId = (/** @type {string} */ id) => accounts.find(a => a.id === id);
  for (const theme of ["light", "dark"]) {
    applyTheme(theme);
    stage.className = "stage";
    setHTML(stage, `<div class="pop" id="pop"></div>`);
    const card = /** @type {HTMLElement} */ (stage.firstElementChild);
    for (const { shot, make } of Object.values(SCREENS)) {
      state = make(fx.scenario);
      setHTML(card, popHTML(state, accounts, now()));
      pinAnimations();
      await settled();
      await invoke("parity_capture", { name: `${theme}-${shot}` });
    }
    const full = byId(fx.scenario.active), free = byId(fx.scenario.target);
    for (const [kind, suffix] of /** @type {const} */ ([["mac", "mac"], ["win", "windows"]])) {
      stage.className = "stage wall";
      setHTML(stage, notifHTML(kind, full?.local ?? "", free?.local ?? "", free?.used ?? 0));
      pinAnimations();
      await settled();
      await invoke("parity_capture", { name: `${theme}-8-notif-${suffix}` });
    }
    await invoke("parity_tray", { theme });
  }
  await invoke("parity_done");
}

// ---------- Live: driven by the Rust core ----------
/**
 * Snapshot sent by the core (`snapshot` command and `state` event).
 * @typedef {{locked: boolean, accounts: any[], active: string|null, clock: string|null,
 *   op: {kind: string, target?: string, left?: number, progress?: number, message?: string}}} Snap
 */

/** @param {Snap} snap */
function fromSnap(snap) {
  accounts = snap.accounts.map(toView);
  frozenNow = snap.clock ? new Date(snap.clock) : null;
  if (snap.locked) return { state: "lock" };
  const op = snap.op ?? { kind: "idle" };
  const kind = { idle: "list", switching: "switching", firstlogin: "firstlogin", success: "success", error: "error" }[op.kind] ?? "list";
  return { state: kind, active: snap.active, target: op.target, left: op.left, progress: op.progress, message: op.message };
}

async function live() {
  applyTheme(null);
  /** @param {Snap} snap */
  const apply = snap => {
    const next = fromSnap(snap);
    // The lock form is not redrawn while it is on screen: that would drop what is being typed.
    if (next.state === "lock" && state.state === "lock" && pop.querySelector("form")) return;
    state = next;
    render();
  };
  apply(await invoke("snapshot"));
  await listen("state", e => apply(e.payload));

  document.addEventListener("click", e => {
    const t = /** @type {HTMLElement} */ (e.target);
    if (t.closest("[data-retry]")) { invoke("retry"); return; }
    if (t.closest("[data-menu]")) { invoke("open_menu"); return; }
    if (!t.closest(".pop")) { invoke("hide_popover"); return; }
    const row = /** @type {HTMLElement|null} */ (t.closest(".row"));
    if (!row || row.classList.contains("dim") || row.classList.contains("active")) return;
    if (state.state === "list" || state.state === "error") invoke("switch_account", { id: row.dataset.id });
  });
  document.addEventListener("submit", async e => {
    e.preventDefault();
    const form = /** @type {HTMLFormElement} */ (e.target);
    const field = /** @type {HTMLInputElement} */ (form.querySelector("input"));
    const button = /** @type {HTMLButtonElement} */ (form.querySelector("button"));
    if (button.disabled || !field.value) return;
    form.querySelector(".lock-err")?.remove();
    field.classList.remove("bad");
    field.disabled = button.disabled = true;
    setHTML(button, `<svg class="spin" viewBox="0 0 18 18" fill="none"><circle cx="9" cy="9" r="7" stroke="currentColor" stroke-opacity=".18" stroke-width="2"/><path d="M16 9a7 7 0 0 0-7-7" stroke="currentColor" stroke-width="2" stroke-linecap="round"/></svg>`);
    try {
      await invoke("unlock", { password: field.value });
    } catch (err) {
      field.disabled = button.disabled = false;
      button.textContent = "Déverrouiller";
      field.classList.add("bad");
      const p = document.createElement("p");
      p.className = "lock-err";
      p.setAttribute("role", "alert");
      p.textContent = String(err);
      form.appendChild(p);
      field.select();
    }
  });
  document.addEventListener("input", () => {
    pop.querySelector(".lock-err")?.remove();
    pop.querySelector(".field")?.classList.remove("bad");
  });
  document.addEventListener("keydown", e => { if (e.key === "Escape") invoke("hide_popover"); });
  // The relative delays move on while the popover is open.
  setInterval(() => { if (document.visibilityState === "visible" && state.state === "list") render(); }, 30_000);
  document.addEventListener("visibilitychange", () => { if (document.visibilityState === "visible" && state.state === "list") render(); });
  await fontsReady();
  invoke("popover_ready");
}

if (params.has("parity")) parity();
else if (params.has("demo")) demo(params.get("demo") ?? "list");
else if (tauri) live();
else demo("list");
