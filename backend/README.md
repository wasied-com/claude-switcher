# claude-switcher-api

Cloudflare Worker (TypeScript) + D1 behind the account switcher: device enrollment, accounts with their weekly usage, one-time login codes.
JSON everywhere, no secret in this repository.

## Routes

Device routes use `Authorization: Bearer <device_token>`; internal routes use `X-Switcher-Key: <internal key>`.

| Route | Auth | Purpose |
| --- | --- | --- |
| `POST /v1/devices` `{password, name, platform}` | password | `201 {device_id, device_token}`. Token shown once, stored as SHA-256. 5 failures / 15 min / IP: `429`. Each new device notifies Iris (an audible info). |
| `GET /v1/accounts` | device | `{generated_at, accounts: [{id, email, label, initials, color, weekly_pct, weekly_resets_at, fetched_at, stale, subscription_status}]}`; `stale` = measurement older than 15 min; `subscription_status` = raw billing status (`active`, `canceled`, `past_due`, `trialing`, ...), always present, `unknown` when never measured (never means stopped). Accounts whose status is anything but `active`, `trialing`, `past_due`, `unknown` (e.g. `canceled`, `unpaid`, `incomplete_expired`, `paused`) are NOT returned, unless `?include_stopped=1` is given. |
| `POST /v1/login-requests` `{account_id}` | device | `201 {request_id, since}`. 10 per device per hour. |
| `GET /v1/login-requests/:id` | device (owner) | `{status: pending \| ready \| expired, code?}`. The code is returned once, then erased; an already-read or expired request answers `expired`. TTL 10 min. |
| `PUT /v1/internal/quota` `{accounts: [...], replace?}` | key | Usage publisher. Entries: `id`, `email`, `weekly_pct`, `weekly_resets_at?`, `fetched_at?`, `label?`, `subscription_status?` (1-32 chars `[A-Za-z0-9_-]`, lowercased, else `400`; absent keeps the stored value, `unknown` for a new account). An older measurement never overwrites a newer one. |
| `POST /v1/internal/codes` `{email, code, received_at}` | key | Mail relay. Attaches the code to the most recent pending request of that account with `since <= received_at`; `{attached: bool}`. |
| `GET /v1/internal/devices`, `DELETE /v1/internal/devices/:id` | key | List / revoke (idempotent, `204`). |
| `GET /health` | none | `{ok, commit}`. |

Errors are `{error: "<code>"}` with the usual status (`400`, `401`, `404`, `409`, `429` with `Retry-After`). 10 wrong internal keys / 15 min / IP: `429`.

## Setup

```sh
npm install
npx wrangler d1 create claude-switcher        # then put the id in wrangler.jsonc
npx wrangler d1 migrations apply claude-switcher --remote
PASSWORD='<access password>' node scripts/hash-password.mjs | npx wrangler secret put PASSWORD_HASH
npx wrangler secret put INTERNAL_KEY          # shared key of the internal routes
npx wrangler secret put IRIS_TOKEN            # token of the Iris source for new-device notifications (optional)
npx wrangler deploy --var COMMIT:$(git rev-parse --short HEAD)
```

Secrets and the password live in the owner's vault, never here. A cron (every 30 min) erases expired codes.

## Tests

`npm test` (vitest in the real workerd runtime, D1 from miniflare); `npm run typecheck`.
