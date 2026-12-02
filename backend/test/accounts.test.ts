import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { UUIDS, call, enroll, freshIp, putQuota, quotaBody, resetDb, KEY } from "./helpers";

beforeEach(resetDb);
afterEach(() => vi.restoreAllMocks());

describe("PUT /v1/internal/quota", () => {
  it("refuses a missing or wrong internal key with 401 and stores nothing", async () => {
    expect((await putQuota(quotaBody(), null)).status).toBe(401);
    expect((await putQuota(quotaBody(), "wrong-key")).status).toBe(401);
    const d = await enroll();
    expect((await call("PUT", "/v1/internal/quota", { body: quotaBody(), token: d.token })).status).toBe(401); // a device token is not the key
    expect((await call("GET", "/v1/accounts", { token: d.token })).body.accounts).toEqual([]);
  });

  it("locks an IP after 10 wrong keys (429), even with the right key", async () => {
    const ip = freshIp();
    for (let i = 0; i < 10; i++) expect((await call("PUT", "/v1/internal/quota", { body: quotaBody(), key: "bad" + i, ip })).status).toBe(401);
    const locked = await call("PUT", "/v1/internal/quota", { body: quotaBody(), key: KEY, ip });
    expect(locked.status).toBe(429);
    expect(Number(locked.headers.get("retry-after"))).toBeGreaterThan(0);
    expect((await call("PUT", "/v1/internal/quota", { body: quotaBody(), key: KEY, ip: freshIp() })).status).toBe(200);
  });

  it("validates the payload without writing anything on error", async () => {
    const good = quotaBody().accounts;
    const bad: unknown[] = [
      { accounts: [] },
      { accounts: "x" },
      { accounts: [{ ...good[0], weekly_pct: 101 }] },
      { accounts: [{ ...good[0], weekly_pct: -1 }] },
      { accounts: [{ ...good[0], weekly_pct: "50" }] },
      { accounts: [{ ...good[0], email: "not-an-email" }] },
      { accounts: [{ ...good[0], id: "x" }] },
      { accounts: [{ ...good[0], weekly_resets_at: "garbage" }] },
      { accounts: [{ ...good[0], subscription_status: "" }] },
      { accounts: [{ ...good[0], subscription_status: 5 }] },
      { accounts: [{ ...good[0], subscription_status: "x".repeat(33) }] },
      { accounts: [{ ...good[0], subscription_status: "can celed" }] },
      { accounts: [good[0], { ...good[1], id: good[0]!.id }] },
      { accounts: [good[0], { ...good[1], email: good[0]!.email }] },
      { accounts: [good[1], { ...good[0], weekly_pct: 999 }] },
    ];
    for (const b of bad) expect((await putQuota(b)).status).toBe(400);
    expect((await call("PUT", "/v1/internal/quota", { body: "nope", key: KEY })).status).toBe(400);
    const d = await enroll();
    expect((await call("GET", "/v1/accounts", { token: d.token })).body.accounts).toEqual([]);
  });

  it("answers 409 when another account already owns the email", async () => {
    await putQuota();
    const r = await putQuota({ accounts: [{ id: UUIDS.d, email: "alpha@example.test", weekly_pct: 1 }] });
    expect(r.status).toBe(409);
  });

  it("never lets an older measurement overwrite a newer one, and clamps a future fetched_at", async () => {
    const now = Date.now();
    await putQuota(quotaBody({}, now));
    const old = quotaBody({}, now);
    old.accounts[0] = { ...old.accounts[0]!, weekly_pct: 3, fetched_at: new Date(now - 600_000).toISOString() };
    expect((await putQuota(old)).status).toBe(200);
    const d = await enroll();
    const list = (await call("GET", "/v1/accounts", { token: d.token })).body.accounts;
    expect(list.find((a: any) => a.id === UUIDS.a).weekly_pct).toBe(100);
    const future = quotaBody({}, now);
    future.accounts[0] = { ...future.accounts[0]!, fetched_at: new Date(now + 3_600_000).toISOString() };
    await putQuota(future);
    const again = (await call("GET", "/v1/accounts", { token: d.token })).body.accounts[0];
    expect(Date.parse(again.fetched_at)).toBeLessThanOrEqual(Date.now());
  });

  it("replace:true drops the accounts that are not in the list", async () => {
    await putQuota();
    await putQuota({ accounts: [quotaBody().accounts[0]], replace: true });
    const d = await enroll();
    expect((await call("GET", "/v1/accounts", { token: d.token })).body.accounts).toHaveLength(1);
  });
});

describe("subscription_status", () => {
  const statusOf = async (token: string, id: string) =>
    (await call("GET", "/v1/accounts?include_stopped=1", { token })).body.accounts.find((a: any) => a.id === id).subscription_status;

  it("a stopped account is left out unless include_stopped=1; unknown and past_due stay", async () => {
    const body = quotaBody();
    body.accounts[0] = { ...body.accounts[0]!, subscription_status: "canceled" } as any;
    body.accounts[1] = { ...body.accounts[1]!, subscription_status: "past_due" } as any;
    expect((await putQuota(body)).status).toBe(200);
    const d = await enroll();
    const ids = async (path: string) => (await call("GET", path, { token: d.token })).body.accounts.map((a: any) => a.id);
    const plain = await ids("/v1/accounts");
    expect(plain).not.toContain(UUIDS.a);
    expect(plain).toContain(UUIDS.b);
    expect(plain).toContain(UUIDS.c);
    expect(await ids("/v1/accounts?include_stopped=1")).toContain(UUIDS.a);
    expect(await statusOf(d.token, UUIDS.a)).toBe("canceled");
  });

  it("is stored as published, lowercased, and shown by GET /v1/accounts", async () => {
    const body = quotaBody();
    body.accounts[0] = { ...body.accounts[0]!, subscription_status: "trialing" } as any;
    body.accounts[1] = { ...body.accounts[1]!, subscription_status: "Past_Due" } as any;
    expect((await putQuota(body)).status).toBe(200);
    const d = await enroll();
    expect(await statusOf(d.token, UUIDS.a)).toBe("trialing");
    expect(await statusOf(d.token, UUIDS.b)).toBe("past_due");
    expect(await statusOf(d.token, UUIDS.c)).toBe("unknown"); // absent on a new row
  });

  it("an entry without the field keeps the stored value; an explicit unknown overwrites it", async () => {
    const d = await enroll();
    const withStatus = quotaBody();
    withStatus.accounts[0] = { ...withStatus.accounts[0]!, subscription_status: "active" } as any;
    await putQuota(withStatus);
    expect(await statusOf(d.token, UUIDS.a)).toBe("active");
    await putQuota(quotaBody());
    expect(await statusOf(d.token, UUIDS.a)).toBe("active");
    const unknown = quotaBody();
    unknown.accounts[0] = { ...unknown.accounts[0]!, subscription_status: "unknown" } as any;
    await putQuota(unknown);
    expect(await statusOf(d.token, UUIDS.a)).toBe("unknown");
  });

  it("is updated even when the usage reading of the entry is older than the stored one", async () => {
    const d = await enroll();
    await putQuota(quotaBody());
    expect(await statusOf(d.token, UUIDS.a)).toBe("unknown");
    const older = quotaBody({}, Date.now() - 3_600_000);
    older.accounts[0] = { ...older.accounts[0]!, weekly_pct: 1, subscription_status: "trialing" } as any;
    await putQuota(older);
    const a = (await call("GET", "/v1/accounts", { token: d.token })).body.accounts.find((x: any) => x.id === UUIDS.a);
    expect(a.weekly_pct).toBe(100); // the older usage is still ignored
    expect(a.subscription_status).toBe("trialing");
  });
});

describe("stopped subscriptions are hidden from GET /v1/accounts", () => {
  it("serves active, trialing, past_due and unknown accounts, never a stopped one", async () => {
    const statuses = ["canceled", "unpaid", "incomplete_expired", "paused", "active", "trialing", "past_due", undefined];
    const accounts = statuses.map((status, i) => ({
      id: "0000000" + i + "-0000-4000-8000-000000000000",
      email: "acct" + i + "@example.com",
      weekly_pct: 10,
      ...(status ? { subscription_status: status } : {}),
    }));
    expect((await putQuota({ accounts })).status).toBe(200);
    const d = await enroll();
    const list = (await call("GET", "/v1/accounts", { token: d.token })).body.accounts;
    expect(list.map((a: any) => a.email)).toEqual(["acct4@example.com", "acct5@example.com", "acct6@example.com", "acct7@example.com"]);
    expect(list.map((a: any) => a.subscription_status)).toEqual(["active", "trialing", "past_due", "unknown"]);
    // the account comes back as soon as the publisher reports a running subscription again
    accounts[0] = { ...accounts[0]!, subscription_status: "active" } as any;
    await putQuota({ accounts });
    const again = (await call("GET", "/v1/accounts", { token: d.token })).body.accounts;
    expect(again.map((a: any) => a.email)).toContain("acct0@example.com");
  });
});

describe("GET /v1/accounts", () => {
  it("requires a valid device token", async () => {
    await putQuota();
    expect((await call("GET", "/v1/accounts")).status).toBe(401);
    expect((await call("GET", "/v1/accounts", { token: "cst_" + "x".repeat(43) })).status).toBe(401);
    expect((await call("GET", "/v1/accounts", { token: "short" })).status).toBe(401);
  });

  it("returns exactly the contract fields, in publisher order, with distinct colors and initials", async () => {
    await putQuota();
    const d = await enroll();
    const r = await call("GET", "/v1/accounts", { token: d.token });
    expect(r.status).toBe(200);
    expect(Object.keys(r.body).sort()).toEqual(["accounts", "generated_at"]);
    expect(Date.parse(r.body.generated_at)).not.toBeNaN();
    const accounts = r.body.accounts;
    expect(accounts.map((a: any) => a.email)).toEqual(["alpha@example.test", "spam@example.test", "support@example.test"]);
    for (const a of accounts) {
      expect(Object.keys(a).sort()).toEqual(["color", "email", "fetched_at", "id", "initials", "label", "stale", "subscription_status", "weekly_pct", "weekly_resets_at"]);
      expect(a.color).toMatch(/^#[0-9a-f]{6}$/);
      expect(a.stale).toBe(false);
      expect(a.subscription_status).toBe("unknown"); // never published: unknown, not stopped
    }
    expect(new Set(accounts.map((a: any) => a.color)).size).toBe(3);
    expect(accounts.map((a: any) => a.initials)).toEqual(["A", "SP", "SU"]); // spam and support share the first letter
    expect(accounts.map((a: any) => a.label)).toEqual(["alpha", "spam", "support"]);
    expect(accounts[1].weekly_pct).toBe(20);
    expect(accounts[2].weekly_resets_at).toBeNull();
    expect(accounts[0].weekly_resets_at).toMatch(/Z$/);
    expect(r.headers.get("cache-control")).toBe("no-store");
  });

  it("flags a measurement older than 15 minutes as stale", async () => {
    const now = Date.now();
    const body = quotaBody({}, now);
    body.accounts[0] = { ...body.accounts[0]!, fetched_at: new Date(now - 16 * 60_000).toISOString() };
    body.accounts[1] = { ...body.accounts[1]!, fetched_at: new Date(now - 14 * 60_000).toISOString() };
    await putQuota(body);
    const d = await enroll();
    const list = (await call("GET", "/v1/accounts", { token: d.token })).body.accounts;
    expect(list.map((a: any) => a.stale)).toEqual([true, false, false]);
  });

  it("keeps a color stable across republishes and exposes no billing or token field", async () => {
    await putQuota();
    const d = await enroll();
    const before = (await call("GET", "/v1/accounts", { token: d.token })).body.accounts.map((a: any) => a.color);
    const reordered = quotaBody();
    reordered.accounts.reverse();
    await putQuota(reordered);
    const after = (await call("GET", "/v1/accounts", { token: d.token })).body.accounts;
    expect(after.map((a: any) => a.email)).toEqual(["support@example.test", "spam@example.test", "alpha@example.test"]);
    expect(after.map((a: any) => a.color).reverse()).toEqual(before);
    const text = JSON.stringify(after);
    for (const word of ["token", "cookie", "billing", "dollar", "spend", "password"]) expect(text).not.toContain(word);
  });
});
