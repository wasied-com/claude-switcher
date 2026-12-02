//! Windows driver of the sign-in screen: the PowerShell script `scripts/login-win.ps1` (UI Automation, embedded in
//! the executable). The script is written to `<data>/scripts/` (UTF-8 with a byte order mark, which Windows
//! PowerShell 5.1 needs to read accents) and run hidden; the sign-in code goes through its STDIN, never through the
//! command line.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use claude_session::{LoginUi, UiError};

use super::script::{parse_result, run_helper};

const SCRIPT: &str = include_str!("../../scripts/login-win.ps1");
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Longer than the script's own budget (100 s / 50 s): the script ends itself first and says why.
const EMAIL_TIMEOUT: Duration = Duration::from_secs(120);
const CODE_TIMEOUT: Duration = Duration::from_secs(60);

pub struct WindowsUi {
    script: PathBuf,
}

impl WindowsUi {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            script: data_dir.join("scripts").join("login-win.ps1"),
        }
    }

    /// Writes the embedded script when the file is missing or differs (an update of the app replaces it).
    fn install(&self) -> Result<(), UiError> {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(SCRIPT.as_bytes());
        if std::fs::read(&self.script).is_ok_and(|b| b == bytes) {
            return Ok(());
        }
        if let Some(dir) = self.script.parent() {
            std::fs::create_dir_all(dir).map_err(|e| UiError::Failed(format!("script folder: {}", e.kind())))?;
        }
        std::fs::write(&self.script, bytes).map_err(|e| UiError::Failed(format!("script write: {}", e.kind())))
    }

    fn run(&self, args: &[&str], stdin: Option<&str>, timeout: Duration) -> Result<String, UiError> {
        self.install()?;
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&self.script)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW);
        parse_result(&run_helper(&mut cmd, stdin, timeout)?)
    }
}

impl LoginUi for WindowsUi {
    fn submit_email(&self, email: &str) -> Result<(), UiError> {
        self.run(&["-Phase", "email", "-Email", email], None, EMAIL_TIMEOUT)
            .map(|_| ())
    }

    fn submit_code(&self, code: &str) -> Result<(), UiError> {
        self.run(&["-Phase", "code"], Some(code), CODE_TIMEOUT).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_script_is_installed_once_with_a_byte_order_mark() {
        let dir = std::env::temp_dir().join(format!("switcher-ps-{}", std::process::id()));
        let ui = WindowsUi::new(&dir);
        ui.install().unwrap();
        let bytes = std::fs::read(dir.join("scripts").join("login-win.ps1")).unwrap();
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
        assert_eq!(&bytes[3..], SCRIPT.as_bytes());
        ui.install().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
