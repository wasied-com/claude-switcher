//! Bounded history of the popover (`popover-traces.jsonl` in the data folder): one JSON object per line, for each
//! opening (shown, with its steps from the click), each opening called off (with its cause), each closing (with its
//! cause) and each change of the hidden webview (parked, freed, process failed). It tells, on a real computer, why a
//! click did not open the popover or why an opening was slow.
//!
//! Cost: nothing on the way of a click. Lines go through a channel to one background thread, which appends them; the
//! file keeps at least the last `KEEP` lines and is trimmed back to them once it holds `KEEP + SLACK` (one rewrite of
//! about 100 KB every 50 entries, at the pace of the person's clicks).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};

use tauri::{AppHandle, Manager};

pub const FILE: &str = "popover-traces.jsonl";
const KEEP: usize = 200;
const SLACK: usize = 50;

static WRITER: OnceLock<Mutex<Sender<String>>> = OnceLock::new();

/// Adds one entry (a JSON object) to the history, with the wall clock (`at`, UTC) and the app version.
pub fn record(app: &AppHandle, mut entry: serde_json::Value) {
    let Ok(dir) = app.path().app_data_dir() else { return };
    if let Some(obj) = entry.as_object_mut() {
        let now = epoch_ms();
        obj.insert("at".into(), iso_utc(now).into());
        obj.insert("version".into(), app.package_info().version.to_string().into());
    }
    let Ok(line) = serde_json::to_string(&entry) else {
        return;
    };
    let writer = WRITER.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || run(&dir, rx));
        Mutex::new(tx)
    });
    if let Ok(tx) = writer.lock() {
        let _ = tx.send(line);
    }
}

fn epoch_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

/// The writer: appends each line, trims the file when it has grown `SLACK` lines past `KEEP`.
fn run(dir: &Path, rx: Receiver<String>) {
    let path = dir.join(FILE);
    let mut count: Option<usize> = None;
    for line in rx {
        let _ = fs::create_dir_all(dir);
        let before = *count.get_or_insert_with(|| fs::read_to_string(&path).map_or(0, |t| t.lines().count()));
        let appended = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut f| writeln!(f, "{line}"));
        if appended.is_err() {
            continue;
        }
        let after = before + 1;
        count = Some(if after >= KEEP + SLACK {
            trim(&path).unwrap_or(after)
        } else {
            after
        });
    }
}

fn trim(path: &Path) -> io::Result<usize> {
    let text = fs::read_to_string(path)?;
    let kept = keep_last(&text, KEEP);
    let tmp = path.with_extension("jsonl.tmp");
    fs::write(&tmp, &kept)?;
    fs::rename(&tmp, path)?;
    Ok(kept.lines().count())
}

/// The last `n` non-empty lines of `text`, each ended by a newline.
pub fn keep_last(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].iter().map(|l| format!("{l}\n")).collect()
}

/// `2026-12-03T17:12:44.112Z` for a wall clock in milliseconds since the Unix epoch.
pub fn iso_utc(epoch_ms: f64) -> String {
    let ms = epoch_ms.max(0.0) as u64;
    let (secs, milli) = (ms / 1000, ms % 1000);
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Civil date from a day count (H. Hinnant's algorithm), for days since 1970-01-01.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{milli:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_timestamps() {
        assert_eq!(iso_utc(0.0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_utc(1_796_317_964_112.345), "2026-12-03T17:12:44.112Z");
        // A leap day.
        assert_eq!(iso_utc(951_782_400_000.0), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn keeps_the_last_lines() {
        assert_eq!(keep_last("a\nb\n\nc\n", 2), "b\nc\n");
        assert_eq!(keep_last("a\n", 5), "a\n");
        assert_eq!(keep_last("", 5), "");
    }

    #[test]
    fn the_file_stays_bounded_and_keeps_the_newest_lines() {
        let dir = std::env::temp_dir().join(format!("claude-switcher-history-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (tx, rx) = channel();
        for i in 1..=(KEEP + SLACK + 9) {
            tx.send(format!("{{\"n\":{i}}}")).unwrap();
        }
        drop(tx);
        run(&dir, rx);
        let text = fs::read_to_string(dir.join(FILE)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines.len() >= KEEP && lines.len() < KEEP + SLACK,
            "{} lines",
            lines.len()
        );
        assert_eq!(
            lines.last().copied(),
            Some(format!("{{\"n\":{}}}", KEEP + SLACK + 9).as_str())
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
