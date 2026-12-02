// Access password check against a PBKDF2 hash kept as a Worker secret.
// Format: pbkdf2-sha256$<iterations>$<salt base64>$<hash base64> (see scripts/hash-password.mjs).
// 100000 is the highest iteration count the Workers runtime accepts for PBKDF2.
import { fromBase64, safeEqual, toBase64Url } from "./util";

export async function pbkdf2(password: string, salt: Uint8Array, iterations: number): Promise<Uint8Array> {
  const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(password), "PBKDF2", false, ["deriveBits"]);
  const bits = await crypto.subtle.deriveBits({ name: "PBKDF2", hash: "SHA-256", salt, iterations }, key, 256);
  return new Uint8Array(bits);
}

export async function verifyPassword(password: string, stored: string): Promise<boolean> {
  const parts = stored.split("$");
  if (parts.length !== 4 || parts[0] !== "pbkdf2-sha256") return false;
  const iterations = Number(parts[1]);
  if (!Number.isInteger(iterations) || iterations < 1 || iterations > 100_000) return false;
  let salt: Uint8Array;
  try {
    salt = fromBase64(parts[2] as string);
  } catch {
    return false;
  }
  const derived = toBase64Url(await pbkdf2(password, salt, iterations));
  return safeEqual(derived, toBase64Url(fromBase64(parts[3] as string)));
}
