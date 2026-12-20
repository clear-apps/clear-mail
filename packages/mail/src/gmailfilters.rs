//! Gmail filters (Gmail has no Sieve): two-way sync through the Gmail API for accounts signed in
//! with Google, and import / export of Gmail's own `mailFilters.xml` (Gmail › Settings › Filters ›
//! Export / Import) for accounts on an app password.
//!
//! A filter maps onto a Clear Mail rule: From / To / Subject / "Has the words" / size become conditions,
//! "Doesn't have" becomes exceptions; labels become *move to* (when the filter skips the Inbox) or
//! *copy to*; star → flag; mark as read → read; delete → delete; spam → junk; forward → forward.
//! Filters using what Clear Mail has no counterpart for (categories, "never send to spam", "always mark
//! as important", archive without a label) stay as they are: shown as server rules, written back
//! unchanged.
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::error::{MailError, Result};
use crate::imap::{decode_utf7, encode_utf7};
use crate::rules::{split_values, Action, Condition, Rule};

/// A Gmail filter with label *names* (system labels keep their ids: INBOX, UNREAD, STARRED…).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GFilter {
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub to: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub negated_query: String,
    #[serde(default)]
    pub has_attachment: bool,
    /// (larger, bytes)
    #[serde(default)]
    pub size: Option<(bool, i64)>,
    #[serde(default)]
    pub add: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
    #[serde(default)]
    pub forward: String,
}

impl GFilter {
    /// Label order doesn't matter to Gmail: sort, so equal filters compare equal.
    pub fn normalized(mut self) -> Self {
        self.add.sort();
        self.add.dedup();
        self.remove.sort();
        self.remove.dedup();
        self
    }
}

const SYSTEM: [&str; 6] = ["INBOX", "UNREAD", "STARRED", "TRASH", "SPAM", "IMPORTANT"];

fn is_system(l: &str) -> bool {
    SYSTEM.contains(&l) || l.starts_with("CATEGORY_")
}

fn cond(field: &str, op: &str, value: &str) -> Condition {
    Condition { field: field.into(), op: op.into(), value: value.into() }
}

/// "a OR b" / "{a b}" → "a, b" (Clear Mail's value list).
fn values_of(v: &str) -> String {
    let v = v.trim().trim_start_matches('{').trim_end_matches('}').trim_start_matches('(').trim_end_matches(')');
    v.split(" OR ").flat_map(|x| x.split(" | ")).map(|x| x.trim()).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ")
}

fn kept_as_is(f: &GFilter, name: &str) -> Rule {
    Rule {
        id: String::new(),
        name: name.into(),
        enabled: true,
        match_mode: "all".into(),
        conditions: vec![],
        actions: vec![Action { kind: "gmail".into(), value: serde_json::to_string(f).unwrap_or_default() }],
        exceptions: vec![],
        stop: false,
        accounts: vec![],
    }
}

/// A readable name for a filter Clear Mail hasn't named ("From eon.ro → Facturi").
pub fn describe(f: &GFilter) -> String {
    let what = [("From", &f.from), ("To", &f.to), ("Subject", &f.subject), ("Words", &f.query)]
        .iter()
        .find(|(_, v)| !v.is_empty())
        .map(|(k, v)| format!("{k} {}", values_of(v)))
        .unwrap_or_else(|| "Gmail filter".into());
    match f.add.iter().find(|l| !is_system(l)) {
        Some(l) => format!("{what} → {l}"),
        None => what,
    }
}

/// Gmail filter → Clear Mail rule (`name`: the rule's name when Clear Mail knows it).
pub fn to_rule(f: &GFilter, name: Option<&str>) -> Rule {
    let name = name.map(str::to_string).unwrap_or_else(|| describe(f));
    let mut conditions = vec![];
    if !f.from.is_empty() {
        conditions.push(cond("from", "contains", &values_of(&f.from)));
    }
    if !f.to.is_empty() {
        conditions.push(cond("to", "contains", &values_of(&f.to)));
    }
    if !f.subject.is_empty() {
        conditions.push(cond("subject", "contains", &values_of(&f.subject)));
    }
    let mut query = f.query.trim().to_string();
    if f.has_attachment {
        query = format!("{query} has:attachment").trim().to_string();
    }
    if !query.is_empty() {
        conditions.push(cond("query", "contains", &query));
    }
    if let Some((larger, bytes)) = f.size {
        conditions.push(cond("size", if larger { "over" } else { "under" }, &(bytes / 1024).to_string()));
    }
    let exceptions = if f.negated_query.trim().is_empty() { vec![] } else { vec![cond("query", "contains", f.negated_query.trim())] };

    let mut actions = vec![];
    let skips_inbox = f.remove.iter().any(|l| l == "INBOX");
    let labels: Vec<&String> = f.add.iter().filter(|l| !is_system(l)).collect();
    let unsupported = f.add.iter().any(|l| l == "IMPORTANT" || l.starts_with("CATEGORY_"))
        || f.remove.iter().any(|l| !["INBOX", "UNREAD"].contains(&l.as_str()))
        || (skips_inbox && labels.is_empty() && !f.add.iter().any(|l| l == "TRASH" || l == "SPAM"))
        || conditions.is_empty();
    if unsupported {
        return kept_as_is(f, &name);
    }
    for l in &labels {
        actions.push(Action { kind: if skips_inbox { "move" } else { "copy" }.into(), value: encode_utf7(l) });
    }
    for l in &f.add {
        match l.as_str() {
            "STARRED" => actions.push(Action { kind: "flag".into(), value: String::new() }),
            "TRASH" => actions.push(Action { kind: "delete".into(), value: String::new() }),
            "SPAM" => actions.push(Action { kind: "junk".into(), value: String::new() }),
            _ => {}
        }
    }
    if f.remove.iter().any(|l| l == "UNREAD") {
        actions.push(Action { kind: "read".into(), value: String::new() });
    }
    if !f.forward.is_empty() {
        actions.push(Action { kind: "forward".into(), value: f.forward.clone() });
    }
    if actions.is_empty() {
        return kept_as_is(f, &name);
    }
    Rule { id: String::new(), name, enabled: true, match_mode: "all".into(), conditions, actions, exceptions, stop: false, accounts: vec![] }
}

/// A Gmail search term for one condition.
fn term(c: &Condition) -> std::result::Result<String, String> {
    let vals = split_values(&c.value);
    let one = |prefix: &str| -> std::result::Result<String, String> {
        if c.op == "matches" {
            return Err("Gmail filters have no wildcards".into());
        }
        let v: Vec<String> = vals.iter().map(|v| if c.op == "domain" { format!("@{v}") } else { v.clone() }).collect();
        let joined = if v.len() == 1 { v[0].clone() } else { format!("({})", v.join(" OR ")) };
        Ok(if prefix.is_empty() { joined } else { format!("{prefix}:{joined}") })
    };
    match c.field.as_str() {
        "from" => one("from"),
        "to" => one("to"),
        "cc" => one("cc"),
        "subject" => one("subject"),
        "body" => one(""),
        "query" => Ok(c.value.trim().to_string()),
        "header:List-Id" | "header:list-id" => one("list"),
        "size" => {
            let kb: i64 = c.value.trim().parse().unwrap_or(0);
            Ok(format!("{}:{}k", if c.op == "under" { "smaller" } else { "larger" }, kb))
        }
        f => Err(format!("Gmail can't filter on {f}")),
    }
}

/// Clear Mail rule → Gmail filter. Err explains why the rule can't be a Gmail filter (Clear Mail then runs
/// it itself while it is open).
pub fn from_rule(r: &Rule) -> std::result::Result<GFilter, String> {
    if let Some(raw) = r.actions.iter().find(|a| a.kind == "gmail") {
        return serde_json::from_str(&raw.value).map_err(|e| e.to_string());
    }
    if r.actions.iter().any(|a| a.kind == "sieve") {
        return Err("a Sieve server rule".into());
    }
    if !r.enabled {
        return Err("disabled (Gmail filters can't be switched off)".into());
    }
    let mut f = GFilter::default();
    if r.match_mode == "any" && r.conditions.len() > 1 {
        let ts = r.conditions.iter().map(term).collect::<std::result::Result<Vec<_>, _>>()?;
        f.query = format!("{{{}}}", ts.join(" "));
    } else {
        let mut extra = vec![];
        for c in &r.conditions {
            let simple = c.op != "domain" && c.op != "matches";
            match c.field.as_str() {
                "from" if f.from.is_empty() && simple => f.from = split_values(&c.value).join(" OR "),
                "to" if f.to.is_empty() && simple => f.to = split_values(&c.value).join(" OR "),
                "subject" if f.subject.is_empty() && simple => f.subject = split_values(&c.value).join(" OR "),
                "size" if f.size.is_none() => f.size = Some((c.op != "under", c.value.trim().parse::<i64>().unwrap_or(0) * 1024)),
                _ => extra.push(term(c)?),
            }
        }
        f.query = extra.join(" ");
    }
    if f.query.contains("has:attachment") && r.match_mode != "any" {
        f.query = f.query.replace("has:attachment", "").split_whitespace().collect::<Vec<_>>().join(" ");
        f.has_attachment = true;
    }
    if !r.exceptions.is_empty() {
        let ts = r.exceptions.iter().map(term).collect::<std::result::Result<Vec<_>, _>>()?;
        f.negated_query = if ts.len() == 1 { ts[0].clone() } else { format!("{{{}}}", ts.join(" ")) };
    }
    for a in &r.actions {
        match a.kind.as_str() {
            "move" => {
                f.add.push(decode_utf7(&a.value));
                f.remove.push("INBOX".into());
            }
            "copy" => f.add.push(decode_utf7(&a.value)),
            "flag" => f.add.push("STARRED".into()),
            "read" => f.remove.push("UNREAD".into()),
            "delete" => f.add.push("TRASH".into()),
            "junk" => f.add.push("SPAM".into()),
            "forward" if f.forward.is_empty() => f.forward = a.value.clone(),
            k => return Err(format!("Gmail filters can't \"{k}\"")),
        }
    }
    let f = f.normalized();
    if f.from.is_empty() && f.to.is_empty() && f.subject.is_empty() && f.query.is_empty() && f.size.is_none() && !f.has_attachment {
        return Err("no conditions".into());
    }
    Ok(f)
}

/// A rule as Gmail will hold it (written and read back), for the three-way merge.
pub fn gmail_form(r: &Rule) -> Option<Rule> {
    let f = from_rule(r).ok()?;
    Some(to_rule(&f, Some(&r.name)))
}

// ── mailFilters.xml ─────────────────────────────────────────────────────────

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('\'', "&apos;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Gmail's export format (Atom with apps:property).
pub fn to_xml(filters: &[GFilter]) -> String {
    let mut out = String::from("<?xml version='1.0' encoding='UTF-8'?><feed xmlns='http://www.w3.org/2005/Atom' xmlns:apps='http://schemas.google.com/apps/2006'>\n<title>Mail Filters</title>\n");
    for (i, f) in filters.iter().enumerate() {
        out.push_str(&format!("<entry>\n<category term='filter'></category>\n<title>Mail Filter</title>\n<id>tag:mail.google.com,2008:filter:clear{i}</id>\n<content></content>\n"));
        let mut p = |k: &str, v: &str| out.push_str(&format!("<apps:property name='{k}' value='{}'/>\n", xml_escape(v)));
        for (k, v) in [("from", &f.from), ("to", &f.to), ("subject", &f.subject), ("hasTheWord", &f.query), ("doesNotHaveTheWord", &f.negated_query), ("forwardTo", &f.forward)] {
            if !v.is_empty() {
                p(k, v);
            }
        }
        if f.has_attachment {
            p("hasAttachment", "true");
        }
        if let Some((larger, bytes)) = f.size {
            p("size", &bytes.to_string());
            p("sizeOperator", if larger { "s_sl" } else { "s_ss" });
            p("sizeUnit", "s_sb");
        }
        for l in &f.add {
            match l.as_str() {
                "STARRED" => p("shouldStar", "true"),
                "TRASH" => p("shouldTrash", "true"),
                "SPAM" => p("shouldSpam", "true"),
                "IMPORTANT" => p("shouldAlwaysMarkAsImportant", "true"),
                c if c.starts_with("CATEGORY_") => p("smartLabelToApply", &format!("^smartlabel_{}", c[9..].to_lowercase())),
                l => p("label", l),
            }
        }
        for l in &f.remove {
            match l.as_str() {
                "INBOX" => p("shouldArchive", "true"),
                "UNREAD" => p("shouldMarkAsRead", "true"),
                "SPAM" => p("shouldNeverSpam", "true"),
                "IMPORTANT" => p("shouldNeverMarkAsImportant", "true"),
                _ => {}
            }
        }
        out.push_str("</entry>\n");
    }
    out.push_str("</feed>\n");
    out
}

/// Read a mailFilters.xml exported from Gmail.
pub fn from_xml(xml: &str) -> Result<Vec<GFilter>> {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_str(xml);
    let mut out = vec![];
    let mut cur: Option<GFilter> = None;
    let mut unit = 1i64;
    loop {
        match r.read_event().map_err(|e| MailError::Other(format!("not a Gmail filters file: {e}")))? {
            Event::Start(e) if e.local_name().as_ref() == b"entry" => {
                cur = Some(GFilter::default());
                unit = 1;
            }
            Event::End(e) if e.local_name().as_ref() == b"entry" => {
                if let Some(mut f) = cur.take() {
                    if let Some((l, b)) = f.size {
                        f.size = Some((l, b * unit));
                    }
                    out.push(f.normalized());
                }
            }
            Event::Empty(e) | Event::Start(e) if e.local_name().as_ref() == b"property" => {
                let Some(f) = cur.as_mut() else { continue };
                let mut name = String::new();
                let mut value = String::new();
                for a in e.attributes().flatten() {
                    let v = a.unescape_value().map(|v| v.to_string()).unwrap_or_default();
                    match a.key.local_name().as_ref() {
                        b"name" => name = v,
                        b"value" => value = v,
                        _ => {}
                    }
                }
                let yes = value == "true";
                match name.as_str() {
                    "from" => f.from = value,
                    "to" => f.to = value,
                    "subject" => f.subject = value,
                    "hasTheWord" => f.query = value,
                    "doesNotHaveTheWord" => f.negated_query = value,
                    "hasAttachment" => f.has_attachment = yes,
                    "forwardTo" => f.forward = value,
                    "label" => f.add.push(value),
                    "shouldStar" if yes => f.add.push("STARRED".into()),
                    "shouldTrash" if yes => f.add.push("TRASH".into()),
                    "shouldSpam" if yes => f.add.push("SPAM".into()),
                    "shouldAlwaysMarkAsImportant" if yes => f.add.push("IMPORTANT".into()),
                    "shouldArchive" if yes => f.remove.push("INBOX".into()),
                    "shouldMarkAsRead" if yes => f.remove.push("UNREAD".into()),
                    "shouldNeverSpam" if yes => f.remove.push("SPAM".into()),
                    "shouldNeverMarkAsImportant" if yes => f.remove.push("IMPORTANT".into()),
                    "smartLabelToApply" => {
                        if let Some(c) = value.strip_prefix("^smartlabel_") {
                            f.add.push(format!("CATEGORY_{}", c.to_uppercase()));
                        }
                    }
                    "size" => f.size = Some((f.size.map(|s| s.0).unwrap_or(true), value.parse().unwrap_or(0))),
                    "sizeOperator" => f.size = Some((value != "s_ss", f.size.map(|s| s.1).unwrap_or(0))),
                    "sizeUnit" => {
                        unit = match value.as_str() {
                            "s_skb" => 1024,
                            "s_smb" => 1024 * 1024,
                            _ => 1,
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

// ── Gmail API ───────────────────────────────────────────────────────────────

const API: &str = "https://gmail.googleapis.com/gmail/v1/users/me";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiCriteria {
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    negated_query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_attachment: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    size_comparison: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiAction {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    add_label_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    remove_label_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forward: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiFilter {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(default)]
    criteria: ApiCriteria,
    #[serde(default)]
    action: ApiAction,
}

#[derive(Debug, Clone, Deserialize)]
struct ApiLabel {
    id: String,
    name: String,
}

fn opt(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

fn api_to_g(f: &ApiFilter, names: &HashMap<String, String>) -> GFilter {
    let name = |id: &String| names.get(id).cloned().unwrap_or_else(|| id.clone());
    let c = &f.criteria;
    GFilter {
        from: c.from.clone().unwrap_or_default(),
        to: c.to.clone().unwrap_or_default(),
        subject: c.subject.clone().unwrap_or_default(),
        query: c.query.clone().unwrap_or_default(),
        negated_query: c.negated_query.clone().unwrap_or_default(),
        has_attachment: c.has_attachment.unwrap_or(false),
        size: c.size.map(|s| (c.size_comparison.as_deref() != Some("smaller"), s)),
        add: f.action.add_label_ids.iter().map(name).collect(),
        remove: f.action.remove_label_ids.iter().map(name).collect(),
        forward: f.action.forward.clone().unwrap_or_default(),
    }
    .normalized()
}

fn g_to_api(f: &GFilter, ids: &HashMap<String, String>) -> ApiFilter {
    let id = |n: &String| if is_system(n) { n.clone() } else { ids.get(n).cloned().unwrap_or_else(|| n.clone()) };
    ApiFilter {
        id: None,
        criteria: ApiCriteria {
            from: opt(&f.from),
            to: opt(&f.to),
            subject: opt(&f.subject),
            query: opt(&f.query),
            negated_query: opt(&f.negated_query),
            has_attachment: f.has_attachment.then_some(true),
            size: f.size.map(|s| s.1),
            size_comparison: f.size.map(|s| if s.0 { "larger".into() } else { "smaller".into() }),
        },
        action: ApiAction { add_label_ids: f.add.iter().map(id).collect(), remove_label_ids: f.remove.iter().map(id).collect(), forward: opt(&f.forward) },
    }
}

struct Api {
    http: reqwest::Client,
    token: String,
}

impl Api {
    async fn call<T: serde::de::DeserializeOwned>(&self, method: reqwest::Method, path: &str, body: Option<serde_json::Value>) -> Result<T> {
        let mut req = self.http.request(method, format!("{API}{path}")).bearer_auth(&self.token);
        if let Some(b) = body {
            req = req.header(reqwest::header::CONTENT_TYPE, "application/json").body(serde_json::to_vec(&b).unwrap_or_default());
        }
        let resp = req.send().await.map_err(|e| MailError::Net(format!("Gmail: {e}")))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            if status.as_u16() == 403 && text.contains("insufficient") {
                return Err(MailError::Other("sign in to Google again in Settings › Accounts so Clear Mail may read and change Gmail filters".into()));
            }
            if status.as_u16() == 403 && text.contains("has not been used") {
                return Err(MailError::Other("the Gmail API is not enabled for Clear Mail's Google project yet".into()));
            }
            let msg = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v["error"]["message"].as_str().map(String::from)).unwrap_or(text);
            return Err(MailError::Other(format!("Gmail: {msg}")));
        }
        serde_json::from_str(if text.trim().is_empty() { "null" } else { &text }).map_err(|e| MailError::Other(format!("Gmail: {e}")))
    }
}

impl crate::MailEngine {
    /// Two-way sync of Clear Mail rules with a Gmail account's filters. Returns the number of Clear Mail rules
    /// Gmail can't hold (Clear Mail runs those itself while it is open).
    pub(crate) async fn sync_gmail(&self, account: &crate::model::Account) -> Result<usize> {
        let cred = self.credential(&account.id).await?;
        let token = cred.strip_prefix(crate::oauth::TOKEN_PREFIX).ok_or_else(|| MailError::Other("Gmail filters need Google sign-in (not an app password)".into()))?.to_string();
        let api = Api { http: crate::tls::http_client(std::time::Duration::from_secs(20)), token };
        #[derive(Deserialize)]
        struct Labels {
            #[serde(default)]
            labels: Vec<ApiLabel>,
        }
        #[derive(Deserialize)]
        struct Filters {
            #[serde(default)]
            filter: Vec<ApiFilter>,
        }
        let labels: Labels = api.call(reqwest::Method::GET, "/labels", None).await?;
        let mut name_of: HashMap<String, String> = labels.labels.iter().map(|l| (l.id.clone(), l.name.clone())).collect();
        let mut id_of: HashMap<String, String> = labels.labels.iter().map(|l| (l.name.clone(), l.id.clone())).collect();
        let filters: Option<Filters> = api.call(reqwest::Method::GET, "/settings/filters", None).await?;
        let filters = filters.map(|f| f.filter).unwrap_or_default();

        let map_key = format!("gmail-map:{}", account.id);
        let base_key = format!("gmail-base:{}", account.id);
        // filter id → rule id
        let map: HashMap<String, String> = self.db(|s| s.setting(&map_key))?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        let base: Vec<Rule> = self.db(|s| s.setting(&base_key))?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        let remote: Vec<Rule> = filters
            .iter()
            .map(|f| {
                let rid = f.id.as_ref().and_then(|i| map.get(i)).cloned().unwrap_or_default();
                let name = base.iter().find(|b| b.id == rid).map(|b| b.name.clone());
                Rule { id: rid, ..to_rule(&api_to_g(f, &name_of), name.as_deref()) }
            })
            .collect();
        let others: Vec<String> = self.accounts()?.into_iter().map(|a| a.id).filter(|i| *i != account.id).collect();
        let norm = |r: &Rule| gmail_form(r).unwrap_or_else(|| r.clone());
        let m = crate::serverrules::merge(&base, &remote, &self.rules()?, &account.id, &others, &norm);
        if m.changed {
            self.db(|s| s.replace_rules(&m.rules))?;
            (self.notify)("rules", &account.id);
        }
        // filter id ↔ rule id after the merge (new server filters got new rule ids).
        let mut by_rule: HashMap<String, (String, GFilter)> = HashMap::new();
        for (f, rid) in filters.iter().zip(&m.remote_ids) {
            if let Some(fid) = &f.id {
                by_rule.insert(rid.clone(), (fid.clone(), api_to_g(f, &name_of)));
            }
        }

        // Write Clear Mail's rules: unchanged filters stay, changed ones are replaced (Gmail can't edit).
        let mut new_map: HashMap<String, String> = HashMap::new();
        let mut snapshot = vec![];
        let mut not_in_gmail = 0;
        let mut desktop_ids = vec![];
        let wanted: Vec<Rule> = m.rules.iter().filter(|r| r.accounts.is_empty() || r.accounts.contains(&account.id)).cloned().collect();
        for r in &wanted {
            let Ok(g) = from_rule(r) else {
                not_in_gmail += 1;
                desktop_ids.push(r.id.clone());
                continue;
            };
            let current = by_rule.remove(&r.id);
            let fid = match current {
                Some((fid, cur)) if cur == g => fid,
                other => {
                    let missing: Vec<String> = g.add.iter().filter(|l| !is_system(l) && !id_of.contains_key(*l)).cloned().collect();
                    for l in &missing {
                        let made: ApiLabel = api
                            .call(reqwest::Method::POST, "/labels", Some(serde_json::json!({"name": l, "labelListVisibility": "labelShow", "messageListVisibility": "show"})))
                            .await?;
                        name_of.insert(made.id.clone(), made.name.clone());
                        id_of.insert(made.name, made.id);
                    }
                    let created: std::result::Result<ApiFilter, _> =
                        api.call(reqwest::Method::POST, "/settings/filters", Some(serde_json::to_value(g_to_api(&g, &id_of)).unwrap_or_default())).await;
                    let Ok(created) = created else {
                        not_in_gmail += 1; // e.g. a forward address Gmail hasn't verified
                        desktop_ids.push(r.id.clone());
                        if let Some((old, _)) = other {
                            by_rule.insert(r.id.clone(), (old, GFilter::default()));
                        }
                        continue;
                    };
                    if let Some((old, _)) = other {
                        let _: Option<serde_json::Value> = api.call(reqwest::Method::DELETE, &format!("/settings/filters/{old}"), None).await.unwrap_or(None);
                    }
                    created.id.unwrap_or_default()
                }
            };
            new_map.insert(fid, r.id.clone());
            snapshot.push(Rule { id: r.id.clone(), ..to_rule(&g, Some(&r.name)) });
        }
        // Filters whose rule is gone from Clear Mail (or no longer applies here).
        for (_, (fid, _)) in by_rule {
            let _: Option<serde_json::Value> = api.call(reqwest::Method::DELETE, &format!("/settings/filters/{fid}"), None).await.unwrap_or(None);
        }
        self.db(|s| s.set_setting(&map_key, &serde_json::to_string(&new_map).unwrap_or_default()))?;
        self.db(|s| s.set_setting(&base_key, &serde_json::to_string(&snapshot).unwrap_or_default()))?;
        self.db(|s| s.set_setting(&format!("desktop-rules:{}", account.id), &serde_json::to_string(&desktop_ids).unwrap_or_default()))?;
        Ok(not_in_gmail)
    }

    /// Rules as a Gmail mailFilters.xml (Gmail › Settings › Filters › Import filters).
    pub fn export_gmail_xml(&self, account_id: Option<&str>) -> Result<(String, usize)> {
        let rules = self.rules()?;
        let mine: Vec<&Rule> = rules.iter().filter(|r| account_id.is_none_or(|a| r.accounts.is_empty() || r.accounts.iter().any(|x| x == a))).collect();
        let filters: Vec<GFilter> = mine.iter().filter_map(|r| from_rule(r).ok()).collect();
        let skipped = mine.len() - filters.len();
        Ok((to_xml(&filters), skipped))
    }

    /// Add the filters of a Gmail mailFilters.xml as Clear Mail rules for an account.
    pub async fn import_gmail_xml(&self, path: &std::path::Path, account_id: &str) -> Result<usize> {
        let xml = std::fs::read_to_string(path)?;
        let filters = from_xml(&xml)?;
        let mut rules = self.rules()?;
        let mut n = 0;
        for f in &filters {
            let r = to_rule(f, None);
            if rules.iter().any(|x| crate::serverrules::content(x) == crate::serverrules::content(&r)) {
                continue;
            }
            rules.push(Rule { id: uuid::Uuid::new_v4().to_string(), accounts: vec![account_id.to_string()], ..r });
            n += 1;
        }
        self.db(|s| s.replace_rules(&rules))?;
        self.publish_rules().await;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version='1.0' encoding='UTF-8'?><feed xmlns='http://www.w3.org/2005/Atom' xmlns:apps='http://schemas.google.com/apps/2006'>
	<title>Mail Filters</title>
	<entry>
		<category term='filter'></category>
		<title>Mail Filter</title>
		<apps:property name='from' value='eon.ro OR digi.ro'/>
		<apps:property name='label' value='Facturi'/>
		<apps:property name='shouldArchive' value='true'/>
		<apps:property name='shouldMarkAsRead' value='true'/>
	</entry>
	<entry>
		<category term='filter'></category>
		<apps:property name='subject' value='urgent'/>
		<apps:property name='shouldStar' value='true'/>
		<apps:property name='label' value='Clienți/Delta'/>
	</entry>
	<entry>
		<apps:property name='hasTheWord' value='unsubscribe'/>
		<apps:property name='smartLabelToApply' value='^smartlabel_promo'/>
	</entry>
	<entry>
		<apps:property name='from' value='banca.ro'/>
		<apps:property name='size' value='5'/>
		<apps:property name='sizeOperator' value='s_sl'/>
		<apps:property name='sizeUnit' value='s_smb'/>
		<apps:property name='shouldTrash' value='true'/>
	</entry>
</feed>"#;

    #[test]
    fn reads_gmail_export() {
        let fs = from_xml(XML).unwrap();
        assert_eq!(fs.len(), 4);
        let r = to_rule(&fs[0], None);
        assert_eq!(r.name, "From eon.ro, digi.ro → Facturi");
        assert_eq!(r.conditions, [cond("from", "contains", "eon.ro, digi.ro")]);
        assert_eq!(r.actions, [Action { kind: "move".into(), value: "Facturi".into() }, Action { kind: "read".into(), value: String::new() }]);
        let r = to_rule(&fs[1], None);
        assert_eq!(r.actions[0], Action { kind: "copy".into(), value: encode_utf7("Clienți/Delta") });
        assert_eq!(r.actions[1].kind, "flag");
        // Categories have no Clear Mail counterpart: kept as they are.
        assert_eq!(to_rule(&fs[2], None).actions[0].kind, "gmail");
        let r = to_rule(&fs[3], None);
        assert_eq!(r.conditions[1], cond("size", "over", "5120"));
        assert_eq!(r.actions[0].kind, "delete");
    }

    #[test]
    fn rules_round_trip_through_gmail() {
        for f in from_xml(XML).unwrap() {
            let r = to_rule(&f, None);
            let back = from_rule(&r).unwrap();
            assert_eq!(back, f, "{r:?}");
        }
        // Written as XML and read back: the same filters.
        let fs = from_xml(XML).unwrap();
        assert_eq!(from_xml(&to_xml(&fs)).unwrap(), fs);
    }

    #[test]
    fn clear_rules_as_gmail_filters() {
        let r = Rule {
            id: "x".into(),
            name: "Facturi".into(),
            enabled: true,
            match_mode: "any".into(),
            conditions: vec![cond("from", "domain", "eon.ro"), cond("subject", "contains", "factura")],
            actions: vec![Action { kind: "move".into(), value: "Facturi".into() }, Action { kind: "flag".into(), value: String::new() }],
            exceptions: vec![cond("subject", "contains", "promo")],
            stop: true,
            accounts: vec![],
        };
        let f = from_rule(&r).unwrap();
        assert_eq!(f.query, "{from:@eon.ro subject:factura}");
        assert_eq!(f.negated_query, "subject:promo");
        assert_eq!(f.add, ["Facturi", "STARRED"]);
        assert_eq!(f.remove, ["INBOX"]);
        let header = Rule { conditions: vec![cond("header:X-Spam", "contains", "yes")], ..r.clone() };
        assert!(from_rule(&header).is_err(), "Gmail can't test arbitrary headers: Clear Mail runs it");
        // The merge sees a rule exactly as Gmail returns it.
        let g = gmail_form(&r).unwrap();
        assert_eq!(gmail_form(&g).unwrap(), g);
    }
}
