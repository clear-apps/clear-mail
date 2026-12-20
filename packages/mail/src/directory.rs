//! Company directory over LDAP (REQUIREMENTS M12, design 5e "Company directory"): search people by
//! name or address, for Contacts and for recipient suggestions in Compose. Works with OpenLDAP,
//! Samba / Active Directory, Stalwart's directory or any LDAPv3 server. `ldaps://` and StartTLS use
//! Clear Mail's TLS trust policy (OS roots + company CA imported in Settings › Security).
//! Also: recipient suggestions that merge mail history, address books, distribution lists and the
//! directory.
use std::time::Duration;

use ldap3::{LdapConnAsync, LdapConnSettings, Scope, SearchEntry};
use serde::{Deserialize, Serialize};

use crate::error::{MailError, Result};
use crate::model::{Address, Contact};
use crate::vcard::{ContactCard, Typed};
use crate::MailEngine;

const SECRET_ID: &str = "ldap-directory";
const DEFAULT_FILTER: &str = "(&(|(objectClass=person)(objectClass=inetOrgPerson)(objectClass=group))(|(cn=*{q}*)(displayName=*{q}*)(mail=*{q}*)(givenName={q}*)(sn={q}*)))";

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryConfig {
    pub enabled: bool,
    /// Shown in Contacts, e.g. "Company directory".
    #[serde(default)]
    pub name: String,
    /// ldap://host[:389] or ldaps://host[:636]
    pub url: String,
    /// Upgrade ldap:// with StartTLS.
    #[serde(default)]
    pub starttls: bool,
    pub base_dn: String,
    /// Empty = anonymous bind. The password is in the OS keychain.
    #[serde(default)]
    pub bind_dn: String,
    /// Search filter with {q} for the typed text (escaped); empty = a sensible default.
    #[serde(default)]
    pub filter: String,
}

/// RFC 4515 escaping of a value inside a search filter.
pub fn escape(v: &str) -> String {
    let mut out = String::new();
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\5c"),
            '*' => out.push_str("\\2a"),
            '(' => out.push_str("\\28"),
            ')' => out.push_str("\\29"),
            '\0' => out.push_str("\\00"),
            c => out.push(c),
        }
    }
    out
}

pub fn build_filter(template: &str, q: &str) -> String {
    let t = if template.trim().is_empty() { DEFAULT_FILTER } else { template.trim() };
    t.replace("{q}", &escape(q.trim()))
}

const ATTRS: [&str; 14] = [
    "cn", "displayName", "givenName", "sn", "mail", "telephoneNumber", "mobile", "title", "department", "company", "o", "physicalDeliveryOfficeName", "uid", "objectClass",
];

/// One directory entry as a contact card (read-only).
pub fn entry_to_card(e: &SearchEntry) -> Option<ContactCard> {
    let one = |k: &str| e.attrs.get(k).and_then(|v| v.first()).cloned().unwrap_or_default();
    let all = |k: &str| e.attrs.get(k).cloned().unwrap_or_default();
    let emails: Vec<Typed> = all("mail").into_iter().filter(|m| m.contains('@')).map(|m| Typed { kind: "work".into(), value: m }).collect();
    if emails.is_empty() {
        return None; // nobody to write to
    }
    let mut phones: Vec<Typed> = all("telephoneNumber").into_iter().map(|v| Typed { kind: "work".into(), value: v }).collect();
    phones.extend(all("mobile").into_iter().map(|v| Typed { kind: "mobile".into(), value: v }));
    let is_group = all("objectClass").iter().any(|c| c.eq_ignore_ascii_case("group") || c.eq_ignore_ascii_case("groupOfNames"));
    let company = Some(one("company")).filter(|s| !s.is_empty()).unwrap_or_else(|| one("o"));
    Some(ContactCard {
        uid: format!("ldap:{}", e.dn),
        display_name: Some(one("displayName")).filter(|s| !s.is_empty()).unwrap_or_else(|| one("cn")),
        first_name: one("givenName"),
        last_name: one("sn"),
        emails,
        phones,
        company,
        department: one("department"),
        title: one("title"),
        address: one("physicalDeliveryOfficeName"),
        is_group,
        ..Default::default()
    })
}

/// Search the directory. `password` is used when `bind_dn` is set.
pub async fn search(cfg: &DirectoryConfig, password: &str, q: &str, limit: i32) -> Result<Vec<ContactCard>> {
    let err = |e: ldap3::LdapError| MailError::Other(format!("Company directory: {e}"));
    let settings = LdapConnSettings::new()
        .set_conn_timeout(Duration::from_secs(8))
        .set_starttls(cfg.starttls && cfg.url.starts_with("ldap://"))
        .set_config(crate::tls::client_config());
    let (conn, mut ldap) = LdapConnAsync::with_settings(settings, &cfg.url).await.map_err(err)?;
    ldap3::drive!(conn);
    ldap.with_timeout(Duration::from_secs(10));
    if cfg.bind_dn.trim().is_empty() {
        ldap.simple_bind("", "").await.map_err(err)?.success().map_err(err)?;
    } else {
        if password.is_empty() {
            return Err(MailError::Other("Company directory: no password saved for the bind account".into()));
        }
        ldap.simple_bind(&cfg.bind_dn, password).await.map_err(err)?.success().map_err(err)?;
    }
    let filter = build_filter(&cfg.filter, q);
    let mut stream = ldap
        .streaming_search(&cfg.base_dn, Scope::Subtree, &filter, ATTRS.to_vec())
        .await
        .map_err(err)?;
    let mut out = vec![];
    while let Some(entry) = stream.next().await.map_err(err)? {
        if let Some(c) = entry_to_card(&SearchEntry::construct(entry)) {
            out.push(c);
            if out.len() as i32 >= limit {
                break;
            }
        }
    }
    let _ = stream.finish().await;
    let _ = ldap.unbind().await;
    Ok(out)
}

/// What Compose suggests while typing a recipient.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub name: String,
    pub email: String,
    /// recent | contact | list | directory
    pub kind: String,
    /// Distribution lists: the addresses the list expands to.
    pub members: Vec<Address>,
    pub count: i64,
}

/// Merge suggestion sources, best first: distribution lists, address-book contacts, people you
/// mailed (by frequency), then the directory; one entry per address.
pub fn merge_suggestions(lists: Vec<Suggestion>, contacts: Vec<Suggestion>, recent: Vec<Contact>, directory: Vec<Suggestion>, limit: usize) -> Vec<Suggestion> {
    let mut out: Vec<Suggestion> = vec![];
    let recent = recent.into_iter().map(|c| Suggestion { name: c.name, email: c.email, kind: "recent".into(), members: vec![], count: c.count });
    for s in lists.into_iter().chain(contacts).chain(recent).chain(directory) {
        let key = if s.kind == "list" { format!("list:{}", s.name.to_lowercase()) } else { s.email.to_lowercase() };
        if key.is_empty() || out.iter().any(|o| (if o.kind == "list" { format!("list:{}", o.name.to_lowercase()) } else { o.email.to_lowercase() }) == key) {
            continue;
        }
        out.push(s);
        if out.len() >= limit {
            break;
        }
    }
    out
}

impl MailEngine {
    pub fn directory_config(&self) -> Result<DirectoryConfig> {
        Ok(self.db(|s| s.setting("directory"))?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default())
    }

    /// Save; `password` None keeps the stored one, Some("") removes it.
    pub fn set_directory_config(&self, cfg: &DirectoryConfig, password: Option<&str>) -> Result<()> {
        if cfg.enabled && !(cfg.url.starts_with("ldap://") || cfg.url.starts_with("ldaps://")) {
            return Err(MailError::Other("The directory address must start with ldap:// or ldaps://".into()));
        }
        match password {
            Some("") => crate::secrets::delete_password(SECRET_ID),
            Some(p) => crate::secrets::set_password(SECRET_ID, p)?,
            None => {}
        }
        let j = serde_json::to_string(cfg).map_err(|e| MailError::Other(e.to_string()))?;
        self.db(|s| s.set_setting("directory", &j))
    }

    /// Connection test from Settings: how many entries a sample search finds.
    pub async fn directory_test(&self, cfg: &DirectoryConfig, password: Option<&str>) -> Result<usize> {
        let pw = match password {
            Some(p) if !p.is_empty() => p.to_string(),
            _ => crate::secrets::get_password(SECRET_ID).unwrap_or_default(),
        };
        Ok(search(cfg, &pw, "a", 50).await?.len())
    }

    /// Search the company directory (empty when none is configured).
    pub async fn directory_search(&self, q: &str, limit: i32) -> Result<Vec<ContactCard>> {
        let cfg = self.directory_config()?;
        if !cfg.enabled || q.trim().chars().count() < 2 {
            return Ok(vec![]);
        }
        let pw = crate::secrets::get_password(SECRET_ID).unwrap_or_default();
        search(&cfg, &pw, q, limit).await
    }

    /// Recipient suggestions for Compose (lists, contacts, history, directory).
    pub async fn suggest_recipients(&self, prefix: &str) -> Result<Vec<Suggestion>> {
        let q = prefix.trim();
        if q.is_empty() {
            return Ok(vec![]);
        }
        let cards = self.contacts_list(None, q, false).unwrap_or_default();
        let mut lists = vec![];
        let mut contacts = vec![];
        for c in cards {
            let card = c.card;
            if card.is_group && !card.members.is_empty() {
                lists.push(Suggestion {
                    name: card.name(),
                    email: String::new(),
                    kind: "list".into(),
                    members: card.members.iter().map(|m| Address { name: String::new(), email: m.clone() }).collect(),
                    count: 0,
                });
            } else {
                for e in &card.emails {
                    contacts.push(Suggestion { name: card.name(), email: e.value.clone(), kind: "contact".into(), members: vec![], count: 0 });
                }
            }
        }
        let recent = self.contacts(q)?;
        // The directory is asked last and briefly: typing must stay fast when it's slow or offline.
        let directory = match tokio::time::timeout(Duration::from_millis(1500), self.directory_search(q, 8)).await {
            Ok(Ok(found)) => found
                .into_iter()
                .flat_map(|c| {
                    let n = c.name();
                    c.emails.into_iter().map(move |e| Suggestion { name: n.clone(), email: e.value, kind: "directory".into(), members: vec![], count: 0 })
                })
                .collect(),
            _ => vec![],
        };
        Ok(merge_suggestions(lists, contacts, recent, directory, 10))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_are_escaped() {
        assert_eq!(escape("a*b(c)\\"), "a\\2ab\\28c\\29\\5c");
        let f = build_filter("", "Popescu*)(uid=*");
        assert!(f.contains("cn=*Popescu\\2a\\29\\28uid=\\2a*"), "{f}");
        assert_eq!(build_filter("(mail={q})", " ioana "), "(mail=ioana)");
    }

    #[test]
    fn suggestions_merge_without_duplicates() {
        let s = |n: &str, e: &str, k: &str| Suggestion { name: n.into(), email: e.into(), kind: k.into(), members: vec![], count: 0 };
        let mut list = s("Echipa vânzări", "", "list");
        list.members = vec![Address { name: String::new(), email: "a@firma.ro".into() }];
        let out = merge_suggestions(
            vec![list],
            vec![s("Ioana Marin", "ioana@firma.ro", "contact")],
            vec![Contact { name: "Ioana".into(), email: "IOANA@firma.ro".into(), count: 9 }, Contact { name: "Radu".into(), email: "radu@firma.ro".into(), count: 3 }],
            vec![s("Radu Popa", "radu@firma.ro", "directory"), s("Mihai", "mihai@firma.ro", "directory")],
            10,
        );
        let kinds: Vec<(&str, &str)> = out.iter().map(|x| (x.kind.as_str(), x.email.as_str())).collect();
        assert_eq!(kinds, vec![("list", ""), ("contact", "ioana@firma.ro"), ("recent", "radu@firma.ro"), ("directory", "mihai@firma.ro")]);
    }
}

#[cfg(test)]
mod server_tests {
    //! A real LDAPv3 exchange with a small in-process server (ldap3_proto, test-only).
    use super::*;
    use futures::{SinkExt, StreamExt};
    use ldap3_proto::proto::{LdapFilter, LdapPartialAttribute, LdapSearchResultEntry};
    use ldap3_proto::{LdapCodec, ServerOps};
    use tokio_util::codec::Framed;

    type Entry = (&'static str, Vec<(&'static str, &'static str)>);

    fn people() -> Vec<Entry> {
        vec![
            ("uid=ioana,ou=people,dc=firma,dc=ro", vec![("objectClass", "inetOrgPerson"), ("cn", "Ioana Marin"), ("givenName", "Ioana"), ("sn", "Marin"), ("mail", "ioana.marin@firma.ro"), ("title", "Finance lead"), ("telephoneNumber", "+40 21 000 0001")]),
            ("uid=radu,ou=people,dc=firma,dc=ro", vec![("objectClass", "inetOrgPerson"), ("cn", "Radu Popa"), ("givenName", "Radu"), ("sn", "Popa"), ("mail", "radu@firma.ro")]),
            ("uid=printer,ou=devices,dc=firma,dc=ro", vec![("objectClass", "device"), ("cn", "Printer Marin")]),
        ]
    }

    fn vals<'a>(e: &'a Entry, a: &str) -> Vec<&'a str> {
        e.1.iter().filter(|(k, _)| k.eq_ignore_ascii_case(a)).map(|(_, v)| *v).collect()
    }

    fn matches(f: &LdapFilter, e: &Entry) -> bool {
        match f {
            LdapFilter::And(v) => v.iter().all(|x| matches(x, e)),
            LdapFilter::Or(v) => v.iter().any(|x| matches(x, e)),
            LdapFilter::Not(x) => !matches(x, e),
            LdapFilter::Equality(a, v) => vals(e, a).iter().any(|x| x.eq_ignore_ascii_case(v)),
            LdapFilter::Present(a) => !vals(e, a).is_empty(),
            LdapFilter::Substring(a, s) => vals(e, a).iter().any(|x| {
                let x = x.to_lowercase();
                s.initial.as_ref().is_none_or(|i| x.starts_with(&i.to_lowercase()))
                    && s.final_.as_ref().is_none_or(|f| x.ends_with(&f.to_lowercase()))
                    && s.any.iter().all(|m| x.contains(&m.to_lowercase()))
            }),
            _ => false,
        }
    }

    async fn serve(listener: tokio::net::TcpListener, password: &'static str) {
        let (sock, _) = listener.accept().await.unwrap();
        let mut f = Framed::new(sock, LdapCodec::default());
        while let Some(Ok(msg)) = f.next().await {
            match ServerOps::try_from(msg) {
                Ok(ServerOps::SimpleBind(b)) => {
                    let ok = b.dn.is_empty() || (b.dn == "cn=clear,dc=firma,dc=ro" && b.pw == password);
                    f.send(if ok { b.gen_success() } else { b.gen_invalid_cred() }).await.unwrap();
                }
                Ok(ServerOps::Search(s)) => {
                    for e in people().iter().filter(|e| e.0.ends_with(&s.base) && matches(&s.filter, e)) {
                        let attributes = e.1.iter().map(|(k, v)| LdapPartialAttribute { atype: k.to_string(), vals: vec![v.as_bytes().to_vec()] }).collect();
                        f.send(s.gen_result_entry(LdapSearchResultEntry { dn: e.0.into(), attributes })).await.unwrap();
                    }
                    f.send(s.gen_success()).await.unwrap();
                }
                Ok(ServerOps::Unbind(_)) | Err(_) => break,
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn searches_a_real_ldap_server() {
        for (bind, pw) in [("", ""), ("cn=clear,dc=firma,dc=ro", "secret")] {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ldap://{}", l.local_addr().unwrap());
            let server = tokio::spawn(serve(l, "secret"));
            let cfg = DirectoryConfig { enabled: true, url, base_dn: "dc=firma,dc=ro".into(), bind_dn: bind.into(), ..Default::default() };
            let found = search(&cfg, pw, "marin", 10).await.unwrap();
            // The printer matches "Marin" but has no address: left out.
            assert_eq!(found.len(), 1, "{found:?}");
            assert_eq!(found[0].display_name, "Ioana Marin");
            assert_eq!(found[0].emails[0].value, "ioana.marin@firma.ro");
            assert_eq!(found[0].title, "Finance lead");
            assert_eq!(found[0].uid, "ldap:uid=ioana,ou=people,dc=firma,dc=ro");
            server.abort();
        }
        // Wrong password → a clear error.
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ldap://{}", l.local_addr().unwrap());
        let server = tokio::spawn(serve(l, "secret"));
        let cfg = DirectoryConfig { enabled: true, url, base_dn: "dc=firma,dc=ro".into(), bind_dn: "cn=clear,dc=firma,dc=ro".into(), ..Default::default() };
        let e = search(&cfg, "wrong", "marin", 10).await.unwrap_err().to_string();
        assert!(e.contains("Company directory"), "{e}");
        server.abort();
    }
}

#[cfg(test)]
mod engine_tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn suggestions_include_lists_and_contacts() {
        let dir = tempfile::tempdir().unwrap();
        let e = MailEngine::open(dir.path(), Arc::new(|_: &str, _: &str| {}), Arc::new(|_: &crate::NewMailAlert| {})).unwrap();
        let list = ContactCard { display_name: "Echipa vânzări".into(), is_group: true, members: vec!["ana@firma.ro".into(), "radu@firma.ro".into()], ..Default::default() };
        e.save_contact(None, None, list).await.unwrap();
        let person = ContactCard { display_name: "Ana Stoica".into(), emails: vec![Typed { kind: "work".into(), value: "ana@firma.ro".into() }], ..Default::default() };
        e.save_contact(None, None, person).await.unwrap();
        let s = e.suggest_recipients("echipa").await.unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].kind.as_str(), s[0].members.len()), ("list", 2));
        let s = e.suggest_recipients("ana").await.unwrap();
        assert!(s.iter().any(|x| x.kind == "contact" && x.email == "ana@firma.ro"), "{s:?}");
        // No directory configured → nothing is asked, no error.
        assert!(e.directory_search("ana", 5).await.unwrap().is_empty());
    }
}
