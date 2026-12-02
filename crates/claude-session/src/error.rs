//! Error types of the engine.

use std::path::PathBuf;

use thiserror::Error;
use uuid::Uuid;

/// Errors of the profile, vault and import layers.
#[derive(Debug, Error)]
pub enum SessionError {
    #[error("unsupported platform (Windows and macOS only)")]
    UnsupportedPlatform,
    #[error("Claude Desktop profile not found ({0})")]
    ProfileNotFound(String),
    #[error("config.json is not valid: {0}")]
    BadConfig(String),
    #[error("the profile holds no signed-in account")]
    NoSession,
    #[error("the claude.ai cookie database is missing: {0}")]
    MissingCookies(PathBuf),
    #[error("the Claude app is running: close it first")]
    AppRunning,
    #[error("no vault copy for this account")]
    NoSnapshot(Uuid),
    #[error("vault copy is corrupt or unreadable: {0}")]
    CorruptSnapshot(String),
    #[error("encryption failure: {0}")]
    Seal(String),
    #[error("invalid backup folder {path}: {reason}")]
    InvalidBackup { path: PathBuf, reason: String },
    #[error("system error: {0}")]
    System(String),
    #[error("I/O error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl SessionError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        SessionError::Io {
            path: path.into(),
            source,
        }
    }
}

pub type Result<T> = std::result::Result<T, SessionError>;

/// Why the post-launch verification failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyFailure {
    /// The Claude app did not (re)open.
    AppNotRunning,
    /// `lastKnownAccountUuid` is not the target (the value found, if any).
    UuidMismatch(Option<Uuid>),
    /// No "account active and logged in" line in the journal within the time limit.
    NoJournalConfirmation,
}

impl std::fmt::Display for VerifyFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyFailure::AppNotRunning => write!(f, "the Claude app did not reopen"),
            VerifyFailure::UuidMismatch(Some(u)) => {
                write!(f, "the app reports another account ({u})")
            }
            VerifyFailure::UuidMismatch(None) => write!(f, "the app reports no account"),
            VerifyFailure::NoJournalConfirmation => {
                write!(f, "the app journal never confirmed the sign-in")
            }
        }
    }
}

/// What happened to the rollback that follows a failed switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollbackOutcome {
    /// The previous session is back and the app was relaunched.
    Done,
    /// The previous session is back but the app could not be relaunched.
    DoneNotRelaunched(String),
    /// Nothing had been touched yet, no rollback needed.
    NotNeeded,
}

/// Errors of [`crate::Switcher::switch_to`]. Variants that happen after the
/// profile was touched carry the rollback outcome.
#[derive(Debug, Error)]
pub enum SwitchError {
    /// No vault copy for the target: the caller must run the automatic login.
    #[error("no vault copy for account {0}")]
    NoSnapshot(Uuid),
    /// The Claude app refused to quit (graceful, then forced).
    #[error("the Claude app would not close")]
    AppWontClose,
    /// The verification failed; the previous session was restored.
    #[error("verification failed: {reason} (rollback: {rollback:?})")]
    VerifyFailed {
        reason: VerifyFailure,
        rollback: RollbackOutcome,
    },
    /// The restored copy is dead (401 / invalid_grant / login screen): the
    /// caller must sign in again. The previous session was restored.
    #[error("the vault copy is no longer accepted, sign-in required (rollback: {rollback:?})")]
    LoginScreen { rollback: RollbackOutcome },
    /// Another switch is running (in this process or another one).
    #[error("another switch is already running")]
    Busy,
    /// The rollback itself failed: the previous session is in the vault
    /// (copy taken before the switch), restore it by hand.
    #[error("switch failed ({cause}) and the rollback failed too: {rollback_error}")]
    RollbackFailed {
        cause: String,
        rollback_error: String,
    },
    /// Profile, vault, filesystem or system error. `rollback` tells whether
    /// the profile had been touched.
    #[error("{source} (rollback: {rollback:?})")]
    Session {
        #[source]
        source: SessionError,
        rollback: RollbackOutcome,
    },
}

impl SwitchError {
    /// `Io` as the issue was met before anything was touched.
    pub(crate) fn early(source: SessionError) -> Self {
        SwitchError::Session {
            source,
            rollback: RollbackOutcome::NotNeeded,
        }
    }

    /// Convenience used by the UI layer: an I/O error without the wrapper.
    pub fn is_io(&self) -> bool {
        matches!(
            self,
            SwitchError::Session {
                source: SessionError::Io { .. },
                ..
            }
        )
    }
}
