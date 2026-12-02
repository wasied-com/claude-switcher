// Prints the PASSWORD_HASH secret for a password given in the environment (never as an argument):
//   PASSWORD='...' node scripts/hash-password.mjs | npx wrangler secret put PASSWORD_HASH
import { pbkdf2Sync, randomBytes } from "node:crypto";

const password = process.env.PASSWORD;
if (!password) {
  console.error("PASSWORD environment variable required");
  process.exit(1);
}
const iterations = 100_000; // highest value the Workers runtime accepts
const salt = randomBytes(16);
const hash = pbkdf2Sync(password, salt, iterations, 32, "sha256");
const b64 = (b) => b.toString("base64").replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
process.stdout.write(`pbkdf2-sha256$${iterations}$${b64(salt)}$${b64(hash)}`);
