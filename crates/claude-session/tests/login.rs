//! End-to-end tests of the first sign-in on fake profiles, a fake app, a fake sign-in screen and a fake backend.

use std::sync::{Arc, Mutex};

use claude_session::{
    CodeError, CodeSource, LoginError, LoginEvent, LoginOptions, LoginUi, RollbackOutcome, UiError,
    VerifyFailure,
};
use serde_json::{Value, json};
use uuid::Uuid;

mod common;
use common::*;

const EMAIL: &str = "b@example.test";
const CODE: &str = "123456";

/// What the fake screen does when the code is typed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OnCode {
    /// The app signs in as the target.
    SignIn,
    /// The app signs in as another account.
    SignInAsOther,
    /// The app signs in as the target with the session cookie only: no OAuth token yet (Windows MSIX 18.x, measured
    /// 2026-12-02 on CHATONPC: "nothing usable is held (cold miss)" after a successful sign-in).
    SignInWithoutTokens,
    /// Same, and the app has not written lastKnownAccountUuid yet: only the journal names the account (measured
    /// 2026-12-02 on CHATONPC: lastKnownAccountUuid absent while "Login-state transition ... -> <uuid>" is logged).
    SignInWithoutUuid,
    /// The code is wrong: nothing happens.
    Nothing,
}

/// The sign-in screen of the app, as seen by the engine: typing the code signs the account in (writes the session
/// into the profile and the journal), like the real app does.
struct FakeUi {
    env_profile: claude_session::Profile,
    app: Arc<FakeApp>,
    target: Uuid,
    other: Uuid,
    on_code: OnCode,
    fail_email: Mutex<Option<UiError>>,
    not_ready: Mutex<Option<UiError>>,
    /// Chromium only writes its cookies later: the session cookie reaches the file after this delay.
    cookie_delay: Mutex<Option<std::time::Duration>>,
    /// Windows: Chromium locks the cookie file, so its content cannot be read while the app runs: the late flush is
    /// then only visible as a new modification time (the content written here never names the session cookie).
    cookie_locked: Mutex<bool>,
    log: Arc<Mutex<Vec<String>>>,
}

impl LoginUi for FakeUi {
    fn ready(&self) -> Result<(), UiError> {
        match self.not_ready.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn submit_email(&self, email: &str) -> Result<(), UiError> {
        self.log.lock().unwrap().push(format!("email:{email}"));
        match self.fail_email.lock().unwrap().take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn submit_code(&self, code: &str) -> Result<(), UiError> {
        self.log.lock().unwrap().push("code".to_string());
        assert_eq!(code, CODE);
        let account = match self.on_code {
            OnCode::Nothing => return Ok(()),
            OnCode::SignIn | OnCode::SignInWithoutTokens | OnCode::SignInWithoutUuid => self.target,
            OnCode::SignInAsOther => self.other,
        };
        let fresh = config_for(account, "NEW", false);
        let mut cfg: Value =
            serde_json::from_slice(&std::fs::read(&self.env_profile.config).unwrap()).unwrap();
        for k in claude_session::ACCOUNT_KEYS {
            match fresh.get(k) {
                Some(v)
                    if !(matches!(self.on_code, OnCode::SignInWithoutTokens | OnCode::SignInWithoutUuid)
                        && k.starts_with("oauth:"))
                        && !(matches!(self.on_code, OnCode::SignInWithoutUuid) && k == "lastKnownAccountUuid") =>
                {
                    cfg[k] = v.clone();
                }
                _ => {
                    cfg.as_object_mut().unwrap().remove(k);
                }
            }
        }
        std::fs::write(
            &self.env_profile.config,
            serde_json::to_vec_pretty(&cfg).unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(self.env_profile.cookies.parent().unwrap()).unwrap();
        let delay = *self.cookie_delay.lock().unwrap();
        let locked = *self.cookie_locked.lock().unwrap();
        match delay {
            None => std::fs::write(&self.env_profile.cookies, cookie_bytes("NEW")).unwrap(),
            Some(d) => {
                // the file exists (empty schema) but the session cookie is only flushed later
                std::fs::write(&self.env_profile.cookies, b"SQLite format 3\0EMPTY").unwrap();
                let path = self.env_profile.cookies.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(d);
                    let flushed = if locked {
                        b"SQLite format 3\0FLUSHED".to_vec()
                    } else {
                        cookie_bytes("NEW")
                    };
                    let _ = std::fs::write(path, flushed);
                });
            }
        }
        if matches!(self.on_code, OnCode::SignInWithoutUuid) {
            self.app.log(
                "main.log",
                &format!("[account] Login-state transition (loggedOut: true -> false, uuid: <none> -> {account})"),
            );
        } else {
            self.app
                .log("main.log", &format!("signed in accountId={account}"));
        }
        self.app
            .log("main.log", "claude.ai account active and logged in");
        Ok(())
    }
}

/// A backend that answers `polls_before_ready` times "pending", then gives the code once.
struct FakeCodes {
    log: Arc<Mutex<Vec<String>>>,
    pending: Mutex<usize>,
    request_error: Option<CodeError>,
    poll_error: Mutex<Option<CodeError>>,
    transient: Mutex<usize>,
}

impl FakeCodes {
    fn new(log: Arc<Mutex<Vec<String>>>, pending: usize) -> FakeCodes {
        FakeCodes {
            log,
            pending: Mutex::new(pending),
            request_error: None,
            poll_error: Mutex::new(None),
            transient: Mutex::new(0),
        }
    }
}

impl CodeSource for FakeCodes {
    fn request(&self) -> Result<String, CodeError> {
        self.log.lock().unwrap().push("request".to_string());
        match &self.request_error {
            Some(e) => Err(e.clone()),
            None => Ok("req-1".to_string()),
        }
    }

    fn poll(&self, request: &str) -> Result<Option<String>, CodeError> {
        assert_eq!(request, "req-1");
        {
            let mut t = self.transient.lock().unwrap();
            if *t > 0 {
                *t -= 1;
                return Err(CodeError::Unavailable("offline".into()));
            }
        }
        if let Some(e) = self.poll_error.lock().unwrap().take() {
            return Err(e);
        }
        let mut n = self.pending.lock().unwrap();
        if *n == usize::MAX {
            return Ok(None);
        }
        if *n > 0 {
            *n -= 1;
            return Ok(None);
        }
        Ok(Some(CODE.to_string()))
    }
}

struct Rig {
    env: Env,
    ui: FakeUi,
    codes: FakeCodes,
    log: Arc<Mutex<Vec<String>>>,
}

/// Profile on A with a session, no copy of B anywhere. Launch 0 is the sign-in screen (no "logged in" line), the
/// following ones are healthy.
fn rig(layout: Layout, pending: usize, on_code: OnCode) -> Rig {
    let env = Env::new(layout);
    env.put_session(UUID_A, "A", true, true);
    env.app.set_running(true);
    env.app.scenarios(vec![
        Scenario::NoJournal,
        Scenario::Healthy,
        Scenario::Healthy,
    ]);
    let log = Arc::new(Mutex::new(Vec::new()));
    let ui = FakeUi {
        env_profile: env.profile.clone(),
        app: env.app.clone(),
        target: uuid(UUID_B),
        other: uuid(UUID_C),
        on_code,
        fail_email: Mutex::new(None),
        not_ready: Mutex::new(None),
        cookie_delay: Mutex::new(None),
        cookie_locked: Mutex::new(false),
        log: log.clone(),
    };
    let codes = FakeCodes::new(log.clone(), pending);
    Rig {
        env,
        ui,
        codes,
        log,
    }
}

fn fast() -> LoginOptions {
    LoginOptions::default()
        .with_graceful_timeout(std::time::Duration::from_millis(60))
        .with_kill_timeout(std::time::Duration::from_millis(60))
        .with_settle(std::time::Duration::ZERO)
        .with_verify_timeout(std::time::Duration::from_millis(500))
        .with_poll_interval(std::time::Duration::from_millis(10))
        .with_code_timeout(std::time::Duration::from_millis(300))
        .with_code_poll(std::time::Duration::from_millis(10))
}

fn assert_profile_is_a(env: &Env) {
    assert_eq!(env.config_json(), config_for(uuid(UUID_A), "A", true));
    assert_eq!(
        std::fs::read(&env.profile.cookies).unwrap(),
        cookie_bytes("A")
    );
    assert_eq!(
        std::fs::read(&env.profile.cookies_journal).unwrap(),
        b"JOURNAL-A"
    );
    assert!(
        env.app.running(),
        "the app is relaunched on the old session"
    );
}

#[test]
fn first_login_happy_path_on_both_layouts() {
    for layout in [Layout::Windows, Layout::Mac] {
        let r = rig(layout, 2, OnCode::SignIn);
        let registry_before = std::fs::read(r.env.registry_path()).unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let opts = fast().on_event(move |e| sink.lock().unwrap().push(e.clone()));

        let report = r
            .env
            .switcher
            .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &opts)
            .unwrap();

        assert_eq!(report.previous, Some(uuid(UUID_A)));
        assert!(report.saved_previous);
        // the mail is requested AFTER the code wait was registered, and the code is typed last
        assert_eq!(
            *r.log.lock().unwrap(),
            vec![
                "request".to_string(),
                format!("email:{EMAIL}"),
                "code".to_string()
            ]
        );
        // the profile is on B, the settings are intact, the registry untouched
        let cfg = r.env.config_json();
        assert_eq!(cfg["lastKnownAccountUuid"], json!(UUID_B));
        assert_eq!(cfg["locale"], json!("fr-FR"));
        assert_eq!(
            std::fs::read(r.env.registry_path()).unwrap(),
            registry_before
        );
        // the departing account's copy is in the vault; the new account's copy comes at ITS departure, not now
        assert!(r.env.vault().has(uuid(UUID_A)));
        assert!(!r.env.vault().has(uuid(UUID_B)));
        // the app was closed once (to remove the old account) and launched once (the sign-in screen): after the
        // sign-in it is left alone, running
        assert_eq!(r.env.app.launches(), 1);
        assert_eq!(r.env.app.close_requests(), 1);
        assert_eq!(r.env.app.kills(), 0);
        assert!(r.env.app.running());
        let ev = events.lock().unwrap();
        assert!(ev.contains(&LoginEvent::LaunchingApp));
        assert!(
            ev.iter()
                .any(|e| matches!(e, LoginEvent::WaitingForCode { .. }))
        );
        assert_eq!(ev.last(), Some(&LoginEvent::Done));
    }
}

#[test]
fn the_departing_session_is_copied_then_removed_before_the_screen() {
    let r = rig(Layout::Windows, 0, OnCode::SignIn);
    r.env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
        .unwrap();
    let a = r.env.vault().load(uuid(UUID_A)).unwrap();
    assert_eq!(a.cookies, cookie_bytes("A"));
    assert_eq!(a.cookies_journal.as_deref(), Some(b"JOURNAL-A".as_slice()));
}

#[test]
fn a_failing_screen_rolls_back_to_the_previous_session() {
    let r = rig(Layout::Windows, 0, OnCode::SignIn);
    *r.ui.fail_email.lock().unwrap() = Some(UiError::NotFound("e-mail field".into()));
    let err = r
        .env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
        .unwrap_err();
    match err {
        LoginError::Ui {
            error: UiError::NotFound(_),
            rollback: RollbackOutcome::Done,
        } => {}
        other => panic!("unexpected {other:?}"),
    }
    assert_profile_is_a(&r.env);
    assert!(!r.env.vault().has(uuid(UUID_B)));
}

#[test]
fn a_code_that_never_arrives_rolls_back() {
    let r = rig(Layout::Mac, usize::MAX, OnCode::SignIn);
    let err = r
        .env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
        .unwrap_err();
    assert!(matches!(
        err,
        LoginError::NoCode {
            rollback: RollbackOutcome::Done
        }
    ));
    assert_profile_is_a(&r.env);
    // the code was never typed
    assert!(!r.log.lock().unwrap().contains(&"code".to_string()));
}

#[test]
fn an_expired_request_is_a_missing_code_and_rolls_back() {
    let r = rig(Layout::Windows, 0, OnCode::SignIn);
    *r.codes.poll_error.lock().unwrap() = Some(CodeError::Expired);
    let err = r
        .env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
        .unwrap_err();
    assert!(matches!(err, LoginError::NoCode { .. }), "{err:?}");
    assert_profile_is_a(&r.env);
}

#[test]
fn a_refused_backend_stops_the_wait() {
    let r = rig(Layout::Windows, 0, OnCode::SignIn);
    *r.codes.poll_error.lock().unwrap() = Some(CodeError::Rejected("revoked".into()));
    let err = r
        .env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
        .unwrap_err();
    assert!(
        matches!(
            err,
            LoginError::Code {
                error: CodeError::Rejected(_),
                ..
            }
        ),
        "{err:?}"
    );
    assert_profile_is_a(&r.env);
}

#[test]
fn a_network_blip_while_waiting_does_not_abort() {
    let r = rig(Layout::Windows, 1, OnCode::SignIn);
    *r.codes.transient.lock().unwrap() = 3;
    r.env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
        .unwrap();
    assert_eq!(r.env.config_json()["lastKnownAccountUuid"], json!(UUID_B));
}

#[test]
fn a_request_that_fails_never_types_the_address() {
    let mut r = rig(Layout::Windows, 0, OnCode::SignIn);
    r.codes.request_error = Some(CodeError::Unavailable("down".into()));
    let err = r
        .env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
        .unwrap_err();
    assert!(matches!(err, LoginError::Code { .. }), "{err:?}");
    assert_eq!(*r.log.lock().unwrap(), vec!["request".to_string()]);
    assert_profile_is_a(&r.env);
}

#[test]
fn a_wrong_code_is_not_confirmed_and_rolls_back() {
    let r = rig(Layout::Windows, 0, OnCode::Nothing);
    let err = r
        .env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
        .unwrap_err();
    match err {
        LoginError::VerifyFailed {
            reason: VerifyFailure::UuidMismatch(None),
            rollback: RollbackOutcome::Done,
        } => {}
        other => panic!("unexpected {other:?}"),
    }
    assert_profile_is_a(&r.env);
    assert!(!r.env.vault().has(uuid(UUID_B)));
}

#[test]
fn another_account_signing_in_is_refused() {
    let r = rig(Layout::Mac, 0, OnCode::SignInAsOther);
    let err = r
        .env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
        .unwrap_err();
    match err {
        LoginError::VerifyFailed {
            reason: VerifyFailure::UuidMismatch(Some(u)),
            ..
        } => assert_eq!(u, uuid(UUID_C)),
        other => panic!("unexpected {other:?}"),
    }
    assert_profile_is_a(&r.env);
    assert!(!r.env.vault().has(uuid(UUID_C)));
}

#[test]
fn an_app_that_will_not_close_changes_nothing() {
    let r = rig(Layout::Windows, 0, OnCode::SignIn);
    r.env.app.stick_forever();
    let err = r
        .env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
        .unwrap_err();
    assert!(matches!(err, LoginError::AppWontClose), "{err:?}");
    assert_eq!(r.env.config_json(), config_for(uuid(UUID_A), "A", true));
    assert!(r.log.lock().unwrap().is_empty(), "nothing was requested");
}

#[test]
fn a_profile_without_a_session_signs_in_without_a_departure_copy() {
    let env = Env::new(Layout::Windows);
    std::fs::write(&env.profile.config, r#"{"locale":"fr-FR"}"#).unwrap();
    env.app.set_running(true);
    env.app
        .scenarios(vec![Scenario::NoJournal, Scenario::Healthy]);
    let log = Arc::new(Mutex::new(Vec::new()));
    let ui = FakeUi {
        env_profile: env.profile.clone(),
        app: env.app.clone(),
        target: uuid(UUID_B),
        other: uuid(UUID_C),
        on_code: OnCode::SignIn,
        fail_email: Mutex::new(None),
        not_ready: Mutex::new(None),
        cookie_delay: Mutex::new(None),
        cookie_locked: Mutex::new(false),
        log: log.clone(),
    };
    let codes = FakeCodes::new(log, 0);
    let report = env
        .switcher
        .login(uuid(UUID_B), EMAIL, &ui, &codes, &fast())
        .unwrap();
    assert!(!report.saved_previous && report.previous.is_none());
    assert_eq!(env.config_json()["lastKnownAccountUuid"], json!(UUID_B));
    assert!(env.app.running());
    assert_eq!(env.app.close_requests(), 1, "Claude is left running");
}

#[test]
fn a_missing_permission_is_refused_before_anything_is_touched() {
    let r = rig(Layout::Windows, 0, OnCode::SignIn);
    *r.ui.not_ready.lock().unwrap() = Some(UiError::AccessDenied("accessibility".into()));
    let err = r
        .env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
        .unwrap_err();
    assert!(
        matches!(
            err,
            LoginError::Ui {
                error: UiError::AccessDenied(_),
                rollback: RollbackOutcome::NotNeeded
            }
        ),
        "{err:?}"
    );
    assert!(r.log.lock().unwrap().is_empty(), "nothing was requested");
    assert!(r.env.app.running(), "the app was never closed");
    assert_eq!(r.env.config_json(), config_for(uuid(UUID_A), "A", true));
}

#[test]
fn the_app_is_not_closed_before_chromium_flushed_the_session_cookie() {
    // Defect measured on pcportable: the app was killed 27 s after the cookie was set (Chromium flushes every
    // ~30 s), so the vault copy had no session and Claude came back on its sign-in screen.
    let r = rig(Layout::Windows, 0, OnCode::SignIn);
    *r.ui.cookie_delay.lock().unwrap() = Some(std::time::Duration::from_millis(400));
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let opts = fast()
        .with_cookie_flush_timeout(std::time::Duration::from_secs(5))
        .on_event(move |e| sink.lock().unwrap().push(e.clone()));
    r.env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &opts)
        .unwrap();
    assert_eq!(
        std::fs::read(&r.env.profile.cookies).unwrap(),
        cookie_bytes("NEW"),
        "the cookie file holds the flushed session when the sign-in ends"
    );
    assert_eq!(r.env.app.close_requests(), 1, "the wait never closes the app");
    // the departure copy of the next switch therefore holds the session
    r.env
        .switcher
        .switch_to(uuid(UUID_A), &fast_opts())
        .unwrap();
    let b = r.env.vault().load(uuid(UUID_B)).unwrap();
    assert_eq!(b.cookies, cookie_bytes("NEW"), "the copy holds the flushed session");
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, LoginEvent::FlushingCookies { .. }))
    );
}

#[test]
fn an_unreadable_cookie_file_rewritten_after_the_confirmation_ends_the_wait() {
    // Measured on pcportable (0.1.3): Chromium locks the file on Windows, its content cannot be read, so the wait
    // always ran to its ceiling (45 s). A rewrite after the confirmation is the proof of the flush.
    let r = rig(Layout::Windows, 0, OnCode::SignIn);
    *r.ui.cookie_delay.lock().unwrap() = Some(std::time::Duration::from_millis(400));
    *r.ui.cookie_locked.lock().unwrap() = true;
    let opts = fast().with_cookie_flush_timeout(std::time::Duration::from_secs(8));
    let t = std::time::Instant::now();
    r.env
        .switcher
        .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &opts)
        .unwrap();
    assert!(
        t.elapsed() < std::time::Duration::from_secs(4),
        "the wait stopped at the flush, not at its ceiling: {:?}",
        t.elapsed()
    );
}

#[test]
fn a_sign_in_without_tokens_yet_is_confirmed_by_the_journal_and_copied() {
    for layout in [Layout::Windows, Layout::Mac] {
        let r = rig(layout, 1, OnCode::SignInWithoutTokens);
        let report = r
            .env
            .switcher
            .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
            .expect("a session cookie with the journal line is a valid sign-in");
        assert_eq!(report.previous, Some(uuid(UUID_A)));
        let cfg = r.env.config_json();
        assert_eq!(cfg["lastKnownAccountUuid"], json!(UUID_B));
        // the departing account's tokens are not left behind on the new session
        assert!(cfg.get("oauth:tokenCacheV2").is_none() && cfg.get("oauth:tokenCache").is_none());
        assert!(r.env.app.running());
        assert_eq!(r.env.app.close_requests(), 1, "Claude is left running");
        // leaving B copies its session (cookie only, no token yet)
        r.env
            .switcher
            .switch_to(uuid(UUID_A), &fast_opts())
            .unwrap();
        let b = r.env.vault().load(uuid(UUID_B)).unwrap();
        assert_eq!(b.cookies, cookie_bytes("NEW"));
        assert!(!b.keys.has_tokens());
    }
}

#[test]
fn a_sign_in_the_app_has_not_written_in_config_yet_is_proven_by_the_journal() {
    for layout in [Layout::Windows, Layout::Mac] {
        let r = rig(layout, 1, OnCode::SignInWithoutUuid);
        r.env
            .switcher
            .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
            .expect("the journal names the target: the sign-in is valid");
        // the uuid is written for the app and for the departure copy, with Claude left running
        assert_eq!(r.env.config_json()["lastKnownAccountUuid"], json!(UUID_B));
        assert!(r.env.app.running());
        assert_eq!(r.env.app.close_requests(), 1, "Claude is left running");
        r.env
            .switcher
            .switch_to(uuid(UUID_A), &fast_opts())
            .unwrap();
        let b = r.env.vault().load(uuid(UUID_B)).unwrap();
        assert_eq!(b.account, uuid(UUID_B));
        assert!(r.env.vault().has(uuid(UUID_B)));
    }
}

#[test]
fn a_first_login_leaves_claude_running_and_open_to_use() {
    // Defect measured on wasiedpc (0.1.9, 2026-12-03): 60 s after the sign-in the app was closed and relaunched to
    // copy the new session, cutting the person off while they were typing. Nothing may close or relaunch the app
    // after the sign-in is confirmed.
    for layout in [Layout::Windows, Layout::Mac] {
        let r = rig(layout, 0, OnCode::SignIn);
        let closes = Arc::new(Mutex::new(Vec::new()));
        let seen = closes.clone();
        let app = r.env.app.clone();
        let opts = fast().on_event(move |e| {
            // the number of close requests at each step
            seen.lock().unwrap().push((e.clone(), app.close_requests(), app.launches()));
        });
        r.env
            .switcher
            .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &opts)
            .unwrap();
        assert!(r.env.app.running());
        assert_eq!(r.env.app.close_requests(), 1, "closed once, to take the old account away");
        assert_eq!(r.env.app.kills(), 0);
        assert_eq!(r.env.app.launches(), 1, "launched once, on the sign-in screen");
        // from the moment the code is typed to the end, the counts do not move
        let trace = closes.lock().unwrap();
        let typed = trace
            .iter()
            .position(|(e, _, _)| *e == LoginEvent::EnteringCode)
            .unwrap();
        assert!(trace[typed..].iter().all(|(_, c, l)| (*c, *l) == (1, 1)), "{trace:?}");
    }
}

#[test]
fn the_next_switch_copies_the_session_of_the_account_signed_in_by_code() {
    // The vault only receives the new account's copy at the next departure: that path must cover an account that
    // has no copy yet, and the copy must be good enough to come back to.
    for (layout, on_code) in [
        (Layout::Windows, OnCode::SignIn),
        (Layout::Mac, OnCode::SignIn),
        (Layout::Windows, OnCode::SignInWithoutTokens),
        (Layout::Windows, OnCode::SignInWithoutUuid),
    ] {
        let r = rig(layout, 0, on_code);
        r.env
            .switcher
            .login(uuid(UUID_B), EMAIL, &r.ui, &r.codes, &fast())
            .unwrap();
        assert!(!r.env.vault().has(uuid(UUID_B)), "no copy before the departure");

        // leave B for A (whose copy the sign-in made): B's session is copied
        let report = r.env.switcher.switch_to(uuid(UUID_A), &fast_opts()).unwrap();
        assert!(report.saved_previous, "the departure copied the session of B");
        assert_eq!(report.save_error, None);
        let b = r.env.vault().load(uuid(UUID_B)).unwrap();
        assert_eq!(b.account, uuid(UUID_B));
        assert_eq!(b.cookies, cookie_bytes("NEW"));
        assert_eq!(
            b.keys.has_tokens(),
            on_code != OnCode::SignInWithoutTokens && on_code != OnCode::SignInWithoutUuid
        );
        assert_eq!(r.env.config_json()["lastKnownAccountUuid"], json!(UUID_A));

        // and the way back to B works from that copy, without any code
        let back = r.env.switcher.switch_to(uuid(UUID_B), &fast_opts()).unwrap();
        assert_eq!(back.previous, Some(uuid(UUID_A)));
        assert_eq!(r.env.config_json()["lastKnownAccountUuid"], json!(UUID_B));
        assert_eq!(
            std::fs::read(&r.env.profile.cookies).unwrap(),
            cookie_bytes("NEW")
        );
    }
}
