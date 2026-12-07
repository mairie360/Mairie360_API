// The transitive dependencies (through mairie360_api_lib and the rest of the tree) bring several
// versions of some crates (base64, bitflags, ...); this repo does not control those versions,
// so this clippy::cargo lint is disabled rather than left failing for good.
#![allow(clippy::multiple_crate_versions)]
pub mod auth_client;
pub mod client_ip;
pub mod compliance_client;
pub mod database;
pub mod email_change;
pub mod emails;
pub mod endpoints;
pub mod login_alert;
pub mod passkey_managers;
pub mod passkeys;
pub mod password_policy;
pub mod passwords;
pub mod phone;
pub mod rate_limit;
pub mod redis_keys;
pub mod refresh_token;
pub mod request_log;
pub mod role_modules;
pub mod second_factor;
pub mod session_jwt;
pub mod session_revocation;
pub mod two_factor;

use actix_web::web;

/// What the module registers in the application of the single API, next to the `AppState` its
/// handlers share with the server: the account e-mails, the password check of the authentication
/// API, the erasure through the compliance service, the per-route rate limits, the cipher of the second-factor secrets and the passkey
/// configuration.
#[derive(Clone)]
pub struct CoreModule {
    emails: web::Data<emails::AccountEmails>,
    password_check: web::Data<auth_client::PasswordCheck>,
    erasure: web::Data<compliance_client::ComplianceErasure>,
    rate_limits: Option<web::Data<rate_limit::RateLimits>>,
    second_factor_cipher: Option<web::Data<second_factor::SecretCipher>>,
    passkeys: Option<web::Data<passkeys::Passkeys>>,
}

impl CoreModule {
    /// Reads the configuration of the module (e-mails, `AUTH_API_URL` / `INTERNAL_API_TOKEN`,
    /// `COMPLIANCE_API_URL` / `COMPLIANCE_API_TOKEN`,
    /// `RATE_LIMIT_ENABLED`, `TOTP_ENCRYPTION_KEY`, `WEBAUTHN_RP_ID` / `WEBAUTHN_RP_ORIGIN`). Call
    /// it once, inside the runtime.
    ///
    /// # Errors
    ///
    /// A message naming the invalid part of the configuration: the API must not start with half
    /// of it.
    pub fn start() -> Result<Self, String> {
        let emails = web::Data::new(
            emails::AccountEmails::from_env()
                .map_err(|error| format!("e-mail configuration: {error}"))?,
        );
        let second_factor_cipher = second_factor::SecretCipher::from_env()
            .map_err(|error| format!("TOTP_ENCRYPTION_KEY: {error}"))?
            .map(web::Data::new);
        let passkeys = passkeys::Passkeys::from_env()
            .map_err(|error| format!("WebAuthn configuration: {error}"))?
            .map(web::Data::new);
        let password_check = web::Data::new(
            auth_client::PasswordCheck::from_env()
                .map_err(|error| format!("authentication API: {error}"))?,
        );
        let erasure = web::Data::new(
            compliance_client::ComplianceErasure::from_env()
                .map_err(|error| format!("compliance service: {error}"))?,
        );
        Ok(Self {
            emails,
            password_check,
            erasure,
            rate_limits: rate_limit::RateLimits::from_env().map(web::Data::new),
            second_factor_cipher,
            passkeys,
        })
    }

    /// Registers what the handlers of the module extract, at the level of the application: these
    /// types belong to this module alone, no other module reads them.
    pub fn register(&self, cfg: &mut web::ServiceConfig) {
        cfg.app_data(self.emails.clone());
        cfg.app_data(self.password_check.clone());
        cfg.app_data(self.erasure.clone());
        if let Some(limits) = &self.rate_limits {
            cfg.app_data(limits.clone());
        }
        if let Some(cipher) = &self.second_factor_cipher {
            cfg.app_data(cipher.clone());
        }
        if let Some(passkeys) = &self.passkeys {
            cfg.app_data(passkeys.clone());
        }
    }
}
