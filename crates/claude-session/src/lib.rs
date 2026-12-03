//! # claude-session
//!
//! Session engine of the Claude account switcher: it swaps the signed-in
//! account of the Claude Desktop app (Windows and macOS) by exchanging
//! encrypted snapshots of the session, WITHOUT ever signing out (signing out
//! revokes the session server-side and leaves no way back).
//!
//! What identifies an account in the profile:
//! the three keys `lastKnownAccountUuid`, `oauth:tokenCache` and
//! `oauth:tokenCacheV2` of `config.json`, plus the claude.ai cookie database
//! (`Network\Cookies` on Windows, `Cookies` on macOS) and its `-journal`.
//! `config.json` is MERGED (three keys, atomic write), never overwritten, and
//! `ant-device-registry.json` is never touched.
//!
//! This crate is pure Rust (no UI framework). System effects go through traits
//! ([`AppControl`], [`Sealer`], [`KeyStore`]) so the engine is tested without
//! the app.
//!
//! ## Public API
//!
//! - [`Profile::detect`]: profile paths of the current user (Windows, macOS);
//!   [`Profile::current_account`] (`lastKnownAccountUuid`), [`Profile::is_app_running`].
//! - [`Vault::open`]`(data_dir)`: one encrypted copy per account in
//!   `<data_dir>/vault/<uuid>.bin` (Windows: DPAPI, user scope; macOS:
//!   AES-256-GCM, random key in the keychain, service `ClaudeSwitcher`).
//!   [`Vault::has`], [`Vault::save_current`], [`Vault::list`] (with the date of
//!   each copy), [`Vault::import_backup_dir`] and [`Vault::import_backups_root`]
//!   (backups of the `claude-account-switch` skill).
//! - [`Switcher::switch_to`]`(uuid, &SwitchOptions)`: the 7-step protocol,
//!   returning a [`SwitchReport`] or a typed [`SwitchError`]
//!   (`NoSnapshot`, `AppWontClose`, `VerifyFailed`, `LoginScreen`, `Busy`,
//!   `RollbackFailed`, `Session` wrapping I/O errors). Progress is reported
//!   through [`SwitchOptions::on_event`] as [`SwitchEvent`]s.
//!
//! ```no_run
//! use claude_session::{Switcher, SwitchOptions, Vault};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let switcher = Switcher::new(Vault::open("/path/to/data")?);
//! let target = "00000000-0000-0000-0000-000000000000".parse()?;
//! let opts = SwitchOptions::default().on_event(|e| println!("{e:?}"));
//! let report = switcher.switch_to(target, &opts)?;
//! println!("switched in {:?}", report.elapsed);
//! # Ok(())
//! # }
//! ```
//!
//! ## The switch protocol
//!
//! 1. the target copy must exist in the vault (else `NoSnapshot`: the caller
//!    runs the automatic login);
//! 2. close the app (polite request, forced after `graceful_timeout`), wait for
//!    ALL its processes (`AppWontClose` otherwise);
//! 3. copy the CURRENT session to the vault (tokens rotate: the copy is taken
//!    at every departure, never reused stale; a failure is reported in
//!    [`SwitchReport::save_error`] and [`SwitchEvent::SaveFailed`], it never stops the switch);
//! 4. put the target in place: merge the 3 keys, swap the cookie database
//!    (a stale cookie journal is removed first);
//! 5. relaunch the app;
//! 6. verify within `verify_timeout`: `lastKnownAccountUuid` is the target, a
//!    journal (`main*.log`, newest by date, lines after the launch) says
//!    "account active and logged in", and nothing says 401 / invalid_grant;
//! 7. any failure after step 2 rolls back to the state of step 3 (closing the
//!    app again, restoring the 3 keys and the cookies, relaunching).
//!
//! ## The first sign-in
//!
//! [`Switcher::login`] handles an account without a usable copy: it copies the current session, removes the account
//! (never "Se déconnecter"), relaunches Claude on its sign-in screen, has a [`LoginUi`] type the address and the code
//! (the code comes from a [`CodeSource`], requested BEFORE the mail) and verifies. Any failure rolls back to the
//! session of before. After a confirmed sign-in Claude is left running: it is NOT closed or relaunched (the person is
//! already using it). `login` only waits, invisibly, for Chromium to write the new session to its cookie file, and
//! makes sure `lastKnownAccountUuid` names the account. The vault copy of the new account is taken at the next
//! departure from it (step 3 of the switch protocol, app closed), like for any other account.
//!
//! Never coded, on purpose: "Se déconnecter" (sign out).

pub mod app;
pub mod config;
pub mod error;
mod fsutil;
pub mod import;
pub mod journal;
pub mod login;
pub mod profile;
pub mod seal;
pub mod snapshot;
pub mod switch;
pub mod vault;

pub use app::{AppControl, ProcessMatcher, SystemApp};
pub use config::{ACCOUNT_KEYS, AccountKeys};
pub use error::{RollbackOutcome, SessionError, SwitchError, VerifyFailure};
pub use import::{ImportReport, read_backup};
pub use login::{
    CodeError, CodeSource, LoginError, LoginEvent, LoginOptions, LoginReport, LoginUi, UiError,
};
pub use profile::Profile;
#[cfg(windows)]
pub use seal::DpapiSealer;
#[cfg(target_os = "macos")]
pub use seal::KeychainKeyStore;
pub use seal::{AesGcmSealer, KeyStore, MemoryKeyStore, Sealer, platform_sealer};
pub use snapshot::Snapshot;
pub use switch::{SwitchEvent, SwitchOptions, SwitchOutcome, SwitchReport, Switcher};
pub use vault::{ImportOutcome, SnapshotInfo, Vault};
