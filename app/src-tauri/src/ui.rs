//! The windows: popover (under the tray icon), notification, welcome, and the parity window.
//!
//! The popover and the notification are transparent windows whose page draws the card and its shadow exactly as the
//! mockup does (a 28-point margin around the card holds the shadow, and on macOS the beak that points at the icon).
//! The popover's webview is destroyed one minute after it is hidden, so that the app costs almost nothing at rest; it
//! is rebuilt on the next click. Rebuilding is on the critical path of a click, so it carries nothing but the page:
//! the page gets the last known state in its initialisation script (no round trip before the first render), the
//! refresh from the backend runs beside it, and the window is shown as soon as the page has drawn.
//!
//! On macOS the window is put on screen, still transparent, as soon as it is built: WebKit then loads the page as a
//! visible one, at full priority (a page loading in a hidden window of a menu bar app is throttled, which the first
//! click after a rest paid in seconds), and the app is kept out of App Nap from the click to the window on screen.
//!
//! Opening and closing are animated by the page (`popover-open` / `popover-close` events): it grows from the beak on
//! macOS, slides up from the taskbar on Windows. Each opening is traced (`popover-trace.json` in the data directory):
//! the delay from the click to the visible window, step by step.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, Position, Rect, Size, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

use crate::core::{self, Mode};
use crate::model::FullNotice;
use crate::snapshot;

pub const POPOVER: &str = "popover";
pub const TOAST: &str = "toast";
pub const WELCOME: &str = "welcome";
pub const PARITY: &str = "parity";

/// The mockup card (360 wide, 420 high at least: it grows with the list) plus its 28-point margin on each side.
const CARD_W: f64 = 360.0;
const CARD_MIN_H: f64 = 420.0;
const MARGIN: f64 = 28.0;
/// Space between the icon (or the bar) and the card.
const GAP: f64 = 4.0;
/// macOS: space between the bottom of the icon and the card when the beak is drawn (the beak, 7.5 points high,
/// fills it: its tip sits 1.5 point under the menu bar).
const BEAK_GAP: f64 = 9.0;
/// The beak's centre stays this far from the card's corners (radius 12 + half the beak 10 + a margin).
const BEAK_INSET: f64 = 24.0;
/// Space kept between a card and the edges of the screen.
const EDGE: f64 = 8.0;
/// Notification windows: the mockup cards (macOS 360 x 62, Windows 364 x 148) plus the margin.
const TOAST_MAC: (f64, f64) = (416.0, 118.0);
const TOAST_WIN: (f64, f64) = (420.0, 204.0);
/// The webview of a hidden popover is freed after this long.
const FREE_AFTER: Duration = Duration::from_secs(60);
/// A click on the icon right after the popover closed itself (it lost the focus to that click) must not reopen it.
const REOPEN_GUARD: Duration = Duration::from_millis(300);
/// A page built when the pointer entered the icon is freed after this long without a click.
const PREWARM_FREE: Duration = Duration::from_secs(20);
/// The page plays its closing animation (120 ms, started one frame after the event reaches it) before the window is
/// hidden.
const CLOSE_ANIMATION: Duration = Duration::from_millis(200);
/// An opening whose page has not drawn after this long is called off (its transparent window would hold the clicks).
const OPENING_LIMIT: Duration = Duration::from_secs(10);

/// macOS: the app is kept out of App Nap while an opening is under way. A menu bar app with no window on screen is
/// napped by the system after a while (timers and work slowed down); the click wakes it, this keeps it awake until
/// the window is on screen.
#[cfg(target_os = "macos")]
mod awake {
    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

    /// An activity of the process; it ends when dropped.
    pub struct Activity(Retained<ProtocolObject<dyn NSObjectProtocol>>);

    // SAFETY: the token is an opaque object handed back to NSProcessInfo, which is thread safe (`Send + Sync` in
    // objc2-foundation); it is never used for anything else.
    unsafe impl Send for Activity {}

    pub fn begin() -> Activity {
        let reason = NSString::from_str("Opening the accounts popover");
        Activity(
            NSProcessInfo::processInfo()
                .beginActivityWithOptions_reason(NSActivityOptions::UserInitiatedAllowingIdleSystemSleep, &reason),
        )
    }

    impl Drop for Activity {
        fn drop(&mut self) {
            // SAFETY: `self.0` is the very object `beginActivityWithOptions:reason:` returned.
            unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
        }
    }
}

/// One opening of the popover, step by step (milliseconds since the click), written to `popover-trace.json`.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Trace {
    /// The webview was built for this opening (it had been freed, or never built).
    pub cold: bool,
    /// Wall clock of the click, in milliseconds since the Unix epoch (the page's marks are converted with it).
    pub at_ms: f64,
    pub steps: Vec<(String, f64)>,
}

#[derive(Default)]
pub struct Popover {
    /// Where the tray icon was at the last click.
    anchor: Mutex<Option<Rect>>,
    hidden_at: Mutex<Option<Instant>>,
    /// Bumped at each opening and closing: a pending hide or "free the webview" of an older state is dropped.
    generation: AtomicU64,
    /// The page has loaded and drawn (it calls `popover_ready`).
    ready: AtomicBool,
    /// Open as the person sees it (the window stays visible for the closing animation).
    open: AtomicBool,
    /// An opening waits for the page to draw (a page built ahead, on the pointer entering the icon, waits hidden).
    want: AtomicBool,
    /// Height of the card as the page last reported it (it grows with the list).
    card_h: Mutex<Option<f64>>,
    /// The opening being traced: its click and its steps.
    trace: Mutex<Option<(Instant, Trace)>>,
    /// The last finished trace.
    last: Mutex<Option<Trace>>,
    /// macOS: held from the click to the window on screen (no App Nap meanwhile).
    #[cfg(target_os = "macos")]
    awake: Mutex<Option<awake::Activity>>,
}

fn popover_ctl(app: &AppHandle) -> tauri::State<'_, Popover> {
    app.state::<Popover>()
}

fn mode(app: &AppHandle) -> Mode {
    core::state(app).mode.clone()
}

fn epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

/// The app stays awake (macOS: out of App Nap) until the opening ends.
fn stay_awake(app: &AppHandle, on: bool) {
    #[cfg(target_os = "macos")]
    if let Ok(mut held) = popover_ctl(app).awake.lock() {
        *held = on.then(awake::begin);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, on);
}

/// Starts the trace of an opening (the click).
fn trace_begin(app: &AppHandle, cold: bool) {
    let t = Trace {
        cold,
        at_ms: epoch_ms(),
        steps: vec![("click".into(), 0.0)],
    };
    *popover_ctl(app).trace.lock().expect("trace lock") = Some((Instant::now(), t));
}

/// Adds a step to the opening being traced.
fn trace_step(app: &AppHandle, name: &str) {
    if let Some((t0, t)) = popover_ctl(app).trace.lock().expect("trace lock").as_mut() {
        t.steps.push((name.to_owned(), t0.elapsed().as_secs_f64() * 1000.0));
    }
}

/// Ends the trace (the window is on screen): written next to the other files of the app, one small file.
fn trace_end(app: &AppHandle) {
    let done = popover_ctl(app).trace.lock().expect("trace lock").take();
    let Some((t0, mut t)) = done else { return };
    t.steps.push(("shown".into(), t0.elapsed().as_secs_f64() * 1000.0));
    // Written beside the opening, not on its way (the main thread answers the page first).
    if let (Ok(dir), Ok(text)) = (app.path().app_data_dir(), serde_json::to_string_pretty(&t)) {
        std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("popover-trace.json"), text);
        });
    }
    if let Ok(mut last) = popover_ctl(app).last.lock() {
        *last = Some(t);
    }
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

/// Where the popover goes and how the page draws its opening.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Placement {
    /// Window position and size, physical pixels.
    #[serde(skip)]
    pub x: i32,
    #[serde(skip)]
    pub y: i32,
    #[serde(skip)]
    pub w: u32,
    #[serde(skip)]
    pub h: u32,
    /// Centre of the beak from the left edge of the card (points), when it is drawn (macOS, icon known).
    pub beak: Option<f64>,
    /// The card opens downwards (from a menu bar at the top) or upwards (from a taskbar at the bottom).
    pub down: bool,
    pub mac: bool,
}

/// The pure geometry: `area` and `icon` in physical pixels, `card_h` in points.
fn place(
    area: (f64, f64, f64, f64),
    scale: f64,
    icon: Option<(f64, f64, f64, f64)>,
    card_h: f64,
    mac: bool,
) -> Placement {
    let (ax, ay, aw, ah) = area;
    let (cw, ch) = (CARD_W * scale, card_h * scale);
    let (m, edge) = (MARGIN * scale, EDGE * scale);
    let (cx, top_bar) = match icon {
        Some((x, y, iw, ih)) => (x + iw / 2.0, y + ih / 2.0 < ay + ah / 2.0),
        // Keyboard shortcut without a known icon: top right on macOS, bottom right on Windows.
        None => (ax + aw - edge - cw / 2.0, mac),
    };
    let card_left = (cx - cw / 2.0).min(ax + aw - edge - cw).max(ax + edge);
    let beak =
        (mac && top_bar && icon.is_some()).then(|| ((cx - card_left) / scale).clamp(BEAK_INSET, CARD_W - BEAK_INSET));
    let gap = scale * if beak.is_some() { BEAK_GAP } else { GAP };
    let card_top = match (icon, top_bar) {
        (Some((_, y, _, ih)), true) => (y + ih + gap).max(ay + gap),
        (Some((_, y, _, _)), false) => (y - gap).min(ay + ah - gap) - ch,
        (None, true) => ay + gap,
        (None, false) => ay + ah - gap - ch,
    };
    Placement {
        x: (card_left - m).round() as i32,
        y: (card_top - m).round() as i32,
        w: (cw + 2.0 * m).round() as u32,
        h: (ch + 2.0 * m).round() as u32,
        beak,
        down: top_bar,
        mac,
    }
}

/// Where the popover window goes: its card centred under the icon (menu bar at the top) or above it (taskbar at
/// the bottom), kept inside the screen.
fn popover_placement(app: &AppHandle, anchor: Option<Rect>, card_h: f64) -> Option<Placement> {
    let probe = anchor.as_ref().map(|r| physical(r, 1.0)).map(|(x, y, _, _)| (x, y));
    let (area, scale) = match probe {
        Some((x, y)) => screen_at(app, x, y)?,
        None => screen_at(app, 0.0, 0.0)?,
    };
    let icon = anchor.map(|r| physical(&r, scale));
    Some(place(area, scale, icon, card_h, cfg!(target_os = "macos")))
}

/// Script run before the page: the last known state, so that the first render needs no round trip to the core.
fn initial_state(app: &AppHandle) -> String {
    let snap = core::state(app).snapshot();
    let json = serde_json::to_string(&snap).unwrap_or_else(|_| "null".into());
    format!("window.__SWITCHER_SNAPSHOT__ = {json};")
}

fn build_popover(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let url = match mode(app) {
        Mode::Demo { screen, theme } => {
            let theme = theme.map(|t| format!("&theme={t}")).unwrap_or_default();
            format!("index.html?demo={screen}{theme}")
        }
        _ => "index.html".to_owned(),
    };
    let ctl = popover_ctl(app);
    ctl.ready.store(false, Ordering::SeqCst);
    let card_h = ctl.card_h.lock().expect("card lock").unwrap_or(CARD_MIN_H);
    let builder = WebviewWindowBuilder::new(app, POPOVER, WebviewUrl::App(url.into()))
        .title("Comptes Claude")
        .inner_size(CARD_W + 2.0 * MARGIN, card_h + 2.0 * MARGIN)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .accept_first_mouse(true)
        .visible(false);
    let builder = if matches!(mode(app), Mode::Live) {
        builder.initialization_script(initial_state(app))
    } else {
        builder
    };
    trace_step(app, "build");
    let window = builder.build()?;
    trace_step(app, "built");
    // macOS: the window is on screen while its page loads (nothing is drawn until the page has drawn: transparent,
    // content at opacity 0), so that WebKit loads it as a visible page, at full priority.
    if early_show() && ctl.want.load(Ordering::SeqCst) {
        let card_h = ctl.card_h.lock().expect("card lock").unwrap_or(CARD_MIN_H);
        let _ = place_window(app, &window, card_h);
        let _ = window.show();
        trace_step(app, "early-show");
    }
    Ok(window)
}

/// macOS: the window goes on screen (transparent) as soon as it is built, so that its page loads as a visible page.
/// `CLAUDE_SWITCHER_POPOVER_EARLY=0` keeps it hidden until the page has drawn (the way of 0.1.8, for the bench).
fn early_show() -> bool {
    cfg!(target_os = "macos") && std::env::var("CLAUDE_SWITCHER_POPOVER_EARLY").as_deref() != Ok("0")
}

/// The pointer enters the icon: the popover's page is built, hidden, so that the click finds it drawn, or at least
/// finds WebKit's processes started (their start is most of a cold opening: about 0.1 s right after a closing, 1.5 s on
/// the CI's Macs after a minute of rest, and seconds on a busy laptop). Freed again after `PREWARM_FREE` without a
/// click. `CLAUDE_SWITCHER_PREWARM=0` turns it off.
pub fn prewarm(app: &AppHandle) {
    if std::env::var("CLAUDE_SWITCHER_PREWARM").as_deref() == Ok("0") || matches!(mode(app), Mode::Parity { .. }) {
        return;
    }
    let ctl = popover_ctl(app);
    if app.get_webview_window(POPOVER).is_some() || ctl.open.load(Ordering::SeqCst) || ctl.want.load(Ordering::SeqCst) {
        return;
    }
    *ctl.trace.lock().expect("trace lock") = None;
    if build_popover(app).is_err() {
        return;
    }
    let generation = ctl.generation.fetch_add(1, Ordering::SeqCst) + 1;
    later(app, PREWARM_FREE, generation, |app| {
        let ctl = popover_ctl(app);
        if ctl.open.load(Ordering::SeqCst) || ctl.want.load(Ordering::SeqCst) {
            return;
        }
        if let Some(window) = app.get_webview_window(POPOVER) {
            ctl.ready.store(false, Ordering::SeqCst);
            let _ = window.destroy();
        }
    });
}

/// The anchor of the last click, else the icon's current place.
fn anchor(app: &AppHandle) -> Option<Rect> {
    (*popover_ctl(app).anchor.lock().expect("anchor lock")).or_else(|| crate::tray::rect(app))
}

/// Moves and sizes the window for a card of `card_h` points; what the page needs to draw its opening.
fn place_window(app: &AppHandle, window: &WebviewWindow, card_h: f64) -> Option<Placement> {
    let placement = popover_placement(app, anchor(app), card_h)?;
    let _ = window.set_size(PhysicalSize::new(placement.w, placement.h));
    let _ = window.set_position(PhysicalPosition::new(placement.x, placement.y));
    Some(placement)
}

/// Shows the drawn page where it belongs; the page then plays the opening.
fn place_and_show(app: &AppHandle, window: &WebviewWindow) -> Option<Placement> {
    let ctl = popover_ctl(app);
    let card_h = ctl.card_h.lock().expect("card lock").unwrap_or(CARD_MIN_H);
    let placement = place_window(app, window, card_h);
    ctl.open.store(true, Ordering::SeqCst);
    ctl.generation.fetch_add(1, Ordering::SeqCst);
    let _ = window.show();
    let _ = window.set_focus();
    crate::tray::set_highlighted(app, true);
    trace_end(app);
    stay_awake(app, false);
    placement
}

/// A cold opening is under way: the app stays awake until it ends, and it is called off if its page has not drawn
/// after `OPENING_LIMIT`.
fn watch_opening(app: &AppHandle) {
    stay_awake(app, true);
    // A pending "free the webview" (of a page built ahead, or of an opening called off) must not free this one.
    let generation = popover_ctl(app).generation.fetch_add(1, Ordering::SeqCst) + 1;
    later(app, OPENING_LIMIT, generation, |app| {
        cancel_opening(app);
    });
}

/// Runs `f` on the main thread after `delay`, unless the popover was opened or closed meanwhile (`generation` moved
/// on). The check is made on the main thread, right before `f`: nothing can open the popover in between.
fn later(app: &AppHandle, delay: Duration, generation: u64, f: impl FnOnce(&AppHandle) + Send + 'static) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            if popover_ctl(&handle).generation.load(Ordering::SeqCst) == generation {
                f(&handle);
            }
        });
    });
}

/// An opening still waiting for its page is called off (a click elsewhere, the icon clicked again, too long): its
/// window, on screen but transparent while the page loads (macOS), is hidden. The page, once drawn, waits hidden for
/// the next click and is freed like a closed popover. False when no opening was waiting.
fn cancel_opening(app: &AppHandle) -> bool {
    let ctl = popover_ctl(app);
    if ctl.open.load(Ordering::SeqCst) || !ctl.want.swap(false, Ordering::SeqCst) {
        return false;
    }
    *ctl.hidden_at.lock().expect("hidden lock") = Some(Instant::now());
    *ctl.trace.lock().expect("trace lock") = None;
    stay_awake(app, false);
    crate::tray::set_highlighted(app, false);
    if let Some(window) = app.get_webview_window(POPOVER) {
        let _ = window.hide();
    }
    let generation = ctl.generation.fetch_add(1, Ordering::SeqCst) + 1;
    free_later(app, generation, FREE_AFTER);
    true
}

/// Frees the popover's webview after `after`, unless it was opened (or closed again) meanwhile.
fn free_later(app: &AppHandle, generation: u64, after: Duration) {
    later(app, after, generation, |app| {
        if let Some(window) = app.get_webview_window(POPOVER) {
            if !window.is_visible().unwrap_or(true) {
                popover_ctl(app).ready.store(false, Ordering::SeqCst);
                let _ = window.destroy();
            }
        }
    });
}

/// Opens the popover (from the icon, the shortcut, a second launch, the notification).
pub fn show_popover(app: &AppHandle) {
    let ctl = popover_ctl(app);
    // Already on screen (a second launch, the notification): brought forward, the opening is not replayed.
    if ctl.open.load(Ordering::SeqCst) {
        if let Some(window) = app.get_webview_window(POPOVER) {
            let _ = window.set_focus();
            return;
        }
    }
    // The icon answers the click at once, even while a freed page is rebuilt.
    crate::tray::set_highlighted(app, true);
    match app.get_webview_window(POPOVER) {
        Some(window) if ctl.ready.load(Ordering::SeqCst) => {
            trace_begin(app, false);
            // Warm: the page is drawn (its content faded out at the last closing): show it, then replay the opening.
            if let Some(placement) = place_and_show(app, &window) {
                let _ = window.emit_to(POPOVER, "popover-open", &placement);
            }
        }
        // Built but not drawn yet: `popover_ready` shows it.
        Some(window) => {
            if !ctl.want.swap(true, Ordering::SeqCst) {
                trace_begin(app, true);
                watch_opening(app);
                // Built ahead (pointer on the icon), hidden while its page loads: on screen now (macOS).
                if early_show() {
                    let card_h = ctl.card_h.lock().expect("card lock").unwrap_or(CARD_MIN_H);
                    let _ = place_window(app, &window, card_h);
                    let _ = window.show();
                    trace_step(app, "early-show");
                }
            }
        }
        None => {
            trace_begin(app, true);
            ctl.want.store(true, Ordering::SeqCst);
            watch_opening(app);
            if build_popover(app).is_err() {
                cancel_opening(app);
            }
        }
    }
    // The list is refreshed at each opening (contract: on open and every 5 min), beside the opening.
    let stale = core::state(app)
        .model
        .lock()
        .map(|m| m.last_refresh.is_none_or(|t| t.elapsed() > Duration::from_secs(20)))
        .unwrap_or(true);
    if stale {
        core::refresh_soon(app);
    }
}

/// The page of the popover has drawn (its card is `card_h` points high): show it where it belongs. The page plays
/// the opening with what this returns. `marks`: the page's own steps (wall clock, ms since the Unix epoch).
pub fn popover_ready(app: &AppHandle, card_h: Option<f64>, marks: Vec<(String, f64)>) -> Option<Placement> {
    let ctl = popover_ctl(app);
    if let Some(h) = card_h.filter(|h| h.is_finite() && *h > 0.0) {
        *ctl.card_h.lock().expect("card lock") = Some(h.max(CARD_MIN_H));
    }
    if let Some((_, t)) = ctl.trace.lock().expect("trace lock").as_mut() {
        for (name, at) in marks {
            t.steps.push((format!("page:{name}"), at - t.at_ms));
        }
    }
    trace_step(app, "ready");
    ctl.ready.store(true, Ordering::SeqCst);
    // Built ahead (pointer on the icon) and no click yet: it waits, hidden, for `show_popover`.
    if !ctl.want.swap(false, Ordering::SeqCst) {
        return None;
    }
    let Some(window) = app.get_webview_window(POPOVER) else {
        // The window went away meanwhile: the opening ends here.
        *ctl.trace.lock().expect("trace lock") = None;
        stay_awake(app, false);
        crate::tray::set_highlighted(app, false);
        return None;
    };
    place_and_show(app, &window)
}

/// The popover is on screen, as the person sees it (the command line capture waits for it).
pub fn is_open(app: &AppHandle) -> bool {
    popover_ctl(app).open.load(Ordering::SeqCst)
}

/// The card changed height while open (the list grew or shrank): the window follows, its anchored edge stays.
pub fn popover_resize(app: &AppHandle, card_h: f64) -> Option<Placement> {
    if !card_h.is_finite() || card_h <= 0.0 {
        return None;
    }
    let ctl = popover_ctl(app);
    let h = card_h.max(CARD_MIN_H);
    *ctl.card_h.lock().expect("card lock") = Some(h);
    let window = app.get_webview_window(POPOVER)?;
    place_window(app, &window, h)
}

pub fn toggle_popover(app: &AppHandle, anchor: Option<Rect>) {
    let ctl = popover_ctl(app);
    if anchor.is_some() {
        *ctl.anchor.lock().expect("anchor lock") = anchor;
    }
    // Open, or opening (its page still loading): a click on the icon closes it, or calls it off.
    if ctl.open.load(Ordering::SeqCst) || ctl.want.load(Ordering::SeqCst) {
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

/// Closes the popover: the page plays the closing, the window is hidden right after, and its webview is freed a
/// minute later if it was not reopened meanwhile.
pub fn hide_popover(app: &AppHandle) {
    if matches!(mode(app), Mode::Demo { .. }) {
        return;
    }
    let ctl = popover_ctl(app);
    if !ctl.open.swap(false, Ordering::SeqCst) {
        // Not on screen yet: the opening waiting for its page is called off.
        cancel_opening(app);
        return;
    }
    let Some(window) = app.get_webview_window(POPOVER) else {
        return;
    };
    *ctl.hidden_at.lock().expect("hidden lock") = Some(Instant::now());
    crate::tray::set_highlighted(app, false);
    let _ = window.emit_to(POPOVER, "popover-close", ());
    let generation = ctl.generation.fetch_add(1, Ordering::SeqCst) + 1;
    later(app, CLOSE_ANIMATION, generation, move |app| {
        if let Some(window) = app.get_webview_window(POPOVER) {
            let _ = window.hide();
        }
        free_later(app, generation, FREE_AFTER.saturating_sub(CLOSE_ANIMATION));
    });
}

/// A click outside the popover takes the focus from it: it closes, like a native popover.
pub fn popover_lost_focus(app: &AppHandle) {
    hide_popover(app);
}

/// Benchmark of the cold opening (`CLAUDE_SWITCHER_POPOVER_BENCH=<file.json>` with `--demo list`): the webview is
/// freed and the popover opened `runs` times; the traces go to `file` and the app quits. The CI bounds the delays.
pub fn bench_cold_openings(app: AppHandle, file: std::path::PathBuf, runs: usize) {
    // Rest between the freeing of the webview and the next opening (`CLAUDE_SWITCHER_POPOVER_BENCH_GAP`, seconds):
    // a minute or more is the case of a click after a rest (no WebKit process kept warm).
    let gap = std::env::var("CLAUDE_SWITCHER_POPOVER_BENCH_GAP")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .map_or(Duration::from_millis(1500), Duration::from_secs_f64);
    // The pointer enters the icon this long before the click (`CLAUDE_SWITCHER_POPOVER_BENCH_HOVER`, milliseconds);
    // none: the keyboard shortcut, or a click with no hover before it.
    let hover = std::env::var("CLAUDE_SWITCHER_POPOVER_BENCH_HOVER")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis);
    std::thread::spawn(move || {
        let mut traces = Vec::new();
        std::thread::sleep(Duration::from_secs(3));
        for _ in 0..runs {
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                if let Some(w) = handle.get_webview_window(POPOVER) {
                    let _ = w.destroy();
                }
                let ctl = popover_ctl(&handle);
                ctl.ready.store(false, Ordering::SeqCst);
                ctl.open.store(false, Ordering::SeqCst);
                ctl.want.store(false, Ordering::SeqCst);
                ctl.generation.fetch_add(1, Ordering::SeqCst);
                if let Ok(mut last) = ctl.last.lock() {
                    *last = None;
                }
                *ctl.trace.lock().expect("trace lock") = None;
            });
            std::thread::sleep(gap);
            if let Some(hover) = hover {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || prewarm(&handle));
                std::thread::sleep(hover);
            }
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || show_popover(&handle));
            let deadline = Instant::now() + Duration::from_secs(20);
            let trace = loop {
                let done = popover_ctl(&app).last.lock().ok().and_then(|t| t.clone());
                if done.is_some() || Instant::now() > deadline {
                    break done;
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            traces.push(trace);
            std::thread::sleep(Duration::from_millis(1000));
        }
        let _ = std::fs::write(&file, serde_json::to_string_pretty(&traces).unwrap_or_default());
        app.exit(0);
    });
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

    const AREA: (f64, f64, f64, f64) = (0.0, 50.0, 3024.0, 1846.0);

    #[test]
    fn mac_beak_points_at_the_icon_centre() {
        // Icon 44 x 48 physical at x = 2400 on a 2x screen, menu bar at the top.
        let p = place(AREA, 2.0, Some((2400.0, 2.0, 44.0, 48.0)), 420.0, true);
        let card_left = f64::from(p.x) + MARGIN * 2.0;
        let beak_px = card_left + p.beak.unwrap() * 2.0;
        assert!((beak_px - 2422.0).abs() < 1.0, "beak at {beak_px}");
        assert!(p.down);
        // Card top 9 points under the icon.
        assert_eq!(f64::from(p.y) + MARGIN * 2.0, 2.0 + 48.0 + 18.0);
        assert_eq!((p.w, p.h), (832, 952));
    }

    #[test]
    fn beak_stays_off_the_card_corner_near_the_screen_edge() {
        let p = place(AREA, 2.0, Some((2990.0, 2.0, 30.0, 48.0)), 420.0, true);
        assert_eq!(p.beak, Some(CARD_W - BEAK_INSET));
        // The card stays 8 points inside the screen.
        assert_eq!(f64::from(p.x) + MARGIN * 2.0 + CARD_W * 2.0, 3024.0 - 16.0);
    }

    #[test]
    fn windows_taskbar_opens_upwards_without_beak_and_grows_with_the_list() {
        let area = (0.0, 0.0, 1920.0, 1032.0);
        let p = place(area, 1.0, Some((1700.0, 1040.0, 24.0, 40.0)), 498.0, false);
        assert_eq!(p.beak, None);
        assert!(!p.down);
        assert_eq!(p.h, (498.0 + 2.0 * MARGIN) as u32);
        // Card bottom 4 points above the work area's bottom (the taskbar).
        assert_eq!(f64::from(p.y) + MARGIN + 498.0, 1032.0 - 4.0);
    }

    #[test]
    fn query_values_are_encoded() {
        assert_eq!(encode("no-reply"), "no-reply");
        assert_eq!(encode("a b&c"), "a%20b%26c");
    }
}
