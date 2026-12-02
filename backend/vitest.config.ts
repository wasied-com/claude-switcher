// Runs the tests in the real runtime (workerd + D1 from miniflare), migrations applied before each file.
import { pbkdf2Sync } from "node:crypto";
import { fileURLToPath } from "node:url";
import { cloudflareTest, readD1Migrations } from "@cloudflare/vitest-pool-workers";
import { defineConfig } from "vitest/config";

// TEST-ONLY secrets (random, never used anywhere else).
export const TEST_PASSWORD = "correct horse battery 4821";
const salt = Buffer.from("0123456789abcdef");
const b64 = (b: Buffer) => b.toString("base64").replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
const TEST_PASSWORD_HASH = `pbkdf2-sha256$100000$${b64(salt)}$${b64(pbkdf2Sync(TEST_PASSWORD, salt, 100_000, 32, "sha256"))}`;

export default defineConfig(async () => {
  const migrations = await readD1Migrations(fileURLToPath(new URL("./migrations", import.meta.url)));
  return {
    plugins: [
      cloudflareTest({
        wrangler: { configPath: "./wrangler.jsonc" },
        miniflare: {
          bindings: {
            TEST_MIGRATIONS: migrations,
            PASSWORD_HASH: TEST_PASSWORD_HASH,
            INTERNAL_KEY: "test-internal-key-7d1f0c2e9b",
            IRIS_TOKEN: "test-iris-token",
            IRIS_URL: "https://iris.test",
            COMMIT: "testsha",
          },
        },
      }),
    ],
    test: {
      include: ["test/**/*.test.ts"],
      setupFiles: ["./test/setup/apply-migrations.ts", "./test/setup/stub-fetch.ts"],
      testTimeout: 30_000,
      hookTimeout: 30_000,
    },
  };
});
