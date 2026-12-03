//! The account switch protocol (see the crate docs for the 7 steps).

use std::fs::File;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::config::{self, AccountKeys};
use crate::error::{RollbackOutcome, SessionError, SwitchError, VerifyFailure};
use crate::fsutil;
use crate::journal;
use crate::snapshot::Snapshot;
use crate::vault::Vault;

/// Progress of a switch, for the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchEvent {
    Started {
        target: Uuid,
    },
    CheckingSnapshot,
    ClosingApp,
    ForcingClose,
    AppClosed {
        forced: bool,
    },
    SavingCurrent,
    /// The copy of the departing session failed (the text says why): the switch goes on, the previous account only
    /// keeps its older copy (or none: signing in to it again will be needed).
    SaveFailed {
        reason: String,
    },
    ApplyingTarget,
    LaunchingApp,
    /// Seconds since the launch.
    Verifying {
        elapsed_secs: u64,
    },
    Verified,
    RollingBack,
    RolledBack,
    Done,
}

type Callback = Box<dyn Fn(&SwitchEvent) + Send + Sync>;

/// Timings and callback of a switch.
pub struct SwitchOptions {
    /// Wait after the polite close request before killing (default 20 s; 8 s on Windows, where Claude never quit
    /// on the close request in the real tests: the full wait was always followed by the kill).
    pub graceful_timeout: Duration,
    /// Wait for all processes to be gone after the kill (default 10 s).
    pub kill_timeout: Duration,
    /// Pause once the app is gone, so file handles are released (default 2 s).
    pub settle: Duration,
    /// Time the app has to prove the new account (default 60 s).
    pub verify_timeout: Duration,
    /// Poll period for processes and journal (default 500 ms).
    pub poll_interval: Duration,
    on_event: Option<Callback>,
}

impl Default for SwitchOptions {
    fn default() -> Self {
        SwitchOptions {
            graceful_timeout: Duration::from_secs(if cfg!(windows) { 8 } else { 20 }),
            kill_timeout: Duration::from_secs(10),
            settle: Duration::from_secs(2),
            verify_timeout: Duration::from_secs(60),
            poll_interval: Duration::from_millis(500),
            on_event: None,
        }
    }
}

impl SwitchOptions {
    /// Sets the wait before the forced kill.
    pub fn with_graceful_timeout(mut self, d: Duration) -> Self {
        self.graceful_timeout = d;
        self
    }

    /// Sets the wait for all processes to disappear after the kill.
    pub fn with_kill_timeout(mut self, d: Duration) -> Self {
        self.kill_timeout = d;
        self
    }

    /// Sets the pause once the app is gone.
    pub fn with_settle(mut self, d: Duration) -> Self {
        self.settle = d;
        self
    }

    /// Sets the time the app has to prove the new account.
    pub fn with_verify_timeout(mut self, d: Duration) -> Self {
        self.verify_timeout = d;
        self
    }

    /// Sets the poll period of the process list and of the journal.
    pub fn with_poll_interval(mut self, d: Duration) -> Self {
        self.poll_interval = d;
        self
    }

    /// Registers the progress callback.
    pub fn on_event(mut self, f: impl Fn(&SwitchEvent) + Send + Sync + 'static) -> Self {
        self.on_event = Some(Box::new(f));
        self
    }

    fn emit(&self, e: SwitchEvent) {
        if let Some(f) = &self.on_event {
            f(&e);
        }
    }
}

/// How a successful switch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchOutcome {
    Switched,
    /// The profile was already on the target: nothing was done.
    AlreadyActive,
}

#[derive(Debug, Clone)]
pub struct SwitchReport {
    pub target: Uuid,
    /// The account that was active before (when there was one).
    pub previous: Option<Uuid>,
    pub outcome: SwitchOutcome,
    /// The app had to be killed (it ignored the polite request).
    pub forced_kill: bool,
    /// The previous session was copied to the vault.
    pub saved_previous: bool,
    /// Why the copy of the previous session failed (the switch went on anyway), when it did.
    pub save_error: Option<String>,
    pub elapsed: Duration,
}

/// The profile exactly as it was before the switch.
pub(crate) struct PreState {
    config_bytes: Vec<u8>,
    keys: AccountKeys,
    cookies: Option<Vec<u8>>,
    journal: Option<Vec<u8>>,
}

/// Runs switches over a [`Vault`] (which holds the profile and the app control).
pub struct Switcher {
    vault: Vault,
    lock_path: PathBuf,
}

impl Switcher {
    pub fn new(vault: Vault) -> Switcher {
        let lock_path = vault
            .dir()
            .parent()
            .map(|p| p.join("switch.lock"))
            .unwrap_or_else(|| PathBuf::from("switch.lock"));
        Switcher { vault, lock_path }
    }

    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    pub(crate) fn lock(&self) -> Result<File, SwitchError> {
        let f = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&self.lock_path)
            .map_err(|e| SwitchError::early(SessionError::io(&self.lock_path, e)))?;
        f.try_lock().map_err(|_| SwitchError::Busy)?;
        Ok(f)
    }

    pub(crate) fn running(&self) -> bool {
        self.vault
            .app()
            .running_pids()
            .map(|p| !p.is_empty())
            .unwrap_or(true)
    }

    fn wait_gone(&self, limit: Duration, poll: Duration) -> bool {
        let start = Instant::now();
        loop {
            if !self.running() {
                return true;
            }
            if start.elapsed() >= limit {
                return false;
            }
            std::thread::sleep(
                poll.min(limit.saturating_sub(start.elapsed()))
                    .max(Duration::from_millis(1)),
            );
        }
    }

    /// Closes the app: polite request, then kill. `Ok(forced)`.
    pub(crate) fn close_app(&self, opts: &SwitchOptions) -> Result<bool, SwitchError> {
        if !self.running() {
            return Ok(false);
        }
        opts.emit(SwitchEvent::ClosingApp);
        let app = self.vault.app();
        let _ = app.request_close();
        if self.wait_gone(opts.graceful_timeout, opts.poll_interval) {
            std::thread::sleep(opts.settle);
            opts.emit(SwitchEvent::AppClosed { forced: false });
            return Ok(false);
        }
        opts.emit(SwitchEvent::ForcingClose);
        let _ = app.force_kill();
        if !self.wait_gone(opts.kill_timeout, opts.poll_interval) {
            return Err(SwitchError::AppWontClose);
        }
        std::thread::sleep(opts.settle);
        opts.emit(SwitchEvent::AppClosed { forced: true });
        Ok(true)
    }

    pub(crate) fn capture_pre(&self) -> Result<PreState, SessionError> {
        let profile = self.vault.profile();
        let config_bytes = profile.read_config_bytes()?;
        let keys = AccountKeys::from_config(&config::parse(&config_bytes)?);
        Ok(PreState {
            config_bytes,
            keys,
            cookies: fsutil::read_optional(&profile.cookies)?,
            journal: fsutil::read_optional(&profile.cookies_journal)?,
        })
    }

    /// Puts the target session in the profile. The app is closed.
    fn apply(&self, snap: &Snapshot) -> Result<(), SessionError> {
        let p = self.vault.profile();
        // A journal next to a database it does not belong to corrupts it: it goes first.
        fsutil::remove_if_exists(&p.cookies_journal)?;
        fsutil::atomic_write(&p.cookies, &snap.cookies, false)?;
        if let Some(j) = &snap.cookies_journal {
            fsutil::atomic_write(&p.cookies_journal, j, false)?;
        }
        config::merge_account_keys(&p.config, &snap.keys)
    }

    /// Puts the profile back as captured. The app is closed.
    fn restore(&self, pre: &PreState) -> Result<(), SessionError> {
        let p = self.vault.profile();
        fsutil::remove_if_exists(&p.cookies_journal)?;
        fsutil::write_or_remove(&p.cookies, pre.cookies.as_deref())?;
        fsutil::write_or_remove(&p.cookies_journal, pre.journal.as_deref())?;
        // Merge the three keys back (the app may have rewritten other settings
        // meanwhile); if config.json no longer parses, restore it whole.
        match config::merge_account_keys(&p.config, &pre.keys) {
            Ok(()) => Ok(()),
            Err(SessionError::BadConfig(_)) => {
                fsutil::atomic_write(&p.config, &pre.config_bytes, false)
            }
            Err(e) => Err(e),
        }
    }

    /// Rollback: close the app, restore the profile if it was touched, relaunch.
    pub(crate) fn rollback(
        &self,
        pre: &PreState,
        touched: bool,
        opts: &SwitchOptions,
    ) -> Result<RollbackOutcome, String> {
        opts.emit(SwitchEvent::RollingBack);
        self.close_app(opts).map_err(|e| e.to_string())?;
        if touched {
            self.restore(pre).map_err(|e| e.to_string())?;
        }
        match self.vault.app().launch() {
            Ok(()) => {
                opts.emit(SwitchEvent::RolledBack);
                Ok(RollbackOutcome::Done)
            }
            Err(e) => Ok(RollbackOutcome::DoneNotRelaunched(e.to_string())),
        }
    }

    /// Rolls back after `cause` and builds the error to return.
    pub(crate) fn fail_with(
        &self,
        pre: &PreState,
        touched: bool,
        opts: &SwitchOptions,
        cause: String,
        make: impl FnOnce(RollbackOutcome) -> SwitchError,
    ) -> SwitchError {
        match self.rollback(pre, touched, opts) {
            Ok(outcome) => make(outcome),
            Err(rollback_error) => SwitchError::RollbackFailed {
                cause,
                rollback_error,
            },
        }
    }

    /// Waits for the app to prove the new account.
    fn verify(
        &self,
        target: Uuid,
        since: chrono::NaiveDateTime,
        opts: &SwitchOptions,
    ) -> Result<(), VerifyOutcome> {
        let start = Instant::now();
        let mut last_emit = 0u64;
        loop {
            let running = self.running();
            let uuid = self.vault.profile().try_current_account().ok().flatten();
            let scan = journal::scan(self.vault.profile(), since);
            if scan.auth_failure {
                return Err(VerifyOutcome::Dead);
            }
            if running && uuid == Some(target) && scan.logged_in {
                return Ok(());
            }
            if start.elapsed() >= opts.verify_timeout {
                return Err(if !running {
                    VerifyOutcome::Failed(VerifyFailure::AppNotRunning)
                } else if uuid.is_none() {
                    VerifyOutcome::Dead
                } else if uuid != Some(target) {
                    VerifyOutcome::Failed(VerifyFailure::UuidMismatch(uuid))
                } else {
                    VerifyOutcome::Failed(VerifyFailure::NoJournalConfirmation)
                });
            }
            let secs = start.elapsed().as_secs();
            if secs != last_emit {
                last_emit = secs;
                opts.emit(SwitchEvent::Verifying { elapsed_secs: secs });
            }
            std::thread::sleep(opts.poll_interval);
        }
    }

    /// Switches the Claude app to `target`. The 7 steps:
    /// 1. a vault copy of the target must exist (else `NoSnapshot`: run the automatic login);
    /// 2. close the app (polite, then forced) and wait for ALL its processes;
    /// 3. copy the CURRENT session to the vault (tokens rotate, never reuse a stale copy); this is also the copy of an
    ///    account just signed in by [`Switcher::login`], which leaves none; a failure is reported, never fatal;
    /// 4. put the target in place: merge the 3 keys of `config.json`, swap the cookie database;
    /// 5. relaunch the app;
    /// 6. verify: `lastKnownAccountUuid` is the target, the newest journal says
    ///    "account active and logged in", no 401 / invalid_grant;
    /// 7. any failure after step 2 rolls back to the state of step 3 and relaunches.
    pub fn switch_to(
        &self,
        target: Uuid,
        opts: &SwitchOptions,
    ) -> Result<SwitchReport, SwitchError> {
        let started = Instant::now();
        let _lock = self.lock()?;
        opts.emit(SwitchEvent::Started { target });
        let profile = self.vault.profile();
        let previous = profile.current_account();
        let report = |outcome, forced_kill, saved_previous, save_error| SwitchReport {
            target,
            previous,
            outcome,
            forced_kill,
            saved_previous,
            save_error,
            elapsed: started.elapsed(),
        };
        if previous == Some(target) {
            opts.emit(SwitchEvent::Done);
            return Ok(report(SwitchOutcome::AlreadyActive, false, false, None));
        }

        // 1. the target copy
        opts.emit(SwitchEvent::CheckingSnapshot);
        let snap = match self.vault.load(target) {
            Ok(s) => s,
            Err(SessionError::NoSnapshot(u)) => return Err(SwitchError::NoSnapshot(u)),
            Err(e) => return Err(SwitchError::early(e)),
        };
        if snap.cookies.is_empty() || !(snap.keys.has_tokens() || crate::profile::cookies_hold_session(&snap.cookies)) {
            return Err(SwitchError::early(SessionError::CorruptSnapshot(
                "the copy has no tokens or no cookies".into(),
            )));
        }

        // 2. close
        let forced = self.close_app(opts)?;

        // The concierge of a workstation may reopen the app right after it was closed:
        // check again (no-op when it is still closed) before reading the profile.
        self.close_app(opts)?;

        // Profile as it is now (app closed): the rollback target.
        let pre = match self.capture_pre() {
            Ok(p) => p,
            Err(e) => {
                let _ = self.vault.app().launch();
                return Err(SwitchError::early(e));
            }
        };

        // 3. save the current session
        opts.emit(SwitchEvent::SavingCurrent);
        // A failure here never keeps the person from leaving (it is reported, not raised): the account they leave
        // keeps its older copy, or has none and will need a sign-in when they come back.
        let mut save_error = None;
        let saved_previous = match self.vault.save_current_closed() {
            Ok(_) => true,
            Err(SessionError::NoSession) => false,
            Err(e) => {
                let reason = e.to_string();
                opts.emit(SwitchEvent::SaveFailed {
                    reason: reason.clone(),
                });
                save_error = Some(reason);
                false
            }
        };

        // 4. apply the target (the app must still be closed: a reopened app would overwrite it)
        opts.emit(SwitchEvent::ApplyingTarget);
        if let Err(SwitchError::AppWontClose) = self.close_app(opts) {
            return Err(self.fail_with(
                &pre,
                false,
                opts,
                "the app reopened and would not close".into(),
                |_| SwitchError::AppWontClose,
            ));
        }
        if let Err(e) = self.apply(&snap) {
            let msg = e.to_string();
            return Err(
                self.fail_with(&pre, true, opts, msg, |rb| SwitchError::Session {
                    source: e,
                    rollback: rb,
                }),
            );
        }

        // 5. launch
        opts.emit(SwitchEvent::LaunchingApp);
        let since = journal::local_now_secs();
        if let Err(e) = self.vault.app().launch() {
            let msg = e.to_string();
            return Err(
                self.fail_with(&pre, true, opts, msg, |rb| SwitchError::Session {
                    source: e,
                    rollback: rb,
                }),
            );
        }

        // 6. verify, 7. rollback on failure
        match self.verify(target, since, opts) {
            Ok(()) => {
                opts.emit(SwitchEvent::Verified);
                opts.emit(SwitchEvent::Done);
                Ok(report(SwitchOutcome::Switched, forced, saved_previous, save_error))
            }
            Err(VerifyOutcome::Dead) => {
                Err(
                    self.fail_with(&pre, true, opts, "sign-in required".into(), |rollback| {
                        SwitchError::LoginScreen { rollback }
                    }),
                )
            }
            Err(VerifyOutcome::Failed(reason)) => {
                let msg = reason.to_string();
                Err(self.fail_with(&pre, true, opts, msg, |rollback| {
                    SwitchError::VerifyFailed { reason, rollback }
                }))
            }
        }
    }
}

enum VerifyOutcome {
    /// 401 / invalid_grant, or the app dropped the session (login screen).
    Dead,
    Failed(VerifyFailure),
}
