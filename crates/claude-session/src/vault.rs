//! The vault: one encrypted copy of the session per account.
//! File `<data_dir>/vault/<account uuid>.bin`; nothing is written in clear.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use uuid::Uuid;

use crate::app::{AppControl, SystemApp};
use crate::error::{Result, SessionError};
use crate::fsutil;
use crate::profile::Profile;
use crate::seal::{Sealer, platform_sealer};
use crate::snapshot::Snapshot;

/// One vault entry, as listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub account: Uuid,
    /// Unix time (seconds) of the copy; `None` when the entry cannot be read.
    pub saved_at: Option<u64>,
    /// False when the file does not decrypt (other user, other key, damage).
    pub readable: bool,
}

/// What [`Vault::import_backup_dir`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportOutcome {
    /// The backup was imported (new entry or older copy replaced).
    Imported { account: Uuid, saved_at: u64 },
    /// The vault already holds a copy at least as recent: left untouched.
    KeptNewer { account: Uuid },
}

pub struct Vault {
    dir: PathBuf,
    profile: Profile,
    sealer: Box<dyn Sealer>,
    app: Arc<dyn AppControl>,
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Vault {
    /// Opens the vault under `data_dir` for the current user's profile, with
    /// the platform encryption (DPAPI on Windows, keychain key on macOS).
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Vault> {
        let profile = Profile::detect()?;
        let app = Arc::new(SystemApp::new(profile.clone()));
        Vault::open_with(data_dir, profile, platform_sealer()?, app)
    }

    /// Opens the vault with explicit parts (tests, custom installs).
    pub fn open_with(
        data_dir: impl AsRef<Path>,
        profile: Profile,
        sealer: Box<dyn Sealer>,
        app: Arc<dyn AppControl>,
    ) -> Result<Vault> {
        let dir = data_dir.as_ref().join("vault");
        std::fs::create_dir_all(&dir).map_err(|e| SessionError::io(&dir, e))?;
        Ok(Vault {
            dir,
            profile,
            sealer,
            app,
        })
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    pub(crate) fn app(&self) -> &Arc<dyn AppControl> {
        &self.app
    }

    /// The vault folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_of(&self, account: &Uuid) -> PathBuf {
        self.dir.join(format!("{account}.bin"))
    }

    fn aad(account: &Uuid) -> Vec<u8> {
        account.as_bytes().to_vec()
    }

    /// True when a copy exists for `account`.
    pub fn has(&self, account: Uuid) -> bool {
        self.path_of(&account).is_file()
    }

    /// Reads and decrypts the copy of `account`.
    pub fn load(&self, account: Uuid) -> Result<Snapshot> {
        let path = self.path_of(&account);
        let sealed = fsutil::read_optional(&path)?.ok_or(SessionError::NoSnapshot(account))?;
        let plain = self.sealer.open(&sealed, &Self::aad(&account))?;
        let snap = Snapshot::decode(&plain)?;
        if snap.account != account {
            return Err(SessionError::CorruptSnapshot(
                "the file belongs to another account".into(),
            ));
        }
        Ok(snap)
    }

    /// Encrypts and stores a snapshot (atomic, owner-only permissions).
    pub fn store(&self, snap: &Snapshot) -> Result<()> {
        let sealed = self
            .sealer
            .seal(&snap.encode()?, &Self::aad(&snap.account))?;
        fsutil::atomic_write(&self.path_of(&snap.account), &sealed, true)
    }

    /// Deletes the copy of `account` (no error when absent).
    pub fn remove(&self, account: Uuid) -> Result<()> {
        fsutil::remove_if_exists(&self.path_of(&account))
    }

    /// Lists the copies with their date, sorted by account.
    pub fn list(&self) -> Result<Vec<SnapshotInfo>> {
        let mut out = Vec::new();
        let rd = std::fs::read_dir(&self.dir).map_err(|e| SessionError::io(&self.dir, e))?;
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("bin") {
                continue;
            }
            let Some(account) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            match self.load(account) {
                Ok(s) => out.push(SnapshotInfo {
                    account,
                    saved_at: Some(s.saved_at),
                    readable: true,
                }),
                Err(_) => out.push(SnapshotInfo {
                    account,
                    saved_at: None,
                    readable: false,
                }),
            }
        }
        out.sort_by_key(|i| i.account);
        Ok(out)
    }

    /// Reads the session currently in the profile. The app must be closed
    /// (the cookie database is locked on Windows and may be mid-write).
    pub(crate) fn capture_current(&self) -> Result<Snapshot> {
        let keys = self.profile.account_keys()?;
        let account = keys.uuid().ok_or(SessionError::NoSession)?;
        // Signed in = tokens, or the session cookie alone (recent app versions issue the tokens later).
        let (cookies, cookies_journal) = match self.profile.read_cookies() {
            Ok(c) => c,
            Err(_) if !keys.has_tokens() => return Err(SessionError::NoSession),
            Err(e) => return Err(e),
        };
        if !keys.has_tokens() && !crate::profile::cookies_hold_session(&cookies) {
            return Err(SessionError::NoSession);
        }
        Ok(Snapshot {
            account,
            saved_at: now_secs(),
            keys,
            cookies,
            cookies_journal,
        })
    }

    /// Copies the session currently in the profile into the vault (replaces
    /// the previous copy of that account). Refused while the app runs.
    pub fn save_current(&self) -> Result<SnapshotInfo> {
        if !self.app.running_pids()?.is_empty() {
            return Err(SessionError::AppRunning);
        }
        self.save_current_closed()
    }

    /// Same as [`Vault::save_current`] when the caller already checked that the app is closed.
    pub(crate) fn save_current_closed(&self) -> Result<SnapshotInfo> {
        let snap = self.capture_current()?;
        self.store(&snap)?;
        Ok(SnapshotInfo {
            account: snap.account,
            saved_at: Some(snap.saved_at),
            readable: true,
        })
    }
}
