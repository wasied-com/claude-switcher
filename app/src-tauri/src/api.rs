//! Client of the backend (`/v1/devices`, `/v1/accounts`, `/v1/login-requests`, see PLAN.md, "Contrat d'API").
//!
//! Without a configured address the client answers with demo data, so that the app can be built and shown before the
//! backend exists. The address comes from, in order: `CLAUDE_SWITCHER_API` at run time, `CLAUDE_SWITCHER_API` at
//! build time, `api_url` in `<config dir>/config.json`.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model::{Account, AccountsResponse};

const TIMEOUT: Duration = Duration::from_secs(10);
/// Accounts with their subscription status, stopped ones included (the backend leaves them out otherwise).
const ACCOUNTS_PATH: &str = "/v1/accounts?include_stopped=1";
/// The production backend (public address: every call needs the password-protected device token).
const DEFAULT_BASE: &str = "https://claude-switcher-api.wasied-rmid.workers.dev";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// Wrong password, or the device token was revoked.
    Unauthorized,
    /// Too many wrong passwords from this address (the backend answers 429).
    TooManyAttempts,
    /// No answer from the backend.
    Network(String),
    /// Any other answer.
    Server(u16),
}

impl ApiError {
    /// The message shown to the person, in French.
    pub fn message(&self) -> String {
        match self {
            ApiError::Unauthorized => "Mot de passe incorrect".into(),
            ApiError::TooManyAttempts => "Trop d’essais, réessaie dans 15 min".into(),
            ApiError::Network(_) => "Serveur injoignable".into(),
            ApiError::Server(code) => format!("Erreur du serveur ({code})"),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Device {
    /// The backend also returns `device_id`; only the token is kept (revocation goes by id, from the backend side).
    pub device_token: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoginRequest {
    pub request_id: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LoginStatus {
    Pending,
    Ready,
    Expired,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoginState {
    pub status: LoginStatus,
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Serialize)]
struct RegisterBody<'a> {
    password: &'a str,
    name: &'a str,
    platform: &'a str,
}

#[derive(Serialize)]
struct LoginBody<'a> {
    account_id: &'a str,
}

/// Demo data when no backend is configured (fictional accounts, `src/demo-fixture.json`).
pub const DEMO_FIXTURE: &str = include_str!("../../src/demo-fixture.json");

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Fixture {
    pub now: String,
    pub scenario: Scenario,
    pub accounts: Vec<Account>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Scenario {
    pub active: String,
    pub target: String,
}

pub fn demo_fixture() -> Fixture {
    serde_json::from_str(DEMO_FIXTURE).expect("the demo fixture is valid JSON")
}

/// reqwest is built without a TLS provider (`rustls-no-provider`, as the updater): installs ring, once per process
/// (a second install is refused and harmless). Called before any HTTP client is built.
pub fn install_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

pub struct Api {
    base: Option<String>,
    http: reqwest::Client,
}

impl Api {
    pub fn new(base: Option<String>) -> Self {
        install_tls();
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .user_agent(concat!("claude-switcher/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("the HTTP client builds");
        Self {
            base: base.map(|b| b.trim_end_matches('/').to_owned()),
            http,
        }
    }

    /// Address of the backend from the environment, the build or the config file, else the production one.
    /// Demo and parity modes never call this (they pass no address: demo data).
    pub fn configured_base(config_dir: Option<&Path>) -> Option<String> {
        let runtime = std::env::var("CLAUDE_SWITCHER_API").ok();
        let built = option_env!("CLAUDE_SWITCHER_API").map(str::to_owned);
        let file = config_dir.and_then(|dir| {
            let text = std::fs::read_to_string(dir.join("config.json")).ok()?;
            let value: serde_json::Value = serde_json::from_str(&text).ok()?;
            value.get("api_url")?.as_str().map(str::to_owned)
        });
        runtime
            .or(built)
            .or(file)
            .or_else(|| Some(DEFAULT_BASE.to_owned()))
            .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
    }

    /// True when the data is real (a backend is configured).
    pub fn is_live(&self) -> bool {
        self.base.is_some()
    }

    fn url(&self, path: &str) -> Option<String> {
        self.base.as_ref().map(|b| format!("{b}{path}"))
    }

    async fn check(res: Result<reqwest::Response, reqwest::Error>) -> Result<reqwest::Response, ApiError> {
        let res = res.map_err(|e| ApiError::Network(e.to_string()))?;
        match res.status().as_u16() {
            200..=299 => Ok(res),
            401 | 403 => Err(ApiError::Unauthorized),
            429 => Err(ApiError::TooManyAttempts),
            code => Err(ApiError::Server(code)),
        }
    }

    /// `POST /v1/devices`: the password buys a device token.
    pub async fn register_device(&self, password: &str, name: &str, platform: &str) -> Result<Device, ApiError> {
        let Some(url) = self.url("/v1/devices") else {
            // Demo: any password opens.
            return Ok(Device {
                device_token: "demo".into(),
            });
        };
        let res = self
            .http
            .post(url)
            .json(&RegisterBody {
                password,
                name,
                platform,
            })
            .send()
            .await;
        Self::check(res)
            .await?
            .json()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))
    }

    /// `GET /v1/accounts?include_stopped=1`: the backend hides stopped subscriptions from older apps; this one asks for
    /// them to list them apart, greyed and never suggested (`Account::is_stopped`).
    pub async fn accounts(&self, token: &str) -> Result<AccountsResponse, ApiError> {
        let Some(url) = self.url(ACCOUNTS_PATH) else {
            return Ok(demo_accounts(&demo_fixture()));
        };
        let res = self.http.get(url).bearer_auth(token).send().await;
        Self::check(res)
            .await?
            .json()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))
    }

    /// `POST /v1/login-requests`: asks the backend for the next sign-in code of an account.
    pub async fn create_login_request(&self, token: &str, account_id: &str) -> Result<LoginRequest, ApiError> {
        let Some(url) = self.url("/v1/login-requests") else {
            return Ok(LoginRequest {
                request_id: "demo".into(),
            });
        };
        let res = self
            .http
            .post(url)
            .bearer_auth(token)
            .json(&LoginBody { account_id })
            .send()
            .await;
        Self::check(res)
            .await?
            .json()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))
    }

    /// `GET /v1/login-requests/:id`: the code is given once, then erased by the backend.
    pub async fn login_request(&self, token: &str, request_id: &str) -> Result<LoginState, ApiError> {
        let Some(url) = self.url(&format!("/v1/login-requests/{request_id}")) else {
            return Ok(LoginState {
                status: LoginStatus::Ready,
                code: Some("000000".into()),
            });
        };
        let res = self.http.get(url).bearer_auth(token).send().await;
        Self::check(res)
            .await?
            .json()
            .await
            .map_err(|e| ApiError::Network(e.to_string()))
    }
}

/// The demo accounts. Their dates are the fixture's; the page shows them on the fixture's clock (`Snapshot::clock`).
fn demo_accounts(fixture: &Fixture) -> AccountsResponse {
    AccountsResponse {
        generated_at: None,
        accounts: fixture.accounts.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_accounts_request_asks_for_stopped_subscriptions() {
        assert!(ACCOUNTS_PATH.starts_with("/v1/accounts?"));
        assert!(
            ACCOUNTS_PATH.contains("include_stopped=1"),
            "without it the backend hides them and the popover cannot list them apart"
        );
    }

    #[test]
    fn the_demo_fixture_parses() {
        let fx = demo_fixture();
        assert_eq!(fx.accounts.len(), 6);
        assert_eq!(
            fx.accounts.iter().filter(|a| a.is_stopped()).count(),
            1,
            "the fixture shows one stopped subscription"
        );
        assert!(fx.accounts.iter().any(|a| a.id == fx.scenario.active));
        assert!(fx.accounts.iter().any(|a| a.id == fx.scenario.target));
    }

    #[test]
    fn errors_have_a_french_message() {
        assert_eq!(ApiError::Unauthorized.message(), "Mot de passe incorrect");
        assert!(ApiError::Server(502).message().contains("502"));
    }

    #[tokio::test]
    async fn without_a_backend_the_client_answers_demo_data() {
        let api = Api::new(None);
        assert!(!api.is_live());
        let device = api.register_device("x", "poste", "macos").await.unwrap();
        assert_eq!(device.device_token, "demo");
        assert_eq!(api.accounts("demo").await.unwrap().accounts.len(), 6);
    }

    #[tokio::test]
    async fn an_unreachable_backend_is_a_network_error() {
        let api = Api::new(Some("http://127.0.0.1:9".into()));
        match api.accounts("t").await {
            Err(ApiError::Network(_)) => {}
            other => panic!("expected a network error, got {other:?}"),
        }
    }
}
