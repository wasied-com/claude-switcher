//! Data of the backend contract (`GET /v1/accounts`) and the rules derived from it: tray initial, the account to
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
    /// Claude subscription of the account, as Anthropic reports it ("active", "canceled", ...), "unknown" when the
    /// publisher could not read it. Missing (older backend) = unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_status: Option<String>,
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

    /// The subscription of this account has stopped (canceled, unpaid, ...): it cannot be used, it is never suggested
    /// and the popover lists it apart. An unknown status (the publisher could not read it) keeps the account usable:
    /// a failure must never take an account away.
    pub fn is_stopped(&self) -> bool {
        self.subscription_status
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty() && !USABLE.iter().any(|u| s.eq_ignore_ascii_case(u)))
    }
}

/// Subscription statuses with which an account can be used ("unknown": not read, kept usable).
pub const USABLE: [&str; 4] = ["active", "trialing", "past_due", "unknown"];

/// Initial of an account for the tray icon: the first letter of the address, upper case, exactly as the validated
/// mockup draws it (spam and support both give "S", told apart by their colour). The backend's `initials` field is
/// ignored on purpose: the mockup is the visual contract.
pub fn tray_initials(accounts: &[Account], id: &str) -> String {
    accounts
        .iter()
        .find(|a| a.id == id)
        .and_then(|a| a.local().chars().find(|c| c.is_alphanumeric()))
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default()
}

/// The account to suggest instead of a full one: the least used free account.
pub fn best_free<'a>(accounts: &'a [Account], except: &str) -> Option<&'a Account> {
    accounts
        .iter()
        .filter(|a| a.id != except && !a.is_full() && !a.is_stopped())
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
            subscription_status: None,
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
    fn one_letter_as_in_the_mockup_even_when_shared() {
        let mut a = sample();
        a[1].initials = Some("XY".into());
        assert_eq!(tray_initials(&a, "3"), "S");
        assert_eq!(tray_initials(&a, "5"), "S");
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
    fn a_stopped_subscription_is_never_suggested_even_when_least_used() {
        let mut a = sample();
        a.push(account("7", "spare", 3.0));
        a[6].subscription_status = Some("canceled".into());
        let notice = full_notice(&a, "3").unwrap();
        assert_eq!(notice.free_local, "contact", "the canceled account (3 %) is skipped");
        // Only a stopped account free: no notice at all.
        let mut b: Vec<Account> = a.iter().filter(|x| x.is_full() || x.id == "7").cloned().collect();
        b[0].subscription_status = Some("active".into());
        assert_eq!(full_notice(&b, "1"), None);
    }

    #[test]
    fn only_a_known_stopped_status_stops_an_account() {
        let mut x = account("1", "a", 10.0);
        for (status, stopped) in [
            (None, false),
            (Some(""), false),
            (Some("unknown"), false),
            (Some("active"), false),
            (Some("Active"), false),
            (Some("trialing"), false),
            (Some("past_due"), false),
            (Some("canceled"), true),
            (Some("unpaid"), true),
            (Some("incomplete_expired"), true),
            (Some("paused"), true),
        ] {
            x.subscription_status = status.map(str::to_owned);
            assert_eq!(x.is_stopped(), stopped, "{status:?}");
        }
    }

    #[test]
    fn the_contract_parses_with_unknown_and_missing_fields() {
        let json = r##"{"generated_at":"2026-12-02T03:10:00Z","accounts":[{"id":"u1","email":"a@example.com",
            "label":"A","initials":"A","color":"#5b5bd6","weekly_pct":99.6,"weekly_resets_at":"2026-12-09T00:00:00Z",
            "fetched_at":"2026-12-02T03:05:00Z","stale":false,"future":1}]}"##;
        let parsed: AccountsResponse = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.accounts.len(), 1);
        assert!(parsed.accounts[0].is_full(), "99.6 rounds to 100");
        assert!(!parsed.accounts[0].is_stopped(), "no status: usable");
        let json = r#"{"accounts":[{"id":"u2","email":"b@example.com","weekly_pct":3,"weekly_resets_at":"2026-12-09T00:00:00Z",
            "subscription_status":"canceled"}]}"#;
        let parsed: AccountsResponse = serde_json::from_str(json).unwrap();
        assert!(parsed.accounts[0].is_stopped());
    }
}
