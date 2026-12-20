//! CalDAV client (RFC 4791 + RFC 6578 basics): discovery, etag-based sync, PUT/DELETE, free/busy.
//! Works with Stalwart (the Clear Mail server), Nextcloud, Fastmail, iCloud, Radicale, SOGo, Zimbra, Synology.
use std::time::Duration;

use reqwest::{Client, Method, StatusCode};

use crate::error::{MailError, Result};

/// Minimal XML tree (namespace prefixes dropped; DAV element names are unique enough here).
#[derive(Debug, Clone, Default)]
pub struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub text: String,
    pub children: Vec<Node>,
}

impl Node {
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }
    pub fn find(&self, name: &str) -> Option<&Node> {
        if self.name == name {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(name))
    }
    pub fn find_all<'a>(&'a self, name: &str, out: &mut Vec<&'a Node>) {
        if self.name == name {
            out.push(self);
        }
        for c in &self.children {
            c.find_all(name, out);
        }
    }
    pub fn text_of(&self, name: &str) -> Option<String> {
        self.find(name).map(|n| n.text.trim().to_string()).filter(|t| !t.is_empty())
    }
    pub fn href(&self, name: &str) -> Option<String> {
        self.find(name).and_then(|n| n.text_of("href"))
    }
}

fn local(name: &[u8]) -> String {
    let s = String::from_utf8_lossy(name);
    s.rsplit(':').next().unwrap_or(&s).to_string()
}

/// Text of an XML text event (entities arrive as separate `GeneralRef` events since quick-xml 0.38).
pub(crate) fn xml_text(t: &quick_xml::events::BytesText) -> String {
    t.xml10_content().map(|c| c.into_owned()).unwrap_or_else(|_| String::from_utf8_lossy(t.as_ref()).to_string())
}

/// An entity or character reference (`&amp;`, `&#233;`) as text; unknown entities stay as written.
pub(crate) fn xml_ref(r: &quick_xml::events::BytesRef) -> String {
    if let Ok(Some(c)) = r.resolve_char_ref() {
        return c.to_string();
    }
    let name = r.decode().map(|n| n.into_owned()).unwrap_or_default();
    quick_xml::escape::resolve_predefined_entity(&name).map(String::from).unwrap_or_else(|| format!("&{name};"))
}

pub fn parse_xml(xml: &str) -> Option<Node> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut stack: Vec<Node> = vec![Node { name: "#root".into(), ..Default::default() }];
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) => {
                let attrs = e
                    .attributes()
                    .flatten()
                    .map(|a| (local(a.key.as_ref()), String::from_utf8_lossy(&a.value).to_string()))
                    .collect();
                stack.push(Node { name: local(e.name().as_ref()), attrs, ..Default::default() });
            }
            Event::Empty(e) => {
                let attrs = e
                    .attributes()
                    .flatten()
                    .map(|a| (local(a.key.as_ref()), String::from_utf8_lossy(&a.value).to_string()))
                    .collect();
                let n = Node { name: local(e.name().as_ref()), attrs, ..Default::default() };
                stack.last_mut()?.children.push(n);
            }
            Event::Text(t) => stack.last_mut()?.text.push_str(&xml_text(&t)),
            Event::GeneralRef(r) => stack.last_mut()?.text.push_str(&xml_ref(&r)),
            Event::CData(t) => stack.last_mut()?.text.push_str(&String::from_utf8_lossy(t.as_ref())),
            Event::End(_) => {
                let n = stack.pop()?;
                stack.last_mut()?.children.push(n);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    stack.pop()
}

pub struct Dav {
    client: Client,
    user: String,
    pass: String,
}

#[derive(Debug, Clone)]
pub struct RemoteCalendar {
    pub url: String,
    pub name: String,
    pub color: Option<String>,
    pub ctag: Option<String>,
    /// "owner" | "edit" | "read"
    pub permission: String,
    pub owner: String,
    pub shared: bool,
    /// Supported components ("VEVENT", "VTODO" …); empty when the server doesn't say.
    pub components: Vec<String>,
}

fn absolute(base: &str, href: &str) -> String {
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    match reqwest::Url::parse(base).and_then(|b| b.join(href)) {
        Ok(u) => u.to_string(),
        Err(_) => href.to_string(),
    }
}

impl Dav {
    pub fn new(user: &str, pass: &str) -> Result<Self> {
        let client = Client::builder()
            .use_preconfigured_tls((*crate::tls::client_config()).clone())
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::limited(5))
            .user_agent("Clear Mail")
            .build()
            .map_err(|e| MailError::Net(e.to_string()))?;
        Ok(Dav { client, user: user.into(), pass: pass.into() })
    }

    pub(crate) async fn req(&self, method: &str, url: &str, depth: Option<&str>, body: Option<String>, extra: &[(&str, &str)]) -> Result<(StatusCode, String, Option<String>)> {
        let m = Method::from_bytes(method.as_bytes()).map_err(|e| MailError::Other(e.to_string()))?;
        let mut rb = match self.pass.strip_prefix(crate::oauth::TOKEN_PREFIX) {
            Some(token) => self.client.request(m, url).bearer_auth(token),
            None => self.client.request(m, url).basic_auth(&self.user, Some(&self.pass)),
        };
        if let Some(d) = depth {
            rb = rb.header("Depth", d);
        }
        for (k, v) in extra {
            rb = rb.header(*k, *v);
        }
        if let Some(b) = body {
            if !extra.iter().any(|(k, _)| k.eq_ignore_ascii_case("Content-Type")) {
                rb = rb.header("Content-Type", "application/xml; charset=utf-8");
            }
            rb = rb.body(b);
        }
        let resp = rb.send().await.map_err(|e| MailError::Net(e.to_string()))?;
        let status = resp.status();
        let etag = resp.headers().get("ETag").and_then(|v| v.to_str().ok()).map(String::from);
        let text = resp.text().await.unwrap_or_default();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN && method == "PROPFIND" {
            return Err(MailError::Net(format!("CalDAV: authentication failed ({status})")));
        }
        Ok((status, text, etag))
    }

    pub(crate) async fn propfind(&self, url: &str, depth: &str, props: &str) -> Result<Node> {
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/" xmlns:ic="http://apple.com/ns/ical/"><d:prop>{props}</d:prop></d:propfind>"#
        );
        let (status, text, _) = self.req("PROPFIND", url, Some(depth), Some(body), &[]).await?;
        if !status.is_success() && status.as_u16() != 207 {
            return Err(MailError::Net(format!("CalDAV PROPFIND {url}: {status}")));
        }
        parse_xml(&text).ok_or_else(|| MailError::Net("CalDAV: unreadable response".into()))
    }

    /// Find the user's event calendars starting from any URL (server root, /.well-known/caldav, principal or home).
    pub async fn discover(&self, base: &str) -> Result<Vec<RemoteCalendar>> {
        Ok(self.discover_all(base).await?.into_iter().filter(|c| c.components.is_empty() || c.components.iter().any(|x| x == "VEVENT")).collect())
    }

    /// Collections that hold tasks (VTODO).
    pub async fn discover_task_lists(&self, base: &str) -> Result<Vec<RemoteCalendar>> {
        Ok(self.discover_all(base).await?.into_iter().filter(|c| c.components.iter().any(|x| x == "VTODO")).collect())
    }

    /// Every calendar collection, with the components it supports.
    pub async fn discover_all(&self, base: &str) -> Result<Vec<RemoteCalendar>> {
        let base = base.trim_end_matches('/').to_string() + "/";
        let starts = [base.clone(), absolute(&base, "/.well-known/caldav")];
        let mut principal = None;
        for s in &starts {
            if let Ok(n) = self.propfind(s, "0", "<d:current-user-principal/>").await {
                if let Some(h) = n.href("current-user-principal") {
                    principal = Some(absolute(s, &h));
                    break;
                }
            }
        }
        let principal = principal.unwrap_or(base.clone());
        let n = self.propfind(&principal, "0", "<c:calendar-home-set/><d:displayname/>").await?;
        let home = n.href("calendar-home-set").map(|h| absolute(&principal, &h)).unwrap_or(principal.clone());
        let me = n.text_of("displayname").unwrap_or_default();

        let props = "<d:resourcetype/><d:displayname/><ic:calendar-color/><cs:getctag/><d:sync-token/>\
                     <c:supported-calendar-component-set/><d:current-user-privilege-set/><d:owner/><cs:shared-url/><cs:invite/>";
        let tree = self.propfind(&home, "1", props).await?;
        let mut responses = vec![];
        tree.find_all("response", &mut responses);
        let mut out = vec![];
        for r in responses {
            let Some(href) = r.text_of("href") else { continue };
            let Some(rt) = r.find("resourcetype") else { continue };
            if rt.child("calendar").is_none() {
                continue;
            }
            let components: Vec<String> = r
                .find("supported-calendar-component-set")
                .map(|set| set.children.iter().filter_map(|c| c.attrs.iter().find(|(k, _)| k == "name").map(|(_, v)| v.to_ascii_uppercase())).collect())
                .unwrap_or_default();
            let mut privs = vec![];
            if let Some(p) = r.find("current-user-privilege-set") {
                p.find_all("privilege", &mut privs);
            }
            let can_write = privs.is_empty() || privs.iter().any(|p| p.children.iter().any(|c| matches!(c.name.as_str(), "write" | "write-content" | "all" | "bind")));
            let shared = rt.child("shared").is_some() || r.find("shared-url").is_some();
            let owner_href = r.href("owner").unwrap_or_default();
            let owner_is_me = owner_href.is_empty() || principal.ends_with(owner_href.trim_end_matches('/').rsplit('/').next().unwrap_or(""));
            out.push(RemoteCalendar {
                url: absolute(&home, &href),
                name: r.text_of("displayname").unwrap_or_else(|| href.trim_end_matches('/').rsplit('/').next().unwrap_or("Calendar").to_string()),
                color: r.text_of("calendar-color").map(|c| if c.len() == 9 && c.starts_with('#') { c[..7].to_string() } else { c }),
                ctag: r.text_of("getctag").or_else(|| r.text_of("sync-token")),
                permission: if !can_write { "read".into() } else if shared && !owner_is_me { "edit".into() } else { "owner".into() },
                owner: if shared && !owner_is_me { owner_href.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string() } else { me.clone() },
                shared: shared && !owner_is_me,
                components,
            });
        }
        Ok(out)
    }

    pub async fn ctag(&self, cal: &str) -> Result<Option<String>> {
        let n = self.propfind(cal, "0", "<cs:getctag/><d:sync-token/>").await?;
        Ok(n.text_of("getctag").or_else(|| n.text_of("sync-token")))
    }

    /// href → etag for every event in the calendar.
    pub async fn etags(&self, cal: &str) -> Result<Vec<(String, String)>> {
        self.etags_of(cal, "VEVENT").await
    }

    /// href → etag for every resource holding `component` (VEVENT, VTODO).
    pub async fn etags_of(&self, cal: &str, component: &str) -> Result<Vec<(String, String)>> {
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="{component}"/></c:comp-filter></c:filter></c:calendar-query>"#
        );
        let (status, text, _) = self.req("REPORT", cal, Some("1"), Some(body), &[]).await?;
        if !status.is_success() && status.as_u16() != 207 {
            return Err(MailError::Net(format!("CalDAV REPORT {cal}: {status}")));
        }
        let tree = parse_xml(&text).ok_or_else(|| MailError::Net("CalDAV: unreadable response".into()))?;
        let mut rs = vec![];
        tree.find_all("response", &mut rs);
        Ok(rs
            .into_iter()
            .filter_map(|r| Some((absolute(cal, &r.text_of("href")?), r.text_of("getetag").unwrap_or_default())))
            .filter(|(h, _)| !h.trim_end_matches('/').eq(cal.trim_end_matches('/')))
            .collect())
    }

    /// Download several events at once → (href, etag, iCalendar text).
    pub async fn multiget(&self, cal: &str, hrefs: &[String]) -> Result<Vec<(String, String, String)>> {
        if hrefs.is_empty() {
            return Ok(vec![]);
        }
        let list: String = hrefs
            .iter()
            .map(|h| {
                let path = reqwest::Url::parse(h).map(|u| u.path().to_string()).unwrap_or_else(|_| h.clone());
                format!("<d:href>{}</d:href>", quick_xml::escape::escape(&path))
            })
            .collect();
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-multiget xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop>{list}</c:calendar-multiget>"#
        );
        let (status, text, _) = self.req("REPORT", cal, Some("1"), Some(body), &[]).await?;
        if !status.is_success() && status.as_u16() != 207 {
            return Err(MailError::Net(format!("CalDAV multiget {cal}: {status}")));
        }
        let tree = parse_xml(&text).ok_or_else(|| MailError::Net("CalDAV: unreadable response".into()))?;
        let mut rs = vec![];
        tree.find_all("response", &mut rs);
        Ok(rs
            .into_iter()
            .filter_map(|r| Some((absolute(cal, &r.text_of("href")?), r.text_of("getetag").unwrap_or_default(), r.text_of("calendar-data")?)))
            .collect())
    }

    /// Create or update an event. `etag`: Some for updates (If-Match), None for new (If-None-Match: *).
    pub async fn put(&self, href: &str, ics: &str, etag: Option<&str>) -> Result<Option<String>> {
        let mut headers = vec![("Content-Type", "text/calendar; charset=utf-8")];
        match etag {
            Some(e) if !e.is_empty() => headers.push(("If-Match", e)),
            _ => headers.push(("If-None-Match", "*")),
        }
        let (status, _, new_etag) = self.req("PUT", href, None, Some(ics.to_string()), &headers).await?;
        if status == StatusCode::PRECONDITION_FAILED {
            return Err(MailError::Net("conflict: the event changed on the server".into()));
        }
        if !status.is_success() {
            return Err(MailError::Net(format!("CalDAV PUT: {status}")));
        }
        Ok(new_etag)
    }

    pub async fn delete(&self, href: &str, etag: Option<&str>) -> Result<()> {
        let headers: Vec<(&str, &str)> = etag.filter(|e| !e.is_empty()).map(|e| vec![("If-Match", e)]).unwrap_or_default();
        let (status, _, _) = self.req("DELETE", href, None, None, &headers).await?;
        if status.is_success() || status == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(MailError::Net(format!("CalDAV DELETE: {status}")))
        }
    }

    /// Rename a collection (PROPPATCH displayname).
    pub async fn set_display_name(&self, url: &str, name: &str) -> Result<()> {
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><d:propertyupdate xmlns:d="DAV:"><d:set><d:prop><d:displayname>{}</d:displayname></d:prop></d:set></d:propertyupdate>"#,
            quick_xml::escape::escape(name)
        );
        let (status, _, _) = self.req("PROPPATCH", url, None, Some(body), &[]).await?;
        if status.is_success() || status.as_u16() == 207 {
            Ok(())
        } else {
            Err(MailError::Net(format!("CalDAV PROPPATCH: {status}")))
        }
    }

    /// Plain GET (ICS subscriptions, webcal).
    pub async fn get(&self, url: &str) -> Result<String> {
        let url = url.replacen("webcal://", "https://", 1);
        let mut rb = self.client.get(&url);
        if !self.user.is_empty() {
            rb = rb.basic_auth(&self.user, Some(&self.pass));
        }
        let resp = rb.send().await.map_err(|e| MailError::Net(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(MailError::Net(format!("{url}: {}", resp.status())));
        }
        resp.text().await.map_err(|e| MailError::Net(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multistatus() {
        let xml = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:cal="urn:ietf:params:xml:ns:caldav" xmlns:x1="http://apple.com/ns/ical/">
          <d:response><d:href>/dav/calendars/andrei/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>
          <d:response><d:href>/dav/calendars/andrei/work/</d:href><d:propstat><d:prop>
            <d:resourcetype><d:collection/><cal:calendar/></d:resourcetype><d:displayname>Work</d:displayname>
            <x1:calendar-color>#7B6FD6FF</x1:calendar-color>
            <d:current-user-privilege-set><d:privilege><d:read/></d:privilege><d:privilege><d:write/></d:privilege></d:current-user-privilege-set>
          </d:prop></d:propstat></d:response></d:multistatus>"#;
        let t = parse_xml(xml).unwrap();
        let mut rs = vec![];
        t.find_all("response", &mut rs);
        assert_eq!(rs.len(), 2);
        assert!(rs[1].find("resourcetype").unwrap().child("calendar").is_some());
        assert_eq!(rs[1].text_of("displayname").as_deref(), Some("Work"));
        assert_eq!(absolute("https://dav.firma.ro/dav/", "/dav/calendars/andrei/work/"), "https://dav.firma.ro/dav/calendars/andrei/work/");
    }
}

#[cfg(test)]
mod xml_tests {
    #[test]
    fn entities_and_character_references_are_decoded() {
        let n = super::parse_xml(r#"<d:multistatus xmlns:d="DAV:"><d:displayname>Sales &amp; Ops &#233;quipe &lt;2026&gt; &unknown;</d:displayname></d:multistatus>"#).unwrap();
        assert_eq!(n.text_of("displayname").as_deref(), Some("Sales & Ops équipe <2026> &unknown;"));
    }
}
