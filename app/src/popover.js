// @ts-check
// The popover: list of the accounts, switch in progress, success, first sign-in, error, password.
// Three modes: live (driven by the Rust core), demo (`?demo=<state>`, fixed data, plays the switch like the mockup)
// and parity (`?parity`, renders every state of the mockup one after the other and asks the core to capture them).
import {
  BEAK, applyTheme, fontsReady, freezeAnimations, invoke, isMac, listen, notifHTML, pinAnimations, popHTML, setHTML, settled, tauri,
  toView,
} from "./common.js";

/** @type {any} */
const W = window;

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

/** Wall clock of now (ms since the Unix epoch): the core puts the page's steps on the timeline of the click. */
const wall = () => performance.timeOrigin + performance.now();

/**
 * The page's own load (navigation timing) on the wall clock: the start of the navigation, the page received, the
 * document parsed. With the core's steps, they tell where a slow opening spends its time.
 * @returns {[string, number][]}
 */
function loadMarks() {
  const t0 = performance.timeOrigin;
  /** @type {any} */
  const nav = performance.getEntriesByType("navigation")[0];
  /** @type {[string, number][]} */
  const out = [["navigation", t0]];
  for (const k of ["fetchStart", "responseEnd", "domInteractive"]) if (nav && nav[k] > 0) out.push([k, t0 + nav[k]]);
  return out;
}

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
  if (tauri) {
    const marks = [...loadMarks(), ["rendered", wall()]];
    fontsReady().then(() => {
      marks.push(["fonts", wall()]);
      return invoke("popover_ready", { height: pop.offsetHeight, marks });
    });
  }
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
    setHTML(stage, `<div class="pop" id="pop"></div>${BEAK}`);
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

/**
 * How the opening is played, as the core places the window: `beak` centre of the beak from the card's left edge (macOS
 * under the menu bar icon, else null), `down` opens from a bar at the top (else up from a taskbar).
 * @typedef {{beak: number|null, down: boolean, mac: boolean}} Placement
 */

/** @param {Placement|null|undefined} p */
function applyPlacement(p) {
  const root = document.documentElement;
  const stage = /** @type {HTMLElement} */ (pop.parentElement);
  const beak = p?.beak ?? null;
  root.dataset.os = p?.mac ?? isMac ? "mac" : "win";
  root.classList.toggle("nobeak", beak === null);
  root.classList.toggle("up", p ? !p.down : !isMac);
  if (beak !== null) stage.style.setProperty("--beak-x", `${beak}px`);
  // The opening grows from the tip of the beak, else from the edge next to the bar.
  stage.style.setProperty("--origin", beak !== null ? `${28 + beak}px 19.5px` : p && !p.down ? "50% 100%" : "50% 28px");
}

/** Plays the opening once the window is on screen (the page was drawn before it showed: no first frame to wait for). */
function playOpen(/** @type {Placement|null|undefined} */ p) {
  const root = document.documentElement;
  applyPlacement(p);
  root.classList.remove("open", "closing");
  void pop.offsetWidth;
  requestAnimationFrame(() => root.classList.add("open"));
}

async function live() {
  const marks = [...loadMarks(), ["script", wall()]];
  const root = document.documentElement;
  root.classList.add("live");
  applyTheme(null);
  /** @param {Snap} snap */
  const apply = snap => {
    const next = fromSnap(snap);
    // The lock form is not redrawn while it is on screen: that would drop what is being typed.
    if (next.state === "lock" && state.state === "lock" && pop.querySelector("form")) return;
    state = next;
    render();
  };
  // First render from the state the core put in the page (no round trip on the way to the screen).
  apply(W.__SWITCHER_SNAPSHOT__ ?? await invoke("snapshot"));
  marks.push(["rendered", wall()]);

  document.addEventListener("click", e => {
    const t = /** @type {HTMLElement} */ (e.target);
    if (t.closest("[data-retry]")) { invoke("retry"); return; }
    if (t.closest("[data-menu]")) { invoke("open_menu"); return; }
    if (!t.closest(".pop")) { invoke("hide_popover"); return; }
    const row = /** @type {HTMLElement|null} */ (t.closest(".row"));
    if (!row || row.classList.contains("dim") || row.classList.contains("off") || row.classList.contains("active")) return;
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

  // Opening and closing of a page already drawn: listened to before the core can send them (not waited for).
  listen("popover-open", e => { if (state.state === "list") render(); playOpen(e.payload); });
  listen("popover-close", () => { root.classList.remove("open"); root.classList.add("closing"); });

  await fontsReady();
  marks.push(["fonts", wall()]);
  // Layout height, not the drawn one: a closing or opening scale must not shrink the window.
  const height = () => pop.offsetHeight;
  let sent = height();
  const placement = await invoke("popover_ready", { height: sent, marks });
  // Nothing back: the page was built ahead of a click and waits hidden; `popover-open` plays it.
  if (placement) playOpen(placement);

  // Everything else comes after the window is on screen.
  listen("state", e => apply(e.payload)).then(() => invoke("snapshot")).then(apply, () => {});
  // The card grows or shrinks with the list: the window follows.
  new ResizeObserver(() => {
    const h = height();
    if (h === sent) return;
    sent = h;
    invoke("popover_resize", { height: h }).then(p => p && applyPlacement(p), () => {});
  }).observe(pop);
}

if (params.has("parity")) parity();
else if (params.has("demo")) demo(params.get("demo") ?? "list");
else if (tauri) live();
else demo("list");
