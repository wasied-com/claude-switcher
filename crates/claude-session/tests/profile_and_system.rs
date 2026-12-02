use std::path::Path;

use claude_session::journal::line_is_auth_failure;
use claude_session::{ProcessMatcher, Profile, SessionError};
use tempfile::TempDir;

mod common;
use common::*;

fn write_config(dir: &Path, account: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("config.json"),
        serde_json::to_string(&config_for(uuid(account), "X", false)).unwrap(),
    )
    .unwrap();
}

#[test]
fn detect_mac_finds_the_profile_and_reads_the_account() {
    let home = TempDir::new().unwrap();
    let root = home.path().join("Library/Application Support/Claude");
    write_config(&root, UUID_A);
    let p = Profile::detect_mac(home.path()).unwrap();
    assert_eq!(p.root, root);
    assert_eq!(p.cookies, root.join("Cookies"));
    assert_eq!(p.cookies_journal, root.join("Cookies-journal"));
    assert_eq!(p.log_dirs, vec![home.path().join("Library/Logs/Claude")]);
    assert_eq!(p.current_account(), Some(uuid(UUID_A)));
    assert!(matches!(
        Profile::detect_mac(TempDir::new().unwrap().path()),
        Err(SessionError::ProfileNotFound(_))
    ));
}

#[test]
fn detect_windows_default_profile_uses_the_network_cookie_folder() {
    let base = TempDir::new().unwrap();
    let (appdata, local) = (base.path().join("Roaming"), base.path().join("Local"));
    write_config(&appdata.join("Claude"), UUID_B);
    let p = Profile::detect_windows(&appdata, &local).unwrap();
    assert_eq!(p.root, appdata.join("Claude"));
    assert_eq!(
        p.cookies,
        appdata.join("Claude").join("Network").join("Cookies")
    );
    assert_eq!(p.current_account(), Some(uuid(UUID_B)));
}

#[test]
fn detect_windows_follows_a_profile_moved_by_the_app() {
    let base = TempDir::new().unwrap();
    let (appdata, local) = (base.path().join("Roaming"), base.path().join("Local"));
    // A stale default profile AND the moved one: the journal says which is live.
    write_config(&appdata.join("Claude"), UUID_A);
    let moved = local.join("Claude-Data").join("claude_pzs8sxrjxfjjc");
    write_config(&moved, UUID_B);
    let logs = local.join("Claude").join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(
        logs.join("main.log"),
        format!(
            "2026-11-20 10:00:00 [info] token cache location: {a}/config.json\n2026-12-02 03:00:00 [info] token cache location: {m}/config.json\n",
            a = appdata.join("Claude").display(),
            m = moved.display()
        ),
    )
    .unwrap();
    let p = Profile::detect_windows(&appdata, &local).unwrap();
    assert_eq!(p.root, moved, "the LAST journal location wins");
    assert_eq!(p.current_account(), Some(uuid(UUID_B)));
}

#[test]
fn detect_windows_falls_back_on_the_claude_data_folder() {
    let base = TempDir::new().unwrap();
    let (appdata, local) = (base.path().join("Roaming"), base.path().join("Local"));
    let moved = local.join("Claude-Data").join("claude_abc");
    write_config(&moved, UUID_C);
    let p = Profile::detect_windows(&appdata, &local).unwrap();
    assert_eq!(p.root, moved);
    assert!(Profile::detect_windows(&appdata, &base.path().join("nowhere")).is_err());
}

#[test]
fn logged_out_or_unreadable_config_gives_no_account() {
    let dir = TempDir::new().unwrap();
    let p = Profile::new(dir.path(), vec![], None, ProcessMatcher::mac());
    assert_eq!(p.current_account(), None, "missing file");
    std::fs::write(&p.config, r#"{"locale":"fr"}"#).unwrap();
    assert_eq!(p.current_account(), None, "logged out");
    std::fs::write(&p.config, "{ broken").unwrap();
    assert_eq!(p.current_account(), None, "unreadable");
    assert!(p.try_current_account().is_err());
    std::fs::write(&p.config, r#"{"lastKnownAccountUuid":"not-a-uuid"}"#).unwrap();
    assert_eq!(p.current_account(), None, "malformed uuid");
}

#[test]
fn process_matcher_recognises_the_app_not_the_cli() {
    let w = ProcessMatcher::windows();
    assert!(w.matches(Path::new(
        r"C:\Program Files\WindowsApps\Claude_1.2.3.0_x64__pzs8sxrjxfjjc\app\claude.exe"
    )));
    assert!(w.matches(Path::new(
        r"C:\Users\x\AppData\Local\AnthropicClaude\app-1.0\claude.exe"
    )));
    assert!(
        !w.matches(Path::new(r"C:\Users\x\.local\bin\claude.exe")),
        "the CLI is not the app"
    );
    assert!(!w.matches(Path::new(r"C:\Windows\explorer.exe")));
    let m = ProcessMatcher::mac();
    assert!(m.matches(Path::new("/Applications/Claude.app/Contents/MacOS/Claude")));
    assert!(m.matches(Path::new("/Applications/Claude.app/Contents/Frameworks/Claude Helper.app/Contents/MacOS/Claude Helper")));
    assert!(
        !m.matches(Path::new("/usr/local/bin/claude")),
        "the CLI is not the app"
    );
}

#[test]
fn auth_failure_lines_are_recognised_without_false_positives() {
    assert!(line_is_auth_failure(
        "2026-12-02 03:00:00 [error] refresh failed: invalid_grant"
    ));
    assert!(line_is_auth_failure("GET /api/oauth/profile -> 401"));
    assert!(line_is_auth_failure("HTTP 401 Unauthorized"));
    assert!(line_is_auth_failure("Request failed: unauthorized"));
    assert!(!line_is_auth_failure(
        "[sessions-bridge] Failed to connect transport for session cse_01BYj : 404"
    ));
    assert!(!line_is_auth_failure(
        "oauth usage: 403 OAuth token does not meet scope requirement"
    ));
    assert!(!line_is_auth_failure(
        "[process-memory] tree_rss_sum=4010MB pid:14012:77MB"
    ));
    assert!(!line_is_auth_failure(
        "claude.ai account active and logged in"
    ));
}

#[test]
fn is_app_running_does_not_panic_and_is_false_for_an_unknown_install() {
    let dir = TempDir::new().unwrap();
    let p = Profile::new(
        dir.path(),
        vec![],
        None,
        ProcessMatcher::from_fragments(&["/definitely/not/an/installed/app/"]),
    );
    assert!(!p.is_app_running());
}

/// The real `SystemApp` against real processes: this very test binary is respawned as the
/// "app" (it matches a matcher built from its own path; the parent is excluded by pid).
#[cfg(unix)]
mod real_processes {
    use super::*;
    use claude_session::{AppControl, SystemApp};
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "helper: sleeps, spawned by the tests below"]
    fn helper_sleep_for_a_while() {
        std::thread::sleep(Duration::from_secs(60));
    }

    fn spawn_helper() -> Child {
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "real_processes::helper_sleep_for_a_while",
                "--nocapture",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    fn app() -> SystemApp {
        let exe = std::env::current_exe().unwrap();
        let dir = TempDir::new().unwrap();
        let matcher = ProcessMatcher::from_fragments(&[&exe.to_string_lossy().replace('\\', "/")]);
        SystemApp::new(Profile::new(dir.path(), vec![], None, matcher))
    }

    fn wait_for(mut cond: impl FnMut() -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn lists_closes_politely_and_kills_a_real_process() {
        let app = app();
        let mut a = spawn_helper();
        let mut b = spawn_helper();
        assert!(
            wait_for(|| app.running_pids().unwrap().len() == 2),
            "both helpers must be listed (and not this test process)"
        );
        let pids = app.running_pids().unwrap();
        assert!(
            pids.contains(&a.id()) && pids.contains(&b.id()) && !pids.contains(&std::process::id())
        );
        // polite request = SIGTERM to the roots: both are roots here (parent is this process)
        app.request_close().unwrap();
        assert!(
            wait_for(|| a.try_wait().unwrap().is_some() && b.try_wait().unwrap().is_some()),
            "SIGTERM must end the helpers"
        );
        assert!(wait_for(|| app.running_pids().unwrap().is_empty()));

        let mut c = spawn_helper();
        assert!(wait_for(|| app.running_pids().unwrap().contains(&c.id())));
        app.force_kill().unwrap();
        assert!(
            wait_for(|| c.try_wait().unwrap().is_some()),
            "SIGKILL must end the helper"
        );
    }
}
