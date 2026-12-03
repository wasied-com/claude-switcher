//! State of the app and what changes it: refresh from the backend, unlock, switch. Every change is pushed to the
//! popover (`state` event) and to the tray icon.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use claude_session::{CodeError, CodeSource};

use crate::api::{Api, ApiError, Fixture, LoginStatus};
use crate::engine::{Engine, Progress};
use crate::model::{full_notice, Account};
use crate::{token, tray, ui};

/// How the app was started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The normal app.
    Live,
    /// `--demo <state>`: fixed data, one state shown and kept open (captures, review).
    Demo { screen: String, theme: Option<String> },
    /// `--parity <dir> [--mockup <url>]`: renders every mockup state and writes the captures into `dir`; with
    /// `--mockup`, then renders the mockup page served at `url` in the same webview (the reference), and quits.
    Parity { out: PathBuf, mockup: Option<String> },
}

/// Operation in progress, as the popover draws it.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Op {
    #[default]
    Idle,
    Switching {
        target: String,
    },
    #[serde(rename = "firstlogin")]
    FirstLogin {
        target: String,
        left: u32,
        progress: u8,
    },
    Success {
        target: String,
    },
    Error {
        target: String,
        message: String,
    },
}

impl Op {
    pub fn busy(&self) -> bool {
        matches!(self, Op::Switching { .. } | Op::FirstLogin { .. })
    }
}

#[derive(Default)]
pub struct Model {
    pub accounts: Vec<Account>,
    pub active: Option<String>,
    pub op: Op,
    pub locked: bool,
    pub last_refresh: Option<Instant>,
}

/// What the popover receives (`snapshot` command, `state` event).
#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub locked: bool,
    pub accounts: Vec<Account>,
    pub active: Option<String>,
    pub op: Op,
    /// Fixed clock of the demo data (no backend): the page shows the delays as of this time.
    pub clock: Option<String>,
}

pub struct AppState {
    pub model: Mutex<Model>,
    pub api: Api,
    pub engine: Arc<dyn Engine>,
    pub token: Mutex<Option<String>>,
    pub mode: Mode,
    pub fixture: Fixture,
    /// Account the "full" notification was last shown for, so it is shown once per account and per filling.
    pub warned: Mutex<Option<String>>,
}

impl AppState {
    pub fn snapshot(&self) -> Snapshot {
        let m = self.model.lock().expect("model lock");
        Snapshot {
            locked: m.locked,
            accounts: m.accounts.clone(),
            active: m.active.clone(),
            op: m.op.clone(),
            clock: (!self.api.is_live()).then(|| self.fixture.now.clone()),
        }
    }

    fn token(&self) -> Option<String> {
        self.token.lock().ok()?.clone()
    }
}

pub fn state(app: &AppHandle) -> tauri::State<'_, AppState> {
    app.state::<AppState>()
}

/// Pushes the current state to the popover and the tray icon. A parked popover (Windows) is not woken up for it: it
/// gets the state when it is resumed, right before its opening.
pub fn publish(app: &AppHandle) {
    let snap = state(app).snapshot();
    if !crate::ui::is_parked(app) {
        let _ = app.emit("state", &snap);
    }
    tray::update(app, &snap);
}

/// Refreshes the accounts from the backend (every 5 min and when the popover opens).
pub async fn refresh(app: AppHandle) {
    let st = state(&app);
    if st.model.lock().map(|m| m.locked).unwrap_or(true) {
        return;
    }
    let Some(token) = st.token() else { return };
    match st.api.accounts(&token).await {
        Ok(res) => {
            let engine_active = st.engine.active_account();
            if let Ok(mut m) = st.model.lock() {
                m.accounts = res.accounts;
                if engine_active.is_some() {
                    m.active = engine_active;
                }
                m.last_refresh = Some(Instant::now());
            }
            publish(&app);
            warn_if_full(&app);
        }
        Err(ApiError::Unauthorized) => {
            // The device was revoked: back to the password.
            if st.api.is_live() {
                token::forget();
            }
            if let Ok(mut t) = st.token.lock() {
                *t = None;
            }
            if let Ok(mut m) = st.model.lock() {
                m.locked = true;
            }
            publish(&app);
        }
        // Unreachable backend: the last known data stays on screen.
        Err(_) => {}
    }
}

pub fn refresh_soon(app: &AppHandle) {
    tauri::async_runtime::spawn(refresh(app.clone()));
}

/// Shows the "account full" notification when the active account is full and another one is free, once per filling.
fn warn_if_full(app: &AppHandle) {
    let st = state(app);
    let (notice, active) = {
        let m = st.model.lock().expect("model lock");
        let Some(active) = m.active.clone() else { return };
        if m.op.busy() {
            return;
        }
        (full_notice(&m.accounts, &active), active)
    };
    let mut warned = st.warned.lock().expect("warned lock");
    match notice {
        Some(notice) if warned.as_deref() != Some(active.as_str()) => {
            *warned = Some(active);
            drop(warned);
            ui::show_toast(app, &notice);
        }
        Some(_) => {}
        None => *warned = None,
    }
}

/// Unlocks the app with the shared password: the backend gives a device token, kept in the system store.
pub async fn unlock(app: AppHandle, password: String) -> Result<(), String> {
    let st = state(&app);
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    let platform = if cfg!(target_os = "macos") { "macos" } else { "windows" };
    let device = st
        .api
        .register_device(&password, &name, platform)
        .await
        .map_err(|e| e.message())?;
    if st.api.is_live() {
        token::save(&device.device_token).map_err(|_| "Trousseau inaccessible".to_owned())?;
    }
    if let Ok(mut t) = st.token.lock() {
        *t = Some(device.device_token);
    }
    if let Ok(mut m) = st.model.lock() {
        m.locked = false;
    }
    publish(&app);
    refresh(app.clone()).await;
    Ok(())
}

/// The sign-in code of an account, asked to the backend (which gets it from the mail relay): the first sign-in of an
/// account on this computer. `request` is made BEFORE the mail is requested, so the backend matches the right mail.
struct BackendCodes {
    app: AppHandle,
    account_id: String,
}

/// How a backend failure reads for the sign-in machine.
fn code_error(e: ApiError) -> CodeError {
    match e {
        ApiError::Unauthorized | ApiError::TooManyAttempts => CodeError::Rejected(e.message()),
        ApiError::Network(_) | ApiError::Server(_) => CodeError::Unavailable(e.message()),
    }
}

/// What a look at the request gives: the code once (`Ready`), nothing while pending, an error when expired.
fn code_of(answer: crate::api::LoginState) -> Result<Option<String>, CodeError> {
    match (answer.status, answer.code) {
        (LoginStatus::Ready, Some(code)) => Ok(Some(code)),
        (LoginStatus::Expired, _) => Err(CodeError::Expired),
        _ => Ok(None),
    }
}

impl CodeSource for BackendCodes {
    fn request(&self) -> Result<String, CodeError> {
        let st = state(&self.app);
        let token = st
            .token()
            .ok_or_else(|| CodeError::Rejected("no device token".into()))?;
        tauri::async_runtime::block_on(st.api.create_login_request(&token, &self.account_id))
            .map(|r| r.request_id)
            .map_err(code_error)
    }

    fn poll(&self, request: &str) -> Result<Option<String>, CodeError> {
        let st = state(&self.app);
        let token = st
            .token()
            .ok_or_else(|| CodeError::Rejected("no device token".into()))?;
        tauri::async_runtime::block_on(st.api.login_request(&token, request))
            .map_err(code_error)
            .and_then(code_of)
    }
}

fn set_op(app: &AppHandle, op: Op) {
    if let Ok(mut m) = state(app).model.lock() {
        m.op = op;
    }
    publish(app);
}

/// Why a switch did not start.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    Busy,
    Locked,
    AlreadyActive,
    UnknownAccount,
    Stopped,
}

impl Refused {
    pub fn message(&self) -> &'static str {
        match self {
            Refused::Busy => "another switch is running",
            Refused::Locked => "the app is locked (no device token)",
            Refused::AlreadyActive => "this account is already the active one",
            Refused::UnknownAccount => "this account is not in the list of the backend",
            Refused::Stopped => "the subscription of this account has stopped",
        }
    }
}

/// Puts the model in the "switching" state for `id`; the account to switch to.
fn begin_switch(app: &AppHandle, id: &str) -> Result<Account, Refused> {
    let st = state(app);
    let target = {
        let mut m = st.model.lock().expect("model lock");
        if m.op.busy() {
            return Err(Refused::Busy);
        }
        if m.locked {
            return Err(Refused::Locked);
        }
        if m.active.as_deref() == Some(id) {
            return Err(Refused::AlreadyActive);
        }
        let Some(target) = m.accounts.iter().find(|a| a.id == id).cloned() else {
            return Err(Refused::UnknownAccount);
        };
        if target.is_stopped() {
            return Err(Refused::Stopped);
        }
        m.op = if st.engine.has_session(id) {
            Op::Switching { target: id.to_owned() }
        } else {
            Op::FirstLogin {
                target: id.to_owned(),
                left: 60,
                progress: 0,
            }
        };
        target
    };
    publish(app);
    ui::close_toast(app);
    Ok(target)
}

/// Runs the switch begun by `begin_switch` (blocking) and leaves the model in its end state. `trace` is told each step.
fn perform_switch(app: &AppHandle, target: &Account, trace: &dyn Fn(&str)) -> Result<(), String> {
    let st = state(app);
    let codes = BackendCodes {
        app: app.clone(),
        account_id: target.id.clone(),
    };
    let id = target.id.clone();
    let on_progress = |p: Progress| {
        let op = match p {
            Progress::Restarting => {
                trace("restarting");
                Op::Switching { target: id.clone() }
            }
            Progress::FirstLogin { left_secs, percent } => {
                trace(&format!("first-login {percent}%"));
                Op::FirstLogin {
                    target: id.clone(),
                    left: left_secs,
                    progress: percent,
                }
            }
        };
        set_op(app, op);
    };
    match st.engine.switch_to(target, &codes, &on_progress) {
        Ok(()) => {
            trace("switched");
            if let Ok(mut m) = st.model.lock() {
                m.active = Some(id.clone());
                m.op = Op::Success { target: id.clone() };
            }
            if let Ok(mut w) = st.warned.lock() {
                *w = None;
            }
            publish(app);
            // The check mark stays 1.3 s, then the list (mockup timing).
            std::thread::sleep(Duration::from_millis(1300));
            let back = st
                .model
                .lock()
                .map(|m| m.op == Op::Success { target: id.clone() })
                .unwrap_or(false);
            if back {
                set_op(app, Op::Idle);
            }
            warn_if_full(app);
            Ok(())
        }
        Err(e) => {
            let message = e.message();
            set_op(
                app,
                Op::Error {
                    target: id,
                    message: message.clone(),
                },
            );
            Err(message)
        }
    }
}

/// Starts the switch to `id`, in the background. Ignored while another switch runs.
pub fn switch(app: &AppHandle, id: &str) {
    let Ok(target) = begin_switch(app, id) else { return };
    let app = app.clone();
    std::thread::spawn(move || {
        let _ = perform_switch(&app, &target, &|_| {});
    });
}

/// The same switch, run to its end on the calling thread (command line: `--switch-to`).
pub fn switch_blocking(app: &AppHandle, id: &str, trace: &dyn Fn(&str)) -> Result<(), String> {
    let target = begin_switch(app, id).map_err(|r| r.message().to_owned())?;
    perform_switch(app, &target, trace)
}

/// "Réessayer": the same switch again.
pub fn retry(app: &AppHandle) {
    let target = match &state(app).model.lock().expect("model lock").op {
        Op::Error { target, .. } => target.clone(),
        _ => return,
    };
    set_op(app, Op::Idle);
    switch(app, &target);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_operation_serialises_as_the_page_reads_it() {
        let op = Op::FirstLogin {
            target: "a".into(),
            left: 40,
            progress: 34,
        };
        assert_eq!(
            serde_json::to_value(&op).unwrap(),
            serde_json::json!({"kind": "firstlogin", "target": "a", "left": 40, "progress": 34})
        );
        assert_eq!(
            serde_json::to_value(Op::Idle).unwrap(),
            serde_json::json!({"kind": "idle"})
        );
        assert!(op.busy());
        assert!(!Op::Error {
            target: "a".into(),
            message: "x".into()
        }
        .busy());
    }
}
