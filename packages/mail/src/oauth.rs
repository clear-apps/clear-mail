//! Optional OAuth 2 connectors (Microsoft 365 / Outlook.com, Gmail / Google Workspace):
//! authorization code + PKCE with a loopback redirect (RFC 8252), XOAUTH2 for IMAP and SMTP.
//! Clear Mail never sees the password; tokens live in the OS keychain and refresh automatically.
//! Each connector needs a client id registered by the company admin (Azure / Google Cloud).
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use crate::error::{MailError, Result};

/// Marker that turns a "password" into an OAuth access token for IMAP/SMTP (XOAUTH2).
pub const TOKEN_PREFIX: &str = "\u{1}oauth:";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct OAuthClient {
    pub client_id: String,
    /// Google "desktop app" clients have a (non-secret) client secret; Microsoft public clients don't.
    #[serde(default)]
    pub client_secret: String,
    /// Microsoft: "common", "organizations" or the company's tenant id.
    #[serde(default)]
    pub tenant: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub provider: String,
    pub access_token: String,
    pub refresh_token: String,
    /// Unix seconds.
    pub expires_at: i64,
}

struct ProviderInfo {
    auth: String,
    token: String,
    /// Scopes the user consents to in the browser.
    scope: &'static str,
    /// Scopes of the access token for IMAP/SMTP, when it differs from `scope` (Microsoft issues a
    /// token for one resource at a time: Outlook for mail, Graph for the rest, see `refresh_scoped`).
    token_scope: Option<&'static str>,
}

/// Microsoft: mail over IMAP/SMTP (Outlook resource).
pub const MS_MAIL_SCOPE: &str = "offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send";
/// Microsoft Graph: calendar, contacts, tasks, inbox rules and automatic replies (optional connector).
pub const MS_GRAPH_SCOPE: &str = "offline_access https://graph.microsoft.com/User.Read https://graph.microsoft.com/Calendars.ReadWrite https://graph.microsoft.com/Contacts.ReadWrite https://graph.microsoft.com/Tasks.ReadWrite https://graph.microsoft.com/MailboxSettings.ReadWrite";

fn provider(p: &str, c: &OAuthClient) -> Result<ProviderInfo> {
    match p {
        "microsoft" => {
            let tenant = if c.tenant.trim().is_empty() { "common" } else { c.tenant.trim() };
            Ok(ProviderInfo {
                auth: format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/authorize"),
                token: format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token"),
                // One consent for both resources; the token endpoint then serves one resource per call.
                scope: "offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send https://graph.microsoft.com/User.Read https://graph.microsoft.com/Calendars.ReadWrite https://graph.microsoft.com/Contacts.ReadWrite https://graph.microsoft.com/Tasks.ReadWrite https://graph.microsoft.com/MailboxSettings.ReadWrite",
                token_scope: Some(MS_MAIL_SCOPE),
            })
        }
        "google" => Ok(ProviderInfo {
            auth: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            // gmail.settings.basic: read and write Gmail filters (two-way rules sync).
            scope: "https://mail.google.com/ https://www.googleapis.com/auth/calendar https://www.googleapis.com/auth/carddav https://www.googleapis.com/auth/gmail.settings.basic",
            token_scope: None,
        }),
        other => Err(MailError::Other(format!("unknown OAuth provider {other}"))),
    }
}

fn b64url(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        if c.len() > 1 {
            out.push(T[(n >> 6) as usize & 63] as char);
        }
        if c.len() > 2 {
            out.push(T[n as usize & 63] as char);
        }
    }
    out
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn pkce() -> (String, String) {
    let verifier = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

/// A pending sign-in: open `url` in the browser, then `finish()` waits for the redirect.
pub struct Flow {
    pub url: String,
    listener: TcpListener,
    verifier: String,
    state: String,
    redirect: String,
    provider: String,
    client: OAuthClient,
}

pub async fn begin(provider_id: &str, client: &OAuthClient, login_hint: &str) -> Result<Flow> {
    if client.client_id.trim().is_empty() {
        return Err(MailError::Other("oauth-not-configured".into()));
    }
    let p = provider(provider_id, client)?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let redirect = format!("http://127.0.0.1:{port}/");
    let (verifier, challenge) = pkce();
    let state = uuid::Uuid::new_v4().simple().to_string();
    let mut url = format!(
        "{}?client_id={}&response_type=code&redirect_uri={}&scope={}&code_challenge={}&code_challenge_method=S256&state={}&login_hint={}",
        p.auth,
        enc(client.client_id.trim()),
        enc(&redirect),
        enc(p.scope),
        challenge,
        state,
        enc(login_hint)
    );
    if provider_id == "google" {
        url.push_str("&access_type=offline&prompt=consent");
    }
    Ok(Flow { url, listener, verifier, state, redirect, provider: provider_id.into(), client: client.clone() })
}

const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Clear Mail</title><body style=\"font:15px system-ui;background:#161826;color:#e9e9ed;display:grid;place-items:center;height:90vh\"><div>Signed in. You can close this window and return to Clear Mail.</div>";

impl Flow {
    /// Wait (up to 5 minutes) for the browser to come back, then exchange the code for tokens.
    pub async fn finish(self) -> Result<Tokens> {
        let (mut sock, _) = tokio::time::timeout(Duration::from_secs(300), self.listener.accept())
            .await
            .map_err(|_| MailError::Other("sign-in timed out".into()))??;
        let mut line = String::new();
        BufReader::new(&mut sock).read_line(&mut line).await?;
        let _ = sock
            .write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{DONE_PAGE}", DONE_PAGE.len()).as_bytes())
            .await;
        let query = line.split_whitespace().nth(1).and_then(|p| p.split_once('?')).map(|(_, q)| q.to_string()).unwrap_or_default();
        let get = |k: &str| {
            query.split('&').find_map(|kv| kv.split_once('=').filter(|(a, _)| *a == k).map(|(_, v)| urldecode(v)))
        };
        if let Some(e) = get("error") {
            return Err(MailError::Other(format!("sign-in refused: {}", get("error_description").unwrap_or(e))));
        }
        if get("state").as_deref() != Some(self.state.as_str()) {
            return Err(MailError::Other("sign-in failed: state mismatch".into()));
        }
        let code = get("code").ok_or_else(|| MailError::Other("sign-in failed: no code".into()))?;
        let p = provider(&self.provider, &self.client)?;
        let mut form = vec![
            ("client_id", self.client.client_id.trim().to_string()),
            ("grant_type", "authorization_code".into()),
            ("code", code),
            ("redirect_uri", self.redirect.clone()),
            ("code_verifier", self.verifier.clone()),
        ];
        if !self.client.client_secret.is_empty() {
            form.push(("client_secret", self.client.client_secret.clone()));
        }
        if let Some(s) = p.token_scope {
            form.push(("scope", s.into()));
        }
        token_request(&p.token, &self.provider, &form, None).await
    }
}

fn urldecode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 2;
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
}

async fn token_request(url: &str, provider: &str, form: &[(&str, String)], old_refresh: Option<&str>) -> Result<Tokens> {
    let body: String = form.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect::<Vec<_>>().join("&");
    let resp = crate::tls::http_client(Duration::from_secs(30))
        .post(url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| MailError::Net(e.to_string()))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(MailError::Secret(format!("OAuth token request failed ({status}): {}", text.chars().take(300).collect::<String>())));
    }
    let t: TokenResponse = serde_json::from_str(&text).map_err(|e| MailError::Other(e.to_string()))?;
    Ok(Tokens {
        provider: provider.into(),
        access_token: t.access_token,
        refresh_token: t.refresh_token.or(old_refresh.map(String::from)).unwrap_or_default(),
        expires_at: crate::store::now() + t.expires_in.unwrap_or(3600) - 120,
    })
}

pub async fn refresh(tokens: &Tokens, client: &OAuthClient) -> Result<Tokens> {
    let p = provider(&tokens.provider, client)?;
    refresh_scoped(tokens, client, p.token_scope).await
}

/// Refresh for a given resource's scopes (Microsoft: the same refresh token serves Outlook and Graph).
pub async fn refresh_scoped(tokens: &Tokens, client: &OAuthClient, scope: Option<&str>) -> Result<Tokens> {
    let p = provider(&tokens.provider, client)?;
    let mut form = vec![
        ("client_id", client.client_id.trim().to_string()),
        ("grant_type", "refresh_token".into()),
        ("refresh_token", tokens.refresh_token.clone()),
    ];
    if !client.client_secret.is_empty() {
        form.push(("client_secret", client.client_secret.clone()));
    }
    if let Some(s) = scope {
        form.push(("scope", s.into()));
    }
    token_request(&p.token, &tokens.provider, &form, Some(&tokens.refresh_token)).await
}

/// XOAUTH2 initial response for IMAP (SASL) and SMTP.
pub struct XOAuth2 {
    pub user: String,
    pub token: String,
}

impl async_imap::Authenticator for XOAuth2 {
    type Response = String;
    fn process(&mut self, _challenge: &[u8]) -> Self::Response {
        format!("user={}\x01auth=Bearer {}\x01\x01", self.user, self.token)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pkce_and_encoding() {
        let (v, c) = super::pkce();
        assert_eq!(v.len(), 64);
        assert_eq!(c.len(), 43); // base64url(sha256) without padding
        // RFC 7636 appendix B test vector.
        assert_eq!(
            super::b64url(&<sha2::Sha256 as sha2::Digest>::digest(b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(super::enc("a b/c"), "a%20b%2Fc");
        assert_eq!(super::urldecode("4%2F0Ab%2Bc"), "4/0Ab+c");
    }
}
