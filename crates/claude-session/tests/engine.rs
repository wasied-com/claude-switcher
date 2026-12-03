//! End-to-end tests of the switch protocol on fake profiles and a fake app.

use std::sync::{Arc, Mutex};

use claude_session::{RollbackOutcome, SwitchError, SwitchEvent, SwitchOutcome, VerifyFailure};

mod common;
use common::*;

/// Profile on A (with a cookie journal and a V1 token), vault copy of B.
fn setup(layout: Layout) -> Env {
    let env = Env::new(layout);
    env.put_session(UUID_A, "A", true, true);
    env.vault()
        .store(&env.snapshot(UUID_B, "B", false, false, 1_700_000_000))
        .unwrap();
    env.app.set_running(true);
    env
}

/// Everything the switch must not change when it ends in a rollback.
fn assert_profile_is_a(env: &Env) {
    let cfg = env.config_json();
    assert_eq!(
        cfg,
        config_for(uuid(UUID_A), "A", true),
        "config.json is not back to A"
    );
    assert_eq!(
        std::fs::read(&env.profile.cookies).unwrap(),
        cookie_bytes("A")
    );
    assert_eq!(
        std::fs::read(&env.profile.cookies_journal).unwrap(),
        b"JOURNAL-A"
    );
    assert!(
        std::fs::read_to_string(env.registry_path())
            .unwrap()
            .contains("registry-sentinel")
    );
}

#[test]
fn switch_happy_path_windows_layout() {
    let env = setup(Layout::Windows);
    let registry_before = std::fs::read(env.registry_path()).unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let opts = fast_opts().on_event(move |e| sink.lock().unwrap().push(e.clone()));

    let report = env.switcher.switch_to(uuid(UUID_B), &opts).unwrap();

    assert_eq!(report.outcome, SwitchOutcome::Switched);
    assert_eq!(report.previous, Some(uuid(UUID_A)));
    assert!(report.saved_previous && !report.forced_kill);
    // profile is on B: the 3 keys merged, the rest of config.json intact
    let cfg = env.config_json();
    let expected = config_for(uuid(UUID_B), "B", false);
    for k in ["lastKnownAccountUuid", "oauth:tokenCacheV2"] {
        assert_eq!(cfg[k], expected[k]);
    }
    assert!(
        cfg.get("oauth:tokenCache").is_none(),
        "A's V1 token must not survive"
    );
    for k in [
        "locale",
        "userThemeMode",
        "dxt:allowlistCache:org-1",
        "windowBounds",
        "updaterLastCheck",
    ] {
        assert_eq!(cfg[k], expected[k], "{k}");
    }
    assert_eq!(
        std::fs::read(&env.profile.cookies).unwrap(),
        cookie_bytes("B")
    );
    assert!(
        !env.profile.cookies_journal.exists(),
        "stale journal of A must be gone"
    );
    assert_eq!(
        std::fs::read(env.registry_path()).unwrap(),
        registry_before,
        "device registry untouched"
    );
    // A was saved for the way back, with its journal
    let saved = env.vault().load(uuid(UUID_A)).unwrap();
    assert_eq!(saved.cookies, cookie_bytes("A"));
    assert_eq!(
        saved.cookies_journal.as_deref(),
        Some(b"JOURNAL-A".as_slice())
    );
    assert!(saved.keys.has_tokens());
    assert!(env.app.running());
    assert_eq!(env.app.launches(), 1);
    // progress events in protocol order
    let ev = events.lock().unwrap().clone();
    let pos = |wanted: &SwitchEvent| {
        ev.iter()
            .position(|e| e == wanted)
            .unwrap_or_else(|| panic!("{wanted:?} missing in {ev:?}"))
    };
    assert_eq!(
        ev[0],
        SwitchEvent::Started {
            target: uuid(UUID_B)
        }
    );
    assert!(pos(&SwitchEvent::CheckingSnapshot) < pos(&SwitchEvent::ClosingApp));
    assert!(pos(&SwitchEvent::ClosingApp) < pos(&SwitchEvent::SavingCurrent));
    assert!(pos(&SwitchEvent::SavingCurrent) < pos(&SwitchEvent::ApplyingTarget));
    assert!(pos(&SwitchEvent::ApplyingTarget) < pos(&SwitchEvent::LaunchingApp));
    assert!(pos(&SwitchEvent::LaunchingApp) < pos(&SwitchEvent::Verified));
    assert_eq!(ev.last(), Some(&SwitchEvent::Done));
}

#[test]
fn switch_happy_path_mac_layout_and_round_trip_back() {
    let env = setup(Layout::Mac);
    env.switcher.switch_to(uuid(UUID_B), &fast_opts()).unwrap();
    assert_eq!(env.profile.current_account(), Some(uuid(UUID_B)));
    assert_eq!(
        std::fs::read(&env.profile.cookies).unwrap(),
        cookie_bytes("B")
    );
    // ... and back to A from the copy taken at departure
    let back = env.switcher.switch_to(uuid(UUID_A), &fast_opts()).unwrap();
    assert_eq!(back.previous, Some(uuid(UUID_B)));
    assert_eq!(env.config_json()["oauth:tokenCache"], token_v1("A"));
    assert_eq!(env.config_json()["oauth:tokenCacheV2"], token_v2("A"));
    assert_eq!(
        std::fs::read(&env.profile.cookies).unwrap(),
        cookie_bytes("A")
    );
    assert_eq!(
        std::fs::read(&env.profile.cookies_journal).unwrap(),
        b"JOURNAL-A"
    );
}

#[test]
fn switch_to_the_active_account_does_nothing() {
    let env = setup(Layout::Windows);
    let r = env.switcher.switch_to(uuid(UUID_A), &fast_opts()).unwrap();
    assert_eq!(r.outcome, SwitchOutcome::AlreadyActive);
    assert_eq!(
        env.app.close_requests() + env.app.kills() + env.app.launches(),
        0
    );
    assert!(env.app.running());
}

#[test]
fn no_snapshot_touches_nothing() {
    let env = setup(Layout::Windows);
    let err = env
        .switcher
        .switch_to(uuid(UUID_C), &fast_opts())
        .unwrap_err();
    assert!(
        matches!(err, SwitchError::NoSnapshot(u) if u == uuid(UUID_C)),
        "{err}"
    );
    assert!(env.app.running(), "the app must not be closed for nothing");
    assert_eq!(env.app.close_requests(), 0);
    assert_profile_is_a(&env);
}

#[test]
fn an_app_that_ignores_the_polite_close_is_killed() {
    let env = setup(Layout::Windows);
    env.app.ignore_close(true);
    let r = env.switcher.switch_to(uuid(UUID_B), &fast_opts()).unwrap();
    assert!(r.forced_kill);
    assert!(env.app.kills() >= 1);
    assert_eq!(env.profile.current_account(), Some(uuid(UUID_B)));
}

#[test]
fn a_stuck_app_gives_app_wont_close_and_nothing_is_modified() {
    let env = setup(Layout::Windows);
    env.app.ignore_close(true);
    env.app.stick_forever();
    let err = env
        .switcher
        .switch_to(uuid(UUID_B), &fast_opts())
        .unwrap_err();
    assert!(matches!(err, SwitchError::AppWontClose), "{err}");
    assert_profile_is_a(&env);
    assert_eq!(env.app.launches(), 0);
}

#[test]
fn journal_without_confirmation_rolls_back_to_the_previous_session() {
    let env = setup(Layout::Windows);
    env.app.scenarios(vec![Scenario::NoJournal]);
    let err = env
        .switcher
        .switch_to(uuid(UUID_B), &fast_opts())
        .unwrap_err();
    assert!(
        matches!(
            &err,
            SwitchError::VerifyFailed {
                reason: VerifyFailure::NoJournalConfirmation,
                rollback: RollbackOutcome::Done
            }
        ),
        "{err}"
    );
    assert_profile_is_a(&env);
    assert!(
        env.app.running(),
        "the app is relaunched on the previous session"
    );
    assert_eq!(env.app.launches(), 2);
}

#[test]
fn wrong_account_after_launch_rolls_back() {
    let env = setup(Layout::Mac);
    env.app.scenarios(vec![Scenario::WrongUuid(uuid(UUID_C))]);
    let err = env
        .switcher
        .switch_to(uuid(UUID_B), &fast_opts())
        .unwrap_err();
    match err {
        SwitchError::VerifyFailed {
            reason: VerifyFailure::UuidMismatch(Some(u)),
            rollback: RollbackOutcome::Done,
        } => {
            assert_eq!(u, uuid(UUID_C));
        }
        other => panic!("{other}"),
    }
    assert_profile_is_a(&env);
}

#[test]
fn an_authentication_failure_in_the_journal_is_a_login_screen_and_rolls_back() {
    let env = setup(Layout::Windows);
    env.app.scenarios(vec![Scenario::AuthFailure]);
    let err = env
        .switcher
        .switch_to(uuid(UUID_B), &fast_opts())
        .unwrap_err();
    assert!(
        matches!(
            err,
            SwitchError::LoginScreen {
                rollback: RollbackOutcome::Done
            }
        ),
        "{err}"
    );
    assert_profile_is_a(&env);
}

#[test]
fn an_app_that_drops_the_session_is_a_login_screen_and_rolls_back() {
    let env = setup(Layout::Windows);
    env.app.scenarios(vec![Scenario::DropSession]);
    let err = env
        .switcher
        .switch_to(uuid(UUID_B), &fast_opts())
        .unwrap_err();
    assert!(
        matches!(
            err,
            SwitchError::LoginScreen {
                rollback: RollbackOutcome::Done
            }
        ),
        "{err}"
    );
    assert_profile_is_a(&env);
}

#[test]
fn an_app_that_does_not_reopen_is_reported_and_the_rollback_relaunches_it() {
    let env = setup(Layout::Windows);
    env.app.scenarios(vec![Scenario::NeverStarts]);
    let err = env
        .switcher
        .switch_to(uuid(UUID_B), &fast_opts())
        .unwrap_err();
    assert!(
        matches!(
            &err,
            SwitchError::VerifyFailed {
                reason: VerifyFailure::AppNotRunning,
                rollback: RollbackOutcome::Done
            }
        ),
        "{err}"
    );
    assert_profile_is_a(&env);
    assert!(env.app.running());
}

#[test]
fn rollback_failure_is_reported_with_the_cause() {
    let env = setup(Layout::Windows);
    env.app.scenarios(vec![Scenario::NoJournal]);
    // The relaunched app (target scenario) can no longer be closed: the rollback fails.
    env.app.immortal_from_launch(0);
    let err = env
        .switcher
        .switch_to(uuid(UUID_B), &fast_opts())
        .unwrap_err();
    assert!(matches!(err, SwitchError::RollbackFailed { .. }), "{err}");
    // the previous session is still in the vault (copy of step 3)
    assert!(env.vault().load(uuid(UUID_A)).is_ok());
}

#[test]
fn old_journal_lines_and_other_log_files_do_not_count() {
    let env = setup(Layout::Windows);
    // A stale confirmation from last month in main.log, and a main-window.log that says it too.
    let dir = &env.profile.log_dirs[0];
    std::fs::write(
        dir.join("main.log"),
        "2026-11-01 10:00:00 [info] claude.ai account active and logged in\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main-window.log"),
        format!(
            "{} [info] claude.ai account active and logged in\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
        ),
    )
    .unwrap();
    env.app.scenarios(vec![Scenario::NoJournal]);
    let err = env
        .switcher
        .switch_to(uuid(UUID_B), &fast_opts())
        .unwrap_err();
    assert!(
        matches!(
            &err,
            SwitchError::VerifyFailed {
                reason: VerifyFailure::NoJournalConfirmation,
                ..
            }
        ),
        "stale lines must not confirm the switch: {err}"
    );
}

#[test]
fn the_confirmation_is_read_from_a_rotated_journal_file() {
    let env = setup(Layout::Windows);
    // The app rotated its journal at start: the fresh line sits in main1.log, newest by date.
    let dir = env.profile.log_dirs[0].clone();
    std::fs::write(dir.join("main.log"), "2026-11-01 10:00:00 [info] old\n").unwrap();
    env.app.scenarios(vec![Scenario::NoJournal]);
    // custom launch effect: write to main1.log from a thread shortly after the launch
    let app = env.app.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(80));
        app.log("main1.log", "claude.ai account active and logged in");
    });
    let opts = fast_opts().with_verify_timeout(std::time::Duration::from_secs(3));
    env.switcher.switch_to(uuid(UUID_B), &opts).unwrap();
    t.join().unwrap();
    assert_eq!(env.profile.current_account(), Some(uuid(UUID_B)));
}

#[test]
fn a_switch_started_while_another_runs_is_refused() {
    let env = setup(Layout::Windows);
    let lock = env.tmp.path().join("data").join("switch.lock");
    let held = std::fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock)
        .unwrap();
    held.lock().unwrap();
    let err = env
        .switcher
        .switch_to(uuid(UUID_B), &fast_opts())
        .unwrap_err();
    assert!(matches!(err, SwitchError::Busy), "{err}");
    assert_profile_is_a(&env);
    drop(held);
    env.switcher.switch_to(uuid(UUID_B), &fast_opts()).unwrap();
}

#[test]
fn a_profile_without_session_switches_and_rolls_back_to_logged_out() {
    // Current profile has no account (first run): nothing to save, rollback keeps it that way.
    let env = Env::new(Layout::Windows);
    std::fs::write(&env.profile.config, "{\n  \"locale\": \"fr-FR\"\n}\n").unwrap();
    env.vault()
        .store(&env.snapshot(UUID_B, "B", false, false, 1))
        .unwrap();
    env.app.set_running(true);
    env.app.scenarios(vec![Scenario::NoJournal]);
    let err = env
        .switcher
        .switch_to(uuid(UUID_B), &fast_opts())
        .unwrap_err();
    assert!(matches!(err, SwitchError::VerifyFailed { .. }), "{err}");
    let cfg = env.config_json();
    assert_eq!(cfg, serde_json::json!({"locale": "fr-FR"}));
    assert!(!env.profile.cookies.exists());
}

#[test]
fn a_failed_copy_of_the_departing_session_is_reported_and_does_not_stop_the_switch() {
    // The person must always be able to leave: a departure copy that cannot be written (here the vault slot of A is
    // blocked by a folder) is traced in the events and the report, the switch goes on to B.
    for layout in [Layout::Windows, Layout::Mac] {
        let env = setup(layout);
        let slot = env.vault().dir().join(format!("{UUID_A}.bin"));
        std::fs::create_dir_all(&slot).unwrap();
        std::fs::write(slot.join("blocker"), b"x").unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let opts = fast_opts().on_event(move |e| sink.lock().unwrap().push(e.clone()));

        let report = env.switcher.switch_to(uuid(UUID_B), &opts).unwrap();

        assert_eq!(report.outcome, SwitchOutcome::Switched);
        assert!(!report.saved_previous);
        assert!(report.save_error.is_some(), "the failure is reported");
        assert_eq!(env.config_json()["lastKnownAccountUuid"], uuid(UUID_B).to_string());
        assert!(env.app.running());
        let ev = events.lock().unwrap();
        assert!(ev.iter().any(|e| matches!(e, SwitchEvent::SaveFailed { .. })));
        assert_eq!(ev.last(), Some(&SwitchEvent::Done));
    }
}

#[test]
fn a_departure_with_nothing_to_copy_is_not_a_failure() {
    let env = Env::new(Layout::Windows);
    std::fs::write(&env.profile.config, r#"{"locale":"fr-FR"}"#).unwrap();
    env.vault()
        .store(&env.snapshot(UUID_B, "B", false, false, 1_700_000_000))
        .unwrap();
    env.app.set_running(true);
    let report = env.switcher.switch_to(uuid(UUID_B), &fast_opts()).unwrap();
    assert!(!report.saved_previous);
    assert_eq!(report.save_error, None);
}
