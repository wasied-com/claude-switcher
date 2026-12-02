//! Runs a helper program (the Windows PowerShell script) with a deadline and reads its verdict: the LAST line of
//! its output is `RESULT <word>` (`RESULT SENT`, `RESULT TYPED`) or `RESULT FAIL <why>`. Whatever else the helper
//! prints is diagnostics: it is never copied into an error, so nothing the helper echoed can leave this module.

#![cfg_attr(not(windows), allow(dead_code))]

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use claude_session::UiError;

/// Runs `cmd` (stdout piped, stderr dropped), gives it `stdin` (then closes it) and waits at most `timeout`: a helper
/// that is still running then is killed. Returns what it printed.
pub fn run_helper(cmd: &mut Command, stdin: Option<&str>, timeout: Duration) -> Result<String, UiError> {
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd
        .spawn()
        .map_err(|e| UiError::Failed(format!("helper did not start: {}", e.kind())))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        // The helper reads one line: a write error means it already exited, its verdict is read below.
        let _ = pipe.write_all(text.as_bytes());
        let _ = pipe.write_all(b"\n");
    }
    let mut out = child.stdout.take().expect("stdout is piped");
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = out.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(UiError::Failed("helper timed out".into()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(UiError::Failed(format!("helper lost: {}", e.kind()))),
        }
    }
    reader.join().map_err(|_| UiError::Failed("helper output lost".into()))
}

/// The verdict of a helper: the word after `RESULT` of its last such line (`SENT`, `TYPED`), or the error of a
/// `RESULT FAIL <why>`. Without a `RESULT` line the helper crashed.
pub fn parse_result(stdout: &str) -> Result<String, UiError> {
    let Some(line) = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.starts_with("RESULT ") || *l == "RESULT")
    else {
        return Err(UiError::Failed("helper gave no result".into()));
    };
    let rest = line.trim_start_matches("RESULT").trim();
    match rest.strip_prefix("FAIL") {
        None if !rest.is_empty() => Ok(rest.to_owned()),
        None => Err(UiError::Failed("helper gave an empty result".into())),
        Some(why) => {
            let why = why.trim();
            let lower = why.to_ascii_lowercase();
            Err(if lower.contains("access") || lower.contains("denied") {
                UiError::AccessDenied(why.to_owned())
            } else if lower.contains("captcha") || lower.contains("not seen") || lower.contains("not found") {
                UiError::NotFound(why.to_owned())
            } else {
                UiError::Failed(why.to_owned())
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_result_line_is_the_verdict() {
        let out = "10:00:01 looking\n10:00:02 found the field\nRESULT SENT\n";
        assert_eq!(parse_result(out), Ok("SENT".to_owned()));
        assert_eq!(parse_result("RESULT SENT\nRESULT TYPED"), Ok("TYPED".to_owned()));
        assert_eq!(parse_result("RESULT TYPED\r\n"), Ok("TYPED".to_owned()));
    }

    #[test]
    fn failures_are_sorted_by_what_the_user_can_do() {
        assert!(matches!(parse_result("RESULT FAIL captcha"), Err(UiError::NotFound(_))));
        assert!(matches!(
            parse_result("x\nRESULT FAIL sign-in screen not seen"),
            Err(UiError::NotFound(_))
        ));
        assert!(matches!(
            parse_result("RESULT FAIL access denied"),
            Err(UiError::AccessDenied(_))
        ));
        assert!(matches!(
            parse_result("RESULT FAIL error: boom"),
            Err(UiError::Failed(m)) if m == "error: boom"
        ));
    }

    #[test]
    fn no_result_line_is_a_crash_and_the_output_is_not_echoed() {
        let e = parse_result("Traceback ... secret-looking-text 123456").unwrap_err();
        assert!(matches!(&e, UiError::Failed(m) if !m.contains("123456")));
        assert!(parse_result("").is_err());
        assert!(parse_result("RESULT").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_helper_is_run_fed_and_read() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "read c; echo diag; echo \"RESULT GOT-$c\""]);
        let out = run_helper(&mut cmd, Some("abc"), Duration::from_secs(10)).unwrap();
        assert_eq!(parse_result(&out), Ok("GOT-abc".to_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn a_stuck_helper_is_killed_at_the_deadline() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exec sleep 30"]);
        let t = Instant::now();
        let e = run_helper(&mut cmd, None, Duration::from_millis(300)).unwrap_err();
        assert!(matches!(e, UiError::Failed(m) if m.contains("timed out")));
        assert!(t.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_missing_program_is_reported_without_a_path() {
        let mut cmd = Command::new("definitely-not-a-program-xyz");
        let e = run_helper(&mut cmd, None, Duration::from_secs(1)).unwrap_err();
        assert!(matches!(e, UiError::Failed(_)));
    }
}
