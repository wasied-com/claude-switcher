// Accounts and their weekly usage: published by the Mac mini (PUT /v1/internal/quota), read by the clients.
import type { Env } from "./env";
import { HttpError, MINUTE, iso, parseInstant, str } from "./util";

export const STALE_AFTER_MS = 15 * MINUTE;
const HUES = [18, 222, 272, 190, 332, 42, 150, 300]; // palette of the mockup, then extra hues; assigned once per account
const MAX_ACCOUNTS = 50;
// Statuses of an account whose subscription runs (or is not known): only these are served to the clients.
// Anything else (canceled, unpaid, incomplete_expired, paused, ...) is hidden, so installed apps need no update.
export const SERVED_STATUSES = ["active", "trialing", "past_due", "unknown", ""] as const;

interface AccountRow {
  id: string;
  email: string;
  label: string;
  color_hue: number;
  weekly_pct: number;
  weekly_resets_at: number | null;
  fetched_at: number;
  subscription_status: string;
}

function hslToHex(h: number, s: number, l: number): string {
  const a = s * Math.min(l, 1 - l);
  const f = (n: number) => {
    const k = (n + h / 30) % 12;
    const c = l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1));
    return Math.round(255 * c).toString(16).padStart(2, "0");
  };
  return `#${f(0)}${f(8)}${f(4)}`;
}

/** 1 letter, or 2 when another account starts with the same letter. */
export function initialsFor(rows: Pick<AccountRow, "id" | "label">[]): Map<string, string> {
  const clean = (label: string) => label.replace(/[^\p{L}\p{N}]/gu, "").toUpperCase() || "?";
  const firstCounts = new Map<string, number>();
  for (const r of rows) {
    const first = clean(r.label).slice(0, 1);
    firstCounts.set(first, (firstCounts.get(first) ?? 0) + 1);
  }
  const out = new Map<string, string>();
  for (const r of rows) {
    const c = clean(r.label);
    out.set(r.id, (firstCounts.get(c.slice(0, 1)) ?? 0) > 1 ? c.slice(0, 2) : c.slice(0, 1));
  }
  return out;
}

/** Stopped accounts (any status outside SERVED_STATUSES) are left out unless the client asks (`?include_stopped=1`, for clients that show them greyed). */
export async function listAccounts(env: Env, now: number, includeStopped = false) {
  const { results: all } = await env.DB.prepare(
    "SELECT id, email, label, color_hue, weekly_pct, weekly_resets_at, fetched_at, subscription_status FROM accounts ORDER BY sort_order, email",
  ).all<AccountRow>();
  const served: readonly string[] = SERVED_STATUSES;
  const results = includeStopped ? all : all.filter((r) => served.includes(r.subscription_status));
  const initials = initialsFor(results);
  return {
    generated_at: iso(now),
    accounts: results.map((r) => ({
      id: r.id,
      email: r.email,
      label: r.label,
      initials: initials.get(r.id) as string,
      color: hslToHex(r.color_hue, 0.6, 0.5),
      weekly_pct: r.weekly_pct,
      weekly_resets_at: iso(r.weekly_resets_at),
      fetched_at: iso(r.fetched_at),
      stale: now - r.fetched_at > STALE_AFTER_MS,
      subscription_status: r.subscription_status,
    })),
  };
}

interface QuotaEntry {
  id: string;
  email: string;
  label: string;
  weeklyPct: number;
  resetsAt: number | null;
  fetchedAt: number;
  subscriptionStatus: string | null; // null = not sent: keep the stored value ('unknown' for a new row)
}

function parseEntry(raw: unknown, now: number): QuotaEntry {
  if (typeof raw !== "object" || raw === null) throw new HttpError(400, "invalid_request", { field: "accounts" });
  const o = raw as Record<string, unknown>;
  const id = str(o, "id", 8, 64, /^[A-Za-z0-9-]+$/).toLowerCase();
  const email = str(o, "email", 3, 254, /^[^\s@]+@[^\s@]+$/).toLowerCase();
  const label = o.label === undefined || o.label === null ? (email.split("@")[0] as string) : str(o, "label", 1, 30);
  const pct = o.weekly_pct;
  if (typeof pct !== "number" || !Number.isFinite(pct) || pct < 0 || pct > 100) {
    throw new HttpError(400, "invalid_request", { field: "weekly_pct" });
  }
  let resetsAt: number | null = null;
  if (o.weekly_resets_at !== undefined && o.weekly_resets_at !== null && o.weekly_resets_at !== "") {
    resetsAt = parseInstant(o.weekly_resets_at);
    if (resetsAt === null) throw new HttpError(400, "invalid_request", { field: "weekly_resets_at" });
  }
  let fetchedAt = now;
  if (o.fetched_at !== undefined && o.fetched_at !== null) {
    const parsed = parseInstant(o.fetched_at);
    if (parsed === null) throw new HttpError(400, "invalid_request", { field: "fetched_at" });
    fetchedAt = Math.min(parsed, now); // a measurement cannot come from the future
  }
  let subscriptionStatus: string | null = null;
  if (o.subscription_status !== undefined && o.subscription_status !== null) {
    subscriptionStatus = str(o, "subscription_status", 1, 32, /^[A-Za-z0-9_-]+$/).toLowerCase();
  }
  return { id, email, label, weeklyPct: Math.round(pct * 10) / 10, resetsAt, fetchedAt, subscriptionStatus };
}

/** PUT /v1/internal/quota: validates everything first, then upserts atomically. `replace: true` drops absent accounts. */
export async function putQuota(env: Env, body: Record<string, unknown>, now: number) {
  const list = body.accounts;
  if (!Array.isArray(list) || list.length < 1 || list.length > MAX_ACCOUNTS) {
    throw new HttpError(400, "invalid_request", { field: "accounts" });
  }
  const entries = list.map((e) => parseEntry(e, now));
  if (new Set(entries.map((e) => e.id)).size !== entries.length || new Set(entries.map((e) => e.email)).size !== entries.length) {
    throw new HttpError(400, "invalid_request", { field: "accounts" });
  }
  const { results: existing } = await env.DB.prepare("SELECT id, color_hue FROM accounts").all<{ id: string; color_hue: number }>();
  const used = new Set(existing.map((r) => r.color_hue));
  const known = new Set(existing.map((r) => r.id));
  const upsert = env.DB.prepare(
    `INSERT INTO accounts (id, email, label, color_hue, sort_order, weekly_pct, weekly_resets_at, fetched_at, updated_at, subscription_status)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, COALESCE(?, 'unknown'))
     ON CONFLICT(id) DO UPDATE SET email = excluded.email, label = excluded.label, sort_order = excluded.sort_order,
       weekly_pct = excluded.weekly_pct, weekly_resets_at = excluded.weekly_resets_at, fetched_at = excluded.fetched_at,
       updated_at = excluded.updated_at
     WHERE excluded.fetched_at >= accounts.fetched_at`,
  );
  const setStatus = env.DB.prepare("UPDATE accounts SET subscription_status = ? WHERE id = ?");
  const statements: D1PreparedStatement[] = [];
  entries.forEach((e, index) => {
    let hue = 0;
    if (!known.has(e.id)) {
      hue = HUES.find((h) => !used.has(h)) ?? (used.size * 47) % 360;
      used.add(hue);
    }
    statements.push(upsert.bind(e.id, e.email, e.label, hue, index, e.weeklyPct, e.resetsAt, e.fetchedAt, now, e.subscriptionStatus));
    // Not part of the usage measurement: applied even when the (cached) usage reading is older than the stored one.
    if (e.subscriptionStatus !== null) statements.push(setStatus.bind(e.subscriptionStatus, e.id));
  });
  if (body.replace === true) {
    const marks = entries.map(() => "?").join(", ");
    statements.push(env.DB.prepare(`DELETE FROM accounts WHERE id NOT IN (${marks})`).bind(...entries.map((e) => e.id)));
  }
  try {
    await env.DB.batch(statements);
  } catch (e) {
    if (String(e).includes("UNIQUE")) throw new HttpError(409, "email_conflict");
    throw e;
  }
  return { ok: true, count: entries.length };
}
