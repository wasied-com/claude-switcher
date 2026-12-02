//! `config.json` handling: reading the account identity and merging the three
//! account keys without touching the rest of the file.

use std::path::Path;

use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::{Result, SessionError};
use crate::fsutil;

/// The three keys of `config.json` that identify the signed-in account.
pub const KEY_ACCOUNT_UUID: &str = "lastKnownAccountUuid";
pub const KEY_TOKEN_V1: &str = "oauth:tokenCache";
pub const KEY_TOKEN_V2: &str = "oauth:tokenCacheV2";
pub const ACCOUNT_KEYS: [&str; 3] = [KEY_ACCOUNT_UUID, KEY_TOKEN_V1, KEY_TOKEN_V2];

/// The account keys found in a `config.json`. Values are secrets (encrypted
/// OAuth token caches): `Debug` never prints them.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct AccountKeys {
    entries: Map<String, Value>,
}

impl std::fmt::Debug for AccountKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AccountKeys({} keys, values hidden)", self.entries.len())
    }
}

impl AccountKeys {
    /// Picks the three keys out of a parsed `config.json` (absent keys stay absent).
    pub fn from_config(config: &Value) -> AccountKeys {
        let mut entries = Map::new();
        if let Some(obj) = config.as_object() {
            for k in ACCOUNT_KEYS {
                if let Some(v) = obj.get(k) {
                    entries.insert(k.to_string(), v.clone());
                }
            }
        }
        AccountKeys { entries }
    }

    pub(crate) fn from_entries(entries: Map<String, Value>) -> AccountKeys {
        let mut keep = Map::new();
        for k in ACCOUNT_KEYS {
            if let Some(v) = entries.get(k) {
                keep.insert(k.to_string(), v.clone());
            }
        }
        AccountKeys { entries: keep }
    }

    pub(crate) fn entries(&self) -> &Map<String, Value> {
        &self.entries
    }

    /// Same keys with `lastKnownAccountUuid` set to `account` (recent app versions sign in without writing it at once).
    pub(crate) fn with_uuid(mut self, account: Uuid) -> AccountKeys {
        self.entries
            .insert(KEY_ACCOUNT_UUID.to_string(), Value::String(account.to_string()));
        self
    }

    /// The account uuid, when present and well formed.
    pub fn uuid(&self) -> Option<Uuid> {
        self.entries
            .get(KEY_ACCOUNT_UUID)
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
    }

    /// True when at least one OAuth token cache is present.
    pub fn has_tokens(&self) -> bool {
        [KEY_TOKEN_V1, KEY_TOKEN_V2].iter().any(|k| {
            self.entries
                .get(*k)
                .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
        })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Parses `config.json` bytes (a UTF-8 BOM is tolerated).
pub fn parse(bytes: &[u8]) -> Result<Value> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let v: Value =
        serde_json::from_slice(bytes).map_err(|e| SessionError::BadConfig(e.to_string()))?;
    if !v.is_object() {
        return Err(SessionError::BadConfig("not a JSON object".into()));
    }
    Ok(v)
}

/// The indentation used by a JSON document, so a rewrite keeps the file's look.
fn detect_indent(text: &str) -> Option<Vec<u8>> {
    for line in text.lines().skip(1) {
        let ws: String = line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        if !ws.is_empty() && line.len() > ws.len() {
            return Some(ws.into_bytes());
        }
    }
    None
}

fn serialize_like(original: &[u8], value: &Value) -> Result<Vec<u8>> {
    use serde::Serialize;
    let original = original.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(original);
    let text = String::from_utf8_lossy(original);
    let mut out = Vec::new();
    match detect_indent(&text) {
        Some(indent) => {
            let fmt = serde_json::ser::PrettyFormatter::with_indent(&indent);
            let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
            value
                .serialize(&mut ser)
                .map_err(|e| SessionError::BadConfig(e.to_string()))?;
        }
        None => {
            serde_json::to_writer(&mut out, value)
                .map_err(|e| SessionError::BadConfig(e.to_string()))?;
        }
    }
    if text.ends_with('\n') {
        out.push(b'\n');
    }
    Ok(out)
}

/// Replaces the three account keys of `config.json` with `keys` and leaves
/// everything else as it is (same key order, same values, same indentation).
/// A key absent from `keys` is REMOVED (otherwise a stale token of the other
/// account would survive). The write is atomic.
pub fn merge_account_keys(config_path: &Path, keys: &AccountKeys) -> Result<()> {
    let original = std::fs::read(config_path).map_err(|e| SessionError::io(config_path, e))?;
    let mut value = parse(&original)?;
    let obj = value.as_object_mut().expect("checked by parse");
    for k in ACCOUNT_KEYS {
        match keys.entries.get(k) {
            Some(v) => {
                obj.insert(k.to_string(), v.clone());
            }
            None => {
                obj.shift_remove(k);
            }
        }
    }
    let out = serialize_like(&original, &value)?;
    fsutil::atomic_write(config_path, &out, false)
}
