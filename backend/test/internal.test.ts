import { beforeEach, describe, expect, it } from "vitest";
import { KEY, call, enroll, resetDb } from "./helpers";
import { verifyPassword, pbkdf2 } from "../src/password";

beforeEach(resetDb);

describe("device revocation", () => {
  it("lists devices, revokes one (204) and then refuses its token everywhere", async () => {
    const keep = await enroll("keep", "macos");
    const gone = await enroll("gone", "windows");
    expect((await call("GET", "/v1/internal/devices")).status).toBe(401);
    const list = await call("GET", "/v1/internal/devices", { key: KEY });
    expect(list.body.devices.map((d: any) => d.name)).toEqual(["keep", "gone"]);
    expect(JSON.stringify(list.body)).not.toContain("token");
    expect((await call("GET", "/v1/accounts", { token: gone.token })).status).toBe(200);

    expect((await call("DELETE", `/v1/internal/devices/${gone.id}`, { key: "wrong" })).status).toBe(401);
    expect((await call("GET", "/v1/accounts", { token: gone.token })).status).toBe(200); // still alive
    expect((await call("DELETE", `/v1/internal/devices/${gone.id}`, { key: KEY })).status).toBe(204);
    expect((await call("GET", "/v1/accounts", { token: gone.token })).status).toBe(401);
    expect((await call("POST", "/v1/login-requests", { body: { account_id: "11111111-1111-4111-8111-111111111111" }, token: gone.token })).status).toBe(401);
    expect((await call("GET", "/v1/accounts", { token: keep.token })).status).toBe(200);
    expect((await call("DELETE", `/v1/internal/devices/${gone.id}`, { key: KEY })).status).toBe(204); // idempotent
    expect((await call("DELETE", "/v1/internal/devices/00000000-0000-4000-8000-000000000000", { key: KEY })).status).toBe(404);
    const after = await call("GET", "/v1/internal/devices", { key: KEY });
    expect(after.body.devices.map((d: any) => d.revoked)).toEqual([false, true]);
  });
});

describe("password hash", () => {
  it("verifies the stored format and rejects malformed values", async () => {
    const salt = new Uint8Array(16).fill(7);
    const b64 = (b: Uint8Array) => btoa(String.fromCharCode(...b)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
    const stored = `pbkdf2-sha256$1000$${b64(salt)}$${b64(await pbkdf2("secret", salt, 1000))}`;
    expect(await verifyPassword("secret", stored)).toBe(true);
    expect(await verifyPassword("Secret", stored)).toBe(false);
    expect(await verifyPassword("secret", "")).toBe(false);
    expect(await verifyPassword("secret", "pbkdf2-sha256$1000$abc")).toBe(false);
    expect(await verifyPassword("secret", `bcrypt$1000$${b64(salt)}$xx`)).toBe(false);
    expect(await verifyPassword("secret", `pbkdf2-sha256$999999$${b64(salt)}$xx`)).toBe(false);
  });
});
