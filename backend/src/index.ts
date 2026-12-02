import type { Env } from "./env";
import { listAccounts, putQuota } from "./accounts";
import {
  assertNotLocked,
  authenticateDevice,
  clearFailures,
  clientKey,
  recordFailure,
  requireInternalKey,
} from "./auth";
import { notifyIris } from "./iris";
import { attachCode, createLoginRequest, purgeExpired, readLoginRequest } from "./login";
import { verifyPassword } from "./password";
import { HttpError, errorResponse, iso, json, randomToken, readJson, sha256Hex, str } from "./util";

type Handler = (request: Request, env: Env, ctx: ExecutionContext, params: string[]) => Promise<Response>;

const routes: { method: string; pattern: RegExp; handler: Handler }[] = [];
function route(method: string, pattern: string, handler: Handler): void {
  routes.push({ method, pattern: new RegExp(`^${pattern}$`), handler });
}

route("GET", "/health", async (_r, env) => json(200, { ok: true, service: "claude-switcher-api", commit: env.COMMIT }));

// POST /v1/devices: password -> a new device and its token (shown once, stored hashed).
route("POST", "/v1/devices", async (request, env, ctx) => {
  const now = Date.now();
  const ipHash = await clientKey(request);
  await assertNotLocked(env, "password", ipHash, now);
  const body = await readJson(request);
  const password = body.password;
  const name = str(body, "name", 1, 64, /^[^\p{Cc}]+$/u);
  const platform = str(body, "platform", 1, 32, /^[a-z0-9_-]+$/i).toLowerCase();
  if (typeof password !== "string" || password.length === 0 || password.length > 256) {
    throw new HttpError(400, "invalid_request", { field: "password" });
  }
  if (!env.PASSWORD_HASH || !(await verifyPassword(password, env.PASSWORD_HASH))) {
    await recordFailure(env, "password", ipHash, now);
    throw new HttpError(401, "invalid_password");
  }
  await clearFailures(env, "password", ipHash);
  const id = crypto.randomUUID();
  const token = randomToken("cst_");
  await env.DB.prepare("INSERT INTO devices (id, name, platform, token_hash, created_at, last_seen_at) VALUES (?, ?, ?, ?, ?, ?)")
    .bind(id, name, platform, await sha256Hex(token), now, now)
    .run();
  ctx.waitUntil(
    notifyIris(env, {
      key: `claude-switcher:device:${id}`,
      subject: "claude-switcher:new-device",
      severity: "info",
      audible: true, // rings once, no button: nothing to decide in Iris (the device is revoked with the internal route)
      title: "Nouvel appareil connecté",
      body: `Appareil ajouté au changeur de compte Claude : ${name} (${platform}). Révoque-le si ce n'est pas un des tiens.`,
    }),
  );
  return json(201, { device_id: id, device_token: token });
});

route("GET", "/v1/accounts", async (request, env) => {
  const now = Date.now();
  await authenticateDevice(env, request, now);
  const includeStopped = new URL(request.url).searchParams.get("include_stopped") === "1";
  return json(200, await listAccounts(env, now, includeStopped));
});

route("POST", "/v1/login-requests", async (request, env) => {
  const now = Date.now();
  const device = await authenticateDevice(env, request, now);
  return json(201, await createLoginRequest(env, device, await readJson(request), now));
});

route("GET", "/v1/login-requests/([A-Za-z0-9-]{1,64})", async (request, env, _ctx, params) => {
  const now = Date.now();
  const device = await authenticateDevice(env, request, now);
  return json(200, await readLoginRequest(env, device, params[0] as string, now));
});

route("PUT", "/v1/internal/quota", async (request, env) => {
  const now = Date.now();
  await requireInternalKey(env, request, now);
  return json(200, await putQuota(env, await readJson(request), now));
});

route("POST", "/v1/internal/codes", async (request, env) => {
  const now = Date.now();
  await requireInternalKey(env, request, now);
  return json(200, await attachCode(env, await readJson(request), now));
});

route("GET", "/v1/internal/devices", async (request, env) => {
  await requireInternalKey(env, request, Date.now());
  const { results } = await env.DB.prepare(
    "SELECT id, name, platform, created_at, last_seen_at, revoked_at FROM devices ORDER BY created_at",
  ).all<{ id: string; name: string; platform: string; created_at: number; last_seen_at: number; revoked_at: number | null }>();
  return json(200, {
    devices: results.map((d) => ({
      id: d.id,
      name: d.name,
      platform: d.platform,
      created_at: iso(d.created_at),
      last_seen_at: iso(d.last_seen_at),
      revoked: d.revoked_at !== null,
    })),
  });
});

route("DELETE", "/v1/internal/devices/([A-Za-z0-9-]{1,64})", async (request, env, _ctx, params) => {
  const now = Date.now();
  await requireInternalKey(env, request, now);
  const id = params[0] as string;
  const device = await env.DB.prepare("SELECT id FROM devices WHERE id = ?").bind(id).first();
  if (!device) throw new HttpError(404, "not_found");
  await env.DB.prepare("UPDATE devices SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL").bind(now, id).run();
  return new Response(null, { status: 204, headers: { "cache-control": "no-store" } });
});

export default {
  async fetch(request: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    try {
      const path = new URL(request.url).pathname;
      let pathMatched = false;
      for (const r of routes) {
        const m = r.pattern.exec(path);
        if (!m) continue;
        pathMatched = true;
        if (r.method === request.method) return await r.handler(request, env, ctx, m.slice(1));
      }
      throw new HttpError(pathMatched ? 405 : 404, pathMatched ? "method_not_allowed" : "not_found");
    } catch (e) {
      if (e instanceof HttpError) return errorResponse(e);
      console.error("unhandled", e instanceof Error ? e.message : "error"); // message only: never log a request
      return json(500, { error: "internal_error" });
    }
  },
  async scheduled(_event: ScheduledController, env: Env, ctx: ExecutionContext): Promise<void> {
    ctx.waitUntil(purgeExpired(env, Date.now()));
  },
} satisfies ExportedHandler<Env>;
