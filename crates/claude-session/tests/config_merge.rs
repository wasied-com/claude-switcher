use claude_session::AccountKeys;
use claude_session::config::{self, merge_account_keys};
use serde_json::json;
use tempfile::TempDir;

mod common;
use common::*;

fn keys_of(account: &str, tag: &str, v1: bool) -> AccountKeys {
    AccountKeys::from_config(&config_for(uuid(account), tag, v1))
}

#[test]
fn merge_replaces_only_the_three_keys_and_keeps_order_and_values() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("config.json");
    let original = config_for(uuid(UUID_A), "A", true);
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&original).unwrap() + "\n",
    )
    .unwrap();

    merge_account_keys(&path, &keys_of(UUID_B, "B", true)).unwrap();

    let after: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(after["lastKnownAccountUuid"], UUID_B);
    assert_eq!(after["oauth:tokenCacheV2"], token_v2("B"));
    assert_eq!(after["oauth:tokenCache"], token_v1("B"));
    // everything else identical, including the nested object and the unicode
    for k in [
        "locale",
        "userThemeMode",
        "dxt:allowlistCache:org-1",
        "windowBounds",
        "updaterLastCheck",
    ] {
        assert_eq!(after[k], original[k], "key {k} changed");
    }
    // same key order as before
    let before_keys: Vec<_> = original.as_object().unwrap().keys().cloned().collect();
    let after_keys: Vec<_> = after.as_object().unwrap().keys().cloned().collect();
    assert_eq!(before_keys, after_keys);
    // same look: 2-space indent and trailing newline, accents not escaped
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.ends_with("}\n"));
    assert!(text.contains("\n  \"locale\""));
    assert!(text.contains("caf\u{e9}"));
}

#[test]
fn merge_removes_a_token_key_the_snapshot_does_not_have() {
    // The current profile has the V1 cache, the target snapshot only V2: the stale V1 of
    // the other account must not survive (it would mix two identities).
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&config_for(uuid(UUID_A), "A", true)).unwrap(),
    )
    .unwrap();
    merge_account_keys(&path, &keys_of(UUID_B, "B", false)).unwrap();
    let after: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(after.get("oauth:tokenCache").is_none());
    assert_eq!(after["oauth:tokenCacheV2"], token_v2("B"));
    assert_eq!(after["locale"], "fr-FR");
}

#[test]
fn merge_keeps_tab_indentation_and_compact_files() {
    let dir = TempDir::new().unwrap();
    let tabbed = dir.path().join("tab.json");
    std::fs::write(
        &tabbed,
        "{\n\t\"a\": 1,\n\t\"lastKnownAccountUuid\": \"x\"\n}",
    )
    .unwrap();
    merge_account_keys(&tabbed, &keys_of(UUID_B, "B", false)).unwrap();
    let t = std::fs::read_to_string(&tabbed).unwrap();
    assert!(t.contains("\n\t\"a\": 1"), "{t}");
    assert!(!t.ends_with('\n'));

    let compact = dir.path().join("compact.json");
    std::fs::write(&compact, r#"{"a":1,"lastKnownAccountUuid":"x"}"#).unwrap();
    merge_account_keys(&compact, &keys_of(UUID_B, "B", false)).unwrap();
    let c = std::fs::read_to_string(&compact).unwrap();
    assert!(!c.contains('\n') && c.starts_with(r#"{"a":1,"#), "{c}");
}

#[test]
fn merge_tolerates_a_bom_and_refuses_garbage_without_touching_the_file() {
    let dir = TempDir::new().unwrap();
    let bom = dir.path().join("bom.json");
    std::fs::write(&bom, b"\xEF\xBB\xBF{\"a\": 1}").unwrap();
    merge_account_keys(&bom, &keys_of(UUID_B, "B", false)).unwrap();
    assert_eq!(
        config::parse(&std::fs::read(&bom).unwrap()).unwrap()["a"],
        1
    );

    let bad = dir.path().join("bad.json");
    std::fs::write(&bad, b"{ not json").unwrap();
    assert!(merge_account_keys(&bad, &keys_of(UUID_B, "B", false)).is_err());
    assert_eq!(std::fs::read(&bad).unwrap(), b"{ not json");
}

#[cfg(unix)]
#[test]
fn merge_is_atomic_a_reader_never_sees_a_partial_file() {
    // The write goes to a sibling file renamed over the destination: a handle opened
    // BEFORE the merge still reads the complete old content, and no temp file is left.
    use std::io::Read;
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("config.json");
    let old = serde_json::to_string_pretty(&config_for(uuid(UUID_A), "A", true)).unwrap();
    std::fs::write(&path, &old).unwrap();
    let mut held = std::fs::File::open(&path).unwrap();

    merge_account_keys(&path, &keys_of(UUID_B, "B", true)).unwrap();

    let mut seen = String::new();
    held.read_to_string(&mut seen).unwrap();
    assert_eq!(
        seen, old,
        "the old file must stay intact for existing readers"
    );
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != "config.json")
        .collect();
    assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
}

#[test]
fn account_keys_debug_never_prints_secrets() {
    let k = keys_of(UUID_A, "A", true);
    let shown = format!("{k:?}");
    assert!(
        !shown.contains("SECRET") && !shown.contains(UUID_A),
        "{shown}"
    );
    assert_eq!(k.uuid(), Some(uuid(UUID_A)));
    assert!(k.has_tokens());
    let none = AccountKeys::from_config(&json!({"lastKnownAccountUuid": UUID_A}));
    assert!(!none.has_tokens());
}
