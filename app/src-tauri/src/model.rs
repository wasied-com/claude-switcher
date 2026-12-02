//! Data of the backend contract (`GET /v1/accounts`) and the rules derived from it: tray initials, the account to
//! suggest when the active one is full.

use serde::{Deserialize, Serialize};

/// One Claude account as the backend describes it. Unknown fields are ignored, missing optional ones default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub email: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub initials: Option<String>,
    /// Avatar colour: a hue (number) or `#rrggbb`. Read by the page only.
    #[serde(default)]
    pub color: Option<serde_json::Value>,
    /// Hue of the avatar, used by the demo fixtures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hue: Option<f64>,
    pub weekly_pct: f64,
    pub weekly_resets_at: String,
    #[serde(default)]
    pub fetched_at: Option<String>,
    #[serde(default)]
    pub stale: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AccountsResponse {
    #[serde(default)]
    pub generated_at: Option<String>,
    pub accounts: Vec<Account>,
}

impl Account {
    /// The part of the address before `@`.
    pub fn local(&self) -> &str {
        self.email.split('@').next().unwrap_or(&self.email)
    }

    /// Weekly usage as shown: a whole percentage between 0 and 100.
    pub fn pct(&self) -> u32 {
        self.weekly_pct.round().clamp(0.0, 100.0) as u32
    }

    pub fn is_full(&self) -> bool {
        self.pct() >= 100
    }
}

/// Initials of an account for the tray icon: one letter, or two when another account starts with the same letter
/// (spam and support give SP and SU, contact gives C).
pub fn tray_initials(accounts: &[Account], id: &str) -> String {
    let Some(account) = accounts.iter().find(|a| a.id == id) else {
        return String::new();
    };
    let letters: Vec<char> = account
        .local()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_uppercase)
        .collect();
    let Some(first) = letters.first().copied() else {
        return String::new();
    };
    let shared = accounts.iter().any(|other| {
        other.id != account.id
            && other
                .local()
                .chars()
                .find(|c| c.is_alphanumeric())
                .and_then(|c| c.to_uppercase().next())
                == Some(first)
    });
    if shared {
        letters.iter().take(2).collect()
    } else {
        first.to_string()
    }
}

/// The account to suggest instead of a full one: the least used free account.
pub fn best_free<'a>(accounts: &'a [Account], except: &str) -> Option<&'a Account> {
    accounts
        .iter()
        .filter(|a| a.id != except && !a.is_full())
        .min_by(|a, b| a.weekly_pct.total_cmp(&b.weekly_pct))
}

/// What the "account full" notification says: `<full>@ est plein / <free>@ est libre (NN %)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FullNotice {
    pub full_local: String,
    pub free_id: String,
    pub free_local: String,
    pub free_pct: u32,
}

/// The notification to show for the active account, if it is full and another one is free.
pub fn full_notice(accounts: &[Account], active: &str) -> Option<FullNotice> {
    let current = accounts.iter().find(|a| a.id == active)?;
    if !current.is_full() {
        return None;
    }
    let free = best_free(accounts, active)?;
    Some(FullNotice {
        full_local: current.local().to_owned(),
        free_id: free.id.clone(),
        free_local: free.local().to_owned(),
        free_pct: free.pct(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str, local: &str, pct: f64) -> Account {
        Account {
            id: id.into(),
            email: format!("{local}@example.com"),
            label: None,
            initials: None,
            color: None,
            hue: None,
            weekly_pct: pct,
            weekly_resets_at: "2026-12-09T00:00:00Z".into(),
            fetched_at: None,
            stale: false,
        }
    }

    fn sample() -> Vec<Account> {
        vec![
            account("1", "maxime", 100.0),
            account("2", "contact", 19.0),
            account("3", "spam", 100.0),
            account("4", "no-reply", 100.0),
            account("5", "support", 100.0),
            account("6", "dev", 100.0),
        ]
    }

    #[test]
    fn two_letters_only_when_the_first_one_is_shared() {
        let a = sample();
        assert_eq!(tray_initials(&a, "3"), "SP");
        assert_eq!(tray_initials(&a, "5"), "SU");
        assert_eq!(tray_initials(&a, "2"), "C");
        assert_eq!(tray_initials(&a, "4"), "N");
        assert_eq!(tray_initials(&a, "unknown"), "");
    }

    #[test]
    fn the_least_used_free_account_is_suggested() {
        let mut a = sample();
        a.push(account("7", "spare", 60.0));
        let notice = full_notice(&a, "3").unwrap();
        assert_eq!(notice.full_local, "spam");
        assert_eq!(notice.free_local, "contact");
        assert_eq!(notice.free_pct, 19);
        assert_eq!(notice.free_id, "2");
    }

    #[test]
    fn no_notice_when_the_active_account_is_free_or_nothing_is_free() {
        let a = sample();
        assert_eq!(full_notice(&a, "2"), None);
        let all_full: Vec<Account> = a.into_iter().filter(|x| x.is_full()).collect();
        assert_eq!(full_notice(&all_full, "1"), None);
    }

    #[test]
    fn the_contract_parses_with_unknown_and_missing_fields() {
        let json = r##"{"generated_at":"2026-12-02T03:10:00Z","accounts":[{"id":"u1","email":"a@example.com",
            "label":"A","initials":"A","color":"#5b5bd6","weekly_pct":99.6,"weekly_resets_at":"2026-12-09T00:00:00Z",
            "fetched_at":"2026-12-02T03:05:00Z","stale":false,"future":1}]}"##;
        let parsed: AccountsResponse = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.accounts.len(), 1);
        assert!(parsed.accounts[0].is_full(), "99.6 rounds to 100");
    }
}
