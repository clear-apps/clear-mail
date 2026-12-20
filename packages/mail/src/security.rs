//! Encryption & signing in the engine (M16): keys and certificates, per-account defaults,
//! protecting outgoing mail (S/MIME or PGP/MIME), opening incoming signed / encrypted mail,
//! and key discovery without any central service: certificates from signed mail (as Outlook),
//! Autocrypt headers, Web Key Directory on the recipient's own domain.
use base64::Engine as _;
use mail_parser::MessageParser;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::{MailError, Result};
use crate::model::{Account, Address, OutgoingMessage, SecurityInfo};
use crate::store::{now, Store};
use crate::{pgpmail, secrets, smime, smtp, MailEngine};

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KeyRecord {
    /// "pgp" | "smime"
    pub kind: String,
    pub fingerprint: String,
    pub email: String,
    pub name: String,
    pub created: Option<i64>,
    pub expires: Option<i64>,
    /// own | imported | autocrypt | signed-mail | wkd
    pub source: String,
    pub trusted: bool,
    /// We hold the private key.
    pub own: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountCrypto {
    /// Own OpenPGP key (fingerprint) used for this account.
    #[serde(default)]
    pub pgp: Option<String>,
    /// Own S/MIME certificate (fingerprint).
    #[serde(default)]
    pub smime: Option<String>,
    #[serde(default)]
    pub sign_default: bool,
    #[serde(default)]
    pub encrypt_default: bool,
    /// "smime" | "pgp"
    #[serde(default = "default_prefer")]
    pub prefer: String,
    /// Send our OpenPGP key in an Autocrypt header so correspondents can encrypt to us.
    #[serde(default = "yes")]
    pub autocrypt: bool,
    /// Encrypt by itself whenever every recipient has a key (and we have one of the same kind).
    #[serde(default = "yes")]
    pub encrypt_auto: bool,
}

fn default_prefer() -> String {
    "smime".into()
}
fn yes() -> bool {
    true
}

impl Default for AccountCrypto {
    fn default() -> Self {
        AccountCrypto { pgp: None, smime: None, sign_default: false, encrypt_default: false, prefer: default_prefer(), autocrypt: true, encrypt_auto: true }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecipientKeys {
    pub email: String,
    pub pgp: bool,
    /// A certificate we can encrypt to (issued by a trusted authority, or verified by the user).
    pub smime: bool,
    /// Only unverified certificates (self-signed / unknown issuer) for this address.
    pub smime_unverified: bool,
}

fn err(m: impl Into<String>) -> MailError {
    MailError::Other(m.into())
}

fn secret_name(kind: &str, fp: &str) -> String {
    format!("crypto:{kind}:{fp}")
}

// ── store ────────────────────────────────────────────────────────────────

struct KeyRow {
    public: Vec<u8>,
    trusted: bool,
}

impl Store {
    #[allow(clippy::too_many_arguments)]
    fn key_upsert(
        &self,
        kind: &str,
        fp: &str,
        email: &str,
        name: &str,
        public: &[u8],
        secret: Option<&[u8]>,
        created: Option<i64>,
        expires: Option<i64>,
        source: &str,
        trusted: bool,
    ) -> Result<()> {
        // Never downgrade: a key the user imported or owns stays so when it also arrives by Autocrypt.
        self.conn.execute(
            "INSERT INTO crypto_keys (kind,fingerprint,email,name,public,secret,created,expires,source,trusted,added)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT(kind,fingerprint,email) DO UPDATE SET
               name=excluded.name, public=excluded.public, expires=excluded.expires,
               secret=COALESCE(excluded.secret, crypto_keys.secret),
               source=CASE WHEN crypto_keys.source IN ('own','imported') THEN crypto_keys.source ELSE excluded.source END,
               trusted=MAX(crypto_keys.trusted, excluded.trusted)",
            params![kind, fp, email.to_lowercase(), name, public, secret, created, expires, source, trusted as i64, now()],
        )?;
        Ok(())
    }

    fn keys_list(&self) -> Result<Vec<KeyRecord>> {
        let mut st = self.conn.prepare(
            "SELECT kind,fingerprint,email,name,created,expires,source,trusted,secret IS NOT NULL FROM crypto_keys ORDER BY secret IS NULL, email, added DESC",
        )?;
        let rows = st.query_map([], |r| {
            Ok(KeyRecord {
                kind: r.get(0)?,
                fingerprint: r.get(1)?,
                email: r.get(2)?,
                name: r.get(3)?,
                created: r.get(4)?,
                expires: r.get(5)?,
                source: r.get(6)?,
                trusted: r.get::<_, i64>(7)? != 0,
                own: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Correspondent keys for an address, best first (trusted, then newest).
    fn keys_for(&self, kind: &str, email: &str) -> Result<Vec<KeyRow>> {
        let mut st = self.conn.prepare(
            "SELECT public, MAX(trusted) FROM crypto_keys WHERE kind=?1 AND email=?2
             AND (expires IS NULL OR expires > ?3) GROUP BY fingerprint ORDER BY MAX(trusted) DESC, MAX(added) DESC",
        )?;
        let rows = st.query_map(params![kind, email.to_lowercase(), now()], |r| Ok(KeyRow { public: r.get(0)?, trusted: r.get::<_, i64>(1)? != 0 }))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    fn key_public(&self, kind: &str, fp: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row("SELECT public FROM crypto_keys WHERE kind=?1 AND fingerprint=?2 LIMIT 1", params![kind, fp], |r| r.get(0))
            .optional()?)
    }

    fn key_trusted(&self, kind: &str, fp: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT MAX(trusted) FROM crypto_keys WHERE kind=?1 AND fingerprint=?2", params![kind, fp], |r| r.get::<_, Option<i64>>(0))?
            .unwrap_or(0)
            != 0)
    }

    /// Own keys: (fingerprint, secret blob, email).
    fn own_keys(&self, kind: &str) -> Result<Vec<(String, Vec<u8>, String)>> {
        let mut st = self.conn.prepare("SELECT fingerprint, secret, email FROM crypto_keys WHERE kind=?1 AND secret IS NOT NULL ORDER BY added DESC")?;
        let rows = st.query_map(params![kind], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Certificates the user imported themselves (company CA, a colleague's certificate): trusted roots.
    fn user_certs(&self) -> Result<Vec<Vec<u8>>> {
        let mut st = self.conn.prepare("SELECT DISTINCT public FROM crypto_keys WHERE kind='smime' AND trusted=1 AND secret IS NULL")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

// ── MIME wrapping (RFC 1847 / 3156 / 8551) ──────────────────────────────────

fn boundary() -> String {
    format!("clear-{}", uuid::Uuid::new_v4().simple())
}

fn b64_lines(data: &[u8]) -> String {
    let s = base64::engine::general_purpose::STANDARD.encode(data);
    s.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap_or_default()).collect::<Vec<_>>().join("\r\n")
}

/// multipart/signed around `inner` (exact bytes that were signed).
pub fn signed_mime(protocol: &str, micalg: &str, inner: &[u8], sig_headers: &str, sig_body: &str) -> (String, String) {
    let b = boundary();
    let inner = String::from_utf8_lossy(inner);
    (
        format!("multipart/signed; protocol=\"{protocol}\"; micalg={micalg}; boundary=\"{b}\""),
        format!("--{b}\r\n{inner}\r\n--{b}\r\n{sig_headers}\r\n\r\n{}\r\n--{b}--\r\n", sig_body.trim_end().replace("\r\n", "\n").replace('\n', "\r\n")),
    )
}

pub fn pgp_encrypted_mime(armored: &str) -> (String, String) {
    let b = boundary();
    (
        format!("multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"{b}\""),
        format!(
            "This is an OpenPGP/MIME encrypted message (RFC 4880 and 3156)\r\n--{b}\r\nContent-Type: application/pgp-encrypted\r\nContent-Description: PGP/MIME version identification\r\n\r\nVersion: 1\r\n\r\n--{b}\r\nContent-Type: application/octet-stream; name=\"encrypted.asc\"\r\nContent-Description: OpenPGP encrypted message\r\nContent-Disposition: inline; filename=\"encrypted.asc\"\r\n\r\n{}\r\n\r\n--{b}--\r\n",
            armored.trim_end().replace("\r\n", "\n").replace('\n', "\r\n")
        ),
    )
}

pub fn smime_enveloped(der: &[u8]) -> (String, String) {
    ("application/pkcs7-mime; smime-type=enveloped-data; name=\"smime.p7m\"".into(), format!("{}\r\n", b64_lines(der)))
}

fn smime_signed(inner: &[u8], sig_der: &[u8]) -> (String, String) {
    signed_mime(
        "application/pkcs7-signature",
        "sha-256",
        inner,
        "Content-Type: application/pkcs7-signature; name=\"smime.p7s\"\r\nContent-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=\"smime.p7s\"",
        &b64_lines(sig_der),
    )
}

/// A complete MIME entity (Content-Type header + body) from (content type, body).
fn entity(ct: &str, body: &str, base64: bool) -> Vec<u8> {
    let cte = if base64 { "Content-Transfer-Encoding: base64\r\n" } else { "" };
    format!("Content-Type: {ct}\r\n{cte}\r\n{body}").into_bytes()
}

/// Canonical line endings (RFC 8551 §3.1.1): LF, CRLF and CR…CRLF all become one CRLF.
/// Signatures are made over this form; some tools on Windows write CR CR LF.
fn crlf(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 64);
    let mut i = 0;
    while i < data.len() {
        match data[i] {
            b'\r' => {
                let mut j = i;
                while j < data.len() && data[j] == b'\r' {
                    j += 1;
                }
                if j < data.len() && data[j] == b'\n' {
                    out.extend_from_slice(b"\r\n");
                    i = j + 1;
                } else {
                    out.extend_from_slice(&data[i..j]);
                    i = j;
                }
            }
            b'\n' => {
                out.extend_from_slice(b"\r\n");
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

/// The first body part of a multipart/signed, exactly as signed (RFC 1847 §2.1).
fn signed_part(raw: &[u8], boundary: &str) -> Option<Vec<u8>> {
    let raw = crlf(raw);
    let delim = format!("--{boundary}").into_bytes();
    let find = |from: usize| -> Option<usize> {
        let mut i = from;
        while i + delim.len() <= raw.len() {
            let at_line_start = i == 0 || raw[i - 1] == b'\n';
            if at_line_start && raw[i..].starts_with(&delim) {
                return Some(i);
            }
            i += 1;
        }
        None
    };
    let first = find(0)?;
    let start = first + delim.len() + raw[first + delim.len()..].windows(2).position(|w| w == b"\r\n")? + 2;
    let next = find(start)?;
    // The CRLF before the next delimiter belongs to the delimiter.
    let end = next.checked_sub(2)?;
    (end >= start).then(|| raw[start..end].to_vec())
}

const PLACEHOLDER: &[u8] = b"Content-Type: text/plain; charset=utf-8\r\n\r\n";

// ── engine ───────────────────────────────────────────────────────────────

impl MailEngine {
    pub fn crypto_keys(&self) -> Result<Vec<KeyRecord>> {
        self.db(|s| s.keys_list())
    }

    fn account_of(&self, account_id: &str) -> Result<Account> {
        self.db(|s| s.account(account_id))?.ok_or_else(|| err("account not found"))
    }

    /// Create an OpenPGP key for the account (Ed25519 + X25519, no expiry; revocable by deleting).
    pub fn crypto_generate_pgp(&self, account_id: &str) -> Result<KeyRecord> {
        let acc = self.account_of(account_id)?;
        let pw = pgpmail::random_passphrase();
        let (secret, public, fp) = pgpmail::generate(&acc.display_name, &acc.email, &pw)?;
        secrets::set_password(&secret_name("pgp", &fp), &pw)?;
        let key = pgpmail::parse_public(public.as_bytes())?.remove(0);
        let info = pgpmail::info(&key);
        let name = info.user_ids.first().cloned().unwrap_or_default();
        self.db(|s| s.key_upsert("pgp", &fp, &acc.email, &name, public.as_bytes(), Some(secret.as_bytes()), Some(info.created), info.expires, "own", true))?;
        let mut st = self.crypto_settings(account_id)?;
        st.pgp = Some(fp.clone());
        self.crypto_save_settings(account_id, &st)?;
        self.crypto_keys()?.into_iter().find(|k| k.fingerprint == fp).ok_or_else(|| err("key not saved"))
    }

    /// Encryption without setup: once per mail account, create an OpenPGP key when it has none, so
    /// Autocrypt can hand it out and correspondents' keys are collected. A key the user deletes
    /// later isn't made again. Returns whether a key was created.
    pub fn crypto_auto_setup(&self, account_id: &str) -> Result<bool> {
        let marker = format!("crypto-auto:{account_id}");
        if self.db(|s| s.setting(&marker))?.is_some() {
            return Ok(false);
        }
        let acc = self.account_of(account_id)?;
        if acc.protocol == "local" || !acc.email.contains('@') {
            return Ok(false);
        }
        let st = self.crypto_settings(account_id)?;
        let has_own = st.pgp.is_some()
            || self.crypto_keys()?.iter().any(|k| k.kind == "pgp" && k.own && k.email.eq_ignore_ascii_case(&acc.email));
        let created = if has_own { false } else { self.crypto_generate_pgp(account_id).is_ok() };
        self.db(|s| s.set_setting(&marker, "1"))?;
        Ok(created)
    }

    /// `crypto_auto_setup` for every account (at start, for accounts added by earlier versions).
    pub fn crypto_auto_setup_all(&self) {
        for a in self.accounts().unwrap_or_default() {
            let _ = self.crypto_auto_setup(&a.id);
        }
    }

    /// Import a file: .p12/.pfx (own S/MIME identity), OpenPGP secret or public keys, .cer/.crt/.pem
    /// certificates. Errors with "password-required" when the file needs a password.
    pub fn crypto_import(&self, data: &[u8], file_name: &str, password: Option<&str>) -> Result<Vec<KeyRecord>> {
        let lower = file_name.to_lowercase();
        let text = String::from_utf8_lossy(data);
        let mut fps: Vec<String> = vec![];
        if lower.ends_with(".p12") || lower.ends_with(".pfx") {
            let pw = password.unwrap_or("");
            let id = match smime::load_p12(data, pw) {
                Ok(id) => id,
                Err(_) if password.is_none() => return Err(err("password-required")),
                Err(e) => return Err(e),
            };
            let info = smime::info(&id.cert);
            if info.emails.is_empty() {
                return Err(err("This certificate has no e-mail address, so it can't be used for mail."));
            }
            secrets::set_password(&secret_name("smime", &info.fingerprint), pw)?;
            for e in &info.emails {
                self.db(|s| {
                    s.key_upsert("smime", &info.fingerprint, e, &info.subject, &smime::cert_der(&id.cert), Some(data), Some(info.not_before), Some(info.not_after), "own", true)
                })?;
            }
            fps.push(info.fingerprint);
        } else if text.contains("-----BEGIN PGP PRIVATE KEY BLOCK-----") {
            let mut k = pgpmail::parse_secret(data)?;
            let pw = password.unwrap_or("");
            if pgpmail::check_passphrase(&k, pw).is_err() {
                return Err(err(if password.is_none() { "password-required" } else { "Wrong passphrase for this key." }));
            }
            // Re-protect with a random passphrase kept in the OS keychain (the user's one is not stored).
            let fresh = pgpmail::random_passphrase();
            let fresh_pw = pgp::types::Password::from(fresh.as_str());
            let old_pw = pgp::types::Password::from(pw);
            let mut rng = rand10::rng();
            if !pw.is_empty() {
                k.primary_key.remove_password(&old_pw).map_err(|e| err(e.to_string()))?;
            }
            k.primary_key.set_password(&mut rng, &fresh_pw).map_err(|e| err(e.to_string()))?;
            for sub in k.secret_subkeys.iter_mut() {
                if !pw.is_empty() {
                    let _ = sub.key.remove_password(&old_pw);
                }
                sub.key.set_password(&mut rng, &fresh_pw).map_err(|e| err(e.to_string()))?;
            }
            let public = k.to_public_key();
            let info = pgpmail::info(&public);
            secrets::set_password(&secret_name("pgp", &info.fingerprint), &fresh)?;
            let armored_secret = k.to_armored_string(Default::default()).map_err(|e| err(e.to_string()))?;
            let armored_public = pgpmail::armored_public(&public)?;
            let name = info.user_ids.first().cloned().unwrap_or_default();
            for e in &info.emails {
                self.db(|s| {
                    s.key_upsert("pgp", &info.fingerprint, e, &name, armored_public.as_bytes(), Some(armored_secret.as_bytes()), Some(info.created), info.expires, "own", true)
                })?;
            }
            fps.push(info.fingerprint);
        } else if text.contains("-----BEGIN PGP PUBLIC KEY BLOCK-----") || lower.ends_with(".asc") || lower.ends_with(".gpg") || lower.ends_with(".pgp") {
            for key in pgpmail::parse_public(data)? {
                fps.push(self.store_pgp_public(&key, "imported", true)?);
            }
        } else {
            let certs: Vec<x509_cert::Certificate> = if text.contains("-----BEGIN CERTIFICATE-----") {
                x509_cert::Certificate::load_pem_chain(data).map_err(|_| err("can't read the certificate"))?
            } else {
                vec![smime::parse_cert(data)?]
            };
            for c in certs {
                let info = smime::info(&c);
                let der = smime::cert_der(&c);
                // A certificate without an address is a CA the user trusts (e.g. the company's own).
                let emails = if info.emails.is_empty() { vec![String::new()] } else { info.emails.clone() };
                for e in &emails {
                    self.db(|s| s.key_upsert("smime", &info.fingerprint, e, &info.subject, &der, None, Some(info.not_before), Some(info.not_after), "imported", true))?;
                }
                fps.push(info.fingerprint);
            }
        }
        Ok(self.crypto_keys()?.into_iter().filter(|k| fps.contains(&k.fingerprint)).collect())
    }

    fn store_pgp_public(&self, key: &pgp::composed::SignedPublicKey, source: &str, trusted: bool) -> Result<String> {
        let info = pgpmail::info(key);
        if info.revoked {
            return Err(err("This key has been revoked by its owner."));
        }
        let armored = pgpmail::armored_public(key)?;
        let name = info.user_ids.first().cloned().unwrap_or_default();
        for e in &info.emails {
            self.db(|s| s.key_upsert("pgp", &info.fingerprint, e, &name, armored.as_bytes(), None, Some(info.created), info.expires, source, trusted))?;
        }
        Ok(info.fingerprint)
    }

    /// Public part for sharing: (file name, bytes) — .asc for OpenPGP, .cer for S/MIME.
    pub fn crypto_export(&self, kind: &str, fp: &str) -> Result<(String, Vec<u8>)> {
        let public = self.db(|s| s.key_public(kind, fp))?.ok_or_else(|| err("key not found"))?;
        let short: String = fp.chars().rev().take(8).collect::<Vec<_>>().into_iter().rev().collect();
        Ok(if kind == "pgp" { (format!("{short}.asc"), public) } else { (format!("{short}.cer"), public) })
    }

    pub fn crypto_delete(&self, kind: &str, fp: &str) -> Result<()> {
        self.db(|s| {
            s.conn.execute("DELETE FROM crypto_keys WHERE kind=?1 AND fingerprint=?2", params![kind, fp])?;
            Ok(())
        })?;
        secrets::delete_password(&secret_name(kind, fp));
        Ok(())
    }

    pub fn crypto_trust(&self, kind: &str, fp: &str, trusted: bool) -> Result<()> {
        self.db(|s| {
            s.conn.execute("UPDATE crypto_keys SET trusted=?3 WHERE kind=?1 AND fingerprint=?2", params![kind, fp, trusted as i64])?;
            Ok(())
        })
    }

    /// Account defaults; own keys are picked automatically when not chosen yet.
    pub fn crypto_settings(&self, account_id: &str) -> Result<AccountCrypto> {
        let mut st: AccountCrypto =
            self.db(|s| s.setting(&format!("crypto:{account_id}")))?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        let acc = self.account_of(account_id)?;
        let email = acc.email.to_lowercase();
        for kind in ["pgp", "smime"] {
            let own = self.db(|s| s.own_keys(kind))?;
            let slot = if kind == "pgp" { &mut st.pgp } else { &mut st.smime };
            if slot.as_ref().map(|fp| !own.iter().any(|o| &o.0 == fp)).unwrap_or(true) {
                *slot = own.iter().find(|o| o.2 == email).map(|o| o.0.clone());
            }
        }
        Ok(st)
    }

    pub fn crypto_save_settings(&self, account_id: &str, st: &AccountCrypto) -> Result<()> {
        let j = serde_json::to_string(st).map_err(|e| err(e.to_string()))?;
        self.db(|s| s.set_setting(&format!("crypto:{account_id}"), &j))
    }

    /// Which recipients we can encrypt to. With `lookup`, missing OpenPGP keys are fetched
    /// from the recipient domain's Web Key Directory.
    pub async fn crypto_recipients(&self, emails: &[String], lookup: bool) -> Result<Vec<RecipientKeys>> {
        let mut out = vec![];
        for e in emails {
            let e = e.trim().to_lowercase();
            let mut pgp = !self.db(|s| s.keys_for("pgp", &e))?.is_empty();
            if !pgp && lookup {
                if let Some(data) = wkd_lookup(&e).await {
                    if let Ok(keys) = pgpmail::parse_public(&data) {
                        for k in keys.iter().filter(|k| pgpmail::info(k).emails.contains(&e)) {
                            pgp |= self.store_pgp_public(k, "wkd", false).is_ok();
                        }
                    }
                }
            }
            let certs = self.db(|s| s.keys_for("smime", &e))?;
            let smime = certs.iter().any(|k| k.trusted);
            out.push(RecipientKeys { email: e, pgp, smime, smime_unverified: !smime && !certs.is_empty() });
        }
        Ok(out)
    }

    fn own_pgp(&self, only: Option<&str>) -> Result<Vec<(pgp::composed::SignedSecretKey, String)>> {
        let mut out = vec![];
        for (fp, secret, _) in self.db(|s| s.own_keys("pgp"))? {
            if only.map(|o| o != fp).unwrap_or(false) || out.iter().any(|(k, _): &(pgp::composed::SignedSecretKey, String)| pgpmail::fingerprint(&k.primary_key) == fp) {
                continue;
            }
            let (Ok(k), Ok(pw)) = (pgpmail::parse_secret(&secret), secrets::get_password(&secret_name("pgp", &fp))) else { continue };
            out.push((k, pw));
        }
        Ok(out)
    }

    fn own_smime(&self, only: Option<&str>) -> Result<Vec<smime::Identity>> {
        let mut out: Vec<smime::Identity> = vec![];
        let mut seen = std::collections::HashSet::new();
        for (fp, secret, _) in self.db(|s| s.own_keys("smime"))? {
            if only.map(|o| o != fp).unwrap_or(false) || !seen.insert(fp.clone()) {
                continue;
            }
            let Ok(pw) = secrets::get_password(&secret_name("smime", &fp)) else { continue };
            if let Ok(id) = smime::load_p12(&secret, &pw) {
                out.push(id);
            }
        }
        Ok(out)
    }

    fn pgp_keys_for(&self, email: &str) -> Vec<pgp::composed::SignedPublicKey> {
        self.db(|s| s.keys_for("pgp", email))
            .unwrap_or_default()
            .iter()
            .filter_map(|r| pgpmail::parse_public(&r.public).ok())
            .flatten()
            .collect()
    }

    /// Autocrypt header for outgoing mail (only when the account has an OpenPGP key and Autocrypt is on).
    fn autocrypt_header(&self, acc: &Account, st: &AccountCrypto) -> Option<(String, String)> {
        if !st.autocrypt {
            return None;
        }
        let fp = st.pgp.as_ref()?;
        let public = self.db(|s| s.key_public("pgp", fp)).ok()??;
        let key = pgpmail::parse_public(&public).ok()?.into_iter().next()?;
        let data = base64::engine::general_purpose::STANDARD.encode(pgpmail::binary_public(&key).ok()?);
        let folded = data.as_bytes().chunks(72).map(|c| std::str::from_utf8(c).unwrap_or_default()).collect::<Vec<_>>().join("\r\n ");
        Some(("Autocrypt".into(), format!("addr={}; prefer-encrypt=mutual; keydata=\r\n {folded}", acc.email)))
    }

    /// Build the outgoing message, signed and/or encrypted when asked.
    pub(crate) fn build_outgoing(&self, acc: &Account, msg: &OutgoingMessage) -> Result<lettre::Message> {
        // Voting buttons: reply links for recipients without Clear Mail (added at send time).
        let prepared = crate::voting::with_footer(msg, &acc.email);
        let msg = &prepared;
        let from = Address { name: acc.display_name.clone(), email: acc.email.clone() };
        let st = self.crypto_settings(&acc.id)?;
        let headers: Vec<(String, String)> = self.autocrypt_header(acc, &st).into_iter().collect();
        let Some(p) = msg.security.as_ref().filter(|p| p.sign || p.encrypt) else {
            return if headers.is_empty() { smtp::build(&from, msg) } else { smtp::build_plain(&from, msg, &headers) };
        };
        let method = p.method.clone().unwrap_or_else(|| st.prefer.clone());
        let recipients: Vec<String> = msg.to.iter().chain(&msg.cc).chain(&msg.bcc).map(|a| a.email.trim().to_lowercase()).collect();
        let (sign, encrypt) = (p.sign, p.encrypt);

        if method == "pgp" {
            let own = match &st.pgp {
                Some(fp) => self.own_pgp(Some(fp))?.into_iter().next(),
                None => None,
            };
            if sign && own.is_none() {
                return Err(err("No OpenPGP key for this account. Create or import one in Settings › Security."));
            }
            let mut keys = vec![];
            if encrypt {
                let mut missing = vec![];
                for r in &recipients {
                    match self.pgp_keys_for(r).into_iter().find(|k| !pgpmail::encryption_keys(k).is_empty()) {
                        Some(k) => keys.push(k),
                        None => missing.push(r.clone()),
                    }
                }
                if !missing.is_empty() {
                    return Err(err(format!("No OpenPGP key for {}. Send unencrypted, or ask them for their key.", missing.join(", "))));
                }
                if let Some((k, _)) = &own {
                    keys.push(k.to_public_key()); // so the Sent copy stays readable
                }
            }
            return smtp::build_protected(&from, msg, &headers, |inner| {
                let signer = if sign { own.as_ref().map(|(k, pw)| (k, pw.as_str())) } else { None };
                if encrypt {
                    Ok(pgp_encrypted_mime(&pgpmail::encrypt(&keys, signer, inner.to_vec())?))
                } else {
                    let (k, pw) = signer.ok_or_else(|| err("no signing key"))?;
                    let sig = pgpmail::sign_detached(k, pw, inner)?;
                    Ok(signed_mime(
                        "application/pgp-signature",
                        "pgp-sha256",
                        inner,
                        "Content-Type: application/pgp-signature; name=\"signature.asc\"\r\nContent-Description: OpenPGP digital signature\r\nContent-Disposition: attachment; filename=\"signature.asc\"",
                        &sig,
                    ))
                }
            });
        }

        // S/MIME
        let own = match &st.smime {
            Some(fp) => self.own_smime(Some(fp))?.into_iter().next(),
            None => None,
        };
        if sign && own.is_none() {
            return Err(err("No S/MIME certificate for this account. Import your .p12/.pfx in Settings › Security."));
        }
        let mut certs = vec![];
        if encrypt {
            let mut missing = vec![];
            let mut unverified = vec![];
            for r in &recipients {
                let rows = self.db(|s| s.keys_for("smime", r))?;
                // Certificates the CA revoked are never used, even if they were trusted before.
                let usable = |c: &x509_cert::Certificate| !self.is_revoked_cached(&smime::info(c).fingerprint);
                match rows.iter().filter(|k| k.trusted).filter_map(|k| smime::parse_cert(&k.public).ok()).find(usable) {
                    Some(c) => certs.push(c),
                    None if !rows.is_empty() => unverified.push(r.clone()),
                    None => missing.push(r.clone()),
                }
            }
            if !unverified.is_empty() {
                return Err(err(format!(
                    "The certificate of {} isn't verified (it isn't from an authority this computer trusts). Open their signed message, check the fingerprint with them and choose Mark verified.",
                    unverified.join(", ")
                )));
            }
            if !missing.is_empty() {
                return Err(err(format!(
                    "No certificate for {}. You get one when they send you a signed message. Send unencrypted, or ask them for a signed mail.",
                    missing.join(", ")
                )));
            }
            if let Some(id) = &own {
                certs.push(id.cert.clone());
            }
        }
        smtp::build_protected(&from, msg, &headers, |inner| {
            let (ct, body) = if sign {
                let id = own.as_ref().ok_or_else(|| err("no certificate"))?;
                smime_signed(inner, &smime::sign_detached(id, inner)?)
            } else {
                (String::new(), String::new())
            };
            if !encrypt {
                return Ok((ct, body));
            }
            let content = if sign { entity(&ct, &body, false) } else { inner.to_vec() };
            Ok(smime_enveloped(&smime::encrypt(&certs, &content)?))
        })
    }

    /// Remember the sender's OpenPGP key from an Autocrypt header.
    pub(crate) fn collect_autocrypt(&self, raw: &[u8]) {
        let Some(msg) = MessageParser::default().parse_headers(raw) else { return };
        let root = msg.root();
        let Some(h) = root.headers().get("Autocrypt") else { return };
        // A forged From could plant a key for someone else's address.
        match crate::parse::auth_results(raw) {
            Some(a) if a.dkim == "pass" && a.dmarc != "fail" => {}
            _ => return,
        }
        let from = root.from().and_then(|l| l.mailboxes().next().and_then(|m| m.address().map(str::to_lowercase))).unwrap_or_default();
        let v = String::from_utf8_lossy(h.raw_value()).to_string();
        let mut addr = String::new();
        let mut keydata = String::new();
        for part in v.split(';') {
            let part = part.trim();
            if let Some(a) = part.strip_prefix("addr=") {
                addr = a.trim().to_lowercase();
            } else if let Some(k) = part.strip_prefix("keydata=") {
                keydata = k.split_whitespace().collect();
            }
        }
        if addr.is_empty() || addr != from {
            return;
        }
        let Ok(data) = base64::engine::general_purpose::STANDARD.decode(keydata) else { return };
        if let Ok(keys) = pgpmail::parse_public(&data) {
            for k in keys.iter().filter(|k| pgpmail::info(k).emails.contains(&addr)) {
                let _ = self.store_pgp_public(k, "autocrypt", false);
            }
        }
    }

    /// For signed / encrypted mail: the readable inner MIME entity and what to show about it.
    pub fn open_secure(&self, raw: &[u8]) -> Option<(Vec<u8>, SecurityInfo)> {
        let msg = MessageParser::default().parse_headers(raw)?;
        let from = msg
            .root()
            .from()
            .and_then(|l| l.mailboxes().next().and_then(|m| m.address().map(str::to_lowercase)))
            .unwrap_or_default();
        self.unwrap_entity(raw, &from, 0)
    }

    fn unwrap_entity(&self, raw: &[u8], from: &str, depth: usize) -> Option<(Vec<u8>, SecurityInfo)> {
        if depth > 3 {
            return None;
        }
        let msg = MessageParser::default().parse(raw)?;
        let root = msg.root().root_part();
        let ct = root.content_type()?;
        let (t, st) = (ct.ctype().to_ascii_lowercase(), ct.subtype().unwrap_or("").to_ascii_lowercase());
        match (t.as_str(), st.as_str()) {
            ("multipart", "signed") => {
                let boundary = ct.attribute("boundary")?;
                let protocol = ct.attribute("protocol").unwrap_or("").to_ascii_lowercase();
                let signed = signed_part(raw, boundary)?;
                let sig = root.children().nth(1)?.decoded().into_owned();
                let mut info = SecurityInfo { signature: "invalid".into(), ..Default::default() };
                if protocol.contains("pgp") {
                    info.method = "pgp".into();
                    self.pgp_sig_info(&mut info, pgpmail::verify_detached(&sig, &signed, &self.pgp_keys_for(from)), from);
                } else if protocol.contains("pkcs7") {
                    info.method = "smime".into();
                    match smime::verify(&sig, Some(&signed), &self.user_roots()) {
                        Ok(r) => self.smime_sig_info(&mut info, &r, from),
                        Err(e) => info.error = Some(e.to_string()),
                    }
                } else {
                    return None;
                }
                Some((signed, info))
            }
            ("multipart", "encrypted") => {
                let armored = root.children().map(|p| p.decoded().into_owned()).find(|d| String::from_utf8_lossy(d).contains("-----BEGIN PGP MESSAGE-----"))?;
                let mut info = SecurityInfo { method: "pgp".into(), encrypted: true, signature: "none".into(), ..Default::default() };
                let own = self.own_pgp(None).unwrap_or_default();
                match pgpmail::decrypt(&armored, &own, &self.pgp_keys_for(from)) {
                    Ok(d) => {
                        info.decrypted = true;
                        if d.signature != pgpmail::SigCheck::None {
                            self.pgp_sig_info(&mut info, d.signature, from);
                        }
                        Some(self.merge_inner(crlf(&d.data), info, from, depth))
                    }
                    Err(e) => {
                        info.error = Some(e.to_string());
                        Some((PLACEHOLDER.to_vec(), info))
                    }
                }
            }
            ("application", "pkcs7-mime") | ("application", "x-pkcs7-mime") => {
                let der = root.decoded().into_owned();
                let kind = ct.attribute("smime-type").unwrap_or("").to_ascii_lowercase();
                let mut info = SecurityInfo { method: "smime".into(), signature: "none".into(), ..Default::default() };
                if kind == "enveloped-data" || (kind.is_empty() && smime::is_enveloped(&der)) {
                    info.encrypted = true;
                    let ids = self.own_smime(None).unwrap_or_default();
                    match smime::decrypt(&der, &ids) {
                        Ok(inner) => {
                            info.decrypted = true;
                            Some(self.merge_inner(crlf(&inner), info, from, depth))
                        }
                        Err(e) => {
                            info.error = Some(e.to_string());
                            Some((PLACEHOLDER.to_vec(), info))
                        }
                    }
                } else {
                    // Opaque signed (smime-type=signed-data): the content is inside the signature.
                    match smime::verify(&der, None, &self.user_roots()) {
                        Ok(r) => {
                            self.smime_sig_info(&mut info, &r, from);
                            Some((crlf(&r.content.clone().unwrap_or_default()), info))
                        }
                        Err(e) => {
                            info.signature = "invalid".into();
                            info.error = Some(e.to_string());
                            Some((PLACEHOLDER.to_vec(), info))
                        }
                    }
                }
            }
            ("text", "plain") => {
                // Inline OpenPGP (older clients).
                let text = root.text()?.into_owned();
                let start = text.find("-----BEGIN PGP MESSAGE-----")?;
                let end = text.find("-----END PGP MESSAGE-----")? + "-----END PGP MESSAGE-----".len();
                let mut info = SecurityInfo { method: "pgp".into(), encrypted: true, signature: "none".into(), ..Default::default() };
                match pgpmail::decrypt(text[start..end].as_bytes(), &self.own_pgp(None).unwrap_or_default(), &self.pgp_keys_for(from)) {
                    Ok(d) => {
                        info.decrypted = true;
                        if d.signature != pgpmail::SigCheck::None {
                            self.pgp_sig_info(&mut info, d.signature, from);
                        }
                        let mut out = PLACEHOLDER.to_vec();
                        out.extend(crlf(&d.data));
                        Some((out, info))
                    }
                    Err(e) => {
                        info.error = Some(e.to_string());
                        Some((PLACEHOLDER.to_vec(), info))
                    }
                }
            }
            _ => None,
        }
    }

    /// Decrypted content may itself be signed (S/MIME sign-then-encrypt): unwrap and combine.
    fn merge_inner(&self, inner: Vec<u8>, mut info: SecurityInfo, from: &str, depth: usize) -> (Vec<u8>, SecurityInfo) {
        match self.unwrap_entity(&inner, from, depth + 1) {
            Some((content, nested)) if nested.signature != "none" => {
                info.signature = nested.signature;
                info.signer = nested.signer;
                info.signer_email = nested.signer_email;
                info.signer_matches_from = nested.signer_matches_from;
                info.trusted = nested.trusted;
                info.fingerprint = nested.fingerprint;
                info.signed_at = nested.signed_at;
                info.error = info.error.or(nested.error);
                (content, info)
            }
            _ => (inner, info),
        }
    }

    /// Trusted S/MIME certificates of a correspondent.
    pub(crate) fn smime_certs_for(&self, email: &str) -> Vec<x509_cert::Certificate> {
        self.db(|s| s.keys_for("smime", email))
            .unwrap_or_default()
            .into_iter()
            .filter(|k| k.trusted)
            .filter_map(|k| smime::parse_cert(&k.public).ok())
            .collect()
    }

    pub(crate) fn user_roots(&self) -> Vec<x509_cert::Certificate> {
        self.db(|s| s.user_certs()).unwrap_or_default().iter().filter_map(|d| smime::parse_cert(d).ok()).collect()
    }

    fn smime_sig_info(&self, info: &mut SecurityInfo, r: &smime::SigResult, from: &str) {
        info.signature = if r.valid { "valid" } else if r.signer.is_none() { "unknown" } else { "invalid" }.into();
        info.signed_at = r.signed_at;
        info.chain = r.certs.clone();
        let Some(cert) = r.signer.as_ref().and_then(|d| smime::parse_cert(d).ok()) else { return };
        let ci = smime::info(&cert);
        info.signer = Some(ci.subject.clone());
        info.signer_matches_from = ci.emails.iter().any(|e| e == from);
        info.signer_email = ci.emails.iter().find(|e| *e == from).or(ci.emails.first()).cloned();
        info.fingerprint = Some(ci.fingerprint.clone());
        info.trusted = r.trusted_chain || self.db(|s| s.key_trusted("smime", &ci.fingerprint)).unwrap_or(false);
        // Like Outlook: keep the sender's certificate so replies can be encrypted.
        if r.valid {
            let der = smime::cert_der(&cert);
            for e in &ci.emails {
                let _ = self.db(|s| s.key_upsert("smime", &ci.fingerprint, e, &ci.subject, &der, None, Some(ci.not_before), Some(ci.not_after), "signed-mail", r.trusted_chain));
            }
        }
    }

    fn pgp_sig_info(&self, info: &mut SecurityInfo, check: pgpmail::SigCheck, from: &str) {
        match check {
            pgpmail::SigCheck::None => info.signature = "none".into(),
            pgpmail::SigCheck::Invalid => info.signature = "invalid".into(),
            pgpmail::SigCheck::UnknownKey(_) => info.signature = "unknown".into(),
            pgpmail::SigCheck::Valid(fp) => {
                info.signature = "valid".into();
                // Only keys bound to the From address are used, so a valid signature matches it.
                info.signer_matches_from = true;
                info.signer_email = Some(from.to_string());
                info.signer = self
                    .db(|s| s.key_public("pgp", &fp))
                    .ok()
                    .flatten()
                    .and_then(|p| pgpmail::parse_public(&p).ok())
                    .and_then(|k| k.first().and_then(|k| pgpmail::info(k).user_ids.first().cloned()));
                info.trusted = self.db(|s| s.key_trusted("pgp", &fp)).unwrap_or(false);
                info.fingerprint = Some(fp);
            }
        }
    }
}

// ── Web Key Directory (draft-koch-openpgp-webkey-service) ───────────────────

pub fn zbase32(data: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ybndrfg8ejkmcpqxot1uwisza345h769";
    let mut out = String::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for &b in data {
        buf = (buf << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            out.push(ALPHABET[((buf >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buf << (5 - bits)) & 31) as usize] as char);
    }
    out
}

pub fn wkd_urls(email: &str) -> Option<[String; 2]> {
    use sha1::Digest;
    let (local, domain) = email.rsplit_once('@')?;
    let domain = domain.to_lowercase();
    if domain.is_empty() || local.is_empty() || !domain.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return None;
    }
    let hash = zbase32(&sha1::Sha1::digest(local.to_lowercase().as_bytes()));
    let l: String = local.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    Some([
        format!("https://openpgpkey.{domain}/.well-known/openpgpkey/{domain}/hu/{hash}?l={l}"),
        format!("https://{domain}/.well-known/openpgpkey/hu/{hash}?l={l}"),
    ])
}

async fn wkd_lookup(email: &str) -> Option<Vec<u8>> {
    let client = crate::tls::http_client(std::time::Duration::from_secs(6));
    for url in wkd_urls(email)? {
        if let Ok(r) = client.get(&url).send().await {
            if r.status().is_success() {
                if let Ok(b) = r.bytes().await {
                    if !b.is_empty() {
                        return Some(b.to_vec());
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wkd_hash_matches_the_spec_example() {
        let urls = wkd_urls("Joe.Doe@Example.ORG").unwrap();
        assert_eq!(urls[0], "https://openpgpkey.example.org/.well-known/openpgpkey/example.org/hu/iy9q119eutrkn8s1mk4r39qejnbu3n5q?l=Joe.Doe");
        assert_eq!(urls[1], "https://example.org/.well-known/openpgpkey/hu/iy9q119eutrkn8s1mk4r39qejnbu3n5q?l=Joe.Doe");
    }

    use crate::model::{AccountConfig, Protection, Security, ServerConfig};
    use std::sync::Arc;

    fn engine(email: &str) -> (MailEngine, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let e = MailEngine::open(dir.path(), Arc::new(|_: &str, _: &str| {}), Arc::new(|_: &crate::NewMailAlert| {})).unwrap();
        let srv = ServerConfig { host: "mail.example".into(), port: 993, security: Security::Tls };
        let cfg = AccountConfig {
            email: email.into(),
            display_name: email.split('@').next().unwrap().into(),
            provider: "generic".into(),
            username: email.into(),
            imap: srv.clone(),
            smtp: srv,
            dav_url: String::new(),
            protocol: "imap".into(),
        };
        e.db(|s| s.insert_account("acc", &cfg)).unwrap();
        (e, dir)
    }

    fn mail(to: &str, sign: bool, encrypt: bool, method: &str) -> OutgoingMessage {
        OutgoingMessage {
            account_id: "acc".into(),
            to: vec![Address { name: String::new(), email: to.into() }],
            cc: vec![],
            bcc: vec![],
            subject: "Contract".into(),
            html: "<p>Salut, contractul e atașat.</p>".into(),
            text: "Salut, contractul e atașat.".into(),
            in_reply_to: None,
            references: vec![],
            attachments: vec![],
            high_importance: false,
            read_receipt: false,
            reply_to_message: None,
            draft_id: None,
            ics: None,
            security: Some(Protection { sign, encrypt, method: Some(method.into()) }),
            voting: vec![],
            recall_of: None,
            extra_headers: vec![],
        }
    }

    fn send(e: &MailEngine, m: &OutgoingMessage) -> Vec<u8> {
        let acc = e.account_of("acc").unwrap();
        e.build_outgoing(&acc, m).unwrap().formatted()
    }

    /// What the receiving server adds after checking the sender's domain.
    fn received(raw: &[u8], dkim: &str) -> Vec<u8> {
        let mut out = format!("Authentication-Results: mx.firma.ro; spf=pass smtp.mailfrom=firma.ro; dkim={dkim} header.d=firma.ro; dmarc={dkim} header.from=firma.ro\r\n").into_bytes();
        out.extend_from_slice(raw);
        out
    }

    fn text_of(inner: &[u8]) -> String {
        crate::parse::body(inner).and_then(|b| b.text).unwrap_or_default()
    }

    fn p12(email: &str) -> Vec<u8> {
        let id = smime::tests::identity(email);
        let key = p12_keystore::PrivateKey::from_der(&id.key.to_pkcs8_der().unwrap()).unwrap();
        let cert = p12_keystore::Certificate::from_der(&smime::cert_der(&id.cert)).unwrap();
        let mut ks = p12_keystore::KeyStore::new();
        ks.add_entry("me", p12_keystore::KeyStoreEntry::PrivateKeyChain(p12_keystore::PrivateKeyChain::new(vec![1u8], key, vec![cert])));
        ks.writer("parola").write().unwrap()
    }

    #[test]
    fn smime_between_two_engines() {
        let (alice, _d1) = engine("alice@firma.ro");
        let (bob, _d2) = engine("bob@firma.ro");
        let pa = p12("alice@firma.ro");
        assert_eq!(alice.crypto_import(&pa, "alice.p12", None).unwrap_err().to_string(), "password-required");
        let k = alice.crypto_import(&pa, "alice.p12", Some("parola")).unwrap();
        assert!(k[0].own && k[0].kind == "smime");
        bob.crypto_import(&p12("bob@firma.ro"), "bob.pfx", Some("parola")).unwrap();
        assert!(alice.crypto_settings("acc").unwrap().smime.is_some(), "own certificate picked automatically");

        // Alice signs; Bob verifies and keeps her certificate.
        let raw = send(&alice, &mail("bob@firma.ro", true, false, "smime"));
        assert!(String::from_utf8_lossy(&raw).contains("application/pkcs7-signature"));
        let (inner, info) = bob.open_secure(&raw).unwrap();
        assert_eq!((info.method.as_str(), info.signature.as_str(), info.encrypted), ("smime", "valid", false));
        assert!(info.signer_matches_from && !info.trusted);
        assert!(text_of(&inner).contains("contractul"));

        // Alice's certificate is self-signed: Bob can't encrypt to it until he verifies it.
        let acc = bob.account_of("acc").unwrap();
        let e = bob.build_outgoing(&acc, &mail("alice@firma.ro", false, true, "smime")).unwrap_err().to_string();
        assert!(e.contains("isn't verified"), "{e}");
        assert!(futures::executor::block_on(bob.crypto_recipients(&["alice@firma.ro".into()], false)).unwrap()[0].smime_unverified);
        bob.crypto_trust("smime", info.fingerprint.as_deref().unwrap(), true).unwrap();
        // Bob can't encrypt to someone without a certificate.
        let acc = bob.account_of("acc").unwrap();
        assert!(bob.build_outgoing(&acc, &mail("carol@x.ro", false, true, "smime")).unwrap_err().to_string().contains("carol@x.ro"));

        // Bob replies signed + encrypted; Alice opens it, and so would Bob's own Sent copy.
        let raw = send(&bob, &mail("alice@firma.ro", true, true, "smime"));
        assert!(String::from_utf8_lossy(&raw).contains("enveloped-data"));
        assert!(!String::from_utf8_lossy(&raw).contains("contractul"), "nothing readable on the wire");
        let (inner, info) = alice.open_secure(&raw).unwrap();
        assert!(info.encrypted && info.decrypted);
        assert_eq!(info.signature, "valid");
        assert!(text_of(&inner).contains("contractul"));
        assert!(bob.open_secure(&raw).unwrap().1.decrypted);
        // A third party can't open it.
        let (carol, _d3) = engine("carol@x.ro");
        let (_, info) = carol.open_secure(&raw).unwrap();
        assert!(info.encrypted && !info.decrypted && info.error.is_some());
    }

    #[test]
    fn openpgp_with_autocrypt_between_two_engines() {
        let (alice, _d1) = engine("alice@firma.ro");
        let (bob, _d2) = engine("bob@firma.ro");
        alice.crypto_generate_pgp("acc").unwrap();
        bob.crypto_generate_pgp("acc").unwrap();

        // Alice signs; her key travels in the Autocrypt header.
        let raw = send(&alice, &mail("bob@firma.ro", true, false, "pgp"));
        assert!(String::from_utf8_lossy(&raw).contains("Autocrypt: addr=alice@firma.ro"));
        assert_eq!(bob.open_secure(&raw).unwrap().1.signature, "unknown");
        bob.collect_autocrypt(&received(&raw, "fail"));
        assert_eq!(bob.open_secure(&raw).unwrap().1.signature, "unknown", "no key from mail that failed DKIM");
        bob.collect_autocrypt(&received(&raw, "pass"));
        let (inner, info) = bob.open_secure(&raw).unwrap();
        assert_eq!((info.method.as_str(), info.signature.as_str()), ("pgp", "valid"));
        assert!(!info.trusted, "Autocrypt keys are not verified");
        assert!(text_of(&inner).contains("contractul"));

        // Bob encrypts back with the collected key.
        let raw = send(&bob, &mail("alice@firma.ro", true, true, "pgp"));
        assert!(String::from_utf8_lossy(&raw).contains("multipart/encrypted"));
        alice.collect_autocrypt(&received(&raw, "pass"));
        let (inner, info) = alice.open_secure(&raw).unwrap();
        assert!(info.encrypted && info.decrypted);
        assert_eq!(info.signature, "valid");
        assert!(text_of(&inner).contains("contractul"));
        assert!(bob.open_secure(&raw).unwrap().1.decrypted, "Sent copy readable by the sender");

        // Export / import of a public key, and trust.
        let fp = alice.crypto_settings("acc").unwrap().pgp.unwrap();
        let (name, data) = alice.crypto_export("pgp", &fp).unwrap();
        assert!(name.ends_with(".asc"));
        let (carol, _d3) = engine("carol@x.ro");
        let k = carol.crypto_import(&data, &name, None).unwrap();
        assert!(k[0].trusted && !k[0].own && k[0].email == "alice@firma.ro");
    }

    #[test]
    fn encryption_sets_itself_up() {
        let (alice, _d1) = engine("alice@firma.ro");
        let (bob, _d2) = engine("bob@firma.ro");
        // A key per account without the user doing anything, only once.
        assert!(alice.crypto_auto_setup("acc").unwrap());
        assert!(bob.crypto_auto_setup("acc").unwrap());
        let st = alice.crypto_settings("acc").unwrap();
        assert!(st.pgp.is_some() && st.autocrypt && st.encrypt_auto);
        let fp = st.pgp.clone().unwrap();
        alice.crypto_delete("pgp", &fp).unwrap();
        assert!(!alice.crypto_auto_setup("acc").unwrap(), "a key the user deleted isn't made again");
        alice.crypto_generate_pgp("acc").unwrap();

        // An ordinary first mail carries Alice's key; Bob now knows he can encrypt to her.
        let mut first = mail("bob@firma.ro", false, false, "pgp");
        first.security = None;
        let raw = send(&alice, &first);
        assert!(String::from_utf8_lossy(&raw).contains("Autocrypt: addr=alice@firma.ro"));
        bob.collect_autocrypt(&received(&raw, "pass"));
        let rt = tokio::runtime::Runtime::new().unwrap();
        let keys = rt.block_on(bob.crypto_recipients(&["alice@firma.ro".into()], false)).unwrap();
        assert!(keys[0].pgp, "Alice's key came with her mail");

        // Bob's reply is encrypted (what Compose does on its own when every recipient has a key).
        let raw = send(&bob, &mail("alice@firma.ro", false, true, "pgp"));
        assert!(String::from_utf8_lossy(&raw).contains("multipart/encrypted"));
        let (inner, info) = alice.open_secure(&raw).unwrap();
        assert!(info.encrypted && info.decrypted);
        assert!(text_of(&inner).contains("contractul"));
    }

    /// Interop with OpenSSL (S/MIME as in Outlook/Thunderbird) and GnuPG. Needs fixtures made by
    /// the tools (see docs/security.md): CLEAR_INTEROP=<dir> cargo test interop -- --ignored
    #[test]
    #[ignore]
    fn interop_with_openssl_and_gnupg() {
        let dir = std::path::PathBuf::from(std::env::var("CLEAR_INTEROP").expect("set CLEAR_INTEROP"));
        let rd = |f: &str| std::fs::read(dir.join(f)).unwrap();
        let (e, _d) = engine("clear@test.ro");
        e.crypto_import(&rd("rk.p12"), "rk.p12", Some("parola")).expect("OpenSSL 3 .p12 (AES)");
        e.crypto_import(&rd("rk-legacy.pfx"), "rk-legacy.pfx", Some("parola")).expect("legacy .pfx (3DES/RC2, like Windows)");
        e.crypto_import(&rd("ext.crt"), "ext.crt", None).unwrap();
        assert_eq!(e.crypto_import(&rd("rk-secret.asc"), "rk.asc", None).unwrap_err().to_string(), "password-required");
        e.crypto_import(&rd("rk-secret.asc"), "rk.asc", Some("pgp-parola")).expect("GnuPG secret key");
        e.crypto_import(&rd("ext.asc"), "ext.asc", None).unwrap();

        for (f, encrypted, method) in [
            ("smime-in-signed.eml", false, "smime"),
            ("smime-in-opaque.eml", false, "smime"),
            ("smime-in-enc.eml", true, "smime"),
            ("pgp-in-signed.eml", false, "pgp"),
            ("pgp-in-enc.eml", true, "pgp"),
        ] {
            let (inner, info) = e.open_secure(&rd(f)).unwrap_or_else(|| panic!("{f}: not recognised"));
            assert_eq!(info.method, method, "{f}");
            assert_eq!(info.encrypted, encrypted, "{f}");
            if encrypted {
                assert!(info.decrypted, "{f}: {:?}", info.error);
            }
            assert_eq!(info.signature, "valid", "{f}: {:?}", info);
            assert!(info.signer_matches_from, "{f}");
            assert!(text_of(&inner).contains("Salut"), "{f}: {}", text_of(&inner));
        }

        let w = |f: &str, b: &[u8]| std::fs::write(dir.join(f), b).unwrap();
        w("out-smime.eml", &send(&e, &mail("ext@test.ro", true, true, "smime")));
        w("out-smime-signed.eml", &send(&e, &mail("ext@test.ro", true, false, "smime")));
        w("out-pgp.eml", &send(&e, &mail("extpgp@test.ro", true, true, "pgp")));
        let raw = send(&e, &mail("extpgp@test.ro", true, false, "pgp"));
        let msg = MessageParser::default().parse(&raw).unwrap();
        let root = msg.root().root_part();
        let b = root.content_type().unwrap().attribute("boundary").unwrap().to_string();
        w("out-pgp-signed.data", &signed_part(&raw, &b).unwrap());
        w("out-pgp-signed.sig", &root.children().nth(1).unwrap().decoded());
        w("out-pgp-signed.eml", &raw);
    }

    #[test]
    fn signed_part_is_exactly_what_was_signed() {
        let inner = b"Content-Type: text/plain\r\n\r\nSalut\r\n";
        let (ct, body) = signed_mime("application/pgp-signature", "pgp-sha256", inner, "Content-Type: application/pgp-signature", "SIG");
        let b = ct.split("boundary=\"").nth(1).unwrap().trim_end_matches('"');
        assert_eq!(signed_part(body.as_bytes(), b).unwrap(), inner);
        // LF-only storage is canonicalised.
        assert_eq!(signed_part(body.replace("\r\n", "\n").as_bytes(), b).unwrap(), inner);
        assert_eq!(crlf(b"a\r\r\nb\nc\r\nd\re"), b"a\r\nb\r\nc\r\nd\re");
    }
}
