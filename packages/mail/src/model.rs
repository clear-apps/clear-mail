//! Types shared with the UI (serialised as camelCase JSON).
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    Tls,
    Starttls,
    None,
}

impl Security {
    pub fn as_str(self) -> &'static str {
        match self {
            Security::Tls => "tls",
            Security::Starttls => "starttls",
            Security::None => "none",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "starttls" => Security::Starttls,
            "none" => Security::None,
            _ => Security::Tls,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

/// Everything needed to connect an account (the password lives in the OS keychain).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountConfig {
    pub email: String,
    pub display_name: String,
    /// Provider id from autodetect ("gmail", "icloud", "generic"…), used for monograms and quirks.
    pub provider: String,
    pub username: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    /// CalDAV/CardDAV base URL (optional; discovered or entered in Settings › Accounts).
    #[serde(default)]
    pub dav_url: String,
    /// "imap" (folders on the server) | "pop3" (download to folders on this computer).
    #[serde(default = "imap_protocol")]
    pub protocol: String,
}

fn imap_protocol() -> String {
    "imap".into()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub provider: String,
    pub username: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    pub dav_url: String,
    /// "imap" | "pop3"
    pub protocol: String,
    /// "synced" | "syncing" | "error" | "needs-password"
    pub status: String,
    pub status_detail: Option<String>,
    pub last_sync: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub id: i64,
    pub account_id: String,
    pub path: String,
    pub name: String,
    /// "inbox" | "sent" | "drafts" | "trash" | "junk" | "archive" | "all" | "flagged" | "" (custom)
    pub role: String,
    pub depth: u32,
    pub unread: i64,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Address {
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageSummary {
    pub id: i64,
    pub account_id: String,
    pub folder_id: i64,
    pub thread_id: String,
    pub subject: String,
    pub from: Address,
    pub date: i64,
    pub preview: String,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub has_attachments: bool,
    pub is_bulk: bool,
    pub has_invite: bool,
    /// Categories (IMAP keywords).
    pub categories: Vec<String>,
    /// Messages in the same conversation (in this account).
    pub thread_count: i64,
    pub pinned: bool,
    pub snoozed_until: Option<i64>,
}

/// A compose draft as the UI edits it (saved locally while typing, uploaded to the server's Drafts).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftData {
    /// Stable id; also used as the draft's Message-ID so a newer upload replaces the older one.
    pub id: String,
    pub account_id: String,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub html: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub reply_to_message: Option<i64>,
    pub attachments: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentInfo {
    pub index: usize,
    pub name: String,
    pub mime: String,
    pub size: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageDetail {
    pub summary: MessageSummary,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub message_id: String,
    pub references: Vec<String>,
    /// Sanitised HTML body (scripts removed, cid: images inlined). Remote images are left as-is;
    /// the UI blocks them with a CSP until the user allows them.
    pub html: Option<String>,
    pub text: Option<String>,
    pub has_remote_images: bool,
    pub attachments: Vec<AttachmentInfo>,
    /// Body not downloaded yet (large message, not cached offline).
    pub body_pending: bool,
    /// SPF/DKIM/DMARC as checked by the receiving server.
    pub auth: Option<crate::parse::AuthResults>,
    /// S/MIME or OpenPGP signature / encryption.
    pub security: Option<SecurityInfo>,
    /// Microsoft Purview / IRM protected: can't be opened without Microsoft (M19).
    #[serde(default)]
    pub rights_protected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutgoingAttachment {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutgoingMessage {
    pub account_id: String,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub html: String,
    pub text: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub attachments: Vec<OutgoingAttachment>,
    pub high_importance: bool,
    pub read_receipt: bool,
    /// Original message to mark \Answered after sending.
    pub reply_to_message: Option<i64>,
    /// Draft to delete (locally and on the server) once sent.
    #[serde(default)]
    pub draft_id: Option<String>,
    /// iMIP calendar part (invitation, reply, cancellation).
    #[serde(default)]
    pub ics: Option<IcsPart>,
    /// Sign and/or encrypt (S/MIME or OpenPGP).
    #[serde(default)]
    pub security: Option<Protection>,
    /// Voting buttons (M15): the choices, e.g. ["Approve", "Reject"]. Empty = none.
    #[serde(default)]
    pub voting: Vec<String>,
    /// Recall request (M15): Message-ID of the message to recall from Clear Mail recipients.
    #[serde(default)]
    pub recall_of: Option<String>,
    /// Extra Clear Mail headers (X-Clear-Poll, X-Clear-Poll-Vote…).
    #[serde(default)]
    pub extra_headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Protection {
    pub sign: bool,
    pub encrypt: bool,
    /// "smime" | "pgp"; None = the account's preferred method.
    #[serde(default)]
    pub method: Option<String>,
}

/// What the reading pane shows about a signed / encrypted message.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SecurityInfo {
    /// "smime" | "pgp"
    pub method: String,
    pub encrypted: bool,
    /// Encrypted and we could open it.
    pub decrypted: bool,
    /// "none" | "valid" | "invalid" | "unknown" (signed by a key/certificate we don't have)
    pub signature: String,
    /// Signer name (certificate subject or key user id).
    pub signer: Option<String>,
    pub signer_email: Option<String>,
    /// The signer's identity matches the From address.
    pub signer_matches_from: bool,
    /// S/MIME: certificate chains to a trusted root. OpenPGP: a key you imported, created or marked verified.
    pub trusted: bool,
    pub fingerprint: Option<String>,
    pub signed_at: Option<i64>,
    pub error: Option<String>,
    /// S/MIME: has the CA revoked the signer's certificate? "good" | "revoked" | "unknown"; None = not checked.
    #[serde(default)]
    pub revocation: Option<String>,
    /// Why the status is unknown, or when / why it was revoked.
    #[serde(default)]
    pub revocation_detail: Option<String>,
    /// Certificates carried by the message (DER), used to find the issuer for revocation checks.
    #[serde(skip)]
    pub chain: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IcsPart {
    /// REQUEST | REPLY | CANCEL | COUNTER
    pub method: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub label: String,
    pub ok: bool,
    pub detail: String,
    pub ms: u128,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    pub name: String,
    pub email: String,
    pub count: i64,
}

/// Human-readable time of an event for invitation emails: "Wed 18 Nov 2026, 14:00–15:00 (Europe/Bucharest)".
pub fn fmt_when(e: &crate::ical::Event) -> String {
    use chrono::TimeZone;
    let tz = crate::ical::system_tz();
    let s = tz.timestamp_opt(e.start, 0).single();
    let en = tz.timestamp_opt(e.end, 0).single();
    match (s, en) {
        (Some(s), Some(en)) if e.all_day => {
            let last = chrono::Utc.timestamp_opt(e.end - 86_400, 0).single().map(|d| d.format("%a %-d %b %Y").to_string()).unwrap_or_default();
            let first = chrono::Utc.timestamp_opt(e.start, 0).single().map(|d| d.format("%a %-d %b %Y").to_string()).unwrap_or_default();
            let _ = (s, en);
            if first == last { format!("{first} (all day)") } else { format!("{first} – {last} (all day)") }
        }
        (Some(s), Some(en)) => format!("{}–{} ({})", s.format("%a %-d %b %Y, %H:%M"), en.format("%H:%M"), tz.name()),
        _ => String::new(),
    }
}
