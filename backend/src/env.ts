export interface Env {
  DB: D1Database;
  PASSWORD_HASH: string;
  INTERNAL_KEY: string;
  IRIS_TOKEN?: string;
  IRIS_URL?: string;
  COMMIT: string;
}
