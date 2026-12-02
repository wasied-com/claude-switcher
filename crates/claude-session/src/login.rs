//! First sign-in of an account on this computer (no vault copy yet, or a dead one).
//!
//! The machine drives the sign-in screen of Claude Desktop through two small ports, so it is tested without the
//! app: [`LoginUi`] (types the address and the code in the app) and [`CodeSource`] (asks the backend for the
//! sign-in code). See [`Switcher::login`] for the steps and the rollback.

use std::sync::Arc;
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::config::{self, AccountKeys};
use crate::error::{RollbackOutcome, SessionError, SwitchError, VerifyFailure};
use crate::fsutil;
use crate::journal;
use crate::switch::{PreState, SwitchEvent, SwitchOptions, Switcher};

/// Why the sign-in screen could not be driven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiError {
    /// A screen, field or button the recipe needs never appeared (the text says which).
    NotFound(String),
    /// The operating system refuses to let this program drive another application
    /// (macOS: the Accessibility permission is missing).
    AccessDenied(String),
    /// Anything else (the helper crashed, timed out, answered nonsense).
    Failed(String),
}

impl std::fmt::Display for UiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UiError::NotFound(m) => write!(f, "sign-in screen: {m}"),
            UiError::AccessDenied(m) => write!(f, "interface control refused: {m}"),
            UiError::Failed(m) => write!(f, "interface control failed: {m}"),
        }
    }
}

impl std::error::Error for UiError {}

/// Drives the sign-in screen of the freshly launched Claude app. Implemented per OS (Windows: UI Automation,
/// macOS: Accessibility). Every call blocks until the screen reached its goal or the call gave up.
pub trait LoginUi: Send + Sync {
    /// Checked BEFORE anything is touched: can this program drive another application at all? macOS: asks for the
    /// Accessibility permission (the prompt appears the first time) and answers [`UiError::AccessDenied`] until it is
    /// granted, so a missing permission never costs the user an app restart. Default: always ready.
    fn ready(&self) -> Result<(), UiError> {
        Ok(())
    }
    /// From the freshly launched app to the "check your mail" screen: wait for the sign-in screen, accept the cookie
    /// banner, "Commencer", type `email`, "Continuer avec l'e-mail". Returns once the mail has been requested.
    fn submit_email(&self, email: &str) -> Result<(), UiError>;
    /// Types `code` in the verification field and submits it (the page also submits by itself at the 6th digit).
    /// Returns once the code has been typed; the verdict is read from the profile and the journal, not from here.
    fn submit_code(&self, code: &str) -> Result<(), UiError>;
}

/// Why the backend gave no code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeError {
    /// The request expired on the backend (10 minutes) or was never matched.
    Expired,
    /// The backend cannot be reached right now (the machine keeps trying until its own deadline).
    Unavailable(String),
    /// The backend refused (revoked device, unknown account): retrying will not help.
    Rejected(String),
}

impl std::fmt::Display for CodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CodeError::Expired => write!(f, "the sign-in request expired"),
            CodeError::Unavailable(m) => write!(f, "backend unavailable: {m}"),
            CodeError::Rejected(m) => write!(f, "backend refused: {m}"),
        }
    }
}

impl std::error::Error for CodeError {}

/// Where the sign-in code comes from (the backend, which gets it from the mail relay).
pub trait CodeSource: Send + Sync {
    /// Registers the wait for a code. MUST be called before the mail is requested: the backend only matches a mail
    /// received after the request. Returns the request id.
    fn request(&self) -> Result<String, CodeError>;
    /// One look at the request: `Ok(Some(code))` once the code arrived (given once), `Ok(None)` while it is pending.
    fn poll(&self, request: &str) -> Result<Option<String>, CodeError>;
}

/// Progress of a first sign-in, for the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginEvent {
    Started {
        target: Uuid,
    },
    /// Closing Claude, copying the current session, removing it (tokens and cookie only).
    Preparing,
    /// Claude restarted on its sign-in screen.
    LaunchingApp,
    RequestingCode,
    /// Typing the address in the sign-in screen.
    EnteringEmail,
    /// Seconds since the mail was requested.
    WaitingForCode {
        elapsed_secs: u64,
    },
    EnteringCode,
    /// Seconds since the code was typed.
    Verifying {
        elapsed_secs: u64,
    },
    /// Signed in: waiting for Claude to write the new session to its cookie file (Chromium only flushes its
    /// cookies about every 30 s; closing earlier loses the session). Seconds since the sign-in was confirmed.
    FlushingCookies {
        elapsed_secs: u64,
    },
    /// Signed in: Claude is closed once to copy the new session, then relaunched.
    SavingSession,
    RollingBack,
    RolledBack,
    Done,
}

type LoginCallback = Arc<dyn Fn(&LoginEvent) + Send + Sync>;

/// Timings and callback of a first sign-in.
pub struct LoginOptions {
    /// Same meaning as in [`SwitchOptions`].
    pub graceful_timeout: Duration,
    pub kill_timeout: Duration,
    pub settle: Duration,
    pub poll_interval: Duration,
    /// Time Claude has to prove the new account once the code is typed (default 60 s).
    pub verify_timeout: Duration,
    /// Wait for the code after the mail was requested (default 3 min).
    pub code_timeout: Duration,
    /// Period of the code polls (default 2 s).
    pub code_poll: Duration,
    /// Longest wait for Claude to write the new session to its cookie file once the sign-in is confirmed
    /// (default 45 s; Chromium flushes its cookies about every 30 s).
    pub cookie_flush_timeout: Duration,
    on_event: Option<LoginCallback>,
}

impl Default for LoginOptions {
    fn default() -> Self {
        let s = SwitchOptions::default();
        LoginOptions {
            graceful_timeout: s.graceful_timeout,
            kill_timeout: s.kill_timeout,
            settle: s.settle,
            poll_interval: s.poll_interval,
            verify_timeout: s.verify_timeout,
            code_timeout: Duration::from_secs(180),
            code_poll: Duration::from_secs(2),
            cookie_flush_timeout: Duration::from_secs(45),
            on_event: None,
        }
    }
}

impl LoginOptions {
    pub fn with_graceful_timeout(mut self, d: Duration) -> Self {
        self.graceful_timeout = d;
        self
    }
    pub fn with_kill_timeout(mut self, d: Duration) -> Self {
        self.kill_timeout = d;
        self
    }
    pub fn with_settle(mut self, d: Duration) -> Self {
        self.settle = d;
        self
    }
    pub fn with_poll_interval(mut self, d: Duration) -> Self {
        self.poll_interval = d;
        self
    }
    pub fn with_verify_timeout(mut self, d: Duration) -> Self {
        self.verify_timeout = d;
        self
    }
    pub fn with_code_timeout(mut self, d: Duration) -> Self {
        self.code_timeout = d;
        self
    }
    pub fn with_code_poll(mut self, d: Duration) -> Self {
        self.code_poll = d;
        self
    }
    pub fn with_cookie_flush_timeout(mut self, d: Duration) -> Self {
        self.cookie_flush_timeout = d;
        self
    }
    pub fn on_event(mut self, f: impl Fn(&LoginEvent) + Send + Sync + 'static) -> Self {
        self.on_event = Some(Arc::new(f));
        self
    }

    fn emit(&self, e: LoginEvent) {
        if let Some(f) = &self.on_event {
            f(&e);
        }
    }

    /// The timings as switch options (the close and rollback helpers of the switch protocol), forwarding the
    /// rollback steps to this callback.
    fn as_switch(&self) -> SwitchOptions {
        let cb = self.on_event.clone();
        let mut o = SwitchOptions::default()
            .with_graceful_timeout(self.graceful_timeout)
            .with_kill_timeout(self.kill_timeout)
            .with_settle(self.settle)
            .with_verify_timeout(self.verify_timeout)
            .with_poll_interval(self.poll_interval);
        if let Some(cb) = cb {
            o = o.on_event(move |e| match e {
                SwitchEvent::RollingBack => cb(&LoginEvent::RollingBack),
                SwitchEvent::RolledBack => cb(&LoginEvent::RolledBack),
                _ => {}
            });
        }
        o
    }
}

/// How a successful sign-in ended.
#[derive(Debug, Clone)]
pub struct LoginReport {
    pub target: Uuid,
    /// The account that was active before (when there was one): its session is in the vault.
    pub previous: Option<Uuid>,
    pub saved_previous: bool,
    pub elapsed: Duration,
}

/// Errors of [`Switcher::login`]. Everything after the profile was touched carries the rollback outcome: the
/// session of before is back (and Claude relaunched on it), or the error says it could not be.
#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    /// Another switch or sign-in is running.
    #[error("another switch is already running")]
    Busy,
    /// Claude refused to quit.
    #[error("the Claude app would not close")]
    AppWontClose,
    /// The sign-in screen could not be driven.
    #[error("{error} (rollback: {rollback:?})")]
    Ui {
        error: UiError,
        rollback: RollbackOutcome,
    },
    /// The backend failed to provide a code request.
    #[error("{error} (rollback: {rollback:?})")]
    Code {
        error: CodeError,
        rollback: RollbackOutcome,
    },
    /// No code within the time limit.
    #[error("the sign-in code did not arrive in time (rollback: {rollback:?})")]
    NoCode { rollback: RollbackOutcome },
    /// The code was typed but Claude did not prove the target account.
    #[error("sign-in not confirmed: {reason} (rollback: {rollback:?})")]
    VerifyFailed {
        reason: VerifyFailure,
        rollback: RollbackOutcome,
    },
    /// Signed in, but after the restart Claude is back on its sign-in screen (the new session was not saved): the
    /// copy was discarded and the previous session is back.
    #[error("the new session was lost at the restart (rollback: {rollback:?})")]
    NotPersisted { rollback: RollbackOutcome },
    /// Signed in and copied, but Claude did not come back up.
    #[error("signed in but the Claude app did not reopen: {0}")]
    NotReopened(String),
    /// The rollback itself failed: the previous session is in the vault.
    #[error("sign-in failed ({cause}) and the rollback failed too: {rollback_error}")]
    RollbackFailed {
        cause: String,
        rollback_error: String,
    },
    #[error("{source} (rollback: {rollback:?})")]
    Session {
        #[source]
        source: SessionError,
        rollback: RollbackOutcome,
    },
}

impl Switcher {
    fn ready_check(&self, ui: &dyn LoginUi) -> Result<(), LoginError> {
        ui.ready().map_err(|error| LoginError::Ui {
            error,
            rollback: RollbackOutcome::NotNeeded,
        })
    }

    /// Signs `target` (whose address is `email`) in Claude Desktop for the first time on this computer (or again, when
    /// its copy is dead), driving the sign-in screen. The steps:
    /// 1. close the app, copy the CURRENT session to the vault, remove the account (3 keys of `config.json` and the
    ///    cookie database: never "Se déconnecter", which revokes the session);
    /// 2. relaunch: the app shows its sign-in screen;
    /// 3. ask the backend to expect a code ([`CodeSource::request`]), THEN have the UI type the address
    ///    ([`LoginUi::submit_email`]);
    /// 4. poll for the code (up to `code_timeout`), type it ([`LoginUi::submit_code`]);
    /// 5. verify (`lastKnownAccountUuid` is the target, the journal says "account active and logged in", no 401);
    /// 6. wait until Claude has written the new session to its cookie file (it flushes every ~30 s), close the app
    ///    once more, copy the new session to the vault, relaunch;
    /// 7. check after the relaunch that Claude did not fall back on its sign-in screen (else the copy is discarded);
    /// 8. any failure before the end rolls back: close, restore the session of step 1, relaunch.
    pub fn login(
        &self,
        target: Uuid,
        email: &str,
        ui: &dyn LoginUi,
        codes: &dyn CodeSource,
        opts: &LoginOptions,
    ) -> Result<LoginReport, LoginError> {
        let started = Instant::now();
        let _lock = self.lock().map_err(|e| match e {
            SwitchError::Busy => LoginError::Busy,
            SwitchError::Session { source, rollback } => LoginError::Session { source, rollback },
            _ => LoginError::Busy,
        })?;
        self.ready_check(ui)?;
        opts.emit(LoginEvent::Started { target });
        let sw = opts.as_switch();
        let profile = self.vault().profile();
        let previous = profile.current_account();

        // 1. close, copy, remove
        opts.emit(LoginEvent::Preparing);
        let close = |s: &Switcher| {
            s.close_app(&sw)
                .map(|_| ())
                .map_err(|_| LoginError::AppWontClose)
        };
        close(self)?;
        // The concierge of a workstation may reopen the app right after it was closed.
        close(self)?;
        let pre = match self.capture_pre() {
            Ok(p) => p,
            Err(e) => {
                let _ = self.vault().app().launch();
                return Err(LoginError::Session {
                    source: e,
                    rollback: RollbackOutcome::NotNeeded,
                });
            }
        };
        let saved_previous = match self.vault().save_current_closed() {
            Ok(_) => true,
            Err(SessionError::NoSession) => false,
            Err(e) => {
                let msg = e.to_string();
                return Err(self.login_fail(&pre, false, &sw, msg, |rollback| {
                    LoginError::Session {
                        source: e,
                        rollback,
                    }
                }));
            }
        };
        if let Err(e) = self.remove_account() {
            let msg = e.to_string();
            return Err(
                self.login_fail(&pre, true, &sw, msg, |rollback| LoginError::Session {
                    source: e,
                    rollback,
                }),
            );
        }

        // 2. relaunch on the sign-in screen
        opts.emit(LoginEvent::LaunchingApp);
        if let Err(e) = self.vault().app().launch() {
            let msg = e.to_string();
            return Err(
                self.login_fail(&pre, true, &sw, msg, |rollback| LoginError::Session {
                    source: e,
                    rollback,
                }),
            );
        }

        // 3. the request first, then the address
        opts.emit(LoginEvent::RequestingCode);
        let request =
            match codes.request() {
                Ok(r) => r,
                Err(error) => {
                    let msg = error.to_string();
                    return Err(self.login_fail(&pre, true, &sw, msg, |rollback| {
                        LoginError::Code { error, rollback }
                    }));
                }
            };
        opts.emit(LoginEvent::EnteringEmail);
        if let Err(error) = ui.submit_email(email) {
            let msg = error.to_string();
            return Err(
                self.login_fail(&pre, true, &sw, msg, |rollback| LoginError::Ui {
                    error,
                    rollback,
                }),
            );
        }

        // 4. wait for the code, type it
        let code = match self.wait_code(codes, &request, opts) {
            Ok(c) => c,
            Err(WaitFailure::Timeout) => {
                return Err(
                    self.login_fail(&pre, true, &sw, "no code".into(), |rollback| {
                        LoginError::NoCode { rollback }
                    }),
                );
            }
            Err(WaitFailure::Backend(error)) => {
                let msg = error.to_string();
                return Err(
                    self.login_fail(&pre, true, &sw, msg, |rollback| match error {
                        CodeError::Expired => LoginError::NoCode { rollback },
                        other => LoginError::Code {
                            error: other,
                            rollback,
                        },
                    }),
                );
            }
        };
        opts.emit(LoginEvent::EnteringCode);
        let typed_at = journal::local_now_secs();
        if let Err(error) = ui.submit_code(&code) {
            let msg = error.to_string();
            return Err(
                self.login_fail(&pre, true, &sw, msg, |rollback| LoginError::Ui {
                    error,
                    rollback,
                }),
            );
        }
        drop(code);

        // 5. verify
        if let Err(reason) = self.verify_login(target, typed_at, opts) {
            let msg = reason.to_string();
            return Err(self.login_fail(&pre, true, &sw, msg, |rollback| {
                LoginError::VerifyFailed { reason, rollback }
            }));
        }

        // 6. Chromium writes its cookies to disk about every 30 s: closing before the session cookie is in the file
        // loses the session (measured: pcportable, killed 27 s after the cookie was set).
        self.wait_cookie_flush(opts, std::time::SystemTime::now());

        // copy the new session (tokens rotate: the copy is taken with the app closed), relaunch
        opts.emit(LoginEvent::SavingSession);
        if let Err(_e) = close(self) {
            return Err(
                self.login_fail(&pre, true, &sw, "the app would not close".into(), |_| {
                    LoginError::AppWontClose
                }),
            );
        }
        // The app may not have written the account uuid yet (see verify_login): the sign-in was proven, write it.
        let p = self.vault().profile();
        if let Ok(keys) = p.account_keys()
            && keys.uuid().is_none()
        {
            let _ = config::merge_account_keys(&p.config, &keys.with_uuid(target));
        }
        if let Err(e) = self.vault().save_current_closed() {
            let msg = e.to_string();
            return Err(
                self.login_fail(&pre, true, &sw, msg, |rollback| LoginError::Session {
                    source: e,
                    rollback,
                }),
            );
        }
        let relaunched_at = journal::local_now_secs();
        if let Err(e) = self.vault().app().launch() {
            return Err(LoginError::NotReopened(e.to_string()));
        }

        // 7. the proof that matters: the app, restarted from the saved profile, is still signed in
        if !self.verify_relaunch(target, relaunched_at, opts) {
            let _ = self.vault().remove(target);
            return Err(
                self.login_fail(&pre, true, &sw, "session lost at restart".into(), |rollback| {
                    LoginError::NotPersisted { rollback }
                }),
            );
        }
        opts.emit(LoginEvent::Done);
        Ok(LoginReport {
            target,
            previous,
            saved_previous,
            elapsed: started.elapsed(),
        })
    }

    /// Waits (up to `cookie_flush_timeout`) until the cookie file holds the session cookie: its content says so, or,
    /// when the file cannot be read while the app runs (Windows: Chromium locks it, measured on pcportable), it was
    /// rewritten after `confirmed_at` (the sign-in was confirmed, so the session cookie was already pending).
    fn wait_cookie_flush(&self, opts: &LoginOptions, confirmed_at: std::time::SystemTime) {
        let start = Instant::now();
        let mut last_emit = u64::MAX;
        loop {
            let path = &self.vault().profile().cookies;
            if cookie_file_has_session(path) || cookie_file_written_since(path, confirmed_at) {
                return;
            }
            if start.elapsed() >= opts.cookie_flush_timeout {
                return;
            }
            let secs = start.elapsed().as_secs();
            if secs != last_emit {
                last_emit = secs;
                opts.emit(LoginEvent::FlushingCookies { elapsed_secs: secs });
            }
            std::thread::sleep(opts.poll_interval);
        }
    }

    /// After the final relaunch: true once the app is running on `target` and says it is logged in; false when it
    /// fell back on its sign-in screen, or gave no proof within `verify_timeout`.
    fn verify_relaunch(
        &self,
        target: Uuid,
        since: chrono::NaiveDateTime,
        opts: &LoginOptions,
    ) -> bool {
        let start = Instant::now();
        loop {
            let running = self.running();
            let uuid = self.vault().profile().try_current_account().ok().flatten();
            let scan = journal::scan_account(self.vault().profile(), since, Some(target));
            let account_ok = uuid == Some(target) || (uuid.is_none() && scan.account_mentioned);
            if running && account_ok && scan.logged_in {
                return true;
            }
            if (scan.signed_out && start.elapsed() >= Duration::from_secs(20))
                || (running && uuid.is_none() && !scan.account_mentioned && start.elapsed() >= Duration::from_secs(20))
            {
                return false;
            }
            if start.elapsed() >= opts.verify_timeout {
                return false;
            }
            std::thread::sleep(opts.poll_interval);
        }
    }

    /// Removes the signed-in account from the profile: the 3 keys of `config.json` and the cookie database with its
    /// journal. Everything else (settings, window state, device registry) stays. The app is closed.
    fn remove_account(&self) -> Result<(), SessionError> {
        let p = self.vault().profile();
        config::merge_account_keys(&p.config, &AccountKeys::default())?;
        fsutil::remove_if_exists(&p.cookies_journal)?;
        fsutil::remove_if_exists(&p.cookies)
    }

    /// Rolls back after `cause` and builds the error to return.
    fn login_fail(
        &self,
        pre: &PreState,
        touched: bool,
        sw: &SwitchOptions,
        cause: String,
        make: impl FnOnce(RollbackOutcome) -> LoginError,
    ) -> LoginError {
        match self.rollback(pre, touched, sw) {
            Ok(outcome) => make(outcome),
            Err(rollback_error) => LoginError::RollbackFailed {
                cause,
                rollback_error,
            },
        }
    }

    fn wait_code(
        &self,
        codes: &dyn CodeSource,
        request: &str,
        opts: &LoginOptions,
    ) -> Result<String, WaitFailure> {
        let start = Instant::now();
        let mut last_emit = u64::MAX;
        loop {
            match codes.poll(request) {
                Ok(Some(code)) => return Ok(code),
                Ok(None) => {}
                // A network blip must not abort a wait that may still succeed: the deadline decides.
                Err(CodeError::Unavailable(_)) => {}
                Err(e) => return Err(WaitFailure::Backend(e)),
            }
            if start.elapsed() >= opts.code_timeout {
                return Err(WaitFailure::Timeout);
            }
            let secs = start.elapsed().as_secs();
            if secs != last_emit {
                last_emit = secs;
                opts.emit(LoginEvent::WaitingForCode { elapsed_secs: secs });
            }
            std::thread::sleep(
                opts.code_poll
                    .min(opts.code_timeout.saturating_sub(start.elapsed()))
                    .max(Duration::from_millis(1)),
            );
        }
    }

    /// Waits for the app to prove the target account after the code was typed. Journal lines older than the typing
    /// are ignored: the sign-in screen itself logs 401s.
    fn verify_login(
        &self,
        target: Uuid,
        typed_at: chrono::NaiveDateTime,
        opts: &LoginOptions,
    ) -> Result<(), VerifyFailure> {
        let start = Instant::now();
        let mut last_emit = u64::MAX;
        loop {
            let running = self.running();
            let keys = self.vault().profile().account_keys().ok();
            let uuid = keys.as_ref().and_then(|k| k.uuid());
            let tokens = keys.as_ref().is_some_and(|k| k.has_tokens());
            let scan = journal::scan_account(self.vault().profile(), typed_at, Some(target));
            // The tokens of the target in config.json are what the server issued for the code; the journal confirms
            // the app took them. A 401 line is not held against a sign-in that just produced fresh tokens.
            // Recent app versions (Windows MSIX 18.x, measured 2026-12-02) sign in with the session cookie and issue
            // the tokens only later, on demand: the journal line "account active and logged in" after the code was
            // typed, with the target in config.json, is then the proof.
            // The same versions may not write lastKnownAccountUuid at once: the journal line of the sign-in that names
            // the target ("Login-state transition ... -> <uuid>") stands for it while the key is absent.
            let account_ok = uuid == Some(target) || (uuid.is_none() && scan.account_mentioned);
            if running
                && account_ok
                && ((tokens && (scan.logged_in || scan.account_mentioned)) || scan.logged_in)
            {
                return Ok(());
            }
            if start.elapsed() >= opts.verify_timeout {
                return Err(if !running {
                    VerifyFailure::AppNotRunning
                } else if uuid != Some(target) {
                    VerifyFailure::UuidMismatch(uuid)
                } else {
                    VerifyFailure::NoJournalConfirmation
                });
            }
            let secs = start.elapsed().as_secs();
            if secs != last_emit {
                last_emit = secs;
                opts.emit(LoginEvent::Verifying { elapsed_secs: secs });
            }
            std::thread::sleep(opts.poll_interval);
        }
    }
}

/// True when the cookie database on disk already holds the session cookie (proof of a Chromium flush).
fn cookie_file_has_session(path: &std::path::Path) -> bool {
    std::fs::read(path)
        .map(|b| crate::profile::cookies_hold_session(&b))
        .unwrap_or(false)
}

/// True when the cookie database was modified after `since` (a Chromium flush).
fn cookie_file_written_since(path: &std::path::Path, since: std::time::SystemTime) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .is_ok_and(|t| t > since)
}

enum WaitFailure {
    Timeout,
    Backend(CodeError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cookie_file_rewritten_after_the_confirmation_counts_as_flushed() {
        let dir = std::env::temp_dir().join(format!("cs-flush-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("Cookies");
        std::fs::write(&f, b"before").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let confirmed = std::time::SystemTime::now();
        assert!(!cookie_file_written_since(&f, confirmed), "untouched since");
        std::thread::sleep(Duration::from_millis(50));
        std::fs::write(&f, b"after").unwrap();
        assert!(cookie_file_written_since(&f, confirmed));
        assert!(!cookie_file_written_since(&dir.join("absent"), confirmed));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
