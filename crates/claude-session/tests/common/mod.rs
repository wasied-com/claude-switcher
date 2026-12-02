//! Shared fixtures: fake profiles and a fake Claude app.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use claude_session::{
    AccountKeys, AesGcmSealer, AppControl, MemoryKeyStore, ProcessMatcher, Profile, SessionError,
    Snapshot, SwitchOptions, Switcher, Vault,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

pub const UUID_A: &str = "3a14d544-3a56-4e2b-a6f8-8c3ad3c48da8";
pub const UUID_B: &str = "bfd2673b-002d-4d68-97b0-b8fa9119795c";
pub const UUID_C: &str = "26632e2b-d22a-4aa6-a86f-baea1e3d4203";

pub fn uuid(s: &str) -> Uuid {
    Uuid::parse_str(s).unwrap()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layout {
    /// `Network\Cookies`
    Windows,
    /// `Cookies` at the root
    Mac,
}

/// What the fake app does when launched.
#[derive(Clone, Debug)]
pub enum Scenario {
    Healthy,
    /// Runs, but never writes the "logged in" line.
    NoJournal,
    /// Runs on another account than the target.
    WrongUuid(Uuid),
    /// Runs and logs an authentication failure.
    AuthFailure,
    /// Runs but wipes the session from config.json (login screen).
    DropSession,
    /// Does not start at all.
    NeverStarts,
}

struct State {
    running: bool,
    launches: usize,
    ignore_close: bool,
    immortal_from_launch: Option<usize>,
    stuck: bool,
    scenarios: Vec<Scenario>,
    close_requests: usize,
    kills: usize,
}

pub struct FakeApp {
    profile: Profile,
    st: Mutex<State>,
}

impl FakeApp {
    pub fn new(profile: Profile) -> Arc<FakeApp> {
        Arc::new(FakeApp {
            profile,
            st: Mutex::new(State {
                running: false,
                launches: 0,
                ignore_close: false,
                immortal_from_launch: None,
                stuck: false,
                scenarios: vec![],
                close_requests: 0,
                kills: 0,
            }),
        })
    }
    pub fn set_running(&self, r: bool) {
        self.st.lock().unwrap().running = r;
    }
    pub fn ignore_close(&self, v: bool) {
        self.st.lock().unwrap().ignore_close = v;
    }
    /// From the n-th launch on (0 based), the app can no longer be closed or killed.
    pub fn immortal_from_launch(&self, n: usize) {
        self.st.lock().unwrap().immortal_from_launch = Some(n);
    }
    /// The app can never be closed nor killed (from the start).
    pub fn stick_forever(&self) {
        self.st.lock().unwrap().stuck = true;
    }
    pub fn scenarios(&self, s: Vec<Scenario>) {
        self.st.lock().unwrap().scenarios = s;
    }
    pub fn running(&self) -> bool {
        self.st.lock().unwrap().running
    }
    pub fn launches(&self) -> usize {
        self.st.lock().unwrap().launches
    }
    pub fn close_requests(&self) -> usize {
        self.st.lock().unwrap().close_requests
    }
    pub fn kills(&self) -> usize {
        self.st.lock().unwrap().kills
    }

    fn immortal(s: &State) -> bool {
        s.stuck || s.immortal_from_launch.is_some_and(|n| s.launches > n)
    }

    pub fn log(&self, file: &str, line: &str) {
        let dir = &self.profile.log_dirs[0];
        std::fs::create_dir_all(dir).unwrap();
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(file))
            .unwrap();
        writeln!(f, "{now} [info] {line}").unwrap();
    }
}

impl AppControl for FakeApp {
    fn running_pids(&self) -> Result<Vec<u32>, SessionError> {
        Ok(if self.st.lock().unwrap().running {
            vec![4242, 4243]
        } else {
            vec![]
        })
    }
    fn request_close(&self) -> Result<(), SessionError> {
        let mut s = self.st.lock().unwrap();
        s.close_requests += 1;
        if !s.ignore_close && !Self::immortal(&s) {
            s.running = false;
        }
        Ok(())
    }
    fn force_kill(&self) -> Result<(), SessionError> {
        let mut s = self.st.lock().unwrap();
        s.kills += 1;
        if !Self::immortal(&s) {
            s.running = false;
        }
        Ok(())
    }
    fn launch(&self) -> Result<(), SessionError> {
        let scenario = {
            let mut s = self.st.lock().unwrap();
            let idx = s.launches;
            s.launches += 1;
            s.scenarios.get(idx).cloned().unwrap_or(Scenario::Healthy)
        };
        let mut s = self.st.lock().unwrap();
        match scenario {
            Scenario::NeverStarts => {}
            Scenario::Healthy => {
                s.running = true;
                drop(s);
                self.log("main.log", "[LocalSessionManager] Initialization succeeded");
                self.log("main.log", "claude.ai account active and logged in");
            }
            Scenario::NoJournal => {
                s.running = true;
                drop(s);
                self.log(
                    "main.log",
                    "[sessions-bridge] Failed to connect transport: 404",
                );
            }
            Scenario::WrongUuid(u) => {
                s.running = true;
                drop(s);
                let mut cfg: Value =
                    serde_json::from_slice(&std::fs::read(&self.profile.config).unwrap()).unwrap();
                cfg["lastKnownAccountUuid"] = json!(u.to_string());
                std::fs::write(
                    &self.profile.config,
                    serde_json::to_vec_pretty(&cfg).unwrap(),
                )
                .unwrap();
                self.log("main.log", "claude.ai account active and logged in");
            }
            Scenario::AuthFailure => {
                s.running = true;
                drop(s);
                self.log("main.log", "[oauth-v2] refresh failed: invalid_grant");
                self.log("main.log", "claude.ai account active and logged in");
            }
            Scenario::DropSession => {
                s.running = true;
                drop(s);
                let mut cfg: Value =
                    serde_json::from_slice(&std::fs::read(&self.profile.config).unwrap()).unwrap();
                let o = cfg.as_object_mut().unwrap();
                for k in claude_session::ACCOUNT_KEYS {
                    o.shift_remove(k);
                }
                std::fs::write(
                    &self.profile.config,
                    serde_json::to_vec_pretty(&cfg).unwrap(),
                )
                .unwrap();
                self.log("main.log", "Sentry egress opened: signed out, no verdict");
            }
        }
        Ok(())
    }
}

pub fn token_v2(tag: &str) -> String {
    format!("v10-V2-SECRET-{tag}-0123456789abcdef")
}
pub fn token_v1(tag: &str) -> String {
    format!("v10-V1-SECRET-{tag}-fedcba9876543210")
}
pub fn cookie_bytes(tag: &str) -> Vec<u8> {
    let mut v = format!("SQLite format 3\0COOKIES-{tag}-sessionKey=").into_bytes();
    v.extend((0..2048u32).map(|i| (i * 31 % 251) as u8));
    v
}

pub fn config_for(account: Uuid, tag: &str, with_v1: bool) -> Value {
    let mut cfg = json!({
        "locale": "fr-FR",
        "userThemeMode": "dark",
        "dxt:allowlistCache:org-1": {"servers": [1, 2, 3], "note": "caf\u{e9}"},
        "lastKnownAccountUuid": account.to_string(),
        "oauth:tokenCacheV2": token_v2(tag),
        "windowBounds": {"x": 10, "y": 20, "w": 1200},
        "updaterLastCheck": 1764626400123u64,
    });
    if with_v1 {
        cfg["oauth:tokenCache"] = json!(token_v1(tag));
    }
    cfg
}

pub struct Env {
    pub tmp: TempDir,
    pub profile: Profile,
    pub app: Arc<FakeApp>,
    pub switcher: Switcher,
    pub layout: Layout,
}

impl Env {
    pub fn new(layout: Layout) -> Env {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("profile");
        std::fs::create_dir_all(&root).unwrap();
        let logs = tmp.path().join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let (sub, matcher) = match layout {
            Layout::Windows => (Some("Network"), ProcessMatcher::windows()),
            Layout::Mac => (None, ProcessMatcher::mac()),
        };
        let profile = Profile::new(&root, vec![logs], sub, matcher);
        let app = FakeApp::new(profile.clone());
        let vault = Vault::open_with(
            tmp.path().join("data"),
            profile.clone(),
            Box::new(AesGcmSealer::new(MemoryKeyStore::new())),
            app.clone(),
        )
        .unwrap();
        Env {
            tmp,
            profile,
            app,
            switcher: Switcher::new(vault),
            layout,
        }
    }

    pub fn vault(&self) -> &Vault {
        self.switcher.vault()
    }

    pub fn registry_path(&self) -> PathBuf {
        self.profile.root.join("ant-device-registry.json")
    }

    /// Writes a complete session of `account` in the profile (config with extra keys,
    /// cookies, optional journal, device registry).
    pub fn put_session(&self, account: &str, tag: &str, with_v1: bool, journal: bool) {
        let cfg = config_for(uuid(account), tag, with_v1);
        std::fs::write(
            &self.profile.config,
            serde_json::to_string_pretty(&cfg).unwrap() + "\n",
        )
        .unwrap();
        std::fs::create_dir_all(self.profile.cookies.parent().unwrap()).unwrap();
        std::fs::write(&self.profile.cookies, cookie_bytes(tag)).unwrap();
        if journal {
            std::fs::write(&self.profile.cookies_journal, format!("JOURNAL-{tag}")).unwrap();
        } else {
            let _ = std::fs::remove_file(&self.profile.cookies_journal);
        }
        std::fs::write(
            self.registry_path(),
            r#"{"entries":{"a":"registry-sentinel-105-chars"}}"#,
        )
        .unwrap();
    }

    /// A snapshot as the vault would hold it for `account`.
    pub fn snapshot(
        &self,
        account: &str,
        tag: &str,
        with_v1: bool,
        journal: bool,
        saved_at: u64,
    ) -> Snapshot {
        Snapshot {
            account: uuid(account),
            saved_at,
            keys: AccountKeys::from_config(&config_for(uuid(account), tag, with_v1)),
            cookies: cookie_bytes(tag),
            cookies_journal: journal.then(|| format!("JOURNAL-{tag}").into_bytes()),
        }
    }

    pub fn config_json(&self) -> Value {
        serde_json::from_slice(&std::fs::read(&self.profile.config).unwrap()).unwrap()
    }
}

/// Short timeouts so the failure paths run in milliseconds.
pub fn fast_opts() -> SwitchOptions {
    SwitchOptions::default()
        .with_graceful_timeout(Duration::from_millis(60))
        .with_kill_timeout(Duration::from_millis(60))
        .with_settle(Duration::ZERO)
        .with_verify_timeout(Duration::from_millis(400))
        .with_poll_interval(Duration::from_millis(10))
}

pub fn read_all_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(read_all_files(&p));
        } else {
            out.push((p.clone(), std::fs::read(&p).unwrap()));
        }
    }
    out
}
