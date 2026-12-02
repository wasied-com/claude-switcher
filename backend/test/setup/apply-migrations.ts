// Applies the D1 migrations before each test file (idempotent: d1_migrations remembers what ran).
import { applyD1Migrations } from "cloudflare:test";
import { env } from "cloudflare:workers";

await applyD1Migrations(env.DB, env.TEST_MIGRATIONS);
