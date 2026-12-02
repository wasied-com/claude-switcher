//! Reading the journal of the Claude app (`main.log`, `main1.log`, ...) to
//! confirm a sign-in after a switch.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Local, NaiveDateTime};

use crate::profile::Profile;

/// Line written by the app once the account is signed in.
pub const LOGGED_IN_MARKER: &str = "account active and logged in";

/// Journal tail read per file (the app journals are a few MB at most).
const TAIL_BYTES: u64 = 4 * 1024 * 1024;

/// What the journal says since a given moment.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct JournalScan {
    /// The "account active and logged in" line was written.
    pub logged_in: bool,
    /// A 401 / unauthorized / invalid_grant line was written.
    pub auth_failure: bool,
    /// A line names the account asked for (`scan_account`): `accountId=<uuid>` or `acct:<uuid>`.
    pub account_mentioned: bool,
    /// The app reported the sign-in screen (`no session`, `at the login page`).
    pub signed_out: bool,
}

/// `now` in local time, truncated to the second (the journal has no sub-second).
pub(crate) fn local_now_secs() -> NaiveDateTime {
    let now = Local::now().naive_local();
    NaiveDateTime::new(
        now.date(),
        chrono::NaiveTime::from_hms_opt(
            chrono::Timelike::hour(&now),
            chrono::Timelike::minute(&now),
            chrono::Timelike::second(&now),
        )
        .expect("valid time"),
    )
}

/// True for `main.log` and `main<digits>.log`, not `main-window.log`.
fn is_main_log(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".log") else {
        return false;
    };
    let Some(rest) = stem.strip_prefix("main") else {
        return false;
    };
    rest.bytes().all(|b| b.is_ascii_digit())
}

/// Journal files of the profile, most recently modified first.
fn journal_files(profile: &Profile) -> Vec<(SystemTime, PathBuf)> {
    let mut files = Vec::new();
    for dir in &profile.log_dirs {
        let Ok(rd) = std::fs::read_dir(dir) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !is_main_log(&name) {
                continue;
            }
            if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
                files.push((m, e.path()));
            }
        }
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files
}

fn read_tail(path: &PathBuf) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.take(TAIL_BYTES).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Timestamp at the start of a journal line (`2026-12-02 03:41:39 [info] ...`), local time.
fn line_time(line: &str) -> Option<NaiveDateTime> {
    let head = line.get(..19)?;
    let norm = head.replacen('T', " ", 1);
    NaiveDateTime::parse_from_str(&norm, "%Y-%m-%d %H:%M:%S").ok()
}

/// True when a journal line reports an authentication failure. Looks for
/// `invalid_grant`, `unauthorized` and the bare token `401` (not 403, which
/// the app also logs for scope problems on a healthy session).
pub fn line_is_auth_failure(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("invalid_grant")
        || lower.contains("unauthorized")
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|t| t == "401")
}

/// Reads the journal files modified since `since` and reports what they say
/// about lines written at or after `since` (local time of the machine).
pub fn scan(profile: &Profile, since: NaiveDateTime) -> JournalScan {
    scan_account(profile, since, None)
}

/// Same as [`scan`], and also reports whether a line since `since` names `account` (the app journals the account it
/// signs in as `accountId=<uuid>` or `cacheKey=acct:<uuid>`; the first sign-in is proven by it, the relaunch of a
/// switch by the "logged in" line).
pub fn scan_account(
    profile: &Profile,
    since: NaiveDateTime,
    account: Option<uuid::Uuid>,
) -> JournalScan {
    let needle = account.map(|a| a.to_string().to_ascii_lowercase());
    let mut out = JournalScan::default();
    let slack = Duration::from_secs(2);
    for (mtime, path) in journal_files(profile) {
        let m: NaiveDateTime = DateTime::<Local>::from(mtime).naive_local();
        if m + chrono::TimeDelta::from_std(slack).unwrap_or_default() < since {
            continue;
        }
        let Some(text) = read_tail(&path) else {
            continue;
        };
        for line in text.lines() {
            let Some(t) = line_time(line) else { continue };
            if t < since {
                continue;
            }
            if line.contains(LOGGED_IN_MARKER) {
                out.logged_in = true;
            }
            if needle
                .as_ref()
                .is_some_and(|n| line.to_ascii_lowercase().contains(n.as_str()))
            {
                out.account_mentioned = true;
            }
            if line_is_auth_failure(line) {
                out.auth_failure = true;
            }
            if line.contains("reason: 'no session'") || line.contains("at the login page") {
                out.signed_out = true;
            }
        }
    }
    out
}
