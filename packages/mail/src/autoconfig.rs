//! "Detect from email address" (Mail 3a). Order:
//! 1. built-in table of well-known providers;
//! 2. the domain's MX records (company domains hosted at Google / Microsoft / Zoho…);
//! 3. the provider's own autoconfig file (autoconfig.<domain>, /.well-known/autoconfig) — the
//!    mail provider's own server, never a third-party lookup service;
//! 4. an Exchange server of the company's own (EWS on mail./autodiscover.<domain>), which usually has
//!    IMAP and SMTP switched off;
//! 5. common host names (mail./imap./smtp.<domain>) probed by TCP.
use std::time::Duration;

use serde::Serialize;
use tokio::net::TcpStream;

use crate::model::{AccountConfig, Security, ServerConfig};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Detected {
    pub config: AccountConfig,
    /// "known" | "mx" | "srv" | "autoconfig" | "ews" | "guess" | "none"
    pub source: String,
    /// "password" | "app-password" | "oauth"
    pub auth: String,
    /// Hint shown under the password field (i18n key on the UI side).
    pub note: Option<String>,
}

struct Known {
    id: &'static str,
    domains: &'static [&'static str],
    mx: &'static [&'static str],
    imap: (&'static str, u16, Security),
    smtp: (&'static str, u16, Security),
    auth: &'static str,
    note: Option<&'static str>,
    /// CalDAV/CardDAV base, when the provider offers it with the same credentials.
    dav: &'static str,
}

const KNOWN: &[Known] = &[
    Known { id: "gmail", domains: &["gmail.com", "googlemail.com"], mx: &["google.com", "googlemail.com"],
        imap: ("imap.gmail.com", 993, Security::Tls), smtp: ("smtp.gmail.com", 465, Security::Tls), auth: "app-password", note: Some("gmail"), dav: "" },
    Known { id: "microsoft", domains: &["outlook.com", "hotmail.com", "live.com", "msn.com"], mx: &["outlook.com"],
        imap: ("outlook.office365.com", 993, Security::Tls), smtp: ("smtp.office365.com", 587, Security::Starttls), auth: "oauth", note: Some("microsoft"), dav: "" },
    Known { id: "icloud", domains: &["icloud.com", "me.com", "mac.com"], mx: &["icloud.com"],
        imap: ("imap.mail.me.com", 993, Security::Tls), smtp: ("smtp.mail.me.com", 587, Security::Starttls), auth: "app-password", note: Some("icloud"), dav: "https://caldav.icloud.com/" },
    Known { id: "yahoo", domains: &["yahoo.com", "yahoo.ro", "ymail.com"], mx: &["yahoodns.net"],
        imap: ("imap.mail.yahoo.com", 993, Security::Tls), smtp: ("smtp.mail.yahoo.com", 465, Security::Tls), auth: "app-password", note: Some("yahoo"), dav: "https://caldav.calendar.yahoo.com/" },
    Known { id: "fastmail", domains: &["fastmail.com", "fastmail.fm"], mx: &["messagingengine.com"],
        imap: ("imap.fastmail.com", 993, Security::Tls), smtp: ("smtp.fastmail.com", 465, Security::Tls), auth: "app-password", note: None, dav: "https://caldav.fastmail.com/" },
    Known { id: "zoho", domains: &["zoho.com", "zohomail.com", "zoho.eu"], mx: &["zoho.com", "zoho.eu"],
        imap: ("imap.zoho.eu", 993, Security::Tls), smtp: ("smtp.zoho.eu", 465, Security::Tls), auth: "app-password", note: None, dav: "https://calendar.zoho.eu/" },
    Known { id: "gmx", domains: &["gmx.com", "gmx.net", "gmx.de", "web.de"], mx: &["gmx.net", "web.de"],
        imap: ("imap.gmx.net", 993, Security::Tls), smtp: ("mail.gmx.net", 587, Security::Starttls), auth: "password", note: None, dav: "" },
    Known { id: "aol", domains: &["aol.com"], mx: &["aol.com"],
        imap: ("imap.aol.com", 993, Security::Tls), smtp: ("smtp.aol.com", 465, Security::Tls), auth: "app-password", note: None, dav: "" },
    Known { id: "proton", domains: &["proton.me", "protonmail.com", "pm.me"], mx: &["protonmail.ch"],
        imap: ("127.0.0.1", 1143, Security::Starttls), smtp: ("127.0.0.1", 1025, Security::Starttls), auth: "password", note: Some("proton"), dav: "" },
];

fn from_known(email: &str, k: &Known, source: &str) -> Detected {
    Detected {
        config: AccountConfig {
            email: email.into(),
            display_name: String::new(),
            provider: k.id.into(),
            username: email.into(),
            imap: ServerConfig { host: k.imap.0.into(), port: k.imap.1, security: k.imap.2 },
            smtp: ServerConfig { host: k.smtp.0.into(), port: k.smtp.1, security: k.smtp.2 },
            dav_url: k.dav.into(),
            protocol: "imap".into(),
        },
        source: source.into(),
        auth: k.auth.into(),
        note: k.note.map(String::from),
    }
}

pub fn domain_of(email: &str) -> Option<String> {
    let (local, domain) = email.trim().rsplit_once('@')?;
    if local.is_empty() || !domain.contains('.') {
        return None;
    }
    Some(domain.to_ascii_lowercase())
}

pub fn known(email: &str) -> Option<Detected> {
    let d = domain_of(email)?;
    KNOWN.iter().find(|k| k.domains.contains(&d.as_str())).map(|k| from_known(email, k, "known"))
}

pub async fn detect(email: &str) -> Detected {
    let email = email.trim();
    if let Some(d) = known(email) {
        return d;
    }
    let Some(domain) = domain_of(email) else { return none(email) };

    if let Some(d) = by_mx(email, &domain).await {
        return d;
    }
    let found = match by_srv(email, &domain).await {
        Some(d) => Some(d),
        None => match by_autoconfig(email, &domain).await {
            Some(d) => Some(d),
            None => match by_ews(email, &domain).await {
                Some(d) => return d, // calendars and contacts come from Exchange too, not DAV
                None => by_guess(email, &domain).await,
            },
        },
    };
    let Some(mut d) = found else { return none(email) };
    if d.config.dav_url.is_empty() {
        find_dav(&mut d, &domain).await;
    }
    d
}

/// DNS with the system's own settings. iOS has no API for them, so there Quad9 answers (a public
/// resolver that keeps no IP logs); only the mail domain being added is looked up.
fn resolver() -> Option<hickory_resolver::TokioResolver> {
    #[cfg(not(target_os = "ios"))]
    let builder = hickory_resolver::Resolver::builder_tokio().ok()?;
    #[cfg(target_os = "ios")]
    let builder = hickory_resolver::Resolver::builder_with_config(
        hickory_resolver::config::ResolverConfig::udp_and_tcp(&hickory_resolver::config::QUAD9),
        hickory_resolver::net::runtime::TokioRuntimeProvider::default(),
    );
    builder.build().ok()
}

async fn srv(name: &str) -> Vec<(String, u16)> {
    let Some(resolver) = resolver() else { return vec![] };
    let Ok(Ok(lookup)) = tokio::time::timeout(Duration::from_secs(4), resolver.lookup(name, hickory_resolver::proto::rr::RecordType::SRV)).await else { return vec![] };
    let mut out: Vec<(u16, String, u16)> = lookup
        .answers()
        .iter()
        .filter_map(|r| match &r.data {
            hickory_resolver::proto::rr::RData::SRV(s) => Some((s.priority, s.target.to_ascii().trim_end_matches('.').to_ascii_lowercase(), s.port)),
            _ => None,
        })
        // "." = the service is not offered (RFC 2782).
        .filter(|(_, t, _)| !t.is_empty())
        .collect();
    out.sort();
    out.into_iter().map(|(_, t, p)| (t, p)).collect()
}

/// RFC 6186: _imaps._tcp / _imap._tcp and _submissions._tcp / _submission._tcp records.
async fn by_srv(email: &str, domain: &str) -> Option<Detected> {
    let imap = match srv(&format!("_imaps._tcp.{domain}")).await.into_iter().next() {
        Some((h, p)) => ServerConfig { host: h, port: p, security: Security::Tls },
        None => {
            let (h, p) = srv(&format!("_imap._tcp.{domain}")).await.into_iter().next()?;
            ServerConfig { host: h, port: p, security: Security::Starttls }
        }
    };
    let smtp = match srv(&format!("_submissions._tcp.{domain}")).await.into_iter().next() {
        Some((h, p)) => ServerConfig { host: h, port: p, security: Security::Tls },
        None => match srv(&format!("_submission._tcp.{domain}")).await.into_iter().next() {
            Some((h, p)) => ServerConfig { host: h, port: p, security: Security::Starttls },
            None => ServerConfig { host: imap.host.clone(), port: 587, security: Security::Starttls },
        },
    };
    Some(Detected {
        config: AccountConfig {
            email: email.into(),
            display_name: String::new(),
            provider: "generic".into(),
            username: email.into(),
            imap,
            smtp,
            dav_url: String::new(),
            protocol: "imap".into(),
        },
        source: "srv".into(),
        auth: "password".into(),
        note: None,
    })
}

/// Calendars and contacts with the same login: RFC 6764 SRV records, or cPanel's DAV server
/// (cpdavd, port 2080 on the mail host), so cPanel hosting gets calendar and contacts too.
async fn find_dav(d: &mut Detected, domain: &str) {
    if let Some((h, p)) = srv(&format!("_caldavs._tcp.{domain}")).await.into_iter().next() {
        d.config.dav_url = if p == 443 { format!("https://{h}/") } else { format!("https://{h}:{p}/") };
        return;
    }
    let host = d.config.imap.host.clone();
    if is_cpanel_dav(&format!("https://{host}:2080/")).await {
        d.config.dav_url = format!("https://{host}:2080/");
        d.config.provider = "cpanel".into();
    }
}

/// cPanel's DAV server answers with "Server: cPanel" / realm "DAV Server" before login.
pub async fn is_cpanel_dav(url: &str) -> bool {
    let Ok(resp) = crate::tls::http_client(Duration::from_secs(5)).get(url).send().await else { return false };
    let h = |k: &str| resp.headers().get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    resp.status().as_u16() == 401 && (h("server").contains("cpanel") || h("www-authenticate").contains("dav server"))
}

fn none(email: &str) -> Detected {
    let domain = domain_of(email).unwrap_or_default();
    Detected {
        config: AccountConfig {
            email: email.into(),
            display_name: String::new(),
            provider: "generic".into(),
            username: email.into(),
            imap: ServerConfig { host: format!("mail.{domain}"), port: 993, security: Security::Tls },
            smtp: ServerConfig { host: format!("mail.{domain}"), port: 587, security: Security::Starttls },
            dav_url: String::new(),
            protocol: "imap".into(),
        },
        source: "none".into(),
        auth: "password".into(),
        note: None,
    }
}

async fn by_mx(email: &str, domain: &str) -> Option<Detected> {
    let resolver = resolver()?;
    let lookup = tokio::time::timeout(
        Duration::from_secs(4),
        resolver.lookup(domain, hickory_resolver::proto::rr::RecordType::MX),
    )
    .await
    .ok()?
    .ok()?;
    let hosts: Vec<String> = lookup
        .answers()
        .iter()
        .filter_map(|r| match &r.data {
            hickory_resolver::proto::rr::RData::MX(mx) => Some(mx.exchange.to_ascii().trim_end_matches('.').to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    for h in &hosts {
        for k in KNOWN {
            if k.mx.iter().any(|m| h == m || h.ends_with(&format!(".{m}"))) {
                // Company domain hosted at a big provider: same servers, but the company login.
                let mut d = from_known(email, k, "mx");
                if k.id == "gmail" {
                    d.note = Some("workspace".into());
                }
                return Some(d);
            }
        }
    }
    None
}

async fn by_autoconfig(email: &str, domain: &str) -> Option<Detected> {
    let client = crate::tls::http_client(Duration::from_secs(5));
    let urls = [
        format!("https://autoconfig.{domain}/mail/config-v1.1.xml?emailaddress={email}"),
        format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml?emailaddress={email}"),
    ];
    for url in urls {
        let Ok(resp) = client.get(&url).send().await else { continue };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(xml) = resp.text().await else { continue };
        if let Some(cfg) = parse_autoconfig(&xml, email) {
            return Some(Detected { config: cfg, source: "autoconfig".into(), auth: "password".into(), note: None });
        }
    }
    None
}

/// Parse a Thunderbird-format autoconfig file (first IMAP incoming + first SMTP outgoing server).
pub fn parse_autoconfig(xml: &str, email: &str) -> Option<AccountConfig> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let (mut imap, mut smtp): (Option<ServerConfig>, Option<ServerConfig>) = (None, None);
    let mut username = None;
    let mut cur: Option<(String, ServerConfig, Option<String>)> = None; // (type, cfg, username)
    let mut field = String::new();
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if name == "incomingServer" || name == "outgoingServer" {
                    let ty = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.as_ref() == b"type")
                        .map(|a| String::from_utf8_lossy(&a.value).to_string())
                        .unwrap_or_default();
                    cur = Some((ty, ServerConfig { host: String::new(), port: 0, security: Security::Tls }, None));
                }
                field = name;
            }
            Event::Text(t) => {
                if let Some((_, cfg, user)) = cur.as_mut() {
                    let v = String::from_utf8_lossy(t.as_ref()).trim().to_string();
                    match field.as_str() {
                        "hostname" => cfg.host = v,
                        "port" => cfg.port = v.parse().unwrap_or(0),
                        "socketType" => cfg.security = if v == "STARTTLS" { Security::Starttls } else if v == "plain" { Security::None } else { Security::Tls },
                        "username" => *user = Some(v),
                        _ => {}
                    }
                }
            }
            Event::End(e) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if name == "incomingServer" || name == "outgoingServer" {
                    if let Some((ty, cfg, user)) = cur.take() {
                        if ty == "imap" && imap.is_none() {
                            imap = Some(cfg);
                            username = user;
                        } else if ty == "smtp" && smtp.is_none() {
                            smtp = Some(cfg);
                        }
                    }
                }
                field.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let (local, domain) = email.split_once('@')?;
    let username = username
        .map(|u| u.replace("%EMAILADDRESS%", email).replace("%EMAILLOCALPART%", local).replace("%EMAILDOMAIN%", domain))
        .unwrap_or_else(|| email.to_string());
    Some(AccountConfig {
        email: email.into(),
        display_name: String::new(),
        provider: "generic".into(),
        username,
        imap: imap.filter(|s| !s.host.is_empty())?,
        smtp: smtp.filter(|s| !s.host.is_empty())?,
        dav_url: String::new(),
        protocol: "imap".into(),
    })
}

async fn reachable(host: &str, port: u16) -> bool {
    matches!(tokio::time::timeout(Duration::from_secs(3), TcpStream::connect((host, port))).await, Ok(Ok(_)))
}

/// Exchange kept by the company: mail through Exchange Web Services on 443, with the Windows login.
pub fn ews_detected(email: &str, host: &str) -> Detected {
    let server = ServerConfig { host: host.into(), port: 443, security: Security::Tls };
    Detected {
        config: AccountConfig {
            email: email.into(),
            display_name: String::new(),
            provider: "exchange".into(),
            username: email.into(),
            imap: server.clone(),
            smtp: server,
            dav_url: String::new(),
            protocol: "ews".into(),
        },
        source: "ews".into(),
        auth: "password".into(),
        note: Some("exchange".into()),
    }
}

async fn by_ews(email: &str, domain: &str) -> Option<Detected> {
    let host = crate::ews::find_server(domain).await?;
    Some(ews_detected(email, &host))
}

async fn by_guess(email: &str, domain: &str) -> Option<Detected> {
    let mut imap = None;
    for host in [format!("imap.{domain}"), format!("mail.{domain}"), domain.to_string()] {
        if reachable(&host, 993).await {
            imap = Some(ServerConfig { host, port: 993, security: Security::Tls });
            break;
        }
        if reachable(&host, 143).await {
            imap = Some(ServerConfig { host, port: 143, security: Security::Starttls });
            break;
        }
    }
    let imap = imap?;
    let mut smtp = ServerConfig { host: imap.host.clone(), port: 587, security: Security::Starttls };
    for host in [format!("smtp.{domain}"), format!("mail.{domain}"), imap.host.clone()] {
        if reachable(&host, 465).await {
            smtp = ServerConfig { host, port: 465, security: Security::Tls };
            break;
        }
        if reachable(&host, 587).await {
            smtp = ServerConfig { host, port: 587, security: Security::Starttls };
            break;
        }
    }
    Some(Detected {
        config: AccountConfig {
            email: email.into(),
            display_name: String::new(),
            provider: "generic".into(),
            username: email.into(),
            imap,
            smtp,
            dav_url: String::new(),
            protocol: "imap".into(),
        },
        source: "guess".into(),
        auth: "password".into(),
        note: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Online: a cPanel-hosted domain gets IMAP/SMTP and cPanel's calendar/contacts server.
    ///   CLEAR_CPANEL_EMAIL=you@your-cpanel-domain cargo test --lib detects_cpanel_hosting -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn detects_cpanel_hosting() {
        let email = std::env::var("CLEAR_CPANEL_EMAIL").expect("set CLEAR_CPANEL_EMAIL to an address on a cPanel host");
        let d = detect(&email).await;
        eprintln!("{d:?}");
        assert_eq!(d.config.provider, "cpanel");
        assert!(d.config.dav_url.ends_with(":2080/"), "{}", d.config.dav_url);
        assert_eq!(d.config.imap.port, 993);
    }

    #[test]
    fn known_providers() {
        let g = known("andrei.popescu@gmail.com").unwrap();
        assert_eq!((g.config.imap.host.as_str(), g.config.imap.port), ("imap.gmail.com", 993));
        assert_eq!(g.auth, "app-password");
        assert_eq!(known("x@outlook.com").unwrap().auth, "oauth");
        assert!(known("office@example.com").is_none());
        assert!(domain_of("not-an-email").is_none());
    }

    #[test]
    fn parses_thunderbird_autoconfig() {
        let xml = r#"<?xml version="1.0"?><clientConfig version="1.1"><emailProvider id="firma.ro">
          <incomingServer type="pop3"><hostname>pop.firma.ro</hostname><port>995</port><socketType>SSL</socketType></incomingServer>
          <incomingServer type="imap"><hostname>mail.firma.ro</hostname><port>993</port><socketType>SSL</socketType><username>%EMAILLOCALPART%</username></incomingServer>
          <outgoingServer type="smtp"><hostname>smtp.firma.ro</hostname><port>587</port><socketType>STARTTLS</socketType></outgoingServer>
        </emailProvider></clientConfig>"#;
        let c = parse_autoconfig(xml, "office@firma.ro").unwrap();
        assert_eq!(c.imap, ServerConfig { host: "mail.firma.ro".into(), port: 993, security: Security::Tls });
        assert_eq!(c.smtp, ServerConfig { host: "smtp.firma.ro".into(), port: 587, security: Security::Starttls });
        assert_eq!(c.username, "office");
    }
}
