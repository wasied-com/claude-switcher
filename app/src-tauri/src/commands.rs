//! Commands the pages call (`invoke`).

use std::path::PathBuf;

use tauri::menu::{CheckMenuItemBuilder, MenuBuilder, MenuItemBuilder};
use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_autostart::ManagerExt;

use crate::api::Fixture;
use crate::core::{self, Mode, Snapshot};
use crate::{icon, snapshot, tray, ui};

#[tauri::command]
pub fn snapshot(app: AppHandle) -> Snapshot {
    core::state(&app).snapshot()
}

#[tauri::command]
pub async fn unlock(app: AppHandle, password: String) -> Result<(), String> {
    core::unlock(app, password).await
}

#[tauri::command]
pub fn switch_account(app: AppHandle, id: String) {
    core::switch(&app, &id);
}

#[tauri::command]
pub fn retry(app: AppHandle) {
    core::retry(&app);
}

#[tauri::command]
pub fn hide_popover(app: AppHandle) {
    ui::hide_popover(&app);
}

#[tauri::command]
pub fn popover_ready(app: AppHandle) {
    ui::popover_ready(&app);
}

/// The "…" menu of the popover: refresh, start with the session, quit.
#[tauri::command]
pub fn open_menu(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    let autostart = app.autolaunch().is_enabled().unwrap_or(false);
    let menu = (|| -> tauri::Result<_> {
        let refresh = MenuItemBuilder::with_id("refresh", "Actualiser").build(&app)?;
        let start = CheckMenuItemBuilder::with_id("autostart", "Ouvrir au démarrage")
            .checked(autostart)
            .build(&app)?;
        let quit = MenuItemBuilder::with_id("quit", "Quitter").build(&app)?;
        MenuBuilder::new(&app)
            .items(&[&refresh, &start])
            .separator()
            .item(&quit)
            .build()
    })()
    .map_err(|e| e.to_string())?;
    window.popup_menu(&menu).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn toast_ready(app: AppHandle) {
    ui::toast_ready(&app);
}

#[tauri::command]
pub fn toast_close(app: AppHandle) {
    ui::close_toast(&app);
}

#[tauri::command]
pub fn toast_open(app: AppHandle) {
    ui::close_toast(&app);
    ui::show_popover(&app);
}

#[tauri::command]
pub fn toast_switch(app: AppHandle, id: String) {
    ui::close_toast(&app);
    core::switch(&app, &id);
}

#[tauri::command]
pub fn welcome_ready(app: AppHandle) {
    ui::welcome_ready(&app);
}

#[tauri::command]
pub fn welcome_done(app: AppHandle) {
    crate::mark_welcome_shown(&app);
    if let Some(w) = app.get_webview_window(ui::WELCOME) {
        let _ = w.close();
    }
    ui::show_popover(&app);
}

/// The data of the demo and parity modes (the `--fixture` file, else the fictional accounts of the repository).
#[tauri::command]
pub fn demo_fixture(app: AppHandle) -> Fixture {
    core::state(&app).fixture.clone()
}

fn parity_dir(app: &AppHandle) -> Result<PathBuf, String> {
    match &core::state(app).mode {
        Mode::Parity { out } => Ok(out.clone()),
        _ => Err("not in parity mode".into()),
    }
}

#[tauri::command]
pub async fn parity_begin(window: WebviewWindow) -> Result<(), String> {
    snapshot::prepare(&window)
}

#[tauri::command]
pub async fn parity_capture(app: AppHandle, window: WebviewWindow, name: String) -> Result<(), String> {
    let dir = parity_dir(&app)?;
    let png = snapshot::capture(&window)?;
    std::fs::write(dir.join(format!("{name}.png")), png).map_err(|e| e.to_string())
}

/// The tray icon of the scenario's active account, drawn at 2x in the mockup colour of the theme:
/// `<theme>-7-tray-mac.png` (ring + usage, menu bar) and `<theme>-7-tray-windows.png` (ring, taskbar). Also the
/// same icons with a one-letter initial (`-1letter`), to compare the drawing alone with the mockup, which shows one.
#[tauri::command]
pub fn parity_tray(app: AppHandle, theme: String) -> Result<(), String> {
    let dir = parity_dir(&app)?;
    let st = core::state(&app);
    let fx = &st.fixture;
    let snap = Snapshot {
        locked: false,
        accounts: fx.accounts.clone(),
        active: Some(fx.scenario.active.clone()),
        op: core::Op::Idle,
        clock: None,
    };
    let face = tray::face(&snap);
    let color = tray::mockup_color(theme == "dark");
    let title = tray::percent_text(face.percent);
    let one: String = face.initials.chars().take(1).collect();
    let files = [
        ("7-tray-mac", face.initials.as_str(), Some(title.as_str())),
        ("7-tray-windows", face.initials.as_str(), None),
        ("7-tray-mac-1letter", one.as_str(), Some(title.as_str())),
        ("7-tray-windows-1letter", one.as_str(), None),
    ];
    for (name, initials, title) in files {
        let art = icon::draw(initials, face.percent, title, 2.0, color);
        std::fs::write(dir.join(format!("{theme}-{name}.png")), icon::to_png(&art)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn parity_done(app: AppHandle) {
    app.exit(0);
}
