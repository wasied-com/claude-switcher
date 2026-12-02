// One-time login codes: a client asks for a code (login request), the relay posts the code it read from the mail,
// the client reads it exactly once. Codes live 10 minutes at most.
import type { Env } from "./env";
import type { Device } from "./auth";
import { HttpError, MINUTE, iso, parseInstant, str } from "./util";

export const REQUEST_TTL_MS = 10 * MINUTE;
const REQUESTS_PER_HOUR = 10;

/** Erases the code of every expired request (a code must not outlive its request) and drops old rows. */
export async function purgeExpired(env: Env, now: number): Promise<void> {
  await env.DB.batch([
    env.DB.prepare("UPDATE login_requests SET code = NULL WHERE code IS NOT NULL AND expires_at <= ?").bind(now),
    env.DB.prepare("DELETE FROM login_requests WHERE expires_at <= ?").bind(now - 24 * 60 * MINUTE),
    env.DB.prepare("DELETE FROM auth_failures WHERE at <= ?").bind(now - 24 * 60 * MINUTE),
  ]);
}

export async function createLoginRequest(env: Env, device: Device, body: Record<string, unknown>, now: number) {
  const accountId = str(body, "account_id", 8, 64, /^[A-Za-z0-9-]+$/).toLowerCase();
  const account = await env.DB.prepare("SELECT id FROM accounts WHERE id = ?").bind(accountId).first();
  if (!account) throw new HttpError(404, "unknown_account");
  const recent = await env.DB.prepare("SELECT COUNT(*) AS n FROM login_requests WHERE device_id = ? AND since > ?")
    .bind(device.id, now - 60 * MINUTE)
    .first<{ n: number }>();
  if ((recent?.n ?? 0) >= REQUESTS_PER_HOUR) {
    throw new HttpError(429, "too_many_requests", { retry_after: 600 }, { "retry-after": "600" });
  }
  const id = crypto.randomUUID();
  await env.DB.prepare("INSERT INTO login_requests (id, account_id, device_id, since, expires_at) VALUES (?, ?, ?, ?, ?)")
    .bind(id, accountId, device.id, now, now + REQUEST_TTL_MS)
    .run();
  await purgeExpired(env, now);
  return { request_id: id, since: iso(now) };
}

interface RequestRow {
  id: string;
  expires_at: number;
  code: string | null;
  consumed_at: number | null;
}

/** pending | ready (code returned ONCE, then erased) | expired (also: already read). */
export async function readLoginRequest(env: Env, device: Device, id: string, now: number) {
  const row = await env.DB.prepare("SELECT id, expires_at, code, consumed_at FROM login_requests WHERE id = ? AND device_id = ?")
    .bind(id, device.id)
    .first<RequestRow>();
  if (!row) throw new HttpError(404, "not_found");
  if (row.consumed_at !== null || row.expires_at <= now) {
    if (row.code !== null) await env.DB.prepare("UPDATE login_requests SET code = NULL WHERE id = ?").bind(id).run();
    return { status: "expired" as const };
  }
  if (row.code === null) return { status: "pending" as const };
  // Compare-and-swap: of two simultaneous readers only one flips consumed_at (changes === 1) and gets the code.
  // The code is erased in the same transaction, so it never stays readable once taken.
  const [flip] = await env.DB.batch([
    env.DB.prepare("UPDATE login_requests SET consumed_at = ? WHERE id = ? AND code IS NOT NULL AND consumed_at IS NULL AND expires_at > ?").bind(now, id, now),
    env.DB.prepare("UPDATE login_requests SET code = NULL WHERE id = ? AND consumed_at IS NOT NULL").bind(id),
  ]);
  if (flip?.meta.changes === 1) return { status: "ready" as const, code: row.code };
  return { status: "expired" as const };
}

/** POST /v1/internal/codes: attaches a code to the most recent pending request of the account with since <= received_at. */
export async function attachCode(env: Env, body: Record<string, unknown>, now: number) {
  const email = str(body, "email", 3, 254, /^[^\s@]+@[^\s@]+$/).toLowerCase();
  const code = str(body, "code", 3, 64, /^[A-Za-z0-9-]+$/);
  const receivedAt = parseInstant(body.received_at);
  if (receivedAt === null) throw new HttpError(400, "invalid_request", { field: "received_at" });
  const account = await env.DB.prepare("SELECT id FROM accounts WHERE email = ?").bind(email).first<{ id: string }>();
  if (!account) return { attached: false, reason: "unknown_account" };
  const request = await env.DB.prepare(
    `SELECT id FROM login_requests
     WHERE account_id = ? AND code IS NULL AND consumed_at IS NULL AND expires_at > ? AND since <= ?
     ORDER BY since DESC LIMIT 1`,
  )
    .bind(account.id, now, receivedAt)
    .first<{ id: string }>();
  if (!request) return { attached: false, reason: "no_pending_request" };
  const updated = await env.DB.prepare("UPDATE login_requests SET code = ?, code_at = ? WHERE id = ? AND code IS NULL")
    .bind(code, now, request.id)
    .run();
  if (updated.meta.changes !== 1) return { attached: false, reason: "no_pending_request" };
  return { attached: true, request_id: request.id };
}
