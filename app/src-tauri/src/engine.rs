//! The session engine seen from the app: which account Claude Desktop is on, and the switch to another one.
//!
//! `SessionEngine` is the real one, over the `claude-session` crate: it closes Claude, saves the current session, sets
//! the target one, restarts Claude and checks it (rolling back on failure). `FakeEngine` plays the same steps with
//! delays and touches nothing: the demo and parity modes use it.
//!
//! The automatic first sign-in (driving the sign-in screen of Claude through UI Automation / Accessibility) is a later
//! wave: until then an account without a saved session on this computer answers "Connexion requise".

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use claude_session::{SwitchOptions, Switcher, Vault};

use crate::model::Account;

/// Where a switch is, for the popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Claude is closing, the target session is being set, Claude restarts.
    Restarting,
    /// First sign-in of this account on this computer (no saved session yet): about a minute.
    FirstLogin { left_secs: u32, percent: u8 },
}

/// Why a switch failed. The message is shown on the row of the target account, with "Réessayer".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchError {
    /// Claude did not come back on the target account; the engine went back to the previous session.
    ClaudeDidNotReopen,
    /// A concierge mission runs on this computer (Maxime's machines): switching would close Claude under it.
    MissionInProgress,
    /// The sign-in code did not arrive in time.
    NoSignInCode,
    /// No saved session of this account on this computer (or it is no longer accepted): Claude must be signed in.
    NeedsSignIn,
    Other(String),
}

impl SwitchError {
    pub fn message(&self) -> String {
        match self {
            SwitchError::ClaudeDidNotReopen => "Claude ne s’est pas rouvert".into(),
            SwitchError::MissionInProgress => "Mission en cours".into(),
            SwitchError::NoSignInCode => "Code de connexion pas reçu".into(),
            SwitchError::NeedsSignIn => "Connexion requise".into(),
            SwitchError::Other(m) => m.clone(),
        }
    }
}

/// Gives the sign-in code of an account, for the first sign-in (implemented by the app over the backend).
pub trait SignInCodes: Send + Sync {
    fn wait_code(&self, account: &Account, timeout: Duration) -> Result<String, SwitchError>;
}

pub trait Engine: Send + Sync + 'static {
    /// Account Claude Desktop is signed in with on this computer (`lastKnownAccountUuid`), if known.
    fn active_account(&self) -> Option<String>;
    /// True when a saved session of this account exists on this computer (no sign-in needed).
    fn has_session(&self, account_id: &str) -> bool;
    /// Switches Claude Desktop to `target`. Blocking; reports its steps through `progress`.
    fn switch_to(
        &self,
        target: &Account,
        codes: &dyn SignInCodes,
        progress: &dyn Fn(Progress),
    ) -> Result<(), SwitchError>;
}

/// Stand-in engine: plays the steps with the mockup's timings, touches nothing on the computer.
/// `CLAUDE_SWITCHER_FAKE_FAIL=1` makes every switch fail (error state).
pub struct FakeEngine {
    active: Mutex<Option<String>>,
    sessions: Mutex<HashSet<String>>,
}

impl FakeEngine {
    pub fn new(active: Option<String>, known: impl IntoIterator<Item = String>) -> Self {
        Self {
            active: Mutex::new(active),
            sessions: Mutex::new(known.into_iter().collect()),
        }
    }
}

impl Engine for FakeEngine {
    fn active_account(&self) -> Option<String> {
        self.active.lock().ok()?.clone()
    }

    fn has_session(&self, account_id: &str) -> bool {
        self.sessions.lock().map(|s| s.contains(account_id)).unwrap_or(false)
    }

    fn switch_to(
        &self,
        target: &Account,
        codes: &dyn SignInCodes,
        progress: &dyn Fn(Progress),
    ) -> Result<(), SwitchError> {
        if !self.has_session(&target.id) {
            const STEPS: u32 = 8;
            for i in 0..STEPS {
                progress(Progress::FirstLogin {
                    left_secs: 40 - i * 5,
                    percent: (i * 100 / STEPS) as u8,
                });
                std::thread::sleep(Duration::from_millis(500));
            }
            codes.wait_code(target, Duration::from_secs(5))?;
        }
        progress(Progress::Restarting);
        std::thread::sleep(Duration::from_millis(1700));
        if std::env::var("CLAUDE_SWITCHER_FAKE_FAIL").as_deref() == Ok("1") {
            return Err(SwitchError::ClaudeDidNotReopen);
        }
        if let Ok(mut s) = self.sessions.lock() {
            s.insert(target.id.clone());
        }
        if let Ok(mut a) = self.active.lock() {
            *a = Some(target.id.clone());
        }
        Ok(())
    }
}

/// Folder of the pc-concierge (Maxime's computers only): a JSON file in `missions\\work` is a mission in progress.
#[cfg(windows)]
const CONCIERGE_ROOT: &str = r"C:\ProgramData\pc-concierge";

/// True when a concierge mission is running under `root` (a `*.json` file in `missions/work`, as the concierge and
/// `raven concierge <pc> status` count them). No concierge, no mission.
pub fn mission_in_progress(root: &Path) -> bool {
    std::fs::read_dir(root.join("missions").join("work"))
        .map(|entries| {
            entries
                .flatten()
                .any(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("json")))
        })
        .unwrap_or(false)
}

/// The real engine, over `claude-session`. The vault (encrypted copy of each account's session, in `<data>/vault`) is
/// opened at the first switch only: nothing is read, and no keychain access happens, while the app idles.
pub struct SessionEngine {
    data_dir: PathBuf,
    concierge: Option<PathBuf>,
    switcher: Mutex<Option<Switcher>>,
}

impl SessionEngine {
    pub fn new(data_dir: PathBuf) -> Self {
        #[cfg(windows)]
        let concierge = Some(PathBuf::from(CONCIERGE_ROOT));
        #[cfg(not(windows))]
        let concierge = None;
        Self {
            data_dir,
            concierge,
            switcher: Mutex::new(None),
        }
    }

    fn with_switcher<T>(&self, f: impl FnOnce(&Switcher) -> T) -> Result<T, SwitchError> {
        let mut slot = self
            .switcher
            .lock()
            .map_err(|_| SwitchError::Other("Erreur interne".into()))?;
        if slot.is_none() {
            let vault = Vault::open(&self.data_dir).map_err(|_| SwitchError::Other("Claude introuvable".into()))?;
            *slot = Some(Switcher::new(vault));
        }
        Ok(f(slot.as_ref().expect("just set")))
    }
}

/// What the person reads on the row for an error of the engine (short: it shares the row with "Réessayer").
fn error_of(e: &claude_session::SwitchError) -> SwitchError {
    use claude_session::SwitchError as E;
    match e {
        E::NoSnapshot(_) | E::LoginScreen { .. } => SwitchError::NeedsSignIn,
        E::VerifyFailed { .. } => SwitchError::ClaudeDidNotReopen,
        E::AppWontClose => SwitchError::Other("Claude ne se ferme pas".into()),
        E::Busy => SwitchError::Other("Bascule déjà en cours".into()),
        E::RollbackFailed { .. } => SwitchError::Other("Retour arrière impossible".into()),
        E::Session { .. } => SwitchError::Other("Erreur de session".into()),
    }
}

impl Engine for SessionEngine {
    fn active_account(&self) -> Option<String> {
        claude_session::Profile::detect()
            .ok()?
            .current_account()
            .map(|u| u.to_string())
    }

    fn has_session(&self, account_id: &str) -> bool {
        let Ok(id) = account_id.parse() else { return false };
        self.with_switcher(|s| s.vault().has(id)).unwrap_or(false)
    }

    fn switch_to(
        &self,
        target: &Account,
        _codes: &dyn SignInCodes,
        progress: &dyn Fn(Progress),
    ) -> Result<(), SwitchError> {
        if self.concierge.as_deref().is_some_and(mission_in_progress) {
            return Err(SwitchError::MissionInProgress);
        }
        let id = target
            .id
            .parse()
            .map_err(|_| SwitchError::Other("Compte inconnu".into()))?;
        // The engine reports its steps from its own thread: they come back here through a channel, so that `progress`
        // (borrowed, not `Send`) is only called on this thread.
        let (tx, rx) = mpsc::channel::<()>();
        let events = Mutex::new(tx);
        let opts = SwitchOptions::default().on_event(move |_| {
            if let Ok(tx) = events.lock() {
                let _ = tx.send(());
            }
        });
        std::thread::scope(|scope| {
            let run = scope.spawn(|| self.with_switcher(|s| s.switch_to(id, &opts).map(|_| ())));
            progress(Progress::Restarting);
            while rx.recv_timeout(Duration::from_millis(200)).is_ok() || !run.is_finished() {}
            run.join()
                .map_err(|_| SwitchError::Other("Erreur interne".into()))?
                .and_then(|r| r.map_err(|e| error_of(&e)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoCodes;
    impl SignInCodes for NoCodes {
        fn wait_code(&self, _: &Account, _: Duration) -> Result<String, SwitchError> {
            Ok("000000".into())
        }
    }

    fn account(id: &str) -> Account {
        serde_json::from_value(serde_json::json!({
            "id": id, "email": format!("{id}@example.com"), "weekly_pct": 10, "weekly_resets_at": "2026-12-09T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn the_fake_engine_switches_and_remembers_the_session() {
        let engine = FakeEngine::new(Some("a".into()), ["a".to_owned(), "b".to_owned()]);
        let steps = Mutex::new(Vec::new());
        engine
            .switch_to(&account("b"), &NoCodes, &|p| steps.lock().unwrap().push(p))
            .unwrap();
        assert_eq!(engine.active_account().as_deref(), Some("b"));
        assert_eq!(steps.lock().unwrap().as_slice(), &[Progress::Restarting]);
    }

    #[test]
    fn a_json_file_in_the_work_folder_is_a_mission_in_progress() {
        let root = std::env::temp_dir().join(format!("switcher-concierge-{}", std::process::id()));
        let work = root.join("missions").join("work");
        assert!(!mission_in_progress(&root), "no concierge, no mission");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("note.txt"), b"").unwrap();
        assert!(!mission_in_progress(&root), "only JSON files are missions");
        std::fs::write(work.join("r-1.json"), b"{}").unwrap();
        assert!(mission_in_progress(&root));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_session_engine_refuses_during_a_mission() {
        let root = std::env::temp_dir().join(format!("switcher-mission-{}", std::process::id()));
        std::fs::create_dir_all(root.join("missions").join("work")).unwrap();
        std::fs::write(root.join("missions").join("work").join("r-2.json"), b"{}").unwrap();
        let mut engine = SessionEngine::new(root.join("data"));
        engine.concierge = Some(root.clone());
        let target = account("00000000-0000-0000-0000-000000000001");
        let r = engine.switch_to(&target, &NoCodes, &|_| {});
        assert_eq!(r, Err(SwitchError::MissionInProgress));
        assert!(!root.join("data").exists(), "nothing opened before the mission check");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn engine_errors_read_short() {
        let e = claude_session::SwitchError::NoSnapshot("00000000-0000-0000-0000-000000000001".parse().unwrap());
        assert_eq!(error_of(&e), SwitchError::NeedsSignIn);
        assert_eq!(
            error_of(&claude_session::SwitchError::AppWontClose).message(),
            "Claude ne se ferme pas"
        );
    }

    #[test]
    fn errors_say_what_happened() {
        assert_eq!(SwitchError::ClaudeDidNotReopen.message(), "Claude ne s’est pas rouvert");
        assert_eq!(SwitchError::MissionInProgress.message(), "Mission en cours");
    }
}
