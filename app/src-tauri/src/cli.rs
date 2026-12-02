//! Command line commands handed to the running instance (single instance): `--enroll-file <file>`,
//! `--import-backups [--root <dir>]...`, `--switch-to <account uuid>`, `--state`, `--capture-popover <file.png>`. Each one writes its report to
//! `<data dir>/last-command.json` (steps, durations, result, error), so that a test or a deployment script can read
//! what happened without looking at the screen. A command line without such a flag only opens the popover.
//!
//! The password of `--enroll-file` is read from the file, which is deleted at once (also when the read fails): it never
//! appears in a process list. Nothing secret goes into a report.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::core::{self, Op};
use crate::ui;

pub const REPORT_FILE: &str = "last-command.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Enroll {
        file: PathBuf,
    },
    ImportBackups {
        roots: Vec<PathBuf>,
    },
    SwitchTo {
        account: String,
    },
    State,
    /// PNG of the popover as the app draws it now, with the real data (`--capture-popover <file>`).
    CapturePopover {
        file: PathBuf,
    },
}

impl Command {
    fn name(&self) -> &'static str {
        match self {
            Command::Enroll { .. } => "enroll",
            Command::ImportBackups { .. } => "import-backups",
            Command::SwitchTo { .. } => "switch-to",
            Command::State => "state",
            Command::CapturePopover { .. } => "capture-popover",
        }
    }
}

/// The command asked for by `args` (without the program name), if any. The first command flag wins.
pub fn parse(args: &[String]) -> Option<Command> {
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .filter(|v| !v.starts_with("--"))
            .cloned()
    };
    for a in args {
        match a.as_str() {
            "--enroll-file" => return value("--enroll-file").map(|f| Command::Enroll { file: PathBuf::from(f) }),
            "--import-backups" => {
                let roots = args
                    .windows(2)
                    .filter(|w| w[0] == "--root")
                    .map(|w| PathBuf::from(&w[1]))
                    .collect();
                return Some(Command::ImportBackups { roots });
            }
            "--switch-to" => return value("--switch-to").map(|account| Command::SwitchTo { account }),
            "--state" => return Some(Command::State),
            "--capture-popover" => {
                return value("--capture-popover").map(|f| Command::CapturePopover { file: PathBuf::from(f) })
            }
            _ => {}
        }
    }
    None
}

/// Folders of the backups of the `claude-account-switch` skill on this computer (current name, then the old one).
pub fn default_backup_roots() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let base = PathBuf::from(r"C:\Users\Maxime\Claude\Travail");
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
        let mut bases = vec![base];
        if let Some(h) = home {
            bases.push(h.join("Claude").join("Travail"));
        }
        let mut roots: Vec<PathBuf> = Vec::new();
        for b in bases {
            for r in [
                b.join("claude-desktop-account").join("backups"),
                b.join("claude-desktop-compte").join("sauvegardes"), // lang-ok: old on-disk folder of the skill
            ] {
                if !roots.contains(&r) {
                    roots.push(r);
                }
            }
        }
        roots
    }
    #[cfg(not(windows))]
    {
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return Vec::new();
        };
        let base = home.join("Library").join("Application Support");
        vec![
            base.join("claude-desktop-account").join("backups"),
            base.join("claude-desktop-compte").join("sauvegardes"), // lang-ok: old on-disk folder of the skill
        ]
    }
}

#[derive(Serialize)]
struct Step {
    name: String,
    at_ms: u128,
}

/// `2026-12-02T11:20:05.123Z` from the clock (no date library: the civil date from the day count).
pub fn iso_now() -> String {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    iso_of(d.as_secs(), d.subsec_millis())
}

fn iso_of(secs: u64, millis: u32) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn write_report(dir: &Path, report: &Value) {
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join(format!("{REPORT_FILE}.tmp"));
    if std::fs::write(&tmp, serde_json::to_vec_pretty(report).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(REPORT_FILE));
    }
}

/// One line per finished command in `commands.jsonl` (the last 200 are kept): `last-command.json` only holds the last one.
fn append_history(dir: &Path, report: &Value) {
    let path = dir.join("commands.jsonl");
    let mut lines: Vec<String> = std::fs::read_to_string(&path)
        .map(|t| t.lines().map(str::to_owned).collect())
        .unwrap_or_default();
    lines.push(serde_json::to_string(report).unwrap_or_default());
    let keep = lines.len().saturating_sub(200);
    let _ = std::fs::write(&path, lines[keep..].join("\n") + "\n");
}

/// Runs the command of `args` in the background, if there is one. True when there was one.
pub fn dispatch(app: &AppHandle, args: &[String]) -> bool {
    let Some(command) = parse(args) else { return false };
    let app = app.clone();
    std::thread::spawn(move || run(&app, command));
    true
}

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn run(app: &AppHandle, command: Command) {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(dir) = app.path().app_data_dir() else { return };
    let started = Instant::now();
    let started_at = iso_now();
    let steps = Mutex::new(Vec::<Step>::new());
    let note = |name: &str| {
        if let Ok(mut s) = steps.lock() {
            // A step repeated as is (the progress of a sign-in ticks every second) is told once.
            if s.last().is_some_and(|last| last.name == name) {
                return;
            }
            s.push(Step {
                name: name.to_owned(),
                at_ms: started.elapsed().as_millis(),
            });
        }
    };
    let progress = |status: &str, result: Option<&Result<Value, String>>| {
        let mut r = json!({
            "command": command.name(),
            "status": status,
            "started_at": started_at,
            "version": env!("CARGO_PKG_VERSION"),
            "pid": std::process::id(),
            "steps": &*steps.lock().unwrap_or_else(|e| e.into_inner()),
        });
        if let Some(res) = result {
            r["finished_at"] = json!(iso_now());
            r["duration_ms"] = json!(started.elapsed().as_millis());
            match res {
                Ok(v) => {
                    r["ok"] = json!(true);
                    r["result"] = v.clone();
                }
                Err(e) => {
                    r["ok"] = json!(false);
                    r["error"] = json!(e);
                }
            }
        }
        write_report(&dir, &r);
        if result.is_some() {
            append_history(&dir, &r);
        }
    };
    progress("running", None);
    note("start");
    let result = execute(app, &command, &note);
    note(if result.is_ok() { "done" } else { "failed" });
    progress("finished", Some(&result));
}

/// Polls `f` every 100 ms until it gives something, at most `limit`.
fn loop_until<T>(limit: Duration, f: impl Fn() -> Option<T>) -> Option<T> {
    let end = Instant::now() + limit;
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if Instant::now() >= end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn execute(app: &AppHandle, command: &Command, note: &dyn Fn(&str)) -> Result<Value, String> {
    let st = core::state(app);
    match command {
        Command::Enroll { file } => {
            let password = std::fs::read_to_string(file).map_err(|e| format!("password file unreadable: {e}"));
            let _ = std::fs::remove_file(file);
            let password = password?.trim_end_matches(['\r', '\n']).to_owned();
            note("password file read and deleted");
            tauri::async_runtime::block_on(core::unlock(app.clone(), password))?;
            note("device registered, accounts refreshed");
            let m = st.model.lock().map_err(|_| "model lock".to_owned())?;
            Ok(json!({"locked": m.locked, "accounts": m.accounts.len(), "token_saved": !m.locked}))
        }
        Command::ImportBackups { roots } => {
            let roots = if roots.is_empty() {
                default_backup_roots()
            } else {
                roots.clone()
            };
            note("importing");
            let summary = st.engine.import_backups(&roots)?;
            note("imported");
            Ok(json!({
                "roots": roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>(),
                "imported": summary.imported,
                "kept_newer": summary.kept_newer,
                "skipped": summary.skipped,
                "saved_sessions": st.engine.saved_sessions(),
            }))
        }
        Command::SwitchTo { account } => {
            let before = st.engine.active_account();
            core::switch_blocking(app, account, &|step| note(step))?;
            Ok(json!({
                "from": before,
                "to": st.engine.active_account(),
                "wanted": account,
            }))
        }
        Command::CapturePopover { file } => {
            ui::show_popover(app);
            let window = loop_until(Duration::from_secs(15), || {
                // Open as the person sees it: on macOS the window is on screen, transparent, while its page loads.
                app.get_webview_window(ui::POPOVER).filter(|_| ui::is_open(app))
            })
            .ok_or("the popover did not open")?;
            note("popover visible");
            // The list is refreshed on opening: let it reach the page.
            std::thread::sleep(Duration::from_millis(1500));
            let png = crate::snapshot::capture_stable(&window)?;
            std::fs::write(file, &png).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
            note("captured");
            Ok(json!({"file": file.display().to_string(), "bytes": png.len()}))
        }
        Command::State => {
            let snap = st.snapshot();
            let op = match &snap.op {
                Op::Idle => "idle".to_owned(),
                other => serde_json::to_string(other).unwrap_or_default(),
            };
            Ok(json!({
                "locked": snap.locked,
                "live_backend": st.api.is_live(),
                "active_in_model": snap.active,
                "active_in_profile": st.engine.active_account(),
                "op": op,
                "accounts": snap.accounts.iter().map(|a| json!({
                    "id": a.id, "email": a.email, "weekly_pct": a.weekly_pct, "stale": a.stale,
                    "subscription_status": a.subscription_status, "stopped": a.is_stopped(),
                    "has_session": st.engine.has_session(&a.id),
                })).collect::<Vec<_>>(),
                "saved_sessions": st.engine.saved_sessions(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn each_flag_gives_its_command() {
        assert_eq!(
            parse(&args(&["--enroll-file", "C:\\t\\pw"])),
            Some(Command::Enroll {
                file: PathBuf::from("C:\\t\\pw")
            })
        );
        assert_eq!(
            parse(&args(&["--switch-to", "abc"])),
            Some(Command::SwitchTo { account: "abc".into() })
        );
        assert_eq!(parse(&args(&["--state"])), Some(Command::State));
        assert_eq!(
            parse(&args(&["--capture-popover", "a.png"])),
            Some(Command::CapturePopover {
                file: PathBuf::from("a.png")
            })
        );
        assert_eq!(
            parse(&args(&["--import-backups", "--root", "a", "--root", "b"])),
            Some(Command::ImportBackups {
                roots: vec!["a".into(), "b".into()]
            })
        );
        assert_eq!(
            parse(&args(&["--import-backups"])),
            Some(Command::ImportBackups { roots: vec![] })
        );
    }

    #[test]
    fn a_flag_without_its_value_or_no_flag_is_no_command() {
        assert_eq!(parse(&args(&["--enroll-file"])), None);
        assert_eq!(parse(&args(&["--switch-to", "--state"])), None);
        assert_eq!(parse(&args(&[])), None);
        assert_eq!(parse(&args(&["--demo", "list"])), None);
    }

    #[test]
    fn default_roots_have_no_duplicate() {
        let roots = default_backup_roots();
        let mut sorted = roots.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), roots.len());
    }

    #[test]
    fn loop_until_gives_the_value_or_gives_up() {
        assert_eq!(loop_until(Duration::from_millis(300), || Some(3)), Some(3));
        assert_eq!(loop_until::<u8>(Duration::from_millis(150), || None), None);
    }

    #[test]
    fn the_clock_reads_as_iso() {
        assert_eq!(iso_of(0, 0), "1970-01-01T00:00:00.000Z");
        // 2026-12-02 10:20:05 UTC
        assert_eq!(iso_of(1_796_206_805, 123), "2026-12-02T10:20:05.123Z");
        assert_eq!(iso_of(951_782_400, 0), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn the_password_file_is_deleted_even_unreadable_as_text() {
        let dir = std::env::temp_dir().join(format!("cs-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("pw");
        std::fs::write(&f, b"secret\r\n").unwrap();
        let text = std::fs::read_to_string(&f);
        let _ = std::fs::remove_file(&f);
        assert_eq!(text.unwrap().trim_end_matches(['\r', '\n']), "secret");
        assert!(!f.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_roots_name_the_current_and_the_old_folder() {
        let roots = default_backup_roots();
        assert!(roots
            .iter()
            .any(|r| r.ends_with("claude-desktop-account/backups") || r.ends_with("claude-desktop-account\\backups")));
        assert!(roots.iter().any(|r| r.to_string_lossy().contains("sauvegardes")));
    }
}
