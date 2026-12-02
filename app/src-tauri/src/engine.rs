//! The session engine seen from the app: which account Claude Desktop is on, and the switch to another one.
//!
//! The real engine is the `claude-session` crate (written in parallel, wired in wave 2): it closes Claude, saves the
//! current session, sets the target one, restarts Claude and checks it. Until then `FakeEngine` plays the same steps
//! with delays, so that the interface can be built and shown.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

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
    Other(String),
}

impl SwitchError {
    pub fn message(&self) -> String {
        match self {
            SwitchError::ClaudeDidNotReopen => "Claude ne s’est pas rouvert".into(),
            SwitchError::MissionInProgress => "Mission en cours".into(),
            SwitchError::NoSignInCode => "Code de connexion pas reçu".into(),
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
    fn errors_say_what_happened() {
        assert_eq!(SwitchError::ClaudeDidNotReopen.message(), "Claude ne s’est pas rouvert");
        assert_eq!(SwitchError::MissionInProgress.message(), "Mission en cours");
    }
}
