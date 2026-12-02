//! The permanent icon: menu bar (macOS) or notification area (Windows). Left click opens the popover under (or
//! above) it.

use tauri::image::Image;
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::AppHandle;

use crate::core::Snapshot;
use crate::icon;
use crate::model::tray_initials;
use crate::ui;

const TRAY_ID: &str = "main";
const NNBSP: char = '\u{202F}';

/// Glyph colours of the mockup (`--menubar-text`): on a light bar, on a dark bar.
const ON_LIGHT: [u8; 3] = [0x11, 0x11, 0x14];
const ON_DARK: [u8; 3] = [0xF2, 0xF2, 0xF4];

/// What the icon shows for a state: initials, usage, the full address.
pub struct Face {
    pub initials: String,
    pub percent: u32,
    pub email: Option<String>,
}

pub fn face(snap: &Snapshot) -> Face {
    let active = snap
        .active
        .as_deref()
        .and_then(|id| snap.accounts.iter().find(|a| a.id == id));
    match active {
        Some(a) => Face {
            initials: tray_initials(&snap.accounts, &a.id),
            percent: a.pct(),
            email: Some(a.email.clone()),
        },
        None => Face {
            initials: String::new(),
            percent: 0,
            email: None,
        },
    }
}

/// Usage text, with the narrow no-break space of the mockup: "100 %".
pub fn percent_text(percent: u32) -> String {
    format!("{percent}{NNBSP}%")
}

/// macOS: a template image (the system tints it for a light or dark bar), the usage drawn in it.
#[cfg(target_os = "macos")]
fn image_for(face: &Face, scale: f32) -> Image<'static> {
    let title = face.email.as_ref().map(|_| percent_text(face.percent));
    let art = icon::draw(&face.initials, face.percent, title.as_deref(), scale, [0, 0, 0]);
    Image::new_owned(art.rgba, art.width, art.height)
}

/// Windows: the taskbar is light or dark on its own setting (not the apps' one): draw in the matching colour.
#[cfg(not(target_os = "macos"))]
fn image_for(face: &Face, scale: f32) -> Image<'static> {
    let color = if taskbar_is_light() { ON_LIGHT } else { ON_DARK };
    let art = icon::draw(&face.initials, face.percent, None, scale, color);
    Image::new_owned(art.rgba, art.width, art.height)
}

#[cfg(windows)]
fn taskbar_is_light() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    winreg::RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
        .map(|v| v != 0)
        .unwrap_or(false)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn taskbar_is_light() -> bool {
    false
}

/// The colour the mockup uses for a theme, for the parity bench.
pub fn mockup_color(dark: bool) -> [u8; 3] {
    if dark {
        ON_DARK
    } else {
        ON_LIGHT
    }
}

fn scale_of(app: &AppHandle) -> f32 {
    app.primary_monitor()
        .ok()
        .flatten()
        .map(|m| m.scale_factor() as f32)
        .unwrap_or(2.0)
        .max(1.0)
}

pub fn create(app: &AppHandle) -> tauri::Result<TrayIcon> {
    let empty = Face {
        initials: String::new(),
        percent: 0,
        email: None,
    };
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(image_for(&empty, scale_of(app)))
        .icon_as_template(cfg!(target_os = "macos"))
        .tooltip("Comptes Claude")
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                rect,
                ..
            } => ui::toggle_popover(tray.app_handle(), Some(rect)),
            TrayIconEvent::Enter { .. } => ui::prewarm(tray.app_handle()),
            _ => {}
        })
        .build(app)
}

pub fn update(app: &AppHandle, snap: &Snapshot) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
    let face = face(snap);
    let _ = tray.set_icon(Some(image_for(&face, scale_of(app))));
    #[cfg(target_os = "macos")]
    let _ = tray.set_icon_as_template(true);
    let tip = match &face.email {
        Some(email) => format!("{email}  {}", percent_text(face.percent)),
        None => "Comptes Claude".to_owned(),
    };
    let _ = tray.set_tooltip(Some(tip));
}

/// macOS: the icon stays highlighted while the popover is open, as a status item with its menu or popover. The
/// status item un-highlights itself on the mouse-up of the click, before the click reaches the app, so this runs
/// after it. Windows has no such state.
pub fn set_highlighted(app: &AppHandle, on: bool) {
    #[cfg(target_os = "macos")]
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.with_inner_tray_icon(move |inner| {
            let Some(item) = inner.ns_status_item() else { return };
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                return;
            };
            if let Some(button) = item.button(mtm) {
                button.highlight(on);
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, on);
}

/// Position of the icon on screen, when the system gives it.
pub fn rect(app: &AppHandle) -> Option<tauri::Rect> {
    app.tray_by_id(TRAY_ID)?.rect().ok().flatten()
}
