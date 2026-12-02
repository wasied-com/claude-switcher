//! Commands the pages call (`invoke`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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

/// The popover page has drawn: `height` of its card (points), `marks` its own steps (wall clock, ms). Returns how
/// to play the opening (beak, direction), or nothing when the window is gone.
#[tauri::command]
pub fn popover_ready(app: AppHandle, height: Option<f64>, marks: Option<Vec<(String, f64)>>) -> Option<ui::Placement> {
    ui::popover_ready(&app, height, marks.unwrap_or_default())
}

/// The card of the open popover changed height.
#[tauri::command]
pub fn popover_resize(app: AppHandle, height: f64) -> Option<ui::Placement> {
    ui::popover_resize(&app, height)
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
        Mode::Parity { out, .. } => Ok(out.clone()),
        _ => Err("not in parity mode".into()),
    }
}

/// Set once the parity run has begun / reached its end: a second run (a page loaded again) must not interleave its
/// captures with the first one.
static PARITY_BEGUN: AtomicBool = AtomicBool::new(false);
static PARITY_ENDED: AtomicBool = AtomicBool::new(false);

#[tauri::command]
pub async fn parity_begin(window: WebviewWindow) -> Result<(), String> {
    if PARITY_BEGUN.swap(true, Ordering::SeqCst) {
        eprintln!(
            "parity: a second run was refused (page {})",
            window.url().map(|u| u.to_string()).unwrap_or_default()
        );
        return Err("the parity run has already begun".into());
    }
    eprintln!("parity: begin");
    snapshot::prepare(&window)
}

#[tauri::command]
pub async fn parity_capture(app: AppHandle, window: WebviewWindow, name: String) -> Result<(), String> {
    let dir = parity_dir(&app)?;
    let png = snapshot::capture_stable(&window)?;
    eprintln!("parity: app {name} ({})", window.label());
    std::fs::write(dir.join(format!("{name}.png")), png).map_err(|e| e.to_string())
}

/// The tray icon of the scenario's active account, drawn at 2x in the mockup colour of the theme:
/// `<theme>-7-tray-mac.png` (ring + usage, menu bar) and `<theme>-7-tray-windows.png` (ring, taskbar).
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
    let files = [("7-tray-mac", Some(title.as_str())), ("7-tray-windows", None)];
    for (name, title) in files {
        let art = icon::draw(&face.initials, face.percent, title, 2.0, color);
        std::fs::write(dir.join(format!("{theme}-{name}.png")), icon::to_png(&art)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// End of the app's own captures. With `--mockup <url>`, the reference comes next, in the same webview: the mockup
/// page served at `url` (by the bench, `tools/parity/run.mjs`) is opened once; for each capture, `__shot(<name>)`
/// isolates that shot (a tray icon: its bar item, on white or black) at the top left corner and tells the bench it is
/// ready, and the webview is captured into `<dir>/mockup/<name>.png`. Same engine, same version, same scale on both sides: what differs is the markup and CSS.
#[tauri::command]
pub async fn parity_done(app: AppHandle, window: WebviewWindow) {
    if PARITY_ENDED.swap(true, Ordering::SeqCst) {
        eprintln!("parity: a second end was ignored");
        return;
    }
    eprintln!("parity: the app's captures are done");
    let mode = core::state(&app).mode.clone();
    let result = match &mode {
        Mode::Parity { out, mockup: Some(url) } => parity_mockup(&window, out, url).await,
        _ => Ok(()),
    };
    if let Err(e) = &result {
        eprintln!("parity: {e}");
    }
    app.exit(if result.is_ok() { 0 } else { 1 });
}

/// Waits until the mockup page has reported `url` to the bench (20 s at most).
async fn wait_ready(http: &reqwest::Client, url: tauri::Url) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let answer = http.get(url.clone()).send().await;
        if answer.is_ok_and(|r| r.status().is_success()) {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(format!("the mockup page never reported {url}"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn parity_mockup(window: &WebviewWindow, out: &Path, page: &str) -> Result<(), String> {
    let dir = out.join("mockup");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut names: Vec<String> = std::fs::read_dir(out)
        .map_err(|e| e.to_string())?
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_suffix(".png").map(str::to_owned)
        })
        .collect();
    names.sort();
    let base = tauri::Url::parse(page).map_err(|e| e.to_string())?;
    crate::api::install_tls();
    let http = reqwest::Client::new();
    let ready = |name: &str| base.join(&format!("/ready/{name}")).map_err(|e| e.to_string());
    window.navigate(base.clone()).map_err(|e| e.to_string())?;
    wait_ready(&http, ready("__page")?).await?;
    for name in names {
        let call = format!(
            "window.__shot({})",
            serde_json::to_string(&name).map_err(|e| e.to_string())?
        );
        window.eval(&call).map_err(|e| e.to_string())?;
        wait_ready(&http, ready(&name)?).await?;
        let png = snapshot::capture_stable(window)?;
        std::fs::write(dir.join(format!("{name}.png")), png).map_err(|e| e.to_string())?;
        eprintln!("parity: mockup {name}");
    }
    Ok(())
}
