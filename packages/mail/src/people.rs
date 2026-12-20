//! Clear Mail Contacts (design 5e): local and CardDAV address books, people you mail with,
//! per-person history, vCard/CSV import-export and duplicate merging.
use std::collections::{HashMap, HashSet};

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::caldav::{parse_xml, Dav};
use crate::error::{MailError, Result};
use crate::model::MessageSummary;
use crate::store::Store;
use crate::vcard::{self, ContactCard};
use crate::MailEngine;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressBook {
    pub id: i64,
    pub account_id: Option<String>,
    pub name: String,
    /// local | carddav | graph (Microsoft 365 connector)
    pub kind: String,
    pub shared: bool,
    pub read_only: bool,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactItem {
    pub id: i64,
    pub book_id: i64,
    pub favorite: bool,
    pub card: ContactCard,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub key: String,
    pub ids: Vec<i64>,
    pub names: Vec<String>,
}

fn emails_key(c: &ContactCard) -> String {
    c.emails.iter().map(|e| e.value.to_lowercase()).collect::<Vec<_>>().join(" ")
}

impl Store {
    pub fn address_books(&self) -> Result<Vec<AddressBook>> {
        let mut st = self.conn.prepare(
            "SELECT b.id,b.account_id,b.name,b.kind,b.shared,b.read_only,(SELECT COUNT(*) FROM contacts c WHERE c.book_id=b.id AND c.deleted=0)
             FROM address_books b ORDER BY b.shared, b.id",
        )?;
        let rows = st.query_map([], |r| {
            Ok(AddressBook { id: r.get(0)?, account_id: r.get(1)?, name: r.get(2)?, kind: r.get(3)?, shared: r.get(4)?, read_only: r.get(5)?, count: r.get(6)? })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn add_address_book(&self, account_id: Option<&str>, name: &str, url: &str, kind: &str, shared: bool, read_only: bool) -> Result<i64> {
        if let Some(id) = self
            .conn
            .query_row("SELECT id FROM address_books WHERE url=?1 AND url<>'' AND account_id IS ?2", params![url, account_id], |r| r.get(0))
            .optional()?
        {
            self.conn.execute("UPDATE address_books SET name=?2, shared=?3, read_only=?4 WHERE id=?1", params![id, name, shared, read_only])?;
            return Ok(id);
        }
        self.conn.execute(
            "INSERT INTO address_books (account_id,name,url,kind,shared,read_only) VALUES (?1,?2,?3,?4,?5,?6)",
            params![account_id, name, url, kind, shared, read_only],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn book_url(&self, id: i64) -> Result<Option<(Option<String>, String, String, Option<String>)>> {
        Ok(self
            .conn
            .query_row("SELECT account_id,url,kind,ctag FROM address_books WHERE id=?1", params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .optional()?)
    }

    pub fn put_contact(&self, book_id: i64, c: &ContactCard, href: Option<&str>, etag: Option<&str>, dirty: bool) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO contacts (book_id,uid,href,etag,json,name,emails,dirty,deleted) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0)
             ON CONFLICT(book_id,uid) DO UPDATE SET href=COALESCE(excluded.href,href), etag=COALESCE(excluded.etag,etag),
               json=excluded.json, name=excluded.name, emails=excluded.emails, dirty=excluded.dirty, deleted=0",
            params![book_id, c.uid, href, etag, serde_json::to_string(c).unwrap_or_default(), c.name(), emails_key(c), dirty],
        )?;
        Ok(self.conn.query_row("SELECT id FROM contacts WHERE book_id=?1 AND uid=?2", params![book_id, c.uid], |r| r.get(0))?)
    }

    fn row_contact(r: &rusqlite::Row) -> rusqlite::Result<ContactItem> {
        let json: String = r.get(3)?;
        Ok(ContactItem { id: r.get(0)?, book_id: r.get(1)?, favorite: r.get(2)?, card: serde_json::from_str(&json).unwrap_or_default() })
    }

    /// `book`: Some(id) or None for all; `query` matches name, emails, company; `favorites` filter.
    pub fn contacts_list(&self, book: Option<i64>, query: &str, favorites: bool) -> Result<Vec<ContactItem>> {
        let like = format!("%{}%", query.trim().replace('%', ""));
        let mut st = self.conn.prepare(
            "SELECT id,book_id,favorite,json FROM contacts WHERE deleted=0 AND (?1 IS NULL OR book_id=?1)
             AND (?2 = '%%' OR name LIKE ?2 OR emails LIKE ?2 OR json LIKE ?2) AND (?3 = 0 OR favorite=1)
             ORDER BY name COLLATE NOCASE LIMIT 5000",
        )?;
        let rows = st.query_map(params![book, like, favorites], Self::row_contact)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn contact(&self, id: i64) -> Result<Option<(ContactItem, Option<String>, Option<String>)>> {
        Ok(self
            .conn
            .query_row("SELECT id,book_id,favorite,json,href,etag FROM contacts WHERE id=?1", params![id], |r| {
                Ok((Self::row_contact(r)?, r.get(4)?, r.get(5)?))
            })
            .optional()?)
    }

    pub fn set_favorite(&self, id: i64, v: bool) -> Result<()> {
        self.conn.execute("UPDATE contacts SET favorite=?2 WHERE id=?1", params![id, v])?;
        Ok(())
    }

    pub fn delete_contact(&self, id: i64, keep_for_sync: bool) -> Result<()> {
        if keep_for_sync {
            self.conn.execute("UPDATE contacts SET deleted=1, dirty=1 WHERE id=?1", params![id])?;
        } else {
            self.conn.execute("DELETE FROM contacts WHERE id=?1", params![id])?;
        }
        Ok(())
    }

    /// Messages from or to this person, newest first (design 5e "Recent with …").
    pub fn history(&self, emails: &[String], limit: i64) -> Result<Vec<MessageSummary>> {
        let mut out = vec![];
        let mut seen = HashSet::new();
        for e in emails {
            let like = format!("%{}%", e.to_lowercase());
            let mut st = self.conn.prepare("SELECT id FROM messages WHERE lower(from_addr)=?1 OR lower(to_json) LIKE ?2 OR lower(cc_json) LIKE ?2 ORDER BY date DESC LIMIT ?3")?;
            let ids: Vec<i64> = st.query_map(params![e.to_lowercase(), like, limit], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            for id in ids {
                if seen.insert(id) {
                    if let Some(s) = self.summary(id)? {
                        out.push(s);
                    }
                }
            }
        }
        out.sort_by_key(|m| -m.date);
        out.truncate(limit as usize);
        Ok(out)
    }
}

impl MailEngine {
    /// Make sure there is a local address book ("On this computer").
    fn local_book(&self) -> Result<i64> {
        self.db(|s| {
            if let Some(b) = s.address_books()?.into_iter().find(|b| b.kind == "local") {
                return Ok(b.id);
            }
            s.add_address_book(None, "Contacts", "", "local", false, false)
        })
    }

    pub fn address_books(&self) -> Result<Vec<AddressBook>> {
        self.local_book()?;
        self.db(|s| s.address_books())
    }

    pub fn contacts_list(&self, book: Option<i64>, query: &str, favorites: bool) -> Result<Vec<ContactItem>> {
        self.local_book()?;
        self.db(|s| s.contacts_list(book, query, favorites))
    }

    pub fn contact_history(&self, id: i64) -> Result<Vec<MessageSummary>> {
        let Some((c, _, _)) = self.db(|s| s.contact(id))? else { return Ok(vec![]) };
        let emails: Vec<String> = c.card.emails.iter().map(|e| e.value.clone()).collect();
        self.db(|s| s.history(&emails, 8))
    }

    pub async fn save_contact(&self, book_id: Option<i64>, id: Option<i64>, mut card: ContactCard) -> Result<i64> {
        let existing = match id {
            Some(i) => self.db(|s| s.contact(i))?,
            None => None,
        };
        let book = book_id.or(existing.as_ref().map(|e| e.0.book_id)).map(Ok).unwrap_or_else(|| self.local_book())?;
        if card.uid.is_empty() {
            card.uid = existing.as_ref().map(|e| e.0.card.uid.clone()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        }
        let (_, _, kind, _) = self.db(|s| s.book_url(book))?.ok_or_else(|| MailError::Other("address book not found".into()))?;
        let synced = kind == "carddav" || kind == "graph";
        let id = self.db(|s| s.put_contact(book, &card, existing.as_ref().and_then(|e| e.1.as_deref()), existing.as_ref().and_then(|e| e.2.as_deref()), synced))?;
        (self.notify)("contacts", "");
        if synced {
            let me = self.clone();
            tokio::spawn(async move {
                let _ = me.sync_address_book(book).await;
            });
        }
        Ok(id)
    }

    pub async fn delete_contact(&self, id: i64) -> Result<()> {
        let Some((c, href, _)) = self.db(|s| s.contact(id))? else { return Ok(()) };
        let (_, _, kind, _) = self.db(|s| s.book_url(c.book_id))?.unwrap_or((None, String::new(), "local".into(), None));
        let synced = kind == "carddav" || kind == "graph";
        self.db(|s| s.delete_contact(id, synced && href.is_some()))?;
        (self.notify)("contacts", "");
        if synced {
            let me = self.clone();
            tokio::spawn(async move {
                let _ = me.sync_address_book(c.book_id).await;
            });
        }
        Ok(())
    }

    pub fn set_favorite(&self, id: i64, v: bool) -> Result<()> {
        self.db(|s| s.set_favorite(id, v))?;
        (self.notify)("contacts", "");
        Ok(())
    }

    /// Import .vcf or .csv text into an address book. Returns how many were added.
    pub async fn import_contacts(&self, book_id: Option<i64>, text: &str) -> Result<usize> {
        let cards = if text.contains("BEGIN:VCARD") { vcard::parse(text) } else { vcard::parse_csv(text) };
        let n = cards.len();
        for c in cards {
            self.save_contact(book_id, None, c).await?;
        }
        Ok(n)
    }

    pub fn export_contacts(&self, book: Option<i64>, csv: bool) -> Result<String> {
        let list: Vec<ContactCard> = self.contacts_list(book, "", false)?.into_iter().map(|c| c.card).collect();
        Ok(if csv { vcard::write_csv(&list) } else { list.iter().map(vcard::write).collect() })
    }

    /// Contacts sharing an email address (or the same name with no email).
    pub fn duplicates(&self) -> Result<Vec<DuplicateGroup>> {
        let all = self.contacts_list(None, "", false)?;
        let mut by: HashMap<String, Vec<&ContactItem>> = HashMap::new();
        for c in &all {
            let keys: Vec<String> = if c.card.emails.is_empty() { vec![format!("name:{}", c.card.name().to_lowercase())] } else { c.card.emails.iter().map(|e| e.value.to_lowercase()).collect() };
            for k in keys {
                by.entry(k).or_default().push(c);
            }
        }
        let mut seen = HashSet::new();
        let mut out = vec![];
        for (k, v) in by {
            if v.len() < 2 {
                continue;
            }
            let ids: Vec<i64> = v.iter().map(|c| c.id).collect();
            if !seen.insert(ids.clone()) {
                continue;
            }
            out.push(DuplicateGroup { key: k, names: v.iter().map(|c| c.card.name()).collect(), ids });
        }
        Ok(out)
    }

    /// Merge contacts into the first one: union of emails, phones and groups; fill empty fields.
    pub async fn merge_contacts(&self, ids: &[i64]) -> Result<i64> {
        let mut items = vec![];
        for id in ids {
            if let Some((c, _, _)) = self.db(|s| s.contact(*id))? {
                items.push(c);
            }
        }
        let Some(first) = items.first().cloned() else { return Err(MailError::Other("nothing to merge".into())) };
        let mut card = first.card.clone();
        for o in items.iter().skip(1) {
            let c = &o.card;
            for e in &c.emails {
                if !card.emails.iter().any(|x| x.value.eq_ignore_ascii_case(&e.value)) {
                    card.emails.push(e.clone());
                }
            }
            for p in &c.phones {
                if !card.phones.iter().any(|x| x.value.replace(' ', "") == p.value.replace(' ', "")) {
                    card.phones.push(p.clone());
                }
            }
            for g in &c.groups {
                if !card.groups.contains(g) {
                    card.groups.push(g.clone());
                }
            }
            for (dst, src) in [
                (&mut card.first_name, &c.first_name),
                (&mut card.last_name, &c.last_name),
                (&mut card.company, &c.company),
                (&mut card.department, &c.department),
                (&mut card.title, &c.title),
                (&mut card.address, &c.address),
                (&mut card.birthday, &c.birthday),
                (&mut card.website, &c.website),
            ] {
                if dst.is_empty() {
                    *dst = src.clone();
                }
            }
            if !c.notes.is_empty() && !card.notes.contains(&c.notes) {
                card.notes = if card.notes.is_empty() { c.notes.clone() } else { format!("{}\n{}", card.notes, c.notes) };
            }
        }
        let id = self.save_contact(Some(first.book_id), Some(first.id), card).await?;
        for o in items.iter().skip(1) {
            self.delete_contact(o.id).await?;
        }
        Ok(id)
    }

    // ── CardDAV ─────────────────────────────────────────────────────────────

    pub async fn discover_address_books(&self, account_id: &str) -> Result<()> {
        let acc = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        if self.is_microsoft(account_id) {
            return self.graph_discover_address_books(account_id).await;
        }
        if acc.dav_url.trim().is_empty() {
            return Ok(());
        }
        let dav = Dav::new(&acc.username, &self.credential(account_id).await?)?;
        let base = acc.dav_url.trim_end_matches('/').to_string() + "/";
        let mut principal = None;
        for s in [base.clone(), join(&base, "/.well-known/carddav")] {
            if let Ok(n) = dav.propfind(&s, "0", "<d:current-user-principal/>").await {
                if let Some(h) = n.href("current-user-principal") {
                    principal = Some(join(&s, &h));
                    break;
                }
            }
        }
        let principal = principal.unwrap_or(base);
        let home_q = r#"<d:propfind xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:prop><card:addressbook-home-set/></d:prop></d:propfind>"#;
        let (_, text, _) = dav.req("PROPFIND", &principal, Some("0"), Some(home_q.into()), &[]).await?;
        let home = parse_xml(&text).and_then(|n| n.href("addressbook-home-set")).map(|h| join(&principal, &h)).unwrap_or(principal);
        let list_q = r#"<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:displayname/><d:current-user-privilege-set/></d:prop></d:propfind>"#;
        let (_, text, _) = dav.req("PROPFIND", &home, Some("1"), Some(list_q.into()), &[]).await?;
        let Some(tree) = parse_xml(&text) else { return Ok(()) };
        let mut rs = vec![];
        tree.find_all("response", &mut rs);
        for r in rs {
            let Some(href) = r.text_of("href") else { continue };
            if r.find("resourcetype").and_then(|t| t.child("addressbook")).is_none() {
                continue;
            }
            let mut privs = vec![];
            if let Some(p) = r.find("current-user-privilege-set") {
                p.find_all("privilege", &mut privs);
            }
            let read_only = !privs.is_empty() && !privs.iter().any(|p| p.children.iter().any(|c| matches!(c.name.as_str(), "write" | "write-content" | "all" | "bind")));
            let url = join(&home, &href);
            let name = r.text_of("displayname").unwrap_or_else(|| "Contacts".into());
            let shared = read_only || !url.contains(&acc.username.split('@').next().unwrap_or("").to_string());
            self.db(|s| s.add_address_book(Some(account_id), &name, &url, "carddav", shared && read_only, read_only))?;
        }
        Ok(())
    }

    pub async fn sync_address_book(&self, book_id: i64) -> Result<()> {
        let Some((account, url, kind, _)) = self.db(|s| s.book_url(book_id))? else { return Ok(()) };
        if kind == "graph" {
            return self.sync_graph_contacts(book_id, account.as_deref().unwrap_or(""), &url).await;
        }
        if kind != "carddav" {
            return Ok(());
        }
        let acc = self.db(|s| s.account(account.as_deref().unwrap_or("")))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        let dav = Dav::new(&acc.username, &self.credential(&acc.id).await?)?;
        // Push local changes.
        let dirty: Vec<(i64, ContactItem, Option<String>, Option<String>, bool)> = self.db(|s| {
            let mut st = s.conn.prepare("SELECT id FROM contacts WHERE book_id=?1 AND dirty=1")?;
            let ids: Vec<i64> = st.query_map(params![book_id], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            let mut out = vec![];
            for id in ids {
                let del: bool = s.conn.query_row("SELECT deleted FROM contacts WHERE id=?1", params![id], |r| r.get(0))?;
                if let Some((c, h, e)) = s.contact(id)? {
                    out.push((id, c, h, e, del));
                }
            }
            Ok(out)
        })?;
        for (id, c, href, etag, del) in dirty {
            let h = href.unwrap_or_else(|| format!("{}/{}.vcf", url.trim_end_matches('/'), c.card.uid.replace(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-', "-")));
            if del {
                dav.delete(&h, etag.as_deref()).await?;
                self.db(|s| s.delete_contact(id, false))?;
            } else {
                let mut headers = vec![("Content-Type", "text/vcard; charset=utf-8")];
                match etag.as_deref() {
                    Some(e) if !e.is_empty() => headers.push(("If-Match", e)),
                    _ => headers.push(("If-None-Match", "*")),
                }
                let (status, _, new_etag) = dav.req("PUT", &h, None, Some(vcard::write(&c.card)), &headers).await?;
                if !status.is_success() {
                    return Err(MailError::Net(format!("CardDAV PUT: {status}")));
                }
                self.db(|s| {
                    s.conn.execute("UPDATE contacts SET href=?2, etag=?3, dirty=0 WHERE id=?1", params![id, h, new_etag])?;
                    Ok(())
                })?;
            }
        }
        // Pull.
        let q = r#"<d:propfind xmlns:d="DAV:"><d:prop><d:getetag/><d:resourcetype/></d:prop></d:propfind>"#;
        let (_, text, _) = dav.req("PROPFIND", &url, Some("1"), Some(q.into()), &[]).await?;
        let Some(tree) = parse_xml(&text) else { return Ok(()) };
        let mut rs = vec![];
        tree.find_all("response", &mut rs);
        let remote: Vec<(String, String)> = rs
            .iter()
            .filter(|r| r.find("resourcetype").map(|t| t.children.is_empty()).unwrap_or(true))
            .filter_map(|r| Some((join(&url, &r.text_of("href")?), r.text_of("getetag").unwrap_or_default())))
            .filter(|(h, _)| h.trim_end_matches('/') != url.trim_end_matches('/'))
            .collect();
        let local: Vec<(i64, Option<String>, Option<String>, bool)> = self.db(|s| {
            let mut st = s.conn.prepare("SELECT id, href, etag, dirty FROM contacts WHERE book_id=?1")?;
            let rows = st.query_map(params![book_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })?;
        let known: HashMap<String, Option<String>> = local.iter().filter_map(|(_, h, e, _)| h.clone().map(|h| (h, e.clone()))).collect();
        let changed: Vec<String> = remote.iter().filter(|(h, e)| known.get(h).map(|k| k.as_deref() != Some(e.as_str())).unwrap_or(true)).map(|(h, _)| h.clone()).collect();
        for chunk in changed.chunks(50) {
            let hrefs: String = chunk
                .iter()
                .map(|h| format!("<d:href>{}</d:href>", quick_xml::escape::escape(&reqwest::Url::parse(h).map(|u| u.path().to_string()).unwrap_or_else(|_| h.clone()))))
                .collect();
            let body = format!(r#"<card:addressbook-multiget xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:prop><d:getetag/><card:address-data/></d:prop>{hrefs}</card:addressbook-multiget>"#);
            let (_, text, _) = dav.req("REPORT", &url, Some("1"), Some(body), &[]).await?;
            let Some(t) = parse_xml(&text) else { continue };
            let mut rs = vec![];
            t.find_all("response", &mut rs);
            for r in rs {
                let (Some(h), Some(data)) = (r.text_of("href"), r.text_of("address-data")) else { continue };
                let etag = r.text_of("getetag");
                for mut card in vcard::parse(&data) {
                    if card.uid.is_empty() {
                        card.uid = h.clone();
                    }
                    let href = join(&url, &h);
                    self.db(|s| s.put_contact(book_id, &card, Some(&href), etag.as_deref(), false))?;
                }
            }
        }
        let remote_set: HashSet<&String> = remote.iter().map(|(h, _)| h).collect();
        for (id, h, _, dirty) in local {
            if let Some(h) = h {
                if !dirty && !remote_set.contains(&h) {
                    self.db(|s| s.delete_contact(id, false))?;
                }
            }
        }
        (self.notify)("contacts", "");
        Ok(())
    }

    pub async fn sync_contacts(&self) {
        if let Ok(accounts) = self.all_accounts() {
            for a in accounts {
                let _ = self.discover_address_books(&a.id).await;
            }
        }
        if let Ok(books) = self.db(|s| s.address_books()) {
            for b in books.iter().filter(|b| b.kind == "carddav" || b.kind == "graph") {
                if let Err(e) = self.sync_address_book(b.id).await {
                    eprintln!("contacts sync {}: {e}", b.name);
                }
            }
        }
    }
}

fn join(base: &str, href: &str) -> String {
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    reqwest::Url::parse(base).and_then(|b| b.join(href)).map(|u| u.to_string()).unwrap_or_else(|_| href.to_string())
}
