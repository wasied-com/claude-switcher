# claude-switcher

Desktop tray app (Windows + macOS) that lists Claude accounts with their weekly usage and switches the Claude Desktop app between them in one click.

- `backend/`: Cloudflare Worker API (accounts, usage, login codes).
- `crates/claude-session/`: session snapshot engine for the Claude Desktop profile.
- `app/`: Tauri 2 client.
- `publisher/`: usage publisher.
