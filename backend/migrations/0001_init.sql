-- Claude account switcher: devices, accounts (usage published by the Mac mini), login requests (one-time codes).
-- All timestamps are Unix epoch milliseconds, except weekly_resets_at (seconds are not enough to be exact: milliseconds too).

CREATE TABLE devices (
  id           TEXT PRIMARY KEY,
  name         TEXT NOT NULL,
  platform     TEXT NOT NULL,
  token_hash   TEXT NOT NULL UNIQUE,   -- SHA-256 hex of the random device token; the token itself is never stored
  created_at   INTEGER NOT NULL,
  last_seen_at INTEGER NOT NULL,
  revoked_at   INTEGER
);

-- Failed password / internal key attempts, per hashed client IP (brute force guard).
CREATE TABLE auth_failures (
  ip_hash TEXT NOT NULL,
  kind    TEXT NOT NULL,               -- 'password' | 'internal'
  at      INTEGER NOT NULL
);
CREATE INDEX auth_failures_lookup ON auth_failures (kind, ip_hash, at);

CREATE TABLE accounts (
  id                TEXT PRIMARY KEY,  -- Claude account uuid
  email             TEXT NOT NULL,
  label             TEXT NOT NULL,
  color_hue         INTEGER NOT NULL,
  sort_order        INTEGER NOT NULL,
  weekly_pct        REAL NOT NULL,
  weekly_resets_at  INTEGER,
  fetched_at        INTEGER NOT NULL,
  updated_at        INTEGER NOT NULL
);
CREATE UNIQUE INDEX accounts_email ON accounts (email);

CREATE TABLE login_requests (
  id          TEXT PRIMARY KEY,
  account_id  TEXT NOT NULL,
  device_id   TEXT NOT NULL,
  since       INTEGER NOT NULL,        -- creation time: only a code received at or after it can be attached
  expires_at  INTEGER NOT NULL,        -- since + 10 min
  code        TEXT,                    -- NULL until attached, and NULL again once read (one-time)
  code_at     INTEGER,
  consumed_at INTEGER
);
CREATE INDEX login_requests_pending ON login_requests (account_id, since);
CREATE INDEX login_requests_device ON login_requests (device_id, since);
