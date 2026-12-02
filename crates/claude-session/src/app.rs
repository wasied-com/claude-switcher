//! System effects on the Claude Desktop app (close, kill, launch, process
//! list) behind the [`AppControl`] trait, so the engine is tested without the app.

use std::path::Path;

use crate::error::{Result, SessionError};
use crate::profile::Profile;

/// Everything the engine needs from the operating system about the app.
pub trait AppControl: Send + Sync {
    /// Pids of ALL processes of the Claude app (main, renderers, helpers).
    fn running_pids(&self) -> Result<Vec<u32>>;
    /// Asks the app to quit politely (Windows: WM_CLOSE to its windows; macOS: SIGTERM to the main process).
    fn request_close(&self) -> Result<()>;
    /// Kills every process of the app.
    fn force_kill(&self) -> Result<()>;
    /// Starts the app (does not wait for it).
    fn launch(&self) -> Result<()>;
}

/// Recognises the app processes by the path of their executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessMatcher {
    /// Lower-case fragments, `/` separators: any one found in the path matches.
    fragments: Vec<String>,
}

impl ProcessMatcher {
    /// MSIX install (`...\WindowsApps\Claude_<version>_...`) and the older
    /// per-user installer (`...\AnthropicClaude\...`).
    pub fn windows() -> ProcessMatcher {
        ProcessMatcher::from_fragments(&["/windowsapps/claude_", "/anthropicclaude/"])
    }

    /// `Claude.app`, helpers included (`Claude.app/Contents/Frameworks/...`).
    pub fn mac() -> ProcessMatcher {
        ProcessMatcher::from_fragments(&["/claude.app/contents/"])
    }

    pub fn from_fragments(fragments: &[&str]) -> ProcessMatcher {
        ProcessMatcher {
            fragments: fragments.iter().map(|s| s.to_ascii_lowercase()).collect(),
        }
    }

    /// True when `exe` is a process of the app.
    pub fn matches(&self, exe: &Path) -> bool {
        let norm = exe
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        self.fragments.iter().any(|f| norm.contains(f.as_str()))
    }
}

/// The real thing: process list through `sysinfo`, close/launch per OS.
pub struct SystemApp {
    profile: Profile,
}

impl SystemApp {
    pub fn new(profile: Profile) -> SystemApp {
        SystemApp { profile }
    }

    /// (pid, parent pid) of every app process.
    fn scan(&self) -> Result<Vec<(u32, Option<u32>)>> {
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
        let mut sys = System::new().map_err(|e| SessionError::System(e.to_string()))?;
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
        );
        let me = std::process::id();
        Ok(sys
            .processes()
            .iter()
            .filter(|(pid, _)| pid.as_u32() != me)
            .filter(|(_, p)| p.exe().is_some_and(|e| self.profile.matcher.matches(e)))
            .map(|(pid, p)| (pid.as_u32(), p.parent().map(|pp| pp.as_u32())))
            .collect())
    }
}

impl AppControl for SystemApp {
    fn running_pids(&self) -> Result<Vec<u32>> {
        Ok(self.scan()?.into_iter().map(|(p, _)| p).collect())
    }

    fn request_close(&self) -> Result<()> {
        let procs = self.scan()?;
        let pids: Vec<u32> = procs.iter().map(|(p, _)| *p).collect();
        #[cfg(windows)]
        {
            sys_windows::post_close(&pids);
            Ok(())
        }
        #[cfg(not(windows))]
        {
            // Only the roots (a process whose parent is not an app process):
            // the helpers follow their main process.
            use sysinfo::{Pid, ProcessesToUpdate, Signal, System};
            let mut sys = System::new().map_err(|e| SessionError::System(e.to_string()))?;
            sys.refresh_processes(ProcessesToUpdate::All, true);
            for (pid, parent) in &procs {
                if parent.is_some_and(|pp| pids.contains(&pp)) {
                    continue;
                }
                if let Some(p) = sys.process(Pid::from_u32(*pid)) {
                    let _ = p.kill_with(Signal::Term);
                }
            }
            Ok(())
        }
    }

    fn force_kill(&self) -> Result<()> {
        use sysinfo::{Pid, ProcessesToUpdate, System};
        let pids: Vec<Pid> = self
            .scan()?
            .into_iter()
            .map(|(p, _)| Pid::from_u32(p))
            .collect();
        let mut sys = System::new().map_err(|e| SessionError::System(e.to_string()))?;
        sys.refresh_processes(ProcessesToUpdate::Some(&pids), true);
        for pid in pids {
            if let Some(p) = sys.process(pid) {
                p.kill();
            }
        }
        Ok(())
    }

    fn launch(&self) -> Result<()> {
        #[cfg(windows)]
        {
            sys_windows::launch(self.profile.aumid.as_deref())
        }
        #[cfg(target_os = "macos")]
        {
            let st = std::process::Command::new("open")
                .args(["-b", "com.anthropic.claudefordesktop"])
                .status()
                .map_err(|e| SessionError::System(format!("open: {e}")))?;
            if st.success() {
                Ok(())
            } else {
                Err(SessionError::System(format!("open exited with {st}")))
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            Err(SessionError::UnsupportedPlatform)
        }
    }
}

#[cfg(windows)]
mod sys_windows {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
    };

    use crate::error::{Result, SessionError};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    /// Fallback when `Get-StartApps` cannot be read: MSIX family of the app.
    const DEFAULT_AUMID: &str = "Claude_pzs8sxrjxfjjc!Claude";

    struct Ctx<'a> {
        pids: &'a [u32],
    }

    unsafe extern "system" fn each_window(hwnd: HWND, lparam: LPARAM) -> i32 {
        // SAFETY: `lparam` is the address of the `Ctx` that `post_close` keeps
        // alive for the whole `EnumWindows` call.
        let ctx = unsafe { &*(lparam as *const Ctx) };
        let mut pid: u32 = 0;
        // SAFETY: `hwnd` comes from EnumWindows, `pid` is a valid out pointer.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if ctx.pids.contains(&pid) {
            // SAFETY: plain message post, no pointer argument.
            unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
        }
        1
    }

    /// Posts WM_CLOSE to every top-level window owned by one of `pids`.
    pub fn post_close(pids: &[u32]) {
        let ctx = Ctx { pids };
        // SAFETY: the callback only reads `ctx`, which outlives the call.
        unsafe { EnumWindows(Some(each_window), &ctx as *const Ctx as LPARAM) };
    }

    fn lookup_aumid() -> Option<String> {
        let out = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-StartApps | Where-Object { $_.Name -eq 'Claude' } | Select-Object -First 1 -ExpandProperty AppID)",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if id.is_empty() { None } else { Some(id) }
    }

    pub fn launch(aumid: Option<&str>) -> Result<()> {
        let id = aumid
            .map(str::to_string)
            .or_else(lookup_aumid)
            .unwrap_or_else(|| DEFAULT_AUMID.to_string());
        // explorer.exe returns a non-zero code even when the app starts: the
        // engine checks the processes afterwards instead.
        Command::new("explorer.exe")
            .arg(format!("shell:AppsFolder\\{id}"))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| ())
            .map_err(|e| SessionError::System(format!("explorer.exe: {e}")))
    }
}
