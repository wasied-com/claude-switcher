// Device authentication (Bearer token stored hashed), internal key check, and the brute force guard.
import type { Env } from "./env";
import { HttpError, MINUTE, safeEqual, sha256Hex } from "./util";

export const FAILURE_WINDOW_MS = 15 * MINUTE;
const LIMITS = { password: 5, internal: 10 } as const;
type Kind = keyof typeof LIMITS;

export interface Device {
  id: string;
  name: string;
  platform: string;
}

export async function clientKey(request: Request): Promise<string> {
  const ip = request.headers.get("cf-connecting-ip") ?? "unknown";
  return sha256Hex("ip:" + ip);
}

/** Refuses (429) a client that already failed too often in the last 15 minutes. */
export async function assertNotLocked(env: Env, kind: Kind, ipHash: string, now: number): Promise<void> {
  const since = now - FAILURE_WINDOW_MS;
  const row = await env.DB.prepare("SELECT COUNT(*) AS n, MIN(at) AS oldest FROM auth_failures WHERE kind = ? AND ip_hash = ? AND at > ?")
    .bind(kind, ipHash, since)
    .first<{ n: number; oldest: number | null }>();
  if (row && row.n >= LIMITS[kind]) {
    const retryAfter = Math.max(1, Math.ceil(((row.oldest ?? now) + FAILURE_WINDOW_MS - now) / 1000));
    throw new HttpError(429, "too_many_attempts", { retry_after: retryAfter }, { "retry-after": String(retryAfter) });
  }
}

export async function recordFailure(env: Env, kind: Kind, ipHash: string, now: number): Promise<void> {
  await env.DB.prepare("INSERT INTO auth_failures (ip_hash, kind, at) VALUES (?, ?, ?)").bind(ipHash, kind, now).run();
}

export async function clearFailures(env: Env, kind: Kind, ipHash: string): Promise<void> {
  await env.DB.prepare("DELETE FROM auth_failures WHERE kind = ? AND ip_hash = ?").bind(kind, ipHash).run();
}

/** `Authorization: Bearer <device token>`. Unknown, malformed and revoked tokens all answer the same 401. */
export async function authenticateDevice(env: Env, request: Request, now: number): Promise<Device> {
  const header = request.headers.get("authorization") ?? "";
  const match = /^Bearer (\S{20,200})$/.exec(header);
  if (!match) throw new HttpError(401, "unauthorized");
  const hash = await sha256Hex(match[1] as string);
  const row = await env.DB.prepare("SELECT id, name, platform, last_seen_at FROM devices WHERE token_hash = ? AND revoked_at IS NULL")
    .bind(hash)
    .first<Device & { last_seen_at: number }>();
  if (!row) throw new HttpError(401, "unauthorized");
  if (now - row.last_seen_at > MINUTE) {
    await env.DB.prepare("UPDATE devices SET last_seen_at = ? WHERE id = ?").bind(now, row.id).run();
  }
  return { id: row.id, name: row.name, platform: row.platform };
}

/** `X-Switcher-Key` shared secret of the internal routes. Failures count against the caller's IP. */
export async function requireInternalKey(env: Env, request: Request, now: number): Promise<void> {
  const ipHash = await clientKey(request);
  await assertNotLocked(env, "internal", ipHash, now);
  const given = request.headers.get("x-switcher-key") ?? "";
  if (!env.INTERNAL_KEY || given === "" || !(await safeEqual(given, env.INTERNAL_KEY))) {
    await recordFailure(env, "internal", ipHash, now);
    throw new HttpError(401, "unauthorized");
  }
}
