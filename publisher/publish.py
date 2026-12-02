#!/usr/bin/python3
"""Usage publisher of the account switcher (Mac mini, every 5 minutes via launchd).

For each enabled Claude account of the bridge list, runs `quota.py --json` with that account's config dir (it reads its own 5 minute
cache: no extra call to Anthropic), reads the account uuid and e-mail from the profile of that config dir, and sends everything to
`PUT /v1/internal/quota` of the switcher API. Each entry also carries `subscription_status` (raw `status` of ccrc-billing.py, which
has its own 6 h cache; "unknown" when the script fails or has no answer, never a guess). Standard Python 3.9 only. Nothing secret is ever printed or logged.

Configuration (environment, all optional): SWITCHER_URL and SWITCHER_KEY (default: read from the vault entry
`claude-switcher-internal-key`), SWITCHER_ACCOUNTS (account list), SWITCHER_QUOTA_PY (quota script), SWITCHER_LOG (trimmed log file).
Usage: publish.py [--dry-run]   (--dry-run prints the payload without sending it; it contains e-mail addresses)
Exit code: 0 = published, 1 = nothing published.
"""
import datetime as dt
import json
import os
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request

HOME = os.path.expanduser("~")
ACCOUNTS = os.environ.get("SWITCHER_ACCOUNTS") or os.path.join(HOME, "Library/Application Support/claude-remote-control/ccrc/accounts.json")
QUOTA_PY = os.environ.get("SWITCHER_QUOTA_PY") or os.path.join(HOME, ".claude/shared/scripts/quota.py")
QUOTA_MODE_PY = os.environ.get("SWITCHER_QUOTA_MODE_PY") or os.path.join(HOME, ".claude/shared/scripts/quota_mode.py")
BILLING_PY = os.environ.get("SWITCHER_BILLING_PY") or os.path.join(HOME, ".claude/shared/scripts/ccrc-billing.py")
SKILL_MD = os.path.join(HOME, ".claude/shared/skills/claude-account-switch/SKILL.md")
VAULT_ENTRY = "claude-switcher-internal-key"
QUOTA_TIMEOUT_S = 60
BILLING_TIMEOUT_S = 25
HTTP_TIMEOUT_S = 20
LOG_MAX_BYTES = 1_000_000
LOG_KEEP_BYTES = 200_000


def log(message):
    print("%s %s" % (time.strftime("%Y-%m-%d %H:%M:%S"), message), flush=True)


def trim_log(path):
    """The launchd log is append only: keep it small (the open descriptor is O_APPEND, so truncating is safe)."""
    try:
        if not path or os.path.getsize(path) <= LOG_MAX_BYTES:
            return
        with open(path, "rb") as f:
            f.seek(-LOG_KEEP_BYTES, os.SEEK_END)
            tail = f.read()
        tail = tail[tail.find(b"\n") + 1:]
        with open(path, "r+b") as f:
            f.truncate(0)
            f.write(tail)
    except OSError:
        pass


def vault_path():
    with open(os.path.join(HOME, ".claude/.vault-source")) as f:
        return os.path.join(os.path.dirname(f.read().strip()), "vault.py")


def vault_entry(name):
    out = subprocess.run(["/usr/bin/python3", vault_path(), "show", name], capture_output=True, text=True, timeout=30)
    if out.returncode != 0:
        raise RuntimeError("vault entry %s unreadable" % name)
    data = json.loads(out.stdout)
    return data.get(name, data)


def credentials():
    url, key = os.environ.get("SWITCHER_URL"), os.environ.get("SWITCHER_KEY")
    if not (url and key):
        entry = vault_entry(VAULT_ENTRY)
        url, key = url or entry.get("url"), key or entry.get("secret")
    if not url or not key:
        raise RuntimeError("API url or internal key missing")
    return url.rstrip("/"), key


def iso_z(ms_or_dt):
    value = ms_or_dt if isinstance(ms_or_dt, dt.datetime) else dt.datetime.fromtimestamp(ms_or_dt, dt.timezone.utc)
    return value.astimezone(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def parse_iso(text):
    """ISO 8601 with offset and optional fractional seconds (any length) -> aware datetime, or None."""
    if not text or not isinstance(text, str):
        return None
    m = re.match(r"^(\d{4}-\d{2}-\d{2})[T ](\d{2}:\d{2}:\d{2})(?:\.\d+)?(Z|[+-]\d{2}:?\d{2})?$", text.strip())
    if not m:
        return None
    zone = m.group(3) or "+00:00"
    zone = "+00:00" if zone == "Z" else (zone if ":" in zone else zone[:3] + ":" + zone[3:])
    try:
        return dt.datetime.fromisoformat("%sT%s%s" % (m.group(1), m.group(2), zone))
    except ValueError:
        return None


def identity(account):
    """(uuid, email) of the account whose config dir is given: the profile of that dir, else the table of the account skill."""
    uuid, email = None, (account.get("email") or "").strip().lower() or None
    try:
        with open(os.path.join(account["config_dir"], ".claude.json")) as f:
            oauth = json.load(f).get("oauthAccount") or {}
        uuid = oauth.get("accountUuid") or None
        email = (oauth.get("emailAddress") or email or "").strip().lower() or None
    except (OSError, ValueError):
        pass
    if not uuid and email:
        try:
            with open(SKILL_MD) as f:
                for line in f:
                    m = re.match(r"^\|\s*%s\s*\|\s*`?([0-9a-f-]{36})`?\s*\|" % re.escape(email), line, re.I)
                    if m:
                        uuid = m.group(1).lower()
        except OSError:
            pass
    return (uuid.lower() if uuid else None), email


def read_quota(account):
    env = dict(os.environ, CLAUDE_CONFIG_DIR=account["config_dir"])
    out = subprocess.run(["/usr/bin/python3", "-I", QUOTA_PY, "--json"], env=env, capture_output=True, text=True, timeout=QUOTA_TIMEOUT_S)
    return json.loads(out.stdout.strip().splitlines()[-1])


def read_subscription_status(account):
    """Raw billing status of the account ("active", "canceled", "past_due", ...), or "unknown" on ANY failure: an error never means "stopped"."""
    try:
        env = dict(os.environ, CLAUDE_CONFIG_DIR=account["config_dir"])
        out = subprocess.run(["/usr/bin/python3", "-I", BILLING_PY], env=env, capture_output=True, text=True, timeout=BILLING_TIMEOUT_S)
        status = json.loads(out.stdout.strip().splitlines()[-1]).get("status")
    except (OSError, ValueError, IndexError, AttributeError, subprocess.SubprocessError):
        return "unknown"
    status = status.strip().lower() if isinstance(status, str) else ""
    return status if re.match(r"^[a-z0-9_-]{1,32}$", status) else "unknown"


def build_entry(uuid, email, quota, now):
    """One API entry from a quota.py --json answer, or None when it carries no weekly measurement."""
    pct = quota.get("u7")
    if not isinstance(pct, (int, float)) or isinstance(pct, bool):
        return None
    entry = {"id": uuid, "email": email, "weekly_pct": max(0.0, min(100.0, float(pct)))}
    resets = parse_iso(quota.get("r7"))
    entry["weekly_resets_at"] = iso_z(resets) if resets else None
    age = quota.get("age_s")
    age = age if isinstance(age, (int, float)) and age >= 0 else 0
    entry["fetched_at"] = iso_z(dt.datetime.fromtimestamp(now - age, dt.timezone.utc))
    return entry


def cached_rows():
    """Fallback when quota.py has no answer (API failing, cache older than 30 min): the last cached reading of every account, with its
    age, from quota_mode.py (cache only, no call to Anthropic for the other accounts). {bridge id: row}. The API flags it `stale`."""
    out = subprocess.run(["/usr/bin/python3", "-I", QUOTA_MODE_PY, "--json"], capture_output=True, text=True, timeout=QUOTA_TIMEOUT_S)
    return {row["id"]: row for row in json.loads(out.stdout)["accounts"] if row.get("known")}


def row_to_quota(row):
    resets = row.get("r7")
    return {"u7": row.get("u7"), "r7": iso_z(float(resets)) if isinstance(resets, (int, float)) and resets > 0 else "", "age_s": row.get("age_s", 0)}


def collect(accounts, now=None):
    """Entries in bridge-list order, and the number of enabled accounts."""
    now = now if now is not None else time.time()
    found, enabled, missing, fallback = [], 0, [], None
    for account in accounts:
        if not account.get("enabled", True):
            continue
        enabled += 1
        name = account.get("id", "?")
        try:
            uuid, email = identity(account)
        except (OSError, ValueError):
            uuid = email = None
        if not (uuid and email):
            log("skip %s: identity unknown" % name)
            continue
        try:
            quota = read_quota(account)
        except (OSError, ValueError, subprocess.SubprocessError, IndexError) as exc:
            log("%s: quota.py unavailable (%s), trying the cache" % (name, type(exc).__name__))
            quota = None
        entry = build_entry(uuid, email, quota, now) if quota else None
        if entry is None:
            try:
                fallback = fallback if fallback is not None else cached_rows()
                row = fallback.get(name)
                entry = build_entry(uuid, email, row_to_quota(row), now) if row else None
            except (OSError, ValueError, subprocess.SubprocessError, KeyError):
                entry = None
            if entry is None:
                log("skip %s: no weekly measurement" % name)
        if entry is not None:
            entry["subscription_status"] = read_subscription_status(account)
        found.append((name, entry))
    entries = [e for _, e in found if e is not None]
    return entries, enabled


def put(url, key, payload):
    request = urllib.request.Request(
        url + "/v1/internal/quota",
        data=json.dumps(payload).encode(),
        method="PUT",
        headers={"X-Switcher-Key": key, "Content-Type": "application/json", "User-Agent": "claude-switcher-publisher/1"},
    )
    try:
        with urllib.request.urlopen(request, timeout=HTTP_TIMEOUT_S) as response:
            return response.status
    except urllib.error.HTTPError as exc:
        return exc.code


def main(argv):
    trim_log(os.environ.get("SWITCHER_LOG"))
    with open(ACCOUNTS) as f:
        accounts = json.load(f).get("accounts", [])
    entries, enabled = collect(accounts)
    if not entries:
        log("nothing to publish (0/%d accounts measured)" % enabled)
        return 1
    # replace: only when every enabled account was measured, so a transient failure never deletes a row.
    payload = {"accounts": entries, "replace": len(entries) == enabled}
    if "--dry-run" in argv:
        print(json.dumps(payload, indent=1))
        return 0
    url, key = credentials()
    status = None
    for attempt in (1, 2):
        try:
            status = put(url, key, payload)
            break
        except (urllib.error.URLError, OSError) as exc:
            log("attempt %d failed: %s" % (attempt, type(exc).__name__))
            time.sleep(3)
    if status == 200:
        log("published %d/%d accounts" % (len(entries), enabled))
        return 0
    log("publish refused: HTTP %s" % status)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
