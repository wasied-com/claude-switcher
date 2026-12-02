//! The windows: popover (under the tray icon), notification, welcome, and the parity window.
//!
//! The popover and the notification are transparent windows whose page draws the card and its shadow exactly as the
//! mockup does (a 28-point margin around the card holds the shadow). The popover's webview is destroyed one minute
//! after it is hidden, so that the app costs almost nothing at rest; it is rebuilt on the next click.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{
    AppHandle, Manager, PhysicalPosition, Position, Rect, Size, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

use crate::core::{self, Mode};
use crate::model::FullNotice;
use crate::snapshot;

pub const POPOVER: &str = "popover";
pub const TOAST: &str = "toast";
pub const WELCOME: &str = "welcome";
pub const PARITY: &str = "parity";

/// The mockup card (360 x 420) plus its 28-point shadow margin on each side.
const POPOVER_SIZE: (f64, f64) = (416.0, 476.0);
const MARGIN: f64 = 28.0;
/// Space between the icon (or the bar) and the card.
const GAP: f64 = 4.0;
/// Space kept between a card and the edges of the screen.
const EDGE: f64 = 8.0;
/// Notification windows: the mockup cards (macOS 360 x 62, Windows 364 x 148) plus the margin.
const TOAST_MAC: (f64, f64) = (416.0, 118.0);
const TOAST_WIN: (f64, f64) = (420.0, 204.0);
/// The webview of a hidden popover is freed after this long.
const FREE_AFTER: Duration = Duration::from_secs(60);
/// A click on the icon right after the popover closed itself (it lost the focus to that click) must not reopen it.
const REOPEN_GUARD: Duration = Duration::from_millis(300);

#[derive(Default)]
pub struct Popover {
    /// Where the tray icon was at the last click.
    anchor: Mutex<Option<Rect>>,
    hidden_at: Mutex<Option<Instant>>,
    /// Bumped at each opening: a pending "free the webview" of an older hide is dropped.
    generation: AtomicU64,
    /// The page has loaded and drawn (it calls `popover_ready`).
    ready: AtomicBool,
}

fn popover_ctl(app: &AppHandle) -> tauri::State<'_, Popover> {
    app.state::<Popover>()
}

fn mode(app: &AppHandle) -> Mode {
    core::state(app).mode.clone()
}

/// Physical rectangle of a `Rect` (the tray icon), with the scale of its screen.
fn physical(rect: &Rect, scale: f64) -> (f64, f64, f64, f64) {
    let p = match rect.position {
        Position::Physical(p) => (f64::from(p.x), f64::from(p.y)),
        Position::Logical(p) => (p.x * scale, p.y * scale),
    };
    let s = match rect.size {
        Size::Physical(s) => (f64::from(s.width), f64::from(s.height)),
        Size::Logical(s) => (s.width * scale, s.height * scale),
    };
    (p.0, p.1, s.0, s.1)
}

/// Screen work area (x, y, w, h) in physical pixels and its scale, for a point, else the primary screen.
fn screen_at(app: &AppHandle, x: f64, y: f64) -> Option<((f64, f64, f64, f64), f64)> {
    let monitor = app
        .monitor_from_point(x, y)
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten())?;
    let area = monitor.work_area();
    Some((
        (
            f64::from(area.position.x),
            f64::from(area.position.y),
            f64::from(area.size.width),
            f64::from(area.size.height),
        ),
        monitor.scale_factor(),
    ))
}

/// Where the popover window goes: its card centred under the icon (menu bar at the top) or above it (taskbar at
/// the bottom), kept inside the screen.
fn popover_position(app: &AppHandle, anchor: Option<Rect>) -> Option<PhysicalPosition<i32>> {
    let probe = anchor.as_ref().map(|r| physical(r, 1.0)).map(|(x, y, _, _)| (x, y));
    let (area, scale) = match probe {
        Some((x, y)) => screen_at(app, x, y)?,
        None => screen_at(app, 0.0, 0.0)?,
    };
    let (ax, ay, aw, ah) = area;
    let (w, h) = (POPOVER_SIZE.0 * scale, POPOVER_SIZE.1 * scale);
    let (m, gap, edge) = (MARGIN * scale, GAP * scale, EDGE * scale);
    let icon = anchor.map(|r| physical(&r, scale));
    let (cx, top_bar) = match icon {
        Some((x, y, iw, ih)) => (x + iw / 2.0, y + ih / 2.0 < ay + ah / 2.0),
        // Keyboard shortcut without a known icon: top right on macOS, bottom right on Windows.
        None => (ax + aw - edge - (w - 2.0 * m) / 2.0, cfg!(target_os = "macos")),
    };
    let card_left = (cx - (w - 2.0 * m) / 2.0)
        .min(ax + aw - edge - (w - 2.0 * m))
        .max(ax + edge);
    let card_top = match (icon, top_bar) {
        (Some((_, y, _, ih)), true) => (y + ih + gap).max(ay + gap),
        (Some((_, y, _, _)), false) => (y - gap).min(ay + ah - gap) - (h - 2.0 * m),
        (None, true) => ay + gap,
        (None, false) => ay + ah - gap - (h - 2.0 * m),
    };
    Some(PhysicalPosition::new(
        (card_left - m).round() as i32,
        (card_top - m).round() as i32,
    ))
}

fn build_popover(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let url = match mode(app) {
        Mode::Demo { screen, theme } => {
            let theme = theme.map(|t| format!("&theme={t}")).unwrap_or_default();
            format!("index.html?demo={screen}{theme}")
        }
        _ => "index.html".to_owned(),
    };
    popover_ctl(app).ready.store(false, Ordering::SeqCst);
    WebviewWindowBuilder::new(app, POPOVER, WebviewUrl::App(url.into()))
        .title("Comptes Claude")
        .inner_size(POPOVER_SIZE.0, POPOVER_SIZE.1)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .accept_first_mouse(true)
        .visible(false)
        .build()
}

fn place_and_show(app: &AppHandle, window: &WebviewWindow) {
    let anchor = (*popover_ctl(app).anchor.lock().expect("anchor lock")).or_else(|| crate::tray::rect(app));
    if let Some(pos) = popover_position(app, anchor) {
        let _ = window.set_position(pos);
    }
    let _ = window.show();
    let _ = window.set_focus();
    popover_ctl(app).generation.fetch_add(1, Ordering::SeqCst);
}

/// Opens the popover (from the icon, the shortcut, a second launch, the notification).
pub fn show_popover(app: &AppHandle) {
    let ctl = popover_ctl(app);
    match app.get_webview_window(POPOVER) {
        Some(window) if ctl.ready.load(Ordering::SeqCst) => place_and_show(app, &window),
        // Built but not drawn yet: `popover_ready` shows it.
        Some(_) => {}
        None => {
            let _ = build_popover(app);
        }
    }
    // The list is refreshed at each opening (contract: on open and every 5 min).
    let stale = core::state(app)
        .model
        .lock()
        .map(|m| m.last_refresh.is_none_or(|t| t.elapsed() > Duration::from_secs(20)))
        .unwrap_or(true);
    if stale {
        core::refresh_soon(app);
    }
}

/// The page of the popover has drawn: show it where it belongs.
pub fn popover_ready(app: &AppHandle) {
    popover_ctl(app).ready.store(true, Ordering::SeqCst);
    if let Some(window) = app.get_webview_window(POPOVER) {
        place_and_show(app, &window);
    }
}

pub fn toggle_popover(app: &AppHandle, anchor: Option<Rect>) {
    let ctl = popover_ctl(app);
    if anchor.is_some() {
        *ctl.anchor.lock().expect("anchor lock") = anchor;
    }
    let visible = app
        .get_webview_window(POPOVER)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    if visible {
        hide_popover(app);
        return;
    }
    let just_hidden = ctl
        .hidden_at
        .lock()
        .ok()
        .and_then(|t| *t)
        .is_some_and(|t| t.elapsed() < REOPEN_GUARD);
    if !just_hidden {
        show_popover(app);
    }
}

/// Hides the popover and frees its webview a minute later if it was not reopened meanwhile.
pub fn hide_popover(app: &AppHandle) {
    if matches!(mode(app), Mode::Demo { .. }) {
        return;
    }
    let Some(window) = app.get_webview_window(POPOVER) else {
        return;
    };
    let _ = window.hide();
    let ctl = popover_ctl(app);
    *ctl.hidden_at.lock().expect("hidden lock") = Some(Instant::now());
    let generation = ctl.generation.load(Ordering::SeqCst);
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(FREE_AFTER);
        let ctl = popover_ctl(&app);
        if ctl.generation.load(Ordering::SeqCst) != generation {
            return;
        }
        if let Some(window) = app.get_webview_window(POPOVER) {
            if !window.is_visible().unwrap_or(true) {
                ctl.ready.store(false, Ordering::SeqCst);
                let _ = window.destroy();
            }
        }
    });
}

/// A click outside the popover takes the focus from it: it closes, like a native popover.
pub fn popover_lost_focus(app: &AppHandle) {
    hide_popover(app);
}

// ---------- Notification ----------

/// Minimal percent-encoding for a query string value.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn show_toast(app: &AppHandle, notice: &FullNotice) {
    close_toast(app);
    let mac = cfg!(target_os = "macos");
    let (w, h) = if mac { TOAST_MAC } else { TOAST_WIN };
    let theme = match mode(app) {
        Mode::Demo { theme: Some(t), .. } => format!("&theme={t}"),
        _ => String::new(),
    };
    let url = format!(
        "toast.html?kind={}&full={}&free={}&pct={}&target={}{theme}",
        if mac { "mac" } else { "win" },
        encode(&notice.full_local),
        encode(&notice.free_local),
        notice.free_pct,
        encode(&notice.free_id),
    );
    let _ = WebviewWindowBuilder::new(app, TOAST, WebviewUrl::App(url.into()))
        .title("Comptes Claude")
        .inner_size(w, h)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .accept_first_mouse(true)
        .focused(false)
        .visible(false)
        .build();
}

/// The notification page has drawn: show it in the corner, without taking the focus.
pub fn toast_ready(app: &AppHandle) {
    let Some(window) = app.get_webview_window(TOAST) else {
        return;
    };
    let mac = cfg!(target_os = "macos");
    let (w, h) = if mac { TOAST_MAC } else { TOAST_WIN };
    if let Some(((ax, ay, aw, ah), scale)) = screen_at(app, 0.0, 0.0) {
        let (m, edge) = (MARGIN * scale, 12.0 * scale);
        let card_w = (w - 2.0 * MARGIN) * scale;
        let card_h = (h - 2.0 * MARGIN) * scale;
        let card_left = ax + aw - edge - card_w;
        let card_top = if mac { ay + edge } else { ay + ah - edge - card_h };
        let _ = window.set_position(PhysicalPosition::new(
            (card_left - m).round() as i32,
            (card_top - m).round() as i32,
        ));
    }
    let _ = window.show();
}

pub fn close_toast(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(TOAST) {
        let _ = window.destroy();
    }
}

// ---------- Welcome ----------

pub fn show_welcome(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    WebviewWindowBuilder::new(app, WELCOME, WebviewUrl::App("welcome.html".into()))
        .title("Comptes Claude")
        .inner_size(560.0, 548.0)
        .resizable(false)
        .center()
        .visible(false)
        .build()
}

pub fn welcome_ready(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WELCOME) {
        let _ = window.show();
        let _ = window.set_focus();
    }
}

// ---------- Parity ----------

pub fn show_parity(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    WebviewWindowBuilder::new(app, PARITY, WebviewUrl::App("index.html?parity".into()))
        .title("Parité")
        .inner_size(snapshot::PARITY_SIZE.0, snapshot::PARITY_SIZE.1)
        .decorations(false)
        .resizable(false)
        .position(0.0, 40.0)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_are_encoded() {
        assert_eq!(encode("no-reply"), "no-reply");
        assert_eq!(encode("a b&c"), "a%20b%26c");
    }
}
