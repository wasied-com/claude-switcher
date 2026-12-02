// Test helpers: calls the Worker directly (so waitUntil work can be awaited) with a chosen client IP.
import { env } from "cloudflare:workers";
import { createExecutionContext, waitOnExecutionContext } from "cloudflare:test";
import worker from "../src/index";

export const PASSWORD = "correct horse battery 4821";
export const KEY = "test-internal-key-7d1f0c2e9b";
export const BASE = "https://switcher.test";

let ipCounter = 0;
/** A client IP never used before (the brute force guard is per IP). */
export const freshIp = (): string => `198.51.100.${(++ipCounter % 250) + 1}`;

export interface Reply {
  status: number;
  body: any;
  headers: Headers;
}

export async function call(
  method: string,
  path: string,
  opts: { body?: unknown; token?: string; key?: string; ip?: string; env?: Record<string, unknown> } = {},
): Promise<Reply> {
  const headers: Record<string, string> = { "cf-connecting-ip": opts.ip ?? "203.0.113.9" };
  if (opts.body !== undefined) headers["content-type"] = "application/json";
  if (opts.token) headers.authorization = `Bearer ${opts.token}`;
  if (opts.key) headers["x-switcher-key"] = opts.key;
  const ctx = createExecutionContext();
  const response = await worker.fetch(
    new Request(BASE + path, {
      method,
      headers,
      body: opts.body === undefined ? null : typeof opts.body === "string" ? opts.body : JSON.stringify(opts.body),
    }),
    { ...env, ...(opts.env ?? {}) } as typeof env,
    ctx,
  );
  await waitOnExecutionContext(ctx);
  const text = await response.text();
  return { status: response.status, body: text ? JSON.parse(text) : null, headers: response.headers };
}

export async function resetDb(): Promise<void> {
  await env.DB.batch(["devices", "auth_failures", "accounts", "login_requests"].map((t) => env.DB.prepare(`DELETE FROM ${t}`)));
}

export async function enroll(name = "Test PC", platform = "windows", ip = freshIp()): Promise<{ id: string; token: string }> {
  const r = await call("POST", "/v1/devices", { body: { password: PASSWORD, name, platform }, ip });
  if (r.status !== 201) throw new Error(`enroll failed: ${r.status}`);
  return { id: r.body.device_id, token: r.body.device_token };
}

export const UUIDS = {
  a: "11111111-1111-4111-8111-111111111111",
  b: "22222222-2222-4222-8222-222222222222",
  c: "33333333-3333-4333-8333-333333333333",
  d: "44444444-4444-4444-8444-444444444444",
};

export function quotaBody(over: Record<string, unknown> = {}, now = Date.now()) {
  return {
    accounts: [
      { id: UUIDS.a, email: "alpha@example.test", weekly_pct: 100, weekly_resets_at: new Date(now + 86_400_000).toISOString(), fetched_at: new Date(now).toISOString() },
      { id: UUIDS.b, email: "spam@example.test", weekly_pct: 20.04, weekly_resets_at: new Date(now + 3 * 86_400_000).toISOString(), fetched_at: new Date(now).toISOString() },
      { id: UUIDS.c, email: "support@example.test", weekly_pct: 0, weekly_resets_at: null, fetched_at: new Date(now).toISOString() },
    ],
    ...over,
  };
}

export const putQuota = (body: unknown = quotaBody(), key: string | null = KEY) => call("PUT", "/v1/internal/quota", { body, ...(key === null ? {} : { key }) });
