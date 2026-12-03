//! The session engine seen from the app: which account Claude Desktop is on, and the switch to another one.
//!
//! `SessionEngine` is the real one, over the `claude-session` crate: it closes Claude, saves the current session, sets
//! the target one, restarts Claude and checks it (rolling back on failure). `FakeEngine` plays the same steps with
//! delays and touches nothing: the demo and parity modes use it.
//!
//! An account without a usable saved session on this computer is signed in automatically: `claude-session` drives the
//! sign-in screen of Claude (UI Automation on Windows, Accessibility on macOS, `ui_driver`) with the code the
//! backend gets from the mail relay. Its steps become the "Première connexion" progress of the popover.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use claude_session::{
    CodeError, CodeSource, LoginError, LoginEvent, LoginOptions, LoginUi, SwitchEvent, SwitchOptions, Switcher, UiError,
    Vault,
};
use uuid::Uuid;

use crate::model::Account;

/// Where a switch is, for the popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Claude is closing, the target session is being set, Claude restarts (a switch to a saved session).
    Restarting,
    /// First sign-in of this account on this computer (no saved session yet): about a minute. Claude is left
    /// running afterwards, without any restart.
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
    /// macOS: this app may not drive Claude yet (Accessibility permission).
    AccessibilityDenied,
    /// The sign-in screen of Claude never showed up (or a step of it did not).
    SignInScreenNotFound,
    /// Claude asks to prove being human: it cannot be done for the person.
    Captcha,
    /// The code was typed but Claude did not confirm the account.
    SignInNotConfirmed,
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
            SwitchError::AccessibilityDenied => "Accessibilité non autorisée".into(),
            SwitchError::SignInScreenNotFound => "Écran de connexion introuvable".into(),
            SwitchError::Captcha => "Vérification anti-robot demandée".into(),
            SwitchError::SignInNotConfirmed => "Connexion non confirmée".into(),
            SwitchError::NeedsSignIn => "Connexion requise".into(),
            SwitchError::Other(m) => m.clone(),
        }
    }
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
        codes: &dyn CodeSource,
        progress: &dyn Fn(Progress),
    ) -> Result<(), SwitchError>;
    /// Saved sessions of this computer.
    fn saved_sessions(&self) -> Vec<SavedSession> {
        Vec::new()
    }
    /// Imports the most recent backup of each account found under `roots` (backups of the `claude-account-switch` skill).
    fn import_backups(&self, _roots: &[PathBuf]) -> Result<ImportSummary, String> {
        Err("not supported here".into())
    }
}

/// A session copy kept on this computer.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SavedSession {
    pub account: String,
    pub saved_at: Option<u64>,
    pub readable: bool,
}

/// What an import of backups did.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct ImportSummary {
    pub imported: Vec<String>,
    pub kept_newer: Vec<String>,
    pub skipped: Vec<String>,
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
        codes: &dyn CodeSource,
        progress: &dyn Fn(Progress),
    ) -> Result<(), SwitchError> {
        let first_login = !self.has_session(&target.id);
        if first_login {
            const STEPS: u32 = 8;
            for i in 0..STEPS {
                progress(Progress::FirstLogin {
                    left_secs: 40 - i * 5,
                    percent: (i * 100 / STEPS) as u8,
                });
                std::thread::sleep(Duration::from_millis(500));
            }
            let request = codes.request().map_err(|e| code_error(&e))?;
            codes.poll(&request).map_err(|e| code_error(&e))?;
        }
        // A first sign-in leaves Claude running: only a switch from a saved session restarts it.
        if !first_login {
            progress(Progress::Restarting);
            std::thread::sleep(Duration::from_millis(1700));
        }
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

/// Where a first sign-in is, as the popover shows it: about a minute, a bar that never goes back.
#[derive(Debug, Default)]
pub struct FirstLoginMeter {
    stage: u8,
    last: Option<(u32, u8)>,
    rolling_back: bool,
    said_rolling_back: bool,
}

impl FirstLoginMeter {
    /// Seconds the popover counts down from.
    const BUDGET_SECS: u64 = 60;

    pub fn on_event(&mut self, event: &LoginEvent) {
        let stage = match event {
            LoginEvent::Started { .. } => 3,
            LoginEvent::Preparing => 5,
            LoginEvent::LaunchingApp => 15,
            LoginEvent::RequestingCode => 22,
            LoginEvent::EnteringEmail => 30,
            LoginEvent::WaitingForCode { .. } => 45,
            LoginEvent::EnteringCode => 65,
            LoginEvent::Verifying { .. } => 78,
            LoginEvent::FlushingCookies { .. } => 90,
            LoginEvent::Done => 100,
            LoginEvent::RollingBack | LoginEvent::RolledBack => {
                self.rolling_back = true;
                return;
            }
        };
        self.stage = self.stage.max(stage);
    }

    /// What to show now, or `None` when it is what was shown last. `elapsed_secs`: since the sign-in started. The
    /// countdown never goes under 3 s and the bar creeps with the clock up to 90 % (the steps push it further).
    pub fn tick(&mut self, elapsed_secs: u64) -> Option<Progress> {
        if self.rolling_back {
            return (!std::mem::replace(&mut self.said_rolling_back, true)).then_some(Progress::Restarting);
        }
        let left = Self::BUDGET_SECS.saturating_sub(elapsed_secs).max(3) as u32;
        let creeping = (elapsed_secs * 100 / 70).min(90) as u8;
        let floor = self.last.map_or(0, |(_, p)| p);
        let percent = self.stage.max(creeping).max(floor);
        let now = (left, percent);
        if self.last == Some(now) {
            return None;
        }
        self.last = Some(now);
        Some(Progress::FirstLogin {
            left_secs: left,
            percent,
        })
    }
}

/// What the person reads for a failure of the code source.
fn code_error(e: &CodeError) -> SwitchError {
    match e {
        CodeError::Expired | CodeError::Unavailable(_) => SwitchError::NoSignInCode,
        CodeError::Rejected(_) => SwitchError::Other("Accès refusé par le serveur".into()),
    }
}

/// What the person reads for a failure of the first sign-in.
fn login_error(e: &LoginError) -> SwitchError {
    match e {
        LoginError::Busy => SwitchError::Other("Bascule déjà en cours".into()),
        LoginError::AppWontClose => SwitchError::Other("Claude ne se ferme pas".into()),
        LoginError::Ui { error, .. } => match error {
            UiError::AccessDenied(_) => SwitchError::AccessibilityDenied,
            UiError::NotFound(what) if what == "captcha" => SwitchError::Captcha,
            UiError::NotFound(_) => SwitchError::SignInScreenNotFound,
            UiError::Failed(_) => SwitchError::Other("Connexion impossible".into()),
        },
        LoginError::Code { error, .. } => code_error(error),
        LoginError::NoCode { .. } => SwitchError::NoSignInCode,
        LoginError::VerifyFailed { .. } => SwitchError::SignInNotConfirmed,
        LoginError::RollbackFailed { .. } => SwitchError::Other("Retour arrière impossible".into()),
        LoginError::Session { .. } => SwitchError::Other("Erreur de session".into()),
    }
}

/// The real engine, over `claude-session`. The vault (encrypted copy of each account's session, in `<data>/vault`) is
/// opened at the first switch only: nothing is read, and no keychain access happens, while the app idles.
pub struct SessionEngine {
    data_dir: PathBuf,
    concierge: Option<PathBuf>,
    switcher: Mutex<Option<Switcher>>,
    /// Drives the sign-in screen of Claude (none on an OS without a driver).
    ui: Option<Arc<dyn LoginUi>>,
}

impl SessionEngine {
    pub fn new(data_dir: PathBuf, ui: Option<Arc<dyn LoginUi>>) -> Self {
        #[cfg(windows)]
        let concierge = Some(PathBuf::from(CONCIERGE_ROOT));
        #[cfg(not(windows))]
        let concierge = None;
        Self {
            data_dir,
            concierge,
            switcher: Mutex::new(None),
            ui,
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

    /// The plain switch to a saved session. `Ok(Err(e))`: the engine ran and failed with `e`.
    fn run_switch(
        &self,
        id: Uuid,
        progress: &dyn Fn(Progress),
    ) -> Result<Result<(), claude_session::SwitchError>, SwitchError> {
        // The engine reports its steps from its own thread: they come back here through a channel, so that `progress`
        // (borrowed, not `Send`) is only called on this thread.
        let (tx, rx) = mpsc::channel::<()>();
        let events = Mutex::new(tx);
        let opts = SwitchOptions::default().on_event(move |e| {
            // The copy of the departing session may fail without stopping the switch: say so in the app's journal.
            if let SwitchEvent::SaveFailed { reason } = e {
                eprintln!("switch: the copy of the departing session failed (the switch goes on): {reason}");
            }
            if let Ok(tx) = events.lock() {
                let _ = tx.send(());
            }
        });
        std::thread::scope(|scope| {
            let run = scope.spawn(|| self.with_switcher(|s| s.switch_to(id, &opts).map(|_| ())));
            progress(Progress::Restarting);
            while rx.recv_timeout(Duration::from_millis(200)).is_ok() || !run.is_finished() {}
            run.join().map_err(|_| SwitchError::Other("Erreur interne".into()))?
        })
    }

    /// The first sign-in of `target` (no saved session, or a dead one).
    fn run_login(
        &self,
        id: Uuid,
        target: &Account,
        codes: &dyn CodeSource,
        progress: &dyn Fn(Progress),
    ) -> Result<(), SwitchError> {
        let Some(ui) = self.ui.as_deref() else {
            return Err(SwitchError::NeedsSignIn);
        };
        let (tx, rx) = mpsc::channel::<LoginEvent>();
        let events = Mutex::new(tx);
        let opts = LoginOptions::default().on_event(move |e| {
            if let Ok(tx) = events.lock() {
                let _ = tx.send(e.clone());
            }
        });
        let started = Instant::now();
        let mut meter = FirstLoginMeter::default();
        std::thread::scope(|scope| {
            let run = scope.spawn(|| self.with_switcher(|s| s.login(id, &target.email, ui, codes, &opts)));
            loop {
                match rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(event) => meter.on_event(&event),
                    Err(_) => {
                        if run.is_finished() {
                            break;
                        }
                    }
                }
                if let Some(p) = meter.tick(started.elapsed().as_secs()) {
                    progress(p);
                }
            }
            run.join()
                .map_err(|_| SwitchError::Other("Erreur interne".into()))??
                .map(|_| ())
                .map_err(|e| login_error(&e))
        })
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
        codes: &dyn CodeSource,
        progress: &dyn Fn(Progress),
    ) -> Result<(), SwitchError> {
        if self.concierge.as_deref().is_some_and(mission_in_progress) {
            return Err(SwitchError::MissionInProgress);
        }
        let id: Uuid = target
            .id
            .parse()
            .map_err(|_| SwitchError::Other("Compte inconnu".into()))?;
        if self.has_session(&target.id) {
            match self.run_switch(id, progress)? {
                Ok(()) => return Ok(()),
                // The saved copy is dead (the engine already went back to the previous session): sign in again.
                Err(claude_session::SwitchError::LoginScreen { .. }) => {}
                Err(e) => return Err(error_of(&e)),
            }
        }
        self.run_login(id, target, codes, progress)
    }

    fn saved_sessions(&self) -> Vec<SavedSession> {
        self.with_switcher(|s| s.vault().list())
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
            .into_iter()
            .map(|i| SavedSession {
                account: i.account.to_string(),
                saved_at: i.saved_at,
                readable: i.readable,
            })
            .collect()
    }

    fn import_backups(&self, roots: &[PathBuf]) -> Result<ImportSummary, String> {
        let report = self
            .with_switcher(|s| s.vault().import_backups_root(roots))
            .map_err(|e| e.message())?
            .map_err(|e| e.to_string())?;
        let mut out = ImportSummary::default();
        for o in report.outcomes {
            match o {
                claude_session::ImportOutcome::Imported { account, .. } => out.imported.push(account.to_string()),
                claude_session::ImportOutcome::KeptNewer { account } => out.kept_newer.push(account.to_string()),
            }
        }
        out.skipped = report
            .skipped
            .into_iter()
            .map(|(p, why)| format!("{}: {why}", p.display()))
            .collect();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoCodes;
    impl CodeSource for NoCodes {
        fn request(&self) -> Result<String, CodeError> {
            Ok("req".into())
        }
        fn poll(&self, _: &str) -> Result<Option<String>, CodeError> {
            Ok(Some("000000".into()))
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
        let mut engine = SessionEngine::new(root.join("data"), None);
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

    fn shown(m: &mut FirstLoginMeter, t: u64) -> Option<(u32, u8)> {
        match m.tick(t) {
            Some(Progress::FirstLogin { left_secs, percent }) => Some((left_secs, percent)),
            Some(other) => panic!("unexpected {other:?}"),
            None => None,
        }
    }

    #[test]
    fn the_first_login_meter_counts_down_creeps_and_never_goes_back() {
        let mut m = FirstLoginMeter::default();
        assert_eq!(shown(&mut m, 0), Some((60, 0)));
        assert_eq!(shown(&mut m, 0), None, "only changes are shown");
        m.on_event(&LoginEvent::LaunchingApp);
        assert_eq!(shown(&mut m, 1), Some((59, 15)));
        // the clock alone creeps the bar, up to 90 %
        assert_eq!(shown(&mut m, 35), Some((25, 50)));
        assert_eq!(
            shown(&mut m, 200),
            Some((3, 90)),
            "the countdown stops at 3 s, the bar at 90 %"
        );
        // a step never moves the bar back, and the last one fills it
        m.on_event(&LoginEvent::Preparing);
        assert_eq!(shown(&mut m, 200), None);
        m.on_event(&LoginEvent::FlushingCookies { elapsed_secs: 3 });
        assert_eq!(shown(&mut m, 201), None, "the bar already creeps past this step");
        m.on_event(&LoginEvent::Done);
        assert_eq!(shown(&mut m, 201), Some((3, 100)));
    }

    #[test]
    fn a_rollback_is_shown_once_as_a_restart() {
        let mut m = FirstLoginMeter::default();
        assert!(shown(&mut m, 0).is_some());
        m.on_event(&LoginEvent::RollingBack);
        assert_eq!(m.tick(5), Some(Progress::Restarting));
        assert_eq!(m.tick(6), None);
        m.on_event(&LoginEvent::RolledBack);
        assert_eq!(m.tick(7), None);
    }

    #[test]
    fn sign_in_failures_read_short_in_french() {
        use claude_session::RollbackOutcome::Done;
        let ui = |e: UiError| {
            login_error(&LoginError::Ui {
                error: e,
                rollback: Done,
            })
        };
        assert_eq!(
            ui(UiError::AccessDenied("x".into())).message(),
            "Accessibilité non autorisée"
        );
        assert_eq!(
            ui(UiError::NotFound("sign-in screen not seen".into())).message(),
            "Écran de connexion introuvable"
        );
        assert_eq!(
            ui(UiError::NotFound("captcha".into())).message(),
            "Vérification anti-robot demandée"
        );
        assert_eq!(ui(UiError::Failed("boom".into())).message(), "Connexion impossible");
        assert_eq!(
            login_error(&LoginError::NoCode { rollback: Done }).message(),
            "Code de connexion pas reçu"
        );
        assert_eq!(
            login_error(&LoginError::Code {
                error: CodeError::Expired,
                rollback: Done
            })
            .message(),
            "Code de connexion pas reçu"
        );
        assert_eq!(
            login_error(&LoginError::Code {
                error: CodeError::Rejected("401".into()),
                rollback: Done
            })
            .message(),
            "Accès refusé par le serveur"
        );
        assert_eq!(
            login_error(&LoginError::VerifyFailed {
                reason: claude_session::VerifyFailure::NoJournalConfirmation,
                rollback: Done
            })
            .message(),
            "Connexion non confirmée"
        );
    }

    #[test]
    fn an_engine_without_a_driver_cannot_sign_in() {
        let engine = SessionEngine::new(std::env::temp_dir().join("switcher-no-ui"), None);
        let target = account("00000000-0000-0000-0000-000000000001");
        let r = engine.run_login(
            "00000000-0000-0000-0000-000000000001".parse().unwrap(),
            &target,
            &NoCodes,
            &|_| {},
        );
        assert_eq!(r, Err(SwitchError::NeedsSignIn));
    }
}
