//! The OS-specific half of the automatic first sign-in: typing the address and the code into the sign-in screen of
//! Claude Desktop (`claude_session::login::LoginUi`).
//!
//! - Windows: a PowerShell script (UI Automation), ported from the proven recipe of the `claude-account-switch` skill.
//! - macOS: the Accessibility API, in process (the permission is asked for this app, at its first use).
//! - `recipe`: the macOS sign-in recipe over an accessibility tree (tested with a fake screen on any OS).
//! - `script`: the shared way to run a helper script (timeout, one `RESULT` line, never any secret in the output).

pub mod recipe;
pub mod script;

#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(windows)]
pub mod windows;

use std::path::Path;
use std::sync::Arc;

use claude_session::login::LoginUi;

/// The driver of this OS (`data_dir`: private folder of the app, where helper scripts are written).
pub fn platform_ui(data_dir: &Path) -> Option<Arc<dyn LoginUi>> {
    #[cfg(windows)]
    {
        Some(Arc::new(windows::WindowsUi::new(data_dir)))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = data_dir;
        Some(Arc::new(mac::MacUi::new()))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = data_dir;
        None
    }
}
