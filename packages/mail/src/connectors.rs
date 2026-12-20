//! Credentials for every protocol (IMAP, SMTP, CalDAV, CardDAV, ManageSieve): a password, or an
//! OAuth access token refreshed on demand for the optional Microsoft / Google connectors.
use serde::Serialize;

use crate::error::{MailError, Result};
use crate::oauth::{self, OAuthClient, Tokens, TOKEN_PREFIX};
use crate::{secrets, MailEngine};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthStart {
    pub flow_id: String,
    pub url: String,
}

impl MailEngine {
    /// The secret to log in with: the password, or "\u{1}oauth:<access token>" (refreshed if expired).
    pub async fn credential(&self, account_id: &str) -> Result<String> {
        let stored = secrets::get_password(account_id)?;
        let Ok(tokens) = serde_json::from_str::<Tokens>(&stored) else { return Ok(stored) };
        if tokens.expires_at > crate::store::now() {
            return Ok(format!("{TOKEN_PREFIX}{}", tokens.access_token));
        }
        let client = self.oauth_client(&tokens.provider)?;
        let fresh = oauth::refresh(&tokens, &client).await?;
        secrets::set_password(account_id, &serde_json::to_string(&fresh).unwrap_or_default())?;
        Ok(format!("{TOKEN_PREFIX}{}", fresh.access_token))
    }

    pub fn is_oauth(&self, account_id: &str) -> bool {
        secrets::get_password(account_id).ok().is_some_and(|s| serde_json::from_str::<Tokens>(&s).is_ok())
    }

    /// The registration used to sign in: an organisation's own (set by its admin) if any,
    /// otherwise Clear Mail's built-in one.
    pub fn oauth_client(&self, provider: &str) -> Result<OAuthClient> {
        let own = self.oauth_override(provider)?;
        Ok(if own.client_id.trim().is_empty() { built_in_client(provider) } else { own })
    }

    /// An organisation's own app registration (Settings for admins); empty when not set.
    pub fn oauth_override(&self, provider: &str) -> Result<OAuthClient> {
        Ok(self
            .db(|s| s.setting(&format!("oauth:{provider}")))?
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default())
    }

    /// Browser sign-in can be offered for this provider.
    pub fn oauth_available(&self, provider: &str) -> bool {
        self.oauth_client(provider).map(|c| !c.client_id.trim().is_empty()).unwrap_or(false)
    }

    pub fn set_oauth_client(&self, provider: &str, c: &OAuthClient) -> Result<()> {
        self.db(|s| s.set_setting(&format!("oauth:{provider}"), &serde_json::to_string(c).unwrap_or_default()))
    }

    /// Start a sign-in. The UI opens `url` in the browser, then calls `oauth_finish`.
    pub async fn oauth_begin(&self, provider: &str, email: &str) -> Result<OAuthStart> {
        let client = self.oauth_client(provider)?;
        let flow = oauth::begin(provider, &client, email).await?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let url = flow.url.clone();
        self.flows.lock().unwrap().insert(id.clone(), flow);
        Ok(OAuthStart { flow_id: id, url })
    }

    /// Wait for the browser redirect; returns the token bundle to store as the account's secret.
    pub async fn oauth_finish(&self, flow_id: &str) -> Result<String> {
        let flow = self.flows.lock().unwrap().remove(flow_id).ok_or_else(|| MailError::Other("sign-in expired; start again".into()))?;
        let tokens = flow.finish().await?;
        Ok(serde_json::to_string(&tokens).unwrap_or_default())
    }

    /// Test a connection with a token bundle (or password) before saving the account.
    pub fn login_secret(&self, secret: &str) -> String {
        match serde_json::from_str::<Tokens>(secret) {
            Ok(t) => format!("{TOKEN_PREFIX}{}", t.access_token),
            Err(_) => secret.to_string(),
        }
    }
}

impl MailEngine {
    /// App-wide key/value settings (update channel, etc.).
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.db(|s| s.setting(key))
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.db(|s| s.set_setting(key, value))
    }
}

/// Clear Mail's own registrations (oauth-clients.json, or CLEAR_* variables at build time).
pub fn built_in_client(provider: &str) -> OAuthClient {
    let file: serde_json::Value = serde_json::from_str(include_str!("../oauth-clients.json")).unwrap_or_default();
    let get = |k: &str| file[provider][k].as_str().unwrap_or("").to_string();
    let env = |v: Option<&'static str>, k: &str| v.map(str::to_string).filter(|s| !s.is_empty()).unwrap_or_else(|| get(k));
    match provider {
        "google" => OAuthClient {
            client_id: env(option_env!("CLEAR_GOOGLE_CLIENT_ID"), "clientId"),
            client_secret: env(option_env!("CLEAR_GOOGLE_CLIENT_SECRET"), "clientSecret"),
            tenant: String::new(),
        },
        "microsoft" => OAuthClient {
            client_id: env(option_env!("CLEAR_MICROSOFT_CLIENT_ID"), "clientId"),
            client_secret: String::new(),
            tenant: { let t = get("tenant"); if t.is_empty() { "common".into() } else { t } },
        },
        _ => OAuthClient::default(),
    }
}
