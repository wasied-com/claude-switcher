//! Import of the backups made by the `claude-account-switch` skill scripts.
//!
//! A backup is a folder `<yyyymmdd-HHMMSS>-<uuid8>` holding `config.json`, the
//! cookie database (`Network\Cookies` on Windows, `Cookies` on macOS), its
//! journal and a `manifest.json` (legacy name `manifeste.json`) with the
//! account and the date. Old backups (before 2026-11-09) hold only the
//! manifest and cannot be imported.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, NaiveDateTime}; // lang-ok: chrono is the name of an external crate
use serde_json::Value;
use uuid::Uuid;

use crate::config::{self, AccountKeys};
use crate::error::{Result, SessionError};
use crate::fsutil;
use crate::snapshot::Snapshot;
use crate::vault::{ImportOutcome, Vault};

/// Result of [`Vault::import_backups_root`].
#[derive(Debug, Default)]
pub struct ImportReport {
    /// One entry per account that had a usable backup.
    pub outcomes: Vec<ImportOutcome>,
    /// Folders that could not be read (path, reason).
    pub skipped: Vec<(PathBuf, String)>,
}

fn invalid(path: &Path, reason: impl Into<String>) -> SessionError {
    SessionError::InvalidBackup {
        path: path.to_path_buf(),
        reason: reason.into(),
    }
}

fn read_manifest(dir: &Path) -> Option<Value> {
    for name in ["manifest.json", "manifeste.json"] {
        if let Ok(bytes) = std::fs::read(dir.join(name)) {
            let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
            if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
                return Some(v);
            }
        }
    }
    None
}

fn manifest_str<'a>(m: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| m.get(*k))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// Date of a backup: manifest `at`/`quand` (epoch seconds on macOS, ISO 8601 on
/// Windows), else the `yyyymmdd-HHMMSS` of the folder name, else the file date.
fn backup_time(dir: &Path, manifest: Option<&Value>, config_path: &Path) -> u64 {
    if let Some(at) = manifest.and_then(|m| manifest_str(m, &["at", "quand"])) {
        if at.bytes().all(|b| b.is_ascii_digit())
            && let Ok(n) = at.parse::<u64>()
        {
            return n;
        }
        if let Ok(dt) = DateTime::parse_from_rfc3339(at) {
            return dt.timestamp().max(0) as u64;
        }
    }
    if let Some(name) = dir.file_name().and_then(|n| n.to_str())
        && name.len() >= 15
        && let Some(stamp) = name.get(..15)
        && let Ok(naive) = NaiveDateTime::parse_from_str(stamp, "%Y%m%d-%H%M%S")
        && let Some(dt) = naive.and_local_timezone(Local).earliest()
    {
        return dt.timestamp().max(0) as u64;
    }
    std::fs::metadata(config_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Reads a skill backup folder as a snapshot.
pub fn read_backup(dir: &Path) -> Result<Snapshot> {
    let config_path = dir.join("config.json");
    let bytes = fsutil::read_optional(&config_path)?
        .ok_or_else(|| invalid(dir, "no config.json (old backup with a manifest only)"))?;
    let cfg = config::parse(&bytes).map_err(|e| invalid(dir, e.to_string()))?;
    let keys = AccountKeys::from_config(&cfg);
    let account = keys
        .uuid()
        .filter(|_| keys.has_tokens())
        .ok_or_else(|| invalid(dir, "the backup holds no signed-in account"))?;

    let manifest = read_manifest(dir);
    if let Some(declared) = manifest
        .as_ref()
        .and_then(|m| manifest_str(m, &["account", "compte"]))
        .and_then(|s| Uuid::parse_str(s).ok())
        && declared != account
    {
        return Err(invalid(
            dir,
            "manifest and config.json name different accounts",
        ));
    }

    let cookie_of = |name: &str| -> Result<Option<Vec<u8>>> {
        for rel in [format!("Network/{name}"), name.to_string()] {
            if let Some(b) = fsutil::read_optional(&dir.join(&rel))? {
                return Ok(Some(b));
            }
        }
        Ok(None)
    };
    let cookies = cookie_of("Cookies")?.ok_or_else(|| invalid(dir, "no Cookies file"))?;
    // An empty journal is the same as no journal for SQLite.
    let cookies_journal = cookie_of("Cookies-journal")?.filter(|j| !j.is_empty());

    Ok(Snapshot {
        account,
        saved_at: backup_time(dir, manifest.as_ref(), &config_path),
        keys,
        cookies,
        cookies_journal,
    })
}

impl Vault {
    /// Imports one backup folder of the skill. A vault copy at least as recent
    /// as the backup is kept ([`ImportOutcome::KeptNewer`]).
    pub fn import_backup_dir(&self, path: impl AsRef<Path>) -> Result<ImportOutcome> {
        let snap = read_backup(path.as_ref())?;
        self.import_snapshot(snap)
    }

    fn import_snapshot(&self, snap: Snapshot) -> Result<ImportOutcome> {
        if self.has(snap.account)
            && let Ok(existing) = self.load(snap.account)
            && existing.saved_at >= snap.saved_at
        {
            return Ok(ImportOutcome::KeptNewer {
                account: snap.account,
            });
        }
        self.store(&snap)?;
        Ok(ImportOutcome::Imported {
            account: snap.account,
            saved_at: snap.saved_at,
        })
    }

    /// Imports the most recent backup of each account found under `roots`
    /// (the `backups` folder and, if any, the legacy `sauvegardes` one).
    pub fn import_backups_root(&self, roots: &[PathBuf]) -> Result<ImportReport> {
        let mut report = ImportReport::default();
        let mut best: BTreeMap<Uuid, Snapshot> = BTreeMap::new();
        for root in roots {
            let Ok(rd) = std::fs::read_dir(root) else {
                continue;
            };
            let mut dirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            for dir in dirs {
                match read_backup(&dir) {
                    Ok(snap) => {
                        let newer = best
                            .get(&snap.account)
                            .is_none_or(|cur| snap.saved_at > cur.saved_at);
                        if newer {
                            best.insert(snap.account, snap);
                        }
                    }
                    Err(e) => report.skipped.push((dir, e.to_string())),
                }
            }
        }
        for (_, snap) in best {
            report.outcomes.push(self.import_snapshot(snap)?);
        }
        Ok(report)
    }
}
