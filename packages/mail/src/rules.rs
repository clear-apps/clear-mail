//! Rules & filters (design 5d) and automatic replies (design 4a), compiled to Sieve (RFC 5228 +
//! fileinto, imap4flags, copy, vacation, date, relational) and stored on the server via ManageSieve,
//! so they run when the app is closed. Servers without Sieve get the same rules run by the app.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Condition {
    /// from | to | cc | subject | body | header:<Name> | size
    pub field: String,
    /// contains | is | domain | starts | matches | over | under
    pub op: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    /// move | copy | flag | read | delete | forward | junk | keyword
    pub kind: String,
    /// Folder path, address or keyword.
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// all | any
    pub match_mode: String,
    pub conditions: Vec<Condition>,
    pub actions: Vec<Action>,
    pub exceptions: Vec<Condition>,
    pub stop: bool,
    /// Empty = every account.
    pub accounts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OutOfOffice {
    pub enabled: bool,
    /// Unix seconds; None = until turned off.
    pub from: Option<i64>,
    pub until: Option<i64>,
    pub subject: String,
    pub internal_html: String,
    /// none | contacts | everyone
    pub external: String,
    pub external_html: String,
    /// Empty = every account.
    pub accounts: Vec<String>,
    pub days: i64,
    pub block_calendar: bool,
    pub decline_invites: bool,
    pub forward_urgent_to: String,
    /// Cancel (as organizer) or decline (as attendee) meetings in the period when turning on.
    #[serde(default)]
    pub cancel_meetings: bool,
    /// No new-mail notifications on this computer while away.
    #[serde(default)]
    pub pause_notifications: bool,
}

fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn list(values: &[String]) -> String {
    if values.len() == 1 {
        q(&values[0])
    } else {
        format!("[{}]", values.iter().map(|v| q(v)).collect::<Vec<_>>().join(", "))
    }
}

/// Values separated by commas or semicolons ("eon.ro, orange.ro").
pub fn split_values(v: &str) -> Vec<String> {
    v.split([',', ';']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

fn test(c: &Condition, req: &mut Vec<&'static str>) -> Option<String> {
    let mut vals = split_values(&c.value);
    if vals.is_empty() && c.field.starts_with("header:") {
        vals.push(String::new()); // "header exists", as webmails write it (:contains "")
    }
    if vals.is_empty() && c.field != "size" {
        return None;
    }
    let m = match c.op.as_str() {
        "is" => ":is",
        "matches" => ":matches",
        "starts" => ":matches",
        _ => ":contains",
    };
    let vals: Vec<String> = if c.op == "starts" { vals.iter().map(|v| format!("{v}*")).collect() } else { vals };
    Some(match c.field.as_str() {
        "from" | "to" | "cc" => {
            let hdr = if c.field == "to" { "[\"to\", \"cc\"]".to_string() } else { q(&c.field) };
            if c.op == "domain" {
                format!("address :domain :is {hdr} {}", list(&vals))
            } else {
                format!("address :all {m} {hdr} {}", list(&vals))
            }
        }
        "subject" => format!("header {m} \"subject\" {}", list(&vals)),
        "body" => {
            req.push("body");
            format!("body :text {m} {}", list(&vals))
        }
        "size" => {
            let kb: i64 = c.value.trim().parse().unwrap_or(0);
            format!("size {} {}K", if c.op == "under" { ":under" } else { ":over" }, kb)
        }
        f => {
            let name = f.strip_prefix("header:").unwrap_or(f);
            format!("header {m} {} {}", q(name), list(&vals))
        }
    })
}

/// Sieve for one rule (without the `require` line). `folder` maps a stored folder path to the
/// server's path; `account` filters rules that don't apply.
pub fn compile_rule(r: &Rule, req: &mut Vec<&'static str>) -> Option<String> {
    let title = format!("# rule:[{}]\n", r.name.replace(['\n', ']'], " "));
    // A server rule read from a webmail script: written back exactly as it was.
    if let Some(raw) = r.actions.iter().find(|a| a.kind == "sieve") {
        req.extend(crate::sieveparse::raw_requires(&raw.value));
        return Some(format!("{title}{}\n", raw.value.trim()));
    }
    let tests: Vec<String> = r.conditions.iter().filter_map(|c| test(c, req)).collect();
    let exc: Vec<String> = r.exceptions.iter().filter_map(|c| test(c, req)).collect();
    if tests.is_empty() || r.actions.is_empty() {
        return None;
    }
    let cond = if tests.len() == 1 { tests[0].clone() } else { format!("{} ({})", if r.match_mode == "any" { "anyof" } else { "allof" }, tests.join(", ")) };
    let cond = if exc.is_empty() { cond } else { format!("allof ({cond}, not anyof ({}))", exc.join(", ")) };
    let mut acts = vec![];
    for a in &r.actions {
        acts.push(match a.kind.as_str() {
            "move" => {
                req.push("fileinto");
                format!("fileinto {};", q(&a.value))
            }
            "copy" => {
                req.push("fileinto");
                req.push("copy");
                format!("fileinto :copy {};", q(&a.value))
            }
            "junk" => {
                req.push("fileinto");
                format!("fileinto {};", q(if a.value.is_empty() { "Junk" } else { &a.value }))
            }
            "flag" => {
                req.push("imap4flags");
                "addflag \"\\\\Flagged\";".into()
            }
            "read" => {
                req.push("imap4flags");
                "addflag \"\\\\Seen\";".into()
            }
            "keyword" => {
                req.push("imap4flags");
                format!("addflag {};", q(&a.value))
            }
            "forward" => {
                req.push("copy");
                format!("redirect :copy {};", q(&a.value))
            }
            "delete" => "discard;".into(),
            _ => continue,
        });
    }
    if r.stop {
        acts.push("stop;".into());
    }
    // Disabled rules stay on the server the way Roundcube keeps them: `if false # <test>`.
    let head = if r.enabled { format!("if {cond}") } else { format!("if false # {}", cond.replace('\n', " ")) };
    Some(format!("{title}{head}\n{{\n  {}\n}}\n", acts.join("\n  ")))
}

fn iso(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0).map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default()
}

fn html_to_plain(h: &str) -> String {
    crate::parse::html_to_text(&h.replace("<br>", "\n").replace("<br/>", "\n").replace("</p>", "\n").replace("</div>", "\n")).trim().to_string()
}

/// Sieve vacation block (design 4a): internal vs external message, date range, contacts-only.
pub fn compile_ooo(o: &OutOfOffice, my_domain: &str, my_addresses: &[String], contacts: &[String], req: &mut Vec<&'static str>) -> Option<String> {
    if !o.enabled {
        return None;
    }
    req.push("vacation");
    let mut range = vec![];
    if o.from.is_some() || o.until.is_some() {
        req.push("date");
        req.push("relational");
        if let Some(f) = o.from {
            range.push(format!("currentdate :value \"ge\" \"iso8601\" {}", q(&iso(f))));
        }
        if let Some(u) = o.until {
            range.push(format!("currentdate :value \"lt\" \"iso8601\" {}", q(&iso(u))));
        }
    }
    let days = o.days.clamp(1, 30);
    let subject = if o.subject.trim().is_empty() { "Automatic reply".to_string() } else { o.subject.clone() };
    let vac = |text: &str| format!("vacation :days {days} :subject {} :addresses {} {};", q(&subject), list(&my_addresses.to_vec()), q(&html_to_plain(text)));
    let internal = format!("address :domain :is \"from\" {}", q(my_domain));
    let mut body = format!("if {internal} {{\n    {}\n  }}", vac(&o.internal_html));
    let ext_text = if o.external_html.trim().is_empty() { &o.internal_html } else { &o.external_html };
    match o.external.as_str() {
        "everyone" => body.push_str(&format!(" else {{\n    {}\n  }}", vac(ext_text))),
        "contacts" if !contacts.is_empty() => {
            let cs: Vec<String> = contacts.iter().take(500).cloned().collect();
            body.push_str(&format!(" elsif address :all :is \"from\" {} {{\n    {}\n  }}", list(&cs), vac(ext_text)));
        }
        _ => {}
    }
    let mut out = String::from("# clear:ooo-begin\n");
    if !o.forward_urgent_to.trim().is_empty() {
        req.push("copy");
        out.push_str(&format!(
            "if anyof (header :is \"importance\" \"high\", header :is \"x-priority\" \"1\") {{\n  redirect :copy {};\n}}\n",
            q(o.forward_urgent_to.trim())
        ));
    }
    if range.is_empty() {
        out.push_str(&format!("{body}\n"));
    } else {
        out.push_str(&format!("if allof ({}) {{\n  {body}\n}}\n", range.join(", ")));
    }
    out.push_str("# clear:ooo-end\n");
    Some(out)
}

/// The complete script for one account: OOO first (so it answers even if a rule stops processing), then rules.
pub fn compile_script(rules: &[Rule], ooo: Option<&OutOfOffice>, account_id: &str, my_domain: &str, my_addresses: &[String], contacts: &[String]) -> String {
    let mut req: Vec<&'static str> = vec![];
    let mut parts = vec![];
    if let Some(o) = ooo.filter(|o| o.accounts.is_empty() || o.accounts.iter().any(|a| a == account_id)) {
        parts.extend(compile_ooo(o, my_domain, my_addresses, contacts, &mut req));
    }
    for r in rules.iter().filter(|r| r.accounts.is_empty() || r.accounts.iter().any(|a| a == account_id)) {
        parts.extend(compile_rule(r, &mut req));
    }
    req.sort();
    req.dedup();
    let mut s = String::from("# Filters kept in sync by Clear Mail: edit them in Clear Mail or in your webmail.\n");
    if !req.is_empty() {
        s.push_str(&format!("require [{}];\n", req.iter().map(|r| q(r)).collect::<Vec<_>>().join(", ")));
    }
    s.push('\n');
    s.push_str(&parts.join("\n"));
    s
}

/// Facts the app knows about a message, for running rules locally (servers without Sieve, "Run on existing mail").
pub struct LocalMessage<'a> {
    pub from: &'a str,
    pub to: &'a [String],
    pub subject: &'a str,
    pub body: &'a str,
    pub size_kb: i64,
}

fn local_test(c: &Condition, m: &LocalMessage) -> bool {
    let vals: Vec<String> = split_values(&c.value).into_iter().map(|v| v.to_lowercase()).collect();
    let check = |hay: &str| -> bool {
        let h = hay.to_lowercase();
        vals.iter().any(|v| match c.op.as_str() {
            "is" => h == *v,
            "starts" => h.starts_with(v.as_str()),
            "domain" => h.rsplit_once('@').map(|(_, d)| d == v).unwrap_or(false),
            "matches" => glob(v, &h),
            _ => h.contains(v.as_str()),
        })
    };
    match c.field.as_str() {
        "from" => check(m.from),
        "to" | "cc" => m.to.iter().any(|t| check(t)),
        "subject" => check(m.subject),
        "body" => check(m.body),
        "size" => {
            let kb: i64 = c.value.trim().parse().unwrap_or(0);
            if c.op == "under" {
                m.size_kb < kb
            } else {
                m.size_kb > kb
            }
        }
        _ => false,
    }
}

fn glob(p: &str, s: &str) -> bool {
    match p.split_once('*') {
        None => p == s,
        Some((head, tail)) => s.starts_with(head) && (0..=s.len() - head.len()).any(|i| s.is_char_boundary(head.len() + i) && glob(tail, &s[head.len() + i..])),
    }
}

pub fn matches(r: &Rule, m: &LocalMessage) -> bool {
    if !r.enabled || r.conditions.is_empty() {
        return false;
    }
    let hit = if r.match_mode == "any" { r.conditions.iter().any(|c| local_test(c, m)) } else { r.conditions.iter().all(|c| local_test(c, m)) };
    hit && !r.exceptions.iter().any(|c| local_test(c, m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invoices() -> Rule {
        Rule {
            id: "r1".into(),
            name: "Invoices → Facturi".into(),
            enabled: true,
            match_mode: "all".into(),
            conditions: vec![
                Condition { field: "from".into(), op: "domain".into(), value: "eon.ro, orange.ro, digi.ro".into() },
                Condition { field: "subject".into(), op: "contains".into(), value: "factura".into() },
            ],
            actions: vec![
                Action { kind: "move".into(), value: "Facturi".into() },
                Action { kind: "flag".into(), value: String::new() },
                Action { kind: "forward".into(), value: "contabilitate@firma.ro".into() },
            ],
            exceptions: vec![],
            stop: true,
            accounts: vec![],
        }
    }

    #[test]
    fn compiles_design_example() {
        let s = compile_script(&[invoices()], None, "a1", "firma.ro", &["andrei@firma.ro".into()], &[]);
        assert!(s.contains(r#"require ["copy", "fileinto", "imap4flags"];"#), "{s}");
        assert!(s.contains(r#"if allof (address :domain :is "from" ["eon.ro", "orange.ro", "digi.ro"], header :contains "subject" "factura")"#), "{s}");
        assert!(s.contains(r#"fileinto "Facturi";"#));
        assert!(s.contains(r#"addflag "\\Flagged";"#));
        assert!(s.contains(r#"redirect :copy "contabilitate@firma.ro";"#));
        assert!(s.contains("stop;"));
    }

    #[test]
    fn compiles_out_of_office() {
        let o = OutOfOffice {
            enabled: true,
            from: Some(1_794_938_400),
            until: Some(1_795_539_600),
            subject: "Out of office".into(),
            internal_html: "<p>I'm away until Monday 24 November. Urgent: Radu Popa.</p>".into(),
            external: "contacts".into(),
            external_html: String::new(),
            days: 4,
            forward_urgent_to: "radu.popa@firma.ro".into(),
            ..Default::default()
        };
        let s = compile_script(&[], Some(&o), "a1", "firma.ro", &["andrei@firma.ro".into()], &["client@delta.ro".into()]);
        assert!(s.contains("\"vacation\"") && s.contains("\"date\"") && s.contains("\"relational\""), "{s}");
        assert!(s.contains("vacation :days 4 :subject \"Out of office\""));
        assert!(s.contains("currentdate :value \"ge\" \"iso8601\""));
        assert!(s.contains("elsif address :all :is \"from\" \"client@delta.ro\""));
        assert!(s.contains("I'm away until Monday 24 November. Urgent: Radu Popa."));
        assert!(s.contains("redirect :copy \"radu.popa@firma.ro\""));
    }

    #[test]
    fn local_matching_and_quoting() {
        let r = invoices();
        let to = vec!["andrei@firma.ro".to_string()];
        let m = LocalMessage { from: "facturi@eon.ro", to: &to, subject: "Factura noiembrie", body: "", size_kb: 40 };
        assert!(matches(&r, &m));
        let m2 = LocalMessage { from: "x@eon.ro", subject: "Newsletter", ..m };
        assert!(!matches(&r, &m2));
        assert!(glob("*@firma.ro", "ana@firma.ro"));
        // Quotes and backslashes in values can't break out of the Sieve string.
        let mut evil = invoices();
        evil.conditions = vec![Condition { field: "subject".into(), op: "contains".into(), value: "a\" } discard; if true { \\".into() }];
        let s = compile_script(&[evil], None, "a1", "firma.ro", &[], &[]);
        assert!(s.contains(r#""a\" } discard\; if true { \\""#) || s.contains(r#"header :contains "subject" ["a\" } discard", "if true { \\"]"#), "{s}");
    }
}
