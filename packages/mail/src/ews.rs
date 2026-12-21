//! Exchange accounts through Exchange Web Services (EWS): Exchange Server 2013 / 2016 / 2019 / SE kept by a
//! company itself ("on-premises"), where IMAP and SMTP are usually switched off and only HTTPS (443) is open.
//! Microsoft 365 accounts keep using the Graph connector.
//!
//! Sign-in: Windows authentication (NTLMv2, [MS-NLMP]) with the TLS channel binding that Exchange's
//! "Extended Protection" asks for, or Basic when that is all the server offers. Nothing goes through a
//! server of ours: the app talks to the company's Exchange directly.
//!
//! The local store stays the same as for IMAP and JMAP: a folder per Exchange folder (path = the EWS folder
//! id) and one row per message. Each EWS item id gets a stable number in `ews_map`, used as the row's uid.
//! Sync: FindFolder, then SyncFolderItems per folder (newest 1,500 on first sync, like IMAP); messages are
//! fetched as MIME with GetItem. Flags: UpdateItem; moves: MoveItem; deletes: DeleteItem. Sending and
//! drafts: CreateItem with the MIME message (SendAndSaveCopy / SaveOnly).
use std::collections::HashMap;
use std::time::Duration;

use base64::Engine as _;
use rusqlite::{params, OptionalExtension};

use crate::caldav::{parse_xml, Node};
use crate::error::{MailError, Result};
use crate::model::{Account, AccountConfig, Address, Check};
use crate::store::NewMessage;
use crate::{parse, MailEngine};

const FIRST_SYNC: usize = 1500;
const BODY_LIMIT: i64 = 2 * 1024 * 1024;
pub const EWS_PATH: &str = "/EWS/Exchange.asmx";

fn err(e: impl std::fmt::Display) -> MailError {
    MailError::Net(format!("Exchange: {e}"))
}

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

// ───────────────────────────────────────────────────────────── NTLM ([MS-NLMP])

pub mod ntlm {
    use hmac::{Hmac, KeyInit, Mac};

    const UNICODE: u32 = 0x0000_0001;
    const REQUEST_TARGET: u32 = 0x0000_0004;
    const NTLM: u32 = 0x0000_0200;
    const ALWAYS_SIGN: u32 = 0x0000_8000;
    const EXTENDED_SESSION: u32 = 0x0008_0000;
    const TARGET_INFO: u32 = 0x0080_0000;
    const KEY_128: u32 = 0x2000_0000;
    const KEY_56: u32 = 0x8000_0000;
    const FLAGS: u32 = UNICODE | REQUEST_TARGET | NTLM | ALWAYS_SIGN | EXTENDED_SESSION | KEY_128 | KEY_56;

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    pub fn hmac_md5(key: &[u8], parts: &[&[u8]]) -> [u8; 16] {
        let mut m = <Hmac<md5::Md5> as KeyInit>::new_from_slice(key).expect("any key length");
        for p in parts {
            m.update(p);
        }
        m.finalize().into_bytes().into()
    }

    /// NTOWFv2: HMAC-MD5(MD4(password), UPPER(user) + domain).
    pub fn ntowf_v2(user: &str, domain: &str, password: &str) -> [u8; 16] {
        let nt = crate::ews::md4(&utf16(password));
        hmac_md5(&nt, &[&utf16(&(user.to_uppercase() + domain))])
    }

    /// Type 1 (NEGOTIATE), no domain or workstation.
    pub fn negotiate() -> Vec<u8> {
        let mut m = b"NTLMSSP\0".to_vec();
        m.extend(1u32.to_le_bytes());
        m.extend(FLAGS.to_le_bytes());
        m.extend([0u8; 16]);
        m
    }

    pub struct Challenge {
        pub server: [u8; 8],
        pub flags: u32,
        pub target_info: Vec<u8>,
    }

    pub fn parse_challenge(b: &[u8]) -> Option<Challenge> {
        if b.len() < 32 || &b[..8] != b"NTLMSSP\0" || u32::from_le_bytes(b[8..12].try_into().ok()?) != 2 {
            return None;
        }
        let flags = u32::from_le_bytes(b[20..24].try_into().ok()?);
        let server: [u8; 8] = b[24..32].try_into().ok()?;
        let target_info = if b.len() >= 48 {
            let len = u16::from_le_bytes([b[40], b[41]]) as usize;
            let off = u32::from_le_bytes(b[44..48].try_into().ok()?) as usize;
            b.get(off..off + len).map(|s| s.to_vec()).unwrap_or_default()
        } else {
            vec![]
        };
        Some(Challenge { server, flags, target_info })
    }

    /// AV pairs (id, value) without the terminating MsvAvEOL.
    fn av_pairs(mut b: &[u8]) -> Vec<(u16, Vec<u8>)> {
        let mut out = vec![];
        while b.len() >= 4 {
            let id = u16::from_le_bytes([b[0], b[1]]);
            let len = u16::from_le_bytes([b[2], b[3]]) as usize;
            if id == 0 || b.len() < 4 + len {
                break;
            }
            out.push((id, b[4..4 + len].to_vec()));
            b = &b[4 + len..];
        }
        out
    }

    /// The client's blob ("temp" in [MS-NLMP] 3.3.2) with the server's AV pairs plus channel binding and SPN.
    pub fn client_blob(target_info: &[u8], time: u64, client: [u8; 8], cbt: Option<[u8; 16]>, spn: Option<&str>) -> Vec<u8> {
        let mut pairs = av_pairs(target_info);
        if let Some(c) = cbt {
            pairs.retain(|p| p.0 != 10);
            pairs.push((10, c.to_vec()));
        }
        if let Some(s) = spn {
            pairs.retain(|p| p.0 != 9);
            pairs.push((9, utf16(s)));
        }
        let mut blob = vec![1, 1, 0, 0, 0, 0, 0, 0];
        blob.extend(time.to_le_bytes());
        blob.extend(client);
        blob.extend([0u8; 4]);
        for (id, v) in &pairs {
            blob.extend(id.to_le_bytes());
            blob.extend((v.len() as u16).to_le_bytes());
            blob.extend(v);
        }
        blob.extend([0u8; 4]); // MsvAvEOL
        blob.extend([0u8; 4]);
        blob
    }

    /// Type 3 (AUTHENTICATE). `user` may be "DOMAIN\user", "user@domain" (UPN) or a plain name.
    pub fn authenticate(ch: &Challenge, login: &str, password: &str, cbt: Option<[u8; 16]>, spn: Option<&str>) -> Vec<u8> {
        let (domain, user) = match login.split_once('\\') {
            Some((d, u)) => (d.to_string(), u.to_string()),
            None => (String::new(), login.to_string()),
        };
        let key = ntowf_v2(&user, &domain, password);
        let mut client = [0u8; 8];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut client);
        let server_time = av_pairs(&ch.target_info).into_iter().find(|p| p.0 == 7).and_then(|p| p.1.try_into().ok()).map(u64::from_le_bytes);
        let time = server_time.unwrap_or_else(|| {
            let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() / 100).unwrap_or(0) as u64;
            unix + 116_444_736_000_000_000
        });
        let blob = client_blob(&ch.target_info, time, client, cbt, spn);
        let proof = hmac_md5(&key, &[&ch.server, &blob]);
        let mut nt = proof.to_vec();
        nt.extend(&blob);
        // With a server timestamp the LM response must be zeros ([MS-NLMP] 3.1.5.1.2).
        let lm = if server_time.is_some() {
            vec![0u8; 24]
        } else {
            let mut l = hmac_md5(&key, &[&ch.server, &client]).to_vec();
            l.extend(client);
            l
        };
        let flags = (FLAGS & ch.flags) | UNICODE | NTLM | if ch.flags & TARGET_INFO != 0 { TARGET_INFO } else { 0 };
        let (d, u, w) = (utf16(&domain), utf16(&user), Vec::<u8>::new());
        let mut payload_off = 64u32;
        let mut head = b"NTLMSSP\0".to_vec();
        head.extend(3u32.to_le_bytes());
        let mut payload = vec![];
        let mut field = |head: &mut Vec<u8>, data: &[u8]| {
            head.extend((data.len() as u16).to_le_bytes());
            head.extend((data.len() as u16).to_le_bytes());
            head.extend(payload_off.to_le_bytes());
            payload_off += data.len() as u32;
            payload.extend_from_slice(data);
        };
        // Field order in the header: LM, NT, domain, user, workstation, session key.
        // Payload order follows the offsets assigned here.
        field(&mut head, &lm);
        field(&mut head, &nt);
        field(&mut head, &d);
        field(&mut head, &u);
        field(&mut head, &w);
        field(&mut head, &[]);
        head.extend(flags.to_le_bytes());
        head.extend(payload);
        head
    }

    /// MsvAvChannelBindings: MD5 of gss_channel_bindings_struct with "tls-server-end-point:" + certificate hash
    /// (RFC 5929), so Exchange's Extended Protection accepts the sign-in.
    pub fn channel_binding(cert_der: &[u8]) -> [u8; 16] {
        use md5::Digest;
        let hash = super::cert_hash(cert_der);
        let mut app = b"tls-server-end-point:".to_vec();
        app.extend(hash);
        let mut s = vec![0u8; 16]; // initiator / acceptor address types and lengths: all zero
        s.extend((app.len() as u32).to_le_bytes());
        s.extend(app);
        md5::Md5::digest(&s).into()
    }
}

/// MD4 (RFC 1320), only for the NT hash of NTLM.
pub fn md4(data: &[u8]) -> [u8; 16] {
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend(bits.to_le_bytes());
    let (mut a, mut b, mut c, mut d) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks(64) {
        let x: Vec<u32> = chunk.chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let (aa, bb, cc, dd) = (a, b, c, d);
        let f = |x: u32, y: u32, z: u32| (x & y) | (!x & z);
        let g = |x: u32, y: u32, z: u32| (x & y) | (x & z) | (y & z);
        let h = |x: u32, y: u32, z: u32| x ^ y ^ z;
        for &i in &[0usize, 4, 8, 12] {
            a = a.wrapping_add(f(b, c, d)).wrapping_add(x[i]).rotate_left(3);
            d = d.wrapping_add(f(a, b, c)).wrapping_add(x[i + 1]).rotate_left(7);
            c = c.wrapping_add(f(d, a, b)).wrapping_add(x[i + 2]).rotate_left(11);
            b = b.wrapping_add(f(c, d, a)).wrapping_add(x[i + 3]).rotate_left(19);
        }
        for &i in &[0usize, 1, 2, 3] {
            let k = 0x5a827999u32;
            a = a.wrapping_add(g(b, c, d)).wrapping_add(x[i]).wrapping_add(k).rotate_left(3);
            d = d.wrapping_add(g(a, b, c)).wrapping_add(x[i + 4]).wrapping_add(k).rotate_left(5);
            c = c.wrapping_add(g(d, a, b)).wrapping_add(x[i + 8]).wrapping_add(k).rotate_left(9);
            b = b.wrapping_add(g(c, d, a)).wrapping_add(x[i + 12]).wrapping_add(k).rotate_left(13);
        }
        for &i in &[0usize, 2, 1, 3] {
            let k = 0x6ed9eba1u32;
            a = a.wrapping_add(h(b, c, d)).wrapping_add(x[i]).wrapping_add(k).rotate_left(3);
            d = d.wrapping_add(h(a, b, c)).wrapping_add(x[i + 8]).wrapping_add(k).rotate_left(9);
            c = c.wrapping_add(h(d, a, b)).wrapping_add(x[i + 4]).wrapping_add(k).rotate_left(11);
            b = b.wrapping_add(h(c, d, a)).wrapping_add(x[i + 12]).wrapping_add(k).rotate_left(15);
        }
        a = a.wrapping_add(aa);
        b = b.wrapping_add(bb);
        c = c.wrapping_add(cc);
        d = d.wrapping_add(dd);
    }
    let mut out = [0u8; 16];
    for (i, v) in [a, b, c, d].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

/// RFC 5929 certificate hash: the certificate's own signature hash, SHA-256 for MD5/SHA-1 (and unknown ones).
pub fn cert_hash(der: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    const SHA384: [&[u8]; 2] = [&[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0C], &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x03]];
    const SHA512: [&[u8]; 2] = [&[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0D], &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x04]];
    let oid = sig_alg_oid(der).unwrap_or_default();
    if SHA384.iter().any(|o| *o == oid.as_slice()) {
        sha2::Sha384::digest(der).to_vec()
    } else if SHA512.iter().any(|o| *o == oid.as_slice()) {
        sha2::Sha512::digest(der).to_vec()
    } else {
        sha2::Sha256::digest(der).to_vec()
    }
}

/// DER: (tag, content, rest).
fn der_next(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *b.first()?;
    let first = *b.get(1)? as usize;
    let (len, hdr) = if first < 0x80 {
        (first, 2)
    } else {
        let n = first & 0x7f;
        if n == 0 || n > 4 {
            return None;
        }
        let mut l = 0usize;
        for i in 0..n {
            l = (l << 8) | *b.get(2 + i)? as usize;
        }
        (l, 2 + n)
    };
    let content = b.get(hdr..hdr + len)?;
    Some((tag, content, &b[hdr + len..]))
}

/// The OID of Certificate.signatureAlgorithm (the outer one).
fn sig_alg_oid(der: &[u8]) -> Option<Vec<u8>> {
    let (_, cert, _) = der_next(der)?;
    let (_, _tbs, rest) = der_next(cert)?;
    let (_, alg, _) = der_next(rest)?;
    let (tag, oid, _) = der_next(alg)?;
    (tag == 0x06).then(|| oid.to_vec())
}

// ───────────────────────────────────────────────────────────── client

/// A signed-in connection to one Exchange server.
pub struct Ews {
    client: reqwest::Client,
    url: String,
    user: String,
    pass: String,
    basic: bool,
    lock: tokio::sync::Mutex<()>,
}

pub fn ews_url(host: &str, port: u16) -> String {
    let host = host.trim().trim_end_matches('/');
    if host.starts_with("https://") || host.starts_with("http://") {
        return if host.to_ascii_lowercase().ends_with(".asmx") { host.to_string() } else { format!("{host}{EWS_PATH}") };
    }
    if port == 443 || port == 0 { format!("https://{host}{EWS_PATH}") } else { format!("https://{host}:{port}{EWS_PATH}") }
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .use_preconfigured_tls((*crate::tls::client_config()).clone())
        .tls_info(true)
        .timeout(Duration::from_secs(120))
        .pool_max_idle_per_host(1)
        .user_agent(concat!("ClearMail/", env!("CARGO_PKG_VERSION")))
        .build()
        .unwrap_or_default()
}

fn auth_schemes(resp: &reqwest::Response) -> Vec<String> {
    resp.headers().get_all("www-authenticate").iter().filter_map(|v| v.to_str().ok()).map(|s| s.trim().to_string()).collect()
}

fn soap(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/" xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types" xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages"><soap:Header><t:RequestServerVersion Version="Exchange2013_SP1"/></soap:Header><soap:Body>{body}</soap:Body></soap:Envelope>"#
    )
}

impl Ews {
    /// Sign in (checked with a GetFolder of the Inbox).
    pub async fn connect(host: &str, port: u16, user: &str, pass: &str) -> Result<Self> {
        let e = Ews { client: http_client(), url: ews_url(host, port), user: user.into(), pass: pass.into(), basic: false, lock: Default::default() };
        let mut e = e;
        e.basic = e.probe_basic().await?;
        e.call(r#"<m:GetFolder><m:FolderShape><t:BaseShape>IdOnly</t:BaseShape></m:FolderShape><m:FolderIds><t:DistinguishedFolderId Id="inbox"/></m:FolderIds></m:GetFolder>"#).await?;
        Ok(e)
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Ask the server which sign-in it wants: true = Basic only.
    async fn probe_basic(&self) -> Result<bool> {
        let resp = self.client.get(&self.url).send().await.map_err(net)?;
        let status = resp.status().as_u16();
        let schemes = auth_schemes(&resp);
        let _ = resp.bytes().await;
        if status == 404 {
            return Err(err(format!("no Exchange Web Services at {}", self.url)));
        }
        let has = |s: &str| schemes.iter().any(|x| x.to_ascii_lowercase().starts_with(s));
        Ok(!has("ntlm") && !has("negotiate") && has("basic"))
    }

    /// One SOAP request; returns the parsed response body.
    pub async fn call(&self, body: &str) -> Result<Node> {
        let _g = self.lock.lock().await;
        let envelope = soap(body);
        let resp = if self.basic {
            self.client
                .post(&self.url)
                .basic_auth(&self.user, Some(&self.pass))
                .header("content-type", "text/xml; charset=utf-8")
                .body(envelope)
                .send()
                .await
                .map_err(net)?
        } else {
            self.ntlm_post(envelope).await?
        };
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(net)?;
        if status == 401 {
            return Err(MailError::Other("authentication failed: Exchange did not accept the user name or password".into()));
        }
        let root = parse_xml(&text).ok_or_else(|| err(format!("unreadable answer (HTTP {status})")))?;
        if let Some(f) = root.find("Fault") {
            let msg = f.text_of("Message").or_else(|| f.text_of("faultstring")).unwrap_or_else(|| "SOAP fault".into());
            return Err(err(msg));
        }
        if status >= 400 {
            return Err(err(format!("HTTP {status}")));
        }
        let b = root.find("Body").cloned().ok_or_else(|| err("answer without a body"))?;
        // A request with one item: its error is the request's error.
        let mut msgs = vec![];
        b.find_all_suffix("ResponseMessage", &mut msgs);
        if msgs.len() == 1 && msgs[0].attr("ResponseClass") == Some("Error") {
            return Err(response_error(msgs[0]));
        }
        Ok(b)
    }

    /// NTLM over one kept-alive connection: NEGOTIATE → CHALLENGE → AUTHENTICATE with the request.
    async fn ntlm_post(&self, envelope: String) -> Result<reqwest::Response> {
        let b64 = base64::engine::general_purpose::STANDARD;
        let first = self
            .client
            .post(&self.url)
            .header("authorization", format!("NTLM {}", b64.encode(ntlm::negotiate())))
            .header("content-type", "text/xml; charset=utf-8")
            .header("content-length", "0")
            .body("")
            .send()
            .await
            .map_err(net)?;
        if first.status().is_success() {
            // Already signed in on this connection.
            return self.client.post(&self.url).header("content-type", "text/xml; charset=utf-8").body(envelope).send().await.map_err(net);
        }
        let cert = first.extensions().get::<reqwest::tls::TlsInfo>().and_then(|i| i.peer_certificate()).map(|c| c.to_vec());
        let challenge = auth_schemes(&first)
            .into_iter()
            .find_map(|h| h.strip_prefix("NTLM ").map(|s| s.trim().to_string()))
            .and_then(|s| b64.decode(s).ok())
            .and_then(|b| ntlm::parse_challenge(&b));
        let _ = first.bytes().await; // free the connection for the next step
        let ch = challenge.ok_or_else(|| err("the server did not start Windows sign-in (NTLM)"))?;
        let host = reqwest::Url::parse(&self.url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default();
        let spn = format!("HTTP/{host}");
        let msg = ntlm::authenticate(&ch, &self.user, &self.pass, cert.as_deref().map(ntlm::channel_binding), Some(&spn));
        self.client
            .post(&self.url)
            .header("authorization", format!("NTLM {}", b64.encode(msg)))
            .header("content-type", "text/xml; charset=utf-8")
            .body(envelope)
            .send()
            .await
            .map_err(net)
    }
}

fn net(e: reqwest::Error) -> MailError {
    let mut msg = e.to_string();
    let mut src = std::error::Error::source(&e);
    while let Some(s) = src {
        msg = format!("{msg}: {s}");
        src = s.source();
    }
    MailError::Net(msg)
}

fn response_error(n: &Node) -> MailError {
    let code = n.text_of("ResponseCode").unwrap_or_default();
    let text = n.text_of("MessageText").unwrap_or_default();
    err(if text.is_empty() { code } else { format!("{text} ({code})") })
}

trait NodeExt {
    fn attr(&self, name: &str) -> Option<&str>;
    fn find_all_suffix<'a>(&'a self, suffix: &str, out: &mut Vec<&'a Node>);
}

impl NodeExt for Node {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.0 == name).map(|a| a.1.as_str())
    }
    fn find_all_suffix<'a>(&'a self, suffix: &str, out: &mut Vec<&'a Node>) {
        if self.name.ends_with(suffix) && self.name != suffix {
            out.push(self);
        }
        for c in &self.children {
            c.find_all_suffix(suffix, out);
        }
    }
}

/// An EWS item as the sync sees it.
#[derive(Debug, Clone, Default)]
pub struct Item {
    pub id: String,
    pub received: i64,
    pub size: i64,
    pub read: bool,
    pub flagged: bool,
    pub answered: bool,
    pub subject: String,
    pub from: Option<Address>,
    pub message_id: String,
    pub has_attachments: bool,
}

fn parse_time(s: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(s).map(|d| d.timestamp()).unwrap_or(0)
}

fn item_from(n: &Node) -> Item {
    let last_verb = n
        .children
        .iter()
        .filter(|c| c.name == "ExtendedProperty")
        .find(|c| c.find("ExtendedFieldURI").and_then(|u| u.attr("PropertyTag")).is_some_and(|t| t.eq_ignore_ascii_case("0x1081")))
        .and_then(|c| c.text_of("Value"))
        .and_then(|v| v.parse::<i32>().ok());
    Item {
        id: n.find("ItemId").and_then(|i| i.attr("Id")).unwrap_or_default().to_string(),
        received: n.text_of("DateTimeReceived").map(|s| parse_time(&s)).unwrap_or(0),
        size: n.text_of("Size").and_then(|s| s.parse().ok()).unwrap_or(0),
        read: n.text_of("IsRead").is_none_or(|v| v == "true"),
        flagged: n.find("Flag").and_then(|f| f.text_of("FlagStatus")).is_some_and(|s| s == "Flagged"),
        answered: matches!(last_verb, Some(102 | 103)),
        subject: n.text_of("Subject").unwrap_or_default(),
        from: n.find("From").and_then(|f| f.find("Mailbox")).map(|m| Address { name: m.text_of("Name").unwrap_or_default(), email: m.text_of("EmailAddress").unwrap_or_default() }),
        message_id: n.text_of("InternetMessageId").unwrap_or_default(),
        has_attachments: n.text_of("HasAttachments").is_some_and(|v| v == "true"),
    }
}

/// Item elements of a response (Message, MeetingRequest, PostItem, …: anything with an ItemId child).
fn items_in(n: &Node) -> Vec<&Node> {
    let mut out = vec![];
    if let Some(items) = n.find("Items") {
        for c in &items.children {
            if c.child("ItemId").is_some() {
                out.push(c);
            }
        }
    }
    out
}

fn item_ids(ids: &[String]) -> String {
    ids.iter().map(|i| format!(r#"<t:ItemId Id="{}"/>"#, esc(i))).collect()
}

const ITEM_PROPS: &str = r#"<t:FieldURI FieldURI="message:IsRead"/><t:FieldURI FieldURI="item:Flag"/><t:FieldURI FieldURI="item:Size"/><t:FieldURI FieldURI="item:DateTimeReceived"/><t:FieldURI FieldURI="item:Subject"/><t:FieldURI FieldURI="message:From"/><t:FieldURI FieldURI="item:HasAttachments"/><t:FieldURI FieldURI="message:InternetMessageId"/><t:ExtendedFieldURI PropertyTag="0x1081" PropertyType="Integer"/>"#;

pub struct SyncPage {
    pub created: Vec<(String, i64)>,
    pub updated: Vec<String>,
    pub deleted: Vec<String>,
    pub read_changes: Vec<(String, bool)>,
    pub state: String,
    pub last: bool,
}

/// A folder from FindFolder: (id, parent id, name, class).
pub struct RemoteFolder {
    pub id: String,
    pub parent: String,
    pub name: String,
}

impl Ews {
    /// Mail folders under the mailbox root, plus the ids of the well-known ones.
    pub async fn folders(&self) -> Result<(String, Vec<RemoteFolder>, HashMap<String, String>)> {
        let r = self
            .call(r#"<m:FindFolder Traversal="Deep"><m:FolderShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties><t:FieldURI FieldURI="folder:DisplayName"/><t:FieldURI FieldURI="folder:FolderClass"/><t:FieldURI FieldURI="folder:ParentFolderId"/></t:AdditionalProperties></m:FolderShape><m:ParentFolderIds><t:DistinguishedFolderId Id="msgfolderroot"/></m:ParentFolderIds></m:FindFolder>"#)
            .await?;
        let mut out = vec![];
        if let Some(fs) = r.find("Folders") {
            for f in fs.children.iter().filter(|c| c.name == "Folder") {
                let class = f.text_of("FolderClass").unwrap_or_default();
                if !(class.is_empty() || class.starts_with("IPF.Note")) {
                    continue;
                }
                out.push(RemoteFolder {
                    id: f.find("FolderId").and_then(|i| i.attr("Id")).unwrap_or_default().into(),
                    parent: f.find("ParentFolderId").and_then(|i| i.attr("Id")).unwrap_or_default().into(),
                    name: f.text_of("DisplayName").unwrap_or_default(),
                });
            }
        }
        // Well-known folders, one at a time: an older server that doesn't know a name (e.g. "archive")
        // rejects the whole request otherwise.
        let mut known = HashMap::new();
        let mut root = String::new();
        for name in ["msgfolderroot", "inbox", "sentitems", "drafts", "deleteditems", "junkemail", "archive"] {
            let r = self
                .call(&format!(r#"<m:GetFolder><m:FolderShape><t:BaseShape>IdOnly</t:BaseShape></m:FolderShape><m:FolderIds><t:DistinguishedFolderId Id="{name}"/></m:FolderIds></m:GetFolder>"#))
                .await;
            if let Some(id) = r.ok().and_then(|r| r.find("FolderId").and_then(|i| i.attr("Id")).map(String::from)) {
                if name == "msgfolderroot" {
                    root = id;
                } else {
                    known.insert(id, name.to_string());
                }
            }
        }
        Ok((root, out, known))
    }

    pub async fn sync_items(&self, folder: &str, state: &str) -> Result<SyncPage> {
        let st = if state.is_empty() { String::new() } else { format!("<m:SyncState>{}</m:SyncState>", esc(state)) };
        let r = self
            .call(&format!(
                r#"<m:SyncFolderItems><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties><t:FieldURI FieldURI="item:DateTimeReceived"/></t:AdditionalProperties></m:ItemShape><m:SyncFolderId><t:FolderId Id="{}"/></m:SyncFolderId>{st}<m:MaxChangesReturned>512</m:MaxChangesReturned></m:SyncFolderItems>"#,
                esc(folder)
            ))
            .await?;
        let mut page = SyncPage {
            created: vec![],
            updated: vec![],
            deleted: vec![],
            read_changes: vec![],
            state: r.text_of("SyncState").unwrap_or_default(),
            last: r.text_of("IncludesLastItemInRange").is_none_or(|v| v == "true"),
        };
        if let Some(ch) = r.find("Changes") {
            for c in &ch.children {
                let id = c.find("ItemId").and_then(|i| i.attr("Id")).unwrap_or_default().to_string();
                if id.is_empty() {
                    continue;
                }
                match c.name.as_str() {
                    "Create" => page.created.push((id, c.text_of("DateTimeReceived").map(|s| parse_time(&s)).unwrap_or(0))),
                    "Update" => page.updated.push(id),
                    "Delete" => page.deleted.push(id),
                    "ReadFlagChange" => page.read_changes.push((id, c.text_of("IsRead").is_some_and(|v| v == "true"))),
                    _ => {}
                }
            }
        }
        Ok(page)
    }

    /// Properties of items (unknown or deleted ones are left out).
    pub async fn items(&self, ids: &[String]) -> Result<Vec<Item>> {
        let mut out = vec![];
        for chunk in ids.chunks(100) {
            let r = self
                .call(&format!(
                    r#"<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>{ITEM_PROPS}</t:AdditionalProperties></m:ItemShape><m:ItemIds>{}</m:ItemIds></m:GetItem>"#,
                    item_ids(chunk)
                ))
                .await;
            let r = match r {
                Ok(r) => r,
                Err(_) if chunk.len() == 1 => continue, // gone meanwhile
                Err(e) => return Err(e),
            };
            let mut msgs = vec![];
            r.find_all_suffix("ResponseMessage", &mut msgs);
            for m in msgs.into_iter().filter(|m| m.attr("ResponseClass") == Some("Success")) {
                for n in items_in(m) {
                    out.push(item_from(n));
                }
            }
        }
        Ok(out)
    }

    /// The whole message as MIME.
    pub async fn mime(&self, id: &str) -> Result<Vec<u8>> {
        let r = self
            .call(&format!(
                r#"<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:IncludeMimeContent>true</t:IncludeMimeContent></m:ItemShape><m:ItemIds>{}</m:ItemIds></m:GetItem>"#,
                item_ids(&[id.to_string()])
            ))
            .await?;
        let b = r.text_of("MimeContent").ok_or_else(|| err("message no longer on the server"))?;
        let clean: String = b.chars().filter(|c| !c.is_whitespace()).collect();
        base64::engine::general_purpose::STANDARD.decode(clean).map_err(err)
    }

    pub async fn set_flags(&self, ids: &[String], read: Option<bool>, flagged: Option<bool>, answered: bool) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut upd = String::new();
        if let Some(v) = read {
            upd.push_str(&format!(r#"<t:SetItemField><t:FieldURI FieldURI="message:IsRead"/><t:Message><t:IsRead>{v}</t:IsRead></t:Message></t:SetItemField>"#));
        }
        if let Some(v) = flagged {
            let s = if v { "Flagged" } else { "NotFlagged" };
            upd.push_str(&format!(r#"<t:SetItemField><t:FieldURI FieldURI="item:Flag"/><t:Message><t:Flag><t:FlagStatus>{s}</t:FlagStatus></t:Flag></t:Message></t:SetItemField>"#));
        }
        if answered {
            upd.push_str(r#"<t:SetItemField><t:ExtendedFieldURI PropertyTag="0x1081" PropertyType="Integer"/><t:Message><t:ExtendedProperty><t:ExtendedFieldURI PropertyTag="0x1081" PropertyType="Integer"/><t:Value>102</t:Value></t:ExtendedProperty></t:Message></t:SetItemField>"#);
        }
        if upd.is_empty() {
            return Ok(());
        }
        for chunk in ids.chunks(100) {
            let changes: String = chunk.iter().map(|i| format!(r#"<t:ItemChange><t:ItemId Id="{}"/><t:Updates>{upd}</t:Updates></t:ItemChange>"#, esc(i))).collect();
            self.call(&format!(r#"<m:UpdateItem MessageDisposition="SaveOnly" ConflictResolution="AutoResolve"><m:ItemChanges>{changes}</m:ItemChanges></m:UpdateItem>"#)).await?;
        }
        Ok(())
    }

    pub async fn move_items(&self, ids: &[String], to: &str) -> Result<()> {
        for chunk in ids.chunks(100) {
            self.call(&format!(r#"<m:MoveItem><m:ToFolderId><t:FolderId Id="{}"/></m:ToFolderId><m:ItemIds>{}</m:ItemIds></m:MoveItem>"#, esc(to), item_ids(chunk))).await?;
        }
        Ok(())
    }

    /// `soft` = into Deleted Items; otherwise gone for good.
    pub async fn delete_items(&self, ids: &[String], soft: bool) -> Result<()> {
        let kind = if soft { "MoveToDeletedItems" } else { "HardDelete" };
        for chunk in ids.chunks(100) {
            self.call(&format!(r#"<m:DeleteItem DeleteType="{kind}"><m:ItemIds>{}</m:ItemIds></m:DeleteItem>"#, item_ids(chunk))).await?;
        }
        Ok(())
    }

    /// Send a MIME message; Exchange keeps the copy in Sent Items. Bcc isn't in the MIME text, so it's added here.
    pub async fn send(&self, mime: &[u8], bcc: &[Address]) -> Result<()> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(mime);
        let bcc = if bcc.is_empty() {
            String::new()
        } else {
            let list: String = bcc.iter().map(|a| format!("<t:Mailbox><t:EmailAddress>{}</t:EmailAddress></t:Mailbox>", esc(&a.email))).collect();
            format!("<t:BccRecipients>{list}</t:BccRecipients>")
        };
        self.call(&format!(
            r#"<m:CreateItem MessageDisposition="SendAndSaveCopy"><m:SavedItemFolderId><t:DistinguishedFolderId Id="sentitems"/></m:SavedItemFolderId><m:Items><t:Message><t:MimeContent CharacterSet="UTF-8">{b64}</t:MimeContent>{bcc}</t:Message></m:Items></m:CreateItem>"#
        ))
        .await?;
        Ok(())
    }

    /// Save a MIME message in a folder as an unsent draft; returns its item id.
    pub async fn save_draft(&self, folder: &str, mime: &[u8]) -> Result<String> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(mime);
        // PR_MESSAGE_FLAGS = read | unsent, so Exchange (and Outlook) treat it as a draft.
        let r = self
            .call(&format!(
                r#"<m:CreateItem MessageDisposition="SaveOnly"><m:SavedItemFolderId><t:FolderId Id="{}"/></m:SavedItemFolderId><m:Items><t:Message><t:MimeContent CharacterSet="UTF-8">{b64}</t:MimeContent><t:ExtendedProperty><t:ExtendedFieldURI PropertyTag="0x0E07" PropertyType="Integer"/><t:Value>9</t:Value></t:ExtendedProperty></t:Message></m:Items></m:CreateItem>"#,
                esc(folder)
            ))
            .await?;
        Ok(r.find("ItemId").and_then(|i| i.attr("Id")).unwrap_or_default().to_string())
    }

    /// Items in a folder with this Internet Message-ID.
    pub async fn find_by_message_id(&self, folder: &str, message_id: &str) -> Result<Vec<String>> {
        let r = self
            .call(&format!(
                r#"<m:FindItem Traversal="Shallow"><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape></m:ItemShape><m:Restriction><t:IsEqualTo><t:FieldURI FieldURI="message:InternetMessageId"/><t:FieldURIOrConstant><t:Constant Value="{}"/></t:FieldURIOrConstant></t:IsEqualTo></m:Restriction><m:ParentFolderIds><t:FolderId Id="{}"/></m:ParentFolderIds></m:FindItem>"#,
                esc(message_id),
                esc(folder)
            ))
            .await?;
        let mut ids = vec![];
        let mut nodes = vec![];
        r.find_all("ItemId", &mut nodes);
        for n in nodes {
            if let Some(i) = n.attr("Id") {
                ids.push(i.to_string());
            }
        }
        Ok(ids)
    }
}

/// Is there an Exchange (EWS) server for this domain? Checked without signing in: the EWS address answers
/// "401, sign in" with Windows or Basic authentication. Returns the host.
pub async fn find_server(domain: &str) -> Option<String> {
    let client = crate::tls::http_client(Duration::from_secs(5));
    for host in [format!("mail.{domain}"), format!("autodiscover.{domain}"), format!("owa.{domain}"), format!("webmail.{domain}"), format!("exchange.{domain}"), domain.to_string()] {
        let Ok(resp) = client.get(format!("https://{host}{EWS_PATH}")).send().await else { continue };
        let ews = resp.headers().contains_key("x-owa-version")
            || (resp.status().as_u16() == 401 && auth_schemes(&resp).iter().any(|s| { let s = s.to_ascii_lowercase(); s.starts_with("ntlm") || s.starts_with("negotiate") }));
        if ews {
            return Some(host);
        }
    }
    None
}

// ───────────────────────────────────────────────────────────── engine

impl MailEngine {
    pub(crate) fn is_ews(&self, account_id: &str) -> bool {
        self.db(|s| s.account(account_id)).ok().flatten().is_some_and(|a| a.protocol == "ews")
    }

    pub(crate) async fn ews(&self, account_id: &str) -> Result<Ews> {
        let acc = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        let secret = self.credential(account_id).await?;
        Ews::connect(&acc.imap.host, acc.imap.port, &acc.username, &secret).await
    }

    pub(crate) async fn ews_test(&self, cfg: &AccountConfig, secret: &str) -> Vec<Check> {
        let t = std::time::Instant::now();
        let mut checks = vec![];
        match Ews::connect(&cfg.imap.host, cfg.imap.port, &cfg.username, secret).await {
            Ok(e) => {
                checks.push(Check { label: "ews-login".into(), ok: true, detail: e.url().to_string(), ms: t.elapsed().as_millis() });
                let t = std::time::Instant::now();
                match e.folders().await {
                    Ok((_, f, _)) => checks.push(Check { label: "imap-folders".into(), ok: true, detail: f.len().to_string(), ms: t.elapsed().as_millis() }),
                    Err(e) => checks.push(Check { label: "imap-folders".into(), ok: false, detail: e.to_string(), ms: t.elapsed().as_millis() }),
                }
            }
            Err(e) => checks.push(Check { label: "ews-login".into(), ok: false, detail: e.to_string(), ms: t.elapsed().as_millis() }),
        }
        checks
    }

    fn ews_db(&self) -> Result<()> {
        self.db(|s| {
            s.conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS ews_map (account_id TEXT NOT NULL, item_id TEXT NOT NULL, num INTEGER NOT NULL,
                   PRIMARY KEY (account_id, item_id));
                 CREATE UNIQUE INDEX IF NOT EXISTS ews_map_num ON ews_map(account_id, num);",
            )?;
            Ok(())
        })
    }

    fn ews_num(&self, account: &str, item_id: &str) -> Result<u32> {
        self.db(|s| {
            if let Some(n) = s.conn.query_row("SELECT num FROM ews_map WHERE account_id=?1 AND item_id=?2", params![account, item_id], |r| r.get::<_, i64>(0)).optional()? {
                return Ok(n as u32);
            }
            let n: i64 = s.conn.query_row("SELECT COALESCE(MAX(num), 0) + 1 FROM ews_map WHERE account_id=?1", params![account], |r| r.get(0))?;
            s.conn.execute("INSERT INTO ews_map (account_id, item_id, num) VALUES (?1,?2,?3)", params![account, item_id, n])?;
            Ok(n as u32)
        })
    }

    pub(crate) fn ews_item_ids(&self, account: &str, uids: &[u32]) -> Result<Vec<String>> {
        self.ews_db()?;
        self.db(|s| {
            let mut out = vec![];
            for u in uids {
                if let Some(id) = s.conn.query_row("SELECT item_id FROM ews_map WHERE account_id=?1 AND num=?2", params![account, *u as i64], |r| r.get::<_, String>(0)).optional()? {
                    out.push(id);
                }
            }
            Ok(out)
        })
    }

    fn ews_forget(&self, account: &str, item_id: &str) -> Result<()> {
        let rows: Vec<i64> = self.db(|s| {
            let mut st = s.conn.prepare("SELECT m.id FROM messages m JOIN ews_map e ON e.account_id=m.account_id AND e.num=m.uid WHERE m.account_id=?1 AND e.item_id=?2")?;
            let rows = st.query_map(params![account, item_id], |r| r.get(0))?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        })?;
        for r in rows {
            self.db(|s| s.delete_message(r))?;
        }
        self.db(|s| {
            s.conn.execute("DELETE FROM ews_map WHERE account_id=?1 AND item_id=?2", params![account, item_id])?;
            Ok(())
        })
    }

    /// Folders → local folders (path = EWS folder id). Returns folder id → (local id, role).
    async fn ews_folders(&self, e: &Ews, account: &str) -> Result<HashMap<String, (i64, String)>> {
        let (root, list, known) = e.folders().await?;
        let parent: HashMap<&str, &str> = list.iter().map(|f| (f.id.as_str(), f.parent.as_str())).collect();
        let mut out = HashMap::new();
        let mut keep = vec![];
        for f in &list {
            let mut depth = 0;
            let mut p = parent.get(f.id.as_str()).copied();
            while let Some(x) = p {
                if x == root || depth > 20 {
                    break;
                }
                depth += 1;
                p = parent.get(x).copied();
            }
            let role = match known.get(&f.id).map(String::as_str) {
                Some("inbox") => "inbox",
                Some("sentitems") => "sent",
                Some("drafts") => "drafts",
                Some("deleteditems") => "trash",
                Some("junkemail") => "junk",
                Some("archive") => "archive",
                _ if depth == 0 && f.name.eq_ignore_ascii_case("archive") => "archive",
                _ => "",
            };
            let fid = self.db(|s| s.upsert_folder(account, &f.id, &f.name, role, depth))?;
            out.insert(f.id.clone(), (fid, role.to_string()));
            keep.push(f.id.clone());
        }
        self.db(|s| s.retain_folders(account, &keep))?;
        Ok(out)
    }

    /// One item's row in line with the server (flags; a new row downloaded).
    async fn ews_apply(&self, e: &Ews, account: &str, it: &Item, folder: i64) -> Result<Option<i64>> {
        let num = self.ews_num(account, &it.id)?;
        let existing: Option<i64> = self.db(|s| Ok(s.conn.query_row("SELECT id FROM messages WHERE account_id=?1 AND uid=?2 AND folder_id=?3", params![account, num as i64, folder], |r| r.get(0)).optional()?))?;
        if existing.is_some() {
            self.db(|s| s.update_flags(folder, num, it.read, it.flagged, it.answered, &[]))?;
            return Ok(None);
        }
        let raw = if it.size <= BODY_LIMIT { e.mime(&it.id).await.ok() } else { None };
        let p = raw.as_deref().and_then(parse::parse);
        let msg = NewMessage {
            account_id: account.into(),
            folder_id: folder,
            uid: num,
            message_id: p.as_ref().map(|p| p.message_id.clone()).unwrap_or_else(|| it.message_id.clone()),
            thread_id: p.as_ref().map(|p| p.thread_id.clone()).unwrap_or_else(|| it.message_id.clone()),
            subject: p.as_ref().map(|p| p.subject.clone()).unwrap_or_else(|| it.subject.clone()),
            from: p.as_ref().map(|p| p.from.clone()).or_else(|| it.from.clone()).unwrap_or(Address { name: String::new(), email: String::new() }),
            to: p.as_ref().map(|p| p.to.clone()).unwrap_or_default(),
            cc: p.as_ref().map(|p| p.cc.clone()).unwrap_or_default(),
            date: p.as_ref().map(|p| p.date).filter(|d| *d > 0).unwrap_or(it.received),
            preview: p.as_ref().map(|p| p.preview.clone()).unwrap_or_default(),
            body_text: p.as_ref().map(|p| p.body_text.clone()).unwrap_or_default(),
            seen: it.read,
            flagged: it.flagged,
            answered: it.answered,
            has_attachments: p.as_ref().map(|p| p.has_attachments).unwrap_or(it.has_attachments),
            has_invite: p.as_ref().map(|p| p.has_invite).unwrap_or(false),
            is_bulk: p.as_ref().map(|p| p.is_bulk).unwrap_or(false),
            keywords: vec![],
            size: it.size.max(0) as u32,
            eml_path: None,
        };
        let rid = self.db(|s| s.insert_message(&msg))?;
        if let Some(r) = &raw {
            let path = self.save_eml(account, rid, r)?;
            self.db(|s| {
                s.conn.execute("UPDATE messages SET eml_path=?2 WHERE id=?1", params![rid, path])?;
                Ok(())
            })?;
        }
        Ok(Some(rid))
    }

    /// Full or incremental sync of an Exchange account. Returns the new Inbox rows.
    pub(crate) async fn ews_sync(&self, acc: &Account) -> Result<Vec<i64>> {
        self.ews_db()?;
        let e = self.ews(&acc.id).await?;
        let folders = self.ews_folders(&e, &acc.id).await?;
        (self.notify)("folders", &acc.id);
        let mut new_inbox = vec![];
        for (path, (fid, role)) in &folders {
            let key = format!("ews-state:{}:{}", acc.id, path);
            let mut state = self.db(|s| s.setting(&key))?.unwrap_or_default();
            let first = state.is_empty();
            let mut created: Vec<(String, i64)> = vec![];
            let mut updated: Vec<String> = vec![];
            let mut reads: Vec<(String, bool)> = vec![];
            loop {
                let page = match e.sync_items(path, &state).await {
                    Ok(p) => p,
                    Err(err) if err.to_string().contains("InvalidSyncState") && !state.is_empty() => {
                        state.clear(); // too old or damaged: start this folder over
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                created.extend(page.created);
                updated.extend(page.updated);
                reads.extend(page.read_changes);
                for id in page.deleted {
                    self.ews_forget(&acc.id, &id)?;
                }
                state = page.state;
                if page.last || state.is_empty() {
                    break;
                }
            }
            if first {
                // Newest messages first, like the IMAP first sync.
                created.sort_by(|a, b| b.1.cmp(&a.1));
                created.truncate(FIRST_SYNC);
            }
            let mut ids: Vec<String> = created.into_iter().map(|c| c.0).collect();
            // Changes to messages we never downloaded (older than the first sync) are left alone.
            let known: Vec<String> = updated
                .into_iter()
                .filter(|id| self.db(|s| Ok(s.conn.query_row("SELECT 1 FROM ews_map WHERE account_id=?1 AND item_id=?2", params![acc.id, id], |_| Ok(())).optional()?.is_some())).unwrap_or(false))
                .collect();
            ids.extend(known);
            ids.sort();
            ids.dedup();
            for it in e.items(&ids).await? {
                if let Some(row) = self.ews_apply(&e, &acc.id, &it, *fid).await? {
                    if !first && role == "inbox" {
                        new_inbox.push(row);
                    }
                }
            }
            for (id, read) in reads {
                let num: Option<i64> = self.db(|s| Ok(s.conn.query_row("SELECT num FROM ews_map WHERE account_id=?1 AND item_id=?2", params![acc.id, id], |r| r.get(0)).optional()?))?;
                if let Some(n) = num {
                    self.db(|s| {
                        s.conn.execute("UPDATE messages SET seen=?3 WHERE account_id=?1 AND uid=?2", params![acc.id, n, read])?;
                        Ok(())
                    })?;
                }
            }
            if !state.is_empty() {
                self.db(|s| s.set_setting(&key, &state))?;
            }
            (self.notify)("messages", &acc.id);
        }
        Ok(new_inbox)
    }

    pub(crate) async fn ews_set_flags(&self, account: &str, uids: &[u32], read: Option<bool>, flagged: Option<bool>, answered: bool) -> Result<()> {
        let ids = self.ews_item_ids(account, uids)?;
        if ids.is_empty() {
            return Ok(());
        }
        self.ews(account).await?.set_flags(&ids, read, flagged, answered).await
    }

    /// Move rows to another folder, or delete them (`to` = None: into Deleted Items, or for good from there).
    pub(crate) async fn ews_move(&self, account: &str, uids: &[u32], from_role: Option<&str>, to: Option<&str>) -> Result<()> {
        let ids = self.ews_item_ids(account, uids)?;
        if ids.is_empty() {
            return Ok(());
        }
        let e = self.ews(account).await?;
        match to {
            Some(to) => e.move_items(&ids, to).await?,
            None => e.delete_items(&ids, from_role != Some("trash")).await?,
        }
        // Moved items get new ids: the next sync brings them in where they went.
        for id in &ids {
            self.ews_forget(account, id)?;
        }
        Ok(())
    }

    pub(crate) async fn ews_raw(&self, account: &str, uid: u32) -> Result<Vec<u8>> {
        let id = self.ews_item_ids(account, &[uid])?.into_iter().next().ok_or_else(|| MailError::Other("message not found".into()))?;
        self.ews(account).await?.mime(&id).await
    }

    /// Remove the server copy of a Clear Mail draft (by remembered id and by Message-ID).
    pub(crate) async fn ews_drop_draft(&self, e: &Ews, account: &str, drafts_folder: &str, draft_id: &str, message_id: &str) -> Result<()> {
        let key = format!("ews-draft:{account}:{draft_id}");
        let mut ids: Vec<String> = self.db(|s| s.setting(&key))?.into_iter().filter(|s| !s.is_empty()).collect();
        ids.extend(e.find_by_message_id(drafts_folder, message_id).await.unwrap_or_default());
        ids.sort();
        ids.dedup();
        for id in &ids {
            // One by one: a draft already gone shouldn't stop the others.
            let _ = e.delete_items(std::slice::from_ref(id), false).await;
            let _ = self.ews_forget(account, id);
        }
        self.db(|s| {
            s.conn.execute("DELETE FROM settings WHERE key=?1", params![key])?;
            Ok(())
        })
    }

    pub(crate) fn ews_remember_draft(&self, account: &str, draft_id: &str, item_id: &str) -> Result<()> {
        self.db(|s| s.set_setting(&format!("ews-draft:{account}:{draft_id}"), item_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn md4_vectors() {
        // RFC 1320 test suite.
        assert_eq!(hex(&md4(b"")), "31d6cfe0d16ae931b73c59d7e0c089c0");
        assert_eq!(hex(&md4(b"abc")), "a448017aaf21d8525fc10ae87aa6729d");
        assert_eq!(hex(&md4(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890")), "e33b4ddc9c38f2199c3e7b164fcc0536");
    }

    #[test]
    fn ntlmv2_spec_vectors() {
        // [MS-NLMP] 4.2.4: User / Domain / Password.
        let key = ntlm::ntowf_v2("User", "Domain", "Password");
        assert_eq!(hex(&key), "0c868a403bfd7a93a3001ef22ef02e3f");
        let u = |s: &str| s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>();
        let mut ti = vec![2, 0, 12, 0];
        ti.extend(u("Domain"));
        ti.extend([1, 0, 12, 0]);
        ti.extend(u("Server"));
        ti.extend([0, 0, 0, 0]);
        let blob = ntlm::client_blob(&ti, 0, [0xaa; 8], None, None);
        let proof = ntlm::hmac_md5(&key, &[&[0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef], &blob]);
        assert_eq!(hex(&proof), "68cd0ab851e51c96aabc927bebef6a1c");
    }

    #[test]
    fn authenticate_message_layout() {
        let mut ch = b"NTLMSSP\0".to_vec();
        ch.extend(2u32.to_le_bytes());
        ch.extend([0u8; 8]); // target name
        ch.extend(0x00808205u32.to_le_bytes());
        ch.extend([1, 2, 3, 4, 5, 6, 7, 8]);
        ch.extend([0u8; 8]);
        let ti = [7u8, 0, 8, 0, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0];
        ch.extend((ti.len() as u16).to_le_bytes());
        ch.extend((ti.len() as u16).to_le_bytes());
        ch.extend(48u32.to_le_bytes());
        ch.extend(ti);
        let c = ntlm::parse_challenge(&ch).unwrap();
        assert_eq!(c.server, [1, 2, 3, 4, 5, 6, 7, 8]);
        let m = ntlm::authenticate(&c, "CORP\\alex", "pw", Some([9; 16]), Some("HTTP/mail.example.com"));
        assert_eq!(&m[..8], b"NTLMSSP\0");
        assert_eq!(u32::from_le_bytes(m[8..12].try_into().unwrap()), 3);
        let field = |i: usize| {
            let o = 12 + i * 8;
            let len = u16::from_le_bytes([m[o], m[o + 1]]) as usize;
            let off = u32::from_le_bytes(m[o + 4..o + 8].try_into().unwrap()) as usize;
            m[off..off + len].to_vec()
        };
        assert_eq!(field(0), vec![0u8; 24]); // server timestamp → zero LM response
        assert_eq!(field(2), "CORP".encode_utf16().flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>());
        assert_eq!(field(3), "alex".encode_utf16().flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>());
        let nt = field(1);
        // Timestamp from the server, then the channel binding pair (id 10, 16 bytes) in the blob.
        assert_eq!(&nt[24..32], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(nt.windows(20).any(|w| w[..4] == [10, 0, 16, 0] && w[4..] == [9; 16]));
    }

    #[test]
    fn urls() {
        assert_eq!(ews_url("mail.example.com", 443), "https://mail.example.com/EWS/Exchange.asmx");
        assert_eq!(ews_url("https://ex.example.com/EWS/Exchange.asmx", 443), "https://ex.example.com/EWS/Exchange.asmx");
        assert_eq!(ews_url("mail.example.com", 8443), "https://mail.example.com:8443/EWS/Exchange.asmx");
    }

    #[test]
    fn reads_sync_and_items() {
        let xml = r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><m:SyncFolderItemsResponse xmlns:m="m" xmlns:t="t"><m:ResponseMessages><m:SyncFolderItemsResponseMessage ResponseClass="Success"><m:ResponseCode>NoError</m:ResponseCode><m:SyncState>H4sI&amp;x</m:SyncState><m:IncludesLastItemInRange>false</m:IncludesLastItemInRange><m:Changes><t:Create><t:Message><t:ItemId Id="AAA=" ChangeKey="c"/><t:DateTimeReceived>2026-12-20T10:00:00Z</t:DateTimeReceived></t:Message></t:Create><t:Delete><t:ItemId Id="BBB=" ChangeKey="d"/></t:Delete><t:ReadFlagChange><t:ItemId Id="CCC="/><t:IsRead>true</t:IsRead></t:ReadFlagChange></m:Changes></m:SyncFolderItemsResponseMessage></m:ResponseMessages></m:SyncFolderItemsResponse></s:Body></s:Envelope>"#;
        let b = parse_xml(xml).unwrap();
        assert_eq!(b.text_of("SyncState").unwrap(), "H4sI&x");
        let ch = b.find("Changes").unwrap();
        assert_eq!(ch.children.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Create", "Delete", "ReadFlagChange"]);
        let item = r#"<t:Message xmlns:t="t"><t:ItemId Id="X"/><t:Subject>Salut</t:Subject><t:Size>1234</t:Size><t:IsRead>false</t:IsRead><t:Flag><t:FlagStatus>Flagged</t:FlagStatus></t:Flag><t:From><t:Mailbox><t:Name>Ana</t:Name><t:EmailAddress>ana@example.com</t:EmailAddress></t:Mailbox></t:From><t:ExtendedProperty><t:ExtendedFieldURI PropertyTag="0x1081" PropertyType="Integer"/><t:Value>102</t:Value></t:ExtendedProperty></t:Message>"#;
        let n = parse_xml(item).unwrap();
        let it = item_from(n.find("Message").unwrap());
        assert_eq!((it.id.as_str(), it.size, it.read, it.flagged, it.answered), ("X", 1234, false, true, true));
        assert_eq!(it.from.unwrap().email, "ana@example.com");
    }

    #[test]
    fn channel_binding_uses_sha256_for_rsa_sha256() {
        // A tiny fake "certificate": SEQUENCE { SEQUENCE {}, SEQUENCE { OID sha256WithRSA }, BIT STRING }.
        let oid = [0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B];
        let mut alg = vec![0x30, oid.len() as u8];
        alg.extend(oid);
        let mut inner = vec![0x30, 0x00];
        inner.extend(&alg);
        inner.extend([0x03, 0x01, 0x00]);
        let mut cert = vec![0x30, inner.len() as u8];
        cert.extend(inner);
        assert_eq!(sig_alg_oid(&cert).unwrap(), oid[2..].to_vec());
        assert_eq!(cert_hash(&cert).len(), 32);
    }
}

/// Live check against a real Exchange: `EWS_HOST=mail.example.com EWS_USER=… EWS_PASS=… cargo test --lib ews_live -- --ignored --nocapture`.
#[cfg(test)]
mod live_tests {
    #[tokio::test]
    #[ignore]
    async fn ews_live() {
        let (Ok(host), Ok(user), Ok(pass)) = (std::env::var("EWS_HOST"), std::env::var("EWS_USER"), std::env::var("EWS_PASS")) else { return };
        match super::Ews::connect(&host, 443, &user, &pass).await {
            Ok(e) => {
                let (_, f, known) = e.folders().await.unwrap();
                println!("signed in: {} folders, well-known {:?}", f.len(), known.values().collect::<Vec<_>>());
            }
            Err(e) => println!("error: {e}"),
        }
    }
}

#[cfg(test)]
mod detect_tests {
    /// `EWS_DETECT=user@example.com cargo test --lib ews_detect_live -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn ews_detect_live() {
        let Ok(email) = std::env::var("EWS_DETECT") else { return };
        let d = crate::autoconfig::detect(&email).await;
        println!("source={} protocol={} host={}:{}", d.source, d.config.protocol, d.config.imap.host, d.config.imap.port);
    }
}

