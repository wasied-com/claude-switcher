use std::path::Path;
use std::sync::Arc;

use claude_session::{
    AesGcmSealer, ImportOutcome, MemoryKeyStore, Sealer, SessionError, Snapshot, Vault,
};
use tempfile::TempDir;

mod common;
use common::*;

#[test]
fn save_current_has_list_load_roundtrip() {
    let env = Env::new(Layout::Windows);
    env.put_session(UUID_A, "A", true, true);
    assert!(!env.vault().has(uuid(UUID_A)));
    let info = env.vault().save_current().unwrap();
    assert_eq!(info.account, uuid(UUID_A));
    assert!(env.vault().has(uuid(UUID_A)));
    let list = env.vault().list().unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].readable && list[0].saved_at.is_some_and(|t| t > 1_700_000_000));
    let snap = env.vault().load(uuid(UUID_A)).unwrap();
    assert_eq!(snap.cookies, cookie_bytes("A"));
    assert_eq!(
        snap.cookies_journal.as_deref(),
        Some(b"JOURNAL-A".as_slice())
    );
    assert!(snap.keys.has_tokens());
}

#[test]
fn save_current_is_refused_while_the_app_runs_and_without_a_session() {
    let env = Env::new(Layout::Mac);
    env.put_session(UUID_A, "A", false, false);
    env.app.set_running(true);
    assert!(matches!(
        env.vault().save_current(),
        Err(SessionError::AppRunning)
    ));
    env.app.set_running(false);
    std::fs::write(&env.profile.config, r#"{"locale":"fr"}"#).unwrap();
    assert!(matches!(
        env.vault().save_current(),
        Err(SessionError::NoSession)
    ));
}

#[test]
fn nothing_is_written_in_clear_in_the_vault_folder() {
    let env = Env::new(Layout::Windows);
    env.put_session(UUID_A, "A", true, true);
    env.vault().save_current().unwrap();
    env.put_session(UUID_B, "B", false, false);
    env.vault().save_current().unwrap();

    let files = read_all_files(env.vault().dir());
    assert_eq!(files.len(), 2, "exactly one file per account, no leftovers");
    let needles: Vec<Vec<u8>> = [
        UUID_A.to_string(),
        UUID_B.to_string(),
        "lastKnownAccountUuid".into(),
        "oauth:tokenCache".into(),
        "oauth:tokenCacheV2".into(),
        token_v2("A"),
        token_v1("A"),
        token_v2("B"),
        "SQLite format 3".into(),
        "COOKIES-A".into(),
        "sessionKey".into(),
        "JOURNAL-A".into(),
    ]
    .into_iter()
    .map(String::into_bytes)
    .collect();
    for (path, bytes) in &files {
        for n in &needles {
            assert!(
                !bytes.windows(n.len()).any(|w| w == n.as_slice()),
                "{} contains {:?} in clear",
                path.display(),
                String::from_utf8_lossy(n)
            );
        }
        // the uuid may appear in the FILE NAME (plan: <uuid>.bin) but never inside
    }
}

#[test]
fn a_copy_renamed_to_another_account_does_not_open_and_a_flipped_byte_is_detected() {
    let env = Env::new(Layout::Windows);
    env.put_session(UUID_A, "A", true, false);
    env.vault().save_current().unwrap();
    let a = env.vault().dir().join(format!("{UUID_A}.bin"));
    let b = env.vault().dir().join(format!("{UUID_B}.bin"));
    std::fs::copy(&a, &b).unwrap();
    assert!(
        env.vault().load(uuid(UUID_B)).is_err(),
        "AAD must bind the blob to its account"
    );

    let mut bytes = std::fs::read(&a).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    std::fs::write(&a, bytes).unwrap();
    assert!(matches!(
        env.vault().load(uuid(UUID_A)),
        Err(SessionError::CorruptSnapshot(_))
    ));
    let list = env.vault().list().unwrap();
    assert!(list.iter().all(|i| !i.readable));
}

#[test]
fn another_key_cannot_read_the_vault() {
    let env = Env::new(Layout::Windows);
    env.put_session(UUID_A, "A", true, false);
    env.vault().save_current().unwrap();
    let other = Vault::open_with(
        env.tmp.path().join("data"),
        env.profile.clone(),
        Box::new(AesGcmSealer::new(MemoryKeyStore::new())),
        Arc::new(NoApp),
    )
    .unwrap();
    // the other key store is empty: no key at all, then a different random key
    assert!(other.load(uuid(UUID_A)).is_err());
    let s = AesGcmSealer::new(MemoryKeyStore::new());
    let blob = s.seal(b"x", b"aad").unwrap();
    assert!(
        AesGcmSealer::new(MemoryKeyStore::new())
            .open(&blob, b"aad")
            .is_err()
    );
    assert_eq!(s.open(&blob, b"aad").unwrap(), b"x");
    assert!(s.open(&blob, b"other").is_err());
}

struct NoApp;
impl claude_session::AppControl for NoApp {
    fn running_pids(&self) -> Result<Vec<u32>, SessionError> {
        Ok(vec![])
    }
    fn request_close(&self) -> Result<(), SessionError> {
        Ok(())
    }
    fn force_kill(&self) -> Result<(), SessionError> {
        Ok(())
    }
    fn launch(&self) -> Result<(), SessionError> {
        Ok(())
    }
}

#[test]
fn snapshot_encoding_roundtrips_and_rejects_truncation() {
    let env = Env::new(Layout::Windows);
    let s = env.snapshot(UUID_A, "A", true, true, 1_764_000_000);
    let bytes = s.encode().unwrap();
    let back = Snapshot::decode(&bytes).unwrap();
    assert_eq!(back.account, s.account);
    assert_eq!(back.saved_at, 1_764_000_000);
    assert_eq!(back.cookies, s.cookies);
    assert_eq!(back.cookies_journal, s.cookies_journal);
    assert_eq!(back.keys, s.keys);
    assert!(Snapshot::decode(&bytes[..bytes.len() - 3]).is_err());
    assert!(Snapshot::decode(b"garbage").is_err());
}

// ---- import of the backups of the claude-account-switch skill --------------------------

/// Writes a backup folder as the skill scripts do.
fn write_backup(
    root: &Path,
    name: &str,
    layout: Layout,
    account: &str,
    tag: &str,
    manifest: Option<(&str, String)>,
) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = config_for(uuid(account), tag, layout == Layout::Windows);
    std::fs::write(
        dir.join("config.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();
    let cookie_dir = match layout {
        Layout::Windows => dir.join("Network"),
        Layout::Mac => dir.clone(),
    };
    std::fs::create_dir_all(&cookie_dir).unwrap();
    std::fs::write(cookie_dir.join("Cookies"), cookie_bytes(tag)).unwrap();
    std::fs::write(cookie_dir.join("Cookies-journal"), b"").unwrap();
    std::fs::write(dir.join("ant-device-registry.json"), "{}").unwrap();
    if let Some((file, content)) = manifest {
        std::fs::write(dir.join(file), content).unwrap();
    }
}

fn win_manifest(account: &str, at: &str) -> (&'static str, String) {
    // Windows PowerShell writes JSON with a UTF-8 BOM and ISO 8601 dates.
    (
        "manifest.json",
        format!(
            "\u{feff}{{\"profile\":\"C:\\\\x\",\"account\":\"{account}\",\"at\":\"{at}\",\"config\":\"h\",\"cookies\":\"h\"}}"
        ),
    )
}

#[test]
fn import_windows_layout_backup_with_bom_manifest() {
    let env = Env::new(Layout::Windows);
    let root = TempDir::new().unwrap();
    write_backup(
        root.path(),
        "20261114-155937-3a14d544",
        Layout::Windows,
        UUID_A,
        "A",
        Some(win_manifest(UUID_A, "2026-11-14T15:59:37.1234567+01:00")),
    );
    let out = env
        .vault()
        .import_backup_dir(root.path().join("20261114-155937-3a14d544"))
        .unwrap();
    // 2026-11-14T14:59:37Z
    assert_eq!(
        out,
        ImportOutcome::Imported {
            account: uuid(UUID_A),
            saved_at: 1_794_668_377
        }
    );
    let snap = env.vault().load(uuid(UUID_A)).unwrap();
    assert_eq!(snap.cookies, cookie_bytes("A"));
    assert!(
        snap.cookies_journal.is_none(),
        "an empty journal is no journal"
    );
    assert_eq!(snap.keys.uuid(), Some(uuid(UUID_A)));
}

#[test]
fn import_mac_layout_backup_with_epoch_manifest_and_legacy_manifest_name() {
    let env = Env::new(Layout::Mac);
    let root = TempDir::new().unwrap();
    write_backup(
        root.path(),
        "20261202-024200-bfd2673b",
        Layout::Mac,
        UUID_B,
        "B",
        Some((
            "manifeste.json",
            format!(
                "{{\"profil\":\"/p\",\"compte\":\"{UUID_B}\",\"quand\":\"1764639720\",\"config\":\"h\",\"cookies\":\"h\"}}"
            ),
        )),
    );
    let out = env
        .vault()
        .import_backup_dir(root.path().join("20261202-024200-bfd2673b"))
        .unwrap();
    assert_eq!(
        out,
        ImportOutcome::Imported {
            account: uuid(UUID_B),
            saved_at: 1_764_639_720
        }
    );
}

#[test]
fn import_without_manifest_falls_back_on_the_folder_name_date() {
    let env = Env::new(Layout::Windows);
    let root = TempDir::new().unwrap();
    write_backup(
        root.path(),
        "20261120-150204-bfd2673b",
        Layout::Windows,
        UUID_B,
        "B",
        None,
    );
    let out = env
        .vault()
        .import_backup_dir(root.path().join("20261120-150204-bfd2673b"))
        .unwrap();
    let ImportOutcome::Imported { saved_at, .. } = out else {
        panic!("{out:?}")
    };
    // 2026-11-20 15:02:04 local time: within a day of 2026-11-20 12:00 UTC whatever the zone
    let noon = 1_795_176_000u64;
    assert!(saved_at.abs_diff(noon) < 86_400, "{saved_at}");
}

#[test]
fn import_rejects_old_manifest_only_backups_and_account_mismatch() {
    let env = Env::new(Layout::Windows);
    let root = TempDir::new().unwrap();
    let old = root.path().join("20261022-120000-3a14d544");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("manifeste.json"), "{}").unwrap();
    assert!(matches!(
        env.vault().import_backup_dir(&old),
        Err(SessionError::InvalidBackup { .. })
    ));

    write_backup(
        root.path(),
        "20261130-000000-3a14d544",
        Layout::Windows,
        UUID_A,
        "A",
        Some(win_manifest(UUID_B, "2026-11-30T00:00:00+00:00")),
    );
    assert!(matches!(
        env.vault()
            .import_backup_dir(root.path().join("20261130-000000-3a14d544")),
        Err(SessionError::InvalidBackup { .. })
    ));
}

#[test]
fn import_root_takes_the_most_recent_per_account_across_both_folders() {
    let env = Env::new(Layout::Windows);
    let new_root = TempDir::new().unwrap();
    let legacy_root = TempDir::new().unwrap();
    write_backup(
        new_root.path(),
        "20261112-031333-bfd2673b",
        Layout::Windows,
        UUID_B,
        "B-old",
        Some(win_manifest(UUID_B, "2026-11-12T03:13:33+00:00")),
    );
    write_backup(
        new_root.path(),
        "20261130-015854-bfd2673b",
        Layout::Windows,
        UUID_B,
        "B-new",
        Some(win_manifest(UUID_B, "2026-11-30T01:58:54+00:00")),
    );
    write_backup(
        legacy_root.path(),
        "20261125-172503-3a14d544",
        Layout::Windows,
        UUID_A,
        "A-leg",
        Some(win_manifest(UUID_A, "2026-11-25T17:25:03+00:00")),
    );
    // pre-2026-11-09 folder: manifest only, skipped with a reason
    let ancient = legacy_root.path().join("20261022-000000-26632e2b");
    std::fs::create_dir_all(&ancient).unwrap();
    std::fs::write(ancient.join("manifeste.json"), "{}").unwrap();

    let report = env
        .vault()
        .import_backups_root(&[
            new_root.path().to_path_buf(),
            legacy_root.path().to_path_buf(),
        ])
        .unwrap();
    assert_eq!(report.outcomes.len(), 2);
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(
        env.vault().load(uuid(UUID_B)).unwrap().cookies,
        cookie_bytes("B-new")
    );
    assert_eq!(
        env.vault().load(uuid(UUID_A)).unwrap().cookies,
        cookie_bytes("A-leg")
    );
}

#[test]
fn import_never_replaces_a_newer_vault_copy() {
    let env = Env::new(Layout::Windows);
    env.vault()
        .store(&env.snapshot(UUID_A, "A-fresh", true, false, 2_000_000_000))
        .unwrap();
    let root = TempDir::new().unwrap();
    write_backup(
        root.path(),
        "20261114-155937-3a14d544",
        Layout::Windows,
        UUID_A,
        "A-stale",
        Some(win_manifest(UUID_A, "2026-11-14T15:59:37+00:00")),
    );
    let out = env
        .vault()
        .import_backup_dir(root.path().join("20261114-155937-3a14d544"))
        .unwrap();
    assert_eq!(
        out,
        ImportOutcome::KeptNewer {
            account: uuid(UUID_A)
        }
    );
    assert_eq!(
        env.vault().load(uuid(UUID_A)).unwrap().cookies,
        cookie_bytes("A-fresh")
    );
}

#[test]
fn a_session_without_tokens_but_with_the_session_cookie_is_saved_and_switched_to() {
    let env = Env::new(Layout::Windows);
    env.put_session(UUID_A, "A", false, false);
    // recent app versions sign in with the cookie and issue the tokens later: config holds the uuid only
    std::fs::write(&env.profile.config, format!(r#"{{"locale":"fr","lastKnownAccountUuid":"{UUID_A}"}}"#)).unwrap();
    let info = env.vault().save_current().expect("cookie session is a session");
    assert_eq!(info.account, uuid(UUID_A));
    // without the session cookie it is not a session
    std::fs::write(&env.profile.cookies, b"SQLite format 3\0NOTHING").unwrap();
    assert!(matches!(env.vault().save_current(), Err(SessionError::NoSession)));
}
