//! A snapshot = everything that makes the app "be" an account: the three keys
//! of `config.json`, the cookie database and its journal.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::config::AccountKeys;
use crate::error::{Result, SessionError};

const MAGIC: &[u8; 8] = b"CSNAP\x00\x01\x00";

/// A saved session of one account.
#[derive(Clone)]
pub struct Snapshot {
    pub account: Uuid,
    /// Unix time (seconds) when the session was copied.
    pub saved_at: u64,
    pub keys: AccountKeys,
    pub cookies: Vec<u8>,
    pub cookies_journal: Option<Vec<u8>>,
}

impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot")
            .field("account", &self.account)
            .field("saved_at", &self.saved_at)
            .field("cookies", &format_args!("{} bytes", self.cookies.len()))
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
struct Header {
    account: String,
    saved_at: u64,
    keys: Map<String, Value>,
    cookies_len: u64,
    journal_len: Option<u64>,
}

impl Snapshot {
    /// Serialises to bytes (still plaintext: the vault seals them).
    pub fn encode(&self) -> Result<Vec<u8>> {
        let header = Header {
            account: self.account.to_string(),
            saved_at: self.saved_at,
            keys: self.keys.entries().clone(),
            cookies_len: self.cookies.len() as u64,
            journal_len: self.cookies_journal.as_ref().map(|j| j.len() as u64),
        };
        let h = serde_json::to_vec(&header)
            .map_err(|e| SessionError::CorruptSnapshot(e.to_string()))?;
        let mut out = Vec::with_capacity(
            MAGIC.len()
                + 4
                + h.len()
                + self.cookies.len()
                + self.cookies_journal.as_ref().map_or(0, Vec::len),
        );
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(h.len() as u32).to_le_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(&self.cookies);
        if let Some(j) = &self.cookies_journal {
            out.extend_from_slice(j);
        }
        Ok(out)
    }

    /// Parses bytes produced by [`Snapshot::encode`].
    pub fn decode(bytes: &[u8]) -> Result<Snapshot> {
        let bad = |m: &str| SessionError::CorruptSnapshot(m.to_string());
        let rest = bytes
            .strip_prefix(MAGIC.as_slice())
            .ok_or_else(|| bad("bad magic"))?;
        if rest.len() < 4 {
            return Err(bad("truncated"));
        }
        let hl = u32::from_le_bytes(rest[..4].try_into().expect("4 bytes")) as usize;
        let rest = &rest[4..];
        if rest.len() < hl {
            return Err(bad("truncated header"));
        }
        let header: Header =
            serde_json::from_slice(&rest[..hl]).map_err(|e| bad(&e.to_string()))?;
        let body = &rest[hl..];
        let cl = usize::try_from(header.cookies_len).map_err(|_| bad("bad length"))?;
        let jl = match header.journal_len {
            Some(n) => Some(usize::try_from(n).map_err(|_| bad("bad length"))?),
            None => None,
        };
        if body.len() != cl + jl.unwrap_or(0) {
            return Err(bad("length mismatch"));
        }
        let account = Uuid::parse_str(&header.account).map_err(|_| bad("bad account uuid"))?;
        Ok(Snapshot {
            account,
            saved_at: header.saved_at,
            keys: AccountKeys::from_entries(header.keys),
            cookies: body[..cl].to_vec(),
            cookies_journal: jl.map(|n| body[cl..cl + n].to_vec()),
        })
    }
}
