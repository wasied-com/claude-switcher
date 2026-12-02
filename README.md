# claude-switcher

Desktop tray app (Windows + macOS) that lists Claude accounts with their weekly usage and switches the Claude Desktop app between them in one click.

- `backend/`: Cloudflare Worker API (accounts, usage, login codes).
- `crates/claude-session/`: session snapshot engine for the Claude Desktop profile.
- `app/`: Tauri 2 client.
- `publisher/`: usage publisher.

## Releases

One pipeline from a push to the installed applications (`.github/workflows/release.yml`, same chain as firm-panel-desktop):
`check` -> `version` -> draft release -> builds (macOS universal and Windows x64) -> `publish` -> verification.

- The version is computed from the commit messages (`scripts/version.mjs`, Conventional Commits): `feat` is a minor,
  `fix`/`perf`/`security`/`refactor`/`revert` a patch, `type!:` a major, no release for `ci`/`docs`/`test`/`chore`/`build`/`style`.
  The first release is 0.1.0. A `Release-As: X.Y.Z` trailer forces a version.
- Windows: NSIS installer, per user (`currentUser`), no administrator rights.
- macOS: one universal disk image. The application is signed with the Developer ID of the team, notarised and stapled;
  the disk image (built with dmgbuild, `macos/dmg`) is signed, notarised and stapled too. The release fails unless
  Gatekeeper accepts both.
- `latest.json` (Tauri updater, signed with the updater key whose public half is in `assets/updater.pub` and in
  `tauri.conf.json`) is verified before publishing and again once public. Installed applications read
  `releases/latest/download/latest.json` one minute after the start and every 4 hours.
- Secrets live in the GitHub environment `production` (branches allowed: `main`, `release/*` and `wave2/release`): `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, `APPLE_CERTIFICATE`,
  `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_API_ISSUER`, `APPLE_API_KEY`, `APPLE_API_KEY_P8`.
- Where a release comes from: a push to `main` (when the commits ask for it), or a push to a `release/*` branch (a real
  release of that commit: used for the first one, created from the commit that is merged so that the tag stays reachable
  from `main`). A push to `wave2/release`, or `gh workflow run release.yml -f dry_run=true` once this file is on the
  default branch, is a DRY RUN: everything is built, signed, notarised and verified, then the draft is discarded (nothing
  is published and no tag is left).
- Scripts: `npm test` (version rules, signatures) and `npm run check` (pages, long dashes, secrets, pinned actions).
