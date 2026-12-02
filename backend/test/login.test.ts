import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { env } from "cloudflare:workers";
import { createExecutionContext, waitOnExecutionContext } from "cloudflare:test";
import worker from "../src/index";
import { KEY, UUIDS, call, enroll, putQuota, resetDb } from "./helpers";

beforeEach(async () => {
  await resetDb();
  await putQuota();
});
afterEach(() => vi.restoreAllMocks());

const ALPHA = "alpha@example.test";
const postCode = (email: string, code: string, receivedAt: unknown, key = KEY) =>
  call("POST", "/v1/internal/codes", { body: { email, code, received_at: receivedAt }, key });
const later = (ms = 2000) => new Date(Date.now() + ms).toISOString();

async function request(token: string, account = UUIDS.a) {
  const r = await call("POST", "/v1/login-requests", { body: { account_id: account }, token });
  expect(r.status).toBe(201);
  return r.body as { request_id: string; since: string };
}

describe("login requests", () => {
  it("needs a device token and a known account", async () => {
    expect((await call("POST", "/v1/login-requests", { body: { account_id: UUIDS.a } })).status).toBe(401);
    const d = await enroll();
    expect((await call("POST", "/v1/login-requests", { body: { account_id: UUIDS.d }, token: d.token })).status).toBe(404);
    expect((await call("POST", "/v1/login-requests", { body: {}, token: d.token })).status).toBe(400);
    expect((await call("GET", "/v1/login-requests/" + UUIDS.a, { token: d.token })).status).toBe(404);
  });

  it("goes pending -> ready (code once) -> expired, and the code is erased from the database", async () => {
    const d = await enroll();
    const { request_id, since } = await request(d.token);
    expect(Date.parse(since)).not.toBeNaN();
    expect((await call("GET", `/v1/login-requests/${request_id}`, { token: d.token })).body).toEqual({ status: "pending" });
    const attach = await postCode(ALPHA, "482913", later());
    expect(attach.body).toEqual({ attached: true, request_id });
    const first = await call("GET", `/v1/login-requests/${request_id}`, { token: d.token });
    expect(first.body).toEqual({ status: "ready", code: "482913" });
    const second = await call("GET", `/v1/login-requests/${request_id}`, { token: d.token });
    expect(second.body).toEqual({ status: "expired" });
    expect(JSON.stringify(second.body)).not.toContain("482913");
    const row = await env.DB.prepare("SELECT code FROM login_requests WHERE id = ?").bind(request_id).first<{ code: string | null }>();
    expect(row?.code).toBeNull();
  });

  it("hands the code to only one of two simultaneous readers", async () => {
    const d = await enroll();
    const { request_id } = await request(d.token);
    await postCode(ALPHA, "111222", later());
    const replies = await Promise.all([1, 2, 3, 4].map(() => call("GET", `/v1/login-requests/${request_id}`, { token: d.token })));
    expect(replies.filter((r) => r.body.status === "ready")).toHaveLength(1);
    expect(replies.filter((r) => r.body.code !== undefined)).toHaveLength(1);
  });

  it("expires after 10 minutes and never serves the code of an expired request", async () => {
    const d = await enroll();
    const { request_id } = await request(d.token);
    await postCode(ALPHA, "333444", later());
    const real = Date.now;
    vi.spyOn(Date, "now").mockImplementation(() => real() + 10 * 60_000 + 1000);
    const r = await call("GET", `/v1/login-requests/${request_id}`, { token: d.token });
    expect(r.body).toEqual({ status: "expired" });
    const row = await env.DB.prepare("SELECT code FROM login_requests WHERE id = ?").bind(request_id).first<{ code: string | null }>();
    expect(row?.code).toBeNull();
    // a code arriving after expiry is not attached to it
    const d2 = await enroll();
    const fresh = await request(d2.token);
    vi.spyOn(Date, "now").mockImplementation(() => real() + 21 * 60_000);
    expect((await postCode(ALPHA, "555666", new Date(real() + 21 * 60_000).toISOString())).body).toMatchObject({ attached: false, reason: "no_pending_request" });
    expect((await call("GET", `/v1/login-requests/${fresh.request_id}`, { token: d2.token })).body).toEqual({ status: "expired" });
  });

  it("still serves a code that is 9 minutes old", async () => {
    const d = await enroll();
    const { request_id } = await request(d.token);
    await postCode(ALPHA, "777888", later());
    const real = Date.now;
    vi.spyOn(Date, "now").mockImplementation(() => real() + 9 * 60_000);
    expect((await call("GET", `/v1/login-requests/${request_id}`, { token: d.token })).body).toEqual({ status: "ready", code: "777888" });
  });

  it("does not let another device read the request", async () => {
    const d1 = await enroll("one");
    const d2 = await enroll("two");
    const { request_id } = await request(d1.token);
    await postCode(ALPHA, "999000", later());
    expect((await call("GET", `/v1/login-requests/${request_id}`, { token: d2.token })).status).toBe(404);
    expect((await call("GET", `/v1/login-requests/${request_id}`, { token: d1.token })).body.code).toBe("999000");
  });

  it("limits a device to 10 login requests per hour", async () => {
    const d = await enroll();
    for (let i = 0; i < 10; i++) await request(d.token);
    const r = await call("POST", "/v1/login-requests", { body: { account_id: UUIDS.a }, token: d.token });
    expect(r.status).toBe(429);
    expect(r.headers.get("retry-after")).toBeTruthy();
    const other = await enroll("other");
    expect((await call("POST", "/v1/login-requests", { body: { account_id: UUIDS.a }, token: other.token })).status).toBe(201);
  });
});

describe("POST /v1/internal/codes", () => {
  it("refuses a wrong or missing key", async () => {
    const d = await enroll();
    const { request_id } = await request(d.token);
    expect((await postCode(ALPHA, "123456", later(), "wrong")).status).toBe(401);
    expect((await call("POST", "/v1/internal/codes", { body: { email: ALPHA, code: "123456", received_at: later() } })).status).toBe(401);
    expect((await call("GET", `/v1/login-requests/${request_id}`, { token: d.token })).body).toEqual({ status: "pending" });
  });

  it("attaches to the most recent pending request of that account whose since <= received_at", async () => {
    const d = await enroll();
    const first = await request(d.token);
    await new Promise((r) => setTimeout(r, 15));
    const second = await request(d.token);
    const bravo = await request(d.token, UUIDS.b); // another account: untouched
    const at = later();
    expect((await postCode(ALPHA.toUpperCase(), "246810", at)).body).toEqual({ attached: true, request_id: second.request_id });
    expect((await call("GET", `/v1/login-requests/${first.request_id}`, { token: d.token })).body.status).toBe("pending");
    expect((await call("GET", `/v1/login-requests/${bravo.request_id}`, { token: d.token })).body.status).toBe("pending");
    // a second code goes to the next most recent pending one (the first request)
    expect((await postCode(ALPHA, "135791", at)).body).toEqual({ attached: true, request_id: first.request_id });
    expect((await postCode(ALPHA, "000000", at)).body).toMatchObject({ attached: false });
  });

  it("ignores a code received before the request existed, an unknown email, and bad input", async () => {
    const d = await enroll();
    const { request_id } = await request(d.token);
    expect((await postCode(ALPHA, "121212", new Date(Date.now() - 60_000).toISOString())).body).toMatchObject({ attached: false, reason: "no_pending_request" });
    expect((await postCode("nobody@example.test", "121212", later())).body).toMatchObject({ attached: false, reason: "unknown_account" });
    expect((await postCode(ALPHA, "12 12", later())).status).toBe(400);
    expect((await postCode(ALPHA, "121212", "yesterday")).status).toBe(400);
    expect((await postCode("not-an-email", "121212", later())).status).toBe(400);
    expect((await call("GET", `/v1/login-requests/${request_id}`, { token: d.token })).body).toEqual({ status: "pending" });
  });

  it("accepts received_at as epoch seconds or milliseconds", async () => {
    const d = await enroll();
    await request(d.token);
    expect((await postCode(ALPHA, "202020", Math.floor(Date.now() / 1000) + 2)).body.attached).toBe(true);
    await request(d.token);
    expect((await postCode(ALPHA, "303030", Date.now() + 2000)).body.attached).toBe(true);
  });
});

describe("scheduled purge", () => {
  it("erases codes of expired requests", async () => {
    const d = await enroll();
    const { request_id } = await request(d.token);
    await postCode(ALPHA, "404040", later());
    const real = Date.now;
    vi.spyOn(Date, "now").mockImplementation(() => real() + 11 * 60_000);
    const ctx = createExecutionContext();
    await worker.scheduled({} as ScheduledController, env, ctx);
    await waitOnExecutionContext(ctx);
    const row = await env.DB.prepare("SELECT code FROM login_requests WHERE id = ?").bind(request_id).first<{ code: string | null }>();
    expect(row?.code).toBeNull();
  });
});
