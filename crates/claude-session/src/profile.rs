//! The Claude Desktop profile on disk: where it lives and what identifies the
//! signed-in account.

use std::path::{Path, PathBuf};

use serde_json::Value;
use uuid::Uuid;

use crate::app::{AppControl, ProcessMatcher, SystemApp};
use crate::config::{self, AccountKeys};
use crate::error::{Result, SessionError};
use crate::fsutil;

/// Location of the files that carry the session of the Claude Desktop app.
#[derive(Debug, Clone)]
pub struct Profile {
    /// The profile folder (holds `config.json`).
    pub root: PathBuf,
    /// `config.json`.
    pub config: PathBuf,
    /// The claude.ai cookie database (`Network\Cookies` on Windows, `Cookies` on macOS).
    pub cookies: PathBuf,
    /// The SQLite journal next to it (may be absent).
    pub cookies_journal: PathBuf,
    /// Folders searched for the app journal (`main*.log`).
    pub log_dirs: Vec<PathBuf>,
    /// How the app processes are recognised.
    pub matcher: ProcessMatcher,
    /// Windows only: application user model id used to launch the MSIX app
    /// (looked up with `Get-StartApps` when `None`).
    pub aumid: Option<String>,
}

impl Profile {
    /// Builds a profile from explicit paths (tests, custom installs).
    /// `cookies_subdir` is `Some("Network")` for the Windows layout.
    pub fn new(
        root: impl Into<PathBuf>,
        log_dirs: Vec<PathBuf>,
        cookies_subdir: Option<&str>,
        matcher: ProcessMatcher,
    ) -> Profile {
        let root = root.into();
        let cookie_dir = match cookies_subdir {
            Some(s) => root.join(s),
            None => root.clone(),
        };
        Profile {
            config: root.join("config.json"),
            cookies: cookie_dir.join("Cookies"),
            cookies_journal: cookie_dir.join("Cookies-journal"),
            root,
            log_dirs,
            matcher,
            aumid: None,
        }
    }

    /// Detects the profile of the current user (Windows or macOS).
    pub fn detect() -> Result<Profile> {
        if cfg!(windows) {
            let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
            let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
            match (appdata, local) {
                (Some(a), Some(l)) => Profile::detect_windows(&a, &l),
                _ => Err(SessionError::ProfileNotFound(
                    "APPDATA / LOCALAPPDATA not set".into(),
                )),
            }
        } else if cfg!(target_os = "macos") {
            match std::env::var_os("HOME") {
                Some(h) => Profile::detect_mac(Path::new(&h)),
                None => Err(SessionError::ProfileNotFound("HOME not set".into())),
            }
        } else {
            Err(SessionError::UnsupportedPlatform)
        }
    }

    /// Windows detection from the two base folders (pure, testable anywhere).
    ///
    /// The app may MOVE its profile out of `%APPDATA%\Claude` (seen on a laptop:
    /// `%LOCALAPPDATA%\Claude-Data\claude_<id>`), so the location is first read
    /// from the app journal ("token cache location: ...\config.json"), then the
    /// known paths are tried.
    pub fn detect_windows(appdata: &Path, local_appdata: &Path) -> Result<Profile> {
        let log_dir = local_appdata.join("Claude").join("logs");
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(p) = profile_from_journal(&log_dir.join("main.log")) {
            candidates.push(p);
        }
        candidates.push(appdata.join("Claude"));
        if let Ok(rd) = std::fs::read_dir(local_appdata.join("Claude-Data")) {
            let mut moved: Vec<PathBuf> = rd
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            moved.sort();
            candidates.extend(moved);
        }
        let root = candidates
            .into_iter()
            .find(|c| c.join("config.json").is_file())
            .ok_or_else(|| SessionError::ProfileNotFound("no config.json found".into()))?;
        let mut p = Profile::new(
            root.clone(),
            vec![log_dir, root.join("logs")],
            Some("Network"),
            ProcessMatcher::windows(),
        );
        p.aumid = None;
        Ok(p)
    }

    /// macOS detection from the home folder (pure, testable anywhere).
    pub fn detect_mac(home: &Path) -> Result<Profile> {
        let root = home.join("Library/Application Support/Claude");
        if !root.join("config.json").is_file() {
            return Err(SessionError::ProfileNotFound(format!(
                "{} has no config.json",
                root.display()
            )));
        }
        Ok(Profile::new(
            root,
            vec![home.join("Library/Logs/Claude")],
            None,
            ProcessMatcher::mac(),
        ))
    }

    pub(crate) fn read_config_bytes(&self) -> Result<Vec<u8>> {
        std::fs::read(&self.config).map_err(|e| SessionError::io(&self.config, e))
    }

    /// The parsed `config.json`.
    pub fn read_config(&self) -> Result<Value> {
        config::parse(&self.read_config_bytes()?)
    }

    /// The three account keys currently in `config.json`.
    pub fn account_keys(&self) -> Result<AccountKeys> {
        Ok(AccountKeys::from_config(&self.read_config()?))
    }

    /// The signed-in account (`lastKnownAccountUuid`), `Ok(None)` when logged out.
    pub fn try_current_account(&self) -> Result<Option<Uuid>> {
        Ok(self.account_keys()?.uuid())
    }

    /// The signed-in account, `None` when logged out or when the file cannot be read.
    pub fn current_account(&self) -> Option<Uuid> {
        self.try_current_account().ok().flatten()
    }

    /// True when a Claude app process is running (system process list).
    pub fn is_app_running(&self) -> bool {
        SystemApp::new(self.clone())
            .running_pids()
            .map(|p| !p.is_empty())
            .unwrap_or(false)
    }

    /// Reads the cookie database and its journal.
    pub(crate) fn read_cookies(&self) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
        let cookies = fsutil::read_optional(&self.cookies)?
            .ok_or_else(|| SessionError::MissingCookies(self.cookies.clone()))?;
        let journal = fsutil::read_optional(&self.cookies_journal)?;
        Ok((cookies, journal))
    }
}

/// Last "token cache location: <path>\config.json" of the app journal.
fn profile_from_journal(journal: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(journal).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    const MARK: &str = "token cache location: ";
    let line = text.lines().rev().find(|l| l.contains(MARK))?;
    let raw = line.split(MARK).nth(1)?.trim();
    let lower = raw.to_ascii_lowercase();
    let end = lower.rfind("config.json")?;
    let dir = raw[..end].trim_end_matches(['\\', '/']);
    if dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(dir))
    }
}

/// Name of the cookie that holds the claude.ai session (cookie names are not encrypted in the cookie database).
pub(crate) const SESSION_COOKIE: &[u8] = b"sessionKey";

/// True when a cookie database holds the claude.ai session cookie. Recent versions of the app (Windows MSIX 18.x,
/// measured 2026-12-02) sign in with this cookie and issue the OAuth tokens of `config.json` only later, on demand:
/// a signed-in session may have no token yet.
pub(crate) fn cookies_hold_session(cookies: &[u8]) -> bool {
    cookies.windows(SESSION_COOKIE.len()).any(|w| w == SESSION_COOKIE)
}
