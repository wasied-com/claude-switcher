import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { env } from "cloudflare:workers";
import { PASSWORD, call, enroll, freshIp, resetDb } from "./helpers";

beforeEach(resetDb);
afterEach(() => vi.restoreAllMocks());

const sha256Hex = async (s: string) =>
  [...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(s)))].map((b) => b.toString(16).padStart(2, "0")).join("");

describe("POST /v1/devices", () => {
  it("creates a device: 201, random token shown once, only its SHA-256 stored", async () => {
    const r = await call("POST", "/v1/devices", { body: { password: PASSWORD, name: "Camille PC", platform: "Windows" }, ip: freshIp() });
    expect(r.status).toBe(201);
    expect(Object.keys(r.body).sort()).toEqual(["device_id", "device_token"]);
    expect(r.body.device_token).toMatch(/^cst_[A-Za-z0-9_-]{43}$/);
    const row = await env.DB.prepare("SELECT * FROM devices WHERE id = ?").bind(r.body.device_id).first<any>();
    expect(row.token_hash).toBe(await sha256Hex(r.body.device_token));
    expect(JSON.stringify(row)).not.toContain(r.body.device_token);
    expect(row.platform).toBe("windows");
    const other = await call("POST", "/v1/devices", { body: { password: PASSWORD, name: "x", platform: "mac" }, ip: freshIp() });
    expect(other.body.device_token).not.toBe(r.body.device_token);
  });

  it("refuses a wrong password with 401 and a missing/oversized one with 400", async () => {
    const ip = freshIp();
    expect((await call("POST", "/v1/devices", { body: { password: "nope", name: "x", platform: "mac" }, ip })).status).toBe(401);
    expect((await call("POST", "/v1/devices", { body: { name: "x", platform: "mac" }, ip })).body.error).toBe("invalid_request");
    expect((await call("POST", "/v1/devices", { body: { password: "x".repeat(300), name: "x", platform: "mac" }, ip })).status).toBe(400);
    expect((await call("POST", "/v1/devices", { body: { password: PASSWORD, name: "", platform: "mac" }, ip })).status).toBe(400);
    expect((await call("POST", "/v1/devices", { body: { password: PASSWORD, name: "ok", platform: "bad platform!" }, ip })).status).toBe(400);
    expect((await call("POST", "/v1/devices", { body: "not json", ip })).body.error).toBe("invalid_json");
    const n = await env.DB.prepare("SELECT COUNT(*) AS n FROM devices").first<{ n: number }>();
    expect(n?.n).toBe(0);
  });

  it("locks an IP after 5 failures (429 + Retry-After), even with the right password, but not other IPs", async () => {
    const ip = freshIp();
    for (let i = 0; i < 5; i++) {
      expect((await call("POST", "/v1/devices", { body: { password: "wrong" + i, name: "x", platform: "mac" }, ip })).status).toBe(401);
    }
    const locked = await call("POST", "/v1/devices", { body: { password: PASSWORD, name: "x", platform: "mac" }, ip });
    expect(locked.status).toBe(429);
    expect(locked.body.error).toBe("too_many_attempts");
    expect(Number(locked.headers.get("retry-after"))).toBeGreaterThan(0);
    expect(Number(locked.headers.get("retry-after"))).toBeLessThanOrEqual(900);
    expect((await call("POST", "/v1/devices", { body: { password: PASSWORD, name: "x", platform: "mac" }, ip: freshIp() })).status).toBe(201);
  });

  it("forgets failures after 15 minutes and clears them after a success", async () => {
    const ip = freshIp();
    for (let i = 0; i < 5; i++) await call("POST", "/v1/devices", { body: { password: "bad", name: "x", platform: "mac" }, ip });
    expect((await call("POST", "/v1/devices", { body: { password: PASSWORD, name: "x", platform: "mac" }, ip })).status).toBe(429);
    const real = Date.now;
    vi.spyOn(Date, "now").mockImplementation(() => real() + 16 * 60_000);
    expect((await call("POST", "/v1/devices", { body: { password: PASSWORD, name: "x", platform: "mac" }, ip })).status).toBe(201);
    const left = await env.DB.prepare("SELECT COUNT(*) AS n FROM auth_failures").first<{ n: number }>();
    expect(left?.n).toBe(0);
  });

  it("notifies Iris for every new device, with the source token, and never blocks on an Iris failure", async () => {
    const stub = vi.fn(async () => new Response("{}", { status: 200 }));
    vi.stubGlobal("fetch", stub);
    const d = await enroll("Camille PC", "windows");
    expect(stub).toHaveBeenCalledTimes(1);
    const [url, init] = stub.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe("https://iris.test/v1/events");
    const headers = new Headers(init.headers);
    expect(headers.get("authorization")).toBe("Bearer test-iris-token");
    expect(headers.get("user-agent")).toMatch(/claude-switcher-api/);
    const sent = JSON.parse(String(init.body));
    expect(sent).toMatchObject({ severity: "info", audible: true, key: `claude-switcher:device:${d.id}` });
    expect(sent.body).toContain("Camille PC");
    expect(JSON.stringify(sent)).not.toContain(d.token);

    vi.stubGlobal("fetch", vi.fn(async () => { throw new Error("iris down"); }));
    expect((await call("POST", "/v1/devices", { body: { password: PASSWORD, name: "x", platform: "mac" }, ip: freshIp() })).status).toBe(201);
  });

  it("does not call Iris without a source token, nor on a failed enrollment", async () => {
    const stub = vi.fn(async () => new Response("{}"));
    vi.stubGlobal("fetch", stub);
    await call("POST", "/v1/devices", { body: { password: PASSWORD, name: "x", platform: "mac" }, ip: freshIp(), env: { IRIS_TOKEN: undefined } });
    await call("POST", "/v1/devices", { body: { password: "wrong", name: "x", platform: "mac" }, ip: freshIp() });
    expect(stub).not.toHaveBeenCalled();
  });
});

describe("routing", () => {
  it("answers /health and refuses unknown paths and methods", async () => {
    expect((await call("GET", "/health")).body).toMatchObject({ ok: true, commit: "testsha" });
    expect((await call("GET", "/nothing")).status).toBe(404);
    expect((await call("GET", "/v1/devices")).status).toBe(405);
  });
});
