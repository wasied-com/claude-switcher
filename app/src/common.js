// @ts-check
// Rendering shared by the popover, the notification and the parity bench.
// The markup and the helpers below are ported line for line from the validated mockup (design/mockup.html): the
// mockup is the visual contract, so any change here must keep the parity bench (tools/parity) at zero layout gap.

export const NNBSP = " ";
const DAYS = ["dim.", "lun.", "mar.", "mer.", "jeu.", "ven.", "sam."];

/** @type {any} */
const W = window;
/** Tauri bridge, absent when the page is opened in a plain browser (demo only). */
export const tauri = W.__TAURI__ ?? null;
export const invoke = (/** @type {string} */ cmd, /** @type {any} */ args) =>
  tauri ? tauri.core.invoke(cmd, args) : Promise.reject(new Error("no tauri"));
export const listen = (/** @type {string} */ name, /** @type {(e: any) => void} */ fn) =>
  tauri ? tauri.event.listen(name, fn) : Promise.resolve(() => {});

/**
 * Puts markup into an element. The app's content security policy (`style-src 'self'`) drops the `style` attributes
 * of parsed markup, which the mockup's markup relies on (avatar hue, quota bar width, icon size): they are applied
 * again through the CSSOM, which the policy allows, so the markup stays the mockup's own.
 */
export function setHTML(/** @type {Element} */ el, /** @type {string} */ html) {
  el.innerHTML = html;
  for (const node of el.querySelectorAll("[style]")) {
    const css = node.getAttribute("style") ?? "";
    /** @type {any} */ (node).style.cssText = css;
  }
}

/** Escapes text coming from the backend before it goes into markup. */
export function esc(/** @type {any} */ s) {
  return String(s).replace(/[&<>"']/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c] ?? c);
}

/** Relative delay, as in the mockup: "40 min", "12 h 50", "1 j 13 h", "3 j". */
export function rel(/** @type {Date} */ to, /** @type {Date} */ now) {
  const mins = Math.max(0, Math.round((to.getTime() - now.getTime()) / 60000));
  if (mins < 60) return `${mins} min`;
  if (mins < 24 * 60) {
    const h = Math.floor(mins / 60), m = mins % 60;
    return m ? `${h} h ${String(m).padStart(2, "0")}` : `${h} h`;
  }
  const hours = Math.round(mins / 60), d = Math.floor(hours / 24), h = hours % 24;
  return h ? `${d} j ${h} h` : `${d} j`;
}

/** Absolute time: "16:00" today, "jeu. 16:00" another day. */
export function abs(/** @type {Date} */ to, /** @type {Date} */ now) {
  const hm = `${String(to.getHours()).padStart(2, "0")}:${String(to.getMinutes()).padStart(2, "0")}`;
  return to.toDateString() === now.toDateString() ? hm : `${DAYS[to.getDay()]} ${hm}`;
}

/** Hue of the avatar: the backend colour (a hue or a #rrggbb), else a stable hash of the address. */
export function hueOf(/** @type {any} */ a) {
  if (typeof a.hue === "number") return a.hue;
  if (typeof a.color === "number") return a.color;
  const hex = typeof a.color === "string" && /^#?([0-9a-f]{6})$/i.exec(a.color);
  if (hex) {
    const n = parseInt(hex[1], 16), r = (n >> 16) / 255, g = ((n >> 8) & 255) / 255, b = (n & 255) / 255;
    const max = Math.max(r, g, b), min = Math.min(r, g, b), d = max - min;
    if (!d) return 0;
    const h = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
    return Math.round((h * 60 + 360) % 360);
  }
  let x = 0;
  for (const c of String(a.email ?? a.id)) x = (x * 31 + c.charCodeAt(0)) >>> 0;
  return x % 360;
}

/**
 * Account of the API (`GET /v1/accounts`) to the view model of the mockup.
 * @param {any} a
 */
export function toView(a) {
  const email = String(a.email ?? "");
  const at = email.indexOf("@");
  const local = at > 0 ? email.slice(0, at) : email;
  const domain = at > 0 ? email.slice(at) : "";
  return {
    id: String(a.id),
    local,
    domain,
    initial: (local[0] ?? "?").toUpperCase(),
    hue: hueOf(a),
    used: Math.max(0, Math.min(100, Math.round(Number(a.weekly_pct) || 0))),
    reset: new Date(a.weekly_resets_at),
    stopped: isStopped(a.subscription_status),
  };
}

/** Subscription statuses with which an account can be used ("unknown": not read, kept usable). Same rule as model.rs. */
const USABLE = ["active", "trialing", "past_due", "unknown"];

/** The subscription has stopped (canceled, unpaid...): listed apart, never clickable. A missing or unknown status keeps the account usable. */
export function isStopped(/** @type {any} */ status) {
  const s = typeof status === "string" ? status.trim().toLowerCase() : "";
  return s !== "" && !USABLE.includes(s);
}

/** @typedef {ReturnType<typeof toView>} View */

/** Free accounts first, then full ones, each by reset time (mockup order), then the stopped subscriptions. */
export function sorted(/** @type {View[]} */ accounts) {
  const byReset = (/** @type {View} */ a, /** @type {View} */ b) => a.reset.getTime() - b.reset.getTime();
  const usable = accounts.filter(a => !a.stopped);
  return {
    free: usable.filter(a => a.used < 100).sort(byReset),
    full: usable.filter(a => a.used >= 100).sort(byReset),
    stopped: accounts.filter(a => a.stopped).sort((a, b) => a.local.localeCompare(b.local)),
  };
}

export const ICON = {
  more: `<svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor"><circle cx="3.5" cy="8" r="1.25"/><circle cx="8" cy="8" r="1.25"/><circle cx="12.5" cy="8" r="1.25"/></svg>`,
  spin: `<svg class="spin" viewBox="0 0 18 18" fill="none"><circle cx="9" cy="9" r="7" stroke="currentColor" stroke-opacity=".18" stroke-width="2"/><path d="M16 9a7 7 0 0 0-7-7" stroke="currentColor" stroke-width="2" stroke-linecap="round"/></svg>`,
  check: `<svg width="12" height="12" viewBox="0 0 12 12" fill="none"><path d="M2.5 6.3 4.9 8.6 9.5 3.6" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/></svg>`,
};

/** App glyph: two account discs, the front one taking over the back one. */
export function appIcon(/** @type {number} */ size) {
  return `<span class="appicon" style="width:${size}px;height:${size}px"><svg viewBox="0 0 48 48">
    <circle cx="19" cy="21" r="9" fill="#fff" fill-opacity=".38"/>
    <circle cx="29" cy="27" r="9.5" fill="#fff" stroke="#5A5BD3" stroke-width="2.5"/></svg></span>`;
}

/** Determinate ring of the first sign-in (about a minute), accent coloured. */
export function progRing(/** @type {number} */ pct) {
  const r = 8, c = 2 * Math.PI * r, d = c * pct / 100;
  return `<svg width="20" height="20" viewBox="0 0 20 20" fill="none" style="color:var(--accent)">
    <circle cx="10" cy="10" r="${r}" stroke="var(--track)" stroke-width="2"/>
    <circle cx="10" cy="10" r="${r}" stroke="currentColor" stroke-width="2" stroke-linecap="round"
      stroke-dasharray="${d} ${c}" transform="rotate(-90 10 10)"/></svg>`;
}

export function meter(/** @type {View} */ a) {
  const free = a.used < 100;
  return `<span class="meter ${free ? "free" : ""}"><span class="pct">${a.used}${NNBSP}%</span><span class="bar"><i style="width:${a.used}%"></i></span></span>`;
}

export function line2(/** @type {View} */ a, /** @type {Date} */ now) {
  if (a.used < 100) return `Remise à zéro dans ${rel(a.reset, now)}`;
  return `Libre dans ${rel(a.reset, now)} <span class="abs">· ${abs(a.reset, now)}</span>`;
}

/**
 * Popover state, the same shape as the mockup:
 * state = list | switching | success | firstlogin | error | lock ; target = id of the clicked account.
 * @typedef {{state: string, active?: string|null, target?: string|null, left?: number, progress?: number,
 *   message?: string, typed?: boolean, busy?: boolean, unlockError?: string, unlocking?: boolean}} PopState
 */

export function rowHTML(/** @type {View} */ a, /** @type {PopState} */ s, /** @type {Date} */ now) {
  const isTarget = a.id === s.target && s.state !== "list";
  const isActive = a.id === s.active;
  const dim = (s.state === "switching" || s.state === "firstlogin") && !isTarget;
  let l2 = line2(a, now), right = meter(a), cls = "row";
  if (isTarget && s.state === "switching") { l2 = "Claude redémarre…"; right = ICON.spin; cls += " busy"; }
  if (isTarget && s.state === "success") { right = `<span class="ok">${ICON.check}</span>`; }
  if (isTarget && s.state === "firstlogin") {
    l2 = `Première connexion · ${s.left ?? 40}${NNBSP}s`; cls += " busy";
    right = progRing(s.progress ?? 34);
  }
  if (isTarget && s.state === "error") {
    l2 = `<span>${esc(s.message || "Claude ne s’est pas rouvert")}</span>`;
    right = `<span class="btn" data-retry>Réessayer</span>`;
  }
  if (a.stopped) { l2 = "Abonnement arrêté"; right = ""; cls += " off"; }
  if (isActive) cls += " active";
  if (dim) cls += " dim";
  return `<button class="${cls}" data-id="${esc(a.id)}">
    <span class="av" style="--h:${a.hue}">${esc(a.initial)}</span>
    <span class="mid"><span class="l1"><span class="email">${esc(a.local)}<span class="dom">${esc(a.domain)}</span></span>${isActive ? `<span class="pill">Actif</span>` : ""}</span>
      <span class="l2${isTarget && s.state === "error" ? " err" : ""}">${l2}</span></span>
    <span class="right${isTarget && s.state === "error" ? " wide" : ""}">${right}</span></button>`;
}

export function popHTML(/** @type {PopState} */ s, /** @type {View[]} */ accounts, /** @type {Date} */ now) {
  if (s.state === "lock") {
    const err = s.unlockError ? `<p class="lock-err" role="alert">${esc(s.unlockError)}</p>` : "";
    return `<div class="lock">${appIcon(52)}<h2>Comptes Claude</h2>
      <form data-unlock><input class="field${s.unlockError ? " bad" : ""}" type="password" placeholder="Mot de passe" value="${s.typed ? "••••••••••" : ""}" autocomplete="current-password"${s.unlocking ? " disabled" : ""}>
      <button class="btn primary" type="submit"${s.unlocking ? " disabled" : ""}>${s.unlocking ? ICON.spin : "Déverrouiller"}</button>${err}</form></div>`;
  }
  const { free, full, stopped } = sorted(accounts);
  return `<div class="head"><h1>Comptes Claude</h1><button class="icon-btn" aria-label="Menu" data-menu>${ICON.more}</button></div>
    <div class="list">
      ${free.length ? `<div class="sec">${free.length > 1 ? "Libres" : "Libre"}</div>${free.map(a => rowHTML(a, s, now)).join("")}` : ""}
      ${full.length ? `<div class="sec">Quota atteint</div>${full.map(a => rowHTML(a, s, now)).join("")}` : ""}
      ${stopped.length ? `<div class="sec">Abonnement arrêté</div>${stopped.map(a => rowHTML(a, s, now)).join("")}` : ""}
    </div>`;
}

/**
 * Notification card: macOS banner or Windows toast, as drawn in the mockup.
 * @param {"mac"|"win"} kind
 * @param {string} fullLocal local part of the full account
 * @param {string} freeLocal local part of the free account
 * @param {number} freePct usage of the free account
 */
export function notifHTML(kind, fullLocal, freeLocal, freePct) {
  const txt = `<div class="txt"><span class="nt">${esc(fullLocal)}@ est plein</span><span class="nb">${esc(freeLocal)}@ est libre (<em>${freePct}${NNBSP}%</em>)</span></div>`;
  if (kind === "mac") {
    return `<div class="nmac" data-open>${appIcon(38)}
      ${txt}
      <button class="btn" data-switch>Basculer</button></div>`;
  }
  return `<div class="nwin" data-open>
      <div class="nw-head">${appIcon(16)}<span>Comptes Claude</span><span class="sp"></span>
        <svg width="14" height="14" viewBox="0 0 16 16" fill="currentColor"><circle cx="3.5" cy="8" r="1.1"/><circle cx="8" cy="8" r="1.1"/><circle cx="12.5" cy="8" r="1.1"/></svg>
        <svg data-close width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"><path d="m4.5 4.5 7 7m0-7-7 7"/></svg></div>
      <div class="nw-body">${appIcon(40)}${txt}</div>
      <button class="btn" data-switch>Basculer</button></div>`;
}

/** Light or dark, following the system unless forced (demo, parity). */
export function applyTheme(/** @type {string|null} */ forced) {
  const media = window.matchMedia("(prefers-color-scheme: dark)");
  const set = () => { document.documentElement.dataset.theme = forced || (media.matches ? "dark" : "light"); };
  set();
  if (!forced) media.addEventListener("change", set);
}

export const isMac = /Mac/.test(navigator.userAgent);

/** The beak of the macOS popover (it points at the menu bar icon; Windows has none, as the mockup draws it). */
export const BEAK = `<svg class="beak" width="20" height="10" viewBox="0 0 20 10" aria-hidden="true">
<path class="beak-fill" d="M0 9C4.6 9 6.9 .5 10 .5S15.4 9 20 9V10H0Z"/><path class="beak-line" d="M0 9C4.6 9 6.9 .5 10 .5S15.4 9 20 9"/></svg>`;

document.documentElement.dataset.os = isMac ? "mac" : "win";

/** Waits until Inter is really in use, so that nothing is measured or captured on a fallback font. */
export async function fontsReady() {
  await document.fonts.ready;
  await Promise.all(["400 13px Inter", "500 13px Inter", "600 13px Inter", "700 13px Inter"].map(f => document.fonts.load(f)));
}

/** Freezes the animations in a stable pose, exactly as the mockup capture script did (design/_scratch/shoot.js). */
export function freezeAnimations() {
  // The rule lives in app.css (`html.frozen`): the content security policy drops a <style> element made here.
  document.documentElement.classList.add("frozen");
}

/**
 * Pins every running CSS animation at the same instant (0.3 s in, through the frozen delay): the parity bench
 * renders the mockup the same way (tools/parity/run.mjs), so a spinner or a pop-in is drawn alike on both sides
 * whenever its element was created.
 */
export function pinAnimations() {
  for (const a of document.getAnimations()) {
    if (!("animationName" in a)) continue;
    a.pause();
    a.currentTime = 0;
  }
}

/** Two animation frames: the layout and the paint of the last change are done. */
export const settled = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r(undefined))));
