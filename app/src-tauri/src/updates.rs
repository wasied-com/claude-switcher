//! Automatic updates, signed (minisign key of the repository, public half in tauri.conf.json), as in
//! firm-panel-desktop: a look at the release server one minute after the start, then every 4 hours. A new version is
//! downloaded in the background and installed when nothing is going on (no switch, popover closed), then the app
//! restarts on it. On Windows the installer runs in passive mode (a progress bar, no question).

use std::sync::Mutex;
use std::time::Duration;

use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::{core, ui};

const FIRST_CHECK: Duration = Duration::from_secs(60);
const CHECK_EVERY: Duration = Duration::from_secs(4 * 60 * 60);

/// A downloaded update, installed when the app quits if it could not be installed before.
#[derive(Default)]
struct Pending(Mutex<Option<(Update, Vec<u8>)>>);

fn quiet(app: &AppHandle) -> bool {
    let busy = core::state(app).model.lock().map(|m| m.op.busy()).unwrap_or(true);
    let open = app
        .get_webview_window(ui::POPOVER)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    !busy && !open
}

/// `CLAUDE_SWITCHER_NO_UPDATE=1` turns the updater off (idle measure of the CI: a build 0.0.0 would otherwise update
/// itself to the published release in the middle of the measure and exit).
pub fn start(app: AppHandle) {
    if std::env::var("CLAUDE_SWITCHER_NO_UPDATE").as_deref() == Ok("1") {
        return;
    }
    app.manage(Pending::default());
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            if let Ok(updater) = app.updater() {
                if let Ok(Some(update)) = updater.check().await {
                    if let Ok(bytes) = update.download(|_, _| {}, || {}).await {
                        while !quiet(&app) {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                        }
                        if update.install(&bytes).is_ok() {
                            app.restart();
                        }
                        if let Ok(mut p) = app.state::<Pending>().0.lock() {
                            *p = Some((update, bytes));
                        }
                    }
                }
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

/// Last chance on quit (macOS): an update downloaded but not installed yet.
pub fn install_pending(app: &AppHandle) {
    let Some(pending) = app.try_state::<Pending>() else {
        return;
    };
    let taken = pending.0.lock().ok().and_then(|mut p| p.take());
    if let Some((update, bytes)) = taken {
        let _ = update.install(bytes);
    }
}
