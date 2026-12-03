//! Comptes Claude: tray app that lists the Claude accounts with their weekly usage and switches Claude Desktop
//! between them in one click.
//!
//! - `core`: state, refresh (every 5 min and at each opening), unlock, switch.
//! - `api`: backend client (`/v1/...`), demo data when no backend is configured.
//! - `ui_driver`: types the address and the code into the sign-in screen of Claude (UI Automation, Accessibility).
//! - `engine`: the session engine: `SessionEngine` (over `claude-session`) live, `FakeEngine` in demo and parity.
//! - `tray` + `icon`: the permanent icon drawn at run time; `ui`: the windows; `snapshot`: the parity captures.
//!
//! Command line (development and checks): `--demo <list|switching|success|password|first-login|error|tray|notification>`
//! `[--theme light|dark]`, `--parity <dir>` (captures every mockup state, then quits), `--fixture <file.json>`.
//! Commands for the running instance (tests, deployment; report in `last-command.json`): see `cli`.

mod api;
mod cli;
mod commands;
mod core;
mod engine;
mod history;
mod icon;
mod model;
mod snapshot;
mod token;
mod tray;
mod ui;
mod ui_driver;
mod updates;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{AppHandle, Manager, RunEvent, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_global_shortcut::ShortcutState;

use crate::api::{Api, Fixture};
use crate::core::{AppState, Mode, Model};
use crate::engine::{Engine, FakeEngine, SessionEngine};

/// Windows Ctrl+Alt+C, macOS Option+Command+C.
const SHORTCUT: &str = "CommandOrControl+Alt+C";
const REFRESH_EVERY: Duration = Duration::from_secs(5 * 60);
const WELCOME_FLAG: &str = "welcome-shown";
const AUTOSTART_FLAG: &str = "autostart-set";

struct Launch {
    mode: Mode,
    fixture: Option<PathBuf>,
}

fn parse_args() -> Launch {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let fixture = value("--fixture").map(PathBuf::from);
    let mode = if let Some(out) = value("--parity") {
        Mode::Parity {
            out: PathBuf::from(out),
            mockup: value("--mockup"),
        }
    } else if let Some(screen) = value("--demo") {
        Mode::Demo {
            screen,
            theme: value("--theme"),
        }
    } else {
        Mode::Live
    };
    Launch { mode, fixture }
}

fn load_fixture(path: Option<&PathBuf>) -> Fixture {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(api::demo_fixture)
}

fn data_flag(app: &AppHandle, name: &str) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|d| d.join(name))
}

fn flag_set(app: &AppHandle, name: &str) -> bool {
    data_flag(app, name).is_some_and(|p| p.exists())
}

fn set_flag(app: &AppHandle, name: &str) {
    if let Some(p) = data_flag(app, name) {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, b"1");
    }
}

pub(crate) fn mark_welcome_shown(app: &AppHandle) {
    set_flag(app, WELCOME_FLAG);
}

fn build_state(app: &AppHandle, launch: &Launch) -> AppState {
    let fixture = load_fixture(launch.fixture.as_ref());
    let base = match launch.mode {
        Mode::Live => Api::configured_base(app.path().app_config_dir().ok().as_deref()),
        _ => None,
    };
    let api = Api::new(base);
    let demo = !api.is_live();
    // Live: the real engine over Claude Desktop's profile. Demo and parity: the stand-in, which starts on the
    // scenario's active account and knows every session but the scenario's target (so that switching to it plays the
    // first sign-in once), and touches nothing.
    let engine: Arc<dyn Engine> = match launch.mode {
        Mode::Live => {
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("claude-switcher"));
            let ui = ui_driver::platform_ui(&data_dir);
            Arc::new(SessionEngine::new(data_dir, ui))
        }
        _ => Arc::new(FakeEngine::new(
            Some(fixture.scenario.active.clone()),
            fixture
                .accounts
                .iter()
                .filter(|a| a.id != fixture.scenario.target)
                .map(|a| a.id.clone()),
        )),
    };
    let token = if demo { None } else { token::load() };
    let locked = match &launch.mode {
        Mode::Demo { screen, .. } => screen == "password",
        _ => token.is_none(),
    };
    let mut model = Model {
        locked,
        ..Model::default()
    };
    if let Mode::Demo { .. } = launch.mode {
        model.accounts = fixture.accounts.clone();
        model.active = Some(fixture.scenario.active.clone());
    }
    AppState {
        model: Mutex::new(model),
        api,
        engine,
        token: Mutex::new(if demo { Some("demo".into()) } else { token }),
        mode: launch.mode.clone(),
        fixture,
        warned: Mutex::new(None),
    }
}

fn setup(app: &AppHandle, launch: &Launch) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);

    app.manage(build_state(app, launch));
    app.manage(ui::Popover::default());

    if let Mode::Parity { out, .. } = &launch.mode {
        let _ = std::fs::create_dir_all(out);
        ui::show_parity(app)?;
        return Ok(());
    }

    tray::create(app)?;
    core::publish(app);

    if let Mode::Demo { screen, .. } = &launch.mode {
        ui::show_popover(app);
        // Bench of the cold opening (CI): `CLAUDE_SWITCHER_POPOVER_BENCH=<file.json>`.
        if let Some(file) = std::env::var_os("CLAUDE_SWITCHER_POPOVER_BENCH") {
            let runs = std::env::var("CLAUDE_SWITCHER_POPOVER_BENCH_RUNS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(5);
            ui::bench_cold_openings(app.clone(), PathBuf::from(file), runs);
        }
        if screen == "notification" {
            let st = core::state(app);
            let notice = {
                let m = st.model.lock().expect("model lock");
                model::full_notice(&m.accounts, m.active.as_deref().unwrap_or_default())
            };
            if let Some(notice) = notice {
                ui::show_toast(app, &notice);
            }
        }
        return Ok(());
    }

    // Start with the session, once (the person can turn it off in the menu). Never for a development build.
    if !cfg!(debug_assertions) && !flag_set(app, AUTOSTART_FLAG) {
        let _ = app.autolaunch().enable();
        set_flag(app, AUTOSTART_FLAG);
    }

    if !flag_set(app, WELCOME_FLAG) {
        ui::show_welcome(app)?;
    }

    // Accounts now, then every 5 minutes.
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            core::refresh(handle.clone()).await;
            tokio::time::sleep(REFRESH_EVERY).await;
        }
    });

    if !cfg!(debug_assertions) {
        updates::start(app.clone());
    }
    // A command line command of THIS launch (the first instance): run it once the app is up.
    let args: Vec<String> = std::env::args().skip(1).collect();
    cli::dispatch(app, &args);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let launch = parse_args();
    let shortcut = tauri_plugin_global_shortcut::Builder::new()
        .with_shortcuts([SHORTCUT])
        .expect("the shortcut parses")
        .with_handler(|app, _shortcut, event| {
            if event.state == ShortcutState::Pressed {
                ui::toggle_popover(app, None);
            }
        })
        .build();

    let mut builder = tauri::Builder::default();
    // A second launch opens the popover of the running one. Not in parity mode: the bench may run next to the app.
    if !matches!(launch.mode, Mode::Parity { .. }) {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            // A command line command is run by this instance; any other second launch opens the popover.
            if !cli::dispatch(app, argv.get(1..).unwrap_or_default()) {
                ui::show_popover(app)
            }
        }));
    }
    if launch.mode == Mode::Live {
        builder = builder.plugin(shortcut);
    }
    let app = builder
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, None))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            commands::snapshot,
            commands::unlock,
            commands::switch_account,
            commands::retry,
            commands::hide_popover,
            commands::popover_ready,
            commands::popover_resize,
            commands::open_menu,
            commands::toast_ready,
            commands::toast_close,
            commands::toast_open,
            commands::toast_switch,
            commands::welcome_ready,
            commands::welcome_done,
            commands::demo_fixture,
            commands::parity_begin,
            commands::parity_capture,
            commands::parity_tray,
            commands::parity_done,
        ])
        .on_window_event(|window, event| {
            if window.label() == ui::POPOVER {
                match event {
                    WindowEvent::Focused(focused) => ui::popover_focus(window.app_handle(), *focused),
                    // Alt+F4 on the popover: it closes like any other way, its webview kept for the next click.
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        ui::close_popover(window.app_handle(), ui::Cause::CloseRequested);
                    }
                    _ => {}
                }
            }
        })
        .on_menu_event(|app, event| match event.id().as_ref() {
            "refresh" => core::refresh_soon(app),
            "autostart" => {
                let auto = app.autolaunch();
                let _ = if auto.is_enabled().unwrap_or(false) {
                    auto.disable()
                } else {
                    auto.enable()
                };
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .setup(move |app| {
            setup(app.handle(), &launch)?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("the application starts");

    app.run(|app, event| match event {
        // Closing the last window (welcome, notification, freed popover) must not quit a tray app.
        RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
        RunEvent::Exit => updates::install_pending(app),
        _ => {}
    });
}
